"""Export a fixed, relocatable source SDK and create an independent Cargo consumer.

This tool never builds or executes project code. Native sources are trusted code;
hashes establish the selected bytes, not a sandbox or publisher authenticity.
"""
import argparse
import hashlib
import io
import importlib.util
import json
from pathlib import Path, PurePosixPath
import shutil
import subprocess


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def relative(name):
    path = PurePosixPath(name)
    if not name or str(path) != name or path.is_absolute() or any(
        part in ("", ".", "..") for part in name.split("/")
    ) or any(char in name for char in "\\:\0"):
        raise ValueError(f"Unsafe SDK path: {name!r}")
    return path


def inventory(root):
    files = {}
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            raise ValueError(f"SDK cannot contain links: {path}")
        if path.is_file() and path != root / "sdk-package.json":
            files[path.relative_to(root).as_posix()] = digest(path)
    return files


def verify(sdk, expected=None):
    sdk = sdk.resolve(strict=True)
    manifest = read(sdk / "sdk-package.json")
    if manifest.get("schema_version") != 1 or not isinstance(manifest.get("files"), dict):
        raise ValueError("Unknown SDK package schema")
    if manifest.get("origin_profile") != "full":
        raise ValueError("Native SDK must originate from a checked Full source delivery")
    for name in manifest["files"]:
        relative(name)
    if inventory(sdk) != manifest["files"]:
        raise ValueError("Fixed SDK source inventory differs")
    pin = digest(sdk / "sdk-package.json")
    if expected is not None and expected != pin:
        raise ValueError("Consumer SDK pin differs; update explicitly in this project")
    return pin


def full_source(source):
    # Resolve the revision once. Another commit during export must not change
    # the audited inventory, the selected blobs or the recorded provenance.
    commit = subprocess.check_output(
        ["git", "rev-parse", "--verify", "HEAD^{commit}"], cwd=source, text=True
    ).strip()
    manifest = json.loads(subprocess.check_output(
        ["git", "show", commit + ":.module-engine-package.json"], cwd=source))
    if manifest.get("profile") != "full":
        raise ValueError("SDK export requires a committed Full source delivery; Team cannot export native sources")
    helper = Path(__file__).with_name("check_full_pins.py")
    spec = importlib.util.spec_from_file_location("full_sdk_pins", helper)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    report = module.audit(source, commit)
    if not report["passed"]:
        raise ValueError("Full source inventory failed: " + "; ".join(report["errors"]))
    return commit


def export(source, destination, package_revision="1"):
    source = source.resolve(strict=True)
    commit = full_source(source)
    destination = destination.absolute()
    if destination.exists():
        raise ValueError("SDK destination must not exist")
    # Use Git's reviewed bytes, never targets, user data, tools or arbitrary
    # ignored files. All package sources remain available for static composition.
    tree = subprocess.check_output(["git", "ls-tree", "-rz", commit], cwd=source)
    selected = []
    for record in tree.split(b"\0"):
        if not record:
            continue
        attrs, encoded = record.split(b"\t", 1)
        name = encoded.decode("utf-8")
        if name.startswith("examples/external-counter/"):
            continue  # Consumer template is a separate delivery, never SDK code.
        if name in ("Cargo.toml", "Cargo.lock", "engine-sdk.json", "LICENSE-MIT", "LICENSE-APACHE") or name.startswith(("crates/", "assets/", "examples/")):
            relative(name)
            mode, kind, oid = attrs.split()
            if mode not in (b"100644", b"100755") or kind != b"blob":
                raise ValueError(f"SDK source is not a regular file: {name}")
            selected.append((name, oid.decode()))
    destination.mkdir(parents=True)
    blobs = subprocess.run(["git", "cat-file", "--batch"], cwd=source,
                           input="".join(oid + "\n" for _, oid in selected).encode(),
                           capture_output=True, check=True).stdout
    stream = io.BytesIO(blobs)
    for name, oid in selected:
        actual, kind, length = stream.readline().decode().split()
        if actual != oid or kind != "blob":
            raise ValueError("SDK Git blob identity differs")
        path = destination / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(stream.read(int(length)))
        if stream.read(1) != b"\n":
            raise ValueError("SDK Git blob boundary differs")
    write(destination / "sdk-package.json", {
        "schema_version": 1, "source_commit": commit,
        "origin_profile": "full", "package_revision": package_revision,
        "sdk": read(destination / "engine-sdk.json")["sdk"],
        "files": inventory(destination),
    })
    return verify(destination)


def export_template(source, destination):
    source = source.resolve(strict=True)
    commit = full_source(source)
    destination = destination.absolute()
    if destination.exists():
        raise ValueError("Template destination must not exist")
    names = subprocess.check_output(["git", "ls-tree", "-r", "--name-only", commit, "examples/external-counter"], cwd=source, text=True).splitlines()
    if not names:
        raise ValueError("Committed consumer template is absent")
    destination.mkdir(parents=True)
    for name in names:
        relative(name)
        path = destination / Path(name).relative_to("examples/external-counter")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(subprocess.check_output(["git", "show", commit + ":" + name], cwd=source))
    write(destination / "template-package.json", {
        "schema_version": 1,
        "origin_profile": "full",
        "source_commit": commit,
        "files": inventory(destination),
    })
    return digest(destination / "template-package.json")


def create(sdk, project, project_id, template):
    sdk = sdk.resolve(strict=True)
    pin = verify(sdk)
    # Canonicalize both existing directories (including short Windows paths).
    # The final component must remain a new directory, never a followed link.
    project = project.parent.resolve(strict=True) / project.name
    if project.exists() or project.is_symlink() or not project_id or project_id.strip() != project_id:
        raise ValueError("Consumer needs a new directory and nonempty project ID")
    # The location is explicit and relocatable; no engine-workspace discovery.
    if sdk != project.parent / "sdk":
        raise ValueError("Place the fixed SDK at the consumer's sibling ../sdk")
    template = template.resolve(strict=True)
    template_manifest = read(template / "template-package.json")
    actual = inventory(template)
    actual.pop("template-package.json", None)
    if template_manifest.get("schema_version") != 1 or template_manifest.get("origin_profile") != "full" or actual != template_manifest.get("files"):
        raise ValueError("Consumer template source inventory differs")
    shutil.copytree(template, project)
    write(project / "sdk.lock.json", {"schema_version": 1, "project_id": project_id,
          "sdk_sha256": pin, "template_sha256": digest(template / "template-package.json")})
    # Preserve the SDK's dependency choices on first Cargo resolution. The new
    # root package enters this project's own lock; subsequent commands use --locked.
    shutil.copyfile(sdk / "Cargo.lock", project / "Cargo.lock")
    return pin


def pin_project(project, reviewed_digest):
    project = project.resolve(strict=True)
    pin = read(project / "sdk.lock.json")
    if verify(project.parent / "sdk") != reviewed_digest:
        raise ValueError("Reviewed SDK digest differs from installed SDK")
    pin["sdk_sha256"] = reviewed_digest
    write(project / "sdk.lock.json", pin)


def verify_consumer(project):
    project = project.resolve(strict=True)
    pin = read(project / "sdk.lock.json")
    if pin.get("schema_version") != 1 or not pin.get("project_id"):
        raise ValueError("Unknown consumer pin schema")
    return verify(project.parent / "sdk", pin["sdk_sha256"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("export")
    command.add_argument("source", type=Path)
    command.add_argument("destination", type=Path)
    command.add_argument("--package-revision", default="1")
    command = commands.add_parser("export-template")
    command.add_argument("source", type=Path)
    command.add_argument("destination", type=Path)
    command = commands.add_parser("create")
    command.add_argument("sdk", type=Path)
    command.add_argument("project", type=Path)
    command.add_argument("project_id")
    command.add_argument("template", type=Path)
    command = commands.add_parser("pin")
    command.add_argument("project", type=Path)
    command.add_argument("reviewed_digest")
    command = commands.add_parser("verify")
    command.add_argument("project", type=Path)
    args = parser.parse_args()
    if args.command == "export":
        result = export(args.source, args.destination, args.package_revision)
    elif args.command == "export-template":
        result = export_template(args.source, args.destination)
    elif args.command == "create":
        result = create(args.sdk, args.project, args.project_id, args.template)
    elif args.command == "pin":
        result = pin_project(args.project, args.reviewed_digest)
    else:
        result = verify_consumer(args.project)
    print(result)


if __name__ == "__main__":
    main()

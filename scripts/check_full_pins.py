"""Check source Full pins against raw blobs of one committed Git tree."""
import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys


def git_modes(root, revision):
    tree = subprocess.check_output(["git", "ls-tree", "-rz", revision], cwd=root)
    modes = {}
    for entry in tree.split(b"\0"):
        if entry:
            attributes, name = entry.split(b"\t", 1)
            modes[name.decode()] = attributes.split()[0]
    return modes


def blobs(root, revision, paths, modes):
    requests = []
    for path in paths:
        if not path or any(c in path for c in "\r\n\\:") or path.startswith("/") or ".." in path.split("/"):
            raise ValueError("Unsafe inventory path: " + repr(path))
        if path in modes and modes[path] not in (b"100644", b"100755"):
            raise ValueError("Inventory entry is not a regular Git file: " + path)
        requests.append(f"{revision}:{path}\n")
    result = subprocess.run(["git", "cat-file", "--batch"], cwd=root,
                            input="".join(requests).encode(), capture_output=True, check=True)
    stream = io.BytesIO(result.stdout)
    values = {}
    for path in paths:
        header = stream.readline().decode().rstrip("\n")
        if header.endswith(" missing"):
            values[path] = None
            continue
        _, kind, size = header.split()
        if kind != "blob":
            raise ValueError("Inventory entry is not a Git blob: " + path)
        values[path] = stream.read(int(size))
        if stream.read(1) != b"\n":
            raise ValueError("Invalid Git batch boundary: " + path)
    return values


def audit(root, revision="HEAD"):
    revision = subprocess.check_output(["git", "rev-parse", "--verify", "--end-of-options", revision + "^{commit}"], cwd=root, text=True).strip()
    modes = git_modes(root, revision)
    metadata = blobs(root, revision, [".module-engine-package.json", "scripts/full-external-files.json",
                                      "toolchain-manifest.json", "scripts/linux-toolchain.json"], modes)
    manifest = json.loads(metadata[".module-engine-package.json"])
    external = json.loads(metadata["scripts/full-external-files.json"])
    windows = json.loads(metadata["toolchain-manifest.json"])["dxc"]["files"]
    linux = json.loads(metadata["scripts/linux-toolchain.json"])["dxc"]["files"]
    errors = []
    inventories = {name: manifest[name] for name in ("files", "backend_files")}
    for path in sorted(modes):
        if (path.startswith("crates/") and path.endswith((".rs", "/Cargo.toml"))
                and path not in inventories["files"]):
            errors.append("Full source inventory omits tracked crate file: " + path)
    contents = blobs(root, revision, sorted(set().union(*inventories.values())), modes)
    counts = {}
    for section, entries in inventories.items():
        checked = 0
        for path, expected in entries.items():
            if not isinstance(expected, str) or not re.fullmatch("[0-9a-f]{64}", expected):
                errors.append(f"{section}: invalid SHA-256: {path}")
                continue
            data = contents[path]
            if path in external:
                if section != "backend_files" or data is not None:
                    errors.append(f"External entry must be an untracked backend delivery: {path}")
                record = external[path]
                canonical = record["source"]
                pinned = record["sha256"]
                if canonical == "windows-dxc":
                    pinned = windows.get(path.removeprefix("tools/dxc/"))
                elif canonical == "linux-dxc":
                    pinned = linux.get(path)
                elif canonical != "download-receipt":
                    errors.append(f"Unknown external origin: {path}")
                if expected != pinned or expected != record["sha256"]:
                    errors.append(f"External pin differs from declared delivery: {path}")
            elif data is None:
                errors.append(f"{section}: missing Git file: {path}")
            else:
                checked += 1
                actual = hashlib.sha256(data).hexdigest()
                if actual != expected:
                    errors.append(f"{section}: SHA-256 mismatch: {path}: {expected} != {actual}")
        counts[section] = {"entries": len(entries), "git_blobs": checked}
    for path in external:
        if path not in inventories["backend_files"]:
            errors.append("Declared external delivery absent from backend_files: " + path)
    return {"commit": revision, "counts": counts, "external_deliveries": external,
            "errors": errors, "passed": not errors}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", default="HEAD")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    try:
        report = audit(Path(__file__).resolve().parent.parent, args.revision)
    except (ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(str(error), file=sys.stderr)
        return 2
    text = json.dumps(report, indent=2) + "\n"
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text, encoding="utf-8")
    print(text, end="")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())

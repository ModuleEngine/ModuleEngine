"""Retire private Cargo output while the Windows queue runner still owns the heavy slot."""
import hashlib
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
from zipfile import ZIP_DEFLATED, ZipFile


def digest(stream):
    value = hashlib.sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b""):
        value.update(block)
    return value.hexdigest()


def sha(path):
    with path.open("rb") as stream:
        return digest(stream)


def read(path):
    return json.loads(path.read_bytes())


def require(value, context):
    if not value:
        raise ValueError(str(context))


def plain(path):
    s = path.lstat()
    require(not stat.S_ISLNK(s.st_mode) and not (getattr(s, "st_file_attributes", 0) & 1024), path)
    return s


def anchored(path, root):
    require(path.is_absolute() and path.is_relative_to(root) and ".." not in path.parts, path)
    require(path.resolve(strict=True) == path, path)
    for parent in (path, *path.parents):
        plain(parent)
        if parent == root:
            break


def collect(root):
    files, dirs = {}, []

    def visit(folder):
        plain(folder)
        dirs.append(folder)
        for path in folder.iterdir():
            info = plain(path)
            require(path.name.lower() not in (".git", ".module-engine-package.json", "cargo.toml"), path)
            if stat.S_ISDIR(info.st_mode):
                visit(path)
            else:
                require(stat.S_ISREG(info.st_mode), path)
                files[path] = (info.st_size, info.st_mtime_ns, info.st_ino)
    visit(root)
    return files, sorted(dirs)


def disposable(rel):
    # Keep binaries, debug info, build-script outputs and anything unfamiliar.
    return (rel.parent.name == "deps" and
            re.fullmatch(r"lib[\w-]+-[0-9a-f]{16}\.(rlib|rmeta)", rel.name) is not None) or (
        "incremental" in rel.parts and
        (rel.name in ("dep-graph.bin", "query-cache.bin", "work-products.bin") or
         rel.suffix in (".o", ".obj")))


def cargo_tree(path):
    if not (path / ".rustc_info.json").is_file():
        return False
    profiles = [prefix / name for prefix in (path, path / "x86_64-pc-windows-msvc")
                for name in ("debug", "release")]
    return any((p / ".fingerprint").is_dir() and (p / "deps").is_dir() for p in profiles)


CARGO_LAYOUT = {".rustc_info.json", "CACHEDIR.TAG", "debug", "release", "tmp", "x86_64-pc-windows-msvc"}


def dependency_outputs_match(folder, pins):
    """Compare local files only. A path in a receipt never selects a file to open."""
    if not isinstance(pins, dict) or not pins:
        return False
    expected = {Path(k.removeprefix("\\\\?\\")): v for k, v in pins.items()}
    if len(expected) != len(pins):
        return False
    metadata = {folder / name for name in ("module-engine-sdk-cache.txt", "module-engine-sdk-outputs.json")}
    locks = {folder / "module-engine-sdk.lock"}
    locks.update(folder / profile / name for profile in ("debug", "release")
                 for name in (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"))
    files, _ = collect(folder)
    for path, (size, _, _) in files.items():
        if path in metadata or (path in locks and size == 0):
            continue
        if path not in expected or sha(path) != expected.pop(path):
            return False
    return not expected


def private_workers(path, *, snapshot_target=False):
    # A check can build Editor elsewhere and leave ONLY Custom's SDK under
    # snapshot/target. Validate every versioned namespace as a single unit.
    plain(path)
    names = {p.name for p in path.iterdir()}
    sdk = path / "sdk-v3"
    dependency_only = not cargo_tree(path)
    if dependency_only:
        # Cargo queried rustc at the worker root but built only keyed SDKs.
        if not snapshot_target or names != {".rustc_info.json", "sdk-v3"}:
            return False
        info = path / ".rustc_info.json"
        if not info.is_file() or plain(info).st_size > 64 * 1024:
            return False
        compiler = read(info)
        if not isinstance(compiler, dict) or not isinstance(compiler.get("rustc_fingerprint"), int):
            return False
        if not stat.S_ISDIR(plain(sdk).st_mode) or not any(sdk.iterdir()):
            return False
    elif not names.issubset(CARGO_LAYOUT | {"sdk-v3"}):
        return False
    if not sdk.exists():
        return True
    plain(sdk)
    allowed = CARGO_LAYOUT | {"module-engine-sdk-cache.txt", "module-engine-sdk-outputs.json",
                              "module-engine-sdk.lock"}
    for folder in sdk.iterdir():
        plain(folder)
        if not cargo_tree(folder) or any(p.name not in allowed for p in folder.iterdir()):
            return False
        marker = folder / "module-engine-sdk-cache.txt"
        receipt = folder / "module-engine-sdk-outputs.json"
        if not marker.is_file() or not receipt.is_file():
            return False
        if plain(marker).st_size > 256 or plain(receipt).st_size > 2 * 1024 * 1024:
            return False
        item = read(receipt)
        key = item.get("sdk_key", "")
        if (item.get("schema") != 1 or not re.fullmatch("[a-f0-9]{64}", key)
                or folder.name != key[:16]
                or Path(item.get("target", "").removeprefix("\\\\?\\")) != folder
                or marker.read_bytes() != f"ModuleEngine SDK dependency cache v1\n{key}\n".encode()):
            return False
        if dependency_only and not dependency_outputs_match(folder, item.get("files")):
            return False
    return True


def select(roots, snapshot, work, preserved=None):
    # Inventory is broader than permission to delete. No result, package, named
    # replay root or other job may enter through a recorded extra path.
    chosen = []
    def keep(path, reason):
        if preserved is not None:
            preserved.append({"path": str(path), "reason": reason})
    for path in sorted(set(map(Path, roots)), key=lambda p: (len(p.parts), str(p))):
        if any(path.is_relative_to(parent) for parent in chosen):
            continue
        if path.is_relative_to(snapshot):
            base = snapshot
            local = path.relative_to(base)
            if not local.parts or local.parts[0] not in ("target", ".work", "work"):
                keep(path, "outside-private-build-area")
                continue
        elif path.is_relative_to(work) and path != work:
            base = work
            local = path.relative_to(base)
        else:
            keep(path, "foreign-result-or-named-root")
            continue
        if any(name.lower() in ("packages", "package", "artifacts", "results", "outputs",
                                 "full", "team", "player", "inputs", "fixtures", ".git")
               for name in local.parts):
            keep(path, "package-input-or-evidence")
            continue
        anchored(path, base)
        # Never bypass a failed ownership check by selecting a child.
        if "custom-workers" in (part.lower() for part in local.parts):
            keep(path, "custom-namespace-requires-parent-ownership")
            continue
        names = {p.name for p in path.iterdir()}
        if "custom-workers" in names and not private_workers(
                path / "custom-workers", snapshot_target=path == snapshot / "target"):
            keep(path, "unverified-custom-sdk")
            continue
        if not (path == snapshot / "target" and names == {"custom-workers"}):
            if not cargo_tree(path) or not names.issubset(CARGO_LAYOUT | {"custom-workers"}):
                keep(path, "unrecognized-cargo-layout")
                continue
        if any((p / ".module-engine-package.json").exists() for p in path.parents
               if p.is_relative_to(base) and p != base):
            keep(path, "inside-package")
            continue
        if base == snapshot:
            tracked = subprocess.check_output(["git", "-C", str(base), "--literal-pathspecs",
                                               "ls-files", "-z", "--", local.as_posix()])
            require(not tracked, f"Tracked output at {path}")
        chosen.append(path)
    return chosen


def retained_archive(result, files, roots, reserve):
    archive = result / "retained-builds.zip"
    retained = {}
    seen = set()
    with ZipFile(archive, "x", ZIP_DEFLATED, compresslevel=1) as z:
        for path in files:
            rel = path.relative_to(next(p for p in roots if path.is_relative_to(p)))
            if disposable(rel):
                continue
            key = sha(path)
            retained[str(path)] = key
            if key not in seen:
                require(shutil.disk_usage(result).free > reserve + files[path][0] + 1048576,
                        "Insufficient space for safe retention")
                z.write(path, key)
                seen.add(key)

    with ZipFile(archive) as z:
        for key in seen:
            with z.open(key) as stream:
                require(digest(stream) == key, key)
    return retained, sha(archive)


def finish(queue, job, token, reserve):
    require(re.fullmatch(r"[0-9a-f]{32}", token) and job > 0, "Invalid run identity")
    result = queue / "results" / str(job)
    snapshot = queue / "snapshots" / token
    work = queue / "work" / str(job)
    for path in (result, snapshot, work):
        anchored(path, queue)
    require(not (result / "report.json").exists(), "Already finalized")
    proof = {name: sha(result / name) for name in ("request.json", "source.json", "log.txt", "completed-check.json")}
    report = read(result / "completed-check.json")
    req = read(result / "request.json")
    source = read(result / "source.json")
    require(report["status"] == "passed" and report["group"] == "gpu" and report["exit_code"] == 0
            and not req.get("keep_build") and not req["check"].endswith("-prepare")
            and report["check"] == req["check"] and report["check_finished_at"] and report["storage"]["inventory_complete"]
            and report["id"] == req["id"] == job and report["token"] == req["token"] == token
            and report["commit"] == req["commit"] == source["head"]
            and report["source_digest_before"] == report["source_digest_after"] == source["source_digest"]
            and Path(report["snapshot"]) == snapshot and Path(report["storage"]["work"]) == work,
            "Incomplete or mismatched check")
    preserved = []
    roots = select(report["storage"]["build_directories"], snapshot, work, preserved)
    if not roots:
        return {"state": "no-private-targets", "preserved": preserved}
    before = shutil.disk_usage(queue).free
    inventory = {p: collect(p) for p in roots}
    files = {name: meta for entries, _ in inventory.values() for name, meta in entries.items()}
    retained, zip_sha = retained_archive(result, files, roots, reserve)
    receipt = {"id": job, "token": token, "commit": req["commit"], "proof": proof,
               "archive_sha256": zip_sha, "retained": retained, "roots": list(map(str, roots)),
               "files": len(files), "logical_bytes": sum(v[0] for v in files.values())}
    manifest = result / "retained-builds.json"
    with manifest.open("x", encoding="utf-8") as stream:
        json.dump(receipt, stream, indent=2)
    require(read(manifest) == receipt, manifest)
    for name, expected in proof.items():
        require(sha(result / name) == expected, name)
    for root in roots:
        anchored(root, queue)
        require(collect(root) == inventory[root], root)
    for path, digest in retained.items():
        require(sha(Path(path)) == digest, path)

    # The job object has drained. Delete only enumerated entries, never recurse
    # into newly created children. Interruptions leave the verified map intact.
    for root, (entries, directories) in inventory.items():
        anchored(root, queue)
        for folder in directories:
            plain(folder)
        for path, metadata in entries.items():
            info = plain(path)
            require((info.st_size, info.st_mtime_ns, info.st_ino) == metadata, path)
            path.unlink()
        for folder in reversed(directories):
            folder.rmdir()
    return {"state": "retired", "manifest": str(manifest), "manifest_sha256": sha(manifest),
            "archive_sha256": zip_sha, "roots": receipt["roots"], "files": len(files),
            "retained": len(retained), "logical_bytes": receipt["logical_bytes"],
            "free_delta": shutil.disk_usage(queue).free - before, "preserved": preserved}


if __name__ == "__main__":
    root = Path(sys.argv[1])
    require(root.drive.upper() == "E:" and root.resolve(strict=True) == root, root)
    print(json.dumps(finish(root, int(sys.argv[2]), sys.argv[3], int(sys.argv[4]))))

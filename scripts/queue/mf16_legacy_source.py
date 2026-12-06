"""Compile the same external native system fixture on main and the MF-1.6 head."""

from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile


SOURCE = Path("crates/engine-core/tests/legacy_system.rs")
TEST = [
    "cargo", "test", "--offline", "--locked", "--release",
    "-p", "module-engine-core", "--test", "legacy_system",
]


def checked(args, *, cwd, env=None):
    print(json.dumps(args), flush=True)
    subprocess.run(args, cwd=cwd, env=env, check=True)


def main():
    base, artifact_root = sys.argv[1:]
    root = Path.cwd()
    artifacts = Path(artifact_root).resolve()
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    target.mkdir(exist_ok=True)
    baseline = target / "legacy-baseline"
    baseline.mkdir()
    archive = target / "legacy-main.tar"
    checked(["git", "archive", "--format=tar", f"--output={archive}", base], cwd=root)
    with tarfile.open(archive) as source:
        source.extractall(baseline, filter="data")
    witness = (root / SOURCE).read_bytes()
    legacy_source = baseline / SOURCE
    legacy_source.parent.mkdir(exist_ok=True)
    legacy_source.write_bytes(witness)
    checked(TEST, cwd=baseline, env=dict(os.environ, CARGO_TARGET_DIR=str(baseline / "target")))
    checked(TEST, cwd=root)
    checked([*TEST, "--features", "system-access-checks", "--", "--nocapture"], cwd=root)
    if (root / SOURCE).read_bytes() != witness or legacy_source.read_bytes() != witness:
        raise ValueError("The old module source changed across builds")
    (artifacts / "legacy-system.json").write_text(json.dumps({
        "baseline": base,
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "source": SOURCE.as_posix(),
        "sha256": sha256(witness).hexdigest(),
        "checks": ["baseline Release", "candidate Release", "candidate checked Release with one warning"],
    }, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()

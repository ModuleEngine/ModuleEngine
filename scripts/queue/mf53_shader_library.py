"""Compare the real export compiler with the same fixture and pinned DXC."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

from mf59_vulkan_ab import BUILD, ROOT, TARGET, checked, read, require, sha, write


FIXTURE = Path("crates/render-vulkan/examples/shader_library_check.rs")


def run(source, target, out):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    checked(*BUILD, "-p", "module-engine-vulkan", "--example", FIXTURE.stem, cwd=source, env=env)
    executable = target / TARGET / "release/examples" / f"{FIXTURE.stem}.exe"
    saved = out.with_suffix(".exe")
    shutil.copy2(executable, saved)
    require(sha(executable) == sha(saved), "Evidence executable hash differs from the build")
    checked(saved, out, cwd=source, env=env)
    return sha(saved)


def inventory(folder):
    return {path.name: sha(path) for path in sorted(folder.glob("*.spv"))}


def main():
    base, artifacts = sys.argv[1:]
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    require(base == subprocess.check_output(["git", "rev-parse", f"{base}^{{commit}}"], text=True).strip(),
            "Supply the exact baseline SHA")
    checked("git", "merge-base", "--is-ancestor", base, head)
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    target.mkdir(exist_ok=True)
    archive = target / "baseline.tar"
    source = target / "baseline-source"
    source.mkdir()
    checked("git", "archive", "--format=tar", f"--output={archive}", base)
    with tarfile.open(archive) as contents:
        contents.extractall(source, filter="data")
    saved_fixture = source / FIXTURE
    require(not saved_fixture.exists(), "Unexpected baseline fixture already exists")
    shutil.copy2(ROOT / FIXTURE, saved_fixture)
    fixture = sha(ROOT / FIXTURE)
    require(sha(saved_fixture) == fixture, "Baseline received a different fixture")

    out = Path(artifacts).resolve()
    baseline, candidate = out / "baseline", out / "candidate"
    exes = {"baseline": run(source, source / "target", baseline),
            "candidate": run(ROOT, target, candidate)}
    expected, actual = read(baseline / "counts.json"), read(candidate / "counts.json")
    require(expected == actual, "Export counters differ between revisions")
    require(set(actual) == {"forward", "deferred", "temporal", "custom-vertex"}, "Missing workload")
    sealed = {}
    for case, counts in actual.items():
        folders = [side / case / call / ".spirv" for side in (baseline, candidate) for call in ("cold", "warm")]
        first, *others = map(inventory, folders)
        require(len(first) == counts["cold_artifacts"], f"Incomplete SPIR-V inventory for {case}")
        require(all(first == artifacts for artifacts in others), f"SPIR-V keys or bytes changed for {case}")
        sealed[case] = first
    write(out / "comparison.json", {
        "baseline": base, "candidate": head, "fixture_sha256": fixture,
        "dxc_sha256": sha(Path(os.environ["MODULE_ENGINE_DXC"])), "executables": exes,
        "counts": actual, "sealed": sealed, "passed": True,
    })


if __name__ == "__main__":
    main()

"""Compare offscreen frames and shader bytes before and after pass state declarations."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

from mf52_pass_roles import checked_renderer_tests
from mf59_vulkan_ab import BUILD, ROOT, TARGET, checked, read, require, sha, write


FIXTURE = Path("crates/render-vulkan/examples/pass_state_check.rs")
CASES = {"taa": 13, "exposure": 10}


def build(source, target, saved):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    checked(*BUILD, "-p", "module-engine-vulkan", "--example", FIXTURE.stem, cwd=source, env=env)
    built = target / TARGET / "release/examples" / saved.name
    shutil.copy2(built, saved)
    require(sha(built) == sha(saved), f"Retained executable differs: {saved}")
    return sha(saved)


def inventory(root):
    return {p.relative_to(root).as_posix(): sha(p) for p in sorted(root.rglob("*")) if p.is_file()}


def verify_same(directories, suffix, expected_count=None):
    first, *others = directories
    files = inventory(first)
    require(files and (expected_count is None or len(files) == expected_count)
            and all(path.endswith(suffix) for path in files),
            f"Unexpected {suffix} inventory: {first}")
    for other in others:
        require(inventory(other) == files, f"Different {suffix} inventory: {other}")
        for path in files:
            require((first / path).read_bytes() == (other / path).read_bytes(),
                    f"Different {suffix} bytes: {other / path}")
    return files


def main(base, raw_output):
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    require(base == subprocess.check_output(["git", "rev-parse", f"{base}^{{commit}}"], text=True).strip(),
            "Supply the exact baseline SHA")
    checked("git", "merge-base", "--is-ancestor", base, head)
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    target.mkdir(exist_ok=True)
    baseline = target / "baseline-source"
    baseline.mkdir()
    archive = target / "baseline.tar"
    checked("git", "archive", "--format=tar", f"--output={archive}", base)
    with tarfile.open(archive) as original:
        original.extractall(baseline, filter="data")
    baseline_fixture = baseline / FIXTURE
    require(not baseline_fixture.exists(), "Baseline unexpectedly contains the new fixture")
    shutil.copy2(ROOT / FIXTURE, baseline_fixture)
    require(sha(baseline_fixture) == sha(ROOT / FIXTURE), "Baseline received a different fixture")

    out = Path(raw_output).resolve()
    old, new, sealed = (out / name for name in ("old", "new", "sealed"))
    old_exe = out / "old-exe/pass_state_check.exe"
    new_exe = out / "new-exe/pass_state_check.exe"
    old_exe.parent.mkdir()
    new_exe.parent.mkdir()
    exes = {
        "new": build(ROOT, target, new_exe),
        "old": build(baseline, baseline / "target", old_exe),
    }
    checked(old_exe, baseline, old, "author")
    checked(new_exe, ROOT, new, "author")

    packages = old / "packages"
    before = inventory(packages)
    env = dict(os.environ, MODULE_ENGINE_DXC=str(out / "absent-dxc.exe"))
    env.pop("PATH", None)
    checked(new_exe, packages, sealed, "sealed", env=env)
    require(inventory(packages) == before, "Sealed replay modified the old packages")

    reports = [read(side / "report.json") for side in (old, new, sealed)]
    require(reports[2]["dxc_invocations"] == 0, "Sealed replay compiled HLSL")
    cases = {}
    for name, count in CASES.items():
        check = reports[0]["cases"][name]
        require(all(r["cases"][name] == check for r in reports) and check["adapter"],
                f"Different Vulkan adapter or rejection: {name}")
        frames = verify_same([path / name for path in (old, new, sealed)], ".rgba", count)
        for path in frames:
            size = 128 * 92 * 4 if path == "resize.rgba" else 112 * 84 * 4
            require((old / name / path).stat().st_size == size, f"Unexpected pixel extent: {name}/{path}")
        package_dirs = [side / "packages" / name / ".spirv" for side in (old, new)]
        keys = verify_same(package_dirs, ".spv")
        old_graph, new_graph = (side / "packages" / name / "graph.json" for side in (old, new))
        require(old_graph.read_bytes() == new_graph.read_bytes(), f"Serialized graph differs: {name}")
        cases[name] = {"frames": frames, "spirv": keys, "graph_sha256": sha(old_graph), **check}
    write(out / "comparison.json", {
        "baseline": base, "candidate": head, "fixture_sha256": sha(ROOT / FIXTURE),
        "executables": exes, "cases": cases,
        "dxc_invocations": dict(zip(("old", "new", "sealed"), (r["dxc_invocations"] for r in reports))),
        "scope": "Offscreen Vulkan RGBA readback; candidate also replays unchanged sealed baseline shaders",
    })
    checked_renderer_tests(target)


if __name__ == "__main__":
    main(*sys.argv[1:])

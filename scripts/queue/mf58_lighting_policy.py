"""Compare legacy and selected lighting through authoring and sealed Vulkan paths."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

from mf52_pass_roles import checked_renderer_tests
from mf57_pass_state import inventory, verify_same
from mf59_vulkan_ab import BUILD, ROOT, TARGET, checked, read, require, sha, write

FIXTURE = Path("crates/render-vulkan/examples/lighting_policy_check.rs")
PATHS = ("forward", "deferred")
CHOICES = ("standard", "lambert", "short-range")


def build(source, target, saved):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    checked(*BUILD, "-p", "module-engine-vulkan", "--example", FIXTURE.stem, cwd=source, env=env)
    executable = target / TARGET / "release/examples" / saved.name
    saved.parent.mkdir()
    shutil.copy2(executable, saved)
    require(sha(saved) == sha(executable), f"Retained executable differs: {saved}")
    return sha(saved)


def pixels_changed(a, b):
    left, right = a.read_bytes(), b.read_bytes()
    require(len(left) == len(right) == 192 * 144 * 4, "Unexpected RGBA length")
    return sum(left[i:i + 4] != right[i:i + 4] for i in range(0, len(left), 4))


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
    old_fixture = baseline / FIXTURE
    require(not old_fixture.exists(), "Baseline unexpectedly contains the new fixture")
    shutil.copy2(ROOT / FIXTURE, old_fixture)
    require(sha(old_fixture) == sha(ROOT / FIXTURE), "The two revisions need one fixture")

    out = Path(raw_output).resolve()
    old, new, sealed_old, sealed_new = (out / name for name in ("old", "new", "sealed-old", "sealed-new"))
    old_exe = out / "old-exe/lighting_policy_check.exe"
    new_exe = out / "new-exe/lighting_policy_check.exe"
    exes = {
        "new": build(ROOT, target, new_exe),
        "old": build(baseline, baseline / "target", old_exe),
    }
    checked(old_exe, baseline, old, "baseline")
    checked(new_exe, ROOT, new, "author")
    env = dict(os.environ, MODULE_ENGINE_DXC=str(out / "missing-dxc.exe"))
    env.pop("PATH", None)
    for author, sealed in ((old, sealed_old), (new, sealed_new)):
        packages = author / "packages"
        before = inventory(packages)
        checked(new_exe, packages, sealed, "sealed", env=env)
        require(inventory(packages) == before, f"Replay modified sealed packages: {packages}")

    reports = [read(side / "report.json") for side in (old, new, sealed_old, sealed_new)]
    require(all(report["dxc_invocations"] == 0 for report in reports[2:]), "A sealed run invoked DXC")
    adapter = reports[0]["adapters"]["forward-standard"]
    require(adapter and all(value == adapter for report in reports for value in report["adapters"].values()),
            "Adapter changed")
    cases = {}
    for path in PATHS:
        standard, lambert, short = (f"{path}-{option}" for option in CHOICES)
        for name in (standard, lambert, short):
            sides = (old, new, sealed_old, sealed_new) if name == standard else (new, sealed_new)
            frames = verify_same([side / name for side in sides], ".rgba", 3)
            cases[name] = {"frames": frames, "sealed": inventory(new / "packages" / name)}
        stock_package = new / "packages" / standard
        old_package = old / "packages" / standard
        require((old_package / "graph.json").read_bytes() == (stock_package / "graph.json").read_bytes(),
                f"Legacy graph changed: {path}")
        stock_shaders = verify_same([old_package / ".spirv", stock_package / ".spirv",
                                     new / "packages" / short / ".spirv"], ".spv")
        lambert_shaders = inventory(new / "packages" / lambert / ".spirv")
        require(lambert_shaders and lambert_shaders.keys() != stock_shaders.keys(),
                f"Lambert did not select a distinct sealed shader variant: {path}")
        standard_sun = new / standard / "sun.rgba"
        unshadowed = new / standard / "unshadowed-sun.rgba"
        shadow_change = pixels_changed(standard_sun, new / short / "sun.rgba")
        model_change = pixels_changed(unshadowed, new / lambert / "unshadowed-sun.rgba")
        require(shadow_change > 0 and model_change > 0, f"No visible policy or BRDF effect: {path}")
        require(pixels_changed(unshadowed, new / short / "sun.rgba") == 0,
                f"A short-range sun shadow reached the receiver outside 24 units: {path}")
        require(pixels_changed(new / standard / "point.rgba", new / short / "point.rgba") == 0,
                f"The directional policy changed point-light rendering: {path}")
        cases[standard].update({"changed_pixels_short_range": shadow_change,
                                "changed_pixels_lambert": model_change})
    write(out / "comparison.json", {
        "baseline": base, "candidate": head, "fixture_sha256": sha(ROOT / FIXTURE),
        "adapter": adapter, "executables": exes, "cases": cases,
        "dxc_invocations": dict(zip(("old", "new", "sealed_old", "sealed_new"),
                                    (r["dxc_invocations"] for r in reports))),
        "scope": "Offscreen Vulkan RGBA readback; old and newly selected sealed shader packages",
    })
    checked_renderer_tests(target)


if __name__ == "__main__":
    main(*sys.argv[1:])

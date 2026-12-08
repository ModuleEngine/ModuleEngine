"""Compare the real export compiler with the same fixture and pinned DXC."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

from mf59_vulkan_ab import BUILD, ROOT, TARGET, checked, read, require, sha, write
from mf52_pass_roles import checked_renderer_tests


FIXTURE = Path("crates/render-vulkan/examples/shader_library_check.rs")
EXPORT_GRAPHS = {"forward", "deferred", "temporal", "custom-vertex"}
DERIVED_GRAPHS = {"custom-includes", "deferred-split-inputs", "forward-pass-limit"}


def run(source, target, out, options):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    checked(*BUILD, "-p", "module-engine-vulkan", "--example", FIXTURE.stem, cwd=source, env=env)
    executable = target / TARGET / "release/examples" / f"{FIXTURE.stem}.exe"
    saved = out.with_suffix(".exe")
    shutil.copy2(executable, saved)
    require(sha(executable) == sha(saved), "Evidence executable hash differs from the build")
    checked(saved, out, *options, cwd=source, env=env)
    return sha(saved)


def same_inventory(folders, suffix):
    first, *others = folders
    paths = sorted(first.glob(suffix))
    names = {path.name for path in paths}
    require(names, f"No {suffix} files in {first}")
    for folder in others:
        require(names == {p.name for p in folder.glob(suffix)}, f"Different {suffix} keys: {first} and {folder}")
        for file in paths:
            require(file.read_bytes() == (folder / file.name).read_bytes(), f"Different bytes: {folder / file.name}")
    return {file.name: sha(file) for file in paths}


def render_evidence(baseline, candidate, sealed):
    evidence = {}
    for case in sorted(sealed.keys() - {"forward-pass-limit"}):
        old, new = (side / case for side in (baseline, candidate))
        report = read(old / "render.json")
        require(report == read(new / "render.json"), f"Renderer selected different work or adapters: {case}")
        require(report["adapter"], f"Missing reported Vulkan device: {case}")
        keys = same_inventory([side / "render-root/.work/shader-cache" for side in (old, new)], "*.spv")
        require(keys.items() <= sealed[case].items(), f"Real render inputs differ from sealed artifacts: {case}")
        if case == "forward":
            blend_only = sealed[case].keys() - sealed["forward-pass-limit"].keys()
            require(keys.keys() & blend_only, "Real Forward rendering did not select a transparency variant")
        if case == "deferred":
            linked_only = sealed[case].keys() - sealed["deferred-split-inputs"].keys()
            require(keys.keys() & linked_only, "Real Deferred rendering did not select its linked variants")
        frames = same_inventory(
            [side / name for side in (old, new) for name in ("runtime-frames", "sealed-frames")], "*.rgba"
        )
        require(frames.keys() == {f"{frame}.rgba" for frame in report["frames"]}, f"Incomplete frames: {case}")
        if case in {"forward", "deferred", "temporal"}:
            require({"base", "retained", "clustered-blend", "shadows", "environment-shadows", "environment"}
                    <= report["frames"].keys(), f"Required Vulkan coverage including culling is missing: {case}")
        evidence[case] = {"adapter": report["adapter"], "work": report["frames"], "keys": keys, "frames": frames}
    return evidence


def main():
    base, artifacts, *options = sys.argv[1:]
    require(options in ([], ["--derived-variants"]), "Expected --derived-variants or no option")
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
    require(saved_fixture.exists() == bool(options), "Unexpected baseline fixture state")
    shutil.copy2(ROOT / FIXTURE, saved_fixture)
    fixture = sha(ROOT / FIXTURE)
    require(sha(saved_fixture) == fixture, "Baseline received a different fixture")

    out = Path(artifacts).resolve()
    baseline, candidate = out / "baseline", out / "candidate"
    if options:
        checked_renderer_tests(target)
    exes = {"baseline": run(source, source / "target", baseline, options),
            "candidate": run(ROOT, target, candidate, options)}
    expected, actual = read(baseline / "counts.json"), read(candidate / "counts.json")
    require(expected == actual, "Export counters differ between revisions")
    expected_graphs = EXPORT_GRAPHS | DERIVED_GRAPHS if options else EXPORT_GRAPHS
    require(set(actual) == expected_graphs, "Missing workload")
    sealed = {}
    for case, counts in actual.items():
        folders = [side / case / call / ".spirv" for side in (baseline, candidate) for call in ("cold", "warm")]
        keys = same_inventory(folders, "*.spv")
        require(len(keys) == counts["cold_artifacts"], f"Incomplete SPIR-V inventory for {case}")
        sealed[case] = keys
    comparison = {
        "baseline": base, "candidate": head, "fixture_sha256": fixture,
        "dxc_sha256": sha(Path(os.environ["MODULE_ENGINE_DXC"])), "executables": exes,
        "counts": actual, "sealed": sealed, "passed": True,
    }
    if options:
        require(sealed["deferred-split-inputs"].keys() < sealed["deferred"].keys(),
                "An unlinked Deferred pass should not seal surface and lighting variants")
        require(sealed["forward-pass-limit"].keys() < sealed["forward"].keys(),
                "A full graph should not seal optional transparency variants")
        require(sealed["custom-includes"].keys() != sealed["custom-vertex"].keys(),
                "Author inputs did not affect shader identities")
        renderer = render_evidence(baseline, candidate, sealed)
        require(renderer["custom-includes"]["frames"]["base.rgba"] != renderer["custom-vertex"]["frames"]["base.rgba"],
                "Custom include should affect real pixels")
        comparison["renderer"] = renderer
    write(out / "comparison.json", comparison)


if __name__ == "__main__":
    main()

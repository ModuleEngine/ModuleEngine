"""Measure two release revisions on the same Windows Vulkan stand."""

import argparse
from hashlib import file_digest
import json
from pathlib import Path
import math
import os
from statistics import mean, median
import shutil
import subprocess
import tarfile


TARGET = "x86_64-pc-windows-msvc"
BUILD = ["cargo", "build", "--offline", "--locked", "--release", "--target", TARGET]
S4_SIGNATURE = ("scene adapter camera fixture render_pixels window_pixels_at_close monitor gui_graphics "
                "gui_vsync frame_profiling effective_present_mode warmup_completed measured_completed")
R53_VARIANT = "r53/forward-quality-original-control.png"
R53_KNOWN_HASHES = {
    "a60f027931908b27c62d3a60085a89c130a73de04334e59c9ea65e07a237ae52",
    "2cad18afe233feb8a84c2e69127109129fa086db1489e432a830b284295d9e7b",
}
ROOT = Path.cwd()


def checked(*argv, cwd=ROOT, env=None):
    print(json.dumps([str(part) for part in argv]), flush=True)
    subprocess.run(argv, cwd=cwd, env=env, check=True)


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def sha(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def prepare_side(root, target, artifacts, fixtures):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), MODULE_ENGINE_RESOURCE_ROOT=str(root),
               MODULE_ENGINE_GUI_VSYNC="off", MODULE_ENGINE_BENCHMARK_PROFILING="on")
    manifest = root / "examples/bench/sponza/manifest.json"
    cache = root / ".tools/bench-assets/sponza"
    cache.mkdir(parents=True)
    for item in read(manifest)["files"]:
        name = item["path"]
        require(Path(name).name == name and name not in (".", ".."), f"Invalid fixture name: {name}")
        fixture = fixtures / name
        require(sha(fixture) == item["sha256"], f"Hash mismatch: {fixture}")
        shutil.copy2(fixture, cache / name)
    checked(*BUILD, "-p", "module-engine-editor", "--features", "bench", cwd=root, env=env)
    checked(*BUILD, "-p", "module-engine-vulkan", "--features", "bench", "--example", "gpu_benchmark",
            cwd=root, env=env)
    editor = artifacts / "ModuleEngine.exe"
    gpu = artifacts / "gpu_benchmark.exe"
    editor.parent.mkdir(parents=True, exist_ok=True)
    release = target / TARGET / "release"
    for built, retained in ((release / "module-engine-editor.exe", editor),
                            (release / "examples/gpu_benchmark.exe", gpu)):
        shutil.copy2(built, retained)
        require(sha(built) == sha(retained), f"Retained executable differs: {retained}")
    return root, env, editor, gpu, sha(manifest), sha(root / "assets/models/demo_crystal.glb")


def benchmark(side, out):
    root, env, editor, gpu, _, _ = side
    out.mkdir()
    for route, name in (("S4", "s4"), ("R52-lighting", "r52"), ("R53-shadows", "r53")):
        checked(editor, "--bench-scene", route, out / name, cwd=root, env=env)
    checked(gpu, out / "gpu-benchmark.json", cwd=root, env=env)
    return {key: read(out / path) for key, path in (
        ("s4", "s4/scene.json"), ("r52", "r52/lighting-report.json"),
        ("r53", "r53/shadows-report.json"), ("gpu", "gpu-benchmark.json"),
    )}


def summarize(values, expected):
    values = sorted(values)
    require(len(values) == expected and all(math.isfinite(value) and value >= 0 for value in values),
            f"Invalid {expected}-frame timing series")
    return {"mean": mean(values), "median": median(values), "p95": values[math.ceil(len(values) * .95) - 1]}


def counters(report, before="after_warmup", after="after_measurement"):
    frames = report["renderer_performance"]
    return {key: value - frames[before][key] for key, value in frames[after].items()}


def summarize_run(reports):
    s4, r52, r53, gpu = (reports[key] for key in ("s4", "r52", "r53", "gpu"))
    require(s4["status"] == "complete" and s4["warmup_completed"] == 30 and s4["measured_completed"] == 240
            and s4["gpu_completed_frames"] == 270 and s4["cpu_pixel_readback_bytes"] == 0
            and s4["gui_vsync"] is False and s4["frame_profiling"] is True and s4["effective_present_mode"],
            "Incomplete or incomparable native S4 report")
    require(r52["status"] == r53["status"] == "passed", "Lighting or shadow GPU budget/pixel gate failed")
    signature = {"s4": {key: s4[key] for key in S4_SIGNATURE.split()}}
    for name, report in (("r52", r52), ("r53", r53), ("gpu", gpu)):
        require(report["adapter"] == s4["adapter"], f"{name} uses another adapter")
        signature[name] = {key: report[key] for key in ("adapter", "resolution", "camera")}
        if name != "gpu":
            signature[name]["fixture"] = report["fixture"]
    metric = {f"s4/{name}": summarize((sample[name] for sample in s4["samples"]), 240)
              for name in ("frame_interval_ms", "cpu_submit_ms")}
    metric["s4/cpu_record_ms"] = summarize((sample["work"]["cpu_record_ms"] for sample in s4["samples"]), 240)
    work = {"s4": counters(s4, after="after_completion"), "gpu": counters(gpu)}
    for graph in r52["graphs"]:
        for mode in graph["scopes"]:
            name = f"r52/{graph['path']}/{mode['mode']}"
            metric[f"{name}/render_ms"] = summarize((sample["render_ms"] for sample in mode["samples"]), 60)
            work[name] = counters(mode)
    for graph in r53["graphs"]:
        for mode in graph["modes"]:
            for side in ("control", "shadowed"):
                name = f"r53/{graph['path']}/{mode['mode']}/{side}"
                metric[f"{name}/render_ms"] = summarize((sample[f"{side}_render_ms"] for sample in mode["samples"]), 60)
                work[name] = counters({"renderer_performance": mode["renderer_performance"][side]})
    metric["gpu/render_ms"] = summarize(gpu["samples_ms"], 120)
    return signature, metric, work


def frame_hashes(case, folder):
    root, env, editor, _, _, _ = case
    checked(editor, "--bench-scene", "S4-floor", folder, cwd=root, env=env)
    files = sorted(folder.glob("*.png"))
    require(len(files) == 32, "S4 must provide all 32 canonical camera-path images")
    return {file.name: sha(file) for file in files}


def compare(runs):
    result = {}
    for name in runs["baseline"][0]:
        result[name] = {}
        for stat in ("mean", "median", "p95"):
            baseline = [run[name][stat] for run in runs["baseline"]]
            candidate = [run[name][stat] for run in runs["candidate"]]
            spread = (max(baseline) - min(baseline)) / median(baseline) * 100
            change = (median(candidate) / median(baseline) - 1) * 100
            tolerance = max(5, spread * 2)
            result[name][stat] = {
                "baseline": baseline, "candidate": candidate, "baseline_spread_percent": spread,
                "change_percent": change, "tolerance_percent": tolerance,
                "verdict": "slower" if change > tolerance else "faster" if change < -tolerance else "within_tolerance",
            }
    return result


def compare_stock_plans(baseline, candidate_target, out):
    graph = Path("crates/render-vulkan/src/graph.rs")
    test = graph.with_name("stock_plan_tests.rs")
    shutil.copy2(ROOT / test, baseline / test)
    with (baseline / graph).open("a", encoding="utf-8", newline="\n") as source:
        source.write('\n#[cfg(test)]\n#[path = "stock_plan_tests.rs"]\nmod stock_plan_tests;\n')
    run_test = ["cargo", "test", "--offline", "--locked", "--release", "--target", TARGET,
                "-p", "module-engine-vulkan", "--lib", "--",
                "graph::stock_plan_tests::stock_passes_prepare_default_temporal_and_extended_plans", "--exact"]
    roots = {"baseline": (baseline, baseline / "target"), "candidate": (ROOT, candidate_target)}
    paths = {name: out / name / "stock-plans.json" for name in roots}
    for name, (root, target) in roots.items():
        paths[name].parent.mkdir(parents=True)
        env = dict(os.environ, CARGO_TARGET_DIR=str(target), MODULE_ENGINE_RESOURCE_ROOT=str(root),
                   MODULE_ENGINE_TEST_STOCK_PLAN_OUTPUT=str(paths[name]))
        checked(*run_test, cwd=root, env=env)
    first, second = paths["baseline"], paths["candidate"]
    expected, actual = read(first), read(second)
    require(len(expected["catalog"]) == 12 and len(expected["plans"]) == 6,
            "The code-derived stock catalog and plan inventory is incomplete")
    for key, value in expected.items():
        require(value.keys() == actual[key].keys(), f"Stock Vulkan {key} inventory differs")
        for scenario, snapshot in value.items():
            require(snapshot == actual[key][scenario], f"Stock Vulkan {key} differs in {scenario}")
    require(sha(first) == sha(second), "Stock plan snapshots differ")
    return {"sha256": sha(first), "catalog_entries": len(expected["catalog"]),
            "plan_scenarios": list(expected["plans"])}


def audit_r53_quality(sides, out, pixel_pairs, differences, signature):
    # Keep the accepted #114 control. A new diagnostic difference needs both
    # exact EXEs to reproduce all observed states. Scored frames stay exact,
    # including during the extra diagnostic runs.
    files = sorted({file for pair in differences for file in pair})
    seen = {side: {} for side in sides}
    for name in sides:
        for file in files:
            seen[name][file] = {"prewarm": sha(out / name / "prewarm" / file)}
            seen[name][file].update({f"run-{i}": pair[name][file] for i, pair in enumerate(pixel_pairs, 1)})

    def missing():
        needed = {file: {digest for captures in seen.values() for digest in captures[file].values()}
                  for file in files}
        if needed.get(R53_VARIANT) == R53_KNOWN_HASHES:
            del needed[R53_VARIANT]
        return {name: {file: sorted(states - set(captures[file].values()))
                       for file, states in needed.items()
                       if not states.issubset(captures[file].values())}
                for name, captures in seen.items()}

    for i in range(1, 5):
        remaining = missing()
        if not any(remaining.values()):
            break
        for name, missing_files in remaining.items():
            if not missing_files:
                continue
            root, env, editor, *_ = sides[name]
            phase = f"quality-repeat-{i}"
            folder = out / name / phase
            folder.mkdir()
            checked(editor, "--bench-scene", "R53-shadows", folder / "r53", cwd=root, env=env)
            report = read(folder / "r53/shadows-report.json")
            require(report["status"] == "passed" and all(report[key] == value for key, value in signature.items()),
                    f"R5.3 diagnostic retry changed the workload: {name}/{phase}")
            for file, digest in pixel_pairs[0][name].items():
                if file.startswith("r53/") and "-quality-" not in file:
                    require(sha(folder / file) == digest, f"Scored R5.3 retry pixels differ: {name}/{phase}/{file}")
            for file in files:
                seen[name][file][phase] = sha(folder / file)
    return {"observed": seen, "missing": missing()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline")
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("fixtures", type=Path)
    parser.add_argument("--compare-stock-plans", action="store_true")
    args = parser.parse_args()
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    base = subprocess.check_output(["git", "rev-parse", f"{args.baseline}^{{commit}}"], text=True).strip()
    require(base == args.baseline, "Supply the exact baseline commit")
    checked("git", "merge-base", "--is-ancestor", base, head)
    target = Path(os.environ["CARGO_TARGET_DIR"])
    target.mkdir(exist_ok=True)
    archive = target / "baseline.tar"
    baseline_root = target / "baseline-source"
    baseline_root.mkdir()
    checked("git", "archive", "--format=tar", f"--output={archive}", base)
    with tarfile.open(archive) as source:
        source.extractall(baseline_root, filter="data")
    out = args.artifacts.resolve()
    fixtures = args.fixtures.resolve()
    stock_plans = compare_stock_plans(baseline_root, target, out) if args.compare_stock_plans else None
    sides = {
        "baseline": prepare_side(baseline_root, baseline_root / "target", out / "baseline", fixtures),
        "candidate": prepare_side(ROOT, target, out / "candidate", fixtures),
    }
    require(sides["baseline"][4:] == sides["candidate"][4:], "The Sponza or crystal inputs differ")
    runs = {key: [] for key in sides}
    work = {key: [] for key in sides}
    warm_signatures = [summarize_run(benchmark(side, out / name / "prewarm"))[0]
                       for name, side in sides.items()]
    expected_signature = warm_signatures[0]
    require(warm_signatures[1] == expected_signature, "The two prewarm workloads differ")
    pixel_pairs = []
    quality_capture_differences = []
    for index in range(1, 6):
        order = tuple(sides) if index % 2 else tuple(reversed(sides))
        pixels = {}
        for name in order:
            path = out / name / f"run-{index}"
            reports = benchmark(sides[name], path)
            signature, metrics, counters_by_case = summarize_run(reports)
            require(expected_signature == signature, f"The benchmark conditions changed during {name} run {index}")
            runs[name].append(metrics)
            work[name].append(counters_by_case)
            comparisons = sorted((*path.glob("r52/*.png"), *path.glob("r53/*.png")))
            require(comparisons, "Missing R5.2/R5.3 images")
            pixels[name] = {file.relative_to(path).as_posix(): sha(file) for file in comparisons}
            if name == "candidate":
                for graph in reports["r53"]["graphs"]:
                    for capture in graph["quality_recording"]:
                        for variant in ("control", "shadowed"):
                            delta = counters({"renderer_performance": capture[variant]}, "before", "after")
                            require(delta["record_pipeline_key_cache_hits"] == 0 and
                                    delta["record_pipeline_key_computations"] > 0,
                                    f"An R5.3 quality capture reused a base key: {capture['camera']}/{variant}")
        require(pixels["baseline"].keys() == pixels["candidate"].keys(), f"Image inventory differs in pair {index}")
        mismatches = {file: {side: captures[file] for side, captures in pixels.items()}
                      for file, digest in pixels["baseline"].items() if digest != pixels["candidate"][file]}
        quality = {file: diff for file, diff in mismatches.items() if "r53/" in file and "-quality-" in file}
        require(mismatches.keys() == quality.keys(), f"Scored R5.2/R5.3 pixels differ in pair {index}: {mismatches}")
        quality_capture_differences.append(quality)
        pixel_pairs.append(pixels)
    s4_pixels = {key: frame_hashes(side, out / key / "s4-floor") for key, side in sides.items()}
    require(s4_pixels["baseline"] == s4_pixels["candidate"], "S4 fixed camera-path images differ")
    for run in work["candidate"]:
        require(run["s4"]["record_pipeline_key_cache_hits"] == 240 * 5 and
                run["s4"]["record_pipeline_key_computations"] == 0,
                "Stock S4 did not reuse every prepared key")
        for name, counts in run.items():
            if name.startswith("r53/") or name.startswith("r52/") and name.endswith("/256_points"):
                require(counts["record_pipeline_key_computations"] > 0 and counts["record_pipeline_key_cache_hits"] == 0,
                        f"{name} did not key its derived passes")
    shader_cache = {name: {file.name: sha(file) for file in sorted((side[0] / ".work/shader-cache").glob("*.spv"))}
                    for name, side in sides.items()}
    require(shader_cache["baseline"] and all(shader_cache["candidate"].get(name) == digest
            for name, digest in shader_cache["baseline"].items()), "An exercised baseline SPIR-V entry differs")
    timing = compare(runs)
    slower = [f"{stream}/{stat}" for stream, metrics in timing.items() for stat in ("mean", "p95")
              if metrics[stat]["verdict"] == "slower"]
    quality_audit = (audit_r53_quality(sides, out, pixel_pairs, quality_capture_differences, expected_signature["r53"])
                     if args.compare_stock_plans else None)
    write(out / "comparison.json", {
        "adapter": expected_signature["s4"]["adapter"], "conditions": expected_signature,
        "baseline": base, "baseline_archive_sha256": sha(archive), "head": head,
        "executable_hashes": {name: {file.name: sha(file) for file in side[2:4]} for name, side in sides.items()},
        "sponza_manifest_sha256": sides["baseline"][4], "crystal_sha256": sides["baseline"][5],
        "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
        "power_plan": subprocess.check_output(["powercfg", "/getactivescheme"], text=True, errors="replace").strip(),
        "comparison": timing, "timing_status": "over_tolerance" if slower else "passed", "over_tolerance": slower,
        "independent_prewarm_runs_per_side": 1, "renderer_performance": work,
        "s4_floor_pixels": s4_pixels["baseline"], "r52_r53_pixels_per_pair": pixel_pairs,
        "r53_quality_capture_differences": quality_capture_differences, "shader_cache_sha256": shader_cache,
        **({"stock_plans": stock_plans, "r53_quality_audit": quality_audit} if args.compare_stock_plans else {}),
    })
    if quality_audit is not None:
        require(not any(quality_audit["missing"].values()),
                f"Supplemental R5.3 difference did not reproduce on both EXEs: {quality_audit['missing']}")
    require(not slower, f"Timing means or p95 above measured tolerance: {', '.join(slower)}")


if __name__ == "__main__":
    main()

"""MF-6.6 paired Release comparison and offscreen renderer controls."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path.cwd()
sys.path.insert(0, str(ROOT / "scripts"))
from bench import SCENES, entry, run_compare, write_json
from mf_arpg_frame_s2 import mute_test_binary

BASELINE = "562181afecc471d63f506096976244e2987d9ac8"
CONTROLS = {
    "R52-lighting": "lighting-report.json",
    "R53-shadows": "shadows-report.json",
    "R55-temporal": "temporal-report.json",
}


def seed_sponza(source):
    manifest = json.loads((ROOT / "examples/bench/sponza/manifest.json").read_bytes())
    if source.name != manifest["commit"]:
        raise ValueError(f"Wrong Sponza fixture directory {source}")
    cache = ROOT / ".tools/bench-assets/sponza"
    cache.mkdir(parents=True, exist_ok=True)
    for item in manifest["files"]:
        name = item["path"]
        if Path(name).name != name or name.startswith("."):
            raise ValueError(f"Unsafe fixture path: {name}")
        if entry(source, name)["sha256"] != item["sha256"]:
            raise ValueError(f"Sponza fixture SHA-256 differs: {name}")
        shutil.copy2(source / name, cache / name)


def prepare_test_binary(root, series, side, env):
    target = mute_test_binary(root, series, side, env)
    # Both stock S1/S2 routes retain their fixture and input setup. Select the
    # existing uncapped Player preset only for these two disposable binaries.
    path = root / "crates/editor/src/bench/mod.rs"
    original = path.read_bytes()
    old = b"module_engine_player::run_benchmark_host(host, folder)"
    new = b"module_engine_player::ui::run_benchmark_with_pacing(host, folder, true)"
    if original.count(old) != 1:
        raise ValueError(f"Cannot identify the S1/S2 presentation entry point for {side}")
    path.write_bytes(original.replace(old, new))
    write_json(series / f"{side}-pacing-fixture.json", {
        "file": path.relative_to(root).as_posix(),
        "expected_pacing": "uncapped", "expected_present_mode": "Immediate",
        "before_sha256": hashlib.sha256(original).hexdigest(),
        "after_sha256": entry(root, path.relative_to(root).as_posix())["sha256"],
    })
    return target


def check_window_modes(series):
    results = []
    for raw_path in sorted(series.glob("**/run.json")):
        run = json.loads(raw_path.read_bytes())
        for scene, case in run["results"].items():
            raw = json.loads((raw_path.parent / case["raw_report"]).read_bytes()) if case["raw_report"] else {}
            game = scene in ("S1", "S2")
            window = raw.get("window_swapchain", {})
            passed = (case["status"] == "complete"
                      and raw.get("effective_present_mode") == "Immediate"
                      and case["signature"].get("vsync_requested") is False)
            if game:
                passed = (passed and raw.get("presentation_pacing") == "uncapped"
                          and raw.get("preset_output_valid") is True
                          and window.get("distinct_game_frames", 0) >= 2)
            results.append({
                "run": str(raw_path.relative_to(series)), "scene": scene, "passed": passed,
                "present_mode": raw.get("effective_present_mode"),
                "vsync_requested": case["signature"].get("vsync_requested"),
                "pacing": raw.get("presentation_pacing"), "window_distinct_game_frames": window.get("distinct_game_frames"),
                "adapter": raw.get("vulkan_device" if game else "adapter"),
            })
    write_json(series / "window-mode-evidence.json", {"runs": results})
    return bool(results) and all(row["passed"] for row in results)


def run_controls(series, sides):
    evidence = series / "controls"
    evidence.mkdir()
    results = []
    for scene, name in CONTROLS.items():
        rows = []
        for side, data in sides.items():
            root = data["root"]
            folder = evidence / f"{scene}-{side}"
            with (evidence / f"{scene}-{side}.log").open("wb") as log:
                result = subprocess.run(
                    [str(data["exe"]), "--bench-scene", scene, str(folder)],
                    cwd=root, env=data["env"], stdout=log, stderr=subprocess.STDOUT,
                    timeout=600, check=False,
                )
            report = json.loads((folder / name).read_bytes()) if (folder / name).is_file() else {}
            rows.append({
                "side": side, "exit_code": result.returncode, "adapter": report.get("adapter"),
                "reference_adapter": report.get("reference_adapter"),
                "report": str((folder / name).relative_to(series)),
                "fixture": report.get("fixture"), "resolution": report.get("resolution"),
            })
        base, candidate = rows
        matched = (all(row["exit_code"] == 0 for row in rows)
                   and all(base[key] is not None and base[key] == candidate[key]
                           for key in ("adapter", "fixture", "resolution"))
                   and bool(candidate["reference_adapter"]
                            and candidate["reference_adapter"] in candidate["adapter"]))
        images = []
        if matched:
            folders = [(series / row["report"]).parent for row in rows]
            for folder in folders:
                images.append({file.relative_to(folder).as_posix(): entry(folder, file.relative_to(folder).as_posix())["sha256"]
                               for file in folder.rglob("*.png")})
            matched = bool(images[0]) and images[0] == images[1]
        results.append({"scenario": scene, "passed": matched, "sides": rows, "png_sha256": images})
        print(f"{scene}: {'passed' if matched else 'failed'}", flush=True)
    negative = check_wrong_adapter(evidence, sides["candidate"], results[0]["sides"][1]["adapter"])
    windows = check_window_modes(series)
    write_json(evidence / "comparison.json", {
        "controls": results, "wrong_reference_adapter": negative, "window_modes_passed": windows,
    })
    return 0 if windows and negative["passed"] and all(result["passed"] for result in results) else 1


def check_wrong_adapter(evidence, candidate, actual):
    root = candidate["root"]
    config = root / "examples/bench/reference-gpu.json"
    original = config.read_bytes()
    wrong = "MF-6.6 unavailable reference adapter"
    log_path = evidence / "R52-wrong-reference.log"
    try:
        config.write_text(json.dumps({"adapter": wrong}), encoding="utf-8")
        with log_path.open("wb") as log:
            check = subprocess.run(
                [str(candidate["exe"]), "--bench-scene", "R52-lighting", str(evidence / "R52-wrong-reference")],
                cwd=root, env=candidate["env"], stdout=log, stderr=subprocess.STDOUT,
                timeout=90, check=False,
            )
    finally:
        config.write_bytes(original)
    log = log_path.read_text(encoding="utf-8", errors="replace")
    return {"passed": bool(check.returncode and actual and f"reference adapter '{wrong}'" in log
                           and f"selected '{actual}'" in log),
            "exit_code": check.returncode, "configured": wrong, "selected": actual,
            "log": log_path.name}


if __name__ == "__main__":
    fixture, series = (Path(argument).resolve() for argument in sys.argv[1:])
    seed_sponza(fixture)
    series.mkdir()
    raise SystemExit(run_compare(
        series, BASELINE, "HEAD", 5, list(SCENES), False, True,
        prepare_build=prepare_test_binary, after_compare=run_controls,
    ))

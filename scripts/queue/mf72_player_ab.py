"""Paired stock Release Player runs of the three accepted #141 S2 workloads."""
from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
from statistics import median
import struct
import subprocess
import sys
from tempfile import mkdtemp
import zipfile
import zlib

LOADS = ("sync", "survey", "mixed")
SIDES = ("base", "candidate")
TARGET = "x86_64-pc-windows-msvc"
FIXTURE_RECEIPT = "e48ddafe3a6fed19e375b694ec87c14ad5edd1bab5e0af086afc812bf64766cc"
REFERENCE_ADAPTER = "RTX 4080 SUPER"
VALIDATION_SHA256 = "7ec233b819c104205336e11e31eb7cef9ac5c18452610e4d6b636a551149c1d8"
SYNC_VALIDATION = "VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT"


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def run(argv, cwd, env, log, timeout):
    print(log.name, flush=True)
    with log.open("wb") as output:
        subprocess.run(argv, cwd=cwd, env=env, stdout=output, stderr=subprocess.STDOUT,
                       check=True, timeout=timeout)


def rgba_png(path):
    """Read the non-interlaced RGBA8 PNG produced by stock Player."""
    data = path.read_bytes()
    require(data.startswith(b"\x89PNG\r\n\x1a\n"), f"Invalid PNG: {path}")
    width, height, depth, mode, compression, filters, interlace = struct.unpack_from(">IIBBBBB", data, 16)
    require((depth, mode, compression, filters, interlace) == (8, 6, 0, 0, 0),
            f"Expected a non-interlaced RGBA8 capture: {path}")
    compressed = bytearray()
    offset = 8
    while offset < len(data):
        size, kind = struct.unpack_from(">I4s", data, offset)
        if kind == b"IDAT":
            compressed.extend(data[offset + 8:offset + 8 + size])
        offset += 12 + size
    raw = zlib.decompress(compressed)
    stride = width * 4
    require(len(raw) == height * (stride + 1), f"Invalid PNG rows: {path}")
    previous = bytearray(stride)
    result = bytearray()
    for offset in range(0, len(raw), stride + 1):
        mode = raw[offset]
        row = bytearray(raw[offset + 1:offset + 1 + stride])
        require(mode <= 4, f"Unknown PNG filter: {path}")
        for i in range(stride):
            left, up, diag = (row[i - 4] if i >= 4 else 0), previous[i], (previous[i - 4] if i >= 4 else 0)
            if mode == 1:
                row[i] = (row[i] + left) & 255
            elif mode == 2:
                row[i] = (row[i] + up) & 255
            elif mode == 3:
                row[i] = (row[i] + (left + up) // 2) & 255
            elif mode == 4:
                predictor = left + up - diag
                pa, pb, pc = abs(predictor - left), abs(predictor - up), abs(predictor - diag)
                value = left if pa <= pb and pa <= pc else up if pb <= pc else diag
                row[i] = (row[i] + value) & 255
        result.extend(row)
        previous = row
    return (width, height), result


def frame_difference(a, b):
    size, reference = rgba_png(a)
    actual_size, actual = rgba_png(b)
    require(size == actual_size, f"Frame dimensions differ: {a} / {b}")
    differences = [abs(x - y) for x, y in zip(reference, actual)]
    pixels = [max(differences[i:i + 4]) for i in range(0, len(differences), 4)]
    return {"pixels": len(pixels), "changed_pixels": sum(value > 0 for value in pixels),
            "pixels_over_one": sum(value > 1 for value in pixels),
            "maximum_channel_error": max(pixels), "mean_channel_error": sum(differences) / len(differences)}


def verified_manifest(package):
    manifest = read(package / "player.json")
    for name, sha in manifest["files"].items():
        require(digest(package / name) == sha, f"Seal mismatch: {package} / {name}")
    return manifest


def fixtures(archive, output):
    receipt_path = archive / "build.json"
    require(digest(receipt_path) == FIXTURE_RECEIPT, "Wrong accepted #141 export receipt")
    receipt = read(receipt_path)
    output.mkdir()
    result = {}
    for load in LOADS:
        reference = archive / "fixtures" / load
        target = output / load
        shutil.copytree(reference, target)
        record = receipt["cases"][load]
        package = archive / f"sealed-{load}"
        require(digest(package / "player.json") == record["manifest_sha256"]
                and digest(package / "Player.exe") == record["player_sha256"],
                f"Archived #141 seal or Player differs: {load}")
        accepted_seal = verified_manifest(package)["files"]
        identity = {
            "project.json": record["fixture_sha256"],
            "assignments.json": record["assignments_sha256"],
            **{name: sha for name, sha in accepted_seal.items() if name.startswith("assets/")},
        }
        actual_files = {p.relative_to(target).as_posix() for p in target.rglob("*") if p.is_file()}
        require(actual_files == identity.keys(), f"Fixture inventory differs: {load}")
        for name, sha in identity.items():
            require(digest(target / name) == sha, f"Fixture differs from #141: {load}/{name}")
        owners = read(target / "assignments.json")["owners"]
        require(len(owners) == len({item["owner"] for item in owners}) == 50,
                f"Wrong owner count: {load}")
        result[load] = identity
    return result


def build_side(source, target, fixture, output, dxc, prepare_fixtures=None):
    output.mkdir()
    temp = source / "t"
    temp.mkdir()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), MODULE_ENGINE_RESOURCE_ROOT=str(source),
               TEMP=str(temp), TMP=str(temp))
    run(["cargo", "build", "--offline", "--locked", "--release", "--target", TARGET,
         "-p", "module-engine-editor"], source, env, output / "build.log", 2100)
    editor = output / "Editor-exporter.exe"
    shutil.copy2(target / TARGET / "release" / "module-engine-editor.exe", editor)
    if prepare_fixtures is not None:
        prepare_fixtures(editor, env)
    record = {}
    for load in LOADS:
        package = output / load
        run([editor, "--export-game", fixture / load / "project.json", package],
            source, env, output / f"{load}-export.log", 1500)
        manifest = verified_manifest(package)

        # This application uses the seal and has no compiler available.
        test_env = dict(env, MODULE_ENGINE_DXC=str(output / "absent" / "dxc.exe"))
        del test_env["MODULE_ENGINE_RESOURCE_ROOT"]
        require(not Path(test_env["MODULE_ENGINE_DXC"]).exists(), "DXC expected absent")
        verify = output / f"{load}-verify"
        run([package / "Player.exe", "--verify-package", package, verify],
            package, test_env, output / f"{load}-verify.log", 150)
        report = read(verify / "player-verification.json")
        require(all(report[key] for key in ("authored_project_bytes_unchanged",
                    "exact_contract_lock_verified", "package_hashes_verified"))
                and not report["source_compilation"]
                and report["diagnostics"]["active_enemies"] == 50
                and REFERENCE_ADAPTER in report["device"], f"Invalid sealed Player proof: {load}")
        record[load] = {
            "seal": manifest, "manifest_sha256": digest(package / "player.json"),
            "frame_sha256": digest(verify / "player-frame.png"),
            "frame_stats": report["frame"]["stats"],
        }
    return {
        "exporter_sha256": digest(editor), "dxc_sha256": digest(dxc), "cases": record,
        "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
    }


def stats(values):
    values = sorted(values)
    require(bool(values) and all(math.isfinite(v) and v >= 0 for v in values),
            "Timing samples must be finite and nonnegative")
    return {"p50": median(values), "p95": values[math.ceil(len(values) * 0.95) - 1],
            "p99": values[math.ceil(len(values) * 0.99) - 1], "max": values[-1],
            "samples": len(values)}


def capture(path, profile, candidate):
    r = read(path)
    good_flags = ("complete", "preset_output_valid", "physical_resolution_met", "timing_data_valid")
    require(all(r[name] for name in good_flags)
            and r["presentation_transport"]["gpu_only_measured"]
            and r["vulkan_device"].startswith("Vulkan") and REFERENCE_ADAPTER in r["vulkan_device"]
            and r["gui_graphics"]["backend"] == "Vulkan"
            and REFERENCE_ADAPTER in r["gui_graphics"]["adapter_name"]
            and r["frame_profiling"] == profile and r["effective_present_mode"] == "Immediate"
            and not r["native_vsync_requested"] and r["presentation_pacing"] == "uncapped"
            and r["user_input_frames"] == r["error_frames"] == 0 and "input_replay" not in r
            and r["enemy_count_min"] == r["enemy_count_max"] == 50
            and set(r["game_status_samples"]) == {"Playing"}, f"Invalid Player run: {path}")
    audio = r["service_diagnostics_final"]["audio.wav"]
    require(audio["played"] > 0 and audio["rendered_blocks"] > 0 and not audio["output_error"],
            f"Quiet audio fixture failed: {path}")
    sim = r["simulation_progress"]
    dt = sim["fixed_step_seconds"]
    tempo = sim["game_seconds_per_wall_second"]
    samples = [s for s in r["window_swapchain"]["samples"] if s["new_game_frame"]]
    stamps = [s["since_start_ms"] for s in samples]
    intervals = [b - a for a, b in zip(stamps, stamps[1:])]
    ticks, times = r["simulation_tick_samples"], r["simulation_time_samples"]
    require(len(samples) >= 359 and all(s["pixels"] == [1920, 1080] for s in samples)
            and all(i > 0 for i in intervals)
            and abs(dt - 1 / 60) < 1e-9 and sim["ticks"] > 0 and 0.95 <= tempo <= 1.05
            and len(ticks) == len(times) >= 360
            and all(a <= b and abs((b - a) * dt - (t2 - t1)) < 1e-5
                    for a, b, t1, t2 in zip(ticks, ticks[1:], times, times[1:])),
            f"Invalid present or fixed-step trace: {path}")
    over = {str(hz): sum(value * hz > 1000 for value in intervals) for hz in (144, 60)}
    require(all(count == r["window_swapchain"]["new_frame_budgets"][f"over_{hz}fps_budget"]
                for hz, count in over.items()), f"Budget counters differ: {path}")
    result = {"frame": stats(intervals), "tempo": tempo, "over": over,
              "new_frames_per_simulation_tick": len(intervals) / sim["ticks"],
              "new_frames_per_second": len(intervals) * 1000 / sum(intervals)}
    if profile:
        timing = [s["timings"] for s in r["presentation_samples"] if s.get("timings")]
        render = ("cpu_extract_ms", "cpu_prepare_ms", "cpu_record_ms", "cpu_submit_ms")
        gpu = [t["gpu"] for t in timing if (t.get("gpu") or {}).get("status") == "available"]
        passes = [p["ms"] for g in gpu for p in g["passes"]
                  if p["id"] == "GPU skinning" and not p["bypassed"]]
        require(bool(passes) == candidate, f"Skinning timestamp path differs: {path}")
        result.update(
            game_cpu=stats(t["cpu_tick_ms"] for t in timing if t.get("cpu_tick_ms") is not None),
            render_cpu=stats(sum(t[k] for k in render) for t in timing
                             if all(t.get(k) is not None for k in render)),
            render_prepare=stats(t["cpu_prepare_ms"] for t in timing if t.get("cpu_prepare_ms") is not None),
            gpu=stats(g["graph_ms"] for g in gpu),
            skinning=stats(passes) if passes else None,
        )
    return result


def paired_runs(output):
    env = dict(os.environ, MODULE_ENGINE_DXC=str(output / "unavailable" / "dxc.exe"),
               MODULE_ENGINE_GUI_VSYNC="off", MODULE_ENGINE_BENCHMARK_ARM="automatic",
               MODULE_ENGINE_BENCHMARK_FRAMES="360")
    env.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
    runs = {load: {side: [] for side in SIDES} for load in LOADS}
    for profile, rounds in [(False, 4), (True, 2)]:
        env["MODULE_ENGINE_BENCHMARK_PROFILING"] = "on" if profile else "off"
        mode = "profile" if profile else "ordinary"
        for i in range(rounds):
            for load in (LOADS if i % 2 == 0 else LOADS[::-1]):
                for side in (SIDES if i % 2 == 0 else SIDES[::-1]):
                    package = output / side / load
                    folder = output / f"{load}-{mode}-{i + 1}" / side
                    folder.mkdir(parents=True)
                    print(f"{load} {mode} {i + 1} {side}", flush=True)
                    run([package / "Player.exe", "--benchmark-preset", folder,
                         "--state-root", folder / "state"], package, env, folder / "player.log", 150)
                    runs[load][side].append(capture(folder / "native-frame-report.json",
                                                   profile, side == "candidate"))
    return runs


def aggregate(runs):
    metrics = {}
    for load, sides in runs.items():
        metrics[load] = {}
        for side, rows in sides.items():
            values = {}
            for metric in ("frame", "game_cpu", "render_cpu", "render_prepare", "gpu", "skinning"):
                sample = [row[metric] for row in (rows[:4] if metric == "frame" else rows[4:])
                          if row[metric] is not None]
                if sample:
                    p50, p95 = ([s[p] for s in sample] for p in ("p50", "p95"))
                    values[metric] = {"p50": median(p50), "p95": median(p95),
                                      "p50_range": [min(p50), max(p50)],
                                      "p95_range": [min(p95), max(p95)],
                                      "p50_spread": (max(p50) - min(p50)) / median(p50)}
            over = Counter()
            for row in rows[:4]:
                over.update(row["over"])
            values["budgets"] = {"counts": dict(over), "intervals": sum(r["frame"]["samples"] for r in rows[:4])}
            metrics[load][side] = values
    return metrics


def expose_baseline_prepare_time(source):
    """Copy the profiling field onto the baseline without changing measured work."""
    manifest_path = source / ".module-engine-package.json"
    manifest = read(manifest_path)
    changes = {
        "crates/engine-core/src/render.rs": [
            ("    pub cpu_extract_ms: Option<f64>,",
             '    pub cpu_extract_ms: Option<f64>,\n'
             '    #[serde(skip_serializing_if = "Option::is_none")]\n'
             '    pub cpu_prepare_ms: Option<f64>,'),
        ],
        "crates/render-vulkan/src/profiling.rs": [
            ("    pub record_ms: f64,", "    pub prepare_ms: f64,\n    pub record_ms: f64,"),
            ("            cpu_record_ms: Some(self.record_ms),",
             "            cpu_prepare_ms: Some(self.prepare_ms),\n"
             "            cpu_record_ms: Some(self.record_ms),"),
        ],
        "crates/render-vulkan/src/vulkan.rs": [
            ("            record_ms: frame_work.cpu_record_ms,",
             "            prepare_ms: frame_work.cpu_prepare_ms,\n"
             "            record_ms: frame_work.cpu_record_ms,"),
        ],
    }
    record = {}
    for name, substitutions in changes.items():
        path = source / name
        before = digest(path)
        require(manifest["files"][name] == before, f"Baseline Full pin differs: {name}")
        data = path.read_bytes()
        for old, new in substitutions:
            original, patched = old.encode(), new.encode()
            require(data.count(original) == 1, f"Baseline timing instrumentation differs: {name}")
            data = data.replace(original, patched)
        path.write_bytes(data)
        after = digest(path)
        manifest["files"][name] = after
        record[name] = {"before": before, "after": after}
    old_manifest = digest(manifest_path)
    write(manifest_path, manifest)
    record[manifest_path.name] = {"before": old_manifest, "after": digest(manifest_path)}
    return record


def verify_skinned_shadows(source, base_source, base_target, output, layer_archive):
    env = dict(os.environ, VK_LAYER_ENABLES=SYNC_VALIDATION, VK_LOADER_DEBUG="layer")
    env.pop("VK_LAYER_DISABLES", None)
    layer = None
    baseline = None
    if layer_archive.is_file():
        require(digest(layer_archive) == VALIDATION_SHA256, "Wrong Khronos validation archive")
        layer = output / "validation"
        layer.mkdir()
        names = ("VkLayer_khronos_validation.json", "VkLayer_khronos_validation.dll")
        with zipfile.ZipFile(layer_archive) as bundle:
            for name in names:
                (layer / name).write_bytes(bundle.read(name))
        env["VK_LAYER_PATH"] = str(layer)

        # Establish the stock shader diagnostic on the same device and layer,
        # without changing either the device feature set or the stock shaders.
        control = output / "baseline-core-validation.log"
        base_env = dict(env, CARGO_TARGET_DIR=str(base_target))
        returncode = 0
        try:
            run(["cargo", "test", "--offline", "--locked", "-p", "module-engine-vulkan",
                 "--lib", "shadow_atlas_projects_all_light_types_and_reuses_unchanged_tiles",
                 "--", "--nocapture", "--test-threads=1"], base_source, base_env, control, 1100)
        except subprocess.CalledProcessError as error:
            returncode = error.returncode
        message = control.read_text(encoding="utf-8", errors="replace")
        errors = [line for line in message.splitlines() if "Vulkan validation ERROR:" in line]
        known = bool(errors) and all("DemoteToHelperInvocation" in line or
                                     "This VUID has now been reported" in line for line in errors)
        require("validation=active" in message and "SYNC-HAZARD" not in message
                and ((returncode == 0 and not errors and "1 passed" in message)
                     or (returncode == 101 and known and "Vulkan validation reported errors" in message)),
                f"Unexpected baseline validation result: {control}")
        baseline = {"core_validation_errors": len(errors), "stock_demote_diagnostic": known,
                    "exit_code": returncode, "log": control.name}

    # This test measures synchronization. Keep the separate stock core
    # diagnostics above available even when the installed DXC emits Demote.
    env["VK_LAYER_DISABLES"] = "VK_VALIDATION_FEATURE_DISABLE_CORE_CHECKS_EXT"
    log = output / "skin-pool-validation.log"
    run(["cargo", "test", "--offline", "--locked", "-p", "module-engine-vulkan",
         "--lib", "skin_pool_tracks_pose_edits_in_culling_and_shadows", "--",
         "--nocapture", "--test-threads=1"], source, env, log, 1100)
    evidence = log.read_text(encoding="utf-8", errors="replace")
    require("1 passed" in evidence and "skin pool parity passed" in evidence
            and REFERENCE_ADAPTER in evidence and "Vulkan validation ERROR" not in evidence
            and "SYNC-HAZARD" not in evidence, f"Hardware shadow or synchronization failure: {log}")
    active = "validation=active" in evidence
    if layer:
        require(active, f"The pinned Khronos validation layer did not load: {log}")
    return {"hardware_pose_parity": True, "validation_layer_active": active,
            "synchronization_validation_setting": SYNC_VALIDATION,
            "core_checks_separate": True, "baseline_validation": baseline,
            "khronos_archive_sha256": VALIDATION_SHA256 if layer else None,
            "log": log.name}

def main():
    output, queue_root = (Path(arg).resolve() for arg in sys.argv[1:])
    candidate = Path.cwd()
    head = git("rev-parse", "HEAD")
    base = git("merge-base", head, "refs/remotes/origin/main")

    # Keep both nested MSVC targets and their subprocess TEMP paths short.
    # Archive exact commits into equal-length, private directories for this job.
    jobs = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"])
    jobs.mkdir(exist_ok=True)
    work = Path(mkdtemp(prefix="mf72-", dir=jobs))
    sources = {}
    for side, name, commit in zip(SIDES, ("a", "b"), (base, head)):
        archive = work / f"{name}.zip"
        git("archive", "--format=zip", f"--output={archive}", commit)
        sources[side] = work / name
        with zipfile.ZipFile(archive) as zipped:
            zipped.extractall(sources[side])
    instrumentation = expose_baseline_prepare_time(sources["base"])
    write(output / "build-environment.json", {
        "base": base, "head": head, "source_roots": {side: str(root) for side, root in sources.items()},
        "base_profile_field": instrumentation,
        "archive_sha256": {side: digest(work / f"{name}.zip") for side, name in zip(SIDES, ("a", "b"))},
    })
    inputs = fixtures(queue_root / "results" / "504" / "artifacts", output / "fixtures")
    parity = verify_skinned_shadows(candidate, sources["base"], work / "a-target", output,
                                     queue_root / "fixtures" / "mf72" / "Validation_Layers_Windows_64.zip")
    write(output / "parity.json", parity)
    dxc = Path(os.environ["MODULE_ENGINE_DXC"])
    base_record = build_side(sources["base"], work / "a-target", output / "fixtures", output / "base", dxc)
    head_record = build_side(sources["candidate"], work / "b-target", output / "fixtures", output / "candidate", dxc)
    comparisons = {}
    for load in LOADS:
        a, b = (record["cases"][load] for record in (base_record, head_record))
        a_seal, b_seal = (case["seal"] for case in (a, b))
        def payload(files):
            return {name: sha for name, sha in files.items()
                    if name != "Player.exe" and not name.startswith(".spirv/")}
        require(a_seal["native_features"] == b_seal["native_features"]
                and a_seal["files"]["Player.exe"] != b_seal["files"]["Player.exe"]
                and payload(a_seal["files"]) == payload(b_seal["files"]),
                f"A/B source asset, settings or feature mismatch: {load}")
        shader_a, shader_b = ({n: sha for n, sha in s["files"].items() if n.startswith(".spirv/")}
                              for s in (a_seal, b_seal))
        require(shader_a.items() <= shader_b.items() and len(shader_b) == len(shader_a) + 2,
                f"Unexpected sealed shader delta: {load}")
        comparisons[load] = {"identical_frame": a["frame_sha256"] == b["frame_sha256"],
                             "stats_match": a["frame_stats"] == b["frame_stats"],
                             "pixels": frame_difference(*(output / side / f"{load}-verify" /
                                                            "player-frame.png" for side in SIDES))}
    protocol = {"base": base, "head": head, "target": TARGET, "fixtures": inputs,
                "builds": dict(zip(SIDES, (base_record, head_record))),
                "baseline_profile_field": instrumentation, "parity": parity,
                "sealed_frame_comparison": comparisons, "ordinary_rounds": 4, "profile_rounds": 2}
    write(output / "protocol.json", protocol)
    require(base_record["rustc"] == head_record["rustc"] and
            base_record["dxc_sha256"] == head_record["dxc_sha256"], "Build toolchain mismatch")
    runs = paired_runs(output)
    write(output / "comparison.json", {"metrics": aggregate(runs), "runs": runs})
    for side in SIDES:
        for load in LOADS:
            package = output / side / load
            record = protocol["builds"][side]["cases"][load]
            require(record["seal"] == verified_manifest(package)
                    and record["manifest_sha256"] == digest(package / "player.json"),
                    f"Seal changed during runs: {package}")


if __name__ == "__main__":
    main()

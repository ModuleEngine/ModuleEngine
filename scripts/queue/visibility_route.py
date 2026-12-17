"""Immutable, sequential renderer route; large sources/builds/artifacts stay on E:."""
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import zipfile

FOX_SHA = "d97044e701822bac5a62696459b27d7b375aada5de8574ed4362edbba94771f7"
PLANNED_SAMPLES = {"opaque": range(13), "mixed": range(13), "mask": (0, 3, 6, 9),
                   "blend": (0, 3, 6, 9), "single_sided": (0, 3, 6, 9), "zero": (0,)}


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def other_reserve_bytes(config):
    gib = config.get("other_tasks_reserve_gib", 16)
    if type(gib) is not int or gib < 12:
        raise ValueError("other_tasks_reserve_gib must be an integer of at least 12")
    return gib * 1024**3


def required_space_reserve(config, used_bytes, image_bytes=0):
    """Default to the full stage allowance; explicit estimates retain CAS+overhead."""
    other = other_reserve_bytes(config)
    remaining = max(0, 10 * 1024**3 - used_bytes)
    estimate = config.get("additional_stage_reserve_bytes")
    if "additional_stage_reserve_bytes" in config:
        minimum = max(0, 3 * 1024**3 - image_bytes) + 1024**3
        if type(estimate) is not int or estimate < minimum or estimate > remaining:
            raise ValueError("additional_stage_reserve_bytes must cover remaining shared CAS plus 1 GiB overhead and fit stage limit")
        remaining = estimate
    return other + remaining


def summarize(result, allow_visual_failure=False):
    """Missing evidence remains inapplicable; no timing threshold is introduced."""
    if result.get("schema") != "visibility-route-v1":
        raise ValueError("unknown result schema")
    records = result["records"]
    keys = {(r["variant"], r["sample"]["sample_index"], r["round"], r["requested_mode"]) for r in records}
    expected = {(v, i, n, m) for v, indices in PLANNED_SAMPLES.items() for i in indices
                for n in range(3) for m in ("off", "frustum", "hi_z")}
    if keys != expected or len(records) != len(keys):
        raise ValueError("incomplete or duplicate route/mode index")
    rows = []
    for record in records:
        samples = record["samples"]
        differences = record.get("different_pixel_samples")
        if (len(samples) != 12 or not isinstance(differences, list) or len(differences) != 12
                or (not allow_visual_failure and (any(value != 0 for value in differences) or record["different_pixels_from_off"] != 0))):
            raise ValueError("missing timing rows or pixel mismatch")
        work = samples[-1]["work"]
        stats = work.get("culling_stats")
        for row in samples:
            if row["work"].get("culling_mode") != work.get("culling_mode"):
                raise ValueError("actual culling mode changed within one static sample")
            if row["work"].get("culling_stats") != stats:
                raise ValueError("culling counters changed within one static sample")
            counters = row["work"].get("culling_stats")
            if counters and (any(not isinstance(counters[k], int) or counters[k] < 0 for k in ("frustum_candidates", "occluders", "visible"))
                             or counters["visible"] > counters["frustum_candidates"]
                             or counters["occluders"] > counters["frustum_candidates"]):
                raise ValueError("invalid culling counters")
        requested = record["requested_mode"]
        actual = work.get("culling_mode") or "off"
        eligible = requested == "hi_z" and actual == "hi_z" and stats is not None
        removed = stats["frustum_candidates"] - stats["visible"] if stats else None
        if record["variant"] == "zero" and stats and (stats["frustum_candidates"] == 0 or removed != 0):
            raise ValueError("zero-removal control lacks visible candidates or rejects an object")
        reason = ("actual Hi-Z with counter readback" if eligible else
                  "no resident geometry; inspect active pass/device compatibility" if requested != "off" and not work["resident_scene"] else
                  "requested Hi-Z fell back; scene/material/device preconditions absent" if requested == "hi_z" else
                  "reference mode; not an occlusion-benefit observation")
        gpu = [s["timings"]["gpu"]["graph_ms"] for s in samples
               if s.get("timings") and isinstance(s["timings"].get("gpu"), dict)
               and s["timings"]["gpu"].get("status") == "available"]
        rows.append({"variant": record["variant"], "sample": record["sample"], "round": record["round"],
                     "actual_camera": record.get("actual_camera"),
                     "requested_mode": requested, "actual_mode": actual, "occlusion_eligible": eligible,
                     "reason": reason, "counters": stats, "additional_objects_removed": removed,
                     "benefit_observation": "reference_or_fallback" if not eligible else
                     "zero_removal_control" if record["variant"] == "zero" else
                     "additional_objects_rejected" if removed else "no_additional_rejection; investigate verified overlap",
                     "scene_objects": record["scene_objects"], "eligible_depth_seed_objects": record["eligible_depth_seed_objects"],
                     "seed_draw_calls": work["occluder_draw_calls"], "scene_draw_calls": work["scene_draw_calls"],
                     "resident_scene": work["resident_scene"],
                     "source_reported_hiz_fallback_reason": work.get("hiz_fallback_reason"),
                     "source_reported_depth_seed_eligible_objects": work.get("depth_seed_eligible_objects"),
                     "recorded_pass_ids": [p["id"] for p in samples[-1]["timings"]["gpu"]["passes"]]
                     if samples[-1].get("timings") and isinstance(samples[-1]["timings"].get("gpu"), dict)
                     and samples[-1]["timings"]["gpu"].get("status") == "available" else [],
                     "gpu_graph_ms": gpu, "cpu_record_ms": [s["work"]["cpu_record_ms"] for s in samples],
                     "gpu_timing_eligible": len(gpu) == len(samples),
                     "synchronous_readback_ms": [s["synchronous_ms"] for s in samples],
                     "rgba_sha256": record["rgba_sha256"], "image": record["image"]})
    animation = {}
    for variant in ("opaque", "mixed"):
        selected = [r for r in records if r["variant"] == variant and r["round"] == 0 and r["requested_mode"] == "off"]
        owners = {str(1000 + i) for i in range(6)}
        if any(set(r.get("pose_hashes", {})) != owners for r in selected):
            raise ValueError("missing animated-owner pose evidence")
        counts = {owner: len({r["pose_hashes"][owner] for r in selected}) for owner in owners}
        late_counts = {owner: len({r["pose_hashes"][owner] for r in selected if r["sample"]["tick"] >= 330}) for owner in owners}
        if any(count < 2 for count in list(counts.values()) + list(late_counts.values())):
            raise ValueError("animation did not continue across the recorded route")
        animation[variant] = {"unique_pose_hashes": counts, "unique_pose_hashes_after_tick329": late_counts}
    return {"scope": "diagnostic renderer only; timings are not Player FPS acceptance", "rows": rows,
            "animation_evidence": animation}


def main():
    out = Path(sys.argv[1]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    root = Path.cwd()
    probe_bytes = subprocess.check_output(["git", "show", "HEAD:scripts/queue/visibility_probe.rs"])
    route_bytes = subprocess.check_output(["git", "show", "HEAD:examples/bench/visibility/camera-route-v1.json"])
    if len(sys.argv) > 2:
        config_path = Path(sys.argv[2]).resolve()
        config = json.loads(config_path.read_text())
        fox = (config_path.parent / config["fox"]).resolve()
    else:
        config = {"runs": [{"label": "current", "revision": "HEAD"}], "fox_sha256": FOX_SHA}
        fox = out.parents[3] / "fixtures/visibility-route/Fox.glb"
    expected_fox = config["fox_sha256"]
    configured_reserve = other_reserve_bytes(config)
    stage = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]) / "visibility"
    run = stage / "runs" / out.parent.parent.name
    if run.exists():
        raise RuntimeError("stage already exists; preserve prior evidence")
    stage.mkdir(parents=True, exist_ok=True)
    free = shutil.disk_usage(stage).free
    if free < 12 * 1024**3:
        raise RuntimeError(f"need 12 GiB free including 10 GiB maximum own budget; got {free}")
    if digest(fox) != expected_fox:
        raise RuntimeError("Fox input pin differs")
    run.mkdir(parents=True)
    input_dir = run / "input"
    input_dir.mkdir()
    retained_fox = input_dir / "Fox.glb"
    shutil.copy2(fox, retained_fox)
    if digest(retained_fox) != expected_fox:
        raise RuntimeError("retained Fox input differs")
    fox = retained_fox
    temp = run / "temp"
    temp.mkdir()
    env = dict(os.environ, TEMP=str(temp), TMP=str(temp), CARGO_INCREMENTAL="0")
    evidence = {"probe_sha256": hashlib.sha256(probe_bytes).hexdigest(),
                "camera_route_sha256": hashlib.sha256(route_bytes).hexdigest(),
                "fox_sha256": expected_fox, "free_before": free,
                "other_tasks_reserve_bytes": configured_reserve, "stage_limit_bytes": 10 * 1024**3, "runs": []}
    evidence.update(image_archive=str(stage / "images"), image_limit_bytes=3*1024**3,
                    additional_stage_reserve_bytes=config.get("additional_stage_reserve_bytes"),space_checks=[])
    completed = []
    visual_failed=False
    for item in config["runs"]:
        used=sum(p.stat().st_size for p in stage.rglob("*") if p.is_file())
        image_used=sum(p.stat().st_size for p in (stage/"images").rglob("*") if p.is_file())
        reserve=required_space_reserve(config, used, image_used)
        available=shutil.disk_usage(stage).free
        evidence["space_checks"].append(dict(used_bytes=used,image_bytes=image_used,required_bytes=reserve,available_bytes=available))
        (out / "evidence.json").write_text(json.dumps(evidence, indent=2))
        if available<reserve:
            raise RuntimeError(f"insufficient E: reserve before build: available={available}, required={reserve}")
        label = item["label"]
        if not label.isascii() or not label.isalnum():
            raise ValueError("run label must be ASCII alphanumeric")
        revision = subprocess.check_output(["git", "rev-parse", "--verify", "--end-of-options", item["revision"] + "^{commit}"], text=True).strip()
        tree = subprocess.check_output(["git", "rev-parse", revision + "^{tree}"], text=True).strip()
        if item.get("tree") and item["tree"] != tree:
            raise RuntimeError("configured source tree differs")
        target = stage / "target" / label
        env["CARGO_TARGET_DIR"] = str(target)
        source = run / label / "source"
        source.mkdir(parents=True)
        archive = subprocess.check_output(["git", "archive", "--format=zip", revision])
        with zipfile.ZipFile(io.BytesIO(archive)) as bundle:
            bundle.extractall(source)
        probe = "crates/render-vulkan/examples/visibility_route.rs"
        (source / probe).write_bytes(probe_bytes)
        route = "examples/bench/visibility/camera-route-v1.json"
        (source / route).parent.mkdir(parents=True, exist_ok=True)
        (source / route).write_bytes(route_bytes)
        env["MODULE_ENGINE_RESOURCE_ROOT"] = str(source)
        command = ["cargo", "build", "--offline", "--locked", "--release", "--target", "x86_64-pc-windows-msvc",
                   "-p", "module-engine-vulkan", "--features", "module-engine-content/gltf-playback", "--example", "visibility_route"]
        entry = {"label": label, "revision": revision, "tree": tree, "archive_sha256": hashlib.sha256(archive).hexdigest(),
                 "source": str(source), "target": str(target), "build_command": command,
                 "build_log": str(run / label / "build.log"), "execution_log": str(run / label / "execution.log")}
        evidence["runs"].append(entry)
        (out / "evidence.json").write_text(json.dumps(evidence, indent=2))
        with (run / label / "build.log").open("w", encoding="utf-8") as log:
            print(json.dumps({"label": label, "revision": revision, "build": command, "source": str(source)}), flush=True)
            subprocess.run(command, cwd=source, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
        exe = target / "x86_64-pc-windows-msvc/release/examples/visibility_route.exe"
        saved = run / label / "visibility_route.exe"
        shutil.copy2(exe, saved)
        if digest(exe) != digest(saved):
            raise RuntimeError("saved EXE mismatch")
        result_dir = run / label / "results"
        command = [str(saved), str(result_dir), str(fox), str(stage / "images")]
        with (run / label / "execution.log").open("w", encoding="utf-8") as log:
            status = subprocess.run(command, cwd=source, env=env, stdout=log, stderr=subprocess.STDOUT).returncode
        entry.update(exe=str(saved), exe_sha256=digest(saved), command=command, exit_code=status, results=str(result_dir))
        (out / "evidence.json").write_text(json.dumps(evidence, indent=2))
        if status and not (result_dir / "result.json").exists():
            raise RuntimeError(f"{label} probe failed, exact logs retained at {run / label}")
        refusal = subprocess.run(command, cwd=source, env=env, capture_output=True, text=True)
        (run / label / "existing-output-refusal.log").write_text(refusal.stdout + refusal.stderr)
        if refusal.returncode == 0 or "output must be a new directory" not in refusal.stderr:
            raise RuntimeError("existing output directory was not rejected before rendering")
        entry["existing_output_refused"] = True
        result = json.loads((result_dir / "result.json").read_text())
        if status and (status!=1 or result.get("pixels_equal") is not False):
            raise RuntimeError("nonvisual probe failure; stop invalid execution")
        visual_failed |= result.get("pixels_equal") is not True
        if digest(fox) != expected_fox:
            raise RuntimeError("actual Fox input changed during run")
        entry.update(adapter=result["adapter"], resolution=result["size"], result_sha256=digest(result_dir / "result.json"))
        (out / "evidence.json").write_text(json.dumps(evidence, indent=2))
        if config.get("expected_adapter") and config["expected_adapter"] not in result["adapter"]:
            raise RuntimeError("actual Vulkan adapter differs from configured expectation")
        summary = summarize(result, allow_visual_failure=True)
        summary["visual_passed"]=result.get("pixels_equal") is True
        completed.append(result)
        (out / f"{label}-summary.json").write_text(json.dumps(summary, indent=2))
        used = sum(p.stat().st_size for p in stage.rglob("*") if p.is_file())
        evidence["stage_bytes"] = used
        if used > 10 * 1024**3:
            raise RuntimeError(f"own stage budget exceeded ({used}); retain evidence, do not start next run")
    evidence["free_after"] = shutil.disk_usage(stage).free
    (out / "evidence.json").write_text(json.dumps(evidence, indent=2))
    if len(completed) == 2:
        def hashes(result):
            return {(r["variant"], r["sample"]["sample_index"], r["round"], r["requested_mode"]): r["rgba_sha256"]
                    for r in result["records"]}
        before, after = map(hashes, completed)
        if before.keys() != after.keys():
            raise ValueError("paired output index differs")
        differences = [{"key": key, "before": value, "after": after[key]} for key, value in before.items() if value != after[key]]
        (out / "paired-images.json").write_text(json.dumps({"comparisons": len(before), "differences": differences}, indent=2))
        visual_failed |= bool(differences)
        def sets(result):
            values={}
            for row in result["records"]:
                key=f"{row['variant']}:{row['sample']['sample_index']}:{row['requested_mode']}"
                values.setdefault(key,set()).update(row["frame_images"])
            return values
        left,right=map(sets,completed)
        (out / "image-sets.json").write_text(json.dumps({key:{"a":sorted(left[key]),"b":sorted(right[key]),
            "a_only":sorted(left[key]-right[key]),"b_only":sorted(right[key]-left[key]),
            "a_stable":len(left[key])==1,"b_stable":len(right[key])==1} for key in left},indent=2))
    if visual_failed:
        raise ValueError("visual criterion failed; both valid executions and timing/counters retained")


if __name__ == "__main__":
    main()

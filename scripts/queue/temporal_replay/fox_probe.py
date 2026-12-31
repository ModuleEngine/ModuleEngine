"""Executable local-only diagnostic for a coordinator-owned serialized queue route.

Import run(repo, output, env, packages) once per side, then compare(a, b, summary).
No work happens on import. Only run() builds/executes, under its caller's Pueue slot.
"""
from collections import Counter, defaultdict
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import zlib

HERE = Path(__file__).resolve().parent
TARGET = "x86_64-pc-windows-msvc"
CAPTURES = (60, 240, 315, 328, 329, 330, 331, 360, 390, 419, 450)
INTERVALS = ((1, 60), (60, 240), (240, 315), (315, 328), (328, 331),
             (331, 360), (360, 390), (390, 419), (419, 450))
EXAMPLE = "fox_followup_probe"
FOX_SHA = "f31cd2707ebc514fef0e73661fc6a252e90d13c95aead7ec92cfeeb3986e698f"
TRACE_TAGS = ("ME_FOX_STAGE", "ME_FOX_POSE", "ME_FOX_PASS", "ME_FOX_COMPLETE", "ME_FOX_CULLING")



def require(ok, why):
    if not ok:
        raise ValueError(why)


def read(path):
    return json.loads(Path(path).read_text(encoding="utf-8-sig"))


def write(path, data):
    Path(path).write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def sha(path):
    result = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""): result.update(block)
    return result.hexdigest()


def once(text, old, new):
    require(text.count(old) == 1, f"Diagnostic anchor not unique ({text.count(old)}): {old[:110]!r}")
    return text.replace(old, new, 1)


POSE_OLD = '''                    (solver.solve)(&rig.pose, snapshot.time, parameters)
                        .map_err(|error| format!("Model {path}: {error}"))?
                        .map(|pose| (rig, pose))'''
POSE_NEW = '''                    let solved = (solver.solve)(&rig.pose, snapshot.time, parameters)
                        .map_err(|error| format!("Model {path}: {error}"))?;
                    if std::env::var_os("MODULE_ENGINE_FOX_PROBE").is_some()
                        && path == "assets/models/Fox.glb"
                    {
                        let locals_hash = solved.as_ref().map(|locals| {
                            let mut a = 0xcbf29ce484222325_u64;
                            let mut b = 0x84222325cbf29ce4_u64;
                            for value in locals.iter().flatten().flatten() {
                                for byte in value.to_bits().to_le_bytes() {
                                    a = (a ^ u64::from(byte)).wrapping_mul(0x100000001b3);
                                    b = (b ^ u64::from(byte)).rotate_left(7).wrapping_mul(0x9e3779b185ebca87);
                                }
                            }
                            format!("{a:016x}{b:016x}")
                        });
                        let clip = parameters.get("clip").and_then(serde_json::Value::as_u64)
                            .and_then(|index| rig.pose.clips.get(index as usize));
                        eprintln!("ME_FOX_POSE {}", serde_json::json!({
                            "owner":item.id,"time":snapshot.time,"defer_skin":defer_skin,
                            "solver":solver.id,"version":solver.version,"parameters":parameters,
                            "clip_name":clip.and_then(|clip|clip.name.as_deref()),
                            "clip_duration":clip.map(|clip|clip.duration),"locals_hash":locals_hash,
                            "joints":solved.as_ref().map(Vec::len)
                        }));
                    }
                    solved.map(|pose| (rig, pose))'''

PASS_ANCHOR = "            let pipeline = &self.pipelines[key.as_ref()];"
PASS_NEW = '''            if std::env::var_os("MODULE_ENGINE_FOX_PROBE").is_some() {
                eprintln!("ME_FOX_PASS {}", serde_json::json!({
                    "serial":serial,"id":pass.id,"module":pass.module,
                    "role":format!("{:?}",pass.role()),"entry":pass.manifest.entry,
                    "enabled":enabled,"temporal":pass.uses_temporal_history(),
                    "pipeline_key":key.as_ref(),
                    "source_json_sha256":module_engine_core::canonical_contract_hash(&pass.source)
                        .expect("Diagnostic shader source hash")
                }));
            }
''' + PASS_ANCHOR

COMPLETE_OLD = '''        self.last_frame_work = Some(frame_work);
        let staging = flight'''
COMPLETE_NEW = '''        self.last_frame_work = Some(frame_work);
        if std::env::var_os("MODULE_ENGINE_FOX_PROBE").is_some() {
            eprintln!("ME_FOX_COMPLETE {}", serde_json::json!({
                "serial":serial,"width":width,"height":height,"direct":direct,
                "work":frame_work,"temporal_enabled":temporal_enabled
            }));
        }
        let staging = flight'''

CULLING_ANCHOR = "        let mut scene_culling = if"
CULLING_TRACE = '''        if std::env::var_os("MODULE_ENGINE_FOX_PROBE").is_some() {
            let pbr = scene.items.iter().filter_map(|item| item.material.pbr.as_ref());
            eprintln!("ME_FOX_CULLING {}", serde_json::json!({
                "trace_schema":2,"source_variant":"@VARIANT@","serial":serial,
                "requested":self.culling_mode,"temporal_frame":temporal_frame.is_some(),
                "opaque_depth_seed":opaque_depth_seed,"has_surfaces":has_surfaces,"has_blend":has_blend,
                "resident_scene":resident.is_some(),
                "resident_culling_available":resident.as_ref().is_some_and(|r|r.buffers.culling.is_some()),
                "capabilities":self.capabilities,"objects":objects,
                "storage_buffer_limit":self.storage_buffer_limit,"max_indirect_draws":self.max_indirect_draws,
                "pbr_objects":pbr.clone().count(),
                "pbr_opaque_double_sided":pbr.clone().filter(|p|
                    p.alpha_mode == module_engine_core::AlphaMode::Opaque && p.double_sided).count(),
                "pbr_single_sided":pbr.clone().filter(|p|!p.double_sided).count(),
                "pbr_mask":pbr.clone().filter(|p|p.alpha_mode==module_engine_core::AlphaMode::Mask).count(),
                "pbr_blend":pbr.filter(|p|p.alpha_mode==module_engine_core::AlphaMode::Blend).count()
            }));
        }
'''


def instrument(repo):
    """Only the caller's disposable source archive; byte hashes before/after recorded."""
    paths = (repo / "crates/render-vulkan/src/vulkan.rs", repo / "crates/engine-content/src/lib.rs")
    before = {p.relative_to(repo).as_posix(): sha(p) for p in paths}
    vk = paths[0].read_text(encoding="utf-8")
    variant = "candidate_b" if "pub hiz_fallback_reason:" in vk else "legacy_a"
    vk = once(vk, "                culling_stats: false,",
              '                culling_stats: std::env::var_os("MODULE_ENGINE_FOX_PROBE").is_some(),')
    vk = once(vk, PASS_ANCHOR, PASS_NEW)
    vk = once(vk, COMPLETE_OLD, COMPLETE_NEW)
    vk = once(vk, CULLING_ANCHOR, CULLING_TRACE.replace("@VARIANT@",variant)+CULLING_ANCHOR)
    content = once(paths[1].read_text(encoding="utf-8"), POSE_OLD, POSE_NEW)
    with paths[0].open("w",encoding="utf-8",newline="\n") as stream: stream.write(vk)
    with paths[1].open("w",encoding="utf-8",newline="\n") as stream: stream.write(content)
    driver = repo / f"crates/player/examples/{EXAMPLE}.rs"
    require(not driver.exists(), "Refuse to replace an existing diagnostic example")
    shutil.copyfile(HERE / "fox_probe_driver.rs", driver)
    after = {p.relative_to(repo).as_posix(): sha(p) for p in (*paths, driver)}
    return {"before": before, "after": after, "source_variant":variant, "driver_sha256": sha(driver),
            "patch_scope": "only diagnostic trace/counters plus separate example; never production timing executable"}


def package_check(package):
    manifest = read(package / "player.json")
    require(manifest["schema_version"] == 2, "Wrong seal schema")
    require(sha(package / "assets/models/Fox.glb") == FOX_SHA, "Wrong phase-expanded Fox")
    for name, expected in manifest["files"].items():
        relative = Path(name)
        require(not relative.is_absolute() and ".." not in relative.parts, "Unsafe sealed file")
        require(sha(package / relative) == expected, f"Invalid sealed input {package}/{name}")
    require(manifest["project"] in manifest["files"], "Project not covered by seal")
    require("arpg" in manifest["native_features"], "Missing native controller feature")
    require(not any(Path(n).parts[0].lower() == "scripts" or Path(n).suffix.lower() == ".rs"
                    for n in manifest["files"]), "Unexpected code in packaged assets")
    document = read(package / manifest["project"])
    controllers = [node for stage in document["game"]["execution"]["stages"]
                   for node in stage["nodes"] if node["id"] == "game-controller"]
    require(len(controllers) == 1 and controllers[0]["module"] == "game.interaction-feedback",
            "Expected one native Two Arenas controller")
    controller_hash = hashlib.sha256(json.dumps(controllers[0], ensure_ascii=False, sort_keys=True,
                                               separators=(",", ":")).encode()).hexdigest()
    return {"seal_sha256": sha(package / "player.json"), "files": manifest["files"],
            "features": sorted(manifest["native_features"]), "project_sha256": sha(package / manifest["project"]),
            "native_controller_sha256":controller_hash,
            "document": document}


def command(argv, cwd, env, log, timeout):
    with Path(log).open("wb") as stream:
        subprocess.run([str(x) for x in argv], cwd=cwd, env=env, stdout=stream, stderr=subprocess.STDOUT,
                       timeout=timeout, check=True)


def load_rows(path):
    return [json.loads(line) for line in Path(path).read_text(encoding="utf-8").splitlines() if line.strip()]


def validate_culling(complete, contexts, expected_variant=None):
    """A missing legacy field is not a null B field and is never silent success."""
    require(len(contexts)==1, "Missing/duplicate V2 actual culling preconditions")
    context=contexts[0]
    require(context["trace_schema"]==2 and context["serial"]==complete["serial"], "Culling trace identity mismatch")
    variant=context["source_variant"]
    require(variant in ("legacy_a","candidate_b") and (expected_variant is None or variant==expected_variant),
            "Culling source variant mismatch")
    work=complete["work"]
    mode=work["culling_mode"]
    require(mode in (None,"frustum","hi_z"), f"Unknown actual culling mode {mode}")
    requested=context["requested"]
    require(requested in ("off","frustum","hi_z"), "Unknown requested culling mode")
    temporal=context["temporal_frame"]
    opaque=context["opaque_depth_seed"]
    require(isinstance(temporal,bool) and isinstance(opaque,bool) and temporal==complete["temporal_enabled"],
            "Culling temporal/material flags invalid")
    require(context["resident_scene"]==work["resident_scene"], "Resident culling provenance mismatch")
    require(context["has_surfaces"]==(context["pbr_objects"]>0)
            and context["has_blend"]==(context["pbr_blend"]>0), "Material culling evidence inconsistent")
    require(all(isinstance(context[k],int) and context[k]>=0 for k in
                ("objects","pbr_objects","pbr_opaque_double_sided","pbr_single_sided","pbr_mask","pbr_blend")),
            "Invalid actual material/object counters")
    capabilities=context["capabilities"]
    require(isinstance(capabilities["hiz_occlusion_culling"],bool)
            and isinstance(capabilities["gpu_frustum_culling"],bool), "Missing actual culling capability")
    stats=work["culling_stats"]
    if mode is None:
        require(stats is None, "Disabled actual culling unexpectedly has counters")
    else:
        require(stats is not None, "Missing completed actual candidate/visibility counters")
        require(all(isinstance(stats[k],int) and not isinstance(stats[k],bool) and stats[k]>=0
                    for k in ("frustum_candidates","occluders","visible")), "Invalid counters")
        require(context["resident_culling_available"] and capabilities["gpu_frustum_culling"],
                "Actual culling without its resident/capability prerequisites")
    reported="hiz_fallback_reason" in work
    if variant=="legacy_a":
        require(not reported, "Legacy A unexpectedly contains the newer reason field")
        legacy_gate=context["pbr_objects"]==context["pbr_opaque_double_sided"]
        require(opaque==legacy_gate, "A material flags do not establish its exact legacy depth-seed gate")
        if temporal:
            # Exact A source short-circuits Frame::prepare before all material/capacity checks.
            require(mode is None, "A temporal frame unexpectedly executed scene culling")
            established="legacy_temporal_excludes_scene_culling"
        elif mode=="hi_z":
            require(requested=="hi_z" and opaque and capabilities["hiz_occlusion_culling"],
                    "Legacy Hi-Z selected without prerequisites")
            established=None
        elif mode=="frustum" and requested=="hi_z" and not opaque:
            established="legacy_all_pbr_opaque_double_sided_gate_failed"
        elif mode=="frustum" and requested=="frustum":
            established="frustum_requested"
        elif mode=="frustum" and requested=="hi_z" and not capabilities["hiz_occlusion_culling"]:
            established="device_depth_capability"
        elif mode is None and requested=="off":
            established="culling_disabled"
        elif mode is None and not context["resident_culling_available"]:
            established="resident_culling_unavailable"
        else:
            raise ValueError("Legacy A fallback is unestablished by available actual flags; no inferred success")
        return {"source_variant":variant,"reported_reason_present":False,"reported_reason":None,
                "established_legacy_cause":established,"mode":mode,"actual_preconditions":context}
    require(reported, "B missing its actual hiz_fallback_reason field")
    reason=work["hiz_fallback_reason"]
    if mode=="hi_z":
        require(reason is None, "B selected Hi-Z must report explicit null reason")
        require(requested=="hi_z" and not temporal and opaque and capabilities["hiz_occlusion_culling"],
                "B Hi-Z selected without actual prerequisites")
    else:
        known={"temporal_sample_alignment","frustum_requested","no_eligible_depth_seed","device_depth_capability",
               "hiz_storage_limit","sampled_depth_image_limit","culling_disabled",
               "resident_culling_unavailable","indirect_or_storage_capacity"}
        require(isinstance(reason,str) and reason in known, "B missing/unknown actual culling fallback reason")
        if requested=="hi_z" and temporal:
            require(reason=="temporal_sample_alignment", "B temporal reason disagrees with actual frame")
        elif requested=="frustum" and temporal:
            require(reason=="frustum_requested", "B requested-frustum temporal reason mismatch")
        elif mode=="frustum" and requested=="frustum":
            require(reason=="frustum_requested", "B requested frustum reason mismatch")
        elif reason=="no_eligible_depth_seed":
            require(not opaque, "B no-seed reason contradicts actual seed availability")
        elif reason=="device_depth_capability":
            require(not capabilities["hiz_occlusion_culling"], "B capability reason contradicts actual capability")
        elif reason=="culling_disabled":
            require(requested=="off" and mode is None, "B disabled reason contradicts actual mode")
        elif reason=="resident_culling_unavailable":
            require(not context["resident_culling_available"] and mode is None, "B resident reason contradicts actual route")
    return {"source_variant":variant,"reported_reason_present":True,"reported_reason":reason,
            "established_legacy_cause":None,"mode":mode,"actual_preconditions":context}


def validate_trace(log, ticks, aa, assignments, source_variant=None):
    expected = {int(v["owner"]): v for v in assignments["owners"]}
    trace = {n: {"neutral": defaultdict(list), "render": defaultdict(list), "passes": [], "complete": [], "culling": []}
             for n in range(1, len(ticks)+1)}
    stage = None
    for line in Path(log).read_text(encoding="utf-8", errors="replace").splitlines():
        if not any(line.startswith(tag + " ") for tag in TRACE_TAGS):
            continue
        tag, payload = line.split(" ", 1)
        data = json.loads(payload)
        if tag == "ME_FOX_STAGE":
            require(data["tick"] in trace and data["phase"] in ("neutral", "render"), "Unexpected diagnostic stage")
            stage = data
            continue
        # Construction may evaluate poses before the first tick; retain them in raw log only.
        if stage is None:
            require(tag == "ME_FOX_POSE", "Unexpected GPU submission before first step")
            continue
        row = trace[stage["tick"]]
        if tag == "ME_FOX_POSE":
            row[stage["phase"]][int(data["owner"])].append(data)
        else:
            require(stage["phase"] == "render", "GPU trace outside actual render")
            key={"ME_FOX_PASS":"passes","ME_FOX_COMPLETE":"complete","ME_FOX_CULLING":"culling"}[tag]
            row[key].append(data)
    result = []
    for tick in ticks:
        number = tick["tick"]
        row = trace[number]
        owners = {p["owner"]: p for p in tick["owners"]}
        require(set(owners) == set(expected), f"Missing neutral owner at tick {number}")
        neutral_hashes, render_hashes = {}, {}
        for phase in ("neutral", "render"):
            require(set(row[phase]) == set(expected), f"Missing executed {phase} solver owner at tick {number}")
            for owner, samples in row[phase].items():
                assignment = expected[owner]
                for sample in samples:
                    require(sample["solver"] == "animation.gltf" and sample["version"] == 1,
                            f"Wrong actual solver tick {number}/{owner}")
                    require(sample["parameters"] == {"clip": assignment["variant"], "speed": 1.0},
                            f"Wrong executed parameters tick {number}/{owner}")
                    require(sample["clip_name"] == owners[owner]["clip_name"]
                            and sample["clip_name"].startswith(assignment["clip"]), "Wrong executed clip")
                    require(sample["locals_hash"] and sample["joints"] > 0, "Solver returned no actual pose")
                    require(sample["time"] == tick["neutral_time"], "Pose/render clock mismatch")
                hashes = {sample["locals_hash"] for sample in samples}
                require(len(hashes) == 1, "Different bone evaluations within the same step")
                (neutral_hashes if phase == "neutral" else render_hashes)[owner] = next(iter(hashes))
        require(neutral_hashes == render_hashes, f"CPU-neutral and actual render poses differ at {number}")
        require(len(row["complete"]) == 1, f"Expected one actual completed GPU frame at tick {number}")
        complete = row["complete"][0]
        require(complete["serial"] == number and complete["width"] == 1920 and complete["height"] == 1080
                and complete["direct"] is False, "GPU completion identity mismatch")
        require(bool(row["passes"]) and all(p["serial"] == complete["serial"] for p in row["passes"]), "Incomplete bound-pass trace")
        active_aa = [p for p in row["passes"] if p["enabled"] and p["module"] in ("gpu.fxaa", "gpu.taa")]
        require(len(active_aa) == 1 and active_aa[0]["module"] == "gpu." + aa, "Wrong active AA implementation")
        require(active_aa[0]["temporal"] is (aa == "taa") and complete["temporal_enabled"] is (aa == "taa"), "Temporal path mismatch")
        require(active_aa[0]["role"] == ("Some(TemporalResolve)" if aa == "taa" else "Some(SpatialAntialiasing)"), "Wrong AA role")
        require(all(p["entry"] and p["pipeline_key"] and len(p["source_json_sha256"]) == 64 for p in row["passes"]), "Missing actual pipeline provenance")
        culling=validate_culling(complete,row["culling"],source_variant)
        gpu = (tick["timings"] or {}).get("gpu")
        require(gpu and gpu["status"] == "available" and math.isfinite(gpu["graph_ms"]), "No actual GPU timings")
        timings = {p["id"]: p for p in gpu["passes"]}
        for p in row["passes"]:
            require(p["id"] in timings and timings[p["id"]]["bypassed"] is not p["enabled"], "Actual execution timing/bypass mismatch")
        result.append({"tick":number,"neutral_locals":neutral_hashes,"render_locals":render_hashes,
                       "render_defer_skin":sorted({p["defer_skin"] for samples in row["render"].values() for p in samples}),
                       "passes":row["passes"],"complete":complete,"culling_validation":culling})
    return result


def validate_case(folder, aa, package, assignments, source_variant=None):
    raw = load_rows(folder / "ticks.jsonl")
    require(raw and raw[0]["kind"] == "header" and raw[-1]["kind"] == "complete", "Incomplete replay")
    header, end = raw[0], raw[-1]
    ticks = raw[1:-1]
    require([r["tick"] for r in ticks] == list(range(1, end["ticks"]+1)), "Missing/duplicate ticks")
    require(end["ticks"] in (450, 600) and end["captures"] == len(header["capture_ticks"]), "Incomplete capture count")
    require(header["aa"] == aa and header["compiled_features"] == package["features"], "Wrong probe features")
    require("RTX 4080 SUPER" in header["device"], "Not the physical reference adapter")
    require(header["services_enabled"] is False, "Wrong diagnostic audio scope")
    require(header["native_controller_sha256"] == package["native_controller_sha256"],
            "Actual native controller differs from the sealed document")
    expected_ids = {int(x["owner"]) for x in assignments["owners"]}
    for r in ticks:
        require({x["owner"] for x in r["owners"]} == expected_ids and len(r["owners"]) == 50, "Not all 50 owners")
        require(all(x["vertices"] > 0 and x["primitives"] > 0 and len(x["pose_hash"]) == 32 for x in r["owners"]), "Missing posed geometry")
        require(r["controller_state"]["ticks"] == r["tick"], "Native controller did not run")
        # No guessed status key; preserve complete diagnostics, check stock keys actually emitted.
        require(r["diagnostics"].get("status") == "Playing", f"Not Playing at {r['tick']}: {r['diagnostics']}")
        require(r["diagnostics"].get("active_enemies") == 50, f"Not 50 live Fox at {r['tick']}")
    poses = {owner: {r["tick"]: next(x["pose_hash"] for x in r["owners"] if x["owner"] == owner) for r in ticks}
             for owner in expected_ids}
    changes = {}
    for owner, by_tick in poses.items():
        intervals = {f"{a}-{b}": sum(by_tick[t] != by_tick[t-1] for t in range(a+1, b+1)) for a, b in INTERVALS}
        require(all(intervals.values()), f"Owner {owner} has no pose change in a required interval: {intervals}")
        changes[str(owner)] = {"interval_changes":intervals,
                               "transition_328_329":by_tick[328] != by_tick[329],
                               "transition_329_330":by_tick[329] != by_tick[330],
                               "transition_330_331":by_tick[330] != by_tick[331]}
    captures = {}
    for n in header["capture_ticks"]:
        require(ticks[n-1]["capture"] == f"tick-{n:03}", "Wrong capture tick")
        stem = f"tick-{n:03}"
        require((folder / f"{stem}.rgba").stat().st_size == 1920 * 1080 * 4, "Incomplete RGBA")
        png = folder / f"{stem}.png"
        require(png.read_bytes()[:8] == b"\x89PNG\r\n\x1a\n", "Invalid capture PNG")
        captures[str(n)] = {"rgba_sha256":sha(folder / f"{stem}.rgba"), "png_sha256":sha(png)}
    trace = validate_trace(folder / "probe.log", ticks, aa, assignments,source_variant)
    write(folder / "validated-trace.json", trace)
    result = {"passed":True,"header":header,"ticks":end["ticks"],"pose_changes":changes,"captures":captures,
              "culling_modes":dict(Counter(str(x["complete"]["work"]["culling_mode"]) for x in trace)),
              "fallback_reasons":dict(Counter(str(x["culling_validation"]["reported_reason"] if x["culling_validation"]["reported_reason_present"]
                                                   else x["culling_validation"]["established_legacy_cause"]) for x in trace)),
              "scope":"diagnostic only; actual fixed tick, synchronous GPU/readback; no window/scanout/performance claim"}
    write(folder / "validation.json", result)
    return result


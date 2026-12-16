"""Serialized TAA localization. Invoke only within a Pueue gpu slot."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import time
import uuid
import fox_probe as fox
import capture_patch

ORDER = (("A", "original-1"), ("B", "original-1"), ("B", "original-2"),
         ("A", "original-2"), ("A", "capture-1"), ("B", "capture-1"),
         ("B", "capture-2"), ("A", "capture-2"))


def archive(repository, commit, destination):
    if destination.exists():
        raise ValueError(f"Refuse existing archive {destination}")
    destination.mkdir(parents=True)
    path = destination.parent / (destination.name + ".tar")
    try:
        with path.open("wb") as stream:
            subprocess.run(["git", "-C", str(repository), "archive", commit], stdout=stream, check=True)
        with tarfile.open(path) as stream:
            for member in stream.getmembers():
                if Path(member.name).drive or member.name.startswith("/") or ".." in Path(member.name).parts or not (member.isfile() or member.isdir()):
                    raise ValueError("Unsafe archive member")
            stream.extractall(destination)
    finally:
        path.unlink(missing_ok=True)


def parse_capture(path):
    images, states = {}, {}
    with Path(path).open(encoding="utf-8", errors="replace") as stream:
        for line in stream:
            if line.startswith("ME_TEMPORAL_IMAGE "):
                row = json.loads(line.split(" ", 1)[1])
                key = (row["serial"], row["resource"])
                if key in images:
                    raise ValueError("Duplicate image capture")
                images[key] = row
            elif line.startswith("ME_TEMPORAL_STATE "):
                row = json.loads(line.split(" ", 1)[1])
                if row["serial"] in states:
                    raise ValueError("Duplicate temporal state")
                states[row["serial"]] = row
    return images, states


def compare(left, right, captured):
    lrows, rrows = fox.load_rows(left / "ticks.jsonl"), fox.load_rows(right / "ticks.jsonl")
    ls = [v for v in lrows if v["kind"] == "tick"]
    rs = [v for v in rrows if v["kind"] == "tick"]
    fields = ("tick", "time", "neutral_time", "camera", "owners", "state_sha256",
              "systems_sha256", "events_sha256", "custom_state", "diagnostics")
    if len(ls) != len(rs) or any(a[k] != b[k] for a, b in zip(ls, rs) for k in fields):
        raise ValueError("Replay inputs/state/poses differ")
    capture_ticks = lrows[0]["capture_ticks"]
    if capture_ticks != rrows[0]["capture_ticks"]: raise ValueError("Capture schedules differ")
    frames = {str(t): fox.sha(left / f"tick-{t:03}.rgba") == fox.sha(right / f"tick-{t:03}.rgba")
              for t in capture_ticks}
    result = {"left":str(left), "right":str(right), "same_inputs":True, "exact_frames":frames,
              "strict_frames_pass":all(frames.values())}
    if captured:
        li, lt = parse_capture(left / "probe.log")
        ri, rt = parse_capture(right / "probe.log")
        if not li or li.keys() != ri.keys() or lt.keys() != rt.keys() or len(lt) != len(ls):
            raise ValueError("Incomplete capture coverage")
        if set(lt) != {row["tick"] for row in ls}:
            raise ValueError("Temporal capture serials do not match accepted game ticks")
        if {key[0] for key in li} != set(lt):
            raise ValueError("Missing captured frame even though both sides omitted it")
        first_resources={resource for serial,resource in li if serial==min(lt)}
        if "history-current" not in first_resources or not any(r.startswith("skin-") for r in first_resources):
            raise ValueError("Missing actual TAA history or posed GPU vertex ranges")
        if any({resource for serial,resource in li if serial==tick}!=first_resources for tick in lt):
            raise ValueError("Per-frame resource capture set changed")
        if any(lt[t] != rt[t] for t in lt):
            result["first_cpu_temporal_difference"] = next(t for t in sorted(lt) if lt[t] != rt[t])
        else:
            result["first_cpu_temporal_difference"] = None
        differences = [dict(serial=t, resource=r, left=li[t,r]["sha256"], right=ri[t,r]["sha256"])
                       for t,r in sorted(li) if li[t,r]["sha256"] != ri[t,r]["sha256"]]
        result["strict_temporal_state_pass"] = result["first_cpu_temporal_difference"] is None
        result["image_differences"] = differences
        result["first_differing_serial"] = min((r["serial"] for r in differences), default=None)
        result["strict_all_resources_pass"] = not differences
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--candidate", required=True)
    parser.add_argument("--baseline-package", type=Path, required=True)
    parser.add_argument("--candidate-package", type=Path, required=True)
    parser.add_argument("--dxc", type=Path, required=True)
    parser.add_argument("--assignments", type=Path, required=True)
    parser.add_argument("--resume", action="store_true")
    parser.add_argument("--rebuild", action="store_true")
    parser.add_argument("--reuse-candidate-proof", type=Path)
    parser.add_argument("--repository", type=Path, default=Path.cwd())
    parser.add_argument("--dump-serial", type=int, default=0)
    parser.add_argument("--build-only", action="store_true")
    args = parser.parse_args()
    work = args.work.resolve()
    if not work.is_absolute() or (args.output.exists() and not args.resume):
        raise ValueError("Need absolute isolated work and new output paths (or explicit --resume)")
    A, B = args.baseline, args.candidate
    for revision in (A, B):
        if len(revision)!=40 or any(c not in "0123456789abcdef" for c in revision):
            raise ValueError("Need full source commit IDs")
    if not args.dxc.is_file(): raise ValueError("Missing pinned DXC")
    # A build pair needs at most the agreed 14 GiB reservation; never clear caches.
    if shutil.disk_usage(work.anchor).free < 16 * 1024**3:
        raise ValueError("Need 16 GiB free on C before two isolated Release builds")
    args.output.mkdir(parents=True,exist_ok=args.resume)
    work.mkdir(parents=True, exist_ok=args.resume)
    if args.resume and (args.output/"protocol.json").exists():
        shutil.copy2(args.output/"protocol.json",args.output/f"protocol-before-{int(time.time())}.json")
    fox.write(args.output / "protocol.json", {"schema":1,"A":A,"B":B,"order":ORDER,
        "scope":"synchronous diagnostic, never a speed result", "strict_criterion":"exact bytes; no new tolerance",
        "captures":fox.CAPTURES,"instrumentation_control":"same EXE capture disabled/enabled",
        "dump_serial":args.dump_serial,"history":"direct GPU current history plus exact skinning ranges, graph images and CPU mapping"})
    assignments = {"owners":fox.read(args.assignments)["assignments"],"model_sha256":fox.FOX_SHA}
    fox.write(args.output / "assignments.json",assignments)
    schedule = {"last_tick":600,"cameras":[]}
    for tick in range(451,601):
        # Initial 450 ticks retain the historical static camera exactly.
        u = (tick-451)/149
        schedule["cameras"].append({"tick":tick,"phase":"reveal" if tick<526 else "return",
            "camera":{"yaw":0.75*(1-abs(2*u-1)),"pitch":0.95,"distance":21.0,"target":[0.0,0.0,5.0]}})
    fox.write(args.output / "schedule.json",schedule)
    table = {}
    for side,commit,package in (("A",A,args.baseline_package),("B",B,args.candidate_package)):
        repo = work/side/"src"
        if side=="B" and args.reuse_candidate_proof:
            proof=fox.read(args.reuse_candidate_proof)
            if proof["commit"]!=commit: raise ValueError("Reused candidate source mismatch")
            repo=Path(proof["repo"])
            executable=Path(proof["executable"])
            if fox.sha(executable)!=proof["executable_sha256"]: raise ValueError("Reused candidate EXE mismatch")
            expected=dict(proof["patch"]["after"]);expected.update(proof["patch"]["temporal_capture"]["after"])
            for name,wanted in expected.items():
                if fox.sha(repo/name)!=wanted: raise ValueError("Reused candidate source modified")
            info=fox.package_check(package)
            if {k:v for k,v in info.items() if k!="document"}!=proof["package"]: raise ValueError("Reused candidate package mismatch")
            temp=work/side/"tmp";temp.mkdir(parents=True)
            env=dict(os.environ,CARGO_TARGET_DIR=str(work/side/"unused-target"),TEMP=str(temp),TMP=str(temp),
                     MODULE_ENGINE_RESOURCE_ROOT=str(repo),MODULE_ENGINE_DXC=str(args.dxc.resolve()),MODULE_ENGINE_FOX_PROBE="1")
            table[side]=dict(exe=executable,env=env,package=package,info=info,source_variant=proof["source_variant"])
            fox.write(args.output/f"{side}-source.json",dict(proof,reused_from=str(args.reuse_candidate_proof)))
            continue
        if not args.resume:
            archive(args.repository,commit,repo)
        elif args.rebuild:
            previous=fox.read(args.output/f"{side}-source.json")
            if previous["commit"] != commit: raise ValueError("Resume source commit changed")
            shutil.copy2(args.output/f"{side}-source.json",args.output/f"{side}-source-before-{int(time.time())}.json")
            expected=dict(previous["patch"]["after"])
            expected.update(previous["patch"]["temporal_capture"]["after"])
            for name,wanted in expected.items():
                if fox.sha(repo/name)!=wanted: raise ValueError(f"Preserve unexpected disposable-source edit: {name}")
            # Restore only the known instrumented files in our disposable source.
            if (repo/".git").exists(): raise ValueError("Refuse registered checkout")
            for name in ("crates/render-vulkan/src/vulkan.rs","crates/render-vulkan/src/temporal.rs",
                         "crates/render-vulkan/src/skinning.rs","crates/engine-content/src/lib.rs"):
                (repo/name).write_bytes(subprocess.check_output(["git","-C",str(args.repository),"show",f"{commit}:{name}"]))
            (repo/f"crates/player/examples/{fox.EXAMPLE}.rs").unlink()
        if not args.resume or args.rebuild:
            patch = fox.instrument(repo)
            patch["temporal_capture"] = capture_patch.instrument(repo)
        else:
            patch=fox.read(args.output/f"{side}-source.json")["patch"]
        info = fox.package_check(package)
        env = dict(os.environ,CARGO_TARGET_DIR=str(work/side/"target"),TEMP=str(work/side/"tmp"),TMP=str(work/side/"tmp"),
                   MODULE_ENGINE_RESOURCE_ROOT=str(repo),MODULE_ENGINE_DXC=str(args.dxc.resolve()),
                   MODULE_ENGINE_FOX_PROBE="1")
        Path(env["TEMP"]).mkdir(exist_ok=args.resume)
        build = args.output/f"{side}-build-{int(time.time())}.log"
        if not args.resume or args.rebuild:
            fox.command(["cargo","build","--offline","--locked","--release","--target",fox.TARGET,
            "-p","module-engine-player","--no-default-features","--features",",".join(info["features"]),
            "--example",fox.EXAMPLE],repo,env,build,3000)
        exe = args.output/f"{side}-probe.exe"
        if args.rebuild and exe.exists():
            exe.rename(args.output/f"{side}-probe-before-{int(time.time())}.exe")
        if not args.resume or args.rebuild:
            shutil.copy2(work/side/"target"/fox.TARGET/"release/examples"/(fox.EXAMPLE+".exe"),exe)
        table[side] = dict(exe=exe,env=env,package=package,info=info,source_variant=patch.get("source_variant","legacy_a" if side=="A" else "candidate_b"))
        fox.write(args.output/f"{side}-source.json",dict(commit=commit,repo=str(repo),executable=str(exe),source_variant=table[side]["source_variant"],patch=patch,executable_sha256=fox.sha(exe),package={k:v for k,v in info.items() if k!="document"}))
    if args.build_only:
        return
    left,right=table["A"]["info"],table["B"]["info"]
    authored=lambda info:{name:sha for name,sha in info["files"].items()
                          if name.startswith(("assets/","scripts/")) or name=="project.json"}
    if authored(left)!=authored(right) or left["features"]!=right["features"] or left["project_sha256"]!=right["project_sha256"]:
        raise ValueError("Authored assets, packaged worker or native feature inputs differ")
    fox.write(args.output/"input-equivalence.json",{"same_authored_files":authored(left),"features":left["features"],
        "project_sha256":left["project_sha256"],"worker_sha256":left["worker_sha256"],
        "worker_source_json_sha256":left["worker_source_json_sha256"]})
    for side,label in ORDER:
        row = table[side]
        folder = args.output/f"{side}-{label}"
        folder.mkdir()
        env=dict(row["env"])
        if label.startswith("capture"):
            env.update(ME_TEMPORAL_CAPTURE=str(folder),ME_TEMPORAL_DUMP_SERIAL=str(args.dump_serial),
                       ME_TEMPORAL_SCHEDULE=str(args.output/"schedule.json"),ME_TEMPORAL_RESET_SERIALS="480,560")
        fox.command([row["exe"],row["package"],folder,args.output/"assignments.json","taa"],row["package"],env,folder/"probe.log",1800)
        fox.validate_case(folder,"taa",row["info"],assignments,row["source_variant"])
        if fox.package_check(row["package"]) != row["info"]:
            raise ValueError("Sealed package changed")
        for raw in folder.glob("*.bin"):
            with raw.open("rb") as source, gzip.open(str(raw)+".gz","wb",compresslevel=3) as target:
                shutil.copyfileobj(source,target)
            raw.unlink()
    pairs = (("A-original-1","A-original-2",False),("B-original-1","B-original-2",False),
             ("A-original-1","B-original-1",False),("A-capture-1","A-capture-2",True),
             ("B-capture-1","B-capture-2",True),("A-capture-1","B-capture-1",True))
    comparisons=[compare(args.output/a,args.output/b,capture) for a,b,capture in pairs]
    # Capture scheduling changes the temporal path cost. Compare only the identical first 450 ticks.
    controls = {}
    for side in table:
        controls[side] = {str(t):fox.sha(args.output/f"{side}-original-1"/f"tick-{t:03}.rgba") ==
                         fox.sha(args.output/f"{side}-capture-1"/f"tick-{t:03}.rgba") for t in fox.CAPTURES}
    strict_pass=all(v["strict_frames_pass"] and v.get("strict_all_resources_pass",True) and v.get("strict_temporal_state_pass",True) for v in comparisons) and all(all(v.values()) for v in controls.values())
    fox.write(args.output/"comparison.json",{"strict_pass":strict_pass,"comparisons":comparisons,"instrumentation_controls":controls,
        "verdict":"diagnostic; any failed exact comparison remains failed; causal interpretation requires independent review"})

    fox.write(args.output/"evidence.json",{"source_revisions":{"A":A,"B":B},"files":{
        p.relative_to(args.output).as_posix():fox.sha(p) for p in args.output.rglob("*")
        if p.is_file() and p.name!="evidence.json"}})
    if not strict_pass: raise SystemExit("Strict equality failed; evidence retained, no acceptance claim")

if __name__ == "__main__":
    main()

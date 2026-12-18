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




def normalize_pins(values):
    result={};aliases=set()
    for raw,digest in values.items():
        name=raw.replace("\\","/")
        parts=name.split("/")
        reserved={"CON","PRN","AUX","NUL"}|{f"{prefix}{n}" for prefix in ("COM","LPT") for n in range(1,10)}
        if (not raw or any(ord(c)<32 for c in raw) or ":" in name
            or any(not p or p in (".","..") or p.endswith(("."," ")) or p.split(".")[0].upper() in reserved for p in parts)):
            raise ValueError("Unsafe proof path: "+repr(raw))
        if name.casefold() in aliases: raise ValueError("Ambiguous proof path collision: "+repr(raw))
        aliases.add(name.casefold());result[name]=digest
    return result


def patch_pins(proof):
    patch=proof["patch"]
    # Validate all layers, including before maps, before selecting final bytes.
    initial_before=normalize_pins(patch["before"])
    expected=normalize_pins(patch["after"])
    temporal=patch["temporal_capture"]
    before=normalize_pins(temporal["before"]);after=normalize_pins(temporal["after"])
    names={}
    for layer in (initial_before,expected,before,after):
        for name in layer:
            old=names.setdefault(name.casefold(),name)
            if old!=name: raise ValueError("Ambiguous cross-layer proof spelling")
    for name,digest in before.items():
        if name in expected and expected[name]!=digest: raise ValueError("Broken instrumentation proof chain")
    expected.update(after)
    return expected


def validate_resume(repository, commit, repo, executable, proof, package=None):
    """Verify existing evidence without updating it; streamed raw Git archive."""
    if proof["commit"] != commit: raise ValueError("Resume source commit changed")
    if "repo" in proof and Path(proof["repo"]).resolve()!=repo.resolve(): raise ValueError("Resume source path changed")
    if "executable" in proof and Path(proof["executable"]).resolve()!=executable.resolve(): raise ValueError("Resume executable path changed")
    if fox.sha(executable)!=proof["executable_sha256"]: raise ValueError("Resume executable modified")
    if package is not None and {k:v for k,v in fox.package_check(package).items() if k!="document"}!=proof["package"]:
        raise ValueError("Resume package changed")
    expected=patch_pins(proof)
    process=subprocess.Popen(["git","-C",str(repository),"archive",commit],stdout=subprocess.PIPE)
    allowed=set(expected)
    try:
        with tarfile.open(fileobj=process.stdout,mode="r|") as stream:
            for member in stream:
                if member.isdir(): continue
                if not member.isfile(): raise ValueError("Unsupported source archive entry")
                allowed.add(member.name)
                if (repo/member.name).is_symlink(): raise ValueError("Resume source symlink changed")
                data=stream.extractfile(member)
                digest=hashlib.sha256()
                for block in iter(lambda:data.read(1024*1024),b""): digest.update(block)
                wanted=expected.pop(member.name,digest.hexdigest())
                if fox.sha(repo/member.name)!=wanted: raise ValueError("Resume source modified: "+member.name)
        if process.wait()!=0: raise ValueError("Cannot validate source archive")
    finally:
        if process.poll() is None: process.kill()
        process.wait()
        process.stdout.close()
    actual={p.relative_to(repo).as_posix() for p in repo.rglob("*") if p.is_file() or p.is_symlink()}
    if actual!=allowed: raise ValueError("Resume archive contains missing or unexpected source files")
    for name,wanted in expected.items():
        if (repo/name).is_symlink() or fox.sha(repo/name)!=wanted: raise ValueError("Resume generated source modified: "+name)


def reused_proof(path, commit, stored=None):
    path=path.resolve()
    proof=fox.read(path)
    if proof["commit"]!=commit: raise ValueError("Reused candidate source mismatch")
    bound=dict(proof,reused_from=str(path),reused_proof_sha256=fox.sha(path))
    if stored is not None and stored!=bound:
        raise ValueError("Reused candidate proof or binding changed")
    return proof,bound


def isolated_work_path(path):
    if not path.is_absolute(): raise ValueError("Need absolute isolated work path")
    return path.resolve()


def reuse_temp(work):
    temp=work/"B"/"tmp"
    for parent in (work,work/"B",temp):
        if parent.is_symlink(): raise ValueError("Refuse symlink in reused temporary path")
    if temp.exists() and (not temp.is_dir() or any(p.is_symlink() for p in temp.rglob("*"))):
        raise ValueError("Unsafe reused temporary directory")
    temp.mkdir(parents=True,exist_ok=True)
    return temp


def parse_inventory(path):
    result={}
    with Path(path).open(encoding="utf-8",errors="replace") as stream:
        for line in stream:
            if not line.startswith("ME_TEMPORAL_INVENTORY "): continue
            row=json.loads(line.split(" ",1)[1]);key=(row["serial"],row["domain"])
            if key in result: raise ValueError("Duplicate expected inventory")
            entries=row["resources"]
            names=[v["resource"] for v in entries]
            if not entries or len(set(names))!=len(names) or any(not isinstance(v["bytes"],int) or v["bytes"]<=0 for v in entries):
                raise ValueError("Invalid expected inventory")
            result[key]={v["resource"]:v["bytes"] for v in entries}
    return result


def validate_inventory(images,states,inventory):
    if set(inventory)!={(tick,domain) for tick in states for domain in ("graph","gpu")}:
        raise ValueError("Missing plan/skin inventory for a frame")
    for tick in states:
        graph,gpu=inventory[tick,"graph"],inventory[tick,"gpu"]
        if set(graph)&set(gpu): raise ValueError("Overlapping capture inventories")
        if "history-current" not in gpu or not any(r.startswith("skin-") for r in gpu) or not any(r.startswith("bounds-") for r in gpu):
            raise ValueError("Incomplete GPU skin/history inventory")
        expected=dict(graph,**gpu)
        actual={resource:row["bytes"] for (serial,resource),row in images.items() if serial==tick}
        if expected!=actual: raise ValueError("Captured resources differ from actual plan/skin inventory")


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
        linv,rinv=parse_inventory(left/"probe.log"),parse_inventory(right/"probe.log")
        validate_inventory(li,lt,linv);validate_inventory(ri,rt,rinv)
        if linv!=rinv: raise ValueError("Expected capture layouts differ")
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
    from storage_paths import register_build_roots
    register_build_roots(args.work)
    work = isolated_work_path(args.work)
    if args.output.resolve().drive.lower() != "e:":
        raise ValueError("Temporal capture requires an output directory on E:")
    if args.output.exists() and not args.resume:
        raise ValueError("Need absolute isolated work and new output paths (or explicit --resume)")
    A, B = args.baseline, args.candidate
    for revision in (A, B):
        if len(revision)!=40 or any(c not in "0123456789abcdef" for c in revision):
            raise ValueError("Need full source commit IDs")
    if not args.dxc.is_file(): raise ValueError("Missing pinned DXC")
    # A build pair needs at most the agreed 14 GiB reservation; never clear caches.
    if shutil.disk_usage(work.anchor).free < 16 * 1024**3:
        raise ValueError(f"Need 16 GiB free on {work.anchor} before two isolated Release builds")
    args.output.mkdir(parents=True,exist_ok=args.resume)
    work.mkdir(parents=True, exist_ok=args.resume)
    if args.resume:
        previous_protocol=fox.read(args.output/"protocol.json")
        if previous_protocol["A"]!=A or previous_protocol["B"]!=B: raise ValueError("Resume protocol source identity changed")
        wanted_assignments={"owners":fox.read(args.assignments)["assignments"],"model_sha256":fox.FOX_SHA}
        if fox.read(args.output/"assignments.json")!=wanted_assignments: raise ValueError("Resume assignments changed")
        for side,commit,package in (("A",A,args.baseline_package),("B",B,args.candidate_package)):
            proof=fox.read(args.output/f"{side}-source.json")
            if side=="B" and args.reuse_candidate_proof:
                external,_=reused_proof(args.reuse_candidate_proof,commit,proof)
                validate_resume(args.repository,commit,Path(external["repo"]),Path(external["executable"]),external,package)
            else:
                if "reused_from" in proof: raise ValueError("Resume requires original reused candidate proof")
                validate_resume(args.repository,commit,work/side/"src",args.output/f"{side}-probe.exe",proof,package)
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
            proof,bound=reused_proof(args.reuse_candidate_proof,commit,fox.read(args.output/"B-source.json") if args.resume else None)
            repo=Path(proof["repo"])
            executable=Path(proof["executable"])
            validate_resume(args.repository,commit,repo,executable,proof,package)
            expected=patch_pins(proof)
            for name,wanted in expected.items():
                if fox.sha(repo/name)!=wanted: raise ValueError("Reused candidate source modified")
            info=fox.package_check(package)
            if {k:v for k,v in info.items() if k!="document"}!=proof["package"]: raise ValueError("Reused candidate package mismatch")
            temp=reuse_temp(work)
            env=dict(os.environ,CARGO_TARGET_DIR=str(work/side/"unused-target"),TEMP=str(temp),TMP=str(temp),
                     MODULE_ENGINE_RESOURCE_ROOT=str(repo),MODULE_ENGINE_DXC=str(args.dxc.resolve()),MODULE_ENGINE_FOX_PROBE="1")
            table[side]=dict(exe=executable,env=env,package=package,info=info,source_variant=proof["source_variant"])
            if not args.resume: fox.write(args.output/f"{side}-source.json",bound)
            continue
        if not args.resume:
            archive(args.repository,commit,repo)
        elif args.rebuild:
            previous=fox.read(args.output/f"{side}-source.json")
            if previous["commit"] != commit: raise ValueError("Resume source commit changed")
            shutil.copy2(args.output/f"{side}-source.json",args.output/f"{side}-source-before-{int(time.time())}.json")
            expected=patch_pins(previous)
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
        if not args.resume or args.rebuild:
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

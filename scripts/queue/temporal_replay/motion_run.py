"""Opt-in rigid-object history check, serialized by the shared GPU queue."""
import argparse
import json
import os
from pathlib import Path
import shutil
import sys
import fox_probe as fox
import capture_patch
from run import archive

TRACKS=("history-actor","history-empty","fresh-actor","fresh-empty")
PATHS=("Forward","Deferred")

def validate(folder):
    rows=fox.load_rows(folder/"frames.jsonl")
    if not rows or rows[-1]!={"kind":"complete","frames":64,"paths":2,"tracks":4}: raise ValueError("Incomplete opt-in route")
    frames={};regions={}
    for row in rows[:-1]:
        if row["kind"]=="frame":
            key=(row["path"],row["track"],row["frame"])
            if key in frames:raise ValueError("Duplicate motion frame")
            frames[key]=row
            present=row["track"].endswith("-actor")
            if row["actor_id"]!=9001 or row["present"]!=present or row["scene_ids"]!=([1,9000,9001] if present else [1,9000]): raise ValueError("Wrong selected object/negative control")
            if (row["actor_model"] is not None)!=present: raise ValueError("Unverified actual root")
            if row["ao_enabled"] or row["size"]!=[640,360] or "RTX 4080 SUPER" not in row["device"]: raise ValueError("Wrong fixture conditions")
            if not (folder/row["png"]).is_file():raise ValueError("Missing actual image")
        elif row["kind"]=="region":
            key=(row["path"],row["frame"])
            if key in regions:raise ValueError("Duplicate ROI result")
            regions[key]=row
        else:raise ValueError("Unknown motion row")
    if set(frames)!={(path,track,frame) for path in PATHS for track in TRACKS for frame in range(64)} or set(regions)!={(path,frame) for path in PATHS for frame in range(64)}:raise ValueError("Missing path/track/frame")
    for path in PATHS:
        matrices={json.dumps(frames[path,"history-actor",f]["actor_model"]) for f in range(64)}
        if len(matrices)<20:raise ValueError("No substantial accepted root movement")
        if len({frames[path,"fresh-empty",f]["rgba_sha256"] for f in range(64)})!=1:raise ValueError("Static negative control varies")
        for f in range(64):
            row=regions[path,f]
            if row["outside_projected_roi"]!=0:raise ValueError("Counterfactual exceeds projected object")
            if 20<=f<=31 and row["fresh_footprint_pixels"]!=0:raise ValueError("Object not fully occluded")
            if (f<8 or 44<=f<=51 or f==63) and row["fresh_footprint_pixels"]<=0:raise ValueError("Object not visibly contributing")
    stage=None;states={}
    for line in (folder.parent/"execution.log").open(encoding="utf-8",errors="replace"):
        if line.startswith("ME_MOTION_STAGE "):stage=json.loads(line.split(" ",1)[1])
        elif line.startswith("ME_TEMPORAL_STATE "):
            if stage is None:raise ValueError("Temporal state lacks motion scope")
            key=(stage["path"],stage["track"],stage["frame"])
            if key in states:raise ValueError("Duplicate scoped temporal state")
            states[key]=json.loads(line.split(" ",1)[1])
    expected={(p,t,f) for p in PATHS for t in TRACKS[:2] for f in range(64) if f!=48}
    if set(states)!=expected:raise ValueError("Missing or unexpected actual history state")
    for key,state in states.items():
        p,t,f=key
        fresh=f in (0,49)
        if state["fresh"]!=fresh or state["has_previous"]==fresh:raise ValueError("History fresh/reuse contract mismatch")
        actual=dict(state["models"]).get(9001)
        if actual!=frames[key]["actor_model"]:raise ValueError("Renderer did not receive selected root")
    fox.write(folder/"validated.json",{"passed":True,"frames":512,"regions":128,"history_states":len(states),"scope":"rigid box,640x360,AOoff,no skeletal or speed acceptance"})
    return frames,regions

def main():
    parser=argparse.ArgumentParser();parser.add_argument("output",type=Path);parser.add_argument("config",type=Path);args=parser.parse_args()
    cfg=fox.read(args.config);root=Path(cfg["work"])
    from storage_paths import register_build_roots
    targets = [Path(cfg["targets"][side]) for side in ("D", "B")]
    if any(path.exists() for path in targets):
        raise ValueError("Motion replay requires fresh, private build targets")
    register_build_roots(root, *targets)
    if root.exists() or args.output.exists():raise ValueError("Need new owned work and evidence index")
    if shutil.disk_usage(root.anchor).free<cfg["minimum_free_bytes"]:raise ValueError("Insufficient agreed work-volume reserve")
    root.mkdir(parents=True);args.output.mkdir(parents=True)
    fox.write(args.output/"location.json",dict(cfg,config_sha256=fox.sha(args.config)))
    table={}
    for side,commit in (("D",cfg["baseline"]),("B",cfg["candidate"])):
        case=root/side;case.mkdir();repo=case/"source";archive(Path.cwd(),commit,repo)
        patch=capture_patch.instrument(repo)
        driver=repo/"crates/render-vulkan/examples/motion_history_probe.rs";driver.parent.mkdir(exist_ok=True);shutil.copyfile(Path(__file__).with_name("motion_probe.rs"),driver)
        target=Path(cfg["targets"][side]);temp=case/"temp";temp.mkdir()
        env=dict(os.environ,CARGO_TARGET_DIR=str(target),TEMP=str(temp),TMP=str(temp),MODULE_ENGINE_RESOURCE_ROOT=str(repo),MODULE_ENGINE_DXC=cfg["dxc"],ME_TEMPORAL_CAPTURE=str(case),ME_TEMPORAL_DUMP_SERIAL="0")
        env.pop("ME_TEMPORAL_RESET_SERIALS",None)
        fox.command(["cargo","build","--offline","--locked","--release","--target",fox.TARGET,"-p","module-engine-vulkan","--example","motion_history_probe"],repo,env,case/"build.log",2400)
        executable=case/"probe.exe";shutil.copy2(target/fox.TARGET/"release/examples/motion_history_probe.exe",executable)
        fox.write(case/"source.json",{"commit":commit,"patch":patch,"driver_sha256":fox.sha(driver),"exe_sha256":fox.sha(executable),"conditions":{"selected_id":9001,"steps":64,"size":[640,360],"ao":False,"reset_frame":48}})
        images=case/"images";fox.command([executable,images],repo,env,case/"execution.log",1200)
        table[side]=validate(images)
    left,right=table["D"][0],table["B"][0];fields=("actor_id","present","actor_model","scene_ids","phase","camera","roi","taa","size","ao_enabled")
    if any(left[k][field]!=right[k][field] for k in left for field in fields):raise ValueError("Different actual motion inputs")
    differences=[{"path":p,"track":t,"frame":f,"D":left[p,t,f]["rgba_sha256"],"B":right[p,t,f]["rgba_sha256"]} for p,t,f in sorted(left) if left[p,t,f]["rgba_sha256"]!=right[p,t,f]["rgba_sha256"]]
    fox.write(args.output/"comparison.json",{"same_inputs":True,"strict_pass":not differences,"differences":differences,"work":str(root),"scope":"only rigid-object history fixture; not Fox animation or performance"})
    fox.write(args.output/"evidence.json",{"files":{str(p.relative_to(root)):fox.sha(p) for p in root.rglob("*") if p.is_file() and "source" not in p.relative_to(root).parts and "temp" not in p.relative_to(root).parts}})
    if differences:raise SystemExit("Rigid-object strict D/B image equality failed; artifacts retained")

if __name__=="__main__":main()

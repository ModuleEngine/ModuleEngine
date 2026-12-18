"""Fresh V0.5.0 native Full/Team audit. Run only in the Pueue gpu slot.

Uses production workflow handlers inside native Editor frames. Dialog completion
callbacks are controlled: this route does not claim OS picker input or novice UX.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

BASE = "ce36a49079d04f40f57092738a229db577fbd154"
MATRIX = ("open-cancel", "recent", "hidden-open", "new", "close", "save-as",
          "apply-cancel", "apply-success", "apply-discard", "apply-failure",
          "open-failure", "write-failure", "picker-cancel")
BUDGET = 12 * 1024**3


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    h = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for block in iter(lambda: stream.read(1024*1024), b""):
            h.update(block)
    return h.hexdigest()


def read(path):
    return json.loads(Path(path).read_text(encoding="utf-8-sig"))


def write(path, value):
    Path(path).write_text(json.dumps(value, ensure_ascii=False, indent=2)+"\n", encoding="utf-8")


def run(args, cwd, env, log, timeout=180):
    with Path(log).open("wb") as stream:
        print("V050:", " ".join(map(str,args)), flush=True)
        result = subprocess.run(list(map(str,args)), cwd=cwd, env=env,
                                stdout=stream, stderr=subprocess.STDOUT, timeout=timeout)
    require(result.returncode == 0, f"Command failed ({result.returncode}); see {log}")


def inventory(root):
    return {str(path.relative_to(root)).replace("\\", "/"):digest(path)
            for path in sorted(root.rglob("*")) if path.is_file() and ".user" not in path.parts}


def input_preflight(project):
    document=read(project)
    game=document["game"]
    binding=game["scene_assets"][game["entry_scene"]]
    scene=read(project.parent/binding["path"])["scene"]
    players=[o for o in scene["objects"] if o["object"]["id"]==1 and o["components"].get("actor",{}).get("team")=="player"]
    require(len(players)==1,"Expected concrete stock player actor, not empty first ground")
    actor=players[0]["components"]["actor"]
    require(actor=={"radius":.35,"speed":6.0,"team":"player"},"Unexpected actor preflight data")
    require(game["execution"]["stages"] and document["root"]["nodes"],"Missing real pending-store targets")
    require(set(game["audio_cues"])=={"attack","death","hit","victory"},"Missing real cue inputs")
    return {"player_id":1,"component":"actor","base":actor,"scene":binding,"cue_hashes":{k:digest(project.parent/v) for k,v in game["audio_cues"].items()},"project_sha256":digest(project)}


def fixture_manifest(document):
    # Stock new Puzzle legitimately has asset_manifest:null. Only this owned
    # fixture is materialized; authored user projects are never rewritten.
    if document["asset_manifest"] is None:
        document["asset_manifest"]={"schema_version":1,"assets":{}}
    return document["asset_manifest"]


def recent_peer(project):
    return project.with_name(project.stem+'-recent-peer'+project.suffix)

def prepare_recent_peer(project):
    peer=recent_peer(project)
    require(not peer.exists(),'Never replace an existing Recent peer fixture')
    shutil.copy2(project,peer)
    require(digest(peer)==digest(project),'Recent peer differs from source')
    return peer

def scenario_target(profile, scenario, project, other):
    if (scenario.startswith('hidden-') and scenario.endswith('-recent')) or (profile=='full' and scenario=='recent-other'):
        peer=recent_peer(project)
        require(peer.is_file() and peer.parent==project.parent,'Missing same-package Recent peer')
        return peer
    return other

def profile_expectation(profile, scenario):
    before='Full' if profile=='full' else 'Team'
    after='Team' if profile=='team' or scenario=='open-other' else 'Full'
    return {'before':before,'after':after}

def validate_profile_evidence(row, profile, scenario):
    if not row['report']['passed']:return
    expected=profile_expectation(profile,scenario)
    try:
        for phase in ('before','after'):
            actual=row['report'][phase]
            require(actual['profile']==expected[phase],f'{phase} actual session profile differs from fixture expectation')
            require(actual['can_author_engine']==(expected[phase]=='Full'),f'{phase} effective Engine permission differs')
    except (KeyError,RuntimeError) as error:
        row['report']['passed']=False;row['profile_evidence_error']=str(error)

def validate_recent(persisted, accepted):
    require(persisted["paths"]==accepted,"Persisted Recent differs from accepted state")


def validate_material(report):
    before=report["drafts_before"]
    after=report["drafts_after"]
    scenario=report["scenario"]
    require(len(before)==2,"Expected two actual material draft payloads")
    expected=before
    if scenario in ("apply-success","apply-discard"):
        expected=[d for d in before if d["id"]!=report["applied_id"]]
    elif scenario in ("open-failure","write-failure","picker-cancel"):
        expected=[]
    require(after==expected,"Material draft values changed despite retained identity/count")


def validate_rendered_capability(witness, capability, records):
    require(witness['origin']=='actual overview_detail UI rendering after callback completion' and witness['visible'] is True and witness['sizing_pass'] is False and witness['discarded_pass'] is False,'Missing actual rendered capability detail')
    require(witness['label']==capability and witness['can_author_engine'] is True,'Wrong capability/permission in actual UI')
    require(any(r['record']['id']==witness['id'] and r['record']['metadata']['label']==capability for r in records),'Rendered capability ID mismatch')


def _captured(editor, project, out, env, *, case=None, material=None,
             expected=True, target=None, capability=None):
    out.mkdir()
    personal = out/"personal"
    personal.mkdir()
    local = dict(env, MODULE_ENGINE_DIAGNOSTIC_USER_ROOT=str(personal),
                 MODULE_ENGINE_UI_SCREENSHOT_TO=str(out/"window.png"),
                 MODULE_ENGINE_CAPTURE_SIZE="1280x960", MODULE_ENGINE_UI_SETTLE_MS="500",
                 MODULE_ENGINE_CAPTURE_VIEW="assets" if material else "settings")
    # Settings readiness is callback completion plus UI settle, not hidden Game preparation.
    if material:
        local["MODULE_ENGINE_CAPTURE_WAIT_READY"] = "1"
    else:
        local.pop("MODULE_ENGINE_CAPTURE_WAIT_READY", None)
    for key in ("MODULE_ENGINE_V050_CASE", "MODULE_ENGINE_CAPTURE_MATERIAL",
                "MODULE_ENGINE_V050_TARGET", "MODULE_ENGINE_V050_CAPABILITY"):
        local.pop(key, None)
    if material:
        local["MODULE_ENGINE_CAPTURE_MATERIAL"] = "matrix-"+material
    if case:
        local.update(MODULE_ENGINE_V050_CASE=case,
                     MODULE_ENGINE_V050_EXPECT_ENGINE="true" if expected else "false")
    if target:
        local["MODULE_ENGINE_V050_TARGET"] = str(target)
    if capability:
        local["MODULE_ENGINE_V050_CAPABILITY"] = capability
    before = inventory(project.parent)
    started = time.time()
    run([editor, project], editor.parent, local, out/"editor.log", 150)
    require((out/"window.png").is_file(), "Missing real native window capture")
    report = read(out/"window.json")
    require(report["passed"], "Callback did not pass")
    if capability:
        witness=read(out/'window.capability.json')
        validate_rendered_capability(witness,capability,report['discovery']['records'])
        report['rendered_capability']=witness
    if material:
        require(report["scenario"] == material, "Wrong material scenario")
        validate_material(report)
    else:
        require(report["case"] == case, "Wrong workflow scenario")
    if not material:
        recent=personal/"editor-recent-projects.json"
        require(recent.is_file(),"Missing persisted isolated Recent")
        validate_recent(read(recent),report["after"]["recent"])
        write(out/"personal-files.json",inventory(personal))
    write(out/"execution.json", {"editor":str(editor),"editor_sha256":digest(editor),
          "project":str(project),"started_unix":started,"finished_unix":time.time(),
          "before":before,"after":inventory(project.parent),"environment":{
              key:value for key,value in local.items() if key.startswith("MODULE_ENGINE_")},
          "scope":"Native window, real frame callback, controlled dialog outcomes. No OS picker selection."})
    return {"directory":str(out),"png":digest(out/"window.png"),"report":report}


def captured(editor, project, out, env, **kwargs):
    try:
        return _captured(editor,project,out,env,**kwargs)
    except (PermissionError, KeyboardInterrupt, subprocess.TimeoutExpired):
        raise
    except Exception as error:
        # The native child has already exited, or run() timed it out. Keep the
        # independent case and proceed; safety/resource/provenance errors abort.
        if any(word in str(error).lower() for word in ("space", "budget", "permission", "wrong source", "changed editor")):
            raise
        out.mkdir(exist_ok=True)
        failure={"directory":str(out),"report":{"passed":False},"error":str(error)}
        write(out/"failure.json",failure)
        return failure


def main():
    artifacts = Path(sys.argv[1]).resolve()
    mode=sys.argv[2]
    require(mode in ("prepare","windows"),"Unknown route phase")
    artifacts.mkdir(parents=True, exist_ok=True)
    repo = Path.cwd()
    job = artifacts.parents[1].name
    require(job.isdigit(), "Expected queue results/<id>/artifacts/v050 destination")
    root = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"])
    # Only the pointer crosses prepare/windows jobs. Keep each build private.
    prepared_path = root.parent / "v050-prepared.json"
    work = root/job
    require(not work.exists(), "Owned work root already exists; do not overwrite evidence")
    work.mkdir(parents=True)
    logs = work/"logs"
    logs.mkdir()
    require(shutil.disk_usage(root).free > BUDGET+2*1024**3, "Insufficient E: space for isolated 12 GiB budget and reserve")
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, text=True).strip()
    require(subprocess.run(["git", "merge-base", "--is-ancestor", BASE, commit],cwd=repo).returncode == 0,
            "Verification candidate does not descend from accepted main")
    env = dict(os.environ, CARGO_TARGET_DIR=str(root/"target"), CARGO_PROFILE_RELEASE_DEBUG="0",
               CARGO_INCREMENTAL="0", TEMP=str(work/"temp"), TMP=str(work/"temp"))
    (work/"temp").mkdir()
    (work/"cli-personal").mkdir()
    env["MODULE_ENGINE_DIAGNOSTIC_USER_ROOT"]=str(work/"cli-personal")
    if mode=="prepare":
        full = work/"full"
        full.mkdir()
        archive = work/"source.tar"
        run(["git", "archive", "--format=tar", "--output", archive, commit], repo, os.environ, logs/"archive.log")
        run(["tar.exe", "-xf", archive, "-C", full], repo, os.environ, logs/"extract.log")
        run(["cargo", "build", "--offline", "--locked", "--release", "--target", "x86_64-pc-windows-msvc",
             "-p", "module-engine-editor", "--features", "verification"], repo, env, logs/"build.log", 3600)
        used = sum(p.stat().st_size for p in root.rglob("*") if p.is_file())
        require(used <= BUDGET, f"Owned V050 budget exceeded: {used}")
        built = root/"target/x86_64-pc-windows-msvc/release/module-engine-editor.exe"
        editor = full/"ModuleEngine.exe"
        shutil.copy2(built,editor)
        dxc = Path(env["MODULE_ENGINE_DXC"])
        for name in (dxc.name,"dxcompiler.dll","dxil.dll"):
            shutil.copy2(dxc.parent/name, full/"tools/dxc"/name)
        run([editor,"--seal-source-project",full],full,env,logs/"seal.log")
        run([editor,"--new-game",full/"v050-arpg.json"],full,env,logs/"new.log")
        write(work/"input-preflight.json",input_preflight(full/"v050-arpg.json"))
        material = full/"v050-material"
        material.mkdir()
        run([editor,"--new-puzzle",material/"project.json"],full,env,logs/"new-material.log")
        surface=material/"assets/Helmet surface.material"
        surface.parent.mkdir(exist_ok=True)
        write(surface,{"schema_version":1,"roughness":0.35})
        document=read(material/"project.json")
        fixture_manifest(document).setdefault("assets",{})["v050-material"]={"path":"assets/Helmet surface.material","sha256":digest(surface),"dependencies":[]}
        write(material/"project.json",document)
        run([editor,"--check",material/"project.json"],full,env,logs/"check-material.log")
        team = work/"team"
        run([editor,"--export-team",full/"v050-arpg.json",team],full,env,logs/"export-team.log",600)
        require(read(team/".module-engine-package.json")["profile"] == "team", "Not an actual exported Team")
        team_material = work/"team-material"
        run([editor,"--export-team",material/"project.json",team_material],full,env,logs/"export-team-material.log",600)
        prepare_recent_peer(full/"v050-arpg.json")
        prepare_recent_peer(team/"project.json")
        proof={"commit":commit,"root":str(work),"editor":str(editor),"editor_sha256":digest(editor),"full":str(full),"material":str(material),"team":str(team),"team_material":str(team_material),"target_bytes":used}
        write(prepared_path,proof)
        write(artifacts/"receipt.json",proof)
        return
    prepared=read(prepared_path)
    require(prepared["commit"]==commit,"Prepared source does not match submitted SHA")
    editor=Path(prepared["editor"])
    require(digest(editor)==prepared["editor_sha256"],"Prepared Editor changed")
    full,material,team,team_material=(Path(prepared[key]) for key in ("full","material","team","team_material"))
    used=prepared["target_bytes"]
    cases=[]
    for profile, source, app in (("full",material,editor),("team",team_material,team_material/"ModuleEngine.exe")):
        for scenario in MATRIX:
            copy = work/f"{profile}-material-{scenario}"
            shutil.copytree(source,copy)
            # Full project must retain checked source root, so fixture copies
            # stay below Full. Team copies carry their real sealed package.
            if profile == "full":
                relocated=full/f"case-{scenario}"
                shutil.move(str(copy),relocated)
                copy=relocated
            result=captured(app,copy/"project.json",work/f"{profile}-matrix-{scenario}",env,material=scenario)
            cases.append(result)
    for profile, project, app, target in (
        ("full",full/"v050-arpg.json",editor,team/"project.json"),
        ("team",team/"project.json",team/"ModuleEngine.exe",full/"v050-arpg.json")):
        for scenario in ("cancel-open","hidden-json-cancel","hidden-inspector-cancel","hidden-inspector-recent","hidden-inspector-failure","hidden-gameplay-cancel","hidden-gameplay-recent","hidden-gameplay-failure","hidden-tool-cancel","hidden-tool-recent","hidden-tool-failure","picker-cancel","open-failure","save-failure","open-other","recent-other"):
            # Every process has an isolated Recent/layout root. Cases mutate only
            # in-memory names, except the owned blocked directory used for IO failure.
            result=captured(app,project,work/f"{profile}-{scenario}",env,case=scenario,
                            target=scenario_target(profile,scenario,project,target),
                            expected=profile_expectation(profile,scenario)["after"]=="Full")
            validate_profile_evidence(result,profile,scenario)
            cases.append(result)
    cases.append(captured(editor,material/"project.json",work/"discovery-no-ARPG",env,case="discovery"))
    for label in ("Audio playback service","ARPG player intentions","ARPG sound events","ARPG host integration"):
        cases.append(captured(editor,full/"v050-arpg.json",work/("discovery-"+label.replace(" ","-")),env,
                              case="discovery",capability=label))
    cases.append(captured(team/"ModuleEngine.exe",team/"project.json",work/"discovery-Team",env,case="discovery",expected=False))
    for row in cases:
        if not row["report"]["passed"]: continue
        try:
            discovery=row["report"].get("discovery")
            if not discovery: continue
            require(discovery["internal_inventory_is_not_author_visibility"] is True,"Ambiguous visibility claim")
            labels={item["record"]["metadata"]["label"] for item in discovery["records"]}
            require(labels=={"Audio playback service","ARPG player intentions","ARPG sound events","ARPG host integration"},"Incomplete discovery inventory (not a visibility claim)")
            cues=discovery["audio_cues"]
            audio=[r for r in discovery["requests"] if r["id"]=="audio.wav"]
            if row["directory"].endswith("discovery-no-ARPG"):
                require(not cues and not audio,"Non-ARPG control unexpectedly requests ARPG audio")
            elif row["directory"].split("discovery-")[-1] in ("Audio-playback-service","ARPG-player-intentions","ARPG-sound-events","ARPG-host-integration","Team"):
                require(len(cues)==4,"ARPG discovery requires four nonempty real cues")
                require(len(audio)==1,"Missing unique active audio request")
                config=audio[0]["config"]
                require(config["event"]=="Sound" and config["cue_field"]=="cue","Wrong event-to-cue contract")
                for cue in cues:
                    require(isinstance(cue["resource_sha256"].get("Ok"),str),"Unresolved cue resource")
                    require(config["cues"][cue["event"]]==cue["cue_path"] and cue["cue_path"] in audio[0]["asset_references"],"Cue/resource request mismatch")
            if not discovery["author_can_open_overview"]:
                require(discovery["denied_overview_attempt"]=="Engine editor unavailable in this distribution","Team access not exercised")
        except (KeyError,ValueError,TypeError,RuntimeError) as error:
            row["report"]["passed"]=False
            row["discovery_validation_error"]=str(error)
    write(work/"result.json",{"schema_version":1,"base":BASE,"commit":commit,"editor_sha256":digest(editor),
          "cases":cases,"limitations":["Controlled callbacks, not OS picker selection", "No unfamiliar participant",
          "No performance or physical audio measurement", "Explicit Team Custom Deny; no permission escalation"]})
    write(artifacts/"receipt.json",{"root":str(work),"result_sha256":digest(work/"result.json"),"commit":commit,
          "editor_sha256":digest(editor),"case_count":len(cases),"target_bytes_after_build":used})
    require(all(c["report"]["passed"] for c in cases),"Native audit FAILED; all independent case evidence retained")


if __name__ == "__main__":
    main()

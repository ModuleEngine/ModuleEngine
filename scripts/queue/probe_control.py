"""Isolated control/closeout demonstration. No game scene acceptance or real Cargo build."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit_retention
import experiment_gate as gate
import retire_builds as builds


def save(path, value):
    path.write_text(json.dumps(value, indent=2), encoding="utf-8")


def cargo(path):
    (path / "release/.fingerprint").mkdir(parents=True)
    (path / "release/deps").mkdir()
    (path / ".rustc_info.json").write_bytes(b"{}")
    # Isolated recognizable Cargo layout. Keep its executed EXE plus opaque
    # fixture data, not any existing job or shared compiler cache.
    shutil.copyfile(sys.executable, path / "release/probe.exe")
    (path / "release/deps/libfixture-abcdef0123456789.rlib").write_bytes(b"rebuildable")
    return path


def main():
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve()
    output = Path(sys.argv[1]).resolve()
    output.mkdir(parents=True, exist_ok=False)
    script = output / "fixture.py"
    script.write_text("import argparse,hashlib,json,pathlib\n"
                      "p=argparse.ArgumentParser();p.add_argument('scene');p.add_argument('--ticks',type=int);p.add_argument('--output');a=p.parse_args()\n"
                      "raw=pathlib.Path(a.scene).read_bytes(); data=json.loads(raw); changed=0\n"
                      "for _ in range(a.ticks):\n"
                      " result=[v.replace('red','blue') for v in data['values']] if data['mode']=='transform' else data['values']\n"
                      " changed+=sum(left!=right for left,right in zip(data['values'],result))\n"
                      "pathlib.Path(a.output).write_text(json.dumps({'mode':data['mode'],'changed':changed,'input_sha256':hashlib.sha256(raw).hexdigest()}))\n",
                      encoding="utf-8")
    source = Path(__file__).resolve().parent
    queue_version = source.parent.parent
    base = {"schema": 1, "question": "Does the input exercise the text transformation?",
            "control": "The same executable and input file for both phases",
            "stop_condition": "Missing stimulus, unexpected mode, bad identity or low space stops",
            "decision": "Eligible permits long; absent stimulus retains overhead control only",
            "queue_release": str(queue_version), "executable": str(Path(sys.executable).resolve()),
            "executable_sha256": gate.sha(sys.executable),
            "tools": {str(p): gate.sha(p) for p in (script, source / "checks.json", source / "run.ps1")},
            "expected": {"mode": "transform"}, "stimulus_minimum": {"changed": 1},
            "reserve_bytes": 2 * 1024**3,
            "storage": [{"path": str(work), "required_bytes": 1024**2}],
            "duration_option": "--ticks", "output_option": "--output", "short_duration": 1,
            "long_duration": 3, "duration_unit": "iterations",
            "short_timeout_seconds": 10, "long_timeout_seconds": 10}
    summary = {}
    for case, value, expected in (("positive", {"mode": "transform", "values": ["red"] * 32}, "completed"),
                                 ("missing", {"mode": "transform", "values": ["green"] * 32}, "missing-stimulus"),
                                 ("unexpected", {"mode": "copy", "values": ["red"] * 32}, "unexpected-result"),
                                 ("negative", {"mode": "transform", "values": ["red"] * 32}, "invalid")):
        scene = output / (case + "-input.json")
        save(scene, value)
        plan = dict(base, inputs={str(scene): gate.sha(scene)},
                    expected={"mode": "transform", "input_sha256": gate.sha(scene)},
                    common_args=[str(script), str(scene)])
        if case == "negative":
            plan["executable_sha256"] = "0" * 64
        save(output / (case + "-plan.json"), plan)
        report = gate.execute(plan, output / case)
        builds.require(report["status"] == expected and
                       (output / case / "long-observation.json").exists() == (case == "positive"), case)
        summary[case] = {"status": report["status"], "long_started": report["long_started"]}

    # A real committed Engine input, copied by Git bytes. This proves only the
    # static glTF-node prerequisite, never live animation, GPU execution or speed.
    scene_path = "examples/modular-animation/p0/scenes/New-project-bfee5d873310/Scene.scene.json"
    scene_raw = subprocess.check_output(["git", "show", "HEAD:" + scene_path])
    adapter = source / "scene_inventory_control.py"
    for case in ("engine-scene", "engine-scene-without-mesh"):
        scene = output / (case + ".json")
        if case == "engine-scene":
            scene.write_bytes(scene_raw)
        else:
            data = json.loads(scene_raw)
            for node in data["scene"]["objects"]:
                node["components"].pop("mesh", None)
            save(scene, data)
        plan = dict(base, inputs={str(scene): gate.sha(scene)},
                    tools={str(p): gate.sha(p) for p in (adapter, source / "checks.json", source / "run.ps1")},
                    common_args=[str(adapter), str(scene)], expected={"scene_asset_version": 1,
                    "input_sha256": gate.sha(scene)}, stimulus_minimum={"gltf_nodes_min": 1})
        save(output / (case + "-plan.json"), plan)
        report = gate.execute(plan, output / case)
        expected = "completed" if case == "engine-scene" else "missing-stimulus"
        builds.require(report["status"] == expected, case)
        summary[case] = {"status": report["status"], "source_path": scene_path,
                         "git_source_sha256": gate.hashlib.sha256(scene_raw).hexdigest(),
                         "input_sha256": gate.sha(scene), "long_started": report["long_started"]}

    # Full fixture exercises the existing retirement operation, not a new
    # deletion command. Its exact data and retained archive remain in evidence.
    queue = work / "control-stand"
    token = "a" * 32
    result = queue / "results/1"
    snapshot = queue / "snapshots" / token
    private = queue / "work/1"
    for folder in (result, snapshot, private):
        folder.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", str(snapshot)], check=True)
    target = cargo(private / "target")
    nested = cargo(private / "Full/.work/player-native-target")
    named = cargo(queue / "work/shared-control/target")
    exe = target / "release/probe.exe"
    expected_exe = builds.sha(exe)
    req = {"id": 1, "token": token, "commit": "b" * 40, "check": "control-fixture"}
    save(result / "request.json", req)
    save(result / "source.json", {"head": req["commit"], "source_digest": "fixture"})
    (result / "log.txt").write_bytes(b"isolated retirement fixture; no application acceptance\n")
    report = dict(req, status="passed", exit_code=0, group="gpu", check_finished_at="done",
                  source_digest_before="fixture", source_digest_after="fixture", snapshot=str(snapshot),
                  storage={"work": str(private), "inventory_complete": True,
                           "build_directories": list(map(str, (target, nested, named)))})
    save(result / "completed-check.json", report)
    before = shutil.disk_usage(queue).free
    cleanup = builds.finish(queue, 1, token, 2 * 1024**3)
    save(result / "report.json", dict(report, finished_at="done", storage=dict(report["storage"], cleanup=cleanup)))
    checked = audit_retention.audit(result)
    builds.require(not target.exists() and nested.exists() and named.exists(), "Ownership boundary")
    builds.require(expected_exe in builds.read(result / "retained-builds.json")["retained"].values(),
                   "Executed binary not retained")
    # The unexecuted packaged and shared fake builds are evidence: leave them
    # for explicit owner review, rather than expand retirement permission.
    summary["retirement"] = {"cleanup": cleanup, "audit": checked, "free_before": before,
                             "free_after": shutil.disk_usage(queue).free,
                             "exe_sha256": expected_exe, "fixture_queue": str(queue)}
    save(output / "summary.json", summary)
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()

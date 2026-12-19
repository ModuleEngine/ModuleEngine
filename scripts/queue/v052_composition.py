"""V0.5.2. Extend the real V051 window matrix inside the same Pueue GPU slot."""
import hashlib
from v050_practical import _captured, digest, read, require, write
from v051_usage import full_inventory, main, shader_reference_before, verify_operation_files


def check_steps(steps, requested, node, project, process_id):
    sequence = ([("original", None), ("blocked", "remove")] if requested else [
        ("original", None), ("prepared", "remove"), ("cancelled", "cancel"),
        ("prepared-again", "remove"), ("applied", "apply"), ("undone", None)])
    require([(s["stage"], s["clicked"]) for s in steps] == sequence, "Incomplete native action sequence")
    initial = steps[0]
    original = initial["document"]
    before = set(original["engine_profile"]["blueprint"]["available_modules"])
    require("game.audio" in before and original["game"]["audio_cues"], "Inapplicable audio fixture")
    for step in steps:
        state = step["state"]
        stage = step["stage"]
        require(step["process_id"] == process_id and state["can_author_engine"], "Wrong process or rights")
        require(state["instance"] == initial["state"]["instance"], "Unexpected document replacement")
        require(step["project"] == initial["project"] and step["sha256"] == digest(project), "Unexpected publication")
        require(state["pending"] == (stage in ("prepared", "prepared-again")), "Unexpected pending operation")
        require(state["prepared_module"] == ("game.audio" if state["pending"] else None),
                "Prepared operation belongs to another module")
        if stage == "blocked":
            require(state["error_module"] == "game.audio", "Refusal belongs to another module")
            error = state["error"] or ""
            require(all(term in error for term in (node, "game.audio", "audio.wav")), "Missing consumer/request in refusal")
        else:
            require(state["error"] is None, "Unexpected diagnostic: " + str(state["error"]))
        if stage == "applied":
            applied = step["document"]
            actual = set(applied["engine_profile"]["blueprint"]["available_modules"])
            require(actual == before - {"game.audio"}, "Incorrect change to the module library")
            require(applied["game"] == original["game"], "Schedule, cues or game data changed")
            require(applied["module_versions"] == original["module_versions"], "Inactive pins changed")
            require(state["document_revision"] > initial["state"]["document_revision"], "Missing revision")
            require(step["cursor"] == initial["cursor"] + 1, "Expected exactly one Undo step")
        else:
            require(step["document"] == original and step["cursor"] == initial["cursor"], "Document or history differs")
            if stage != "undone":
                require(step["entries"] == initial["entries"] and
                        state["document_revision"] == initial["state"]["document_revision"], "Unexpected edit")


def exercise(editor, project, team, artifacts, env):
    # The second disposable input has the exact same cues and bindings.
    # The native check drives composition, not deletion on the graph canvas.
    document = read(project)
    stages = document["game"]["execution"]["stages"]
    node, = [n["id"] for stage in stages for n in stage["nodes"] if n["module"] == "game.audio"]
    for stage in stages:
        stage["nodes"] = [n for n in stage["nodes"] if n["id"] != node]
        for entry in stage["nodes"]:
            if node in entry.get("after", []):
                entry["after"].remove(node)
    released = project.with_name("released.json")
    require(not released.exists(), "Refusing to replace another input")
    write(released, document)
    local = env.copy()
    local.pop("MODULE_ENGINE_V051_USAGE")
    receipts = []
    for name, source, app in (("blocked", project, editor), ("released", released, editor),
                              ("denied", team / "project.json", team / "ModuleEngine.exe")):
        output = artifacts / name
        full = name != "denied"
        requested = name != "released"
        control = shader_reference_before(editor.parent, app.parent)
        before = full_inventory(app.parent)
        opts = dict(local, MODULE_ENGINE_V052_CASE=name) if full else local
        row = _captured(app, source, output, opts, case="discovery", expected=full,
                        capability="ARPG sound events" if full else None)
        evidence = row["report"]
        discovery = evidence["discovery"]
        execution = read(output / "execution.json")
        require(any(r["id"] == "audio.wav" for r in discovery["requests"]) == requested, "Wrong service request")
        require(discovery["audio_cues"] and all("Ok" in c["resource_sha256"] for c in discovery["audio_cues"]),
                "No real cue resources")
        pid = evidence["process_id"]
        if full:
            steps = read(output / "window.composition.json")
            check_steps(steps, requested, node, source, pid)
        else:
            require(not discovery["author_can_open_overview"] and
                    discovery["denied_overview_attempt"] == "Engine editor unavailable in this distribution",
                    "Missing actual Team denial")
        hashes = {hashlib.sha256(code.encode()).hexdigest() for code in evidence["after"]["document"]["custom_sources"].values()}
        after = full_inventory(app.parent)
        check = verify_operation_files(before, after, app.parent, pid, execution["started_unix"],
                                       execution["finished_unix"], hashes, control["artifacts"])
        write(output / "complete-files.json", {"before": before, "after": after, "operation": check,
                                               "pre_process_shader_control": control})
        require(check["passed"], "Existing file changed or unexpected operation file appeared")
        receipts.append({"case": name, "process_id": pid, "exe": digest(app), "input": digest(source), "png": row["png"]})
    write(artifacts / "composition.json", {"passed": True, "runs": receipts,
          "scope": "Full native Overview actions on two prepared inputs, Team navigation denial. No OS input or novice test."})


if __name__ == "__main__":
    main(composition=exercise)

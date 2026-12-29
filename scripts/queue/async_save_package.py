"""Export a real G1 with the candidate Full backend and compare two save modes."""
from contextlib import contextmanager
import os
from pathlib import Path
import shutil
import sys

from first_slots import Player, owned_save, require_refused, saved_win
from mf72_player_ab import digest, git, read, require, run, verified_manifest, write
from verified_editor import prepare_editor


def job_paths(output, check, reserve):
    root = Path("E:/ModuleEngine-queue")
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"])
    require(work.name.isdecimal() and work == root / "work" / work.name
            and work.resolve(strict=True) == work, "Expected queue workspace on E")
    out = Path(output)
    require(out == root / "results" / work.name / "artifacts" / check
            and out.parent.resolve(strict=True) == out.parent, "Foreign result directory")
    request = read(out.parents[1] / "request.json")
    require(request["id"] == int(work.name) and request["check"] == check
            and request["author"] == "async-saves" and request["commit"] == git("rev-parse", "HEAD")
            and os.environ.get("MODULE_ENGINE_QUEUE_SOURCE"), "Unexpected source or queue owner")
    require(shutil.disk_usage(work).free >= reserve * 1024**3, "Insufficient free space on E")
    out.mkdir()
    return root, work, out


def inventory(folder):
    result = {}
    for p in folder.rglob("*"):
        require(p.resolve(strict=True) == p and not p.is_symlink(), "Redirected input")
        if p.is_file():
            result[p.relative_to(folder).as_posix()] = digest(p)
    return result


def isolated(scratch):
    env = {k: v for k, v in os.environ.items()
           if not k.upper().startswith(("MODULE_ENGINE_", "EFRAME_", "EGUI_", "ME_GARDEN_SAVE_"))}
    for name in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP"):
        path = scratch / name
        path.mkdir(parents=True)
        env[name] = str(path)
    env["TMP"] = env["TMPDIR"] = env["TEMP"]
    return env


def new_profile(out):
    out.mkdir()
    (out / ".first-slots-fixture").write_bytes(b"ModuleEngine isolated G1 persistence fixture\n")


def compare(package, out, env, background):
    label = "background" if background else "sync"
    profile = out / label
    new_profile(profile)
    owner = Player(package, profile, out / (label + ".jsonl"), env, async_saves=background)
    rows = []
    try:
        ready = owner.receive()["ready"]
        require(ready["device"] == "Headless" and ready["renderer"] is False
                and ready["preferences"] == {}
                and set(ready["services"]) == {"persistence.json"},
                "The isolated storage check must start only gameplay persistence")
        require(ready["services"]["persistence.json"]["mode"] == label, "Unexpected save mode")
        rival = Player(package, profile, out / (label + "-rival.jsonl"), env,
                       async_saves=not background)
        try:
            refusal = require_refused(rival)
        finally:
            rival.close()
        fresh = owner.step()["snapshot"]["module_data"]["g1.profile/1"]
        require(not fresh["campaign"]["best"], "New profile already won")
        for i, action in enumerate(("g1.play", "g1.east", "g1.undo", "g1.north")):
            item = owner.step(action)
            storage = item["snapshot"]["services"]["persistence.json"]
            require(not item["unsaved_after_completion"] and not storage["last_error"],
                    "Unacknowledged game action")
            if background:
                require(storage["published_revision"] == storage["current_revision"]
                        and storage["latest_ticket"] == storage["published_ticket"]
                        and storage["published_ticket"] and not storage["pending"], "Stale receipt")
            slot = owned_save(profile)
            require(read(slot)["data"] == item["snapshot"]["module_data"]["g1.profile/1"],
                    "Disk content does not represent the committed game profile")
            shutil.copy2(slot, out / f"{label}-{i}.json")
            rows.append(dict(action=action, sha256=digest(slot), status=storage))
        require(saved_win(read(slot)["data"]), "Expected victory after Undo and one move")
        require(len(set(r["sha256"] for r in rows[:2])) == 2, "Move had no observed effect")
    finally:
        owner.close()
    reopen = Player(package, profile, out / (label + "-reopen.jsonl"), env, async_saves=background)
    try:
        require(reopen.receive()["ready"], "Reopen failed")
        loaded = reopen.step()["snapshot"]["module_data"]["g1.profile/1"]
        require(saved_win(loaded) and loaded == read(slot)["data"], "Reopened the wrong revision")
        require(digest(slot) == rows[-1]["sha256"], "Reopen changed accepted bytes")
        # Only the private marked test profile. An external valid JSON rewrite
        # must never be overwritten or silently picked up by the old owner.
        changed = slot.read_bytes() + b"\n"
        require(slot.resolve(strict=True).is_relative_to(profile.resolve(strict=True))
                and not slot.is_symlink() and slot.stat().st_nlink == 1, "Foreign profile path")
        slot.write_bytes(changed)
        rejected = reopen.step("g1.reset_progress", confirm=True)
        status = rejected["snapshot"]["services"]["persistence.json"]
        require(status["last_error"] and not status["writes"] and not status["resets"]
                and slot.read_bytes() == changed, "Stale reset accepted")
        require(rejected["unsaved_after_completion"] and status["unsaved"],
                "Stale reset reported as saved")
    finally:
        reopen.close()
    return dict(mode=label, writes=rows, refused=refusal, rejected_reset=status), fresh


def edit_first_seed(project, out, source, env):
    from verified_editor import TRIPLE

    test = "distribution::delivery_tests::full_sources_are_complete_versioned_and_editable_independent_of_tools"
    log = out / "delivery-test.log"
    run(["cargo", "test", "--offline", "--locked", "--release", "--target", TRIPLE,
         "-p", "module-engine-editor", "--bin", "module-engine-editor", "--",
         test, "--exact", "--format=pretty", "--test-threads=1"], source, env, log, 1800)
    require(f"test {test} ... ok" in log.read_text(encoding="utf-8", errors="replace"),
            "The native Full inventory test did not run")

    run(["cargo", "build", "--offline", "--locked", "--release", "--target", TRIPLE,
         "-p", "module-engine-g1", "--features", "verification", "--example", "first_seed_fixture"],
        source, env, out / "fixture-build.log", 1800)
    tool = Path(env["CARGO_TARGET_DIR"]) / TRIPLE / "release/examples/first_seed_fixture.exe"
    # Only this newly generated project, before sealing. Never edit Player files.
    inventory(project.parent)
    (project.parent / ".first-seed-verification").touch(exist_ok=False)
    routes = out / "routes.json"
    run([tool], project.parent, dict(env, MODULE_ENGINE_G1_FIXTURE=str(project.parent)), routes, 120)
    levels = read(routes)
    require([name for name, _ in levels] == [f"level{i:02d}" for i in range(1, 11)]
            and levels[0][1] == "N", "Unexpected G1 campaign")
    return levels


def play_campaign(package, out, env, levels):
    cells = read(package / "project.json")["game"]["scenes"]["level01"]["objects"]
    require(sum(obj["components"].get("g1.cell") == {"x": 1, "z": 1, "kind": "wall"}
                for obj in cells) == 1, "Edited wall missing from exported First Seed")
    profile = out / "campaign"
    new_profile(profile)
    moves = {"W": "west", "N": "north", "E": "east", "S": "south"}

    def step(game, action=None):
        result = game.step(action)
        require(not result["unsaved_after_completion"]
                and not result["snapshot"]["services"]["persistence.json"]["last_error"],
                "Campaign progress was not acknowledged")
        return result["snapshot"]["module_data"]["g1.profile/1"]

    def reopen(game, expected):
        slot = owned_save(profile)
        require(read(slot)["data"] == expected, "Campaign changed on disk")
        before = digest(slot)
        require(step(game) == expected and digest(slot) == before, "Reopen lost progress")
        require(step(game, "g1.continue") == expected, "Continue changed the saved attempt")

    def solve(game, index, route):
        require(route, "Expected a solution for " + levels[index][0])
        for direction in route:
            data = step(game, "g1." + moves[direction])
        require(levels[index][0] in data["campaign"]["best"], "Unsolved " + levels[index][0])
        return data

    @contextmanager
    def session(label):
        game = Player(package, profile, out / f"campaign-{label}.jsonl", env)
        try:
            require(game.receive()["ready"]["device"] == "Headless", "Expected headless Player")
            yield game
        finally:
            game.close()
        require(game.process.returncode == 0, "Unexpected Player exit")

    with session("new") as game:
        require(not step(game)["campaign"]["best"], "Campaign must start fresh")
        step(game, "g1.play")
        solve(game, 0, levels[0][1])
        step(game, "g1.next")
        data = step(game, "g1." + moves[levels[1][1][0]])
        campaign = data["campaign"]
        require(campaign["current"] == 1 and saved_win(data)
                and campaign["attempt"]["history"]["current"]["moves"] == 1,
                "Expected second level in progress")
    with session("resume") as game:
        reopen(game, data)
        data = solve(game, 1, levels[1][1][1:])
        for index, (_, route) in enumerate(levels[2:], start=2):
            require(step(game, "g1.next")["campaign"]["current"] == index, "Level selection failed")
            data = solve(game, index, route)
    with session("complete") as game:
        reopen(game, data)
    # A combined level switch and move is outside the bounded diagnostic.
    slot = owned_save(profile)
    before = digest(slot)
    mixed = Player(package, profile, out / "campaign-mixed.jsonl", env)
    try:
        require(mixed.receive()["ready"], "Missing refusal control")
        mixed.process.stdin.write('{"actions":["g1.next","g1.north"]}\n')
        mixed.process.stdin.flush()
        require(mixed.receive() is None and mixed.process.wait(timeout=30) != 0,
                "Mixed level switch was accepted")
        mixed.stderr.flush()
        require("only bounded stock G1 actions" in Path(mixed.stderr.name).read_text(encoding="utf-8"),
                "Unexpected reason for mixed input failure")
    finally:
        mixed.close()
    require(digest(slot) == before, "Rejected input overwrote the campaign")
    return data["campaign"]["best"]


def main(output):
    check = Path(output).name
    require(check in {"async-save-package", "g1-edited-package"}, "Unexpected export check")
    root, work, out = job_paths(output, check, 84)
    tmp = work / "export-temp"
    tmp.mkdir()
    source = Path.cwd()
    env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"), TEMP=str(tmp),
               TMP=str(tmp), TMPDIR=str(tmp), MODULE_ENGINE_RESOURCE_ROOT=str(source))
    editor, head, editor_sha = prepare_editor(root, out, env)
    project = out / "fixture" / "project.json"
    run([editor, "--new", "g1", project], source, env, out / "new.log", 240)
    levels = edit_first_seed(project, out, source, env) if check == "g1-edited-package" else None
    inputs = inventory(project.parent)
    binding = read(project.with_name(project.name + ".module-engine-project.json"))
    require(binding["profile"] == "full" and Path(binding["package_root"]).samefile(source),
            "Fixture used a different backend")
    require(shutil.disk_usage(work).free >= 24 * 1024**3, "Insufficient export reserve")
    package = out / "package"
    run([editor, "--export-game", project, package], source, env, out / "export.log", 2400)
    require(inputs == inventory(project.parent), "Export changed the private input project")
    seal = verified_manifest(package)
    initial = inventory(package)
    require(set(initial) == set(seal["files"]) | {"player.json"}, "Unexpected package content")
    run([sys.executable, "-I", "-B", source / "scripts/check_game_delivery.py", "first-seed", package],
        source, env, out / "delivery-check.log", 120)
    native = isolated(work / "profiles")
    # The pipe diagnostic runs headlessly. Turn down only the test profile's
    # own mixer before the separate window comparisons.
    sync, fresh = compare(package, out, native, False)
    background, other = compare(package, out, native, True)
    require(fresh == other and [i["sha256"] for i in sync["writes"]] ==
            [i["sha256"] for i in background["writes"]], "Per-action bytes diverge")
    if levels:
        write(out / "campaign.json", play_campaign(package, out, native, levels))
    slot = owned_save(out / "sync")
    envelope = read(out / "sync-0.json")
    fresh["settings"].update(music_volume=0., sfx_volume=0.)
    envelope["data"] = fresh
    seed = out / "quiet" / slot.relative_to(out / "sync")
    seed.parent.mkdir(parents=True)
    write(seed, envelope)
    require(initial == inventory(package), "Changed delivery")
    write(out / "summary.json", dict(commit=head, source=os.environ["MODULE_ENGINE_QUEUE_SOURCE"],
          job=int(work.name), editor=editor_sha, project=inputs, package=initial, quiet=inventory(out / "quiet"),
          sync=sync, background=background, passed=True))


if __name__ == "__main__":
    main(sys.argv[1])

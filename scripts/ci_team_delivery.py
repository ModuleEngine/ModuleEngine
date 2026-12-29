"""Exercise a relocated Team and its own G1 Player on a Linux software Vulkan runner."""
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]
TOOLS = {"bootstrap.ps1", "env.ps1", "python-runtime.ps1", "python_runtime.py",
         "linux-toolchain.json", "linux_prerequisites.py"}
FEATURES = ["audio", "g1", "persistence", "ui", "vulkan"]
# G1 requests audio.wav directly from its rules. The optional game.audio
# system belongs to a different profile. Only mesh animation can vary here.
TEAM_VARIANTS = [FEATURES, ["animation-gltf", *FEATURES]]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(path):
    return json.loads(path.read_bytes())


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(root):
    return {p.relative_to(root).as_posix(): digest(p) for p in root.rglob("*") if p.is_file()}


def prepare_full(folder):
    archive = folder / "source.tar"
    subprocess.run(["git", "archive", "--format=tar", "--output", archive, "HEAD"], cwd=ROOT, check=True)
    full = folder / "full"
    full.mkdir()
    with tarfile.open(archive) as source:
        source.extractall(full, filter="data")
    shutil.copy2(ROOT / "target/release/module-engine-editor", full / "ModuleEngine")
    for name, expected in read(full / "scripts/linux-toolchain.json")["dxc"]["files"].items():
        relative = Path(name).relative_to("tools/dxc")
        source = ROOT / ".tools/ci-dxc" / relative
        require(digest(source) == expected, f"Unexpected DXC input {name}")
        destination = full / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)
    # Share Release dependencies with the Editor build. Full still has to
    # select and pin the right variant, and Team has no Cargo workspace.
    for features in TEAM_VARIANTS:
        print("Prebuilding", ",".join(features), flush=True)
        subprocess.run(["cargo", "build", "--release", "--offline", "--locked",
                        "-p", "module-engine-player", "--no-default-features",
                        "--features", ",".join(features), "--bin", "module-engine-player"],
                       cwd=ROOT, check=True)
        target = full / "players" / "-".join(features)
        target.mkdir(parents=True)
        shutil.copy2(ROOT / "target/release/module-engine-player", target / "Player")
    return full


def isolated_env(home, package=None):
    env = {"HOME": str(home), "LANG": "C.UTF-8", "VK_DRIVER_FILES": os.environ["VK_DRIVER_FILES"],
           "PATH": str(home / "empty-bin")}
    if package:
        env.update(MODULE_ENGINE_DXC=str(package / "tools/dxc/bin/dxc"),
                   LD_LIBRARY_PATH=str(package / "tools/dxc/lib"))
    return env


def execute(exe, *arguments, cwd, env, lines=None):
    # On this Linux runner the editor can also start build tools. Stop the
    # command's own process group before the temporary directory is released.
    with subprocess.Popen([exe, *arguments], cwd=cwd, env=env, text=True, start_new_session=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        try:
            output, _ = process.communicate(lines, timeout=240)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
            raise
        if process.returncode:
            raise subprocess.CalledProcessError(process.returncode, process.args, output)
        return output


def new_profile(profile):
    profile.mkdir()
    (profile / ".first-slots-fixture").write_bytes(b"ModuleEngine isolated G1 persistence fixture\n")
    return profile


def play(player, cwd, env, profile, actions, background):
    mode = ["--async-saves"] if background else []
    inputs = "".join(json.dumps({"actions": [a] if a else []}) + "\n" for a in actions)
    out = execute(player, "--persistence-check", "--state-root", profile, *mode,
                  cwd=cwd, env=env, lines=inputs)
    stream = [json.loads(line) for line in out.splitlines()]
    require(len(stream) == len(actions) + 1 and "ready" in stream[0], "Missing G1 steps")
    for i, step in enumerate(stream[1:], 1):
        require(step["step_error"] is None and step["snapshot"]["tick"] == i
                and not step["unsaved_after_completion"], f"Failed G1 step {i}")
    return stream[-1]["snapshot"]["module_data"]


def verify_project_pair(folder, full, env, cwd, runtime, expected_player, evidence):
    """Use two independently authored games and six freshly published exports."""
    subprocess.run(["cargo", "build", "--release", "--offline", "--locked", "-p", "module-engine-player",
                    "--no-default-features", "--features", ",".join(FEATURES), "--example", "garden_frame"],
                   cwd=ROOT, check=True)
    render = ROOT / "target/release/examples/garden_frame"
    editor = full / "ModuleEngine"
    evidence.mkdir()
    games = {}
    profiles = {}
    original = {}
    for name in "AB":
        source = folder / f"source-{name}" / "project.json"
        source.parent.mkdir()
        execute(editor, "--new-g1", source, cwd=full, env=env)
        game = read(source)
        require(game["engine_lock"] and len(game["game"]["scene_assets"]) == 10
                and not game["custom_sources"], f"Incomplete First Seed project {name}")
        require(game["project"]["variants"].get("tonemap", "aces") == "aces", "Expected ACES")
        games[name] = source
        original[name] = inventory(source.parent)
        profiles[name] = new_profile(folder / f"profile-{name}")

    a, b = games["A"], games["B"]
    lock = read(a)["engine_lock"]
    require(lock == read(b)["engine_lock"], "The two templates did not start with the same Engine")
    # The editor test covers publication transactions. Here only the isolated
    # B fixture changes, with a byte guard on both generations of its descriptor.
    initial = b.read_bytes()
    candidate = json.loads(initial)
    candidate["project"]["variants"]["tonemap"] = "reinhard"
    changed = json.dumps(candidate, ensure_ascii=False, indent=2).encode()
    saves = {}
    receipts = {}
    for stage, order in (("before", "AB"), ("edit", "BA"), ("rollback", "AB")):
        if stage != "before":
            previous, current = (initial, changed) if stage == "edit" else (changed, initial)
            require(b.read_bytes() == previous, "Unexpected B generation")
            b.write_bytes(current)
        for name in order:
            label = f"{stage}-{name}"
            package = folder / label
            source = games[name]
            execute(editor, "--export-game", source, package, cwd=full, env=env)
            player = package / "Player"
            files = inventory(package)
            require(files["Player"] == expected_player and read(package / "player.json")["native_features"] == FEATURES,
                    f"Wrong Player in {label}")
            project = read(package / "project.json")
            require(project["engine_lock"] == lock and project["project"] == read(source)["project"],
                    f"Engine or Project changed in {label}")
            if stage == "before":
                move, phase = ("north", "Victory") if name == "A" else ("east", "Playing")
                data = play(player, cwd, runtime, profiles[name], [None, "g1.play", f"g1.{move}"], False)
                slot, = profiles[name].rglob("slot-*.json")
                view = data["g1.view/1"]
                require(view["phase"] == phase and view["moves"] == 1 and not view["warning"]
                        and read(slot)["data"] == data["g1.profile/1"], f"Missing progress in {label}")
                saves[name] = (data["g1.profile/1"], view, digest(slot))
            resumed = play(player, cwd, runtime, profiles[name], [None, "g1.continue"], False)
            slot, = profiles[name].rglob("slot-*.json")
            require((resumed["g1.profile/1"], resumed["g1.view/1"], digest(slot)) == saves[name],
                    f"Unexpected Continue in {label}")

            # Hold the input, tick and history constant independently of the
            # two deliberately different saves. Use a new host each time.
            target = evidence / label
            execute(render, package, target, cwd=cwd, env=runtime)
            row = read(target / "frame.json")
            resources = {k: v for k, v in files.items() if k not in ("player.json", "project.json")}
            row.update(png=digest(target / "frame.png"), slot=digest(slot),
                       resources=hashlib.sha256(json.dumps(resources, sort_keys=True).encode()).hexdigest(),
                       player=files["Player"], project=files["project.json"])
            receipts[label] = row
            require(inventory(package) == files, f"Mutated Player in {label}")
            for key, path in games.items():
                wanted = original[key].copy()
                if key == "B" and stage == "edit":
                    wanted["project.json"] = hashlib.sha256(changed).hexdigest()
                require(inventory(path.parent) == wanted, f"Changed source {key} in {label}")

    require(saves["A"][0] != saves["B"][0], "Profiles were not distinguished")
    require(receipts["before-A"] == receipts["edit-A"] == receipts["rollback-A"], "A changed")
    first, active, last = (receipts[key] for key in ("before-B", "edit-B", "rollback-B"))
    require(first == last, "B rollback did not restore the original package and image")
    require(first["commands"] == receipts["before-A"]["commands"], "Different starting render commands")
    require(all(first[k] == active[k] for k in ("view", "geometry", "resources", "slot"))
            and all(first[k] != active[k] for k in ("commands", "rgb", "rgba")),
            "B tone mapping did not change the rendered game in isolation")
    (evidence / "pair.json").write_text(json.dumps(receipts, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print("Verified six packaged scenes, isolated saves and ACES / Reinhard / ACES frames", flush=True)


def panel_progress(report, receipt):
    """Keep only typed counters from a failed run. Raw output can contain a ticket."""
    status = {}
    for source, fields in (
        (receipt, ("paused_tick", "resumed_tick", "panel_submissions", "edit")),
        (report, ("warmup_completed", "measured_completed", "unique_game_frames",
                  "focused_frames", "error_frames")),
        (report.get("input_replay"), ("through_tick",)),
    ):
        if isinstance(source, dict):
            status.update({k: source[k] for k in fields
                           if type(source.get(k)) is int and 0 <= source[k] <= 2**63 - 1})
    status.update({k: report[k] for k in ("complete", "preset_output_valid")
                   if type(report.get(k)) is bool})
    reason = report.get("interrupted")
    status["watchdog"] = isinstance(reason, str) and reason.startswith("45-second watchdog:")
    return status


def verify_panel(folder, app, player, cwd, runtime, evidence):
    """Exercise the actual Inspector across a process boundary on the CI X server."""
    require(os.environ.get("GITHUB_ACTIONS") == "true" and sys.platform == "linux",
            "Use the isolated Linux CI display for this check")
    subprocess.run(["cargo", "build", "--release", "--offline", "--locked",
                    "-p", "module-engine-editor", "--bin", "module-engine-editor",
                    "--features", "verification"], cwd=ROOT, check=True)
    editor = ROOT / "target/release/module-engine-editor"
    display = folder / "session"
    display.mkdir(mode=0o700)
    audio = display / "alsa.conf"
    audio.write_text('</usr/share/alsa/alsa.conf>\npcm.!default { type null }\n', encoding="ascii")
    session = dict(runtime, DISPLAY=os.environ["DISPLAY"], XAUTHORITY=os.environ["XAUTHORITY"],
                   XDG_RUNTIME_DIR=str(display), ALSA_CONFIG_PATH=str(audio))
    dx = ROOT / ".tools/ci-dxc"
    viewer = dict(session, MODULE_ENGINE_DXC=str(dx / "bin/dxc"), LD_LIBRARY_PATH=str(dx / "lib"))
    report = folder / "native-session"
    state = new_profile(folder / "game-profile")
    replay = folder / "panel-input.json"
    replay.write_text(json.dumps({
        "version": 1, "entity": 900001, "segments": [
            {"ticks": 1}, {"ticks": 1, "actions": ["g1.play"]},
            {"ticks": 1, "actions": ["g1.east"]}, {"ticks": 3597},
        ],
    }), encoding="utf-8")
    private = queue.Queue(maxsize=1)
    prefix = b"Native Editor private ticket: "

    def consume(stream):
        # Drain stderr continuously. Never forward it to logs or store it in
        # an artifact, even on early failure or timeout.
        for line in iter(lambda: stream.readline(1024), b""):
            if line.startswith(prefix) and not private.full():
                private.put_nowait(line[len(prefix):].strip())

    # Frame count alone can close a fast game before the other window is ready.
    # Keep the application alive through at least 600 game ticks. No OS input.
    cmd = [app, "--allow-editor", "--async-saves", "--state-root", state, "--benchmark-preset", report]
    game_env = dict(session, MODULE_ENGINE_BENCHMARK_FRAMES="120", MODULE_ENGINE_BENCHMARK_MIN_TICK="600",
                    MODULE_ENGINE_BENCHMARK_REPLAY=str(replay))
    with subprocess.Popen(cmd, cwd=cwd, env=game_env,
                          stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as game:
        reader = threading.Thread(target=consume, args=(game.stderr,), daemon=True)
        reader.start()
        try:
            try:
                ticket = private.get(timeout=40)
            except queue.Empty:
                raise RuntimeError("Native game did not offer a private attachment") from None
            require(re.fullmatch(rb"ME2-[0-9]+-[0-9a-f]{16}-[0-9a-f]{32}", ticket),
                    "Malformed local attachment")
            # This is the only handoff. Keep the ticket off disk, the command
            # line, the environment, the clipboard and all console output.
            scenario = {"ticket": ticket.decode("ascii"), "object": 900001, "first_tick": 3,
                        "color": [21, 43, 65, 255]}
            output = subprocess.run([editor, "--verify-native-panel"], cwd=ROOT, env=viewer, timeout=55,
                                    input=json.dumps(scenario).encode(), stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            if output.returncode:
                step = re.search(rb"Native panel (?:timed out|command failed) in ([A-Za-z]+)", output.stderr)
                phase = step[1].decode() if step and step[1] in (
                    b"Running", b"Pause", b"Apply", b"Show", b"Reconnect", b"Resume", b"Finish"
                ) else "startup or validation"
                raise RuntimeError(f"Verification Editor failed during {phase}, code {output.returncode}")
            receipt = json.loads(output.stdout)
            code = game.wait(timeout=55)
            if code:
                path = report / "native-frame-report.json"
                summary = panel_progress(read(path) if path.is_file() else {}, receipt)
                summary["exit_code"] = code
                (evidence / "panel-failure.json").write_text(json.dumps(summary), encoding="utf-8")
                raise ValueError(f"Native game failed during the window check: {summary}")
        finally:
            if game.poll() is None:
                game.kill()
                game.wait()
            reader.join(timeout=2)
    require(not reader.is_alive() and private.empty(), "Extra ticket or an open attachment pipe")
    require(set(receipt) == {"object", "paused_tick", "resumed_tick", "edit", "reconnected", "panel_submissions"}
            and all(type(v) is int for k, v in receipt.items() if k != "reconnected")
            and receipt["object"] == 900001 and receipt["reconnected"] is True
            and 3 <= receipt["paused_tick"] < receipt["resumed_tick"]
            and receipt["edit"] == 2 and receipt["panel_submissions"] >= 2, "Missing native panel evidence")
    data = read(report / "native-frame-report.json")
    require(data["kind"] == "native-player-window" and data["complete"] and data["error_frames"] == 0
            and data["unique_game_frames"] >= 120 and data["preset_output_valid"]
            and data["render_success_samples"] and all(data["render_success_samples"]),
            "Missing game window submissions")
    track = data["input_replay"]
    require(track["sha256"] == digest(replay) and track["entity"] == receipt["object"]
            and track["complete_prefix"] and track["through_tick"] >= max(600, receipt["resumed_tick"])
            and len(track["committed"]) == track["through_tick"]
            and not any(step["halted"] for step in track["committed"]), "Incomplete game input recording")
    # Reopen the real slot in the original Player, outside the interactive
    # session. The color edit must not change the game's confirmed progress.
    slot, = state.rglob("slot-*.json")
    saved = slot.read_bytes()
    reference = play(player, cwd, runtime, new_profile(folder / "reference-profile"),
                     [None, "g1.play", "g1.east"], False)
    restored = play(player, cwd, runtime, state, [None, "g1.continue"], False)
    view = restored["g1.view/1"]
    require(view["phase"] == "Playing" and view["moves"] == 1 and not view["warning"]
            and restored["g1.profile/1"] == json.loads(saved)["data"] == reference["g1.profile/1"]
            and slot.read_bytes() == saved,
            "Player could not restore the native game's one-move profile")
    receipt.update(game_frames=data["unique_game_frames"], application_sha256=digest(app),
                   editor_sha256=digest(editor), replay_sha256=digest(replay), through_tick=track["through_tick"],
                   slot_sha256=digest(slot), restored_moves=view["moves"])
    (evidence / "native-panel.json").write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print("Verified pause, live color, Inspector reconnect and resumed ticks across processes", flush=True)


def verify_native_zip(folder, source, cwd, runtime, evidence):
    # Only the new ZIP from this job is exercised. Validate its inventory
    # before writing any member and never run the input Player as the game.
    import check_game_delivery as delivery
    archive = folder / "NativeGarden.zip"
    built = subprocess.run([sys.executable, "-I", "-B", ROOT / "examples/native-game/package.py",
                            source, archive], cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE)
    receipt = json.loads(built.stdout)
    require(digest(archive) == receipt.pop("archive_sha256"), "Native archive changed")
    members = delivery.read_files(archive)
    require(delivery.check_one("native-garden", members) == receipt, "Native ZIP inventory changed")
    package = folder / "relocated native game"
    package.mkdir()
    for name, data in members.items():
        target = package / name
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("xb") as out:
            out.write(data)
    app = package / "NativeGarden"
    app.chmod(0o755)
    require(digest(app) == receipt["executable_sha256"] != digest(source / "Player"),
            "Expected the separately linked game")
    require((package / "project.json").read_bytes() == (source / "project.json").read_bytes(),
            "Native packaging changed the game")
    result = json.loads(execute(app, "--check-content", cwd=cwd, env=runtime))
    require(result["valid"] and result["rules"] == "g1.rules" and result["native_features"] == FEATURES,
            "Native game did not validate its own content")
    require(delivery.read_files(package) == members, "Checking the native game changed the delivery")
    # An explicit development export remains usable. A directory without an
    # application pin must not become a default native installation.
    explicit = json.loads(execute(app, "--check-content", "--content-root", source, cwd=cwd, env=runtime))
    require(explicit == result, "The original development export no longer opens")
    verify_panel(folder, app, source / "Player", cwd, runtime, evidence)
    require(delivery.read_files(package) == members, "The live game changed its distribution")
    marker = read(package / "player.json")
    marker["files"].pop("NativeGarden")
    (package / "player.json").write_text(json.dumps(marker), encoding="utf-8")
    loose = subprocess.run([app, "--check-content"], cwd=cwd, env=runtime, timeout=120,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    require(loose.returncode == 1 and b"Adjacent package must pin Native Garden" in loose.stderr,
            "Native game accepted an unpinned application")
    (package / "player.json").write_bytes(members["player.json"])
    # Negative control on the disposable extraction. Leave the ZIP untouched.
    asset = package / "assets/audio/push.wav"
    asset.write_bytes(b"\0" * asset.stat().st_size)
    failed = subprocess.run([app, "--check-content"], cwd=cwd, env=runtime, timeout=120,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    require(failed.returncode == 1 and b"Player file changed or corrupt: assets/audio/push.wav" in failed.stderr,
            "Native game did not reject the modified WAV")
    receipt.update(archive_sha256=digest(archive), native_features=FEATURES, changed_wav_rejected=True,
                   explicit_development_export=True, missing_executable_pin_rejected=True,
                   stock_player_bytes=(source / "Player").stat().st_size, application_bytes=app.stat().st_size)
    (evidence / "native.json").write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print("Single-executable Native Garden verified after relocation", flush=True)


def verify_delivery(folder, full):
    home = folder / "home"
    (home / "empty-bin").mkdir(parents=True)
    cwd = folder / "unrelated"
    cwd.mkdir()
    # Full uses cargo metadata to generate the Team SDK lock. Only the moved
    # Team and Player run with all developer tools excluded from PATH.
    env = dict(os.environ, MODULE_ENGINE_DXC=str(full / "tools/dxc/bin/dxc"),
               LD_LIBRARY_PATH=str(full / "tools/dxc/lib"))
    editor = full / "ModuleEngine"
    game = full / "garden.json"
    execute(editor, "--seal-source-project", full, cwd=full, env=env)
    execute(editor, "--new-g1", game, cwd=full, env=env)
    require(not read(game)["custom_sources"], "Unexpected source-owned Custom code in G1")
    source = folder / "team"
    execute(editor, "--export-team", game, source, cwd=full, env=env)
    require(not (full / ".work/player-native-target").exists(), "Full built a missing Player variant")
    players = {"-".join(features) + "/Player" for features in TEAM_VARIANTS}
    sealed = inventory(full / "players")
    exported = inventory(source / "players")
    require(set(sealed) == players and exported == sealed,
            f"Expected the two pinned G1 animation variants, got {sorted(exported)}")
    team = source.rename(folder / "moved team")
    retired = full.rename(folder / "retired full")
    marker = read(team / ".module-engine-package.json")
    require(marker["profile"] == "team" and not (team / "Cargo.toml").exists(), "Expected Team")
    support = inventory(team / "scripts")
    require(set(support) == TOOLS and all(marker["backend_files"][f"scripts/{name}"] == sha
                                          for name, sha in support.items()), "Unexpected Team helpers")
    variant = f"players/{'-'.join(FEATURES)}/Player"
    expected = marker["backend_files"][variant]
    require(all(marker["backend_files"][f"players/{p}"] == sha for p, sha in sealed.items()),
            "Team lost a pinned native Player")
    product = folder / "export"
    execute(team / "ModuleEngine", "--export-game", team / "project.json", product,
            cwd=cwd, env=isolated_env(home, team))
    game_root = product.rename(folder / "moved player")
    team.rename(folder / "retired team")
    player = game_root / "Player"
    require(digest(player) == expected, "Exported a different native Player")
    before = inventory(game_root)
    subprocess.run([sys.executable, "-I", "-B", ROOT / "scripts/check_game_delivery.py",
                    "first-seed", game_root], check=True, cwd=cwd)
    runtime = isolated_env(home)
    frame = folder / "render"
    execute(player, "--verify-package", game_root, frame, cwd=cwd, env=runtime)
    report = read(frame / "player-verification.json")
    require(report["native_features"] == FEATURES and report["package_hashes_verified"]
            and report["exact_contract_lock_verified"] and not report["source_compilation"]
            and not report["headless"] and report["frame"]["width"] == 960
            and report["frame"]["height"] == 540, "Incomplete offscreen verification")
    evidence = ROOT / "outputs/verification/team-delivery"
    evidence.mkdir(parents=True)
    image = evidence / "player-frame.png"
    shutil.copyfile(frame / image.name, image)
    size = (960).to_bytes(4, "big") + (540).to_bytes(4, "big")
    if image.read_bytes()[:24] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR" + size:
        raise ValueError("Expected a 960 by 540 PNG from the verified Player")
    modes = {}
    for background in (False, True):
        profile = new_profile(folder / ("async" if background else "sync"))
        win = play(player, cwd, runtime, profile, [None, "g1.play", "g1.north"], background)["g1.profile/1"]
        slot, = profile.rglob("slot-*.json")
        saved = slot.read_bytes()
        require(win["campaign"]["best"].get("level01") == 1 and json.loads(saved)["data"] == win,
                "First Seed win was not published")
        reopened = play(player, cwd, runtime, profile, [None], background)["g1.profile/1"]
        require(reopened == win and slot.read_bytes() == saved, "Reopening changed the winning profile")
        modes[profile.name] = {"best": win["campaign"]["best"]["level01"], "slot_sha256": digest(slot)}
        print(f"Restored one-move win, async={background}, profile SHA-256={digest(slot)}", flush=True)
    require(inventory(game_root) == before, "Player changed its own delivery")
    # Keep the evidence without staging paths or the contents of the save.
    receipt = {"player_sha256": expected, "files": len(before), "frame_sha256": digest(image),
               "features": report["native_features"], "restored": modes, "support": support,
               "players": sealed}
    (evidence / "summary.json").write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Relocated Team exported G1, {len(before)} files, Player SHA-256={expected}", flush=True)
    verify_native_zip(folder, game_root, cwd, runtime, evidence)
    require(inventory(game_root) == before, "Native packaging changed the original Player delivery")

    # Restore the original engine location only after Team and Player have
    # proved they work with the source package out of reach.
    retired.rename(full)
    verify_project_pair(folder, full, env, cwd, runtime, expected, evidence / "pair")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="me-delivery-", dir=os.environ["RUNNER_TEMP"]) as temp:
        scratch = Path(temp).resolve()
        require(not scratch.is_relative_to(ROOT), "Delivery requires a path outside the checkout")
        verify_delivery(scratch, prepare_full(scratch))

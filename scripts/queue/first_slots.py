"""Two actual sealed Players, real G1 ticks, controlled independent writers."""
import json
import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import queue
import re
import shutil
import subprocess
import sys
import threading
import time
import wave
from PIL import ImageGrab

from mf72_player_ab import digest, read, require, run, write, verified_manifest
from player_help import silence, windows, USER
from verified_editor import prepare_editor


def validate_baseline(baseline_input, queue_root, inventory_path, expected_inventory):
    baseline = Path(baseline_input).resolve()
    require(baseline.is_relative_to(queue_root / "results"), "Baseline must be retained queue evidence")
    require(inventory_path and expected_inventory, "An explicit baseline needs its pinned fixture inventory")
    inventory_path = Path(inventory_path).resolve()
    require(inventory_path.is_relative_to(queue_root / "fixtures") and digest(inventory_path) == expected_inventory,
            "Unpinned baseline fixture inventory")
    inventory = read(inventory_path)
    request_path = baseline.parent.parent / "request.json"
    report_path = baseline.parent.parent / "report.json"
    request, report, summary = read(request_path), read(report_path), read(baseline / "summary.json")
    require(request["author"] == "first-slots" and request["check"] == "first-slots-before"
            and report["status"] == "passed" and report["commit"] == request["commit"]
            and report["source_digest_before"] == report["source_digest_after"]
            and summary["mode"] == "before" and summary["head"] == report["commit"]
            and inventory["schema_version"] == 1 and inventory["baseline_commit"] == report["commit"]
            and inventory["report_sha256"] == digest(report_path), "Unverified baseline reproduction")
    fixture = baseline / "fixture"
    require(not fixture.is_symlink() and fixture.resolve().is_relative_to(baseline), "Foreign baseline fixture root")
    for entry in fixture.rglob("*"):
        require(not entry.is_symlink(), "A baseline fixture may not contain symlinks")
    files = {p.relative_to(fixture).as_posix(): digest(p) for p in fixture.rglob("*") if p.is_file()}
    require(files == inventory["fixture_files"], "Baseline fixture files changed or unexpected files appeared")
    seal = verified_manifest(baseline / "package")
    package_files = {p.relative_to(baseline / "package").as_posix()
                     for p in (baseline / "package").rglob("*") if p.is_file()}
    require(package_files == set(seal["files"]) | {"player.json"} and seal == summary["seal"]
            and digest(baseline / "package/Player.exe") == summary["player_sha256"], "Foreign baseline package files")
    return baseline, inventory, files, expected_inventory


def fixture_membership(files):
    groups, normalized = set(), set()
    scene_count = 0
    for name in files:
        if name.startswith("scenes/"):
            match = re.fullmatch(r"scenes/Crate-Garden-([0-9a-f]{12})/([^/]+\.scene\.json)", name)
            require(match, "Unexpected scene fixture path: " + name)
            groups.add(match[1])
            normalized.add("scenes/<generated-group>/" + match[2])
            scene_count += 1
        else:
            normalized.add(name)
    require(len(groups) == 1 and scene_count == 10, "Expected one generated group and ten G1 scenes")
    require(len(normalized) == len(files), "Ambiguous normalized fixture membership")
    return normalized


def verify_silent_package(package, audio):
    require(len(audio) == 8, "Expected the eight controlled G1 WAVs")
    for relative, hashes in audio.items():
        clip = package / relative
        require(digest(clip) == hashes["silent"], "Export changed the controlled WAV bytes")
        with wave.open(str(clip), "rb") as stream:
            require(stream.getsampwidth() == 2 and stream.getcomptype() == "NONE"
                    and not any(stream.readframes(stream.getnframes())), "Actual package WAV is not controlled zero PCM16")


class Player:
    def __init__(self, package, profile, evidence, env, *, async_saves=False):
        self.log = evidence.open("w", encoding="utf-8")
        self.stderr = evidence.with_suffix(".stderr.log").open("wb")
        argv = [package / "Player.exe", "--persistence-check", "--state-root", profile]
        if async_saves:
            argv.append("--async-saves")
        self.process = subprocess.Popen(argv,
                                        cwd=package, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=self.stderr, text=True, encoding="utf-8")
        self.lines = queue.Queue()
        def reader():
            for line in self.process.stdout:
                self.log.write(line)
                self.log.flush()
                self.lines.put(line)
            self.lines.put(None)
        self.reader = threading.Thread(target=reader, daemon=True)
        self.reader.start()

    def receive(self):
        deadline = time.monotonic() + 120
        while True:
            line = self.lines.get(timeout=max(.01, deadline - time.monotonic()))
            if line is None:
                return None
            try:
                packet = json.loads(line)
            except json.JSONDecodeError:
                continue
            if isinstance(packet, dict) and ("ready" in packet or "snapshot" in packet):
                return packet

    def step(self, action=None, confirm=False):
        packet = {"actions": [] if action is None else [action]}
        if confirm:
            packet["action_values"] = {"g1.confirm_reset": True}
        self.process.stdin.write(json.dumps(packet) + "\n")
        self.process.stdin.flush()
        result = self.receive()
        require(result and result["step_error"] is None, "Real G1 step failed")
        return result

    def close(self):
        if self.process.poll() is None:
            self.process.stdin.close()
            try:
                require(self.process.wait(timeout=30) == 0, "Player did not exit normally")
            except Exception:
                if self.process.poll() is None:
                    self.process.kill()
                    self.process.wait(timeout=10)
                raise
        else:
            self.process.stdin.close()
        self.reader.join(timeout=10)
        self.stderr.close()
        self.log.close()


def require_refused(player):
    require(player.receive() is None, "Second packaged Player acquired an owned slot")
    require(player.process.wait(timeout=30) != 0, "Refused Player reported success")
    player.stderr.flush()
    error = Path(player.stderr.name).read_text(encoding="utf-8")
    require("already owned" in error and "slot" in error and "state" in error,
            "A different failure cannot establish slot ownership: " + error)
    require(not windows(player.process.pid), "Refused diagnostic Player created a visible window")
    return {"process_id":player.process.pid,"exit_code":player.process.returncode,
            "error":error,"visible_windows_after_refusal":[]}


def owned_save(profile):
    paths = list(profile.rglob("slot-*.json"))
    require(len(paths) == 1, "Expected exactly one G1 slot")
    return paths[0]


def saved_win(value):
    return value["campaign"]["best"].get("level01") == 1


def after_checks(package, profile, output, env):
    path = owned_save(profile)
    original = path.read_bytes()
    require(saved_win(read(path)["data"]), "A's accepted win did not remain published")
    (output / "a-win.json").write_bytes(original)
    cases = {}
    c = Player(package, profile, output / "normal-reopen.jsonl", env)
    try:
        ready = c.receive()
        require(ready and "ready" in ready, "Normal reopen failed")
        initialized = c.step()
        require(saved_win(initialized["snapshot"]["module_data"]["g1.profile/1"]), "Normal reopen lost A's win")
        require(path.read_bytes() == original, "Opening a saved profile rewrote its bytes")
        cases["normal_reopen"] = {"ready":ready,"initialized":initialized}
    finally:
        c.close()
    d = Player(package, profile, output / "crash-owner.jsonl", env)
    try:
        require(d.receive(), "Crash control did not acquire the slot")
        d.process.kill()
        d.process.wait(timeout=30)
    finally:
        d.close()
    e = Player(package, profile, output / "crash-reopen.jsonl", env)
    try:
        ready = e.receive()
        require(ready and "ready" in ready, "Crash reopen failed")
        initialized = e.step()
        require(saved_win(initialized["snapshot"]["module_data"]["g1.profile/1"]), "Crash reopen lost published progress")
        require(path.read_bytes() == original, "Crash recovery rewrote the accepted save")
        changed = original + b"\n"
        path.write_bytes(changed)
        stale = e.step("g1.reset_progress", confirm=True)
        require(path.read_bytes() == changed, "Stale reset replaced external bytes")
        status = stale["snapshot"]["services"]["persistence.json"]
        require("changed" in (status["last_error"] or "") and status["resets"] == 0 and status["writes"] == 0,
                "Stale operation claimed successful reset/save")
        cases["stale_reset"] = stale
        path.write_bytes(original)
    finally:
        e.close()
    f = Player(package, profile, output / "reset-and-write-failure.jsonl", env)
    try:
        ready = f.receive()
        require(ready and "ready" in ready, "Reopen after restoration failed")
        initialized = f.step()
        require(saved_win(initialized["snapshot"]["module_data"]["g1.profile/1"]), "Restoration lost the accepted win")
        reset = f.step("g1.reset_progress", confirm=True)
        status = reset["snapshot"]["services"]["persistence.json"]
        require(status["resets"] == 1 and status["writes"] == 1 and status["last_error"] is None,
                "Confirmed current reset failed")
        require(Path(status["recovery_file"]).read_bytes() == original, "Reset did not preserve original bytes")
        require(not saved_win(read(path)["data"]), "Confirmed reset did not publish the fresh profile")
        reset_bytes = path.read_bytes()
        reset_probe = Player(package, profile, output / "reset-ownership-probe.jsonl", env)
        try:
            cases["ownership_after_reset"] = require_refused(reset_probe)
            require(path.read_bytes() == reset_bytes, "Refused process changed the reset slot")
        finally:
            reset_probe.close()
        f.step("g1.play")
        accepted = path.read_bytes()
        writes = read(path)
        before = f.step()["snapshot"]["services"]["persistence.json"]["writes"]
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                                       wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
        kernel.CreateFileW.restype = wintypes.HANDLE
        kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        handle = kernel.CreateFileW(str(path), 0x80000000, 3, None, 3, 0x80, None)
        require(handle not in (None, ctypes.c_void_p(-1).value), "Could not reserve native publication-denial control")
        try:
            denied = f.step("g1.east")
            service = denied["snapshot"]["services"]["persistence.json"]
            require(service["writes"] == before and service["last_error"] and path.read_bytes() == accepted,
                    "Denied publication claimed success or changed accepted bytes")
            require(denied["snapshot"]["module_data"]["g1.profile/1"] != writes["data"],
                    "Fixture did not commit a distinct game step before the IO failure")
        finally:
            require(kernel.CloseHandle(handle), "Could not release own publication-denial handle")
        retried = f.step("g1.north")
        service = retried["snapshot"]["services"]["persistence.json"]
        require(service["writes"] == before + 1 and service["last_error"] is None and path.read_bytes() != accepted,
                "Successful publication after failure was not acknowledged")
        require(read(path)["data"] == retried["snapshot"]["module_data"]["g1.profile/1"], "Published payload differs")
        cases.update(reset=reset, denied_publication=denied, recovered_publication=retried)
    finally:
        f.close()
    write(output / "after-cases.json", cases)
    return cases


def ordinary_window(package, output, env):
    """Observe only this Player; never foreground a window or synthesize input."""
    output.mkdir()
    profile = output / "profile"
    profile.mkdir()
    (profile / ".first-slots-fixture").write_bytes(b"ModuleEngine isolated G1 persistence fixture\n")
    USER.GetAsyncKeyState.argtypes = [ctypes.c_int]
    USER.GetAsyncKeyState.restype = ctypes.c_short
    def contention():
        return any(USER.GetAsyncKeyState(key) & 0x8000 for key in range(1, 256))
    require(not contention(), "Physical input is active; ordinary-window control deferred")
    with (output / "player.log").open("wb") as log:
        process = subprocess.Popen([package / "Player.exe", "--state-root", profile], cwd=package, env=env,
                                   stdout=log, stderr=subprocess.STDOUT)
        probe = None
        try:
            deadline = time.monotonic() + 120
            hwnd = None
            while process.poll() is None and time.monotonic() < deadline:
                candidates = windows(process.pid)
                if candidates and list(profile.rglob("*.lock")):
                    hwnd = candidates[0]
                    break
                time.sleep(.1)
            require(hwnd, "Ordinary Player did not publish its own window and slot ownership")
            probe = Player(package, profile, output / "second-owner.jsonl", env)
            refusal = require_refused(probe)
            time.sleep(1)
            require(not contention(), "Physical input is active; capture deferred")
            require(hwnd in windows(process.pid), "Player's window ownership changed")
            image = ImageGrab.grab(window=int(hwnd))
            image.save(output / "ordinary-player.png")
            require(image.width >= 640 and image.height >= 360, "Incomplete owned-window capture")
            require(process.poll() is None and hwnd in windows(process.pid), "Player window retired before close")
            require(USER.PostMessageW(hwnd, 0x10, 0, 0), "Could not close the owned Player window")
            require(process.wait(timeout=30) == 0, "Ordinary Player did not close normally")
        finally:
            if probe: probe.close()
            if process.poll() is None:
                process.kill()
                process.wait(timeout=30)
    return {"process_id": process.pid, "refused_second_process":refusal,
            "screenshot_sha256": digest(output / "ordinary-player.png"),
            "scope": "Normal packaged window, no forced focus or synthetic input; image requires visual inspection"}


def main():
    require(len(sys.argv) in (4, 7), "Expected output, queue, mode and optional explicit baseline/inventory/SHA")
    output, queue_root, mode = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), sys.argv[3]
    require(mode in ("before", "after"), "Expected before/after")
    output.mkdir(parents=True)
    source = Path.cwd()
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"])
    require(work.drive.upper() == "E:", "Temporary builds must be on E")
    def reserve(gib):
        free = shutil.disk_usage(work).free
        require(free >= (gib + 2) * 1024 ** 3, f"insufficient-space {free} bytes for {gib}+2 GiB on E")
        return free
    initial_free = reserve(64)
    temp = work / "first-slots-temp"
    temp.mkdir()
    env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"), TEMP=str(temp), TMP=str(temp),
               MODULE_ENGINE_RESOURCE_ROOT=str(source))
    baseline_input = sys.argv[4] if len(sys.argv) == 7 else None
    baseline_info = validate_baseline(baseline_input, queue_root, sys.argv[5], sys.argv[6]) if mode == "after" and baseline_input else None
    editor, head, editor_hash = prepare_editor(queue_root, output, env)
    fixture = output / "fixture" / "project.json"
    binding_delta = None
    if mode == "before" or not baseline_input:
        run([editor, "--new", "g1", fixture], source, env, output / "new.log", 240)
        audio = silence(fixture.parent)
        document = read(fixture)
        for asset in document["asset_manifest"]["assets"].values():
            if asset["path"] in audio:
                asset["sha256"] = audio[asset["path"]]["silent"]
        write(fixture, document)
    else:
        baseline, inventory, baseline_files, inventory_sha256 = baseline_info
        # A copied binding would select the old source tree even for a newly
        # built Editor. Let normal --new grant the current Full binding, then
        # copy only authored inputs. Never rewrite or ignore a binding.
        binding_seed = output / "binding-seed/project.json"
        run([editor, "--new", "g1", binding_seed], source, env, output / "new-current-binding.log", 240)
        binding_name = fixture.name + ".module-engine-project.json"
        previous_binding = read(baseline / "fixture" / binding_name)
        current_binding = read(binding_seed.parent / binding_name)
        require(current_binding["profile"] == "full" and Path(current_binding["package_root"]).samefile(source),
                "Current fixture is not bound to the candidate Full source")
        require({k:v for k,v in previous_binding.items() if k != "package_root"} ==
                {k:v for k,v in current_binding.items() if k != "package_root"}, "Binding rights or metadata changed")
        generated_files = {p.relative_to(binding_seed.parent).as_posix() for p in binding_seed.parent.rglob("*") if p.is_file()}
        require(fixture_membership(generated_files) == fixture_membership(baseline_files),
                "Baseline contains files outside the fresh stock fixture")
        fixture.parent.mkdir()
        shutil.copy2(binding_seed.parent / binding_name, fixture.parent / binding_name)
        for relative in baseline_files:
            if relative != binding_name:
                target = fixture.parent / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(baseline / "fixture" / relative, target)
        current_files = {p.relative_to(fixture.parent).as_posix(): digest(p)
                         for p in fixture.parent.rglob("*") if p.is_file()}
        require(current_files.keys() == baseline_files.keys(), "Unexpected authored fixture membership change")
        changed = [p for p in baseline_files if baseline_files[p] != current_files[p]]
        require(changed == [binding_name], "Unexpected fixture delta beyond its generated Full locator")
        binding_delta = {"previous":previous_binding,"current":current_binding,"changed_files":changed,
                         "baseline_inventory_sha256":inventory_sha256,
                         "generated_file_names":sorted(generated_files),
                         "membership_normalization":"only the single 12-hex scene directory; authored bytes and links copied exactly"}
        audio = read(baseline / "summary.json")["silent_inputs"]
        require(digest(fixture) == digest(baseline / "fixture/project.json"), "Changed authored fixture")
    fixture_bytes = {p.relative_to(fixture.parent).as_posix(): digest(p)
                     for p in fixture.parent.rglob("*") if p.is_file()}
    package = output / "package"
    reserve(24)
    run([editor, "--export-game", fixture, package], source, env, output / "export.log", 2400)
    after_export = {p.relative_to(fixture.parent).as_posix(): digest(p)
                    for p in fixture.parent.rglob("*") if p.is_file()}
    require(after_export == fixture_bytes, "Export changed input bytes or created unexpected operation files")
    seal = verified_manifest(package)
    verify_silent_package(package, audio)
    native = env.copy()
    native.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
    profile = output / "profile"
    profile.mkdir()
    (profile / ".first-slots-fixture").write_bytes(b"ModuleEngine isolated G1 persistence fixture\n")
    a = Player(package, profile, output / "a.jsonl", native)
    b = None
    try:
        ready_a = a.receive()
        require(ready_a and "ready" in ready_a, "First packaged Player did not initialize")
        neutral_a = a.step()
        b = Player(package, profile, output / "b.jsonl", native)
        ready_b = b.receive()
        if mode == "before":
            require(ready_b and "ready" in ready_b, "Before control did not allow two owners")
            neutral_b = b.step()
            require(neutral_a["snapshot"]["module_data"]["g1.profile/1"] ==
                    neutral_b["snapshot"]["module_data"]["g1.profile/1"], "Owners did not start from the same profile")
            a.step("g1.play")
            a.step("g1.north")
            saves = list(profile.rglob("slot-*.json"))
            require(len(saves) == 1, "Expected the one G1 save slot")
            after_a = read(saves[0])
            require(after_a["data"]["campaign"]["best"].get("level01") == 1, "A did not win")
            b.step("g1.play")
            b.step("g1.east")
            after_b = read(saves[0])
            require("level01" not in after_b["data"]["campaign"]["best"], "B did not overwrite A's win")
            write(output / "lost-progress.json", {"after_a": after_a, "after_b": after_b})
        else:
            require(ready_b is None, "Second packaged Player acquired an owned slot")
            require(b.process.wait(timeout=30) != 0, "Refused Player reported success")
            b.stderr.flush()
            error = (output / "b.stderr.log").read_text()
            require("already owned" in error and "slot" in error, "No useful ownership diagnostic")
            require(not windows(b.process.pid), "Refused diagnostic Player created a visible window")
            a.step("g1.play")
            a.step("g1.north")
        write(output / "summary.json", {"head": head, "mode": mode, "editor_sha256": editor_hash,
              "player_sha256": digest(package / "Player.exe"), "seal": seal, "silent_inputs": audio,
              "a_pid": a.process.pid, "b_pid": b.process.pid, "ready_a": ready_a, "ready_b": ready_b,
              "neutral_a": neutral_a, "passed": mode == "before", "initial_free_bytes": initial_free,
              "paths":{"work":str(work),"target":env["CARGO_TARGET_DIR"],"temp":str(temp)},
              "binding_delta":binding_delta})
    finally:
        if b: b.close()
        a.close()
    if mode == "after":
        cases = after_checks(package, profile, output, native)
        window = ordinary_window(package, output / "ordinary-window", native)
        reserve(16)
        run(["cargo", "build", "--offline", "--locked", "--release", "--target", "x86_64-pc-windows-msvc",
             "-p", "module-engine-editor", "--features", "verification"], source, env,
            output / "verification-editor-build.log", 2400)
        verifier = output / "EditorVerification.exe"
        shutil.copy2(work / "target/x86_64-pc-windows-msvc/release/module-engine-editor.exe", verifier)
        run([verifier, "--g1-check", fixture, output / "g1-check"], source, env, output / "g1-check.log", 1200)
        g1 = read(output / "g1-check/g1-report.json")
        require(g1["functional_checks_passed"] and g1["resume_and_persisted_undo"] and g1["authored_source_preserved"],
                "Stock G1 reopen/persisted Undo check failed")
        summary = read(output / "summary.json")
        summary.update(passed=True, cases=list(cases), ordinary_window=window, g1_check_sha256=digest(output / "g1-check/g1-report.json"),
                       verifier_sha256=digest(verifier), baseline_input=baseline_input, fixture_files=fixture_bytes)
        write(output / "summary.json", summary)
    verified_manifest(package)


if __name__ == "__main__":
    main()

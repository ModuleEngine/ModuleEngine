"""Check one live game with the real opt-in Editor client. No keyboard or mouse injection."""
from __future__ import annotations

import argparse
import ctypes
from ctypes import wintypes
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess as sp
import time

from verify import digest, require, write


def controls_available():
    # Movement alone does not mean that the operator is using another window.
    return not any(ctypes.windll.user32.GetAsyncKeyState(key) & 0x8000
                   for key in range(1, 255))


def owned_window(editor):
    """Only query the specific test PID. Never activate or move a window."""
    u = ctypes.windll.user32
    u.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    u.IsWindowVisible.argtypes = [wintypes.HWND]
    u.IsIconic.argtypes = [wintypes.HWND]
    u.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
    u.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
    u.ClientToScreen.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.POINT)]
    found = []
    visit_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    @visit_type
    def visit(hwnd, _):
        pid = wintypes.DWORD()
        u.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if pid.value == editor.pid and u.IsWindowVisible(hwnd) and not u.IsIconic(hwnd):
            r = wintypes.RECT()
            bounds = wintypes.RECT()
            origin = wintypes.POINT()
            if (u.GetClientRect(hwnd, ctypes.byref(r)) and r.right >= 320 and r.bottom >= 180
                    and u.GetWindowRect(hwnd, ctypes.byref(bounds))
                    and u.ClientToScreen(hwnd, ctypes.byref(origin))):
                found.append(dict(pid=pid.value, hwnd=int(hwnd), client=[r.right, r.bottom],
                                  outer=[bounds.right - bounds.left, bounds.bottom - bounds.top],
                                  offset=[origin.x - bounds.left, origin.y - bounds.top]))
        return True

    require(u.EnumWindows(visit, 0) and editor.poll() is None, "Test window exited")
    return found[0] if len(found) == 1 else None


def capture(editor, event, directory, label, observations):
    from PIL import Image, ImageGrab
    require(controls_available(), "Input conflict during capture")
    handle = owned_window(editor)
    if not handle:
        return False
    file = (directory / event["rgba_file"]).resolve(strict=True)
    require(file.parent == directory and file.suffix == ".rgba", "Unexpected frame path")
    raw = file.read_bytes()
    require(len(raw) == 57600, "Incomplete game frame")
    try:
        window = ImageGrab.grab(window=handle["hwnd"]).convert("RGB")
    except OSError as exc:
        observations.append(dict(phase=label, error=str(exc), **handle))
        return False
    require(handle == owned_window(editor) and controls_available(), "Window changed during capture")
    ox, oy = (0, 0) if list(window.size) == handle["client"] else handle["offset"]
    x0, y0, x1, y1 = event["image_rect_client_px"]
    require(0 <= x0 < x1 <= handle["client"][0] and 0 <= y0 < y1 <= handle["client"][1],
            "Game viewport outside client")
    require(x1 + ox <= window.width and y1 + oy <= window.height, "Cropped client")
    # Compare the centres of all source texels, not title bars or styled UI.
    points = [(ox + int(x0 + (x + .5) * (x1 - x0) / 160),
               oy + int(y0 + (y + .5) * (y1 - y0) / 90))
              for y in range(90) for x in range(160)]
    sampled = Image.new("RGB", (160, 90))
    sampled.putdata([window.getpixel(p) for p in points])
    source = Image.frombytes("RGBA", (160, 90), raw).convert("RGB")
    observed = sampled.tobytes()
    expected = source.tobytes()
    delta = [abs(a - b) for a, b in zip(expected, observed)]
    different = sum(expected[i:i+3] != observed[i:i+3] for i in range(0, len(expected), 3))
    record = dict(phase=label, **handle, geometry=[x0, y0, x1, y1],
                  tick=event["tick"], revision=event["revision"],
                  file=file.name, source_sha256=hashlib.sha256(raw).hexdigest(),
                  sampled_rgb_sha256=hashlib.sha256(observed).hexdigest(),
                  size=window.size, max_delta=max(delta), different_texels=different)
    observations.append(record)
    if different and any(directory.glob(label + "-miss.png")):
        return False
    suffix = "-miss" if different else ""
    window.save(directory / f"{label}{suffix}.png")
    sampled.save(directory / f"{label}{suffix}-sampled.png")
    source.save(directory / f"{label}{suffix}-source.png")
    return not different


def events(directory):
    path = directory / "events.jsonl"
    if not path.exists():
        return []
    buf = path.read_bytes()
    return [json.loads(s) for s in buf.split(b"\n")[:-1] if s.strip()]


def terminate_owned(child):
    if child is not None and child.poll() is None:
        child.terminate()
        child.wait(timeout=10)


def wait_for_game(process, ready, timeout):
    limit = time.monotonic() + timeout
    while time.monotonic() < limit:
        require(process.poll() is None, "Game failed to start")
        if ready.exists() and ready.read_bytes().endswith(b"\n"):
            return json.loads(ready.read_bytes())
        time.sleep(.02)
    raise TimeoutError("Game did not announce its endpoint")

def proof(directory, game_id, mode, captures, result):
    log = events(directory)
    require(log and any(e["event"] == "completed" for e in log), "Incomplete Editor script")
    require(not any(e["event"] in {"failed", "rejected"} for e in log), "Control failed")
    sessions = [e["session"] for e in log if e["event"] == "welcome"]
    require(len(sessions) == 2 and sessions[0] < sessions[1], "Missing fresh session")
    kind = "presented" if mode == "automated" else "headless_snapshot"
    states = [e for e in log if e["event"] == kind and e.get("tick") is not None
              and e.get("session") in sessions]
    require(states and states[0]["tick"] > 0, "No connection to an already running game")
    require(all(a["tick"] <= b["tick"] and a["revision"] <= b["revision"]
                for a, b in zip(states, states[1:])), "Editor state moved backwards")
    before = [e for e in states if e["session"] == sessions[0]]
    after = [e for e in states if e["session"] == sessions[1]]
    require(before and after and before[-1]["tick"] < after[0]["tick"] < after[-1]["tick"],
            "Reconnection failed to expose fresh progress")
    commands = result["commands"]
    require([c["kind"] for c in commands] == ["pause", "speed", "resume"]
            and [c["seq"] for c in commands] == [1, 2, 3], "Commands were lost or repeated")
    require(len({c["tick"] for c in commands}) == 1
            and [c["paused"] for c in commands] == [True, True, False]
            and [c["speed"] for c in commands] == [1, 3, 3], "Pause or edit did not hold")
    for c in commands:
        require(any(e["paused"] == c["paused"] and e["speed"] == c["speed"]
                    and e["tick"] >= c["tick"] and e["revision"] >= c["revision"]
                    for e in states), "Applied command not observed")
    require(result["success"] and result["game_id"] == game_id
            and not result["paused"] and result["speed"] == 3
            and result["final_tick"] == result["ticks"] > after[-1]["tick"]
            and result["peak_pending"] <= result["capacity"] == 1, "Game did not continue")
    if mode == "automated":
        require(set(captures) == {"paused", "speed3_paused"}, "Missing actual window evidence")
        require(len({o["source_sha256"] for o in captures.values()}) == 2,
                "Parameter change did not alter the submitted image")
    return dict(sessions=sessions, first=states[0], last_before_disconnect=before[-1],
                first_reconnected=after[0], last=after[-1], commands=commands,
                game_final_tick=result["final_tick"], mode=mode, evidence=captures,
                events_sha256=digest(directory / "events.jsonl"))


def check(game, editor, root, mode):
    # All files belong to this experiment, not the user's project or UI profile.
    game_dir, editor_dir = root / "game", root / "client"
    game_dir.mkdir(parents=True)
    editor_dir.mkdir()
    secrets_dir = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]) / ("handshake-" + mode)
    secrets_dir.mkdir()
    input_game, input_editor = secrets_dir / "game.json", editor_dir / "editor.json"
    game_id, token = secrets.token_hex(16), secrets.token_hex(32)
    ready_file = root / "ready.json"
    g = e = None
    observations, captures = [], {}
    env = dict(os.environ)
    env.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
    env.pop("MODULE_ENGINE_PROJECT", None)
    for key in ("USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA"):
        private = secrets_dir / key
        private.mkdir()
        env[key] = str(private)
    write(input_game, dict(mode="async", game_id=game_id, token=token, gate=False,
                           ticks=1200, warmup=0, hz=60, instances=32, trace=False,
                           timeout_ms=50000, reject_at=0))
    try:
        with (ready_file.open("xb") as announce, (root / "game.log").open("xb") as game_log,
              (root / "editor.log").open("xb") as editor_log):
            g = sp.Popen([game, "--game", input_game], cwd=game_dir, env=env,
                         stdin=sp.DEVNULL, stdout=announce, stderr=game_log)
            ready = wait_for_game(g, ready_file, 6)
            require(ready["pid"] == g.pid and ready["game_id"] == game_id
                    and ready["op"] == "ready" and 0 < ready["port"] < 65536, "Game identity")
            time.sleep(.5)
            write(input_editor, dict(mode=mode, game_id=game_id, token=token,
                                     port=ready["port"], timeout_ms=30000))
            if mode == "automated":
                require(controls_available(), "Operator input active, window deferred")
            require(g.poll() is None, "Game exited before attach")
            e = sp.Popen([editor, "--async-game-editor", input_editor], cwd=editor_dir, env=env,
                         stdin=sp.DEVNULL, stdout=editor_log, stderr=editor_log)
            write(root / "pids.json", dict(game=g.pid, editor=e.pid, game_id=game_id))
            limit = time.monotonic() + 36
            while e.poll() is None:
                require(time.monotonic() < limit, "Editor did not finish")
                if mode == "automated":
                    frames = [ev for ev in events(editor_dir) if ev["event"] == "presented"
                              and ev.get("rgba_file") and ev.get("image_rect_client_px")]
                    if frames:
                        frame = frames[-1]
                        label = frame["phase"]
                        if label in ("paused", "speed3_paused") and label not in captures:
                            if capture(e, frame, editor_dir, label, observations):
                                captures[label] = observations[-1]
                time.sleep(.10)
            require(e.returncode == 0, f"Editor exit {e.returncode}")
            require(g.wait(timeout=24) == 0, "Game failed after detach")
        result = json.loads((game_dir / "result.json").read_bytes())
        require(result["pid"] == g.pid, "Wrong game process")
        return proof(editor_dir, game_id, mode, captures, result)
    finally:
        terminate_owned(e)
        terminate_owned(g)
        input_game.unlink(missing_ok=True)
        input_editor.unlink(missing_ok=True)
        write(root / "captures.json", observations)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("game", type=Path)
    p.add_argument("editor", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("stage", choices=("window", "editor"))
    args = p.parse_args()
    base = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve()
    expected = base.parent.parent / "results" / base.name / "artifacts/async-game"
    require(os.name == "nt" and base.drive.upper() == "E:"
            and args.game.resolve() == expected / "Game.exe"
            and args.editor.resolve() == expected / "module-engine-editor.exe"
            and args.output.resolve() == expected / "editor", "Foreign paths")
    root = args.output.resolve()
    root.mkdir()
    stages = ["headless"]
    if args.stage == "window":
        # Use the same physical client area as the renderer on scaled displays.
        ctypes.windll.user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4))
        stages.append("automated")
    data = {}
    for mode in stages:
        data[mode] = check(args.game, args.editor, root / mode, mode)
        write(root / (mode + ".json"), data[mode])
    write(root / "summary.json", data)


if __name__ == "__main__":
    main()

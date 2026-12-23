"""Own just one game and at most one Editor. No global input or focus changes."""
import ctypes
import ctypes.wintypes
import json
import os
from pathlib import Path
import secrets
import subprocess
import threading
import time

from verify import ROOT, digest, isolated, load, profile, reserve, write
from metrics import WIDTH, HEIGHT, SIZE, PROTOCOL, compare_frames, require
from reader import observe
from async_game.editor_check import controls_available, owned_window, terminate_owned
from rust_prototypes.p2_run import working_set

WARMUP, TICKS = 120, 300
TAPE = "g1-loop-v1"
DISPLAYS = ("standalone-window", "editor")


def qpc():
    t = ctypes.c_longlong()
    require(ctypes.windll.kernel32.QueryPerformanceCounter(ctypes.byref(t)), "QPC missing")
    return t.value


def lines(path):
    return [json.loads(x) for x in path.read_bytes().splitlines() if x]


def viewport(child, directory, window, record):
    """Attempt a capture only during the specified hold, outside all timing series."""
    from PIL import Image, ImageGrab

    events = directory / "events.jsonl"
    if not events.exists():
        return False
    rows = [json.loads(x) for x in events.read_bytes().split(b"\n")[:-1] if x]
    shown = [e for e in rows if e["event"] == "presented" and e.get("tick") == 240]
    if not shown:
        return False
    event = shown[-1]
    require(owned_window(child) == window and controls_available(), "Client changed")
    x, y, right, bottom = event["image_rect_client_px"]
    require((right-x, bottom-y) == (WIDTH, HEIGHT) and min(x, y) >= 0
            and right <= window["client"][0] and bottom <= window["client"][1],
            "Expected the complete unscaled client area")
    # An HWND can contain non-client borders or extend off-screen even when
    # GetClientRect has exactly the requested dimensions. Check the actual
    # physical rectangle on the single display used by the test.
    user = ctypes.windll.user32
    origin = ctypes.wintypes.POINT()
    require(user.ClientToScreen(window["hwnd"], ctypes.byref(origin)), "No client origin")
    desktop = [user.GetSystemMetrics(0), user.GetSystemMetrics(1)]
    record["placement"] = dict(origin=[origin.x, origin.y], screen=desktop, rect=[x, y, right, bottom])
    require(0 <= origin.x+x < origin.x+right <= desktop[0]
            and 0 <= origin.y+y < origin.y+bottom <= desktop[1],
            "Game image extends outside the primary display")
    try:
        picture = ImageGrab.grab(window=window["hwnd"]).convert("RGB")
    except OSError as exc:
        record.setdefault("capture_errors", []).append(str(exc))
        return False
    require(owned_window(child) == window and controls_available(), "Window changed")
    record["placement"]["captured"] = list(picture.size)
    require(list(picture.size) in (window["client"], window["outer"]), "Unknown window frame bounds")
    if list(picture.size) != window["client"]:
        ox, oy = window["offset"]
        x, y, right, bottom = x+ox, y+oy, right+ox, bottom+oy
    require(right <= picture.width and bottom <= picture.height, "Clipped game image")
    crop = picture.crop((x, y, right, bottom))
    if len(crop.getcolors(2) or []) in (1, 2):
        record["empty_captures"] = record.get("empty_captures", 0) + 1
        return False
    crop.save(directory / "presented.png")
    record["capture"] = dict(window=window, event=event, qpc=qpc(),
                             sha256=digest(directory / "presented.png"))
    return True


def check_image(game, display, record):
    from PIL import Image

    sources = list(game.glob("frame-tick240-*.rgba"))
    require(len(sources) == 1 and sources[0].stat().st_size == SIZE, "Single source frame")
    source = Image.frombytes("RGBA", (WIDTH, HEIGHT), sources[0].read_bytes())
    require(source.getextrema()[3] == (255, 255), "Non-opaque reference")
    source.convert("RGB").save(game / "source.png")
    with Image.open(display / "presented.png") as actual:
        comparison = compare_frames(source, actual)
    record["capture"].update(source_file=sources[0].name, source_sha256=digest(sources[0]),
                             comparison=comparison)
    require(not comparison["different"], "Window differs from the recorded frame")


def start(exe, flag, config, directory, env):
    directory.mkdir()
    path = directory / "config.json"
    write(path, config)
    with (directory / "stdout.log").open("xb") as out, (directory / "stderr.log").open("xb") as err:
        return subprocess.Popen([exe, flag, path], cwd=directory, env=env,
                                stdin=subprocess.DEVNULL, stdout=out, stderr=err)


def get_ready(game, path, unique):
    limit = time.monotonic() + 45
    while time.monotonic() < limit:
        require(game.poll() is None, "Game exited before readiness")
        if path.is_file():
            try:
                ready = load(path)
            except (json.JSONDecodeError, UnicodeDecodeError):
                pass  # writer still owns the file
            else:
                require(ready["op"] == "ready" and ready["protocol"] == PROTOCOL
                        and (ready["pid"], ready["game_id"]) == (game.pid, unique)
                        and (ready["width"], ready["height"], ready["frame_bytes"])
                        == (WIDTH, HEIGHT, SIZE) and ready["clock"]["kind"] == "qpc"
                        and ready["clock"]["frequency"] > 0, "Unexpected Game")
                return ready
        time.sleep(.01)
    raise TimeoutError("Game did not reach readiness")


def run(base, label, variant, *, control=False, commands=False, profiling=False):
    work = isolated(Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]))
    reserve(work, 4)
    path = base / label
    path.mkdir()
    env = profile(os.environ, work / label)
    project = base / "fixture/project.json"
    unique, token = secrets.token_hex(16), secrets.token_hex(32)
    window = variant in DISPLAYS
    if window:
        ctypes.windll.user32.GetForegroundWindow.restype = ctypes.c_void_p
        require(controls_available(), "Active input before desktop run")
    mode = variant if variant in ("no-consumer", "standalone-window") else "stream"
    cfg = dict(mode=mode, project=str(project), backend_root=str(ROOT),
               ticks=TICKS, warmup=WARMUP, hz=60, tape=TAPE,
               capture_ticks=[60, 240] if control else [], hash_frames=control,
               hold_tick=240 if window and control else 0,
               hold_ms=6000 if window and control else 0, profiling=profiling,
               game_id=unique, token=token, timeout_ms=30000)
    evidence = dict(variant=variant, memory=[], control=control, commands=commands,
                    profiling=profiling, fixture=digest(project))
    gd, ed = path / "game", path / "editor"
    finished = threading.Event()
    game = editor = reader = None
    try:
        game = start(base / "Game.exe", "--native-scene-game", cfg, gd, env)
        ready = get_ready(game, gd / "ready.json", unique)
        require(ready["project_sha256"] == evidence["fixture"], "Wrong live project")
        if variant in ("editor", "headless"):
            editor_cfg = dict(mode="headless" if variant == "headless" else "automated",
                              game_id=unique, token=token, port=ready["port"],
                              commands=commands, timeout_ms=30000, backend_root=str(ROOT))
            editor = start(base / "Editor.exe", "--native-scene-editor", editor_cfg, ed,
                           profile(os.environ, work / label / "editor"))
        elif mode == "stream":
            reader = threading.Thread(target=observe,
                                      args=(ready, token, variant, finished, evidence), daemon=True)
            reader.start()
        display, monitor = (ed, editor) if editor else (gd, game)
        limit = time.monotonic() + 60
        handle = None
        while game.poll() is None:
            require(time.monotonic() < limit, "Unbounded Game or stalled reader")
            require("error" not in evidence, evidence.get("error"))
            if editor and editor.poll() is not None:
                require(editor.returncode == 0 and game.wait(timeout=3) == 0, "Early Editor exit")
                break
            if window:
                require(controls_available(), "External input during desktop run")
                if (not handle or control and "capture" not in evidence) and monitor.poll() is None:
                    handle = owned_window(monitor) if monitor.poll() is None else None
                    if handle and control and not evidence.get("capture"):
                        viewport(monitor, display, handle, evidence)
                if handle:
                    evidence.setdefault("window", handle)
                    focused = ctypes.windll.user32.GetForegroundWindow() == handle["hwnd"]
                    if focused:
                        evidence["focused"] = True
                    elif evidence.get("focused"):
                        require(not ctypes.windll.user32.IsWindowVisible(handle["hwnd"]),
                                "Test window lost focus")
            evidence["memory"].append(dict(qpc=qpc(), game=working_set(game.pid),
                                           editor=working_set(editor.pid) if editor else None))
            time.sleep(.05)
        finished.set()
        require(game.wait(timeout=10) == 0, "Game failed")
        if reader:
            reader.join(timeout=12)
            require(not reader.is_alive() and "error" not in evidence, "Reader failed")
        if editor:
            require(editor.wait(timeout=15) == 0, "Editor failed to detach")
        if window:
            require(evidence.get("window"), "No visible test window")
            if control:
                require("capture" in evidence, "No capture of the held tick")
                check_image(gd, display, evidence)
        require(digest(project) == evidence["fixture"], "Authored project changed")
    finally:
        finished.set()
        terminate_owned(editor)
        terminate_owned(game)
        if reader:
            reader.join(timeout=12)
        evidence["game_exit"] = game.poll() if game else None
        evidence["editor_exit"] = editor.poll() if editor else None
        write(path / "evidence.json", evidence)
    return path

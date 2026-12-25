"""Ordinary isolated G1 windows. Imported by the stand; never activates a window.

No benchmark/verification input API, SendInput, SetForegroundWindow, cursor warp,
system volume changes or silent-asset substitution. Retry only by the coordinator
after a recorded interruption, in a fresh root.
"""
from __future__ import annotations
import ctypes as c
from ctypes import wintypes as w
import hashlib
import json
import os
from pathlib import Path
import subprocess as sp
import time
import uuid
import wave


class Interrupted(RuntimeError):
    pass


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def write(path, value):
    with path.open("x", encoding="utf8") as file:
        json.dump(value, file, indent=2, ensure_ascii=False)


class GUID(c.Structure):
    _fields_ = [("data", c.c_ubyte * 16)]

    def __init__(self, text):
        super().__init__()
        c.memmove(c.addressof(self), uuid.UUID(text).bytes_le, 16)


def com(obj, index, types, *args):
    table = c.cast(obj, c.POINTER(c.POINTER(c.c_void_p))).contents
    hr = c.WINFUNCTYPE(c.c_long, c.c_void_p, *types)(table[index])(obj, *args)
    if hr < 0:
        raise OSError(f"CoreAudio HRESULT 0x{hr & 0xffffffff:08x}")
    return hr


class Audio:
    """Read-only default-render-endpoint session meter, filtered by exact PID.

    Peak proves process audio samples, not loudspeaker output or human audibility.
    COM objects and meter are used only on this calling thread.
    """
    def __init__(self, pid):
        self.pid = pid
        self.objects = []
        self.meters = []
        self.samples = []
        self.errors = []
        self.last_scan = -10.
        self.initialized = False
        try:
            ole = c.WinDLL("ole32")
            ole.CoInitializeEx.argtypes=[c.c_void_p,w.DWORD]
            ole.CoInitializeEx.restype=c.c_long
            hr = ole.CoInitializeEx(None, 2)
            if hr < 0:
                raise OSError(f"CoInitializeEx {hr}")
            self.initialized = True
            ole.CoCreateInstance.argtypes = [c.POINTER(GUID), c.c_void_p, w.DWORD, c.POINTER(GUID), c.POINTER(c.c_void_p)]
            ole.CoCreateInstance.restype=c.c_long
            obj = c.c_void_p()
            hr = ole.CoCreateInstance(c.byref(GUID("bcde0395-e52f-467c-8e3d-c4579291692e")), None, 23,
                c.byref(GUID("a95664d2-9614-4f35-a746-de8db63617e6")), c.byref(obj))
            if hr < 0:
                raise OSError(f"CoCreateInstance {hr}")
            self.objects.append(obj)
            device = c.c_void_p()
            com(obj, 4, [c.c_int, c.c_int, c.POINTER(c.c_void_p)], 0, 0, c.byref(device))
            self.objects.append(device)
            self.manager = c.c_void_p()
            com(device, 3, [c.POINTER(GUID), w.DWORD, c.c_void_p, c.POINTER(c.c_void_p)],
                c.byref(GUID("77aa99a0-1bd6-484f-8bc7-2c654c9a9b6f")), 23, None, c.byref(self.manager))
            self.objects.append(self.manager)
        except Exception as exc:
            self.errors.append(str(exc))
            self.manager = None

    def query(self, obj, iid):
        result = c.c_void_p()
        com(obj, 0, [c.POINTER(GUID), c.POINTER(c.c_void_p)], c.byref(GUID(iid)), c.byref(result))
        self.objects.append(result)
        return result

    def sample(self, elapsed):
        try:
            if not self.meters and self.manager and time.monotonic() - self.last_scan > .25:
                self.last_scan = time.monotonic()
                sessions = c.c_void_p()
                com(self.manager, 5, [c.POINTER(c.c_void_p)], c.byref(sessions))
                try:
                    count = c.c_int()
                    com(sessions, 3, [c.POINTER(c.c_int)], c.byref(count))
                    for index in range(count.value):
                        control = c.c_void_p()
                        com(sessions, 4, [c.c_int, c.POINTER(c.c_void_p)], index, c.byref(control))
                        try:
                            control2=c.c_void_p()
                            com(control,0,[c.POINTER(GUID),c.POINTER(c.c_void_p)],c.byref(GUID("bfb7ff88-7239-4fc9-8fa2-07c950be9c6d")),c.byref(control2))
                            owner = w.DWORD()
                            try:com(control2, 14, [c.POINTER(w.DWORD)], c.byref(owner))
                            finally:com(control2,2,[])
                            if owner.value == self.pid:
                                meter = self.query(control, "c02216f6-8c67-4b5b-9d00-d008e73e0064")
                                volume = self.query(control, "87ce5498-68d6-44e5-9215-6da47ef883d8")
                                self.meters.append((meter, volume))
                        finally:
                            com(control, 2, [])
                finally:
                    com(sessions, 2, [])
            for meter, volume in self.meters:
                peak = c.c_float(); muted = w.BOOL()
                com(meter, 3, [c.POINTER(c.c_float)], c.byref(peak))
                com(volume, 6, [c.POINTER(w.BOOL)], c.byref(muted))
                self.samples.append(dict(elapsed_seconds=elapsed, pid=self.pid,
                                         peak=float(peak.value), muted=bool(muted.value)))
        except Exception as exc:
            if str(exc) not in self.errors:
                self.errors.append(str(exc))

    def close(self):
        for obj in reversed(self.objects):
            try:
                com(obj, 2, [])
            except Exception:
                pass
        self.objects.clear()
        self.meters.clear()
        if self.initialized:
            ole=c.WinDLL("ole32");ole.CoUninitialize.restype=None;ole.CoUninitialize()
            self.initialized=False


def window_ticket(user, hwnd, process, title, path):
    from garden_session import owned_process
    pid = w.DWORD()
    name = c.create_unicode_buffer(256)
    user.GetWindowTextW.argtypes = [w.HWND, w.LPWSTR, c.c_int]
    user.GetWindowThreadProcessId(hwnd, c.byref(pid))
    if (process.poll() is not None or pid.value != process.pid or not user.IsWindowVisible(hwnd)
            or not user.GetWindowTextW(hwnd, name, len(name)) or name.value != title):
        return False
    require(owned_process(process), "Unexpected OS image for the current Player")
    temp = path.with_suffix(".tmp")
    write(temp, dict(pid=pid.value, hwnd=int(hwnd), title=name.value,
                     exe=str(Path(process.args[0]).resolve(strict=True)), created_ns=time.time_ns()))
    temp.rename(path)
    return True


def visible_client(user, hwnd, pid, *, expected=(1920, 1080)):
    """Sample only the expected client. Do not record any other window."""
    owner = w.DWORD()
    rect = w.RECT()
    user.GetWindowThreadProcessId(hwnd, c.byref(owner))
    if (owner.value != pid or user.GetForegroundWindow() != hwnd or not user.IsWindowVisible(hwnd)
            or user.IsIconic(hwnd) or not user.GetClientRect(hwnd, c.byref(rect))
            or (rect.right, rect.bottom) != expected):
        return False
    origin = w.POINT()
    if not user.ClientToScreen(hwnd, c.byref(origin)):
        return False
    width, height = expected
    for x, y in ((1, 1), (width - 2, 1), (width // 2, height // 2),
                 (1, height - 2), (width - 2, height - 2)):
        if user.WindowFromPoint(w.POINT(origin.x + x, origin.y + y)) != hwnd:
            return False
    return user.GetForegroundWindow() == hwnd


def focus_coverage(report, launch):
    """Bracket ticks 61..300 without assuming synchronized clock origins.

    The in-process clock starts after Popen begins. Its last relative timestamp
    precedes the first observation of a finished report. Use the outer bounds,
    including the previous and next ticks, so startup selection cannot count.
    """
    sims = report["simulation_tick_samples"]
    hints = report["window_visible_samples"]
    frames = report["presentation_samples"]
    samples = launch["visibility"]
    def tick(frame):
        return frame["metadata"]["provenance"]["current_tick"]
    before = [f for f in frames if tick(f) <= 60]
    after = [f for f in frames if tick(f) > 300]
    count = sum(61 <= t <= 300 for t in sims)
    reasons = []
    if not before or not after or not count:
        reasons.append("incomplete_tick_bracket")
    if not samples or not launch.get("report_seen_ms"):
        reasons.append("missing_window_observation")
    if reasons:
        return dict(eligible=False, reasons=reasons)
    # A delayed GPU completion at tick 60 can follow later simulation steps.
    # Fresh GameSession starts at tick 0 with an empty accumulator. The actor
    # starts after process launch and consumes 1/60 s per fixed step. Even with
    # catch-up, sampling input for step 61 cannot precede launch + 1 s.
    first = min(1000., before[-1]["completed_since_start_ms"])
    if "stand_control" in report or "permission_ms" in launch:
        # Permission is sampled *before* its atomic publication. The
        # simulation can only start later. Require coverage before permission
        # itself, even for single-step diagnostics that run faster than 60 Hz.
        gate = report.get("stand_control", {})
        first = launch.get("permission_ms")
        grant = gate.get("permission_seen_since_ready_ms")
        start = gate.get("simulation_start_since_ready_ms")
        if (first is None or grant is None or start is None or start < grant or grant < 0
                or first > launch.get("permission_written_ms", -1)
                or gate.get("failure") is not None or gate.get("through_tick") != 300):
            return dict(eligible=False, reasons=["missing_or_invalid_start_receipt"])
        if not all(h is not False for h in hints):
            reasons.append("negative_player_visibility")
    last = max(frames[-1]["observed_since_start_ms"],
               report["window_swapchain"]["samples"][-1]["since_start_ms"])
    origin_max = launch["report_seen_ms"] - last
    end = origin_max + after[0]["observed_since_start_ms"]
    # Poll every 25 ms. Require a 100 ms lead-in before the earliest possible
    # start and reject gaps of more than four periods, including both edges.
    left = [i for i, s in enumerate(samples) if s[0] <= first - 100]
    right = [i for i, s in enumerate(samples) if s[0] >= end]
    if not left or not right or origin_max < 0 or end <= first or (
            "permission_ms" in launch and origin_max < first):
        reasons.append("unbounded_time_or_coverage")
    # Aggregate focus can refute the window trace, never establish its timing.
    if (len(hints) != len(sims) or len(sims) != report["measured_completed"]
            or report["focused_frames"] < count
            or any(h is False for h, t in zip(hints, sims) if 61 <= t <= 300)):
        reasons.append("contradictory_player_evidence")
    window = samples[left[-1]:right[0]+1] if left and right else []
    gaps = [b[0] - a[0] for a, b in zip(window, window[1:])]
    if not gaps or min(gaps) <= 0 or max(gaps) > 100:
        reasons.append("window_sample_gap")
    if any(not s[1] for s in window):
        reasons.append("missing_focus_or_visible_client")
    return dict(eligible=not reasons, reasons=reasons, callback_count=count,
                latest_clock_origin_ms=origin_max, earliest_start_ms=first,
                latest_end_ms=end, samples=len(window), max_gap_ms=max(gaps, default=None),
                visibility_unknown_in_player=sum(v is None for v in hints),
                scope="Own foreground, dimensions and client points sampled on Windows. No OS display timing.")


def live_frame_matches(image, size, menu):
    """Distinguish the G1 primary menu from an early or unchanged surface."""
    if image.size != size:
        return False
    width, height = size
    rgb = image.convert("RGB")
    center = rgb.crop((width//10, height//10, width*9//10, height*9//10))
    if not any(high - low > 8 for low, high in center.getextrema()):
        return False
    scale = min(width / 1280., height / 720.)

    def sampled(x, y, expected):
        point = (round((width - 1280*scale)/2 + x*scale), round((height - 720*scale)/2 + y*scale))
        return all(abs(value - ref) <= 3 for value, ref in zip(rgb.getpixel(point), expected))

    # G1 ui.rs menu, not an allowance on the benchmark pixel comparisons.
    primary = all(sampled(x, y, (31, 91, 78)) for x, y in
                  ((86, 411), (347, 410), (91, 439), (344, 439)))
    secondary = sampled(80, 483, (249, 244, 227)) and sampled(353, 551, (249, 244, 227))
    accent = sampled(87, 309, (224, 167, 72))
    if menu:
        return primary and secondary and accent
    return not primary and not secondary and not accent


def primary_action(key, verify_menu):
    """Fresh window: tab past the clickable canvas to Play or Continue."""
    key(0x09)
    key(0x09)
    verify_menu()
    key(0x0D)


def key_messages(vk, scan):
    require(vk in (0x09, 0x0D, 0x26) and 0 < scan < 256, "Unexpected G1 key")
    # Only the dedicated Up arrow has the extended-key flag.
    bits = 1 | (scan << 16) | ((1 << 24) if vk == 0x26 else 0)
    return ((0x100, vk, bits), (0x101, vk, bits | (1 << 30) | (1 << 31)))


class StartupVisibility:
    """Wait only for initial client geometry. Never restore a lost foreground."""
    def __init__(self):
        self.acquired = False
        self.since = None
        self.size = None

    def update(self, now, current, size):
        if self.acquired and not current:
            raise Interrupted("Foreground lost during startup")
        self.acquired |= current
        if not current or size is None:
            self.since = self.size = None
        elif self.since is None or size != self.size:
            self.size, self.since = size, now
        return self.since is not None and now - self.since >= .30


def run_live(label, exe, content, root, env, *, before_launch):
    require(os.name == "nt" and label in ("A", "B", "R"), "Windows A/B/R only")
    exe, content, root = map(Path, (exe, content, root))
    require(all(p.is_absolute() for p in (exe, content, root)), "absolute paths required")
    require(exe.is_file() and content.is_dir() and not root.exists(), "unexpected input/root")
    require(root.parent.resolve(strict=True).drive.upper() == "E:", "isolated E: root required")
    for path in (exe, content, root.parent):
        for node in path.parents:
            require(not node.is_symlink() and not (getattr(node.stat(), "st_file_attributes", 0) & 0x400), "reparse ancestor")
        require(not path.is_symlink(), "reparse input")
    if label != "B":
        require(exe.parent.resolve() == content.resolve(), "A/R content must be beside EXE")
    root.mkdir()
    state = root / "state-root"; state.mkdir()
    write(state / ".native-garden-live.json", dict(schema="native-garden-live.v1", label=label))
    user = c.WinDLL("user32", use_last_error=True)
    user.GetForegroundWindow.restype = w.HWND
    user.GetWindowThreadProcessId.argtypes = [w.HWND, c.POINTER(w.DWORD)]
    user.IsWindowVisible.argtypes = [w.HWND]; user.IsIconic.argtypes = [w.HWND]
    user.GetClientRect.argtypes = [w.HWND, c.POINTER(w.RECT)]
    user.ClientToScreen.argtypes = [w.HWND, c.POINTER(w.POINT)]
    user.WindowFromPoint.argtypes = [w.POINT]
    user.WindowFromPoint.restype = w.HWND
    user.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
    user.GetAsyncKeyState.argtypes = [c.c_int]; user.GetAsyncKeyState.restype = c.c_short
    user.MapVirtualKeyW.argtypes = [w.UINT, w.UINT]
    enum_type = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    user.EnumWindows.argtypes = [enum_type, w.LPARAM]
    prior = int(user.GetForegroundWindow() or 0)
    started = time.monotonic()
    report = dict(label=label, passed=False, initial_foreground=prior, exe=str(exe),
        exe_sha256=digest(exe), content=str(content), state_root=str(state),
        inputs=[], launches=[], sound_scope="Read-only own-PID CoreAudio peak; not acoustic audibility",
        focus_policy="No activation, global input, cursor movement or foreground restoration calls")
    report["wav_inputs"]=[]
    def observe_wavs():
        for path in sorted(content.rglob("*.wav")):
            require(len(report["wav_inputs"])<64,"unexpected audio fixture count")
            with wave.open(str(path),"rb") as wav:
                nonzero=False;silence=128 if wav.getsampwidth()==1 else 0
                while True:
                    data=wav.readframes(8192)
                    if not data:break
                    nonzero=nonzero or any(b!=silence for b in data)
                report["wav_inputs"].append(dict(path=str(path.relative_to(content)),sha256=digest(path),
                    frames=wav.getnframes(),channels=wav.getnchannels(),sample_width=wav.getsampwidth(),non_silent=nonzero))
    process = None; audio = None; hwnd = None; physical_conflict = False
    journal = (root / "live.jsonl").open("x", encoding="utf8")
    def event(kind, **data):
        row=dict(event=kind, elapsed_seconds=time.monotonic()-started, **data)
        if kind=="posted":report["inputs"].append(row)
        journal.write(json.dumps(row) + "\n")
        journal.flush()
    def keys_active():
        nonlocal physical_conflict
        # Mouse motion alone is permitted. Check foreground and ownership again
        # before each event. No global input hook or key logging.
        active=any(user.GetAsyncKeyState(key) & 0x8000 for key in range(1, 256))
        physical_conflict=physical_conflict or active
        return active
    def owner():
        pid = w.DWORD()
        user.GetWindowThreadProcessId(hwnd, c.byref(pid))
        require(process.poll() is None and pid.value == process.pid, "owned window/process retired")
        require(user.IsWindowVisible(hwnd) and not user.IsIconic(hwnd), "owned window not visible")
        rect = w.RECT(); require(user.GetClientRect(hwnd, c.byref(rect)), "client rect unavailable")
        require(rect.right >= 640 and rect.bottom >= 360, "unexpected small client")
        return rect.right, rect.bottom
    def guard():
        nonlocal physical_conflict
        size = owner()
        if keys_active():
            raise Interrupted("Physical input active; stopped without activation")
        if not visible_client(user, hwnd, process.pid, expected=size):
            physical_conflict = True
            raise Interrupted("Foreground or client visibility lost; stopped without activation")
        if audio:
            audio.sample(time.monotonic()-started)
    def pause(seconds):
        end = time.monotonic()+seconds
        while time.monotonic() < end:
            guard(); time.sleep(.02)
    def post(message, first=0, second=0):
        guard(); require(user.PostMessageW(hwnd, message, first, second), "owned PostMessage failed")
        event("posted",message=message,first=first,second=second,pid=process.pid,hwnd=int(hwnd))
    def key(vk):
        down, up = key_messages(vk, user.MapVirtualKeyW(vk,0))
        event("key", virtual_key=vk, pid=process.pid, hwnd=int(hwnd))
        post(*down);pause(.08);post(*up);pause(.25)
    def capture(name, *, menu=False):
        from PIL import ImageGrab
        guard()
        geometry = owner()
        deadline = time.monotonic() + 12
        attempts = consecutive = 0
        last = None
        while time.monotonic() < deadline:
            guard()
            attempts += 1
            try:
                last = ImageGrab.grab(window=int(hwnd))
            except OSError as error:
                event("unavailable", file=name, error=str(error))
                consecutive = 0
            else:
                guard()
                require(owner() == geometry, "window changed while capturing")
                consecutive = consecutive + 1 if live_frame_matches(last, geometry, menu) else 0
                if consecutive >= 2:
                    last.save(root / name)
                    event("capture", file=name, sha256=digest(root/name), pid=process.pid,
                          hwnd=int(hwnd), client=list(geometry), image=list(last.size),
                          attempts=attempts, matched_menu=menu)
                    return geometry
            pause(.20)
        if last is not None:
            last.save(root / ("rejected-" + name))
        report.setdefault("capture_errors", []).append(dict(
            file=name, error="No stable recognizable owned game surface", attempts=attempts))
        raise RuntimeError("No verified game surface before further input: " + name)
    def select_primary(size, name):
        def verify_menu():
            require(capture(name, menu=True) == size == owner(),
                    "Window changed since menu verification")
        primary_action(key, verify_menu)
    def save():
        files=list(state.rglob("slot-*.json"))
        require(len(files)<=1,"unexpected multiple profile slots")
        return files[0] if files else None
    def wait_save(predicate, seconds=15):
        end=time.monotonic()+seconds
        while time.monotonic()<end:
            guard(); path=save()
            if path:
                value=json.loads(path.read_bytes())
                if predicate(value):return path,value
            time.sleep(.025)
        raise RuntimeError("real G1 save condition not reached after ordinary input")
    def launch(number):
        nonlocal process,audio,hwnd,physical_conflict
        before_launch()
        if keys_active():raise Interrupted("Physical input active before launch")
        launch_prior=int(user.GetForegroundWindow() or 0)
        args=[str(exe),"--state-root",str(state)]
        if label=="B":args += ["--content-root",str(content)]
        with (root/f"launch-{number}.log").open("xb") as log:
            process=sp.Popen(args,cwd=exe.parent,env=dict(env),stdout=log,stderr=sp.STDOUT)
        report["launches"].append(dict(pid=process.pid,argv=args,prior_foreground=launch_prior))
        event("launch",pid=process.pid,argv=args)
        if number == 1 and label == "B":
            from garden_display import probe
            report["observation_access"] = probe(process.pid)
            write(root / "observation-access.json", report["observation_access"])
        end=time.monotonic()+120
        announced=None
        startup = StartupVisibility()
        while time.monotonic()<end and process.poll() is None:
            if keys_active():raise Interrupted("Physical input before ready")
            candidates=[]
            @enum_type
            def visit(handle,_):
                pid=w.DWORD();rect=w.RECT()
                user.GetWindowThreadProcessId(handle,c.byref(pid))
                if pid.value==process.pid and user.IsWindowVisible(handle) and not user.IsIconic(handle) and user.GetClientRect(handle,c.byref(rect)) and rect.right>=640 and rect.bottom>=360:
                    candidates.append(handle)
                return True
            require(user.EnumWindows(visit,0),"window enumeration failed")
            require(len(candidates)<=1,"multiple owned game windows")
            foreground=user.GetForegroundWindow()
            if candidates and not announced:
                if window_ticket(user, candidates[0], process, "Crate Garden", root / f"owner-{number}.json"):
                    announced=candidates[0]
                    hwnd=announced
                    event("window",pid=process.pid,hwnd=int(hwnd),foreground=foreground==hwnd)
            current = bool(announced and candidates == [announced] and foreground == announced)
            size = owner() if current else None
            if current and not visible_client(user, hwnd, process.pid, expected=size):
                if user.GetForegroundWindow() != hwnd:
                    raise Interrupted("Foreground changed during visibility check")
                size = None
            if startup.update(time.monotonic(), current, size):
                event("stable_client", pid=process.pid, hwnd=int(hwnd), size=size,
                      stable_seconds=time.monotonic()-startup.since)
                audio=Audio(process.pid)
                pause(1.5)
                require(owner() == size, "Client resized before readiness")
                event("verified_ready", pid=process.pid, hwnd=int(hwnd), size=owner())
                return
            if foreground not in (launch_prior,0) and foreground not in candidates:
                physical_conflict=True
                raise Interrupted("Another window acquired foreground during startup")
            time.sleep(.05)
        if process.poll() is not None:
            raise RuntimeError(f"Game exited before ordinary window readiness: {process.returncode}")
        raise Interrupted("Game did not naturally acquire its own visible foreground window")
    def close():
        guard();post(0x10)
        code=process.wait(timeout=30)
        require(code==0,"ordinary game exit was not zero")
        event("normal_exit",pid=process.pid,exit_code=code)
        if audio:
            report.setdefault("audio",[]).append(dict(pid=process.pid,samples=audio.samples,errors=audio.errors))
            audio.close()
    try:
        observe_wavs()
        launch(1);menu_size=capture("menu.png", menu=True)
        path=save()
        require(path is None or json.loads(path.read_bytes())["data"]["campaign"]["best"].get("level01") is None,"fresh profile already won")
        select_primary(menu_size, "before-play.png")
        capture("before-move.png")
        path,before=wait_save(lambda v:"campaign" in v.get("data",{}))
        (root/"before-save.json").write_bytes(path.read_bytes())
        key(0x26)  # Native G1 ArrowUp -> g1.north, First Seed solves in one move.
        path,won=wait_save(lambda v:v["data"]["campaign"]["best"].get("level01")==1)
        accepted=path.read_bytes();(root/"won-save.json").write_bytes(accepted)
        require(before!=won,"move did not change real saved state")
        pause(.5);capture("victory.png");close()
        require(path.read_bytes()==accepted,"normal exit changed accepted progress")
        hwnd=None;audio=None
        launch(2);menu_size=capture("reopened-menu.png", menu=True)
        require(path.read_bytes()==accepted,"reopen rewrote accepted save")
        select_primary(menu_size, "before-continue.png")
        capture("reopened-game.png")
        require(json.loads(path.read_bytes())["data"]["campaign"]["best"].get("level01")==1,"reopen lost win")
        close();require(path.read_bytes()==accepted,"reopen/close changed saved bytes")
        sound=any(s["peak"]>0 and not s["muted"] for a in report.get("audio",[]) for s in a["samples"]) and any(row["non_silent"] for row in report["wav_inputs"])
        report.update(passed=sound,real_move=True,win_best=1,normal_exits=2,reopened=True,
            save_sha256=hashlib.sha256(accepted).hexdigest(),audio_stream_observed=sound,
            acoustic_audibility_verified=False,final_foreground=int(user.GetForegroundWindow() or 0),
            focus_restoration="OS-managed after normal owned WM_CLOSE; never forced")
        if not sound:report["limitation"]="No non-muted positive own-process audio peak observed"
    except Exception as exc:
        report.update(passed=False,error_type=type(exc).__name__,error=str(exc),interrupted=isinstance(exc,Interrupted),
            retry_policy="Coordinator may retry only this interrupted case in a fresh root after conditions restored" if isinstance(exc,Interrupted) else "Not a retry eligibility claim")
        event("failure",type=type(exc).__name__,message=str(exc))
    finally:
        if process is not None and process.poll() is None:
            # Never post into an unowned/foreign window. No foreground restoration.
            if hwnd:
                pid=w.DWORD();user.GetWindowThreadProcessId(hwnd,c.byref(pid))
                if pid.value == process.pid:
                    user.PostMessageW(hwnd, 0x10, 0, 0)
            try:process.wait(timeout=10)
            except sp.TimeoutExpired:
                process.kill();process.wait(timeout=10);report["forced_cleanup_of_owned_pid"]=True;report["passed"]=False
        if audio:
            if not any(a["pid"]==audio.pid for a in report.get("audio",[])):
                report.setdefault("audio",[]).append(dict(pid=audio.pid,samples=audio.samples,errors=audio.errors))
            audio.close()
        report["exe_unchanged"]=digest(exe)==report["exe_sha256"]
        report["physical_conflict"]=physical_conflict
        report["elapsed_seconds"]=time.monotonic()-started
        report["passed"] = report["passed"] and report["exe_unchanged"] and not report.get("capture_errors")
        write(root/"live.json",report);journal.close()
    return report

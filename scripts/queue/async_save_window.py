"""Operator-armed G1 window observations. No activation or input injection."""
import ctypes as c
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import subprocess
import time

from first_slots import USER, windows
from mf72_player_ab import require, write


class WaitingWindow:
    """One passive waiting window for a series, selected explicitly by the operator.

    A background queue cannot promise foreground to a new process. The operator
    selects the waiting window once. Launches can proceed only from that same
    foreground and every Player must independently acquire and keep its own.
    """
    def __init__(self, folder, job):
        import threading
        self.folder = folder
        self.title = f"ModuleEngine / Async saves #{job}"
        self.hwnd = None
        self.done = threading.Event()
        self.opened = threading.Event()
        self.thread = threading.Thread(target=self._show, daemon=True)
        self.user = c.WinDLL("user32", use_last_error=True)
        self.user.GetForegroundWindow.restype = w.HWND
        self.error = None

    def _show(self):
        user = self.user
        create = user.CreateWindowExW
        create.argtypes = [w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD, c.c_int, c.c_int,
                           c.c_int, c.c_int, w.HWND, w.HMENU, w.HINSTANCE, c.c_void_p]
        create.restype = w.HWND
        user.SetWindowPos.argtypes = [w.HWND, w.HWND, c.c_int, c.c_int, c.c_int, c.c_int, w.UINT]
        user.DestroyWindow.argtypes = [w.HWND]
        user.IsWindow.argtypes = [w.HWND]
        user.PeekMessageW.argtypes = [c.POINTER(w.MSG), w.HWND, w.UINT, w.UINT, w.UINT]
        user.DispatchMessageW.argtypes = [c.POINTER(w.MSG)]
        user.DispatchMessageW.restype = c.c_ssize_t
        try:
            # Standard caption and a close button. Show without activation or
            # changing z-order. No topmost flag, foreground request or input.
            handle = create(0x40000, "STATIC", self.title,
                            0x00C00000 | 0x00080000 | 0x201, 40, 40, 420, 120,
                            None, None, None, None)
            if not handle or not user.SetWindowPos(handle, None, 0, 0, 0, 0, 0x57):
                raise c.WinError(c.get_last_error())
            self.hwnd = handle
            self.opened.set()
            msg = w.MSG()
            while not self.done.wait(.02) and user.IsWindow(handle):
                while user.PeekMessageW(c.byref(msg), None, 0, 0, 1):
                    user.TranslateMessage(c.byref(msg))
                    user.DispatchMessageW(c.byref(msg))
        except Exception as exc:
            self.error = str(exc)
        finally:
            self.opened.set()
            if self.hwnd and user.IsWindow(self.hwnd):
                user.DestroyWindow(self.hwnd)

    def confirm(self, timeout=3):
        """Allow ordinary OS restoration only, never switch the foreground."""
        deadline = time.monotonic() + timeout
        user = self.user
        stable_since = None
        while time.monotonic() < deadline:
            require(self.thread.is_alive(), "Waiting window closed by operator")
            if user.GetForegroundWindow() == self.hwnd and not any(
                    user.GetAsyncKeyState(k) & 0x8000 for k in range(1, 256)):
                if stable_since is None:
                    stable_since = time.monotonic()
                if time.monotonic() - stable_since >= .75:
                    return
            else:
                stable_since = None
            time.sleep(.04)
        raise TimeoutError("No stable operator selection of the local waiting window")

    def __enter__(self):
        import sys
        self.thread.start()
        try:
            require(self.opened.wait(5) and self.hwnd and not self.error,
                    self.error or "Could not create a waiting window")
            owner = w.DWORD()
            self.user.GetWindowThreadProcessId.argtypes = [w.HWND, c.POINTER(w.DWORD)]
            self.user.GetWindowThreadProcessId(self.hwnd, c.byref(owner))
            require(owner.value == os.getpid(), "Unexpected waiting window owner")
            request = dict(title=self.title, pid=owner.value, hwnd=int(self.hwnd),
                           exe=str(Path(sys.executable).resolve()), timeout_seconds=180)
            (self.folder / "waiting-window.json").write_text(json.dumps(request), encoding="utf8")
            print("Awaiting operator selection:", json.dumps(request), flush=True)
            self.confirm(180)
            return self
        except BaseException:
            self.__exit__()
            raise

    def __exit__(self, *_):
        self.done.set()
        self.thread.join(timeout=3)
        require(not self.thread.is_alive(), "Waiting window failed to close")


def owned_process(child):
    """Check the actual OS process handle as well as the supplied Popen argv."""
    query = c.WinDLL("kernel32", use_last_error=True).QueryFullProcessImageNameW
    query.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, c.POINTER(w.DWORD)]
    name = c.create_unicode_buffer(32768)
    n = w.DWORD(len(name))
    return (child.poll() is None and query(w.HANDLE(int(child._handle)), 0, name, c.byref(n))
            and Path(name.value).samefile(child.args[0]) and child.poll() is None)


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


class Memory(c.Structure):
    _fields_ = [("size", w.DWORD), ("faults", w.DWORD)] + [
        (name, c.c_size_t) for name in ("peak", "rss", "pp", "p", "npp", "np", "page", "peak_page", "private")]


def exit_unix_ns(child):
    """Windows termination time for this verified child, after its wait completed."""
    if child.poll() is None:
        return None
    times = c.WinDLL("kernel32").GetProcessTimes
    times.argtypes = [w.HANDLE] + [c.POINTER(w.FILETIME)] * 4
    values = [w.FILETIME() for _ in range(4)]
    if not times(w.HANDLE(int(child._handle)), *(c.byref(v) for v in values)):
        return None
    end = values[1]
    windows_ticks = (end.dwHighDateTime << 32) | end.dwLowDateTime
    return (windows_ticks - 116444736000000000) * 100 if windows_ticks else None


def monitor(session, argv, env, folder, record):
    """Fail closed on input, a foreign surface, a long sampling gap or timeout."""
    USER.GetForegroundWindow.restype = w.HWND
    USER.IsIconic.argtypes = [w.HWND]
    USER.WindowFromPoint.argtypes = [w.POINT]
    USER.WindowFromPoint.restype = w.HWND
    USER.GetWindowTextW.argtypes = [w.HWND, w.LPWSTR, c.c_int]
    usage = c.WinDLL("psapi").GetProcessMemoryInfo
    usage.argtypes = [w.HANDLE, c.POINTER(Memory), w.DWORD]
    session.confirm()
    report = folder / "report/native-frame-report.json"
    require(not report.parent.exists(), "Expected a fresh benchmark directory")
    with (folder / "process.log").open("xb") as log:
        start = time.perf_counter()
        record.update(parent_start_ns=time.perf_counter_ns(), start_wall_ns=time.time_ns(),
                      exit_memory=[], exit_missed=0)
        child = subprocess.Popen(argv, cwd=argv[0].parent, env=env, stdout=log, stderr=subprocess.STDOUT)
        record.update(pid=child.pid, observations=[], argv=list(map(str, argv)))
        hwnd = None
        try:
            require(owned_process(child), "Unverified Player binary")
            while child.poll() is None:
                elapsed = 1000 * (time.perf_counter() - start)
                if not report.parent.exists():
                    record["before_report_dir_ms"] = elapsed
                require(elapsed < 120_000, "Player timed out")
                require(not any(USER.GetAsyncKeyState(k) & 0x8000 for k in range(1, 256)),
                        "Operator input, stopping this test")
                record["last_alive_ms"] = elapsed
                if report.is_file():
                    record.setdefault("report_seen_ms", elapsed)
                    # Continue on the same verified process handle until termination.
                    mem = Memory()
                    mem.size = c.sizeof(mem)
                    if usage(w.HANDLE(int(child._handle)), c.byref(mem), mem.size):
                        record["exit_memory"].append([elapsed, mem.peak, mem.private, mem.rss, mem.peak_page])
                    else:
                        record["exit_missed"] += 1
                elif hwnd is None:
                    matches = []
                    for handle in windows(child.pid):
                        title = c.create_unicode_buffer(256)
                        if USER.GetWindowTextW(handle, title, len(title)) and title.value == "ModuleEngine / Native Player benchmark":
                            matches.append(handle)
                    require(len(matches) <= 1, "Ambiguous benchmark window")
                    if matches and visible_client(USER, matches[0], child.pid):
                        hwnd = matches[0]
                        record["hwnd"] = int(hwnd)
                    else:
                        require(USER.GetForegroundWindow() in (session.hwnd, None, 0, *matches),
                                "Unexpected foreground during launch")
                elif child.poll() is None:
                    if not visible_client(USER, hwnd, child.pid):
                        require(report.is_file() or child.poll() is not None, "Foreground or visibility lost")
                    else:
                        mem = Memory()
                        mem.size = c.sizeof(mem)
                        require(usage(w.HANDLE(int(child._handle)), c.byref(mem), mem.size),
                                "Player memory unavailable")
                        record["observations"].append([elapsed, mem.peak, mem.private])
                time.sleep(.002 if "report_seen_ms" in record else .025)
            record["exit_seen_ms"] = (time.perf_counter() - start) * 1000
            record["exit_seen_ns"] = time.perf_counter_ns()
            record["seen_wall_ns"] = time.time_ns()
            record["exit_wall_ns"] = exit_unix_ns(child)
            require(child.returncode == 0 and report.is_file(), "Missing complete Player report")
            record.setdefault("report_seen_ms", (time.perf_counter() - start)*1000)
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=15)
            record["exit"] = child.returncode
            write(folder / "launch.json", record)

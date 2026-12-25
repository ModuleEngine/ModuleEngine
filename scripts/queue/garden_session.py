"""Offline checks and the native garden's explicit, single-use start receipt."""
from __future__ import annotations

import ctypes as c
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import secrets
import time


TITLE = "ModuleEngine / Native Player benchmark"
STABLE_MS = 750
MAX_GAP = 100


def require(ok, message):
    if not ok:
        raise ValueError(message)


def new_config(folder, diagnostic):
    path = folder / "stand-config.json"
    config = dict(version=1, token=secrets.token_hex(24), through_tick=300,
                  ready_timeout_seconds=120, run_timeout_seconds=45,
                  diagnostic_lockstep=diagnostic)
    with path.open("x", encoding="utf8") as f:
        json.dump(config, f)
    return path, config


def verify_ready(config, ready, owner, child_pid, exe):
    """Only an authenticated *current* process can use this run's gate."""
    require(ready["version"] == config["version"] == 1
            and ready["token"] == config["token"]
            and ready["through_tick"] == config["through_tick"] == 300
            and ready["diagnostic_lockstep"] is config["diagnostic_lockstep"]
            and ready["simulation_started"] is False
            and ready["pid"] == owner["pid"] == child_pid and child_pid > 0
            and ready["title"] == owner["title"] == TITLE
            and ready["window_id"] and owner["hwnd"] > 0
            and all(Path(row["exe"]).samefile(exe) for row in (owner, ready)),
            "Mismatched Player, stale authorization, or simulation already started")


def owned_process(child):
    """Check the actual OS process handle as well as the supplied Popen argv."""
    query = c.WinDLL("kernel32", use_last_error=True).QueryFullProcessImageNameW
    query.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, c.POINTER(w.DWORD)]
    name = c.create_unicode_buffer(32768)
    n = w.DWORD(len(name))
    return (child.poll() is None and query(w.HANDLE(int(child._handle)), 0, name, c.byref(n))
            and Path(name.value).samefile(child.args[0]) and child.poll() is None)


def stable(samples, ms=STABLE_MS):
    if not samples or samples[-1][1] is not True:
        return False
    end = prev = samples[-1][0]
    for at, ok in reversed(samples[:-1]):
        if ok is not True or not 0 < prev - at <= MAX_GAP:
            return False
        if end - at >= ms:
            return True
        prev = at
    return False


def grant(folder, config, child, hwnd, evidence, elapsed, check):
    """Start time is bounded by the pre-rename observation, never by process creation."""
    output = folder / "report"
    path = output / "stand-ready.json"
    if "permission_ms" in evidence or not path.exists() or not stable(evidence["visibility"]):
        return
    ready = json.loads(path.read_bytes())
    owner = json.loads((folder / "owner.json").read_bytes())
    verify_ready(config, ready, owner, child.pid, child.args[0])
    require(owner["hwnd"] == hwnd and owned_process(child), "Player identity changed")
    temp = output / "stand-start.tmp"
    with temp.open("x", encoding="utf8") as f:
        json.dump(dict(version=1, pid=child.pid, token=config["token"]), f)
    require(check() and child.poll() is None, "Lost ownership, focus or visibility at gate")
    at = elapsed()
    require(0 <= at - evidence["visibility"][-1][0] <= MAX_GAP, "Stale foreground observation")
    # On Windows rename refuses a pre-existing destination.
    temp.rename(output / "stand-start.json")
    evidence.update(permission_ms=at, permission_written_ms=elapsed(), ready=ready,
                    prestart_stable_ms=STABLE_MS)


class WaitingWindow:
    """One passive waiting window for a series, selected explicitly by the operator.

    A background queue cannot promise foreground to a new process. The operator
    selects the waiting window once. Launches can proceed only from that same
    foreground and every Player must independently acquire and keep its own.
    """
    def __init__(self, folder, job):
        import threading
        self.folder = folder
        self.title = f"ModuleEngine / Garden #{job}"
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


if __name__ == "__main__":
    # Single passive window. The caller selects it. No game, input, or capture.
    import sys
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve(strict=True)
    out = Path(sys.argv[1]).resolve()
    root = Path("E:/ModuleEngine-queue")
    require(work.name.isdecimal() and work == root / "work" / work.name
            and out == root / "results" / work.name / "artifacts/native-garden-focus",
            "Expected own queue job")
    out.mkdir()
    with WaitingWindow(out, int(work.name)) as session:
        selected = dict(job=work.name, pid=os.getpid(), hwnd=session.hwnd, title=session.title,
                        stable_focus=True, gameplay=False, inputs=0, captured=False)
    with (out / "confirmed.json").open("x", encoding="utf8") as file:
        json.dump(dict(selected, closed=True), file)

"""One frame from a confirmed test HWND using Windows Graphics Capture."""

import os
from pathlib import Path
import subprocess
from verify import digest, require, write


def prepare(base):
    """Compile the single-purpose observer before any test windows or series."""
    source = Path(__file__).with_name("window_probe.cpp")
    probe = base / "WindowProbe.exe"
    receipt = {"source": digest(source), "compiled": False}
    try:
        locator = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
        folder = subprocess.check_output(
            [locator, "-latest", "-products", "*", "-requires",
             "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath",
             "-utf8"], encoding="utf-8", timeout=20).strip()
        setup = Path(folder) / "VC/Auxiliary/Build/vcvars64.bat"
        require(setup.is_absolute() and setup.is_file(), "Missing x64 MSVC")
        work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]) / "window-probe"
        work.mkdir()
        require(work.resolve() == work and work.drive.upper() == "E:", "Probe storage on E required")
        cmd = [Path(os.environ["SystemRoot"]) / "System32/cmd.exe", "/d", "/c", "call",
               setup, "&&", "cl.exe", "/nologo", "/std:c++17", "/EHsc", "/permissive-",
               "/DUNICODE", "/D_UNICODE", source, "/Fe:" + str(probe),
               "/link", "windowsapp.lib", "d3d11.lib", "dwmapi.lib", "user32.lib"]
        require(not any(set(str(arg)) & set('&|<>()^%"!\n\r') for arg in
                        (source, probe, Path(os.environ["SystemRoot"]))), "Bad queue path")
        require(not set(str(setup)) & set('&|<>^%"!\n\r'), "Bad tool path")
        receipt["args"] = list(map(str, cmd))
        with (base / "probe-build.log").open("xb") as log:
            result = subprocess.run(cmd, cwd=work, stdout=log, stderr=subprocess.STDOUT, timeout=120)
        receipt.update(exit=result.returncode)
        if result.returncode == 0:
            receipt.update(compiled=True, sha256=digest(probe))
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        receipt["error"] = str(error)
    write(base / "probe-build.json", receipt)


def observe(directory, window, origin, rect, details):
    from PIL import Image
    import json
    root = directory.parent.parent
    probe = root / "WindowProbe.exe"
    build = json.loads((root / "probe-build.json").read_bytes())
    if not build["compiled"]:
        details["error"] = "Capture probe could not be built"
        return
    require(digest(probe) == build["sha256"], "Observer changed")
    try:
        run = subprocess.run([probe, str(window["pid"]), str(window["hwnd"])],
                             cwd=directory, capture_output=True, timeout=4)
        details.update(exit=run.returncode, diagnostic=run.stderr.decode(errors="replace")[:1024])
        if run.returncode:
            return
        left, top, right, bottom, x, y, stamp = json.loads(run.stdout)
        details.update(bounds=[left, top, right, bottom], origin=[x, y], system_relative_100ns=stamp)
        width, height = right-left, bottom-top
        l, t, r, b = rect
        box = (x-left+l, y-top+t, x-left+r, y-top+b)
        if ([x, y] != origin or min(box) < 0 or box[2] > width or box[3] > height
                or width > 4096 or height > 4096):
            details["error"] = "Changed or clipped OS frame"
            return
        raw = directory / "window.bgra"
        picture = Image.frombytes("RGB", (width, height), raw.read_bytes(), "raw", "BGRX")
        picture.crop(box).save(directory / "presented.png")
        details.update(file_sha256=digest(raw), box=box)
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        details["error"] = str(error)

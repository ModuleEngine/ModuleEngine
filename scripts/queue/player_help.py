"""Export two real games and record their native Escape behavior."""
import ctypes
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import time

from PIL import ImageGrab
from mf72_player_ab import digest, read, require, run, write, verified_manifest

BASE = "cdbac7ee50b05ac11a786f7128caa522e425c183"
USER = ctypes.windll.user32
ENUM = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
USER.EnumWindows.argtypes = [ENUM, w.LPARAM]
USER.GetWindowThreadProcessId.argtypes = [w.HWND, ctypes.POINTER(w.DWORD)]
USER.GetClientRect.argtypes = [w.HWND, ctypes.POINTER(w.RECT)]
USER.ClientToScreen.argtypes = [w.HWND, ctypes.POINTER(w.POINT)]
USER.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
USER.IsWindowVisible.argtypes = [w.HWND]
USER.SetForegroundWindow.argtypes = [w.HWND]


def windows(pid):
    result = []
    @ENUM
    def visit(hwnd, unused):
        owner = w.DWORD()
        USER.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and USER.IsWindowVisible(hwnd):
            result.append(hwnd)
        return True
    require(USER.EnumWindows(visit, 0), "EnumWindows failed")
    return result


def owned(hwnd):
    owner = w.DWORD()
    USER.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
    require(owner.value == ACTIVE_PROCESS.pid and ACTIVE_PROCESS.poll() is None,
            "Native handle no longer belongs to the live Player")


def post(hwnd, message, first, second):
    owned(hwnd)
    require(USER.PostMessageW(hwnd, message, first, second), "PostMessage failed")


def key(hwnd, value):
    post(hwnd, 0x100, value, 1)
    time.sleep(.1)
    post(hwnd, 0x101, value, 0xC0000001)
    time.sleep(1)


def click(hwnd, x, y):
    rect = w.RECT()
    require(USER.GetClientRect(hwnd, ctypes.byref(rect)), "No click client")
    scale = min(rect.right/1280, rect.bottom/720)
    x = int((rect.right-1280*scale)/2+x*scale)
    y = int((rect.bottom-720*scale)/2+y*scale)
    post(hwnd, 0x200, 0, (y<<16)|x)
    post(hwnd, 0x201, 1, (y<<16)|x)
    time.sleep(.1)
    post(hwnd, 0x202, 0, (y<<16)|x)
    time.sleep(1)


def capture(hwnd, target):
    owned(hwnd)
    rect = w.RECT()
    require(USER.GetClientRect(hwnd, ctypes.byref(rect)), "Missing client rectangle")
    point = w.POINT(0, 0)
    require(USER.ClientToScreen(hwnd, ctypes.byref(point)), "Missing client position")
    USER.SetForegroundWindow(hwnd)
    time.sleep(.3)
    ImageGrab.grab(window=int(hwnd)).save(target)
    return {"path": str(target), "sha256": digest(target), "width": rect.right, "height": rect.bottom}


def play(package, output, game, env):
    global ACTIVE_PROCESS
    output.mkdir()
    shots = {}
    with (output/"player.log").open("wb") as log:
        process = subprocess.Popen([package/"Player.exe", "--state-root", output/"state"],
                                   cwd=package, env=env, stdout=log, stderr=subprocess.STDOUT)
        ACTIVE_PROCESS = process
        try:
            deadline = time.monotonic()+90
            hwnd = None
            while process.poll() is None and time.monotonic()<deadline:
                found = windows(process.pid)
                if found:
                    hwnd=found[0]
                    break
                time.sleep(.1)
            require(hwnd, "Player window did not open")
            time.sleep(5)
            shots["initial"] = capture(hwnd, output/"initial.png")
            if game == "g1":
                click(hwnd, 219, 556)
                shots["settings"] = capture(hwnd, output/"settings.png")
                key(hwnd, 27)
                shots["settings_return"] = capture(hwnd, output/"settings-return.png")
                # Activate Play in the current stock menu.
                click(hwnd, 219, 424)
                shots["playing"] = capture(hwnd, output/"playing.png")
                key(hwnd, 27)
                require(process.poll() is None, "G1 Escape closed the Player")
                shots["paused"] = capture(hwnd, output/"paused.png")
                key(hwnd, 27)
                require(process.poll() is None, "G1 resume closed the Player")
                shots["resumed"] = capture(hwnd, output/"resumed.png")
                # Pause, then choose Back to menu in the stock 1280x720 canvas.
                key(hwnd, 27)
                click(hwnd, 640, 458)
                shots["returned"] = capture(hwnd, output/"returned.png")
                post(hwnd,0x10,0,0)
            else:
                key(hwnd,27)
            require(process.wait(timeout=20)==0,"Player did not close normally")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)
    return {"pid":process.pid,"exit_code":process.returncode,"captures":shots}


def silence(fixtures):
    records={}
    for wav in fixtures.rglob("*.wav"):
        old=wav.read_bytes()
        data=bytearray(old)
        require(data[:4]==b"RIFF" and data[8:12]==b"WAVE","Unexpected test audio")
        offset=12
        pcm16=False
        payload=False
        while offset+8<=len(data):
            length=struct.unpack_from("<I",data,offset+4)[0]
            require(offset+8+length<=len(data),"Invalid WAV chunk")
            if data[offset:offset+4]==b"fmt ":
                require(length >= 16, "Incomplete WAV format")
                require(struct.unpack_from("<H",data,offset+8)[0]==1 and
                        struct.unpack_from("<H",data,offset+22)[0]==16, "Expected PCM16")
                pcm16=True
            if data[offset:offset+4]==b"data":
                payload=True
                data[offset+8:offset+8+length]=bytes(length)
            offset+=8+length+length%2
        require(pcm16 and payload and len(data)==len(old), "Unproven silent WAV")
        wav.write_bytes(data)
        records[wav.relative_to(fixtures).as_posix()]={"original":__import__("hashlib").sha256(old).hexdigest(),"silent":digest(wav)}
    return records


def main():
    output=Path(sys.argv[1]).resolve()
    queue=Path(sys.argv[2]).resolve()
    mode=sys.argv[3]
    output.mkdir(parents=True)
    source=Path.cwd()
    head=subprocess.check_output(["git","rev-parse","HEAD"],text=True).strip()
    target=Path(os.environ["LOCALAPPDATA"])/"MEPlayerHelp"/mode
    temp=output/"temp"
    temp.mkdir()
    env=dict(os.environ,CARGO_TARGET_DIR=str(target),MODULE_ENGINE_RESOURCE_ROOT=str(source),TEMP=str(temp),TMP=str(temp))
    editor=output/"Editor.exe"
    if mode=="before":
        cached=queue/"results/629/artifacts/player-report/candidate/Editor.exe"
        require(digest(cached)=="3318feb48cb5af1b9599471a2833182759cec9efa540c66109c684754a3291ad","Wrong baseline Editor")
        require(not subprocess.check_output(["git","diff","--name-only","292db98d",BASE,"--","crates","Cargo.toml","Cargo.lock"]),"Baseline compilation inputs differ")
        shutil.copy2(cached,editor)
    else:
        run(["cargo","build","--offline","--locked","--release","--target","x86_64-pc-windows-msvc","-p","module-engine-editor"],source,env,output/"build.log",3600)
        shutil.copy2(target/"x86_64-pc-windows-msvc/release/module-engine-editor.exe",editor)
    result={"head":head,"mode":mode,"editor_sha256":digest(editor),"cases":{}}
    for game in ("g1","two-arenas"):
        fixture=output/"fixtures"/game/"project.json"
        run([editor,"--new",game,fixture],source,env,output/f"{game}-new.log",240)
        audio=silence(fixture.parent)
        document=read(fixture)
        assets=(document.get("asset_manifest") or {}).get("assets", {})
        for entry in assets.values():
            if entry["path"] in audio:
                entry["sha256"]=audio[entry["path"]]["silent"]
        write(fixture,document)
        package=output/"packages"/game
        run([editor,"--export-game",fixture,package],source,env,output/f"{game}-export.log",1800)
        seal=verified_manifest(package)
        text=(package/"README.txt").read_text()
        require(("Escape closes" in text)==(mode=="before"),"Unexpected exported help")
        native_env=dict(env)
        native_env.pop("MODULE_ENGINE_RESOURCE_ROOT",None)
        result["cases"][game]={"readme":text,"seal":seal,"player_sha256":digest(package/"Player.exe"),"silent_inputs":audio,"native":play(package,output/game,game,native_env)}
        verified_manifest(package)
    write(output/"summary.json",result)


if __name__=="__main__":
    main()

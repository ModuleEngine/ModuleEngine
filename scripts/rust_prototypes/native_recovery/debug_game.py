"""A real breakpoint in our own opt-in Windows x64 game, without attaching to a running app."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

POINT = "recovery_debug_probe"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def observation(text):
    """A pending breakpoint, a normal exit alone or a stop without continuation is insufficient."""
    rows = re.findall(r"(?m)^GAME_STOP (\d+) (\d+)\s*$", text)
    if len(rows) != 1:
        raise ValueError("Expected one game breakpoint")
    before, after = text.split("GAME_STOP ", 1)
    if (not re.search(r"(?i)temporary breakpoint \d+,\s+.*\brecovery_debug_probe\b", before)
            or not re.search(r"(?m)^#0\s+.*\brecovery_debug_probe\b", after)
            or not re.search(r"(?m)^\[Inferior .*exited normally\]", after)):
        raise ValueError("Missing debugger stop, stack or normal inferior exit")
    tick, revision = map(int, rows[0])
    if (tick, revision) != (1, 1):
        raise ValueError("Expected the first committed game tick and revision (1, 1)")
    return {"symbol": POINT, "tick": tick, "revision": revision}


def run(game, config, cwd, env, out):
    """Use the exported entry symbol and the first two integer arguments in the Win64 ABI."""
    if os.name != "nt":
        raise OSError("Windows x64 debugger probe required")
    out.mkdir(parents=True, exist_ok=False)
    game = Path(game).resolve(strict=True)
    config = Path(config).resolve(strict=True)
    cwd = Path(cwd).resolve(strict=True)
    data = json.loads(config.read_bytes())
    if (not data.get("recovery") or data.get("gate") or data.get("ticks") != 8
            or (cwd / "result.json").exists()):
        raise ValueError("Expected a fresh ungated recovery fixture")
    # Resolve before changing to the isolated launch directory or switching test profiles.
    binary = shutil.which("gdb.exe") or (Path.home() / "gcc/bin/gdb.exe")
    debugger = Path(binary).resolve(strict=True)
    instruction = [
        "set pagination off",
        "set confirm off",
        "set breakpoint pending off",
        "show version",
        "tbreak " + POINT,
        "run",
        r'printf "GAME_STOP %u %u\n", (unsigned int)$rcx, (unsigned int)$rdx',
        "bt 5",
        "continue",
    ]
    argv = [str(debugger), "--nx", "--batch", "--quiet", "--return-child-result",
            "-iex", "set auto-load off"]
    for line in instruction:
        argv.extend(["-ex", line])
    argv.extend(["--args", str(game), "--game", str(config)])
    evidence = {"argv": argv, "game_sha256": digest(game), "config_sha256": digest(config),
                "debugger_sha256": digest(debugger), "cwd": str(cwd)}
    (out / "launch.json").write_text(json.dumps(evidence, indent=2), encoding="utf-8")
    log = out / "gdb.log"
    with log.open("xb") as transcript:
        process = subprocess.run(argv, cwd=cwd, env=dict(env, LC_ALL="C", LANG="C"),
                                 stdin=subprocess.DEVNULL, stdout=transcript,
                                 stderr=subprocess.STDOUT, timeout=90,
                                 creationflags=subprocess.CREATE_NO_WINDOW)
    if process.returncode:
        raise RuntimeError(f"Debugger exited {process.returncode}, see {log}")
    stop = observation(log.read_text(encoding="utf-8", errors="replace"))
    game_result = json.loads((cwd / "result.json").read_bytes())
    if (not game_result["success"] or game_result["final_tick"] != 8
            or digest(game) != evidence["game_sha256"]):
        raise ValueError("Missing game progress after the breakpoint")
    result = dict(evidence, **stop, final_tick=game_result["final_tick"], log_sha256=digest(log))
    (out / "proof.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    return result

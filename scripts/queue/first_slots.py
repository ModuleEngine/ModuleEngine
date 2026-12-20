"""Two actual sealed Players, real G1 ticks, controlled independent writers."""
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import threading

from mf72_player_ab import digest, read, require, run, write, verified_manifest
from player_help import silence
from verified_editor import prepare_editor


class Player:
    def __init__(self, package, profile, evidence, env):
        self.log = evidence.open("w", encoding="utf-8")
        self.stderr = evidence.with_suffix(".stderr.log").open("wb")
        self.process = subprocess.Popen([package / "Player.exe", "--persistence-check", "--state-root", profile],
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
        line = self.lines.get(timeout=120)
        if line is None:
            return None
        return json.loads(line)

    def step(self, action):
        self.process.stdin.write(json.dumps({"actions": [action]}) + "\n")
        self.process.stdin.flush()
        result = self.receive()
        require(result and result["step_error"] is None, "Real G1 step failed")
        return result

    def close(self):
        if self.process.poll() is None:
            self.process.stdin.close()
            require(self.process.wait(timeout=30) == 0, "Player did not exit normally")
        self.reader.join(timeout=10)
        self.stderr.close()
        self.log.close()


def main():
    output, queue_root, mode = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), sys.argv[3]
    require(mode in ("before", "after"), "Expected before/after")
    output.mkdir(parents=True)
    source = Path.cwd()
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"])
    require(work.drive.upper() == "E:", "Temporary builds must be on E")
    temp = work / "first-slots-temp"
    temp.mkdir()
    env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"), TEMP=str(temp), TMP=str(temp),
               MODULE_ENGINE_RESOURCE_ROOT=str(source))
    editor, head, editor_hash = prepare_editor(queue_root, output, env)
    fixture = output / "fixture" / "project.json"
    run([editor, "--new", "g1", fixture], source, env, output / "new.log", 240)
    audio = silence(fixture.parent)
    document = read(fixture)
    for asset in document["asset_manifest"]["assets"].values():
        if asset["path"] in audio:
            asset["sha256"] = audio[asset["path"]]["silent"]
    write(fixture, document)
    package = output / "package"
    run([editor, "--export-game", fixture, package], source, env, output / "export.log", 2400)
    seal = verified_manifest(package)
    native = env.copy()
    native.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
    profile = output / "profile"
    a = Player(package, profile, output / "a.jsonl", native)
    b = None
    try:
        ready_a = a.receive()
        require(ready_a and "ready" in ready_a, "First packaged Player did not initialize")
        b = Player(package, profile, output / "b.jsonl", native)
        ready_b = b.receive()
        if mode == "before":
            require(ready_b and "ready" in ready_b, "Before control did not allow two owners")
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
            a.step("g1.play")
            a.step("g1.north")
        write(output / "summary.json", {"head": head, "mode": mode, "editor_sha256": editor_hash,
              "player_sha256": digest(package / "Player.exe"), "seal": seal, "silent_inputs": audio,
              "a_pid": a.process.pid, "b_pid": b.process.pid, "ready_a": ready_a, "ready_b": ready_b})
    finally:
        if b: b.close()
        a.close()
    verified_manifest(package)


if __name__ == "__main__":
    main()

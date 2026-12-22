"""Windows Pueue-only recovery experiment. No product projects, installation or user input."""
from __future__ import annotations
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import queue
import secrets
import shutil
import socket
import subprocess as sp
import sys
import threading
import time
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TARGET = "x86_64-pc-windows-msvc"

def require(condition, message):
    if not condition:
        raise RuntimeError(message)

def sha(path):
    with Path(path).open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()

def write(path, value):
    with Path(path).open("x", encoding="utf8") as file:
        json.dump(value, file, indent=2)

def read(path):
    return json.loads(Path(path).read_text(encoding="utf8"))

def atomic(path, value):
    temp = path.with_suffix(".new")
    write(temp, value)
    os.replace(temp, path)

def package_set(path):
    data = tomllib.loads(path.read_text(encoding="utf8"))
    return {(p["name"], p["version"], p.get("source"), p.get("checksum")) for p in data["package"]}

def free(path, gib=3):
    value = shutil.disk_usage(path).free
    require(value >= gib * 2**30, "insufficient actual E: reserve")
    return value

def wait(predicate, timeout=15):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        value = predicate()
        if value:
            return value
        time.sleep(.02)
    raise TimeoutError("bounded recovery condition not reached")

class Game:
    def __init__(self, exe, config, directory, env):
        directory.mkdir()
        self.directory = directory
        write(directory / "config.json", config)
        self.err = (directory / "stderr.log").open("xb")
        self.proc = sp.Popen([str(exe), "--game", str(directory / "config.json")], cwd=directory,
                             env=env, stdin=sp.PIPE, stdout=sp.PIPE, stderr=self.err)
        ready = queue.Queue(maxsize=1)
        threading.Thread(target=lambda: ready.put(self.proc.stdout.readline()), daemon=True).start()
        line = ready.get(timeout=15)
        require(bool(line), "Game exited before ready")
        self.ready = json.loads(line)
        require(self.ready["op"] == "ready" and self.ready["pid"] == self.proc.pid, "wrong ready identity")
        write(directory / "ready.json", self.ready)

    def handoff(self):
        begin = time.perf_counter_ns()
        self.proc.stdin.write(b"handoff\n")
        self.proc.stdin.flush()
        require(self.proc.wait(timeout=15) == 0, "handoff must exit normally")
        self.err.close()
        result = read(self.directory / "result.json")
        require(result["handoff"] and not result["timed_out"], "not a controlled handoff")
        return begin, result

    def close(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(timeout=10)
        self.err.close()

class Peer:
    def __init__(self, config, path):
        self.config = config
        self.path = path
        self.log = path.open("x", encoding="utf8")
        self.socket = None
        self.buffer = bytearray()
        self.session = 0
        self.latest = None
        self.results = {}
        self.connect()

    def send(self, value):
        self.socket.sendall(json.dumps(value, separators=(",", ":")).encode() + b"\n")

    def connect(self):
        self.close_socket()
        self.socket = socket.create_connection(("127.0.0.1", self.config["recovery"]["port"]), timeout=5)
        self.socket.settimeout(.5)
        self.send(dict(op="hello", game_id=self.config["game_id"], token=self.config["token"], image=True))
        welcome = self.until(lambda v: v["op"] == "welcome")
        require(welcome["session"] > self.session, "session must advance across restart")
        self.session = welcome["session"]
        self.latest = None
        self.until(lambda v: v["op"] == "state")

    def receive(self):
        def fill(n=None):
            while (b"\n" not in self.buffer) if n is None else len(self.buffer) < n:
                part = self.socket.recv(65536)
                if not part:
                    raise EOFError("Game disconnected")
                self.buffer.extend(part)
                require(len(self.buffer) <= 256 * 1024, "protocol bound")
        fill()
        line, _, remaining = self.buffer.partition(b"\n")
        self.buffer = bytearray(remaining)
        value = json.loads(line)
        if value["op"] == "state":
            length = value["frame_len"]
            require(length == 57600 and value["game_id"] == self.config["game_id"], "wrong state/image identity")
            fill(length)
            rgba = bytes(self.buffer[:length]); del self.buffer[:length]
            require(all(rgba[i] == 255 for i in range(3, len(rgba), 4)), "non-opaque Game frame")
            value["rgba_sha256"] = hashlib.sha256(rgba).hexdigest()
            self.latest = value
        if value["op"] == "result":
            self.results[value["seq"]] = value
        self.log.write(json.dumps(dict(ns=time.perf_counter_ns(), data=value)) + "\n")
        self.log.flush()
        return value

    def until(self, predicate, timeout=15):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            try:
                value = self.receive()
            except socket.timeout:
                continue
            if predicate(value):
                return value
        raise TimeoutError("wire condition not reached")

    def command(self, seq, kind, speed=None):
        packet = dict(op="command", session=self.session, seq=seq, kind=kind)
        if speed is not None:
            packet["speed"] = speed
        self.send(packet)
        result = self.until(lambda v: v["op"] in ("result", "rejected") and v["seq"] == seq)
        require(result["op"] == "result", f"command rejected: {result}")
        return result

    def close_socket(self):
        if self.socket is not None:
            self.socket.close()
        self.socket = None
        self.buffer.clear()

    def close(self):
        self.close_socket(); self.log.close()

def checkpoint(profile):
    return read(profile / "checkpoint.json")["payload"]

def progress(p):
    return {key: p[key] for key in ("world", "states", "paused", "revision", "attempts", "ledger", "next_seq", "last_applied")}

def profile(path, game_id):
    path.mkdir()
    write(path / ".native-recovery.json", dict(schema="moduleengine.native-recovery.fixture.v1", game_id=game_id))

def config(profile_path, port, game_id, token, action="new", crash=0, ticks=100000, hz=60):
    return dict(mode="async", instances=8, ticks=ticks, warmup=0, hz=hz, gate=False,
                trace=ticks <= 32, reject_at=0, token=token, game_id=game_id, timeout_ms=180000,
                recovery=dict(root=str(profile_path), port=port, action=action, crash_after_commit_seq=crash))

def motion(before, after, gain, speed):
    attempts = range(before["attempts"] + 1, after["attempts"] + 1)
    delta = sum(1 if (n // 30) % 2 == 0 else -1 for n in attempts) * gain * speed
    require(after["world"]["tick"] > before["world"]["tick"], "missing advancing stimulus")
    for a, b in zip(before["world"]["bodies"], after["world"]["bodies"], strict=True):
        require(b["x_mm"] - a["x_mm"] == delta, "actual rule gain not demonstrated")
    return dict(attempts=after["attempts"] - before["attempts"], delta_mm=delta, gain=gain, speed=speed)

def run_suite(out, work, env, target, with_editor):
    receipt = dict(commands=[], binaries={}, source={}, passed=False,
        source_digest=env["MODULE_ENGINE_QUEUE_SOURCE"],
        head=sp.check_output(["git","rev-parse","HEAD"],cwd=ROOT,text=True).strip(),
        cargo=sp.check_output(["cargo","--version"],env=env,text=True).strip(),
        rustc=sp.check_output(["rustc","-vV"],env=env,text=True).strip(),
        initial_free=free(work),work=str(work),target=str(target),tmp=env["TEMP"],target_triple=TARGET)
    def run(argv, name, expect=0, timeout=1800, cwd=None):
        free(work)
        receipt["commands"].append(list(map(str, argv)))
        atomic(out/"build-in-progress.json",receipt)
        with (out / (name + ".log")).open("xb") as log:
            code = sp.run(list(map(str, argv)), cwd=cwd or ROOT, env=env, timeout=timeout, stdout=log, stderr=sp.STDOUT).returncode
        require((code == 0) if expect == 0 else (code != 0), f"{name}: unexpected exit {code}")
        return code
    source = work / "native-recovery-src"
    for src, rel in ((ROOT / "scripts/rust_prototypes/async_game/game", "async_game/game"),
                     (ROOT / "scripts/rust_prototypes/p2", "p2")):
        dest = source / rel; dest.mkdir(parents=True)
        for file in [src / "Cargo.toml", *sorted(src.glob("*.rs"))]:
            shutil.copyfile(file, dest / file.name)
            receipt["source"][str(file.relative_to(ROOT))] = sha(file)
    game_src = source / "async_game/game"
    lock = game_src / "Cargo.lock"
    shutil.copyfile(ROOT / "Cargo.lock", lock)
    manifest = ["--manifest-path", game_src / "Cargo.toml"]
    flags = ["--release", "--offline", "--locked", "--target", TARGET]
    run(["cargo", "metadata", "--offline", "--format-version", "1", *manifest], "resolve")
    require(package_set(lock) - package_set(ROOT / "Cargo.lock") == {
        ("module-engine-rust-p2", "0.0.0", None, None),
        ("module-engine-async-game-prototype", "0.0.0", None, None)}, "unexpected dependency versions")
    shutil.copyfile(lock, out / "Cargo.lock")
    receipt["lock_sha256"]=sha(lock)
    run(["cargo", "test", *flags, *manifest, "--", "--test-threads=1"], "unit-tests")
    def build(label, expect=0):
        begin=time.perf_counter_ns()
        saved=out/"sources"/label;saved.mkdir(parents=True)
        for file in [game_src/"Cargo.toml",lock,*sorted(game_src.glob("*.rs"))]:
            shutil.copyfile(file,saved/file.name)
        code=run(["cargo", "rustc", *flags, *manifest, "--bin", "Game", "--", "-C", "debuginfo=2", "-C", "link-arg=/EXPORT:recovery_debug_probe"], label, expect)
        if expect: return dict(exit_code=code, elapsed_ns=time.perf_counter_ns()-begin)
        src=target / TARGET / "release/Game.exe"
        dest=out / (label + ".exe"); shutil.copyfile(src, dest)
        require(sha(src)==sha(dest),"Game EXE copy mismatch")
        receipt["binaries"][dest.name]=sha(dest)
        pdb=target / TARGET / "release/Game.pdb"
        if pdb.exists():
            copied=out/(label+".pdb");shutil.copyfile(pdb,copied)
            require(sha(pdb)==sha(copied),"PDB copy mismatch")
            receipt["binaries"][copied.name]=sha(copied)
        return dest
    v1=build("Game-v1")
    editor=None
    if with_editor:
        run(["cargo","build",*flags,"-p","module-engine-editor","--features","verification"],"editor-build",timeout=7200)
        editor=out/"Editor.exe";shutil.copyfile(target/TARGET/"release/module-engine-editor.exe",editor)
        require(sha(editor)==sha(target/TARGET/"release/module-engine-editor.exe"),"Editor copy mismatch")
        receipt["binaries"][editor.name]=sha(editor)
    run_dir=out/"runs";run_dir.mkdir()
    game_id=secrets.token_hex(16);token=secrets.token_hex(32)
    p=run_dir/"recovery-profile";profile(p,game_id)
    with socket.socket() as allocation:
        allocation.bind(("127.0.0.1",0));port=allocation.getsockname()[1]
    base=config(p,port,game_id,token)
    games=[];peer=None
    authored=out/"authored";authored.mkdir()
    shutil.copyfile(ROOT/"project.json",authored/"project.json")
    author_sha=sha(authored/"project.json")
    observations={}
    try:
        live=Game(v1,base,run_dir/"live-v1",env);games.append(live)
        peer=Peer(base,out/"wire.jsonl")
        peer.until(lambda v:v["op"]=="state" and v["tick"]>=3)
        duplicate=run_dir/"duplicate-owner";duplicate.mkdir()
        run([v1,"--game",live.directory/"config.json"],"duplicate-slot-owner",expect=1,timeout=15,cwd=duplicate)
        require(live.proc.poll() is None,"duplicate owner affected live Game")
        before=checkpoint(p)
        # Both actual compilations happen while the original Game process lives.
        recovery_source=game_src/"recovery.rs";original=recovery_source.read_text(encoding="utf8")
        recovery_source.write_text(original+"\nthis is deliberately invalid Rust;\n",encoding="utf8")
        observations["bad_build"]=build("bad-candidate",expect=1)
        require(live.proc.poll() is None,"bad build stopped working Game")
        recovery_source.write_text(original.replace('MOTION_GAIN: i64 = 1','MOTION_GAIN: i64 = 2').replace('MOTION_GAIN:i64=1','MOTION_GAIN:i64=2').replace('CODE_ID: &str = "v1"','CODE_ID: &str = "v2"').replace('CODE_ID:&str="v1"','CODE_ID:&str="v2"'),encoding="utf8")
        require(recovery_source.read_text(encoding="utf8")!=original,"candidate source did not change")
        v2=build("Game-v2")
        peer.command(1,"pause");peer.until(lambda v:v["op"]=="state" and v["paused"])
        peer.command(2,"speed",3)
        boundary=checkpoint(p);observations["working_during_build"]=motion(before,boundary,1,1)
        inspect_cfg=run_dir/"inspect.json";write(inspect_cfg,dict(base,recovery=dict(base["recovery"],action="restore")))
        run([v2,"--recovery-inspect",inspect_cfg],"candidate-compatibility",timeout=15)
        peer.close_socket();begin,_=live.handoff()
        restored_cfg=dict(base,recovery=dict(base["recovery"],action="restore",crash_after_commit_seq=4))
        live=Game(v2,restored_cfg,run_dir/"live-v2",env);games.append(live);peer.connect()
        require(progress(checkpoint(p))==progress(boundary),"handoff changed confirmed state")
        observations["switch_ns"]=time.perf_counter_ns()-begin
        observations["handoff"]=boundary
        peer.command(3,"resume")
        peer.until(lambda v:v["op"]=="state" and v["tick"]>=boundary["world"]["tick"]+5)
        peer.send(dict(op="command",session=peer.session,seq=4,kind="pause"))
        require(live.proc.wait(timeout=15)!=0,"deliberate post-commit fault did not crash Game")
        durable=checkpoint(p);require(durable["paused"] and durable["last_applied"]==4,"crash lost durable command")
        require(4 not in peer.results,"fault must precede observed command ACK")
        observations["new_rule"]=motion(boundary,durable,2,3)
        recover_begin=time.perf_counter_ns();peer.close_socket()
        restored_cfg["recovery"]["crash_after_commit_seq"]=0
        live=Game(v2,restored_cfg,run_dir/"recovered-v2",env);games.append(live);peer.connect()
        replay=peer.command(4,"pause")
        require(progress(checkpoint(p))==progress(durable),"retry repeated committed effects")
        require(replay["tick"]==durable["ledger"][-1]["result"]["tick"] and replay["revision"]==durable["revision"],"cached ACK mismatch")
        observations["recovery_ns"]=time.perf_counter_ns()-recover_begin
        observations["unknown_ack_replay"]=replay
        for packet in [dict(op="command",session=peer.session,seq=4,kind="resume"),dict(op="command",session=peer.session,seq=6,kind="pause"),dict(op="command",session=peer.session,seq=5,kind="speed",speed=0)]:
            peer.send(packet);require(peer.until(lambda v:v["op"]=="rejected")["op"]=="rejected","negative command accepted")
        require(progress(checkpoint(p))==progress(durable),"negative command changed progress")
        peer.close_socket();live.handoff()
        live=Game(v1,restored_cfg,run_dir/"rollback-code-v1",env);games.append(live);peer.connect()
        require(progress(checkpoint(p))==progress(durable),"code rollback rewound state")
        peer.command(5,"resume");peer.until(lambda v:v["op"]=="state" and v["tick"]>=durable["world"]["tick"]+5)
        peer.command(6,"pause");after=checkpoint(p)
        observations["working_code_rollback"]=motion(durable,after,1,3)
        live.handoff()
        # New root and identity, not restoration and not an implicit reset.
        clean_id=secrets.token_hex(16);clean=run_dir/"clean-profile";profile(clean,clean_id)
        clean_cfg=config(clean,port,clean_id,secrets.token_hex(32),ticks=5,hz=0)
        clean_game=Game(v1,clean_cfg,run_dir/"clean-start",env);games.append(clean_game)
        require(clean_game.proc.wait(timeout=15)==0,"clean start failed")
        clean_result=read(clean_game.directory/"result.json")
        require(clean_result["recovery"]["initial_tick"]==0 and not clean_result["recovery"]["restored"],"clean confused with restore")
        observations["clean_start"]=clean_result
        # Incompatible schema is refused before writes, even with a valid checksum.
        incompatible=run_dir/"incompatible-profile";profile(incompatible,game_id)
        envelope=read(p/"checkpoint.json");envelope["payload"]["state_schema"]=999
        payload=json.dumps(envelope["payload"],sort_keys=True,separators=(",",":"),ensure_ascii=False).encode()
        envelope["payload_sha256"]=hashlib.sha256(payload).hexdigest()
        write(incompatible/"checkpoint.json",envelope)
        bad_cfg=run_dir/"incompatible.json";write(bad_cfg,config(incompatible,port,game_id,token,"restore"))
        before_bad=sha(incompatible/"checkpoint.json")
        run([v2,"--recovery-inspect",bad_cfg],"incompatible-state",expect=1,timeout=15)
        require("incompatible checkpoint identity/schema" in (out/"incompatible-state.log").read_text(encoding="utf8",errors="replace"),"wrong incompatible-state failure type")
        require(sha(incompatible/"checkpoint.json")==before_bad,"incompatible inspection mutated source")
        incompatible_run=run_dir/"incompatible-launch";incompatible_run.mkdir()
        run([v2,"--game",bad_cfg],"incompatible-launch",expect=1,timeout=15,cwd=incompatible_run)
        require(sha(incompatible/"checkpoint.json")==before_bad,"incompatible launch changed confirmed bytes")
        if editor:
            from editor_case import run as editor_case
            def editor_candidate():
                current=recovery_source.read_text(encoding="utf8")
                recovery_source.write_text(current+"\nthis is another deliberate compile error;\n",encoding="utf8")
                failed=build("editor-bad-candidate",expect=1)
                recovery_source.write_text(current.replace('"v2"','"v2-editor"'),encoding="utf8")
                actual=build("Game-v2-editor")
                return actual,failed
            observations["real_editor"]=editor_case(v1,editor_candidate,editor,run_dir/"editor-case",env)
        # Real debugger plus identical outside-debugger semantic control.
        debug_id=secrets.token_hex(16);debug_root=run_dir/"debug-profile";profile(debug_root,debug_id)
        debug_cfg=config(debug_root,port,debug_id,secrets.token_hex(32),ticks=8,hz=0)
        debug_path=run_dir/"debug-config.json";write(debug_path,debug_cfg)
        import debug_game
        debug_cwd=run_dir/"debug-game";debug_cwd.mkdir()
        observations["debugger"]=debug_game.run(v1,debug_path,debug_cwd,env,out/"debugger")
        plain_id=secrets.token_hex(16);plain_root=run_dir/"debug-control-profile";profile(plain_root,plain_id)
        plain=Game(v1,config(plain_root,port,plain_id,secrets.token_hex(32),ticks=8,hz=0),run_dir/"debug-control",env);games.append(plain)
        require(plain.proc.wait(timeout=15)==0,"debug control failed")
        a=read(debug_cwd/"result.json");b=read(plain.directory/"result.json")
        for key in ("input_sha256","outcome_sha256","final_tick","final_world","final_rgba_sha256"):
            require(a[key]==b[key],"debugger changed independent semantics: "+key)
        reject_id=secrets.token_hex(16);reject_root=run_dir/"late-reject-profile";profile(reject_root,reject_id)
        reject_config=config(reject_root,port,reject_id,secrets.token_hex(32),ticks=8,hz=0)
        reject_config["reject_at"]=5
        rejected=Game(v1,reject_config,run_dir/"late-reject",env);games.append(rejected)
        require(rejected.proc.wait(timeout=15)==0,"late-reject control failed")
        rejection=read(rejected.directory/"result.json")
        previous=rejection["trace"][3]["snapshot"];failed=rejection["trace"][4]["snapshot"]
        require(not failed["accepted"] and failed["world"]==previous["world"] and failed["states"]==previous["states"] and not any(failed[k] for k in ("commands","events","outputs")),"late refusal published effects")
        require(checkpoint(reject_root)["world"]["tick"]==7 and checkpoint(reject_root)["attempts"]==8,"rollback checkpoint attempt/tick mismatch")
        require(sha(authored/"project.json")==author_sha,"authored input changed")
        for name,value in receipt["binaries"].items():require(sha(out/name)==value,"retained EXE changed")
        receipt["passed"]=True
    finally:
        if peer:peer.close()
        for game in games:game.close()
        write(out/"observations.json",observations)
        receipt["final_free"]=shutil.disk_usage(work).free
        write(out/"build.json",receipt)
    write(out/"summary.json",dict(passed=True,kind="process replacement, not memory patch",author_sha256=author_sha,
        observations="observations.json",build="build.json",mode="editor" if with_editor else "contracts"))

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode",choices=("contracts","editor"),required=True)
    parser.add_argument("--out",type=Path,required=True)
    args=parser.parse_args()
    require(os.name=="nt" and __debug__,"Windows queue only")
    work=Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve(strict=True)
    target=Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    tmp=Path(os.environ["TEMP"]).resolve(strict=True)
    require(work.drive.upper()=="E:" and target==ROOT/"target" and tmp==work/"tmp","isolated E: directories required")
    out=args.out.resolve()
    require(out.parent.name=="artifacts" and out.parent.parent.name==work.name and out.parent.parent.parent==work.parent.parent/"results","output belongs to another job")
    out.mkdir();free(work,24 if args.mode=="editor" else 8)
    env=dict(os.environ,CARGO_INCREMENTAL="0",CARGO_NET_OFFLINE="true",TEMP=str(tmp),TMP=str(tmp),TMPDIR=str(tmp),PYTHONDONTWRITEBYTECODE="1")
    try:
        run_suite(out,work,env,target,args.mode=="editor")
    except Exception as error:
        write(out/"failure.json",dict(type=type(error).__name__,message=str(error)))
        if not (out/"observations.json").exists():write(out/"observations.json",dict(passed=False,failure=str(error)))
        if not (out/"build.json").exists():
            state=read(out/"build-in-progress.json") if (out/"build-in-progress.json").exists() else {}
            state.update(passed=False,failure=str(error),final_free=shutil.disk_usage(work).free)
            write(out/"build.json",state)
        raise

if __name__=="__main__":main()

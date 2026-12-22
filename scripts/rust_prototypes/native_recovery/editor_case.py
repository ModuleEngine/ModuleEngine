"""Keep one real verification Editor alive through Game replacement and crash."""
from __future__ import annotations
import json
from pathlib import Path
import secrets
import socket
import subprocess as sp
import time
from verify import Game, config, checkpoint, profile, progress, require, wait, write, atomic

def run(v1, build_candidate, editor, out, env):
    out.mkdir()
    game_id=secrets.token_hex(16);token=secrets.token_hex(32)
    p=out/"recovery-profile";profile(p,game_id)
    with socket.socket() as allocation:
        allocation.bind(("127.0.0.1",0));port=allocation.getsockname()[1]
    cfg=config(p,port,game_id,token)
    client=out/"editor";client.mkdir()
    write(client/"config.json",dict(port=port,game_id=game_id,token=token,timeout_ms=180000))
    control_seq=0;games=[];process=None
    log=out/"editor-process.log"
    def events():
        path=client/"recovery-events.jsonl"
        if not path.exists():return []
        rows=[]
        for line in path.read_text(encoding="utf8").splitlines():
            try:rows.append(json.loads(line))
            except json.JSONDecodeError:break  # concurrent final write, try next poll
        return rows
    def check_editor():
        require(process is not None and process.poll() is None,"Editor died with Game")
    def result(seq):
        def found():
            check_editor()
            return next((e["data"]["response"] for e in events() if e["event"]=="client" and e["data"].get("event")=="result" and e["data"]["response"]["seq"]==seq),None)
        return wait(found)
    def snapshot(predicate):
        def found():
            check_editor()
            return next((e for e in reversed(events()) if e["event"]=="snapshot" and predicate(e)),None)
        return wait(found)
    def control(op,**fields):
        nonlocal control_seq
        check_editor();control_seq+=1
        atomic(client/"recovery-control.json",dict(seq=control_seq,op=op,**fields))
    try:
        game=Game(v1,cfg,out/"game-v1",env);games.append(game)
        with log.open("xb") as logfile:
            process=sp.Popen([str(editor),"--native-recovery-editor",str(client/"config.json")],cwd=client,env=env,stdout=logfile,stderr=sp.STDOUT)
        first=snapshot(lambda e:e["tick"]>=3)
        beats=sum(e["event"]=="heartbeat" for e in events())
        v2,failed_build=build_candidate()
        check_editor();require(game.proc.poll() is None,"candidate build killed original Game")
        after_build=snapshot(lambda e:e["tick"]>first["tick"])
        beats_after=sum(e["event"]=="heartbeat" for e in events())
        require(beats_after>beats,"no Editor heartbeat while candidate compilation ran")
        control("command",kind="pause");result(1)
        control("command",kind="speed",speed=3);result(2)
        paused=snapshot(lambda e:e["paused"] and e["speed"]==3)
        boundary=checkpoint(p)
        control("disconnect")
        wait(lambda:any(e["event"]=="heartbeat" and e.get("control_seq")==control_seq and not e["connected"] for e in events()))
        begin,_=game.handoff();check_editor()
        restored=dict(cfg,recovery=dict(cfg["recovery"],action="restore",crash_after_commit_seq=4))
        game=Game(v2,restored,out/"game-v2",env);games.append(game)
        control("connect")
        switched=snapshot(lambda e:e["session"]>paused["session"])
        require(switched["world"]==boundary["world"] and switched["revision"]==boundary["revision"],"Editor saw stale or changed handoff state")
        switch_ns=time.perf_counter_ns()-begin
        control("command",kind="resume");result(3)
        snapshot(lambda e:e["tick"]>=boundary["world"]["tick"]+5)
        control("command",kind="pause")
        require(game.proc.wait(timeout=15)!=0,"post-commit crash missing")
        durable=checkpoint(p)
        require(durable["last_applied"]==4 and durable["paused"],"durable command absent")
        require(not any(e["event"]=="client" and e["data"].get("event")=="result" and e["data"]["response"]["seq"]==4 for e in events()),"ACK was visible before injected crash")
        heartbeat_before=sum(e["event"]=="heartbeat" for e in events())
        wait(lambda:sum(e["event"]=="heartbeat" for e in events())>=heartbeat_before+3)
        check_editor()
        restart=time.perf_counter_ns();restored["recovery"]["crash_after_commit_seq"]=0
        game=Game(v2,restored,out/"game-recovered",env);games.append(game)
        control("connect")
        replay=result(4)
        recovered=snapshot(lambda e:e["session"]>switched["session"])
        require(progress(checkpoint(p))==progress(durable),"pending replay applied twice")
        require(replay["revision"]==durable["revision"] and recovered["world"]==durable["world"],"Editor pending/result disagrees with recovered state")
        recovery_ns=time.perf_counter_ns()-restart
        pid=process.pid
        control("finish");require(process.wait(timeout=15)==0,"Editor did not finish normally")
        game.handoff()
        proof=dict(passed=True,editor_pid=pid,one_editor_process=True,headless=True,window_observed=False,
            first=first,handoff=paused,switched=switched,recovered=recovered,replayed_result=replay,
            switch_ns=switch_ns,recovery_ns=recovery_ns,heartbeat_during_game_absence=3,
            failed_build=failed_build,progress_during_candidate_build=[first["tick"],after_build["tick"]],
            heartbeat_during_candidate_build=beats_after-beats,
            editor_log=str(log),event_file=str(client/"recovery-events.jsonl"))
        write(out/"proof.json",proof)
        return proof
    finally:
        if process is not None and process.poll() is None:process.kill();process.wait(timeout=10)
        for game in games:game.close()

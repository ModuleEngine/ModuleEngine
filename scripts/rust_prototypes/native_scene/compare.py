"""Summaries are derived entirely from preserved Game/Editor/driver outputs."""
from verify import digest, load
from metrics import SIZE, distribution, intervals, require, ticks_to_ms
from runs import DISPLAYS, TICKS, WARMUP, lines

MS = 1_000_000


def identity(path):
    cfg = load(path / "game/config.json")
    result = load(path / "game/result.json")
    return dict(fixture=load(path / "evidence.json")["fixture"], tape=cfg["tape"],
                ticks=result["final_tick"], state=result["outcome_sha256"],
                input=result["input_sha256"])


def captured(path):
    frames = {}
    for tick in (60, 240):
        files = list((path / "game").glob(f"frame-tick{tick}-*.rgba"))
        require(len(files) == 1 and files[0].stat().st_size == SIZE, "Missing full frame")
        frames[str(tick)] = digest(files[0])
    require(len(set(frames.values())) == 2, "No change between control ticks")
    return frames


def shown(path, samples, freq, output):
    rows = lines(path / "events.jsonl")
    require(not any(row["event"] in ("failed", "rejected") for row in rows), "Failed display")
    presented = [e for e in rows if e["event"] == "presented" and WARMUP < e["tick"] <= TICKS]
    output["display"] = intervals(presented, "presented_qpc", freq)
    output["presentation_modes"] = sorted({e["present_mode"] for e in presented})
    require(output["presentation_modes"] == ["Immediate"], "Unconfirmed present mode")
    require(presented[-1]["tick"] == TICKS, "Final state not shown")
    output["native_paint"] = distribution([e["native_paint_ns"] / MS for e in presented], "ms")
    first = {}
    for e in presented:
        first.setdefault(e["frame_seq"], e)
    require(all(i in samples and e["tick"] == samples[i]["tick"] for i, e in first.items()),
            "Present refers to missing or different source frame")
    output["render_to_present"] = distribution([
        ticks_to_ms(e["presented_qpc"] - samples[i]["render_done_qpc"], freq)
        for i, e in first.items()], "ms")
    uploads = [r for r in rows
               if r["event"] == "uploaded" and WARMUP < r["tick"] <= TICKS]
    require([r["frame_seq"] for r in uploads] == list(first), "Missing presentation/upload pair")
    output["upload"] = distribution([r["upload_ns"] / MS for r in uploads], "ms")
    output["pending_copy"] = distribution([r["pending_copy_ns"] / MS for r in uploads], "ms")
    return rows


def command_latency(rows, applied, freq):
    require([c["seq"] for c in applied] == [1, 2], "Commands missing or executed twice")
    require(all(c["ok"] for c in applied) and [c["action"] for c in applied] ==
            ["g1.restart", "g1.east"], "Unexpected game commands")
    proof = []
    for command in applied:
        seq = command["seq"]
        triggers = [e for e in rows if e["event"] == "sent" and e["seq"] == seq]
        shown = next(e for e in rows if e["event"] == "presented" and e["last_applied"] >= seq)
        require(len(triggers) == 1, "Missing or duplicate command")
        sent = triggers[0]["sent_qpc"]
        accepted = command["applied_qpc"]
        proof.append(dict(kind=command["kind"], action=command["action"], seq=seq,
                          action_to_apply_ms=ticks_to_ms(accepted-sent, freq),
                          action_to_display_ms=ticks_to_ms(shown["presented_qpc"]-sent, freq),
                          first_presented=shown["frame_seq"]))
    return proof


def summary(path):
    evidence = load(path / "evidence.json")
    game = path / "game"
    result = load(game / "result.json")
    ready = load(game / "ready.json")
    samples = lines(game / "samples.jsonl")
    variant = evidence["variant"]
    freq = ready["clock"]["frequency"]
    require(result["completed"] and result["final_tick"] == TICKS and samples
            and samples[-1]["tick"] == TICKS, "Game did not complete tape")
    require(result["mailbox"]["capacity"] == 1 and result["mailbox"]["peak"] <= 1,
            "Unbounded image queue")
    require(result["device"] and result["audio"]["audio.wav"]["master_volume"] == 0,
            "Unverified backend or audio mute")
    require(result["frames"] == len(samples) and result["cpu_readback_bytes"] >= SIZE * len(samples),
            "Incomplete readback or render sample trace")
    inputs = lines(game / "inputs.jsonl")
    require([x["tick"] for x in inputs] == list(range(1, TICKS+1))
            and inputs[59]["view"]["game"] == "Crate Garden"
            and inputs[59]["view"]["phase"] == "Victory"
            and inputs[239]["view"]["phase"] == "Playing", "No gameplay stimulus")
    active = [r for r in samples if WARMUP < r["tick"] <= TICKS]
    unique = {}
    for r in active:
        unique.setdefault(r["tick"], r)
    require(sorted(unique) == list(range(WARMUP + 1, TICKS + 1)), "Missing measured tick")
    require(len(set(r["frame_seq"] for r in active)) == len(active), "Repeated render")
    measurements = dict(variant=variant, path=path.name, game_pid=ready["pid"],
                        device=result["device"], identity=identity(path),
                        frame=intervals(active, "render_done_qpc", freq),
                        transport=result["transport"], mailbox=result["mailbox"],
                        tempo=result["tempo"], reader=None)
    measurements["tick"] = distribution([s["step_ns"] / MS for s in unique.values()], "ms")
    measurements["host_step"] = distribution([s["host_step_ns"] / MS for s in unique.values()], "ms")
    for name in ("render", "handoff", "validation"):
        measurements[name] = distribution([x[name + "_ns"] / MS for x in active], "ms")
    memory = [m for m in evidence["memory"] if active[0]["tick_done_qpc"] <= m["qpc"]
              <= active[-1]["render_done_qpc"] and m["game"]]
    measurements["rss"] = distribution([m["game"] for m in memory], "bytes")
    if evidence["editor_exit"] is not None:
        measurements["editor_rss"] = distribution([m["editor"] for m in memory if m["editor"]],
                                                   "bytes")
    if evidence["control"]:
        measurements["images"] = captured(path)
    if evidence.get("reader"):
        reader = evidence["reader"]
        received = reader["received"]
        require(received and received[0]["tick"] < WARMUP, "No pre-warmup reader")
        if variant in ("slow", "hung"):
            require(result["mailbox"]["replaced"] > 0 and result["transport"]["write_would_block"]
                    and result["transport"]["tick_while_blocked"], "No live step under pressure")
        if variant in ("hung", "disconnect"):
            require(len(received) == 1, "Reader did not stop after first image")
        else:
            require(received[-1]["tick"] > WARMUP, "Reader received no measured data")
        if variant in ("state", "image"):
            require(received[-1]["completed"] and received[-1]["tick"] == TICKS,
                    "Stream ended without final frame")
            reads = [r for r in received if r["tick"] > WARMUP]
            measurements["receipts"] = intervals(reads, "received_qpc", freq)
            measurements["render_to_receipt"] = distribution(
                [ticks_to_ms(e["received_qpc"]-e["render_done_qpc"], freq) for e in reads], "ms")
        measurements["reader"] = dict(frames=len(received), first=received[0], last=received[-1],
                                      terminal_bytes=reader["partial"])
    if variant == "headless":
        rows = lines(path / "editor/events.jsonl")
        require(rows[-1]["event"] == "stopped" and rows[-1]["complete"] and
                rows[-1]["tick"] == TICKS, "Incomplete verification client")
        reads = [r for r in rows if r["event"] == "received" and r["tick"] > WARMUP]
        measurements["receipts"] = intervals(reads, "received_qpc", freq)
        measurements["render_to_receipt"] = distribution(
            [ticks_to_ms(e["received_qpc"]-e["render_done_qpc"], freq) for e in reads], "ms")
    if variant in DISPLAYS:
        display = path / ("editor" if variant == "editor" else "game")
        rows = shown(display, {r["frame_seq"]: r for r in active}, freq, measurements)
        if evidence["commands"]:
            measurements["commands"] = command_latency(rows, result["commands"], freq)
            moves = []
            for cmd in result["commands"]:
                idx = cmd["applied_tick"]-1
                before, after = inputs[idx-1]["view"], inputs[idx]["view"]
                require(idx > 0 and before != after and after["phase"] == "Playing",
                        "No observed command effect")
                moves.append(after["moves"])
            require(moves == [0, 1], "Expected restart, then a move")
        if evidence["control"]:
            measurements["capture"] = evidence["capture"]
        measurements["focus_observed"] = evidence.get("focused", False)
    # Controls are not mixed with comparison samples (hashing, holds and commands).
    if not any(evidence[k] for k in ("profiling", "control", "commands")):
        steps = intervals(list(unique.values()), "tick_done_qpc", freq)
        measurements["tick_interval"] = steps
        measurements["pace_eligible"] = abs(steps["mean"] * 60 / 1000 - 1) <= .05
    return measurements

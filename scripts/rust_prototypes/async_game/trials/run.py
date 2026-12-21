"""Queue-only, same-EXE admission and paired async Game measurements.

The TCP client is an emulator. Actual Editor connection and visible frames
are verified separately. No conclusion about stock Player performance.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import queue
import shutil
import statistics
import subprocess
import sys
import threading
import time
import uuid

from client import Client
from evidence import (EvidenceError, distribution, equal_tick_stream,
                      mutation_controls, paced_evidence, require, save_json, sha256)

CASES = ("standalone", "sync", "state", "image", "slow", "hung", "disconnect")


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    # Resolve sibling imports such as bench.py's review_snapshot in its own directory.
    sys.path.insert(0, str(path.resolve().parent))
    try:
        spec.loader.exec_module(module)
    finally:
        sys.path.pop(0)
    return module


class Run:
    def __init__(self, exe, seal, directory, variant, *, ticks=600,
                 warmup=30, hz=0, trace=False, reject_at=0):
        require(sha256(exe) == seal, "EXE changed after protocol registration")
        require(shutil.disk_usage(directory.parent).free >= 2 * 1024 ** 3,
                "Insufficient result-volume reserve")
        directory.mkdir()
        self.directory = directory
        self.variant = variant
        self.token = uuid.uuid4().hex + uuid.uuid4().hex
        self.game_id = uuid.uuid4().hex
        self.config = dict(mode=variant if variant in ("standalone", "sync")
                           else "async", instances=32, ticks=ticks,
                           warmup=warmup, hz=hz, gate=True, trace=trace,
                           reject_at=reject_at, token=self.token,
                           game_id=self.game_id, timeout_ms=30000)
        # The private config is required to launch but excluded from public logs.
        config_path = directory / "config.private.json"
        save_json(config_path, self.config)
        save_json(directory / "launch.json", {k: v for k, v in self.config.items() if k != "token"})
        self.stderr = (directory / "stderr.log").open("xb")
        self.process = subprocess.Popen(
            [str(exe), "--game", str(config_path.resolve())],
            cwd=directory, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=self.stderr, text=True, encoding="utf8")
        self.ready_queue = queue.Queue(maxsize=1)
        def read_ready():
            try:
                self.ready_queue.put(self.process.stdout.readline())
            except Exception as error:
                self.ready_queue.put(error)
        threading.Thread(target=read_ready, daemon=True).start()
        try:
            raw = self.ready_queue.get(timeout=10)
            require(isinstance(raw, str) and bool(raw), "No Game ready line")
            self.ready = json.loads(raw)
            require(self.ready["op"] == "ready" and
                    self.ready["pid"] == self.process.pid and
                    self.ready["game_id"] == self.game_id, "Wrong ready identity")
            self.client = None if variant in ("standalone", "sync") else Client(
                self.ready["port"], self.game_id, self.token, image=variant != "state")
        except Exception:
            self.abort()
            raise
        self.read_stop = threading.Event()
        self.read_thread = None
        self.read_failure = []
        self.reader_poll_ns = []
        self.memory_stop = threading.Event()
        self.memory = []
        self.memory_thread = None
        self.started_ns = None

    def start(self, reader=True, memory=True):
        if self.client and reader and self.variant not in ("hung", "disconnect"):
            def receive():
                try:
                    while not self.read_stop.is_set():
                        self.reader_poll_ns.append(time.perf_counter_ns())
                        try:
                            self.client.receive(timeout=.25)
                        except TimeoutError:
                            # socket.timeout is TimeoutError; EOF is separate.
                            continue
                        if self.variant == "slow":
                            self.read_stop.wait(.05)
                except EOFError:
                    pass
                except Exception as error:
                    if not self.read_stop.is_set():
                        self.read_failure.append(repr(error))
            self.read_thread = threading.Thread(target=receive, daemon=True)
            self.read_thread.start()
        if memory:
            p2 = load_module("async_trial_p2_memory", Path(__file__).parents[2] / "p2_run.py")
            pids = [self.process.pid]
            if self.ready.get("child_pid"):
                pids.append(self.ready["child_pid"])
            def sample():
                while not self.memory_stop.is_set():
                    values = [p2.working_set(pid) for pid in pids]
                    self.memory.append(dict(time_ns=time.perf_counter_ns(), pids=pids,
                                            bytes=values,
                                            client_bytes=p2.working_set(os.getpid())))
                    self.memory_stop.wait(.01)
            self.memory_thread = threading.Thread(target=sample, daemon=True)
            self.memory_thread.start()
        self.started_ns = time.perf_counter_ns()
        # The one-shot gate uses a literal LF, including on Windows.
        self.process.stdin.buffer.write(b"go\n")
        self.process.stdin.buffer.flush()
        if self.variant == "disconnect":
            self.client.close()

    def finish(self):
        try:
            code = self.process.wait(timeout=35)
            finished_ns = time.perf_counter_ns()
        except Exception:
            self.abort()
            raise
        finally:
            self.memory_stop.set()
            if self.memory_thread:
                self.memory_thread.join(timeout=2)
            self.read_stop.set()
            if self.client:
                self.client.close()
            if self.read_thread:
                self.read_thread.join(timeout=2)
            self.stderr.close()
            self.process.stdin.close()
            self.process.stdout.close()
        require(code == 0, f"Game failed ({code}), inspect {self.directory / 'stderr.log'}")
        require(not self.read_failure, f"Client failed: {self.read_failure}")
        result_path = self.directory / "result.json"
        require(result_path.is_file(), "No Game result")
        result = json.loads(result_path.read_text(encoding="utf8"))
        require(result["pid"] == self.process.pid and result["game_id"] == self.game_id,
                "Result identity differs from launched Game")
        require(result["attempts"] == self.config["ticks"] + self.config["warmup"],
                "Incomplete Game attempts")
        require(result["capacity"] == 1 and result["peak_pending"] <= result["capacity"],
                "Unbounded snapshot mailbox")
        expected = self.config["ticks"] - int(
            self.config["warmup"] < self.config["reject_at"] <= result["attempts"])
        require(len(result["samples_ns"]) == expected, "Missing measured accepted steps")
        require(len(result["intervals_ns"]) == max(0, expected - 1),
                "Incomplete consecutive completion intervals")
        if self.config["trace"]:
            require(len(result["trace"]) == result["attempts"], "Incomplete full trace")
        evidence = dict(variant=self.variant, ready=self.ready,
                        config={k: v for k, v in self.config.items() if k != "token"},
                        wall_ns=finished_ns - self.started_ns,
                        client=self.client.evidence() if self.client else None,
                        reader_poll_ns=self.reader_poll_ns,
                        memory_samples=self.memory, result_sha256=sha256(result_path))
        save_json(self.directory / "driver.json", evidence)
        # Neither the token nor a reusable connection capability is retained.
        (self.directory / "config.private.json").unlink()
        return result, evidence

    def abort(self):
        for name in ("read_stop", "memory_stop"):
            event = getattr(self, name, None)
            if event:
                event.set()
        client = getattr(self, "client", None)
        if client:
            client.close()
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=3)
        self.stderr.close()
        for name in ("read_thread", "memory_thread"):
            thread = getattr(self, name, None)
            if thread:
                thread.join(timeout=2)
        for stream in (self.process.stdin, self.process.stdout):
            if stream and not stream.closed:
                stream.close()
        private_config = self.directory / "config.private.json"
        if private_config.exists():
            private_config.unlink()


def semantic_gate(exe, seal, out):
    records = []
    reference = None
    proof = None
    for variant in CASES:
        trial = Run(exe, seal, out / ("semantic-" + variant), variant,
                    ticks=8, warmup=2, trace=True, reject_at=5)
        try:
            trial.start(memory=False)
            result, driver = trial.finish()
        except Exception:
            trial.abort()
            raise
        stream = result["trace"]
        require(stream, "No semantic records")
        rejected = [row for row in stream if not row["snapshot"]["accepted"]]
        require(len(rejected) == 1 and rejected[0]["attempt"] == 5,
                "Missing intentional late rejection")
        if reference is None:
            reference = stream
            proof = (result["input_sha256"], result["outcome_sha256"])
        else:
            equal_tick_stream(reference, stream)
            require(proof == (result["input_sha256"], result["outcome_sha256"]),
                    "Full input/outcome hash differs")
        records.append(dict(variant=variant, result=driver["result_sha256"],
                            semantics=equal_tick_stream(reference, stream)))
    return dict(cases=records, negative_controls=mutation_controls(reference))


def command_gate(exe, seal, out):
    trial = Run(exe, seal, out / "command-recovery", "image",
                ticks=180, warmup=2, hz=60, trace=True)
    evidence = []
    try:
        trial.start(reader=False, memory=True)
        c = trial.client
        first = c.until(lambda r: r.get("op") == "state" and r["tick"] >= 2)
        pause = c.command(1, "pause")
        require(pause["result"]["op"] == "result" and pause["result"]["paused"],
                "Pause was not committed")
        evidence.append(pause)
        paused_tick = pause["result"]["tick"]
        speed = c.command(2, "speed", speed=3)
        require(speed["result"]["op"] == "result" and speed["result"]["paused"]
                and speed["result"]["speed"] == 3, "Paused speed change failed")
        evidence.append(speed)
        # A pause must survive lack of reads and a new connection.
        time.sleep(.15)
        previous_session = c.session
        before = c.evidence()
        c.close()
        c = Client(trial.ready["port"], trial.game_id, trial.token)
        require(c.session > previous_session and c.welcome["next_seq"] == 3,
                "Reconnect did not preserve command ledger")
        fresh = c.until(lambda r: r.get("op") == "state")
        require(fresh["tick"] == paused_tick and fresh["paused"] and
                fresh["speed"] == 3 and fresh["last_applied"] == 2,
                "Reconnect supplied stale state or resumed Game")
        trial.client = c
        evidence.append(dict(disconnected=before, fresh=fresh))
        # Duplicate payload must not execute twice; a changed payload must fail.
        replay = c.command(2, "speed", speed=3)
        require(replay["result"]["op"] == "result", "Exact command replay failed")
        evidence.append(replay)
        for seq, kind, fields in ((2, "speed", {"speed": 4}),
                                  (4, "resume", {}),
                                  (3, "speed", {"speed": 0}),
                                  (3, "not-a-command", {})):
            probe = c.command(seq, kind, **fields)
            require(probe["result"]["op"] == "rejected", "Invalid command accepted")
            evidence.append(probe)
        c.send(dict(op="command", session=previous_session, seq=3, kind="resume"))
        stale = c.until(lambda r: r.get("op") == "rejected" and r.get("seq") == 3)
        evidence.append(dict(stale_session=stale))
        # Admission is observed, but the result acknowledgment is not consumed.
        sent_ns = time.perf_counter_ns()
        c.send(dict(op="command", session=c.session, seq=3, kind="resume"))
        admitted = c.until(lambda r: r.get("op") == "accepted" and r.get("seq") == 3)
        c.close()
        time.sleep(.1)
        c = Client(trial.ready["port"], trial.game_id, trial.token)
        trial.client = c
        recovered = c.command(3, "resume")
        require(recovered["result"]["op"] == "result" and
                not recovered["result"]["paused"], "Uncertain-ack recovery failed")
        evidence.append(dict(uncertain_ack_sent_ns=sent_ns, admission=admitted,
                             recovery=recovered))
        moving = c.until(lambda r: r.get("op") == "state" and r["tick"] > paused_tick)
        require(moving["speed"] == 3, "Disconnect changed speed")
        # Here admission is intentionally UNKNOWN at the time of disconnect.
        sent_ns = time.perf_counter_ns()
        c.send(dict(op="command", session=c.session, seq=4, kind="speed", speed=3))
        c.close()
        time.sleep(.1)
        c = Client(trial.ready["port"], trial.game_id, trial.token)
        trial.client = c
        unknown_recovery = c.command(4, "speed", speed=3)
        require(unknown_recovery["result"]["op"] == "result" and
                unknown_recovery["result"]["speed"] == 3,
                "Recovery after unobserved admission failed")
        evidence.append(dict(unobserved_admission_sent_ns=sent_ns,
                             admission_at_disconnect="unknown",
                             recovery=unknown_recovery))
        # Hung reader with small receive buffer; Game must finish by itself.
        time.sleep(.3)
        result, driver = trial.finish()
        require([row["seq"] for row in result["commands"]] == [1, 2, 3, 4],
                "Accepted command lost or executed more than once")
        require(result["speed"] == 3 and not result["paused"], "Wrong final mode")
        require(result["replaced"] > 0, "Stall did not exercise backpressure")
        return dict(commands=evidence, first=first, moving=moving,
                    result=driver["result_sha256"], replaced=result["replaced"],
                    limits=dict(frame_capacity=result["capacity"],
                                peak_pending=result["peak_pending"]),
                    scope="emulated client; no real Editor window")
    except Exception:
        trial.abort()
        raise


def liveness_gate(exe, seal, out):
    """Paced control gives transport backpressure time to occur naturally."""
    records = []
    proof = None
    baseline_mean = None
    for variant in ("standalone", "image", "slow", "hung", "disconnect"):
        trial = Run(exe, seal, out / ("liveness-" + variant), variant,
                    ticks=120, warmup=2, hz=60, trace=True)
        try:
            trial.start()
            result, driver = trial.finish()
        except Exception:
            trial.abort()
            raise
        current = (result["input_sha256"], result["outcome_sha256"])
        if proof is None:
            proof = current
        require(current == proof, "Reader behavior changed paced gameplay")
        require(result["final_tick"] == 122 and not result["paused"]
                and result["speed"] == 1, "Reader changed Game progress or mode")
        cadence = paced_evidence(result["intervals_ns"], baseline_mean)
        if baseline_mean is None:
            baseline_mean = cadence["mean"]
        if variant == "hung":
            require(result["write_would_block"] > 0,
                    "Hung client did not reach WouldBlock; stimulus unproven")
            require(result["last_would_block_tick"] - result["first_would_block_tick"] >= 30,
                    "Hung transport lacks half-second/30-tick sustained progress")
            require(result["tick_while_blocked"] >= 30,
                    "Fewer than 30 actual accepted completions while transport blocked")
        client_states = (driver["client"] or {}).get("states", [])
        skipped = sum(max(0, b["tick"] - a["tick"] - 1)
                      for a, b in zip(client_states, client_states[1:]))
        polls = driver["reader_poll_ns"]
        polling = distribution([b-a for a, b in zip(polls, polls[1:])]) if len(polls) > 1 else None
        if variant == "slow":
            require(skipped > 0 and polling is not None,
                    "Slow reader has no observed skipped states or read intervals")
        records.append(dict(variant=variant, result_sha256=driver["result_sha256"],
                            final_tick=result["final_tick"], wall_ns=driver["wall_ns"],
                            replaced=result["replaced"], capacity=result["capacity"],
                            peak_pending=result["peak_pending"], cadence=cadence,
                            reader_poll_intervals=polling, observed_skipped_ticks=skipped,
                            write_would_block=result["write_would_block"],
                            partial_writes=result["partial_writes"],
                            first_would_block_tick=result["first_would_block_tick"],
                            last_would_block_tick=result["last_would_block_tick"],
                            tick_while_blocked=result["tick_while_blocked"]))
    return records


def summarize(result, driver):
    metrics = dict(tick=distribution(result["samples_ns"]),
                   completion_interval=distribution(result["intervals_ns"]))
    for key in ("state_ns", "image_ns"):
        metrics[key] = distribution(result[key]) if result[key] else None
    totals = [sum(row["bytes"]) for row in driver["memory_samples"]
              if row["bytes"] and all(v is not None for v in row["bytes"])]
    require(totals, "No live complete working-set samples")
    metrics["sampled_process_tree_working_set"] = distribution(totals, "bytes")
    clients = [r["client_bytes"] for r in driver["memory_samples"]
               if r.get("client_bytes") is not None]
    metrics["sampled_emulated_client_working_set"] = distribution(clients, "bytes") if clients else None
    return dict(metrics=metrics, input_sha256=result["input_sha256"],
                outcome_sha256=result["outcome_sha256"],
                counts={k: result[k] for k in ("state_bytes", "image_bytes", "sent_bytes",
                                             "received_bytes", "frames", "replaced",
                                             "peak_pending", "capacity", "sync_total_bytes",
                                             "sync_waits_ns", "max_io_inflight",
                                             "command_queue_capacity", "ledger_capacity")},
                transport_stimulus={k: result[k] for k in (
                    "write_would_block", "partial_writes", "tick_while_blocked",
                    "first_would_block_tick", "last_would_block_tick")},
                production_scope=result["production_scope"],
                sync_counter_scope=result["sync_counter_scope"],
                result_sha256=driver["result_sha256"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--stage", choices=("gate", "series"), required=True)
    args = parser.parse_args()
    bench = load_module("async_trials_bench", Path(__file__).resolve().parents[3] / "bench.py")
    exe = args.exe.resolve()
    out = args.out.resolve()
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve()
    require(work.drive.upper() == "E:" and out.drive.upper() == "E:",
            "All trial scratch and results must be on E")
    expected_root = work.parent.parent / "results" / work.name / "artifacts" / "async-game"
    require(exe == (expected_root / "Game.exe").resolve(),
            "EXE must be this queue job's exact retained Game.exe")
    require(out == (expected_root / "trials").resolve(),
            "Trials output must belong to this queue job's exact artifact directory")
    require(not out.exists(), "Evidence output already exists")
    out.mkdir(parents=True)
    seal = sha256(exe)
    plan = dict(schema="moduleengine.async-game.trials.v1", stage=args.stage,
                exe=str(exe), exe_sha256=seal,
                source_sha=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                source_digest=os.environ["MODULE_ENGINE_QUEUE_SOURCE"],
                cases=CASES, planned_blocks=5 if args.stage == "series" else 0, warmup=30, attempts=600,
                order="forward/reverse alternation", fixed_simulation_step_hz=60,
                pacing="hz=0 unpaced synthetic throughput; command gate hz=60",
                observer="emulated client; process memory sampled at 10ms",
                trace_comparison_scope="trace-only overhead; sampler/client remain active on both sides; full observer effect not measured",
                acceptance="strict complete semantics; original Bench; inconclusive is not success",
                measured_scope="native synthetic Game/P2 logic, CPU only; no real Player or GPU")
    save_json(out / "plan.json", plan)
    gate = dict(semantics=semantic_gate(exe, seal, out),
                commands=command_gate(exe, seal, out),
                paced_liveness=liveness_gate(exe, seal, out))
    save_json(out / "gate.json", gate)
    blocks = []
    if args.stage == "series":
        for index in range(plan["planned_blocks"]):
            order = list(CASES if index % 2 == 0 else reversed(CASES))
            block = dict(index=index, order=order, cases={})
            for variant in order:
                trial = Run(exe, seal, out / f"block-{index}-{variant}", variant)
                try:
                    trial.start()
                    result, driver = trial.finish()
                except Exception:
                    trial.abort()
                    raise
                block["cases"][variant] = summarize(result, driver)
            hashes = {(case["input_sha256"], case["outcome_sha256"])
                      for case in block["cases"].values()}
            require(len(hashes) == 1, "Series changed complete inputs or outcomes")
            blocks.append(block)
            save_json(out / f"block-{index}.json", block)
    observer_blocks = []
    if args.stage == "series":
        for index in range(3):
            order = [False, True] if index % 2 == 0 else [True, False]
            block = dict(index=index, trace_order=order, cases={})
            for variant in ("standalone", "image"):
                block["cases"][variant] = {}
                for trace in order:
                    trial = Run(exe, seal, out / f"observer-{index}-{variant}-{int(trace)}",
                                variant, trace=trace)
                    try:
                        trial.start()
                        result, driver = trial.finish()
                    except Exception:
                        trial.abort()
                        raise
                    block["cases"][variant][str(trace)] = summarize(result, driver)
                values = list(block["cases"][variant].values())
                require(len({(r["input_sha256"], r["outcome_sha256"]) for r in values}) == 1,
                        "Observation changed inputs or outcomes")
            observer_blocks.append(block)
            save_json(out / f"observer-{index}.json", block)
    comparisons = {}
    confirmation = {}
    observer_comparisons = {}
    if blocks:
        pairs = [("standalone", c) for c in CASES[1:]] + [
            ("state", "image"), ("sync", "image"),
            ("image", "slow"), ("image", "hung"), ("image", "disconnect")]
        for baseline, variant in pairs:
            name = baseline + "->" + variant
            comparisons[name] = {}
            for metric, stat, kind in (("tick", "mean", "timing"),
                                       ("tick", "p95", "timing"),
                                       ("tick", "p99", "timing"),
                                       ("sampled_process_tree_working_set", "maximum", "memory")):
                base = [b["cases"][baseline]["metrics"][metric][stat] for b in blocks]
                cand = [b["cases"][variant]["metrics"][metric][stat] for b in blocks]
                comparisons[name][metric + "." + stat] = bench.judge_metric(kind, base, cand, True)
            if any(r["blocking"] and r["borderline"] for r in comparisons[name].values()):
                original = comparisons[name]
                reverse = []
                # One complete five-pair confirmation, never retry to green.
                for index in range(5):
                    order = [variant, baseline] if index % 2 == 0 else [baseline, variant]
                    block = dict(order=order, cases={})
                    for side in order:
                        trial = Run(exe, seal, out / f"confirm-{baseline}-{variant}-{index}-{side}", side)
                        try:
                            trial.start()
                            result, driver = trial.finish()
                        except Exception:
                            trial.abort()
                            raise
                        block["cases"][side] = summarize(result, driver)
                    require(len({(c["input_sha256"], c["outcome_sha256"])
                                 for c in block["cases"].values()}) == 1,
                            "Confirmation semantics differ")
                    reverse.append(block)
                    save_json(out / f"confirm-{baseline}-{variant}-{index}.json", block)
                confirmation[name] = dict(original=original, reverse_blocks=reverse)
                for key, row in original.items():
                    metric, stat = key.split(".")
                    combined = blocks + reverse
                    base = [b["cases"][baseline]["metrics"][metric][stat] for b in combined]
                    cand = [b["cases"][variant]["metrics"][metric][stat] for b in combined]
                    comparisons[name][key] = bench.judge_metric(row["kind"], base, cand, True)
        for variant in ("standalone", "image"):
            observer_comparisons[variant] = {}
            for stat in ("mean", "p95", "p99"):
                base = [b["cases"][variant]["False"]["metrics"]["tick"][stat]
                        for b in observer_blocks]
                cand = [b["cases"][variant]["True"]["metrics"]["tick"][stat]
                        for b in observer_blocks]
                observer_comparisons[variant][stat] = bench.judge_metric("timing", base, cand, True)
    summary = dict(**plan, gate=gate, blocks=blocks, comparisons=comparisons,
                   confirmation=confirmation,
                   observer_blocks=observer_blocks, observer_comparisons=observer_comparisons,
                   exe_unchanged=sha256(exe) == seal,
                   limitations=["No real Editor or shown frame in these client trials",
                                "No stock Player, Vulkan or GPU timing",
                                "Sampled working sets can miss short-lived peaks and double-count shared pages",
                                "No automatic architectural winner or migration acceptance"])
    require(summary["exe_unchanged"], "EXE changed during trial")
    save_json(out / "summary.json", summary)


if __name__ == "__main__":
    main()

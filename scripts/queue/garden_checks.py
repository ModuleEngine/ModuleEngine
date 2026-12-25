"""Cross-run invariants for the sealed G1 controls. No window calls."""
import hashlib
import json
import math

EVENTS = {61: "play", 91: "north", 121: "restart", 151: "north",
          181: "restart", 211: "north", 241: "restart", 271: "north"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def identity(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, allow_nan=False,
                                     separators=(",", ":")).encode()).hexdigest()


def check_start(report, launch, diagnostic):
    gate = report["stand_control"]
    ready = launch["ready"]
    bounds = gate["completed_window_tick_bounds"]
    require(gate["version"] == ready["version"] == 1
            and gate["through_tick"] == ready["through_tick"] == 300
            and gate["diagnostic_lockstep"] is ready["diagnostic_lockstep"] is diagnostic
            and gate["failure"] is None and ready["simulation_started"] is False
            and launch["pid"] == ready["pid"] and launch["hwnd"] > 0
            and 0 < launch["first_focus_ms"] <= launch["permission_ms"] <= launch["permission_written_ms"]
            and launch["prestart_stable_ms"] >= ready["required_stable_ms"] >= 500
            and gate["simulation_start_since_ready_ms"] >= gate["permission_seen_since_ready_ms"] >= 0
            and 0 <= bounds[0] <= 60 and bounds[1] >= 315
            and report["input_replay"]["through_tick"] >= bounds[1],
            "Stand did not confirm permission and completed submissions bracketing 61..300")


def check_reactions(rows):
    require(len(rows) == 300 and [r["tick"] for r in rows] == list(range(1, 301)),
            "Missing committed action history")
    saves = [r["tick"] for r in rows if "g1.save" in r["events"]]
    require(saves == list(EVENTS), "Unexpected save sequence")
    for tick, kind in EVENTS.items():
        events = rows[tick - 1]["events"]
        require(events.count("g1.save") == 1, "Missing or duplicated save")
        if kind == "north":
            require("g1.moved" in events and "g1.audio" in events and rows[tick - 2]["position"] != rows[tick - 1]["position"],
                    "Expected a move on First Seed")
        else:
            require("PresentationReset" in events, "Missing Play/Restart reset")


def capture_history(report):
    """Hash the ordered inputs, camera and visual state actually presented.

    Render serials and process-local generation IDs are checked within each
    run. They are not clocks or portable game-state identifiers.
    """
    window = report["window_swapchain"]
    bindings = window["gpu_path_evidence"]["bindings"]
    history = {}
    for sample in window["samples"]:
        if not sample["new_game_frame"]:
            continue
        bound = bindings[sample["payload_binding_id"] - 1]
        meta = bound["identity"]
        origin = meta["provenance"]
        t = origin["current_tick"]
        if not 1 <= t <= 300:
            continue
        require(origin["alpha"] == 1 and math.isfinite(origin["visual_time"])
                and origin["visual_time"] == origin["current_time"],
                "Capture has a different interpolation phase")
        observation = {k: meta[k] for k in ("actor_id", "epoch", "camera")}
        observation["provenance"] = {k: v for k, v in origin.items() if k != "generation"}
        observation["input"] = bound["input"]
        require(t not in history or history[t] == observation, "Ambiguous per-tick history")
        history[t] = observation
    # The window ledger starts after UI warm-up. Every measured tick,
    # including the reset at 61, needs a bound diagnostic state.
    require(all(t in history for t in range(60, 301)), "Missing measured diagnostic history")
    return identity([history[t] for t in range(60, 301)])


def visual_pairs(out, cases, ticks):
    """Verify repeats before cross-version pairs, reading the actual RGBA."""
    result = {}
    for left, right in ((0, 3), (1, 2), (0, 1), (0, 2), (3, 1), (3, 2)):
        a, b = (f"capture-{n}-{'ABBA'[n]}" for n in (left, right))
        rows = {}
        result[f"{a}/{b}"] = rows
        for tick in ticks:
            reads = []
            for case in (a, b):
                rec = cases[case]["pictures"].get(tick)
                if not rec:
                    break
                path = out / case / "report" / rec["file"]
                require(path.parent == out / case / "report" and not path.is_symlink(),
                        "Unexpected capture location")
                rgba = path.read_bytes()
                require(hashlib.sha256(rgba).hexdigest() == rec["sha256"],
                        "Capture changed before comparison")
                reads.append(rgba)
            same_history = cases[a]["history"] == cases[b]["history"]
            row = rows[tick] = dict(same_history=same_history, captured=len(reads), exact=False)
            if len(reads) == 2:
                x, y = reads
                require(len(x) == len(y) == 1920 * 1080 * 4, "Unexpected image shape")
                row["equal_bytes"] = x == y
                row["exact"] = row["equal_bytes"] and same_history
                if x != y:
                    changes = [i for i in range(0, len(x), 4) if x[i:i+4] != y[i:i+4]]
                    row.update(pixels=len(changes), max_channel=max(
                        abs(x[i+j] - y[i+j]) for i in changes for j in range(4)))
    return result

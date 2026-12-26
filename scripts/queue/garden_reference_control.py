"""Instrument an explicitly disposable raw R copy; never replace the original R.

Only the common start/coverage control is transplanted from current Rust source.
GPU path evidence, render hooks and diagnostic lockstep are deliberately absent.
"""
import hashlib
import json
from pathlib import Path
import subprocess

REFERENCE = "1abd3d2f79150d76431030c8eed85aa5eaf85830"


def _replace(text, old, new):
    if text.count(old) != 1:
        raise ValueError("R* source anchor is missing or ambiguous: " + old[:100])
    return text.replace(old, new, 1)


def _section(text, start, end):
    if text.count(start) != 1 or end not in text[text.index(start):]:
        raise ValueError("Current control source section is ambiguous")
    return text[text.index(start):text.index(end, text.index(start))]


def stand_sections(current):
    """Keep the instrumented reference independent of candidate-only save fields."""
    gate = _section(current, '    let stand = env_option("MODULE_ENGINE_BENCH_STAND_CONFIG")?',
                    '    if stand.as_ref().is_some_and(')
    # The gate itself is shared, but R* must reject render instrumentation.
    gate += ('    if stand.as_ref().is_some_and(|s| s.config.diagnostic_lockstep) {\n'
             '        return Err("R* does not support diagnostic lockstep".into());\n    }\n')
    gate = _replace(gate, "if stand.is_some() && min_tick != 0 {",
                    'if stand.is_some() && env_option("MODULE_ENGINE_BENCHMARK_MIN_TICK")?.is_some() {')
    completion = _section(current, "    fn completion_reached(", "    fn arm(")
    completion = _replace(completion, "self.reached_target()",
                          "self.samples.len() >= self.target_frames && self.game_frames.len() >= self.target_frames")
    return gate, completion


def instrument(original, current):
    """Pure, fail-closed transformation, also used by light tests."""
    text = original
    text = _replace(text, "mod benchmark_replay;", 'mod benchmark_replay;\n#[path = "stand_control.rs"]\nmod stand_control;')
    gate, completion = stand_sections(current)
    text = _replace(text, "    let project_evidence = project_evidence(host.accepted_document())?;",
                    gate + "    let project_evidence = project_evidence(host.accepted_document())?;")
    window = _section(current, "            let own_window = window.clone();",
                      "            let gui_graphics = window_graphics(window, &bridge);")
    text = _replace(text, "            let gui_graphics = window_graphics(window, &bridge);",
                    window + "            let gui_graphics = window_graphics(window, &bridge);")
    fields = _section(current, "                    own_window_ready,", "                    project_evidence,")
    text = _replace(text, "                    replay,\n", "                    replay,\n" + fields)
    text = _replace(text, "                    armed: arm_mode == BenchmarkArmMode::Automatic,\n", "")
    text = _replace(text, "                    completed: 0,", "                    completed: 0,\n                    presented_tick_bounds: None,")
    text = _replace(text, "        Self {\n            previous_ui_seconds: None,",
                    "        let waiting_for_stand = benchmark.as_ref().is_some_and(|b| b.stand.is_some());\n        Self {\n            previous_ui_seconds: None,")
    pending = _section(current, "            pending_commands: if waiting_for_stand", "            requested_viewport: None,")
    text = _replace(text, "            pending_commands: VecDeque::from([WorkerCommand::SetPlaying(true)]),\n", pending)
    polling = _section(current, "            if let Some(control) = &mut benchmark.stand {", "            if !benchmark.finished\n")
    text = _replace(text, "        if let Some(benchmark) = &mut self.benchmark {\n            if !benchmark.finished",
                    "        if let Some(benchmark) = &mut self.benchmark {\n" + polling + "            if !benchmark.finished")
    text = _replace(text, "                if benchmark.samples.len() >= benchmark.target_frames\n                    && benchmark.game_frames.len() >= benchmark.target_frames\n                {",
                    "                if benchmark.completion_reached(snapshot.as_deref()) {")
    callback = _section(current, "                if benchmark.stand.is_some()", "                benchmark\n                    .window_presents")
    text = _replace(text, "                benchmark\n                    .window_presents", callback + "                benchmark\n                    .window_presents")
    text = _replace(text, "    replay: Option<Arc<benchmark_replay::Replay>>,\n",
                    "    replay: Option<Arc<benchmark_replay::Replay>>,\n    stand: Option<stand_control::Control>,\n    own_window_ready: Box<dyn Fn() -> bool>,\n")
    text = _replace(text, "    completed: usize,", "    completed: usize,\n    presented_tick_bounds: Option<(u64, u64)>,")
    text = _replace(text, "impl NativeBenchmark {\n", "impl NativeBenchmark {\n" + completion)
    text = _replace(text, "        self.completed = 0;", "        self.completed = 0;\n        self.presented_tick_bounds = None;")
    watchdog = _section(current, "        if let Some(control) = &self.stand {\n            if self.samples.len()", "        if !self.armed {\n")
    text = _replace(text, "    fn watchdog_reason(&self, now: Instant) -> Option<&'static str> {\n",
                    "    fn watchdog_reason(&self, now: Instant) -> Option<&'static str> {\n" + watchdog)
    text = _replace(text, "        let complete = self.armed\n            && self.samples.len() >= self.target_frames\n            && self.game_frames.len() >= self.target_frames",
                    "        let complete = self.armed\n            && self.completion_reached(snapshot)")
    report = _section(current, '        if let Some(control) = &self.stand {\n            report["stand_control"]', "        if self.captures.active() {")
    text = _replace(text, '        report["measurement_valid"] = serde_json::json!(measurement_valid);',
                    report + '        report["measurement_valid"] = serde_json::json!(measurement_valid);')
    text = _replace(text, "            replay: None,", "            replay: None,\n            stand: None,\n            own_window_ready: Box::new(|| true),")
    text = _replace(text, "            completed: BENCHMARK_WARMUP,", "            completed: BENCHMARK_WARMUP,\n            presented_tick_bounds: None,")
    return text


def prepare(root, source, receipt):
    root, source, receipt = Path(root).resolve(), Path(source).resolve(), Path(receipt)
    marker = root / ".garden-reference-disposable.json"
    expected = {"diagnostic_only": True, "root": str(root), "commit": REFERENCE}
    if root.drive.upper() != "E:" or root == source or root in source.parents or source in root.parents:
        raise ValueError("R* must be an isolated disposable copy on E")
    if (root / ".git").exists() or json.loads(marker.read_text(encoding="utf-8")) != expected:
        raise ValueError("R* disposable marker or root is invalid")
    if receipt.exists():
        raise ValueError("Never replace an R* receipt")
    relative = "crates/player/src/ui.rs"
    raw = subprocess.check_output(["git", "show", f"{REFERENCE}:{relative}"], cwd=source)
    path = root / relative
    if path.read_bytes() != raw:
        raise ValueError("R* source differs from the approved raw R blob")
    module = source / "crates/player/src/stand_control.rs"
    destination = path.with_name("stand_control.rs")
    if destination.exists():
        raise ValueError("R* control file already exists")
    result = instrument(raw.decode("utf-8"), (source / relative).read_text(encoding="utf-8"))
    output = result.encode("utf-8")
    control = module.read_bytes()
    # All transformations and preconditions have completed before either write.
    path.write_bytes(output)
    destination.write_bytes(control)
    data = {"version": 1, "kind": "instrumented-R-star", "original_commit": REFERENCE,
            "root": str(root), "ordinary_R_modified": False,
            "render_or_gpu_instrumentation_added": False,
            "changes": {relative: {"before_sha256": hashlib.sha256(raw).hexdigest(),
                                    "after_sha256": hashlib.sha256(output).hexdigest()},
                        "crates/player/src/stand_control.rs": {"sha256": hashlib.sha256(control).hexdigest()}},
            "scope": "Explicit readiness gate and tick-coverage stop; default launch unchanged. Calibrate R/R* separately."}
    receipt.parent.mkdir(parents=True, exist_ok=True)
    with receipt.open("x", encoding="utf-8") as stream:
        json.dump(data, stream, indent=2)
    return data

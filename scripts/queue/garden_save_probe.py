"""Prepare a disposable diagnostic build; never patch a production checkout.

No process, Cargo build or queue submission is performed by this module.
"""
import argparse
import hashlib
import json
import stat
from pathlib import Path

SOURCE_FILES = ("crates/engine-core/src/lib.rs", "crates/host-services/src/persistence.rs",
                "crates/game-host/src/game_worker.rs", "crates/game-host/src/game_host.rs",
                "crates/project-g1/src/rules.rs")


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def replace(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"Diagnostic source anchor is not unique: {old[:90]!r}")
    return text.replace(old, new, 1)


def no_reparse(path):
    """Reject existing symlink/reparse components before resolving a source copy."""
    path = Path(path).absolute()
    for item in reversed((path, *path.parents)):
        if not item.exists() and not item.is_symlink():
            continue
        meta = item.lstat()
        if stat.S_ISLNK(meta.st_mode) or getattr(meta, "st_file_attributes", 0) & 0x400:
            raise ValueError("Symlink/reparse point rejected: " + str(item))


def prepare(copy, receipt):
    no_reparse(copy)
    no_reparse(receipt)
    copy, receipt = Path(copy).resolve(), Path(receipt).resolve()
    # Caller creates this marker only in its own fresh queue work copy.
    marker = copy / ".garden-save-disposable.json"
    no_reparse(marker)
    authorization = json.loads(marker.read_text(encoding="utf-8"))
    if authorization.get("diagnostic_only") is not True or authorization.get("root") != str(copy):
        raise ValueError("An exact disposable-root marker is required")
    if (copy / ".git").exists():
        raise ValueError("Never instrument a Git checkout/worktree")
    names = SOURCE_FILES
    for name in names:
        no_reparse(copy / name)
    raw = {n: (copy / n).read_bytes() for n in names}
    expected = authorization.get("source_sha256", {})
    if set(expected) != set(names) or any(sha(raw[n]) != expected[n] for n in names):
        raise ValueError("Source hashes must pin every patched file")
    texts = {n: b.decode("utf-8").replace("\r\n", "\n") for n, b in raw.items()}
    probe = "module_engine_core::garden_save_probe"
    lib, persistence, worker, host, rules = names
    texts[lib] += "\n// DISPOSABLE SAVE-COST DIAGNOSTIC; NOT A PRODUCT FEATURE.\npub mod garden_save_probe;\n"
    p = texts[persistence]
    p = replace(p, "#[derive(Debug, PartialEq, Eq)]\nenum SaveRevision", "#[derive(Clone, Debug, PartialEq, Eq)]\nenum SaveRevision")
    # Scope the lock anchor to write_with. Reset and open also take the slot lease.
    write_anchor = "    fn write_with(\n"
    end_anchor = "    fn latch("
    if p.count(write_anchor) != 1 or p.count(end_anchor) != 1 or p.index(end_anchor) <= p.index(write_anchor):
        raise ValueError("Missing or ambiguous synchronous write path")
    begin, end = p.index(write_anchor), p.index(end_anchor)
    method = p[begin:end]
    trace = "        let mut trace = self.tracing.then(|| SaveTiming {"
    method = replace(method, trace,
                     '        let _save_span = crate::garden_save_probe::Span::new("save_total");\n'
                     '        let ownership = crate::garden_save_probe::Span::new("ownership_validation");\n'
                     '        let _owned_path = crate::garden_save_probe::owned_path(&self.path);\n'
                     '        drop(ownership);\n' + trace)
    lock = ("        let _guard = publication\n            .publication\n"
            "            .lock()\n            .unwrap_or_else(std::sync::PoisonError::into_inner);")
    method = replace(method, lock,
                     '        let wait = crate::garden_save_probe::Span::new("publication_lock_wait");\n'
                     + lock + "\n        drop(wait);")
    publish = "publish_atomic_observed(&self.path, &bytes, &self.retired, publish, trace.as_mut())"
    method = replace(method, publish, "if crate::garden_save_probe::memory() { "
                     "Ok(!self.retired.load(Ordering::Acquire)) } else { " + publish + " }")
    p = p[:begin] + method + p[end:]
    p = replace(p, "        let lease = acquire_slot(&path, &config)?;", "        let _diagnostic_path_guard = crate::garden_save_probe::owned_path(&path);\n        let lease = acquire_slot(&path, &config)?;")
    p = replace(p, "        let observed = match observe_save(&self.path) {", "        let observe = crate::garden_save_probe::Span::new(\"observe_save\");\n        let observed = match if crate::garden_save_probe::memory() { Ok(self.source.clone()) } else { observe_save(&self.path) } {")
    p = replace(p, "        if self.source != observed || matches!(self.source, SaveRevision::Unavailable) {", "        drop(observe);\n        if self.source != observed || matches!(self.source, SaveRevision::Unavailable) {")
    p = replace(p, "            let envelope = Envelope {", "            let prepare = crate::garden_save_probe::Span::new(\"envelope_prepare\");\n            let envelope = Envelope {")
    p = replace(p, "            let bytes = serde_json::to_vec_pretty(&envelope).map_err(|error| error.to_string())?;", "            drop(prepare);\n            let serialize = crate::garden_save_probe::Span::new(\"serialize\");\n            let bytes = serde_json::to_vec_pretty(&envelope).map_err(|error| error.to_string())?;\n            drop(serialize);\n            crate::garden_save_probe::bytes(&bytes);")
    p = replace(p, "            Ok(Some(bytes)) => {", "            Ok(Some(bytes)) => {\n                crate::garden_save_probe::published();")
    parent_anchor = '    let parent = path\n        .parent()\n        .ok_or("Persistence save has no parent directory")?;'
    p = replace(p, parent_anchor, '    let candidate_prepare = crate::garden_save_probe::Span::new("candidate_prepare");\n' + parent_anchor)
    p = replace(p, "    let (temporary, mut file) = candidate.ok_or(\"Persistence candidate names are occupied\")?;", "    let (temporary, mut file) = candidate.ok_or(\"Persistence candidate names are occupied\")?;\n    drop(candidate_prepare);")
    # Retain the actual operation, its result, error checks and optional service trace.
    # Anchor on a complete line so a nested drop(file) in reset cannot be matched.
    for phase, statement in (
            ("write_all", "let written = file.write_all(bytes);"),
            ("sync_all", "let synced = file.sync_all();"),
            ("close", "drop(file);"),
            ("rename", "let published = publish(&temporary, path);")):
        line = "\n        " + statement
        p = replace(p, line, f'\n        let io_span = crate::garden_save_probe::Span::new("{phase}");'
                    + line + "\n        drop(io_span);")
    cleanup = "    let _ = fs::remove_file(&temporary);\n    result"
    p = replace(p, cleanup, '    { let _cleanup = crate::garden_save_probe::Span::new("candidate_cleanup");\n'
                '      let _ = fs::remove_file(&temporary); }\n    result')
    texts[persistence] = p.replace("crate::garden_save_probe::", probe + "::")
    w = replace(texts[worker], "    fn run(&mut self) {", f"    fn run(&mut self) {{\n        let _diagnostic_flush = {probe}::Flush;")
    w = replace(w, "                    let result = if let Some(replay) = &self.replay {", f"                    {probe}::context(before_tick + 1, std::iter::empty::<&str>());\n                    let diagnostic_step = {probe}::Span::new(\"worker_full_step\");\n                    let result = if let Some(replay) = &self.replay {{")
    w = replace(w, "                    let step_ended = Instant::now();", "                    let step_ended = Instant::now();\n                    diagnostic_step.finish_at(step_ended);")
    w = replace(w, "                    let after_tick = self.host.session.state().tick;", f"                    let after_tick = self.host.session.state().tick;\n                    {probe}::confirmed(before_tick, after_tick, result.is_ok());")
    texts[worker] = w
    h = replace(texts[host], "        let result = self.session.step_budget(dt, input, max_ticks);", f"        let diagnostic_logic = {probe}::Span::new(\"session_logic\");\n        let result = self.session.step_budget(dt, input, max_ticks);\n        drop(diagnostic_logic);")
    consume = "    fn consume_session_events(&mut self) {"
    h = replace(h, consume, consume + "\n"
                f"        {probe}::context(self.session.state().tick, self.session.events().iter().map(|e| e.name.as_str()));\n"
                f'        let _service_span = {probe}::Span::new("consume_services");')
    texts[host] = h
    r = replace(texts[rules], "    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {", f"    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {{\n        let _rules = {probe}::Span::new(\"g1_rules\");")
    r = replace(r, "        let mut profile = profile(ctx.game_state())?;", f"        let decode = {probe}::Span::new(\"profile_history_decode\");\n        let mut profile = profile(ctx.game_state())?;\n        drop(decode);")
    r = replace(r, "        let previous = profile.clone();", f"        let clone = {probe}::Span::new(\"profile_history_clone\");\n        let previous = profile.clone();\n        drop(clone);")
    r = replace(r, "                        attempt.history.commit(next);", f"                        {{ let _history = {probe}::Span::new(\"history_commit\"); attempt.history.commit(next); }}")
    save_event = 'events.push(GameEvent::new("g1.save", json!({"data":profile})));'
    if r.count(save_event) != 2:
        raise ValueError("Expected exactly two g1.save payload construction sites")
    r = r.replace(save_event, f'{{ let _payload = {probe}::Span::new("save_payload_prepare"); {save_event} }}')
    state_publish = ('        game.module_data.set(\n            PROFILE_KEY.into(),\n'
                     '            serde_json::to_value(profile).map_err(|e| e.to_string())?,')
    r = replace(r, state_publish, f'        let _publish = {probe}::Span::new("authored_state_serialization");\n' + state_publish)
    texts[rules] = r
    generated = copy / "crates/engine-core/src/garden_save_probe.rs"
    no_reparse(generated)
    if generated.exists() or receipt.exists():
        raise ValueError("Never overwrite an existing diagnostic or receipt")
    # Validate all anchors before any mutation.
    report = {"schema": 1, "scope": "diagnostic-only; excluded from product acceptance",
              "root": str(copy), "authorization": authorization,
              "files": {n: {"before": sha(raw[n]), "after": sha(t.encode())} for n, t in texts.items()}}
    for n, text in texts.items():
        (copy / n).write_bytes(text.encode())
    template = Path(__file__).with_name("garden_save_probe") / "probe.rs"
    generated.write_bytes(template.read_bytes())
    report["helper_sha256"] = sha(generated.read_bytes())
    receipt.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("copy", type=Path)
    parser.add_argument("receipt", type=Path)
    args = parser.parse_args()
    prepare(args.copy, args.receipt)

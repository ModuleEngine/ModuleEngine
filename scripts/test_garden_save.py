import copy
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import contextlib
import os
import unittest
from unittest.mock import patch
import subprocess
import shutil
import stat
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts/queue"))
import garden_save_probe as probe
import garden_save_analysis as analysis
from garden_save_binding import validate_binding


SAVES = [61, 91, 121, 151, 181, 211, 241, 271]


@contextlib.contextmanager
def private_fixture():
    # An explicit workspace may be needed by the restricted Windows process.
    explicit = os.environ.get("ME_GARDEN_SAVE_TEST_ROOT")
    parent = Path(explicit).resolve() if explicit else None
    if parent is not None:
        if not str(parent).lower().startswith("e:"):
            raise ValueError("Explicit local diagnostic fixture root must remain on E")
        parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=parent, prefix="garden-save-unit-") as folder:
        yield Path(folder)


def fixture(mode):
    schedule = [{"tick": t, "events": ["g1.save"]} for t in SAVES]
    rows = []
    for t in range(61, 301):
        rows += [{"kind": "step", "before_tick": t-1, "tick": t, "ok": True},
                 {"kind": "span", "phase": "worker_full_step", "tick": t,
                  "start_ns": t*10000, "end_ns": t*10000+1000}]
        if t in SAVES:
            rows += [{"kind": "save_bytes", "tick": t, "events": ["g1.save"],
                      "bytes": list(json.dumps({"format_version": 1, "data": {"tick": t}}).encode())},
                     {"kind": "publication", "tick": t},
                     {"kind": "span", "phase": "save_total", "tick": t,
                      "start_ns": t*10000+100, "end_ns": t*10000+900}]
            phases = ["ownership_validation", "publication_lock_wait", "observe_save", "envelope_prepare", "serialize"]
            if mode == "disk":
                phases += ["candidate_prepare", "write_all", "sync_all", "close", "rename", "candidate_cleanup"]
            for i, phase in enumerate(phases):
                rows.append({"kind": "span", "phase": phase, "tick": t,
                             "start_ns": t*10000+150+i*30, "end_ns": t*10000+170+i*30})
    return {"schema": 1, "mode": mode, "observation": True, "overflow": False, "rows": rows}, schedule


class AnalysisTests(unittest.TestCase):
    def binding(self, mode):
        artifact = "E:/ModuleEngine-queue/results/123/artifacts/native-garden-save"
        case = artifact + "/" + mode
        return {"job_id": "123", "launch_id": "unique-test-launch-1234", "case": mode,
                "result_root": "E:/ModuleEngine-queue/results/123", "artifact_root": artifact,
                "profile_root": case+"/state", "output": case+"/save-trace.json"}

    def test_all_eight_bytes_and_frames_remain_separate(self):
        disk, schedule = fixture("disk")
        memory, _ = fixture("memory")
        result = analysis.analyze_pair(disk, memory, schedule,
                                      completed_frame_ticks={"disk": {61}, "memory": set()})
        self.assertEqual(len(result["saves"]), 8)
        self.assertEqual(len(result["ticks"]), 240)
        self.assertEqual(result["ticks"][0]["completed_frame"], {"disk": True, "memory": False})

    def test_variable_shutdown_tail_is_outside_pairs_but_never_hides_io(self):
        disk, schedule = fixture("disk")
        memory, _ = fixture("memory")
        for side, end in ((disk, 343), (memory, 321)):
            for tick in range(301, end + 1):
                side["rows"].extend([
                    dict(kind="step", before_tick=tick - 1, tick=tick, ok=True),
                    dict(kind="span", phase="worker_full_step", tick=tick,
                         start_ns=tick*10000, end_ns=tick*10000+1000)])
        result = analysis.analyze_pair(disk, memory, schedule)
        self.assertEqual(result["last_confirmed_tick"], {"disk": 343, "memory": 321})
        self.assertEqual([r["tick"] for r in result["ticks"]], list(range(61, 301)))
        for extra in (dict(kind="publication", tick=333),
                      dict(kind="span", phase="write_all", tick=333, start_ns=3330000, end_ns=3330010),
                      dict(kind="step", before_tick=343, tick=343, ok=False)):
            disk["rows"].append(extra)
            with self.assertRaises(ValueError):
                analysis.analyze_pair(disk, memory, schedule)
            disk["rows"].pop()
        memory["rows"].append(dict(kind="span", phase="session_logic", tick=212,
                                   start_ns=2120000, end_ns=2120100))
        with self.assertRaisesRegex(ValueError, "phase shape"):
            analysis.analyze_pair(disk, memory, schedule)

    def test_shared_submission_gap_does_not_invent_missing_frame(self):
        bindings = [dict(binding_id=i, identity={"provenance": {"current_tick": t}})
                    for i, t in enumerate((60, 62, 63), 1)]
        samples = [dict(new_game_frame=fresh, payload_binding_id=key, queue_present_seq=i, since_start_ms=ms)
                   for i, (ms, key, fresh) in enumerate(((1, 1, True), (2, 1, False),
                                                        (9, 2, True), (10, 3, True)), 1)]
        steps = [dict(tick=t, start_ms=start, duration_ms=1) for t, start in ((61, 2), (62, 6), (64, 11))]
        report = dict(window_swapchain=dict(gpu_path_evidence=dict(bindings=bindings), samples=samples),
                      input_replay=dict(worker=dict(steps=steps)))
        observed = analysis.submission_windows(report)
        self.assertEqual(observed["61"]["exact_new_submissions"], 0)
        self.assertIsNone(observed["61"]["first_exact_after_start_ms"])
        self.assertEqual(observed["62"]["first_exact_after_start_ms"], 3)
        for key in ("61", "62"):
            self.assertEqual(observed[key]["longest_intersecting_gap_ms"], 8)
            self.assertEqual(observed[key]["gap_end_sequence"], 3)
        self.assertIsNone(observed["64"]["longest_intersecting_gap_ms"])
        self.assertIsNone(analysis.submission_windows({}))
        samples[2]["payload_binding_id"] = 0
        with self.assertRaisesRegex(ValueError, "binding"):
            analysis.submission_windows(report)

    def test_changed_intermediate_bytes_rejected(self):
        disk, schedule = fixture("disk")
        memory, _ = fixture("memory")
        row = next(r for r in memory["rows"] if r["kind"] == "save_bytes")
        row["bytes"] = list(b'{"format_version":1,"data":null}')
        with self.assertRaisesRegex(ValueError, "Serialized bytes differ"):
            analysis.analyze_pair(disk, memory, schedule)

    def test_no_fabricated_confirmation_or_publication(self):
        for kind in ("step", "publication"):
            disk, schedule = fixture("disk")
            disk["rows"].remove(next(r for r in disk["rows"] if r["kind"] == kind))
            with self.assertRaises(ValueError):
                analysis.validate(disk, schedule)

    def test_no_nested_double_count(self):
        parent = {"start_ns": 0, "end_ns": 10000000}
        child = [{"start_ns": 1000000, "end_ns": 7000000},
                 {"start_ns": 2000000, "end_ns": 5000000},
                 {"start_ns": 6000000, "end_ns": 9000000}]
        self.assertEqual(analysis.exclusive_ms(parent, child), 2.)

    def test_overflow_and_unknown_observation_fail(self):
        for field, value in (("overflow", True), ("observation", False)):
            disk, schedule = fixture("disk")
            disk[field] = value
            with self.assertRaises(ValueError):
                analysis.validate(disk, schedule)

    def pair_folders(self, root):
        folders = []
        for mode in ("disk", "memory"):
            folder = root / mode
            (folder / "report").mkdir(parents=True)
            (folder / "state").mkdir()
            trace, schedule = fixture(mode)
            initial = b'{"format_version":1,"data":{}}'
            slot = folder / "state/slot-test.json"
            slot.write_bytes(bytes(next(r for r in reversed(trace["rows"]) if r["kind"] == "save_bytes")["bytes"])
                             if mode == "disk" else initial)
            launch = {"mode": mode, "observation": True, "diagnostic_exe_sha256": "a"*64,
                      "replay_sha256": "b"*64, "profile": {"slot-test.json": hashlib.sha256(initial).hexdigest()}}
            launch.update(self.binding(mode))
            trace.update(self.binding(mode))
            trace["pid"] = 1234
            (folder / ".save-probe-claim").write_text(trace["launch_id"]+"\n1234", encoding="utf-8")
            events = {r["tick"]: r["events"] for r in schedule}
            report = {"input_replay": {"through_tick": 300, "sha256": "b"*64,
                      "committed": [{"tick": t, "events": events.get(t, [])} for t in range(1, 301)],
                      "worker": {"steps": [{"tick": t, "duration_ms": .5} for t in range(61, 301)]}},
                      "presentation_samples": [], "effective_present_mode": "Immediate",
                      "framebuffer_pixels_last": [1920, 1080], "renderer_device": "test", "gui_graphics": "Vulkan"}
            for path, value in ((folder/"launch.json", launch), (folder/"save-trace.json", trace),
                                (folder/"report/native-frame-report.json", report)):
                path.write_text(json.dumps(value), encoding="utf-8")
            folders.append(folder)
        return folders

    def test_directory_pair_and_unchanged_memory_input(self):
        with private_fixture() as root:
            disk, memory = self.pair_folders(root)
            with patch.object(analysis, "validate_binding", side_effect=lambda l, t, f: validate_binding(l, t)):
                result = analysis.validate_pair(disk, memory)
            self.assertTrue(result["physical_final_bytes_verified"])
            (memory/"state/slot-test.json").write_bytes(b"changed")
            with patch.object(analysis, "validate_binding", side_effect=lambda l, t, f: validate_binding(l, t)):
                with self.assertRaisesRegex(ValueError, "changed physical profile"):
                    analysis.validate_pair(disk, memory)

    def test_different_profile_input_and_missing_step_rejected(self):
        with private_fixture() as root:
            disk, memory = self.pair_folders(root)
            path = memory/"report/native-frame-report.json"
            report = json.loads(path.read_text())
            report["input_replay"]["worker"]["steps"].pop()
            path.write_text(json.dumps(report))
            with patch.object(analysis, "validate_binding", side_effect=lambda l, t, f: validate_binding(l, t)):
                with self.assertRaisesRegex(ValueError, "worker timing"):
                    analysis.validate_pair(disk, memory)

    def test_changed_order_or_intermediate_outcome_rejected(self):
        with private_fixture() as root:
            disk, memory = self.pair_folders(root)
            path = memory/"report/native-frame-report.json"
            report = json.loads(path.read_text())
            report["input_replay"]["committed"][69]["position"] = "unexpected"
            path.write_text(json.dumps(report))
            with patch.object(analysis, "validate_binding", side_effect=lambda l, t, f: validate_binding(l, t)):
                with self.assertRaisesRegex(ValueError, "accepted game outcomes"):
                    analysis.validate_pair(disk, memory)

    def test_bound_case_rejects_aliases_stale_id_and_foreign_paths(self):
        launch = {**self.binding("disk"), "mode": "disk", "observation": True}
        trace = dict(launch)
        validate_binding(launch, trace)
        for key, value in (("launch_id", "another-launch-id-1234"),
                           ("profile_root", "E:/personal/state"),
                           ("output", "C:/tmp/save-trace.json"),
                           ("output", launch["output"].replace("/disk/", "/disk/../disk/"))):
            bad = {**trace, key: value}
            with self.assertRaises(ValueError):
                validate_binding(launch, bad)
        with self.assertRaises(ValueError):
            validate_binding(launch, trace, "E:/another-case")

    def test_tied_mutex_markers_keep_the_wait_unknown_with_verified_outer_bounds(self):
        disk, schedule = fixture("disk")
        memory, _ = fixture("memory")
        row = next(r for r in memory["rows"] if r.get("phase") == "publication_lock_wait")
        row["end_ns"] = row["start_ns"]
        report = analysis.analyze_pair(disk, memory, schedule)
        self.assertFalse(report["lock_wait_fully_resolved"])
        self.assertEqual(report["unresolved_lock_waits"], 1)
        wait = report["ticks"][0]["phases"]["publication_lock_wait"]
        self.assertIsNone(wait["memory_ms"])
        self.assertEqual(wait["memory_clock_bounds"]["enclosing_ms"], 40 / 1e6)
        self.assertGreater(wait["disk_ms"], 0)
        row["end_ns"] = row["start_ns"] = 1
        with self.assertRaisesRegex(ValueError, "Unbounded"):
            analysis.analyze_pair(disk, memory, schedule)

    def test_missing_empty_or_misplaced_physical_phase_fails(self):
        for mutation in ("absent", "empty", "outside"):
            disk, schedule = fixture("disk")
            memory, _ = fixture("memory")
            row = next(r for r in disk["rows"] if r.get("phase") == "sync_all")
            if mutation == "absent": disk["rows"].remove(row)
            elif mutation == "empty": row["end_ns"] = row["start_ns"]
            else: row["end_ns"] += 1000000
            with self.assertRaisesRegex(ValueError, "phase"):
                analysis.analyze_pair(disk, memory, schedule)


class PreparationTests(unittest.TestCase):
    def test_reparse_and_symlink_are_rejected(self):
        with private_fixture() as root:
            for mode, attributes in ((stat.S_IFDIR, 0x400), (stat.S_IFLNK, 0)):
                with patch.object(Path, "lstat", return_value=SimpleNamespace(st_mode=mode, st_file_attributes=attributes)):
                    with self.assertRaisesRegex(ValueError, "Symlink/reparse"):
                        probe.no_reparse(root)
    def test_real_source_anchors_and_fail_closed_reapplication(self):
        work = ROOT / "work"
        work.mkdir(exist_ok=True)
        with private_fixture() as folder:
            root = Path(folder)
            names = probe.SOURCE_FILES
            pins = {}
            for name in names:
                raw = (ROOT / name).read_bytes()
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(raw)
                pins[name] = hashlib.sha256(raw).hexdigest()
            (root / ".garden-save-disposable.json").write_text(json.dumps(
                {"diagnostic_only": True, "root": str(root.resolve()), "source_sha256": pins}), encoding="utf-8")
            receipt = root / "receipt.json"
            report = probe.prepare(root, receipt)
            self.assertEqual(len(report["files"]), 5)
            self.assertTrue((root / "crates/engine-core/src/garden_save_probe.rs").is_file())
            rules = (root / "crates/project-g1/src/rules.rs").read_text(encoding="utf-8")
            publish = rules.split('::Span::new("authored_state_serialization");', 1)[1]
            self.assertTrue(publish.startswith("\n        game.module_data.set(\n            PROFILE_KEY.into(),"))
            self.assertLess(publish.index("serde_json::to_value(profile)"), publish.index("UI_KEY.into()"))
            host = (root / "crates/game-host/src/game_host.rs").read_text(encoding="utf-8")
            body = host.split("fn consume_session_events(&mut self) {", 1)[1]
            context = body.index("::context(self.session.state().tick, self.session.events().iter()")
            span = body.index('::Span::new("consume_services")')
            self.assertLess(context, span)
            self.assertLess(span, body.index("self.services.consume(self.session.events())"))
            service = (root / "crates/host-services/src/persistence.rs").read_text(encoding="utf-8")
            wait = service.index('::Span::new("publication_lock_wait")')
            lease = service.index("let _guard = publication\n            .publication", wait)
            self.assertLess(lease, service.index("drop(wait);", wait))
            self.assertIn("if !self.background_access && publication.background_owner.load", service)
            self.assertIn("if module_engine_core::garden_save_probe::memory() { Ok(!self.retired.load(Ordering::Acquire)) } "
                          "else { publish_atomic_observed(&self.path, &bytes, &self.retired, publish, trace.as_mut()) }", service)
            self.assertIn("match publication {", service)
            self.assertIn("self.retry_bytes = Some(bytes.into_boxed_slice())", service)
            for phase, statement in (("write_all", "let written = file.write_all(bytes);"),
                                     ("sync_all", "let synced = file.sync_all();"),
                                     ("close", "drop(file);"),
                                     ("rename", "let published = publish(&temporary, path);")):
                self.assertIn(f'::Span::new("{phase}");\n        {statement}\n        drop(io_span);', service)
            rustfmt = shutil.which("rustfmt")
            if rustfmt:
                for path in [root / name for name in names if name.endswith(".rs")] + [root / "crates/engine-core/src/garden_save_probe.rs"]:
                    parsed = subprocess.run([rustfmt, "--edition", "2024", "--emit", "stdout", "--config", "skip_children=true", str(path)],
                                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
                    self.assertEqual(parsed.returncode, 0, parsed.stderr.decode(errors="replace"))
            with self.assertRaises(ValueError):
                probe.prepare(root, receipt)

    def test_checkout_refused_before_source_access(self):
        work = ROOT / "work"
        work.mkdir(exist_ok=True)
        with private_fixture() as folder:
            root = Path(folder)
            (root / ".git").write_text("gitdir: protected")
            (root / ".garden-save-disposable.json").write_text(json.dumps(
                {"diagnostic_only": True, "root": str(root.resolve())}), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Git checkout"):
                probe.prepare(root, root / "receipt.json")


if __name__ == "__main__":
    unittest.main()

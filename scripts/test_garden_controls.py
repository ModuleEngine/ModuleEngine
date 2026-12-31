"""No desktop, rendering, queue, or executable required."""
import copy
import importlib.util
from pathlib import Path
import sys
import unittest


def local(module):
    path = Path(__file__).parent / "queue" / (module + ".py")
    spec = importlib.util.spec_from_file_location(module, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


checks = local("garden_checks")
session = local("garden_session")
live = local("native_garden_live")


class StandTests(unittest.TestCase):
    def test_native_reference_requires_its_own_player_for_both_modes(self):
        ref = local("garden_reference_control")
        r, a = "a" * 64, "b" * 64
        record = {"commit": ref.REFERENCE, "tree": ref.REFERENCE_TREE, "player": {"sha256": r},
                  "origins": {"R": {"sha256": r}, "A": {"sha256": a}}}
        modes = ref.reference_modes(record, r, a)
        self.assertEqual({mode["sha256"] for mode in modes.values()}, {r})
        self.assertFalse(modes["R"]["stand_control"])
        self.assertTrue(modes["I"]["stand_control"])
        for bad, reference, candidate in ((record, a, a), (record, r, r),
                                           (dict(record, tree="wrong"), r, a),
                                           (dict(record, commit="obsolete"), r, a),
                                           (dict(record, player={"sha256": a}), r, a)):
            with self.assertRaises(ValueError):
                ref.reference_modes(bad, reference, candidate)

    def test_reference_checks_frame_limit_and_gated_report_without_diagnostic_treatments(self):
        ref = local("garden_reference_control")
        settings = {"MODULE_ENGINE_BENCHMARK_FRAMES": "2400", "MODULE_ENGINE_BENCHMARK_PROFILING": "off"}
        sha = "a" * 64
        for label in ("R", "I"):
            mode = {"sha256": sha, "stand_control": label == "I"}
            launch = {"label": label, "sha256": sha, "settings": dict(settings)}
            report = {"unique_game_frames": 2400}
            if label == "I":
                launch["settings"]["MODULE_ENGINE_BENCH_STAND_CONFIG"] = "gate.json"
                report["stand_control"] = {"diagnostic_lockstep": False}
            ref.check_launch(mode, launch, report)
            wrong = dict(report, unique_game_frames=2399) if label == "R" else dict(
                report, stand_control={"diagnostic_lockstep": True})
            for bad, result in ((dict(launch, sha256="b" * 64), report), (launch, wrong),
                                (dict(launch, label="I" if label == "R" else "R"), report),
                                (dict(launch, settings=dict(launch["settings"], MODULE_ENGINE_BENCH_GPU_EVIDENCE="1")), report),
                                (dict(launch, settings=dict(launch["settings"], MODULE_ENGINE_BENCHMARK_MIN_TICK="300")), report),
                                (launch, {"unique_game_frames": 2400} if label == "I" else
                                 dict(report, stand_control={"diagnostic_lockstep": False}))):
                with self.assertRaises(ValueError):
                    ref.check_launch(mode, bad, result)

    def test_startup_requires_stable_geometry_and_cannot_reacquire_focus(self):
        gate = live.StartupVisibility()
        size = (1280, 720)
        self.assertFalse(gate.update(0., False, None))
        self.assertFalse(gate.update(.05, True, size))
        self.assertFalse(gate.update(.1, True, None))
        self.assertFalse(gate.update(.4, True, size))
        self.assertFalse(gate.update(.5, True, (640, 360)))
        self.assertFalse(gate.update(.6, True, size))
        self.assertFalse(gate.update(.8, True, size))
        self.assertTrue(gate.update(.95, True, size))
        with self.assertRaises(live.Interrupted):
            gate.update(1., False, None)
        gate = live.StartupVisibility()
        self.assertFalse(gate.update(.1, True, None))
        with self.assertRaises(live.Interrupted):
            gate.update(.2, False, None)

    def test_menu_activation_requires_rechecked_surface_and_no_interruption(self):
        expected = [9, 9, "menu", 13]
        sent = []
        live.primary_action(sent.append, lambda: sent.append("menu"))
        self.assertEqual(sent, expected)
        for stop in range(len(expected)):
            sent.clear()
            def guarded(item):
                if len(sent) == stop:
                    raise live.Interrupted("lost ownership or physical input")
                sent.append(item)
            with self.assertRaises(live.Interrupted):
                live.primary_action(guarded, lambda: guarded("menu"))
            self.assertEqual(sent, expected[:stop])

    def test_menu_keys_and_move_use_distinct_scan_flags(self):
        for vk, scan, bits in [(9, 15, 0x000F0001), (13, 28, 0x001C0001), (38, 72, 0x01480001)]:
            self.assertEqual(live.key_messages(vk, scan), (
                (0x100, vk, bits), (0x101, vk, bits | 0xC0000000)))
        for key, scan in [(9, 0), (27, 1), (13, 256)]:
            with self.assertRaises(RuntimeError):
                live.key_messages(key, scan)

    def test_live_gate_requires_recognized_menu_before_input_and_transition_away(self):
        class Surface:
            size = (1280, 720)
            pixels = {}
            def convert(self, mode): return self
            def crop(self, bounds): return self
            def getextrema(self): return [(0, 255)]*3 if self.pixels else [(255, 255)]*3
            def getpixel(self, point): return self.pixels.get(point, (255, 255, 255))

        surface = Surface()
        for menu in (False, True):
            self.assertFalse(live.live_frame_matches(surface, surface.size, menu))
        surface.pixels = {(x, y): (31, 91, 78) for x, y in
                          ((86, 411), (347, 410), (91, 439), (344, 439))}
        self.assertFalse(live.live_frame_matches(surface, surface.size, True))
        surface.pixels.update({(87, 309): (224, 167, 72), (80, 483): (249, 244, 227),
                               (353, 551): (249, 244, 227)})
        self.assertTrue(live.live_frame_matches(surface, surface.size, True))
        self.assertFalse(live.live_frame_matches(surface, (960, 540), True))
        self.assertFalse(live.live_frame_matches(surface, surface.size, False))

    def test_gate_verifies_identity_and_control_mode(self):
        cfg = dict(version=1, token="0123456789abcdef", through_tick=300, diagnostic_lockstep=False)
        owner = dict(pid=12, hwnd=42, exe=sys.executable, title=session.TITLE)
        ready = dict(cfg, **owner, simulation_started=False, window_id="WindowId(42)")
        session.verify_ready(cfg, ready, owner, 12, sys.executable)
        for change in (dict(pid=3), dict(exe=__file__), dict(title="other"), dict(token="old"),
                       dict(diagnostic_lockstep=True), dict(through_tick=293), dict(simulation_started=True)):
            with self.assertRaises(ValueError):
                session.verify_ready(cfg, dict(ready, **change), owner, 12, sys.executable)

    def test_permission_and_bracketing_are_required_even_with_enough_frames(self):
        common = dict(version=1, through_tick=300, diagnostic_lockstep=False)
        ready = dict(common, pid=44, simulation_started=False, required_stable_ms=500)
        gate = dict(common, completed_window_tick_bounds=[60, 315], failure=None,
                    simulation_start_since_ready_ms=901, permission_seen_since_ready_ms=900)
        launch = dict(ready=ready, pid=44, hwnd=1, first_focus_ms=100, permission_ms=900,
                      permission_written_ms=901, prestart_stable_ms=800)
        report = dict(stand_control=gate, input_replay=dict(through_tick=315), measured_completed=2400)
        checks.check_start(report, launch, False)
        for bounds in ([61, 315], [60, 293], [60, 314], [60, 316]):
            with self.assertRaises(ValueError):
                checks.check_start(dict(report, stand_control=dict(gate, completed_window_tick_bounds=bounds)),
                                   launch, False)
        for patch in (dict(ready=dict(ready, simulation_started=True)),
                      dict(pid=9), dict(prestart_stable_ms=499), dict(permission_written_ms=890)):
            with self.assertRaises(ValueError):
                checks.check_start(report, dict(launch, **patch), False)
        with self.assertRaises(ValueError):
            checks.check_start(report, launch, True)

    def test_focus_must_be_continuous_before_permission(self):
        samples = [(t, True) for t in range(1000, 1751, 25)]
        self.assertTrue(session.stable(samples))
        for bad in (samples[1:], samples[:8] + samples[13:],
                    samples[:-3] + [(1700, False)] + samples[-2:]):
            self.assertFalse(session.stable(bad))

    def test_external_gate_handles_late_selection_not_late_focus(self):
        def frame(tick, ms):
            return dict(metadata=dict(provenance=dict(current_tick=tick)),
                        completed_since_start_ms=ms, observed_since_start_ms=ms + 1)
        run = dict(stand_control=dict(through_tick=300, permission_seen_since_ready_ms=1000,
                                      simulation_start_since_ready_ms=1001, failure=None),
                   simulation_tick_samples=[60, 61, 300, 315], window_visible_samples=[None] * 4,
                   measured_completed=4, focused_frames=4, window_swapchain=dict(samples=[dict(since_start_ms=5300)]),
                   presentation_samples=[frame(60, 990), frame(61, 1010), frame(300, 5000),
                                         frame(301, 5015), frame(315, 5290)])
        launch = dict(visibility=[[t, t >= 12000] for t in range(0, 18301, 25)],
                      permission_ms=13000, permission_written_ms=13001, report_seen_ms=18350)
        self.assertTrue(live.focus_coverage(run, launch)["eligible"])
        for patch in (dict(permission_ms=11900), dict(permission_ms=None),
                      dict(visibility=[[t, ok and t != 14950] for t, ok in launch["visibility"]])):
            self.assertFalse(live.focus_coverage(run, dict(launch, **patch))["eligible"])
        short = dict(run, presentation_samples=run["presentation_samples"][:3])
        self.assertFalse(live.focus_coverage(short, launch)["eligible"])

    def test_no_silent_phase_or_camera_mismatch(self):
        bindings = [dict(identity=dict(actor_id=1, epoch=0, camera=dict(x=1),
                           provenance=dict(current_tick=t, alpha=1., visual_time=t, current_time=t)),
                         input=dict(tick=t)) for t in range(1, 301)]
        samples = [dict(new_game_frame=True, payload_binding_id=t) for t in range(1, 301)]
        report = dict(window_swapchain=dict(samples=samples, gpu_path_evidence=dict(bindings=bindings)))
        key = checks.capture_history(report)
        camera = copy.deepcopy(report)
        camera["window_swapchain"]["gpu_path_evidence"]["bindings"][85]["identity"]["camera"]["x"] = 2
        self.assertNotEqual(key, checks.capture_history(camera))
        bindings[89]["identity"]["provenance"]["alpha"] = .9
        with self.assertRaises(ValueError):
            checks.capture_history(report)
        bindings[89]["identity"]["provenance"]["alpha"] = 1.
        del samples[70]
        with self.assertRaises(ValueError):
            checks.capture_history(report)

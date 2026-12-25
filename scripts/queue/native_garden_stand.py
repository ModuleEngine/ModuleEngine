"""Native Garden on Windows. Only run as a pinned local-queue route."""

import ctypes as C
from ctypes import wintypes as W
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

from first_slots import Player, owned_save, saved_win
from mf72_player_ab import digest, git, read, require, verified_manifest, write
from native_garden import inventory, REFERENCE
from garden_session import TITLE, WaitingWindow, grant, new_config
from garden_checks import check_reactions, check_start, capture_history, visual_pairs

HERE = Path(__file__).resolve()
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from check_player_replay import compare, direct_gpu

TICKS = [90, 120, 150, 300]
TRACK = ROOT / "examples/native-game/first-seed.json"
TAPE = "fc238fef9888efc28cf62b14c155e66e5396373a99585fec39c9a2451bd5a03f"
USER = C.windll.user32
USER.GetForegroundWindow.restype = W.HWND
USER.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
USER.IsWindowVisible.argtypes = [W.HWND]


def free(root, gib=4):
    value = shutil.disk_usage(root).free
    require(value > (gib + 2) * 1024**3, "Insufficient private queue space on E")
    return value


def idle():
    require(not any(USER.GetAsyncKeyState(k) & 0x8000 for k in range(1, 255)),
            "Keyboard or button active; do not interfere")


def controls_only(old, new):
    """Allow one extra invocation of the same runner, with no changes to other jobs."""
    key = "native-garden-controls"
    original = old.get("native-garden-live")
    if not original or key in old:
        return False
    expected = dict(original,
                    artifacts=[key + "/inputs.json", key + "/summary.json"],
                    steps=[["python", "-B", "scripts/queue/native_garden_stand.py",
                            "controls", "{artifacts}/" + key]])
    return new == {**old, key: expected}


def same_package(old, head):
    """Only allow a preceding delivery across non-build observation changes."""
    import hashlib
    import re

    if not re.fullmatch(r"[0-9a-f]{40}", old) or git("merge-base", old, head) != old:
        return False
    pins = ".module-engine-package.json"
    observed = {"scripts/queue/native_garden_stand.py", "scripts/queue/native_garden_live.py",
                "scripts/queue/garden_calibration.py", "scripts/test_garden_calibration.py",
                "scripts/queue/garden_save_analysis.py", "scripts/test_garden_save.py",
                "scripts/test_garden_controls.py",
                "examples/native-game/save-cost.md", "examples/native-game/save-cost.ru.md",
                # Disposable diagnostic template only. The save-build
                # prerequisite still requires the exact execution commit.
                "scripts/queue/garden_save_probe/probe.rs",
                "scripts/test_bench.py", "docs/local-queue.md", "docs/ru/local-queue.md"}
    changed = set(git("diff", "--no-renames", "--name-only", old, head, "--").splitlines())
    registry = "scripts/queue/checks.json"
    if registry in changed:
        entries = [json.loads(subprocess.check_output(["git", "show", f"{sha}:{registry}"]))
                   for sha in (old, head)]
        if not controls_only(*entries):
            return False
        observed.add(registry)
    if changed - observed - {pins}:
        return False
    # Pin changes must be the exact consequence of changes to observed files.
    before, after = (json.loads(subprocess.check_output(["git", "show", f"{sha}:{pins}"]))
                     for sha in (old, head))
    for key in ("files", "backend_files"):
        for name in changed & observed & before[key].keys():
            for rev, doc in ((old, before), (head, after)):
                raw = subprocess.check_output(["git", "show", f"{rev}:{name}"])
                if doc[key].pop(name, None) != hashlib.sha256(raw).hexdigest():
                    return False
    return before == after


def previous(results, job, check, folder, head, source):
    for path in sorted((p for p in results.iterdir() if p.name.isdecimal() and int(p.name) < job),
                       key=lambda p: int(p.name), reverse=True):
        root = path / "artifacts" / folder
        if not (root / "summary.json").is_file() or not (path / "report.json").is_file():
            continue
        r = read(path / "report.json")
        if r["status"] != "passed" or r["check"] != check:
            continue
        revision = r["commit"]
        expected = source
        if revision != head:
            if check != "native-garden-package" or not same_package(revision, head):
                continue
            receipt = read(root / "inputs.json")
            snapshot = read(path / "source.json")
            require(receipt["commit"] == snapshot["head"] == revision
                    and receipt["tree"] == git("rev-parse", revision + "^{tree}")
                    and receipt["source_digest"] == snapshot["source_digest"]
                    and receipt["route_sha256"] == digest(HERE.with_name("native_garden.py")),
                    "Package assembly route or source changed")
            expected = receipt["source_digest"]
        rq = read(path / "request.json")
        require(root.resolve() == root and r["id"] == int(path.name) == rq["id"]
                and r["token"] == rq["token"] and rq["commit"] == revision
                and r["author"] == rq["author"] == "native-garden"
                and r["source_digest_before"] == r["source_digest_after"] == expected,
                "Unrelated previous job")
        return root
    raise RuntimeError("No eligible prerequisite " + check)


def pair(path):
    summary = read(path / "summary.json")
    r, a, b = path / "reference", path / "content", path / "NativeGarden.exe"
    require(inventory(a) == summary["content"]
            and digest(a / "Player.exe") == summary["control"]
            and inventory(r) == summary["reference"]["R"]
            and digest(b) == summary["native_game"]
            and summary["reference"]["commit"] == REFERENCE
            and digest(TRACK) == TAPE, "Inputs differ from preparation")
    for folder in (r, a):
        verified_manifest(folder)
    job = path.parents[1]
    report = read(job / "report.json")
    retired = report["storage"]["cleanup"]
    require(retired["state"] == "retired"
            and digest(job / "retained-builds.json") == retired["manifest_sha256"],
            "Missing retained build inventory")
    known = read(job / "retained-builds.json")["retained"].values()
    require(all(digest(p) in known for p in (a / "Player.exe", b)),
            "Build inventory lacks a checked executable")
    # The reference tree carries Full metadata under work/<id>/r. Queue
    # cleanup deliberately protects nested Cargo directories inside packages.
    # Verify the retained export snapshot itself when it was not archived.
    sha = digest(r / "Player.exe")
    require(sha != summary["control"] and sha == summary["reference"]["origins"]["R"]["sha256"]
            and summary["control"] == summary["reference"]["origins"]["A"]["sha256"],
            "Expected independent baseline and candidate builds")
    if sha not in known:
        work = job.parents[1] / "work" / job.name
        build = work / "r" / ".work" / "player-build"
        require(work == Path(report["storage"]["work"]) and build.resolve() == build
                and any(Path(v["path"]) == build and v["reason"] in
                        ("unrecognized-cargo-layout", "inside-package")
                        for v in retired.get("preserved", [])), "Unaccounted reference build")
        copies = list(build.glob("*/" + sha + "/Player.exe"))
        require(len(copies) == 1 and copies[0].resolve() == copies[0]
                and digest(copies[0]) == sha, "No matching retained reference Player")
    i = path / "instrumented/reference"
    ticket = summary["instrumented"]
    verified_manifest(i)
    require(ticket["basis"] == "R*" and ticket["original_commit"] == REFERENCE
            and inventory(i) == ticket["R"] and ticket["A"] == inventory(a)
            and all(digest(i.parent / name) == value
                    for name, value in ticket["instrumentation"].items())
            and ticket["player"]["sha256"] == digest(i / "Player.exe")
            and ticket["player"]["sha256"] not in (sha, summary["control"]),
            "Stand-instrumented reference changed or was confused with a control")
    return {"R": (r / "Player.exe", r), "A": (a / "Player.exe", a), "B": (b, a),
            "I": (i / "Player.exe", i)}


def isolated(root):
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("MODULE_ENGINE_", "EFRAME_", "EGUI_", "ME_GARDEN_SAVE_"))}
    for name in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP"):
        d = root / name
        d.mkdir(parents=True)
        env[name] = str(d)
    env["TMP"] = env["TMPDIR"] = env["TEMP"]
    return env


def quiet_seed(package, root, env):
    # Ask a real Player for an untouched campaign and a slot envelope. Carry
    # over no moves or progress. Only this disposable profile has zero gains.
    seed = root / "audio-control"
    seed.mkdir()
    (seed / ".first-slots-fixture").write_bytes(b"ModuleEngine isolated G1 persistence fixture\n")
    idle()
    control = Player(package, seed, root / "audio.jsonl", env)
    try:
        require(control.receive(), "Audio control did not start")
        data = control.step()["snapshot"]["module_data"]["g1.profile/1"]
        require(not data["campaign"]["best"], "New profile already has progress")
        control.step("g1.play")
        res = control.step("g1.north")["snapshot"]
        require(saved_win(res["module_data"]["g1.profile/1"]), "No victory on control")
    finally:
        control.close()
    slot = owned_save(seed)
    envelope = read(slot)
    envelope["data"] = data
    data["settings"].update(music_volume=0., sfx_volume=0.)
    dest = root / "quiet" / slot.relative_to(seed)
    dest.parent.mkdir(parents=True)
    write(dest, envelope)
    return dest


class WorkingSet(C.Structure):
    _fields_ = [("size", W.DWORD), ("faults", W.DWORD)] + [
        (name, C.c_size_t) for name in ("peak", "rss", "pp", "p", "npp", "np", "page", "peak_page", "private")]


def ram(process):
    entry = WorkingSet()
    entry.size = C.sizeof(entry)
    require(C.windll.psapi.GetProcessMemoryInfo(W.HANDLE(int(process._handle)),
                                                C.byref(entry), entry.size), "No process memory evidence")
    return dict(peak=entry.peak, rss=entry.rss, private=entry.private)


class Dedicated:
    """PDH instance labels identify the process. Never attribute adapter totals."""

    def __init__(self, pid):
        self.q = W.HANDLE()
        self.c = W.HANDLE()
        self.pid = f"pid_{pid}_"
        self.pdh = C.windll.pdh
        self.status = self.pdh.PdhOpenQueryW(None, 0, C.byref(self.q))
        if not self.status:
            self.status = self.pdh.PdhAddEnglishCounterW(
                self.q, r"\GPU Process Memory(*)\Dedicated Usage", 0, C.byref(self.c))

    def sample(self):
        if self.status:
            return {}
        class Value(C.Structure):
            _fields_ = [("name", W.LPWSTR), ("status", W.DWORD), ("value", C.c_longlong)]
        length, count = W.DWORD(), W.DWORD()
        fetch = self.pdh.PdhGetFormattedCounterArrayW
        self.status = self.pdh.PdhCollectQueryData(self.q)
        if self.status:
            return {}
        fetch(self.c, 0x400, C.byref(length), C.byref(count), None)
        if not 0 < length.value < 4_194_304:
            return {}
        buf = C.create_string_buffer(length.value)
        if fetch(self.c, 0x400, C.byref(length), C.byref(count), buf):
            return {}
        return {v.name: v.value for v in (Value * count.value).from_buffer(buf)
                if v.status in (0, 1) and v.name.lower().startswith(self.pid)}

    def close(self):
        if self.q:
            self.pdh.PdhCloseQuery(self.q)


def watch(child, evidence, sample_memory, folder, start, prior, config):
    from native_garden_live import visible_client, window_ticket

    def elapsed():
        return (time.perf_counter() - start) * 1000

    report = folder / "report/native-frame-report.json"
    owner = folder / "owner.json"
    evidence["visibility"] = []
    meter = Dedicated(child.pid) if sample_memory else None
    last = -1.
    hwnd = None
    enum = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
    USER.EnumWindows.argtypes = [enum, W.LPARAM]
    USER.IsIconic.argtypes = [W.HWND]
    USER.GetClientRect.argtypes = [W.HWND, C.POINTER(W.RECT)]
    USER.ClientToScreen.argtypes = [W.HWND, C.POINTER(W.POINT)]
    USER.WindowFromPoint.argtypes = [W.POINT]
    USER.WindowFromPoint.restype = W.HWND

    @enum
    def visit(handle, _):
        pid, rect = W.DWORD(), W.RECT()
        USER.GetWindowThreadProcessId(handle, C.byref(pid))
        if (pid.value == child.pid and USER.IsWindowVisible(handle) and not USER.IsIconic(handle)
                and USER.GetClientRect(handle, C.byref(rect)) and rect.right >= 640 and rect.bottom >= 360):
            candidates.append(handle)
        return True

    try:
        while child.poll() is None:
            now = elapsed() / 1000
            require(now < (195. if config else 120.), "Player timed out")
            idle()
            if not hwnd:
                candidates = []
                require(USER.EnumWindows(visit, 0) and len(candidates) <= 1, "Ambiguous benchmark window")
                if candidates and window_ticket(USER, candidates[0], child,
                                                TITLE, owner):
                    hwnd = candidates[0]
                    evidence["hwnd"] = int(hwnd)
            foreground = USER.GetForegroundWindow()
            if report.is_file():
                evidence.setdefault("report_seen_ms", elapsed())
            if hwnd:
                visible = visible_client(USER, hwnd, child.pid)
                evidence["visibility"].append([elapsed(), visible])
                if "permission_ms" in evidence and not report.is_file() and not visible:
                    require(child.poll() is not None, "Lost own visible client after permission")
                if config and not report.is_file():
                    grant(folder, config, child, hwnd, evidence, elapsed,
                          lambda: visible_client(USER, hwnd, child.pid) and idle() is None)
                if foreground == hwnd:
                    evidence.setdefault("first_focus_ms", elapsed())
                elif "first_focus_ms" in evidence and USER.IsWindowVisible(hwnd) and not report.is_file():
                    require(child.poll() is not None, "Own Player lost focus")
                elif "first_focus_ms" not in evidence and foreground not in (prior, None, 0):
                    raise RuntimeError("Unrelated foreground during startup")
            if meter and now - last >= .1 and child.poll() is None:
                last = now
                evidence["memory"].append(dict(second=now, ram=ram(child), dedicated=meter.sample()))
            time.sleep(.025)
        if report.is_file():
            evidence.setdefault("report_seen_ms", elapsed())
    finally:
        if meter:
            evidence["pdh_status"] = meter.status
            meter.close()
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=10)
        evidence["exit"] = child.returncode


def validate(folder, probe, diagnostic, profile):
    report = read(folder / "report/native-frame-report.json")
    win = report["window_swapchain"]
    sound = report["service_diagnostics_final"]["audio.wav"]
    progress = report["simulation_progress"]
    launch = read(folder / "launch.json")
    if launch["label"] == "R":
        require("stand_control" not in report and report["unique_game_frames"] >= 2400,
                "Expected the original frame-count control")
    else:
        check_start(report, launch, diagnostic)
    require(report["measured_requested"] == 2400 and report["unique_game_frames"] > 1
            and report["warmup_completed"] == report["warmup_requested"] == 30
            and report["arming_mode"] == "automatic"
            and report["complete"] and report["preset_output_valid"] and report["timing_data_valid"]
            and report["physical_resolution_met"] and report["effective_present_mode"] == "Immediate"
            and report["frame_profiling"] is profile and report["user_input_frames"] == report["error_frames"] == 0
            and report["presentation_pacing"] == "uncapped" and not report["native_vsync_requested"]
            and report["gui_graphics"]["backend"] == "Vulkan"
            and "4080 SUPER" in report["gui_graphics"]["adapter_name"]
            and "4080 SUPER" in report["vulkan_device"] and report["vulkan_device"].startswith("Vulkan")
            and report["presentation_transport"]["gpu_only_measured"]
            and not win["software_present_worker_requests"] and win["distinct_game_frames"] > 1,
            "Incomplete run, unexpected device, input, mode or presentation path")
    require(sound["played"] > 0 and sound["rendered_blocks"] > 0 and not sound["output_error"]
            and sound["music_volume"] == sound["sfx_volume"] == 0, "Quiet-profile audio contract")
    require(abs(progress["fixed_step_seconds"] - 1 / 60) < 1e-9, "Fixed step differs")
    replay = report["input_replay"]
    require(replay["complete_prefix"] and replay["sha256"] == TAPE
            and replay["through_tick"] >= 300, "Insufficient common replay coverage")
    if launch["label"] == "S" and launch["mode"] == "memory":
        # Only the diagnostic replica can withhold physical publication.
        # Require the actual serialized victory, immutable input and one-shot
        # claim. The paired validator compares all eight saves with disk.
        from garden_save_analysis import load_case, validate as validate_trace
        replica = load_case(folder)
        validate_trace(replica["trace"], replica["schedule"])
        last = next(r for r in reversed(replica["trace"]["rows"]) if r["kind"] == "save_bytes")
        require(saved_win(json.loads(bytes(last["bytes"]))["data"]), "Missing memory-control victory")
    else:
        require(saved_win(read(owned_save(folder / "state"))["data"]), "First Seed not solved")
    from native_garden_live import focus_coverage
    coverage = focus_coverage(report, launch)
    eligible = (coverage["eligible"]
                and (diagnostic or .95 <= progress["game_seconds_per_wall_second"] <= 1.05))
    record = dict(coverage=coverage, through=replay["through_tick"], tempo=progress["game_seconds_per_wall_second"],
                  focused=report["focused_frames"], samples=report["measured_completed"],
                  new_submissions=win["distinct_game_frames"], conditions_met=eligible,
                  device=report["vulkan_device"], monitor=report["monitor_pixels"],
                  os_display_observed=False, input_to_display_ms=None)
    if probe:
        record["gpu"] = direct_gpu(report)
    if diagnostic:
        record["history"] = capture_history(report)
        captures = report["diagnostic_captures"]
        require(not report["measurement_valid"] and captures["diagnostic_only"]
                and not captures["errors"], "Diagnostic capture mixed with measurements")
        record["pictures"] = {}
        for name in captures["saved"]:
            path = folder / "report" / name
            require(path.parent == folder / "report" and not path.is_symlink(), "Wrong capture path")
            _, tick, serial, binding, shape = name.split("-")
            tick, serial, binding = int(tick), int(serial), int(binding)
            link = win["gpu_path_evidence"]["bindings"][binding-1]
            require(shape == "1920x1080.rgba" and path.stat().st_size == 1920 * 1080 * 4
                    and link["identity"]["serial"] == serial
                    and link["identity"]["provenance"]["current_tick"] == tick
                    and any(s["payload_binding_id"] == binding for s in win["samples"]),
                    "Capture is unrelated to the submitted game image")
            record["pictures"][tick] = dict(sha256=digest(path), file=name, binding=binding,
                                              serial=serial, provenance=link["identity"]["provenance"])
        record["missed"] = sorted(set(TICKS) - record["pictures"].keys())
    else:
        require(report["measurement_valid"] and "diagnostic_captures" not in report,
                "Invalid measurement")
    write(folder / "analysis.json", record)
    return report, record


def benchmark(label, binaries, root, scratch, quiet, *, probe=False, images=False, profile=False,
              memory=False, save_case=None):
    require((label == "S") == (save_case is not None), "Unexpected diagnostic execution mode")
    free(root.parent)
    idle()
    root.mkdir()
    exe, data = binaries[label]
    state, output = root / "state", root / "report"
    shutil.copytree(quiet, state)
    env = isolated(scratch)
    env.update(MODULE_ENGINE_BENCHMARK_REPLAY=str(TRACK), MODULE_ENGINE_BENCHMARK_ARM="automatic",
               MODULE_ENGINE_BENCHMARK_FRAMES="2400", MODULE_ENGINE_BENCHMARK_PROFILING="on" if profile else "off")
    config = None
    if label != "R":
        path, config = new_config(root, images)
        env["MODULE_ENGINE_BENCH_STAND_CONFIG"] = str(path)
    if probe:
        env["MODULE_ENGINE_BENCH_GPU_EVIDENCE"] = "1"
    if images:
        env["MODULE_ENGINE_BENCH_CAPTURE_TICKS"] = ",".join(map(str, TICKS))
    cmd = [exe, "--benchmark-preset", output, "--state-root", state]
    if label in ("B", "S"):
        cmd.extend(["--content-root", data])
    run = dict(label=label, argv=list(map(str, cmd)), sha256=digest(exe), profile=inventory(state),
               settings={k: v for k, v in env.items() if k.startswith("MODULE_ENGINE_")}, memory=[])
    if save_case is not None:
        require(probe and not (profile or images or memory), "Mixed diagnostic treatments")
        save_case.bind(root, exe, run, env)
    write(root / "launch.json", run)
    with (root / "process.log").open("xb") as log:
        prior = USER.GetForegroundWindow()
        start = time.perf_counter()
        child = subprocess.Popen(cmd, cwd=exe.parent, env=env, stdout=log, stderr=subprocess.STDOUT)
        run["pid"] = child.pid
        try:
            watch(child, run, memory, root, start, prior, config)
        finally:
            write(root / "launch.json", run)
    require(child.returncode == 0, "Player failed; see " + str(root))
    return validate(root, probe, images, profile)


def display_source():
    # Do not turn on an unrestricted system trace, elevate or change group
    # membership. A successful Vulkan queue submission is not a scanout.
    tool = Path(os.environ["ProgramFiles"]) / "NVIDIA Corporation/FrameViewSDK/bin/PresentMon_x64.exe"
    groups = subprocess.check_output(["whoami.exe", "/groups", "/fo", "csv"], creationflags=0x08000000)
    return dict(binary=str(tool) if tool.is_file() else None,
                sha256=digest(tool) if tool.is_file() else None,
                performance_log_users=b"S-1-5-32-559" in groups,
                administrator=bool(C.windll.shell32.IsUserAnAdmin()),
                os_display_observed=False,
                unavailable="Need per-PID trace access, a unique swapchain correlation and a common input clock")


def invalid_features(base, out, env):
    # Independent sealed negative fixture; never alter the archived delivery.
    copy = out / "wrong-features"
    shutil.copytree(base / "content", copy)
    path = copy / "player.json"
    doc = read(path)
    doc["native_features"].remove("g1")
    write(path, doc)
    before = inventory(copy)
    with (out / "wrong-features.log").open("xb") as log:
        cp = subprocess.run([base / "NativeGarden.exe", "--content-root", copy, "--check-content"],
                            stdout=log, stderr=subprocess.STDOUT, env=env, cwd=out, timeout=120)
    require(cp.returncode == 1 and b"Player native features differ" in (out / "wrong-features.log").read_bytes()
            and before == inventory(copy), "Expected a specific feature-set refusal")


def main(stage, out):
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve()
    queue = work.parent.parent
    job = int(work.name)
    require(work.drive == "E:" and work.parent.name == "work" and ROOT.drive == "E:"
            and out == queue / "results" / str(job) / "artifacts" / ("native-garden-" + stage)
            and not out.exists(), "Isolated queue paths required")
    source = os.environ["MODULE_ENGINE_QUEUE_SOURCE"]
    head = git("rev-parse", "HEAD")
    base = previous(queue / "results", job, "native-garden-package", "native-garden", head, source)
    bins = pair(base)
    C.windll.user32.SetProcessDpiAwarenessContext(C.c_void_p(-4))
    free(work, 12)
    out.mkdir()
    summary = dict(stage=stage, head=head, source=source, package_job=int(base.parents[1].name),
                   package_source=read(base / "inputs.json")["source_digest"],
                   package_head=read(base / "inputs.json")["commit"],
                   display=display_source(), recording=TAPE, trials={}, completed=False)
    write(out / "inputs.json", summary)
    require(stage in ("live", "controls", "gate", "series", "reverse"), "Unsupported stage")
    try:
        # Keep the operator present even when the individual Player would
        # acquire focus naturally. No launch after closing the waiting window.
        with WaitingWindow(out, job) as session:
            if stage in ("live", "controls"):
                from native_garden_live import run_live
                if stage == "live":
                    invalid_features(base, out, isolated(work / "features"))
                labels = "BAR" if stage == "live" else "AR"
                summary["scope"] = labels
                for label in labels:
                    free(work)
                    session.confirm()
                    idle()
                    info = run_live(label, *bins[label], out / label, isolated(work / label),
                                    before_launch=session.confirm)
                    summary["trials"][label] = info
                    require(not info.get("physical_conflict") and not info.get("interrupted")
                            and not info.get("forced_cleanup_of_owned_pid"), "Interrupted session")
                require(all(r["passed"] for r in summary["trials"].values()), "Review real windows and audio")
            else:
                series(stage, bins, base, out, work, queue, job, head, source, summary, session)
        summary["completed"] = True
    finally:
        summary["unchanged"] = pair(base) == bins
        write(out / "summary.json", summary)
        require(summary["unchanged"], "The tested package changed")


def series(stage, bins, base, out, work, queue, job, head, source, summary, session):
    if stage == "gate":
        seed = quiet_seed(base / "content", out, isolated(work / "sound"))
        quiet = out / "quiet"
    else:
        gate = previous(queue / "results", job, "native-garden-gate", "native-garden-gate", head, source)
        ticket = read(gate / "summary.json")
        require(ticket["completed"] and ticket["package_job"] == summary["package_job"],
                "No matching short preflight")
        summary["gate"] = int(gate.parents[1].name)
        quiet = gate / "quiet"
        seed = owned_save(quiet)
        require(ticket["seed"] == digest(seed), "Changed audio settings")
    summary["seed"] = digest(seed)
    tape = TRACK.read_bytes()
    controls = {}
    canonical = None

    def case(name, label, **options):
        nonlocal canonical
        print(name, label, flush=True)
        session.confirm()
        report, record = benchmark(label, bins, out / name, work / name, quiet, **options)
        summary["trials"][name] = record
        # The image probe is deliberately ineligible as a timing report.
        rows = report["input_replay"]["committed"][:300]
        if canonical is None:
            canonical = rows
        check_reactions(rows)
        require(rows == canonical, "Game outcome changed")
        require(record["conditions_met"], f"Lost focus, visibility or tempo in {name}")
        if not options.get("images"):
            baseline = controls.setdefault(report["frame_profiling"], report)
            record["comparison"] = compare(baseline, report, tape, 300)
        write(out / "progress.json", summary)
        return record

    if stage == "gate":
        # I is R* with the same bounded start/stop only. It is never R.
        summary.update(reference="instrumented only", original_R_timing_accepted=False)
        for label in "ABI":
            case("warm-" + label, label)
        for label in "AB":
            case("proof-" + label, label, probe=True, memory=True)
        for i, label in enumerate("ABBA"):
            case(f"capture-{i}-{label}", label, probe=True, images=True)
        for label in "AB":
            case("profile-" + label, label, probe=True, profile=True)
        summary["visual"] = visual_pairs(out, summary["trials"], TICKS)
        require(all(t["exact"] for row in summary["visual"].values() for t in row.values()),
                "Missing or differing diagnostic states. Inspect the recorded histories and frames.")
    else:
        summary.update(reference="instrumented only", original_R_timing_accepted=False)
        for label in "IAB":
            case("warm-" + label, label)
        for comparison, pair, options in (("aa", "AA", {}), ("ia", "IA", {}), ("ab", "AB", {}),
                                          ("instrument", "AA", {"probe": True}),
                                          ("observed", "AB", {"probe": True, "memory": True})):
            for i in range(5):
                order = [0, 1] if stage == "series" else [1, 0]
                for j in order:
                    settings = {} if comparison == "instrument" and j == 0 else options
                    row = case(f"{comparison}-{i}-{j}", pair[j], **settings)
                    require(row["conditions_met"], "Invalid focus or simulation tempo. Preserve the pair.")
    require(all(row["conditions_met"] for row in summary["trials"].values()),
            "Eligibility requires measured tempo and uninterrupted visibility and focus")


if __name__ == "__main__":
    main(sys.argv[1], Path(sys.argv[2]).resolve())

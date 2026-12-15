"""Short unmodified Release Player provenance controls, serialized by Pueue."""
import json
import ctypes
from ctypes import wintypes
import time
import os
from pathlib import Path
import shutil
import subprocess
import sys

from player_report_audio import mute_owned_player

from mf72_player_ab import digest, read, require, run, write, verified_manifest, stats

BASE = "27d8137e5e6b07682e333211aab6f5e3f659e0ef"
TARGET = "x86_64-pc-windows-msvc"


def process_windows(pid):
    user = ctypes.windll.user32
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user.GetWindowThreadProcessId.restype = wintypes.DWORD
    callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user.EnumWindows.argtypes = [callback, wintypes.LPARAM]
    user.EnumWindows.restype = wintypes.BOOL
    windows = []
    @callback
    def visit(hwnd, _):
        owner = wintypes.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid:
            windows.append(int(hwnd))
        return True
    if not user.EnumWindows(visit, 0):
        raise ctypes.WinError()
    return windows


def measure_player(package, measured, env, log, with_audio):
    user = ctypes.windll.user32
    user.SetForegroundWindow.argtypes = [wintypes.HWND]
    user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    user.IsWindowVisible.argtypes = [wintypes.HWND]
    user.IsWindowVisible.restype = wintypes.BOOL
    with log.open("wb") as output:
        process = subprocess.Popen([package / "Player.exe", "--benchmark-preset", measured,
                                    "--state-root", measured / "state"], cwd=package, env=env,
                                   stdout=output, stderr=subprocess.STDOUT)
        receipt = {"pid": process.pid, "with_audio": with_audio}
        def arm():
            deadline = time.monotonic() + 90
            while process.poll() is None and time.monotonic() < deadline:
                windows = [hwnd for hwnd in process_windows(process.pid) if user.IsWindowVisible(hwnd)]
                if windows:
                    hwnd = windows[0]
                    user.SetForegroundWindow(hwnd)
                    user.PostMessageW(hwnd, 0x0100, 0x78, 1)
                    user.PostMessageW(hwnd, 0x0101, 0x78, 0xC0000001)
                    return
                time.sleep(0.02)
            raise RuntimeError("Player window unavailable before arming")
        try:
            if with_audio:
                with mute_owned_player(process) as state:
                    receipt = state
                    windows_at_mute = process_windows(process.pid)
                    user.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
                    user.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
                    receipt["windows_at_mute"] = []
                    for hwnd in windows_at_mute:
                        title, kind = ctypes.create_unicode_buffer(512), ctypes.create_unicode_buffer(512)
                        user.GetWindowTextW(hwnd, title, 512)
                        user.GetClassNameW(hwnd, kind, 512)
                        receipt["windows_at_mute"].append({"hwnd": hwnd, "title": title.value, "class": kind.value, "visible": bool(user.IsWindowVisible(hwnd))})
                    receipt["muted_before_first_window"] = not windows_at_mute
                    require(receipt["muted_before_first_window"], "Player already created a window before mute")
                    arm()
                    require(process.wait(timeout=180) == 0, "Player measurement failed")
                require(receipt["restored"], "Player audio session was not restored")
            else:
                receipt["no_audio_reason"] = "Puzzle has no installed audio service"
                arm()
                require(process.wait(timeout=180) == 0, "Player measurement failed")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)
            write(measured / "audio-session.json", receipt)


def validate_report(report, side, case, profile):
    for flag in ("complete", "preset_output_valid", "timing_data_valid", "physical_resolution_met"):
        require(report.get(flag) is True, f"Invalid {side}/{case}/{profile}: {flag}")
    require(report["effective_present_mode"] == "Immediate", "Actual Immediate required")
    require(report["frame_profiling"] is profile, "Profiling state differs")
    expected_twenty = case in ("stock", "stats20")
    require(report["shipping_twenty_enemy_load_met"] is expected_twenty,
            f"Legacy twenty-enemy semantics changed: {side}/{case}")
    if side == "candidate":
        require(report["measurement_valid"] is True, "Technically invalid measurement")
        require(report["shipping_game_unmodified"] is None, "Unproven whole-game identity")
        require(report["criterion_applicable"] is (case == "stock"), "Wrong applicability")
        if case != "stock":
            require(report["target_met"] is False and report["criterion_status"] == "not_applicable",
                    "Non-reference workload passed the stock criterion")
        else:
            passed = all(report[key] is True for key in ("physical_resolution_met", "shipping_twenty_enemy_load_met", "timing_met"))
            require(report["target_met"] is passed, "Stock target disagrees with measured budget")
            require(report["criterion_status"] == ("passed" if passed else "failed"), "Stock status disagrees")
    frames = [frame for frame in report["window_swapchain"]["samples"] if frame["new_game_frame"]]
    stamps = [frame["since_start_ms"] for frame in frames]
    intervals = [later - earlier for earlier, later in zip(stamps, stamps[1:])]
    require(bool(intervals) and all(value > 0 for value in intervals), "Missing fresh present intervals")
    over = {}
    for hz in (144, 60):
        count = sum(value * hz > 1000 for value in intervals)
        require(count == report["window_swapchain"]["new_frame_budgets"][f"over_{hz}fps_budget"], "Budget count mismatch")
        over[str(hz)] = {"count": count, "fraction": count / len(intervals)}
    timings = [sample["timings"] for sample in report["presentation_samples"] if sample.get("timings")]
    cpu = [value["cpu_tick_ms"] for value in timings if value.get("cpu_tick_ms") is not None]
    gpu = [value["gpu"]["graph_ms"] for value in timings if (value.get("gpu") or {}).get("status") == "available"]
    if profile:
        require(bool(cpu) and bool(gpu), "Profile run lacks CPU/GPU timestamps")
    return {"total_fresh_present_ms": stats(intervals), "fresh_frames": len(frames),
            "cpu_tick_ms": stats(cpu) if cpu else None, "gpu_graph_ms": stats(gpu) if gpu else None,
            "fractions_over_budget": over,
            "scope": "CPU queue-present observations for distinct rendered frames; CPU/GPU costs from completed presentation metadata. Profiling is reported separately."}


def authored_game(project):
    document = read(project)
    game = document["game"].copy()
    bindings = game.pop("scene_assets", {})
    if bindings:
        game["scenes"] = {key: read(project.parent / value["path"])["scene"] for key, value in bindings.items()}
    return game


def main():
    if sys.argv[1] == "--audio-probe":
        output = Path(sys.argv[2]).resolve()
        output.mkdir(parents=True, exist_ok=True)
        package = Path("E:/ModuleEngine-queue/results/624/artifacts/player-report/base/packages/stock")
        verified_manifest(package)
        env = dict(os.environ, MODULE_ENGINE_GUI_VSYNC="off", MODULE_ENGINE_BENCHMARK_ARM="manual", MODULE_ENGINE_BENCHMARK_FRAMES="120", MODULE_ENGINE_BENCHMARK_PROFILING="off")
        env.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
        measure_player(package, output, env, output / "player.log", True)
        return
    output = Path(sys.argv[1]).resolve()
    output.mkdir(parents=True, exist_ok=True)
    checkout = Path.cwd()
    build_root = Path(sys.argv[2]).resolve()
    candidate = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    records = {}
    for side, commit in (("base", BASE), ("candidate", candidate)):
        folder = output / side
        folder.mkdir()
        reuse = Path(sys.argv[3]).resolve() if side == "base" and len(sys.argv) > 3 else None
        source = reuse / "source" if reuse else folder / "source"
        if reuse:
            require(subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True).strip() == BASE, "Reused baseline source differs")
            require(not subprocess.check_output(["git", "-C", source, "status", "--porcelain"], text=True).strip(), "Reused baseline source modified")
            require(digest(reuse / "Editor.exe") == "425a1313820911f738c10e991db5226cd3679c5dd8a5428f4a61eb4dcd99cf2f", "Reused baseline EXE differs")
        else:
            subprocess.run(["git", "worktree", "add", "--detach", str(source), commit], check=True)
        target = build_root / side
        temp = folder / "temp"
        temp.mkdir()
        env = dict(os.environ, CARGO_TARGET_DIR=str(target), MODULE_ENGINE_RESOURCE_ROOT=str(source), TEMP=str(temp), TMP=str(temp))
        editor = folder / "Editor.exe"
        if reuse:
            shutil.copy2(reuse / "Editor.exe", editor)
            shutil.copy2(reuse / "build.log", folder / "build.log")
            write(folder / "reused-build.json", {"original": str(reuse), "commit": BASE, "sha256": digest(editor)})
        else:
            run(["cargo", "build", "--offline", "--locked", "--release", "--target", TARGET, "-p", "module-engine-editor"], source, env, folder / "build.log", 3000)
            shutil.copy2(target / TARGET / "release/module-engine-editor.exe", editor)
        fixtures = folder / "fixtures"
        fixtures.mkdir()
        stock = fixtures / "stock/project.json"
        run([editor, "--new", "two-arenas", stock], source, env, folder / "new-stock.log", 240)
        arbitrary = fixtures / "unrelated/project.json"
        run([editor, "--new", "puzzle", arbitrary], source, env, folder / "new-unrelated.log", 240)
        for case in ("fifty", "stats20"):
            shutil.copytree(stock.parent, fixtures / case)
            path = fixtures / case / "project.json"
            document = read(path)
            binding = document["game"].get("scene_assets", {}).get(document["game"]["entry_scene"])
            scene_path = path.parent / binding["path"] if binding else path
            envelope = read(scene_path) if binding else document
            scene = envelope["scene"] if binding else document["game"]["scenes"][document["game"]["entry_scene"]]
            if case == "stats20":
                player = next(item for item in scene["objects"] if "health" in item["components"])
                player["components"]["health"]["current"] = 5000
                player["components"]["health"]["maximum"] = 5000
            else:
                enemy = next(item for item in scene["objects"] if item.get("prefab"))
                for index in range(30):
                    item = json.loads(json.dumps(enemy))
                    item["object"]["id"] = 100000 + index
                    scene["objects"].append(item)
            write(scene_path, envelope)
        export_env = dict(env, CARGO_TARGET_DIR=str(Path("E:/ModuleEngine-queue/work/player-report-export") / side))
        cases = {}
        for case in ("stock", "fifty", "stats20", "unrelated"):
            project = fixtures / case / "project.json"
            package = folder / "packages" / case
            run([editor, "--export-game", project, package], source, export_env, folder / f"{case}-export.log", 1800)
            seal = verified_manifest(package)
            measured = folder / "runs" / case
            measured.mkdir(parents=True)
            play_env = dict(env, MODULE_ENGINE_GUI_VSYNC="off", MODULE_ENGINE_BENCHMARK_ARM="manual", MODULE_ENGINE_BENCHMARK_FRAMES="120", MODULE_ENGINE_BENCHMARK_PROFILING="off", MODULE_ENGINE_DXC=str(folder / "absent/dxc.exe"))
            play_env.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
            measure_player(package, measured, play_env, folder / f"{case}-player.log", case != "unrelated")
            report = read(measured / "native-frame-report.json")
            require(report["effective_present_mode"] == "Immediate" and report["preset_output_valid"] is True, f"Invalid real presentation: {side}/{case}")
            if side == "candidate":
                require(report["measurement_valid"] is True, f"Invalid measurement: {case}")
                require(report["shipping_game_unmodified"] is None, "Unproven whole-project identity")
                require(report["criterion_applicable"] is (case == "stock"), f"Wrong applicability: {case}")
            ordinary_metrics = validate_report(report, side, case, False)
            profile_dir = folder / "profiles" / case
            profile_dir.mkdir(parents=True)
            profile_env = dict(play_env, MODULE_ENGINE_BENCHMARK_PROFILING="on")
            measure_player(package, profile_dir, profile_env, folder / f"{case}-profile-player.log", case != "unrelated")
            profile_report = read(profile_dir / "native-frame-report.json")
            require(profile_report["effective_present_mode"] == "Immediate", "Profiling changed presentation mode")
            require(profile_report["frame_profiling"] is True, "Missing explicit profiling run")
            profile_metrics = validate_report(profile_report, side, case, True)
            cases[case] = {"ordinary_metrics": ordinary_metrics, "profile_metrics": profile_metrics, "profile_report": profile_report, "project_json_sha256": digest(package / "project.json"), "player_sha256": digest(package / "Player.exe"), "seal": seal, "report": report, "authored_game": authored_game(project), "custom_sources": read(project)["custom_sources"]}
        records[side] = {"commit": commit, "editor_sha256": digest(editor), "cases": cases}
    for case in ("stock", "fifty", "stats20", "unrelated"):
        for key in ("authored_game", "custom_sources"):
            require(records["base"]["cases"][case][key] == records["candidate"]["cases"][case][key], f"Changed paired authored input: {case}/{key}")
    write(output / "summary.json", records)


if __name__ == "__main__":
    main()
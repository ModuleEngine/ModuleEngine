"""Short unmodified Release Player provenance controls, serialized by Pueue."""
import json
import hashlib
import struct
import ctypes
from ctypes import wintypes
import time
import os
from pathlib import Path
import shutil
import subprocess
import sys

from mf72_player_ab import digest, read, require, run, write, verified_manifest, stats

BASE = "27d8137e5e6b07682e333211aab6f5e3f659e0ef"
TARGET = "x86_64-pc-windows-msvc"


def run_window(package, measured, env, log):
    user = ctypes.windll.user32
    callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user.EnumWindows.argtypes = [callback, wintypes.LPARAM]
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user.IsWindowVisible.argtypes = [wintypes.HWND]
    user.IsIconic.argtypes = [wintypes.HWND]
    user.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
    observed = []
    with log.open("wb") as output:
        process = subprocess.Popen([package / "Player.exe", "--benchmark-preset", measured,
                                    "--state-root", measured / "state"], cwd=package, env=env,
                                   stdout=output, stderr=subprocess.STDOUT)
        deadline = time.monotonic() + 180
        @callback
        def visit(hwnd, _):
            owner = wintypes.DWORD()
            user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
            if owner.value == process.pid and user.IsWindowVisible(hwnd) and not user.IsIconic(hwnd):
                rect = wintypes.RECT()
                if user.GetClientRect(hwnd, ctypes.byref(rect)) and rect.right > 0 and rect.bottom > 0:
                    observed.append({"pid": process.pid, "hwnd": int(hwnd), "client": [rect.right, rect.bottom]})
            return True
        try:
            while process.poll() is None and time.monotonic() < deadline:
                require(bool(user.EnumWindows(visit, 0)), "EnumWindows failed")
                time.sleep(0.005)
            require(process.poll() == 0, "Player failed or exceeded deadline")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)
            write(measured / "window-observation.json", {"observations": observed, "exit_code": process.returncode})
    require(any(item["client"] == [1920, 1080] for item in observed), "No visible 1920x1080 Player HWND witnessed")
    return observed


def validate_report(report, side, case, profile, window_observations):
    for flag in ("complete", "preset_output_valid", "timing_data_valid", "physical_resolution_met"):
        require(report.get(flag) is True, f"Invalid {side}/{case}/{profile}: {flag}")
    require(report["effective_present_mode"] == "Immediate", "Actual Immediate required")
    require(report["native_vsync_requested"] is False and report["presentation_pacing"] == "uncapped", "Uncapped no-vsync required")
    require("RTX 4080 SUPER" in report.get("vulkan_device", ""), "Expected physical reference adapter")
    visible = report.get("window_visible_samples", [])
    require(bool(visible) and all(value is not False for value in visible) and bool(window_observations), "Actual visible window required")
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
    output = Path(sys.argv[1]).resolve()
    output.mkdir(parents=True, exist_ok=True)
    checkout = Path.cwd()
    queue_root = Path(sys.argv[2]).resolve()
    build_root = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]) / "pr11"
    candidate = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    records = {}
    for side, commit in (("base", BASE), ("candidate", candidate)):
        folder = output / side
        folder.mkdir()
        legacy = queue_root / "results/620/artifacts/player-report/base"
        reuse = legacy if side == "base" and (legacy / "Editor.exe").exists() else None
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
        audio_inputs = {}
        for wav in fixtures.rglob("*.wav"):
            before = wav.read_bytes()
            data = bytearray(before)
            require(data[:4] == b"RIFF" and data[8:12] == b"WAVE", "Expected RIFF WAV fixture")
            offset = 12
            patched = False
            while offset + 8 <= len(data):
                length = struct.unpack_from("<I", data, offset + 4)[0]
                require(offset + 8 + length <= len(data), "WAV chunk overflow")
                if data[offset:offset + 4] == b"fmt ":
                    require(struct.unpack_from("<H", data, offset + 8)[0] == 1 and struct.unpack_from("<H", data, offset + 22)[0] == 16, "Expected PCM16 fixture")
                if data[offset:offset + 4] == b"data":
                    data[offset + 8:offset + 8 + length] = bytes(length)
                    patched = True
                offset += 8 + length + length % 2
            require(patched and len(data) == len(before), "Expected unchanged WAV size with silent data")
            wav.write_bytes(data)
            audio_inputs[wav.relative_to(fixtures).as_posix()] = {"original_sha256": hashlib.sha256(before).hexdigest(), "silent_sha256": digest(wav), "bytes": len(data)}
        write(folder / "silent-audio-inputs.json", audio_inputs)
        export_env = dict(env, CARGO_TARGET_DIR=str(build_root.parent / "pr11-export" / side))
        cases = {}
        for case in ("stock", "fifty", "stats20", "unrelated"):
            project = fixtures / case / "project.json"
            package = folder / "packages" / case
            retained_stock = queue_root / "results/626/artifacts/player-report/base/packages/stock"
            if side == "base" and case == "stock" and retained_stock.exists():
                verified_manifest(retained_stock)
                require(digest(retained_stock / "Player.exe") == "7a0b72977d0e4fe159120a847462252fceeafc5ba3eea5d109686d10205923fc", "Retained baseline Player differs")
                sealed_game = read(retained_stock / "project.json")["game"]
                sealed_game.pop("scene_assets", None)
                require(sealed_game == authored_game(project), "Retained baseline authored game differs")
                require(read(retained_stock / "project.json")["custom_sources"] == read(project)["custom_sources"], "Retained baseline Custom differs")
                shutil.copytree(retained_stock, package)
                write(folder / "reused-stock.json", {"original": str(retained_stock), "player_sha256": digest(package / "Player.exe")})
            else:
                run([editor, "--export-game", project, package], source, export_env, folder / f"{case}-export.log", 1800)
            seal = verified_manifest(package)
            measured = folder / "runs" / case
            measured.mkdir(parents=True)
            play_env = dict(env, MODULE_ENGINE_GUI_VSYNC="off", MODULE_ENGINE_BENCHMARK_ARM="automatic", MODULE_ENGINE_BENCHMARK_FRAMES="120", MODULE_ENGINE_BENCHMARK_PROFILING="off", MODULE_ENGINE_DXC=str(folder / "absent/dxc.exe"))
            play_env.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
            ordinary_windows = run_window(package, measured, play_env, folder / f"{case}-player.log")
            report = read(measured / "native-frame-report.json")
            require(report["effective_present_mode"] == "Immediate" and report["preset_output_valid"] is True, f"Invalid real presentation: {side}/{case}")
            if side == "candidate":
                require(report["measurement_valid"] is True, f"Invalid measurement: {case}")
                require(report["shipping_game_unmodified"] is None, "Unproven whole-project identity")
                require(report["criterion_applicable"] is (case == "stock"), f"Wrong applicability: {case}")
            ordinary_metrics = validate_report(report, side, case, False, ordinary_windows)
            profile_dir = folder / "profiles" / case
            profile_dir.mkdir(parents=True)
            profile_env = dict(play_env, MODULE_ENGINE_BENCHMARK_PROFILING="on")
            profile_windows = run_window(package, profile_dir, profile_env, folder / f"{case}-profile-player.log")
            profile_report = read(profile_dir / "native-frame-report.json")
            require(profile_report["effective_present_mode"] == "Immediate", "Profiling changed presentation mode")
            require(profile_report["frame_profiling"] is True, "Missing explicit profiling run")
            profile_metrics = validate_report(profile_report, side, case, True, profile_windows)
            cases[case] = {"ordinary_metrics": ordinary_metrics, "profile_metrics": profile_metrics, "profile_report": profile_report, "project_json_sha256": digest(package / "project.json"), "player_sha256": digest(package / "Player.exe"), "seal": seal, "report": report, "authored_game": authored_game(project), "custom_sources": read(project)["custom_sources"]}
        records[side] = {"silent_audio_inputs": audio_inputs, "commit": commit, "editor_sha256": digest(editor), "cases": cases}
    require(records["base"]["silent_audio_inputs"] == records["candidate"]["silent_audio_inputs"], "Paired silent WAV inputs differ")
    for case in ("stock", "fifty", "stats20", "unrelated"):
        for key in ("authored_game", "custom_sources"):
            require(records["base"]["cases"][case][key] == records["candidate"]["cases"][case][key], f"Changed paired authored input: {case}/{key}")
    records["measurement_scope"] = "Ordinary unmodified Release EXE and authored game/Custom. All fixture PCM16 WAV data chunks are silent with unchanged format, duration and byte size. These changed external audio inputs are hashed separately. CPU queue-present timing excludes physical scanout. Profiling runs are separate."
    write(output / "summary.json", records)


if __name__ == "__main__":
    main()
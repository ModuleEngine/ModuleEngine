"""Compare stock Two Arenas Custom inputs in sealed Release Player."""
from collections import defaultdict
from functools import partial
import hashlib
import json
import os
from pathlib import Path
from statistics import median
import shutil
import sys
from tempfile import mkdtemp
import zipfile

from mf72_player_ab import (LOADS, SIDES, TARGET, build_side, capture, digest, fixtures,
                           frame_difference, git, read, require, run, write)

CONTROLLER = "game-controller"
DECLARATION = "// module-engine-inputs: {}\n"
TEST = "workspace_files::tests::templates_keep_engine_and_custom_ids_and_team_baseline_on_new_project"


def source_from(document):
    return document["custom_sources"][CONTROLLER]


def source_sha(source):
    return hashlib.sha256(source.encode("utf-8")).hexdigest()


def json_source_sha(source):
    return source_sha(json.dumps(source, ensure_ascii=False, separators=(",", ":")))


def prepare_fixtures(role, source, original, copies, results, editor, env):
    generated = results / "generated" / "project.json"
    run([editor, "--new", "two-arenas", generated], source, env, results / "new-two-arenas.log", 180)
    controller = source_from(read(generated))
    copies.mkdir()
    proof = {"generated_project_sha256": digest(generated), "source_sha256": source_sha(controller),
             "fixtures": {}}
    for load in LOADS:
        shutil.copytree(original / load, copies / load)
        path = copies / load / "project.json"
        before = read(path)
        previous_source = source_from(before)
        expected = previous_source if role == "base" else DECLARATION + previous_source
        require(controller == expected, f"{role} {load}: product controller differs from the reference body")
        if role == "candidate":
            before["custom_sources"][CONTROLLER] = controller
            write(path, before)
            published = read(path)
            published["custom_sources"][CONTROLLER] = previous_source
            require(published == read(original / load / "project.json"),
                    f"{load}: altered data outside the product controller")
        proof["fixtures"][load] = {"project_sha256": digest(path),
            "input_project_sha256": digest(original / load / "project.json")}
    write(results / "stock-controller.json", proof)


def compare_packages(output, builds, copied):
    proof = {}
    for load in LOADS:
        manifests = {side: builds[side]["cases"][load]["seal"] for side in SIDES}
        before, after = (manifests[side] for side in SIDES)
        require(before["native_features"] == after["native_features"], f"{load}: different native features")
        require(before["files"].keys() == after["files"].keys(), f"{load}: different sealed inventory")
        allowed = {"Player.exe", "project.json", f"scripts/{CONTROLLER}/script.json",
                   f"scripts/{CONTROLLER}/worker.exe"}
        changed = {name for name, sha in before["files"].items() if after["files"][name] != sha}
        require(changed <= allowed and f"scripts/{CONTROLLER}/script.json" in changed,
                f"{load}: unexpected sealed delta {sorted(changed)}")
        for side in SIDES:
            root = output / side / load
            worker = read(root / "scripts" / CONTROLLER / "script.json")
            require(worker["source"] == source_from(read(copied[side] / load / "project.json")),
                    f"{side} {load}: sealed worker does not carry the generated controller")
        base_project, candidate_project = (read(output / side / load / "project.json") for side in SIDES)
        if CONTROLLER in base_project.get("custom_sources", {}):
            require(candidate_project["custom_sources"][CONTROLLER] == DECLARATION + source_from(base_project),
                    f"{load}: sealed project carries a different controller")
            candidate_project["custom_sources"][CONTROLLER] = source_from(base_project)
        require(base_project == candidate_project, f"{load}: sealed project changed outside the controller")
        left, right = (output / side / f"{load}-verify" / "player-frame.png" for side in SIDES)
        pixels = frame_difference(left, right)
        require(pixels["changed_pixels"] == 0, f"{load}: stock Player package check changed pixels")
        require(builds["base"]["cases"][load]["frame_stats"] == builds["candidate"]["cases"][load]["frame_stats"],
                f"{load}: stock Player package check changed frame statistics")
        proof[load] = {"changed_sealed_files": sorted(changed), "pixels": pixels}
    write(output / "package-parity.json", proof)


def replay(output, source, target, features):
    evidence = output / "replay"
    evidence.mkdir()
    env = dict(os.environ, MODULE_ENGINE_RESOURCE_ROOT=str(source), CARGO_TARGET_DIR=str(target),
               MODULE_ENGINE_DXC=str(output / "absent" / "dxc.exe"), TMP=str(source / "t"), TEMP=str(source / "t"))
    run(["cargo", "build", "--offline", "--locked", "--release", "--target", TARGET,
         "-p", "module-engine-player", "--features", ",".join(features), "--example", "stock_controller_replay"],
        source, env, evidence / "build.log", 1800)
    program = evidence / "stock_controller_replay.exe"
    shutil.copy2(target / TARGET / "release/examples/stock_controller_replay.exe", program)
    replay_env = dict(env)
    replay_env.pop("MODULE_ENGINE_RESOURCE_ROOT")
    summaries = {}
    for load in LOADS:
        records = {}
        for side, mode in zip(SIDES, ("full", "declared")):
            package = output / side / load
            destination = evidence / f"{load}-{side}"
            run([program, package, destination, mode], package, replay_env, evidence / f"{load}-{side}.log", 180)
            data = read(destination / "replay.json")
            controller = read(package / "scripts" / CONTROLLER / "script.json")["source"]
            require(data["source_json_sha256"] == json_source_sha(controller),
                    f"{load}/{side}: replay did not activate the sealed controller")
            records[side] = data
        left, right = (records[side] for side in SIDES)
        require(left["ticks"] == right["ticks"] and len(left["ticks"]) == 390,
                f"{load}: sealed controller changed the world, events, or state")
        pixels = {}
        for tick in (59, 390):
            pixels[str(tick)] = frame_difference(*(evidence / f"{load}-{side}" / f"tick-{tick}.png" for side in SIDES))
            require(pixels[str(tick)]["changed_pixels"] == 0, f"{load}: incompatible rendered frame at tick {tick}")
        summaries[load] = {"equal_ticks": len(left["ticks"]),
                          "interact_ticks": [row["tick"] for row in left["ticks"] if row["interact"]],
                          "pixels": pixels}
    write(evidence / "parity.json", {"program_sha256": digest(program), "loads": summaries})
    run(["cargo", "test", "--offline", "--locked", "--release", "--target", TARGET,
         "-p", "module-engine-editor", "--bin", "module-engine-editor", TEST,
         "--", "--exact", "--test-threads=1"],
        source, env, evidence / "team-template.log", 1800)
    require("1 passed; 0 failed" in (evidence / "team-template.log").read_text(encoding="utf-8", errors="replace"),
            "Expected the Team new-project controller regression to run")


def benchmark(output):
    env = dict(os.environ, MODULE_ENGINE_DXC=str(output / "absent" / "dxc.exe"),
               MODULE_ENGINE_GUI_VSYNC="off", MODULE_ENGINE_BENCHMARK_ARM="automatic",
               MODULE_ENGINE_BENCHMARK_FRAMES="360")
    env.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
    records = []
    for profile in (False, True):
        mode = "profile" if profile else "ordinary"
        env["MODULE_ENGINE_BENCHMARK_PROFILING"] = "on" if profile else "off"
        for turn in range(4):
            for load in LOADS if turn % 2 == 0 else LOADS[::-1]:
                for side in SIDES if turn % 2 == 0 else SIDES[::-1]:
                    package = output / side / load
                    folder = output / "runs" / mode / str(turn + 1) / load / side
                    folder.mkdir(parents=True)
                    print(f"{mode} pair {turn + 1} {load} {side}", flush=True)
                    run([package / "Player.exe", "--benchmark-preset", folder,
                         "--state-root", folder / "state"], package, env, folder / "player.log", 150)
                    record = capture(folder / "native-frame-report.json", profile, True)
                    records.append(dict(record, mode=mode, pair=turn + 1, load=load, side=side,
                                        run_path=folder.relative_to(output).as_posix()))
                    write(output / "runs.json", records)
    return records


def summary(records):
    groups = defaultdict(list)
    for r in records:
        groups[(r["load"], r["side"], r["mode"])].append(r)
    result = {}
    for (load, side, mode), rows in groups.items():
        require(len(rows) == 4, f"Missing AB/BA pairs for {load}/{side}/{mode}")
        out = {}
        for metric in ("frame", "game_cpu", "render_cpu", "gpu", "skinning"):
            if metric not in rows[0]:
                continue
            measures = [r[metric] for r in rows]
            item = {key: median([r[key] for r in measures]) for key in ("p50", "p95", "p99")}
            item["max"] = max(r["max"] for r in measures)
            item["samples"] = sum(r["samples"] for r in measures)
            for key in ("p50", "p95", "p99"):
                item[f"{key}_range"] = [min(r[key] for r in measures), max(r[key] for r in measures)]
            item["p50_relative_spread"] = (item["p50_range"][1] - item["p50_range"][0]) / item["p50"]
            out[metric] = item
        out["tempo_range"] = [min(r["tempo"] for r in rows), max(r["tempo"] for r in rows)]
        for key in ("new_frames_per_second", "new_frames_per_simulation_tick"):
            out[key] = [min(r[key] for r in rows), max(r[key] for r in rows)]
        n = out["frame"]["samples"]
        out["budgets"] = {key: {"over": sum(r["over"][key] for r in rows), "n": n,
                                "fraction": sum(r["over"][key] for r in rows) / n}
                          for key in ("144", "60")}
        result.setdefault(load, {}).setdefault(side, {})[mode] = out
    return result


def main():
    output, queue = (Path(arg).resolve() for arg in sys.argv[1:3])
    head = git("rev-parse", "HEAD")
    requested_base = sys.argv[3]
    base = git("merge-base", head, "refs/remotes/origin/main") if requested_base == "origin/main" else requested_base
    require(base != head and git("merge-base", base, head) == base,
            "Benchmark base must be a strict ancestor of the candidate")
    work = Path(mkdtemp(prefix="mf72i-", dir=os.environ["MODULE_ENGINE_QUEUE_WORK"]))
    src, target, copied, archives = {}, {}, {}, {}
    (output / "source-archives").mkdir()
    for side, short, commit in zip(SIDES, ("a", "b"), (base, head)):
        src[side], target[side], copied[side] = work / short, work / f"{short}-t", output / f"input-{side}"
        archive = work / f"{short}.zip"
        git("archive", "--format=zip", f"--output={archive}", commit)
        preserved = output / "source-archives" / f"{side}.zip"
        shutil.copy2(archive, preserved)
        require(digest(preserved) == digest(archive), f"{side}: preserved archive differs")
        archives[side] = {"sha256": digest(preserved), "path": str(preserved),
                          "archive_tree": git("rev-parse", f"{commit}^{{tree}}")}
        with zipfile.ZipFile(archive) as zipped:
            zipped.extractall(src[side])
    original = output / "reference"
    identity = fixtures(queue / "results/504/artifacts", original)
    write(output / "provenance.json", {"base": base, "head": head, "archives": archives,
                                     "target": TARGET, "reference": identity, "work": str(work)})
    built = {}
    for side in SIDES:
        built[side] = build_side(
            src[side], target[side], copied[side], output / side, Path(os.environ["MODULE_ENGINE_DXC"]),
            partial(prepare_fixtures, side, src[side], original, copied[side], output / side))
        write(output / "builds.json", built)
    compare_packages(output, built, copied)
    replay(output, src["candidate"], target["candidate"], built["candidate"]["cases"]["sync"]["seal"]["native_features"])
    write(output / "comparison.json", summary(benchmark(output)))


if __name__ == "__main__":
    main()

from pathlib import Path
import hashlib
import json
import os
import re
import shutil
import statistics
import subprocess
import sys

ROOT = Path.cwd()
TARGET = "x86_64-pc-windows-msvc"
SOURCES = (
    "crates/editor/src/main.rs",
    "crates/editor/src/editor_benchmark.rs",
    "crates/editor/src/game_ui.rs",
)
TEMPLATE = "two-arenas"
PROJECT = "project.json"
BINDING = f"{PROJECT}.module-engine-project.json"


def git(root, *args):
    return subprocess.check_output(["git", "-C", str(root), *args])


def sha(path):
    with path.open("rb") as source:
        digest = hashlib.sha256()
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
        return digest.hexdigest()


def dump(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def run(root, args, env=None, timeout=None):
    print(f"{root}: {subprocess.list2cmdline(args)}", flush=True)
    subprocess.run(args, cwd=root, env=env, timeout=timeout, check=True)


def overlay_benchmark(base, baseline):
    patch = git(ROOT, "diff", baseline, "HEAD", "--", *SOURCES[:2])
    if patch.count(b"diff --git ") != 2:
        raise RuntimeError("Expected the benchmark dispatch and harness source patches")
    # Only the verification readout belongs on the comparison side. Keep the
    # baseline's ordinary Inspector code at the recorded main revision.
    game_ui = git(ROOT, "diff", baseline, "HEAD", "--", SOURCES[2])
    header, *hunks = re.split(rb"(?m)(?=^@@ )", game_ui)
    readout, = [hunk for hunk in hunks if b"pub fn inspector_raw_text(" in hunk]
    lines = readout.splitlines()[1:]
    if any(line.startswith(b"-") for line in lines) or sum(line.startswith(b"+") for line in lines) != 5:
        raise RuntimeError("Unexpected production changes in the benchmark readout patch")
    patch += header + readout
    subprocess.run(["git", "-C", str(base), "apply", "--check", "-"], input=patch, check=True)
    subprocess.run(["git", "-C", str(base), "apply", "-"], input=patch, check=True)
    # Preserve the real Full check on the comparison worktree.
    seal = base / ".module-engine-package.json"
    manifest = json.loads(seal.read_bytes())
    for name in SOURCES:
        manifest["files"][name] = sha(base / name)
    dump(seal, manifest)
    return hashlib.sha256(patch).hexdigest()


def build(root, dest, env):
    target = root / "target"
    run(root, ["cargo", "build", "--offline", "--locked", "--release",
               "--target", TARGET, "-p", "module-engine-editor", "--features", "verification"],
        {**env, "CARGO_TARGET_DIR": str(target)})
    exe = target / TARGET / "release/module-engine-editor.exe"
    shutil.copyfile(exe, dest)
    if sha(exe) != sha(dest):
        raise RuntimeError("Retained Editor executable differs from the build")


def stats(values):
    if not values:
        return None
    values = sorted(values)
    return dict(n=len(values), median=statistics.median(values),
                p95=values[(95 * len(values) + 99) // 100 - 1],
                minimum=values[0], maximum=values[-1],
                out_144_pct=100 * sum(x > 1000 / 144 for x in values) / len(values),
                out_60_pct=100 * sum(x > 1000 / 60 for x in values) / len(values))


def profile(data):
    metrics = ("editor_ms", "prepare_cpu_ms", "paint_cpu_ms", "present_cpu_ms", "frame_interval_ms")
    result = {}
    for mode, edited, expected_count in (("idle", False, 540), ("after_edit", True, 60)):
        rows = [row for row in data["samples"] if row["edited"] == edited]
        if len(rows) != expected_count:
            raise RuntimeError(f"{mode} has {len(rows)} samples, expected {expected_count}")
        result[mode] = {
            name: stats([row[name] for row in rows if row[name] is not None])
            for name in metrics
        }
    return result


def main(base_ref, artifacts):
    artifacts.mkdir(parents=True, exist_ok=False)
    parent = ROOT / ".work"
    parent.mkdir(exist_ok=True)
    base = parent / "mf67-base"
    head = git(ROOT, "rev-parse", "HEAD").decode().strip()
    baseline = git(ROOT, "rev-parse", "--verify", base_ref).decode().strip()
    if git(ROOT, "merge-base", baseline, head).decode().strip() != baseline:
        raise RuntimeError("Expected the actual main base in the candidate ancestry")
    run(ROOT, ["git", "worktree", "add", "--detach", str(base), baseline])
    patch_sha = overlay_benchmark(base, baseline)
    env = os.environ.copy()
    for key in ("EFRAME_SCREENSHOT_TO", "MODULE_ENGINE_UI_SCREENSHOT_TO", "MODULE_ENGINE_RESOURCE_ROOT"):
        env.pop(key, None)
    env.update(MODULE_ENGINE_GUI_VSYNC="off", MODULE_ENGINE_GUI_BACKEND="ash")
    cases = {"baseline": base, "candidate": ROOT}
    executables = {}
    for label, root in cases.items():
        exe = artifacts / f"{label}-Editor.exe"
        build(root, exe, env)
        executables[label] = exe
    seed = parent / "mf67-seed"
    seed.mkdir()
    run(base, [str(executables["baseline"]), "--new", TEMPLATE, str(seed / PROJECT)], env)
    # One generated project preserves exact scene asset IDs in both runs. The
    # original CLI binding is local to the seed. This disposable copy opens as
    # an unbound project using each executable's verified Full working directory.
    fixture_root = artifacts / "fixture"
    shutil.copytree(seed, fixture_root, ignore=shutil.ignore_patterns(BINDING))
    project = fixture_root / PROJECT
    fixture_hashes = {p.relative_to(fixture_root).as_posix(): sha(p)
                      for p in sorted(fixture_root.rglob("*")) if p.is_file()}
    result = dict(baseline=baseline, candidate=head, harness_patch_sha256=patch_sha,
                  template=TEMPLATE, project=str(project.relative_to(artifacts)),
                  project_sha256=fixture_hashes[PROJECT], fixture_sha256=fixture_hashes,
                  target=TARGET, profile="release",
                  features=["full", "verification"], order=[], trials={},
                  binaries={label: sha(exe) for label, exe in executables.items()},
                  scopes={
                      "editor_ms": "Editor native UI draw, excluding the harness edit and assertion.",
                      "prepare_cpu_ms": "Root input through tessellation, including harness work on edit frames.",
                      "paint_cpu_ms": "Root paint CPU wall time through presentation.",
                      "present_cpu_ms": "Synchronous present CPU wall time where available.",
                      "frame_interval_ms": "Successive root window presentations recorded by Vulkan shell, excluding physical scanout.",
                  })
    reference = None
    for trial, order in enumerate((("baseline", "candidate"), ("candidate", "baseline"),
                                    ("baseline", "candidate")), 1):
        pair = {}
        for label in order:
            name = f"{trial}-{label}"
            personal = parent / f"mf67-{name}-user"
            personal.mkdir()
            output = artifacts / f"{name}.json"
            root = cases[label]
            run(root, [str(executables[label]), "--editor-authoring-benchmark",
                       str(project), str(output)],
                {**env, "MODULE_ENGINE_DIAGNOSTIC_USER_ROOT": str(personal)}, timeout=180)
            data = json.loads(output.read_bytes())
            identity = (data["adapter"], data["objects"], data["selected"], data["mode"])
            if reference is None:
                reference = identity
            if identity != reference or data["mode"] != "Immediate" or data["edit_count"] != 60:
                raise RuntimeError(f"Mismatched presentation, adapter, fixture or edit count in {name}")
            if not data["project_file_unchanged"]:
                raise RuntimeError(f"Source file changed in {name}")
            pair[label] = dict(report=output.name, performance=data["performance"],
                               timings=profile(data), gpu_ms=data["gpu_ms"],
                               gpu_unavailable_reason=data["gpu_unavailable_reason"])
        result["order"].append(list(order))
        result["trials"][trial] = pair
        if any(pair["candidate"]["performance"][key] > count
               for key, count in pair["baseline"]["performance"].items()):
            raise RuntimeError(f"Editor performance counters grew in trial {trial}")
    after = {p.relative_to(fixture_root).as_posix(): sha(p)
             for p in sorted(fixture_root.rglob("*")) if p.is_file()}
    if after != fixture_hashes:
        raise RuntimeError("A benchmark run changed the paired project input")
    result["adapter"], result["objects"], result["selected"], result["mode"] = reference
    dump(artifacts / "comparison.json", result)


if __name__ == "__main__":
    main(sys.argv[1], Path(sys.argv[2]).resolve())

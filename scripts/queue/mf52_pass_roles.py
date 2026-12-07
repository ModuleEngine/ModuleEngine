"""Run Vulkan pass-role checks and compare both revisions' offscreen frames."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

from mf59_vulkan_ab import BUILD, ROOT, TARGET, checked, read, require, sha, write


EXAMPLES = {"gpu_selfcheck": 6, "image_quality_check": 231}
PACKAGE = ["-p", "module-engine-vulkan"]


def render_revision(source, target, out):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), MODULE_ENGINE_RESOURCE_ROOT=str(source))
    checked(*BUILD, *PACKAGE, *(arg for name in EXAMPLES for arg in ("--example", name)),
            cwd=source, env=env)
    binaries = out / "bin"
    binaries.mkdir(parents=True)
    results = {}
    for name, expected_count in EXAMPLES.items():
        executable = target / TARGET / "release/examples" / f"{name}.exe"
        saved = binaries / executable.name
        shutil.copy2(executable, saved)
        digest = sha(saved)
        require(digest == sha(executable), f"Retained executable differs: {saved}")
        images = out / name
        checked(saved, images, cwd=source, env=env)
        adapter = read(images / "report.json")["adapter"]
        frames = {path.relative_to(images).as_posix(): sha(path) for path in images.rglob("*.png")}
        require(len(frames) == expected_count, f"Unexpected frame count for {name}: {len(frames)}")
        results[name] = {"exe_sha256": digest, "adapter": adapter, "frames": frames}
    return results


def checked_renderer_tests(target):
    command = ["cargo", "test", *BUILD[2:], *PACKAGE, "--lib", "--", "--test-threads=1", "--nocapture"]
    print(json.dumps(command), flush=True)
    env = dict(os.environ, MODULE_ENGINE_RESOURCE_ROOT=str(ROOT), CARGO_TARGET_DIR=str(target))
    result = subprocess.run(command, cwd=ROOT, env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, check=False)
    sys.stdout.buffer.write(result.stdout)
    sys.stdout.buffer.flush()
    result.check_returncode()
    require(b"MODULEENGINE_TEST_SKIP\t" not in result.stdout, "Native renderer tests skipped a capability")


def main():
    base, artifacts = sys.argv[1:]
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    actual_base = subprocess.check_output(["git", "rev-parse", f"{base}^{{commit}}"], text=True).strip()
    require(base == actual_base, "Supply the exact baseline SHA")
    checked("git", "merge-base", "--is-ancestor", base, head)

    out = Path(artifacts).resolve()
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    target.mkdir(exist_ok=True)
    baseline = target / "baseline-source"
    baseline.mkdir()
    archive = target / "baseline.tar"
    checked("git", "archive", "--format=tar", f"--output={archive}", base)
    with tarfile.open(archive) as source:
        source.extractall(baseline, filter="data")

    checked_renderer_tests(target)
    reference = render_revision(baseline, baseline / "target", out / "baseline")
    candidate = render_revision(ROOT, target, out / "candidate")
    changed = []
    for name in EXAMPLES:
        require(reference[name]["adapter"] == candidate[name]["adapter"], f"Adapter changed for {name}")
        expected, actual = reference[name]["frames"], candidate[name]["frames"]
        require(expected.keys() == actual.keys(), f"Frame inventory changed for {name}")
        for path in sorted(expected):
            first = out / "baseline" / name / path
            second = out / "candidate" / name / path
            if expected[path] != actual[path] or first.read_bytes() != second.read_bytes():
                changed.append(f"{name}/{path}")
    write(out / "comparison.json", {
        "baseline": base, "candidate": head, "reference": reference, "result": candidate,
        "scope": "Offscreen Vulkan renders with CPU readback, no present or frame limiter",
        "frames_compared": sum(EXAMPLES.values()), "different_frames": changed, "passed": not changed,
    })
    require(not changed, f"Pixel evidence differs for {len(changed)} frames. See comparison.json")


if __name__ == "__main__":
    main()

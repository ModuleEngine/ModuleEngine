"""Measure submission and geometry controls on the pinned MF-5.1 S4 scene.

Only the private archive under work is patched. The queue retains the compiler
output, one exact probe executable, its digest and the chronological samples.
"""
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tarfile
import time

BASE = "649d66a83fb0bfc65eb2596d656316cc3fd67999"
TARGET = "x86_64-pc-windows-msvc"
ROOT = Path.cwd()
OUT, FIXTURE, SAVED = [Path(arg).resolve() for arg in sys.argv[1:]]
SRC = ROOT / "work/s4-cost-source"
EXE = OUT / "ModuleEngine.exe"
FLAGS = {"resident": "S4_RETAINED", "local": "S4_LOCAL", "reuse": "S4_REUSE",
         "scissor": "S4_SCISSOR", "zero": "S4_ZERO", "two": "S4_TWO",
         "pack": "S4_PACK", "stage": "S4_STAGE", "preload": "S4_PRELOAD"}
ENV = {k: v for k, v in os.environ.items()
       if not k.startswith("S4_") and k != "EFRAME_SCREENSHOT_TO"}
ENV.update(MODULE_ENGINE_RESOURCE_ROOT=str(SRC), MODULE_ENGINE_GUI_VSYNC="off")

def sha(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()

def write(file, data):
    file.write_text(json.dumps(data, indent=2), encoding="utf8")

def checked(*args, **kwargs):
    print([str(a) for a in args], flush=True)
    subprocess.run(args, check=True, **kwargs)

def execute(label, flags=(), profil=True, binary=EXE, capture=False):
    env = dict(ENV, MODULE_ENGINE_BENCHMARK_PROFILING="on" if profil else "off")
    env.update({FLAGS[k]: "1" for k in flags})
    if capture:
        env.update(EFRAME_SCREENSHOT_TO=str(OUT / (label + ".png")), S4_FINAL_CAPTURE="1")
    print("Start", label, flush=True)
    before = time.time()
    with (OUT / (label + ".log")).open("wb") as log:
        checked(binary, "--bench-scene", "S4", OUT / label, cwd=SRC, env=env,
                stdout=log, stderr=subprocess.STDOUT)
    report = json.loads((OUT / label / "scene.json").read_text(encoding="utf8"))
    samples = report["samples"]
    assert report["status"] == "complete" and len(samples) == 240 and report["warmup_completed"] == 30
    assert report["cpu_pixel_readback_bytes"] == 0 and report["gpu_completed_frames"] == 270
    assert report["gui_vsync"] is False and report["frame_profiling"] == profil
    assert report["adapter"] == "NVIDIA GeForce RTX 4080 SUPER" and report["effective_present_mode"] == "Immediate"
    assert report["render_pixels"] == report["window_pixels_at_close"] == [1920, 1080]
    assert report["producer_frame_slots"] == 2 and report["monitor"]["pixels"]
    assert report["producer_max_pending"] == (2 if "two" in flags else 1)
    if binary == EXE:
        assert report["retained_input"] == ("resident" in flags)
        assert report["requested_window"] == report["producer_max_pending"]
    assert report["loaded_draw_items"] == 105 and report["loaded_triangles"] == 262961
    for sample in samples:
        work = sample["work"]
        for value in [sample["frame_interval_ms"], sample["cpu_submit_ms"],
                      *[v for k, v in work.items() if k.endswith("_ms")]]:
            assert math.isfinite(value) and value >= 0, (label, value)
        assert work["punctual_lights"] == 0 and work["resident_scene"] == ("resident" in flags)
        assert work["vertex_write_bytes"] == (0 if "resident" in flags else 69421704)
        if profil:
            gpu = sample["timings"]["gpu"]
            assert gpu["status"] == "available" and math.isfinite(gpu["graph_ms"]) and gpu["graph_ms"] > 0
            expected = ["geometry", "ao", "tonemap", "aa", "encode"]
            if "stage" in flags and "preload" not in flags:
                expected.append("s4-transfer")
            assert [p["id"] for p in gpu["passes"]] == expected
            assert all(not p["bypassed"] and math.isfinite(p["ms"]) and p["ms"] >= 0 for p in gpu["passes"])
        else:
            assert sample["timings"] is None
        if binary == EXE:
            assert work["s4_fallback"] == ("none" if "resident" in flags else "snapshot input")
            assert work["s4_device_copy_bytes"] == (69421704 if "stage" in flags and "preload" not in flags else 0)
    if "stage" in flags:
        assert report["first_completed_frame_work"]["s4_device_copy_bytes"] == 69421704
    signature = {k: report[k] for k in
        ("camera","fixture","render_pixels","window_pixels_at_close","adapter","gui_graphics",
         "effective_present_mode","monitor","requested_culling")}
    if runs:
        assert signature == runs[0]["signature"], label
    runs.append(dict(label=label, flags=flags, profiling=profil, capture=capture,
                     started=before, finished=time.time(), signature=signature,
                     frame_median=statistics.median(s["frame_interval_ms"] for s in samples)))
    write(OUT / "runs.json", runs)

SRC.mkdir(parents=True)
archive = SRC.parent / "s4-merge.tar"
checked("git", "archive", "--format=tar", f"--output={archive}", BASE)
with tarfile.open(archive) as source:
    source.extractall(SRC, filter="data")
patch = ROOT / "scripts/queue/s4_cost.patch"
checked("git", "apply", "--directory=work/s4-cost-source", str(patch), cwd=ROOT)
packing_patch = ROOT / "scripts/queue/s4_packing.patch"
checked("git", "apply", "--directory=work/s4-cost-source", str(packing_patch), cwd=ROOT)
cache = SRC / ".tools/bench-assets/sponza"
cache.mkdir(parents=True)
manifest = SRC / "examples/bench/sponza/manifest.json"
for row in json.loads(manifest.read_text(encoding="utf8"))["files"]:
    name = row["path"]
    assert Path(name).name == name and sha(FIXTURE / name) == row["sha256"]
    shutil.copyfile(FIXTURE / name, cache / name)
checked("cargo", "build", "--offline", "--locked", "--release", "--target", TARGET,
        "-p", "module-engine-editor", "--features", "bench", cwd=SRC, env=ENV)
built = Path(ENV["CARGO_TARGET_DIR"]) / TARGET / "release/module-engine-editor.exe"
shutil.copy2(built, EXE)
assert sha(EXE) == sha(built)
assert sha(SAVED) == "48cebcd4106c0c142e311f43856515ec279c33800ec9cf6a8e89b32cb05c2a5c"
write(OUT / "identity.json", dict(base=BASE, built=str(built), probe_sha256=sha(EXE),
      archive_sha256=sha(archive), patch_sha256=sha(patch), packing_patch_sha256=sha(packing_patch), stock_exe=str(SAVED),
      stock_sha256=sha(SAVED), fixture_manifest_sha256=sha(manifest)))
runs = []
telemetry = shutil.which("nvidia-smi")
with (OUT / "gpu.csv").open("wb") as gpu, (OUT / "pcie.txt").open("wb") as pcie:
    watcher = subprocess.Popen([telemetry, "--query-gpu=timestamp,name,pstate,clocks.gr,clocks.mem,utilization.gpu,power.draw",
                                "--format=csv,noheader,nounits", "-lms", "500"], stdout=gpu, stderr=gpu) if telemetry else None
    bus = None
    try:
        # dmon may return unsupported values under WDDM. Keep the raw driver
        # response; when available, rates are device-wide and sampled at 1 Hz.
        bus = subprocess.Popen([telemetry, "dmon", "-s", "t", "-d", "1", "-o", "DT"],
                               stdout=pcie, stderr=pcie) if telemetry else None
        execute("stock-331-open", binary=SAVED)
        # First pair warms both graph variants; the subsequent two pairs reverse order.
        execute("expanded-warm")
        execute("resident-warm", ["resident"])
        execute("expanded-A1", capture=True)
        execute("resident-B1", ["resident"], capture=True)
        execute("resident-B2", ["resident"])
        execute("expanded-A2")
        execute("expanded-unprofiled", profil=False)
        execute("expanded-two", ["two"])
        execute("resident-unprofiled", ["resident"], profil=False)
        execute("resident-two", ["resident","two"])
        execute("reuse", ["reuse"], capture=True)
        execute("scissor", ["scissor"])
        execute("zero", ["zero"])
        # Job 334 could not allocate the full Expanded stream directly in a
        # CPU-mappable local heap. Copy to ordinary device memory instead.
        execute("stage", ["stage"], capture=True)
        execute("preload", ["stage","preload"], capture=True)
        execute("scissor-stage", ["stage","scissor"])
        execute("expanded-A3", capture=True)
        execute("packed-P1", ["pack"], capture=True)
        execute("packed-P2", ["pack"])
        execute("expanded-A4")
        execute("packed-reuse", ["pack","reuse"], capture=True)
        execute("stock-331-close", binary=SAVED)
        # The same native PNG writer and static final frame make a file match
        # sufficient for bit-exact pixels. Retained is assessed separately.
        for name in ["reuse", "stage", "preload", "expanded-A3", "packed-P1", "packed-reuse"]:
            assert sha(OUT / (name + ".png")) == sha(OUT / "expanded-A1.png"), name
    finally:
        if bus and bus.poll() is None:
            bus.terminate()
            bus.wait(timeout=10)
        if watcher:
            watcher.terminate()
            watcher.wait(timeout=10)


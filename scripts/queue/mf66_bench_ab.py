
"""MF-6.6 paired Release comparison and offscreen renderer controls."""
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path.cwd()
sys.path.insert(0, str(ROOT / "scripts"))
from bench import SCENES, entry, run_compare, write_json
from mf_arpg_frame_s2 import mute_test_binary

BASELINE = "562181afecc471d63f506096976244e2987d9ac8"
CONTROLS = {
    "R52-lighting": "lighting-report.json",
    "R53-shadows": "shadows-report.json",
    "R55-temporal": "temporal-report.json",
}


def seed_sponza(source):
    manifest = json.loads((ROOT / "examples/bench/sponza/manifest.json").read_bytes())
    if source.name != manifest["commit"]:
        raise ValueError(f"Wrong Sponza fixture directory {source}")
    cache = ROOT / ".tools/bench-assets/sponza"
    cache.mkdir(parents=True, exist_ok=True)
    for item in manifest["files"]:
        name = item["path"]
        if Path(name).name != name or name.startswith("."):
            raise ValueError(f"Unsafe fixture path: {name}")
        if entry(source, name)["sha256"] != item["sha256"]:
            raise ValueError(f"Sponza fixture SHA-256 differs: {name}")
        shutil.copy2(source / name, cache / name)


def run_controls(series, sides):
    evidence = series / "controls"
    evidence.mkdir()
    results = []
    for scene, name in CONTROLS.items():
        rows = []
        for side, data in sides.items():
            root = data["root"]
            folder = evidence / f"{scene}-{side}"
            with (evidence / f"{scene}-{side}.log").open("wb") as log:
                result = subprocess.run(
                    [str(data["exe"]), "--bench-scene", scene, str(folder)],
                    cwd=root, env=data["env"], stdout=log, stderr=subprocess.STDOUT,
                    timeout=600, check=False,
                )
            report = json.loads((folder / name).read_bytes()) if (folder / name).is_file() else {}
            rows.append({
                "side": side, "exit_code": result.returncode, "adapter": report.get("adapter"),
                "reference_adapter": report.get("reference_adapter"),
                "report": str((folder / name).relative_to(series)),
                "fixture": report.get("fixture"), "resolution": report.get("resolution"),
            })
        base, candidate = rows
        matched = (all(row["exit_code"] == 0 for row in rows)
                   and all(base[key] is not None and base[key] == candidate[key]
                           for key in ("adapter", "fixture", "resolution"))
                   and bool(candidate["reference_adapter"]
                            and candidate["reference_adapter"] in candidate["adapter"]))
        images = []
        if matched:
            folders = [(series / row["report"]).parent for row in rows]
            for folder in folders:
                images.append({file.relative_to(folder).as_posix(): entry(folder, file.relative_to(folder).as_posix())["sha256"]
                               for file in folder.rglob("*.png")})
            matched = bool(images[0]) and images[0] == images[1]
        results.append({"scenario": scene, "passed": matched, "sides": rows, "png_sha256": images})
        print(f"{scene}: {'passed' if matched else 'failed'}", flush=True)
    write_json(evidence / "comparison.json", {"controls": results})
    return 0 if all(result["passed"] for result in results) else 1


if __name__ == "__main__":
    fixture, series = (Path(argument).resolve() for argument in sys.argv[1:])
    seed_sponza(fixture)
    series.mkdir()
    raise SystemExit(run_compare(
        series, BASELINE, "HEAD", 5, list(SCENES), False, True,
        prepare_build=mute_test_binary, after_compare=run_controls,
    ))

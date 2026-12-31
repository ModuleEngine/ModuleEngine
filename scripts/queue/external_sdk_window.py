"""Open relocated, previously sealed applications via their native window path."""
import os
from pathlib import Path
import shutil
import subprocess
import sys

from PIL import Image
from mf72_player_ab import digest, git, read, require, write

EXE = "sample-counter-game.exe"
FILES = {EXE, "content/application.json", "content/player.json", "content/project.json",
         "content/README.txt", "content/LICENSE-MIT", "content/LICENSE-APACHE",
         "content/THIRD-PARTY-LICENSES.txt"}
VARIANTS = ("A", "B", "A-data")


def inventory(folder):
    require(folder.resolve(strict=True) == folder and folder.is_dir(), "Unexpected product root")
    result = {}
    for file in folder.rglob("*"):
        require(not file.is_symlink() and file.resolve(strict=True) == file, "Linked file in product")
        if file.is_file():
            result[file.relative_to(folder).as_posix()] = digest(file)
    require(set(result) == FILES, "Unexpected files in portable game")
    return result


def delivery(results, number):
    head, source = git("rev-parse", "HEAD"), os.environ["MODULE_ENGINE_QUEUE_SOURCE"]
    for prev in sorted((p for p in results.iterdir() if p.name.isdecimal() and int(p.name) < number),
                       key=lambda p: int(p.name), reverse=True):
        folder = prev / "artifacts/external-sdk"
        if not (folder / "summary.json").is_file() or not (prev / "report.json").is_file():
            continue
        report = read(prev / "report.json")
        if (report["check"], report["commit"], report["status"]) != ("external-sdk-contracts", head, "passed"):
            continue
        request, proof = read(prev / "request.json"), read(folder / "summary.json")
        require(report["id"] == request["id"] == int(prev.name)
                and request["token"] == report["token"]
                and request["author"] == report["author"] == "sdk"
                and request["commit"] == head
                and request["check"] == report["check"]
                and source == report["source_digest_before"] == report["source_digest_after"]
                and proof["passed"] is True, "Incomplete external SDK evidence")
        hashes = proof["delivery_files"]
        require(hashes == read(folder / "inventories.json"), "Changed product inventories")
        for label in VARIANTS:
            require(inventory(folder / label) == hashes[label], "Changed product " + label)
        require(hashes["A"][EXE] == hashes["A-data"][EXE], "Data change rebuilt the executable")
        return folder, hashes
    raise ValueError("Run external-sdk-contracts first on this exact revision")


def capture(src, dest, out, expected):
    dest.mkdir()
    game = dest / "game"
    shutil.copytree(src, game)
    require(inventory(game) == expected, "Relocation changed a product")
    env = {k: v for k, v in os.environ.items()
           if not k.upper().startswith(("MODULE_ENGINE_", "EFRAME_", "EGUI_", "CARGO_", "RUST"))}
    for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP"):
        path = dest / key
        path.mkdir()
        env[key] = str(path)
    env["TMP"] = env["TMPDIR"] = env["TEMP"]
    # On Windows a plain copy loses os.environ's case-insensitive lookup.
    env["PATH"] = str(Path(os.environ["SystemRoot"]) / "System32")
    png = out / (src.name + ".png")
    require(not png.exists(), "Capture already exists")
    env["EFRAME_SCREENSHOT_TO"] = str(png)
    cwd = dest / "blank"
    cwd.mkdir()
    with (out / (src.name + ".log")).open("xb") as log:
        child = subprocess.run([game / EXE, "--window"], cwd=cwd, env=env, stdout=log,
                               stderr=subprocess.STDOUT, timeout=60)
    require(child.returncode == 0 and png.is_file(), "Native game window failed: " + src.name)
    require(inventory(game) == expected, "Launch changed installed content")
    with Image.open(png) as image:
        frame = image.convert("RGB")
    require(frame.width >= 800 and frame.height >= 450 and
            any(lo != hi for lo, hi in frame.getextrema()), "Empty or partial game capture")
    return frame, {"exit": child.returncode, "size": frame.size, "png": digest(png), "files": expected}


def changed_object_pixels(a, edited):
    """The same lit object changes only its red component, away from the HUD."""
    require(a.size == edited.size, "Mismatched capture dimensions")
    width, height = a.size
    before, after = a.load(), edited.load()
    count = 0
    for y in range(height // 3, 3 * height // 4):
        for x in range(width // 3, 2 * width // 3):
            r, g, b = before[x, y]
            red, green, blue = after[x, y]
            if r > g > b and green > blue > red and (g, b) == (green, blue):
                count += 1
    require(count * 100 >= width * height, "Missing authored color change on the central object")
    return count


def main(output):
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"])
    queue = Path("E:/ModuleEngine-queue")
    require(work.name.isdecimal() and work == queue / "work" / work.name and work.resolve(strict=True) == work,
            "Invalid job scratch directory")
    out = queue / "results" / work.name / "artifacts/external-sdk-window"
    require(output.absolute() == out and output.resolve() == out, "Invalid job output")
    out.mkdir(parents=True, exist_ok=True)
    src, hashes = delivery(queue / "results", int(work.name))
    frames, reports = {}, {}
    for label in VARIANTS:
        frames[label], reports[label] = capture(src / label, work / label, out, hashes[label])
    changed = changed_object_pixels(frames["A"], frames["A-data"])
    write(out / "summary.json", {"package_job": int(src.parents[1].name), "captures": reports,
          "changed_object_pixels": changed,
          "source": os.environ["MODULE_ENGINE_QUEUE_SOURCE"], "os_display_measured": False,
          "manual_check": "Inspect both authored colors on the object. UI differences alone do not qualify."})


if __name__ == "__main__":
    main(Path(sys.argv[1]))

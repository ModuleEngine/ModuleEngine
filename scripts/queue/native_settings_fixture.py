"""Build a data-only native settings fixture inside a disposable Full export."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

from v053_player import native_controller, no_audio_node


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write(path, data):
    with path.open("x", encoding="utf-8", newline="\n") as stream:
        json.dump(data, stream, ensure_ascii=False, indent=2)
        stream.write("\n")


def configure(template):
    document, _ = no_audio_node(template)
    native_controller(document)
    document["game"]["player_preferences"] = {"namespace": "org.moduleengine.samples.native-display"}
    for name, setting in sorted(document["engine"]["exposure"]["variants"].items()):
        selected = document["project"]["variants"].get(name, setting["default"])
        options = [{"id": key} for key in sorted(setting["options"])]
        if len(options) > 1 and selected in setting["options"]:
            return document, {"setting": name, "authored_selection": selected, "options": options}
    raise ValueError("Native settings need an actual renderer choice with an alternative")


def prepare(backend, seed):
    backend = backend.resolve(strict=True)
    if seed.exists():
        raise ValueError("Native settings fixture must be new")
    seed.mkdir()
    # Use the same assets as the real template and keep the binding in its own Full.
    path = backend / "native-template.json"
    if path.exists():
        raise ValueError("Refusing to replace a template")
    subprocess.run([backend / "ModuleEngine.exe", "--new", "two-arenas", path], cwd=backend, check=True)
    document, choice = configure(read(path))
    inputs = {"native-settings.json": None}
    write(seed / "native-settings.json", document)
    for entry in document["game"]["scene_assets"].values():
        name = entry["path"]
        source = (backend / name).resolve(strict=True)
        if not source.is_relative_to(backend) or source.suffix != ".json" or name in inputs:
            raise ValueError(f"Unexpected native scene input {name}")
        target = (seed / name).resolve()
        if not target.is_relative_to(seed.resolve()) or target.exists():
            raise ValueError(f"Unsafe native scene output {name}")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
        inputs[name] = None
    if len(inputs) < 2:
        raise ValueError("Expected an external native scene")
    write(seed / "sample-report.json", dict(choice, inputs={n: digest(seed / n) for n in inputs}))


def install(backend, seed):
    backend = backend.resolve(strict=True)
    for name, expected in read(seed / "sample-report.json")["inputs"].items():
        source = (seed / name).resolve(strict=True)
        target = (backend / name).resolve()
        if (not source.is_relative_to(seed.resolve()) or not target.is_relative_to(backend)
                or target.suffix != ".json" or digest(source) != expected):
            raise ValueError(f"Invalid fixture input {name}")
        if not target.exists():
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
        if digest(target) != expected:
            raise ValueError(f"Refusing to overwrite input {name}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("seed", type=Path)
    parser.add_argument("--prepare", action="store_true")
    args = parser.parse_args()
    if args.prepare:
        prepare(args.backend, args.seed)
    install(args.backend, args.seed)

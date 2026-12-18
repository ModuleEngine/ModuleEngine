"""Reuse the exact Editor only for identical non-timing queue checks."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess

TRIPLE = "x86_64-pc-windows-msvc"
BUILD = ["cargo", "build", "--offline", "--locked", "--release", "--target", TRIPLE,
         "-p", "module-engine-editor"]
ROUTES = {"docs-migration": "migration", "player-help-after": "player-help"}


def sha(path):
    with path.open("rb") as stream:
        value = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(block)
        return value.hexdigest()


def read(path):
    return json.loads(path.read_bytes())


def build_settings(env):
    # Hash the complete process environment except for queue metadata and
    # relocated private scratch. Never publish environment values.
    transient = {"CARGO_TARGET_DIR", "TEMP", "TMP", "TMPDIR", "MODULE_ENGINE_QUEUE_WORK",
                 "MODULE_ENGINE_RESOURCE_ROOT", "MODULE_ENGINE_QUEUE_SOURCE", "PWD", "OLDPWD"}
    values = {k: v for k, v in env.items() if k.upper() not in transient
              and not k.upper().startswith("PUEUE_")}
    return hashlib.sha256(json.dumps(values, sort_keys=True).encode()).hexdigest()


def identity(root, env):
    configs = {}
    for directory in (root, *root.parents):
        for name in ("config", "config.toml"):
            path = directory / ".cargo" / name
            if path.exists():
                configs[str(path)] = sha(path)
    for name in ("config", "config.toml"):
        path = Path(env.get("CARGO_HOME", Path.home() / ".cargo")) / name
        if path.exists():
            configs[str(path)] = sha(path)
    dxc = env.get("MODULE_ENGINE_DXC") or shutil.which("dxc")
    return {"source": env.get("MODULE_ENGINE_QUEUE_SOURCE"),
            "commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
            "build": BUILD, "lock": sha(root / "Cargo.lock"), "configs": configs,
            "dxc": sha(Path(dxc)) if dxc else None,
            "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
            "cargo": subprocess.check_output(["cargo", "-vV"], text=True),
            "settings_sha256": build_settings(env)}


def previous(results, job, key):
    if not key["source"]:
        return
    for number in range(job - 1, max(job - 101, 0), -1):
        folder = results / str(number)
        try:
            request = read(folder / "request.json")
            if request["commit"] != key["commit"] or request["check"] not in ROUTES:
                continue
            report = read(folder / "report.json")
            if (report["status"] != "passed" or not report["finished_at"]
                    or report["id"] != number or request["id"] != number
                    or report["check"] != request["check"] or report["token"] != request["token"]
                    or report["commit"] != key["commit"]
                    or report["source_digest_before"] != key["source"]
                    or report["source_digest_after"] != key["source"]):
                continue
            out = folder / "artifacts" / ROUTES[request["check"]]
            proof = out / "editor-build.json"
            exe = out / "Editor.exe"
            if (exe.resolve(strict=True) != exe or proof.resolve(strict=True) != proof
                    or sha(proof) != report["editor_build_sha256"]):
                continue
            record = read(proof)
            if record["identity"] == key and sha(exe) == record["sha256"]:
                return exe, record["sha256"], number
        except (KeyError, ValueError, OSError, TypeError):
            continue


def prepare_editor(queue, output, env):
    root = Path.cwd()
    key = identity(root, env)
    job = int(Path(env["MODULE_ENGINE_QUEUE_WORK"]).name)
    editor = output / "Editor.exe"
    reuse = previous(queue / "results", job, key)
    if reuse:
        binary, digest, origin = reuse
        (output / "build.log").write_text(f"Verified Editor from task {origin} {digest}\n", encoding="utf-8")
    else:
        with (output / "build.log").open("wb") as log:
            subprocess.run(BUILD, cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
        binary = Path(env["CARGO_TARGET_DIR"]) / TRIPLE / "release/module-engine-editor.exe"
        digest, origin = sha(binary), None
    shutil.copy2(binary, editor)
    if sha(editor) != digest:
        raise RuntimeError("Editor changed while copying")
    record = {"identity": key, "sha256": digest, "reused_from": origin}
    (output / "editor-build.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    return editor, key["commit"], digest

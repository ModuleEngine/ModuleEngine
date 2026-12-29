"""Exercise a relocated Team and its own G1 Player on a Linux software Vulkan runner."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
TOOLS = {"bootstrap.ps1", "env.ps1", "python-runtime.ps1", "python_runtime.py",
         "linux-toolchain.json", "linux_prerequisites.py"}
FEATURES = ["audio", "g1", "persistence", "ui", "vulkan"]
# A Team author can add/remove cues and replace a static mesh with an
# animated one. Full delivers every combination, not only the initial game.
TEAM_VARIANTS = [prefix + base for prefix in ([], ["animation-gltf"])
                 for base in (FEATURES, FEATURES[1:])]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(path):
    return json.loads(path.read_bytes())


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(root):
    return {p.relative_to(root).as_posix(): digest(p) for p in root.rglob("*") if p.is_file()}


def prepare_full(folder):
    archive = folder / "source.tar"
    subprocess.run(["git", "archive", "--format=tar", "--output", archive, "HEAD"], cwd=ROOT, check=True)
    full = folder / "full"
    full.mkdir()
    with tarfile.open(archive) as source:
        source.extractall(full, filter="data")
    shutil.copy2(ROOT / "target/release/module-engine-editor", full / "ModuleEngine")
    for name, expected in read(full / "scripts/linux-toolchain.json")["dxc"]["files"].items():
        relative = Path(name).relative_to("tools/dxc")
        source = ROOT / ".tools/ci-dxc" / relative
        require(digest(source) == expected, f"Unexpected DXC input {name}")
        destination = full / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)
    # Share Release dependencies with the Editor build. Full still has to
    # select and pin the right variant, and Team has no Cargo workspace.
    for features in TEAM_VARIANTS:
        print("Prebuilding", ",".join(features), flush=True)
        subprocess.run(["cargo", "build", "--release", "--offline", "--locked",
                        "-p", "module-engine-player", "--no-default-features",
                        "--features", ",".join(features), "--bin", "module-engine-player"],
                       cwd=ROOT, check=True)
        target = full / "players" / "-".join(features)
        target.mkdir(parents=True)
        shutil.copy2(ROOT / "target/release/module-engine-player", target / "Player")
    return full


def isolated_env(home, package=None):
    env = {"HOME": str(home), "LANG": "C.UTF-8", "VK_DRIVER_FILES": os.environ["VK_DRIVER_FILES"],
           "PATH": str(home / "empty-bin")}
    if package:
        env.update(MODULE_ENGINE_DXC=str(package / "tools/dxc/bin/dxc"),
                   LD_LIBRARY_PATH=str(package / "tools/dxc/lib"))
    return env


def execute(exe, *arguments, cwd, env, lines=None):
    # On this Linux runner the editor can also start build tools. Stop the
    # command's own process group before the temporary directory is released.
    with subprocess.Popen([exe, *arguments], cwd=cwd, env=env, text=True, start_new_session=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        try:
            output, _ = process.communicate(lines, timeout=240)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
            raise
        if process.returncode:
            raise subprocess.CalledProcessError(process.returncode, process.args, output)
        return output


def play(player, cwd, env, profile, actions, background):
    mode = ["--async-saves"] if background else []
    inputs = "".join(json.dumps({"actions": [a] if a else []}) + "\n" for a in actions)
    out = execute(player, "--persistence-check", "--state-root", profile, *mode,
                  cwd=cwd, env=env, lines=inputs)
    stream = [json.loads(line) for line in out.splitlines()]
    require(len(stream) == len(actions) + 1 and "ready" in stream[0], "Missing G1 steps")
    for i, step in enumerate(stream[1:], 1):
        require(step["step_error"] is None and step["snapshot"]["tick"] == i
                and not step["unsaved_after_completion"], f"Failed G1 step {i}")
    return stream[-1]["snapshot"]["module_data"]["g1.profile/1"]


def verify_delivery(folder, full):
    home = folder / "home"
    (home / "empty-bin").mkdir(parents=True)
    cwd = folder / "unrelated"
    cwd.mkdir()
    # Full uses cargo metadata to generate the Team SDK lock. Only the moved
    # Team and Player run with all developer tools excluded from PATH.
    env = dict(os.environ, MODULE_ENGINE_DXC=str(full / "tools/dxc/bin/dxc"),
               LD_LIBRARY_PATH=str(full / "tools/dxc/lib"))
    editor = full / "ModuleEngine"
    game = full / "garden.json"
    execute(editor, "--seal-source-project", full, cwd=full, env=env)
    execute(editor, "--new-g1", game, cwd=full, env=env)
    require(not read(game)["custom_sources"], "Unexpected source-owned Custom code in G1")
    source = folder / "team"
    execute(editor, "--export-team", game, source, cwd=full, env=env)
    require(not (full / ".work/player-native-target").exists(), "Full built a missing Player variant")
    players = {"-".join(features) + "/Player" for features in TEAM_VARIANTS}
    sealed = inventory(full / "players")
    require(set(sealed) == players and inventory(source / "players") == sealed,
            "The G1 Team must carry the four prebuilt variants")
    team = source.rename(folder / "moved team")
    full.rename(folder / "retired full")
    marker = read(team / ".module-engine-package.json")
    require(marker["profile"] == "team" and not (team / "Cargo.toml").exists(), "Expected Team")
    support = inventory(team / "scripts")
    require(set(support) == TOOLS and all(marker["backend_files"][f"scripts/{name}"] == sha
                                          for name, sha in support.items()), "Unexpected Team helpers")
    variant = f"players/{'-'.join(FEATURES)}/Player"
    expected = marker["backend_files"][variant]
    require(all(marker["backend_files"][f"players/{p}"] == sha for p, sha in sealed.items()),
            "Team lost a pinned native Player")
    product = folder / "export"
    execute(team / "ModuleEngine", "--export-game", team / "project.json", product,
            cwd=cwd, env=isolated_env(home, team))
    game_root = product.rename(folder / "moved player")
    team.rename(folder / "retired team")
    player = game_root / "Player"
    require(digest(player) == expected, "Exported a different native Player")
    before = inventory(game_root)
    subprocess.run([sys.executable, "-I", "-B", ROOT / "scripts/check_game_delivery.py",
                    "first-seed", game_root], check=True, cwd=cwd)
    runtime = isolated_env(home)
    frame = folder / "render"
    execute(player, "--verify-package", game_root, frame, cwd=cwd, env=runtime)
    report = read(frame / "player-verification.json")
    require(report["native_features"] == FEATURES and report["package_hashes_verified"]
            and report["exact_contract_lock_verified"] and not report["source_compilation"]
            and not report["headless"] and report["frame"]["width"] == 960
            and report["frame"]["height"] == 540, "Incomplete offscreen verification")
    evidence = ROOT / "outputs/verification/team-delivery"
    evidence.mkdir(parents=True)
    image = evidence / "player-frame.png"
    shutil.copyfile(frame / image.name, image)
    size = (960).to_bytes(4, "big") + (540).to_bytes(4, "big")
    if image.read_bytes()[:24] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR" + size:
        raise ValueError("Expected a 960 by 540 PNG from the verified Player")
    modes = {}
    for background in (False, True):
        profile = folder / ("async" if background else "sync")
        profile.mkdir()
        (profile / ".first-slots-fixture").write_bytes(b"ModuleEngine isolated G1 persistence fixture\n")
        win = play(player, cwd, runtime, profile, [None, "g1.play", "g1.north"], background)
        slot, = profile.rglob("slot-*.json")
        saved = slot.read_bytes()
        require(win["campaign"]["best"].get("level01") == 1 and json.loads(saved)["data"] == win,
                "First Seed win was not published")
        reopened = play(player, cwd, runtime, profile, [None], background)
        require(reopened == win and slot.read_bytes() == saved, "Reopening changed the winning profile")
        modes[profile.name] = {"best": win["campaign"]["best"]["level01"], "slot_sha256": digest(slot)}
        print(f"Restored one-move win, async={background}, profile SHA-256={digest(slot)}", flush=True)
    require(inventory(game_root) == before, "Player changed its own delivery")
    # Keep the evidence without staging paths or the contents of the save.
    receipt = {"player_sha256": expected, "files": len(before), "frame_sha256": digest(image),
               "features": report["native_features"], "restored": modes, "support": support,
               "players": sealed}
    (evidence / "summary.json").write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Relocated Team exported G1, {len(before)} files, Player SHA-256={expected}", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="me-delivery-", dir=os.environ["RUNNER_TEMP"]) as temp:
        scratch = Path(temp).resolve()
        require(not scratch.is_relative_to(ROOT), "Delivery requires a path outside the checkout")
        verify_delivery(scratch, prepare_full(scratch))

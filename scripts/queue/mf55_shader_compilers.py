"""Exercise the same sealed Vulkan Player data with two actual Rust compilers."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

from mf59_vulkan_ab import ROOT, TARGET, checked, read, require, sha, write


FEATURES = "ui,vulkan"
TOOLCHAINS = ("1.99.0", "1.98.0")
LEGACY_MANIFEST = "61b536e1b50e28a79a854b1866c7fe7fdfe945836b1654cb5cc6370173bdb661"
LEGACY_PLAYER = "ba4bb744f137edc44dce236025c5f17fb3184ed4c7ea86e123f0b4d9d2a6438c"
LEGACY_FRAME = "7b7196bd086748298b4302461fa6bed45f4e23751b46bc72bda2d3c8b39bbe79"
HEADERS = {
    "assets/gpu/mf55_fixture/entry.hlsli": b'#include "gain.hlsli"\n',
    "assets/gpu/mf55_fixture/gain.hlsli": b"#define MF55_GAIN 0.35\n",
}


def setup_compiler(pair, release, target):
    bin_dir = pair / f"{release}-{TARGET}" / "bin"
    cargo, rustc = (bin_dir / f"{name}.exe" for name in ("cargo", "rustc"))
    require(cargo.is_file() and rustc.is_file(), f"Missing isolated Rust {release}: {bin_dir}")
    require(not target.exists(), f"Expected a completely new Cargo target: {target}")
    env = {key: value for key, value in os.environ.items() if key.upper() not in {
        "RUSTC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC",
        "CARGO_BUILD_RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_TARGET_DIR", "CARGO_TARGET_DIR",
    }}
    env.update(RUSTC=str(rustc), CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL="0")
    version = subprocess.check_output([rustc, "-Vv"], cwd=ROOT, env=env, text=True)
    cargo_version = subprocess.check_output([cargo, "-Vv"], cwd=ROOT, env=env, text=True)
    require(f"release: {release}" in version.splitlines(), f"Wrong rustc for {release}")
    require(f"host: {TARGET}" in version.splitlines(), f"Wrong Rust host for {release}")
    print(version.strip(), cargo_version.strip(), sep="\n", flush=True)
    return cargo, env, {
        "rustc": version, "cargo": cargo_version, "rustc_path": str(rustc),
        "rustc_sha256": sha(rustc), "cargo_sha256": sha(cargo), "target_dir": str(target),
    }


def build_players(pair, target, out):
    first, second = (target / name for name in ("rust-a", "rust-b"))
    a, env_a, version_a = setup_compiler(pair, TOOLCHAINS[0], first)
    b, env_b, version_b = setup_compiler(pair, TOOLCHAINS[1], second)
    require(version_a["rustc"] != version_b["rustc"] and version_a["rustc_sha256"] != version_b["rustc_sha256"],
            "The two build toolchains must have different compiler binaries and versions")
    write(out / "toolchains.json", {"a": version_a, "b": version_b})
    flags = ["--offline", "--locked", "--release", "--target", TARGET]
    native = subprocess.run([a, "test", *flags, "-p", "module-engine-vulkan", "--lib", "--",
                             "--test-threads=1", "--nocapture"], cwd=ROOT, env=env_a,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False)
    sys.stdout.buffer.write(native.stdout)
    sys.stdout.buffer.flush()
    native.check_returncode()
    require(b"MODULEENGINE_TEST_SKIP\t" not in native.stdout, "Native Vulkan check skipped a capability")
    checked(a, "build", *flags, "-p", "module-engine-editor", "--features", "verification", cwd=ROOT, env=env_a)
    for cargo, env in ((a, env_a), (b, env_b)):
        checked(cargo, "build", *flags, "-p", "module-engine-player", "--no-default-features",
                "--features", FEATURES, cwd=ROOT, env=env)
    first_release, second_release = (folder / TARGET / "release" for folder in (first, second))
    return (first_release / "module-engine-editor.exe", first_release / "module-engine-player.exe",
            second_release / "module-engine-player.exe")


def seal_once(editor_build, player_a, head, out):
    full = out / "full"
    full.mkdir()
    archive = out / "source.tar"
    checked("git", "archive", "--format=tar", f"--output={archive}", head, cwd=ROOT)
    with tarfile.open(archive) as source:
        source.extractall(full, filter="data")
    archive.unlink()
    editor = full / "ModuleEngine.exe"
    shipped = full / "players/ui-vulkan/Player.exe"
    shipped.parent.mkdir(parents=True)
    shutil.copy2(editor_build, editor)
    shutil.copy2(player_a, shipped)
    require(sha(editor) == sha(editor_build) and sha(shipped) == sha(player_a), "Changed native artifacts")
    dxc = Path(os.environ["MODULE_ENGINE_DXC"])
    tool_dir = full / "tools/dxc"
    # The source archive already carries the DXC notices in this directory.
    tool_dir.mkdir(parents=True, exist_ok=True)
    dxc_files = {}
    for name in ("dxc.exe", "dxcompiler.dll", "dxil.dll"):
        dependency = dxc.parent / name
        copied = tool_dir / name
        shutil.copy2(dependency, copied)
        dxc_files[name] = sha(copied)
        require(dxc_files[name] == sha(dependency), f"Different DXC input: {name}")
    for relative, contents in HEADERS.items():
        header = full / relative
        header.parent.mkdir(parents=True, exist_ok=True)
        with header.open("xb") as stream:
            stream.write(contents)
    checked(editor, "--seal-source-project", full, cwd=full)
    starter = full / "starter.json"
    authored = out / "authored"
    checked(editor, "--new-game", starter, cwd=full)
    checked(editor, "--post-effect-baseline", starter, authored, cwd=full)
    project = authored / "post-effect/project.json"
    document = read(project)
    original = document["shader_sources"]["mf-effect"]
    expression = "c.rgb*values[0].x"
    require(original.count(expression) == 1, "The neutral Custom HLSL fixture changed")
    document["shader_sources"]["mf-effect"] = ('#include "mf55_fixture/entry.hlsli"\n' +
                                              original.replace(expression, expression + "*MF55_GAIN"))
    write(project, document)
    package = out / "package-a"
    checked(editor, "--export-game", project, package, cwd=full)
    require(sha(package / "Player.exe") == sha(player_a), "Export replaced the compiler A Player")
    return package, sha(editor), dxc_files, authored / "post-effect-game.png"


def package_hashes(root, pattern):
    files = {path.relative_to(root).as_posix(): sha(path) for path in sorted(root.rglob("*")) if path.is_file()}
    manifest = read(root / "player.json")
    require(files == {**manifest["files"], "player.json": files["player.json"]}, "Package and manifest differ")
    keys = [path for path in files if path.startswith(".spirv/")]
    require(keys and all(re.fullmatch(pattern, key) for key in keys), "Unexpected or missing SPIR-V keys")
    require(not (root / ".work").exists(), "Refusing a package with a fallback cache")
    require(all(Path(path).name.lower() not in {"dxc.exe", "dxcompiler.dll", "dxil.dll"} for path in files),
            "A shader compiler is present in the sealed package")
    return files


def run_sealed(exe, package, evidence, scratch, env, *, expected_errors=()):
    evidence.mkdir()
    args = [exe, "--verify-package", package, evidence]
    print(json.dumps([str(arg) for arg in args]), flush=True)
    result = subprocess.run(args, cwd=scratch, env=env, capture_output=True, timeout=120, check=False)
    (evidence / "stdout.txt").write_bytes(result.stdout)
    (evidence / "stderr.txt").write_bytes(result.stderr)
    if expected_errors:
        require(result.returncode != 0 and all(marker in result.stderr for marker in expected_errors),
                result.stderr.decode(errors="replace"))
        require(not any((evidence / name).exists() for name in ("player-frame.png", "player-verification.json")),
                "A rejected package produced success evidence")
        return {"exit_code": result.returncode, "diagnostic": result.stderr.decode(errors="replace").strip()}
    require(result.returncode == 0, result.stderr.decode(errors="replace"))
    report = read(evidence / "player-verification.json")
    require(report["package_hashes_verified"] and report["exact_contract_lock_verified"] and
            not report["source_compilation"] and not report["services_enabled"], "Player used an invalid execution mode")
    require(not report["diagnostics"] and report["device"].startswith("Vulkan / "), "Vulkan render not verified")
    require((report["frame"]["width"], report["frame"]["height"]) == (960, 540), "Unexpected Player frame size")
    return {"exit_code": result.returncode, "exe_sha256": sha(exe),
            "png_sha256": sha(evidence / "player-frame.png"), "device": report["device"]}


def main():
    out, pair, old_data = (Path(arg).resolve() for arg in sys.argv[1:])
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    require(not subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT), "Dirty source snapshot")
    editor, player_a, player_b = build_players(pair, Path(os.environ["CARGO_TARGET_DIR"]).resolve(), out)
    second_player = out / "Player-rustc-b.exe"
    shutil.copy2(player_b, second_player)
    require(sha(second_player) == sha(player_b), "The relocated Player B differs from the Cargo output")
    package, editor_sha256, dxc_files, unmodified_game_frame = seal_once(editor, player_a, head, out)
    current_pattern = r"\.spirv/v1-[0-9a-f]{64}\.spv"
    sealed_before = package_hashes(package, current_pattern)
    require("spirv.json" in sealed_before and not (HEADERS.keys() & sealed_before.keys())
            and not any(path.lower().endswith((".hlsl", ".hlsli")) for path in sealed_before),
            "Sealed Player must contain compiled bindings and no HLSL includes")
    document = read(package / "project.json")
    require(not document["shader_sources"] and not document["engine_profile"]["blueprint"]["shader_sources"],
            "Authored shader text escaped to the sealed project")
    old = out / "legacy-package"
    shutil.copytree(old_data, old)
    old_pattern = r"\.spirv/[0-9a-f]{16}\.spv"
    legacy_before = package_hashes(old, old_pattern)
    require(legacy_before["player.json"] == LEGACY_MANIFEST and legacy_before["Player.exe"] == LEGACY_PLAYER,
            "Wrong pre-v1 package or Player")

    scratch = out / "consumer-cwd"
    scratch.mkdir()
    unavailable_dxc = scratch / "compiler-disabled" / "dxc.exe"
    require(not unavailable_dxc.exists(), "The DXC denial path must be missing")
    env = {key: value for key, value in os.environ.items() if key.upper() not in {
        "PATH", "MODULE_ENGINE_DXC", "MODULE_ENGINE_RESOURCE_ROOT",
    }}
    env["MODULE_ENGINE_DXC"] = str(unavailable_dxc)
    same_a = run_sealed(package / "Player.exe", package, out / "control-a", scratch, env)
    require(package_hashes(package, current_pattern) == sealed_before, "Player A modified the package")
    cross_b = run_sealed(second_player, package, out / "cross-b", scratch, env)
    require(package_hashes(package, current_pattern) == sealed_before, "Player B modified the package")
    require(same_a["exe_sha256"] != cross_b["exe_sha256"] and same_a["device"] == cross_b["device"],
            "Player executables must differ and render on the same device")
    require((out / "control-a/player-frame.png").read_bytes() == (out / "cross-b/player-frame.png").read_bytes(),
            "Different Windows Player pixels on the same sealed package")
    require(cross_b["png_sha256"] != sha(unmodified_game_frame), "The authored include did not change the frame")
    legacy_control = run_sealed(old / "Player.exe", old, out / "legacy-control", scratch, env)
    require(legacy_control["png_sha256"] == LEGACY_FRAME, "Pre-v1 Player changed its accepted frame")
    # The intact archive predates both the current SDK and the shader catalog.
    # It must fail at the SDK boundary, before the shader loader sees the package.
    archived = read(old / "player.json")
    descriptor = read(package / "player.json")
    require(archived["sdk_data_api_fingerprint"] == "module-engine-data-api/v4" and
            descriptor["sdk_data_api_fingerprint"] != archived["sdk_data_api_fingerprint"],
            "The archived SDK control must differ from the current SDK")
    legacy_rejection = run_sealed(
        second_player, old, out / "legacy-v1-rejected", scratch, env,
        expected_errors=(b"Player package SDK data/API fingerprint differs from this build",))
    require(package_hashes(old, old_pattern) == legacy_before, "Legacy package changed")

    # Isolate catalog validation on the current SDK. All SPIR-V files remain in
    # place and match the inventory, so neither a hash mismatch nor an old SDK
    # can satisfy the required re-export diagnostic.
    incomplete = out / "without-shader-catalog"
    shutil.copytree(package, incomplete, ignore=shutil.ignore_patterns("spirv.json", "player.json"))
    del descriptor["files"]["spirv.json"]
    write(incomplete / "player.json", descriptor)
    without_catalog = package_hashes(incomplete, current_pattern)
    require({k: v for k, v in without_catalog.items() if k != "player.json"} ==
            {k: v for k, v in sealed_before.items() if k not in {"player.json", "spirv.json"}},
            "Missing-catalog control changed other package files")
    catalog_rejection = run_sealed(
        second_player, incomplete, out / "missing-catalog-rejected", scratch, env,
        expected_errors=(b"spirv.json is missing from the Player inventory", b"re-export"))
    require(package_hashes(incomplete, current_pattern) == without_catalog and
            package_hashes(package, current_pattern) == sealed_before, "Catalog check changed a package")
    require(not unavailable_dxc.exists(), "The DXC denial path stopped being absent")
    write(out / "comparison.json", {
        "source_sha": head, "target": TARGET, "features": FEATURES, "dxc_files_for_export": dxc_files,
        "editor_a_sha256": editor_sha256, "tools": read(out / "toolchains.json"),
        "package_a": sealed_before, "legacy_package": legacy_before, "control_a": same_a, "cross_b": cross_b,
        "legacy_control": legacy_control, "legacy_rejection": legacy_rejection,
        "without_catalog": without_catalog, "catalog_rejection": catalog_rejection,
        "consumer": {"path_supplied": False, "resource_override": False, "dxc_override": str(unavailable_dxc),
                     "dxc_exists": False, "fallback_cache_exists": False}, "passed": True,
    })


if __name__ == "__main__":
    main()

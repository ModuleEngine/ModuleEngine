"""Build isolated Editor/Player features and audit their Cargo dependency graphs."""
import argparse
from dataclasses import dataclass
from itertools import combinations
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from time import monotonic

from python_runtime import require_python
from verify import VerificationError, digest, native_host, select_artifact, source_snapshot


EDITOR = "module-engine-editor"
PLAYER = "module-engine-player"
GAMES = ("g1", "puzzle", "arpg")
PLAYER_SERVICES = ("audio", "persistence", "rapier-physics")
EDITOR_POSES = ("animation-gltf", "animation-solvers")
CONTROLLED = {
    EDITOR: (*GAMES, "rapier-physics"),
    PLAYER: (*GAMES, *PLAYER_SERVICES, "vulkan", *EDITOR_POSES),
}
# These external backend aliases are checked at their owning Cargo declarations.
# Package identities, including aliases and all game providers, come from metadata.
BACKEND_ALIASES = {"audio": "kira", "rapier-physics": "rapier3d", "vulkan": "ash"}


@dataclass(frozen=True)
class Case:
    name: str
    package: str
    features: tuple[str, ...] = ()


EDITOR_MINIMAL = Case("editor-minimal", EDITOR)
EDITOR_WITHOUT_PHYSICS = Case("editor-without-physics", EDITOR, GAMES)
PLAYER_MINIMAL = Case("player-minimal", PLAYER)
CASES = (
    EDITOR_MINIMAL,
    *(Case(f"editor-{game}", EDITOR, (game,)) for game in GAMES),
    *(Case(f"player-{game}", PLAYER, (game, "ui", "vulkan")) for game in GAMES),
    PLAYER_MINIMAL,
    *(Case("player-" + "+".join(features), PLAYER, features)
      for size in range(1, len(PLAYER_SERVICES) + 1)
      for features in combinations(PLAYER_SERVICES, size)),
    Case("player-animation-gltf", PLAYER, ("animation-gltf",)),
)


def metadata():
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--locked", "--no-deps", "--format-version", "1"]))


def current_target():
    rustc = os.environ.get("RUSTC", "rustc")
    return native_host(subprocess.check_output([rustc, "-vV"], text=True, encoding="utf-8"))


def dependency_alias(dependency):
    return dependency.get("rename") or dependency["name"]


def build_dependencies(package):
    return [dep for dep in package["dependencies"] if dep["kind"] in (None, "build")]


def feature_members(packages, product, feature):
    """Find the package and feature endpoints declared by a product feature."""
    guarded, visited = set(), set()
    alias = BACKEND_ALIASES.get(feature)
    backends = set()
    pending = [(product, feature)]
    while pending:
        package, selected = pending.pop()
        if (package, selected) in visited:
            continue
        visited.add((package, selected))
        manifest = packages.get(package)
        if manifest is None or selected not in manifest["features"]:
            raise VerificationError(f"Cargo metadata lacks feature {package}/{selected}")
        guarded.add((package, selected))
        dependencies = build_dependencies(manifest)
        for member in manifest["features"][selected]:
            if member.startswith("dep:"):
                dependency, forwarded = member[4:], ""
            elif "/" in member:
                dependency, forwarded = member.split("/", 1)
                if dependency.endswith("?"):
                    continue  # A weak reference does not activate its optional dependency.
            else:
                pending.append((package, member))
                continue
            matches = [dep for dep in dependencies if dependency_alias(dep) == dependency]
            names = {dep["name"] for dep in matches}
            if len(names) != 1:
                raise VerificationError(f"Cargo metadata cannot resolve {package}/{selected}: {dependency}")
            name, = names
            if dependency == alias:
                backends.add(name)
            if name in packages:
                if not forwarded or all(dep["optional"] for dep in matches):
                    guarded.add((name, None))
                if forwarded:
                    pending.append((name, forwarded))
                # A native provider can own a required backend that is not itself a feature.
                if not forwarded:
                    backends.update(dep["name"] for dep in build_dependencies(packages[name])
                                    if dependency_alias(dep) == alias and not dep["optional"])
            elif forwarded and dependency == alias:
                guarded.add((name, forwarded))
    if alias and len(backends) != 1:
        raise VerificationError(f"Cargo metadata cannot identify the backend for {product}/{feature}: {alias}")
    guarded.update((name, None) for name in backends)
    if feature in GAMES and not any(member is None and name in packages for name, member in guarded):
        raise VerificationError(f"Cargo metadata declares no game package for {product}/{feature}")
    return guarded


def product_policy(data):
    workspace = set(data["workspace_members"])
    packages = {p["name"]: p for p in data["packages"] if p["id"] in workspace}
    if len(packages) != len(workspace) or not set(CONTROLLED) <= packages.keys():
        raise VerificationError("Cargo metadata did not identify all workspace products")
    features = {product: {name: feature_members(packages, product, name) for name in controlled}
                for product, controlled in CONTROLLED.items()}
    owners = {}
    for product in features.values():
        for feature, guards in product.items():
            for guard in sorted(guards, key=lambda item: (item[0], item[1] or "")):
                other = owners.setdefault(guard, feature)
                if other != feature:
                    raise VerificationError(
                        f"Cargo metadata assigns {display_guards([guard])} to both features {other} and {feature}")
    games = {guard for guard, owner in owners.items() if owner in GAMES and guard[1] is None}
    return packages, features, games


def case_guards(case, features, games):
    declared = features[case.package]
    required = {(case.package, None)}
    for feature in case.features:
        required.add((case.package, feature))
        required.update(declared.get(feature, ()))
    if case.package == EDITOR:
        # Stock Editor links both pose providers even in its game-free build.
        required.update(guard for feature in EDITOR_POSES for guard in features[PLAYER][feature])
    protected = games.union(*declared.values())
    return required, protected - required


def tree_members(tree):
    found = set()
    for line in tree.splitlines():
        line = line.strip()
        if not line or line == "[build-dependencies]":
            continue
        label, delimiter, features = line.rpartition("|")
        if not delimiter or not label.strip():
            raise VerificationError("Malformed Cargo dependency tree")
        package = label.split()[0]
        found.add((package, None))
        found.update((package, name) for name in features.removesuffix(" (*)").strip().split(",") if name)
    return found


def display_guards(guards):
    return ", ".join(sorted(f"{name}/{feature}" if feature else name for name, feature in guards))


def audit_tree(case, tree, features, games):
    required, forbidden = case_guards(case, features, games)
    actual = tree_members(tree)
    if excluded := actual & forbidden:
        raise VerificationError(f"{case.name} includes excluded dependencies: {display_guards(excluded)}")
    if missing := required - actual:
        raise VerificationError(f"{case.name} is missing selected dependencies: {display_guards(missing)}")


def selection_args(case, target):
    args = ["--offline", "--locked", "-p", case.package, "--no-default-features", "--target", target]
    if case.features:
        args.extend(("--features", ",".join(case.features)))
    return args


def cargo_tree(case, target):
    return subprocess.check_output(
        ["cargo", "tree", *selection_args(case, target), "--edges", "normal,build",
         "--prefix", "none", "--color", "never", "--format", "{p}|{f}"], encoding="utf-8")


def check_case(case):
    _, features, games = product_policy(metadata())
    tree = cargo_tree(case, current_target())
    print(tree, end="")
    audit_tree(case, tree, features, games)


def build_case(case, target, output, root_package, target_directory):
    targets = [target for target in root_package["targets"]
               if "bin" in target["kind"] and target["name"] == case.package]
    if len(targets) != 1:
        raise VerificationError(f"Cargo metadata did not identify one executable for {case.name}")
    selector = {"package_id": root_package["id"], "manifest": Path(root_package["manifest_path"]).resolve(),
                "name": targets[0]["name"], "kind": "bin", "test": False}
    argv = ["cargo", "build", *selection_args(case, target), "--bin", case.package,
            "--config", "profile.dev.debug=0", "--message-format=json-render-diagnostics"]
    print(f"{case.name}: {' '.join(argv)}", flush=True)
    log = output / f"{case.name}.cargo.jsonl"
    with log.open("wb") as stream:
        result = subprocess.run(argv, stdout=stream)
    result.check_returncode()
    artifact = select_artifact(log, selector, target_directory, target, result.returncode)
    # The next subset can replace Cargo's top-level executable for this binary.
    archive = Path(target_directory) / "feature-subsets" / output.name / case.name
    archive.mkdir(parents=True, exist_ok=True)
    saved = archive / artifact.name
    sha256 = digest(artifact)
    shutil.copy2(artifact, saved)
    if digest(saved) != sha256:
        raise VerificationError(f"Saved executable changed during copy: {case.name}")
    return {"argv": argv, "path": str(saved), "sha256": sha256}


def build_subsets(cases, target, output):
    output.mkdir(parents=True, exist_ok=True)
    data = metadata()
    packages, features, games = product_policy(data)
    report = {"source": source_snapshot(Path.cwd()), "target": target, "status": "failed", "cases": []}
    started = monotonic()
    try:
        for case in cases:
            case_started = monotonic()
            row = {"id": case.name, "package": case.package, "features": list(case.features), "status": "failed"}
            report["cases"].append(row)
            try:
                tree = cargo_tree(case, target)
                (output / f"{case.name}.tree.txt").write_text(tree, encoding="utf-8")
                audit_tree(case, tree, features, games)
                row["executable"] = build_case(case, target, output, packages[case.package], data["target_directory"])
                row["status"] = "passed"
            except (OSError, VerificationError, subprocess.CalledProcessError) as error:
                row["error"] = str(error)
                raise
            finally:
                row["seconds"] = round(monotonic() - case_started, 2)
                print(f"{case.name}: {row['status']} ({row['seconds']:.2f} s)", flush=True)
        report["status"] = "passed"
    finally:
        report["seconds"] = round(monotonic() - started, 2)
        (output / "subsets.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
            with Path(summary).open("a", encoding="utf-8") as stream:
                stream.write("\n| Feature subset | Status | Seconds |\n| --- | --- | ---: |\n")
                for row in report["cases"]:
                    stream.write(f"| {row['id']} | {row['status']} | {row['seconds']:.2f} |\n")


def main(argv=None):
    require_python()
    by_name = {case.name: case for case in CASES}
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=by_name, action="append", help="Run only these subsets, in order.")
    parser.add_argument("--target", help="Native triple, normally provided by verify.py.")
    parser.add_argument("--output", type=Path, default=Path("outputs/verification/feature-subsets"))
    args = parser.parse_args(argv)
    try:
        target = current_target()
        if args.target and args.target != target:
            raise VerificationError(f"Requested subset target {args.target} does not match native Rust host {target}")
        cases = [by_name[name] for name in args.case] if args.case else CASES
        if len(set(cases)) != len(cases):
            raise VerificationError("Duplicate feature subset")
        build_subsets(cases, target, args.output)
    except (OSError, VerificationError, subprocess.CalledProcessError, ValueError) as error:
        print(f"CI feature subsets: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

"""Record the two committed snapshots that prove independent solver installation."""
import argparse
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent.parent
DECLARATION = {
    "crates/animation-composition/Cargo.toml",
    "crates/animation-composition/src/lib.rs",
}
DERIVED = {"Cargo.toml", "Cargo.lock", ".module-engine-package.json"}
PROTECTED = (
    "crates/engine-core",
    "crates/engine-content",
    "crates/game-host",
    "crates/editor",
    "crates/editor-composition",
    "crates/player",
)


def git(*args: str) -> str:
    return subprocess.check_output(["git", "-C", str(ROOT), *args], text=True).strip()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("contract")
    parser.add_argument("solver")
    parser.add_argument("--package", required=True, help="New crate directory under crates/")
    args = parser.parse_args()
    contract = git("rev-parse", "--verify", args.contract + "^{commit}")
    solver = git("rev-parse", "--verify", args.solver + "^{commit}")
    direct = git("rev-parse", solver + "^") == contract
    changed = set(git("diff", "--name-only", contract, solver).splitlines())
    package = "crates/" + args.package + "/"
    crate_files = {path for path in changed if path.startswith(package)}
    forbidden = changed - DECLARATION - DERIVED - crate_files
    protected = {
        path: git("rev-parse", f"{contract}:{path}") == git("rev-parse", f"{solver}:{path}")
        for path in PROTECTED
    }
    exists_at_contract = subprocess.run(
        ["git", "-C", str(ROOT), "cat-file", "-e", f"{contract}:{package.rstrip('/')}"],
        stderr=subprocess.DEVNULL,
        check=False,
    ).returncode == 0
    passed = (
        direct and not exists_at_contract and not forbidden and all(protected.values())
        and {package + "Cargo.toml", package + "src/lib.rs"} <= crate_files
        and changed & DECLARATION == DECLARATION
    )
    print(json.dumps({
        "contract": contract, "second_solver": solver, "direct_successor": direct,
        "provider_package_is_new": not exists_at_contract, "provider_files": sorted(crate_files),
        "full_composition": sorted(changed & DECLARATION), "derived": sorted(changed & DERIVED),
        "unexpected": sorted(forbidden), "protected_trees_identical": protected, "passed": passed,
    }, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())

"""Discover fast Rust prototype verification tests without launching a game or compiler."""
import importlib
from pathlib import Path
import sys
import unittest


def load_tests(loader, tests, pattern):
    """Keep these probes discoverable from scripts/ without package imports."""
    directory = Path(__file__).resolve().parent / "rust_prototypes"
    sys.path.insert(0, str(directory))
    try:
        names = {path.stem for path in directory.glob("p[012]_test_*.py")}
        required = {
            "p0_test_journal",
            "p0_test_timeline",
            "p1_test_build",
            "p1_test_inputs",
            "p2_test_models",
            "p1_test_protocol",
            "p1_test_snapshot",
        }
        if missing := required - names:
            raise AssertionError(f"Missing prototype controls: {sorted(missing)}")
        for name in sorted(names):
            module = importlib.import_module(name)
            if Path(module.__file__).resolve().parent != directory:
                raise ImportError(f"Unexpected prototype test path: {module.__file__}")
            part = loader.loadTestsFromModule(module)
            if not part.countTestCases():
                raise AssertionError(f"No semantic controls found for {name}")
            tests.addTests(part)
    finally:
        sys.path.remove(str(directory))
    # The async trial client and its evidence module use script-local imports.
    # Discover them in their own interpreter so generic names cannot shadow scripts/.
    tests.addTest(unittest.FunctionTestCase(check_async_evidence))
    return tests


def check_async_evidence():
    import subprocess

    trial = Path(__file__).resolve().parent / "rust_prototypes/async_game/trials/test_evidence.py"
    subprocess.run([sys.executable, "-B", str(trial)], check=True)


if __name__ == "__main__":
    unittest.main()

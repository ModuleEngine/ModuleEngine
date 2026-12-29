"""Build this external project explicitly, with a checked SDK before and after Cargo."""
import argparse
import importlib.util
from pathlib import Path
import subprocess


def developer_tool(project):
    spec = importlib.util.spec_from_file_location("fixed_sdk", project / "sdk.py")
    sdk = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(sdk)
    return sdk


def build(project, action, target=None):
    project = project.resolve(strict=True)
    sdk = developer_tool(project)
    lock = project / "sdk.lock.json"
    expected = sdk.consumer_pin(lock)[1]
    sdk.verify_consumer(project)
    if action == "first":
        if (project / "Cargo.lock").read_bytes() != (project.parent / "sdk/Cargo.lock").read_bytes():
            raise ValueError("First build requires the original lock from the fixed SDK")
    elif action not in ("build", "test"):
        raise ValueError("Use first, build or test")
    command = ["cargo", "test" if action == "test" else "build", "--offline", "--release"]
    if action != "first":
        command.append("--locked")
    if target:
        command.extend(["--target", target])
    if action == "test":
        command.extend(["--", "--test-threads=1"])
    subprocess.run(command, cwd=project, check=True)
    if sdk.consumer_pin(lock)[1] != expected:
        raise ValueError("Project binding changed during Cargo. Do not distribute this build")
    sdk.verify_consumer(project)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("first", "build", "test"))
    parser.add_argument("--target", help="optional Cargo target triple")
    args = parser.parse_args()
    try:
        build(Path(__file__).resolve().parent, args.action, args.target)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"External build failed: {error}\n")


if __name__ == "__main__":
    main()

"""Restore the pinned Linux DXC environment for CI Editor tests only."""
import os
import subprocess
import sys


RUNNER = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER"
EDITOR = "module-engine-editor::bin/module-engine-editor"
MARKER = "MODULEENGINE_CI_EDITOR_LOADER="
SCRIPT = os.path.abspath(__file__)
ROOT = os.path.dirname(os.path.dirname(SCRIPT))


def nextest_env(env):
    """Apply only to the hosted Linux workspace step with its original DXC-only path."""
    dxc = ROOT + "/.tools/ci-dxc"
    if (sys.platform != "linux" or env.get("GITHUB_ACTIONS") != "true"
            or env.get("RUNNER_ARCH") != "X64" or env.get("GITHUB_WORKSPACE") != ROOT
            or env.get("MODULE_ENGINE_DXC") != dxc + "/bin/dxc"
            or env.get("LD_LIBRARY_PATH") != dxc + "/lib" or RUNNER in env
            or not env.get("CARGO_TARGET_DIR", "").startswith("/")):
        return env
    sysroot, native = subprocess.check_output(
        ["rustc", "--print", "sysroot", "--print", "target-libdir"], text=True, env=env
    ).splitlines()
    # Cargo's runner variable separates arguments at whitespace.
    argv = [sys.executable, "-I", "-S", SCRIPT, sysroot + "/lib", native]
    if any(not part or any(c.isspace() for c in part) for part in argv):
        return env
    return {**env, RUNNER: " ".join(argv)}


def restore(env, library, native):
    # Do not pass the outer runner to nested Cargo, including Custom workers.
    env.pop(RUNNER, None)
    if env.get("NEXTEST_BINARY_ID") != EDITOR or not env.get("NEXTEST_TEST_NAME"):
        return None
    dxc = env["GITHUB_WORKSPACE"] + "/.tools/ci-dxc/lib"
    profile = env["CARGO_TARGET_DIR"] + "/debug"
    allowed = {profile, profile + "/deps", library, native}
    paths = env.get("LD_LIBRARY_PATH", "").split(":")
    if paths.count(dxc) != 1 or set(paths) - allowed - {dxc}:
        return "unchanged"
    env["LD_LIBRARY_PATH"] = dxc
    return "dxc"


def main():
    _, library, native, executable, *args = sys.argv
    action = restore(os.environ, library, native)
    if action:
        print(MARKER + action, file=sys.stderr, flush=True)
    # Preserve the harness arguments, process identity and real exit status.
    os.execv(executable, [executable, *args])


if __name__ == "__main__":
    main()

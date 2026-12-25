"""Bound save experiment. Never count these processes as release measurements."""
import os
from pathlib import Path
import secrets
import sys

from garden_save_analysis import analyze, load_case, same_inputs, validate_pair
from garden_save_binding import validate_binding
from garden_save_probe import no_reparse
from mf72_player_ab import digest, git, read, require, write


class SaveCase:
    def __init__(self, out, exe, sha, mode, trace):
        self.out, self.exe, self.sha = out, exe, sha
        self.mode, self.trace = mode, trace

    def bind(self, root, exe, run, env):
        from native_garden_stand import TAPE, TRACK
        result = self.out.parents[1]
        state = root / "state"
        for path in (root, state, exe):
            no_reparse(path)
        require(self.out.name == "native-garden-save" and root.parent == self.out
                and root.resolve(strict=True) == root and self.exe == exe
                and exe.name == "NativeGarden.exe" and run["sha256"] == self.sha
                and digest(TRACK) == TAPE, "Unexpected save diagnostic launch")
        require(self.mode in ("disk", "memory") and type(self.trace) is bool
                and (self.mode == "disk" or self.trace), "Unknown save experiment")
        ticket = dict(job_id=result.name, launch_id=secrets.token_hex(24), case=root.name,
                      result_root=str(result), artifact_root=str(self.out),
                      profile_root=str(state), output=str(root / "save-trace.json"),
                      mode=self.mode, observation=self.trace,
                      diagnostic_exe_sha256=self.sha, replay_sha256=TAPE)
        validate_binding(ticket, ticket, root)
        with (state / ".garden-save-profile").open("xb") as marker:
            marker.write(b"diagnostic-only\n")
        run.update(ticket)
        env.update(ME_GARDEN_SAVE_JOB_ID=result.name, ME_GARDEN_SAVE_RESULTS=str(result),
                   ME_GARDEN_SAVE_ARTIFACT_ROOT=str(self.out), ME_GARDEN_SAVE_CASE=root.name,
                   ME_GARDEN_SAVE_LAUNCH_ID=ticket["launch_id"], ME_GARDEN_SAVE_ROOT=str(state),
                   ME_GARDEN_SAVE_OUTPUT=ticket["output"], ME_GARDEN_SAVE_MODE=self.mode,
                   ME_GARDEN_SAVE_TRACE="1" if self.trace else "0")


def orders():
    yield ("pilot-disk", "disk", True)
    yield ("pilot-memory", "memory", True)
    for i in range(5):
        for mode in (("memory", "disk") if i % 2 else ("disk", "memory")):
            yield (f"pair-{i}-{mode}", mode, True)
    for i in range(5):
        for probe in (("on", "off") if i % 2 else ("off", "on")):
            yield (f"probe-{i}-{probe}", "disk", probe == "on")


def verified_build(folder, bins, sha, source):
    exe = folder / "NativeGarden.exe"
    no_reparse(exe)
    require(exe.resolve(strict=True) == exe, "Unexpected diagnostic binary")
    state = read(folder / "summary.json")
    fingerprint = digest(exe)
    require(state["status"] == "built" and state["commit"] == sha
            and state["job_id"] == folder.parents[1].name
            and Path(state["output"]) == folder
            and state["source_digest"] == source
            and Path(state["native_game"]["path"]) == exe
            and state["native_game"]["sha256"] == fingerprint
            and all(state["gate"].get(field) is True for field in (
                "raw_git_verified", "patch_scope_verified", "locks_unchanged",
                "exe_copy_verified", "no_execution"))
            and all(digest(x[0]) != fingerprint for x in bins.values()),
            "Unrelated diagnostic build or non-isolated binary")
    for key in ("source_receipt", "patch_receipt", "source_files_sha256"):
        artifact = folder / state[key]["path"]
        require(artifact.resolve(strict=True).is_relative_to(folder)
                and digest(artifact) == state[key]["sha256"], "Unexpected diagnostic receipt")
    return exe, fingerprint


def run(out):
    import ctypes
    import native_garden_stand as stand
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve(strict=True)
    queue = Path("E:/ModuleEngine-queue")
    require(work.name.isdecimal() and work == queue / "work" / work.name
            and out == queue / "results" / work.name / "artifacts/native-garden-save"
            and out.resolve() == out and not out.exists(), "Expected fresh diagnostic job on E")
    no_reparse(out)
    head, source = git("rev-parse", "HEAD"), os.environ["MODULE_ENGINE_QUEUE_SOURCE"]
    job = int(work.name)
    def previous(check, folder):
        return stand.previous(queue / "results", job, check, folder, head, source)

    stand.free(work, 12)
    package = previous("native-garden-package", "native-garden")
    build = previous("native-garden-save-build", "native-garden-save-build")
    bins = stand.pair(package)
    exe, sha = verified_build(build, bins, head, source)
    data = package / "content"
    out.mkdir()
    summary = dict(job=job, commit=head, source_digest=source, diagnostic_exe_sha256=sha,
                   package_job=package.parents[1].name, diagnostic_job=build.parents[1].name,
                   orders=list(orders()), trials={}, completed=False, release_evidence=False)
    write(out / "inputs.json", summary)
    ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    try:
        with stand.WaitingWindow(out, job) as session:
            seed = stand.quiet_seed(data, out, stand.isolated(work / "seed"))
            summary["seed"] = digest(seed)
            baseline = None
            for name, mode, trace in orders():
                require(digest(seed) == summary["seed"], "Seed slot changed")
                print(name, mode, trace, flush=True)
                session.confirm()
                report, record = stand.benchmark(
                    "S", {"S": (exe, data)}, out / name, work / name, out / "quiet", probe=True,
                    save_case=SaveCase(out, exe, sha, mode, trace))
                require(record["conditions_met"], "Invalid diagnostic trigger, focus or pace")
                stand.check_reactions(report["input_replay"]["committed"][:300])
                case = load_case(out / name, trace)
                if baseline is None:
                    baseline = case
                else:
                    same_inputs(baseline, case)
                summary["trials"][name] = record
                write(out / "progress.json", summary)
                if name == "pilot-memory":
                    write(out / "pilot.json", validate_pair(out / "pilot-disk", out / "pilot-memory"))
        analyze(out)
        summary["completed"] = True
    finally:
        summary["unchanged"] = digest(exe) == sha and stand.pair(package) == bins
        write(out / "summary.json", summary)
        require(summary["unchanged"], "Package or diagnostic executable changed")


if __name__ == "__main__":
    run(Path(sys.argv[1]).absolute())

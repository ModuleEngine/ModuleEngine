"""Run the standard S1–S3 comparisons with a test-only audio master mute."""
import argparse
import os
from pathlib import Path

from bench import capture, git_output, parse_scenes, run_compare, write_json
from mf_hot_path import sha256


AUDIO_SOURCE = Path("crates/host-services/src/audio.rs")
CONFIG = b"let config = parse_config(&request.config)?;"
MUTED_CONFIG = b"let config = AudioConfig { master_volume: 0., ..parse_config(&request.config)? };"


def mute_test_binary(root, series, side, env):
    # run_compare creates separate committed worktrees for both sides.
    source = root / AUDIO_SOURCE
    if git_output(root, "status", "--porcelain=v1", "--untracked-files=all"):
        raise ValueError(f"Unexpected changes before applying the audio fixture on {side}")
    clean = capture(root)
    data = source.read_bytes()
    if data.count(CONFIG) != 1:
        raise ValueError(f"Cannot identify the audio service configuration on {side}")
    original = sha256(source)
    source.write_bytes(data.replace(CONFIG, MUTED_CONFIG))
    write_json(series / f"{side}-audio-fixture.json", {
        "head": clean["head"],
        "clean_source_digest": clean["source_digest"],
        "file": AUDIO_SOURCE.as_posix(),
        "original_sha256": original,
        "muted_sha256": sha256(source),
        "master_volume": 0,
    })
    target = Path(os.environ["CARGO_TARGET_DIR"]) / f"mf34-s2-{side}"
    env["CARGO_TARGET_DIR"] = str(target)
    return target


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--candidate", default="HEAD")
    parser.add_argument("--scenes", type=parse_scenes, default=["S2"])
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    if not set(args.scenes) <= {"S1", "S2", "S3"}:
        parser.error("This route supports S1, S2 and S3")
    output = args.output.resolve()
    output.mkdir()
    return run_compare(output, args.baseline, args.candidate, 5, args.scenes, False, False,
                       prepare_build=mute_test_binary)


if __name__ == "__main__":
    raise SystemExit(main())

"""Bind the two calibration modes to one unchanged native reference binary."""

REFERENCE = "88d00bb6c94b59bc074decf97505d97bbb3153ba"
REFERENCE_TREE = "d3ef676e1eca9523668bdcd2b79622401ba77beb"


def reference_modes(record, reference_sha, candidate_sha):
    """R uses the frame limit. I uses the built-in bounded start and tick range."""
    if (record["commit"] != REFERENCE or record["tree"] != REFERENCE_TREE
            or reference_sha == candidate_sha
            or record["player"]["sha256"] != reference_sha
            or record["origins"]["R"]["sha256"] != reference_sha
            or record["origins"]["A"]["sha256"] != candidate_sha):
        raise ValueError("Expected independent pinned native R and candidate A exports")
    return {"R": {"sha256": reference_sha, "stand_control": False},
            "I": {"sha256": reference_sha, "stand_control": True}}


def check_launch(mode, launch, report):
    """Reject missing gates, diagnostic treatments and results from another build."""
    label = launch["label"]
    settings = launch["settings"]
    gate = "MODULE_ENGINE_BENCH_STAND_CONFIG"
    if (label not in ("R", "I") or mode["stand_control"] != (label == "I")
            or launch["sha256"] != mode["sha256"]
            or settings.get("MODULE_ENGINE_BENCHMARK_FRAMES") != "2400"
            or settings.get("MODULE_ENGINE_BENCHMARK_PROFILING") != "off"
            or any(k in settings for k in ("MODULE_ENGINE_BENCHMARK_MIN_TICK",
                                           "MODULE_ENGINE_BENCH_GPU_EVIDENCE",
                                           "MODULE_ENGINE_BENCH_CAPTURE_TICKS"))
            or (gate in settings) != mode["stand_control"]
            or ("stand_control" in report) != mode["stand_control"]):
        raise ValueError("Unexpected native reference build or timing mode")
    if label == "R":
        if report["unique_game_frames"] < 2400:
            raise ValueError("Reference did not reach the frame limit")
    elif not settings[gate] or report["stand_control"].get("diagnostic_lockstep") is not False:
        raise ValueError("Expected a bounded, non-diagnostic tick range")

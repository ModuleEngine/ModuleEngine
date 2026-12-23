"""One immutable pair. Capture and command controls precede clean blocks."""
import ctypes
from pathlib import Path
import sys

from verify import inventory, write
from metrics import check_identity, require, score
from runs import DISPLAYS, run
from compare import summary

# The same *measured* ticks, irrespective of how quickly the client drains frames.
FIELDS = [(name, stat) for name in ("tick", "render", "frame") for stat in ("p50", "p95")]
FIELDS += [("rss", "maximum")]


def pairs(stage, blocks):
    comparisons = {}
    edges = ([("standalone-window", "editor"), ("headless", "editor")] if stage == "window" else
             [("no-consumer", "state"), ("state", "image"), ("image", "headless")])
    for a, b in edges:
        fields = FIELDS + ([("display", "p50"), ("display", "p95")] if a == "standalone-window" else [])
        trial = [(x[a], x[b]) for x in blocks]
        for first, second in trial:
            check_identity(first["identity"], second["identity"])
        eligible = all(row["pace_eligible"] for pair in trial for row in pair)
        for first, second in trial:
            eligible &= abs(second["tick_interval"]["mean"] / first["tick_interval"]["mean"]-1) <= .05
        comparison = score(trial, fields)
        comparisons[a+" to "+b] = dict(eligible=eligible, metrics=comparison,
                                         verdict="observational" if eligible else "ineligible")
    return comparisons


def suite(stage, path):
    require(stage in ("contracts", "window"), "Unknown native-scene protocol")
    live = stage == "window"
    if live:
        ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
        from window_probe import prepare
        prepare(path)
    variants = (*DISPLAYS, "headless") if live else ("no-consumer", "state", "image", "headless")
    data = dict(stage=stage, stimulus=inventory(path / "fixture"),
                controls={}, blocks=[], variants=variants, fields=FIELDS, completed=False)
    write(path / "protocol.json", data)

    def case(label, mode, **options):
        print(label, mode, flush=True)
        directory = run(path, label, mode, **options)
        facts = summary(directory)
        write(directory / "analysis.json", facts)
        require(inventory(path / "fixture") == data["stimulus"], "Authored fixture changed")
        if not options.get("commands") and data["controls"]:
            ref = data["controls"][variants[0]]
            check_identity(ref["identity"], facts["identity"])
            require(facts["device"] == ref["device"], "Different device")
            if options.get("control"):
                require(ref["images"] == facts["images"], "Different rendered game")
        return facts

    try:
        for mode in variants:
            data["controls"][mode] = case("check-"+mode, mode, control=True)
        if live:
            data["latency"] = case("commands", "editor", commands=True)
        else:
            data["pressure"] = {}
            for mode in ("slow", "hung", "disconnect"):
                data["pressure"][mode] = case("blocked-"+mode, mode, control=True)
            data["profile"] = case("profile", "no-consumer", profiling=True)
        for i in range(10):
            order = variants if i % 2 == 0 else variants[::-1]
            block = {}
            for mode in order:
                block[mode] = case(f"{i+1:02}-{mode}", mode)
            data["blocks"].append(block)
            if i == 4:
                data["first_five"] = pairs(stage, data["blocks"])
                if not any(m["borderline"] for p in data["first_five"].values()
                           for m in p["metrics"].values()):
                    break
        data["comparisons"] = pairs(stage, data["blocks"])
        if live:
            # Keep independent observations even when colour or capture is invalid.
            data["windows_exact"] = all(data["controls"][mode]["capture"]["exact"]
                                        for mode in DISPLAYS)
            require(data["windows_exact"], "Missing or differing Vulkan/Windows window image")
        data["completed"] = True
    finally:
        write(path / "summary.json", data)


if __name__ == "__main__":
    suite(sys.argv[1], Path(sys.argv[2]).resolve(strict=True))

"""Small CI path selection and fail-closed aggregate; no GitHub API or dependencies."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
ROUTES_FILE = ROOT / ".github" / "ci-routes.json"
WORKFLOW_FILE = ROOT / ".github" / "workflows" / "ci.yml"
VERIFICATION_FILE = ROOT / "scripts" / "verification.json"
STAGE_PATH = ".github/ci-stage"
EVENTS = ("pull_request", "merge_group", "push", "workflow_dispatch")
LIGHT_ROUTES = ("docs", "site", "policy")
LIGHT_REASONS = {
    "docs": "only documentation changed",
    "site": "site files changed with optional documentation",
    "policy": "CI policy changed with optional documentation or site files",
}
PACKAGE_MANIFEST = ".module-engine-package.json"
POLICY_PATHS = {"scripts/ci_plan.py", "scripts/test_ci.py"}
SHA256 = re.compile("[0-9a-f]{64}")


def glob_regex(pattern):
    """Translate a route glob: '*' stays in one directory, '**' crosses directories."""
    out, i = [], 0
    while i < len(pattern):
        if pattern.startswith("**/", i):
            out.append("(?:.*/)?")
            i += 3
        elif pattern.startswith("**", i):
            out.append(".*")
            i += 2
        elif pattern[i] == "*":
            out.append("[^/]*")
            i += 1
        else:
            out.append(re.escape(pattern[i]))
            i += 1
    return re.compile("".join(out))


def load_rules(path=ROUTES_FILE):
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    rules = []
    for rule in data["rules"]:
        if rule["route"] not in data["routes"]:
            raise ValueError("Unknown route in " + str(path) + ": " + rule["route"])
        rules.extend((rule["route"], glob_regex(pattern)) for pattern in rule["paths"])
    return rules


def classify(path, rules=None):
    """Return the route of the first matching rule, or None when no rule matches."""
    for route, regex in rules if rules is not None else load_rules():
        if regex.fullmatch(path):
            return route
    return None


def select(paths, regular=True, rules=None, policy=False):
    """Route a set of changed paths. Unknown, irregular or empty diffs require code checks."""
    rules = load_rules() if rules is None else rules
    routes = {path: "policy" if policy and path in POLICY_PATHS else classify(path, rules) for path in paths}
    triggers = sorted(path for path, route in routes.items() if route not in LIGHT_ROUTES)
    if not paths or not regular:
        route = "code"
        reason = "no changed files in the diff" if not paths else "a changed file is not a regular, non-executable file"
    elif triggers:
        route = "code"
        reason = "files outside the light routes"
    else:
        route = next(name for name in reversed(LIGHT_ROUTES) if name in routes.values())
        reason = LIGHT_REASONS[route]
    light = route in LIGHT_ROUTES
    return {"light": light, "route": route,
            "reason": reason, "paths": sorted(paths), "triggers": triggers,
            "unclassified": sorted(path for path, found in routes.items() if found is None)}


def changed_files(base, head="HEAD"):
    if not base or base == "0" * 40:
        return {"<initial-or-manual-run>": None}, False
    if not re.fullmatch(r"[a-fA-F0-9]{40}", base):
        raise ValueError("Base must be a full Git SHA")
    result = subprocess.run(["git", "diff", "--no-ext-diff", "--no-renames", "--raw", "--no-abbrev", "-z",
                             base, head, "--"], check=True, capture_output=True)
    fields = result.stdout.split(b"\0")[:-1]
    changes = {}
    regular = True
    for i in range(0, len(fields), 2):
        old_mode, new_mode, old_blob, new_blob, status = fields[i][1:].split()
        normal = (status in (b"A", b"D", b"M")
                  and all(mode in {b"000000", b"100644"} for mode in (old_mode, new_mode)))
        regular = regular and normal
        path = fields[i + 1].decode("utf-8", errors="surrogateescape")
        changes[path] = ((old_blob.decode("ascii") if old_mode == b"100644" else None,
                          new_blob.decode("ascii") if new_mode == b"100644" else None) if normal else None)
    return changes, regular


def git_blob(oid):
    return subprocess.run(["git", "cat-file", "blob", oid], check=True, capture_output=True).stdout


def unique_object(pairs):
    data = dict(pairs)
    if len(data) != len(pairs):
        raise ValueError("Duplicate JSON key")
    return data


def strings(value):
    return isinstance(value, list) and all(isinstance(item, str) for item in value)


def read_package_manifest(oid):
    manifest = json.loads(git_blob(oid).decode("utf-8"), object_pairs_hook=unique_object)
    if not isinstance(manifest, dict) or set(manifest) != {
        "schema_version", "engine_version", "profile", "files", "module_sources",
        "gameplay_source_ids", "blueprint_hash", "sdk_files", "backend_files",
    }:
        raise ValueError("Unknown package manifest fields")
    schema = manifest["schema_version"]
    blueprint = manifest["blueprint_hash"]
    modules = manifest["module_sources"]
    if (type(schema) is not int or schema != 1 or not isinstance(manifest["engine_version"], str)
            or manifest["profile"] not in ("full", "team")
            or (blueprint is not None and not isinstance(blueprint, str))
            or not strings(manifest["gameplay_source_ids"])
            or not isinstance(modules, dict) or not all(strings(paths) for paths in modules.values())):
        raise ValueError("Unknown package manifest shape")
    for field in ("files", "sdk_files", "backend_files"):
        pins = manifest[field]
        if not isinstance(pins, dict) or not all(isinstance(pin, str) and SHA256.fullmatch(pin)
                                                  for pin in pins.values()):
            raise ValueError("Invalid package manifest hashes")
    return manifest


def packaged_markdown(path, rules):
    """Markdown on the docs route sealed by the Full backend inventory."""
    parts = path.split("/")
    if classify(path, rules) != "docs" or not path.endswith((".md", ".markdown")):
        return False
    if path in {"README.md", "README.ru.md", "AGENTS.md"}:
        return True
    return parts[0] in {"docs", "examples"} and not {".work", "target", ".git", ".user", ".tools"}.intersection(parts)


def derived_pins(changes, policy_paths, document_path_changes):
    """Check the narrow package exception with raw Git blobs from the event diff."""
    manifest_blobs = changes[PACKAGE_MANIFEST]
    if not manifest_blobs or None in manifest_blobs:
        return False
    paths = changes.keys() - {PACKAGE_MANIFEST}
    try:
        before, after = map(read_package_manifest, manifest_blobs)
        pin_fields = ("sdk_files", "backend_files") if before["profile"] == "full" else ("sdk_files",)
        if any(before[field] != after[field] for field in before.keys() - set(pin_fields)):
            return False
        if paths.intersection(before["files"]) or (
                "backend_files" not in pin_fields and paths.intersection(before["backend_files"])):
            return False
        if document_path_changes and before["profile"] != "full":
            return False
        updated = set()
        for field in pin_fields:
            old_pins, new_pins = before[field], after[field]
            allowed_keys = document_path_changes if field == "backend_files" else set()
            if old_pins.keys() ^ new_pins.keys() != allowed_keys:
                return False
            keys = old_pins.keys() | new_pins.keys()
            changed_pins = {path for path in keys if old_pins.get(path) != new_pins.get(path)}
            if changed_pins != paths.intersection(keys):
                return False
            for path in changed_pins:
                old_blob, new_blob = changes[path]
                if (old_blob is None) != (path not in old_pins) or (new_blob is None) != (path not in new_pins):
                    return False
                # Verify the committed side of an addition or deletion. For an edit,
                # a valid new pin may repair a stale pin in the base.
                blob, pin = (new_blob, new_pins[path]) if new_blob else (old_blob, old_pins[path])
                if hashlib.sha256(git_blob(blob)).hexdigest() != pin:
                    return False
            updated.update(changed_pins)
        return bool(updated) and policy_paths <= updated
    except (ValueError, RecursionError, subprocess.CalledProcessError):
        return False


def plan(base, head="HEAD"):
    """Classify the entire diff before applying the event policy."""
    changes, regular = changed_files(base, head)
    if STAGE_PATH in changes:
        entry = changes[STAGE_PATH]
        if not entry or not entry[1] or not re.fullmatch(rb"[a-z0-9][a-z0-9-]{0,63}\n", git_blob(entry[1])):
            raise ValueError("The CI stage must be one lowercase identifier in a regular file")
    rules = load_rules()
    document_path_changes = {path for path, blobs in changes.items()
                      if blobs and None in blobs and packaged_markdown(path, rules)}
    if regular and changes.get(PACKAGE_MANIFEST):
        other_paths = changes.keys() - {PACKAGE_MANIFEST}
        policy_paths = other_paths & POLICY_PATHS
        selected = select(other_paths, regular, rules, policy=bool(policy_paths))
        if selected["light"] and derived_pins(changes, policy_paths, document_path_changes):
            selected["paths"] = sorted(changes)
            selected["reason"] += " with verified package hash updates"
            return selected
    selected = select(changes, regular, rules)
    if selected["light"] and document_path_changes and PACKAGE_MANIFEST not in changes:
        selected.update(route="code", light=False, triggers=sorted(document_path_changes),
                        reason="packaged Markdown added or deleted without its inventory update")
    return selected


def event_route(event, selected):
    """A stage runs once, against the commit proposed by the protected queue."""
    if event not in EVENTS:
        raise ValueError("Unknown CI event")
    if event == "workflow_dispatch":
        return "stage"
    if event == "push":
        return "receipt"
    if event == "merge_group" and STAGE_PATH in selected["paths"]:
        return "stage"
    return "quick" if selected["route"] == "code" else selected["route"]


def affected_profile(base, registry, by_id):
    """Reuse bounded CPU tests. New and cross-cutting paths take the full CPU subset."""
    if not base or base == "0" * 40:
        raise ValueError("Affected contracts need a base commit")
    changes, regular = changed_files(base)
    paths = set(changes) - {PACKAGE_MANIFEST}
    # The manifest changes alongside normal edits. Only verified documentation
    # is uninteresting here, and a manifest-only change needs broad coverage.
    rules = load_rules()
    sources = {p for p in paths if classify(p, rules) not in LIGHT_ROUTES}
    groups = {
        "module-engine-editor": ("crates/editor/", "crates/editor-composition/", "crates/game-ui/",
                                 "crates/native-ui/", "crates/engine-content/", "crates/project-tools/"),
        "module-engine-player": ("crates/player/", "examples/native-game/", "crates/game-ui/"),
        "module-engine-script": ("crates/runtime-script/", "crates/custom-rust/"),
        "module-engine-host": ("crates/game-kit/", "crates/engine-content/"),
        "module-engine-host-services": ("crates/host-services/",),
        "module-engine-arpg": ("crates/gameplay-arpg/",),
        "module-engine-physics-rapier": ("crates/physics-rapier/",),
        "module-engine-project-puzzle": ("crates/project-puzzle/",),
    }
    # Pick the contract that exercises the implementation, even when its
    # tests live in another crate or require an opt-in feature.
    physics = ("physics-provider-cpu", "physics-rollback-cpu")
    storage = ("save-publication-cpu", "save-owner-cpu")
    garden = ("g1-restart-cpu", "g1-resume-cpu", "g1-journal-cpu", "g1-invalid-edge-cpu")
    host = ("host-worker-cpu", "host-session-cpu")
    specific = {
        "crates/host-services/": storage,
        "crates/render-vulkan/": ("vulkan-graph-cpu", "vulkan-rows-cpu", "vulkan-layout-cpu"),
        "crates/physics-aabb/": physics,
        "crates/physics-rapier/": physics,
        "crates/engine-content/": ("content-cpu",),
        "crates/custom-rust/": ("custom-cpu",),
        "crates/game-kit/": ("game-kit-cpu", *garden),
        "crates/project-g1/": garden,
        "examples/native-game/": (*garden, *host),
        "crates/game-ui/": ("game-ui-cpu", "player-ui-cpu"),
        "crates/native-ui/": ("player-ui-cpu",),
        "crates/player/": ("player-ui-cpu", *host, *storage),
    }
    targets = {pkg for pkg, prefixes in groups.items() if any(p.startswith(prefixes) for p in sources)}
    known = (*specific, *(prefix for prefixes in groups.values() for prefix in prefixes))
    broad = not regular or not sources or any(not p.startswith(known) for p in sources)
    steps = []
    for name in [*registry["profiles"]["contracts"]["steps"], "player-cpu"]:
        entry = by_id[name]
        if entry["kind"] != "tests" or entry.get("release") or entry.get("ignored") or entry.get("resources"):
            continue
        if broad or entry["package"] in targets or name in ("core", "project"):
            steps.append(name)
    for prefix, names in specific.items():
        if broad or any(p.startswith(prefix) for p in sources):
            for name in names:
                entry = by_id[name]
                if entry["kind"] != "tests" or any(entry.get(k) for k in ("release", "ignored", "resources")):
                    raise ValueError(f"Invalid affected CPU contract: {name}")
                if name not in steps:
                    steps.append(name)
    if not {"core", "project"} <= set(steps) or len(steps) != len(set(steps)):
        raise ValueError("Missing or duplicate CPU contracts")
    return {"steps": steps, "require_all_steps": True,
            "scope": f"Affected CPU contracts since {base}. Full stage acceptance is separate."}


def summary(selected, route, limit=40):
    lines = ["### CI route: `" + route + "`", "",
             "Reason: " + selected["reason"] + ". Changed files: " + str(len(selected["paths"])) + ".", ""]
    shown = selected["triggers"] if selected["route"] == "code" and selected["triggers"] else selected["paths"]
    title = "Files requiring code checks" if shown is selected["triggers"] else "Changed files"
    if shown:
        lines += ["**" + title + "**", ""]
        lines += ["- `" + path + "`" for path in shown[:limit]]
        if len(shown) > limit:
            lines.append("- ... and " + str(len(shown) - limit) + " more")
    if selected["unclassified"]:
        lines += ["", "No rule in `.github/ci-routes.json` for: " + ", ".join("`" + p + "`" for p in selected["unclassified"][:limit])]
    return "\n".join(lines) + "\n"


def load_jobs(path=VERIFICATION_FILE):
    registry = json.loads(Path(path).read_text(encoding="utf-8"), object_pairs_hook=unique_object)
    jobs = registry.get("ci_jobs")
    if (not isinstance(jobs, dict) or jobs.get("plan") != "always" or jobs.get("documentation") != "always"
            or {k for k, v in jobs.items() if v == "quick"} != {"lint", "affected"}
            or {k for k, v in jobs.items() if v == "stage"} != {
                "workspace", "release", "clippy", "contracts", "player", "subsets", "native", "package"}
            or any(not re.fullmatch(r"[a-z][a-z0-9_-]*", job) or job == "required"
                   or when not in ("always", "stage", "quick") for job, when in jobs.items())):
        raise ValueError("Invalid verification registry CI job table")
    return jobs


def check_native_matrices(blocks):
    shared = ("    strategy: &os_matrix\n"
              "      fail-fast: false\n"
              "      matrix:\n"
              "        os: [windows-2025, ubuntu-24.04]")
    reference = "    strategy: *os_matrix"
    declarations = 0
    for job, block in blocks.items():
        strategies = re.findall(r"^    strategy:[^\n]*(?:\n(?!    \S)[^\n]*)*", block, flags=re.M)
        if len(strategies) != 1 or strategies[0].rstrip() not in (shared, reference):
            raise ValueError(f"{job} requires the shared Windows and Linux matrix")
        declarations += strategies[0].rstrip() == shared
        runners = re.findall(r"^    runs-on:[^\n]*$", block, flags=re.M)
        if runners != ["    runs-on: ${{ matrix.os }}"]:
            raise ValueError(f"{job} must run on the selected matrix OS")
        if re.search(r"^ +continue-on-error:", block, flags=re.M):
            raise ValueError(f"{job} must propagate failures from both matrix runners")
    if declarations != 1:
        raise ValueError("Expected exactly one shared Windows and Linux matrix")


def render_required_needs(workflow, jobs):
    """Render the static YAML prerequisite list from the verification registry."""
    prefix, marker, body = workflow.partition("\njobs:\n")
    headers = list(re.finditer(r"^  ([a-z][a-z0-9_-]*):[ \t]*$", body, flags=re.M))
    names = [header[1] for header in headers]
    if len(names) != len(set(names)) or set(names) != {"required", *jobs}:
        raise ValueError("Workflow jobs do not match the verification registry")
    ends = [header.start() for header in headers[1:]] + [len(body)]
    spans = {header[1]: (header.end(), end) for header, end in zip(headers, ends)}
    check_native_matrices({job: body[slice(*spans[job])] for job, when in jobs.items() if when == "stage"})
    for name, when in jobs.items():
        block = body[slice(*spans[name])]
        conditions = re.findall(r"^    if: [^\n]+", block, flags=re.M)
        expected = [] if when == "always" else [f"    if: needs.plan.outputs.route == '{when}'"]
        if conditions != expected or re.search(r"^ +continue-on-error:", block, flags=re.M):
            raise ValueError(f"{name} must enforce its registered CI route")
    start, end = spans["required"]
    needs = "    needs: [" + ", ".join(jobs) + "]"
    block, count = re.subn(r"^    needs: [^\n]*$", needs, body[start:end], flags=re.M)
    if count != 1:
        raise ValueError("Workflow must have exactly one required.needs declaration")
    return prefix + marker + body[:start] + block + body[end:]


def check_workflow(workflow, jobs):
    if workflow != render_required_needs(workflow, jobs):
        raise ValueError("Update required.needs with python scripts/ci_plan.py --sync-workflow")


def check_gate(needs, expected, jobs=None):
    jobs = load_jobs() if jobs is None else jobs
    if (not isinstance(needs, dict) or set(needs) != set(jobs)
            or not all(isinstance(job, dict) for job in needs.values())):
        raise ValueError("Missing or unexpected prerequisite job")
    if expected not in (*LIGHT_ROUTES, "quick", "stage", "receipt"):
        raise ValueError("Invalid expected route")
    if needs["plan"].get("outputs") != {"route": expected}:
        raise ValueError("Route outputs do not match the event and Git diff")
    for job, when in jobs.items():
        result = needs[job].get("result")
        if result != ("success" if when in ("always", expected) else "skipped"):
            raise ValueError(f"Unexpected result for {job}: {result}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default="")
    parser.add_argument("--event", choices=EVENTS)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--gate", action="store_true")
    mode.add_argument("--sync-workflow", action="store_true")
    args = parser.parse_args()
    jobs = load_jobs()
    with WORKFLOW_FILE.open(encoding="utf-8", newline="") as stream:
        raw_workflow = stream.read()
    workflow = raw_workflow.replace("\r\n", "\n")
    if args.sync_workflow:
        rendered = render_required_needs(workflow, jobs)
        if rendered != workflow:
            ending = "\r\n" if "\r\n" in raw_workflow else "\n"
            WORKFLOW_FILE.write_bytes(rendered.replace("\n", ending).encode("utf-8"))
        return
    check_workflow(workflow, jobs)
    event = args.event or os.environ.get("GITHUB_EVENT_NAME") or ("pull_request" if args.base else "workflow_dispatch")
    if event in ("pull_request", "merge_group") and (not args.base or args.base == "0" * 40):
        raise ValueError("Missing base for review or queue")
    selected = plan(args.base)
    route = event_route(event, selected)
    if args.gate:
        check_gate(json.loads(os.environ["CI_NEEDS"], object_pairs_hook=unique_object), route, jobs)
        print(f"CI required passed ({route})")
        return
    print(json.dumps({"event": event, "route": route, "diff": selected}, ensure_ascii=True, indent=2))
    if selected["route"] == "policy":
        subprocess.run([sys.executable, "-B", str(Path(__file__).with_name("test_ci.py"))], check=True)
    output = os.environ.get("GITHUB_OUTPUT")
    if output:
        with open(output, "a", encoding="utf-8") as stream:
            stream.write("route=" + route + "\n")
    report = os.environ.get("GITHUB_STEP_SUMMARY")
    if report:
        with open(report, "a", encoding="utf-8") as stream:
            stream.write(summary(selected, route))


if __name__ == "__main__":
    main()

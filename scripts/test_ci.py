"""CI path and aggregate policy: no Actions service, Cargo or GPU required."""
from contextlib import ExitStack
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import ci_feature_subsets as subsets
import ci_editor_loader
import ci_plan
import ci_linux_dxc
import ci_workspace_tests


class PolicyTests(unittest.TestCase):
    @staticmethod
    def tracked():
        root = Path(__file__).resolve().parent.parent
        return subprocess.run(["git", "ls-files", "-z"], cwd=root, check=True, capture_output=True
                              ).stdout.decode("utf-8").split("\0")[:-1]

    @staticmethod
    def route(paths, regular=True):
        with patch.object(ci_plan, "changed_files", return_value=(dict.fromkeys(paths), regular)):
            return ci_plan.plan("a" * 40)

    def test_every_tracked_file_has_an_explicit_route(self):
        rules = ci_plan.load_rules()
        missing = [path for path in self.tracked() if ci_plan.classify(path, rules) is None]
        self.assertEqual(missing, [], "Add a rule to .github/ci-routes.json for these paths")

    def test_one_folder_is_one_route_except_documented_readmes(self):
        rules, folders = ci_plan.load_rules(), {}
        for path in self.tracked():
            top = path.split("/", 1)[0] if "/" in path else ""
            folders.setdefault(top, set()).add(ci_plan.classify(path, rules))
        self.assertEqual(folders["site"], {"site"})
        for folder in ("scripts", ".github", ".agents", ".codex", ".config", "tools", "assets"):
            self.assertEqual(folders.get(folder, {"code"}), {"code"}, folder)
        # docs/ holds Markdown plus data files; crates/ and examples/ hold only README text beside code.
        for folder in ("docs", "crates", "examples"):
            self.assertLessEqual(folders[folder], {"docs", "code"}, folder)
        self.assertNotIn("outputs", folders)
        self.assertNotIn("work", folders)

    def test_light_routes_skip_native_and_package(self):
        docs = ["docs/current-status.md", "docs/ru/current-status.md", "README.md", "AGENTS.md",
                "crates/player/README.ru.md", "examples/crate-garden/README.md"]
        for paths, route in [(docs, "docs"), (docs + ["site/roadmap_map.py"], "site"),
                             (["site/roadmap_world.html", "site/test_roadmap_map.py"], "site")]:
            selected = self.route(paths)
            self.assertEqual((selected["route"], selected["light"]),
                             (route, True), paths)
            self.assertEqual(selected["triggers"], [])

    def test_code_unknown_and_irregular_diffs_require_code_checks(self):
        light = ["docs/current-status.md", "site/roadmap_map.py"]
        for extra in ["crates/editor/src/game_ui.rs", "Cargo.lock", "scripts/verify.py", "scripts/test_ci.py",
                      "assets/texture.png", "game-project-v4.json", ".cargo/config.toml", "docs/editor-ui-tokens.json",
                      ".github/workflows/ci.yml", ".github/ci-routes.json", "docs/tool.py", "verify.sh",
                      "toolchain-manifest.json", "LICENSE-MIT", ".gitignore", "tools/dxc/LICENSE-MS.txt",
                      "future/new-source", "future/README.md", "work/notes.md", "outputs/report.html",
                      "crates/editor/src/README.md", "scripts/help.md"]:
            selected = self.route(light + [extra])
            self.assertEqual((selected["route"], selected["light"]),
                             ("code", False), extra)
            self.assertEqual(selected["triggers"], [extra])
        self.assertEqual(self.route(light, regular=False)["route"], "code")
        self.assertEqual(self.route([])["route"], "code")

    def test_unknown_paths_are_reported_as_unclassified(self):
        selected = self.route(["docs/a.md", "future/new-source"])
        self.assertEqual((selected["route"], selected["unclassified"]), ("code", ["future/new-source"]))

    def test_diff_classification_uses_the_union_against_the_base(self):
        # pull_request, merge_group and push all call plan(base); a group or push carries the union of its changes.
        self.assertEqual(self.route(["docs/ci.md", "docs/ru/ci.md"])["route"], "docs")
        self.assertEqual(self.route(["docs/ci.md", "crates/core/src/lib.rs"])["route"], "code")
        import inspect
        self.assertNotIn("event", inspect.signature(ci_plan.plan).parameters)

    def test_glob_semantics(self):
        rules = [("a", ci_plan.glob_regex(pattern)) for pattern in ("docs/**/*.md", "*.json", "site/**")]
        for path, expected in [("docs/a.md", True), ("docs/ru/x/a.md", True), ("docs/a.txt", False),
                               ("a.json", True), ("dir/a.json", False), ("site/x/y", True), ("sitemap", False)]:
            self.assertEqual(any(regex.fullmatch(path) for _, regex in rules), expected, path)

    def test_summary_names_the_route_and_the_triggering_files(self):
        text = ci_plan.summary(self.route(["docs/a.md", "crates/x/src/lib.rs"]), "quick")
        self.assertIn("CI route: `quick`", text)
        self.assertIn("`crates/x/src/lib.rs`", text)
        self.assertNotIn("`docs/a.md`", text)
        text = ci_plan.summary(self.route(["site/roadmap_map.py"]), "site")
        self.assertIn("CI route: `site`", text)
        self.assertIn("`site/roadmap_map.py`", text)

    def test_missing_base_is_never_classified_as_documentation(self):
        with patch("ci_plan.subprocess.run") as process:
            self.assertEqual(ci_plan.select(*ci_plan.changed_files("0" * 40))["route"], "code")
            self.assertEqual(ci_plan.select(*ci_plan.changed_files(""))["route"], "code")
            process.assert_not_called()

    def test_stage_only_closes_on_the_queue_commit(self):
        for files, quick, queue in [
            (["docs/ci.md"], "docs", "docs"),
            (["crates/editor/src/app.rs"], "quick", "quick"),
            ([ci_plan.STAGE_PATH], "quick", "stage"),
            ([ci_plan.STAGE_PATH, "docs/a.md", "scripts/verify.py"], "quick", "stage"),
        ]:
            selected = ci_plan.select(files)
            for event, expected in [("pull_request", quick), ("merge_group", queue),
                                    ("push", "receipt"), ("workflow_dispatch", "stage")]:
                with self.subTest(event=event, files=files):
                    self.assertEqual(ci_plan.event_route(event, selected), expected)
        with self.assertRaises(ValueError):
            ci_plan.event_route("unknown", selected)

    def test_stage_marker_must_be_a_regular_file_with_a_single_key(self):
        key = ci_plan.STAGE_PATH
        for record, payload in [(None, b"stage-1\n"), (("a", None), b"stage-1\n"),
                                (("a", "b"), b""), (("a", "b"), b"stage-1\nsecond\n"),
                                (("a", "b"), b"../../a\n")]:
            with self.subTest(record=record, payload=payload), \
                    patch.object(ci_plan, "changed_files", return_value=({key: record}, True)), \
                    patch.object(ci_plan, "git_blob", return_value=payload), self.assertRaises(ValueError):
                ci_plan.plan("a" * 40)
        with patch.object(ci_plan, "changed_files", return_value=({key: (None, "b")}, True)), \
                patch.object(ci_plan, "git_blob", return_value=b"native-delivery-1\n"):
            self.assertEqual(ci_plan.event_route("merge_group", ci_plan.plan("a" * 40)), "stage")

    def test_affected_contracts_follow_the_diff_and_reject_an_empty_core(self):
        registry = json.loads(ci_plan.VERIFICATION_FILE.read_text(encoding="utf-8"))
        by_id = {step["id"]: step for step in registry["steps"]}

        def steps(*paths):
            changes = dict.fromkeys((*paths, ci_plan.PACKAGE_MANIFEST))
            with patch.object(ci_plan, "changed_files", return_value=(changes, True)):
                return set(ci_plan.affected_profile("a" * 40, registry, by_id)["steps"])

        editor = steps("crates/editor/src/project.rs")
        audio = steps("crates/host-services/src/audio.rs")
        self.assertTrue({"core", "project", "native-schema-owner", "inspector-noop", "mf64-asset-import"} <= editor)
        self.assertIn("r63-audio-contract", audio)
        self.assertNotIn("inspector-noop", audio)
        self.assertNotIn("native-schema-owner", audio)
        self.assertEqual(steps("crates/host-services/src/audio.rs", "crates/editor/src/project.rs"), audio | editor)
        self.assertIn("player-cpu", steps("crates/player/src/main.rs"))
        broad = steps("crates/game-host/src/game_worker.rs")
        self.assertEqual(broad, steps("new-module/src/lib.rs"))
        self.assertEqual(broad, steps())
        saves = steps("crates/host-services/src/persistence_async.rs")
        self.assertTrue({"save-publication-cpu", "save-owner-cpu"} <= saves)
        for name in ("save-publication-cpu", "save-owner-cpu"):
            self.assertEqual(by_id[name]["package"], "module-engine-host-services")
            self.assertIn("persistence", by_id[name]["features"])
        self.assertEqual(by_id["save-publication-cpu"]["filter"], "persistence::")
        self.assertEqual(by_id["save-owner-cpu"]["target_name"], "slot_ownership")
        self.assertNotIn("player-ui-cpu", saves)

        render = steps("crates/render-vulkan/src/resident.rs")
        self.assertTrue({"vulkan-graph-cpu", "vulkan-rows-cpu", "vulkan-layout-cpu"} <= render)
        self.assertEqual(by_id["vulkan-rows-cpu"]["package"], "module-engine-vulkan")
        self.assertNotIn("mf73-software3d-slot", render)
        self.assertNotIn("save-publication-cpu", render)

        aabb = steps("crates/physics-aabb/src/lib.rs")
        self.assertNotIn("mf16-access-rapier", aabb)
        for name in ("physics-provider-cpu", "physics-rollback-cpu"):
            self.assertIn(name, aabb)
            self.assertEqual(by_id[name]["target_name"], "physics_slot")
            self.assertTrue({"aabb-physics", "rapier-physics"} <= set(by_id[name]["features"]))
        self.assertNotIn("physics-provider-cpu", render)
        self.assertEqual(steps("crates/physics-aabb/src/lib.rs", "crates/render-vulkan/src/resident.rs"),
                         aabb | render)
        self.assertTrue({"host-worker-cpu", "host-session-cpu"} <= broad)
        self.assertIn("content-cpu", steps("crates/engine-content/src/lib.rs"))
        garden = {"g1-restart-cpu", "g1-resume-cpu", "g1-journal-cpu", "g1-invalid-edge-cpu"}
        self.assertTrue(garden <= steps("crates/project-g1/src/lib.rs"))
        self.assertTrue(garden <= steps("crates/game-kit/src/history.rs"))
        self.assertIn("native-jobs-cpu", steps("crates/jobs/src/lib.rs"))
        self.assertIn("game-kit-cpu", steps("crates/game-kit/src/history.rs"))
        self.assertIn("game-ui-cpu", steps("crates/game-ui/src/lib.rs"))
        self.assertTrue(editor | audio | saves | render | aabb <= broad)
        for name in broad:
            self.assertEqual(by_id[name]["kind"], "tests")
            self.assertFalse(any(by_id[name].get(flag) for flag in ("resources", "release", "ignored")))
        with patch.dict(by_id["vulkan-rows-cpu"], {"resources": ["gpu"]}):
            with self.assertRaises(ValueError):
                steps("crates/render-vulkan/src/resident.rs")
        registry["profiles"]["contracts"]["steps"].remove("core")
        with self.assertRaises(ValueError):
            steps("Cargo.toml")

    def test_diff_uses_nul_separation_no_rename_and_no_shell(self):
        with patch("ci_plan.subprocess.run", return_value=subprocess.CompletedProcess([], 0, b":000000 100644 0 a A\0docs/a.md\0:100755 000000 b 0 D\0crates/space name.rs\0")) as process:
            self.assertEqual(ci_plan.changed_files("a" * 40), ({"crates/space name.rs": None, "docs/a.md": (None, "a")}, False))
            argv = process.call_args.args[0]
            self.assertIn("-z", argv)
            self.assertIn("--no-renames", argv)
            self.assertNotIn("shell", process.call_args.kwargs)
        with self.assertRaises(ValueError):
            ci_plan.changed_files("--all")

    def test_diff_failure_never_becomes_a_light_success(self):
        with patch("ci_plan.subprocess.run", side_effect=subprocess.CalledProcessError(1, "git")):
            with self.assertRaises(subprocess.CalledProcessError):
                ci_plan.changed_files("a" * 40)

    def test_policy_cli_runs_checks_before_emitting_outputs(self):
        for route in ("docs", "site", "policy", "code"):
            with ExitStack() as patches:
                patches.enter_context(patch.object(ci_plan, "plan", return_value={"route": route}))
                run = patches.enter_context(patch.object(ci_plan.subprocess, "run"))
                patches.enter_context(patch.object(ci_plan.sys, "argv", ["ci_plan.py"]))
                patches.enter_context(patch.object(os, "environ", {}))
                patches.enter_context(patch("builtins.print"))
                ci_plan.main()
                if route == "policy":
                    run.assert_called_once_with(
                        [ci_plan.sys.executable, "-B", str(Path(ci_plan.__file__).with_name("test_ci.py"))],
                        check=True,
                    )
                else:
                    run.assert_not_called()

    @staticmethod
    def prerequisites(route):
        jobs = ci_plan.load_jobs()
        needs = {name: {"result": "success" if when in ("always", route) else "skipped"}
                 for name, when in jobs.items()}
        needs["plan"]["outputs"] = {"route": route}
        return needs

    def test_gate_consumes_the_single_output_declared_by_the_workflow(self):
        workflow = ci_plan.WORKFLOW_FILE.read_text(encoding="utf-8")
        block = workflow.split("\n  plan:\n", 1)[1].split("\n    outputs:\n", 1)[1].split("\n    steps:\n", 1)[0]
        self.assertEqual(block.strip(), "route: ${{ steps.routes.outputs.route }}")
        for path, event, route in [("docs/ci.md", "pull_request", "docs"),
                                   (ci_plan.STAGE_PATH, "pull_request", "quick"),
                                   (ci_plan.STAGE_PATH, "merge_group", "stage"),
                                   (ci_plan.STAGE_PATH, "push", "receipt"),
                                   ("docs/ci.md", "workflow_dispatch", "stage")]:
            with self.subTest(event=event, path=path), tempfile.TemporaryDirectory() as tmp, ExitStack() as ctx:
                dest = Path(tmp) / "outputs"
                ctx.enter_context(patch.object(ci_plan, "plan", return_value=ci_plan.select([path])))
                args = ["ci_plan.py", "--base", "a" * 40]
                ctx.enter_context(patch.object(ci_plan.sys, "argv", args))
                env = {"GITHUB_OUTPUT": str(dest), "GITHUB_EVENT_NAME": event}
                ctx.enter_context(patch.object(os, "environ", env))
                ctx.enter_context(patch("builtins.print"))
                ci_plan.main()
                self.assertEqual(dest.read_text(encoding="utf-8").splitlines(), ["route=" + route])
                args.append("--gate")
                env["CI_NEEDS"] = json.dumps(self.prerequisites(route))
                ci_plan.main()
                env["CI_NEEDS"] = json.dumps(self.prerequisites("receipt" if route != "receipt" else "quick"))
                with self.assertRaisesRegex(ValueError, "Route outputs"):
                    ci_plan.main()

    def test_gate_rejects_every_non_success_or_unexpected_prerequisite(self):
        for route in ("docs", "site", "policy", "quick", "stage", "receipt"):
            needs = self.prerequisites(route)
            ci_plan.check_gate(needs, route)
            for outputs in ({}, {"route": "other"}, {"route": route, "extra": "true"}, None):
                with self.assertRaises(ValueError):
                    ci_plan.check_gate({**needs, "plan": {"result": "success", "outputs": outputs}}, route)
            with self.assertRaisesRegex(ValueError, "unexpected prerequisite"):
                ci_plan.check_gate({**needs, "unlisted": {"result": "success"}}, route)
            for job in needs:
                with self.assertRaises(ValueError):
                    ci_plan.check_gate({k: v for k, v in needs.items() if k != job}, route)
                for result in {"success", "failure", "skipped", "cancelled", None} - {needs[job]["result"]}:
                    with self.subTest(route=route, job=job, result=result), self.assertRaises(ValueError):
                        ci_plan.check_gate({**needs, job: {**needs[job], "result": result}}, route)

    def test_quick_routes_cannot_skip_a_contract_or_replace_the_stage(self):
        workflow = ci_plan.WORKFLOW_FILE.read_text(encoding="utf-8")
        for source, target in [("    if: needs.plan.outputs.route == 'quick'", "    if: false"),
                               ("    if: needs.plan.outputs.route == 'stage'", ""),
                               ("    name: Affected CPU contracts", "    continue-on-error: true")]:
            with self.assertRaises(ValueError):
                ci_plan.check_workflow(workflow.replace(source, target, 1), ci_plan.load_jobs())
        self.assertIn('python scripts/ci_plan.py --base "$CI_BASE" --gate', workflow)
        self.assertIn('python scripts/verify.py --affected-since "$CI_BASE" --plan', workflow)
        self.assertIn("cargo clippy --offline --locked --workspace --all-targets --all-features -- -D warnings", workflow)
        self.assertIn("cargo fmt --all -- --check", workflow)
        for output in ("sdk_upgrade", "team_delivery"):
            self.assertNotIn("needs.plan.outputs." + output, workflow)

    def test_required_needs_generation_rejects_drift(self):
        jobs = ci_plan.load_jobs()
        workflow = ci_plan.WORKFLOW_FILE.read_text(encoding="utf-8")
        missing_subset = workflow.replace(", subsets, native", ", native", 1)
        self.assertNotEqual(workflow, missing_subset)
        with self.assertRaisesRegex(ValueError, "sync-workflow"):
            ci_plan.check_workflow(missing_subset, jobs)
        self.assertEqual(ci_plan.render_required_needs(missing_subset, jobs), workflow)
        for drift in (workflow.replace("\n  subsets:\n", "\n  other:\n", 1),
                      workflow + "\n  extra:\n", workflow + "\n  subsets:\n"):
            with self.assertRaisesRegex(ValueError, "Workflow jobs"):
                ci_plan.check_workflow(drift, jobs)


    def test_gate_rejects_a_shortened_or_masked_native_matrix(self):
        jobs = ci_plan.load_jobs()
        workflow = ci_plan.WORKFLOW_FILE.read_text(encoding="utf-8")
        short = workflow.replace("os: [windows-2025, ubuntu-24.04]", "os: [windows-2025]")
        excluded = workflow.replace("os: [windows-2025, ubuntu-24.04]\n",
                                    "os: [windows-2025, ubuntu-24.04]\n\n        exclude:\n          - os: ubuntu-24.04\n")
        section = workflow.split("\n  subsets:\n", 1)[1]
        fixed_runner = workflow.replace(section, section.replace("runs-on: ${{ matrix.os }}", "runs-on: windows-2025", 1))
        masked = workflow.replace(section, section.replace("    strategy: *os_matrix", "    continue-on-error: true\n    strategy: *os_matrix", 1))
        for name, drift in (("short", short), ("excluded", excluded), ("runner", fixed_runner), ("masked", masked)):
            with self.subTest(drift=name), self.assertRaises(ValueError):
                ci_plan.check_workflow(drift, jobs)


    def test_parallel_workflow_covers_each_route_and_requires_both_platforms(self):
        root = Path(__file__).resolve().parents[1]
        text = (root / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        setup = (root / ".github/actions/ci-setup/action.yml").read_text(encoding="utf-8")
        self.assertEqual(ci_plan.render_required_needs(text, ci_plan.load_jobs()), text)
        self.assertIn("name: CI required\n    if: always()", text)
        self.assertIn("CI_NEEDS: ${{ toJSON(needs) }}", text)
        self.assertIn("os: [windows-2025, ubuntu-24.04]", text)
        self.assertIn("fail-fast: false", text)
        self.assertIn("  merge_group:", text)
        self.assertIn("permissions:\n  contents: read\n", text)
        self.assertIn("--component rustfmt --component clippy", setup)
        self.assertIn('echo "LD_LIBRARY_PATH=$GITHUB_WORKSPACE/.tools/ci-dxc/lib" >> "$GITHUB_ENV"', text)
        for build_override in ("CARGO_PROFILE_TEST_DEBUG:", "CARGO_PROFILE_DEV_DEBUG:"):
            self.assertNotIn(build_override, text.split("\njobs:\n", 1)[0])
        self.assertIn("if: steps.cargo-cache-context.outputs.enabled == 'true'", setup)
        cases = {
            "workspace": ["--without-dxc", "ci_linux_dxc.py", "ci_workspace_tests.py --nextest"],
            "release": ["cargo build --offline --locked --release", "--test verification_cli", "scripts/ci_team_delivery.py"],
            "clippy": ["--profile clippy --plan", "--profile clippy --timeout"],
            "contracts": ["third_party_licenses.py --check", "unittest discover", "--profile contracts --plan",
                          "--profile contracts --timeout", "--manifest-path crates/ecs-spike/Cargo.toml"],
            "player": ["--check-minimal-player", "cargo build --locked -p module-engine-player",
                       "cargo test --locked -p module-engine-player",
                       "python -B scripts/queue/external_sdk.py --ci-check",
                       "--ci-upgrade work/previous-sdk"],
            "subsets": ["--profile feature-subsets --plan", "--profile feature-subsets\n"],
            "native": ["--profile native-tools", "--profile native --require-capabilities"],
            "package": ["--profile package --timeout"],
        }
        for job, required in cases.items():
            block = text.split(f"\n  {job}:\n", 1)[1].split("\n\n  ", 1)[0]
            self.assertIn("strategy: " + ("&os_matrix" if job == "workspace" else "*os_matrix"), block)
            self.assertIn("if: needs.plan.outputs.route == 'stage'", block)
            self.assertEqual([block.index(cmd) for cmd in required], sorted(block.index(cmd) for cmd in required))
            self.assertIn("uses: ./.github/actions/ci-setup", block)
            self.assertIn("&reports" if job == "workspace" else "*reports", block)
        self.assertIn("name: Upload current-run reports even after failure\n        if: always()", text)
        self.assertIn("cache-targets: false", setup)
        self.assertIn("cache-bin: false", setup)
        self.assertLess(setup.index("ci_cache.py"), setup.index("run: cargo fetch --locked"))
        for workflow in [text, setup]:
            for forbidden in ["continue-on-error", "self-hosted", "pull_request_target", "cache-hit"]:
                self.assertNotIn(forbidden, workflow)
            for line in workflow.splitlines():
                if "uses:" in line and "uses: ./" not in line:
                    self.assertRegex(line, r"uses: [a-zA-Z0-9/-]+@[0-9a-f]{40} # v")

    def test_concurrency_does_not_share_a_group_across_main_runs(self):
        text = (Path(__file__).resolve().parent.parent / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        group = "github.event_name == 'pull_request' && format('pr-{0}', github.event.pull_request.number) || format('run-{0}', github.run_id)"
        self.assertIn("group: module-engine-ci-${{ github.workflow }}-${{ " + group + " }}", text)
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", text)
        # GitHub keeps one pending run per group. Exercise both the running
        # and pending decisions for three arrivals in the same workflow.
        for event, expected in (("push", []), ("pull_request", [2, 1])):
            groups, cancelled = {}, []
            for run in (1, 2, 3):
                key = "pr-42" if event == "pull_request" else f"run-{run}"
                active, pending = groups.get(key, (None, None))
                if pending is not None:
                    cancelled.append(pending)
                if active is not None and event == "pull_request" and active not in cancelled:
                    cancelled.append(active)
                groups[key] = (active, run) if active else (run, None)
            self.assertCountEqual(cancelled, expected)


class PackagePinRouteTests(unittest.TestCase):
    doc = "docs/a.md"
    site = "site/map.html"
    plan_script = "scripts/ci_plan.py"
    test_script = "scripts/test_ci.py"
    code = "scripts/verify.py"

    def route(self, writes, edit_manifest, field="backend_files", profile="full", executable=None,
              extra_pins=(), stale_base_pin=None, deletes=()):
        def git(*args):
            return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()

        def commit(executable=None):
            git("add", "--all")
            if executable:
                git("update-index", "--chmod=+x", executable)
            git("-c", "user.name=CI Fixture", "-c", "user.email=fixture@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")
            return git("rev-parse", "HEAD")

        def update_pins(manifest, paths):
            for path in paths:
                manifest[field][path] = hashlib.sha256(Path(path).read_bytes()).hexdigest()

        with ExitStack() as fixture:
            directory = fixture.enter_context(tempfile.TemporaryDirectory())
            fixture.callback(os.chdir, Path.cwd())
            os.chdir(directory)
            git("init", "-q")
            git("config", "core.autocrlf", "false")
            initial_paths = (self.doc, self.site, self.plan_script, self.test_script, self.code, *extra_pins)
            for path in initial_paths:
                Path(path).parent.mkdir(parents=True, exist_ok=True)
                Path(path).write_bytes(b"old\n")
            manifest = {"schema_version": 1, "engine_version": "0.4.0", "profile": profile, "files": {},
                        "module_sources": {}, "blueprint_hash": None,
                        "backend_files": {}}
            update_pins(manifest, initial_paths)
            if stale_base_pin:
                manifest[field][stale_base_pin] = "0" * 64
            manifest_path = Path(ci_plan.PACKAGE_MANIFEST)
            manifest_path.write_bytes(json.dumps(manifest).encode())
            base = commit()
            for path in deletes:
                Path(path).unlink()
            for path in writes:
                Path(path).parent.mkdir(parents=True, exist_ok=True)
                Path(path).write_bytes(b"new\r\n")
            if edit_manifest is not None:
                for path in deletes:
                    del manifest[field][path]
                update_pins(manifest, writes)
                payload = edit_manifest(manifest, manifest[field])
                manifest_path.write_bytes((payload if payload is not None else json.dumps(manifest)).encode())
            head = commit(executable)
            for path in writes:
                Path(path).write_bytes(b"uncommitted\n")
            manifest_path.write_bytes(b"not json in the working tree")
            return ci_plan.plan(base, head)["route"]

    def test_verified_blob_pins_keep_light_routes(self):
        for paths, expected in (((self.doc,), "docs"), ((self.doc, self.site), "site"),
                                ((self.plan_script, self.test_script, self.doc), "policy")):
            with self.subTest(paths=paths, expected=expected):
                self.assertEqual(self.route(paths, lambda *_: None), expected)
                self.assertEqual(self.route(paths, lambda *_: None, profile="team"), "code")
        self.assertEqual(self.route((self.doc,), lambda manifest, _: manifest.update(sdk_files={})), "code")
        text_paths = ("README.md", "AGENTS.md", "examples/crate-garden/README.ru.md")
        self.assertEqual(self.route(text_paths, lambda *_: None, extra_pins=text_paths), "docs")
        self.assertEqual(self.route((self.doc,), lambda *_: None, stale_base_pin=self.doc), "docs")

    def test_full_document_inventory_add_delete_and_rename(self):
        added = "docs/ru/new page.markdown"
        for writes, deletes in [((added,), ()), ((), (self.doc,)), ((added,), (self.doc,))]:
            with self.subTest(writes=writes, deletes=deletes):
                self.assertEqual(self.route(writes, lambda *_: None, deletes=deletes), "docs")
                self.assertEqual(self.route(writes, None, deletes=deletes), "code")

    def test_inventory_membership_requires_matching_regular_blobs_in_full_backend(self):
        added = "docs/new.md"
        keep = lambda *_: None
        self.assertEqual(self.route((added,), keep, executable=added), "code")
        self.assertEqual(self.route((added,), keep, field="files"), "code")
        self.assertEqual(self.route((added,), keep, profile="team"), "code")
        self.assertEqual(self.route((added, self.code), keep), "code")
        self.assertEqual(self.route((added,), lambda _, pins: pins.update({added: "0" * 64})), "code")
        def omit_added_pin(_, pins):
            del pins[added]

        self.assertEqual(self.route((added, self.doc), omit_added_pin), "code")
        self.assertEqual(self.route((), keep, deletes=(self.doc,), stale_base_pin=self.doc), "code")
        for path in ("site/new.html", "scripts/new.py", "docs/target/excluded.md"):
            with self.subTest(path=path):
                self.assertEqual(self.route((path,), keep), "code")

    def test_other_changes_and_unverified_pins_require_code_checks(self):
        no_op = lambda *_: None
        cases = [
            ((self.doc, self.code), no_op, {}),
            ((self.plan_script, self.code), no_op, {}),
            ((self.doc,), no_op, {"profile": "team"}),
            ((self.doc,), no_op, {"executable": self.doc}),
            ((self.doc,), lambda manifest, _: manifest.update(engine_version="0.4.1"), {}),
            ((self.doc,), lambda manifest, _: manifest.update(schema_version=2), {}),
            ((self.doc,), lambda manifest, _: manifest.update(unknown=[]), {}),
            ((self.doc,), lambda manifest, _: json.dumps(manifest)[:-1] + ', "files": {}}', {}),
            ((self.doc,), lambda _, pins: pins.update({self.doc: "0" * 64}), {}),
            ((self.doc,), lambda _, pins: pins.update({self.doc: "invalid"}), {}),
            ((self.doc,), lambda _, pins: pins.update({self.site: "0" * 64}), {}),
            ((self.doc,), lambda _, pins: pins.update({"docs/new.md": "0" * 64}), {}),
            ((self.doc,), lambda _, pins: (pins.pop(self.site), None)[1], {}),
            ((self.doc,), lambda *_: "{", {}),
            ((self.plan_script,), None, {}),
        ]
        for index, (paths, edit, options) in enumerate(cases):
            with self.subTest(case=index):
                self.assertEqual(self.route(paths, edit, **options), "code")
        self.assertEqual(self.route((self.doc,), no_op, executable=ci_plan.PACKAGE_MANIFEST), "code")
        self.assertEqual(self.route(("scripts/other.py",), no_op, extra_pins=("scripts/other.py",)), "code")


class EditorLoaderTests(unittest.TestCase):
    def setUp(self):
        self.base = {
            "GITHUB_WORKSPACE": "/repo", "CARGO_TARGET_DIR": "/work/target",
            "MODULE_ENGINE_DXC": "/repo/.tools/ci-dxc/bin/dxc",
            "LD_LIBRARY_PATH": "/repo/.tools/ci-dxc/lib", "GITHUB_ACTIONS": "true", "RUNNER_ARCH": "X64",
        }

    def test_uses_only_the_original_pinned_ci_loader_and_selected_toolchain(self):
        with patch.object(ci_editor_loader, "SCRIPT", "/repo/scripts/ci_editor_loader.py"), \
                patch.object(ci_editor_loader, "ROOT", "/repo"), \
                patch.object(ci_editor_loader.sys, "platform", "linux"), \
                patch.object(ci_editor_loader.sys, "executable", "/usr/bin/python"), \
                patch.object(ci_editor_loader.subprocess, "check_output", return_value="/rust\n/native\n") as query:
            for override in ({"GITHUB_ACTIONS": "false"}, {"LD_LIBRARY_PATH": "/extra"},
                             {"MODULE_ENGINE_DXC": "/other"}, {"RUNNER_ARCH": "ARM64"},
                             {ci_editor_loader.RUNNER: "another-runner"}, {"CARGO_TARGET_DIR": "relative"}):
                env = {**self.base, **override}
                self.assertIs(ci_editor_loader.nextest_env(env), env)
            query.assert_not_called()
            with patch.object(ci_editor_loader.sys, "platform", "win32"):
                self.assertIs(ci_editor_loader.nextest_env(self.base), self.base)
            launch = ci_editor_loader.nextest_env(self.base)
            self.assertNotIn(ci_editor_loader.RUNNER, self.base)
            self.assertEqual(launch[ci_editor_loader.RUNNER].split(),
                             ["/usr/bin/python", "-I", "-S", "/repo/scripts/ci_editor_loader.py",
                              "/rust/lib", "/native"])
            query.assert_called_once()
            query.return_value = "/rust with spaces\n/native\n"
            self.assertIs(ci_editor_loader.nextest_env(self.base), self.base)

    def test_preserves_foreign_paths_lists_and_other_binaries(self):
        dxc = self.base["LD_LIBRARY_PATH"]
        paths = "/work/target/debug:/work/target/debug/deps:/rust/lib:/native:" + dxc
        ready = {**self.base, "LD_LIBRARY_PATH": paths, ci_editor_loader.RUNNER: "outer",
                 "NEXTEST_BINARY_ID": ci_editor_loader.EDITOR, "NEXTEST_TEST_NAME": "actual"}
        for override in ({"NEXTEST_BINARY_ID": "module-engine-jobs"}, {"NEXTEST_TEST_NAME": ""},
                         {"LD_LIBRARY_PATH": paths + ":/foreign"}, {"LD_LIBRARY_PATH": paths + ":"},
                         {"LD_LIBRARY_PATH": paths + ":" + dxc}, {"LD_LIBRARY_PATH": "/native"}):
            env = {**ready, **override}
            expected = env.copy()
            del expected[ci_editor_loader.RUNNER]
            ci_editor_loader.restore(env, "/rust/lib", "/native")
            self.assertEqual(env, expected)
        self.assertEqual(ci_editor_loader.restore(ready, "/rust/lib", "/native"), "dxc")
        self.assertEqual(ready["LD_LIBRARY_PATH"], dxc)
        self.assertNotIn(ci_editor_loader.RUNNER, ready)

    def test_runner_executes_the_original_binary_with_exact_arguments(self):
        command = ["/bin/test binary", "--exact", "a test", "--nocapture"]
        with patch.object(ci_editor_loader.sys, "argv", ["runner", "/lib", "/native", *command]), \
                patch.object(os, "environ", {ci_editor_loader.RUNNER: "outer"}), \
                patch.object(os, "execv") as execute:
            ci_editor_loader.main()
            self.assertNotIn(ci_editor_loader.RUNNER, os.environ)
            execute.assert_called_once_with(command[0], command)


class WorkspaceReportingTests(unittest.TestCase):
    def test_nextest_counts_cases_and_verifies_captured_output(self):
        xml = """<testsuites><testsuite name="crate::integration">
        <testcase name="ran"/>
        <testcase name="no_gpu"><system-err>MODULEENGINE_TEST_SKIPno_gpuVulkan: No loader</system-err></testcase>
        <testcase name="ignored"><skipped/></testcase>
        <testcase name="failed"><failure/></testcase>
        </testsuite></testsuites>"""
        counts, executed = ci_workspace_tests.report([], {"id": "crate"})
        ci_workspace_tests.nextest_results(io.StringIO(xml), counts, executed)
        self.assertEqual(executed, {("crate", "ran")})
        self.assertEqual(counts["crate"], {"passed": 1, "failed": 1, "ignored": 1,
                                         "capability_skips": {"no_gpu": "Vulkan: No loader"}})
        for invalid in [xml.replace("SKIPno_gpu", "SKIPno_gpu_child"), xml.replace("SKIPno_gpu", "SKIPother"), xml.replace("crate::", "unknown::"), "<testsuites/>",
                        xml.replace("MODULEENGINE_TEST_SKIP", "Vulkan validation ERROR:")]:
            with self.assertRaises(ci_workspace_tests.VerificationError):
                ci_workspace_tests.nextest_results(io.StringIO(invalid), counts, executed)

    def test_sums_unit_and_doc_results_and_distinguishes_capability_skips(self):
        artifact = {"reason": "compiler-artifact", "package_id": "crate#test",
                    "executable": "/target/debug/deps/test-123",
                    "profile": {"test": True}, "target": {"kind": ["lib"], "name": "test"}}
        log = [
            json.dumps(artifact), "     Running unittests src/lib.rs (/target/debug/deps/test-123)",
            "test works ... Vulkan debug: validation layer unavailable",
            "Vulkan debug named DEVICE: fixture", "ok",
            "test needs_gpu ... ok", "test failed_again ... FAILED", "test ignored ... ignored",
            "successes:", "---- works stdout ----", "running 1 test", "test child_case ... ok",
            "test result: ok. 1 passed; 0 failed; 0 ignored;", "---- needs_gpu stdout ----",
            "MODULEENGINE_TEST_SKIP\tneeds_gpu\tVulkan: no loader",
            "test result: FAILED. 2 passed; 1 failed; 1 ignored;",
            "   Doc-tests test", "test doc_example ... ok",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored;",
        ]
        counts, executed = ci_workspace_tests.report(log, {"crate#test": "crate"})
        self.assertEqual(counts["crate"], {"passed": 2, "failed": 2, "ignored": 1,
                                          "capability_skips": {"needs_gpu": "Vulkan: no loader"}})
        self.assertEqual(executed, {("crate", "works"), ("crate", "doc_example")})

    def test_missing_cargo_attribution_cannot_turn_into_a_green_report(self):
        with self.assertRaisesRegex(ci_workspace_tests.VerificationError, "No Cargo package"):
            ci_workspace_tests.report(["test result: ok. 1 passed; 0 failed; 0 ignored;"], {})

    def test_cross_feature_leaks_cannot_become_expected_providers(self):
        roles = ("g1", "arpg")
        deps = [{"name": name, "kind": None, "optional": True} for name in ("new-g1", "new-arpg")]
        declarations = {"g1": ["dep:new-g1"], "arpg": ["dep:new-arpg"]}
        products = [dict(id=name, name=name, features=declarations.copy(), dependencies=deps)
                    for name in (subsets.EDITOR, subsets.PLAYER)]
        products[1]["features"].update(audio=["dep:kira"], persistence=[])
        products[1]["dependencies"] = [*deps, {"name": "kira", "kind": None, "optional": True}]
        providers = [dict(id=d["name"], name=d["name"], features={}, dependencies=[]) for d in deps]
        entries = products + providers
        data = {"packages": entries, "workspace_members": [entry["id"] for entry in entries]}
        controlled = {subsets.EDITOR: roles, subsets.PLAYER: (*roles, "audio", "persistence")}
        with patch.object(subsets, "GAMES", roles), patch.object(subsets, "CONTROLLED", controlled):
            _, _, allowed = subsets.product_policy(data)
            self.assertEqual(allowed, {("new-g1", None), ("new-arpg", None)})
            products[1]["features"]["g1"] = ["dep:new-g1", "arpg"]
            with self.assertRaisesRegex(subsets.VerificationError, "new-arpg to both features arpg and g1"):
                subsets.product_policy(data)
            products[1]["features"]["g1"] = declarations["g1"]
            products[1]["features"]["audio"].append("persistence")
            with self.assertRaisesRegex(subsets.VerificationError, "player/persistence to both features audio and persistence"):
                subsets.product_policy(data)


    def test_subset_exclusions_follow_aliased_cargo_metadata_and_selected_features(self):
        product = subsets.PLAYER
        packages = {
            product: {"features": {"puzzle": ["dep:game"], "persistence": ["services/persistence"]},
                      "dependencies": [
                          {"name": "new-game-id", "rename": "game", "kind": None, "optional": True},
                          {"name": "host-services", "rename": "services", "kind": None, "optional": False},
                          {"name": "unrelated-fixture", "rename": "game", "kind": "dev", "optional": True}]},
            "new-game-id": {"features": {}, "dependencies": []},
            "host-services": {"features": {"persistence": []}, "dependencies": []},
        }
        features = {product: {feature: subsets.feature_members(packages, product, feature)
                              for feature in ("puzzle", "persistence")}}
        games = {("new-game-id", None), ("editor-only-arpg-fixture", None)}
        base = "module-engine-player v0.4.0|\nhost-services v0.4.0|\n"
        subsets.audit_tree(subsets.PLAYER_MINIMAL, base, features, games)
        for leak in ("new-game-id v0.4.0|", "editor-only-arpg-fixture v0.4.0|",
                     "host-services v0.4.0|persistence"):
            with self.subTest(leak=leak), self.assertRaisesRegex(subsets.VerificationError, "excluded dependencies"):
                subsets.audit_tree(subsets.PLAYER_MINIMAL, base + leak, features, games)
        puzzle = subsets.Case("player-puzzle", product, ("puzzle",))
        selected = base.replace("module-engine-player v0.4.0|", "module-engine-player v0.4.0|puzzle")
        subsets.audit_tree(puzzle, selected + "new-game-id v0.4.0|", features, games)
        with self.assertRaisesRegex(subsets.VerificationError, "missing selected dependencies: new-game-id"):
            subsets.audit_tree(puzzle, selected, features, games)


class DxcRestoreTests(unittest.TestCase):
    def setUp(self):
        owned = Path(__file__).resolve().parent.parent / "work/verification-tests"
        owned.mkdir(parents=True, exist_ok=True)
        self.temporary = tempfile.TemporaryDirectory(prefix="ci-dxc-", dir=owned)
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        self.assertTrue(self.root.is_relative_to(owned.resolve()))
        (self.root / "scripts").mkdir()
        self.archive = self.root / "source.tar.gz"

    def fixture(self, member="bin/dxc", payload=b"pinned compiler"):
        with tarfile.open(self.archive, "w:gz") as stream:
            info = tarfile.TarInfo(member)
            info.size = len(payload)
            stream.addfile(info, io.BytesIO(payload))
        pin = {"dxc": {"url": "https://example.invalid/fixture", "sha256": ci_linux_dxc.sha256(self.archive),
                       "files": {"tools/dxc/bin/dxc": hashlib.sha256(payload).hexdigest()}}}
        (self.root / "scripts/linux-toolchain.json").write_text(json.dumps(pin), encoding="utf-8")
        return pin

    def download(self, _url, destination):
        shutil.copyfile(self.archive, destination)

    def test_archive_and_file_pins_and_no_existing_destination_overwrite(self):
        self.fixture()
        ci_linux_dxc.restore(self.root, self.download)
        self.assertEqual((self.root / ".tools/ci-dxc/bin/dxc").read_bytes(), b"pinned compiler")
        with self.assertRaises(FileExistsError):
            ci_linux_dxc.restore(self.root, self.download)

    def test_corrupt_archive_fails_before_extracting(self):
        self.fixture()
        self.archive.write_bytes(b"tampered")
        with self.assertRaisesRegex(ValueError, "archive checksum"):
            ci_linux_dxc.restore(self.root, self.download)
        self.assertFalse((self.root / ".tools/ci-dxc/bin/dxc").exists())

    def test_corrupt_component_and_tar_traversal_are_rejected(self):
        pin = self.fixture()
        pin["dxc"]["files"]["tools/dxc/bin/dxc"] = "0" * 64
        (self.root / "scripts/linux-toolchain.json").write_text(json.dumps(pin), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "component checksum"):
            ci_linux_dxc.restore(self.root, self.download)
        # Separate owned root so rejection cannot be caused by the existing destination.
        nested = self.root / "traversal"
        (nested / "scripts").mkdir(parents=True)
        pin = self.fixture(member="../outside.txt")
        (nested / "scripts/linux-toolchain.json").write_text(json.dumps(pin), encoding="utf-8")
        with self.assertRaises(tarfile.FilterError):
            ci_linux_dxc.restore(nested, self.download)
        self.assertFalse((nested / ".tools/outside.txt").exists())


if __name__ == "__main__":
    unittest.main()

<a id="ci-moduleengine"></a>

# ModuleEngine CI

[English](ci.md) | [Русский](ru/ci.md) | [Documentation](README.md)

Code PRs get formatting, static analysis and selected CPU contracts on Ubuntu.
The final merge group of a stage runs the full Windows and Linux matrix.
The push to `main` checks the resulting files without repeating the build.
The required GitHub status remains **CI required**. Desktop interaction,
hardware performance and release acceptance have their own checks.

<a id="что-выполняется"></a>

## What Runs

The [workflow](../.github/workflows/ci.yml) has no event-level path filter.
[Planning](../scripts/ci_plan.py) compares the event base with the checked-out
commit. The [path table](../.github/ci-routes.json) uses the first matching
rule. Every tracked file needs a rule. Keep generated `work/` and `outputs/`
outside Git.

| Event | Route | Work in addition to planning, documentation and the required status |
| --- | --- | --- |
| Code PR, including a stage proposal | `quick` | Two parallel Ubuntu jobs for lint and affected contracts |
| Ordinary merge group with code | `quick` | Repeat the fast checks on the actual candidate, including changes from a moving base |
| PR or ordinary group with only documentation or site files | `docs`, `site` | No Rust builds |
| Edits confined to the planner or its unit tests with verified pins and optional docs/site | `policy` | Planner tests |
| Group changing [the stage key](../.github/ci-stage) | `stage` | The complete matrix including both Linux delivery scenarios |
| Push to `main` | `receipt` | Source inventory and documentation only. Verify that the accepted SHA matches the passing group. |
| Manual dispatch | `stage` | Full matrix on the chosen revision, including both delivery scenarios |

These light routes accept a companion `.module-engine-package.json` update only for SHA-256 pins
in `sdk_files` or Full's `backend_files`. Every updated pin must refer to a regular file changed in
the same light diff. Edits use the SHA-256 of the new Git blob and can repair a stale base pin.
Full's `backend_files` also accepts added or deleted paths for packaged Markdown on the docs route.
The added pin must match the new blob. The removed pin must match the old blob. A move verifies both
paths, including moves with edits. An omitted inventory change, an unrelated key, a change in SDK
membership or other package metadata, or an executable or symlink requires code checks.
An empty or unknown diff also takes the code path. A missing or invalid PR
or queue base fails planning. Initial pushes take the receipt route.

<a id="stage-boundary"></a>

### Closing a stage

Include a new identifier in [`.github/ci-stage`](../.github/ci-stage) in the final PR
of a stage. Use a single regular line with an LF, 1–64 lowercase ASCII letters,
digits or hyphens, starting with a letter or digit. A deletion, symlink or
invalid key fails planning. Leave this file alone in an ordinary PR.
A title or label cannot close a stage. Changing this file on a PR keeps the
PR checks fast. The protected queue builds the complete candidate with its
actual base and the new key. Confirm the full run and the exact merged commit
before marking the stage complete. If no key changed, a quick merge does
not establish stage acceptance. A manual full run can check a specific SHA.

For a chain of dependent changes, keep its commits in one integration PR.
Review the combined diff, include every dependent change and exclude
unrelated work. If the candidate changes, recheck the new version.
Independent development can continue during the full run. A failure blocks
the affected stage until it is resolved.

### Fast code checks

The lint job checks workspace and Native Garden formatting, strict Clippy
for all workspace targets with all features, package declarations, licenses
and Python tooling tests. The second Ubuntu job prints and runs the
[affected CPU contracts](verification.md#affected-contracts) against the same
event base. It includes Core and Project and selects additional tests by
source location. Cross-cutting, unrecognized or irregular changes take the
broad CPU set. Release builds, the complete workspace suite, offscreen GPU
tests and game deliveries run at the stage boundary.

`Documentation and site checks` is a few-minute Linux job that runs on every route. It runs the
generator and Node model tests from `site/`, checks [roadmap EN/RU consistency](roadmap-map.md),
and builds both HTML pages. The
standalone Roadmap map workflow still checks Chromium and publishes Pages.

Planning runs [check_doc_links.py](../scripts/check_doc_links.py) on every route.
Relative documentation paths must resolve in the committed Git tree. The
check rejects absolute local paths and links into `outputs/` or `work/`.
Keep compact evidence in tracked files such as the [R2.4 receipt](evidence/r24/README.md).

An updated PR cancels its obsolete active run and replaces any pending run in
the same PR group. Each push to `main`, merge-queue event, and manual run has
its own group keyed by run ID. A second merge can start before the first
finishes and cannot cancel or replace its run.

The `stage` route requires both platforms, including native and package checks.

| Runner | Stage matrix | Additional mandatory jobs |
| --- | --- | --- |
| `windows-2025` | Workspace, minimal Player, Python unit checks, [license policy](licensing.md#third-party-code), `contracts`, `clippy`, feature subsets | `native-tools` and `package` |
| `ubuntu-24.04` | Workspace on Mesa lavapipe with pinned DXC, exact no-DXC check, minimal Player, Python unit checks, [license policy](licensing.md#third-party-code), `contracts`, `clippy`, feature subsets | `native` on Mesa lavapipe and `package` |

### Delivery checks on Linux

Every full stage run exercises both delivery scenarios, even when the
last commit only changed the stage key. They run inside the Linux matrix.

- **Release** runs the [delivery test](../scripts/ci_team_delivery.py).
  The default Editor seals a
  Full package with two prebuilt G1 variants, with and without glTF animation.
  Both include audio because Crate Garden requires its eight cues. Full exports
  a Team package without Custom code. The test verifies both binaries and their
  hashes. The moved Team must export its pinned
  Player without Cargo on the search path. A second move precedes a 960×540
  offscreen frame on lavapipe, a one-move win and a restart of the process with
  the winning profile. Separate profiles exercise both save modes. The Release
  artifact keeps the PNG and a summary of checksums under `team-delivery/`.
  This transfer checks the frame size. A separate [two-project check](engine-profiles.md#two-games)
  compares pixels across fresh exports using the
  [frame example](../crates/player/examples/garden_frame.rs).
  Its six images and checksums go to `team-delivery/pair/`. The job
  [builds a one-executable ZIP](../examples/native-game/README.md#ship-one-executable),
  checks it from a new location without build tools on PATH and confirms that
  changing a WAV without changing its size causes rejection. The receipt is
  `team-delivery/native.json`.
- **Player** exercises the external counter template across SDK changes.
  A [pinned older game](external-sdk.md#sdk-upgrade-check)
  is built with its own SDK, the current SDK and its original SDK again.
  A stale pin must fail before either switch.

These checks leave out Team consent to run Custom code, actual window input,
sound output, GPU hardware and clean Windows acceptance.

Every Rust job fetches locked dependencies. The workspace job runs the regular tests
with pinned cargo-nextest and the doc-tests with Cargo. It combines Nextest JUnit
results with doc-test counts and records capability skip reasons for each package.
Any ordinary test failure or a missing Custom SDK cache fails the job.
On Linux, the migration and Vulkan allocation-recovery tests and the Editor
tests for initial Scene preparation and Rust recovery and Apply with Game
hidden must pass without a skip in the workspace run. The Scene test uses a
native renderer without compiling gameplay code. The Rust test gives each of
the three compiler requests its own deadline. The preceding exact Vulkan check
runs with Mesa and no DXC and requires one test and its explicit DXC skip reason.
The [worker lifecycle and timeout](game-worker.md) cases must also execute on Linux.
A capability skip in either case fails the workspace job.

In the hosted x64 Linux workspace, [Nextest](https://nexte.st/docs/configuration/env-vars/)
adds library search paths to the DXC directory set by the job. Custom treats the
extra paths as an unsupported build environment and compiles in a fresh target.
A [target runner](https://nexte.st/docs/features/target-runners/) restores the original
DXC-only path for Editor test executions when all additions match the selected
Rust library paths or Cargo's debug and deps directories. Unknown paths stay
intact. The job reports counts from JUnit. The runner preserves the binary,
arguments and exit status. It leaves discovery, other test environments, the
separate no-DXC check and doc-tests unchanged. All SDK freshness checks and
the separate export compilation still apply.

The minimal Player is built and tested in separate Cargo invocations with
`-p module-engine-player --no-default-features`. Its normal and build dependency
graph must exclude game packages and Vulkan. The Player's test-only Two Arenas
fixture is outside that graph.

In both Player jobs, a separate [external SDK consumer](external-sdk.md)
builds from a committed SDK and template outside the engine workspace. The
check rejects a changed SDK, builds and tests the project with its delivered
tools, seals the eight-file game, relocates its development inputs and runs
120 headless ticks. It checks the project identity and observed counter.
This step uses the existing Cargo cache and needs no display or GPU.

The feature subsets job builds each of G1, Puzzle and ARPG on its own for
Editor and Player, the three Editor profiles, and a headless Player in all
eight combinations of audio, persistence and Rapier. It also builds a Player
with the glTF pose provider. Each built Editor reports its installed renderer,
host services, physics system, pose solvers and templates for verification.
The Release job also builds `authoring-min` with default features disabled.
Cargo metadata identifies the declared providers and feature endpoints and
rejects overlap between independently selectable groups. CI checks them against Cargo's
normal and build dependency tree for the native target, then builds and
hashes the resulting executable. The profile reports each case and its time.
Planning fails if the build step is unavailable on either CI platform.

The stage matrix plans and runs `clippy` separately on both platforms. On the pinned
native target it runs `--workspace --all-targets --all-features` and then
`--release -p module-engine-editor --bins` with the default features. Both
offline, locked runs pass `-D warnings`.
The workspace tests enable `verification` and run a real `--self-check`.
A separate `cargo test --offline --locked --release -p module-engine-editor --test verification_cli`
checks the feature requirement in the default build.
The launcher resolves `{native_host}` from the actual verbose Rust toolchain output
and rejects a release/target mismatch with the platform manifest before Cargo metadata.
Clippy does not run formatting, tests, or runtime scenarios; `contracts` still checks
formatting exactly once. A workflow change requires new hosted results for its own SHA.

`native-tools` comprises three existing checks of native linker/cache/executable
spellings without GPU or UI. This is part of `native`, not a replacement for its two GameUI tests.
Linux full `native` runs offscreen tests with software Vulkan, without a desktop
session. Windows GPU native acceptance remains a targeted local route.
Successful CI does not confirm hardware Linux, strict 60 FPS, cold-start, or
interactive desktop acceptance. `package` uses minimal Cargo fixtures,
not a real game export. Linux CI passes `--require-capabilities` so missing Vulkan or DXC fails the required offscreen check.

Each platform in the stage matrix runs separate workspace, default Release Editor
build and CLI test, Clippy, contracts, minimal Player, feature subsets, native and
package jobs. Each job gets its own hosted VM and TEMP. GPU and native tests
within a job run serially. Windows places Cargo products on a Dev Drive.
The release job also builds the Editor with `--no-default-features` and rejects game crates in its normal or build dependency tree.
Top-level workspace builds use rust-lld on Windows and lld on Linux. Release Editor,
Clippy and minimal Player invocations set the fast linker and `CARGO_PROFILE_DEV_DEBUG=0`.
The native and Custom SDK proofs retain their audited compiler environment.
Rust version/native target come from the existing Windows/Linux manifests.
Before the offline launcher, CI explicitly installs pinned Rust with the `rustfmt` and `clippy` components and runs
`cargo fetch --locked`. The Linux matrix installs system link libraries and Mesa,
then restores DXC using the archive and file hashes in `scripts/linux-toolchain.json`.
The test environment uses the pinned DXC library directory as its sole
`LD_LIBRARY_PATH` entry so the Custom SDK reuse checks can verify its contents.
An installation, fetch, compilation, or test failure fails CI, without a fallback version.

The launcher uses a short checkout-local `.work/v/<run-token>` and records
its resolved path in the report. The first Windows hosted run found LNK1181 in a nested
snapshot fixture with a long TEMP; the test and its criteria were preserved. Cargo hides the exact name
of the problematic object, so path length is a testable hypothesis,
and confirming the fix requires a new successful `package` on hosted Windows.

Reports and command logs from `outputs/verification` are published as an artifact for
each platform even after failure; if verification did not start, the GitHub job log
contains the preparation error. Retention is 14 days. Full source/artifact hashes and
scope remain in the launcher's normal `result.json`. The jobs share a dependency cache for each OS. Reports are named by suite,
OS and attempt.
[Measurement and cache boundaries](build-verification-performance.md) define compatible
keys and how to assess total hosted time, including restore/save costs.

<a id="включение-обязательности"></a>

## Making CI Required

The workflow file itself does not change GitHub branch protection. After the
workflow appears in the target GitHub repository and the first successful PR/push run:

1. Enable a PR requirement before merging in the ruleset/protected branch.
2. Add the required status check **`CI required`**, source GitHub Actions.
3. Check a test failure in a separate PR: a failed prerequisite must block
   `CI required`. A new PR version must pass again; the old SHA is insufficient.

The aggregate uses `if: always()` and computes the expected route again from
the checked-out commit, event and base. The planner output must match exactly.
Every selected job must succeed. Other jobs must be skipped. Missing jobs
and failed or cancelled prerequisites fail the aggregate. The stage matrix
requires both operating systems and all feature subsets. The
[registry](../scripts/verification.json) defines the job list and conditions.
After editing the job table, run `python scripts/ci_plan.py --sync-workflow`
to update GitHub's static `required.needs` list. Planning and the required check
both fail if the checked-in list differs from the registry or a native job
cuts a platform from the shared matrix or masks its failures.
If branch protection/ruleset has not yet been
applied, CI provides a signal but does not technically prohibit merging. Enabling the rule
requires a known repository and appropriate permissions; local unit checks
do not prove execution of GitHub Actions.

The workflow token has only `contents: read`; checkout does not persist credentials.
There are no secrets, `pull_request_target`, privileged PR execution, or
unprepared self-hosted jobs. All external actions are pinned to full commit SHAs.
Fresh CI tools are downloaded only inside an explicitly started hosted job.

[ModuleEngine/ModuleEngine](https://github.com/ModuleEngine/ModuleEngine)
requires a PR, a merge queue, resolution of review discussions and
**`CI required` from GitHub Actions app ID 15368** on `main`. Force pushes and
branch deletion are prohibited. The ruleset requires no human approvals.
An independent AI review does not provide a GitHub account approval.
In [service PR #2](https://github.com/ModuleEngine/ModuleEngine/pull/2), an invalid base SHA
caused planning failure, a skipped matrix, and failed aggregate; GitHub showed
`mergeable_state=blocked`. The PR was closed without merging. This proves prerequisite
failure, not a separate artificial Rust-test failure. Actual results
for each version must be checked in its [CI run](https://github.com/ModuleEngine/ModuleEngine/actions).

<a id="источники-проверок"></a>

## Verification sources

Git checkouts use the commit IDs in the current history. Historical reports keep
the IDs of the inputs actually measured. A link to the corresponding revision in
the current history does not transfer the measurement to that revision.

The [workspace pilot report](../scripts/ci_workspace_pilot_report.py) checks
each commit and tree as a pair. Use `--archived` only to read a complete set of
pre-migration results. The report labels the selected history in `source_history`
and rejects mixed sets. Neither mode grants acceptance.

The [Player provenance check](../scripts/queue/player_report_provenance.py)
builds both Editors from their selected commits and exports each Player again.
Previously saved executables and packages remain evidence for their original runs.

<a id="локальная-проверка-политики"></a>

## Local Policy Verification

```sh
python -B -m unittest discover -s scripts -p 'test_*.py' -v
python scripts/ci_plan.py --base <full-base-SHA> --event pull_request
python scripts/ci_plan.py --base <full-base-SHA> --event merge_group
python scripts/verify.py --affected-since <full-base-SHA> --plan
python scripts/verify.py --profile clippy --plan
python scripts/verify.py --profile clippy
python scripts/verify.py --profile native-tools --plan
python scripts/verify.py --profile feature-subsets --plan
```

Policy fixtures check path selection, safe Git argv, and aggregate rejection on
error/skip/cancel. This is not hosted CI acceptance. A changed workflow must be checked
in GitHub, including fresh dependency restoration on both systems.

References: [required checks and skipped jobs](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-required-status-checks),
[minimal permissions and SHA pins](https://docs.github.com/en/actions/reference/security/secure-use),
[hosted runner images](https://github.com/actions/runner-images).

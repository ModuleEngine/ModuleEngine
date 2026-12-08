# Contributing to ModuleEngine

[English](CONTRIBUTING.md) | [Русский](ru/CONTRIBUTING.md) | [Documentation](README.md)

## Build and check a change

Follow the [quick start](README.md#quick-start) to configure the pinned toolchain and run Editor. For a standalone build from the repository root, use `cargo build --locked -p module-engine-editor`. See the [Linux guide](linux-support.md) for host dependencies.

Preview the checks before running them. On Windows, with the toolchain and a compatible Python configured:

~~~powershell
.\verify.ps1 -Profile quick -Plan
.\verify.ps1 -Profile quick
.\verify.ps1 -Profile contracts -Plan
.\verify.ps1 -Profile contracts
~~~

On Linux, use `./verify.sh --profile quick --plan` and `./verify.sh --profile quick`, or select `contracts` for the relevant engine contracts. See [verification profiles](verification.md#profiles) for scope and prerequisites.

## Documentation and pull requests

- Update the English and Russian pages together. Keep the language links, relative paths and public anchors working. After committing, run `python scripts/check_doc_links.py`.
- One directory uses one [CI route](ci.md). Check the route when adding files. Use the [documentation index](README.md) to decide where new material belongs.
- Open a PR describing the change, its scope and the checks you ran. Report failures and unverified parts. Use [independent review](review.md) for substantial changes and [repository instructions](../AGENTS.md) for agent work.

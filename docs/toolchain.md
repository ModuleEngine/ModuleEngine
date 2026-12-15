# Pinned Windows tools

[English](toolchain.md) | [Русский](ru/toolchain.md) | [Documentation](README.md)

Bootstrap checks Python before probing or restoring tools. Use Python 3.9.17
or newer with `tarfile.data_filter`. Select an interpreter with
`-Python <absolute-python.exe>` or `MODULE_ENGINE_VERIFY_PYTHON`.
See the [Python requirement](verification.md#запуск-и-окружение).

`toolchain-manifest.json` owns the Rust version and host target. Run
`./scripts/bootstrap.ps1 -Json` for a read-only doctor. Its overall `ok` requires
the pinned Rust compiler and Cargo, working rustfmt/cargo-fmt and Clippy commands
(both cargo-clippy and clippy-driver),
and the pinned DXC version/component hashes. Rustfmt and Clippy have their own
version numbering; their reported versions are checked for working tool commands,
while Rust/Cargo use the manifest's exact release. Vulkan loader presence remains
a separate observation; use the GPU self-check for device capabilities.

`./scripts/bootstrap.ps1 -Restore` also repairs missing or broken Cargo, rustfmt
and Clippy when `rustc` already matches. It installs the explicit manifest
`version-target` Rust toolchain with rustfmt and Clippy into `.tools`, then fetches
locked dependencies into `.work/cargo-home`. It does not alter the host Rust
installation. Network access is needed when pinned tools/dependencies are absent.

After portable restoration, dot-source `./.tools/env.ps1` in a new PowerShell
session. That generated wrapper loads `scripts/env.ps1`, which derives the
toolchain from the manifest and sets the project-local Rust homes. The shared
helper can also be dot-sourced directly.

Run `./scripts/test-bootstrap.ps1` for isolated regression checks. The fixture
uses PowerShell mock tools, an alternate manifest release and temporary files
under `.work`; it invokes no installed Rust/Cargo, performs no downloads and
removes its own fixture directory. It covers matching `rustc` with missing,
broken or mismatched required tools, restoration and subsequent doctor, and
manifest-driven environment selection.

The source Full manifest is checked on every CI event, including `merge_group`,
by `python scripts/check_full_pins.py`. It hashes raw Git blobs at `HEAD` for every
`files` and `backend_files` entry. Working-tree newline conversion does not affect
this check. Missing Git files and incorrect hashes fail the required CI gate.
`--revision <commit>` audits another committed tree; `--output <file>` saves the report.
Run `python -B -m unittest discover -s scripts -p test_check_full_pins.py -v` for
isolated negative scenarios.

The exact ten external DXC entries are declared in
`scripts/full-external-files.json`. Eight binary pins also match the Windows and
Linux toolchain manifests. Two download receipt hashes describe external delivery
metadata. CI checks these declarations and requires their exact backend pins.
It does not download or validate installed external bytes. The two tracked DXC
license files are checked as Git blobs. New missing files receive no implicit
DXC exemption. Actual delivery checks remain responsible for supplied tool bytes.

Historical test/build artifact cleanup is an explicit maintenance operation;
see [artifact-maintenance.md](artifact-maintenance.md). The cleanup script defaults
to a dry run, requires a native process inventory, and preserves ordinary Cargo
dependency caches. It is never a launch/build hook or an automatic purge.

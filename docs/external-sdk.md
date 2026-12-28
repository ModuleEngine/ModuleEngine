# Independent native SDK consumer

[English](external-sdk.md) | [Русский](ru/external-sdk.md) | [Documentation](README.md)

The minimal external path uses a fixed source SDK and a separate Cargo workspace.
It is source compatibility, not a stable Rust ABI. Native modules are trusted
code. Opening or copying a project does not build or execute it. Building is an
explicit developer operation and requires Rust, the platform toolchain and the
locked dependencies. Launching the resulting application requires none of them.

## Export and create

From the selected committed engine checkout, using Python 3.9 or newer:

```text
python scripts/external_sdk.py export . E:/my-counter/sdk
python scripts/external_sdk.py export-template . E:/counter-template
python scripts/external_sdk.py create E:/my-counter/sdk E:/my-counter/game my.counter E:/counter-template
python scripts/external_sdk.py verify E:/my-counter/game
```

The destination must be new. Export requires a committed `full` delivery with
valid source pins; a Team delivery cannot export the native SDK or template.
Export reads regular Git blobs from `HEAD`, including
the Cargo workspace, package sources, assets and examples; it does not copy build
outputs, local author data or executable tools. `sdk-package.json` records the
source commit, SDK identity and every delivered file hash. This first source SDK
contains the stock source packages too; it is not the final game delivery. The
external counter template is excluded from SDK files and delivered separately
with its own source commit and hash inventory. Creating a consumer validates
that inventory and never overwrites an existing destination.
The consumer is beside its own `sdk` directory and has its own `[workspace]`,
`sdk.lock.json` and `Cargo.lock`. The project ID and exact SDK package digest are
compiled into the application. A second project has independent pins and locks.

Run `verify` before every build. Do not edit installed SDK files to implement a
game. Replace a fixed SDK only as an explicit project upgrade, review the changed
SDK digest and dependency resolution, then explicitly run
`python scripts/external_sdk.py pin E:/my-counter/game <reviewed-sdk-package-sha256>`
to update this project's `sdk.lock.json`.
Changing one project's pin does not update another project. Hashes detect changed
bytes; they are not publisher signatures or a sandbox for untrusted code.

```text
cd E:/my-counter/game
cargo build --offline --release
cargo test --offline --locked --release -- --test-threads=1
```

The first build seeds dependency choices from the SDK lock and adds the new root
package to the consumer lock. Review and retain that lock. Subsequent builds use
`--locked`. If dependencies are not cached, install them through the developer's
normal trusted toolchain setup before the offline build.

## Module and sealed application

`examples/external-counter` is the consumer template. Its `sample.counter` module
owns `CounterState`, `sample.counter/state/1`, a fixed-tick rule and declared world
write access. It registers through `composition_with`; no stock native-feature
entry or Core special case names this game. The system moves its object and
publishes its portable tick count. Source changes belong in the external project.

The Player APIs `validate_package_with_composition` and
`build_package_host_with_composition` use the same supplied catalog for strict
package checking and `GameHost` execution. Existing stock APIs retain the stock
catalog. Native Cargo features still match exactly; external modules are pinned
through the ordinary module versions and state/component schema locks.

Copy the built `sample-counter-game` executable into a new game-delivery folder.
On Windows its filename ends with `.exe`. Use that executable once to create a
new adjacent content directory:

```text
sample-counter-game.exe --seal E:/my-delivery/content
sample-counter-game.exe
sample-counter-game.exe --window
```

The default command runs 120 real `GameHost` ticks, checks the game-owned state
and retains authored project bytes. `--window` runs the same system through
`Player::run_host` and the stock software renderer. Its rendering is deliberately
small; this route makes no Vulkan, frame-rate or physical-display claim. Runtime
content is resolved beside the executable, never from the current directory,
the original engine checkout or an SDK locator. The delivery consists of the
executable and `content`; it contains no Rust source, Cargo or Editor. It has no
persistence or audio service enabled. The content identity prevents accidentally
running another project's package with this executable.

`--seal` is a minimal explicit producer for this example, not a general editor
export pipeline. It only writes to a new directory and captures exact profile,
module, SDK and state-schema pins. Ordinary validation and launch never repin or
migrate data. Package file hashes remain required, including after relocation.

## Verification and limits

The queue route `external-sdk-contracts` builds two independent external consumers
from the fixed SDK and runs each from an unrelated directory with its own source
and SDK hidden. It retains logs, executable hashes, consumer lock hashes and the
sealed packages. It checks exact repeated outcomes, independent sessions,
write-access rejection with rollback, absent modules, wrong module versions and
state schemas, changed SDK fingerprints, unknown features and swapped project
identity. Negative package controls require exit code 1 and the expected
diagnostic; they recompute file hashes so simple corruption does not stand in
for semantic validation. Changing A's SDK pin must reject A and leave B valid.
The route then explicitly upgrades A to a valid reissue of the same SDK source
and external module version 1.1.0, rebuilds and launches A, compares all B source,
lock and delivery bytes and launches B again. The reissue changes package
revision, not the engine API; compatibility with newer engine code is a separate
check. Five source-only Python tests cover immutable inventories, unsafe paths,
Full/Team boundaries, independent pins and a valid explicit repin.

The route does not open windows; the delivered `--window` path needs its own
visible-window check. A successful source-only check is not evidence of Cargo
compilation, successful runtime launch, arbitrary third-party compatibility,
publisher authenticity, data migration or an Editor authoring handoff. Keep
actual queue evidence bound to the tested commit and source snapshot.

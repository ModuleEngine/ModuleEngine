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
```

The developer needs those two exports and the toolchain. The exported template
contains `sdk.py` from the audited commit and the project's `build.py`. Check
the trusted origin of both exports before running any of their tools. Use
Python 3.9 or later. The following commands run without the engine checkout.

```text
python -IB E:/counter-template/sdk.py create E:/my-counter/sdk E:/my-counter/game my.counter E:/counter-template
python -IB E:/my-counter/game/sdk.py verify E:/my-counter/game
```

Use a new destination for each export. Only a committed `full` delivery with
valid source pins can export the native SDK or template. Each command resolves
`HEAD` once and reads the same commit throughout. Staged, unstaged and
untracked changes are excluded. The SDK includes the Cargo workspace, package
sources, assets, examples and [distribution notices](licensing.md). It excludes build outputs, local author data
and executable tools. `sdk-package.json` records the
source commit, SDK identity and every delivered file hash. This first source SDK
contains the stock source packages too; it is not the final game delivery. The
external counter template is excluded from SDK files and delivered separately
with its own source commit and hash inventory. Creating a consumer validates
that inventory and never overwrites an existing destination.
The consumer is beside its own `sdk` directory and has its own `[workspace]`,
`sdk.lock.json` and `Cargo.lock`. The project ID and exact SDK package digest are
compiled into the application. A second project has independent pins and locks.

The delivered build command verifies the installed SDK before and after Cargo.
Do not edit installed SDK files to implement a game. To upgrade, replace the
SDK explicitly, review its digest and dependency resolution and run
`python -IB E:/my-counter/game/sdk.py pin E:/my-counter/game <reviewed-sdk-package-sha256>`
to update this project's `sdk.lock.json`.
Changing one project's pin leaves the other projects unchanged. Hashes detect
changes to bytes. They cannot establish publisher identity or isolate native code.

Keep the previous SDK available for rollback until the new build has passed.
Both `verify` and `pin` require a regular lock file with schema version 1,
a nonempty project ID and a 64-character lowercase hexadecimal digest. A missing
or null digest is an error. The updater flushes a temporary file in the same
directory and checks that the original bytes still match before replacing the
lock. A failed write or replacement preserves the old pin. Update a project from
one process at a time. This check cannot exclude a concurrent edit during the
final replacement or guarantee recovery after power loss.

```text
cd E:/my-counter/game
python -IB build.py first
python -IB build.py test
python -IB build.py build
```

Use `first` once with the original SDK lock. The other two commands use
`--locked`. All three run offline in Release. An optional `--target` selects a
Cargo target. Calling Cargo directly skips these SDK checks. After a failed
check, discard the candidate build. Keep the SDK and project unchanged during
the build. Checks at the boundaries cannot detect a temporary change that was
reverted during compilation.

The first build seeds dependency choices from the SDK lock and adds the new root
package to the consumer lock. Review and retain that lock. Subsequent builds use
`--locked`. If dependencies are not cached, install them through the developer's
normal trusted toolchain setup before the offline build.

## Module and sealed application

`examples/external-counter` is the consumer template. Its `sample.counter` module
owns `CounterState`, `sample.counter/state/1`, a fixed-tick rule and declared world
write access. It registers through `native_game_with`. Core and the stock
native feature list have no game-specific branch for this example. The system moves its object and
publishes its portable tick count. Source changes belong in the external project.

The game registers `sample.counter.motion` with one numeric field,
`amplitude`. The system declares that component as a read and uses the
registered `Motion` projection to set the object's horizontal position.
The game owns the type. The portable component retains its JSON, including
unknown keys. `sample-counter-pack --motion-schema` prints the installed
`ComponentSchema` and `SchemaPin` as JSON. The pin covers the owner, version
and contract hash. Reading that output requires no runtime connection.
The separate [Component Inspector](#component-inspector) accepts an editable sheet from the producer.

The Player APIs `validate_package_with_composition` and
`build_package_host_with_composition` use the same supplied catalog for strict
package checking and `GameHost` execution. Existing stock APIs retain the stock
catalog. Native Cargo features still match exactly; external modules are pinned
through the ordinary module versions and state/component schema locks.

The example builds two executables. The developer keeps `sample-counter-pack`.
The recipient gets `sample-counter-game` and its adjacent `content` directory.
The two binaries use the same game-owned module registration and project pin.
Only the producer builds the game document and publishes a package. Existing
template copies keep their previous CLI. Create a fresh consumer to use the split.

For example, from the consumer's Release output directory on Windows, choose
a new delivery directory and run these PowerShell commands.

```powershell
New-Item -ItemType Directory -Path E:/my-delivery -ErrorAction Stop
Copy-Item -LiteralPath ./sample-counter-game.exe -Destination E:/my-delivery/
./sample-counter-pack.exe --seal E:/my-delivery/content
E:/my-delivery/sample-counter-game.exe
E:/my-delivery/sample-counter-game.exe --window
```

Keep the packer out of the delivery. The game rejects `--seal` even if the
developer tool is available elsewhere. On Linux use the binaries without
the `.exe` suffix and choose a corresponding local directory.

To vary one authored value, copy the same game to a second new folder and use
`./sample-counter-pack.exe --seal E:/my-data-variant/content --red 17` from
the original build. This changes the object's red channel from 220 to 17.
Check the final world in the 120-tick report and compare the game executable
hashes. They must remain identical. The earlier content stays intact. Check
the visible result separately in a window.

To change the rule's input independently, copy the same game again and run
`./sample-counter-pack.exe --seal E:/my-motion-variant/content --amplitude 0.5`.
Choose one of `--amplitude`, `--red` or `--proposal` per seal. The default amplitude is 1.
A finite number from 0 through 2 is valid. At tick 120 the original rule
puts the object near x = 0.9093. The edit halves x while keeping the counter
at 120. Both packages use the same component pin. Invalid values leave the
new destination absent. Keep older deliveries together with their matching
executables. Updating data built before the component existed requires a
new seal from the matching developer tool.

<a id="component-inspector"></a>

### Edit one external component

Use a new file for each output. Run from the game's Release directory with
a matching `module-engine-editor` on PATH or use its full path. This example
uses the counter's default object in scene `empty` and keeps the previous
delivery intact.

```powershell
./sample-counter-pack.exe --export-motion motion.json
module-engine-editor --inspect-component motion.json edit.json --set sample.counter.motion.amplitude 0.5
New-Item -ItemType Directory -Path E:/counter-edited -ErrorAction Stop
Copy-Item -LiteralPath ./sample-counter-game.exe -Destination E:/counter-edited/
./sample-counter-pack.exe --seal E:/counter-edited/content --proposal edit.json
E:/counter-edited/sample-counter-game.exe
```

For an interactive edit, omit `--set` and its two arguments. Change
**Amplitude** and choose **Save proposal**. Cancel with unsaved edits asks
whether to discard them. A failed write keeps the draft open. The source,
proposal and packer stay with the author. Ship the game and its sealed
content only.

The Editor reads data without starting a game or installing a module. It
uses the same property widgets as the scene Inspector. A `ComponentSheet`
contains the original authored value, the installed schema and pin, SDK
identity, a binding to the source and a map of proposed changes by full
field ID. Restoring an effective default leaves a previously missing field
absent. Unknown original keys and nulls survive. Unknown edits, ambiguous
JSON and existing output files are rejected.

The producer calls `ComponentSheet::capture` and `apply_to` with the current
schema, authored value and the same game-owned binding. Include project and
SDK pins, owner version, scene, object and source revision in that binding.
The counter uses the compiled project lock, game version and fixed target
`empty` / 1. The schema and original values are compared separately.
The packer revalidates the package before publishing. These checks detect
mismatches and do not authenticate the sender.

The sheet supports 1–256 independent number, text, Boolean or enum fields
and at most 2 MiB of JSON. Object and asset references and conditional
fields need project context and are refused. This entry point does not
load a whole external project into the scene Inspector, update an existing
package or modify a running game.

### Launch and distribution

The default command runs 120 real `GameHost` ticks, checks the game-owned state
and retains authored project bytes. `--window` runs the same system through
`module_engine_player::run_host_with_ui`. The software renderer draws the scene on the CPU.
The native Player window requires a Vulkan-capable device and driver for
presentation. Its UI uses built-in shaders. This software scene ships without
`spirv.json` or `.spirv/`. A game that actually uses a Vulkan render graph
still requires its exported shader catalog and matching artifacts.
To check the simulation without opening a window, run the EXE
without arguments. This check does not measure frame rate or when the image
appears on screen.

The game registers an active `GameContribution` and supplies matching
`UiContribution` callbacks to this window. Space adds 60 to the counter once
per key press in addition to the ordinary step. R restarts the session.
The HUD displays the committed count. Other windows keep their own controls.
The example uses `module_engine_player::presentations::egui` for compatible
callback types. No changes to the installed SDK or stock game table are needed.

The consumer test uses `WindowUi::bind` and the same controls-first input path.
It passes an egui key event through the game, checks the text in the next HUD
and restarts. It also checks the unfocused state and rejection of a wrong game
ID. Physical input and window presentation require separate confirmation.

Runtime content is resolved beside the executable, never from the current directory,
the original engine checkout or an SDK locator. The delivery consists of the
executable and `content`. It ships no Rust source files, Cargo or Editor. It has no
persistence or audio service enabled. The content identity prevents accidentally
running another project's package with this executable.

`sample-counter-pack --seal` prepares this example's package in a temporary sibling directory.
It validates the package before publishing it. On Windows and Linux, it shares
the Editor's atomic directory move, which refuses to overwrite an existing file,
an empty or nonempty directory, or a symlink, even if it appears during export.
Linux filesystems that cannot provide that guarantee reject publication. Other
platforms keep the Editor's existing fallback and lack this guarantee.

A failed write or validation leaves the requested destination untouched. Cleanup
is limited to the operation's own temporary directory. If cleanup fails, the
error names the directory to inspect. A retry is allowed while the destination
remains absent. Atomic publication alone does not guarantee power-loss durability.

The example pins the profile, modules, SDK, component and state schemas.
Validation and launch preserve the pins and require matching hashes after
relocation. The eight Rust tests cover the native catalog, motion edits,
rejected field values, a failed partial write with a successful retry and two
competing publications.
On Unix the latter also checks dangling symlinks created before and during export.

The counter selects only `ui`. Its game and packer start with the native
catalog and register the counter explicitly. They omit the stock `example.spin`
extension. All catalogs omit retired script contracts, worker providers and
source compilers. The UI validates the exact native game contribution owner.

Stock `composition_at` and `composition_with` retain the native rotation
example; `native_game_with` omits it. Native systems run linked code and do not
load Rust from project JSON. The source SDK is a development input for an
explicit application build, never a Player launch requirement. Registration
checks do not prove that shared Rust dependency bytes are absent from a binary.
See [native games](native-game.md).

The [reference delivery check](player.md#reference-delivery) covers both the
game folder and the comparison ZIP. Run it on the game, including its executable
next to `content`. The developer SDK, template and packing tool stay outside this folder.

## Verification and limits

The additional `external-inspector-contracts` check builds the Editor and
uses its non-windowed `--set` route for A's motion edit. It checks that B and
the upgraded A reject the original proposal. The result, executable and
file hashes are recorded alongside the runtime comparison. Native window
interaction remains a separate check.

The external SDK check retains the build tools separately. Each of the five
deliveries must contain exactly one game executable, three JSON files,
`README.txt`, `LICENSE-MIT`, `LICENSE-APACHE` and `THIRD-PARTY-LICENSES.txt`.
The packer embeds the three notices at build time. The verification step
checks the sealed file hashes, the README references and the exact bytes
against each fixed SDK. Pair new templates with an SDK that contains all three.
In the four original deliveries the game must reject both tested forms of
`--seal` without creating a destination
or modifying its files. The check verifies that known packaging markers are
present in the developer binary and absent in the game. It runs the original
A delivery again after the update to confirm exact rollback of the replay.

The queued build remaps the developer home and temporary consumer paths for
Rust diagnostics. It rejects known generator fragments and those local path
prefixes in the sample executables. These checks cover the selected byte
sequences and paths. Other resources, debug symbols and arbitrary applications
require their own inventory. Local Cargo builds outside this route need their
own compiler path remapping if the resulting binaries will be shared.

The queue route `external-sdk-contracts` uses
`MODULE_ENGINE_QUEUE_WORK/external-sdk`, outside the engine checkout, and rejects
source-checkout ancestors or inherited ancestor Cargo configuration files. SDK
pin verification runs immediately before every standalone Cargo invocation.
The route builds two independent external consumers
from the fixed SDK and runs each from an unrelated directory with its own source
and SDK hidden. It retains logs, executable hashes, consumer lock hashes and the
sealed packages. It checks exact repeated outcomes, independent sessions,
write-access rejection with rollback, absent modules, wrong module versions and
state schemas, changed SDK fingerprints, unknown features and swapped project
identity. Missing providers are rejected by ID before Host construction. Negative
package controls require exit code 1, the consumer ID and the expected
diagnostic; they recompute file hashes and the lock envelope so simple corruption
does not stand in for semantic validation. Changing A's SDK pin must reject A and
leave B valid.
The route then explicitly upgrades A to a valid reissue of the same SDK source
and external module version 1.1.0 with a doubled counter increment, rebuilds and
launches A, checks counter 240 after 120 simulation ticks, compares all B source,
lock and delivery bytes and launches B again. The reissue changes package
revision while the engine API stays fixed. Compatibility with newer engine code
requires a separate check. The Python tests cover immutable inventories, unsafe
paths, Full/Team boundaries, independent pins, explicit upgrades and separation
of the JSON result on stdout from native diagnostics on stderr. The final
summary and `inventories.json` contain SHA-256 inventories of every file in A,
B, the changed-data variant `A-data` and the updated game `A-updated`.
The summary also records the separate headless `A-motion` inventory under
`motion.files`. It compares the schema pin and executable, checks the edit's
effect and verifies the delivery after updating A. Both initial consumers
must reject an incompatible component version and an out-of-range field
even after package and lock hashes are refreshed.

<a id="sdk-upgrade-check"></a>

**SDK upgrade check.** The Linux [Player job](ci.md) takes the counter project
and tools from the [first native reference for this check](https://github.com/ModuleEngine/ModuleEngine/commit/30efe2af6bc34fb1905bd2ee9c3426b224c94d5e).
Both SDKs implement the v5 data contract. Their Core graph validators differ in
how they check module pins. After the initial build the consumer's sources,
tools and `Cargo.lock` stay fixed. On each switch the stale SDK pin must fail.
The check explicitly updates the pin and rebuilds offline, then repeats the
procedure to return to the original SDK. Before the switch, after it and after
rollback, the project must pass all eight consumer tests, seal the game and
run 120 ticks with its source and SDK directories moved aside. This covers one
source-compatible native project. Projects using the retired scripting API
are outside that contract.

For native debugging, use the external project's ordinary dev build with its
locked dependencies. On Windows retain the MSVC executable and matching PDB and
use a PDB-capable debugger; on Linux use the native executable with its debug
information and a suitable Rust debugger. Break in the external `Counter::step`.
The game has no per-call worker process. This procedure is not a completed
debugger acceptance check.

Submit `external-sdk-contracts` with author `sdk`, then `external-sdk-window`
with that same author and exact source SHA. The second route accepts only the
successful, source-bound first delivery and its complete file inventories. It
relocates A, B and A-data, removes SDK/Cargo locators from the launch environment
and opens their real native Player windows. The stock `EFRAME_SCREENSHOT_TO`
path captures after two submissions and exits normally. For A and A-data,
the check requires the red component to drop from highest to lowest while
green and blue stay unchanged on the central object. Matching pixels must
cover at least 1% of the frame. Inspect the two object colors as well.
These captures do not establish OS display timing or physical input.

A successful source-only check is not evidence of Cargo
compilation, successful runtime launch, arbitrary third-party compatibility,
publisher authenticity, data migration or an Editor authoring handoff. Keep
actual queue evidence bound to the tested commit and source snapshot.

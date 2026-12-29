# Native Garden for Rust

[Русский](README.ru.md) | [Player contract](../../docs/player.md)

Build [Crate Garden](../../crates/project-g1/src/lib.rs) as its own native
Rust application. Its [entry point](src/main.rs) checks the game package,
selects a private profile, constructs GameHost and opens the stock Vulkan
window with Player controls and HUD. The linked system `g1.rules` runs in
the game process. The application never launches Editor, a separate Player
process or a Custom Rust worker.

## Build and content

From the engine checkout run

```sh
cargo build --locked --release --manifest-path examples/native-game/Cargo.toml
```

This workspace has its own Cargo.lock. Use the same engine revision and target as
the [G1 export](../../docs/player.md#export). Both Release builds use
`opt-level=2`, default codegen units and no incremental compilation.

For development, put an intact exported G1 package in `content/` next to `NativeGarden.exe`
(`NativeGarden` on Linux), or pass its absolute path via `--content-root`.
The manifest covers the exported Player executable. Keep it alongside the
project, assets, sealed shaders and license files. An editable project cannot
substitute for the package. The application checks the installed engine and
SDK pins, platform when recorded, file hashes and the exact native feature set
`audio,g1,persistence,ui,vulkan`.

Once the content is available, you can rebuild the Rust application and its
linked game code and run them without Editor or its tools. Content changes
require a fresh valid export.

## Ship one executable

Start with a trusted checkout, the matching First Seed export and the dependencies
for the locked offline build. From the checkout, choose a new ZIP in an existing
directory outside the export. The destination filesystem must support hard links.

```sh
python -I -B examples/native-game/package.py outputs/first-seed outputs/NativeGarden.zip
python -I -B scripts/check_game_delivery.py native-garden outputs/NativeGarden.zip
```

The [packager](package.py) checks the source delivery, builds Native Garden in
Release and checks the new content with that game. It never runs the input
Player. It preserves the original export and creates a separate ZIP with the
game, prepared data, licences and launch instructions. Its `player.json` covers
the game executable itself. A missing or modified file fails validation.
Publishing never replaces an existing ZIP. Keep the previous ZIP and a separate
copy of its confirmed profile for rollback. A checksum identifies bytes and
does not establish who supplied them.

Extract into an empty folder. On Linux preserve the execute bit on `NativeGarden`.
The game reads the adjacent `player.json` when the development `content/`
directory is absent. An explicit `--content-root` still takes precedence.
Only the reference First Seed layout is supported by this packaging command.

## Run

### Optional local Editor attachment

The optional `--async-saves` flag selects [background progress saves](../../docs/player.md#async-saves).
It grants no Editor access. Saves are synchronous by default. While closing waits
for a save, the Inspector stays read-only until the game cancels the close.

Add `--allow-editor` to an ordinary run or a run with `--benchmark-preset` to explicitly
permit a local Editor connection. NativeGarden prints a private connection
ticket once to its terminal. Treat it as permission to inspect and control this
running instance. Do not publish it or include it in measurement reports.
Without this option no attachment server is created.

The game retains its own Vulkan window, input and simulation. The connection
carries selected live object values and command receipts, never pixels or a
whole-world stream. Pause and resume are explicit commands. While paused, the
Editor can change a selected object's runtime color at the exact inspected
revision. This does not save an authored edit or alter progress. Crate Garden's
own solved-crate color remains authoritative. Use its pawn or a wall for the
visible color control. Profile and diagnostic fields are requested separately.
Disconnecting the Editor does not change the game's pause mode.
See [Tools → Native Game…](../../docs/player.md#native-attachment) for selection and retry rules.

### Running from the command line

From the executable directory in either layout, choose fresh
profile and report paths outside the package. For example, in PowerShell

```powershell
$private = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
./NativeGarden.exe --check-content
./NativeGarden.exe --state-root "$private/play"
./NativeGarden.exe --benchmark-preset "$private/report" --state-root "$private/bench"
```

Use absolute paths. The profile, benchmark output and content roots must be
disjoint, including through existing junctions. To resume, reuse the same play
profile. The usual save locks and error handling apply. `--check-content`
validates the files and game policy without opening a window or creating
a Host or profile. Audio, controls, pause and settings use Player behavior.
Only the benchmark preset requests uncapped Immediate presentation.

## Verification

```sh
cargo test --locked --manifest-path examples/native-game/Cargo.toml
```

The [policy tests](src/policy.rs) combine the real Engine graph, feature list and
schedule of an earlier sealed G1 delivery with scenes from the G1 source factory.
The [fixture](tests/fixtures/garden-policy.json) records the historical project
hash for traceability. Negative tests change only in-memory data and exercise
missing games, unexpected systems, Custom source and nested script nodes.
Separate path checks reject overlapping destinations.

The [gameplay test](tests/first_seed.rs) runs [first-seed.json](first-seed.json)
with the registered G1 rules in an ECS GameSession. The recording tracks entity
900001 for 3600 ticks. After 60 idle ticks, play starts at tick 61. North solves
the first level at 91. Restart and North then alternate every 30 ticks through
271. The final 3300 ticks follow the 300-tick comparison prefix. The test
checks movement, victory, restart, best score and events, including audio cues.
It does not start an audio service. Check the relocated package, live input,
window, sound and [direct GPU path](../../docs/player.md#native-garden)
separately before comparing performance.

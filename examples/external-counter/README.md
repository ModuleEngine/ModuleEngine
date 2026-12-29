# External counter game

[English](README.md) | [Русский](README.ru.md)

The template creates a separate Cargo workspace. Keep the installed SDK
unchanged in a sibling directory called `sdk`. Use a trusted exported template
with Python 3.9 or later, Rust, the platform toolchain and cached dependencies.
From the exported template directory, use new destinations for projects.

```text
python -IB sdk.py create E:/my-counter/sdk E:/my-counter/game my.counter .
cd E:/my-counter/game
python -IB sdk.py verify .
python -IB build.py first
python -IB build.py test
```

The project owns `sample.counter`, `CounterState`, its schema and motion rule.
Keep the resulting `Cargo.lock`. Use `python -IB build.py build` for subsequent
Release builds. Builds and tests check the SDK before and after Cargo. Raw Cargo
skips those checks. Replace the SDK only after review, keep the old copy for
rollback and update this project's binding with
`python -IB sdk.py pin . <reviewed-sdk-package-sha256>`. The tests cover catalog,
write-access rollback and independent sessions.

In the game window, Space adds 60 once per press. R restarts the session.
The count on the HUD comes from the accepted game state. The game supplies
its own callbacks to `run_host_with_ui`. The test sends a key event through
egui and checks the next HUD text without opening a native window.

Keep `sample-counter-pack` in the build directory. Copy `sample-counter-game`
to a new delivery folder and run the build's `sample-counter-pack --seal
<new delivery folder>/content` once. On Windows both binaries end in `.exe`.
The game accepts no arguments for 120 headless GameHost ticks or `--window`
for the Player window with software rendering. It rejects `--seal`. Deliver
only the game and its adjacent `content`. Runtime needs no Cargo, Editor or
source discovery. Audio and persistence are disabled. A different project ID
or SDK pin fails validation. Existing content is never repinned.

Build this template with a fixed SDK containing `LICENSE-MIT`, `LICENSE-APACHE`
and `THIRD-PARTY-LICENSES.txt`. The packer includes those same files and
`README.txt` in the sealed content. Keep all seven content files together.

The game owns the component `sample.counter.motion`. Run
`sample-counter-pack --motion-schema` to print its schema and exact pin.
To halve the object's travel, copy the game into a fresh folder and run
`sample-counter-pack --seal <new folder>/content --amplitude 0.5`.
At tick 120 the first version reports x near 0.4546 instead of 0.9093.
The allowed range is 0 through 2. The default is 1. Choose one option per seal.
Keep earlier content with the executable that accepts its schema.

For a component edit in the Editor, run `sample-counter-pack --export-motion motion.json`.
Open it with `module-engine-editor --inspect-component motion.json edit.json`,
change **Amplitude**, then choose **Save proposal**. For an unattended edit,
append `--set sample.counter.motion.amplitude 0.5` to the Editor command.
Use `sample-counter-pack --seal <new folder>/content --proposal edit.json`
and a copy of the same game. Use fresh output names. A different project
or upgraded packer refuses the proposal. Keep both JSON files out of the delivery.

To vary data without recompiling, copy the same game executable to another
new folder. Use the original `sample-counter-pack --seal <other folder>/content
--red 17`. Its final-world report must show red 17 with an unchanged game
executable hash. Verify the visible result separately in the window titled
`ModuleEngine / External Counter`. This test establishes no performance budget.
The version 1.1.0 check changes only the external game's increment from one to
two and produces 240 after 120 ticks. It leaves installed SDK source untouched.

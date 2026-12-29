# External counter game

[English](README.md) | [Русский](README.ru.md)

This is a separate Cargo workspace and a separately delivered example template.
It is not an installed SDK module. The Full SDK tool exports the template with
its source commit and file hashes, then creates a new consumer beside its fixed
`../sdk` installation and writes `sdk.lock.json`. Do not build this template in
place or change SDK source files to implement game rules.

The project owns `sample.counter`, `CounterState`, its state schema and object
motion rule. Build both binaries with `cargo build --offline --release`. Keep the
resulting project `Cargo.lock` and use `--locked` for later builds and tests.
Run `cargo test --offline --locked --release -- --test-threads=1` for catalog,
write-access rollback and independent-session checks.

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

To vary data without recompiling, copy the same game executable to another
new folder. Use the original `sample-counter-pack --seal <other folder>/content
--red 17`. Its final-world report must show red 17 with an unchanged game
executable hash. Verify the visible result separately in the window titled
`ModuleEngine / External Counter`. This test establishes no performance budget.
The version 1.1.0 check changes only the external game's increment from one to
two and produces 240 after 120 ticks. It leaves installed SDK source untouched.

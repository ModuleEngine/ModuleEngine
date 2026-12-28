# External counter game

[English](README.md) | [Русский](README.ru.md)

This is a separate Cargo workspace and a separately delivered example template.
It is not an installed SDK module. The Full SDK tool exports the template with
its source commit and file hashes, then creates a new consumer beside its fixed
`../sdk` installation and writes `sdk.lock.json`. Do not build this template in
place or change SDK source files to implement game rules.

The project owns `sample.counter`, `CounterState`, its state schema and object
motion rule. Build explicitly with `cargo build --offline --release`; keep the
resulting project `Cargo.lock` and use `--locked` for later builds and tests.
Run `cargo test --offline --locked --release -- --test-threads=1` for catalog,
write-access rollback and independent-session checks.

Copy the executable to a new delivery folder, call it with `--seal <new adjacent
content directory>`, then run it without arguments for 120 headless GameHost
ticks or with `--window` for the normal Player window and software renderer.
Runtime uses only the executable and adjacent `content`, without Cargo, Editor
or source discovery. It does not enable audio or persistence. A package for a
different project ID or SDK pin is rejected; existing content is never repinned.
Visible-window behavior needs separate verification; no performance claim is
made by this example.

To vary data without rebuilding, copy the same executable to another new folder
and call `--seal <new adjacent content directory> --red 17`. Its final-world
report must show red 17 with the unchanged executable hash. The window title is
`ModuleEngine / External Counter`. A separate window check confirms the visible
result. Native code remains in this project: the version 1.1.0 upgrade used by
the verification changes the counter increment from one to two, producing 240
after 120 simulation ticks. It never edits the installed SDK.

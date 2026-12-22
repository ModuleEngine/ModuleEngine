# Rebuild and recover the independent Game prototype

[English](native-recovery.md) | [Русский](ru/native-recovery.md) | [Documentation](README.md)

This extends the [asynchronous Game experiment](async-game-editor.md), not ordinary Play, Custom or Player. Updating means rebuilding a new Game executable, checking it while the old process is alive, then replacing the process at a confirmed boundary. It does not patch executable memory or migrate arbitrary games.

## Verification routes

The Windows queue runs the isolated driver:

```text
python -B scripts/rust_prototypes/native_recovery/verify.py --mode contracts --out <job-artifacts>/native-recovery
python -B scripts/rust_prototypes/native_recovery/verify.py --mode editor --out <job-artifacts>/native-recovery
```

Both modes are windowless. `editor` builds the real Editor with `verification` and drives its existing asynchronous Client in a separate, persistent headless process. It opens no authored Project and uses no GPU, focus changes or user input. This establishes process survival and client semantics, not visible-window acceptance.

All builds and temporary files belong to the queue volume. The driver seeds its detached Cargo workspace from the repository lockfile and checks package versions and checksums offline. It retains each source variant, executable, PDB, build log and resolved lockfile. Review the queue plan and run one heavy task at a time.

## State and acknowledgements

The standard Game path is unchanged unless the optional `recovery` configuration is supplied. Recovery requires `mode=async` and `gate=false`, an absolute marked fixture root, a fixed loopback port and `action=new` or `restore`. A new operation refuses an existing checkpoint. A genuinely clean restart uses a new root and game ID.

The checkpoint has an explicit version and payload SHA-256. It retains the complete JSON world and instance states, attempts, accepted tick, pause, speed, revision, the committed command prefix and its results, next sequence and reserved TCP-session range. Unknown world/state fields remain JSON values. Identity, schema, bounded sizes, typed values, ownership and command-prefix consistency are checked before restore. An exclusive Windows file handle owns the profile for the process lifetime; a crash releases the handle. This is not the production persistence service.

An accepted queue receipt is not a durable command result. Game saves a command before publishing its committed result, and saves a tick before publishing its state. A failed publication does not acknowledge success. The same command and sequence retried after a lost result returns the persisted result without applying the effect again. A command admitted but not committed before a crash may be admitted again. Reusing its number for different content fails. The existing 256-command bound remains.

The writer checks the previous bytes, creates a new temporary file, synchronizes it and replaces the checkpoint with Windows `MoveFileExW` replacement/write-through flags. A restart reserves a new bounded session range before accepting a client. Old frames cannot be relabelled as belonging to a new connection. These checks do not establish resistance to power loss, storage failure or an untrusted local attacker.

## Separate outcomes

- **Candidate refusal:** invalid Rust really fails compilation while the old Game remains alive; an incompatible checkpoint is refused without rewriting it.
- **Process update:** the candidate changes the movement rule gain from 1 to 2. Its actual executable is built and inspected before the old Game is stopped. `handoff` on the opt-in stdin path closes admission, drains admitted commands and exits normally. The candidate restores the exact confirmed state before its next step.
- **Crash recovery:** the fixture deliberately aborts after saving a command and before its result is exposed to the socket thread. The client has an unknown acknowledgement outcome. Restart and identical retry must preserve the committed world, state, revision and command effect.
- **Working-code rollback:** the old executable resumes the latest compatible confirmed state; it does not rewind progress or claim to undo every change a newer game could make.
- **Clean restart:** a separate identity and profile begin at tick zero. This is explicitly different from restoration.

The shared P2 schedule, changing input, independent instances, Parry queries and late-error rollback remain real execution. Checkpoint writes add synchronous storage work; this route is not a throughput comparison with the earlier experiment. Switch and recovery intervals are individual observations, not new performance limits.

## Debugging and evidence

The Game exports `recovery_debug_probe(tick, revision)` at the first accepted, saved tick. The debugger fixture uses a genuine GDB temporary breakpoint, stack and Windows x64 argument registers, then continues the process to normal exit. A clean fixture without commands expects tick 1 and revision 1 at the stop. A separate launch of the same executable must match input/outcome hashes, final world/tick and RGBA. An installed debugger or a normal exit alone is insufficient. Rust PDB locals and source-level stepping are not established by the exported-symbol check.

The driver writes `build.json`, `summary.json`, `observations.json` and `debugger/proof.json`. Preserve the debugger transcript/launch record, every build log, source variants, EXE/PDB, lockfile, wire journal, profiles/checkpoints and per-process results. Editor mode also retains client events, heartbeat and received RGBA. Configurations contain private disposable credentials and remain local evidence; do not publish them. Failures retain their actual logs and do not become successful recovery claims. Independent review and CI must refer to the final source snapshot; the route's existence alone is not an executed acceptance result.

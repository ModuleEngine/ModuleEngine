# Native game projects

[Русский](ru/native-game.md) | [Architecture](architecture.md) | [Execution](module-execution.md) | [Delivery](distribution.md)

Keep game rules in a Cargo package. A project selects the compiled systems and stores their parameters, bindings, order, scenes and assets. Changing a rule requires a native build. Editing an exposed value or a scene only changes project data.

## Choose a starting point

| Goal | Starting point | Check |
| --- | --- | --- |
| Build an application with its own entry point | [Native Garden](../examples/native-game/README.md) | Build its separate locked workspace and run its headless rules tests. The example still checks the G1 package inventory. |
| Add a reusable rule | [Two Arenas interaction feedback](../crates/gameplay-arpg/src/feedback.rs) and [template](../crates/example-two-arenas/src/authoring.rs) | Select the feature, open the saved project in a fresh process and compare ticks, events and state. |
| Test player progress | [Crate Garden](../crates/project-g1/README.md) | Use an isolated profile. Check Undo, reopen, a competing writer and failure to replace the file. |
| Expose a choice in the game | [Player](player.md) and [settings diagnostic](../crates/player/src/settings_check.rs) | Resolve a declared option, save it outside the package and read it back in a new process. |

## Add a rule

1. Implement `ExecutableSystem` in the game package. Register its stable ID, state schema, typed resources, access and ordering constraints with `SystemRegistry`. Keep mutable state that must roll back in the session. Avoid external side effects before validation.
2. Install the same contribution in Editor and the selected Player feature set. Include the required service providers. An absent optional module must stay unavailable. Check the [composition boundary](modularity.md) and [SDK identity](external-sdk.md).
3. Bind an instance to named resources in the execution graph. Give each instance a distinct ID. Store configuration in its parameters. A saved project carries no Rust program. Rebuild the affected binaries after changing code or contracts.
4. Exercise the real game. Compare the state and event trace after a reload, reject an invalid command and check that the last accepted state is intact. Use an independent profile for save failures.

In Two Arenas the instance `game-controller` selects `game.interaction-feedback`. It counts ticks and hits. An interaction changes the configured object's color and emits a sound event. The playback service is optional. The system reads input and the event stream in the game process. Instances have separate state. Native rules are trusted application code, so process failure can end the game. The GameWorker for the whole game, native build jobs and optional Editor connection have separate purposes.

## Project and release boundaries

- Full can build a native Player for the chosen feature set. Team uses verified, prebuilt variants. Missing features or an inconsistent inventory stop export. Keep the Full installation separate from game deliveries.
- A packaged Player loads compiled rules, project data and declared assets. Running a game needs no Cargo, Rust sources, per-node process or compiler cache. A native game can link the shared host directly. The Native Garden example still expects the sealed stock G1 files even though it does not start the packaged Player executable.
- This change concerns gameplay Rust. Shader authoring, shader packaging and the public release checks have their own contracts. Keep personal saves and separate test profiles outside the package.
- The current SDK data/API identity is `module-engine-data-api/v5`. A previous pin is not evidence of compatibility. Do not manually alter a pin to open an older project.

## Earlier projects

New personal pane settings omit the retired code editor navigation fields. Existing layouts retain those entries, including explicit nulls, when saved. A retired panel remains unavailable. Its saved location cannot activate code or add a module to a project.

The [archived baseline](https://github.com/ModuleEngine/ModuleEngine/tree/6fee91cbedd31c6d5246a7831f1122aed7d4c484) includes Custom Rust. Use that revision with an isolated copy if you need to inspect earlier behavior. The native engine rejects the old graph and execution module IDs and nonempty source maps, including inactive nodes, dormant version pins, available modules and embedded Engine blueprints. There is no compiler fallback, consent switch or automatic translation of arbitrary programs. Empty source maps carry no behavior. Unrelated user fields retain their own meaning.

Recreate only the rules a current game actually needs. Preserve the original files. A historical measurement belongs to its recorded binaries and inputs. Use the [verification guide](verification.md) for current checks.

# Optional host services

[English](README.md) | [Русский](README.ru.md) | [Documentation](../../docs/README.md)

The default crate builds only the generic factory registry and service owner. It has no renderer, windowing, game-package or platform-playback dependency. Enable `audio` and call `install_audio` for `audio.playback`, which accepts `audio.wav` as an alias. Enable `persistence` and call `install_persistence_at(&mut registry, state_root)` for `persistence.json`. Installing either factory performs no file or device access.

The source manifest specifies the service ID, aliases, source version, explicit peer-service dependencies and optional slot. An enabled owner must request every declared dependency in the same service set. Alias and canonical spellings select one factory and cannot be requested together. Diagnostics use the authored request ID. The application chooses one installed provider per slot. Player settings require `preferences.storage@1` only when explicitly declared and enabled. The provider receives the existing namespace, `player-settings` slot, bootstrap key and write event. Its diagnostics expose `enabled` and `last_error` to the settings UI.

Game contributions discover `HostServiceRequest` values from their authored schedule. `HostServiceContext` supplies checked asset ID/path metadata, a host-owned resolver for files within the project and its retirement atomic. Omitted or disabled requests construct no instances and perform no factory calls, asset resolution, file reads, directory creation or device calls. An enabled request for a missing factory fails explicitly. Headless hosts keep services disabled by default.

`HostServices::initial_module_data()` merges source-owned bootstrap keys and rejects empty/duplicate keys. A new `GameSession` accepts these opaque values through `seed_module_data` before its first simulation operation, validating the entire candidate before publication. Exact keys, unknown payload fields and explicit null survive. This does not restore the ECS, clock, executor, native system state, input edges or service internals. The source package reads its own namespace during initialization and validates/reconstructs its resume and undo data. An authored-preview replacement seeds its fresh candidate before publication. A rejected candidate preserves the previous document/session.

`HostService::restart_module_data` is empty by default. The persistence owner supplies its last confirmed profile to a new world. A confirmed reset without a later write supplies no data. An outstanding or failed publication blocks Restart before the old world stops. Background mode decodes the retained snapshot once at restart. The operation does not read the file again. A retry requires an explicit restart request.

Service effects happen after committed game operations, including an accepted prefix when a later fixed tick in the same catchup call rejects. Rejected tick events are not delivered, and a no-commit error does not replay earlier events. A service failure remains visible as host activity and does not pretend that the committed tick was rolled back. Every service receives the committed events and reset independently; failures are aggregated so an audio error cannot suppress a save. Interpolated presentation invokes no service. `set_enabled(false)` suppresses external effects while retaining loaded resources and logical diagnostics; enabling an owner built with services disabled cannot create omitted services or perform hidden IO. Stop disables effects; resource lifetime follows each service contract below.

## Versioned JSON persistence

With the `persistence` feature, `HostServiceRegistry::headless_saves_at` selects
an existing absolute profile directory for gameplay saves only. When the host
enables services, `build_headless_gameplay` validates request IDs and requires
the game to request the selected provider. Other factories stay inactive.
The profile and asset trees must be disjoint. Before acquiring the lease the
factory rejects redirected namespace, slot and lock entries. The application
must control this directory throughout use. This check does not guard against
concurrent directory replacement. See [Player](../../docs/player.md#headless-saves).

After a failed synchronous write or reset, `has_unsaved_effects()` and
`unsaved` remain true through idle polling and a host reset. A confirmed save
of the current data or a successful slot reset clears the flag. An opening
error alone sets no such flag. Always check `last_error` and `write_blocked`
as well. When publication of the current validated snapshot fails, the
synchronous owner retains one serialized envelope of at most 8 MiB. An
unconfirmed synchronous operation exposes `retry_available`. If true, call
`retry_pending()` explicitly after resolving the cause. The same slot lease
and source comparison apply. If another writer temporarily holds the slot or a
read fails during retry, the snapshot remains available unless the selected
read-only policy blocks writes. Retry always checks the source again.
A newer request, even a malformed request or an unprocessed later write or
reset in the same batch, invalidates the older snapshot. Stop releases it.
Failed validation, changed sources and slot resets cannot be replayed. Submit
the latest state again only when the slot permits it.

A service that requires a final confirmation declares
`HostService::requires_save_confirmation()`. The default follows background
write support. The gameplay persistence owner requests this check in both
modes. Player pauses the worker for that check before ordinary shutdown.

An explicitly enabled request acquires an OS lease for the canonical application root, namespace and slot before reading. Another process receives a named-slot refusal without replacing the save. Instances in one process share the lease so a candidate service can be prepared before replacing the previous service. They retain independent source revisions: a stale instance cannot overwrite the newer instance's publication. The last instance releases the lease; process termination releases it as well. Disable and Stop suppress effects; neither they nor ordinary reset release ownership before the instances are dropped. Different slots remain independent. Factory installation and omitted/disabled requests perform no filesystem access.

Opening a requested slot may create its directory and a `slot-*.json.lock` sidecar, including when no save exists. Never delete or replace this sidecar while an owner is alive. Its file lock grants ownership; PID text and stale marker contents do not. Save replacement, explicit reset and recovery files use separate entries. The version-1 envelope and source-owned payload formats remain unchanged.

Write and explicit reset compare the exact bounded source bytes, including a previously absent file, with the owner's last load or successful publication. A valid changed source reports `stale_save`; invalid formats retain their specific diagnostic. The source remains untouched; reopen to load its current revision. Restoring the exact source permits a retry unless the existing read-only/error policy requires a new confirmed reset. An unavailable or oversized source has no safe reset revision and cannot be quarantined by that owner. A fresh read-only owner can still explicitly recover a corrupt/incompatible envelope within the 8 MiB bound. This is coordination between participating writers, without merging progress or a guarantee against old binaries or external tools racing outside the protocol.

The application chooses a writable state root separately from authored content and packaged assets. A source-owned request configures:

```json
{
  "namespace": "example-game/player-profile",
  "data_key": "example.resume/1",
  "write_event": "example.save",
  "version": 1,
  "slot": "state",
  "payload_field": "data",
  "invalid_save": "reject",
  "reset_event": null
}
```

`slot` and `payload_field` default to `state` and `data`; `invalid_save` defaults to `reject`, and `reset_event` is absent by default. Namespace and slot identities become hex-encoded path segments below the application root, preserving case/Unicode identity without treating the identity as a path. Different games/profiles use different namespaces. The save envelope stores format version 1, the configured namespace/data key/payload version, and opaque JSON `data`. A missing file seeds no key; saved null seeds an explicit null. With the unchanged default policy, corrupt, oversized, unknown-format, mismatched identity or mismatched payload-version saves and load IO failures reject construction and remain unchanged. Payload migration is not automatic; a later source contract must authorize it.

An explicitly selected `invalid_save:"read_only"` policy keeps an enabled service usable after a load failure, with no bootstrap value and `write_blocked:true`. `last_error` is latched, and `error_kind` distinguishes `invalid_save` from `io` (including unreadable paths/permissions). Configuration errors still reject construction. This policy never silently repairs, replaces or discards a save; a game may continue without saving while its UI reports the blocked storage. The game still validates its typed payload: a structurally valid envelope is opaque to the service, even if its payload is invalid for the source-owned game schema.

Set an optional, distinct `reset_event`, for example `example.reset-storage`, to permit an explicit `GameEvent::new("example.reset-storage", json!({"confirm":true}))`. A confirmed enabled reset reserves a unique recovery sibling and atomically moves only the existing regular save file into it, preserving its bytes; it then clears the loaded value/error and unblocks writes. Recovery files are retained and reported by `recovery_file`. It never moves a directory or follows a symlink as a save. A reset followed by the normal fresh-save event in the same committed event batch is supported, including when the old envelope was valid but the source rejected its typed payload. If quarantine fails, the original stays in place, writes remain blocked and the reset error is latched. If a subsequent fresh save fails, the old recovery file remains intact. Missing/false `confirm`, disabled services, retired owners and unconfigured reset events cannot discard the published save. Application confirmation and the choice to reset belong to the source/UI; ordinary host restart is not this event.

The configured event, for example `GameEvent::new("example.save", json!({"data": payload}))`, requests a write. The source package owns the full payload, including any resume/history schema. Only matching enabled events publish or reset a save; opening a requested service performs the lease/load IO described above, and idle frames do not publish. An identical published payload is a no-op. Reads and serialized envelopes are bounded to 8 MiB. A write flushes a uniquely created sibling candidate before atomically replacing the published entry. Serialization/write/flush/publication failure preserves the previous published save; owned temporary files are removed. The retired flag is rechecked before publication. A live host also revalidates an existing envelope before replacement so it cannot silently overwrite an externally corrupted or future-version save.

Ordinary host reset clears persistence counters without deleting the save, clearing a latched error or unblocking storage. `requests` counts matching writes, including disabled ones; `writes` counts actual replacements. `reset_requests` and `resets` track explicit reset requests and successful resets. `loaded` distinguishes a loaded/saved value from absence. `write_blocked`, `last_error`, `error_kind` and `recovery_file` are current UI diagnostics; idle consumption does not clear errors. A successful requested write (including an already-identical published value) or confirmed reset clears its current error. Write/publication failures remain retryable. With the opt-in policy, a newly invalid/unreadable existing envelope blocks replacement until a known current revision and confirmed reset are available; the default reject policy fails that operation and checks the source again on later retries. Publication is serialized between instances in this process under the shared lease and source-revision check. Different processes use the OS lease above; no progress merge is performed. The flushed candidate and atomic replacement protect ordinary publication failure, not a guarantee against every power-loss/filesystem failure. Slot opening reads and leases during construction. Explicit save/reset IO remains on the host owner thread; measure save latency when setting a game's frame-time criteria.

The queue checks `first-slots-contracts` and `first-slots-after` cover process ownership, stale sources, recovery and actual packaged G1 ticks. Their internal `--persistence-check` mode is built only with G1, requires a marked isolated profile outside the sealed package, and accepts bounded stock G1 actions. It uses the ordinary package loader and Host, without constructing save events directly. Normal Player startup remains separate. Size-cost diagnostics report synchronous service publications at stated payload sizes; they do not measure the complete game frame or introduce a new performance budget.

### Explicit background publication pilot

Synchronous persistence remains the default, including Player preferences. Before consuming events, a gameplay owner can select `HostServices::with_background_writes()` or `GameHost::with_async_saves()`. Player selects this mode with `--async-saves`. The call consumes the candidate and returns it only when every service accepts the setting. On error the candidate is dropped and all its services are stopped. Rebuild it before retrying. This prevents use of a partly configured set. Service implementations remain responsible for any external effects of their own setup.

The project request and version-1 save format stay unchanged. Selecting background mode respects missing and disabled services. For an enabled service, `prepare_for_play` can start an idle thread. The service holds the writer until the first valid save or reset passes its admission checks. Stop and disable release an unused thread. Callers that skip preparation or cannot start a thread during preparation try at submission. A failed handoff preserves the unconfirmed revision for explicit retry and releases the background owner claim. With tracing enabled the writer copies diagnostic bytes from the immutable request after admission. The latency from acceptance to publication includes this work.

The game thread prepares a bounded serialized snapshot; the worker receives bytes, not a live ECS or mutable JSON tree. Source validation, candidate creation, write, file synchronization, close and atomic replacement run in the background. A canonical slot has one active background writer and its own publication mutex. A synchronous or background candidate may read its bootstrap but cannot publish over that writer. Closing the old owner drains its accepted operations while retaining the OS lease; the candidate must still pass its own exact source-revision check. An independent slot does not wait on that slot's disk IO.

At most two requests and two complete snapshots are accepted per slot: one request executing and one waiting. A committed event batch is prepared before admission and preserves every write/reset in order. It may contain at most two snapshots and 64 effects, including reset-only effects. An oversized or malformed batch is rejected before any part is accepted; the current state remains explicitly unconfirmed until a valid new snapshot is provided. Accepted snapshots are not evicted. A full queue rejects submission immediately with `busy`; the owner retains the latest unaccepted state for explicit retry, including Undo. This is not a confirmation of saving. An older completion cannot confirm a newer state or clear its error. Source/IO failure stops accepted dependants with `failed_dependency`; neither idle polling nor ordinary reset retries them. Explicit retry submits the current snapshot after accepted work has drained. Retrying a partly completed batch continues after its successful prefix: a successful reset followed by a failed fresh publication is not repeated, and its recovery file remains protected. The synchronous mode has no new batch limit.

The pilot admits at most 64 MiB of persistence byte buffers across owners. Selecting background mode reserves 24 MiB per slot before changing modes, covering the bounded original source, bounded source read, replacement revision and bounded trace/metadata headroom; every serialized snapshot, including an unaccepted retained snapshot, reserves another 8 MiB in the same counter. This is the admission budget. The byte vector starts empty and grows with the serialized data in powers of two from 8 KiB up to 8 MiB. An oversized envelope or failed reservation rejects the snapshot before submission and releases its budget. Source reads cannot grow beyond their bound. An accepted operation never waits for another memory reservation. Reservations stay with a draining writer until its IO ends. Two small slots with one snapshot each fit; a third owner may receive an explicit mode-selection refusal. A rejected reservation leaves the individual service in synchronous mode until the failed setup drops the entire candidate. Other active service sets retain their reservations. This conservative pilot admission bound is not a cap on the process heap, parsed bootstrap JSON, ECS or renderer memory. Each envelope is capped during serialization. Memory exhaustion cannot make the previous state appear current. If a valid current snapshot could not be prepared, retry requires a new valid snapshot.

If the background writer unwinds, its current request fails with an unknown publication outcome and accepted dependants fail with `failed_dependency`. No successful receipt is fabricated. The terminated queue rejects new requests and retries; reopen the game to read and validate the actual save before continuing. Idle polling and close do not restart the writer. The slot is released only after the writer stops. This handles Rust unwinding in this writer, not process abort or power loss. Source reads grow their buffer for the actual bytes up to the existing 8 MiB limit, without trusting file metadata or skipping byte comparison.

`poll()` collects completions without waiting for disk. `has_pending_effects()` includes accepted work and completed receipts not yet collected; `has_unsaved_effects()` compares the latest requested state with its confirmed revision and retains an invalid-current-request flag. The UI may claim the current state saved only after both are false and its error is clear. Diagnostics expose mode, session, current/published revision, latest/published ticket, queue length, snapshot bytes, unsaved age and current error. Detailed receipt lookup is explicit: `effect_result(service, session, ticket)` returns `pending`, `completed`, `expired` or `unknown`. Each handle retains its latest 64 completed receipts and all pending requests. `acknowledge_effect(service, session, ticket)` explicitly releases a completed local receipt after collection; later lookup returns `expired`. An acknowledgement racing a new completion can return `false`. That receipt stays available for collection. Check the result again before retrying the acknowledgement. A caller may retain its immutable copy. A missing, expired or foreign-session receipt never means success. A successful batch ending in a reset reports `reset` in both the receipt and the trace. The slot is empty even if the batch wrote data first. For a batch ending in a write, `already_published` means the data matched without a new physical publication.

After the owner collects the last accepted receipt, checking for pending work, polling the slot and consuming an empty event batch do not acquire the writer mailbox. The owner compares its latest accepted ticket with its last observed ticket. A rejected request can still leave the current state unsaved. While work is outstanding, collection reads only the unseen suffix of the ordered receipts and processes it in submission order. Reading full diagnostics still takes a consistent snapshot under the mailbox lock.

Disable and Stop reject new effects but drain accepted requests without releasing their lease. `Drop` detaches the draining worker instead of blocking a UI thread on IO. Ordinary close must stop new game changes, submit/retry the current snapshot and poll its exact confirmation before retiring GameWorker. Error handling must offer retry, return or explicit exit with unsaved progress. Forced exit or a process crash may lose snapshots not yet published. The worker does not strengthen the existing power-loss guarantee: atomic replacement and file synchronization retain the synchronous contract, without a new directory-flush or filesystem durability claim.

Optional `set_persistence_tracing(true)` records at most 256 in-memory phase records. It writes no diagnostic files. When disabled, phase clocks, byte capture and trace records are absent. Sync/background records distinguish serialization, submission, publication-lock waiting, source validation, create/write/sync/close/rename, and completion observation. Serialization clocks surround the JSON serializer itself on both paths; envelope preparation, buffer admission and the synchronous JSON clone are outside that field. Batched publication phases are summed. These durations do not include game history preparation or prove OS scanout, and their sum is not the complete game step. For the first eight requests, the last envelope up to 128 KiB is captured as exact hexadecimal bytes; `snapshot_count` reports a batch's snapshot count, and `bytes_complete:false` marks an envelope without full byte evidence. A multi-snapshot batch does not provide captured bytes of its earlier envelopes. Measure observation overhead with the same build. Benchmarks must compare identical confirmed content and publication guarantees, independently report complete game steps/new frames, and keep inconclusive results open.

`accepted_to_publication_ms` measures a successful publication separately from observing its receipt. In synchronous mode it begins after serialization and trace-byte preparation, when the ready bytes enter inline publication; its earlier source validation is reported separately. In background mode it begins at atomic queue admission and includes queue waiting. It ends when the final write's `rename` returns successfully, or when an already-identical source has been validated and the operation returns. It is null for a failed request or a batch ending in a reset, including a write followed by a reset. It does not claim power-loss durability. `completion_age_ms` retains its separate meaning: time between worker completion and collection by `poll` (zero for the inline path). `attempt` starts at 1 for each desired revision and increments only on accepted attempts. `retry:true` identifies explicit background retry, including an initially busy request's first accepted attempt. Retries reuse prepared bytes and report `serialize_ms:0`; each synchronous `write_with` call is a new inline request (`attempt:1`, `retry:false`), not an inferred explicit retry. No phase clocks are enabled by these fields when tracing is off.

<a id="concurrent-wav-music-and-effects"></a>

## Audio cues and mixing

Existing `audio.wav` requests keep their spelling and diagnostics through the alias of `audio.playback`. Requests bind a named game event and the payload field that carries the cue ID. Declare the clip paths and asset IDs in the request's `asset_references` so Player includes them. The example uses the same event for a legacy string and a spatial cue.

```json
{
  "event": "example.sound",
  "cue_field": "cue",
  "control_event": "example.audio-control",
  "master_volume": 1.0,
  "music_volume": 0.5,
  "sfx_volume": 0.8,
  "max_voices": 32,
  "cues": {
    "hit": "asset://hit-wav",
    "theme": {"path":"asset://theme-ogg","bus":"music","volume":0.6,"looping":true,"fade_in_ms":150},
    "bell": {"path":"asset://bell-flac","spatial":{"min_distance":1.0,"max_distance":24.0}}
  }
}
```

A legacy string plays a one-shot at full cue gain on `sfx`. A rich cue also defaults to that bus, volume 1, no looping and no fade. WAV, OGG/Vorbis, MP3 and FLAC accept mono or stereo at 8,000–192,000 Hz. WAV retains RIFF validation, PCM8/16/24/32 and extensible PCM/float channel placement rules. Import and runtime loading reject NaN, infinity and WAV peaks above +24 dBFS with a diagnostic. Clip inputs are bounded to 128 MiB each and the decoded cues to 32 Mi stereo frames total. Each owner can bind up to 256 cues.

During setup each service decodes each resolved path once. Aliases that resolve to the same path share immutable frames and count once against the frame budget. Gain, bus, looping, fade and spatial settings belong to each cue. A new service resolves and decodes its own clips.

Kira accumulates in `f32`. The cancellation test sums 128 voices at ordinary levels and compares each sample with an `f64` reference at a maximum absolute error of −100 dBFS. Revisit `f64` support in Kira if an actual asset requires greater precision.

Each owner has its own Kira mixer and CPAL output on Windows and Linux. Effects overlap. Music replaces the owner's previous music voice. The default limit of 32 active voices can be configured from 2 to 128. At the limit a new voice replaces the oldest effect. Kira can shorten old fade tails when the output is waiting for voice slots. Per-cue, master and bus gains multiply and each is within 0..=1. The endpoint receives clamped samples.

The configured control event accepts the following payloads.

- `{"command":"volume","bus":"music","volume":0.25,"fade_ms":80}` adjusts one bus. The bus can be `master`, `music` or `sfx`.
- `{"command":"stop","bus":"sfx","fade_ms":20}` stops one bus. Omit `bus` to stop both.
- `{"command":"listener","position":[0,1,0],"orientation":[0,0,0,1],"fade_ms":40}` moves the spatial listener. The orientation is a unit quaternion in XYZW order. Identity faces −Z with +X to the right and +Y up.

With a spatial cue, its usual game event also carries `"position":[x,y,z]` in world units. The emitter pans and attenuates using the configured range. Listener controls apply to both spatial buses. Fade durations default to zero and may be at most 60,000 ms.

A windowed Player with an enabled audio service and at least one configured cue opens the default output during host preparation. The stream stays silent until a matching event. Other hosts open it on the first matching cue. Muting still counts matching `played` events. Muting, reset and Stop release the owner's stream and voices. Reset clears counters and listener pose while preserving bus volumes. An owner prepared for play opens a fresh stream on reset if still enabled. The current `output_error` reports native startup and streaming errors. A later cue retries failed output. The retirement flag silences the outgoing Kira mix while ownership is released.

`rendered_blocks` counts blocks processed by Kira. The `r63-audio-contract` check runs the same mixer with in-memory output and checks formats, gains, fading, spatial audio, retirement and error handling. The explicit `audio-loopback` check opens the default Windows WASAPI output for loopback, or on Linux uses the confirmed capture device identified by `MODULE_ENGINE_AUDIO_LOOPBACK_DEVICE`. It reports first-cue onset separately and then measures four warm plays per format. The 50 ms budget applies to the monotonic time from dispatch to the callback containing the onset, less the decoded clip's lead-in. This upper bound includes capture delivery time. For PulseAudio, the check requests a capture fragment of about 10 ms where supported. The log includes the actual number of frames in the onset callback and the diagnostic sample timestamp estimate. The check requires a quiet output and an uncontended run. Loopback measures the operating system path before the physical speaker.

```sh
cargo test --locked -p module-engine-host-services --features audio --lib audio::tests::native_kira_loopback_receives_bound_cues_within_budget -- --exact --ignored --nocapture --test-threads=1
```

# V0.5.0 native workflow check

[English](README.md) | [Русский](../../ru/evidence/v050-practical/README.md) | [Documentation](../../README.md)

The `v050-practical-prepare` and `v050-practical-windows` local queue routes separate an isolated Release `verification` build from execution in real native Editor windows. Both use the same committed candidate, based on the accepted `ce36a49079d04f40f57092738a229db577fbd154` tree. The window route refuses a prepared executable from another commit or with a changed SHA-256. Each route retains `report.json`, the complete queue log and a receipt pointing to the owned artifact directory. This protocol does not itself establish a passed result.

Preparation creates a checked Full source package and exports real Team packages through the ordinary CLI. A fresh stock Puzzle project and a minimal authored material form the material fixture. Both distributions run the thirteen material draft scenarios. Three cases explicitly Discard drafts before testing a failed Open, failed Save As or canceled picker result; they do not demonstrate draft preservation. Successful Apply deliberately changes the applied material.

Additional native frame callbacks exercise Full/Team transitions, the same selected-path branch used by Recent, Cancel with authored edits and a hidden JSON draft, failed Open, failed Save As and canceled Save As completion. They compare the document, saved snapshot, path, history, Recent, project hash and retained drafts. Team Custom permission is explicitly denied; Engine tools remain unavailable. Capability snapshots use the inventory and route functions of the visible Overview, including the actual ARPG cue table. Separate captures show the audio service, gameplay input, sound events and host integration; Team shows its available Project Settings instead of granting Engine rights.

These are native windows with controlled command, guard and picker completion callbacks. They do not establish OS file-picker interaction, keyboard rebinding, acoustic audio behavior, performance, or an unfamiliar developer's acceptance. The audio service's native-only route, Team discovery and gameplay input boundaries remain observations to assess against V0.5.0, not permission to implement V0.5.1 or later.

Additional controls compare actual hidden Inspector payloads, pending module parameter text and Gameplay Systems drafts after Cancel, selected Recent and refused Save, including persisted isolated Recent. Material checks re-read both payloads and include a negative value-mutation test. File snapshots include authored data, bindings and history; `.work`/`.user` cache namespaces are explicitly excluded. Only successful Apply permits declared project/material/asset-history changes. A fresh Puzzle control has no ARPG audio request. Internal inventory, actual Full card captures and attempted Team access denial are separate evidence; metadata does not prove author visibility.

Startup diagnostics record the first observed changes of individual dirty stores, saved/document differences and permissions during construction and native panels. The initial clean-state assertion remains enabled. A diagnostic Editor may open a genuine copied Team package using its ordinary profile detection; the packaged Team executable and its seal remain unchanged and are recorded separately. These observations do not establish completed workflow acceptance.

For a clean stand, use a fixed reviewed queue release containing `v050-startup-prepare`. Place a fixed `input.json` in the stand's `fixtures/v050-startup/` directory with `full_input_project` (absolute path to the disposable Full ARPG JSON), `team_input_root` (absolute path to its genuine exported Team), and `e_job_reserve_bytes` (output/log allowance after accounting separately for the queue snapshot and other stand users). Keep those inputs immutable until the task finishes. Native observations and command logs are retained on the owned C work root; only small receipts and the session journal go to queue results. This output allowance is not a performance acceptance threshold.

```powershell
$sha = git rev-parse HEAD
# Choose an independently reviewed, installed release. Do not change active-release.
$queue = 'E:/ModuleEngine-queue/releases/<reviewed-release>/scripts/queue'
$id = & "$queue/submit.ps1" -Worktree (Get-Location).Path -Commit $sha -Check v050-startup-prepare -Author V050
& "$queue/result.ps1" -Id $id -FullLog
```

That public preparation route opens no native windows. Initial/repeated Full/Team window observations additionally require a separately reviewed local passive-session wrapper and operator Start audit; never run the windows phase over another user's session. The wrapper must bind the source, diagnostic EXE and packages explicitly. A Full diagnostic EXE opening an actual Team package must report the detected Team rights and unchanged Team seal separately from the EXE's own identity.

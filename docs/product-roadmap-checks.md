# Product roadmap: owner checks

[English](product-roadmap-checks.md) | [Русский](ru/product-roadmap-checks.md) | [Documentation](README.md)

[Full roadmap](product-roadmap.md#map) · [Current status](product-roadmap.md#current-position) · [0.5 work steps](product-roadmap.md#compose)

These cards define owner checks, not evidence of completed releases. [See the roadmap for milestone and acceptance status.](product-roadmap.md#current-position) Before a check, the team supplies a ready learning project, the correct build, launch instructions and the expected result. Use copies. Ordinary supplied help is allowed. Record any human hint. This sheet is self-contained and can be printed; the roadmap explains the work behind each card.

Participant: __________________  Build / PC: __________________  Role / rights: __________________

Stopping point, expected result and elapsed time __________________

For every card mark: **□ independently · □ with a hint · □ unsuccessful · □ not checked**. Record active time separately from installation/build waiting, wrong turns, help used, hints and expected behavior. A verbal hint makes the attempt “with a hint”; it must not be reported as independent success. Missing access to the required environment means “not checked”, not a pass.

## 0.4.1 — game author · Team

[Work steps: 0.4.1](product-roadmap.md#render) · [Planning detail](archive/release-041-plan.md#player-settings)

**Do:** Find antialiasing in compact Project Settings, turn it off, save and reopen the project. Use help on request and check essential statuses. Bind the in-game menu through a script to the permitted setting by stable ID, with choices from the current configuration. Export Player with FXAA as the project default.

**Success:** The same diagonal edges visibly differ; the author's choice survives reopening and reaches Player. The menu binding requires no rendering-pass ID.

**Boundary:** In Full, separately delete the pass itself, undo and compare the connections and image.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 0.4.1 — player · delivered game

[Player settings plan](archive/release-041-plan.md#player-settings)

**Do:** In the author's game menu, change FXAA → Off, fully exit Player and launch it again. Separately launch with a clean player profile.

**Success:** Off survives a full restart for this game; the clean profile starts with FXAA. The authored project remains unchanged. Neither the player nor the menu binding needs a rendering-pass ID.

**Boundary:** Check player preferences separately from the author's saved project values. Initial feedback recorded that Project Settings was easy to find and too much explanatory text stayed on screen. Full independent acceptance remains open.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 0.4.2 — owner · Player and editor

**Manual acceptance on 17 November 2026.** A manual review of behavior and appearance closed milestone 0.4.2 and allowed planning for the 0.5 brief. An earlier check confirmed that jitter had disappeared. See the [accepted final03, SHA-256 and limits](archive/release-042-ui-density-verification.md#owner-acceptance-20261117).

No detailed per-scenario owner transcript was recorded. The original card below is retained without filling its individual lines retrospectively. Mixed-DPI/Linux, final automated captures and other unperformed automated scenarios are not marked passed.

[Work steps: image and docking](product-roadmap.md#image-and-docking) · [Planning detail](archive/release-042-plan.md)

**Do:** In the delivered Player, widen the window and check that the test circle stays round. Use the supplied frame and game-area dimensions to check one-to-one presentation. Switch between Off and FXAA and watch one diagonal when stationary, moving and just after stopping. Fully exit and restart the game. In the editor, open `Edit > Project Settings`. Drag its header outside, move back into the editor with the same button held and release over a highlighted destination. Repeat with Escape, then reopen the editor.

**Success:** The frame and the physical image area have matching dimensions in 1:1 mode. The circle keeps its proportions. Record the appearance of jagged edges and the bright fringe, and whether a motion trail is visible. The game keeps the choice across restart. On release the pane docks exactly where the preview appeared. Escape restores the previous layout. After reopening, the pane retains its new position.

**Record separately:** Player physical 1:1: __________; resize/aspect: __________; stationary FXAA Off/on: __________; moving FXAA Off/on and trail: __________; choice after restart: __________; `Edit > Project Settings`: __________; continuous drag out/back and preview: __________; release: __________; Escape: __________; area state/reopen: __________. Use the four result labels above for each outcome.

**Boundary:** The general manual acceptance above closes the product milestone, but does not establish a separate diagnosis or proof of a temporal-trail correction or replace missing measurements. The original card and historical engineering reports retain the actual status of individual checks.

<a id="composition-05"></a>

## 0.5 — configuration author · Full

[Work steps and status: V0.5.2 and V0.5.3](product-roadmap.md#compose)

The roadmap records implementation status. The result below records the owner check of removal and the minimal package, including “not checked”.

**Do.** In Full, try to remove audio while a game event still needs it. Identify the consumer, remove its request, then remove audio. Run the changed game, compare its Player with the audio-enabled package and restore the previous configuration with Undo.

**Success.** The first refusal identifies the dependency. The game remains playable without audio. Team retains only the permitted settings. The exported Player omits the audio capability and sound files. Undo restores the previous values.

**Evidence.** Record the tested builds, package contents and any help needed. A hidden button or a quiet speaker alone cannot prove that audio was removed.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 0.6 — owner of projects A and B · Full

[Work steps: 0.6](product-roadmap.md#pin)

**Do.** Use separate project folders for A and B and separate test profiles. For exported games, pass a different absolute `--state-root` outside each package. Win in A and leave B mid-level. Change only B’s appearance. Reopen, build and run both games, check A’s composition and compare both frames, gameplay and restored progress. Roll back B and repeat for both games.

**Success.** After editing B, A retains its composition, appearance and gameplay without an update. Restoring B restores its original appearance. A keeps the win and B resumes the unfinished level.

**Evidence.** Record the build location, manifest and application hash for each fresh export. Check that A was freshly built. If a run reused a prebuilt Player, report the export check separately and leave the fresh build unconfirmed.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 0.7 — extension developer + game author

[Work steps: 0.7](product-roadmap.md#extend)

**Do:** Give the [one-page sample guide](extension-samples.md) and clean Full delivery to a developer unfamiliar with both examples. Ask them to enable, observe, export and disable each sample unaided. Separately check the parameter available in Team and the deeper Deferred replacement on the agreed chain.

**Success:** The result is visible in the game. The colleague could replace lighting in the selected chain; another game does not need the module.

**Boundary:** An incompatible connection has an understandable rejection reason and preserves the working option.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 0.8 — new developer · Full, clean PC

[Work steps: 0.8](product-roadmap.md#restore)

**Do:** Hand over the description and pinned materials. Ask for a corrected Player back, without helping set up the editor.

**Success:** The colleague restores the workspace and builds the game independently. If something is missing, a specific file or tool is identified.

**Boundary:** A separate attempt gives only B native v2. A is freshly built on v1; B returns to v1 with compatible progress.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

<a id="local-g1"></a>

## G1 — local playthrough before MAU (V0.5.4)

[MAU entry conditions](product-roadmap.md#mau-start) · [G1 export](product-roadmap.md#start)

Use the changed-wall Player on the current Windows PC with Vulkan and sound. The development tools can stay installed. Use a separate, initially empty save folder outside the package. For example, from the unpacked game folder in PowerShell, run the following command twice, with a full exit between launches. Choose an unused folder name before the first launch and keep it for the second.

```powershell
$saveFolder = Join-Path (Split-Path -Parent $PWD.Path) 'G1-profile'
.\Player.exe --state-root $saveFolder
```

1. Choose **Play**. In **First Seed**, look for an extra wall inside the upper left corner of the fence, at row 2, column 2. Record whether music is audible.
2. Press **↑** once. Confirm **Garden complete!** and listen for the distinct victory cue.
3. Choose **Next garden**. In **Twin Shoots**, press **←** once. Note the position and **MOVES = 1**. Close the game completely.
4. Relaunch with the same profile. In **Choose a garden**, check the one-move record for First Seed. Use **Back** without selecting a level, then **Continue**. Verify the same position in Twin Shoots and **MOVES = 1**.

Record the build, outcome of each step and any warnings. Preserve existing profiles. A headless run cannot confirm these observations. A local pass satisfies the G1 condition for MAU. The release check below stays open.

Result · □ independently · □ with a hint · □ unsuccessful · □ not checked

<a id="clean-g1"></a>

## G1 — player · clean Windows

**Required before public release.** [V1.0.4](product-roadmap.md#author) verifies that the shipped game works outside the development environment. This check does not block 0.5 or MAU.

**Do.** Transfer only the changed-wall release package to a second PC or an agreed clean Windows image with working Vulkan and sound, without the checkout, Editor or compiler. Use a fresh profile. Launch the packaged Player directly and repeat the [four gameplay steps](#local-g1) there, including a full exit and restart.

**Success.** The changed wall is visible and the victory sound is audible. Continue restores Twin Shoots with one move and keeps the previous level complete. Record the build and any warning. Preserve existing profiles.

**Release decision.** Record the tested package, Windows environment and outcome separately. A development PC with a new profile does not establish portability. Without a successful clean run, V1.0.4 and public release stay blocked.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 0.9a — independent game author + player

[Work steps](product-roadmap.md#combat) · [External SDK gate](product-roadmap.md#transition-10)

**Do:** After the external SDK gate passes, play the agreed MAU slice. Change a rule through the delivered author route, observe the result and restore it. Ask an independent author to connect their own system and schema in a separate small project.

**Success:** Both delivered games run. The independent project builds with the pinned SDK without game-specific SDK edits. Changing B leaves A unchanged.

**Boundary:** Preparation has started, but SDK acceptance and MAU implementation remain separate. This card does not accept the former G2 encounter or campaign.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 0.9b — game delivery + recovery

[Work steps](product-roadmap.md#campaign)

**Do:** Complete the agreed game journey, edit a parameter and check the export on the recipient machine. Save, interrupt, relaunch and recover confirmed progress. Test update and rollback on copies.

**Success:** Confirmed data survives. The selected game runs on a clean declared machine with the required code and prepared data. Its measured load meets the agreed budgets.

**Boundary:** [G1 on clean Windows](#clean-g1) is mandatory before public release at V1.0.4. Record real presentation, input and comparable budgets separately. This card does not declare the former three-location G2 campaign complete.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 1.0 — owner + new developers

[Work steps: 1.0](product-roadmap.md#author) · [Understandability criteria](product-roadmap.md#usability)

**Do:** Give each person their role's task and ordinary help, without naming buttons. After an error, ask them to show the way back.

**Success:** Participants work in the correct game and can explain the result; there is no data loss, rights bypass or silent update.

**Boundary:** Apply the shared threshold, role split and hint accounting below. This card defines tool acceptance. Current status stays in the roadmap. Optional later examples have their own checks.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

<details>
<summary>Optional historical capability cards (former 1.1–1.3)</summary>

## 1.1 — 2D level author

[Work steps: 1.1](product-roadmap.md#pixel)

**Do:** Insert a platform and replace a sprite. Launch the level and respawn at a checkpoint.

**Success:** The intended section changes in Player and jumping works; no extra combat or 3D settings are required.

**Boundary:** Check pixel scaling at the resolutions selected in advance.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 1.2 — spatial level author

[Work steps: 1.2](product-roadmap.md#flight)

**Do:** Raise a gate; try flying through at the old height, then the new height. Finish the course.

**Success:** Only the correct passage counts; there is a result and a replay.

**Boundary:** Check the exported game.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## 1.3 — material author + player

[Work steps: 1.3](product-roadmap.md#real)

**Do:** Change roughness under the specified lighting. Complete the playable scene.

**Success:** The material looks as expected in motion and fits the agreed budget.

**Boundary:** The old 2D project does not require new materials.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

</details>

## Optional capability review

[Current rule](product-roadmap.md#portfolio)

**Do:** Choose a needed capability and review its independent author, extension and recipient checks. Inspect the delivered game and evidence for that capability.

**Success:** The function works from connection through clean game launch. Rights, project isolation, data safety and agreed budgets pass. No fixed number of games is required.

**Boundary:** Keep old pinned projects working. Add another example only for an unmet need.

Result: □ independently · □ with a hint · □ unsuccessful · □ not checked

## Roles, shared tasks and recording help

Three roles are checked: a game author configures existing features, an extension developer writes new code, and a player runs a delivered game. A finite number of attempts cannot prove “any developer”. The working promise is that a developer in the declared role can use the delivery and ordinary supplied help without internal knowledge or verbal instructions from the engine's creator. Configuration does not require Rust; a new implementation requires its language and SDK.

| Participant task, without menu names | Success criterion |
| --- | --- |
| U1 · Orientation | From ordinary launch, identify the game, rights and what renders the frame; distinguish installed, used and ready features. Team has a different route; unavailable architecture is not promised. |
| U2 · Visible change | Change permitted antialiasing, explain the change, save, reopen and see the selected option in Player. |
| U3 · Error | Try an incompatible option in a learning copy; explain the reason and next action in the participant's own words, then return to work without data loss. |
| U4 · Two games | Keep A accessible and rebuildable while changing B; reverse the configuration first, then separately a native-package update on an appropriate version. |
| U5 · New developer | Restore Full from the description, add an extension using documentation, deliver a limited setting and game; show the composition with and without the feature. |
| U6 · Recipient | Receive only the game, launch in the declared clean environment, play, exit and continue. A clean author workspace has a different procedure. |

**Proposed first-version threshold:** the owner and one independent author of the relevant role. For a prepared example, initial targets are up to five minutes to find the setting and up to ten minutes of active work for the change and return; record installation/build waiting separately. These are proposed UX targets: refine them publicly after the first observation, before the next acceptance, rather than adjusting them retrospectively. No check requires knowing the technical term FXAA in advance.

**For 1.0:** the owner plus four new developers, two game authors and two extension authors previously uninvolved in implementation. On U1–U3 in the applicable deliveries, the owner and at least three of four must succeed without observer help. Both unfamiliar extension authors and both game authors must complete their mandatory role operations. U4 uses Full, U5 the technical role, and U6 a separate recipient. Data safety, A/B isolation and Team restrictions must pass in every attempt. Investigate the same repeated obstacle even if the numerical threshold passes.

Each supplied card must identify the version/task, folder or project, two to four actions, expected change, what must stay unchanged and how to return, with links to the actual build and working example. The developer owns implementation and data; an independent checker observes the scenario, preservation and artifact identity. The owner judges the action and interface meaning. Team evidence binds HEAD, the digest including uncommitted files, delivery hashes, selected features and module versions. Technical checks and independent review for substantial changes do not replace human completion; this owner sheet does not replace those checks. See [delivery decisions](product-roadmap.md#decision).

# Editor UI: Islands Dark design

[English](editor-ui-islands.md) | [Русский](ru/editor-ui-islands.md) | [Documentation](README.md)

<a id="status"></a>

## Status and precedence

**The mock-up was approved on 30 December 2026. Steps 1–7 are implemented.** This document is the single source of truth for the visual design of the native editor: colour, shape, density and chrome. Where it disagrees with [the technical baseline](editor-ui-spec.md), [the design research](editor-ui-design.md) or [editor-ui-tokens.json](editor-ui-tokens.json), this document wins. The older documents keep their behavioural rules (commands, dialogs, states, accessibility, ownership of controls); only their numbers and colours are superseded, see [what is superseded](#superseded).

Reference material in the repository:

- [Standalone mock-up](ui-islands/mockup.html): one HTML file that opens in a browser without a server. It is a drawing, not the editor. Every size in it is in egui points at 100% zoom (one CSS pixel is one point).
- [Rendered screens](ui-islands/screens/): `01-project.png`, `02-engine.png`, `03-new-project.png`, `04-unsaved-dialog.png`, `05-render-graph.png`, `06-small-window-150.png`. The first five are 1580×940, the editor window used for verification; the sixth is a 1100×700 window at 150% zoom.
- [Screens of the editor before the change](ui-islands/before/): real captures of main `f60ad27` (Linux, software Vulkan) used to find the problems, listed in [the defect list](#defects).
- [Machine-readable values](editor-ui-islands-tokens.json): the same numbers as this document, for use in code.

The before images and rough source-size counts were not recomputed for
`6fee91c` or #242. They are historical evidence of `f60ad27`; the mapping
table uses the later `6fee91c` source snapshot. The small-window mock has
accent underlines despite the table's grey-selection/no-underline rule.
The normative rule wins; reference PNG files are retained unchanged.

<a id="decisions"></a>

## Decisions made by the owner

1. Panels are rounded "islands" on a slightly lighter frame; nothing inside an island is a nested rounded window.
2. The look follows the JetBrains Rider "Islands Dark" theme: neutral near-black, grey selection, blue only for the primary action.
3. The Scene viewport has no padding and fills its island edge to edge. Panel content has a small padding (6 pt).
4. Compact chrome: one top row (menu, workspace tabs, project toolbar), a thin status bar, small toolbar buttons.
5. Dialogs stay small and simple. New Project is a plain dialog with three fields.
6. Structure is shown by shape (strips, hairlines, columns, badges), not by paragraphs of text. Explanations go into a "?" tooltip.
7. There is no theme switch. One theme.

Not decided, to confirm on the first built screenshots: the body font size (the mock uses 12 pt, the current editor uses 14 pt; if 12 is hard to read at 100% or 150%, use 13 and scale the heights by one point), and 11 pt for badges (see [text rules](#text)).

<a id="source"></a>

## Source of the values and licence

- **Colours of the theme** come from JetBrains' `ManyIslandsDark.theme.json` (theme name "Islands Dark", parent "ExperimentalDark") in `platform/platform-resources/src/themes/islands/` of the open-source IntelliJ Platform repository, which is published under Apache-2.0. Colour values are facts about a public theme; no JetBrains file, icon, font or logo is copied into this repository. Keep the attribution below in this document if the colours are reused.
- **Shape ideas** (island radius, gap, no borders, grey rounded selection) follow the same theme: island arc 20 (compact 16), border width 6 (compact 4), button arc 8 (compact 6), tree row 24 (compact 22).
- **Everything else is ours**: all point sizes in the tables below (they are tuned for a denser editor than Rider), the icon set, the screen layouts, the axis colours, the graph node colours and badge tones other than those named in the table.

Attribution: "Colour values taken from the JetBrains Islands Dark theme, https://github.com/JetBrains/intellij-community, Apache License 2.0."

Values marked **JB** below are exact from the theme file. Values marked **est.** were chosen by eye against a screenshot of Rider and are ours.

<a id="colour"></a>

## Colour tokens

| Token | Value | Use | Origin |
| --- | --- | --- | --- |
| `frame` | `#26282C` | Window background, gaps between islands, menu/tool row, status bar, dialog and popup fill | JB `main-window-bg` |
| `island` | `#191A1C` | Fill of every panel (island) | JB `tool-window-bg` |
| `strip` | `#212326` | Section header strips, zebra rows, viewport background | JB `layer-0-bg-inline` |
| `field` | `#141516` | Text field, drop-down, list well, graph canvas | est. |
| `hairline` | `#2B2D32` | Rare dividers inside an island | est. |
| `control_border` | `#40434A` | Border of fields and secondary buttons, vertical dividers | JB `control-border` |
| `selection` | `#33353B` | Selected row, active tab, active toggle (rounded) | JB `selection-bg-inactive` |
| `selection_active` | `#2A4371` | Selected item in a popup menu, focused tree selection | JB `selection-bg-active` |
| `accent` | `#3871E1` | Primary button, focus ring, wire of the selected link | JB `control-brand-bg` |
| `on_accent` | `#FFFFFF` | Text on `accent` | JB |
| `text` | `#D1D3D9` | Primary text and icons | JB gray-130 |
| `text_muted` | `#9FA2A8` | Labels, inactive tabs, secondary text | JB gray-100 |
| `text_faint` | `#73767C` | Hints, placeholders, disabled-looking help | JB gray-80 |
| `text_disabled` | `#4C4F56` | Disabled controls | JB gray-60 |
| `link` | `#71A1FE` | Links, folder icon | JB blue-100 |
| `success` | `#6DB083` | OK state, module icon | JB green-100 |
| `warning` | `#D59637` | Warning text | JB yellow-100 |
| `error` | `#F57E84` | Error text | JB red-100 |
| `badge_ok` | bg `#2A6E47`, text `#CDE5D1` | "in use", "on", "Done" | JB green tone, est. |
| `badge_warn` | bg `#694820`, text `#FADBB3` | "Unsaved" | est. |
| `badge_neutral` | bg `#33353B`, text `#D1D3D9` | counts, paths, "available" | est. |
| `dialog_border` | `#33353B` | Dialog and popup outline | JB `popup-border` |
| `scrim` | black at about 55% alpha | Behind a modal dialog (the mock shows it as `#101112`) | est. |
| `axis_x` / `axis_y` / `axis_z` | `#E06C6C` / `#7CC47C` / `#6CA6E0` | 3 px stripe at the left edge of X, Y, Z fields | ours |
| `icon_object` / `icon_folder` / `icon_module` / `icon_component` | `#E4AD5F` / `#71A1FE` / `#6DB083` / `#B48AE0` | Stroke colour of type icons | ours |
| `graph_node_io` / `graph_node_pass` | `#1F5A52` / `#6D5018` | Header of an input/output node and of a pass node | ours |
| `graph_wire` | `#E8A93A`; selected `accent` | Links | ours |
| `graph_grid` | dots `#2E3035` every 20 pt on `field` | Canvas background | ours |

Rules: no gradients, no shadows except under dialogs and popups (`0 12 40 #000A`), no coloured borders except `accent` for focus and the selected graph node. Contrast of `text_faint` on `island` is about 3.4:1, so it is allowed only for hints and never for a value the user must read. The blue accent appears on at most one button per view.

<a id="shape"></a>

## Shape and metrics

All numbers are points at 100% zoom. "Mock" means the value drawn in the mock-up.

| Element | Value | Note |
| --- | --- | --- |
| Frame padding and gap between islands | 5 | Rider uses 6 (4 compact). The gap is also the visible part of a split; the 8 pt drag band over the content is unchanged. |
| Island radius | 12 | Only the outer shape of a panel is rounded. |
| Content padding inside a panel (`pane_body_inset`) | 6 | Replaces the 1 pt inset. The Scene viewport and the graph canvas use 0 and are clipped to the island corners. |
| Gap between blocks inside a panel | 8 | |
| Menu / workspace / project row (one row) | 32 high, 6 side padding, 8 gap | Menus, separator, tabs, separator, project name, badge, Play/Stop/Restart, Save, flexible space, right-side badge |
| Workspace tab | 24 high, 12 side padding, radius 6 | Active tab fills `selection`, no underline |
| Status bar | 20 high, 10 side padding | On `frame`, no border |
| Panel header | 30 high, 10 side padding | On `island`, no fill change, no border. Icon 14, title weight 600, then badge, spacer, actions |
| Section header strip | 26 high, 8 side padding | Fill `strip`, full panel width, weight 600, chevron 12 |
| Section body | padding 8 vertical and 10 horizontal, gap 8 | |
| List row | 26 high, radius 6, 2 pt side margin | Zebra: every second row `strip`. Selected row `selection` |
| Form row | label column 92, gap 8 | Label `text_muted`, value in a field |
| Text field, drop-down, axis field | 24 high, radius 6, border `control_border`, fill `field` | Axis field has a 3 pt stripe on the left |
| Button | 26 high, radius 6, padding 10; secondary: transparent with `control_border`; primary: `accent` fill | Header action buttons 22 high |
| Icon button | 26×26 square, radius 6, glyph 14 | Active toggle fills `selection` |
| Badge | 16 high, radius 9, padding 7, size 11 | |
| Separator inside a row | 1×18, `control_border` | |
| Dialog | width 380, radius 12, title strip 38 high, body padding 14, button row padding 8 14 12 | On `frame`, border `dialog_border`. Buttons right-aligned, primary last. |
| Divider between columns inside an island | 1, `control_border` | Assets: Folders, Contents, Details |
| Graph node | radius 4, header 24, border `control_border`; selected border `accent` | |

Heights add up to the intended frame: 5 + 32 + 5 + islands + 5 + 20 + 5 at the top and bottom of a 940-high window.

<a id="text"></a>

## Text

- Interface font: the egui default (Inter-like proportional); code and ids in the monospace font, colour `text_muted`.
- Sizes: body 12, titles and project name 13 (weight 600), dialog title 14, badges 11. Line height 16. These are lower than the 14 pt in the [technical baseline](editor-ui-spec.md); see the open point in [decisions](#decisions).
- Essential information is never smaller than the body size. Badges may repeat information that exists elsewhere (a count, a state) and may use 11. This keeps the rule "no essential 10-point microcopy" from the baseline.
- Node text in the render graph is body size (the current editor draws it at about 8).
- English interface text only; no explanatory sentences in the working area. A short sentence is allowed in an empty state (with its action as a button) and in a dialog.

<a id="icons"></a>

## Icons

Own drawings, thin line style: 16×16 view box drawn at 14 pt, stroke 1.2 (1.3 to 1.4 for arrows and chevrons), round caps and joins, no fill, `currentColor` (grey `text_muted`, `text` when active or hovered). Type icons carry their own stroke colour from the table above. The 24-unit grid with stroke 2 in the old baseline is superseded.

The set in the mock-up (see the `<symbol>` list at the top of `ui-islands/mockup.html`, copy the paths from there): object (cube), folder, module (hexagon with a ring), component or scene (four squares), Play, Stop, Restart, Move, Rotate, Scale, grid view, list view, menu (three lines), vertical and horizontal "more" dots, chevron down and right. Draw them with egui painter paths (`Shape::line`, `Shape::closed_line`, `Shape::circle_stroke`, arcs as polylines); do not load SVG files at run time and do not add an icon font.

<a id="screens"></a>

## Screens

Each screen has a PNG in [ui-islands/screens/](ui-islands/screens/) and a section in the mock-up. The PNG is the acceptance reference.

**Project (`01-project.png`).** One top row. Below it, left column: Scene island (header, viewport edge to edge with a small group of Move/Rotate/Scale buttons at top left and the key hint at bottom left) above the Assets island. Right column (440 wide): Hierarchy island above the Inspector island. In Assets: tool row (Assets, Trash, Import, New folder, New material, search, type filter, view toggles), breadcrumb badges, then three columns Folders / Contents / Details separated by 1 pt lines, each with a strip header. Hierarchy: search field, rows lie directly on the island, the selected row is a rounded grey plate, right-aligned grey "entry scene". Inspector: flat full-width section strips (Object, Transform, Components, Model and material, Advanced) with a chevron and "?" tooltip; labelled rows; axis fields in rows of three; the pending-edit line at the bottom of the island.

**Engine (`02-engine.png`).** Capabilities island on the left (360 wide): find field, three filter buttons, "Technical systems" strip, rows with type icon, name, grey kind in monospace, status badge. Detail island: title, id and version at the right, primary action "Open render graph", secondary "Show in Root", destructive-looking action "Remove from project…" in `warning` outline; sections Summary, Render passes (table with header row, zebra), Project choices (labelled fields), What depends on this (collapsed).

**New Project (`03-new-project.png`).** A 380-wide dialog over the dimmed window: Name, Template, First scene, Cancel and Create. The configuration and the first scene are two labelled drop-downs; raw ids are not shown.

**Unsaved (`04-unsaved-dialog.png`).** Title names the pending action ("Save before exporting?"), one sentence, Cancel and a primary button that names the action ("Save and export"). Check uses "Save and check". Other transitions use "Save and continue". The secondary choices follow D01. The dialog hides navigation messages such as "Active window: … (area N)".

**Render graph (`05-render-graph.png`).** The graph island fills the width; header with breadcrumb badges, zoom and "Frame all"; canvas edge to edge with dotted grid; nodes at body text size; the right island "Selected node" with a strip header and a Ports list.

**Small window (`06-small-window-150.png`).** At 150% zoom in a 1100×700 window the editor has 733×467 points. Menus collapse into "☰ Menu", tabs stay, the project name and the Play group stay on the second line, one island at a time is shown with its tabs (Scene, Hierarchy, Inspector, Assets, Settings), and the content scrolls. Panels never disappear silently.

<a id="mapping"></a>

## Mapping to the current code

Paths are in `crates/editor/src/`. Line numbers are those of main `6fee91c`.

| Design | Code today | Change |
| --- | --- | --- |
| Colour tokens, widget visuals, radius, selection, focus | `editor_ui.rs:4-9` constants, `configure()` from line 38 (teal accent, blue-grey fills) | Replace constants and visuals with the token table. `selection.bg_fill = selection`, `selection.stroke = accent`, widget radius 6, `weak_bg_fill` transparent for icon buttons. |
| Density constants | `editor_ui.rs:13-21` (`CHROME_GAP=2`, `CHROME_PAD=1`, `COMPACT_CONTROL_SIZE=28`, `AREA_HEADER_HEIGHT`, `SCENE_*`) | Replace with the metrics table. Keep the names where they help, change the values. |
| Merged top row | `panes.rs:1236-1243` panel `workspaces` fill `rgb(21,27,39)`; `editor_workflow.rs:1529-...` `draw_workflow_toolbar` draws the menu bar and project toolbar | One `Panel::top` on `frame`, height 32. Move the project name, badge and Play/Stop/Restart/Save into the same horizontal layout; keep command ids and enabled-state rules. |
| Status bar | `panes.rs:1244-1257`, `editor_ui.rs:25-29` `status_frame()` | Height 20, fill `frame`, separate the left status from the right group with a spacing and a divider; this also fixes the glued "appliedt=0.00" text. |
| Window background and island gaps | `panes.rs:1270-1275` `CentralPanel` fill `rgb(12,17,24)`, `inner_margin(0)`; `dock.rs:1075` `draw_host`; `area_drag.rs` | Fill `frame`, inner margin 5, split gutter 5 visible with the 8 pt hit band. |
| Island frame and panel header | `panes.rs:1019` `draw_editor_area` | Wrap each area in `Frame::new().fill(island).corner_radius(12)` with clipping; header 30, no header fill. |
| Viewport clipped to the island | `editor_ui.rs:31-36` `image_area`, `scene_view_ui.rs` | Pixel-aligned rect stays; round the image with `Image::corner_radius` (or clip the painter) so the corners match the island. If the shell present path cannot round the image, draw four corner masks in `frame` colour over the viewport; do not leave square corners over a rounded island. |
| Section strips | `component_inspector.rs`, `app.rs:3187 node_inspector`, `properties.rs` | Replace card frames with a full-width strip and flat body; no frame or radius around a section. |
| Assets columns | `assets_workspace_ui.rs:749 assets_panel`, `assets_ui.rs` | Three columns separated by 1 pt lines, no inner frames; folder tiles use the large folder icon and wrap long names on two lines. |
| Hierarchy rows | `scene_workspace.rs:174 scene_hierarchy_panel`, `hierarchy_ui.rs` | Remove the list frame; rows on the island; selection plate radius 6. |
| Engine overview | `engine_overview.rs:440 engine_overview_panel`, `:764 overview_detail` | Same strips and rows; replace the text blocks by Summary / Passes / Choices sections as in the screen. |
| Render graph | `canvas.rs`, `graph_apply.rs`, `app.rs:3187` | Canvas edge to edge, grid, node text at body size, selected-node island. |
| Dialogs | `editor_workflow.rs:2149, 2180, 2199` (`Modal::new`), `scene_sources.rs:593`, `workspaces.rs:560`, `assets_ui.rs:1057`; File > New Project menu in `editor_workflow.rs` `draw_workflow_toolbar` | One shared dialog frame (fill `frame`, radius 12, border, title strip 38, button row). New Project becomes a dialog opened from the menu. |
| Shared elements and icons | new module `ui_kit/` next to `editor_ui.rs` | Section strip, labelled row, list row, badge, dialog frame and the painter functions for the icon set; replace text glyphs in toolbars. |

<a id="code-structure"></a>

## Code structure rules

The new design is applied to code that is hard to change panel by panel today. Measured on main `f60ad27` (rough counts, re-check before relying on them): `crates/editor/src` has about 87 thousand lines in total; about 13 thousand of them are benchmarks, verification and capture code, and about 500 `#[test]` functions sit inline. `Editor` (`app.rs:104`) and `GameWorkbench` (`game_ui.rs:336`) have about 90 fields each, and `impl Editor` is spread over about 20 files, so a change to one panel easily touches others.

Rules for every panel that is reworked for this design:

1. **One panel, one file** (or one small folder) with its own state struct. The state is owned by the panel, not added as new fields on `Editor`.
2. **Data in, commands out.** The panel receives read-only data (a view of the project, selection, settings) and returns a list of commands such as "rename object" or "select folder". It never changes the project itself; `Editor` applies the commands through the existing command, history and persistence paths. Command ids, undo behaviour and enabled-state rules do not change.
3. **Shared elements only.** A panel is built from the shared set in `ui_kit/` (section strip, labelled row, list row, badge, dialog frame, icons) and from nothing else for colour, size or shape. A look change is then made in one place. No panel hard-codes a colour or a point size.
4. **Extract while redesigning.** Each panel is moved out in the same pull request that gives it the new look, not as a separate big rewrite. A pull request that extracts a panel must not change its behaviour beyond the design.
5. **Benchmarks and verification leave the editor.** The roughly 13 thousand lines of benchmark, verification and capture code move to their own crate, as a separate step, because `main.rs` and `app.rs` carry many `#[cfg(feature)]` switches and `scripts/verification.json`, the verification registry and the CI routes refer to the current binaries and features. That step keeps every existing verification profile and binary name working or updates them in the same pull request.
6. **Modules bringing their own panels** is the last step and a separate design decision. It is not part of this document's look and is not started before the steps above are done.

<a id="steps"></a>

## Implementation order

Small pull requests, each keeps the editor working and ends with refreshed screenshots. One consistent order:

1. **Tokens, visuals and shared elements.** Colours, widget visuals, radius, metric constants, and the `ui_kit/` module: section strip, labelled row, list row, badge, dialog frame and the icon set (including the toolbar and tree glyphs). No layout change yet. Screenshots: Project, Engine.
2. **Shell.** Merged top row, status bar 20, frame colour and padding.
3. **Islands.** Island frames, gaps, panel header, viewport clipping.
4. **Panels, one pull request per panel**, each extracted per the [code structure rules](#code-structure): Hierarchy, Inspector, Assets columns, Engine overview.
5. **Render graph and node inspector**, extracted the same way.
6. **Dialogs.** Shared frame, New Project dialog, Unsaved dialog with the named action; each dialog in its own file.
7. **Responsive and remaining defects** from [the defect list](#defects).
8. **Benchmarks and verification into their own crate** (see rule 5). It does not depend on the look and may run at any point after step 1, but only as its own pull request.
9. **Modules bring their own panels.** Last, after a separate design.

Do not change behaviour, command routing, persistence or data in these pull requests, except where step 8 moves code.

### Delivery organization for this implementation

The original sequence above remains the design history. For this implementation,
steps 1–7 are delivered in the existing PR #243, with one independently reviewable
commit per step. Step 4 contains all four panels in one commit. This changes only
delivery organization; step 8, module-owned panels and new product decisions are
outside this implementation.

Each section below describes the Editor at the end of that step. See [Acceptance](#acceptance) for the final criteria.

### Step 1 implementation boundary

The first implementation changes the shared native-editor palette and egui
widget visuals: neutral selection, blue focus, opaque fields, transparent idle
button fills, 6 pt control corners, 12 pt window corners, 26 pt generic controls
and 10 pt horizontal button padding. Primary actions use white `on_accent`
text, including their inset keyboard-focus marker. Shared hand-painted rows
use the same selection colour. The Full source inventory includes the design
documents, token JSON and reference images.

`ui_kit/tokens.rs` owns the Rust appearance constants and the explicitly
retained legacy geometry; `editor_ui` re-exports them for existing callers.
`ui_kit/icons.rs` owns the complete original 16-unit line glyph set, drawn
at 14 pt through the existing toolbar controls. Hierarchy uses the same
object/chevron painters inside its existing disclosure hit area. No SVG
loader, icon font or runtime theme loader is added. Ordinary control glyphs
remain 14 pt. The existing large Assets folder tile explicitly draws its
folder glyph at 30 pt in the retained 48 pt slot, matching the mock-up;
it uses the folder colour rather than the old warning colour.
The compact-menu and horizontal-overflow glyphs are provided as part of the
approved vocabulary; those two callers are deferred to their shell/panel steps.

The shared primitives are used in the running code paths: section strips
by the existing Engine alternatives sections, labelled rows by property
settings, list-row visuals by Engine/Assets/Hierarchy rows, a neutral badge
by the existing rights label, and the dialog frame by the three workflow
modals. These callers retain their state, data, IDs, commands and guards.
Workspace tabs retain their dimensions and use grey selected plates with
separate keyboard focus; their old underlines are removed. The body remains
the configured size inside badges, so a taller label grows rather than clips;
the mock's smaller badge font has not been adopted.

**Scoped accessibility correction.** The palette values remain unchanged.
For keyboard focus and meaningful selection markers on neutral surfaces, the
implementation uses the existing lighter `link` blue #71A1FE instead of
`accent`: its sRGB contrast on `selection` is 4.805:1, whereas `accent` gives
2.695:1 and fails the retained 3:1 benchmark. On primary blue buttons the
inset focus marker is `on_accent` (4.548:1). Selected text is `text`
(8.190:1 on `selection`); egui 0.36.2 uses `selection.stroke` for selected
button/text foreground, so that field must not double as the focus colour.
This is an explicit exception to the focus-ring role in the colour table,
not a palette replacement. It covers shared rows/icon buttons, Hierarchy,
Engine selection markers, workspace tabs and the two custom primary actions.
The selected-control regression inspects actual egui text and frame shapes
and computes contrast from their sRGB pairs. This does not establish OS
accessibility or native-window acceptance.

The normal body remains **14 pt**, with the existing 12/20/13 pt small,
heading and code styles. `editor_ui::configure_with_body_size` accepts a
12–14 pt body for the later screenshot comparison, without changing zoom,
persisting a preference or adding a theme switch. Invalid values use 14 pt.
This is a code configuration seam, not a new settings control. The mock's
12 pt body and 11 pt badges remain unconfirmed.

Shell/area sizes, pane splits, status geometry, Scene hit areas, panel data and
dialogs' composition retain their current implementation. Panels have not
been extracted or converted to new command models; benchmarks/verification
remain in their existing modules. Their remaining local colours and geometry
belong to steps 2–7. Step 8 and module-owned panels are not started. No layout is
reset, and the composition, stale-preview recovery and command guards accepted
in #242 are preserved. Window screenshots, DPI/readability and visual
acceptance of this first slice are still pending; background code checks do
not close them.

### Step 2 implementation boundary

The shell uses one 32 pt top row when space permits. File/Edit/Tools/Windows,
workspace selection, project identity, session actions and Save keep their
existing command routing and guards. Narrow widths wrap groups rather than
removing commands. Project names truncate with the complete path in the existing
hover/context menu, and unsaved work has a separate warning badge. This is not
a new project model or a new save workflow.

The outer frame uses its 5 pt inset. The collapsed status bar is 20 pt high
with separate message, operation and runtime channels. Navigation-only
`Active window: …` messages are not presented as operation results; their
stored diagnostic value is unchanged. Operation details can still expand and
show/copy full errors, so expanded diagnostics may exceed 20 pt. Success/error
colours reuse the shared palette.

Headless egui contracts cover actual shell hit areas at 1580, 1100, 640 and
320 pt with clean and long unsaved project names, unchanged authored bytes and
history, status separation and retained navigation diagnostics. They join
`overview-composition-contracts` with the existing activity tests. Their execution,
native screenshots, DPI and readability remain separate verification. Island
frames, panel internals and viewport clipping belong to the following steps.

### Step 3 implementation boundary

Docked and detached areas share the island background and 12 pt outer radius,
a 30 pt header with 10 pt side padding, and 22 pt header actions. The active
area is identified by its title tone rather than the old teal frame. Splits
leave 5 pt of uninterrupted frame colour between islands, even on hover.
The resize cursor marks the invisible 8 pt hit band. Stable IDs, ratios
and layout persistence are unchanged. Narrow 70/80 pt headers retain an arrow-only selector
with the same editor-type ID and a separate Area menu. Main and detached hosts
share the frame colour and 5 pt inset. Ordinary pane bodies have 6 pt padding; Scene,
Game, Viewport and graph canvases remain edge-to-edge below the header.

Four small frame-colour mesh masks are drawn after pane content to cover only
the exterior rounded corners. This also covers direct GPU images without
reading pixels, changing the render service or changing the pixel-aligned
image/pointer rectangle. Header/resize/move command ownership is unchanged.
Contracts inspect actual dock rectangles, rounded backgrounds, preserved
serialized layout, mask bounds and the existing divider/header interactions.
They do not establish native pixel quality, antialiasing or input at every DPI.

### Step 4 implementation boundary

This single commit covers Hierarchy, Inspector, Assets and Engine overview.
Hierarchy owns search/collapse state in `HierarchyState`, receives a read-only
game view and returns selection/action intentions; the existing host applies
selection and validated authoring commands. Rows use shared 26 pt metrics,
2 pt side margins, neutral zebra/selection and configured body text.

`game_ui/inspector_panel.rs` owns the Inspector's existing drafts, raw text,
template drafts and prepared-source cache in `InspectorPanelState`. Drawing
still returns the same game candidate and acknowledgements for Editor validation;
rejection preserves the drafts. Object/Transform/Components/Model and material
sections are flat. Parent, Color and Template controls have labels. Component
and Advanced sections preserve their existing collapse IDs. The draft summary
is below a scrollable form with a visible scrollbar. The footer reserves its
own height. Position, Rotation (rad) and Scale share one label column and
coloured X/Y/Z marks. Narrow rows put the label above the controls and stack
the axes if they cannot fit side by side. Hover shows the full field name.

Assets retains `BrowserState` and `BrowserAction`, source-owned scans and the
existing file transaction boundary. Wide views use 190/220 pt Folders/Details
columns, flat Folders/Contents/Details strips and single vertical dividers.
Narrow navigation and material-detail routes remain available. During Play
or a pending project file edit, a visible explanation takes the place of
unavailable commands. The list stays in place without a blank notice row.
Lists scroll within the remaining height. Folder tile names
prefer word and hyphen boundaries in two lines with a 30 pt glyph. File thumbnails fit the
name and size to the measured width of the preview. The tooltip keeps the full
path. Inspector and render errors and inventory warnings use the shared palette.

Engine view state and read-only record painting live in
`engine_overview/panel.rs`; discovery, validation, navigation and composition
controllers stay on their existing paths. A wide Capabilities view separates
the list and detail into two rounded panels with a 5 pt frame gap. The title
tooltip and Technical details and evidence give the capability description.
Hover over Runtime unverified for the limits of these checks. The render pass
table spans the detail panel with two equally sized columns. Project choices retain
the existing resolver, and dependency navigation is expandable. Service cards
show the requesting systems directly under "Requested by". Unknown facts
and runtime-readiness limitations are preserved. Benchmarks and unrelated
runtime code are not extracted.

The existing four panel contract groups, Inspector no-op/inheritance/draft
regressions and render-setting contracts join the headless route. New cases
inspect actual Assets headers and Inspector labels/footer with unchanged data.
Execution and native visual acceptance are not implied by these code changes.

### Step 5 implementation boundary

`render_graph_panel.rs` contains the graph shell and responsive graph/detail
composition; `node_inspector.rs` contains the selected-node view. Their existing
`CanvasState`/`CanvasAction` and document-owned `NodeDrafts` remain the state and
command boundaries. Breadcrumb badges and zoom refer to the current graph.
Frame all fits every node in that graph without clearing the selection. F fits
the selected nodes, or the entire graph when nothing is selected.
The detail column has flat Selected
node/Ports strips and retains the same parameter candidate/validation/Undo path.

Canvas colours, 4 pt node corners, 24 pt headers and the batched 20 pt dotted
grid use shared tokens. Labels use the configured body at graph zoom 1, with
measured single-line bounds for titles and ports. Opening a render graph from
Overview or by entering the renderer starts at 100%. Restoring a layout keeps
the saved zoom and pan. Zooming out and Frame all scale the labels too.
In a wide render graph the canvas fills the body until a node is selected.
Opening the inspector can pan the view just enough to reveal a node on the
right. A drag in progress finishes before the inspector opens. Neither action
moves a node in the document.
Type-coloured pins and every pan/zoom/connect/delete gesture remain unchanged.
The headless canvas suite and existing node-draft/Inspector deletion regressions
are selected; actual rendering, visual acceptance and their execution are pending.

The selected graph node retains the approved blue outline and adds a neutral
`text` separator against the selected fill and both coloured header fills.
Actual sRGB contrast is 3.039:1 against the blue line, 8.190:1 against selection,
4.992:1 against the pass header and 5.310:1 against the I/O header. The shape
regression reads the drawn colours. This extends the scoped accessibility
correction above without replacing the palette or the selected blue line.

### Step 6 implementation boundary

New Project, Unsaved and Operation result presentation each have their own
`dialogs/` file. New dialogs use a 380 pt surface, 38 pt heading, 14 pt body
padding and a right-aligned wrapping footer with one primary action. The existing
padded `dialog_frame` remains unchanged for other callers and its earlier tests;
Scene, workspace and asset dialogs now share that existing surface.

File > New Project and the existing New commands first run the existing
unsaved-work guard, then show Name, Template (source configuration) and First
scene. Each real control is associated with its visible label through
`labelled_by`; the AccessKit regression checks label relations, current values
and initial Name focus. The field starts with the selected scene’s project name,
which may differ from its menu label. Until the first manual edit, changing
First scene updates the suggestion and Create uses the template default. A
typed name survives scene changes. Clearing the field disables Create.
Installed contributions provide the choices. Team still cannot
select a different source profile. Create opens the existing native new/empty
folder picker. A thin named wrapper sets only the new document name before the
same validated resource-copy/publication transaction; old callers retain their
defaults. Cancel does not publish or replace the current document. No new
template system, writer, project format or automatic profile selection is added.

The heading is a distinct 38 pt strip with a left-aligned accessible label.
Unsaved names the pending action and the project it affects. The explanation
distinguishes checking the saved copy from exporting a particular package.
Check uses Save and check and export uses Save and export.
The existing Save and continue, Use saved version, Don't save and Cancel meanings,
draft blockers and resolution paths remain available. Navigation-only status is
omitted from the dialog without changing stored diagnostics. Full errors remain
readable/selectable. Headless cases cover form fields/cancellation, existing
Unicode picker routing and named publication/replacement rejection. No native
picker, keyboard/OS accessibility or screenshot acceptance is claimed.

### Step 7 implementation and verification boundary

Below 800 pt host width or 400 pt host height, a scrolling tab strip exposes
every saved area and gives the selected area the remaining space. Returning to
a larger host restores the exact existing split tree, ratios and IDs. This
applies to main and detached hosts; only visible leaves remain drop targets.
Each host remembers its local display separately from global activation; idle
or disabled hosts never activate themselves merely to draw a fallback.
The 320×240 OS minimum is retained rather than imposing a new product minimum.
At compact widths the shell uses Menu with the same four command groups;
Engine/Additional views are presentation names for the unchanged group IDs.

In a wide Engine overview (at least 1120 pt wide and 400 pt high), search,
owner filters and the group strip share the 360 pt list column. Group rows
use 26 pt with an authored participation badge. A search across owners
retains the second line. The right column starts alongside search to keep
the actions and Project choices in view. Working configuration opens the
project and basis details. Pending changes and unknown basis stay visible.
Project choices shows the authored FXAA and SSAO states at the reference
time. An absent pass differs from a disabled or unresolved pass. How settings
are resolved holds the full explanation. Preparation errors, pending work
and unsaved edits remain visible. Prepare removal keeps the same checks and
uses a warning outline. The unsaved dialog omits the routine renderer startup
confirmation and retains save errors.

The Assets grid uses the remaining list height after the header for the
folder layout. A row of 96 pt tiles fits at 98 pt of list height. In a
shorter view folder widths follow the measured caption and icon inset.

In short views the Engine summary gives fact names room before wrapping.
The group selector and navigation share a row. Extra messages scroll with
the controls. Assets moves its commands and search to menus, shows file rows
without changing the stored grid preference and opens details in place.
A new short graph can shift once to expose the first port row without
changing zoom. Overlapping graph help moves to a tooltip. A disabled Scene hides its
floating controls so they cannot paint or accept shortcuts over a dialog.
If a dialog opens while dragging an asset, releasing the pointer over a
disabled Scene or Inspector leaves the document unchanged.
The Scene camera and gesture hints wrap on a dark strip inside the visible
viewport. A short hint is used when space is limited. If neither fits clear
of the controls, the hint is omitted. It never captures input.

The compact Engine view has explicit Systems/Selected capability controls and
moves redundant configuration metadata into Configuration details. Unknown basis
state remains marked. Assets reserves one availability row in both Play and Edit,
so that message does not move the browser. HLSL has an empty-selection placeholder,
an existing graph-navigation action and an unbroken Used by caption. Blocked
detached views retain their geometry behind a non-allocating notice rather than
replacing their contents. Inspector's Parent/Color/Template labels are now
associated with actual controls; the regression checks their AccessKit relations.

Four explicit `verification`-only views support acceptance of the real editor:

| View | Effect and safety boundary |
| --- | --- |
| `new-project-dialog` | Opens the real form on an idle input; does not dispatch Create, a picker or publication. |
| `unsaved-dialog` | Requires an idle unchanged input, creates only a local JSON-text draft and enters the existing Quit guard. Native use requires a configured capture destination. Capture success or timeout grants the existing diagnostic `allow_close`; no Save or guard choice is dispatched. CPU/offscreen tests own their own lifetime. |
| `inspector-selected` | Opens the allowed Inspector and selects an existing resolved authored object visible under the current Hierarchy search/collapse state. A missing scene/object refuses the view. Ordinary `scene` selection is unchanged. |
| `render-selected` | In an isolated Full capture, opens a single graph area at 100% graph zoom and selects the existing SSAO pass. Refuses a missing pass. The `render` view opens the unselected graph at the same scale. |

Contracts cover real compact tab clicks and restoration, all four compact menu
groups, selected capability access, a stable availability-row origin, form and
guard file/history preservation, and hidden/deleted-object rejection. These are
registered in the same queue route. Earlier menu/picker/Inspector contracts are
adapted to the explicit new presentation rather than bypassed.

The verification record identifies the source digest and the results of
formatting, Full inventory, documentation links, Rust checks and independent
review. Compare native
screens at 100% and 150% with all six references and check physical input,
clipping and antialiasing separately. Screenshots and queue runs cover only
their recorded source snapshots. The `islands-editor-01` stage uses fast PR
checks and a full Windows and Linux matrix in the final merge group.
Body text remains 14 pt. Steps 8–9 and changes to the default font size or
product behaviour require separate decisions. The step 5 zoom limit remains.

<a id="acceptance"></a>

## Acceptance

Code-only checks did not find the problems this design fixes, so acceptance is by screenshots of the running editor.

1. Build the editor and capture each screen at 1580×940 and 100% zoom, then at 1100×700 and 150%. The Linux software-Vulkan route used for the audit works (`libasound2-dev`, `pkg-config`, `libxkbcommon-dev`, DXC from `scripts/linux-toolchain.json`); on Windows use the usual capture path.
2. Compare each capture with the PNG in `ui-islands/screens/` side by side. Required: same layout, same island and gap shape, same header and row heights (measure on the capture: top row 32, status bar 20, panel header 30, strip 26, row 26, field 24), same colours within 3 levels per channel, same icon style. Text content may differ.
3. Required behaviour: no text touches an island edge; no clipped last line; scroll bars wherever content is cut; no nested rounded panels; the viewport touches the island edge on all four sides with rounded corners; only one primary (blue) button per view.
4. At 150% and in a 800×500 window every panel stays reachable (tab or scroll); none disappears silently.
5. Existing tests and `quick` verification stay green; add no test that depends on exact pixels except the metric constants.

<a id="defects"></a>

## Defect list found in the real editor

From the audit of main `f60ad27` (screens in [ui-islands/before/](ui-islands/before/)). Items marked "design" are fixed by this document; the others are separate work for the steps above.

| # | Defect | Spec relation | Fix |
| --- | --- | --- | --- |
| 1 | Zero panel padding, text touches island edges | Required by the old `native_density` | Design: 6 pt padding |
| 2 | Engine tab is a wall of text with internal jargon | Silent | Design: Engine screen; shorten texts in step 4 |
| 3 | Inspector: unlabeled Root drop-down, colour swatch, "No template"; drafts block at the top; bottom cut without scroll bar | Silent | Step 4: labelled rows, drafts line at the bottom, scroll bar |
| 4 | Status bar text glued ("…appliedt=0.00") | Silent | Step 2 |
| 5 | Folder tile name truncated ("mod…") | Silent | Step 4: two-line names |
| 6 | "Active window: … (area N)" in the status bar and in the unsaved dialog | Silent | Steps 2 and 6: remove |
| 7 | Window minimum 320×240 is too small for the layout; at 150% or 800×500 panels silently vanish or are cropped | Responsive route allowed; no minimum required | Step 7: raise the minimum or collapse into tabs with scrolling |
| 8 | On Play the Assets panel jumps down about 24 pt (extra line) | Silent | Step 7: reserve the line or show it in the status bar |
| 9 | File > New Project mixes configuration and scene choice in one flat menu with a raw id as title | Silent | Step 6: New Project dialog |
| 10 | Render graph node text about 8 px; canvas clipped, node "ao" cut | Contradicts "no essential 10-point microcopy" | Step 5 |
| 11 | Unsaved dialog does not name the action; "Use saved version" unclear for a new project | D01 requires the three labels | Step 6 names the action and preserves the available choices |
| 12 | Custom/HLSL: empty drop-down without placeholder, "Used by" wraps, dead-end empty state | Silent | Step 7 |
| 13 | Windows menu gains a "Legacy" group after opening the Engine tab; Composition items use internal names | Silent | Step 7 |
| 14 | Opening the dialog on the Engine/Module Blueprint tab inserts a line and shifts the layout | Silent | Step 7 |

Not audited: Windows DPI and fonts, native file pickers, a real export run, the Game view.

<a id="superseded"></a>

## What is superseded

| Document | Superseded | Still valid |
| --- | --- | --- |
| [editor-ui-spec.md](editor-ui-spec.md) | Spacing, typography, row heights, icon grid, chrome sizes, the whole `native_density` paragraph, all colours | Command ownership, interaction rules, states, accessibility, overlay behaviour |
| [editor-ui-tokens.json](editor-ui-tokens.json) | `spacing`, `typography`, `chrome`, `control`, `color`, `native_density` | `workspace`, `divider`, `overlay`, `tooltip`, `graph` pin and zoom limits, `assets` and `hierarchy` widths until their screens are reworked |
| [editor-ui-design.md](editor-ui-design.md) | The colour and density sections | Rationale for structure, workflows and open choices |
| [editor-ui-views.md](editor-ui-views.md), [editor-ui-windows.md](editor-ui-windows.md), [editor-ui-dialogs.md](editor-ui-dialogs.md), [editor-ui-menus.md](editor-ui-menus.md) | Any point size, colour or padding quoted there | Content, commands, button labels and states |

When a number in these documents conflicts with [editor-ui-islands-tokens.json](editor-ui-islands-tokens.json), the tokens file wins.

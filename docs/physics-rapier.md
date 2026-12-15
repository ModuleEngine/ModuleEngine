# Rapier physics

[English](physics-rapier.md) | [Русский](ru/physics-rapier.md) | [Documentation](README.md)

R6.1 supplies 3D rigid bodies, colliders, joints, contact events and queries.
In Full, add one **Rapier physics** system (`physics.rapier`) to the authored
execution graph. Bind its **world** and **events** ports to the existing
`GameWorld` and `GameEvents` resources. A node's optional `params.gravity`
is a three-element vector. The default is `[0, -9.81, 0]`. Put systems
that drive body transforms before physics. Put consumers of current-tick
queries and collisions after physics, with an `after` instance dependency
where the graph must enforce that order.

The Player export selects the `rapier-physics` native feature from the active
composition and verifies its module and schema pins. Full source inventories
include the installed physics implementation so the project can enable it later.
Team uses its frozen graph. A compiled-in capability alone never advances
physics. The minimal Player does not depend on Rapier.

Rapier declares `physics.step@1` and `physics.queries@1` in its native provider
registration. The system registry accepts one scheduled step provider per
graph and validates query publication against the registered capability.
Scene resolves the scheduled provider in its accepted preview and draws lines
through the provider's optional `PhysicsDebugDraw` interface. The step's
saved ID, its component schemas and the Custom Rust query wire format keep
their existing pins.

The default Editor includes Rapier. To build Editor with the three games and
without the provider, use
`cargo build --locked -p module-engine-editor --no-default-features --features desktop,arpg,puzzle,g1`.
In this build the Two Arenas template creates the planar schedule. Projects
that already require a Rapier pin need a build with `rapier-physics`.

<a id="axis-aligned-box-physics"></a>

## Axis-aligned box physics

A Full Editor built with `--features aabb-physics` can schedule
**Axis-aligned box physics** (`physics.aabb`). Bind its **world** port to
`GameWorld` and place query consumers after it. The authored schedule allows
one physics provider. Two Arenas still creates a Rapier schedule when
Rapier is installed and uses its planar schedule otherwise. Player export
selects `aabb-physics` for the AABB schedule and verifies the exact
`physics.aabb` module, system-state and component schema pins through the
existing Engine lock. AABB has its own component namespace and leaves
legacy Rapier attachments and pins intact.

Attach `physics.aabb.box` to an unrotated scene root. Its version 1 schema
has `kind` (`fixed` by default or `dynamic`), `half_extents` (0.5 on each
axis by default), `linear_velocity` (zero by default, dynamic bodies only)
and `sensor` (false by default). Half extents are in the range 0.001–10000
in world units. Positions and initial velocities must stay within ±10000.
The step accepts the same `params.gravity` vector and default as Rapier,
within ±10000 on each axis. Visual scale leaves box dimensions unchanged.

At 60 Hz, the solver adds gravity to velocity, sweeps each dynamic box
against fixed solid boxes in X, Y, Z order and zeros velocity on blocked
axes. A dynamic box can slide along a wall. Sensors are included only in
queries that request them and never block motion. Dynamic pairs pass through
each other. A dynamic solid box that starts a tick inside a fixed solid
box rejects the tick. Fixed transforms are read anew, and a transform edit
can teleport a dynamic box while keeping its velocity. Editing its box spec
or replacing the entity reseeds velocity. The previous query scene and
velocities are restored if a later system or commit hook rejects. Each Play
session owns its own solver.

Both providers publish Core ray, cast and overlap queries from the completed
step. AABB uses Parry geometry tests for a ball, box or Y-up capsule query,
including rotated query shapes, against simulated axis-aligned boxes. It
uses normalized directions, stable object IDs, sorted overlaps and the same
sensor and exclusion filters. Equal-distance hits use the lowest object ID.
Removing or replacing an entity discards its old hit in the same tick.
AABB supports zero-rotation box bodies and fixed obstacles. Rapier is the
provider for angular motion, general rigid-body contacts, joints, contact
events and Scene physics debug drawing.

The `mf71-aabb-slot` Release check in the [contracts profile](verification.md#profiles)
runs the same authored scene through both native Player compositions and
GameHost, then repeats without a provider. It checks a falling box, queries,
installation and pins, rejection and repeatability. The timing sample measures
CPU time per headless Host tick with three objects. It provides neither a
preset frame-rate measurement nor a broad-phase scaling comparison.

## Game collision rules

Crate Garden uses integer grid occupancy and game rules for walls, crate pushes
and goals. It runs without a physics step. Two Arenas keeps the existing planar
character movement, axis order and sliding. Its **Two arenas** creation template
adds a Rapier step between **Movement** and **Collisions** and gives the blocking
walls fixed box colliders when Rapier is installed. For an `obstacle` object,
**Collisions** asks the preceding query provider whether it handles the solid
geometry in this tick. Rapier uses its existing non-sensor classification.
A collider without `obstacle` does not block this character controller.
Author collision shapes tall enough to cover the intended range of actor heights.
The controller corrects X/Z only and retains the current Y published by the
preceding physics step, including a dynamic root actor falling under gravity.
Its position history is not an authoritative copy of the full physics pose.

Existing graphs without a preceding physics step and obstacles without a solid
collider use the planar `obstacle.half_extents` rule. The same fallback applies
to actor radii outside the physics query range. Each planar axis uses the
circle/rectangle contact interval to prevent a segment from passing completely
through a fallback obstacle, even when the bounded axis increments are longer
than its thickness. Exact tangency, ordinary endpoint-overlap rejection and
X-before-Z sliding are retained. This does not add vertical collision geometry
to the planar fallback or change the provider's overlap-based controller path.
Combat hit regions, target
eligibility, portal conditions, and game events stay under ARPG rules. Export
selects Rapier for the new template and omits it for graphs without the step.

## Authoring

Attach the components in Inspector once the system is active. An object can
have one body, one collider and one joint. A body or collider belongs on a
scene root. Visual descendants can follow the root transform. Shape sizes,
collider offsets and joint anchors use world units. Changing a visual
`Transform.scale` does not resize a collision shape. Vector fields accept XYZ
values. `Transform.rotation` uses the same radians and rotation order as
the rest of Scene.

| Component | Fields and behavior |
| --- | --- |
| `physics.rigid_body` | `kind` is `dynamic` (default), `fixed` or position-based `kinematic`. `mass` is additional mass besides the attached collider's density contribution. The default is 1. `linear_velocity` and `angular_velocity` seed a new body, `gravity_scale` defaults to 1, and `ccd` extends the continuous sweep to moving targets. Rapier also sweeps fast ordinary bodies against fixed targets. Systems can move kinematic bodies by writing their ECS transform and teleport dynamic bodies through the same transform. Editing a body specification creates a fresh body with its configured velocities. |
| `physics.collider` | `kind` is `box` (default), `ball` or `capsule_y`. Use `half_extents` for a box, `radius` for a ball and `half_height` plus `radius` for a capsule. Capsule half height excludes its caps. `offset` is local to the object's pose. `sensor` reports intersections without a contact force. `density`, `friction` and `restitution` configure contact and mass properties. A collider on an object without a body is static. |
| `physics.joint` | The object must have a body. `target` names another body by its stable scene-local object ID. Null leaves the joint inactive until a target is selected. `kind` is `fixed` (default), `spherical`, `revolute` or `prismatic`. `anchor` and `target_anchor` are local to the two bodies. Revolute and prismatic joints use the normalized `axis` in each body's local frame. `contacts_enabled` defaults to false for the linked pair. |

Scale and offsets should be set on the shapes the system actually simulates.
Shape dimensions range from 0.001 to 10,000. Invalid components and missing
joint targets reject the candidate through the shared schema contract.
Direct runtime attachments must carry effective values for all schema fields.
Native code can use `ComponentRegistry::resolve_component` to apply defaults
before inserting a payload into the ECS. Inspect or open authored data with the capability inactive to retain its
archived values, including fields unknown to the installed schema.

**Physics** in Scene toggles the authored preview wireframe. In narrow panes
it is in the **Scene** menu. The preview shows root body axes, colliders,
sensors and joint anchors. It follows the accepted author-preview position
and camera while editing, including while Game has a separate Play copy.
The Editor adapts the selected solver's debug draw into a `SceneOverlayProvider`
for the accepted preview world. The viewport caches the lines per preview
revision and draws them over the matching presented image with its camera.
Scene framing, projection and picking share Core's `CAMERA_PROJECTION` with
the renderers. The projection retains the 55-degree vertical field of view
and the 0.08/2000 perspective clip distances used for picking and Vulkan.

## Fixed tick, queries and events

Bevy and the Core journal retain ownership of entity identity, components and
transforms. Each session has its own Rapier solver, stepped once per accepted
60 Hz tick in the authored order. Dynamic poses are written through the ECS
journal. The solver reads rigid bodies and colliders from typed projections
of their exact authored JSON. An edit replaces the projection for that
value, and the same tick reads the edited value. The joint input uses JSON.
Rapier handles and contact history stay in the solver.

Rejection at any later system, including a commit hook, restores the
previous solver, world and events. The solver checkpoints its complete
state every eight accepted steps. On rejection it restores the checkpoint
and replays up to seven accepted inputs, including stable IDs, lifetimes,
specifications and the poses read at the physics step. Scratch buffers
are rebuilt. Queries read the completed physics step for the current tick.
A scene transition, Restart or Stop ends the previous solver's lifetime.
See the [CCD and glTF baseline](evidence/mf-3b.3/README.md).
Rapier is built with `enhanced-determinism`. Stable
insertion order and equal recorded inputs matter for replay. Cross-platform
agreement of the whole Host requires additional evidence.
[Rapier determinism](https://rapier.rs/docs/user_guides/rust/determinism/)

Native systems use `SystemContext::query_physics`. Custom Rust uses
`ScriptContext::query_physics`. Both accept the Core `PhysicsQuery` enum.
Its `Ray` and `Cast` variants return the first collider as a stable object
ID, the distance in world units and the query origin advanced to that
distance. Cast sweeps a ball, box or Y-up capsule at the specified orientation.
`Overlap` returns sorted object IDs. A filter may exclude one object and
include sensors. Directions can have any finite nonzero length. An initial
overlap can hit at distance zero. Misses return `Hit(None)` or an empty
overlap. Queries reject invalid input and overlaps beyond 4096 objects.

The available geometry is the completed physics step in the current tick.
ECS operations after that step enter the solver on the next tick. An object
removed or replaced between physics and a consumer cannot be hit as its old
incarnation. Without a preceding physics step, queries return `Unavailable`.
Use `physics_queries_available()` to check. Native tests that call a system
directly can construct the context with `SystemContext::new`. Custom queries go through the
current invocation's worker exchange and share its deadline, up to 64 calls
per update.

The named `GameEvent` values `physics.collision_started` and
`physics.collision_stopped` carry `{"a": <u64>, "b": <u64>, "sensor": <bool>}`.
IDs are ascending. The physics step emits pair edges in ascending pair order
and keeps Rapier order within a pair. They are facts about the simulated
contact and can include a removed collider. The same tick's later systems and
scripts read these events through the existing event stream. A rejected step
publishes no events from the rejected tick. GameHost exposes one-shot events
from the ticks committed in its current step invocation.

<a id="verify"></a>

## Verification

The `r62-gameplay-collisions` step in the `contracts` profile replays the ten
Crate Garden solutions with Rapier absent and installed but inactive. For Two
Arenas it feeds the same controls through the legacy and Rapier Player
compositions, checks wall blocking and sliding, then compares poses, combat and
events through both scenes to victory. Moving only the physical wall collider
changes the stop point and confirms that the Rapier path is used. The combat
fixture increases player health and runs headless.

```powershell
cargo test --locked -p module-engine-physics-rapier --features debug-draw
cargo test --locked --release -p module-engine-two-arenas acceptance::custom_rust_queries_share_the_physics_step_and_rollback -- --exact --ignored --nocapture --test-threads=1
cargo test --locked --release -p module-engine-two-arenas acceptance::release_s2_with_projectiles_stays_within_one_ms_per_tick -- --exact --ignored --nocapture --test-threads=1
```

Replay feeds identical recorded input to two fresh sessions and compares full
ordered traces of poses, events and query results. The GameHost rollback
check rejects a collision tick at a later commit, compares the accepted state
and retries against a fresh reference. The explicitly run Custom variant
uses two actual workers, one before and one after physics. The post-step
worker writes user stdout before and after a real Rapier query and returns
the expected hit through the dedicated response channel.

The S2 physics measure uses the stock 20-enemy Small monsters encounter and
its compiled controller in a headless GameHost. Only the fixture adds seven
static environment colliders, kinematic actor colliders and 32 active CCD
projectiles, recycling one stable ID per tick. Every sampled tick must
retain Playing, 20 living enemies and the projectile load. Each of three
Release runs emits all 120 scored durations after 15 warmup ticks and checks
the maximum against 1 ms. Timing covers the real physics step, including
checkpointing, ECS synchronization, solver work, event generation and staged
writes. The fixture does not measure native viewport FPS.

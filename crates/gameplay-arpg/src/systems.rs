use super::*;
use crate::components::{Ai, Health, Melee, Obstacle, Portal};
use crate::queries::{attack_direction, distance, normalized, read_actor, world_component};
use crate::state::read_frame;
use module_engine_core::hot_path_probe::{Site, sample};
use std::{borrow::Cow, num::NonZeroUsize, sync::OnceLock};

type TickFn = fn(&mut SystemContext<'_>, &mut ArpgFrame, &mut Value) -> Result<(), String>;
type BuiltinConfiguration = (
    GameplaySystemRole,
    Option<TickFn>,
    Vec<(&'static str, &'static str, ResourceAccess)>,
    Vec<&'static str>,
);
struct NativeSystem(TickFn);
impl ExecutableSystem for NativeSystem {
    fn tick_data_contribution(&self) -> Option<&str> {
        Some(manifest::MANIFEST.contribution)
    }
    fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        if let Some(result) =
            ctx.with_tick_data::<ArpgFrame, _>(|ctx, frame| (self.0)(ctx, frame, state))
        {
            return result;
        }
        let mut frame = read_frame(ctx.game_state())?;
        frame.ensure_tick(ctx.game_state());
        (self.0)(ctx, &mut frame, state)?;
        ctx.world_mut("world")?.set_arpg(frame)
    }
}

pub(crate) fn register_arpg_systems(registry: &mut SystemRegistry) {
    use ResourceAccess::{Read, ReadWrite, Write};
    let configs: [BuiltinConfiguration; 8] = [
        (
            manifest::INPUT,
            Some(input_system),
            vec![
                ("world", "GameWorld", ReadWrite),
                ("input", "GameInput", Read),
            ],
            vec![],
        ),
        (
            manifest::AI,
            Some(ai_system),
            vec![("world", "GameWorld", ReadWrite)],
            vec![],
        ),
        (
            manifest::MOVEMENT,
            Some(movement_system),
            vec![
                ("world", "GameWorld", ReadWrite),
                ("previous", "Positions", Write),
            ],
            vec![],
        ),
        (
            manifest::COLLISION,
            Some(collision_system),
            vec![
                ("world", "GameWorld", ReadWrite),
                ("previous", "Positions", Read),
            ],
            vec![],
        ),
        (
            manifest::COMBAT,
            Some(combat_system),
            vec![
                ("world", "GameWorld", ReadWrite),
                ("events", "GameEvents", ReadWrite),
            ],
            vec![],
        ),
        (
            manifest::HEALTH,
            Some(health_system),
            vec![
                ("world", "GameWorld", ReadWrite),
                ("events", "GameEvents", ReadWrite),
            ],
            vec![],
        ),
        (
            manifest::PORTALS,
            Some(portal_system),
            vec![
                ("world", "GameWorld", ReadWrite),
                ("events", "GameEvents", ReadWrite),
            ],
            vec![],
        ),
        (
            manifest::AUDIO,
            None,
            vec![("events", "GameEvents", ReadWrite)],
            vec![],
        ),
    ];
    for (role, step, ports, requires) in configs {
        let id = role.module;
        let descriptor = SystemDescriptor {
            id: id.into(),
            state_schema: format!("{id}/1"),
            components: match role {
                manifest::INPUT => vec![manifest::PLAYER_COMPONENT],
                manifest::AI => vec!["actor", "ai", "health", "melee"],
                manifest::MOVEMENT => vec!["actor"],
                manifest::COLLISION => vec!["actor", "obstacle"],
                manifest::COMBAT => vec!["actor", "health", "melee"],
                manifest::HEALTH => vec!["health", manifest::PLAYER_COMPONENT, "boss"],
                manifest::PORTALS => vec![
                    "portal",
                    "persistent",
                    manifest::PLAYER_COMPONENT,
                    "actor",
                    "health",
                ],
                _ => vec![],
            }
            .into_iter()
            .map(Into::into)
            .collect(),
            ports: ports
                .into_iter()
                .map(|(name, data_type, access)| SystemPort {
                    name: name.into(),
                    data_type: data_type.into(),
                    access,
                })
                .collect(),
            requires: requires.into_iter().map(Into::into).collect(),
        };
        let reads: &'static [&'static str] = match role {
            manifest::INPUT => &[manifest::PLAYER_COMPONENT],
            manifest::AI => &[
                ECS_TRANSFORM,
                "actor",
                "ai",
                "health",
                "melee",
                manifest::PLAYER_COMPONENT,
            ],
            manifest::MOVEMENT => &[ECS_TRANSFORM, "actor"],
            manifest::COLLISION => &[ECS_TRANSFORM, "actor", "obstacle"],
            manifest::COMBAT => &[
                ECS_TRANSFORM,
                "actor",
                "health",
                "melee",
                manifest::PLAYER_COMPONENT,
            ],
            manifest::HEALTH => &["health", manifest::PLAYER_COMPONENT, "boss"],
            manifest::PORTALS => &[
                ECS_TRANSFORM,
                "portal",
                "persistent",
                manifest::PLAYER_COMPONENT,
                "actor",
                "health",
            ],
            _ => &[],
        };
        let writes: &'static [&'static str] = match role {
            manifest::MOVEMENT | manifest::COLLISION => &[ECS_TRANSFORM],
            manifest::COMBAT => &["health"],
            manifest::HEALTH => &[ECS_OBJECT_DATA],
            _ => &[],
        };
        registry
            .register_with_access(descriptor, EcsAccess { reads, writes }, move |params| {
                if !params.is_null() && params.as_object().is_none_or(|o| !o.is_empty()) {
                    return Err("Built-in system configuration belongs to object components; params must be empty".into());
                }
                match step {
                    Some(step) => Ok(Box::new(NativeSystem(step))),
                    None => Ok(Box::new(AudioSystem)),
                }
            })
            .expect("Unique built-in system module");
    }
}

fn input_system(
    ctx: &mut SystemContext<'_>,
    frame: &mut ArpgFrame,
    _: &mut Value,
) -> Result<(), String> {
    let mut movement = ctx.input.movement();
    let length = (movement[0] * movement[0] + movement[1] * movement[1]).sqrt();
    if length > 1. {
        movement = normalized(movement);
    }
    for id in ctx.game.world.entities_with(&["player"]) {
        let Some(lifetime) = ctx.game.world.lifetime(id) else {
            continue;
        };
        frame.intentions.insert(
            id,
            GameIntent {
                movement,
                aim: ctx.input.aim_world(),
                attack: ctx.input.attack(),
                lifetime: Some(lifetime),
            },
        );
    }
    Ok(())
}

fn current_health(world: &EcsWorld, id: u64) -> f32 {
    world_component::<Health>(world, id, "health").map_or(1., |health| health.current)
}

struct AiTarget<'a> {
    position: [f32; 3],
    team: Cow<'a, str>,
    health: f32,
}

struct AiDecision<'a> {
    id: u64,
    position: [f32; 3],
    team: Cow<'a, str>,
    aggro_radius: f32,
    target: OnceLock<([f32; 3], f32)>,
}

struct AiSearch<'a> {
    targets: &'a [AiTarget<'a>],
    decisions: &'a [AiDecision<'a>],
}

impl JobChunks for AiSearch<'_> {
    fn run_chunk(&self, start: usize, end: usize) {
        for decision in &self.decisions[start..end] {
            let target = self
                .targets
                .iter()
                .filter(|target| target.team != decision.team && target.health > 0.)
                .min_by(|a, b| {
                    distance(decision.position, a.position)
                        .total_cmp(&distance(decision.position, b.position))
                });
            let Some(target) = target else { continue };
            let d = distance(decision.position, target.position);
            if d > decision.aggro_radius {
                continue;
            }
            decision
                .target
                .set((target.position, d))
                .expect("one job per decision");
        }
    }
}

fn actor_team(actor: Cow<'_, crate::components::Actor>) -> Cow<'_, str> {
    match actor {
        Cow::Borrowed(actor) => Cow::Borrowed(actor.team.as_str()),
        Cow::Owned(actor) => Cow::Owned(actor.team),
    }
}

fn ai_system(
    ctx: &mut SystemContext<'_>,
    frame: &mut ArpgFrame,
    _: &mut Value,
) -> Result<(), String> {
    const CHUNK_SIZE: NonZeroUsize = NonZeroUsize::new(8).unwrap();
    let world = &ctx.game_state().world;
    let targets: Vec<_> = world
        .entities_with(&["actor"])
        .into_iter()
        .filter_map(|id| {
            Some(AiTarget {
                position: world.object(id)?.transform.translation,
                team: actor_team(read_actor(world, id)?),
                health: current_health(world, id),
            })
        })
        .collect();
    let decisions: Vec<_> = world
        .entities_with(&["ai", "actor"])
        .into_iter()
        .filter_map(|id| {
            let ai = world_component::<Ai>(world, id, "ai");
            let actor = read_actor(world, id);
            Some(AiDecision {
                id,
                position: world.object(id)?.transform.translation,
                team: actor_team(actor?),
                aggro_radius: ai?.aggro_radius,
                target: OnceLock::new(),
            })
        })
        .collect();
    ctx.jobs()?.for_each_chunk(
        decisions.len(),
        CHUNK_SIZE,
        &AiSearch {
            targets: &targets,
            decisions: &decisions,
        },
    );
    // Publish in actor order after all jobs have finished.
    for decision in decisions {
        let Some((target, d)) = decision.target.into_inner() else {
            continue;
        };
        let melee = world_component::<Melee>(world, decision.id, "melee");
        let attack = melee.as_ref().is_some_and(|m| d < m.range * 0.85);
        let movement = if attack {
            [0., 0.]
        } else {
            normalized([
                target[0] - decision.position[0],
                target[2] - decision.position[2],
            ])
        };
        let Some(lifetime) = world.lifetime(decision.id) else {
            continue;
        };
        frame.intentions.insert(
            decision.id,
            GameIntent {
                movement,
                aim: target,
                attack,
                lifetime: Some(lifetime),
            },
        );
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PreviousPosition {
    /// Previously published Positions resources contained only coordinate arrays.
    Legacy([f32; 3]),
    Current {
        position: [f32; 3],
        lifetime: u64,
    },
}

fn movement_system(
    ctx: &mut SystemContext<'_>,
    frame: &mut ArpgFrame,
    _: &mut Value,
) -> Result<(), String> {
    let dt = ctx.dt;
    let world = &mut ctx.world_mut("world")?.world;
    let mut previous = BTreeMap::new();
    for (id, intent) in &frame.intentions {
        let Some(lifetime) = world.lifetime(*id) else {
            continue;
        };
        if intent.lifetime.is_some_and(|previous| previous != lifetime) {
            continue;
        }
        let Some(speed) = read_actor(world, *id).map(|actor| actor.speed) else {
            continue;
        };
        let Some(transform) = world.transform_mut(*id) else {
            continue;
        };
        previous.insert(
            *id,
            PreviousPosition::Current {
                position: transform.translation,
                lifetime,
            },
        );
        transform.translation[0] += intent.movement[0] * speed * dt;
        transform.translation[2] += intent.movement[1] * speed * dt;
    }
    ctx.set_resource(
        "previous",
        serde_json::to_value(previous).map_err(|e| e.to_string())?,
    )
}

/// Clip one planar axis against the exact circle/rectangle contact interval.
/// At fixed perpendicular coordinate, the rounded rectangle is a single open
/// interval. Crossing it is blocked regardless of travel distance or step cap.
fn planar_axis_limit(
    start: [f32; 3],
    wanted: f32,
    axis: usize,
    center: [f32; 3],
    extents: [f32; 2],
    radius: f32,
) -> f32 {
    let other = 2 - axis;
    let extent = extents[axis / 2] as f64;
    let perpendicular =
        ((start[other] as f64 - center[other] as f64).abs() - extents[other / 2] as f64).max(0.);
    let radius = radius as f64;
    if perpendicular >= radius {
        return wanted; // Exact tangency is permitted.
    }
    let reach = extent + (radius * radius - perpendicular * perpendicular).sqrt();
    let low = center[axis] as f64 - reach;
    let high = center[axis] as f64 + reach;
    let from = start[axis] as f64;
    let to = wanted as f64;
    if to > low && to < high {
        // Preserve the established endpoint-overlap rejection (and ordinary
        // controller spacing). Only an otherwise missed crossing needs clipping.
        return wanted;
    }
    let boundary = if from <= low && to > low {
        low
    } else if from >= high && to < high {
        high
    } else {
        // Preserve escape from an initial overlap; an endpoint still inside
        // is rejected by the existing overlap predicate.
        return wanted;
    };
    let rounded = boundary as f32;
    // Round toward the starting side so f32 never puts contact inside the wall.
    if from <= low && rounded as f64 > boundary {
        rounded.next_down()
    } else if from >= high && (rounded as f64) < boundary {
        rounded.next_up()
    } else {
        rounded
    }
}

fn collision_system(
    ctx: &mut SystemContext<'_>,
    _frame: &mut ArpgFrame,
    _: &mut Value,
) -> Result<(), String> {
    let previous: BTreeMap<u64, PreviousPosition> = sample(Site::ArpgPrevious, || {
        serde_json::from_value(ctx.resource("previous")?.clone()).map_err(|e| e.to_string())
    })?;
    let physics_available = ctx.physics_queries_available();
    let obstacles: Vec<_> = ctx
        .game
        .world
        .entities_with(&["obstacle"])
        .into_iter()
        .filter_map(|id| {
            Some((
                id,
                ctx.game.world.object(id)?.transform.translation,
                world_component::<Obstacle>(&ctx.game.world, id, "obstacle")?.half_extents,
                physics_available
                    && sample(Site::ArpgColliderSensor, || {
                        ctx.is_solid_physics_obstacle(id)
                    }),
            ))
        })
        .collect();
    let physics_obstacles: BTreeSet<_> = obstacles
        .iter()
        .filter_map(|&(id, _, _, physics)| physics.then_some(id))
        .collect();
    for (id, previous) in previous {
        let start = match previous {
            PreviousPosition::Legacy(position) => position,
            PreviousPosition::Current { position, lifetime } => {
                if ctx.game.world.lifetime(id) != Some(lifetime) {
                    continue;
                }
                position
            }
        };
        let Some(radius) = read_actor(&ctx.game.world, id).map(|actor| actor.radius) else {
            continue;
        };
        let Some(object) = ctx.game.world.object(id) else {
            continue;
        };
        let wanted = object.transform.translation;
        // The controller owns X/Z only. A preceding physics step owns the
        // accepted height (including gravity), even when planar input is zero.
        let mut p = [start[0], wanted[1], start[2]];
        // Retain bounded axis alternation for provider overlaps and sliding.
        // Fallback geometry is swept continuously inside each increment.
        let count = ((distance(start, wanted) / (radius * 0.5)).ceil() as usize).clamp(1, 128);
        let delta = [
            (wanted[0] - start[0]) / count as f32,
            (wanted[2] - start[2]) / count as f32,
        ];
        // The legacy sweep allows exact tangency. Rapier's overlap includes it.
        let query_radius = radius.next_down();
        let use_physics =
            !physics_obstacles.is_empty() && (0.001..=10_000.).contains(&query_radius);
        let blocks = |p: [f32; 3]| -> Result<bool, String> {
            if obstacles.iter().any(|(_, center, extents, physics)| {
                if *physics && use_physics {
                    return false;
                }
                let dx = (p[0] - center[0]).abs() - extents[0];
                let dz = (p[2] - center[2]).abs() - extents[1];
                dx.max(0.).powi(2) + dz.max(0.).powi(2) < radius * radius
            }) {
                return Ok(true);
            }
            if use_physics {
                let result = ctx
                    .query_physics(&PhysicsQuery::Overlap {
                        shape: PhysicsShape::Ball {
                            radius: query_radius,
                        },
                        pose: PhysicsPose {
                            position: p,
                            ..Default::default()
                        },
                        filter: PhysicsQueryFilter {
                            exclude_object: Some(id),
                            ..Default::default()
                        },
                    })
                    .map_err(|error| error.to_string())?;
                let PhysicsQueryResult::Overlap(hits) = result else {
                    return Err("Expected a physics overlap for ARPG obstacles".into());
                };
                return Ok(hits.iter().any(|hit| physics_obstacles.contains(hit)));
            }
            Ok(false)
        };
        for _ in 0..count {
            let mut next = p;
            next[0] += delta[0];
            for &(_, center, extents, physics) in &obstacles {
                if !physics || !use_physics {
                    next[0] = planar_axis_limit(p, next[0], 0, center, extents, radius);
                }
            }
            if delta[0] != 0. && !blocks(next)? {
                p = next;
            }
            next = p;
            next[2] += delta[1];
            for &(_, center, extents, physics) in &obstacles {
                if !physics || !use_physics {
                    next[2] = planar_axis_limit(p, next[2], 2, center, extents, radius);
                }
            }
            if delta[1] != 0. && !blocks(next)? {
                p = next;
            }
        }
        ctx.world_mut("world")?
            .world
            .transform_mut(id)
            .expect("Existing actor")
            .translation = p;
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Swing {
    /// Missing in legacy state; bind it to the current entity once on load.
    #[serde(default)]
    lifetime: Option<u64>,
    cooldown: f32,
    remaining: f32,
    windup: f32,
    direction: [f32; 2],
    hit: Vec<u64>,
    #[serde(default)]
    hit_lifetimes: BTreeMap<u64, u64>,
    active: bool,
}
fn combat_system(
    ctx: &mut SystemContext<'_>,
    frame: &mut ArpgFrame,
    state: &mut Value,
) -> Result<(), String> {
    let mut swings: BTreeMap<u64, Swing> = if state.is_null() {
        BTreeMap::new()
    } else {
        serde_json::from_value(state.clone()).map_err(|e| e.to_string())?
    };
    // Capture eligibility before applying this tick's damage. Simultaneous
    // attackers retain their swing even if an earlier attacker kills them.
    let attackers: Vec<_> = ctx
        .game
        .world
        .entities_with(&["actor", "melee"])
        .into_iter()
        .filter_map(|id| {
            read_actor(&ctx.game.world, id)?;
            Some((
                id,
                ctx.game.world.object(id)?.transform.translation,
                world_component::<Melee>(&ctx.game.world, id, "melee")?,
                current_health(&ctx.game.world, id),
            ))
        })
        .collect();
    for (id, pos, melee, hp) in attackers {
        if hp <= 0. {
            continue;
        }
        let Some(lifetime) = ctx.game.world.lifetime(id) else {
            continue;
        };
        let swing = swings.entry(id).or_default();
        if swing.lifetime.is_some_and(|previous| previous != lifetime) {
            *swing = Swing::default();
        }
        swing.lifetime = Some(lifetime);
        let hit_lifetimes = &mut swing.hit_lifetimes;
        swing.hit.retain(|target| {
            let Some(current) = ctx.game.world.lifetime(*target) else {
                return false;
            };
            *hit_lifetimes.entry(*target).or_insert(current) == current
        });
        swing
            .hit_lifetimes
            .retain(|target, _| swing.hit.contains(target));
        swing.cooldown = (swing.cooldown - ctx.dt).max(0.);
        let intent = frame
            .intentions
            .get(&id)
            .filter(|intent| intent.lifetime.is_none_or(|previous| previous == lifetime))
            .cloned()
            .unwrap_or_default();
        if intent.attack && swing.cooldown <= 0. && !swing.active {
            swing.cooldown = melee.cooldown;
            swing.remaining = melee.duration;
            swing.windup = melee.windup;
            swing.hit.clear();
            swing.hit_lifetimes.clear();
            swing.active = true;
            swing.direction = attack_direction(pos, intent.aim);
            ctx.events_resource_mut("events")?
                .push(ArpgEvent::Attack { attacker: id }.into());
        }
        if !swing.active {
            continue;
        }
        // Attack direction is captured at windup start, giving an evasion window.
        if swing.windup > 0. {
            swing.windup = (swing.windup - ctx.dt).max(0.);
            frame.telegraphs.push(AttackTelegraph {
                attacker: id,
                attacker_lifetime: Some(lifetime),
                attacker_player: Some(sample(Site::ArpgPlayerPresence, || {
                    ctx.game.world.component(id, "player").is_some()
                })),
                center: pos,
                direction: swing.direction,
                range: melee.range,
                arc: melee.arc,
                progress: 1. - swing.windup / melee.windup.max(1e-6),
            });
            continue;
        }
        let area = MeleeArea {
            center: pos,
            direction: swing.direction,
            range: melee.range,
            arc: melee.arc,
        };
        frame.attack_visuals.push(AttackVisual {
            attacker: id,
            attacker_lifetime: Some(lifetime),
            attacker_player: Some(sample(Site::ArpgPlayerPresence, || {
                ctx.game.world.component(id, "player").is_some()
            })),
            area,
            progress: (1. - swing.remaining / melee.duration).clamp(0., 1.),
        });
        let targets = ctx.game.melee_targets(id, &area);
        for target in targets {
            if swing.hit.contains(&target) {
                continue;
            }
            let Some(lifetime) = ctx.game.world.lifetime(target) else {
                continue;
            };
            let Some(position) = ctx
                .game
                .world
                .object(target)
                .map(|object| object.transform.translation)
            else {
                continue;
            };
            let Some(mut hp) = world_component::<Health>(&ctx.game.world, target, "health") else {
                continue;
            };
            hp.current = (hp.current - melee.damage).max(0.);
            let Some(health) = ctx
                .world_mut("world")?
                .world
                .component_mut(target, "health")
            else {
                continue;
            };
            // Damage owns only current; retain untouched authored fields exactly.
            let health = health
                .as_object_mut()
                .ok_or_else(|| format!("Object {target} health must be an object"))?;
            health.insert(
                "current".into(),
                sample(Site::ArpgHealthWrite, || serde_json::to_value(hp.current))
                    .map_err(|e| e.to_string())?,
            );
            swing.hit.push(target);
            swing.hit_lifetimes.insert(target, lifetime);
            frame.hit_visuals.push(HitVisual {
                attacker: id,
                target,
                target_lifetime: Some(lifetime),
                target_player: Some(sample(Site::ArpgPlayerPresence, || {
                    ctx.game.world.component(target, "player").is_some()
                })),
                position,
                damage: melee.damage,
                started_at: ctx.game.time,
                expires_at: ctx.game.time + 0.35,
            });
            ctx.events_resource_mut("events")?.push(
                ArpgEvent::Hit {
                    attacker: id,
                    target,
                    damage: melee.damage,
                }
                .into(),
            );
        }
        swing.remaining -= ctx.dt;
        if swing.remaining <= 0. {
            swing.active = false;
        }
    }
    swings.retain(|id, _| ctx.game.world.contains(*id));
    *state = serde_json::to_value(swings).map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum DeathEmission {
    // Existing game.health/1 state remains readable; rewrite it with the
    // current lifetime so subsequent ID reuse can be distinguished.
    Legacy(u64),
    Current { object: u64, lifetime: u64 },
}

/// Verification uses the same private state readers as the native systems.
/// Preserve every logical field and any extra combat data; remove only the
/// process-local incarnation metadata after checking its expected shape.
pub(crate) fn portable_native_state(module: &str, value: &Value) -> Result<Value, String> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    match module {
        "game.combat" => {
            let _: BTreeMap<u64, Swing> = serde_json::from_value(value.clone())
                .map_err(|error| format!("Invalid {module} state: {error}"))?;
            let mut portable = value.clone();
            for swing in portable
                .as_object_mut()
                .expect("Validated swing map")
                .values_mut()
            {
                let swing = swing.as_object_mut().expect("Validated swing record");
                swing.remove("lifetime");
                swing.remove("hit_lifetimes");
            }
            Ok(portable)
        }
        "game.health" => {
            let records: Vec<DeathEmission> = serde_json::from_value(value.clone())
                .map_err(|error| format!("Invalid {module} state: {error}"))?;
            for record in value.as_array().expect("Validated death records") {
                if let Some(record) = record.as_object()
                    && record
                        .keys()
                        .any(|key| key != "object" && key != "lifetime")
                {
                    return Err("Invalid game.health state: unknown death record field".into());
                }
            }
            Ok(Value::Array(
                records
                    .into_iter()
                    .map(|record| {
                        let object = match record {
                            DeathEmission::Legacy(object)
                            | DeathEmission::Current { object, .. } => object,
                        };
                        json!(object)
                    })
                    .collect(),
            ))
        }
        _ => Ok(value.clone()),
    }
}

fn health_system(
    ctx: &mut SystemContext<'_>,
    frame: &mut ArpgFrame,
    state: &mut Value,
) -> Result<(), String> {
    let records: Vec<DeathEmission> = if state.is_null() {
        vec![]
    } else {
        serde_json::from_value(state.clone()).map_err(|e| e.to_string())?
    };
    let mut emitted: BTreeMap<u64, u64> = records
        .into_iter()
        .filter_map(|record| match record {
            DeathEmission::Legacy(object) => ctx
                .game
                .world
                .lifetime(object)
                .map(|lifetime| (object, lifetime)),
            DeathEmission::Current { object, lifetime } => Some((object, lifetime)),
        })
        .collect();
    // Only retained dead entities need duplicate suppression. Removed IDs can
    // be spawned again, and a revived entity can die again in a later tick.
    emitted.retain(|id, lifetime| {
        sample(Site::ArpgHealthPresence, || {
            ctx.game.world.component(*id, "health").is_some()
        }) && current_health(&ctx.game.world, *id) <= 0.
            && ctx.game.world.lifetime(*id) == Some(*lifetime)
    });
    let dead: Vec<_> = ctx
        .game
        .world
        .entities_with(&["health"])
        .into_iter()
        .filter(|id| current_health(&ctx.game.world, *id) <= 0.)
        // Capture death metadata before removing a parent can remove another
        // dead entity in this same batch.
        .filter_map(|id| {
            Some((
                id,
                ctx.game.world.lifetime(id)?,
                sample(Site::ArpgPlayerPresence, || {
                    ctx.game.world.component(id, "player").is_some()
                }),
                sample(Site::ArpgBossFlag, || {
                    ctx.game
                        .world
                        .component(id, "boss")
                        .and_then(|v| v.get("victory_on_death"))
                        .and_then(Value::as_bool)
                        == Some(true)
                }),
            ))
        })
        .collect();
    for (id, lifetime, player, victory) in dead {
        if emitted.get(&id) == Some(&lifetime) {
            continue;
        }
        emitted.insert(id, lifetime);
        ctx.events_resource_mut("events")?
            .push(ArpgEvent::Death { object: id }.into());
        if player {
            frame.status = GameStatus::Defeat;
            ctx.world_mut("world")?.control.halted = true;
        } else {
            if victory {
                frame.status = GameStatus::Victory;
                ctx.world_mut("world")?.control.halted = true;
                ctx.events_resource_mut("events")?
                    .push(ArpgEvent::Victory.into());
            }
            if ctx.game.world.contains(id) {
                ctx.world_mut("world")?
                    .apply_commands(&[WorldCommand::Remove { id }])?;
            }
        }
    }
    emitted.retain(|id, lifetime| ctx.game.world.lifetime(*id) == Some(*lifetime));
    *state = serde_json::to_value(
        emitted
            .into_iter()
            .map(|(object, lifetime)| DeathEmission::Current { object, lifetime })
            .collect::<Vec<_>>(),
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn portal_system(
    ctx: &mut SystemContext<'_>,
    frame: &mut ArpgFrame,
    _: &mut Value,
) -> Result<(), String> {
    if frame.status != GameStatus::Playing {
        return Ok(());
    }
    let Some(player) = ctx.game.world.entities_with(&["player"]).into_iter().next() else {
        return Ok(());
    };
    let Some(pos) = ctx
        .game
        .world
        .object(player)
        .map(|object| object.transform.translation)
    else {
        return Ok(());
    };
    for id in ctx.game.world.entities_with(&["portal"]) {
        let Some(portal) = world_component::<Portal>(&ctx.game.world, id, "portal") else {
            continue;
        };
        let Some(target) = ctx
            .game
            .world
            .object(id)
            .map(|object| object.transform.translation)
        else {
            continue;
        };
        if distance(pos, target) <= portal.radius
            && (!portal.requires_clear || ctx.game.living_enemies() == 0)
        {
            ctx.world_mut("world")?.control.transition = Some(SceneTransition {
                destination: portal.scene,
                carry: ctx
                    .game
                    .world
                    .entities_with(&["persistent"])
                    .into_iter()
                    .collect(),
                spawn: Some(portal.spawn),
            });
            break;
        }
    }
    Ok(())
}

struct AudioSystem;
impl ExecutableSystem for AudioSystem {
    fn tick_data_contribution(&self) -> Option<&str> {
        Some(manifest::MANIFEST.contribution)
    }

    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        let sounds: Vec<_> = ctx
            .events
            .iter()
            .filter_map(|event| match ArpgEvent::try_from(event).ok()? {
                ArpgEvent::Attack { attacker } => Some(("attack", Some(attacker))),
                ArpgEvent::Hit { target, .. } => Some(("hit", Some(target))),
                ArpgEvent::Death { object } => Some(("death", Some(object))),
                ArpgEvent::Victory => Some(("victory", None)),
                _ => None,
            })
            .collect();
        for (cue, object) in sounds {
            ctx.events_resource_mut("events")?.push(
                ArpgEvent::Sound {
                    cue: cue.into(),
                    object,
                }
                .into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "regressions.rs"]
mod regressions;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ArpgEvent as GameEvent;

    #[cfg(feature = "system-access-checks")]
    #[test]
    fn audio_only_graph_prepares_the_arpg_frame_and_emits_bound_events() {
        let mut registry = crate::registry();
        registry.enable_system_access_checks();
        let mut graph = GameProject::demo().execution;
        for stage in &mut graph.stages {
            stage
                .nodes
                .retain(|node| node.module == manifest::AUDIO.module);
            for node in &mut stage.nodes {
                node.after.clear();
            }
        }
        let mut executor = SystemExecutor::new(&graph, &registry).unwrap();
        let mut game = native_state(vec![]);
        game.tick += 1;
        let mut previous = game.arpg();
        previous.intentions.insert(51, GameIntent::default());
        game.set_arpg(previous).unwrap();
        let attack = GameEvent::Attack { attacker: 51 };
        let mut events = vec![attack.clone().into()];

        executor
            .step(&mut game, &GameInput::default(), 1. / 60., &mut events)
            .unwrap();

        assert!(game.arpg().intentions.is_empty());
        assert!(executor.system_access_warnings().is_empty());
        assert_eq!(
            events
                .iter()
                .map(GameEvent::try_from)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            [
                attack,
                GameEvent::Sound {
                    cue: "attack".into(),
                    object: Some(51)
                }
            ]
        );
    }

    #[cfg(feature = "system-access-checks")]
    #[test]
    fn registered_movement_and_the_same_system_with_empty_writes() {
        let mut registry = crate::registry();
        registry.enable_system_access_checks();
        let mut player = actor(51, "player", [0., 0., 0.], 3.);
        player
            .components
            .insert(manifest::PLAYER_COMPONENT.into(), json!({}));
        let initial = native_state(vec![player]);
        let input = ArpgInput {
            movement: [1., 0.],
            ..Default::default()
        }
        .into_input();
        let graph = GameProject::demo().execution;
        let mut allowed = SystemExecutor::new(&graph, &registry).unwrap();
        let mut moved = initial.clone();
        allowed
            .step(&mut moved, &input, 1. / 60., &mut vec![])
            .unwrap();
        assert!(moved.world.transform(51).unwrap().translation[0] > 0.);
        assert!(allowed.system_access_warnings().is_empty());

        let mut graph = graph;
        let mut descriptor = registry
            .descriptor(manifest::MOVEMENT.module)
            .unwrap()
            .clone();
        descriptor.id = "fixture.movement-without-writes".into();
        registry
            .register_with_access(
                descriptor.clone(),
                EcsAccess {
                    reads: &[ECS_TRANSFORM, "actor"],
                    writes: &[],
                },
                |_| Ok(Box::new(NativeSystem(movement_system))),
            )
            .unwrap();
        let node = graph
            .stages
            .iter_mut()
            .flat_map(|stage| &mut stage.nodes)
            .find(|node| node.module == manifest::MOVEMENT.module)
            .unwrap();
        node.module = descriptor.id;
        let id = node.id.clone();
        let mut denied = SystemExecutor::new(&graph, &registry).unwrap();
        let mut before = initial.clone();
        let error = denied
            .step(&mut before, &input, 1. / 60., &mut vec![])
            .unwrap_err();
        assert!(
            error.contains(&id) && error.contains(ECS_TRANSFORM),
            "{error}"
        );
        assert_eq!(before, initial);
    }

    fn arpg_events(session: &GameSession) -> Vec<GameEvent> {
        session
            .events()
            .iter()
            .filter_map(|e| ArpgEvent::try_from(e).ok())
            .collect()
    }

    fn actor(id: u64, team: &str, position: [f32; 3], speed: f32) -> crate::AuthoredObject {
        let mut entity = crate::AuthoredObject::new(WorldObject {
            id,
            parent: None,
            transform: crate::Transform {
                translation: position,
                ..Default::default()
            },
            color: [255; 4],
        });
        entity.components.insert(
            "actor".into(),
            json!({"team":team,"radius":0.35,"speed":speed}),
        );
        entity
    }

    fn native_state(objects: Vec<crate::AuthoredObject>) -> GameState {
        let mut project = GameProject::demo();
        project.scenes.get_mut("arena").unwrap().objects = objects;
        crate::session(project, WorldKind::Ecs)
            .unwrap()
            .state()
            .clone()
    }

    fn native_test_ports() -> (ResourceStore, BTreeMap<String, String>) {
        let ports = [("world", "GameWorld"), ("events", "GameEvents")];
        let resources = ports
            .map(|(name, kind)| {
                (
                    name.into(),
                    ResourceValue {
                        data_type: kind.into(),
                        value: Value::Null,
                    },
                )
            })
            .into();
        (
            resources,
            ports.map(|(name, _)| (name.into(), name.into())).into(),
        )
    }

    fn native_tick(game: &mut GameState, state: &mut Value, tick: TickFn) -> Vec<GameEvent> {
        let (mut resources, bindings) = native_test_ports();
        let mut events = vec![];
        let input = GameInput::default();
        let mut context = SystemContext::new(
            game,
            &mut resources,
            &mut events,
            1. / 60.,
            &input,
            &bindings,
        );
        let mut frame = context.game.arpg();
        tick(&mut context, &mut frame, state).unwrap();
        context.game.set_arpg(frame).unwrap();
        events
            .into_iter()
            .map(|event| ArpgEvent::try_from(event).unwrap())
            .collect()
    }

    fn reuse_in_one_packet(game: &mut GameState, entity: GameEntity) {
        let id = entity.object.id;
        let previous = game.world.lifetime(id).unwrap();
        game.apply_commands(&[
            WorldCommand::Remove { id },
            WorldCommand::Spawn {
                object: entity.object.clone(),
            },
        ])
        .unwrap();
        game.world.upsert_entity(entity).unwrap();
        assert_ne!(game.world.lifetime(id), Some(previous));
    }

    fn attacking_player() -> crate::AuthoredObject {
        let mut player = actor(1, "player", [0.; 3], 0.);
        player.components.insert("player".into(), json!({}));
        player.components.insert("melee".into(), json!({"range":2.,"damage":7.,"cooldown":1.,"arc":std::f32::consts::TAU,"duration":1.,"windup":0.}));
        player
    }

    fn attack_intent(game: &mut GameState) {
        let mut frame = game.arpg();
        frame.intentions.insert(
            1,
            GameIntent {
                attack: true,
                aim: [0., 0., 1.],
                ..Default::default()
            },
        );
        game.set_arpg(frame).unwrap();
    }

    struct Reincarnate(crate::GameEntity);
    impl ExecutableSystem for Reincarnate {
        fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
            if state.as_bool() == Some(true) {
                return Ok(());
            }
            ctx.game.apply_commands(&[
                WorldCommand::Remove {
                    id: self.0.object.id,
                },
                WorldCommand::Spawn {
                    object: self.0.object.clone(),
                },
            ])?;
            ctx.game.world.upsert_entity(self.0.clone())?;
            *state = json!(true);
            Ok(())
        }
    }

    fn session_with_reincarnation(
        kind: WorldKind,
        at_stage: usize,
        objects: Vec<crate::AuthoredObject>,
        fresh: crate::AuthoredObject,
    ) -> GameSession {
        let mut project = GameProject::demo();
        project.scenes.get_mut("arena").unwrap().objects = objects;
        let entity = GameEntity {
            object: fresh.object,
            components: fresh.components,
            references: fresh.references,
        };
        let mut registry = crate::registry();
        registry
            .register(
                SystemDescriptor {
                    id: "test.reincarnate".into(),
                    state_schema: "1".into(),
                    components: vec![],
                    ports: vec![crate::SystemPort {
                        name: "world".into(),
                        data_type: "GameWorld".into(),
                        access: ResourceAccess::ReadWrite,
                    }],
                    requires: vec![],
                },
                move |_| Ok(Box::new(Reincarnate(entity.clone()))),
            )
            .unwrap();
        project.execution.stages.insert(
            at_stage,
            crate::SystemStage {
                name: "Reincarnate".into(),
                nodes: vec![crate::SystemNode {
                    id: "reincarnate".into(),
                    module: "test.reincarnate".into(),
                    params: json!({}),
                    bindings: BTreeMap::from([("world".into(), "world".into())]),
                    after: vec![],
                }],
            },
        );
        GameSession::new_with_registry(project, kind, registry).unwrap()
    }

    #[test]
    fn authored_reincarnation_after_input_cannot_move_or_attack_using_the_removed_players_intent() {
        for kind in [WorldKind::Objects, WorldKind::Ecs] {
            let mut player = attacking_player();
            player.components.get_mut("actor").unwrap()["speed"] = json!(3.);
            let mut fresh = player.clone();
            fresh.components.remove("player");
            fresh.object.transform.translation = [9., 0., 4.];
            let mut session = session_with_reincarnation(kind, 1, vec![player], fresh);
            session
                .step(
                    1. / 60.,
                    &(ArpgInput {
                        movement: [1., 0.],
                        attack: true,
                        aim_world: [20., 0., 4.],
                        ..Default::default()
                    })
                    .into(),
                )
                .unwrap();
            assert_eq!(
                session
                    .state()
                    .world
                    .object(1)
                    .unwrap()
                    .transform
                    .translation,
                [9., 0., 4.]
            );
            assert!(session.state().world.component(1, "player").is_none());
            assert!(
                arpg_events(&session)
                    .iter()
                    .all(|event| !matches!(event, GameEvent::Attack { .. }))
            );
            assert!(session.state().arpg().attack_visuals.is_empty());
            assert_ne!(
                session.state().arpg().intentions[&1].lifetime,
                session.state().world.lifetime(1)
            );
        }
    }

    #[test]
    fn authored_reincarnation_after_ai_cannot_consume_the_removed_actors_intent() {
        for kind in [WorldKind::Objects, WorldKind::Ecs] {
            let mut npc = attacking_player();
            npc.components.remove("player");
            npc.components.get_mut("actor").unwrap()["team"] = json!("enemy");
            npc.components.get_mut("actor").unwrap()["speed"] = json!(3.);
            npc.components.insert("ai".into(), json!({}));
            let target = actor(2, "player", [3., 0., 0.], 0.);
            let mut fresh = npc.clone();
            fresh.components.remove("ai");
            fresh.object.transform.translation = [9., 0., 4.];
            let mut session = session_with_reincarnation(kind, 2, vec![npc, target], fresh);
            session.step(1. / 60., &GameInput::default()).unwrap();
            assert_eq!(
                session
                    .state()
                    .world
                    .object(1)
                    .unwrap()
                    .transform
                    .translation,
                [9., 0., 4.]
            );
            assert_ne!(
                session.state().arpg().intentions[&1].lifetime,
                session.state().world.lifetime(1)
            );
        }
    }

    #[test]
    fn authored_reincarnation_after_movement_does_not_collide_along_the_removed_actors_path() {
        for kind in [WorldKind::Objects, WorldKind::Ecs] {
            let mut player = attacking_player();
            player.components.get_mut("actor").unwrap()["speed"] = json!(3.);
            let mut fresh = player.clone();
            fresh.components.remove("player");
            fresh.object.transform.translation = [2., 0., 0.];
            let mut obstacle = crate::AuthoredObject::new(WorldObject {
                id: 2,
                parent: None,
                transform: crate::Transform {
                    translation: [1., 0., 0.],
                    ..Default::default()
                },
                color: [255; 4],
            });
            obstacle
                .components
                .insert("obstacle".into(), json!({"half_extents":[0.25,0.25]}));
            let mut session = session_with_reincarnation(kind, 3, vec![player, obstacle], fresh);
            session
                .step(
                    1. / 60.,
                    &(ArpgInput {
                        movement: [1., 0.],
                        ..Default::default()
                    })
                    .into(),
                )
                .unwrap();
            assert_eq!(
                session
                    .state()
                    .world
                    .object(1)
                    .unwrap()
                    .transform
                    .translation,
                [2., 0., 0.]
            );
        }
    }

    #[test]
    fn collisions_use_a_registered_query_provider_without_rapier_data() {
        use module_engine_core::{
            EcsWorld, PHYSICS_QUERIES_CONTRACT, PHYSICS_STEP_CONTRACT, PhysicsProvider,
            PhysicsQueries, PhysicsQueryResponse,
        };

        struct EmptyGeometry;
        impl PhysicsQueries for EmptyGeometry {
            fn is_solid_obstacle(&self, _: &EcsWorld, object: u64) -> bool {
                object == 2
            }

            fn query(&self, _: &EcsWorld, query: &PhysicsQuery) -> PhysicsQueryResponse {
                assert!(matches!(query, PhysicsQuery::Overlap { .. }));
                Ok(PhysicsQueryResult::Overlap(vec![]))
            }
        }
        impl ExecutableSystem for EmptyGeometry {
            fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
                ctx.publish_physics_queries(std::sync::Arc::new(EmptyGeometry))
            }
        }

        let mut player = actor(1, "player", [0.; 3], 6.);
        player.components.insert("player".into(), json!({}));
        let mut obstacle = crate::AuthoredObject::new(WorldObject {
            id: 2,
            parent: None,
            transform: crate::Transform {
                translation: [0.65, 0., 0.],
                ..Default::default()
            },
            color: [255; 4],
        });
        obstacle
            .components
            .insert("obstacle".into(), json!({"half_extents":[0.25,0.25]}));
        let mut project = GameProject::demo();
        project.scenes.get_mut("arena").unwrap().objects = vec![player, obstacle];

        let input = ArpgInput {
            movement: [1., 0.],
            ..Default::default()
        }
        .into();
        let position = |session: &GameSession| {
            session
                .state()
                .world
                .object(1)
                .unwrap()
                .transform
                .translation[0]
        };
        let mut legacy = crate::session(project.clone(), WorldKind::Ecs).unwrap();
        assert_eq!(legacy.step(1. / 60., &input).unwrap(), 1);
        assert!(position(&legacy) < 0.05);

        const PROVIDER: &str = "test.empty-geometry";
        let stages = &mut project.execution.stages;
        let collision = stages
            .iter()
            .position(|stage| {
                stage
                    .nodes
                    .iter()
                    .any(|node| node.module == "game.collision")
            })
            .unwrap();
        stages.insert(
            collision,
            module_engine_core::SystemStage {
                name: "Fixture physics".into(),
                nodes: vec![module_engine_core::SystemNode {
                    id: "fixture-physics".into(),
                    module: PROVIDER.into(),
                    params: Value::Null,
                    bindings: BTreeMap::new(),
                    after: vec![],
                }],
            },
        );
        for contract in [None, Some(None), Some(Some(PHYSICS_QUERIES_CONTRACT))] {
            let mut registry = crate::registry();
            registry
                .register(
                    SystemDescriptor {
                        id: PROVIDER.into(),
                        state_schema: "1".into(),
                        components: vec![],
                        ports: vec![],
                        requires: vec![],
                    },
                    |_| Ok(Box::new(EmptyGeometry)),
                )
                .unwrap();
            if let Some(queries_contract) = contract {
                registry
                    .register_physics_provider(PhysicsProvider {
                        module: PROVIDER,
                        step_contract: PHYSICS_STEP_CONTRACT,
                        queries_contract,
                        debug_draw: None,
                    })
                    .unwrap();
            }
            let mut session =
                GameSession::new_with_registry(project.clone(), WorldKind::Ecs, registry).unwrap();
            let step = session.step(1. / 60., &input);
            if matches!(contract, Some(Some(_))) {
                assert_eq!(step.unwrap(), 1);
                assert!((position(&session) - 0.1).abs() < 1e-6);
            } else {
                assert!(step.unwrap_err().contains(PHYSICS_QUERIES_CONTRACT));
                assert_eq!(session.state().tick, 0);
                assert_eq!(position(&session), 0.);
            }
        }
    }

    #[test]
    fn collision_reads_legacy_positions_and_movement_accepts_legacy_unstamped_intentions() {
        let player = actor(1, "player", [2., 0., 0.], 3.);
        let mut obstacle = crate::AuthoredObject::new(WorldObject {
            id: 2,
            parent: None,
            transform: crate::Transform {
                translation: [1., 0., 0.],
                ..Default::default()
            },
            color: [255; 4],
        });
        obstacle
            .components
            .insert("obstacle".into(), json!({"half_extents":[0.25,0.25]}));
        let mut game = native_state(vec![player, obstacle]);
        let (mut resources, mut bindings) = native_test_ports();
        resources.insert(
            "positions".into(),
            crate::ResourceValue {
                data_type: "Positions".into(),
                value: json!({"1":[0.,0.,0.]}),
            },
        );
        bindings.insert("previous".into(), "positions".into());
        let input = GameInput::default();
        let mut events = vec![];
        let mut frame = game.arpg();
        collision_system(
            &mut SystemContext::new(
                &mut game,
                &mut resources,
                &mut events,
                1. / 60.,
                &input,
                &bindings,
            ),
            &mut frame,
            &mut Value::Null,
        )
        .unwrap();
        let stopped = game.world.object(1).unwrap().transform.translation[0];
        assert!(stopped < 1.);
        frame.intentions.insert(
            1,
            GameIntent {
                movement: [1., 0.],
                ..Default::default()
            },
        );
        movement_system(
            &mut SystemContext::new(
                &mut game,
                &mut resources,
                &mut events,
                1. / 60.,
                &input,
                &bindings,
            ),
            &mut frame,
            &mut Value::Null,
        )
        .unwrap();
        assert!(
            (game.world.object(1).unwrap().transform.translation[0] - stopped - 0.05).abs()
                < 0.000001
        );
        assert_eq!(
            resources["positions"].value["1"]["lifetime"].as_u64(),
            game.world.lifetime(1)
        );
    }

    #[test]
    fn combat_same_packet_reuse_resets_cooldown_but_transform_upsert_and_legacy_state_do_not() {
        let mut game = native_state(vec![attacking_player()]);
        attack_intent(&mut game);
        let mut state = Value::Null;
        assert!(
            native_tick(&mut game, &mut state, combat_system)
                .contains(&GameEvent::Attack { attacker: 1 })
        );
        let lifetime = game.world.lifetime(1);
        game.world.transform_mut(1).unwrap().translation[0] = 0.25;
        let entity = game.world.entity(1).unwrap();
        game.world.upsert_entity(entity.clone()).unwrap();
        assert_eq!(game.world.lifetime(1), lifetime);
        // The previous implementation did not write lifetime bookkeeping.
        state["1"].as_object_mut().unwrap().remove("lifetime");
        state["1"].as_object_mut().unwrap().remove("hit_lifetimes");
        assert!(
            !native_tick(&mut game, &mut state, combat_system)
                .contains(&GameEvent::Attack { attacker: 1 })
        );
        reuse_in_one_packet(&mut game, entity);
        assert!(
            native_tick(&mut game, &mut state, combat_system)
                .contains(&GameEvent::Attack { attacker: 1 })
        );
    }

    #[test]
    fn active_swing_can_hit_a_fresh_target_reusing_an_already_hit_id() {
        let mut target = actor(2, "enemy", [0., 0., 1.], 0.);
        target
            .components
            .insert("health".into(), json!({"maximum":100.,"current":100.}));
        let mut game = native_state(vec![attacking_player(), target]);
        let fresh_target = game.world.entity(2).unwrap();
        let previous_lifetime = game.world.lifetime(2);
        attack_intent(&mut game);
        let mut state = Value::Null;
        let hit = GameEvent::Hit {
            attacker: 1,
            target: 2,
            damage: 7.,
        };
        assert!(native_tick(&mut game, &mut state, combat_system).contains(&hit));
        assert_eq!(
            game.arpg().hit_visuals[0].target_lifetime,
            previous_lifetime
        );
        let same_target = game.world.entity(2).unwrap();
        game.world.upsert_entity(same_target).unwrap();
        assert!(!native_tick(&mut game, &mut state, combat_system).contains(&hit));
        reuse_in_one_packet(&mut game, fresh_target);
        assert!(native_tick(&mut game, &mut state, combat_system).contains(&hit));
        assert_ne!(game.world.lifetime(2), previous_lifetime);
        assert_eq!(
            game.arpg().hit_visuals.last().unwrap().target_lifetime,
            game.world.lifetime(2)
        );
        assert_eq!(
            game.world.component(2, "health").unwrap()["current"],
            json!(93.)
        );
    }

    #[test]
    fn health_same_packet_reuse_emits_again_and_legacy_dead_ids_remain_suppressed() {
        let mut player = attacking_player();
        player
            .components
            .insert("health".into(), json!({"maximum":1.,"current":0.}));
        let mut game = native_state(vec![player]);
        let mut state = Value::Null;
        let death = GameEvent::Death { object: 1 };
        assert_eq!(
            native_tick(&mut game, &mut state, health_system),
            vec![death.clone()]
        );
        assert!(native_tick(&mut game, &mut state, health_system).is_empty());
        let entity = game.world.entity(1).unwrap();
        let lifetime = game.world.lifetime(1);
        game.world.upsert_entity(entity.clone()).unwrap();
        assert_eq!(game.world.lifetime(1), lifetime);
        state = json!([1]);
        assert!(native_tick(&mut game, &mut state, health_system).is_empty());
        assert_eq!(state[0]["object"], json!(1));
        assert_eq!(state[0]["lifetime"], json!(lifetime.unwrap()));
        reuse_in_one_packet(&mut game, entity);
        assert_eq!(
            native_tick(&mut game, &mut state, health_system),
            vec![death]
        );
        assert!(native_tick(&mut game, &mut state, health_system).is_empty());
    }

    #[test]
    fn sparse_actor_queries_preserve_ai_and_movement_without_health_components() {
        for kind in [WorldKind::Objects, WorldKind::Ecs] {
            let mut player = actor(1, "player", [0., 0., 0.], 3.);
            player.components.insert("player".into(), json!({}));
            let mut enemy = actor(2, "enemy", [3., 0., 0.], 1.);
            enemy.components.insert("ai".into(), json!({}));
            let decoration = crate::AuthoredObject::new(WorldObject {
                id: 9,
                parent: None,
                transform: crate::Transform {
                    translation: [10., 0., 0.],
                    ..Default::default()
                },
                color: [255; 4],
            });
            let mut project = GameProject::demo();
            project.scenes.get_mut("arena").unwrap().objects = vec![player, enemy, decoration];
            let mut session = crate::session(project, kind).unwrap();
            session
                .step(
                    1. / 60.,
                    &(ArpgInput {
                        movement: [1., 0.],
                        ..Default::default()
                    })
                    .into(),
                )
                .unwrap();
            let state = session.state();
            assert_eq!(state.world.entities_with(&["actor"]), vec![1, 2]);
            assert!(state.world.entities_with(&["actor", "health"]).is_empty());
            assert!(
                (state.world.object(1).unwrap().transform.translation[0] - 0.05).abs() < 0.000001
            );
            assert!(
                (state.world.object(2).unwrap().transform.translation[0] - (3. - 1. / 60.)).abs()
                    < 0.000001
            );
            assert_eq!(
                state.world.object(9).unwrap().transform.translation,
                [10., 0., 0.]
            );
            assert_eq!(
                state.arpg().intentions.keys().copied().collect::<Vec<_>>(),
                vec![1, 2]
            );
        }
    }

    #[test]
    fn combat_updates_preserve_simultaneous_lethal_swing_eligibility() {
        for kind in [WorldKind::Objects, WorldKind::Ecs] {
            let mut player = actor(1, "player", [0., 0., 0.], 0.);
            player.components.insert("player".into(), json!({}));
            let mut enemy = actor(2, "enemy", [0., 0., 1.], 0.);
            enemy.components.insert("ai".into(), json!({}));
            for entity in [&mut player, &mut enemy] {
                entity
                    .components
                    .insert("health".into(), json!({"maximum":1.,"current":1.}));
                entity.components.insert("melee".into(), json!({
                    "range":2.,"damage":2.,"cooldown":1.,"arc":std::f32::consts::TAU,"duration":0.1,"windup":0.,
                }));
            }
            let mut project = GameProject::demo();
            project.scenes.get_mut("arena").unwrap().objects = vec![player, enemy];
            let mut session = crate::session(project, kind).unwrap();
            session
                .step(
                    1. / 60.,
                    &(ArpgInput {
                        aim_world: [0., 0., 1.],
                        attack: true,
                        ..Default::default()
                    })
                    .into(),
                )
                .unwrap();
            assert_eq!(session.state().arpg().status, GameStatus::Defeat);
            assert_eq!(
                session.state().world.component(1, "health").unwrap()["current"],
                json!(0.)
            );
            assert!(!session.state().world.contains(2));
            for (attacker, target) in [(1, 2), (2, 1)] {
                assert!(arpg_events(&session).iter().any(|event| matches!(event, GameEvent::Hit { attacker: actual_attacker, target: actual_target, .. } if (*actual_attacker, *actual_target) == (attacker, target))));
                assert!(arpg_events(&session).contains(&GameEvent::Death { object: target }));
                let frame = session.state().arpg();
                let visual = frame
                    .attack_visuals
                    .iter()
                    .find(|visual| visual.attacker == attacker)
                    .unwrap();
                assert_eq!(visual.attacker_player, Some(attacker == 1));
                assert!(visual.attacker_lifetime.is_some());
                let hit = frame
                    .hit_visuals
                    .iter()
                    .find(|visual| visual.target == target)
                    .unwrap();
                assert_eq!(hit.target_player, Some(target == 1));
            }
        }
    }

    struct SourceControllerBeforeMovement;
    impl ExecutableSystem for SourceControllerBeforeMovement {
        fn initialize(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
            if !ctx.game.module_data.contains_key(FRAME_KEY) {
                return Err("ARPG preparation must precede source initialization".into());
            }
            Ok(())
        }
        fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
            let mut frame = ctx.game.arpg();
            if !frame.intentions.is_empty() {
                return Err("Source controller observed previous-tick intentions".into());
            }
            frame.intentions.insert(
                1,
                GameIntent {
                    movement: [1., 0.],
                    lifetime: ctx.game.world.lifetime(1),
                    ..Default::default()
                },
            );
            *state = json!(state.as_u64().unwrap_or_default() + 1);
            ctx.game.set_arpg(frame)
        }
    }

    #[test]
    fn source_controller_before_movement_keeps_fresh_intent_and_sees_prepared_frame() {
        for kind in [WorldKind::Objects, WorldKind::Ecs] {
            let mut project = demo_project();
            project.scenes.get_mut("arena").unwrap().objects =
                vec![actor(1, "source", [0.; 3], 3.)];
            project.execution.stages.retain_mut(|stage| {
                stage.nodes.retain_mut(|node| {
                    node.after.clear();
                    node.module == "game.movement"
                });
                !stage.nodes.is_empty()
            });
            project.execution.stages.insert(
                0,
                SystemStage {
                    name: "Source controller".into(),
                    nodes: vec![SystemNode {
                        id: "source.controller".into(),
                        module: "source.controller".into(),
                        params: Value::Null,
                        bindings: BTreeMap::from([("world".into(), "world".into())]),
                        after: vec![],
                    }],
                },
            );
            let mut registry = crate::registry();
            registry
                .register(
                    SystemDescriptor {
                        id: "source.controller".into(),
                        state_schema: "source.controller/1".into(),
                        components: vec!["actor".into()],
                        ports: vec![SystemPort {
                            name: "world".into(),
                            data_type: "GameWorld".into(),
                            access: ResourceAccess::ReadWrite,
                        }],
                        requires: vec![],
                    },
                    |_| Ok(Box::new(SourceControllerBeforeMovement)),
                )
                .unwrap();
            let mut session = GameSession::new_with_registry(project, kind, registry).unwrap();
            session.step(1. / 60., &GameInput::default()).unwrap();
            session.step(1. / 60., &GameInput::default()).unwrap();
            assert!(
                (session
                    .state()
                    .world
                    .object(1)
                    .unwrap()
                    .transform
                    .translation[0]
                    - 0.1)
                    .abs()
                    < 0.000001
            );
            assert_eq!(session.system_states()["source.controller"], json!(2));
        }
    }

    struct BeginTickProbe(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl ExecutableSystem for BeginTickProbe {
        fn initialize(&mut self, _: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *state = json!(state.as_u64().unwrap_or_default() + 1);
            let value = ctx.resource("scratch")?.as_u64().unwrap();
            ctx.set_resource("scratch", json!(value + 1))?;
            ctx.events.push(module_engine_core::GameEvent::new(
                "source.probed",
                json!({"count":value+1}),
            ));
            Ok(())
        }
    }

    #[test]
    fn failed_begin_tick_rolls_back_before_entering_initialized_systems() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let factory_calls = calls.clone();
        let mut registry = SystemRegistry::builtin();
        registry
            .register(
                SystemDescriptor {
                    id: "source.probe".into(),
                    state_schema: "source.probe/1".into(),
                    components: vec![],
                    ports: vec![SystemPort {
                        name: "scratch".into(),
                        data_type: "Json".into(),
                        access: ResourceAccess::ReadWrite,
                    }],
                    requires: vec![],
                },
                move |_| Ok(Box::new(BeginTickProbe(factory_calls.clone()))),
            )
            .unwrap();
        let mut contribution = host_contribution();
        contribution.id = "source.preparation".into();
        contribution.activation_modules = BTreeSet::from(["source.probe".into()]);
        contribution.begin_tick = |game| {
            crate::state::begin_tick(game)?;
            if game.module_data.get("fail_begin") == Some(&json!(true)) {
                game.world.clear();
                game.module_data.insert("corruption".into(), json!(true));
                return Err("Source preparation failed".into());
            }
            Ok(())
        };
        registry.register_game_contribution(contribution).unwrap();
        let graph = ExecutionGraph {
            resources: vec![SystemResource {
                name: "scratch".into(),
                data_type: "Json".into(),
                external: true,
                initial: json!(0),
            }],
            stages: vec![SystemStage {
                name: "Probe".into(),
                nodes: vec![SystemNode {
                    id: "probe".into(),
                    module: "source.probe".into(),
                    params: Value::Null,
                    bindings: BTreeMap::from([("scratch".into(), "scratch".into())]),
                    after: vec![],
                }],
            }],
        };
        let mut executor = SystemExecutor::new(&graph, &registry).unwrap();
        let mut game = native_state(vec![actor(1, "source", [0.; 3], 3.)]);
        let mut events = vec![];
        executor
            .step(&mut game, &GameInput::default(), 1. / 60., &mut events)
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        game.module_data.insert("fail_begin".into(), json!(true));
        let before = game.clone();
        let lifetime = game.world.lifetime(1);
        let states = executor.states();
        let resources = executor.resources().clone();
        let before_events = events.clone();
        assert!(
            executor
                .step(&mut game, &GameInput::default(), 1. / 60., &mut events)
                .unwrap_err()
                .contains("Source preparation failed")
        );
        assert_eq!(game, before);
        assert_eq!(game.world.lifetime(1), lifetime);
        assert_eq!(executor.states(), states);
        assert_eq!(executor.resources(), &resources);
        assert_eq!(events, before_events);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        game.module_data.insert("fail_begin".into(), json!(false));
        executor
            .step(&mut game, &GameInput::default(), 1. / 60., &mut events)
            .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "Preparation failure reinitialized a retained implementation"
        );
    }
}

use crate::{
    BODY, COLLIDER, COLLISION_STARTED, COLLISION_STOPPED, JOINT,
    queries::{bounded, from_rapier_pose, shared_shape, to_rapier_pose, unit_vector, valid_pose},
    schema::{BodyKind, BodySpec, ColliderSpec, JointKind, JointSpec},
};
use module_engine_core::hot_path_probe::{Site, sample};
use module_engine_core::{EcsWorld, ExecutableSystem, GameEvent, PhysicsPose, SystemContext};
use rapier3d::prelude::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

const DT: f32 = 1.0 / 60.0;
const CHECKPOINT_INTERVAL: usize = 8;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    gravity: [f32; 3],
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            gravity: [0.0, -9.81, 0.0],
        }
    }
}

pub(crate) struct RapierStep {
    gravity: Vector,
    pipeline: PhysicsPipeline,
    ccd: CCDSolver,
    live: Arc<Space>,
    checkpoint: Space,
    retired_checkpoint: Option<Space>,
    inputs: Vec<StepInputs>,
    accepted_since_checkpoint: usize,
    progress: TickProgress,
}

enum TickProgress {
    Idle,
    Started,
    Staged(StepInputs),
    Committed,
}

impl RapierStep {
    #[cfg(any(test, feature = "verification"))]
    pub(crate) fn body_linear_velocity(&self, id: u64) -> Option<[f32; 3]> {
        let row = self.live.body_rows.get(&id)?;
        Some(self.live.bodies[row.handle].linvel().to_array())
    }

    pub fn new(params: &Value) -> Result<Self, String> {
        let settings = if params.is_null() {
            Settings::default()
        } else {
            Settings::deserialize(params).map_err(|error| format!("Rapier settings: {error}"))?
        };
        if !bounded(settings.gravity, 10_000.0) {
            return Err("Rapier gravity must be finite and within ±10000".into());
        }
        Ok(Self {
            gravity: Vector::from_array(settings.gravity),
            pipeline: PhysicsPipeline::new(),
            ccd: CCDSolver::new(),
            live: Arc::new(Space::default()),
            checkpoint: Space::default(),
            retired_checkpoint: None,
            inputs: Vec::with_capacity(CHECKPOINT_INTERVAL),
            accepted_since_checkpoint: 0,
            progress: TickProgress::Idle,
        })
    }
}

impl ExecutableSystem for RapierStep {
    fn accesses_module_data(&self) -> bool {
        false
    }

    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        // Entering the next tick retires the previous commit's undo marker.
        self.progress = TickProgress::Idle;
        if ctx.dt != DT {
            return Err("Rapier requires the 60 Hz game tick".into());
        }
        let input = StepInputs::read(&ctx.world("world")?.world)?;
        // Release the old checkpoint on the following step so its
        // allocation teardown does not coincide with the new copy.
        self.retired_checkpoint = None;
        if self.accepted_since_checkpoint == CHECKPOINT_INTERVAL {
            let checkpoint = sample(Site::RapierSpaceClone, || (*self.live).clone());
            self.retired_checkpoint = Some(std::mem::replace(&mut self.checkpoint, checkpoint));
            self.accepted_since_checkpoint = 0;
        }
        self.progress = TickProgress::Started;
        // Core owns the query view only for its tick. Preserve it if a
        // caller still holds a prior view while starting another step.
        if Arc::get_mut(&mut self.live).is_none() {
            self.live = Arc::new(sample(Site::RapierSpaceClone, || (*self.live).clone()));
        }
        let space = Arc::get_mut(&mut self.live).expect("exclusive live physics space");
        let events = space.advance(
            &input,
            self.gravity,
            &mut self.pipeline,
            &mut self.ccd,
            Some(&mut ctx.world_mut("world")?.world),
        )?;
        ctx.events_resource_mut("events")?.extend(events);
        ctx.publish_physics_queries(self.live.clone())?;
        self.progress = TickProgress::Staged(input);
        Ok(())
    }

    fn commit_tick(&mut self) -> Result<(), String> {
        if let TickProgress::Staged(input) =
            std::mem::replace(&mut self.progress, TickProgress::Idle)
        {
            // Replace one expired input at a time instead of dropping an
            // entire checkpoint's inputs on the step that copies Space.
            if self.accepted_since_checkpoint == self.inputs.len() {
                self.inputs.push(input);
            } else {
                self.inputs[self.accepted_since_checkpoint] = input;
            }
            self.accepted_since_checkpoint += 1;
            self.progress = TickProgress::Committed;
        }
        Ok(())
    }

    fn rollback_tick(&mut self) -> Result<(), String> {
        let progress = std::mem::replace(&mut self.progress, TickProgress::Idle);
        if matches!(progress, TickProgress::Committed) {
            self.accepted_since_checkpoint -= 1;
        }
        // Rebuild the last accepted state only on rejection. The journal
        // contains at most seven inputs before the rejected step. Replay
        // uses Rapier's fresh scratch workspaces and the exact values seen
        // at the physics boundary, including runtime entity lifetimes.
        self.pipeline = PhysicsPipeline::new();
        self.ccd = CCDSolver::new();
        if !matches!(progress, TickProgress::Idle) {
            let mut restored = self.checkpoint.clone();
            let mut pipeline = PhysicsPipeline::new();
            let mut ccd = CCDSolver::new();
            for input in &self.inputs[..self.accepted_since_checkpoint] {
                restored.advance(input, self.gravity, &mut pipeline, &mut ccd, None)?;
            }
            self.live = Arc::new(restored);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct BodyRow {
    handle: RigidBodyHandle,
    lifetime: u64,
    spec: BodySpec,
    pose: PhysicsPose,
}

#[derive(Clone, Copy)]
struct ColliderRow {
    handle: ColliderHandle,
    lifetime: u64,
    parent: Option<RigidBodyHandle>,
    spec: ColliderSpec,
    pose: PhysicsPose,
}

#[derive(Clone, Copy)]
struct JointRow {
    handle: ImpulseJointHandle,
    owner: RigidBodyHandle,
    target: RigidBodyHandle,
    spec: JointSpec,
}

/// Rapier's derived scene state. Bevy still owns object identity, config and
/// transforms. Rapier's derived workspaces are reset on rollback.
#[derive(Clone, Default)]
pub(crate) struct Space {
    pub islands: IslandManager,
    pub broad_phase: BroadPhaseBvh,
    pub narrow_phase: NarrowPhase,
    pub bodies: RigidBodySet,
    pub colliders: ColliderSet,
    pub impulse_joints: ImpulseJointSet,
    pub multibody_joints: MultibodyJointSet,
    pub soft_bodies: SoftBodySet,
    body_rows: BTreeMap<u64, BodyRow>,
    collider_rows: BTreeMap<u64, ColliderRow>,
    joint_rows: BTreeMap<u64, JointRow>,
}

type RemovedColliders = HashMap<ColliderHandle, u64>;
type Rows<T> = BTreeMap<u64, (u64, T)>;

struct StepInputs {
    bodies: Rows<(BodySpec, PhysicsPose)>,
    colliders: Rows<(ColliderSpec, PhysicsPose)>,
    joints: Rows<JointSpec>,
}

impl StepInputs {
    fn read(world: &EcsWorld) -> Result<Self, String> {
        Ok(Self {
            bodies: component_rows(
                world,
                BODY,
                Site::RapierBodyRead,
                Site::RapierBodyDecode,
                Some(Site::RapierBodyTypedRead),
                |id, spec| Ok((spec, object_pose(world, id)?)),
            )?,
            colliders: component_rows(
                world,
                COLLIDER,
                Site::RapierColliderRead,
                Site::RapierColliderDecode,
                Some(Site::RapierColliderTypedRead),
                |id, spec| Ok((spec, object_pose(world, id)?)),
            )?,
            joints: component_rows(
                world,
                JOINT,
                Site::RapierJointRead,
                Site::RapierJointDecode,
                None,
                |_, spec| Ok(spec),
            )?,
        })
    }
}

fn component_rows<T, U>(
    world: &EcsWorld,
    component: &str,
    read: Site,
    decode: Site,
    typed: Option<Site>,
    prepare: impl Fn(u64, T) -> Result<U, String>,
) -> Result<Rows<U>, String>
where
    T: Copy + DeserializeOwned + Send + Sync + 'static,
{
    world
        .entities_with(&[component])
        .into_iter()
        .map(|id| {
            let projected =
                typed.and_then(|site| sample(site, || world.typed_component::<T>(id).copied()));
            let spec = match projected {
                Some(spec) => spec,
                None => {
                    let payload = sample(read, || world.component(id, component))
                        .expect("component query membership");
                    sample(decode, || T::deserialize(payload))
                        .map_err(|error| format!("Object {id}, {component}: {error}"))?
                }
            };
            Ok((
                id,
                (
                    world.lifetime(id).expect("queried runtime entity"),
                    prepare(id, spec)?,
                ),
            ))
        })
        .collect()
}

fn object_pose(world: &EcsWorld, id: u64) -> Result<PhysicsPose, String> {
    let object = world
        .object(id)
        .ok_or_else(|| format!("Missing physics object {id}"))?;
    if object.parent.is_some() {
        return Err(format!("Physics object {id} must be a scene root"));
    }
    let pose = PhysicsPose {
        position: object.transform.translation,
        rotation: object.transform.rotation,
    };
    if !valid_pose(pose) {
        return Err(format!("Physics object {id} has an out-of-range pose"));
    }
    Ok(pose)
}

impl Space {
    #[cfg(feature = "debug-draw")]
    pub fn sync(&mut self, world: &EcsWorld) -> Result<RemovedColliders, String> {
        self.sync_inputs(&StepInputs::read(world)?)
    }

    fn sync_inputs(&mut self, input: &StepInputs) -> Result<RemovedColliders, String> {
        // Always update in stable object-ID order, including removal and reuse.
        self.sync_bodies(&input.bodies)?;
        let removed = self.sync_colliders(&input.colliders)?;
        self.sync_joints(&input.joints)?;
        Ok(removed)
    }

    fn advance(
        &mut self,
        input: &StepInputs,
        gravity: Vector,
        pipeline: &mut PhysicsPipeline,
        ccd: &mut CCDSolver,
        world: Option<&mut EcsWorld>,
    ) -> Result<Vec<GameEvent>, String> {
        let removed = self.sync_inputs(input)?;
        let collisions = Collisions::default();
        let params = IntegrationParameters {
            dt: DT,
            max_ccd_substeps: 2,
            ..Default::default()
        };
        pipeline.step(
            gravity,
            &params,
            &mut self.islands,
            &mut self.broad_phase,
            &mut self.narrow_phase,
            &mut self.bodies,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut self.soft_bodies,
            ccd,
            &(),
            &collisions,
        );
        self.write_transforms(world)?;
        self.collision_events(collisions, removed)
    }

    fn sync_bodies(&mut self, input: &Rows<(BodySpec, PhysicsPose)>) -> Result<(), String> {
        self.body_rows.retain(|id, row| {
            if input
                .get(id)
                .is_some_and(|(lifetime, (spec, _))| *lifetime == row.lifetime && *spec == row.spec)
            {
                true
            } else {
                self.bodies.remove(
                    row.handle,
                    &mut self.islands,
                    &mut self.colliders,
                    &mut self.impulse_joints,
                    &mut self.multibody_joints,
                    &mut self.soft_bodies,
                    false,
                );
                false
            }
        });
        for (&id, &(lifetime, (spec, pose))) in input {
            if let Some(row) = self.body_rows.get_mut(&id) {
                if pose != row.pose {
                    let body = &mut self.bodies[row.handle];
                    match spec.kind {
                        BodyKind::Kinematic => {
                            body.set_next_kinematic_position(to_rapier_pose(pose))
                        }
                        BodyKind::Fixed | BodyKind::Dynamic => {
                            body.set_position(to_rapier_pose(pose), true)
                        }
                    }
                    row.pose = pose;
                }
                continue;
            }
            if !(0.001..=10_000.0).contains(&spec.mass)
                || !(-100.0..=100.0).contains(&spec.gravity_scale)
                || !bounded(spec.linear_velocity, 10_000.0)
                || !bounded(spec.angular_velocity, 10_000.0)
            {
                return Err(format!(
                    "Physics rigid body {id} has out-of-range properties"
                ));
            }
            let builder = match spec.kind {
                BodyKind::Fixed => RigidBodyBuilder::fixed(),
                BodyKind::Dynamic => RigidBodyBuilder::dynamic(),
                BodyKind::Kinematic => RigidBodyBuilder::kinematic_position_based(),
            };
            let handle = self.bodies.insert(
                builder
                    .pose(to_rapier_pose(pose))
                    .additional_mass(spec.mass)
                    .gravity_scale(spec.gravity_scale)
                    .linvel(Vector::from_array(spec.linear_velocity))
                    .angvel(Vector::from_array(spec.angular_velocity))
                    .ccd_enabled(spec.ccd),
            );
            self.body_rows.insert(
                id,
                BodyRow {
                    handle,
                    lifetime,
                    spec,
                    pose,
                },
            );
        }
        Ok(())
    }

    fn sync_colliders(
        &mut self,
        input: &Rows<(ColliderSpec, PhysicsPose)>,
    ) -> Result<RemovedColliders, String> {
        let mut removed = RemovedColliders::new();
        self.collider_rows.retain(|id, row| {
            let parent = self.body_rows.get(id).map(|body| body.handle);
            if row.parent == parent
                && input.get(id).is_some_and(|(lifetime, (spec, _))| {
                    *lifetime == row.lifetime && *spec == row.spec
                })
            {
                true
            } else {
                removed.insert(row.handle, *id);
                self.colliders.remove(
                    row.handle,
                    &mut self.islands,
                    &mut self.bodies,
                    &mut self.soft_bodies,
                    true,
                );
                false
            }
        });
        for (&id, &(lifetime, (spec, pose))) in input {
            let parent = self.body_rows.get(&id).map(|body| body.handle);
            let local = Pose::translation(spec.offset[0], spec.offset[1], spec.offset[2]);
            let collider_pose = if parent.is_some() {
                local
            } else {
                to_rapier_pose(pose) * local
            };
            if let Some(row) = self.collider_rows.get_mut(&id) {
                if pose != row.pose && parent.is_none() {
                    self.colliders[row.handle].set_position(collider_pose);
                    row.pose = pose;
                }
                continue;
            }
            if !bounded(spec.offset, 10_000.0)
                || !(0.0..=10_000.0).contains(&spec.density)
                || !(0.0..=16.0).contains(&spec.friction)
                || !(0.0..=1.0).contains(&spec.restitution)
            {
                return Err(format!("Physics collider {id} has out-of-range properties"));
            }
            let shape =
                shared_shape(spec.shape()).map_err(|error| format!("Collider {id}: {error}"))?;
            let collider = ColliderBuilder::new(shape)
                .position(collider_pose)
                .sensor(spec.sensor)
                .density(spec.density)
                .friction(spec.friction)
                .restitution(spec.restitution)
                .user_data((u128::from(lifetime) << 64) | u128::from(id))
                .active_collision_types(
                    ActiveCollisionTypes::default()
                        | ActiveCollisionTypes::KINEMATIC_FIXED
                        | ActiveCollisionTypes::KINEMATIC_KINEMATIC,
                )
                .active_events(ActiveEvents::COLLISION_EVENTS);
            let handle = if let Some(parent) = parent {
                self.colliders
                    .insert_with_parent(collider, parent, &mut self.bodies)
            } else {
                self.colliders.insert(collider)
            };
            self.collider_rows.insert(
                id,
                ColliderRow {
                    handle,
                    lifetime,
                    parent,
                    spec,
                    pose,
                },
            );
        }
        Ok(removed)
    }

    fn sync_joints(&mut self, input: &Rows<JointSpec>) -> Result<(), String> {
        self.joint_rows.retain(|id, row| {
            let keep = input.get(id).is_some_and(|(_, spec)| {
                *spec == row.spec
                    && self
                        .body_rows
                        .get(id)
                        .is_some_and(|body| body.handle == row.owner)
                    && spec
                        .target
                        .and_then(|id| self.body_rows.get(&id))
                        .is_some_and(|body| body.handle == row.target)
            });
            if !keep {
                self.impulse_joints.remove(row.handle, true);
            }
            keep
        });
        for (&id, &(_, spec)) in input {
            spec.validate(id)?;
            if self.joint_rows.contains_key(&id) {
                continue;
            }
            let Some(target_id) = spec.target else {
                continue;
            };
            let owner = self
                .body_rows
                .get(&id)
                .ok_or_else(|| format!("Physics joint on {id} requires its own rigid body"))?
                .handle;
            let target = self
                .body_rows
                .get(&target_id)
                .ok_or_else(|| format!("Physics joint on {id} targets missing body {target_id}"))?
                .handle;
            let joint =
                build_joint(spec).ok_or_else(|| format!("Invalid physics joint on {id}"))?;
            let handle = self.impulse_joints.insert(owner, target, joint, true);
            self.joint_rows.insert(
                id,
                JointRow {
                    handle,
                    owner,
                    target,
                    spec,
                },
            );
        }
        Ok(())
    }

    fn write_transforms(&mut self, mut world: Option<&mut EcsWorld>) -> Result<(), String> {
        for (id, row) in &mut self.body_rows {
            if row.spec.kind != BodyKind::Dynamic {
                continue;
            }
            let pose = from_rapier_pose(self.bodies[row.handle].position());
            if !valid_pose(pose) {
                return Err(format!("Physics body {id} produced an out-of-range pose"));
            }
            if pose != row.pose {
                if let Some(world) = world.as_deref_mut() {
                    let transform = world
                        .transform_mut(*id)
                        .ok_or_else(|| format!("Missing dynamic physics object {id}"))?;
                    transform.translation = pose.position;
                    transform.rotation = pose.rotation;
                }
                row.pose = pose;
            }
        }
        Ok(())
    }

    fn collision_events(
        &self,
        collisions: Collisions,
        removed: RemovedColliders,
    ) -> Result<Vec<GameEvent>, String> {
        let object = |handle| {
            self.colliders
                .get(handle)
                .map(|collider| collider.user_data as u64)
                .or_else(|| removed.get(&handle).copied())
                .ok_or_else(|| format!("Physics event referenced an unknown collider {handle:?}"))
        };
        let mut edges = collisions
            .0
            .into_inner()
            .unwrap()
            .into_iter()
            .map(|event| {
                let a = object(event.collider1())?;
                let b = object(event.collider2())?;
                Ok((a.min(b), a.max(b), event))
            })
            .collect::<Result<Vec<_>, String>>()?;
        // Stable sorting preserves the sequence of edges for each pair.
        edges.sort_by_key(|(a, b, _)| (*a, *b));
        Ok(edges
            .into_iter()
            .map(|(a, b, event)| {
                GameEvent::new(
                    if event.started() {
                        COLLISION_STARTED
                    } else {
                        COLLISION_STOPPED
                    },
                    json!({"a": a, "b": b, "sensor": event.sensor()}),
                )
            })
            .collect())
    }
}

fn build_joint(spec: JointSpec) -> Option<GenericJoint> {
    let mut joint: GenericJoint = match spec.kind {
        JointKind::Fixed => FixedJointBuilder::new().into(),
        JointKind::Spherical => SphericalJointBuilder::new().into(),
        JointKind::Revolute => RevoluteJointBuilder::new(unit_vector(spec.axis)?).into(),
        JointKind::Prismatic => PrismaticJointBuilder::new(unit_vector(spec.axis)?).into(),
    };
    if !bounded(spec.anchor, 10_000.0) || !bounded(spec.target_anchor, 10_000.0) {
        return None;
    }
    joint.set_local_anchor1(Vector::from_array(spec.anchor));
    joint.set_local_anchor2(Vector::from_array(spec.target_anchor));
    joint.set_contacts_enabled(spec.contacts_enabled);
    Some(joint)
}

#[derive(Default)]
struct Collisions(Mutex<Vec<CollisionEvent>>);

impl EventHandler for Collisions {
    fn handle_collision_event(
        &self,
        _: &RigidBodySet,
        _: &ColliderSet,
        event: CollisionEvent,
        _: Option<&ContactPair>,
    ) {
        self.0.lock().unwrap().push(event);
    }

    fn handle_contact_force_event(
        &self,
        _: f32,
        _: &RigidBodySet,
        _: &ColliderSet,
        _: &ContactPair,
        _: f32,
    ) {
    }

    fn handle_soft_body_tear_event(&self, _: &SoftBodySet, _: &SoftBodyTearEvent) {}
}

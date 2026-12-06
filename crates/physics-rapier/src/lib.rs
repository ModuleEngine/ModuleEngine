//! Optional Rapier physics for the authored game schedule.
mod queries;
mod schema;
mod simulation;

#[cfg(test)]
mod tests;
#[cfg(any(test, feature = "verification"))]
#[doc(hidden)]
pub mod verification;

#[cfg(feature = "debug-draw")]
mod debug_draw;
#[cfg(feature = "debug-draw")]
pub use debug_draw::debug_lines;
#[cfg(feature = "debug-draw")]
pub use module_engine_core::{DebugLine, DebugLineKind};

use module_engine_core::{
    CapabilityConfiguration, CapabilityKind, CapabilityMetadata, CapabilityOwner, ExecutionGraph,
    PHYSICS_QUERIES_CONTRACT, PHYSICS_STEP_CONTRACT, PhysicsProvider, ResourceAccess,
    SystemDescriptor, SystemPort, SystemRegistry,
};

pub const MODULE_ID: &str = "physics.rapier";
pub const BODY: &str = "physics.rigid_body";
pub const COLLIDER: &str = "physics.collider";
pub const JOINT: &str = "physics.joint";
pub const COLLISION_STARTED: &str = "physics.collision_started";
pub const COLLISION_STOPPED: &str = "physics.collision_stopped";

pub const PROVIDER: PhysicsProvider = PhysicsProvider {
    module: MODULE_ID,
    step_contract: PHYSICS_STEP_CONTRACT,
    queries_contract: Some(PHYSICS_QUERIES_CONTRACT),
    #[cfg(feature = "debug-draw")]
    debug_draw: Some(&debug_draw::RapierDebugDraw),
    #[cfg(not(feature = "debug-draw"))]
    debug_draw: None,
};

pub fn is_scheduled(graph: &ExecutionGraph) -> bool {
    graph
        .stages
        .iter()
        .flat_map(|stage| &stage.nodes)
        .any(|node| node.module == MODULE_ID)
}

pub fn install(registry: &mut SystemRegistry) -> Result<(), String> {
    install_with(registry, |params| {
        Ok(Box::new(simulation::RapierStep::new(params)?))
    })
}

fn install_with(
    registry: &mut SystemRegistry,
    factory: impl Fn(
        &serde_json::Value,
    ) -> Result<Box<dyn module_engine_core::ExecutableSystem>, String>
    + Send
    + Sync
    + 'static,
) -> Result<(), String> {
    let descriptor = SystemDescriptor {
        id: MODULE_ID.into(),
        state_schema: "physics.rapier/1".into(),
        components: vec![BODY.into(), COLLIDER.into(), JOINT.into()],
        ports: vec![
            SystemPort {
                name: "world".into(),
                data_type: "GameWorld".into(),
                access: ResourceAccess::ReadWrite,
            },
            SystemPort {
                name: "events".into(),
                data_type: "GameEvents".into(),
                access: ResourceAccess::ReadWrite,
            },
        ],
        requires: vec![],
    };
    registry.register_with_access(
        descriptor,
        module_engine_core::EcsAccess {
            reads: &[module_engine_core::ECS_TRANSFORM, BODY, COLLIDER, JOINT],
            writes: &[module_engine_core::ECS_TRANSFORM],
        },
        factory,
    )?;
    schema::install(registry.components_mut())?;
    registry.register_physics_provider(PROVIDER)?;
    registry.describe_module(
        MODULE_ID,
        CapabilityMetadata::new(
            "Rapier physics",
            "Advance rigid bodies, colliders and joints at 60 Hz. Publish queries and collision events.",
            CapabilityOwner::Engine,
            CapabilityKind::ExecutableSystem,
            env!("CARGO_PKG_NAME"),
        )
        .configured_by([
            CapabilityConfiguration::ExecutionGraph,
            CapabilityConfiguration::ComponentFields,
        ]),
    )
}

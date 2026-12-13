//! Fixed-step axis-aligned box dynamics for small scenes with fixed obstacles.
mod queries;
mod schema;
mod step;

use module_engine_core::{
    CapabilityConfiguration, CapabilityKind, CapabilityMetadata, CapabilityOwner, ECS_OBJECT_DATA,
    ECS_TRANSFORM, EcsAccess, PHYSICS_QUERIES_CONTRACT, PHYSICS_STEP_CONTRACT, PhysicsProvider,
    ResourceAccess, SystemDescriptor, SystemPort, SystemRegistry,
};

pub const MODULE_ID: &str = "physics.aabb";
pub const BOX_BODY: &str = "physics.aabb.box";

pub fn install(registry: &mut SystemRegistry) -> Result<(), String> {
    registry.register_with_access(
        SystemDescriptor {
            id: MODULE_ID.into(),
            state_schema: "physics.aabb/1".into(),
            components: vec![BOX_BODY.into()],
            ports: vec![SystemPort {
                name: "world".into(),
                data_type: "GameWorld".into(),
                access: ResourceAccess::ReadWrite,
            }],
            requires: vec![],
        },
        EcsAccess {
            reads: &[ECS_OBJECT_DATA, ECS_TRANSFORM, BOX_BODY],
            writes: &[ECS_TRANSFORM],
        },
        |params| Ok(Box::new(step::Step::new(params)?)),
    )?;
    schema::install(registry.components_mut())?;
    registry.register_physics_provider(PhysicsProvider {
        module: MODULE_ID,
        step_contract: PHYSICS_STEP_CONTRACT,
        queries_contract: Some(PHYSICS_QUERIES_CONTRACT),
        debug_draw: None,
    })?;
    registry.describe_module(
        MODULE_ID,
        CapabilityMetadata::new(
            "Axis-aligned box physics",
            "Advance dynamic boxes against fixed boxes at 60 Hz and publish scene queries.",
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

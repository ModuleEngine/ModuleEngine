//! Configurable engine prototype: typed graphs, independently stored worlds, and
//! a renderer that consumes a neutral scene snapshot.
//!
//! The host evaluates Scalar inputs (including Custom Rust) and passes the value
//! connected to the selected world's speed pin to [`Runtime::step`]. This crate
//! does not interpret arbitrary Rust or silently approximate unsupported routes.

mod animation_pose;
mod backend;
#[path = "../builtin_contracts.rs"]
mod builtin_contracts;
mod capabilities;
mod component_schema;
mod composition;
mod control;
mod engine_lock;
mod environment;
mod game;
mod game_contributions;
mod graph;
#[doc(hidden)]
pub mod hot_path_probe;
mod jobs;
mod lighting;
mod material_asset;
mod module_manifest;
mod physics;
mod presentation;
mod registry;
mod render;
mod render_scene_update;
mod runtime;
mod scenes;
mod script_settings;
mod settings;
mod skin_pose;
#[cfg(feature = "system-access-checks")]
mod system_access;
mod systems;
mod tick_data;
#[cfg(test)]
mod tick_data_tests;
mod world;

// Define the external Core API here so new implementation details stay internal.
pub use animation_pose::{
    ANIMATION_POSE_CONTRACT, BoneMatrix, BoneTrs, KeyInterpolation, MESH_ANIMATION_KEY,
    NATIVE_POSE_ABI, PoseClip, PoseModel, PoseNode, PoseParameter, PoseParameterKind, PoseRegistry,
    PoseSolution, PoseSolver, PoseTrack, PoseTrackValues, pose_parameters,
};
pub use backend::{
    DefaultRendererAdapter, FrameRenderer, RenderControlTargets, RenderGraphPreset,
    RenderSubmission, RendererAdapter, RendererDelivery, RendererError, RendererPerformance,
    SoftwareRenderer, TeamDeliveryTool, renderer_node_configuration,
};
pub use capabilities::{
    CapabilityConfiguration, CapabilityDependency, CapabilityDependencyKind, CapabilityFact,
    CapabilityInventory, CapabilityKind, CapabilityMetadata, CapabilityOwner, CapabilityRecord,
};
pub use component_schema::{
    ComponentRegistry, ComponentSchema, ComponentValidationContext, TransformCodec,
    component_field, component_field_mut, merge_component_defaults,
    register_builtin_component_schemas, same_component_json, same_component_payloads,
    set_component_field, validate_component_asset_reference, validate_component_schema,
};
pub use composition::{CompositionActivity, CompositionContext, component_asset_paths};
pub use control::{
    ControlCommand, RenderCommand, RenderOverrides, RenderResourceCommand, ScriptContext,
    ScriptWorldInputs, WorldCommand, WorldObject, validate_world_commands,
};
pub use engine_lock::{
    ContractLockSnapshot, ENGINE_LOCK_DOCUMENT_VERSION, EngineLock, ProfileIdentity,
    RequiredContracts, SDK_DATA_API_FINGERPRINT, SchemaPin, SdkIdentity, canonical_contract_hash,
};
pub use environment::{
    ENVIRONMENT_COMPONENT, EnvironmentKind, EnvironmentSettings, EnvironmentSource, HdrPanorama,
    RenderEnvironment, SkyParameters,
};
pub use game::{
    GameEvent, GameInput, GameSession, GameState, SceneTransition, SessionControl,
    world_command_diff,
};
pub use game_contributions::{
    AUDIO_CUE_EXTENSIONS, GameContribution, GameEventValidator, GamePoseProjection,
    GamePresentationScope, GameStateValidator, GameTickHook, GameUiResponse, GameUiStatus,
    GameplayManifest, GameplaySystemRole, HostServiceRequest, HostServiceRequests,
    ModuleToolContext, ModuleToolResponse,
};
pub use graph::{
    Diagnostic, Edge, Graph, GraphDocument, Node, SCHEMA_VERSION, Severity, demo_document,
    make_edge, make_node, node_ports, root_script_binding_errors, software3d_graph, validate_graph,
};
pub use jobs::{JOBS_CONTRACT, JOBS_INLINE_ID, JobBatch, JobChunks, Jobs, JobsProvider};
pub use lighting::{LIGHT_COMPONENT, LIGHT_SHADOWS_COMPONENT, LightKind, LightShadows, SceneLight};
pub use material_asset::{
    MATERIAL_ASSET_COMPONENT, MATERIAL_ASSET_EXTENSION, MaterialAsset, PACKAGE_TEXTURE_DIR,
};
pub use module_manifest::{
    ContractId, ContractRef, ModuleCost, ModuleEditor, ModuleExport, ModuleImplementation,
    ModuleManifest, RUST_STATIC_ABI,
};
pub use physics::{
    DebugLine, DebugLineKind, MAX_PHYSICS_OVERLAPS, PHYSICS_QUERIES_CONTRACT,
    PHYSICS_STEP_CONTRACT, PhysicsDebugDraw, PhysicsHit, PhysicsPose, PhysicsProvider,
    PhysicsQueries, PhysicsQuery, PhysicsQueryError, PhysicsQueryFilter, PhysicsQueryResponse,
    PhysicsQueryResult, PhysicsShape, with_script_physics_queries,
};
pub use presentation::{
    PRESENTATION_RESET_EVENT, PresentationIdentity, interpolate_model, interpolate_scene_models,
};
pub use registry::{
    DeliverySourceKind, GameWorldPolicy, ModuleDescriptor, ModuleRegistry, ModuleRole,
    PortDescriptor, ScriptMode, WorldMetadata, world_descriptor,
};
pub use render::{
    CAMERA_PROJECTION, Camera, CameraProjection, Frame, FrameTimings, GpuFrame, GpuPassTiming,
    GpuTimings, PresentationTarget, RenderStats, render_scene,
};
pub use render_scene_update::{RenderScene, SceneChange, SceneChangeKind, SceneSync, SceneUpdate};
pub use runtime::{CommandSource, RenderRoute, Runtime, RuntimeError};
pub use scenes::{
    AuthoredName, AuthoredObject, AuthoredScene, GameEntity, GameProject, Prefab,
    SceneAssetBinding, component_override_owner,
};
pub use script_settings::{
    PLAYER_SETTINGS_DATA_KEY, PLAYER_SETTINGS_WRITE_EVENT, PlayerPreferencesConfig,
    ScriptSettingOption, ScriptSettingPersistence, ScriptSettingRequest, ScriptSettingSnapshot,
    ScriptSettingsSnapshot, ScriptUiItem, ScriptUiPanel, ScriptUiSnapshot, resolve_script_settings,
    script_ui_action_key, script_ui_actions, validate_script_setting_request, validate_script_ui,
};
pub use settings::{
    Comparison, ComponentValues, EngineConfiguration, EngineExposure, ExposedParameter,
    ProjectConfiguration, PropertyData, PropertySchema, PropertyScope, PropertyStore, PropertyType,
    PropertyValues, ReadyVariant, RenderParameterTarget, RenderSettingsCleanupReport,
    RuleCondition, VariantGroup, VariantRule, applicable_properties, attach_component,
    cleanup_removed_render_settings, connected_modules, connected_modules_with_registry,
    default_renderer_exposure, detach_component, effective_modules,
    effective_modules_with_registry, motion_property_module, prepare_team_document,
    project_commands, reconcile_properties, resolved_parameters, resolved_properties,
    set_project_parameter, set_project_variant, validate_asset_reference_syntax,
    validate_project_controls, validate_project_edit, validate_property_schema, validate_settings,
    visible_property_schemas,
};
pub use skin_pose::{SkinGeometry, SkinInfluences, SkinPose};
#[cfg(feature = "system-access-checks")]
pub use system_access::CheckedContextField;
pub use systems::{
    ECS_OBJECT_DATA, ECS_TRANSFORM, EcsAccess, ExecutableSystem, ExecutionGraph, ResourceAccess,
    ResourceStore, ResourceValue, SystemContext, SystemDescriptor, SystemExecutor, SystemNode,
    SystemPort, SystemRegistry, SystemResource, SystemStage, TickTransaction,
};
pub use world::{
    AlphaMode, EcsWorld, Material, Mesh, MetallicRoughness, ObjectsWorld, PreparedWorldCommands,
    RenderChangeCursor, RenderItem, SceneSnapshot, TextureBlockChain, TextureEncoding,
    TextureImage, Transform, WORLD_STORE_CONTRACT, WorldError, WorldKind, WorldProvider,
    WorldRenderChanges, identity_matrix, matrix_from_rows, matrix_to_rows, multiply_matrices,
    texture_block_mip_bytes, texture_mip_extents, transform_point,
};

mod texture_mips;
pub use texture_mips::texture_downsample_rgba8;

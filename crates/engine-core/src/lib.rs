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
mod systems;
mod tick_data;
#[cfg(test)]
mod tick_data_tests;
mod world;

pub use animation_pose::*;
pub use backend::*;
pub use capabilities::*;
pub use component_schema::*;
pub use composition::*;
pub use control::*;
pub use engine_lock::*;
pub use game::*;
pub use game_contributions::*;
pub use graph::*;
pub use jobs::{JOBS_CONTRACT, JOBS_INLINE_ID, JobBatch, JobChunks, Jobs, JobsProvider};
pub use lighting::*;
mod environment;
pub use environment::*;
pub use material_asset::*;
pub use module_manifest::{
    ContractId, ContractRef, ModuleCost, ModuleEditor, ModuleExport, ModuleImplementation,
    ModuleManifest, RUST_STATIC_ABI,
};
pub use physics::*;
pub use presentation::*;
pub use registry::*;
pub use render::*;
pub use render_scene_update::*;
pub use runtime::*;
pub use scenes::*;
pub use script_settings::*;
pub use settings::*;
pub use systems::*;
#[cfg(feature = "system-access-checks")]
mod system_access;
#[cfg(feature = "system-access-checks")]
pub use system_access::CheckedContextField;
pub use world::*;

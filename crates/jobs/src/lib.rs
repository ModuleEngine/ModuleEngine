//! Background preparation and lifetime of owned files.
//! Only tools that build the native Player enable Cargo output parsing.
#[cfg(feature = "cargo-build")]
pub mod cargo_build;
mod cleanup;
mod jobs;

pub use cleanup::{
    TestArtifactGuard, TestArtifactLease, finish_artifact_cleanup, retain_test_artifacts,
};
pub use jobs::{JobLease, finish_background_jobs, spawn_job};

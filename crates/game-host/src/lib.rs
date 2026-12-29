pub mod activity;
pub mod game_host;
mod game_wait;
pub mod game_worker;
#[cfg(any(test, feature = "native-inspector"))]
pub mod native_inspection;
#[cfg(any(test, feature = "native-inspector"))]
pub mod native_link;
pub use game_host::*;
#[cfg(test)]
mod neutral_tests;

#[cfg(test)]
#[path = "../../../examples/bench/s3_ecs.rs"]
mod s3;

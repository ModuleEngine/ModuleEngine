//! Opt-in timing for the modular framework. Default builds inline the original operation.
#[cfg(feature = "mf-hot-path-probe")]
use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "mf-hot-path-probe", derive(Serialize))]
#[cfg_attr(feature = "mf-hot-path-probe", serde(rename_all = "snake_case"))]
pub enum Site {
    ArpgActor,
    ArpgHealth,
    ArpgAi,
    ArpgMelee,
    ArpgObstacle,
    ArpgPortal,
    ArpgBossFlag,
    ArpgColliderSensor,
    ArpgHealthPresence,
    ArpgHealthWrite,
    ArpgPlayerPresence,
    ArpgFrameClone,
    ArpgFrameDecode,
    ArpgFrameEncode,
    ArpgPrevious,
    RapierBodyRead,
    RapierColliderRead,
    RapierJointRead,
    RapierBodyDecode,
    RapierColliderDecode,
    RapierJointDecode,
    RapierQueryPresence,
    RapierSpaceClone,
    RapierBodyTypedRead,
    RapierColliderTypedRead,
    TypedProjectionDecode,
    CustomActor,
    CustomHealth,
    CustomAi,
    CustomMelee,
    CustomObstacle,
    CustomPortal,
    CustomBoss,
    CustomPlayer,
    CustomPersistent,
    CustomBody,
    CustomCollider,
    CustomJoint,
    CustomMesh,
    CustomOther,
    SchemaEntitySnapshot,
    SchemaValidation,
    AnimationMeshPath,
    AnimationMeshBinding,
    AnimationSelection,
    AnimationParameters,
    AnimationGltfClip,
    AnimationGltfSpeed,
    AnimationGltfPose,
    AnimationSkinning,
}

#[inline]
pub fn sample<T>(site: Site, operation: impl FnOnce() -> T) -> T {
    #[cfg(feature = "mf-hot-path-probe")]
    return enabled::sample(site, operation);
    #[cfg(not(feature = "mf-hot-path-probe"))]
    {
        let _ = site;
        operation()
    }
}

#[inline]
pub fn arpg_component<T>(
    name: &str,
    operation: impl FnOnce() -> Result<Option<T>, serde_json::Error>,
) -> Result<Option<T>, serde_json::Error> {
    #[cfg(feature = "mf-hot-path-probe")]
    {
        let site = match name {
            "actor" => Site::ArpgActor,
            "health" => Site::ArpgHealth,
            "ai" => Site::ArpgAi,
            "melee" => Site::ArpgMelee,
            "obstacle" => Site::ArpgObstacle,
            "portal" => Site::ArpgPortal,
            _ => return operation(),
        };
        enabled::sample_result(site, operation, |result| !matches!(result, Ok(None)))
    }
    #[cfg(not(feature = "mf-hot-path-probe"))]
    {
        let _ = name;
        operation()
    }
}

#[inline]
pub fn custom_component<T>(name: &str, operation: impl FnOnce() -> T) -> T {
    #[cfg(feature = "mf-hot-path-probe")]
    {
        let site = match name {
            "actor" => Site::CustomActor,
            "health" => Site::CustomHealth,
            "ai" => Site::CustomAi,
            "melee" => Site::CustomMelee,
            "obstacle" => Site::CustomObstacle,
            "portal" => Site::CustomPortal,
            "boss" => Site::CustomBoss,
            "player" => Site::CustomPlayer,
            "persistent" => Site::CustomPersistent,
            "physics.rigid_body" => Site::CustomBody,
            "physics.collider" => Site::CustomCollider,
            "physics.joint" => Site::CustomJoint,
            "mesh" => Site::CustomMesh,
            _ => Site::CustomOther,
        };
        sample(site, operation)
    }
    #[cfg(not(feature = "mf-hot-path-probe"))]
    {
        let _ = name;
        operation()
    }
}

#[cfg(feature = "mf-hot-path-probe")]
pub use enabled::{Mode, Reading, capture, enter_tick, mute_audio, set_mute_audio};

#[cfg(feature = "mf-hot-path-probe")]
mod enabled {
    use super::{Serialize, Site};
    use std::{
        cell::{Cell, RefCell},
        time::Instant,
    };

    #[derive(Clone, Copy, Serialize, PartialEq, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum Mode {
        Off,
        Tare,
        Timed,
    }

    #[derive(Clone, Copy, Serialize)]
    pub struct Reading {
        pub site: Site,
        pub in_tick: bool,
        pub ns: u64,
        pub has_payload: bool,
    }

    thread_local! {
        static MODE: Cell<Mode> = const { Cell::new(Mode::Off) };
        static IN_TICK: Cell<bool> = const { Cell::new(false) };
        static MUTE_AUDIO: Cell<bool> = const { Cell::new(false) };
        static READINGS: RefCell<Vec<Reading>> = RefCell::new(Vec::with_capacity(4096));
    }

    pub fn set_mute_audio(muted: bool) {
        MUTE_AUDIO.set(muted);
    }

    pub fn mute_audio() -> bool {
        MUTE_AUDIO.get()
    }

    struct RestoreMode(Mode);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            MODE.set(self.0);
        }
    }

    pub fn capture<T>(mode: Mode, operation: impl FnOnce() -> T) -> (T, Vec<Reading>) {
        READINGS.with_borrow_mut(Vec::clear);
        let guard = RestoreMode(MODE.replace(mode));
        let result = operation();
        drop(guard);
        (result, READINGS.with_borrow(Clone::clone))
    }

    pub struct TickScope(bool);
    impl Drop for TickScope {
        fn drop(&mut self) {
            IN_TICK.set(self.0);
        }
    }

    pub fn enter_tick() -> TickScope {
        TickScope(IN_TICK.replace(true))
    }

    #[inline]
    pub fn sample<T>(site: Site, operation: impl FnOnce() -> T) -> T {
        sample_result(site, operation, |_| false)
    }

    #[inline]
    pub fn sample_result<T>(
        site: Site,
        operation: impl FnOnce() -> T,
        has_payload: impl FnOnce(&T) -> bool,
    ) -> T {
        let mode = MODE.get();
        if mode == Mode::Off {
            return operation();
        }
        let started = Instant::now();
        let (result, ns) = if mode == Mode::Timed {
            let result = operation();
            (result, started.elapsed().as_nanos() as u64)
        } else {
            let ns = started.elapsed().as_nanos() as u64;
            (operation(), ns)
        };
        READINGS.with_borrow_mut(|readings| {
            readings.push(Reading {
                site,
                in_tick: IN_TICK.get(),
                ns,
                has_payload: has_payload(&result),
            })
        });
        result
    }
}

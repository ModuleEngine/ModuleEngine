use crate::EcsWorld;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const ENVIRONMENT_COMPONENT: &str = "environment";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentKind {
    PhysicalSky,
    Panorama,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub struct SkyParameters {
    pub sun_elevation_degrees: f32,
    pub sun_azimuth_degrees: f32,
    pub turbidity: f32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct EnvironmentSettings {
    pub kind: EnvironmentKind,
    pub panorama: Option<String>,
    pub intensity: f32,
    pub rotation_degrees: f32,
    #[serde(flatten)]
    pub sky: SkyParameters,
}

impl EnvironmentSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !(0. ..=64.).contains(&self.intensity)
            || !(-180. ..=180.).contains(&self.rotation_degrees)
            || !(-10. ..=90.).contains(&self.sky.sun_elevation_degrees)
            || !(-180. ..=180.).contains(&self.sky.sun_azimuth_degrees)
            || !(1. ..=10.).contains(&self.sky.turbidity)
        {
            return Err(
                "Environment intensity, rotation or sky parameters are out of range".into(),
            );
        }
        if self.kind == EnvironmentKind::Panorama
            && self.panorama.as_deref().is_none_or(str::is_empty)
        {
            return Err("Panorama environment needs a Radiance .hdr asset".into());
        }
        Ok(())
    }
}

/// Unexposed, scene-linear RGB radiance in a latitude/longitude panorama.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct HdrPanorama {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 3]>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub enum EnvironmentSource {
    PhysicalSky(SkyParameters),
    Panorama(Arc<HdrPanorama>),
}

impl EnvironmentSource {
    /// The active decoded asset is shared across completed scene updates.
    pub fn same_source(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::PhysicalSky(a), Self::PhysicalSky(b)) => a == b,
            (Self::Panorama(a), Self::Panorama(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct RenderEnvironment {
    pub source: EnvironmentSource,
    pub intensity: f32,
    pub rotation_degrees: f32,
}

impl RenderEnvironment {
    pub fn same_settings(&self, other: &Self) -> bool {
        self.intensity == other.intensity
            && self.rotation_degrees == other.rotation_degrees
            && self.source.same_source(&other.source)
    }
}

impl EcsWorld {
    pub fn has_environment(&self) -> bool {
        self.may_have_component(ENVIRONMENT_COMPONENT)
    }

    pub fn environment_settings(&self) -> Option<EnvironmentSettings> {
        if !self.has_environment() {
            return None;
        }
        let first = *self.entities_with(&[ENVIRONMENT_COMPONENT]).first()?;
        let settings = self
            .decode_component::<EnvironmentSettings>(first, ENVIRONMENT_COMPONENT)
            .ok()??;
        settings.validate().ok()?;
        Some(settings)
    }

    pub fn is_environment_only(&self, id: u64) -> bool {
        self.component(id, ENVIRONMENT_COMPONENT).is_some() && self.component(id, "mesh").is_none()
    }
}

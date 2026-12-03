//! Source-owned native service declarations shared by registration and delivery.

use module_engine_core::{CapabilityOwner, ModuleManifest};

pub const AUDIO_SERVICE_ID: &str = "audio.playback";
pub const WAV_SERVICE_ID: &str = "audio.wav";
pub const PERSISTENCE_SERVICE_ID: &str = "persistence.json";
pub const PREFERENCES_STORAGE_SLOT: &str = "preferences.storage@1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostServiceManifest {
    pub id: &'static str,
    pub version: &'static str,
    pub aliases: &'static [&'static str],
    /// Other service IDs that must be explicitly requested in the same owner.
    pub dependencies: &'static [&'static str],
    pub slot: Option<&'static str>,
}

impl HostServiceManifest {
    pub fn module_manifest(self, owner: CapabilityOwner) -> Result<ModuleManifest, String> {
        let mut manifest = ModuleManifest::native(self.id, self.version, owner);
        if let Some(slot) = self.slot {
            manifest.provides.push(slot.parse()?);
        }
        Ok(manifest)
    }

    pub fn ids(self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.id).chain(self.aliases.iter().copied())
    }

    pub fn matches(self, id: &str) -> bool {
        self.ids().any(|registered| registered == id)
    }
}

pub const AUDIO_SERVICE_MANIFEST: HostServiceManifest = HostServiceManifest {
    id: AUDIO_SERVICE_ID,
    version: env!("CARGO_PKG_VERSION"),
    aliases: &[WAV_SERVICE_ID],
    dependencies: &[],
    slot: None,
};

pub const PERSISTENCE_SERVICE_MANIFEST: HostServiceManifest = HostServiceManifest {
    id: PERSISTENCE_SERVICE_ID,
    version: env!("CARGO_PKG_VERSION"),
    aliases: &[],
    dependencies: &[],
    slot: Some(PREFERENCES_STORAGE_SLOT),
};

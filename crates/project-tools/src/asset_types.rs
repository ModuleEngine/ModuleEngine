//! Stock resource types shared by the catalog and Editor import routes.
use module_engine_core::{AUDIO_CUE_EXTENSIONS, MATERIAL_ASSET_EXTENSION};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AssetKind {
    Model,
    Material,
    Texture,
    Environment,
    Audio,
    Shader,
    Other,
    /// Assigned explicitly to registered scene sources by the Editor.
    Scene,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetImporter {
    Model,
    Texture,
    Panorama,
    Audio,
}

pub struct AssetImportSpec {
    pub picker_label: &'static str,
    pub importer: AssetImporter,
}

pub struct AssetType {
    pub kind: AssetKind,
    pub label: &'static str,
    pub extensions: &'static [&'static str],
    pub import: Option<AssetImportSpec>,
}

/// Catalog order also determines Assets and native picker filter order.
pub static ASSET_TYPES: &[AssetType] = &[
    AssetType {
        kind: AssetKind::Model,
        label: "Model",
        extensions: &["gltf", "glb"],
        import: Some(AssetImportSpec {
            picker_label: "3D models",
            importer: AssetImporter::Model,
        }),
    },
    AssetType {
        kind: AssetKind::Material,
        label: "Material",
        extensions: &[MATERIAL_ASSET_EXTENSION],
        import: None,
    },
    AssetType {
        kind: AssetKind::Texture,
        label: "Texture",
        extensions: &["png", "jpg", "jpeg"],
        import: Some(AssetImportSpec {
            picker_label: "Textures",
            importer: AssetImporter::Texture,
        }),
    },
    AssetType {
        kind: AssetKind::Environment,
        label: "Environment",
        extensions: &["hdr"],
        import: Some(AssetImportSpec {
            picker_label: "Radiance panoramas",
            importer: AssetImporter::Panorama,
        }),
    },
    AssetType {
        kind: AssetKind::Audio,
        label: "Audio",
        extensions: &AUDIO_CUE_EXTENSIONS,
        import: Some(AssetImportSpec {
            picker_label: "Audio",
            importer: AssetImporter::Audio,
        }),
    },
    AssetType {
        kind: AssetKind::Shader,
        label: "Shader",
        extensions: &["hlsl", "hlsli"],
        import: None,
    },
    AssetType {
        kind: AssetKind::Other,
        label: "Other file",
        extensions: &[],
        import: None,
    },
    AssetType {
        kind: AssetKind::Scene,
        label: "Scene",
        extensions: &[],
        import: None,
    },
];

pub fn asset_type_for_extension(extension: &str) -> Option<&'static AssetType> {
    ASSET_TYPES.iter().find(|asset_type| {
        asset_type
            .extensions
            .iter()
            .any(|candidate| extension.eq_ignore_ascii_case(candidate))
    })
}

impl AssetKind {
    pub fn for_path(path: &str) -> Self {
        Path::new(path)
            .extension()
            .and_then(|extension| extension.to_str())
            .and_then(asset_type_for_extension)
            .map_or(Self::Other, |asset_type| asset_type.kind)
    }

    pub fn label(self) -> &'static str {
        ASSET_TYPES
            .iter()
            .find(|asset_type| asset_type.kind == self)
            .expect("every asset kind is registered")
            .label
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn asset_type_registry_has_unique_kinds_and_case_insensitive_extensions() {
        let mut kinds = BTreeSet::new();
        let mut extensions = BTreeSet::new();
        for asset_type in ASSET_TYPES {
            assert!(kinds.insert(asset_type.kind));
            for extension in asset_type.extensions {
                assert!(extensions.insert(extension.to_ascii_lowercase()));
                assert_eq!(
                    AssetKind::for_path(&format!("asset.{}", extension.to_ascii_uppercase())),
                    asset_type.kind
                );
            }
            assert!(!asset_type.label.is_empty());
        }
        assert_eq!(AssetKind::for_path("assets/opaque"), AssetKind::Other);
        assert_eq!(
            AssetKind::for_path("scenes/arena.scene.json"),
            AssetKind::Other
        );
        assert_eq!(
            serde_json::to_string(&AssetKind::Scene).unwrap(),
            "\"Scene\""
        );
    }
}

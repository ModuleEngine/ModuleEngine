//! Exported shader identities are descriptions of executable variants. The
//! authoring cache key is an opaque file identifier in a sealed package.
use super::{Pass, PassShader, Shader, ShaderArtifact, ShaderError, ShaderInput, artifact};
use crate::graph::LightingModel;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MANIFEST: &str = "spirv.json";
const SCHEMA: u32 = 1;

pub(crate) fn sealed_root(root: &Path) -> bool {
    !cfg!(feature = "shader-authoring")
        || root.join(MANIFEST).exists()
        || root.join(".spirv").exists()
        || root.join("player.json").exists()
}

#[derive(Clone, Copy)]
pub(super) enum Request<'a> {
    Pass(PassShader, &'a Pass),
    Fixed(Shader<'a>),
}

impl<'a> From<Shader<'a>> for Request<'a> {
    fn from(shader: Shader<'a>) -> Self {
        Self::Fixed(shader)
    }
}

impl<'a> Request<'a> {
    pub(super) fn input(self) -> ShaderInput<'a> {
        match self {
            Self::Pass(variant, pass) => variant.input(pass),
            Self::Fixed(shader) => shader.into(),
        }
    }

    fn id(self) -> Id {
        match self {
            Self::Fixed(shader) => Id::Fixed {
                program: shader.program.into(),
                entry: shader.entry.into(),
                profile: shader.profile.into(),
            },
            Self::Pass(variant, pass) => {
                let (entry, profile) = variant.entry_profile(pass);
                Id::Pass {
                    module: pass.module.clone(),
                    source_id: pass.is_custom().then(|| {
                        pass.params["source_id"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned()
                    }),
                    variant,
                    vertex_program: (variant == PassShader::Vertex)
                        .then(|| pass.vertex_shader().program.into()),
                    entry: entry.into(),
                    profile: profile.into(),
                    geometry: pass.geometry(),
                    lighting: pass.lighting_model,
                    surface: pass.surface_materials(),
                    deferred_surface: pass.reads_surface_materials(),
                    clustered: pass.clustered_lights,
                    shadows: pass.shadow_atlas,
                    environment: pass.environment,
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Id {
    Fixed {
        program: String,
        entry: String,
        profile: String,
    },
    Pass {
        module: String,
        source_id: Option<String>,
        variant: PassShader,
        vertex_program: Option<String>,
        entry: String,
        profile: String,
        geometry: bool,
        lighting: LightingModel,
        surface: bool,
        deferred_surface: bool,
        clustered: bool,
        shadows: bool,
        environment: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    bindings: Vec<Binding>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    id: Id,
    artifact: String,
    sha256: String,
}

fn digest_string(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn read(path: &Path) -> Result<Vec<u8>, ShaderError> {
    std::fs::read(path).map_err(|source| ShaderError::SealedArtifact {
        path: path.to_owned(),
        source: Arc::new(source),
    })
}

#[derive(Default)]
pub(super) struct Catalog(BTreeMap<Id, (String, String)>);

impl Catalog {
    pub(super) fn read(root: &Path) -> Result<Self, ShaderError> {
        let manifest: Manifest = serde_json::from_slice(&read(&root.join(MANIFEST))?)
            .map_err(|error| ShaderError::Manifest(format!("{MANIFEST}: {error}")))?;
        if manifest.schema != SCHEMA || manifest.bindings.is_empty() {
            return Err(ShaderError::Manifest(format!(
                "unknown schema or empty {MANIFEST}"
            )));
        }
        let mut catalog = Self::default();
        let mut hashes = BTreeMap::new();
        for Binding {
            id,
            artifact,
            sha256,
        } in manifest.bindings
        {
            if !artifact.strip_prefix("v1-").is_some_and(digest_string)
                || !digest_string(&sha256)
                || hashes
                    .insert(artifact.clone(), sha256.clone())
                    .is_some_and(|old| old != sha256)
                || catalog.0.insert(id, (artifact, sha256)).is_some()
            {
                return Err(ShaderError::Manifest(
                    "invalid artifact, inconsistent digest or duplicate variant".into(),
                ));
            }
        }
        Ok(catalog)
    }

    pub(super) fn for_export(destination: &Path) -> Result<Self, ShaderError> {
        // A delivery may contain multiple render graphs. An existing binding
        // must name exactly the same executable in every one of them.
        if destination.join(MANIFEST).exists() {
            Self::read(destination)
        } else {
            Ok(Self::default())
        }
    }

    pub(super) fn bind(
        &mut self,
        request: Request<'_>,
        key: String,
        bytes: &[u8],
    ) -> Result<(), ShaderError> {
        let id = request.id();
        let record = (key, format!("{:x}", Sha256::digest(bytes)));
        if self.0.get(&id).is_some_and(|old| *old != record) {
            return Err(ShaderError::Manifest(format!(
                "conflicting variants for {id:?}"
            )));
        }
        self.0.insert(id, record);
        Ok(())
    }

    pub(super) fn write(self, destination: &Path) -> Result<(), ShaderError> {
        let manifest = Manifest {
            schema: SCHEMA,
            bindings: self
                .0
                .into_iter()
                .map(|(id, (artifact, sha256))| Binding {
                    id,
                    artifact,
                    sha256,
                })
                .collect(),
        };
        let path = destination.join(MANIFEST);
        let bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|error| ShaderError::Manifest(error.to_string()))?;
        std::fs::write(&path, bytes)
            .map_err(|error| ShaderError::io("Write Player shader manifest", &path, error))
    }

    fn lookup(&self, request: Request<'_>) -> Result<&(String, String), ShaderError> {
        let id = request.id();
        self.0
            .get(&id)
            .ok_or_else(|| ShaderError::Manifest(format!("missing variant {id:?}")))
    }

    fn load(&self, root: &Path, request: Request<'_>) -> Result<ShaderArtifact, ShaderError> {
        let (key, digest) = self.lookup(request)?;
        let path = root.join(".spirv").join(format!("{key}.spv"));
        let bytes = read(&path)?;
        if format!("{:x}", Sha256::digest(&bytes)) != *digest {
            return Err(ShaderError::Manifest(format!(
                "damaged {key}.spv (SHA-256 mismatch)"
            )));
        }
        let shader = artifact(bytes, "Precompiled Player SPIR-V".into())
            .map_err(|_| ShaderError::Manifest(format!("invalid SPIR-V in {key}.spv")))?;
        super::SPIRV_CACHE_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(shader)
    }
}

/// Bind the ID table once per renderer. Sealed loads never construct a source
/// string, inspect include files or consult the compiler cache.
pub(crate) struct Shaders {
    root: PathBuf,
    catalog: Option<Catalog>,
}

impl Shaders {
    pub(crate) fn new(root: &Path) -> Result<Self, ShaderError> {
        let catalog = sealed_root(root).then(|| Catalog::read(root)).transpose()?;
        Ok(Self {
            root: root.to_owned(),
            catalog,
        })
    }

    pub(crate) fn fixed(&self, shader: Shader<'_>) -> Result<ShaderArtifact, ShaderError> {
        self.get(Request::Fixed(shader))
    }

    pub(crate) fn pass(
        &self,
        variant: PassShader,
        pass: &Pass,
    ) -> Result<ShaderArtifact, ShaderError> {
        self.get(Request::Pass(variant, pass))
    }

    fn get(&self, request: Request<'_>) -> Result<ShaderArtifact, ShaderError> {
        if let Some(catalog) = &self.catalog {
            return catalog.load(&self.root, request);
        }
        #[cfg(feature = "shader-authoring")]
        {
            let input = request.input();
            super::compile_hlsl_at(&self.root, &input.source, input.entry, input.profile)
        }
        #[cfg(not(feature = "shader-authoring"))]
        Err(ShaderError::Manifest(
            "missing sealed shader catalog".into(),
        ))
    }
}

pub(crate) fn validate_delivery(
    graph: &module_engine_core::Graph,
    root: &Path,
    files: &BTreeMap<String, String>,
) -> Result<(), crate::VulkanError> {
    if !files.contains_key(MANIFEST) {
        return Err(ShaderError::Manifest(format!(
            "{MANIFEST} is missing from the Player inventory"
        ))
        .into());
    }
    let catalog = Catalog::read(root)?;
    for (key, digest) in catalog.0.values() {
        let name = format!(".spirv/{key}.spv");
        if files.get(&name) != Some(digest) {
            return Err(ShaderError::Manifest(format!(
                "missing or changed {name} in the Player inventory"
            ))
            .into());
        }
    }
    let plan = crate::graph::build_plan_at(graph, &BTreeMap::new(), root)?;
    super::visit_export_shaders(&plan, root, |request, _| {
        catalog.lookup(request).map(|_| ())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{RenderPath, build_metadata_plan, builtin_manifest, default_graph};
    use crate::shader_library::{LIGHT_GRID, RESIDENT_VERTEX};
    use std::fs;

    #[test]
    fn custom_vertex_and_stock_vertex_with_the_same_entry_are_distinct() {
        let mut graph = default_graph(RenderPath::Forward);
        let forward = graph
            .nodes
            .iter_mut()
            .find(|node| node.module == "gpu.forward")
            .unwrap();
        let mut raster = builtin_manifest("gpu.forward").unwrap();
        raster.vertex_entry = None;
        forward.module = "gpu.custom".into();
        forward.params = serde_json::json!({"source_id": "scene", "manifest": raster});
        let mut plan = build_metadata_plan(&graph).unwrap();
        let pass = plan
            .passes
            .iter_mut()
            .find(|pass| pass.is_custom())
            .unwrap();
        let stock = Request::Pass(PassShader::Vertex, pass).id();
        let entry = pass.vertex_shader().entry.to_owned();
        pass.manifest.vertex_entry = Some(entry);
        let custom = Request::Pass(PassShader::Vertex, pass).id();
        assert_ne!(stock, custom);
        pass.source = "The identity must never depend on author text".into();
        assert_eq!(custom, Request::Pass(PassShader::Vertex, pass).id());
        pass.params["source_id"] = serde_json::json!("other");
        assert_ne!(custom, Request::Pass(PassShader::Vertex, pass).id());
    }

    #[test]
    fn missing_invalid_duplicate_or_ambiguous_bindings_do_not_fall_back_to_sources() {
        let root = super::super::dependency_tests::eol_fixture("catalog");
        let output = root.join(MANIFEST);
        let request = Request::Fixed(LIGHT_GRID);
        let key = format!("v1-{}", "a".repeat(64));
        let mut catalog = Catalog::default();
        catalog.bind(request, key.clone(), b"first").unwrap();
        assert!(catalog.bind(request, key.clone(), b"second").is_err());
        assert!(catalog.lookup(Request::Fixed(RESIDENT_VERTEX)).is_err());
        catalog.write(&root).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&fs::read(&output).unwrap()).unwrap();
        assert!(Catalog::read(&root).is_ok());
        for incorrect in [
            serde_json::json!({"schema":2,"bindings":doc["bindings"]}),
            serde_json::json!({"schema":1,"bindings":[]}),
            serde_json::json!({"schema":1,"bindings":[doc["bindings"][0], doc["bindings"][0]]}),
            serde_json::json!({"schema":1,"bindings":doc["bindings"],"other":"unexpected"}),
        ] {
            fs::write(&output, serde_json::to_vec(&incorrect).unwrap()).unwrap();
            assert!(Shaders::new(&root).is_err());
        }
        for name in [
            "../first",
            "v1-../first",
            "v1-00",
            "v1-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ] {
            let mut bad = doc.clone();
            bad["bindings"][0]["artifact"] = name.into();
            fs::write(&output, serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(Shaders::new(&root).is_err());
        }
        fs::create_dir(root.join(".spirv")).unwrap();
        fs::remove_file(&output).unwrap();
        assert!(Shaders::new(&root).is_err());
        assert!(!root.join(".work").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}

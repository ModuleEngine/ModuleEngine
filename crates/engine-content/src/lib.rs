//! glTF content import with explicit package ownership and a neutral scene.
//! No glTF document or GPU handle is required by either world implementation.
mod animation;
mod gltf_clips;
mod import_limits;
mod material;
mod texture_cache;

use animation::{Matrix, PrimitiveNode, PrimitiveSkin, Rig, Skin, row_major};
use base64::Engine;
use import_limits::{FILE_BYTES, Payload, PlannedNode, ScenePlan, read_file};
pub use import_limits::{import_source_hash, read_import_source};
pub use module_engine_core::PoseClip as AnimationClip;
use module_engine_core::{
    AlphaMode, Material, Mesh, MetallicRoughness, RenderItem, SceneSnapshot, TextureEncoding,
    TextureImage, identity_matrix, multiply_matrices,
};
use module_engine_core::{
    BoneTrs, MESH_ANIMATION_KEY, PoseNode, PoseParameterKind, PoseRegistry, PoseSolver,
    pose_parameters,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// One primitive and its glTF node transform, relative to the authored game object.
#[derive(Clone, Debug)]
pub struct ModelPrimitive {
    pub mesh: Mesh,
    pub material: Material,
    pub transform: [[f32; 4]; 4],
}
/// Import result. Dependencies are relative to the selected package, for export.
#[derive(Clone, Debug)]
pub struct LoadedModel {
    /// Primitives in their rest pose, with material and topology in scene order.
    pub primitives: Vec<ModelPrimitive>,
    pub dependencies: BTreeSet<String>,
    rig: Option<Rig>,
}
impl LoadedModel {
    pub fn animation_clips(&self) -> &[AnimationClip] {
        self.rig.as_ref().map_or(&[], |rig| &rig.pose.clips)
    }

    /// Evaluate a single glTF clip by its zero-based file index. Seconds wrap
    /// at the clip duration. The cached rest pose and other instances are immutable.
    #[cfg(any(test, feature = "gltf-playback"))]
    pub fn sample_clip(&self, index: usize, seconds: f32) -> Result<Vec<ModelPrimitive>, String> {
        let rig = self
            .rig
            .as_ref()
            .ok_or("glTF model has no animation clips")?;
        let locals = module_engine_animation_gltf::sample(&rig.pose, index, seconds)?;
        match locals {
            Some(locals) => rig.deform(&self.primitives, &locals, false),
            None => Ok(self.primitives.clone()),
        }
    }

    pub fn pose_nodes(&self) -> &[PoseNode] {
        self.rig.as_ref().map_or(&[], |rig| &rig.pose.nodes)
    }

    pub fn supports_solver(&self, solver: &PoseSolver) -> bool {
        solver
            .parameters
            .iter()
            .all(|parameter| match parameter.kind {
                PoseParameterKind::Clip => {
                    self.animation_clips().iter().any(|clip| clip.applicable())
                }
                PoseParameterKind::Bone => self
                    .pose_nodes()
                    .iter()
                    .filter(|node| node.joint)
                    .filter_map(|node| node.name.as_deref())
                    .any(|name| self.has_unique_bone(name)),
                PoseParameterKind::Number { .. } => true,
            })
            && !self.pose_nodes().is_empty()
    }

    fn has_unique_bone(&self, name: &str) -> bool {
        let mut named = self
            .pose_nodes()
            .iter()
            .filter(|node| node.joint && node.name.as_deref() == Some(name));
        named.next().is_some() && named.next().is_none()
    }

    pub fn validate_animation(
        &self,
        registry: &PoseRegistry,
        binding: &Value,
    ) -> Result<(), String> {
        let Some(solver) = registry.select(Some(binding))? else {
            return Ok(());
        };
        if !self.supports_solver(solver) {
            return Err(format!(
                "The model does not support solver '{}'",
                solver.label
            ));
        }
        let parameters = pose_parameters(Some(binding), solver);
        for parameter in solver.parameters {
            let value = parameters.get(parameter.id).unwrap_or(&Value::Null);
            match parameter.kind {
                PoseParameterKind::Clip => {
                    if let Some(index) = value.as_u64()
                        && !usize::try_from(index)
                            .ok()
                            .and_then(|i| self.animation_clips().get(i))
                            .is_some_and(|clip| clip.applicable())
                    {
                        return Err(format!("Clip {index} does not apply to the model"));
                    }
                }
                PoseParameterKind::Bone => {
                    if let Some(name) = value.as_str()
                        && !self.has_unique_bone(name)
                    {
                        return Err(format!("Bone '{name}' is absent or ambiguous"));
                    }
                }
                PoseParameterKind::Number { .. } => {}
            }
        }
        Ok(())
    }
}

/// The previous solved pose for this asset within one extraction. Keep its
/// geometry in the output vector, so the first owner needs no extra mesh copy.
struct SampledPose {
    locals: Vec<Matrix>,
    transforms: Vec<Matrix>,
    items: Range<usize>,
}

impl SampledPose {
    fn matches(&self, locals: &[Matrix]) -> bool {
        self.locals
            .iter()
            .flatten()
            .flatten()
            .map(|value| value.to_bits())
            .eq(locals
                .iter()
                .flatten()
                .flatten()
                .map(|value| value.to_bits()))
    }

    fn append(&self, items: &mut Vec<RenderItem>, owner: &RenderItem) {
        let start = items.len();
        items.extend_from_within(self.items.clone());
        for (item, transform) in items[start..].iter_mut().zip(&self.transforms) {
            item.id = owner.id;
            item.color = owner.color;
            item.model = multiply_matrices(owner.model, *transform);
        }
    }
}
#[derive(Copy, Clone, Debug, Default)]
pub struct AnimationWork {
    pub enrich_ns: u64,
    pub sampled_objects: usize,
    pub expanded_renders: usize,
}

/// A package-scoped decoded asset cache. Call invalidate after changing source files.
pub struct ContentLibrary {
    pub animation_work: Option<AnimationWork>,
    root: PathBuf,
    asset_paths: BTreeMap<String, String>,
    models: BTreeMap<String, Arc<LoadedModel>>,
    panoramas: BTreeMap<String, Arc<module_engine_core::HdrPanorama>>,
    textures: BTreeMap<String, Arc<TextureImage>>,
    texture_encodings: BTreeMap<(String, TextureEncoding), Arc<TextureImage>>,
    materials: BTreeMap<String, Arc<material::LoadedMaterial>>,
    inherited_color_variants:
        BTreeMap<(usize, TextureEncoding), (Arc<TextureImage>, Arc<TextureImage>)>,
}
impl ContentLibrary {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, String> {
        let root = root
            .as_ref()
            .canonicalize()
            .map_err(|e| format!("Asset root: {e}"))?;
        Ok(Self {
            animation_work: None,
            root,
            asset_paths: BTreeMap::new(),
            models: BTreeMap::new(),
            panoramas: BTreeMap::new(),
            textures: BTreeMap::new(),
            texture_encodings: BTreeMap::new(),
            materials: BTreeMap::new(),
            inherited_color_variants: BTreeMap::new(),
        })
    }
    pub fn invalidate(&mut self) {
        self.models.clear();
        self.panoramas.clear();
        self.textures.clear();
        self.texture_encodings.clear();
        self.materials.clear();
        self.inherited_color_variants.clear();
    }
    /// Install the project's stable asset index. A changed mapping invalidates
    /// decoded files so moved assets never reuse an obsolete dependency root.
    pub fn set_asset_paths(&mut self, asset_paths: BTreeMap<String, String>) {
        if self.asset_paths != asset_paths {
            self.asset_paths = asset_paths;
            self.invalidate();
        }
    }
    pub fn resolve_reference(&self, reference: &str) -> Result<String, String> {
        if let Some(id) = reference.strip_prefix("asset://") {
            self.asset_paths
                .get(id)
                .cloned()
                .ok_or_else(|| format!("Unknown asset ID: {id}"))
        } else {
            Ok(reference.into())
        }
    }
    pub fn load_model(&mut self, path: &str) -> Result<Arc<LoadedModel>, String> {
        let resolved = self.resolve_reference(path)?;
        let path = resolved.as_str();
        if let Some(model) = self.models.get(path) {
            return Ok(model.clone());
        }
        let file = owned_path(&self.root, path)?;
        let mut model = load_model(&self.root, &file)?;
        texture_cache::attach(
            &self.root,
            model
                .primitives
                .iter_mut()
                .map(|primitive| &mut primitive.material),
        );
        let model = Arc::new(model);
        self.models.insert(path.into(), model.clone());
        Ok(model)
    }

    /// Decode Radiance RGBE into scene-linear RGB through the current asset root.
    pub fn load_panorama(
        &mut self,
        reference: &str,
    ) -> Result<Arc<module_engine_core::HdrPanorama>, String> {
        let path = self.resolve_reference(reference)?;
        if let Some(image) = self.panoramas.get(&path) {
            return Ok(image.clone());
        }
        let path_on_disk = owned_path(&self.root, &path)?;
        if !path_on_disk
            .extension()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("hdr"))
        {
            return Err(format!("Environment is not a Radiance .hdr asset: {path}"));
        }
        let file = std::fs::File::open(path_on_disk)
            .map_err(|error| format!("Panorama {path}: {error}"))?;
        let image = Arc::new(
            decode_panorama(std::io::BufReader::new(file))
                .map_err(|error| format!("Panorama {path}: {error}"))?,
        );
        self.panoramas.insert(path, image.clone());
        Ok(image)
    }

    pub fn prepare_environment(
        &mut self,
        settings: module_engine_core::EnvironmentSettings,
    ) -> Result<module_engine_core::RenderEnvironment, String> {
        use module_engine_core::{EnvironmentKind, EnvironmentSource, RenderEnvironment};
        settings.validate()?;
        let source = match settings.kind {
            EnvironmentKind::PhysicalSky => EnvironmentSource::PhysicalSky(settings.sky),
            EnvironmentKind::Panorama => EnvironmentSource::Panorama(
                self.load_panorama(
                    settings
                        .panorama
                        .as_deref()
                        .ok_or("Environment needs a .hdr asset")?,
                )?,
            ),
        };
        Ok(RenderEnvironment {
            source,
            intensity: settings.intensity,
            rotation_degrees: settings.rotation_degrees,
        })
    }

    /// Validate this optional typed asset before a candidate scene is published.
    pub fn validate_environment_component(
        &mut self,
        value: Option<&serde_json::Value>,
    ) -> Result<(), String> {
        if let Some(value) = value {
            let settings = serde_json::from_value(value.clone())
                .map_err(|error| format!("Environment: {error}"))?;
            self.prepare_environment(settings)?;
        }
        Ok(())
    }
    /// Load a standalone PNG/JPEG for an authored material override.
    pub fn load_texture(&mut self, path: &str) -> Result<Arc<TextureImage>, String> {
        let resolved = self.resolve_reference(path)?;
        let path = resolved.as_str();
        if let Some(texture) = self.textures.get(path) {
            return Ok(texture.clone());
        }
        let file = owned_path(&self.root, path)?;
        let bytes = read_file(&file, "Encoded texture", FILE_BYTES)?;
        let texture = decode_texture(&bytes, None)?;
        self.textures.insert(path.into(), texture.clone());
        Ok(texture)
    }

    fn load_material_texture(
        &mut self,
        reference: &str,
        encoding: TextureEncoding,
    ) -> Result<Arc<TextureImage>, String> {
        let path = self.resolve_reference(reference)?;
        let key = (path, encoding);
        if let Some(texture) = self.texture_encodings.get(&key) {
            return Ok(texture.clone());
        }
        let raw = self.load_texture(&key.0)?;
        let texture = texture_cache::resolve(&self.root, raw, encoding);
        self.texture_encodings.insert(key, texture.clone());
        Ok(texture)
    }
    /// Copy one validated PNG/JPEG to a project-relative filename.
    pub fn import_texture(&mut self, source: &Path, destination: &str) -> Result<String, String> {
        validate_relative(destination)?;
        let bytes = read_file(source, "Encoded texture", FILE_BYTES)?;
        decode_texture(&bytes, None)?;
        let target = self.root.join(destination);
        let parent = target.parent().ok_or("Texture destination has no parent")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        if !parent
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(&self.root)
            || (target.exists()
                && !target
                    .canonicalize()
                    .map_err(|e| e.to_string())?
                    .starts_with(&self.root))
        {
            return Err("Texture destination leaves project".into());
        }
        std::fs::write(target, bytes).map_err(|e| e.to_string())?;
        self.invalidate();
        Ok(destination.into())
    }
    /// Attach authored mesh paths by stable object ID, independently of world storage.
    /// Multiple primitives retain the original object ID for picking and statistics.
    pub fn enrich_snapshot(
        &mut self,
        snapshot: &mut SceneSnapshot,
        bindings: &BTreeMap<u64, String>,
    ) -> Result<(), String> {
        self.enrich_items(snapshot, |id| bindings.get(&id).map(String::as_str))
    }

    pub fn enrich_items<'a>(
        &mut self,
        snapshot: &mut SceneSnapshot,
        binding: impl Fn(u64) -> Option<&'a str>,
    ) -> Result<(), String> {
        static LEGACY: std::sync::OnceLock<PoseRegistry> = std::sync::OnceLock::new();
        let registry = LEGACY.get_or_init(|| {
            let registry = PoseRegistry::default();
            #[cfg(any(test, feature = "gltf-playback"))]
            let registry = {
                let mut registry = registry;
                registry
                    .register(&module_engine_animation_gltf::SOLVER, true)
                    .unwrap();
                registry
            };
            registry
        });
        self.enrich_animated_items(snapshot, registry, |id| {
            binding(id).map(|path| (path, None))
        })
        .map(|_| ())
    }

    pub fn prepare_model(&mut self, mesh: &Value, registry: &PoseRegistry) -> Result<(), String> {
        if let Some(path) = mesh.get("path").and_then(Value::as_str) {
            let model = self.load_model(path)?;
            if let Some(binding) = mesh.get(MESH_ANIMATION_KEY) {
                model
                    .validate_animation(registry, binding)
                    .map_err(|error| format!("Model {path}: {error}"))?;
            }
        }
        Ok(())
    }

    /// Attach the selected pose at snapshot time. The returned owners
    /// need a fresh pose when a later snapshot advances; other meshes can be retained.
    pub fn enrich_animated_items<'a>(
        &mut self,
        snapshot: &mut SceneSnapshot,
        registry: &PoseRegistry,
        binding: impl Fn(u64) -> Option<(&'a str, Option<&'a Value>)>,
    ) -> Result<BTreeSet<u64>, String> {
        self.project_animated_items(snapshot, registry, binding, false)
    }

    /// Retained renderers can consume bind geometry and joint palettes directly.
    pub fn project_animated_items<'a>(
        &mut self,
        snapshot: &mut SceneSnapshot,
        registry: &PoseRegistry,
        binding: impl Fn(u64) -> Option<(&'a str, Option<&'a Value>)>,
        defer_skin: bool,
    ) -> Result<BTreeSet<u64>, String> {
        let started = self.animation_work.map(|_| std::time::Instant::now());
        let mut animated = BTreeSet::new();
        let mut result = Vec::with_capacity(snapshot.items.len());
        let mut sampled: BTreeMap<&str, SampledPose> = BTreeMap::new();
        for item in &snapshot.items {
            if let Some((path, animation)) = binding(item.id) {
                let model = self.load_model(path)?;
                let attach = |primitive: ModelPrimitive| RenderItem {
                    id: item.id,
                    mesh: primitive.mesh,
                    model: multiply_matrices(item.model, primitive.transform),
                    color: item.color,
                    material: primitive.material,
                };
                use module_engine_core::hot_path_probe::{Site, sample};
                let solver = sample(Site::AnimationSelection, || registry.select(animation))?;
                let pose = if let (Some(rig), Some(solver)) = (&model.rig, solver) {
                    let parameters = sample(Site::AnimationParameters, || {
                        pose_parameters(animation, solver)
                    });
                    (solver.solve)(&rig.pose, snapshot.time, parameters)
                        .map_err(|error| format!("Model {path}: {error}"))?
                        .map(|pose| (rig, pose))
                } else {
                    None
                };
                if let Some((rig, locals)) = pose {
                    animated.insert(item.id);
                    if let Some(previous) = sampled.get(path).filter(|last| last.matches(&locals)) {
                        previous.append(&mut result, item);
                    } else {
                        let posed = sample(Site::AnimationSkinning, || {
                            rig.deform(&model.primitives, &locals, defer_skin)
                        })
                        .map_err(|error| format!("Model {path}: {error}"))?;
                        let transforms = posed.iter().map(|p| p.transform).collect();
                        let start = result.len();
                        result.extend(posed.into_iter().map(attach));
                        sampled.insert(
                            path,
                            SampledPose {
                                locals,
                                transforms,
                                items: start..result.len(),
                            },
                        );
                    }
                } else {
                    result.extend(model.primitives.iter().cloned().map(attach));
                }
            } else {
                result.push(item.clone());
            }
        }
        snapshot.items = result;
        if let Some((work, started)) = self.animation_work.as_mut().zip(started) {
            work.enrich_ns += started.elapsed().as_nanos() as u64;
            work.sampled_objects += animated.len();
        }
        Ok(animated)
    }
    /// Validated transitive files needed for copying a model to a Player package.
    pub fn dependencies(
        &mut self,
        paths: impl IntoIterator<Item = String>,
    ) -> Result<BTreeSet<String>, String> {
        let mut result = BTreeSet::new();
        for path in paths {
            result.extend(self.load_model(&path)?.dependencies.iter().cloned());
        }
        Ok(result)
    }
    /// Import a model and its relative buffers/images into one project directory.
    /// The source model's directory bounds this import; outside references are rejected.
    pub fn import_model(&mut self, source: &Path, destination: &str) -> Result<String, String> {
        self.import_model_with_owner(source, destination, None)
    }

    /// Staged projects can keep their derived texture cache in the enclosing
    /// authoring library. Authored bytes still go only to this library.
    pub fn import_model_with_owner(
        &mut self,
        source: &Path,
        destination: &str,
        owner: Option<&Self>,
    ) -> Result<String, String> {
        if owner.is_some_and(|project| !self.root.starts_with(&project.root)) {
            return Err("Model staging must be inside its owning project".into());
        }
        validate_relative(destination)?;
        let source = source
            .canonicalize()
            .map_err(|e| format!("Import source: {e}"))?;
        let source_root = source.parent().ok_or("Import source has no parent")?;
        let (model, inputs) = ModelInputs::prepare(source_root, &source)?;
        let target = self.root.join(destination);
        std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        let target = target.canonicalize().map_err(|e| e.to_string())?;
        if !target.starts_with(&self.root) {
            return Err("Import target leaves project".into());
        }
        // Validate every dependency before writing any files.
        let sources = model
            .dependencies
            .iter()
            .map(|p| owned_path(source_root, p).map(|s| (p.clone(), s)))
            .collect::<Result<Vec<_>, _>>()?;
        #[cfg(feature = "texture-bake")]
        material::bake_model(&owner.unwrap_or(self).root, &model)?;
        for (relative, from) in sources {
            let to = target.join(&relative);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            if let Some(parent) = to.parent() {
                let parent = parent.canonicalize().map_err(|e| e.to_string())?;
                if !parent.starts_with(&target) {
                    return Err("Import dependency target leaves project".into());
                }
            }
            if to.exists()
                && !to
                    .canonicalize()
                    .map_err(|e| e.to_string())?
                    .starts_with(&target)
            {
                return Err("Import dependency file leaves project".into());
            }
            inputs.copy_checked(&relative, &from, &to)?;
        }
        self.invalidate();
        Ok(format!(
            "{}/{}",
            destination.trim_end_matches('/'),
            source.file_name().unwrap().to_string_lossy()
        ))
    }
}
fn validate_relative(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.contains(':')
        || path.contains('\\')
        || Path::new(path).components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "Asset path must be a project-relative path: {path}"
        ));
    }
    Ok(())
}
pub fn decode_panorama(
    reader: impl std::io::Read,
) -> Result<module_engine_core::HdrPanorama, String> {
    use image::ImageDecoder;
    let decoder = image::codecs::hdr::HdrDecoder::new(reader).map_err(|error| error.to_string())?;
    let (width, height) = decoder.dimensions();
    let texels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || texels > 16_777_216 {
        return Err("Radiance panorama must contain 1 to 16,777,216 pixels".into());
    }
    let mut bytes = vec![0; texels as usize * 12];
    decoder
        .read_image(&mut bytes)
        .map_err(|error| error.to_string())?;
    let pixels: Vec<_> = bytes
        .as_chunks::<12>()
        .0
        .iter()
        .map(|pixel| {
            std::array::from_fn(|channel| {
                let index = 4 * channel;
                f32::from_ne_bytes(pixel[index..index + 4].try_into().unwrap())
            })
        })
        .collect();
    if pixels.iter().flatten().any(|x| !x.is_finite()) {
        return Err("Radiance panorama contains non-finite values".into());
    }
    Ok(module_engine_core::HdrPanorama {
        width,
        height,
        pixels,
    })
}

fn owned_path(root: &Path, path: &str) -> Result<PathBuf, String> {
    validate_relative(path)?;
    let file = root
        .join(path)
        .canonicalize()
        .map_err(|e| format!("Asset {path}: {e}"))?;
    if !file.starts_with(root) || !file.is_file() {
        return Err(format!("Asset {path} leaves project or is not a file"));
    }
    Ok(file)
}
/// Fingerprints are only retained during import. Runtime loads do not
/// re-read, hash, or retain a second copy of the encoded model.
#[derive(Default)]
struct ModelInputs(BTreeMap<String, [u8; 32]>);

impl ModelInputs {
    fn prepare(root: &Path, source: &Path) -> Result<(LoadedModel, Self), String> {
        let mut inputs = Self::default();
        let model = load_model_observed(root, source, |path, bytes| inputs.record(path, bytes))?;
        Ok((model, inputs))
    }

    fn record(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        if let Some(previous) = self.0.get(path) {
            if previous != &digest {
                return Err(format!("Model input changed during validation: {path}"));
            }
        } else {
            self.0.insert(path.into(), digest);
        }
        Ok(())
    }

    fn copy_checked(&self, path: &str, from: &Path, to: &Path) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        let expected = self
            .0
            .get(path)
            .ok_or_else(|| format!("Unvalidated model input: {path}"))?;
        let bytes = read_file(from, "Model input", FILE_BYTES)?;
        let actual: [u8; 32] = Sha256::digest(&bytes).into();
        if &actual != expected {
            return Err(format!("Model input changed after validation: {path}"));
        }
        if from != to {
            std::fs::write(to, &bytes).map_err(|e| format!("Import copy: {e}"))?;
        }
        Ok(())
    }
}

fn uri_bytes(
    root: &Path,
    parent: &Path,
    uri: &str,
    dependencies: &mut BTreeSet<String>,
    available: usize,
    observe: &mut impl FnMut(&str, &[u8]) -> Result<(), String>,
) -> Result<Vec<u8>, String> {
    if let Some(data) = uri.strip_prefix("data:") {
        let (header, data) = data.split_once(',').ok_or("Malformed asset data URI")?;
        if !header.ends_with(";base64") {
            return Err("Asset data URI must be base64".into());
        }
        // The URI is part of the already bounded JSON. Reject an oversized
        // buffer before reserving space for the decoded data.
        let padding = data
            .as_bytes()
            .iter()
            .rev()
            .take(2)
            .take_while(|&&byte| byte == b'=')
            .count();
        if (data.len().div_ceil(4) * 3).saturating_sub(padding) > available.min(FILE_BYTES) {
            return Err("Asset data URI exceeds the available byte budget".into());
        }
        return base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("Asset base64: {e}"));
    }
    // URI percent escapes are decoded before validation; encoded traversal cannot bypass ownership.
    let mut decoded = vec![];
    let bytes = uri.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3).ok_or("Malformed URI escape")?)
                .map_err(|e| e.to_string())?;
            decoded.push(u8::from_str_radix(hex, 16).map_err(|e| e.to_string())?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let uri = String::from_utf8(decoded).map_err(|e| e.to_string())?;
    if uri.is_empty() || uri.contains(':') || uri.contains('\\') || Path::new(&uri).is_absolute() {
        return Err("Asset URI must be a relative project file".into());
    }
    let file = parent
        .join(&uri)
        .canonicalize()
        .map_err(|e| format!("Asset dependency {uri}: {e}"))?;
    if !file.starts_with(root) || !file.is_file() {
        return Err(format!("Asset dependency leaves project: {uri}"));
    }
    let name = relative(root, &file)?;
    let bytes = read_file(&file, "glTF dependency", available)?;
    observe(&name, &bytes)?;
    dependencies.insert(name);
    Ok(bytes)
}
fn relative(root: &Path, file: &Path) -> Result<String, String> {
    Ok(file
        .strip_prefix(root)
        .map_err(|_| "Asset outside root")?
        .to_string_lossy()
        .replace('\\', "/"))
}
fn texture_reader(bytes: &[u8]) -> Result<image::ImageReader<std::io::Cursor<&[u8]>>, String> {
    if bytes.len() > FILE_BYTES {
        return Err("Encoded texture exceeds 128 MiB".into());
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    ) {
        return Err("Textures must be PNG or JPEG".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(FILE_BYTES as u64);
    reader.limits(limits);
    Ok(reader)
}
fn decode_texture(
    bytes: &[u8],
    payload: Option<&mut Payload>,
) -> Result<Arc<TextureImage>, String> {
    if let Some(budget) = payload {
        let (width, height) = texture_reader(bytes)?
            .into_dimensions()
            .map_err(|e| format!("Texture header: {e}"))?;
        budget.image(width, height)?;
    }
    let decoded = texture_reader(bytes)?
        .decode()
        .map_err(|e| format!("Texture decode: {e}"))?
        .into_rgba8();
    Ok(Arc::new(TextureImage {
        width: decoded.width(),
        height: decoded.height(),
        rgba8: decoded.into_raw(),
        blocks: None,
    }))
}
fn load_model(root: &Path, path: &Path) -> Result<LoadedModel, String> {
    load_model_observed(root, path, |_, _| Ok(()))
}

fn load_model_observed(
    root: &Path,
    path: &Path,
    mut observe: impl FnMut(&str, &[u8]) -> Result<(), String>,
) -> Result<LoadedModel, String> {
    if !matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(str::to_lowercase)
            .as_deref(),
        Some("gltf" | "glb")
    ) {
        return Err("Models must be glTF 2.0 .gltf or .glb".into());
    }
    let bytes = read_file(path, "Model file", FILE_BYTES)?;
    let name = relative(root, path)?;
    observe(&name, &bytes)?;
    let mut gltf =
        gltf::Gltf::from_slice(&bytes).map_err(|e| format!("glTF {}: {e}", path.display()))?;
    drop(bytes);
    if gltf.extensions_required().next().is_some() {
        return Err("Required glTF extensions are not supported by the importer".into());
    }
    let mut binary = gltf.blob.take();
    let scene = gltf
        .default_scene()
        .or_else(|| gltf.scenes().next())
        .ok_or("glTF has no scene")?;
    let mut payload = Payload::new();
    let plan = ScenePlan::build(scene, &mut payload)?;
    let mut dependencies = BTreeSet::from([name]);
    let parent = path.parent().unwrap();
    let buffers = gltf
        .buffers()
        .map(|b| {
            if b.length() > FILE_BYTES {
                return Err("glTF buffer exceeds 128 MiB".into());
            }
            let bytes = match b.source() {
                gltf::buffer::Source::Bin => binary
                    .take()
                    .ok_or("Missing or repeated GLB binary chunk")?,
                gltf::buffer::Source::Uri(uri) => uri_bytes(
                    root,
                    parent,
                    uri,
                    &mut dependencies,
                    payload.remaining(),
                    &mut observe,
                )?,
            };
            if bytes.len() < b.length() {
                return Err("glTF buffer shorter than declared byteLength".into());
            }
            payload.charge(bytes.len())?;
            Ok(bytes)
        })
        .collect::<Result<Vec<_>, String>>()?;
    // Validate binary ranges before utility iterators perform arithmetic/slicing.
    for view in gltf.views() {
        let end = view
            .offset()
            .checked_add(view.length())
            .ok_or("glTF bufferView offset overflow")?;
        if end > view.buffer().length() {
            return Err("glTF bufferView exceeds declared buffer".into());
        }
    }
    for accessor in gltf.accessors() {
        if accessor.sparse().is_some() {
            return Err("Sparse glTF accessors are not supported by the importer".into());
        }
        if !(1..=3_000_000).contains(&accessor.count()) {
            return Err("glTF accessor must have between one and three million elements".into());
        }
        let view = accessor.view().ok_or("glTF accessor has no bufferView")?;
        let stride = view.stride().unwrap_or(accessor.size());
        if stride < accessor.size() {
            return Err("glTF bufferView stride is smaller than its accessor element".into());
        }
        let bytes = (accessor.count() - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(accessor.size()))
            .and_then(|n| n.checked_add(accessor.offset()))
            .ok_or("glTF accessor range overflow")?;
        if bytes > view.length() {
            return Err("glTF accessor exceeds bufferView".into());
        }
    }
    let images = gltf
        .images()
        .map(|image| {
            let external;
            let bytes = match image.source() {
                gltf::image::Source::Uri { uri, .. } => {
                    external = uri_bytes(
                        root,
                        parent,
                        uri,
                        &mut dependencies,
                        FILE_BYTES,
                        &mut observe,
                    )?;
                    external.as_slice()
                }
                gltf::image::Source::View { view, .. } => buffers
                    .get(view.buffer().index())
                    .and_then(|b| b.get(view.offset()..view.offset().checked_add(view.length())?))
                    .ok_or("Image bufferView out of range")?,
            };
            decode_texture(bytes, Some(&mut payload))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let has_rig = gltf.skins().next().is_some() || gltf.animations().next().is_some();
    let mut import = SceneImport {
        buffers: &buffers,
        images: &images,
        primitives: Vec::new(),
        rig: has_rig.then(Rig::default),
        joint_budget: 32_768,
        influence_budget: 8_000_000,
    };
    for (slot, planned) in plan.nodes.into_iter().enumerate() {
        import.extract_node(slot, planned)?;
    }
    if import.primitives.is_empty() {
        return Err("glTF scene has no triangle geometry".into());
    }
    if let Some(rig) = &mut import.rig {
        rig.resolve(&gltf.document, &plan.indices, &buffers)?;
        rig.bake_rest(&mut import.primitives)?;
    }
    Ok(LoadedModel {
        primitives: import.primitives,
        dependencies,
        rig: import.rig,
    })
}
struct SceneImport<'a> {
    buffers: &'a [Vec<u8>],
    images: &'a [Arc<TextureImage>],
    primitives: Vec<ModelPrimitive>,
    rig: Option<Rig>,
    joint_budget: usize,
    influence_budget: usize,
}

fn read_material(
    source: gltf::Material<'_>,
    images: &[Arc<TextureImage>],
    has_uv0: bool,
) -> Result<Material, String> {
    let image = |texture: gltf::Texture<'_>, uv_set: u32| {
        if uv_set != 0 || !has_uv0 {
            return Err("Material textures require TEXCOORD_0".to_owned());
        }
        images
            .get(texture.source().index())
            .cloned()
            .ok_or_else(|| "Material image missing".to_owned())
    };
    let texture = |info: gltf::texture::Info<'_>| image(info.texture(), info.tex_coord());
    let factors = source.pbr_metallic_roughness();
    let base_color = factors.base_color_factor();
    let metallic = factors.metallic_factor();
    let roughness = factors.roughness_factor();
    let normal = source.normal_texture();
    let normal_scale = normal.as_ref().map_or(1., |info| info.scale());
    let occlusion = source.occlusion_texture();
    let occlusion_strength = occlusion.as_ref().map_or(1., |info| info.strength());
    let emissive = source.emissive_factor();
    let alpha_cutoff = source.alpha_cutoff().unwrap_or(0.5);
    if !base_color
        .into_iter()
        .chain(emissive)
        .chain([metallic, roughness, occlusion_strength])
        .all(|value| (0. ..=1.).contains(&value))
        || !normal_scale.is_finite()
        || !alpha_cutoff.is_finite()
        || alpha_cutoff < 0.
    {
        return Err("glTF material factors are out of range".into());
    }
    Ok(Material {
        base_color,
        base_color_texture: factors.base_color_texture().map(texture).transpose()?,
        pbr: Some(MetallicRoughness {
            metallic,
            roughness,
            metallic_roughness_texture: factors
                .metallic_roughness_texture()
                .map(texture)
                .transpose()?,
            normal_texture: normal
                .map(|info| image(info.texture(), info.tex_coord()))
                .transpose()?,
            normal_scale,
            occlusion_texture: occlusion
                .map(|info| image(info.texture(), info.tex_coord()))
                .transpose()?,
            occlusion_strength,
            emissive_texture: source.emissive_texture().map(texture).transpose()?,
            emissive,
            alpha_mode: match source.alpha_mode() {
                gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
                gltf::material::AlphaMode::Mask => AlphaMode::Mask,
                gltf::material::AlphaMode::Blend => AlphaMode::Blend,
            },
            alpha_cutoff,
            double_sided: source.double_sided(),
        }),
    })
}

impl SceneImport<'_> {
    fn extract_node(&mut self, slot: usize, planned: PlannedNode<'_>) -> Result<(), String> {
        let PlannedNode {
            node,
            parent,
            transform,
        } = planned;
        if let Some(rig) = &mut self.rig {
            let local = node.transform();
            let rest = row_major(local.clone().matrix());
            let trs = match local {
                gltf::scene::Transform::Decomposed {
                    translation,
                    rotation,
                    scale,
                } => Some(BoneTrs {
                    translation,
                    rotation,
                    scale,
                }),
                gltf::scene::Transform::Matrix { .. } => None,
            };
            rig.pose.nodes.push(PoseNode {
                parent,
                name: node.name().map(str::to_owned),
                rest,
                trs,
                joint: false,
            });
        }
        if let Some(mesh) = node.mesh() {
            let skin = if let (Some(rig), Some(skin)) = (&mut self.rig, node.skin()) {
                let index = skin.index();
                if let std::collections::btree_map::Entry::Vacant(entry) = rig.skins.entry(index) {
                    entry.insert(Skin::read(skin, self.buffers, &mut self.joint_budget)?);
                }
                Some(index)
            } else {
                None
            };
            for primitive in mesh.primitives() {
                self.extract_primitive(primitive, slot, transform, skin)?;
            }
        }
        Ok(())
    }

    fn extract_primitive(
        &mut self,
        primitive: gltf::Primitive<'_>,
        node: usize,
        transform: Matrix,
        skin: Option<usize>,
    ) -> Result<(), String> {
        let reader = primitive.reader(|b| self.buffers.get(b.index()).map(Vec::as_slice));
        let vertices = reader
            .read_positions()
            .ok_or("Primitive POSITION missing or invalid")?
            .collect::<Vec<_>>();
        if vertices.len() > 1_000_000 || !vertices.iter().flatten().all(|v| v.is_finite()) {
            return Err("Invalid or excessive model vertices".into());
        }
        let indices = reader
            .read_indices()
            .map(|v| v.into_u32().map(|i| i as usize).collect::<Vec<_>>())
            .unwrap_or_else(|| (0..vertices.len()).collect());
        if !indices.len().is_multiple_of(3) || indices.iter().any(|i| *i >= vertices.len()) {
            return Err("Primitive triangle index out of range".into());
        }
        let triangles = indices.as_chunks::<3>().0.to_vec();
        let texcoords = reader
            .read_tex_coords(0)
            .map(|v| v.into_f32().collect::<Vec<_>>())
            .unwrap_or_default();
        if (!texcoords.is_empty() && texcoords.len() != vertices.len())
            || !texcoords.iter().flatten().all(|v| v.is_finite())
        {
            return Err("Primitive UVs invalid".into());
        }
        let normals = reader
            .read_normals()
            .map(Iterator::collect::<Vec<_>>)
            .unwrap_or_default();
        let mut tangents = reader
            .read_tangents()
            .map(Iterator::collect::<Vec<_>>)
            .unwrap_or_default();
        if (!normals.is_empty() && normals.len() != vertices.len())
            || !normals.iter().flatten().all(|v| v.is_finite())
            || (!tangents.is_empty() && tangents.len() != vertices.len())
            || tangents.iter().any(|tangent| {
                !tangent.iter().all(|v| v.is_finite()) || !matches!(tangent[3], -1. | 1.)
            })
        {
            return Err("Primitive normal or tangent attributes invalid".into());
        }
        if normals.is_empty() {
            tangents.clear();
        }
        let mesh = Mesh {
            vertices,
            triangles,
            texcoords,
            normals,
            tangents,
            ..Mesh::default()
        };
        let material = read_material(
            primitive.material(),
            self.images,
            !mesh.texcoords.is_empty(),
        )?;
        if let Some(rig) = &mut self.rig {
            let skin = skin
                .map(|id| {
                    PrimitiveSkin::read(
                        id,
                        rig.skins[&id].joint_count(),
                        &primitive,
                        &mesh,
                        self.buffers,
                        &mut self.influence_budget,
                    )
                })
                .transpose()?;
            rig.primitives.push(PrimitiveNode {
                node,
                skin: skin.map(Arc::new),
            });
        }
        self.primitives.push(ModelPrimitive {
            mesh,
            material,
            transform,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_pose_preserves_per_owner_transforms_and_distinct_settings() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let model = "assets/models/Fox.glb";
        let mut content = ContentLibrary::new(root).unwrap();
        let mut registry = PoseRegistry::default();
        registry
            .register(&module_engine_animation_gltf::SOLVER, true)
            .unwrap();
        let input = SceneSnapshot {
            time: 0.91,
            items: (1..=5)
                .map(|id| {
                    let mut transform = identity_matrix();
                    transform[0][3] = id as f32;
                    RenderItem {
                        id,
                        mesh: Mesh::cube(),
                        model: transform,
                        color: [id as u8, 24, 90, 255],
                        material: Material::default(),
                    }
                })
                .collect(),
            lights: vec![],
            environment: None,
        };
        let faster = serde_json::json!({
            "solver": {"id": "animation.gltf", "version": 1},
            "settings": {"animation.gltf": {"speed": 2.}}
        });
        let binding = |id| Some((model, (id == 3).then_some(&faster)));
        let mut expected = Vec::new();
        for item in &input.items {
            let mut isolated = SceneSnapshot {
                items: vec![item.clone()],
                ..input.clone()
            };
            content
                .enrich_animated_items(&mut isolated, &registry, binding)
                .unwrap();
            expected.extend(isolated.items);
        }
        let mut actual = input;
        let animated = content
            .enrich_animated_items(&mut actual, &registry, binding)
            .unwrap();
        assert_eq!(animated, BTreeSet::from([1, 2, 3, 4, 5]));
        assert_eq!(
            serde_json::to_vec(&actual.items).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
        let mesh = |owner| {
            &actual
                .items
                .iter()
                .find(|item| item.id == owner)
                .unwrap()
                .mesh
        };
        assert_eq!(mesh(1), mesh(2));
        assert_ne!(mesh(1), mesh(3));
        assert_eq!(mesh(1), mesh(5));
    }

    #[test]
    fn radiance_decoder_preserves_scene_linear_highlights_and_rejects_truncation() {
        let mut bytes = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n".to_vec();
        bytes.extend([128, 64, 32, 130, 0, 128, 0, 127]);
        let panorama = decode_panorama(bytes.as_slice()).unwrap();
        assert_eq!([panorama.width, panorama.height], [2, 1]);
        assert_eq!(panorama.pixels, [[2., 1., 0.5], [0., 0.25, 0.]]);
        assert!(decode_panorama(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn gltf_material_preserves_all_roles_factors_and_alpha() {
        let gltf = gltf::Gltf::from_slice(
            br#"{
                "asset":{"version":"2.0"},
                "images":[{"uri":"albedo.png"},{"uri":"orm.png"},
                          {"uri":"normal.png"},{"uri":"emissive.png"}],
                "textures":[{"source":0},{"source":1},{"source":2},{"source":3}],
                "materials":[{
                    "pbrMetallicRoughness":{
                        "baseColorFactor":[0.25,0.5,0.75,0.5],
                        "baseColorTexture":{"index":0},
                        "metallicFactor":0.5,"roughnessFactor":0.25,
                        "metallicRoughnessTexture":{"index":1}
                    },
                    "normalTexture":{"index":2,"scale":0.5},
                    "occlusionTexture":{"index":1,"strength":0.25},
                    "emissiveFactor":[0.5,0,1],"emissiveTexture":{"index":3},
                    "alphaMode":"MASK","alphaCutoff":0.75,"doubleSided":true
                },{"alphaMode":"BLEND"},{"normalTexture":{"index":2,"texCoord":1}}]
            }"#,
        )
        .unwrap();
        let images = (0..4)
            .map(|red| {
                Arc::new(TextureImage {
                    width: 1,
                    height: 1,
                    rgba8: vec![red, 0, 0, 255],
                    blocks: None,
                })
            })
            .collect::<Vec<_>>();

        let mut sources = gltf.materials();
        let mask_source = sources.next().unwrap();
        assert!(read_material(mask_source.clone(), &images, false).is_err());
        let material = read_material(mask_source, &images, true).unwrap();
        let surface = material.pbr.unwrap();
        assert_eq!(material.base_color, [0.25, 0.5, 0.75, 0.5]);
        assert!(Arc::ptr_eq(
            &images[0],
            &material.base_color_texture.unwrap()
        ));
        assert!(Arc::ptr_eq(
            &images[1],
            &surface.metallic_roughness_texture.unwrap()
        ));
        assert!(Arc::ptr_eq(&images[1], &surface.occlusion_texture.unwrap()));
        assert!(Arc::ptr_eq(&images[2], &surface.normal_texture.unwrap()));
        assert!(Arc::ptr_eq(&images[3], &surface.emissive_texture.unwrap()));
        assert_eq!(surface.emissive, [0.5, 0., 1.]);
        assert_eq!(surface.metallic, 0.5);
        assert_eq!(surface.roughness, 0.25);
        assert_eq!(surface.normal_scale, 0.5);
        assert_eq!(surface.occlusion_strength, 0.25);
        assert_eq!(surface.alpha_mode, AlphaMode::Mask);
        assert_eq!(surface.alpha_cutoff, 0.75);
        assert!(surface.double_sided);

        let blend = read_material(sources.next().unwrap(), &[], false).unwrap();
        assert_eq!(
            blend.pbr.unwrap(),
            MetallicRoughness {
                alpha_mode: AlphaMode::Blend,
                ..Default::default()
            }
        );
        assert!(read_material(sources.next().unwrap(), &images, true).is_err());
    }

    #[test]
    fn stable_ids_load_models_and_mapping_changes_invalidate_old_dependency_paths() {
        let root = std::env::temp_dir().join(format!(
            "content-stable-id-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(
            root.join("assets/old.glb"),
            include_bytes!("../../../assets/models/demo_crystal.glb"),
        )
        .unwrap();
        let mut library = ContentLibrary::new(&root).unwrap();
        library.set_asset_paths(BTreeMap::from([(
            "model-id".into(),
            "assets/old.glb".into(),
        )]));
        let old = library.load_model("asset://model-id").unwrap();
        assert!(Arc::ptr_eq(
            &old,
            &library.load_model("assets/old.glb").unwrap()
        ));
        std::fs::rename(root.join("assets/old.glb"), root.join("assets/new.glb")).unwrap();
        library.set_asset_paths(BTreeMap::from([(
            "model-id".into(),
            "assets/new.glb".into(),
        )]));
        let new = library.load_model("asset://model-id").unwrap();
        assert!(!Arc::ptr_eq(&old, &new));
        assert_eq!(new.dependencies, BTreeSet::from(["assets/new.glb".into()]));
        assert!(library.load_model("asset://missing").is_err());
        std::fs::remove_file(root.join("assets/new.glb")).unwrap();
        std::fs::remove_dir(root.join("assets")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn ownership_rejects_absolute_and_encoded_escape() {
        let root = std::env::temp_dir().join(format!("module-content-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(owned_path(&root, "../other.glb").is_err());
        assert!(owned_path(&root, "C:/other.glb").is_err());
        assert!(
            uri_bytes(
                &root,
                &root,
                "%2e%2e/other.bin",
                &mut BTreeSet::new(),
                FILE_BYTES,
                &mut |_, _| Ok(()),
            )
            .is_err()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn bundled_model_has_real_geometry_uv_texture_and_dependencies() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut library = ContentLibrary::new(root).unwrap();
        let model = library
            .load_model("assets/models/demo_crystal.glb")
            .unwrap();
        assert!(model.primitives[0].mesh.vertices.len() > 3);
        assert!(!model.primitives[0].mesh.texcoords.is_empty());
        assert!(model.primitives[0].material.base_color_texture.is_some());
        assert_eq!(model.dependencies.len(), 1);
        let mut snapshot = module_engine_core::ObjectsWorld::demo();
        use module_engine_core::WorldProvider;
        let mut scene = snapshot.snapshot();
        library
            .enrich_snapshot(
                &mut scene,
                &BTreeMap::from([(1, "assets/models/demo_crystal.glb".into())]),
            )
            .unwrap();
        assert_ne!(scene.items[0].mesh, Mesh::cube());
        snapshot.step(0., 0.);
    }

    #[test]
    fn gltf_skin_uses_joint_ancestry_bind_matrices_and_normalized_weights() {
        use serde_json::json;

        fn f32_bytes(values: &[f32]) -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        }
        let mut binary = Vec::new();
        let mut views = Vec::new();
        let mut push = |bytes: &[u8]| {
            views.push(json!({"buffer": 0, "byteOffset": binary.len(), "byteLength": bytes.len()}));
            binary.extend(bytes);
        };
        push(&f32_bytes(&[0., 0., 0., 1., 0., 0., 0., 0., 1.]));
        push(&[0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 0]);
        push(&[255, 0, 0, 0, 128, 127, 0, 0, 255, 0, 0, 0]);
        let inverse_binds = [
            [
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., -5., 0., 0., 1.,
            ],
            [
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., -5., -2., 0., 1.,
            ],
        ];
        push(&f32_bytes(inverse_binds.as_flattened()));
        push(&f32_bytes(&[0., 2.]));
        push(&f32_bytes(&[0., 2., 0., 0., 6., 0.]));
        let mut document = json!({
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0, 3]}],
            "nodes": [
                {"children": [1], "translation": [2, 0, 0]},
                {"children": [2], "translation": [3, 0, 0]},
                {"translation": [0, 2, 0]},
                {"mesh": 0, "skin": 0, "translation": [100, 0, 0]}
            ],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "JOINTS_0": 1, "WEIGHTS_0": 2}}]}],
            "skins": [{"skeleton": 1, "joints": [1, 2], "inverseBindMatrices": 3}],
            "animations": [{
                "name": "lift",
                "channels": [{"sampler": 0, "target": {"node": 2, "path": "translation"}}],
                "samplers": [{"input": 4, "output": 5}]
            }],
            "buffers": [{
                "byteLength": binary.len(),
                "uri": format!("data:application/octet-stream;base64,{}", base64::engine::general_purpose::STANDARD.encode(binary))
            }],
            "bufferViews": views,
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 0, 1]},
                {"bufferView": 1, "componentType": 5121, "count": 3, "type": "VEC4"},
                {"bufferView": 2, "componentType": 5121, "count": 3, "type": "VEC4", "normalized": true},
                {"bufferView": 3, "componentType": 5126, "count": 2, "type": "MAT4"},
                {"bufferView": 4, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0], "max": [2]},
                {"bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC3"}
            ]
        });
        let root = std::env::temp_dir().join(format!("module-content-rig-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let asset = root.join("rig.gltf");
        std::fs::write(&asset, serde_json::to_vec(&document).unwrap()).unwrap();
        let mut library = ContentLibrary::new(&root).unwrap();
        let model = library.load_model("rig.gltf").unwrap();
        let rest = vec![[0., 0., 0.], [1., 0., 0.], [0., 0., 1.]];
        assert_eq!(model.primitives[0].transform, identity_matrix());
        assert_eq!(model.primitives[0].mesh.vertices, rest);
        assert_eq!(model.animation_clips()[0].name.as_deref(), Some("lift"));
        assert_eq!(model.animation_clips()[0].duration, 2.);
        let midpoint = model.sample_clip(0, 1.).unwrap();
        let vertices = &midpoint[0].mesh.vertices;
        assert_eq!(vertices[0], [0., 0., 0.]);
        assert_eq!(vertices[2], [0., 2., 1.]);
        assert!((vertices[1][1] - 2. * 127. / 255.).abs() < 0.000_01);
        assert_eq!(
            model.sample_clip(0, 3.).unwrap()[0].mesh.vertices,
            *vertices
        );
        assert_eq!(model.primitives[0].mesh.vertices, rest);

        // Shape mismatch must be rejected before gltf's typed binary iterator
        // or import can consume it, even if its raw buffer range is in bounds.
        document["accessors"][2]["type"] = json!("VEC3");
        std::fs::write(&asset, serde_json::to_vec(&document).unwrap()).unwrap();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let mut target = ContentLibrary::new(&project).unwrap();
        let error = target.import_model(&asset, "assets").unwrap_err();
        assert!(error.contains("WEIGHTS_0"), "{error}");
        assert!(!project.join("assets").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn external_model_import_copies_dependency_closure_and_standalone_png_jpeg_are_real_images() {
        let temp =
            std::env::temp_dir().join(format!("module-content-external-{}", std::process::id()));
        let source = temp.join("source");
        let project = temp.join("project");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let glb = include_bytes!("../../../assets/models/demo_crystal.glb");
        let jsonlen = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let mut json: serde_json::Value = serde_json::from_slice(&glb[20..20 + jsonlen]).unwrap();
        let binary = &glb[20 + jsonlen + 8..];
        let imageview = json["images"][0]["bufferView"].as_u64().unwrap() as usize;
        let view = &json["bufferViews"][imageview];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let length = view["byteLength"].as_u64().unwrap() as usize;
        std::fs::write(source.join("checker.png"), &binary[offset..offset + length]).unwrap();
        std::fs::write(source.join("model.bin"), binary).unwrap();
        json["buffers"][0]["uri"] = serde_json::json!("model.bin");
        json["images"][0] = serde_json::json!({"uri":"checker.png"});
        json["nodes"][0]["translation"] = serde_json::json!([3., 0., 0.]);
        std::fs::write(
            source.join("model.gltf"),
            serde_json::to_vec(&json).unwrap(),
        )
        .unwrap();
        let mut library = ContentLibrary::new(&project).unwrap();
        let imported = library
            .import_model(&source.join("model.gltf"), "assets/imported/crystal")
            .unwrap();
        let model = library.load_model(&imported).unwrap();
        assert_eq!(model.dependencies.len(), 3);
        assert_eq!(model.primitives[0].transform[0][3], 3.);
        for file in &model.dependencies {
            assert!(project.join(file).is_file());
        }

        // An external exporter may replace an input after validation. A
        // same-length replacement must be caught before touching a target.
        let canonical = source.canonicalize().unwrap();
        let (_, mut inputs) =
            ModelInputs::prepare(&canonical, &canonical.join("model.gltf")).unwrap();
        assert_eq!(inputs.0.len(), 3);
        let unchanged = project.join("keep.bin");
        std::fs::write(&unchanged, b"old").unwrap();
        for name in ["model.bin", "checker.png", "model.gltf"] {
            let from = canonical.join(name);
            let mut replacement = std::fs::read(&from).unwrap();
            replacement[0] ^= 1;
            std::fs::write(&from, &replacement).unwrap();
            let error = inputs.copy_checked(name, &from, &unchanged).unwrap_err();
            assert!(error.contains("changed after validation"), "{error}");
            assert!(inputs.record(name, &replacement).is_err());
            assert_eq!(std::fs::read(&unchanged).unwrap(), b"old");
            replacement[0] ^= 1;
            std::fs::write(&from, replacement).unwrap();
        }
        let grown = canonical.join("grown.bin");
        std::fs::File::create(&grown)
            .unwrap()
            .set_len(FILE_BYTES as u64 + 1)
            .unwrap();
        let error = inputs
            .copy_checked("model.bin", &grown, &unchanged)
            .unwrap_err();
        assert!(error.contains("128 MiB"), "{error}");
        assert_eq!(std::fs::read(&unchanged).unwrap(), b"old");
        let png = library
            .load_texture("assets/imported/crystal/checker.png")
            .unwrap();
        assert_eq!(png.width, 8);
        assert_eq!(png.height, 8);
        assert!(Arc::ptr_eq(
            &png,
            &library
                .load_texture("assets/imported/crystal/checker.png")
                .unwrap()
        ));
        let jpeg = source.join("own.jpg");
        image::RgbImage::from_pixel(2, 3, image::Rgb([180, 40, 70]))
            .save_with_format(&jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        library
            .import_texture(&jpeg, "assets/textures/own.jpg")
            .unwrap();
        let decoded = library.load_texture("assets/textures/own.jpg").unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 3));
        assert!(decoded.rgba8[0] > 150);
        json["buffers"][0]["uri"] = serde_json::json!("../../outside.bin");
        std::fs::write(
            source.join("escape.gltf"),
            serde_json::to_vec(&json).unwrap(),
        )
        .unwrap();
        assert!(
            library
                .import_model(&source.join("escape.gltf"), "assets/imported/bad")
                .is_err()
        );
        assert!(!project.join("assets/imported/bad").exists());
        std::fs::remove_dir_all(temp).unwrap();
    }
}

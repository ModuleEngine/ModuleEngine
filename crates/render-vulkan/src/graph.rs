use crate::VulkanError;
use crate::shader_library::{FORWARD_VERTEX, FULLSCREEN_VERTEX, Shader, Source};
use module_engine_core::{Graph, ModuleDescriptor, Node, PortDescriptor, make_edge, make_node};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderPath {
    Forward,
    Deferred,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResourceSpec {
    pub name: String,
    pub format: String,
    pub semantic: String,
    #[serde(default = "viewport")]
    pub extent: String,
    #[serde(default = "one")]
    pub samples: u32,
    pub access: String,
}
fn viewport() -> String {
    "viewport".into()
}
fn one() -> u32 {
    1
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassManifest {
    pub stage: String,
    #[serde(default = "main_entry")]
    pub entry: String,
    #[serde(default)]
    pub vertex_entry: Option<String>,
    #[serde(default = "fullscreen")]
    pub raster_mode: String,
    /// Scene raster pass accepts the native UV/base-color image atlas ABI.
    #[serde(default)]
    pub scene_materials: bool,
    /// Also compile the fragment's indexed material interface when supported.
    #[serde(default, skip_serializing_if = "is_false")]
    pub bindless_materials: bool,
    #[serde(default = "groups")]
    pub workgroup: [u32; 3],
    #[serde(default)]
    pub inputs: Vec<ResourceSpec>,
    pub outputs: Vec<ResourceSpec>,
    #[serde(default)]
    pub parameters: Vec<String>,
}
fn main_entry() -> String {
    "main".into()
}
fn is_false(value: &bool) -> bool {
    !*value
}
fn fullscreen() -> String {
    "fullscreen".into()
}
fn groups() -> [u32; 3] {
    [8, 8, 1]
}

/// Renderer-owned shader and resource conventions declared by stock passes.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PassRole {
    ForwardLighting,
    GeometryBuffer,
    DeferredLighting,
    DepthNormals,
    AmbientOcclusion,
    ToneMapping,
    Bloom,
    AutoExposure,
    TemporalResolve,
    SpatialAntialiasing,
    DisplayEncoding,
    Transparency,
    EnvironmentBackground,
}

impl PassRole {
    fn authored_lighting(self) -> bool {
        matches!(self, Self::ForwardLighting | Self::DeferredLighting)
    }
}

#[derive(
    Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LightingModel {
    #[default]
    Ggx,
    Lambert,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShadowPolicy {
    #[default]
    Standard,
    ShortRange,
}

/// Private GPU resources and lifecycle understood by the stock renderer.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum PassState {
    Exposure {
        history: u32,
    },
    TemporalResolve {
        history_read: u32,
        history_write: u32,
        motion_records: u32,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StateResource {
    SampledImage,
    StorageImage,
    StorageBuffer,
}

impl PassState {
    pub fn bindings(self) -> impl Iterator<Item = (u32, StateResource)> {
        use StateResource::*;
        match self {
            Self::Exposure { history } => [Some((history, StorageBuffer)), None, None],
            Self::TemporalResolve {
                history_read,
                history_write,
                motion_records,
            } => [
                Some((history_read, SampledImage)),
                Some((history_write, StorageImage)),
                Some((motion_records, StorageBuffer)),
            ],
        }
        .into_iter()
        .flatten()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Pass {
    pub id: String,
    pub module: String,
    stock: Option<&'static StockPass>,
    pub manifest: PassManifest,
    pub inputs: Vec<(ResourceSpec, String)>,
    pub source: String,
    pub dependency_hash: u64,
    pub params: serde_json::Value,
    pub lighting_model: LightingModel,
    pub clustered_lights: bool,
    pub shadow_atlas: bool,
    pub environment: bool,
    pub reactive_alpha: bool,
}
impl Pass {
    pub(crate) fn role(&self) -> Option<PassRole> {
        self.stock.map(|stock| stock.role)
    }
    pub fn has_role(&self, role: PassRole) -> bool {
        self.role() == Some(role)
    }
    pub fn state(&self) -> Option<PassState> {
        self.stock.and_then(|stock| stock.state)
    }
    pub fn uses_temporal_history(&self) -> bool {
        matches!(self.state(), Some(PassState::TemporalResolve { .. }))
    }
    pub fn is_custom(&self) -> bool {
        self.stock.is_none()
    }
    pub fn scalar(&self, name: &str) -> Option<BuiltinScalar> {
        self.stock?.scalars.get(name).copied()
    }
    pub fn resource(&self, name: &str) -> String {
        format!("{}.{}", self.id, name)
    }
    pub fn geometry(&self) -> bool {
        self.manifest.stage == "raster" && self.manifest.raster_mode == "scene"
    }
    pub fn vertex_shader(&self) -> Shader<'_> {
        match self.manifest.vertex_entry.as_deref() {
            Some(entry) => Shader::vertex("Custom", &self.source, entry),
            None if self.geometry() => FORWARD_VERTEX,
            None => FULLSCREEN_VERTEX,
        }
    }
    pub fn hardware_depth(&self) -> bool {
        self.geometry() && !self.transparency()
    }
    pub fn transparency(&self) -> bool {
        self.has_role(PassRole::Transparency)
    }
    pub fn sky(&self) -> bool {
        self.has_role(PassRole::EnvironmentBackground)
    }
    pub fn resident_geometry(&self) -> bool {
        matches!(
            self.role(),
            Some(PassRole::ForwardLighting | PassRole::GeometryBuffer | PassRole::DepthNormals)
        )
    }

    pub fn has_bindless_variant(&self) -> bool {
        self.manifest.bindless_materials
    }

    pub fn surface_materials(&self) -> bool {
        self.has_role(PassRole::ForwardLighting)
            || self.transparency()
            || self.has_role(PassRole::GeometryBuffer)
                && self
                    .manifest
                    .outputs
                    .iter()
                    .any(|output| output.name == SURFACE_PAYLOAD)
    }

    pub fn light_receiver(&self) -> bool {
        self.has_role(PassRole::ForwardLighting)
            || self.transparency()
            || self.reads_surface_materials()
    }

    pub fn reads_surface_materials(&self) -> bool {
        self.has_role(PassRole::DeferredLighting)
            && self
                .manifest
                .inputs
                .iter()
                .any(|input| input.name == SURFACE_PAYLOAD)
    }
}
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    pub passes: Vec<Pass>,
    pub output: String,
    pub shadow_policy: ShadowPolicy,
}
const SURFACE_PAYLOAD: &str = "__surface";

fn linked_deferred_geometry(passes: &[Pass], consumer: &Pass) -> Option<usize> {
    let geometry = consumer.inputs[0].1.strip_suffix(".albedo")?;
    passes.iter().position(|source| {
        source.id == geometry
            && source.has_role(PassRole::GeometryBuffer)
            && consumer.inputs[1].1 == source.resource("normals")
            && consumer.inputs[2].1 == source.resource("depth")
    })
}

impl Plan {
    pub fn enable_clustered_lights(&mut self, shadow_atlas: bool) -> bool {
        let mut any = false;
        for pass in &mut self.passes {
            pass.clustered_lights = pass.light_receiver();
            pass.shadow_atlas = pass.clustered_lights && shadow_atlas;
            any |= pass.clustered_lights;
        }
        any
    }

    /// Extend the stock G-buffer when its three visible outputs feed the same Deferred pass.
    pub fn with_surface_payload(&self) -> Option<Self> {
        let mut links = Vec::new();
        for (consumer, pass) in self
            .passes
            .iter()
            .enumerate()
            .filter(|(_, pass)| pass.has_role(PassRole::DeferredLighting))
        {
            if let Some(producer) = linked_deferred_geometry(&self.passes[..consumer], pass) {
                links.push((producer, consumer));
            }
        }
        if links.is_empty() {
            return None;
        }
        let mut plan = self.clone();
        for (producer, consumer) in links {
            let from = &mut plan.passes[producer];
            if !from.surface_materials() {
                from.manifest.outputs.push(resource(
                    SURFACE_PAYLOAD,
                    "rgba32float",
                    "pbr_surface",
                    "color_write",
                ));
            }
            let source = from.resource(SURFACE_PAYLOAD);
            let read = resource(
                SURFACE_PAYLOAD,
                "rgba32float",
                "pbr_surface",
                "sampled_read",
            );
            let to = &mut plan.passes[consumer];
            to.manifest.inputs.push(read.clone());
            to.inputs.push((read, source));
        }
        Some(plan)
    }

    /// Insert a color-only pass for glTF blend primitives after the opaque
    /// lighting of each stock chain. Consumers still use the same HDR semantic.
    pub fn with_transparency(&self, root: &std::path::Path) -> Result<Self, VulkanError> {
        let stock = stock_pass("gpu.internal_blend").unwrap();
        let source = stock.source;
        let dependency_hash = crate::compiler::dependency_fingerprint_at(root, source)?;
        let mut plan = Self {
            output: self.output.clone(),
            passes: Vec::new(),
            shadow_policy: self.shadow_policy,
        };
        let mut routed = BTreeMap::new();
        let mut used_ids: BTreeSet<_> = self.passes.iter().map(|pass| pass.id.clone()).collect();
        for mut pass in self.passes.iter().cloned() {
            let depth = if pass.has_role(PassRole::ForwardLighting) {
                Some(pass.resource("depth"))
            } else if pass.reads_surface_materials() {
                Some(pass.inputs[2].1.clone())
            } else {
                None
            };
            let linked_scene = if pass.has_role(PassRole::ForwardLighting) {
                Some(pass.inputs[0].1.clone())
            } else if pass.reads_surface_materials() {
                self.passes
                    .iter()
                    .find(|geometry| geometry.resource("depth") == pass.inputs[2].1)
                    .map(|geometry| geometry.inputs[0].1.clone())
            } else {
                None
            };
            for (_, name) in &mut pass.inputs {
                if let Some(blended) = routed.get(name) {
                    name.clone_from(blended);
                }
            }
            let color = pass.resource("color");
            let pass_id = pass.id.clone();
            let lighting_model = pass.lighting_model;
            plan.passes.push(pass);
            if let (Some(scene), Some(depth)) = (linked_scene, depth) {
                let mut id = format!("{pass_id}.blend");
                while !used_ids.insert(id.clone()) {
                    id.push('_');
                }
                let manifest = stock.manifest.clone();
                let inputs = manifest
                    .inputs
                    .iter()
                    .cloned()
                    .zip([scene, color.clone(), depth])
                    .collect();
                routed.insert(color, format!("{id}.color"));
                plan.passes.push(Pass {
                    id,
                    module: "gpu.internal_blend".into(),
                    stock: Some(stock),
                    manifest,
                    inputs,
                    source: source.into(),
                    dependency_hash,
                    params: serde_json::Value::Null,
                    lighting_model,
                    clustered_lights: false,
                    shadow_atlas: false,
                    environment: false,
                    reactive_alpha: false,
                });
            }
        }
        if plan.passes.len() > 64 {
            return Err(VulkanError::PassLimit);
        }
        Ok(plan)
    }

    /// Fill background pixels before stock transparency or a linear-color consumer.
    pub fn with_environment(&self, root: &std::path::Path) -> Result<Self, VulkanError> {
        let mut plan = Self {
            output: self.output.clone(),
            passes: Vec::new(),
            shadow_policy: self.shadow_policy,
        };
        let mut used: BTreeSet<_> = self.passes.iter().map(|pass| pass.id.clone()).collect();
        let mut routed = BTreeMap::new();
        for mut pass in self.passes.iter().cloned() {
            let depth = if pass.has_role(PassRole::ForwardLighting) {
                Some(pass.resource("depth"))
            } else if pass.reads_surface_materials() {
                Some(pass.inputs[2].1.clone())
            } else {
                None
            };
            pass.environment = pass.light_receiver();
            for (_, name) in &mut pass.inputs {
                if let Some(sky) = routed.get(name) {
                    name.clone_from(sky);
                }
            }
            let color = pass.resource("color");
            let pass_id = pass.id.clone();
            plan.passes.push(pass);
            if let Some(depth) = depth {
                let mut id = format!("{pass_id}.sky");
                while !used.insert(id.clone()) {
                    id.push('_');
                }
                routed.insert(color.clone(), format!("{id}.color"));
                plan.passes
                    .push(environment_sky_pass(root, id, color, depth)?);
            }
        }
        if let Some(sky) = routed.get(&plan.output) {
            plan.output.clone_from(sky);
        }
        if plan.passes.len() > 64 {
            return Err(VulkanError::PassLimit);
        }
        Ok(plan)
    }
}

pub(crate) fn environment_sky_pass(
    root: &std::path::Path,
    id: String,
    color: String,
    depth: String,
) -> Result<Pass, VulkanError> {
    let stock = stock_pass("gpu.internal_sky").unwrap();
    let source = stock.source;
    let dependency_hash = crate::compiler::dependency_fingerprint_at(root, source)?;
    let manifest = stock.manifest.clone();
    let inputs = manifest
        .inputs
        .iter()
        .cloned()
        .zip([color, depth])
        .collect();
    Ok(Pass {
        id,
        module: "gpu.internal_sky".into(),
        stock: Some(stock),
        manifest,
        inputs,
        source: source.into(),
        dependency_hash,
        params: serde_json::Value::Null,
        lighting_model: LightingModel::default(),
        clustered_lights: false,
        shadow_atlas: false,
        environment: true,
        reactive_alpha: false,
    })
}
fn resource(name: &str, format: &str, semantic: &str, access: &str) -> ResourceSpec {
    ResourceSpec {
        name: name.into(),
        format: format.into(),
        semantic: semantic.into(),
        extent: viewport(),
        samples: 1,
        access: access.into(),
    }
}
fn manifest(
    stage: &str,
    inputs: Vec<ResourceSpec>,
    outputs: Vec<ResourceSpec>,
    parameters: &[&str],
) -> PassManifest {
    PassManifest {
        stage: stage.into(),
        entry: "main".into(),
        vertex_entry: None,
        raster_mode: if stage == "raster" {
            "scene"
        } else {
            "fullscreen"
        }
        .into(),
        scene_materials: false,
        bindless_materials: false,
        workgroup: groups(),
        inputs,
        outputs,
        parameters: parameters.iter().map(|s| (*s).into()).collect(),
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StockPass {
    role: PassRole,
    state: Option<PassState>,
    #[serde(skip)]
    source: &'static str,
    descriptor: Option<StockDescriptor>,
    #[serde(default)]
    editable: bool,
    manifest: PassManifest,
    #[serde(default)]
    scalars: BTreeMap<String, BuiltinScalar>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StockDescriptor {
    label: String,
    description: String,
}

// Built into Editor and Player just like the stock HLSL. A project's
// versioned post-effect packages are resolved separately as gpu.custom.
macro_rules! stock_passes {
    ($($name:ident => $shader:ident),+ $(,)?) => {
        fn stock_pass(module: &str) -> Option<&'static StockPass> {
            // Exercise alternate module IDs through the ordinary plan builder
            // and renderer without publishing extra stock modules.
            #[cfg(test)]
            let module = module.strip_prefix("fixture-role/").unwrap_or(module);
            match module {
                $(concat!("gpu.", stringify!($name)) => {
                    static PASS: LazyLock<StockPass> = LazyLock::new(|| {
                        let json = include_str!(concat!(
                            "../../../assets/gpu/passes/", stringify!($name), ".json"
                        ));
                        let mut pass: StockPass = serde_json::from_str(json).unwrap_or_else(|error| {
                            panic!("Invalid stock Vulkan manifest {}.json: {error}", stringify!($name))
                        });
                        pass.source = Source::$shader.text();
                        pass
                    });
                    Some(&PASS)
                })+
                _ => None,
            }
        }

        const STOCK_PASSES: &[&str] = &[$(concat!("gpu.", stringify!($name))),+];
    };
}

stock_passes!(
    forward => Forward,
    gbuffer => GBuffer,
    deferred => Deferred,
    depth_normal => DepthNormal,
    ssao => Ssao,
    tonemap => Tonemap,
    camera_tonemap => CameraTonemap,
    bloom => Bloom,
    auto_exposure => AutoExposure,
    taa => Taa,
    fxaa => Fxaa,
    color_encode => ColorEncode,
    internal_blend => Forward,
    internal_sky => EnvironmentSky,
);

pub fn builtin_pass_role(module: &str) -> Option<PassRole> {
    let stock = stock_pass(module)?;
    stock.descriptor.as_ref()?;
    Some(stock.role)
}

pub fn builtin_manifest(module: &str) -> Option<PassManifest> {
    let stock = stock_pass(module)?;
    stock.descriptor.as_ref()?;
    Some(stock.manifest.clone())
}

/// Stock lighting passes with an author-selectable direct-light model and atlas policy.
pub fn has_lighting_controls(module: &str) -> bool {
    stock_pass(module).is_some_and(|stock| stock.role.authored_lighting())
}
#[cfg(test)]
pub(crate) const CAMERA_TONEMAP: &str = "gpu.camera_tonemap";
#[cfg(test)]
pub(crate) const BLOOM: &str = "gpu.bloom";
#[cfg(test)]
pub(crate) const AUTO_EXPOSURE: &str = "gpu.auto_exposure";
pub(crate) const TEMPORAL_AA: &str = "gpu.taa";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BuiltinScalar {
    pub default: f64,
    pub min: f64,
    pub max: f64,
    #[serde(default)]
    pub integer: bool,
}

impl BuiltinScalar {
    pub(crate) fn accepts(self, value: f64) -> bool {
        (self.min..=self.max).contains(&value) && (!self.integer || value.fract() == 0.)
    }
}

pub fn builtin_scalar(module: &str, name: &str) -> Option<BuiltinScalar> {
    stock_pass(module)?.scalars.get(name).copied()
}

pub fn port_type(spec: &ResourceSpec) -> &'static str {
    match spec.semantic.as_str() {
        "scene3d" => "Scene3D",
        "world_normals" => "GpuNormals",
        "camera_linear_depth" => "GpuDepth",
        "srgb_display" => "Frame3D",
        _ => "GpuColor",
    }
}

fn node_manifest(node: &module_engine_core::Node) -> Option<PassManifest> {
    let manifest = if node.module == "gpu.custom" {
        serde_json::from_value(node.params.get("manifest")?.clone()).ok()?
    } else {
        builtin_manifest(&node.module)?
    };
    validate_manifest(&manifest).ok()?;
    Some(manifest)
}

/// Stable executable pass/output identities, without compiling shaders. Invalid
/// pass manifests retain their pass ID but do not claim valid output resources.
pub fn render_graph_targets(graph: &Graph) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut passes = BTreeSet::new();
    let mut resources = BTreeSet::new();
    for node in &graph.nodes {
        if matches!(node.module.as_str(), "interface.input" | "interface.output") {
            continue;
        }
        passes.insert(node.id.clone());
        if let Some(manifest) = node_manifest(node) {
            resources.extend(
                manifest
                    .outputs
                    .into_iter()
                    .map(|output| format!("{}.{}", node.id, output.name)),
            );
        }
    }
    (passes, resources)
}

/// Delete a pass and incident links. Preserve its consumers only when its sole
/// output has one unambiguous, type-identical input with one incoming link.
/// Returns None when absent, otherwise the number of replacement connections.
pub fn remove_pass_with_bypass(graph: &mut Graph, id: &str) -> Option<usize> {
    let node = graph.nodes.iter().find(|node| node.id == id)?;
    let bypass = (|| {
        if graph.nodes.iter().filter(|node| node.id == id).count() != 1 {
            return None;
        }
        let manifest = node_manifest(node)?;
        let [output] = manifest.outputs.as_slice() else {
            return None;
        };
        let mut matching = manifest.inputs.iter().filter(|input| {
            input.format == output.format
                && input.semantic == output.semantic
                && input.extent == output.extent
                && input.samples == output.samples
        });
        let input = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        let mut incoming = graph
            .edges
            .iter()
            .filter(|edge| edge.to_node == id && edge.to_port == input.name);
        let source = incoming.next()?;
        if incoming.next().is_some()
            || source.from_node == id
            || !graph.nodes.iter().any(|node| node.id == source.from_node)
        {
            return None;
        }
        let outgoing = graph
            .edges
            .iter()
            .filter(|edge| edge.from_node == id)
            .collect::<Vec<_>>();
        if outgoing
            .iter()
            .any(|edge| edge.from_port != output.name || edge.to_node == id)
        {
            return None;
        }
        Some(
            outgoing
                .into_iter()
                .map(|edge| {
                    make_edge(
                        &source.from_node,
                        &source.from_port,
                        &edge.to_node,
                        &edge.to_port,
                    )
                })
                .collect::<Vec<_>>(),
        )
    })();
    graph.nodes.retain(|node| node.id != id);
    graph
        .edges
        .retain(|edge| edge.from_node != id && edge.to_node != id);
    let replacement = bypass.unwrap_or_default();
    let count = replacement.len();
    graph.edges.extend(replacement);
    Some(count)
}
pub fn module_descriptors() -> Vec<ModuleDescriptor> {
    let mut result = Vec::new();
    for &id in STOCK_PASSES {
        let stock = stock_pass(id).unwrap();
        let Some(descriptor) = &stock.descriptor else {
            continue;
        };
        let m = &stock.manifest;
        result.push(ModuleDescriptor {
            id: id.into(),
            label: descriptor.label.clone(),
            description: descriptor.description.clone(),
            inputs: m
                .inputs
                .iter()
                .map(|s| PortDescriptor {
                    name: s.name.clone(),
                    data_type: port_type(s).into(),
                    required: true,
                })
                .collect(),
            outputs: m
                .outputs
                .iter()
                .map(|s| PortDescriptor {
                    name: s.name.clone(),
                    data_type: port_type(s).into(),
                    required: false,
                })
                .collect(),
            properties: vec![],
            roles: vec![],
        });
    }
    result.push(ModuleDescriptor{id:"gpu.custom".into(),label:"Custom HLSL".into(),description:"Independent compute or raster pass. Named resources and optional scene vertex input are declared in params.manifest.".into(),inputs:vec![],outputs:vec![],properties:vec![],roles:vec![module_engine_core::ModuleRole::ShaderManifestPorts]});
    result
}
pub fn default_graph(path: RenderPath) -> Graph {
    let mut graph = Graph::default();
    graph.nodes.push(make_node(
        "scene",
        "interface.input",
        "Scene input",
        [20., 90.],
        json!({"port":"scene","data_type":"Scene3D"}),
    ));
    let first = match path {
        RenderPath::Forward => "gpu.forward",
        RenderPath::Deferred => "gpu.gbuffer",
    };
    graph.nodes.push(make_node(
        "geometry",
        first,
        "Geometry GPU pass",
        [245., 90.],
        json!({}),
    ));
    graph
        .edges
        .push(make_edge("scene", "value", "geometry", "scene"));
    let color = if path == RenderPath::Deferred {
        graph.nodes.push(make_node(
            "lighting",
            "gpu.deferred",
            "Deferred lighting",
            [470., 90.],
            json!({}),
        ));
        for pin in ["albedo", "normals", "depth"] {
            graph
                .edges
                .push(make_edge("geometry", pin, "lighting", pin));
        }
        "lighting"
    } else {
        "geometry"
    };
    for (id, module, x, params) in [
        ("ao", "gpu.ssao", 695., json!({"strength":0.8})),
        (
            "tonemap",
            "gpu.tonemap",
            920.,
            json!({"exposure":1.0,"mode":"aces"}),
        ),
        ("aa", "gpu.fxaa", 1145., json!({})),
        ("encode", "gpu.color_encode", 1370., json!({})),
    ] {
        graph
            .nodes
            .push(make_node(id, module, id, [x, 90.], params));
    }
    graph.edges.extend([
        make_edge(color, "color", "ao", "color"),
        make_edge("geometry", "normals", "ao", "normals"),
        make_edge("geometry", "depth", "ao", "depth"),
        make_edge("ao", "color", "tonemap", "color"),
        make_edge("tonemap", "color", "aa", "color"),
        make_edge("aa", "color", "encode", "color"),
    ]);
    graph.nodes.push(make_node(
        "frame",
        "interface.output",
        "Frame output",
        [1595., 90.],
        json!({"port":"frame","data_type":"Frame3D"}),
    ));
    graph
        .edges
        .push(make_edge("encode", "frame", "frame", "value"));
    graph
}

/// Opt into temporal antialiasing on the stock display path. The existing FXAA
/// pass can be selected again by bypassing TAA and enabling FXAA.
pub fn temporal_graph(path: RenderPath) -> Graph {
    let mut graph = default_graph(path);
    graph.nodes.push(make_node(
        "taa",
        TEMPORAL_AA,
        "Temporal anti-aliasing",
        [1145., 90.],
        json!({}),
    ));
    for node in &mut graph.nodes {
        match node.id.as_str() {
            "aa" => {
                node.params["enabled"] = json!(false);
                node.position[0] = 1370.;
            }
            "encode" => node.position[0] = 1595.,
            "frame" => node.position[0] = 1820.,
            _ => {}
        }
    }
    graph
        .edges
        .retain(|edge| edge.from_node != "tonemap" || edge.to_node != "aa");
    graph.edges.extend([
        make_edge("tonemap", "color", "taa", "color"),
        make_edge("geometry", "normals", "taa", "normals"),
        make_edge("geometry", "depth", "taa", "depth"),
        make_edge("taa", "color", "aa", "color"),
    ]);
    graph
}

pub fn custom_compute_manifest() -> PassManifest {
    manifest(
        "compute",
        vec![resource(
            "color",
            "rgba32float",
            "hdr_linear",
            "sampled_read",
        )],
        vec![resource(
            "color",
            "rgba32float",
            "hdr_linear",
            "storage_write",
        )],
        &["gain"],
    )
}
pub fn custom_raster_manifest() -> PassManifest {
    let mut result = manifest(
        "raster",
        vec![resource("scene", "scene", "scene3d", "vertex_read")],
        vec![resource(
            "color",
            "rgba32float",
            "hdr_linear",
            "color_write",
        )],
        &["shift"],
    );
    result.entry = "customPS".into();
    result.vertex_entry = Some("customVS".into());
    result
}
#[cfg(test)]
pub(crate) fn build_plan(
    graph: &Graph,
    sources: &BTreeMap<String, String>,
) -> Result<Plan, VulkanError> {
    build_plan_at(graph, sources, &crate::compiler::resource_root())
}
pub(crate) fn build_plan_at(
    graph: &Graph,
    sources: &BTreeMap<String, String>,
    resource_root: &std::path::Path,
) -> Result<Plan, VulkanError> {
    build_plan_impl(graph, sources, Some(resource_root))
}

/// Validate only declared resource/parameter contracts. Shader dependencies are
/// irrelevant to these contracts and must not perform filesystem work here.
pub(crate) fn build_metadata_plan(graph: &Graph) -> Result<Plan, VulkanError> {
    let sources = graph
        .nodes
        .iter()
        .filter_map(|node| node.params.get("source_id").and_then(|v| v.as_str()))
        .map(|id| (id.to_string(), String::new()))
        .collect();
    build_plan_impl(graph, &sources, None)
}
fn build_plan_impl(
    graph: &Graph,
    sources: &BTreeMap<String, String>,
    resource_root: Option<&std::path::Path>,
) -> Result<Plan, VulkanError> {
    let nodes: BTreeMap<_, _> = graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
    if nodes.len() != graph.nodes.len() {
        return Err(VulkanError::Graph(
            "GPU graph contains duplicate node IDs".into(),
        ));
    }
    let outputs: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| n.module == "interface.output")
        .collect();
    if outputs.len() != 1 || outputs[0].params.get("port").and_then(|v| v.as_str()) != Some("frame")
    {
        return Err(VulkanError::Graph(
            "GPU graph needs exactly one interface.output(frame)".into(),
        ));
    }
    if graph.nodes.iter().any(|n| n.id.is_empty()) {
        return Err(VulkanError::Graph("GPU node IDs must be nonempty".into()));
    }
    let mut incoming = BTreeMap::<(String, String), (String, String)>::new();
    for edge in &graph.edges {
        if !nodes.contains_key(&edge.from_node) || !nodes.contains_key(&edge.to_node) {
            return Err(VulkanError::Graph(
                "GPU edge references missing node".into(),
            ));
        }
        if incoming
            .insert(
                (edge.to_node.clone(), edge.to_port.clone()),
                (edge.from_node.clone(), edge.from_port.clone()),
            )
            .is_some()
        {
            return Err(VulkanError::Graph(
                "GPU input has multiple connections".into(),
            ));
        }
    }
    let mut order = vec![];
    let mut remaining: BTreeSet<_> = nodes.keys().cloned().collect();
    while !remaining.is_empty() {
        let ready: Vec<_> = remaining
            .iter()
            .filter(|id| {
                !graph
                    .edges
                    .iter()
                    .any(|e| &e.to_node == *id && remaining.contains(&e.from_node))
            })
            .cloned()
            .collect();
        if ready.is_empty() {
            return Err(VulkanError::Graph("GPU graph dependency cycle".into()));
        }
        for id in ready {
            remaining.remove(&id);
            order.push(id);
        }
    }
    let mut resources = BTreeMap::<(String, String), ResourceSpec>::new();
    let mut passes = vec![];
    let mut shadow_choice: Option<(String, ShadowPolicy)> = None;
    let mut output = None;
    for id in order {
        let node = nodes[&id];
        if node.module == "interface.input" {
            if incoming.keys().any(|(to, _)| to == &id) {
                return Err(VulkanError::Graph(
                    "GPU interface.input cannot have incoming edges".into(),
                ));
            }
            if node.params.get("port").and_then(|v| v.as_str()) != Some("scene") {
                return Err(VulkanError::Graph(
                    "Only scene GPU interface input is supported".into(),
                ));
            }
            resources.insert(
                (id, "value".into()),
                resource("value", "scene", "scene3d", "vertex_read"),
            );
            continue;
        }
        if node.module == "interface.output" {
            if incoming.keys().any(|(to, pin)| to == &id && pin != "value") {
                return Err(VulkanError::Graph(
                    "GPU interface.output only accepts value".into(),
                ));
            }
            let from = incoming
                .get(&(id.clone(), "value".into()))
                .ok_or(VulkanError::Graph(
                    "GPU frame output has no connection".into(),
                ))?;
            let spec = resources.get(from).ok_or(VulkanError::Graph(
                "GPU frame output references nonexistent resource pin".into(),
            ))?;
            if spec.format != "rgba8unorm" || spec.semantic != "srgb_display" {
                return Err(VulkanError::Graph(
                    "Frame output requires color encoding to rgba8unorm/srgb_display".into(),
                ));
            }
            output = Some(format!("{}.{}", from.0, from.1));
            continue;
        }
        let custom = node.module == "gpu.custom";
        let stock = if custom {
            None
        } else {
            Some(
                stock_pass(&node.module)
                    .filter(|stock| stock.descriptor.is_some())
                    .ok_or_else(|| {
                        VulkanError::Graph(format!("GPU module {} is not executable", node.module))
                    })?,
            )
        };
        let m = if let Some(stock) = stock {
            stock.manifest.clone()
        } else {
            serde_json::from_value::<PassManifest>(node.params.get("manifest").cloned().ok_or(
                VulkanError::Graph("Custom HLSL needs params.manifest".into()),
            )?)
            .map_err(|source| VulkanError::Manifest {
                pass: id.clone(),
                source: std::sync::Arc::new(source),
            })?
        };
        let lighting_controls = stock.is_some_and(|stock| stock.role.authored_lighting());
        validate_manifest(&m).map_err(|source| VulkanError::Pass {
            pass: id.clone(),
            source: std::sync::Arc::new(source),
        })?;
        let state = stock.and_then(|stock| stock.state);
        if let Some(state) = state {
            validate_state(&m, state).map_err(|source| VulkanError::Pass {
                pass: id.clone(),
                source: std::sync::Arc::new(source),
            })?;
        }
        if !node.params.is_null() && !node.params.is_object() {
            return Err(VulkanError::Graph(format!(
                "GPU pass {id}: params must be an object"
            )));
        }
        if let Some(params) = node.params.as_object() {
            for (key, value) in params {
                // The project reader validates the version binding. Vulkan
                // consumes the resolved inline source and manifest as usual.
                let custom_metadata = custom
                    && matches!(
                        key.as_str(),
                        "source_id" | "manifest" | "post_effect_package"
                    );
                let lighting_metadata =
                    lighting_controls && matches!(key.as_str(), "lighting_model" | "shadow_policy");
                if key == "enabled" {
                    if !value.is_boolean() {
                        return Err(VulkanError::Graph(format!(
                            "GPU pass {id}: enabled must be boolean"
                        )));
                    }
                } else if !custom_metadata && !lighting_metadata && !m.parameters.contains(key) {
                    return Err(VulkanError::Graph(format!(
                        "GPU pass {id}: unknown parameter {key}"
                    )));
                }
            }
        }
        let mut lighting_model = LightingModel::default();
        if lighting_controls {
            lighting_model = pass_choice(node, "lighting_model")?.unwrap_or_default();
            if let Some(policy) = pass_choice(node, "shadow_policy")? {
                if let Some((owner, previous)) = &shadow_choice {
                    if *previous != policy {
                        return Err(VulkanError::Graph(format!(
                            "GPU pass {id}: shadow_policy conflicts with {owner}; the graph shares one shadow atlas"
                        )));
                    }
                } else {
                    shadow_choice = Some((id.clone(), policy));
                }
            }
        }
        for name in &m.parameters {
            if let Some(value) = node.params.get(name) {
                let valid = if let Some(spec) = stock.and_then(|stock| stock.scalars.get(name)) {
                    value.as_f64().is_some_and(|v| spec.accepts(v))
                } else if name == "mode" {
                    value
                        .as_str()
                        .is_some_and(|v| v == "aces" || v == "reinhard")
                        || value.as_f64().is_some_and(|v| v == 0. || v == 1.)
                } else {
                    value
                        .as_f64()
                        .is_some_and(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
                };
                if !valid {
                    return Err(VulkanError::Graph(format!(
                        "GPU pass {id}: parameter {name} violates scalar contract"
                    )));
                }
            }
        }
        let mut bindings = vec![];
        for spec in &m.inputs {
            let from = incoming
                .get(&(id.clone(), spec.name.clone()))
                .ok_or_else(|| {
                    VulkanError::Graph(format!("GPU pass {id} missing input {}", spec.name))
                })?;
            let produced = resources.get(from).ok_or_else(|| {
                VulkanError::Graph(format!(
                    "GPU pass {id} input {} references nonexistent resource",
                    spec.name
                ))
            })?;
            if produced.format != spec.format
                || produced.semantic != spec.semantic
                || produced.samples != spec.samples
                || produced.extent != spec.extent
            {
                return Err(VulkanError::Graph(format!(
                    "GPU pass {id} input {} expects {}/{}/{} samples, received {}/{}/{}",
                    spec.name,
                    spec.format,
                    spec.semantic,
                    spec.samples,
                    produced.format,
                    produced.semantic,
                    produced.samples
                )));
            }
            bindings.push((spec.clone(), format!("{}.{}", from.0, from.1)));
        }
        if matches!(state, Some(PassState::TemporalResolve { .. })) {
            let normals = &incoming[&(id.clone(), "normals".into())];
            let depth = &incoming[&(id.clone(), "depth".into())];
            if normals.0 != depth.0
                || normals.1 != "normals"
                || depth.1 != "depth"
                || !matches!(
                    stock_pass(&nodes[&normals.0].module).map(|stock| stock.role),
                    Some(PassRole::ForwardLighting | PassRole::GeometryBuffer)
                )
            {
                return Err(VulkanError::Graph(format!(
                    "GPU pass {id}: TAA needs depth and normals from the same stock geometry pass"
                )));
            }
        }
        for (to, pin) in incoming.keys().filter(|(to, _)| to == &id) {
            if !m.inputs.iter().any(|s| &s.name == pin) {
                return Err(VulkanError::Graph(format!(
                    "GPU pass {to} has unknown input {pin}"
                )));
            }
        }
        for spec in &m.outputs {
            resources.insert((id.clone(), spec.name.clone()), spec.clone());
        }
        let sealed = resource_root.is_some_and(crate::compiler::sealed_root);
        let source = if let Some(stock) = stock {
            if sealed { "" } else { stock.source }.into()
        } else if sealed {
            if node
                .params
                .get("source_id")
                .and_then(|v| v.as_str())
                .is_none_or(str::is_empty)
            {
                return Err(VulkanError::Graph("Custom shader needs source_id".into()));
            }
            String::new()
        } else {
            let key = node
                .params
                .get("source_id")
                .and_then(|v| v.as_str())
                .ok_or(VulkanError::Graph("Custom HLSL needs source_id".into()))?;
            sources
                .get(key)
                .cloned()
                .ok_or_else(|| VulkanError::Graph(format!("HLSL source {key} missing")))?
        };
        let dependency_hash = match resource_root {
            Some(root) => crate::compiler::dependency_fingerprint_at(root, &source)?,
            None => 0,
        };
        let pass = Pass {
            id,
            module: node.module.clone(),
            stock,
            manifest: m,
            inputs: bindings,
            source,
            dependency_hash,
            params: node.params.clone(),
            lighting_model,
            clustered_lights: false,
            shadow_atlas: false,
            environment: false,
            reactive_alpha: false,
        };
        if lighting_model == LightingModel::Lambert
            && pass.has_role(PassRole::DeferredLighting)
            && linked_deferred_geometry(&passes, &pass).is_none()
        {
            return Err(VulkanError::Graph(format!(
                "GPU pass {}: lighting_model lambert needs albedo, normals and depth from the same stock G-buffer",
                pass.id
            )));
        }
        passes.push(pass);
    }
    let output = output.ok_or(VulkanError::Graph("GPU frame output missing".into()))?;
    let mut reachable = BTreeSet::new();
    let mut todo = vec![outputs[0].id.clone()];
    while let Some(id) = todo.pop() {
        if reachable.insert(id.clone()) {
            todo.extend(
                graph
                    .edges
                    .iter()
                    .filter(|e| e.to_node == id)
                    .map(|e| e.from_node.clone()),
            );
        }
    }
    if passes.iter().any(|p| !reachable.contains(&p.id)) {
        return Err(VulkanError::Graph(
            "Disconnected GPU passes are not executed; connect or remove them before activation"
                .into(),
        ));
    }
    if passes
        .iter()
        .filter(|pass| pass.uses_temporal_history())
        .count()
        > 1
    {
        return Err(VulkanError::Graph(
            "A Vulkan render graph supports one TAA pass".into(),
        ));
    }
    Ok(Plan {
        passes,
        output,
        shadow_policy: shadow_choice.map(|(_, choice)| choice).unwrap_or_default(),
    })
}

fn pass_choice<T: DeserializeOwned>(node: &Node, key: &str) -> Result<Option<T>, VulkanError> {
    node.params
        .get(key)
        .map(|value| {
            serde_json::from_value(value.clone()).map_err(|error| {
                VulkanError::Graph(format!("GPU pass {}: invalid {key}: {error}", node.id))
            })
        })
        .transpose()
}

fn validate_state(manifest: &PassManifest, state: PassState) -> Result<(), VulkanError> {
    let inputs: &[_] = match state {
        PassState::Exposure { .. } => &["color"],
        PassState::TemporalResolve { .. } => &["color", "normals", "depth"],
    };
    if manifest.stage != "compute"
        || !manifest
            .inputs
            .iter()
            .map(|input| input.name.as_str())
            .eq(inputs.iter().copied())
        || manifest.outputs.len() != 1
        || manifest.outputs[0].name != "color"
    {
        return Err(VulkanError::Graph(format!(
            "GPU pass state {state:?} requires a compute pass with inputs {inputs:?} and one color output"
        )));
    }
    let first_private = (manifest.inputs.len() + manifest.outputs.len()) as u32;
    let mut slots = BTreeSet::new();
    for (binding, _) in state.bindings() {
        if binding < first_private || !slots.insert(binding) {
            return Err(VulkanError::Graph(format!(
                "GPU pass state binding {binding} overlaps another declared resource"
            )));
        }
    }
    Ok(())
}

fn validate_manifest(m: &PassManifest) -> Result<(), VulkanError> {
    if !["compute", "raster"].contains(&m.stage.as_str()) {
        return Err(VulkanError::Graph("stage must be compute or raster".into()));
    }
    if m.inputs.len() > 16 || m.outputs.is_empty() || m.outputs.len() > 3 || m.parameters.len() > 16
    {
        return Err(VulkanError::Graph(
            "one to three outputs and at most 16 scalar parameters are supported".into(),
        ));
    }
    if m.stage == "raster" && !(["scene", "fullscreen"].contains(&m.raster_mode.as_str())) {
        return Err(VulkanError::Graph(
            "raster_mode must be scene or fullscreen".into(),
        ));
    }
    if m.scene_materials && (m.stage != "raster" || m.raster_mode != "scene") {
        return Err(VulkanError::Graph(
            "scene_materials is available only for scene raster passes".into(),
        ));
    }
    if m.bindless_materials
        && (!m.scene_materials
            || m.inputs.iter().any(|s| s.format != "scene")
            || m.parameters.len() > 15)
    {
        return Err(VulkanError::Graph(
            "bindless_materials requires scene_materials, only a Scene3D input and at most 15 scalar parameters".into(),
        ));
    }
    if m.stage == "compute"
        && (m.workgroup[0] == 0
            || m.workgroup[1] == 0
            || m.workgroup[2] != 1
            || m.workgroup[0]
                .checked_mul(m.workgroup[1])
                .is_none_or(|v| v > 256))
    {
        return Err(VulkanError::Graph(
            "compute workgroup must be 1..256 invocations, z=1".into(),
        ));
    }
    for list in [&m.inputs, &m.outputs] {
        let mut names = BTreeSet::new();
        for s in list {
            if s.name.is_empty() || !names.insert(&s.name) {
                return Err(VulkanError::Graph(
                    "resource names must be unique and nonempty per direction".into(),
                ));
            }
            if s.extent != "viewport" || s.samples != 1 {
                return Err(VulkanError::Graph("0.2 supports viewport-sized single-sample resources; MSAA requires a future explicit resolve contract".into()));
            }
            if s.format == "scene" {
                if s.semantic != "scene3d"
                    || m.stage != "raster"
                    || m.raster_mode != "scene"
                    || s.access != "vertex_read"
                {
                    return Err(VulkanError::Graph(
                        "Scene3D is only a geometry raster input".into(),
                    ));
                }
            } else if !["rgba32float", "r32float", "rgba8unorm"].contains(&s.format.as_str()) {
                return Err(VulkanError::Graph(format!(
                    "unsupported image format {}",
                    s.format
                )));
            }
        }
    }
    if m.outputs.iter().any(|s| {
        s.access
            != if m.stage == "compute" {
                "storage_write"
            } else {
                "color_write"
            }
    }) {
        return Err(VulkanError::Graph(
            "output access does not match pass stage".into(),
        ));
    }
    if m.inputs
        .iter()
        .any(|s| s.format != "scene" && s.access != "sampled_read")
    {
        return Err(VulkanError::Graph(
            "texture inputs require sampled_read access".into(),
        ));
    }
    let scenes = m.inputs.iter().filter(|s| s.format == "scene").count();
    if scenes != usize::from(m.stage == "raster" && m.raster_mode == "scene") {
        return Err(VulkanError::Graph("scene raster needs exactly one Scene3D input; fullscreen/compute do not consume Scene3D".into()));
    }
    Ok(())
}
pub fn demo_custom_compute_source() -> String {
    Source::CustomCompute.text().into()
}
pub fn demo_custom_raster_source() -> String {
    Source::CustomRaster.text().into()
}

pub fn custom_fullscreen_manifest() -> PassManifest {
    let mut manifest = custom_compute_manifest();
    manifest.stage = "raster".into();
    manifest.raster_mode = "fullscreen".into();
    manifest.outputs[0].access = "color_write".into();
    manifest
}
pub fn demo_custom_fullscreen_source() -> String {
    Source::CustomFullscreen.text().into()
}
/// Return the exact shipped HLSL so an installed pass can be converted into an
/// editable Custom instance without changing its resource contract or graph ID.
pub fn builtin_hlsl_source(module: &str) -> Option<&'static str> {
    let stock = stock_pass(module)?;
    stock.descriptor.as_ref()?;
    stock.editable.then_some(stock.source)
}

#[cfg(test)]
#[path = "stock_plan_tests.rs"]
mod stock_plan_tests;

#[cfg(test)]
pub(crate) fn use_fixture_pass_ids(graph: &mut Graph) {
    for node in &mut graph.nodes {
        node.id = format!("renamed-{}", node.id);
        if stock_pass(&node.module).is_some() {
            node.module = format!("fixture-role/{}", node.module);
        }
    }
    for edge in &mut graph.edges {
        edge.from_node = format!("renamed-{}", edge.from_node);
        edge.to_node = format!("renamed-{}", edge.to_node);
    }
}

#[cfg(test)]
mod role_tests {
    use super::*;

    #[test]
    fn authored_lighting_defaults_and_choices_follow_the_stock_passes() {
        let mut graph = temporal_graph(RenderPath::Deferred);
        let defaults = build_metadata_plan(&graph).unwrap();
        assert_eq!(defaults.shadow_policy, ShadowPolicy::Standard);
        assert!(
            defaults
                .passes
                .iter()
                .all(|pass| pass.lighting_model == LightingModel::Ggx)
        );
        use_fixture_pass_ids(&mut graph);
        let index = graph
            .nodes
            .iter()
            .position(|node| node.id == "renamed-lighting")
            .unwrap();
        graph.nodes[index].params =
            json!({"lighting_model": "lambert", "shadow_policy": "short_range"});
        let plan = build_metadata_plan(&graph)
            .unwrap()
            .with_surface_payload()
            .unwrap();
        assert_eq!(plan.shadow_policy, ShadowPolicy::ShortRange);
        let blend = plan
            .with_transparency(&crate::compiler::resource_root())
            .unwrap();
        assert_eq!(
            blend
                .passes
                .iter()
                .find(|pass| pass.transparency())
                .unwrap()
                .lighting_model,
            LightingModel::Lambert
        );
        graph.nodes[index].params["shadow_policy"] = json!("unknown");
        let error = build_metadata_plan(&graph).unwrap_err().to_string();
        assert!(
            error.contains("renamed-lighting: invalid shadow_policy"),
            "{error}"
        );
    }

    #[test]
    fn conflicting_directional_shadow_policies_are_rejected() {
        let mut graph = default_graph(RenderPath::Forward);
        let primary = graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "geometry")
            .unwrap();
        primary.params["shadow_policy"] = json!("standard");
        let mut other = primary.clone();
        other.id = "second-lighting".into();
        other.params["shadow_policy"] = json!("short_range");
        graph.nodes.push(other);
        graph
            .edges
            .push(make_edge("scene", "value", "second-lighting", "scene"));
        for edge in &mut graph.edges {
            if edge.from_node == "geometry"
                && matches!(edge.from_port.as_str(), "normals" | "depth")
            {
                edge.from_node = "second-lighting".into();
            }
        }
        let error = build_metadata_plan(&graph).unwrap_err().to_string();
        assert!(
            error.contains("shadow_policy conflicts") && error.contains("one shadow atlas"),
            "{error}"
        );
    }

    #[test]
    fn alternate_module_ids_use_the_same_geometry_contracts() {
        let mut graph = temporal_graph(RenderPath::Deferred);
        use_fixture_pass_ids(&mut graph);
        let plan = build_metadata_plan(&graph).unwrap();
        let surface = plan.with_surface_payload().unwrap();
        let producer = &surface.passes[0];
        assert_eq!(producer.module, "fixture-role/gpu.gbuffer");
        assert!(producer.resident_geometry() && producer.surface_materials());
        let consumer = surface
            .passes
            .iter()
            .find(|pass| pass.reads_surface_materials())
            .unwrap();
        assert_eq!(consumer.module, "fixture-role/gpu.deferred");
        assert_eq!(
            consumer.inputs.last().unwrap().1,
            producer.resource(SURFACE_PAYLOAD)
        );

        for edge in &mut graph.edges {
            if edge.to_node == "renamed-taa" && edge.to_port == "color" {
                edge.to_node = "before-taa".into();
            }
        }
        graph.nodes.push(make_node(
            "before-taa",
            TEMPORAL_AA,
            "Second temporal pass",
            [0., 0.],
            json!({}),
        ));
        graph.edges.extend([
            make_edge("renamed-geometry", "normals", "before-taa", "normals"),
            make_edge("renamed-geometry", "depth", "before-taa", "depth"),
            make_edge("before-taa", "color", "renamed-taa", "color"),
        ]);
        let error = build_metadata_plan(&graph).unwrap_err();
        assert!(
            error.to_string().contains("supports one TAA pass"),
            "{error}"
        );
    }

    #[test]
    fn custom_manifest_cannot_claim_a_stock_role() {
        let mut graph = default_graph(RenderPath::Forward);
        let node = graph.nodes.iter_mut().find(|node| node.id == "aa").unwrap();
        let mut manifest = serde_json::to_value(builtin_manifest(&node.module).unwrap()).unwrap();
        manifest["role"] = json!("temporal_resolve");
        node.module = "gpu.custom".into();
        node.params = json!({"source_id": "custom", "manifest": manifest});
        let error = build_metadata_plan(&graph).unwrap_err();
        assert!(
            error.to_string().contains("unknown field `role`"),
            "{error}"
        );
    }

    #[test]
    fn state_bindings_must_be_private_and_custom_manifests_cannot_request_them() {
        let mut manifest = builtin_manifest(TEMPORAL_AA).unwrap();
        let state = stock_pass(TEMPORAL_AA).unwrap().state.unwrap();
        validate_state(&manifest, state).unwrap();
        for (history_write, diagnostic) in [(1, "binding 1"), (4, "binding 4")] {
            let conflict = PassState::TemporalResolve {
                history_read: 4,
                history_write,
                motion_records: 6,
            };
            assert!(
                validate_state(&manifest, conflict)
                    .unwrap_err()
                    .to_string()
                    .contains(diagnostic)
            );
        }
        manifest.inputs.swap(1, 2);
        assert!(validate_state(&manifest, state).is_err());

        let plan = build_metadata_plan(&default_graph(RenderPath::Forward)).unwrap();
        assert!(plan.passes.iter().all(|pass| pass.state().is_none()));

        let mut graph = default_graph(RenderPath::Forward);
        let node = graph.nodes.iter_mut().find(|node| node.id == "aa").unwrap();
        let mut manifest = serde_json::to_value(builtin_manifest(&node.module).unwrap()).unwrap();
        manifest["state"] = json!({"kind": "exposure", "history": 2});
        node.module = "gpu.custom".into();
        node.params = json!({"source_id": "custom", "manifest": manifest});
        let error = build_metadata_plan(&graph).unwrap_err();
        assert!(
            error.to_string().contains("unknown field `state`"),
            "{error}"
        );
    }
}

#[cfg(test)]
mod removal_tests {
    use super::*;

    #[test]
    fn aa_and_ao_removal_preserve_executable_image_chains() {
        for (id, source, target) in [("aa", "tonemap", "encode"), ("ao", "geometry", "tonemap")] {
            let mut graph = default_graph(RenderPath::Forward);
            assert_eq!(remove_pass_with_bypass(&mut graph, id), Some(1));
            assert!(!graph.nodes.iter().any(|node| node.id == id));
            assert!(
                !graph
                    .edges
                    .iter()
                    .any(|edge| edge.from_node == id || edge.to_node == id)
            );
            assert!(
                graph
                    .edges
                    .contains(&make_edge(source, "color", target, "color"))
            );
            build_plan(&graph, &BTreeMap::new()).unwrap();
        }
    }

    #[test]
    fn semantic_or_format_conversions_and_geometry_are_not_guessed() {
        for id in ["tonemap", "encode", "geometry"] {
            let mut graph = default_graph(RenderPath::Forward);
            assert_eq!(remove_pass_with_bypass(&mut graph, id), Some(0));
            assert!(
                !graph
                    .edges
                    .iter()
                    .any(|edge| edge.from_node == id || edge.to_node == id)
            );
        }
    }

    fn custom_aa(graph: &mut Graph, change: impl FnOnce(&mut PassManifest)) {
        let mut manifest = builtin_manifest("gpu.fxaa").unwrap();
        change(&mut manifest);
        let node = graph.nodes.iter_mut().find(|node| node.id == "aa").unwrap();
        node.module = "gpu.custom".into();
        node.params = json!({"source_id":"custom-aa", "manifest":manifest});
    }

    #[test]
    fn custom_manifest_requires_one_matching_input_and_one_output() {
        let mut graph = default_graph(RenderPath::Forward);
        custom_aa(&mut graph, |_| {});
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(1));
        let mut graph = default_graph(RenderPath::Forward);
        custom_aa(&mut graph, |manifest| {
            let mut other = manifest.outputs[0].clone();
            other.name = "other".into();
            manifest.outputs.push(other);
        });
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(0));
        let mut graph = default_graph(RenderPath::Forward);
        custom_aa(&mut graph, |manifest| {
            let mut other = manifest.inputs[0].clone();
            other.name = "alternate".into();
            manifest.inputs.push(other);
        });
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(0));
    }

    #[test]
    fn ambiguous_or_missing_source_and_unknown_output_do_not_reconnect() {
        let mut graph = default_graph(RenderPath::Forward);
        graph.edges.push(make_edge("ao", "color", "aa", "color"));
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(0));
        let mut graph = default_graph(RenderPath::Forward);
        graph.edges.retain(|edge| edge.to_node != "aa");
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(0));
        let mut graph = default_graph(RenderPath::Forward);
        graph
            .edges
            .iter_mut()
            .find(|edge| edge.from_node == "aa")
            .unwrap()
            .from_port = "misspelled".into();
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(0));
    }

    #[test]
    fn invalid_manifest_is_removed_without_inventing_contracts() {
        let mut graph = default_graph(RenderPath::Forward);
        custom_aa(&mut graph, |manifest| manifest.inputs[0].samples = 2);
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(0));
        let mut graph = default_graph(RenderPath::Forward);
        let node = graph.nodes.iter_mut().find(|node| node.id == "aa").unwrap();
        node.module = "gpu.custom".into();
        node.params = json!({"manifest":{"stage":17}});
        let (passes, resources) = render_graph_targets(&graph);
        assert!(passes.contains("aa"));
        assert!(!resources.contains("aa.color"));
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(0));
    }

    #[test]
    fn absent_and_unused_passes_are_distinguished_and_targets_are_exact() {
        let mut graph = default_graph(RenderPath::Forward);
        let before = graph.clone();
        assert_eq!(remove_pass_with_bypass(&mut graph, "missing"), None);
        assert_eq!(graph, before);
        let (passes, resources) = render_graph_targets(&graph);
        assert!(passes.contains("aa"));
        assert!(!passes.contains("scene"));
        assert!(!passes.contains("frame"));
        assert!(resources.contains("aa.color"));
        assert!(resources.contains("geometry.depth"));
        assert!(!resources.contains("aa.unknown"));
        graph.edges.retain(|edge| edge.from_node != "aa");
        assert_eq!(remove_pass_with_bypass(&mut graph, "aa"), Some(0));
    }
}

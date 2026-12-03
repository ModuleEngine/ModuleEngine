use crate::VulkanError;
use module_engine_core::{Graph, ModuleDescriptor, PortDescriptor, make_edge, make_node};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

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
#[derive(Clone, Debug)]
pub(crate) struct Pass {
    pub id: String,
    pub module: String,
    pub manifest: PassManifest,
    pub inputs: Vec<(ResourceSpec, String)>,
    pub source: String,
    pub dependency_hash: u64,
    pub params: serde_json::Value,
    pub clustered_lights: bool,
    pub shadow_atlas: bool,
    pub environment: bool,
    pub reactive_alpha: bool,
}
impl Pass {
    pub fn resource(&self, name: &str) -> String {
        format!("{}.{}", self.id, name)
    }
    pub fn geometry(&self) -> bool {
        self.manifest.stage == "raster" && self.manifest.raster_mode == "scene"
    }
    pub fn hardware_depth(&self) -> bool {
        self.geometry() && !self.transparency()
    }
    pub fn transparency(&self) -> bool {
        self.module == "gpu.internal_blend"
    }
    pub fn sky(&self) -> bool {
        self.module == "gpu.internal_sky"
    }
    pub fn resident_geometry(&self) -> bool {
        matches!(
            self.module.as_str(),
            "gpu.forward" | "gpu.gbuffer" | "gpu.depth_normal"
        )
    }

    pub fn has_bindless_variant(&self) -> bool {
        self.manifest.bindless_materials
    }

    pub fn surface_materials(&self) -> bool {
        self.module == "gpu.forward"
            || self.transparency()
            || self.module == "gpu.gbuffer"
                && self
                    .manifest
                    .outputs
                    .iter()
                    .any(|output| output.name == SURFACE_PAYLOAD)
    }

    pub fn light_receiver(&self) -> bool {
        self.module == "gpu.forward" || self.transparency() || self.reads_surface_materials()
    }

    pub fn reads_surface_materials(&self) -> bool {
        self.module == "gpu.deferred"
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
}
const SURFACE_PAYLOAD: &str = "__surface";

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
            .filter(|(_, pass)| pass.module == "gpu.deferred")
        {
            let Some(geometry) = pass.inputs[0].1.strip_suffix(".albedo") else {
                continue;
            };
            if let Some(producer) = self.passes[..consumer].iter().position(|source| {
                source.id == geometry
                    && source.module == "gpu.gbuffer"
                    && pass.inputs[1].1 == source.resource("normals")
                    && pass.inputs[2].1 == source.resource("depth")
            }) {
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
        let source = builtin_source("gpu.forward");
        let dependency_hash = crate::compiler::dependency_fingerprint_at(root, source)?;
        let mut plan = Self {
            output: self.output.clone(),
            passes: Vec::new(),
        };
        let mut routed = BTreeMap::new();
        let mut used_ids: BTreeSet<_> = self.passes.iter().map(|pass| pass.id.clone()).collect();
        for mut pass in self.passes.iter().cloned() {
            let depth = if pass.module == "gpu.forward" {
                Some(pass.resource("depth"))
            } else if pass.reads_surface_materials() {
                Some(pass.inputs[2].1.clone())
            } else {
                None
            };
            let linked_scene = if pass.module == "gpu.forward" {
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
            plan.passes.push(pass);
            if let (Some(scene), Some(depth)) = (linked_scene, depth) {
                let mut id = format!("{pass_id}.blend");
                while !used_ids.insert(id.clone()) {
                    id.push('_');
                }
                let mut manifest = manifest(
                    "raster",
                    vec![
                        resource("scene", "scene", "scene3d", "vertex_read"),
                        resource("opaque_color", "rgba32float", "hdr_linear", "sampled_read"),
                        resource(
                            "opaque_depth",
                            "r32float",
                            "camera_linear_depth",
                            "sampled_read",
                        ),
                    ],
                    vec![resource(
                        "color",
                        "rgba32float",
                        "hdr_linear",
                        "color_write",
                    )],
                    &[],
                );
                manifest.scene_materials = true;
                manifest.bindless_materials = true;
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
                    manifest,
                    inputs,
                    source: source.into(),
                    dependency_hash,
                    params: serde_json::Value::Null,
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
        };
        let mut used: BTreeSet<_> = self.passes.iter().map(|pass| pass.id.clone()).collect();
        let mut routed = BTreeMap::new();
        for mut pass in self.passes.iter().cloned() {
            let depth = if pass.module == "gpu.forward" {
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
    let source = include_str!("../../../assets/gpu/environment_sky.hlsl");
    let dependency_hash = crate::compiler::dependency_fingerprint_at(root, source)?;
    let manifest = manifest(
        "compute",
        vec![
            resource("scene_color", "rgba32float", "hdr_linear", "sampled_read"),
            resource(
                "scene_depth",
                "r32float",
                "camera_linear_depth",
                "sampled_read",
            ),
        ],
        vec![resource(
            "color",
            "rgba32float",
            "hdr_linear",
            "storage_write",
        )],
        &[],
    );
    let inputs = manifest
        .inputs
        .iter()
        .cloned()
        .zip([color, depth])
        .collect();
    Ok(Pass {
        id,
        module: "gpu.internal_sky".into(),
        manifest,
        inputs,
        source: source.into(),
        dependency_hash,
        params: serde_json::Value::Null,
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
pub fn builtin_manifest(module: &str) -> Option<PassManifest> {
    let hdr = || resource("color", "rgba32float", "hdr_linear", "sampled_read");
    let ldr = || resource("color", "rgba32float", "ldr_linear", "sampled_read");
    let normal = || resource("normals", "rgba32float", "world_normals", "sampled_read");
    let depth = || resource("depth", "r32float", "camera_linear_depth", "sampled_read");
    let output = |semantic: &str| resource("color", "rgba32float", semantic, "storage_write");
    Some(match module {
        "gpu.forward" | "gpu.gbuffer" | "gpu.depth_normal" => {
            let color_name = if module == "gpu.gbuffer" {
                "albedo"
            } else {
                "color"
            };
            let semantic = if module == "gpu.gbuffer" {
                "albedo_linear"
            } else {
                "hdr_linear"
            };
            let mut outputs = vec![
                resource(color_name, "rgba32float", semantic, "color_write"),
                resource("normals", "rgba32float", "world_normals", "color_write"),
                resource("depth", "r32float", "camera_linear_depth", "color_write"),
            ];
            if module == "gpu.depth_normal" {
                outputs.remove(0);
            }
            let mut result = manifest(
                "raster",
                vec![resource("scene", "scene", "scene3d", "vertex_read")],
                outputs,
                &[],
            );
            result.scene_materials = module != "gpu.depth_normal";
            result.bindless_materials = result.scene_materials;
            result
        }
        "gpu.deferred" => manifest(
            "compute",
            vec![
                resource("albedo", "rgba32float", "albedo_linear", "sampled_read"),
                normal(),
                depth(),
            ],
            vec![output("hdr_linear")],
            &[],
        ),
        "gpu.ssao" => manifest(
            "compute",
            vec![hdr(), normal(), depth()],
            vec![output("hdr_linear")],
            &["strength"],
        ),
        "gpu.tonemap" => manifest(
            "compute",
            vec![hdr()],
            vec![output("ldr_linear")],
            &["exposure", "mode"],
        ),
        CAMERA_TONEMAP => manifest(
            "compute",
            vec![hdr()],
            vec![output("ldr_linear")],
            &CAMERA_PARAMETERS.map(|(name, _, _, _)| name),
        ),
        BLOOM => manifest(
            "compute",
            vec![hdr()],
            vec![output("hdr_linear")],
            &BLOOM_PARAMETERS.map(|(name, _, _, _)| name),
        ),
        AUTO_EXPOSURE => manifest(
            "compute",
            vec![hdr()],
            vec![output("hdr_linear")],
            &AUTO_EXPOSURE_PARAMETERS.map(|(name, _, _, _)| name),
        ),
        TEMPORAL_AA => manifest(
            "compute",
            vec![ldr(), normal(), depth()],
            vec![output("ldr_linear")],
            &TEMPORAL_PARAMETERS.map(|(name, _, _, _)| name),
        ),
        "gpu.fxaa" => manifest("compute", vec![ldr()], vec![output("ldr_linear")], &[]),
        "gpu.color_encode" => manifest(
            "compute",
            vec![ldr()],
            vec![resource(
                "frame",
                "rgba8unorm",
                "srgb_display",
                "storage_write",
            )],
            &[],
        ),
        _ => return None,
    })
}
pub(crate) const CAMERA_TONEMAP: &str = "gpu.camera_tonemap";
pub(crate) const BLOOM: &str = "gpu.bloom";
pub(crate) const AUTO_EXPOSURE: &str = "gpu.auto_exposure";
pub(crate) const EXPOSURE_HISTORY_BINDING: u32 = 2;
pub(crate) const TEMPORAL_AA: &str = "gpu.taa";
pub(crate) const TEMPORAL_READ_BINDING: u32 = 4;
pub(crate) const TEMPORAL_WRITE_BINDING: u32 = 5;
pub(crate) const TEMPORAL_RECORDS_BINDING: u32 = 6;

type ParameterSpec = (&'static str, f64, f64, f64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuiltinScalar {
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub integer: bool,
}

impl BuiltinScalar {
    pub(crate) fn accepts(self, value: f64) -> bool {
        (self.min..=self.max).contains(&value) && (!self.integer || value.fract() == 0.)
    }
}

// Order matches camera_tonemap.hlsl push constants.
const CAMERA_PARAMETERS: [ParameterSpec; 5] = [
    ("f_number", 2.8, 0.5, 64.),
    ("shutter_seconds", 1. / 60., 1. / 32000., 60.),
    ("iso", 400., 12., 204800.),
    ("compensation_ev", 0., -16., 16.),
    ("tone_curve", 0., 0., 1.),
];

// Order matches bloom.hlsl push constants.
const BLOOM_PARAMETERS: [ParameterSpec; 4] = [
    ("threshold", 1., 0., 10000.),
    ("knee", 0.5, 0., 10000.),
    ("intensity", 0.12, 0., 4.),
    ("radius_pixels", 3., 1., 32.),
];

const AUTO_EXPOSURE_PARAMETERS: [ParameterSpec; 3] = [
    ("target_luminance", 12.5, 0.01, 10000.),
    ("adaptation_half_life", 0.35, 0.05, 10.),
    ("max_compensation_ev", 12., 0., 16.),
];

const TEMPORAL_PARAMETERS: [ParameterSpec; 1] = [("history_weight", 0.88, 0., 0.97)];

pub fn builtin_scalar(module: &str, name: &str) -> Option<BuiltinScalar> {
    let parameters: &[ParameterSpec] = match module {
        CAMERA_TONEMAP => &CAMERA_PARAMETERS,
        BLOOM => &BLOOM_PARAMETERS,
        AUTO_EXPOSURE => &AUTO_EXPOSURE_PARAMETERS,
        TEMPORAL_AA => &TEMPORAL_PARAMETERS,
        _ => return None,
    };
    parameters.iter().find_map(|&(key, default, min, max)| {
        (key == name).then_some(BuiltinScalar {
            default,
            min,
            max,
            integer: key == "tone_curve",
        })
    })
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
    for (id, label, purpose) in [
        (
            "gpu.forward",
            "Vulkan Forward",
            "Rasterize scene geometry with lighting directly into a high-dynamic-range color image.",
        ),
        (
            "gpu.gbuffer",
            "Vulkan G-buffer",
            "Rasterize scene material, normal and depth data for deferred lighting.",
        ),
        (
            "gpu.deferred",
            "Deferred lighting",
            "Calculate lighting from the G-buffer produced by the geometry pass.",
        ),
        (
            "gpu.depth_normal",
            "Depth and normals",
            "Rasterize depth and normals for image effects that need scene geometry information.",
        ),
        (
            "gpu.ssao",
            "Ambient occlusion (SSAO)",
            "Use screen-space depth and normals to darken occluded areas of the color image.",
        ),
        (
            "gpu.tonemap",
            "Tone mapping",
            "Map high-dynamic-range lighting into the display range using the selected tone curve.",
        ),
        (
            CAMERA_TONEMAP,
            "Camera tone mapping",
            "Expose HDR lighting using f-number, shutter and ISO, then map it with ACES or AgX.",
        ),
        (
            BLOOM,
            "HDR bloom",
            "Spread bright highlights over nearby pixels before tone mapping.",
        ),
        (
            AUTO_EXPOSURE,
            "Automatic exposure",
            "Meter HDR scene luminance and adapt the exposure before tone mapping.",
        ),
        (
            TEMPORAL_AA,
            "Anti-aliasing (TAA)",
            "Reproject tone-mapped, linear-display history using camera and rigid-object motion.",
        ),
        (
            "gpu.fxaa",
            "Anti-aliasing (FXAA)",
            "Smooth jagged image edges using only the current frame; no motion vectors or frame history.",
        ),
        (
            "gpu.color_encode",
            "sRGB encoding",
            "Encode linear color for display; this is separate from lighting and tone mapping.",
        ),
    ] {
        let m = builtin_manifest(id).unwrap();
        result.push(ModuleDescriptor {
            id: id.into(),
            label: label.into(),
            description: purpose.into(),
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
        let m = if node.module == "gpu.custom" {
            serde_json::from_value::<PassManifest>(node.params.get("manifest").cloned().ok_or(
                VulkanError::Graph("Custom HLSL needs params.manifest".into()),
            )?)
            .map_err(|source| VulkanError::Manifest {
                pass: id.clone(),
                source: std::sync::Arc::new(source),
            })?
        } else {
            builtin_manifest(&node.module).ok_or_else(|| {
                VulkanError::Graph(format!("GPU module {} is not executable", node.module))
            })?
        };
        validate_manifest(&m).map_err(|source| VulkanError::Pass {
            pass: id.clone(),
            source: std::sync::Arc::new(source),
        })?;
        if !node.params.is_null() && !node.params.is_object() {
            return Err(VulkanError::Graph(format!(
                "GPU pass {id}: params must be an object"
            )));
        }
        if let Some(params) = node.params.as_object() {
            for (key, value) in params {
                // The project reader validates the version binding. Vulkan
                // consumes the resolved inline source and manifest as usual.
                let custom_metadata = node.module == "gpu.custom"
                    && matches!(
                        key.as_str(),
                        "source_id" | "manifest" | "post_effect_package"
                    );
                if key == "enabled" {
                    if !value.is_boolean() {
                        return Err(VulkanError::Graph(format!(
                            "GPU pass {id}: enabled must be boolean"
                        )));
                    }
                } else if !custom_metadata && !m.parameters.contains(key) {
                    return Err(VulkanError::Graph(format!(
                        "GPU pass {id}: unknown parameter {key}"
                    )));
                }
            }
        }
        for name in &m.parameters {
            if let Some(value) = node.params.get(name) {
                let valid = if let Some(spec) = builtin_scalar(&node.module, name) {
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
        if node.module == TEMPORAL_AA {
            let normals = &incoming[&(id.clone(), "normals".into())];
            let depth = &incoming[&(id.clone(), "depth".into())];
            if normals.0 != depth.0
                || normals.1 != "normals"
                || depth.1 != "depth"
                || !matches!(
                    nodes[&normals.0].module.as_str(),
                    "gpu.forward" | "gpu.gbuffer"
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
        let source = if node.module == "gpu.custom" {
            let key = node
                .params
                .get("source_id")
                .and_then(|v| v.as_str())
                .ok_or(VulkanError::Graph("Custom HLSL needs source_id".into()))?;
            sources
                .get(key)
                .cloned()
                .ok_or_else(|| VulkanError::Graph(format!("HLSL source {key} missing")))?
        } else {
            builtin_source(&node.module).into()
        };
        let dependency_hash = match resource_root {
            Some(root) => crate::compiler::dependency_fingerprint_at(root, &source)?,
            None => 0,
        };
        passes.push(Pass {
            id,
            module: node.module.clone(),
            manifest: m,
            inputs: bindings,
            source,
            dependency_hash,
            params: node.params.clone(),
            clustered_lights: false,
            shadow_atlas: false,
            environment: false,
            reactive_alpha: false,
        });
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
        .filter(|pass| pass.module == TEMPORAL_AA)
        .count()
        > 1
    {
        return Err(VulkanError::Graph(
            "A Vulkan render graph supports one TAA pass".into(),
        ));
    }
    Ok(Plan { passes, output })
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
pub(crate) fn builtin_source(module: &str) -> &'static str {
    match module {
        "gpu.forward" => include_str!("../../../assets/gpu/forward.hlsl"),
        "gpu.gbuffer" => include_str!("../../../assets/gpu/gbuffer.hlsl"),
        "gpu.depth_normal" => include_str!("../../../assets/gpu/depth_normal.hlsl"),
        "gpu.deferred" => include_str!("../../../assets/gpu/deferred.hlsl"),
        "gpu.ssao" => include_str!("../../../assets/gpu/ssao.hlsl"),
        "gpu.tonemap" => include_str!("../../../assets/gpu/tonemap.hlsl"),
        CAMERA_TONEMAP => include_str!("../../../assets/gpu/camera_tonemap.hlsl"),
        BLOOM => include_str!("../../../assets/gpu/bloom.hlsl"),
        AUTO_EXPOSURE => include_str!("../../../assets/gpu/auto_exposure.hlsl"),
        TEMPORAL_AA => include_str!("../../../assets/gpu/taa.hlsl"),
        "gpu.fxaa" => include_str!("../../../assets/gpu/fxaa.hlsl"),
        "gpu.color_encode" => include_str!("../../../assets/gpu/color_encode.hlsl"),
        _ => "",
    }
}
pub fn demo_custom_compute_source() -> String {
    include_str!("../../../assets/gpu/custom_compute.hlsl").into()
}
pub fn demo_custom_raster_source() -> String {
    include_str!("../../../assets/gpu/custom_raster.hlsl").into()
}

pub fn custom_fullscreen_manifest() -> PassManifest {
    let mut manifest = custom_compute_manifest();
    manifest.stage = "raster".into();
    manifest.raster_mode = "fullscreen".into();
    manifest.outputs[0].access = "color_write".into();
    manifest
}
pub fn demo_custom_fullscreen_source() -> String {
    include_str!("../../../assets/gpu/custom_fullscreen.hlsl").into()
}
/// Return the exact shipped HLSL so an installed pass can be converted into an
/// editable Custom instance without changing its resource contract or graph ID.
pub fn builtin_hlsl_source(module: &str) -> Option<&'static str> {
    builtin_manifest(module)
        .filter(|_| !matches!(module, AUTO_EXPOSURE | TEMPORAL_AA))
        .map(|_| builtin_source(module))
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

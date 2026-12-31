//! Built-in shader sources and entry points shared by Vulkan and Player export.

use crate::graph::LightingModel;
use std::sync::LazyLock;

// A production Player does not embed the authoring library. Keep the same
// graph metadata and entry points in both builds.
#[cfg(not(feature = "shader-authoring"))]
macro_rules! asset {
    ($file:literal) => {
        ""
    };
}
#[cfg(feature = "shader-authoring")]
macro_rules! asset {
    ($file:literal) => {
        include_str!(concat!("../../../assets/gpu/", $file))
    };
}

macro_rules! sources {
    ($($name:ident => $file:literal),+ $(,)?) => {
        pub(crate) enum Source { $($name),+ }

        impl Source {
            pub(crate) const fn text(self) -> &'static str {
                match self { $(Self::$name => asset!($file)),+ }
            }
        }
    };
}

sources!(
    Forward => "forward.hlsl",
    GBuffer => "gbuffer.hlsl",
    Deferred => "deferred.hlsl",
    DepthNormal => "depth_normal.hlsl",
    Ssao => "ssao.hlsl",
    Tonemap => "tonemap.hlsl",
    CameraTonemap => "camera_tonemap.hlsl",
    Bloom => "bloom.hlsl",
    AutoExposure => "auto_exposure.hlsl",
    Taa => "taa.hlsl",
    Fxaa => "fxaa.hlsl",
    ColorEncode => "color_encode.hlsl",
    EnvironmentSky => "environment_sky.hlsl",
    Fullscreen => "fullscreen.hlsl",
    ResidentScene => "resident_scene.hlsl",
    SceneCulling => "scene_culling.hlsl",
    HiZ => "hiz.hlsl",
    ShadowDepth => "shadow_depth.hlsl",
    SkinnedShadow => "skinned_shadow.hlsl",
    Skinning => "skinning.hlsl",
    CustomCompute => "custom_compute.hlsl",
    CustomRaster => "custom_raster.hlsl",
    CustomFullscreen => "custom_fullscreen.hlsl",
);

pub(crate) const ENVIRONMENT_PREAMBLE: &str = concat!(
    "#define MODULE_ENGINE_ENVIRONMENT 1\n",
    asset!("environment.hlsli")
);
pub(crate) const LIGHTING_PREAMBLE: &str = concat!(
    "#define MODULE_ENGINE_CLUSTERED_LIGHTS 1\n",
    asset!("cluster_lights.hlsli")
);
pub(crate) const SHADOW_PREAMBLE: &str = concat!(
    "#define MODULE_ENGINE_SHADOW_ATLAS 1\n",
    asset!("shadow_surface.hlsli")
);
pub(crate) fn surface_library(model: LightingModel) -> &'static str {
    const STOCK: &str = asset!("surface_material.hlsli");
    // Older sealed packages and authored includes both use the original header
    // bytes. Assemble the opt-in alternative without mutating that asset.
    static LAMBERT: LazyLock<String> = LazyLock::new(|| {
        const FOLLOWING_FUNCTION: &str = "\nfloat3 ambientSurface(";
        let (material, brdf_and_lighting) = STOCK
            .split_once("\nfloat3 punctualBrdf(")
            .expect("Missing stock punctual BRDF");
        let (_, lighting) = brdf_and_lighting
            .split_once(FOLLOWING_FUNCTION)
            .expect("Missing stock ambient surface");
        let brdf = asset!("surface_brdf_lambert.hlsli");
        format!("{material}{brdf}{FOLLOWING_FUNCTION}{lighting}")
    });
    match model {
        LightingModel::Ggx => STOCK,
        LightingModel::Lambert => &LAMBERT,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Shader<'a> {
    pub program: &'static str,
    pub source: &'a str,
    pub entry: &'a str,
    pub profile: &'static str,
}

impl<'a> Shader<'a> {
    pub(crate) const fn vertex(program: &'static str, source: &'a str, entry: &'a str) -> Self {
        Self {
            program,
            source,
            entry,
            profile: "vs_6_0",
        }
    }

    const fn compute(program: &'static str, source: &'a str, entry: &'a str) -> Self {
        Self {
            program,
            source,
            entry,
            profile: "cs_6_0",
        }
    }
}

pub(crate) const FORWARD_VERTEX: Shader<'static> =
    Shader::vertex("Forward", Source::Forward.text(), "mainVS");
pub(crate) const FULLSCREEN_VERTEX: Shader<'static> =
    Shader::vertex("Fullscreen", Source::Fullscreen.text(), "mainVS");
pub(crate) const RESIDENT_VERTEX: Shader<'static> =
    Shader::vertex("ResidentScene", Source::ResidentScene.text(), "mainVS");
pub(crate) const CULLED_VERTEX: Shader<'static> = Shader::vertex(
    "CulledVertex",
    concat!(
        "#define MODULE_ENGINE_GPU_CULLING 1\n",
        asset!("resident_scene.hlsl")
    ),
    "mainVS",
);

pub(crate) const LIGHT_GRID: Shader<'static> = Shader::compute(
    "LightGrid",
    concat!(
        "#define MODULE_ENGINE_BUILD_LIGHT_GRID 1\n",
        asset!("cluster_lights.hlsli"),
        "\n",
        asset!("cluster_lights.hlsl")
    ),
    "clusterLights",
);

pub(crate) const CLASSIFY: Shader<'static> =
    Shader::compute("SceneCulling", Source::SceneCulling.text(), "classify");
pub(crate) const SCAN: Shader<'static> =
    Shader::compute("SceneCulling", Source::SceneCulling.text(), "scanGroups");
pub(crate) const COMPACT: Shader<'static> =
    Shader::compute("SceneCulling", Source::SceneCulling.text(), "compact");
pub(crate) const OCCLUSION: Shader<'static> = Shader::compute(
    "SceneCulling",
    Source::SceneCulling.text(),
    "classifyOcclusion",
);
pub(crate) const REDUCE_DEPTH: Shader<'static> =
    Shader::compute("HiZ", Source::HiZ.text(), "reduceDepth");
pub(crate) const REDUCE_MIP: Shader<'static> =
    Shader::compute("HiZ", Source::HiZ.text(), "reduceMip");
pub(crate) const SEED_DEPTH: Shader<'static> =
    Shader::vertex("ResidentScene", Source::ResidentScene.text(), "depthVS");
pub(crate) const CULLING: [Shader<'static>; 7] = [
    CLASSIFY,
    SCAN,
    COMPACT,
    OCCLUSION,
    REDUCE_DEPTH,
    REDUCE_MIP,
    SEED_DEPTH,
];

pub(crate) const SKINNING: Shader<'static> =
    Shader::compute("Skinning", Source::Skinning.text(), "skin");
pub(crate) const SKINNED_SHADOW: [Shader<'static>; 1] = [Shader::vertex(
    "SkinnedShadow",
    Source::SkinnedShadow.text(),
    "depthVS",
)];

pub(crate) const SHADOW_OPAQUE: [Shader<'static>; 1] = [Shader::vertex(
    "ShadowDepth",
    Source::ShadowDepth.text(),
    "depthVS",
)];
pub(crate) const SHADOW_MASKED: [Shader<'static>; 2] = [
    Shader::vertex("ShadowDepth", Source::ShadowDepth.text(), "maskVS"),
    Shader {
        program: "ShadowDepth",
        source: Source::ShadowDepth.text(),
        entry: "maskPS",
        profile: "ps_6_0",
    },
];

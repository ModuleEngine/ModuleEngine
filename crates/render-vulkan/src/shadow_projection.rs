use crate::{VulkanError, graph::ShadowPolicy};
use module_engine_core::{LightKind, SceneLight};
use std::collections::BTreeMap;

pub(super) const ATLAS_SIZE: u32 = 4096;
const CASCADES: usize = 4;
const SUN_TILE: u32 = 1024;
const LOCAL_TILE: u32 = 512;
const LOCAL_TILES: usize = 48;
const SUN_DISTANCE: f32 = 80.;
const SHORT_SUN_DISTANCE: f32 = 24.;
const POINT_DIRECTIONS: [[f32; 3]; 6] = [
    [1., 0., 0.],
    [-1., 0., 0.],
    [0., 1., 0.],
    [0., -1., 0.],
    [0., 0., 1.],
    [0., 0., -1.],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tile {
    pub offset: [u32; 2],
    pub size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    pub light: u64,
    pub tile: Tile,
    pub clip: [[f32; 4]; 4],
    pub blend: [f32; 2],
    pub cache_static: bool,
}

pub(super) struct Plan {
    pub views: Vec<View>,
    pub light_views: BTreeMap<u64, usize>,
}

impl Plan {
    pub fn new(
        lights: &[SceneLight],
        camera: &[f32; 32],
        policy: ShadowPolicy,
    ) -> Result<Self, VulkanError> {
        let sun_distance = match policy {
            ShadowPolicy::Standard => SUN_DISTANCE,
            ShadowPolicy::ShortRange => SHORT_SUN_DISTANCE,
        };
        let mut plan = Self {
            views: Vec::new(),
            light_views: BTreeMap::new(),
        };
        let mut sun = false;
        let mut local = 0;
        for light in lights.iter().filter(|light| light.shadows.is_some()) {
            plan.light_views.insert(light.id, plan.views.len());
            match light.kind {
                LightKind::Directional => {
                    if sun {
                        return Err(VulkanError::Resource(
                            "The stock shadow atlas supports one shadow-casting sun".into(),
                        ));
                    }
                    sun = true;
                    plan.views.extend(sun_views(light, camera, sun_distance));
                }
                LightKind::Point | LightKind::Spot => {
                    let directions: &[[f32; 3]] = if light.kind == LightKind::Point {
                        &POINT_DIRECTIONS
                    } else {
                        std::slice::from_ref(&light.direction)
                    };
                    if local + directions.len() > LOCAL_TILES {
                        return Err(VulkanError::Resource(format!(
                            "The stock shadow atlas has {LOCAL_TILES} local tiles"
                        )));
                    }
                    for &direction in directions {
                        plan.views.push(local_view(light, direction, local)?);
                        local += 1;
                    }
                }
            }
        }
        Ok(plan)
    }
}

fn sun_views(light: &SceneLight, camera: &[f32; 32], distance: f32) -> [View; CASCADES] {
    let [eye_x, eye_y, eye_z, near] = camera[0..4].try_into().unwrap();
    let eye = [eye_x, eye_y, eye_z];
    let direction = camera[12..15].try_into().unwrap();
    let aspect = camera[7];
    let focal = camera[15];
    let far = camera[11].min(distance);
    let [right, up, forward] = view_axes(light.direction);
    let mut first = near;
    std::array::from_fn(|index| {
        let ratio = (index + 1) as f32 / CASCADES as f32;
        let log = near * (far / near).powf(ratio);
        let uniform = near + (far - near) * ratio;
        let end = log * 0.75 + uniform * 0.25;
        let overlap = end - (end - first) * 0.12;
        let half_depth = (end - first) * 0.5;
        let center = add(eye, scale(direction, first + half_depth));
        let top = end / focal;
        let width = top * aspect;
        let radius =
            ((half_depth * half_depth + top * top + width * width).sqrt() * 16.).ceil() / 16.;
        let texel = 2. * radius / (SUN_TILE - 4) as f32;
        let x = (dot(center, right) / texel).round() * texel;
        let y = (dot(center, up) / texel).round() * texel;
        let z = dot(center, forward);
        let inv_radius = 1. / (radius + 2. * texel);
        let inv_depth = 1. / (2. * radius + far);
        let offset = [(index % 2) as u32 * SUN_TILE, (index / 2) as u32 * SUN_TILE];
        first = overlap;
        View {
            light: light.id,
            tile: Tile {
                offset,
                size: SUN_TILE,
            },
            clip: [
                row(right, inv_radius, -x),
                row(up, -inv_radius, -y),
                row(forward, inv_depth, radius + far - z),
                [0., 0., 0., 1.],
            ],
            blend: [overlap, end],
            cache_static: light.shadows.unwrap().cache_static,
        }
    })
}

fn local_view(light: &SceneLight, direction: [f32; 3], index: usize) -> Result<View, VulkanError> {
    let far = light.range;
    if !far.is_finite() || far <= 0. {
        return Err(VulkanError::Resource("Invalid local shadow range".into()));
    }
    let near = 0.02_f32.min(far * 0.05);
    let [right, up, forward] = view_axes(direction);
    let half_slope = if light.kind == LightKind::Point {
        1.
    } else {
        let outer = light.outer_angle_cos.clamp(0.001, 0.999_999);
        (1. - outer * outer).sqrt() / outer
    };
    let focal = (1. - 4. / LOCAL_TILE as f32) / half_slope;
    let depth_scale = far / (far - near);
    let eye = light.position;
    // The upper left 4x4 group of local cells is reserved for the sun.
    let square = if index < 16 {
        (index / 4) * 8 + (index % 4) + 4
    } else {
        32 + index - 16
    };
    let offset = [
        (square % 8) as u32 * LOCAL_TILE,
        (square / 8) as u32 * LOCAL_TILE,
    ];
    Ok(View {
        light: light.id,
        tile: Tile {
            offset,
            size: LOCAL_TILE,
        },
        clip: [
            row(right, focal, -dot(eye, right)),
            row(up, -focal, -dot(eye, up)),
            row(forward, depth_scale, -dot(eye, forward) - near),
            row(forward, 1., -dot(eye, forward)),
        ],
        blend: [0.; 2],
        cache_static: light.shadows.unwrap().cache_static,
    })
}

fn row(axis: [f32; 3], scale_factor: f32, offset: f32) -> [f32; 4] {
    [axis[0], axis[1], axis[2], offset].map(|value| value * scale_factor)
}

fn view_axes(direction: [f32; 3]) -> [[f32; 3]; 3] {
    let aim = normalize(direction);
    let upward = if aim[1].abs() > 0.98 {
        [0., 0., 1.]
    } else {
        [0., 1., 0.]
    };
    let right = normalize(cross(aim, upward));
    [right, cross(right, aim), aim]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + b[i])
}

fn scale(a: [f32; 3], amount: f32) -> [f32; 3] {
    a.map(|v| v * amount)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let length = dot(a, a).sqrt();
    if length > 0. && length.is_finite() {
        scale(a, length.recip())
    } else {
        [0., 0., -1.]
    }
}

use crate::VulkanError;
use module_engine_core::{EnvironmentSource, HdrPanorama, SkyParameters};
use std::{
    f32::consts::{PI, TAU},
    sync::OnceLock,
};

pub(super) const CUBE_EDGE: u32 = 128;
pub(super) const CUBE_LEVELS: u32 = 6;
pub(super) const LUT_EDGE: u32 = 128;
const SAMPLES: u32 = 128;

pub(super) struct CubeMip {
    pub edge: u32,
    pub rgba: Vec<[f32; 4]>,
}

pub(super) struct BakedEnvironment {
    pub cube: Vec<CubeMip>,
    pub irradiance: [[f32; 4]; 9],
}

impl BakedEnvironment {
    pub fn new(source: &EnvironmentSource) -> Result<Self, VulkanError> {
        if let EnvironmentSource::Panorama(map) = source
            && (map.width == 0
                || map.height == 0
                || (u64::from(map.width) * u64::from(map.height)) != map.pixels.len() as u64
                || map
                    .pixels
                    .iter()
                    .flatten()
                    .any(|v| !v.is_finite() || *v < 0.))
        {
            return Err(VulkanError::Resource(
                "Malformed linear HDR panorama".into(),
            ));
        }
        let sky = match source {
            EnvironmentSource::PhysicalSky(settings) => Some(Sky::new(*settings)),
            EnvironmentSource::Panorama(_) => None,
        };
        let mut irradiance = [[0.; 4]; 9];
        let base = cube_mip(CUBE_EDGE, |direction, texel_area| {
            let value = match source {
                EnvironmentSource::Panorama(map) => panorama_sample(map, direction),
                EnvironmentSource::PhysicalSky(_) => sky.as_ref().unwrap().radiance(direction),
            };
            let value = value.map(|v| v.min(1_000_000.));
            for (coefficient, basis) in irradiance.iter_mut().zip(sh_basis(direction)) {
                for channel in 0..3 {
                    coefficient[channel] += value[channel] * (basis * texel_area);
                }
            }
            value
        });
        for (band, coefficient) in irradiance.iter_mut().enumerate() {
            let lambert = if band == 0 {
                1.
            } else if band <= 3 {
                2. / 3.
            } else {
                0.25
            };
            for channel in coefficient {
                *channel *= lambert;
            }
        }
        let mut cube = Vec::with_capacity(CUBE_LEVELS as usize);
        cube.push(base);
        for level in 1..CUBE_LEVELS {
            let roughness = level as f32 / (CUBE_LEVELS - 1) as f32;
            let mip = cube_mip(CUBE_EDGE >> level, |normal, _| {
                let tangent = tangent_frame(normal);
                let mut total = [0.; 3];
                let mut weight = 0.;
                for sample in 0..SAMPLES {
                    let half = basis_to_world(importance_ggx(sample, roughness), tangent);
                    let light = add(scale(half, 2. * dot(half, normal)), scale(normal, -1.));
                    let cosine = dot(normal, light).max(0.);
                    if cosine > 0. {
                        total = add(total, scale(cube_sample(&cube[0], light), cosine));
                        weight += cosine;
                    }
                }
                scale(total, weight.max(0.0001).recip())
            });
            cube.push(mip);
        }
        Ok(Self { cube, irradiance })
    }
}

pub(super) fn brdf_lut() -> &'static [[f32; 4]] {
    static LUT: OnceLock<Vec<[f32; 4]>> = OnceLock::new();
    LUT.get_or_init(|| {
        (0..LUT_EDGE * LUT_EDGE)
            .map(|index| {
                let no_v = (index % LUT_EDGE) as f32 / LUT_EDGE as f32 + 0.5 / LUT_EDGE as f32;
                let roughness = (index / LUT_EDGE) as f32 / LUT_EDGE as f32 + 0.5 / LUT_EDGE as f32;
                let view = [(1. - no_v * no_v).sqrt(), 0., no_v];
                let a2 = roughness.powi(4);
                let view_term = (no_v * no_v * (1. - a2) + a2).sqrt();
                let mut scale_f0 = 0.;
                let mut bias_f0 = 0.;
                for sample in 0..SAMPLES {
                    let half = importance_ggx(sample, roughness);
                    let vo_h = dot(view, half).max(0.);
                    let no_l = (2. * vo_h * half[2] - no_v).max(0.);
                    if no_l <= 0. {
                        continue;
                    }
                    let light_term = (no_l * no_l * (1. - a2) + a2).sqrt();
                    let visibility = 0.5 / (no_l * view_term + no_v * light_term).max(1e-6);
                    let weight = visibility * (4. * no_l * vo_h / half[2].max(1e-5));
                    let fresnel = (1. - vo_h).powi(5);
                    scale_f0 += (1. - fresnel) * weight;
                    bias_f0 += fresnel * weight;
                }
                [scale_f0 / SAMPLES as f32, bias_f0 / SAMPLES as f32, 0., 1.]
            })
            .collect()
    })
}

fn cube_mip(edge: u32, mut sample: impl FnMut([f32; 3], f32) -> [f32; 3]) -> CubeMip {
    let mut rgba = Vec::with_capacity((edge * edge * 6) as usize);
    for face in 0..6 {
        for y in 0..edge {
            for x in 0..edge {
                let map = |v: u32| 2. * (v as f32 + 0.5) / edge as f32 - 1.;
                let (u, v) = (map(x), map(y));
                let direction = face_direction(face, u, v);
                let area = 4. / ((edge * edge) as f32 * (1. + u * u + v * v).powf(1.5));
                let [r, g, b] = sample(direction, area);
                rgba.push([r, g, b, 1.]);
            }
        }
    }
    CubeMip { edge, rgba }
}

fn face_direction(face: usize, u: f32, v: f32) -> [f32; 3] {
    // Vulkan cube layer order, with top-left texture coordinates.
    normalize(match face {
        0 => [1., -v, -u],
        1 => [-1., -v, u],
        2 => [u, 1., v],
        3 => [u, -1., -v],
        4 => [u, -v, 1.],
        _ => [-u, -v, -1.],
    })
}

fn cube_sample(cube: &CubeMip, [x, y, z]: [f32; 3]) -> [f32; 3] {
    let [a, b, c] = [x.abs(), y.abs(), z.abs()];
    let (face, u, v, axis) = if a >= b && a >= c {
        if x >= 0. {
            (0, -z, -y, a)
        } else {
            (1, z, -y, a)
        }
    } else if b >= c {
        if y >= 0. { (2, x, z, b) } else { (3, x, -z, b) }
    } else if z >= 0. {
        (4, x, -y, c)
    } else {
        (5, -x, -y, c)
    };
    let x = (u / axis * 0.5 + 0.5) * cube.edge as f32 - 0.5;
    let y = (v / axis * 0.5 + 0.5) * cube.edge as f32 - 0.5;
    bilinear(x, y, |x, y| {
        let edge = cube.edge as i32;
        let pixel =
            (face * edge * edge + y.clamp(0, edge - 1) * edge + x.clamp(0, edge - 1)) as usize;
        let [r, g, b, _] = cube.rgba[pixel];
        [r, g, b]
    })
}

fn panorama_sample(panorama: &HdrPanorama, direction: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = direction;
    let u = 0.5 + z.atan2(x) / TAU;
    let v = y.clamp(-1., 1.).acos() / PI;
    bilinear(
        u * panorama.width as f32 - 0.5,
        v * panorama.height as f32 - 0.5,
        |x, y| {
            let x = x.rem_euclid(panorama.width as i32) as u32;
            let y = y.clamp(0, panorama.height as i32 - 1) as u32;
            panorama.pixels[(y * panorama.width + x) as usize]
        },
    )
}

fn bilinear(x: f32, y: f32, color: impl Fn(i32, i32) -> [f32; 3]) -> [f32; 3] {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - ix as f32, y - iy as f32);
    let lerp = |a, b, t| add(scale(a, 1. - t), scale(b, t));
    lerp(
        lerp(color(ix, iy), color(ix + 1, iy), fx),
        lerp(color(ix, iy + 1), color(ix + 1, iy + 1), fx),
        fy,
    )
}

fn sh_basis([x, y, z]: [f32; 3]) -> [f32; 9] {
    [
        0.282_094_8,
        0.488_602_52 * y,
        0.488_602_52 * z,
        0.488_602_52 * x,
        1.092_548_5 * x * y,
        1.092_548_5 * y * z,
        0.315_391_57 * (3. * z * z - 1.),
        1.092_548_5 * x * z,
        0.546_274_24 * (x * x - y * y),
    ]
}

fn importance_ggx(sample: u32, roughness: f32) -> [f32; 3] {
    let a2 = roughness.powi(4);
    let u = (sample as f32 + 0.5) / SAMPLES as f32;
    let v = sample.reverse_bits() as f32 * (1. / 4294967296.);
    let phi = TAU * u;
    let cosine = ((1. - v) / (1. + (a2 - 1.) * v)).sqrt();
    let sine = (1. - cosine * cosine).sqrt();
    [phi.cos() * sine, phi.sin() * sine, cosine]
}

// Single scattering in an Earth-scale atmosphere. Distances are in km.
const GROUND: f32 = 6360.;
const ATMOSPHERE: f32 = 6440.;
const OBSERVER: [f32; 3] = [0., GROUND + 0.002, 0.];
const RAYLEIGH: [f32; 3] = [0.005_802, 0.013_558, 0.033_1];

struct Sky {
    sun: [f32; 3],
    mie: f32,
}

impl Sky {
    fn new(settings: SkyParameters) -> Self {
        let (elevation, azimuth) = (
            settings.sun_elevation_degrees.to_radians(),
            settings.sun_azimuth_degrees.to_radians(),
        );
        Self {
            sun: [
                elevation.cos() * azimuth.cos(),
                elevation.sin(),
                elevation.cos() * azimuth.sin(),
            ],
            mie: 0.002 * settings.turbidity,
        }
    }

    fn radiance(&self, direction: [f32; 3]) -> [f32; 3] {
        const VIEW_STEPS: u32 = 16;
        const SOLAR_RADIANCE: f32 = 14.;
        let sky_end = boundary(OBSERVER, direction, ATMOSPHERE).unwrap()[1];
        let ground = ground_hit(OBSERVER, direction);
        let end = ground.unwrap_or(sky_end);
        let step = end / VIEW_STEPS as f32;
        let cosine = dot(direction, self.sun).clamp(-1., 1.);
        let phase_r = 3. * (1. + cosine * cosine) / (16. * PI);
        let g: f32 = 0.76;
        let phase_m = (1. - g * g) / (4. * PI * (1. + g * g - 2. * g * cosine).powf(1.5));
        let mut depth = [0.; 2];
        let mut scattering = [0.; 3];
        for index in 0..VIEW_STEPS {
            let point = add(OBSERVER, scale(direction, (index as f32 + 0.5) * step));
            let density = density(point);
            let visible_depth = [
                depth[0] + 0.5 * step * density[0],
                depth[1] + 0.5 * step * density[1],
            ];
            depth = [depth[0] + step * density[0], depth[1] + step * density[1]];
            if ground_hit(point, self.sun).is_some() {
                continue;
            }
            let solar_depth = optical_depth(point, self.sun);
            let attenuation = self.transmittance([
                visible_depth[0] + solar_depth[0],
                visible_depth[1] + solar_depth[1],
            ]);
            for channel in 0..3 {
                let coefficient = density[0] * phase_r * RAYLEIGH[channel]
                    + density[1] * phase_m * self.mie * 0.9;
                scattering[channel] += attenuation[channel] * coefficient * step * SOLAR_RADIANCE;
            }
        }
        if let Some(distance) = ground {
            let point = add(OBSERVER, scale(direction, distance));
            let sun_above = dot(normalize(point), self.sun).max(0.);
            if sun_above > 0. {
                let overhead = optical_depth(point, self.sun);
                let atten = self.transmittance([depth[0] + overhead[0], depth[1] + overhead[1]]);
                let reflected = [0.12, 0.10, 0.08];
                for channel in 0..3 {
                    scattering[channel] += atten[channel] * reflected[channel] * sun_above * 1.5;
                }
            }
        } else {
            // Account for the half-degree solar disc over the footprint of
            // a texel in the source cubemap.
            let disk =
                ((cosine - 0.010_f32.cos()) / (0.004_65_f32.cos() - 0.010_f32.cos())).clamp(0., 1.);
            if disk > 0. {
                let atten = self.transmittance(depth);
                for channel in 0..3 {
                    scattering[channel] += atten[channel] * disk * 160.;
                }
            }
        }
        scattering
    }

    fn transmittance(&self, [rayleigh, mie]: [f32; 2]) -> [f32; 3] {
        RAYLEIGH.map(|beta| (-beta * rayleigh - self.mie * mie).exp())
    }
}

fn boundary(origin: [f32; 3], direction: [f32; 3], radius: f32) -> Option<[f32; 2]> {
    let parallel = dot(origin, direction);
    let discriminant = parallel * parallel + (radius * radius - dot(origin, origin));
    if discriminant < 0. {
        return None;
    }
    let offset = discriminant.sqrt();
    Some([-parallel - offset, -parallel + offset])
}

fn ground_hit(origin: [f32; 3], direction: [f32; 3]) -> Option<f32> {
    let [near, _] = boundary(origin, direction, GROUND)?;
    (near > 0.).then_some(near)
}

fn density(point: [f32; 3]) -> [f32; 2] {
    let altitude = (dot(point, point).sqrt() - GROUND).max(0.);
    [(-altitude / 8.).exp(), (-altitude / 1.2).exp()]
}

fn optical_depth(begin: [f32; 3], towards: [f32; 3]) -> [f32; 2] {
    const STEPS: u32 = 8;
    let end = boundary(begin, towards, ATMOSPHERE).map_or(0., |distances| distances[1].max(0.));
    let step = end / STEPS as f32;
    let mut sum = [0.; 2];
    for index in 0..STEPS {
        let midpoint = add(begin, scale(towards, (index as f32 + 0.5) * step));
        let value = density(midpoint);
        sum[0] += value[0] * step;
        sum[1] += value[1] * step;
    }
    sum
}

fn tangent_frame(normal: [f32; 3]) -> [[f32; 3]; 3] {
    let up = if normal[2].abs() < 0.99 {
        [0., 0., 1.]
    } else {
        [0., 1., 0.]
    };
    let tangent = normalize(cross(up, normal));
    [tangent, cross(normal, tangent), normal]
}

fn basis_to_world([x, y, z]: [f32; 3], [t, b, n]: [[f32; 3]; 3]) -> [f32; 3] {
    add(add(scale(t, x), scale(b, y)), scale(n, z))
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + b[i])
}

fn scale(a: [f32; 3], by: f32) -> [f32; 3] {
    a.map(|value| value * by)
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

fn normalize(vector: [f32; 3]) -> [f32; 3] {
    scale(vector, dot(vector, vector).sqrt().recip())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_sky_integrates_path_length_and_sun_direction() {
        let sky = Sky::new(SkyParameters {
            sun_elevation_degrees: 35.,
            sun_azimuth_degrees: 0.,
            turbidity: 2.,
        });
        let sun = sky.radiance(sky.sun);
        let zenith = sky.radiance([0., 1., 0.]);
        let ground = sky.radiance([0., -1., 0.]);
        assert!(sun[0] > zenith[0] * 10.);
        assert!(zenith[2] > zenith[0]);
        assert_ne!(ground, zenith);
        assert!(
            sun.into_iter()
                .chain(zenith)
                .chain(ground)
                .all(|v| v.is_finite() && v >= 0.)
        );
    }
}

//! Role-aware decoded mip filtering shared by cache baking and Vulkan fallback.
use crate::TextureEncoding;

/// Downsample one validated RGBA8 level. Returns None for zero or malformed extents.
/// Odd dimensions partition every input texel; color is filtered in linear light,
/// alpha-sensitive color is premultiplied, and normal-map XY reconstructs positive Z.
pub fn texture_downsample_rgba8(
    input: &[u8],
    width: u32,
    height: u32,
    encoding: TextureEncoding,
) -> Option<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || input.len() != expected {
        return None;
    }
    let [out_w, out_h] = [(width / 2).max(1), (height / 2).max(1)];
    let decode: [f32; 256] = std::array::from_fn(|i| {
        let v = i as f32 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let quantize = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    let srgb = |v: f32| {
        if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }
    };
    let mut output = Vec::with_capacity((out_w * out_h * 4) as usize);
    for y in 0..out_h {
        for x in 0..out_w {
            let xs = x * width / out_w..(x + 1) * width / out_w;
            let ys = y * height / out_h..(y + 1) * height / out_h;
            let count = xs.len() * ys.len();
            let mut sum = [0.; 4];
            for row in ys {
                for column in xs.clone() {
                    let offset = ((row * width + column) * 4) as usize;
                    let rgba = &input[offset..offset + 4];
                    let alpha = if encoding == TextureEncoding::SrgbOpaque {
                        1.
                    } else {
                        f32::from(rgba[3]) / 255.
                    };
                    let sample = match encoding {
                        TextureEncoding::Srgb | TextureEncoding::SrgbOpaque => [
                            decode[rgba[0] as usize] * alpha,
                            decode[rgba[1] as usize] * alpha,
                            decode[rgba[2] as usize] * alpha,
                            alpha,
                        ],
                        TextureEncoding::Linear => {
                            std::array::from_fn(|i| f32::from(rgba[i]) / 255.)
                        }
                        TextureEncoding::Normal => {
                            let nx = f32::from(rgba[0]) / 127.5 - 1.;
                            let ny = f32::from(rgba[1]) / 127.5 - 1.;
                            [nx, ny, (1. - nx * nx - ny * ny).max(0.).sqrt(), 1.]
                        }
                    };
                    for (sum, value) in sum.iter_mut().zip(sample) {
                        *sum += value;
                    }
                }
            }
            let result = match encoding {
                TextureEncoding::Srgb | TextureEncoding::SrgbOpaque => {
                    let scale = sum[3].max(f32::MIN_POSITIVE).recip();
                    [
                        srgb(sum[0] * scale),
                        srgb(sum[1] * scale),
                        srgb(sum[2] * scale),
                        sum[3] / count as f32,
                    ]
                }
                TextureEncoding::Linear => sum.map(|value| value / count as f32),
                TextureEncoding::Normal => {
                    let n = glam::Vec3::new(sum[0], sum[1], sum[2])
                        .try_normalize()
                        .unwrap_or(glam::Vec3::Z);
                    [n.x * 0.5 + 0.5, n.y * 0.5 + 0.5, n.z * 0.5 + 0.5, 1.]
                }
            };
            output.extend(result.map(quantize));
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn semantic_texture_mip_preserves_alpha_weight_and_opaque_control() {
        let pixels = [
            [255, 0, 0, 255],
            [0, 0, 255, 0],
            [255, 0, 0, 255],
            [0, 255, 0, 128],
        ]
        .concat();
        assert_eq!(
            texture_downsample_rgba8(&pixels, 2, 2, TextureEncoding::Srgb).unwrap(),
            [231, 124, 0, 160]
        );
        assert_eq!(
            texture_downsample_rgba8(&pixels, 2, 2, TextureEncoding::SrgbOpaque).unwrap(),
            [188, 137, 137, 255]
        );
    }
    #[test]
    fn semantic_texture_mip_normalizes_directions_and_covers_odd_extents() {
        let pixels = [
            [242, 128, 184, 255],
            [242, 128, 184, 255],
            [242, 128, 184, 255],
            [13, 128, 184, 255],
        ]
        .concat();
        assert_eq!(
            texture_downsample_rgba8(&pixels, 2, 2, TextureEncoding::Normal).unwrap(),
            [219, 128, 217, 255]
        );
        assert_eq!(
            texture_downsample_rgba8(
                &[0, 0, 0, 0, 127, 127, 127, 127, 255, 255, 255, 255],
                3,
                1,
                TextureEncoding::Linear
            )
            .unwrap(),
            [127; 4]
        );
        assert!(texture_downsample_rgba8(&[], 0, 1, TextureEncoding::Linear).is_none());
        assert!(texture_downsample_rgba8(&[0; 3], 1, 1, TextureEncoding::Linear).is_none());
    }
}

use super::{
    Buffer, DeviceLifetime, Image, VulkanError, VulkanRenderer,
    environment_bake::{BakedEnvironment, CUBE_EDGE, CUBE_LEVELS, LUT_EDGE, brdf_lut},
    transition,
};
use ash::vk;
use module_engine_core::{EnvironmentSource, RenderEnvironment};
use std::sync::Arc;

pub(crate) const CUBE: u32 = 11;
pub(crate) const LUT: u32 = 12;
pub(crate) const SAMPLER: u32 = 13;
pub(crate) const ROWS: u32 = 14;
const FORMAT: vk::Format = vk::Format::R32G32B32A32_SFLOAT;
const SHADER_READ: vk::ImageLayout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;

pub(super) struct Frame {
    source: EnvironmentSource,
    baked: Arc<BakedEnvironment>,
    cube: Image,
    lut: Image,
    sampler: EnvironmentSampler,
    rows: Buffer,
    upload: Option<Upload>,
}

struct EnvironmentSampler {
    raw: vk::Sampler,
    context: Arc<DeviceLifetime>,
}

impl Drop for EnvironmentSampler {
    fn drop(&mut self) {
        // SAFETY: The frame flight retains this sampler until its submissions complete.
        unsafe { self.context.device.destroy_sampler(self.raw, None) };
    }
}

struct Upload {
    buffer: Buffer,
    cube: Vec<vk::BufferImageCopy>,
    lut: vk::BufferImageCopy,
}

impl Frame {
    pub fn prepare(
        renderer: &mut VulkanRenderer,
        reuse: Option<Self>,
        environment: &RenderEnvironment,
    ) -> Result<Self, VulkanError> {
        if !(0. ..=64.).contains(&environment.intensity)
            || !(-180. ..=180.).contains(&environment.rotation_degrees)
        {
            return Err(VulkanError::Resource(
                "Invalid environment strength or rotation".into(),
            ));
        }
        let frame = if let Some(mut frame) =
            reuse.filter(|frame| frame.source.same_source(&environment.source))
        {
            frame.upload = None;
            frame
        } else {
            Self::new(renderer, &environment.source)?
        };
        let mut rows = [[0.; 4]; 10];
        rows[..9].copy_from_slice(&frame.baked.irradiance);
        let rotation = environment.rotation_degrees.to_radians();
        rows[9] = [
            rotation.cos(),
            rotation.sin(),
            environment.intensity,
            (CUBE_LEVELS - 1) as f32,
        ];
        // SAFETY: The input is separate, sized for the row buffer, and this slot has retired.
        unsafe {
            frame
                .rows
                .memory
                .as_ref()
                .unwrap()
                .access(frame.rows.size, |mapped| {
                    std::ptr::copy_nonoverlapping(
                        rows.as_ptr().cast::<u8>(),
                        mapped,
                        size_of::<[[f32; 4]; 10]>(),
                    );
                })?;
        }
        Ok(frame)
    }

    fn new(renderer: &mut VulkanRenderer, source: &EnvironmentSource) -> Result<Self, VulkanError> {
        let features = vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
            | vk::FormatFeatureFlags::TRANSFER_DST;
        // SAFETY: The query uses a known format on the selected, live Vulkan adapter.
        let reported = unsafe {
            renderer
                .instance
                .get_physical_device_format_properties(renderer.physical, FORMAT)
        };
        if !reported.optimal_tiling_features.contains(features) {
            return Err(VulkanError::FormatSupport {
                adapter: renderer.name.clone(),
                format: FORMAT,
                required: features,
            });
        }
        let baked = match renderer.baked_environment.as_ref() {
            Some((previous, data)) if previous.same_source(source) => data.clone(),
            _ => {
                let data = Arc::new(BakedEnvironment::new(source)?);
                renderer.baked_environment = Some((source.clone(), data.clone()));
                data
            }
        };
        let cube = sampled_image(renderer, CUBE_EDGE, CUBE_LEVELS, true)?;
        let lut = sampled_image(renderer, LUT_EDGE, 1, false)?;
        let create = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .max_lod((CUBE_LEVELS - 1) as f32);
        // SAFETY: This sampler uses only core linear filters already checked for the two formats.
        let raw = unsafe { renderer.device.create_sampler(&create, None) }
            .map_err(VulkanError::api("create the environment sampler"))?;
        let sampler = EnvironmentSampler {
            raw,
            context: renderer.context.clone(),
        };
        let lut_data = brdf_lut();
        let mut offset = 0;
        let mut regions = Vec::new();
        for (level, mip) in baked.cube.iter().enumerate() {
            regions.push(copy_region(offset, mip.edge, level as u32, 6));
            offset += std::mem::size_of_val(mip.rgba.as_slice()) as u64;
        }
        let lut_copy = copy_region(offset, LUT_EDGE, 0, 1);
        let buffer = renderer.buffer(
            offset + std::mem::size_of_val(lut_data) as u64,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        // SAFETY: The fresh mapped buffer fits exactly the disjoint mip and LUT ranges.
        unsafe {
            buffer
                .memory
                .as_ref()
                .unwrap()
                .access(buffer.size, |mapped| {
                    for (mip, region) in baked.cube.iter().zip(&regions) {
                        std::ptr::copy_nonoverlapping(
                            mip.rgba.as_ptr().cast::<u8>(),
                            mapped.add(region.buffer_offset as usize),
                            std::mem::size_of_val(mip.rgba.as_slice()),
                        );
                    }
                    std::ptr::copy_nonoverlapping(
                        lut_data.as_ptr().cast::<u8>(),
                        mapped.add(offset as usize),
                        std::mem::size_of_val(lut_data),
                    );
                })?;
        }
        let rows = renderer.buffer(
            size_of::<[[f32; 4]; 10]>() as u64,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        Ok(Self {
            source: source.clone(),
            baked,
            cube,
            lut,
            sampler,
            rows,
            upload: Some(Upload {
                buffer,
                cube: regions,
                lut: lut_copy,
            }),
        })
    }

    pub fn image_infos(&self) -> [vk::DescriptorImageInfo; 3] {
        [
            vk::DescriptorImageInfo::default()
                .image_layout(SHADER_READ)
                .image_view(self.cube.view),
            vk::DescriptorImageInfo::default()
                .image_layout(SHADER_READ)
                .image_view(self.lut.view),
            vk::DescriptorImageInfo::default().sampler(self.sampler.raw),
        ]
    }

    pub fn rows_info(&self) -> vk::DescriptorBufferInfo {
        vk::DescriptorBufferInfo::default()
            .buffer(self.rows.buffer)
            .range(self.rows.size)
    }

    pub fn record(&mut self, device: &ash::Device, command: vk::CommandBuffer) {
        let Some(upload) = &self.upload else {
            return;
        };
        for (image, copies) in [
            (&mut self.cube, upload.cube.as_slice()),
            (&mut self.lut, std::slice::from_ref(&upload.lut)),
        ] {
            transition(
                device,
                command,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_WRITE,
            );
            // SAFETY: All layers and mips are in transfer layout and the retained ranges fit.
            unsafe {
                device.cmd_copy_buffer_to_image(
                    command,
                    upload.buffer.buffer,
                    image.image,
                    image.layout,
                    copies,
                );
            }
            transition(
                device,
                command,
                image,
                SHADER_READ,
                vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::AccessFlags::SHADER_READ,
            );
        }
    }
}

fn sampled_image(
    renderer: &VulkanRenderer,
    edge: u32,
    levels: u32,
    cube: bool,
) -> Result<Image, VulkanError> {
    let flags = if cube {
        vk::ImageCreateFlags::CUBE_COMPATIBLE
    } else {
        vk::ImageCreateFlags::empty()
    };
    renderer.allocate_image(
        &vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(vk::ImageType::TYPE_2D)
            .format(FORMAT)
            .extent(vk::Extent3D {
                width: edge,
                height: edge,
                depth: 1,
            })
            .mip_levels(levels)
            .array_layers(if cube { 6 } else { 1 })
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST),
        vk::ImageAspectFlags::COLOR,
    )
}

fn copy_region(offset: u64, edge: u32, level: u32, layers: u32) -> vk::BufferImageCopy {
    vk::BufferImageCopy::default()
        .buffer_offset(offset)
        .image_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .mip_level(level)
                .layer_count(layers),
        )
        .image_extent(vk::Extent3D {
            width: edge,
            height: edge,
            depth: 1,
        })
}

use super::{
    Buffer, DeviceLifetime, Image, OwnedShaderModule, VulkanError, VulkanRenderer,
    culling::Layout,
    geometry,
    shadow_projection::{ATLAS_SIZE, Plan, View},
    transition,
};
use ash::vk;
use module_engine_core::{AlphaMode, SceneSnapshot, transform_point};
use std::{ffi::CString, sync::Arc};

const SOURCE: &str = include_str!("../../../assets/gpu/shadow_depth.hlsl");
pub(crate) const SHADERS: [(&str, &str, &str); 3] = [
    (SOURCE, "depthVS", "vs_6_0"),
    (SOURCE, "maskVS", "vs_6_0"),
    (SOURCE, "maskPS", "ps_6_0"),
];
pub(crate) const SHADOW_BINDING: u32 = 10;
const FORMAT: vk::Format = vk::Format::D32_SFLOAT;
const VERTEX: vk::ShaderStageFlags = vk::ShaderStageFlags::VERTEX;
const FRAGMENT: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;
const SHADER_READ: vk::ImageLayout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;

pub(super) struct Pipelines {
    depth: Layout,
    mask: Layout,
    opaque: vk::Pipeline,
    masked: vk::Pipeline,
    _context: Arc<DeviceLifetime>,
}

impl Pipelines {
    pub fn new(renderer: &VulkanRenderer) -> Result<Self, VulkanError> {
        let mut depth = Layout::new(&renderer.device, &[], VERTEX, 64)?;
        let mut mask = Layout::new(
            &renderer.device,
            &[(0, vk::DescriptorType::SAMPLED_IMAGE)],
            VERTEX | FRAGMENT,
            64,
        )?;
        let opaque = depth_pipeline(renderer, &mut depth, &SHADERS[..1], 12)?;
        let masked = depth_pipeline(renderer, &mut mask, &SHADERS[1..], 44)?;
        Ok(Self {
            depth,
            mask,
            opaque,
            masked,
            _context: renderer.context.clone(),
        })
    }
}

fn depth_pipeline(
    renderer: &VulkanRenderer,
    layout: &mut Layout,
    shaders: &[(&str, &str, &str)],
    stride: u32,
) -> Result<vk::Pipeline, VulkanError> {
    let device = &renderer.device;
    let modules = shaders
        .iter()
        .map(|&(source, entry, profile)| {
            let shader = crate::compile_hlsl_at(&renderer.resource_root, source, entry, profile)?;
            // SAFETY: The shader code lives through creation and the wrapper destroys its module.
            let module = unsafe {
                device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(&shader.words),
                    None,
                )
            }
            .map_err(VulkanError::api("create shadow shader module"))?;
            Ok::<_, VulkanError>((
                OwnedShaderModule(device, module),
                CString::new(entry).unwrap(),
                profile,
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let stages: Vec<_> = modules
        .iter()
        .map(|(module, entry, profile)| {
            vk::PipelineShaderStageCreateInfo::default()
                .stage(if *profile == "vs_6_0" {
                    VERTEX
                } else {
                    FRAGMENT
                })
                .module(module.1)
                .name(entry)
        })
        .collect();
    let binding = [vk::VertexInputBindingDescription {
        binding: 0,
        stride,
        input_rate: vk::VertexInputRate::VERTEX,
    }];
    let attributes = [
        (vk::Format::R32G32B32_SFLOAT, 0),
        (vk::Format::R32G32_SFLOAT, 12),
        (vk::Format::R32G32B32A32_SFLOAT, 20),
        (vk::Format::R32G32_SFLOAT, 36),
    ]
    .into_iter()
    .enumerate()
    .map(
        |(i, (format, offset))| vk::VertexInputAttributeDescription {
            location: i as u32,
            binding: 0,
            format,
            offset,
        },
    )
    .collect::<Vec<_>>();
    let vertices = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&binding)
        .vertex_attribute_descriptions(if shaders.len() == 1 {
            &attributes[..1]
        } else {
            &attributes
        });
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .depth_bias_enable(true)
        .depth_bias_constant_factor(1.5)
        .depth_bias_slope_factor(2.0)
        .line_width(1.0);
    let samples = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let depth = vk::PipelineDepthStencilStateCreateInfo::default()
        .depth_test_enable(true)
        .depth_write_enable(true)
        .depth_compare_op(vk::CompareOp::LESS);
    let dynamic = vk::PipelineDynamicStateCreateInfo::default()
        .dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
    let mut rendering = vk::PipelineRenderingCreateInfo::default().depth_attachment_format(FORMAT);
    let pipeline = vk::GraphicsPipelineCreateInfo::default()
        .push_next(&mut rendering)
        .layout(layout.raw)
        .stages(&stages)
        .vertex_input_state(&vertices)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&samples)
        .depth_stencil_state(&depth)
        .dynamic_state(&dynamic);
    // SAFETY: All descriptions and shader modules stay live through creation. Layout owns results.
    layout.keep_pipeline(unsafe {
        device.create_graphics_pipelines(vk::PipelineCache::null(), &[pipeline], None)
    })
}

struct Casters {
    geometry: Buffer,
    opaque: u32,
    masked: u32,
    mask_offset: u64,
    vertex_bytes: u64,
    alpha: Option<(Image, vk::Extent3D)>,
    staging: Option<Buffer>,
}

impl Casters {
    fn new(renderer: &VulkanRenderer, scene: &SceneSnapshot) -> Result<Self, VulkanError> {
        let mut opaque = Vec::new();
        let mut masked = Vec::new();
        let mode = |item: &module_engine_core::RenderItem| {
            item.material
                .pbr
                .as_ref()
                .map_or(AlphaMode::Opaque, |pbr| pbr.alpha_mode)
        };
        let mask_items = scene
            .items
            .iter()
            .filter(|item| mode(item) == AlphaMode::Mask);
        let atlas = if mask_items.clone().next().is_some() {
            Some(geometry::pack_texture_atlas(mask_items.filter_map(
                |item| item.material.base_color_texture.as_ref(),
            ))?)
        } else {
            None
        };
        for item in &scene.items {
            let mode = mode(item);
            if mode == AlphaMode::Blend {
                continue;
            }
            let surface = item.material.pbr.as_ref();
            let alpha = item.material.base_color[3] * (item.color[3] as f32 / 255.);
            let cutoff = surface.map_or(0., |pbr| pbr.alpha_cutoff);
            let rect = if mode == AlphaMode::Mask {
                let rects = &atlas.as_ref().unwrap().rects;
                let key = item
                    .material
                    .base_color_texture
                    .as_ref()
                    .map_or(0, |t| Arc::as_ptr(t) as usize);
                rects[&key]
            } else {
                [0.; 4]
            };
            for triangle in &item.mesh.triangles {
                let points = triangle.map(|index| {
                    item.mesh
                        .vertices
                        .get(index)
                        .map(|point| transform_point(item.model, *point))
                });
                let [Some(a), Some(b), Some(c)] = points else {
                    continue;
                };
                if !a.into_iter().chain(b).chain(c).all(f32::is_finite) {
                    continue;
                }
                if mode == AlphaMode::Mask {
                    for (&index, [x, y, z]) in triangle.iter().zip([a, b, c]) {
                        let [u, v] = item.mesh.texcoords.get(index).copied().unwrap_or([0.; 2]);
                        let [rx, ry, rw, rh] = rect;
                        masked.push([x, y, z, u, v, rx, ry, rw, rh, alpha, cutoff]);
                    }
                } else {
                    opaque.extend([a, b, c]);
                }
            }
        }
        let count = |n| u32::try_from(n).map_err(|_| VulkanError::SceneBufferLimit);
        let mask_offset = std::mem::size_of_val(opaque.as_slice());
        let vertex_bytes = mask_offset + std::mem::size_of_val(masked.as_slice());
        let alpha = if let Some(atlas) = &atlas {
            let extent = vk::Extent3D {
                width: atlas.width,
                height: atlas.height,
                depth: 1,
            };
            let image =
                renderer.image(atlas.width, atlas.height, vk::Format::R8G8B8A8_UNORM, false)?;
            Some((image, extent))
        } else {
            None
        };
        let staging = renderer.buffer(
            (vertex_bytes + atlas.as_ref().map_or(0, |atlas| atlas.rgba.len())) as u64,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        // SAFETY: The private host buffer fits both vertex batches followed by the alpha texture.
        unsafe {
            staging
                .memory
                .as_ref()
                .unwrap()
                .access(staging.size, |mapped| {
                    std::ptr::copy_nonoverlapping(
                        opaque.as_ptr().cast::<u8>(),
                        mapped,
                        mask_offset,
                    );
                    std::ptr::copy_nonoverlapping(
                        masked.as_ptr().cast::<u8>(),
                        mapped.add(mask_offset),
                        vertex_bytes - mask_offset,
                    );
                    if let Some(atlas) = &atlas {
                        std::ptr::copy_nonoverlapping(
                            atlas.rgba.as_ptr(),
                            mapped.add(vertex_bytes),
                            atlas.rgba.len(),
                        );
                    }
                })?;
        }
        Ok(Self {
            geometry: renderer
                .device_buffer(vertex_bytes as u64, vk::BufferUsageFlags::VERTEX_BUFFER)?,
            opaque: count(opaque.len())?,
            masked: count(masked.len())?,
            mask_offset: mask_offset as u64,
            vertex_bytes: vertex_bytes as u64,
            alpha,
            staging: Some(staging),
        })
    }

    fn upload(&mut self, device: &ash::Device, command: vk::CommandBuffer) {
        let Some(staging) = &self.staging else {
            return;
        };
        if self.vertex_bytes != 0 {
            // SAFETY: Both retained buffers fit the copy. The barrier makes writes visible to vertex fetch.
            unsafe {
                device.cmd_copy_buffer(
                    command,
                    staging.buffer,
                    self.geometry.buffer,
                    &[vk::BufferCopy::default().size(self.vertex_bytes)],
                );
                device.cmd_pipeline_barrier(
                    command,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::VERTEX_INPUT,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[vk::BufferMemoryBarrier::default()
                        .buffer(self.geometry.buffer)
                        .size(self.vertex_bytes)
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(vk::AccessFlags::VERTEX_ATTRIBUTE_READ)],
                    &[],
                );
            }
        }
        if let Some((image, extent)) = &mut self.alpha {
            transition(
                device,
                command,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_WRITE,
            );
            let region = vk::BufferImageCopy::default()
                .buffer_offset(self.vertex_bytes)
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(*extent);
            // SAFETY: The alpha data fits the copy range and the image is in transfer layout.
            unsafe {
                device.cmd_copy_buffer_to_image(
                    command,
                    staging.buffer,
                    image.image,
                    image.layout,
                    &[region],
                );
            }
            transition(
                device,
                command,
                image,
                SHADER_READ,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::SHADER_READ,
            );
        }
    }
}

pub(super) struct Frame {
    atlas: Image,
    casters: Casters,
    scene_key: Option<(u64, u64)>,
    views: Vec<View>,
    redraw: Vec<bool>,
}

impl Frame {
    pub fn prepare(
        renderer: &VulkanRenderer,
        reusable: Option<Self>,
        scene: &SceneSnapshot,
        scene_key: Option<(u64, u64)>,
        plan: Plan,
    ) -> Result<Self, VulkanError> {
        if let Some(mut frame) = reusable {
            let same_casters = scene_key.is_some() && scene_key == frame.scene_key;
            if same_casters {
                // A reused slot has retired its previous upload.
                frame.casters.staging = None;
            } else {
                frame.casters = Casters::new(renderer, scene)?;
            }
            frame.redraw = plan
                .views
                .iter()
                .enumerate()
                .map(|(index, view)| {
                    !same_casters || !view.cache_static || frame.views.get(index) != Some(view)
                })
                .collect();
            frame.scene_key = scene_key;
            frame.views = plan.views;
            return Ok(frame);
        }
        let atlas = renderer.allocate_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(FORMAT)
                .extent(vk::Extent3D {
                    width: ATLAS_SIZE,
                    height: ATLAS_SIZE,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(
                    vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                ),
            vk::ImageAspectFlags::DEPTH,
        )?;
        let redraw = vec![true; plan.views.len()];
        Ok(Self {
            atlas,
            casters: Casters::new(renderer, scene)?,
            scene_key,
            views: plan.views,
            redraw,
        })
    }

    pub fn redrawn_views(&self) -> usize {
        self.redraw.iter().filter(|&&dirty| dirty).count()
    }

    pub fn view_count(&self) -> usize {
        self.views.len()
    }

    pub fn descriptor(&self) -> vk::DescriptorImageInfo {
        vk::DescriptorImageInfo::default()
            .image_layout(SHADER_READ)
            .image_view(self.atlas.view)
    }

    pub fn record(
        &mut self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        pool: vk::DescriptorPool,
        pipelines: &Pipelines,
    ) -> Result<(), VulkanError> {
        if !self.redraw.contains(&true) {
            return Ok(());
        }
        self.casters.upload(device, command);
        transition(
            device,
            command,
            &mut self.atlas,
            vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
            vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
        );
        let depth = vk::RenderingAttachmentInfo::default()
            .image_view(self.atlas.view)
            .image_layout(self.atlas.layout)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.,
                    stencil: 0,
                },
            });
        // SAFETY: The slot uniquely owns the pool, atlas, caster geometry and alpha texture.
        // All rendering tiles are disjoint and fit the atlas. Bound layouts match the pipelines.
        unsafe {
            let alpha_set = if self.casters.masked != 0 {
                let (image, _) = self.casters.alpha.as_ref().unwrap();
                let set = device
                    .allocate_descriptor_sets(
                        &vk::DescriptorSetAllocateInfo::default()
                            .descriptor_pool(pool)
                            .set_layouts(&[pipelines.mask.set]),
                    )
                    .map_err(VulkanError::api("allocate shadow mask descriptor"))?[0];
                let info = [vk::DescriptorImageInfo::default()
                    .image_view(image.view)
                    .image_layout(SHADER_READ)];
                device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&info)],
                    &[],
                );
                Some(set)
            } else {
                None
            };
            let bind = vk::PipelineBindPoint::GRAPHICS;
            for (view, &dirty) in self.views.iter().zip(&self.redraw) {
                if !dirty {
                    continue;
                }
                let [x, y] = view.tile.offset;
                let size = view.tile.size;
                let rect = vk::Rect2D {
                    offset: vk::Offset2D {
                        x: x as i32,
                        y: y as i32,
                    },
                    extent: vk::Extent2D {
                        width: size,
                        height: size,
                    },
                };
                let viewport = vk::Viewport {
                    x: x as f32,
                    y: y as f32,
                    width: size as f32,
                    height: size as f32,
                    min_depth: 0.,
                    max_depth: 1.,
                };
                let push = view
                    .clip
                    .as_flattened()
                    .iter()
                    .flat_map(|v| v.to_ne_bytes())
                    .collect::<Vec<_>>();
                device.cmd_begin_rendering(
                    command,
                    &vk::RenderingInfo::default()
                        .render_area(rect)
                        .layer_count(1)
                        .depth_attachment(&depth),
                );
                device.cmd_set_viewport(command, 0, &[viewport]);
                device.cmd_set_scissor(command, 0, &[rect]);
                if self.casters.opaque != 0 {
                    device.cmd_bind_pipeline(command, bind, pipelines.opaque);
                    device.cmd_push_constants(command, pipelines.depth.raw, VERTEX, 0, &push);
                    device.cmd_bind_vertex_buffers(
                        command,
                        0,
                        &[self.casters.geometry.buffer],
                        &[0],
                    );
                    device.cmd_draw(command, self.casters.opaque, 1, 0, 0);
                }
                if let Some(set) = alpha_set {
                    device.cmd_bind_pipeline(command, bind, pipelines.masked);
                    device.cmd_bind_descriptor_sets(
                        command,
                        bind,
                        pipelines.mask.raw,
                        0,
                        &[set],
                        &[],
                    );
                    device.cmd_push_constants(
                        command,
                        pipelines.mask.raw,
                        VERTEX | FRAGMENT,
                        0,
                        &push,
                    );
                    device.cmd_bind_vertex_buffers(
                        command,
                        0,
                        &[self.casters.geometry.buffer],
                        &[self.casters.mask_offset],
                    );
                    device.cmd_draw(command, self.casters.masked, 1, 0, 0);
                }
                device.cmd_end_rendering(command);
            }
        }
        transition(
            device,
            command,
            &mut self.atlas,
            SHADER_READ,
            vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::AccessFlags::SHADER_READ,
        );
        Ok(())
    }
}

use super::{
    Buffer, DeviceLifetime, Image, OwnedShaderModule, ResidentScene, VulkanError, VulkanRenderer,
    culling::{Layout, descriptors},
    geometry,
    resident::SceneUpload,
    shadow_projection::{ATLAS_SIZE, Plan, View},
    transition,
};
use crate::shader_library::{SHADOW_MASKED, SHADOW_OPAQUE, SKINNED_SHADOW, Shader};
use ash::vk;
use module_engine_core::{AlphaMode, RenderItem, SceneSnapshot, TextureImage, transform_point};
use std::{ffi::CString, sync::Arc};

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
        let opaque = depth_pipeline(renderer, &mut depth, &SHADOW_OPAQUE, 12)?;
        let masked = depth_pipeline(renderer, &mut mask, &SHADOW_MASKED, 44)?;
        Ok(Self {
            depth,
            mask,
            opaque,
            masked,
            _context: renderer.context.clone(),
        })
    }
}

pub(super) struct SkinnedPipeline {
    layout: Layout,
    raw: vk::Pipeline,
}

impl SkinnedPipeline {
    pub fn new(renderer: &VulkanRenderer) -> Result<Self, VulkanError> {
        let storage = vk::DescriptorType::STORAGE_BUFFER;
        let mut layout = Layout::new(&renderer.device, &[(0, storage), (1, storage)], VERTEX, 64)?;
        let raw = depth_pipeline(renderer, &mut layout, &SKINNED_SHADOW, 0)?;
        Ok(Self { layout, raw })
    }
}

fn depth_pipeline(
    renderer: &VulkanRenderer,
    layout: &mut Layout,
    shaders: &[Shader<'_>],
    stride: u32,
) -> Result<vk::Pipeline, VulkanError> {
    let device = &renderer.device;
    let modules = shaders
        .iter()
        .map(
            |&Shader {
                 source,
                 entry,
                 profile,
             }| {
                let shader =
                    crate::compile_hlsl_at(&renderer.resource_root, source, entry, profile)?;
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
            },
        )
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
    let vertices = if stride == 0 {
        vk::PipelineVertexInputStateCreateInfo::default()
    } else {
        vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&binding)
            .vertex_attribute_descriptions(if shaders.len() == 1 {
                &attributes[..1]
            } else {
                &attributes
            })
    };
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

fn alpha_mode(item: &RenderItem) -> AlphaMode {
    item.material
        .pbr
        .as_ref()
        .map_or(AlphaMode::Opaque, |pbr| pbr.alpha_mode)
}

#[derive(Default)]
struct CasterVertices {
    opaque: Vec<[f32; 3]>,
    masked: Vec<[f32; 11]>,
}

impl CasterVertices {
    fn bytes(&self, mode: AlphaMode) -> u64 {
        match mode {
            AlphaMode::Opaque => std::mem::size_of_val(self.opaque.as_slice()) as u64,
            AlphaMode::Mask => std::mem::size_of_val(self.masked.as_slice()) as u64,
            AlphaMode::Blend => 0,
        }
    }

    fn append(&mut self, item: &RenderItem, mode: AlphaMode, rect: [f32; 4]) {
        if mode == AlphaMode::Blend {
            return;
        }
        let surface = item.material.pbr.as_ref();
        let alpha = item.material.base_color[3] * (item.color[3] as f32 / 255.);
        let cutoff = surface.map_or(0., |pbr| pbr.alpha_cutoff);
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
                    self.masked
                        .push([x, y, z, u, v, rx, ry, rw, rh, alpha, cutoff]);
                }
            } else {
                self.opaque.extend([a, b, c]);
            }
        }
    }

    fn stage(
        &self,
        renderer: &VulkanRenderer,
        pixels: &[u8],
    ) -> Result<Option<Buffer>, VulkanError> {
        let opaque = self.bytes(AlphaMode::Opaque) as usize;
        let masked = self.bytes(AlphaMode::Mask) as usize;
        let size = opaque + masked + pixels.len();
        if size == 0 {
            return Ok(None);
        }
        let staging = renderer.buffer(size as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
        // SAFETY: The private staging allocation fits all three disjoint slices.
        unsafe {
            staging
                .memory
                .as_ref()
                .unwrap()
                .access(staging.size, |mapped| {
                    std::ptr::copy_nonoverlapping(
                        self.opaque.as_ptr().cast::<u8>(),
                        mapped,
                        opaque,
                    );
                    std::ptr::copy_nonoverlapping(
                        self.masked.as_ptr().cast::<u8>(),
                        mapped.add(opaque),
                        masked,
                    );
                    std::ptr::copy_nonoverlapping(
                        pixels.as_ptr(),
                        mapped.add(opaque + masked),
                        pixels.len(),
                    );
                })?;
        }
        Ok(Some(staging))
    }
}

struct CasterRange {
    id: u64,
    revision: u64,
    mode: AlphaMode,
    offset: u64,
    size: u64,
    rect: [f32; 4],
    mask_texture: Option<Arc<TextureImage>>,
}

struct Casters {
    geometry: Buffer,
    opaque: u32,
    masked: u32,
    mask_offset: u64,
    alpha: Option<(Image, vk::Extent3D)>,
    alpha_upload_offset: Option<u64>,
    ranges: Vec<CasterRange>,
    staging: Option<Buffer>,
    copies: Vec<vk::BufferCopy>,
}

impl Casters {
    fn new(
        renderer: &VulkanRenderer,
        scene: &SceneSnapshot,
        source: Option<&ResidentScene>,
    ) -> Result<Self, VulkanError> {
        let mut vertices = CasterVertices::default();
        let mask_items = scene
            .items
            .iter()
            .filter(|item| alpha_mode(item) == AlphaMode::Mask);
        let atlas = if mask_items.clone().next().is_some() {
            Some(geometry::pack_texture_atlas(mask_items.filter_map(
                |item| item.material.base_color_texture.as_ref(),
            ))?)
        } else {
            None
        };
        let mut ranges = Vec::new();
        for item in &scene.items {
            let mode = alpha_mode(item);
            let mask_texture = (mode == AlphaMode::Mask)
                .then_some(item.material.base_color_texture.as_ref())
                .flatten();
            let rect = if mode == AlphaMode::Mask {
                let key = mask_texture.map_or(0, |t| Arc::as_ptr(t) as usize);
                atlas.as_ref().unwrap().rects[&key]
            } else {
                [0.; 4]
            };
            let offset = vertices.bytes(mode);
            vertices.append(item, mode, rect);
            if let Some(source) = source {
                ranges.push(CasterRange {
                    id: item.id,
                    revision: source.caster_revision(item.id),
                    mode,
                    offset,
                    size: vertices.bytes(mode) - offset,
                    rect,
                    mask_texture: mask_texture.cloned(),
                });
            }
        }
        let mask_offset = vertices.bytes(AlphaMode::Opaque);
        let vertex_bytes = mask_offset + vertices.bytes(AlphaMode::Mask);
        let count = |n| u32::try_from(n).map_err(|_| VulkanError::SceneBufferLimit);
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
        let staging =
            vertices.stage(renderer, atlas.as_ref().map_or(&[], |a| a.rgba.as_slice()))?;
        Ok(Self {
            geometry: renderer.device_buffer(vertex_bytes, vk::BufferUsageFlags::VERTEX_BUFFER)?,
            opaque: count(vertices.opaque.len())?,
            masked: count(vertices.masked.len())?,
            mask_offset,
            alpha,
            alpha_upload_offset: atlas.as_ref().map(|_| vertex_bytes),
            ranges,
            staging,
            copies: if vertex_bytes == 0 {
                Vec::new()
            } else {
                vec![vk::BufferCopy::default().size(vertex_bytes)]
            },
        })
    }

    /// Patch compatible ranges only after the slot's previous GPU use has retired.
    /// A change to ownership, packed lengths or mask layout requires fresh storage.
    fn update_ranges(
        &mut self,
        renderer: &VulkanRenderer,
        scene: &SceneSnapshot,
        source: &ResidentScene,
    ) -> Result<bool, VulkanError> {
        if self.ranges.len() != scene.items.len() {
            return Ok(false);
        }
        let mut vertices = CasterVertices::default();
        let mut opaque_copies = Vec::new();
        let mut masked_copies = Vec::new();
        for (item, range) in scene.items.iter().zip(&self.ranges) {
            if item.id != range.id {
                return Ok(false);
            }
            if range.revision == source.caster_revision(item.id) {
                continue;
            }
            let mode = alpha_mode(item);
            if mode != range.mode
                || mode == AlphaMode::Mask
                    && range.mask_texture.as_ref().map(Arc::as_ptr)
                        != item.material.base_color_texture.as_ref().map(Arc::as_ptr)
            {
                return Ok(false);
            }
            let start = vertices.bytes(mode);
            vertices.append(item, mode, range.rect);
            if vertices.bytes(mode) - start != range.size {
                return Ok(false);
            }
            if range.size != 0 {
                let region = vk::BufferCopy::default()
                    .src_offset(start)
                    .dst_offset(range.offset)
                    .size(range.size);
                if mode == AlphaMode::Mask {
                    masked_copies.push(region);
                } else {
                    opaque_copies.push(region);
                }
            }
        }
        for region in &mut masked_copies {
            region.src_offset += vertices.bytes(AlphaMode::Opaque);
            region.dst_offset += self.mask_offset;
        }
        opaque_copies.extend(masked_copies);
        self.staging = vertices.stage(renderer, &[])?;
        self.copies = opaque_copies;
        self.alpha_upload_offset = None;
        for range in &mut self.ranges {
            range.revision = source.caster_revision(range.id);
        }
        Ok(true)
    }

    fn upload(&mut self, device: &ash::Device, command: vk::CommandBuffer) {
        let Some(staging) = &self.staging else {
            return;
        };
        if !self.copies.is_empty() {
            // SAFETY: Each source and destination range fits its slot-owned buffer.
            // The barrier makes all updated ranges visible to subsequent vertex fetch.
            unsafe {
                device.cmd_copy_buffer(command, staging.buffer, self.geometry.buffer, &self.copies);
                device.cmd_pipeline_barrier(
                    command,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::VERTEX_INPUT,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[vk::BufferMemoryBarrier::default()
                        .buffer(self.geometry.buffer)
                        .size(self.geometry.size)
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(vk::AccessFlags::VERTEX_ATTRIBUTE_READ)],
                    &[],
                );
            }
        }

        if let Some(((image, extent), offset)) = self.alpha.as_mut().zip(self.alpha_upload_offset) {
            transition(
                device,
                command,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_WRITE,
            );
            let region = vk::BufferImageCopy::default()
                .buffer_offset(offset)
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
    scene_key: Option<(u64, u64, bool)>,
    views: Vec<View>,
    redraw: Vec<bool>,
}

impl Frame {
    pub fn prepare(
        renderer: &VulkanRenderer,
        reusable: Option<Self>,
        scene: &SceneSnapshot,
        source: Option<&ResidentScene>,
        plan: Plan,
        skinned_casters: bool,
    ) -> Result<Self, VulkanError> {
        let scene_key = source.map(|source| {
            let (id, revision) = source.shadow_key();
            (id, revision, skinned_casters)
        });
        if let Some(mut frame) = reusable {
            let same_casters = scene_key.is_some() && scene_key == frame.scene_key;
            if same_casters {
                // A reused slot has retired its previous upload.
                frame.casters.staging = None;
            } else {
                let patched = match (source, frame.scene_key, scene_key) {
                    (Some(source), Some(old), Some(new)) if old.0 == new.0 && old.2 == new.2 => {
                        frame.casters.update_ranges(renderer, scene, source)?
                    }
                    _ => false,
                };
                if !patched {
                    frame.casters = Casters::new(renderer, scene, source)?;
                }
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
            casters: Casters::new(renderer, scene, source)?,
            scene_key,
            views: plan.views,
            redraw,
        })
    }

    pub fn vertex_write_bytes(&self) -> u64 {
        if self.casters.staging.is_some() {
            self.casters.copies.iter().map(|region| region.size).sum()
        } else {
            0
        }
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
        skinned: Option<(&SceneUpload, &SkinnedPipeline)>,
    ) -> Result<(), VulkanError> {
        if !self.redraw.contains(&true) {
            return Ok(());
        }
        let skinned = skinned
            .filter(|(scene, _)| !scene.skin_shadows.is_empty())
            .map(|(scene, pipeline)| {
                let set = descriptors(
                    device,
                    pool,
                    &pipeline.layout,
                    &[(0, &scene.buffers.vertices), (1, &scene.buffers.instances)],
                    None,
                )?;
                Ok::<_, VulkanError>((scene, pipeline, set))
            })
            .transpose()?;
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
                if let Some((scene, pipeline, set)) = skinned {
                    device.cmd_bind_pipeline(command, bind, pipeline.raw);
                    device.cmd_bind_descriptor_sets(
                        command,
                        bind,
                        pipeline.layout.raw,
                        0,
                        &[set],
                        &[],
                    );
                    device.cmd_push_constants(command, pipeline.layout.raw, VERTEX, 0, &push);
                    device.cmd_bind_index_buffer(
                        command,
                        scene.buffers.indices.buffer,
                        0,
                        vk::IndexType::UINT32,
                    );
                    for &[count, first, instance] in &*scene.skin_shadows {
                        device.cmd_draw_indexed(command, count, 1, first, 0, instance);
                    }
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

//! Bounded CPU-frame uploads for the experimental native Game/Editor connection.
use crate::{FrameBridge, VkResultExt, gpu::Frames};
use ash::vk;
use egui::TextureId;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};

/// One reusable, gamma-encoded RGBA8 UNORM image, owned by the window painter.
///
/// Draw with white tint, UV 0..1 and integer physical-pixel bounds at 1:1 size.
/// At that size the existing graph-image shader samples texel centres without
/// colour conversion or neighbouring-pixel interpolation. Scaling is not a
/// byte-exact display contract. Updates replace the pending frame rather than
/// queueing frames; no GPU work occurs until the next native paint.
pub struct OpaqueTexture {
    pub id: TextureId,
    pub dimensions: [usize; 2],
    painter: Weak<Mutex<crate::painter::Painter>>,
    pending: Arc<Mutex<Option<Vec<u8>>>>,
    upload_ns: Arc<AtomicU64>,
    _registration: Arc<()>,
}

fn byte_count([width, height]: [usize; 2]) -> Result<usize, String> {
    let pixels = width
        .checked_mul(height)
        .filter(|&pixels| {
            width > 0 && height > 0 && width <= 1920 && height <= 1080 && pixels <= 1920 * 1080
        })
        .ok_or("Native opaque texture dimensions must be within 1920x1080")?;
    pixels
        .checked_mul(4)
        .ok_or_else(|| "Native opaque texture byte count overflow".into())
}

fn validate_rgba(dimensions: [usize; 2], rgba: &[u8]) -> Result<(), String> {
    if rgba.len() != byte_count(dimensions)? {
        return Err("Native opaque texture byte count differs from dimensions".into());
    }
    if rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255) {
        return Err("Native opaque texture requires alpha 255".into());
    }
    Ok(())
}

impl OpaqueTexture {
    /// Cost of the latest completed GPU upload, including its synchronous wait.
    pub fn last_upload_ns(&self) -> u64 {
        self.upload_ns.load(Ordering::Acquire)
    }
    /// Accept only opaque, tightly packed RGBA8, retaining at most one pending frame.
    pub fn update(&self, rgba: &[u8]) -> Result<(), String> {
        validate_rgba(self.dimensions, rgba)?;
        if self.painter.upgrade().is_none() {
            return Err("Native painter has closed".into());
        }
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| "Native opaque texture lock poisoned")?;
        if let Some(bytes) = pending.as_mut() {
            bytes.copy_from_slice(rgba);
        } else {
            *pending = Some(rgba.to_vec());
        }
        Ok(())
    }

    pub fn belongs_to(&self, bridge: &FrameBridge) -> bool {
        self.painter.ptr_eq(&bridge.painter)
    }
}

impl FrameBridge {
    /// Allocate one reusable opaque CPU-frame texture (at most four per painter).
    /// The initial contents are opaque black. Invalid updates preserve the last frame.
    pub fn create_opaque_rgba(&self, width: usize, height: usize) -> Result<OpaqueTexture, String> {
        let dimensions = [width, height];
        let count = byte_count(dimensions)?;
        let mut black = vec![0; count];
        for alpha in black.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        let pending = Arc::new(Mutex::new(Some(black)));
        let upload_ns = Arc::new(AtomicU64::new(0));
        let token = Arc::new(());
        let painter = self.painter.upgrade().ok_or("Native painter has closed")?;
        let id = painter
            .lock()
            .map_err(|_| "Native painter lock poisoned")?
            .register_opaque(
                dimensions,
                pending.clone(),
                upload_ns.clone(),
                Arc::downgrade(&token),
            )?;
        Ok(OpaqueTexture {
            id,
            dimensions,
            painter: self.painter.clone(),
            pending,
            upload_ns,
            _registration: token,
        })
    }
}

pub(crate) struct Binding {
    pub token: Weak<()>,
    pub set: vk::DescriptorSet,
    pub pending: Arc<Mutex<Option<Vec<u8>>>>,
    pub upload_ns: Arc<AtomicU64>,
    pub image: Image,
}

pub(crate) struct Image {
    device: ash::Device,
    raw: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    dimensions: [usize; 2],
    staging: Option<crate::gpu::HostBuffer>,
    initialized: bool,
}

impl Image {
    pub fn new(
        device: &ash::Device,
        memory: &vk::PhysicalDeviceMemoryProperties,
        dimensions: [usize; 2],
    ) -> Result<Self, String> {
        byte_count(dimensions)?;
        let mut image = Self {
            device: device.clone(),
            raw: vk::Image::null(),
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            dimensions,
            staging: None,
            initialized: false,
        };
        // SAFETY: The retained painter owns this device. Partial construction
        // releases each successfully created handle through Image::drop.
        unsafe {
            image.raw = device
                .create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(vk::Format::R8G8B8A8_UNORM)
                        .extent(vk::Extent3D {
                            width: dimensions[0] as u32,
                            height: dimensions[1] as u32,
                            depth: 1,
                        })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE),
                    None,
                )
                .at("create opaque image")?;
            let requirements = device.get_image_memory_requirements(image.raw);
            let index = (0..memory.memory_type_count)
                .find(|&index| {
                    requirements.memory_type_bits & (1 << index) != 0
                        && memory.memory_types[index as usize]
                            .property_flags
                            .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
                })
                .ok_or("Native opaque image has no device-local memory type")?;
            image.memory = device
                .allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(requirements.size)
                        .memory_type_index(index),
                    None,
                )
                .at("allocate opaque image")?;
            device
                .bind_image_memory(image.raw, image.memory, 0)
                .at("bind opaque image")?;
            image.view = device
                .create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image.raw)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(vk::Format::R8G8B8A8_UNORM)
                        .subresource_range(color_range()),
                    None,
                )
                .at("create opaque image view")?;
        }
        Ok(image)
    }

    /// Called under the shared queue lock, after the previous UI fence.
    pub fn upload(&mut self, frames: &Frames, bytes: &[u8]) -> Result<(), String> {
        if self.staging.is_none() {
            self.staging = Some(frames.host_buffer(
                byte_count(self.dimensions)?,
                vk::BufferUsageFlags::TRANSFER_SRC,
            )?);
        }
        let staging = self.staging.as_ref().unwrap();
        staging.mapped(bytes.len(), |mapped| {
            // SAFETY: The coherent mapping has the checked frame capacity and
            // every previous upload completed before its staging bytes are reused.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped, bytes.len()) };
        })?;
        let device = &self.device;
        // SAFETY: Commands and resources belong to this queue's device. The
        // barrier orders prior reads (including other viewports) before overwrite.
        unsafe {
            let command = device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(frames.pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .at("allocate opaque upload command")?[0];
            let result = (|| {
                device
                    .begin_command_buffer(
                        command,
                        &vk::CommandBufferBeginInfo::default()
                            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                    )
                    .at("begin opaque upload")?;
                let mut barrier = vk::ImageMemoryBarrier::default()
                    .image(self.raw)
                    .subresource_range(color_range())
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .old_layout(if self.initialized {
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                    } else {
                        vk::ImageLayout::UNDEFINED
                    })
                    .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .src_access_mask(if self.initialized {
                        vk::AccessFlags::SHADER_READ
                    } else {
                        vk::AccessFlags::empty()
                    })
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
                device.cmd_pipeline_barrier(
                    command,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
                device.cmd_copy_buffer_to_image(
                    command,
                    staging.raw,
                    self.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[vk::BufferImageCopy::default()
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .layer_count(1),
                        )
                        .image_extent(vk::Extent3D {
                            width: self.dimensions[0] as u32,
                            height: self.dimensions[1] as u32,
                            depth: 1,
                        })],
                );
                barrier.old_layout = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
                barrier.new_layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
                barrier.src_access_mask = vk::AccessFlags::TRANSFER_WRITE;
                barrier.dst_access_mask = vk::AccessFlags::SHADER_READ;
                device.cmd_pipeline_barrier(
                    command,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
                device.end_command_buffer(command).at("end opaque upload")?;
                device
                    .queue_submit(
                        frames.queue,
                        &[vk::SubmitInfo::default().command_buffers(&[command])],
                        vk::Fence::null(),
                    )
                    .at("submit opaque upload")?;
                // Same synchronous upload boundary as managed egui textures;
                // prevents a second frame from reusing in-flight staging data.
                device
                    .queue_wait_idle(frames.queue)
                    .at("complete opaque upload")
            })();
            // A submit/wait error is fatal to the native painter; device teardown
            // retires outstanding work before dropping the retained image.
            if result.is_ok() {
                device.free_command_buffers(frames.pool, &[command]);
            }
            result?;
        }
        self.initialized = true;
        Ok(())
    }
}

fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1)
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: The painter retires all queue reads before removal or teardown.
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.raw, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_upload_checks_capacity_packing_and_alpha_before_accepting_frame() {
        assert_eq!(byte_count([1920, 1080]).unwrap(), 8_294_400);
        for dimensions in [[0, 1080], [1921, 1080], [1920, 1081], [usize::MAX, 2]] {
            assert!(byte_count(dimensions).is_err(), "{dimensions:?}");
        }
        assert!(validate_rgba([1, 1], &[0, 127, 255, 255]).is_ok());
        assert!(validate_rgba([1, 1], &[0, 127, 255]).is_err());
        assert!(validate_rgba([1, 1], &[0, 127, 255, 254]).is_err());
        assert!(validate_rgba([1, 1], &[0, 127, 255, 255, 0, 0, 0, 255]).is_err());
    }
}

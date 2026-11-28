use super::*;

pub(super) const ELAPSED_SECONDS_WORD: usize = 28;
pub(super) const METER_PHASE_WORD: usize = 29;
pub(super) const HISTORY_VALID_WORD: usize = 30;

pub(super) struct Meter {
    pub buffer: Arc<Buffer>,
    pub has_previous: bool,
    pub elapsed_seconds: f32,
    input: String,
    size: [usize; 2],
    scene_time: f32,
    submitted_at: Instant,
}

impl Meter {
    pub fn next(
        renderer: &VulkanRenderer,
        pass: &Pass,
        size: [usize; 2],
        scene_time: f32,
        now: Instant,
    ) -> Result<Self, VulkanError> {
        let input = &pass.inputs[0].1;
        let previous = renderer.exposure_meters.get(&pass.id).filter(|previous| {
            &previous.input == input && previous.size == size && previous.scene_time <= scene_time
        });
        let (buffer, elapsed_seconds) = if let Some(previous) = previous {
            let scene_elapsed = scene_time - previous.scene_time;
            let elapsed = if scene_elapsed.is_finite() && scene_elapsed > 0.0 {
                scene_elapsed
            } else {
                now.duration_since(previous.submitted_at).as_secs_f32()
            };
            (previous.buffer.clone(), elapsed.min(0.25))
        } else {
            (
                Arc::new(renderer.device_buffer(4, vk::BufferUsageFlags::STORAGE_BUFFER)?),
                0.,
            )
        };
        Ok(Self {
            buffer,
            has_previous: previous.is_some(),
            elapsed_seconds,
            input: input.clone(),
            size,
            scene_time,
            submitted_at: now,
        })
    }

    pub fn descriptor(&self) -> vk::DescriptorBufferInfo {
        vk::DescriptorBufferInfo::default()
            .buffer(self.buffer.buffer)
            .range(4)
    }

    pub fn synchronize(
        &self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        previous: vk::AccessFlags,
        next: vk::AccessFlags,
    ) {
        let barriers = [vk::BufferMemoryBarrier::default()
            .src_access_mask(previous)
            .dst_access_mask(next)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(self.buffer.buffer)
            .size(4)];
        // SAFETY: Both dispatches use the graphics queue and the flight retains this
        // buffer. The barrier covers its single exposure value.
        unsafe {
            device.cmd_pipeline_barrier(
                command,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &barriers,
                &[],
            );
        }
    }
}

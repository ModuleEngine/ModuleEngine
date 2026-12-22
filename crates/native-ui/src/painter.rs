use super::gpu::Frames;
use ash::vk;
use egui::{TextureId, TexturesDelta, epaint::ClippedPrimitive};
use egui_ash_renderer::{
    DynamicRendering, Options, RenderMode, Renderer, allocator::DefaultAllocator,
};
use module_engine_vulkan::WindowFrame;

pub(super) struct Painter {
    renderer: Box<Renderer<DefaultAllocator>>,
    descriptors: crate::sampled::Descriptors,
    bindings: std::collections::HashMap<TextureId, crate::sampled::Binding>,
    pending_free: Vec<TextureId>,
    opaque: std::collections::HashMap<TextureId, crate::opaque::Binding>,
    device: ash::Device,
    memory: vk::PhysicalDeviceMemoryProperties,
}

impl Painter {
    pub fn library(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: &ash::Device,
        format: vk::Format,
    ) -> Result<Self, String> {
        let renderer = Renderer::with_default_allocator(
            instance,
            physical,
            device.clone(),
            RenderMode::DynamicRendering(DynamicRendering {
                color_attachment_format: format,
                depth_attachment_format: None,
                stencil_attachment_format: None,
            }),
            Options::default(),
        )
        .map_err(|e| format!("egui-ash-renderer initialization: {e}"))?;
        Ok(Self {
            renderer: Box::new(renderer),
            descriptors: crate::sampled::Descriptors::new(device)?,
            bindings: Default::default(),
            pending_free: Vec::new(),
            opaque: Default::default(),
            device: device.clone(),
            // SAFETY: The physical device belongs to this live instance.
            memory: unsafe { instance.get_physical_device_memory_properties(physical) },
        })
    }

    pub fn draw_diagnostic(
        &mut self,
        command: vk::CommandBuffer,
        extent: vk::Extent2D,
        primitives: &[ClippedPrimitive],
    ) -> Result<(), String> {
        self.renderer
            .cmd_draw(command, extent, 1., primitives)
            .map_err(|error| error.to_string())
    }

    pub fn register(
        &mut self,
        view: vk::ImageView,
        lease: std::sync::Arc<dyn module_engine_core::GpuFrame>,
        token: std::sync::Weak<()>,
    ) -> Result<TextureId, String> {
        let set = self.descriptors.image_set(view)?;
        let id = self.renderer.add_graph_texture(set);
        self.bindings
            .insert(id, crate::sampled::Binding { token, set, lease });
        Ok(id)
    }

    pub(crate) fn register_opaque(
        &mut self,
        dimensions: [usize; 2],
        pending: std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>>,
        upload_ns: std::sync::Arc<std::sync::atomic::AtomicU64>,
        token: std::sync::Weak<()>,
    ) -> Result<TextureId, String> {
        if self.opaque.len() >= 4 {
            return Err("Native opaque texture limit reached (4)".into());
        }
        let image = crate::opaque::Image::new(&self.device, &self.memory, dimensions)?;
        let set = self.descriptors.image_set(image.view)?;
        let id = self.renderer.add_graph_texture(set);
        self.opaque.insert(
            id,
            crate::opaque::Binding {
                token,
                set,
                pending,
                upload_ns,
                image,
            },
        );
        Ok(id)
    }

    pub fn retire(&mut self, primitives: &[ClippedPrimitive]) -> Result<(), String> {
        let retired: Vec<_> = self.bindings.iter().filter_map(|(&id, binding)| {
            let drawn = primitives.iter().any(|primitive| {
                matches!(&primitive.primitive, egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == id)
            });
            (binding.token.strong_count() == 0 && !drawn).then_some(id)
        }).collect();
        for id in retired {
            let binding = &self.bindings[&id];
            self.descriptors.release(binding.set)?;
            self.renderer.remove_user_texture(id);
            self.bindings.remove(&id);
        }
        Ok(())
    }

    pub fn note_ui_submission(&self, primitives: &[ClippedPrimitive]) {
        for primitive in primitives {
            if let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive
                && let Some(binding) = self.bindings.get(&mesh.texture_id)
                && let Some(frame) = binding.lease.as_any().downcast_ref::<WindowFrame>()
            {
                frame.note_ui_submission();
            }
        }
    }

    pub fn update_textures(
        &mut self,
        frames: &Frames,
        delta: &mut TexturesDelta,
        primitives: &[ClippedPrimitive],
    ) -> Result<(), String> {
        // The shared frame fence already retired every prior draw that sampled these textures.
        let retired: Vec<_> = self.opaque.iter().filter_map(|(&id, binding)| {
            let drawn = primitives.iter().any(|primitive| {
                matches!(&primitive.primitive, egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == id)
            });
            (binding.token.strong_count() == 0 && !drawn).then_some(id)
        }).collect();
        if !retired.is_empty() {
            // Other viewports share the painter. Retire their possible reads too.
            // SAFETY: The caller holds the shared Vulkan queue lock.
            unsafe { frames.device.queue_wait_idle(frames.queue) }
                .map_err(|e| format!("Retire native opaque texture: {e:?}"))?;
            for id in retired {
                let binding = self.opaque.remove(&id).unwrap();
                self.descriptors.release(binding.set)?;
                self.renderer.remove_user_texture(id);
            }
        }
        for binding in self.opaque.values_mut() {
            let bytes = binding
                .pending
                .lock()
                .map_err(|_| "Native opaque texture lock poisoned")?
                .take();
            if let Some(bytes) = bytes {
                let started = std::time::Instant::now();
                binding.image.upload(frames, &bytes)?;
                binding.upload_ns.store(
                    started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
                    std::sync::atomic::Ordering::Release,
                );
            }
        }
        for id in self.pending_free.drain(..) {
            self.renderer
                .free_texture(id)
                .map_err(|e| format!("egui-ash-renderer free: {e}"))?;
        }
        for (id, changes) in delta.set.drain() {
            for change in changes {
                self.renderer
                    .set_texture(frames.queue, frames.pool, id, &change)
                    .map_err(|e| format!("egui-ash-renderer upload: {e}"))?;
            }
        }
        self.pending_free.extend(delta.free.drain());
        Ok(())
    }

    pub fn record(
        &mut self,
        cmd: vk::CommandBuffer,
        extent: vk::Extent2D,
        scale: f32,
        primitives: &[ClippedPrimitive],
    ) -> Result<(), String> {
        self.renderer
            .cmd_draw(cmd, extent, scale, primitives)
            .map_err(|e| format!("egui-ash-renderer draw: {e}"))
    }
}

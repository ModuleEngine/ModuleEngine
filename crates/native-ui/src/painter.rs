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
    ) -> Result<(), String> {
        // The shared frame fence already retired every prior draw that sampled these textures.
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

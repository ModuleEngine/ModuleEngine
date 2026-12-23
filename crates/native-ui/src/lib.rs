//! Vulkan presentation shared by the native Editor and Player windows.
mod gpu;
mod offscreen;
mod opaque;
pub use opaque::OpaqueTexture;
mod painter;
pub use egui;
pub use offscreen::Offscreen;
mod sampled;
pub use sampled::{FrameBridge, FrameTexture};
mod shell;
mod viewports;
pub use shell::{NativeApp, WindowOptions, run, run_with_meshlets, run_with_options};
pub use winit::window::Window;

use ash::vk;
pub use gpu::{DeviceInfo, Gpu, WindowPresentation};
use serde::Serialize;

/// The painter used by the configured-window constructor.
#[derive(Clone, Copy, Serialize)]
pub enum PainterKind {
    #[serde(rename = "ash")]
    Library,
}

trait VkResultExt<T> {
    fn at(self, operation: &str) -> Result<T, String>;
}

impl<T> VkResultExt<T> for Result<T, vk::Result> {
    fn at(self, operation: &str) -> Result<T, String> {
        self.map_err(|e| format!("Vulkan UI {operation}: {e:?}"))
    }
}

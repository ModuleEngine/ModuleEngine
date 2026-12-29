//! Same-device graph textures displayed by the native Vulkan painter.
use eframe::egui;
use module_engine_core::{Frame, GpuFrame, PresentationTarget};
use module_engine_native_ui::{FrameBridge, FrameTexture};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct GpuPresentationCounters {
    /// Successful native texture bindings, not OS display completions.
    pub gpu_presentations: u64,
}

/// Only successful texture bindings are observed at this layer.
pub const MEASURED_BRIDGE_COUNTER_FIELDS: &[&str] = &["gpu_presentations"];

#[derive(Debug, Default, serde::Serialize)]
pub struct GpuRetirementReport {
    #[cfg(feature = "vulkan")]
    pub producer: module_engine_vulkan::ProducerRetirementReport,
}

#[derive(Debug)]
pub struct GpuRetirementFailure {
    pub report: GpuRetirementReport,
    pub errors: Vec<String>,
}
impl std::fmt::Display for GpuRetirementFailure {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(output, "GPU retirement failed: {}", self.errors.join("; "))
    }
}
impl std::error::Error for GpuRetirementFailure {}

/// Join outstanding graph producer submissions after the window owners have retired.
pub fn finish_gpu_retirements() -> Result<GpuRetirementReport, GpuRetirementFailure> {
    #[cfg(feature = "vulkan")]
    let (report, errors) = {
        let (producer, errors) = module_engine_vulkan::finish_producer_retirements();
        (GpuRetirementReport { producer }, errors)
    };
    #[cfg(not(feature = "vulkan"))]
    let (report, errors) = (GpuRetirementReport::default(), Vec::<String>::new());
    eprintln!(
        "ModuleEngine GPU retirement: {}",
        serde_json::to_string(&report).expect("GPU retirement report")
    );
    if errors.is_empty() {
        Ok(report)
    } else {
        Err(GpuRetirementFailure { report, errors })
    }
}

#[derive(Clone)]
pub struct GpuPresentationBridge {
    window: FrameBridge,
    presentations: Arc<AtomicU64>,
}
impl GpuPresentationBridge {
    pub fn window(window: FrameBridge) -> Self {
        Self {
            window,
            presentations: Default::default(),
        }
    }
    pub fn target(&self) -> Arc<dyn PresentationTarget> {
        self.window.target()
    }
    pub fn counters(&self) -> GpuPresentationCounters {
        GpuPresentationCounters {
            gpu_presentations: self.presentations.load(Ordering::Relaxed),
        }
    }
}

#[derive(Default)]
pub struct GpuTexture {
    window: Option<FrameTexture>,
    last: Option<Weak<dyn GpuFrame>>,
    presentations: u64,
}
impl GpuTexture {
    pub fn update(
        &mut self,
        bridge: &GpuPresentationBridge,
        frame: &Frame,
    ) -> Result<Option<egui::TextureId>, String> {
        let Some(lease) = frame.gpu.as_ref() else {
            return Ok(None);
        };
        let last = Arc::downgrade(lease);
        if self.last.as_ref().is_some_and(|old| old.ptr_eq(&last))
            && self
                .window
                .as_ref()
                .is_some_and(|display| display.belongs_to(&bridge.window))
        {
            return Ok(None);
        }
        let texture = bridge.window.bind(frame)?;
        let id = texture.id;
        self.window = Some(texture);
        self.last = Some(last);
        self.presentations += 1;
        bridge.presentations.fetch_add(1, Ordering::Relaxed);
        Ok(Some(id))
    }
    pub fn texture_id(&self) -> Option<egui::TextureId> {
        self.window.as_ref().map(|t| t.id)
    }
    pub fn dimensions(&self) -> Option<[usize; 2]> {
        self.window.as_ref().map(|t| t.dimensions)
    }
    pub fn counters(&self) -> GpuPresentationCounters {
        GpuPresentationCounters {
            gpu_presentations: self.presentations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_expose_only_observed_bridge_and_producer_fields() {
        let measured = serde_json::to_value(GpuPresentationCounters {
            gpu_presentations: 7,
        })
        .unwrap();
        assert_eq!(measured, serde_json::json!({"gpu_presentations":7}));
        assert_eq!(MEASURED_BRIDGE_COUNTER_FIELDS, &["gpu_presentations"]);
        let shutdown = serde_json::to_value(GpuRetirementReport::default()).unwrap();
        #[cfg(feature = "vulkan")]
        assert_eq!(
            shutdown
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["producer"]
        );
        #[cfg(not(feature = "vulkan"))]
        assert_eq!(shutdown, serde_json::json!({}));
    }
}

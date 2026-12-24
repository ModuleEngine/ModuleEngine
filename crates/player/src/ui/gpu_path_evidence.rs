//! Benchmark-only receipts. Payload bytes are inspected, never copied/read back.
use super::{FramePresentation, benchmark_replay};
use module_engine_core::{Frame, RendererPerformance};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

#[derive(Serialize)]
pub(super) struct Binding {
    pub binding_id: usize,
    pub measured: bool,
    pub gpu_payload: bool,
    pub rgba_bytes: usize,
    pub renderer_snapshot_cpu_readback_bytes: u64,
    pub renderer_snapshot_gpu_presentation_frames: u64,
    pub renderer_snapshot_gpu_presentation_bytes: u64,
    pub identity: Option<FramePresentation>,
    pub input: Option<benchmark_replay::InputLink>,
    #[serde(skip)]
    owner: Weak<Frame>,
}

#[derive(Default)]
pub(super) struct Evidence {
    pub enabled: bool,
    bindings: Vec<Binding>,
    by_owner: Option<HashMap<usize, usize>>,
    pub cpu_upload_frames: u64,
    pub cpu_upload_bytes: u64,
    pub unsuccessful_binding_attempts: u64,
}
fn direct_payload(gpu: bool, rgba: usize, readback: u64, produced: u64, identity: bool) -> bool {
    gpu && rgba == 0 && readback == 0 && produced > 0 && identity
}
fn same_owner<T: ?Sized>(owner: &Weak<T>, frame: &Arc<T>) -> bool {
    owner.ptr_eq(&Arc::downgrade(frame))
}
fn queue_evidence(queued: usize, linked: usize, payloads: bool) -> bool {
    queued > 0 && linked == queued && payloads
}
impl Evidence {
    pub fn record(
        &mut self,
        frame: &Arc<Frame>,
        metadata: Option<&FramePresentation>,
        performance: RendererPerformance,
        success: bool,
        measured: bool,
        input: Option<benchmark_replay::InputLink>,
    ) {
        if !self.enabled {
            return;
        }
        if !success {
            if measured {
                self.unsuccessful_binding_attempts += 1;
            }
            return;
        }
        if frame.gpu.is_none() {
            self.cpu_upload_frames += 1;
            self.cpu_upload_bytes += frame.rgba.len() as u64;
        }
        let key = Arc::as_ptr(frame) as usize;
        let by_owner = self.by_owner.get_or_insert_with(HashMap::new);
        if let Some(index) = by_owner.get(&key) {
            if !same_owner(&self.bindings[*index].owner, frame) {
                self.unsuccessful_binding_attempts += 1;
            }
            return;
        }
        by_owner.insert(key, self.bindings.len());
        self.bindings.push(Binding {
            binding_id: self.bindings.len() + 1,
            measured,
            gpu_payload: frame.gpu.is_some(),
            rgba_bytes: frame.rgba.len(),
            renderer_snapshot_cpu_readback_bytes: performance.cpu_readback_bytes,
            renderer_snapshot_gpu_presentation_frames: performance.gpu_presentation_frames,
            renderer_snapshot_gpu_presentation_bytes: performance.gpu_presentation_bytes,
            identity: metadata.cloned(),
            input,
            owner: Arc::downgrade(frame),
        });
    }
    pub fn binding(&self, frame: Option<&Arc<Frame>>) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        let frame = frame?;
        let index = *self
            .by_owner
            .as_ref()?
            .get(&(Arc::as_ptr(frame) as usize))?;
        let binding = self.bindings.get(index)?;
        same_owner(&binding.owner, frame).then_some(binding.binding_id)
    }
    pub fn report(&self, queued: &[Option<usize>]) -> serde_json::Value {
        let linked = queued.iter().filter(|id| id.is_some()).count();
        let queued_set: HashSet<_> = queued.iter().flatten().copied().collect();
        let never_queued = self
            .bindings
            .iter()
            .filter(|b| b.measured && !queued_set.contains(&b.binding_id))
            .count();
        let eligible = self
            .bindings
            .iter()
            .filter(|b| b.measured || queued_set.contains(&b.binding_id))
            .collect::<Vec<_>>();
        let verified = queue_evidence(
            queued.len(),
            linked,
            !eligible.is_empty()
                && self.cpu_upload_frames == 0
                && self.unsuccessful_binding_attempts == 0
                && eligible.iter().all(|b| {
                    direct_payload(
                        b.gpu_payload,
                        b.rgba_bytes,
                        b.renderer_snapshot_cpu_readback_bytes,
                        b.renderer_snapshot_gpu_presentation_frames,
                        b.identity.is_some(),
                    )
                }),
        );
        serde_json::json!({"scope":"CPU successful texture binding and queue_present callbacks, not OS display or scanout; join binding_id to window samples and identity to presentation_samples/replay",
            "bindings":self.bindings,"cpu_upload_frames":self.cpu_upload_frames,"cpu_upload_bytes":self.cpu_upload_bytes,
            "unsuccessful_binding_attempts":self.unsuccessful_binding_attempts,
            "queue_present_linked_samples":linked,"queue_present_unlinked_samples":queued.len()-linked,
            "measured_bindings_without_queue_present":never_queued,
            "observed_ui_gpu_path_verified":verified,
            "renderer_counter_scope":"Cumulative host renderer counters at snapshot publication, not per-frame or reset-safe deltas. Producer frame counters must be checked separately.",
            "renderer_frame_readback_verified":false,
            "bridge_measured_fields":crate::gpu_presentation::MEASURED_BRIDGE_COUNTER_FIELDS,
            "bridge_default_transfer_counters_measured":false,
            "cpu_upload_scope":"Benchmark armed bindings including warmup, plus stopped readiness bindings in explicit stand mode; payload arrays mark measured bindings separately",
            "os_display_observed":false,"os_display_time":null,"os_present_id":null,
            "loss_scope":"Unqueued bindings are not OS-dropped frames; frames replaced before Player observed them cannot be counted here."})
    }
}

use eframe::egui;

/// A separate diagnostic may request a small number of *actual* swapchain
/// images. Identify the bound owner, never the latest (possibly newer) state.
#[derive(Default)]
pub(super) struct Captures {
    pending: HashSet<u64>,
    requested: Vec<u64>,
    saved: Vec<String>,
    errors: Vec<String>,
}
struct CaptureKey {
    tick: u64,
    serial: u64,
    binding: usize,
}

impl Captures {
    pub fn parse(spec: Option<&str>) -> Result<Self, String> {
        let mut plan = Self::default();
        if let Some(spec) = spec {
            for item in spec.split(',') {
                let tick = item.parse::<u64>().map_err(|_| "Invalid capture tick")?;
                if !(1..=36_000).contains(&tick)
                    || plan.pending.len() == 8
                    || !plan.pending.insert(tick)
                {
                    return Err("Request one to eight distinct capture ticks in 1..=36000".into());
                }
            }
        }
        Ok(plan)
    }
    pub fn active(&self) -> bool {
        !self.pending.is_empty() || !self.requested.is_empty()
    }
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        evidence: &Evidence,
        frame: Option<&Arc<Frame>>,
        folder: &std::path::Path,
    ) {
        use std::io::Write;
        ctx.input(|input| {
            for event in &input.events {
                if let egui::Event::Screenshot {
                    viewport_id,
                    user_data,
                    image,
                } = event
                    && *viewport_id == egui::ViewportId::ROOT
                    && let Some(key) = user_data
                        .data
                        .as_ref()
                        .and_then(|v| v.downcast_ref::<CaptureKey>())
                {
                    let [w, h] = image.size;
                    let name = format!(
                        "tick-{}-{}-{}-{w}x{h}.rgba",
                        key.tick, key.serial, key.binding
                    );
                    let bytes: Vec<_> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
                    match std::fs::File::create_new(folder.join(&name))
                        .and_then(|mut f| f.write_all(&bytes))
                    {
                        Ok(()) => self.saved.push(name),
                        Err(e) => self.errors.push(format!("{name}: {e}")),
                    }
                }
            }
        });
        if let Some(binding) = evidence.binding(frame)
            && let Some(meta) = &evidence.bindings[binding - 1].identity
            && self.pending.remove(&meta.provenance.current_tick)
        {
            let tick = meta.provenance.current_tick;
            self.requested.push(tick);
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::new(
                CaptureKey {
                    tick,
                    serial: meta.serial,
                    binding,
                },
            )));
        }
    }
    pub fn waiting_for_tick(&self, tick: u64) -> bool {
        self.requested.contains(&tick)
            && !self
                .saved
                .iter()
                .any(|name| name.starts_with(&format!("tick-{tick}-")))
    }
    pub fn report(&self) -> serde_json::Value {
        serde_json::json!({"diagnostic_only":true, "requested":self.requested,
            "not_seen":self.pending,"saved":self.saved,"errors":self.errors,
            "format":"egui Color32 premultiplied RGBA, root viewport including HUD"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requested_diagnostic_tick_waits_for_its_own_saved_frame() {
        let mut captures = Captures::default();
        captures.requested.push(90);
        assert!(captures.waiting_for_tick(90));
        captures.saved.push("tick-91-1-1-1920x1080.rgba".into());
        assert!(captures.waiting_for_tick(90));
        captures.saved.push("tick-90-2-2-1920x1080.rgba".into());
        assert!(!captures.waiting_for_tick(90));
        assert!(!captures.waiting_for_tick(120));
    }
    #[test]
    fn diagnostic_frame_selection_is_bounded_and_opt_in() {
        assert!(!Captures::parse(None).unwrap().active());
        assert!(Captures::parse(Some("90,120,150,300")).unwrap().active());
        for invalid in ["", "0", "1,1", "1,2,3,4,5,6,7,8,9", "36001", "../1"] {
            assert!(Captures::parse(Some(invalid)).is_err());
        }
    }
    #[test]
    fn forbidden_cpu_and_unknown_routes_never_prove_direct_gpu() {
        assert!(direct_payload(true, 0, 0, 1, true));
        for row in [
            (false, 4096, 0, 1, true),
            (true, 4, 0, 1, true),
            (true, 0, 8, 1, true),
            (true, 0, 0, 0, true),
            (true, 0, 0, 1, false),
        ] {
            assert!(!direct_payload(row.0, row.1, row.2, row.3, row.4));
        }
        assert_eq!(
            Evidence::default().report(&[None])["observed_ui_gpu_path_verified"],
            false
        );
        assert!(!queue_evidence(0, 0, direct_payload(true, 0, 0, 1, true)));
        assert!(!queue_evidence(1, 0, true));
    }
    #[test]
    fn arc_identity_does_not_credit_replacement_or_equal_contents() {
        let first = Arc::new(7);
        let alias = first.clone();
        let equal = Arc::new(7);
        let owner = Arc::downgrade(&first);
        assert!(same_owner(&owner, &alias));
        assert!(!same_owner(&owner, &equal));
        drop(first);
        drop(alias);
        assert!(!same_owner(&owner, &equal));
    }
}

//! Fixed-tick input for an explicit preset run. Neither arming nor the render
//! clock advances this track. Observations are published only after commit.
use module_engine_core::{Frame, GameEvent, GameInput, GameState, RendererPerformance};
use module_engine_host::game_worker::FixedInputReplay;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recording {
    version: u32,
    entity: u64,
    segments: Vec<Segment>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Segment {
    ticks: usize,
    #[serde(default)]
    values: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    actions: BTreeSet<String>,
    #[serde(default)]
    action_values: BTreeMap<String, serde_json::Value>,
}

#[derive(Serialize)]
struct Observation {
    tick: u64,
    segment: usize,
    position: Option<[f32; 3]>,
    halted: bool,
    events: Vec<String>,
}

pub(super) struct Replay {
    sha256: String,
    entity: u64,
    packets: Vec<GameInput>,
    steps: Vec<(usize, OnceLock<Observation>)>,
    // The input tape bounds storage even if the game stalls or runs too long.
    intervals: Vec<OnceLock<(Instant, Instant)>>,
    probe: Option<ReplayProbe>,
    diagnostic_lockstep: OnceLock<bool>,
    observed_tick: AtomicU64,
}

/// One writer (the game thread), one reader (the final benchmark report).
/// Bound storage by the recording length. No frame or GPU resource is retained.
struct ReplayProbe {
    packet_sha256: Vec<String>,
    last_serial: AtomicU64,
    first_invalid: AtomicU64,
}

impl ReplayProbe {
    fn new(packets: &[GameInput]) -> Result<Self, String> {
        let packet_sha256 = packets
            .iter()
            .map(|p| {
                serde_json::to_vec(p)
                    .map(|bytes| module_engine_project::hash_bytes(&bytes))
                    .map_err(|e| e.to_string())
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            packet_sha256,
            last_serial: AtomicU64::new(0),
            first_invalid: AtomicU64::new(0),
        })
    }

    fn produced(&self, serial: u64, gpu: bool, rgba: usize, counters: RendererPerformance) {
        // Vulkan performance counters are cumulative from construction. Every
        // accepted serial must have a GPU image, even if the UI skipped it.
        if !gpu
            || rgba != 0
            || counters.cpu_readback_bytes != 0
            || counters.gpu_presentation_frames < serial
            || self.last_serial.load(Ordering::Relaxed).checked_add(1) != Some(serial)
        {
            let _ = self.first_invalid.compare_exchange(
                0,
                serial,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        self.last_serial.store(serial, Ordering::Release);
    }

    fn report(
        &self,
        tick: u64,
        started: Instant,
        times: &[OnceLock<(Instant, Instant)>],
    ) -> serde_json::Value {
        let count = self.last_serial.load(Ordering::Acquire);
        let invalid = self.first_invalid.load(Ordering::Relaxed);
        let samples: Vec<_> = times.iter().take(tick as usize).map_while(OnceLock::get)
            .enumerate().map(|(i, &(start, end))| serde_json::json!({
                "tick":i+1, "start_ms": start.checked_duration_since(started).map(|v| v.as_secs_f64()*1000.),
                "duration_ms": end.duration_since(start).as_secs_f64()*1000.
            })).collect();
        serde_json::json!({
            "through_serial": count, "first_invalid_serial": (invalid != 0).then_some(invalid),
            "all_produced_gpu": count != 0 && invalid == 0,
            "step_scope":"Committed worker steps from input sampling through GameHost return. Start relative to the benchmark clock, null before arming.",
            "step_series_complete": tick > 0 && samples.len() as u64 == tick,
            "steps": samples
        })
    }
}

#[derive(Clone, Serialize)]
pub(super) struct InputLink {
    replay_sha256: String,
    entity: u64,
    tick: u64,
    segment: usize,
    packet_sha256: String,
    committed: bool,
    position: Option<[f32; 3]>,
}

impl Replay {
    pub(super) fn read(path: &str) -> Result<Self, String> {
        use std::io::Read;
        let mut data = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(1_048_577).read_to_end(&mut data))
            .map_err(|e| format!("Read benchmark replay: {e}"))?;
        Self::parse(&data)
    }

    fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() > 1_048_576 {
            return Err("Replay exceeds 1 MiB".into());
        }
        let recording: Recording =
            serde_json::from_slice(data).map_err(|e| format!("Invalid benchmark replay: {e}"))?;
        if recording.version != 1 || recording.entity == 0 || recording.segments.is_empty() {
            return Err("Expected replay v1, nonzero entity and at least one segment".into());
        }
        let mut packets = Vec::new();
        let mut steps = Vec::new();
        for segment in recording.segments {
            if segment.ticks == 0 || segment.ticks > 36_000 - steps.len() {
                return Err("Replay requires 1..36000 ticks with nonempty segments".into());
            }
            if (!segment.actions.is_empty() && segment.ticks != 1)
                || (segment.actions.is_empty() && !segment.action_values.is_empty())
            {
                return Err("Pressed actions must describe a single tick".into());
            }
            steps.extend((0..segment.ticks).map(|_| (packets.len(), OnceLock::new())));
            packets.push(GameInput {
                values: segment.values,
                actions: segment.actions,
                action_values: segment.action_values,
                restart: false,
            });
        }
        let probe = (std::env::var("MODULE_ENGINE_BENCH_GPU_EVIDENCE").as_deref() == Ok("1"))
            .then(|| ReplayProbe::new(&packets))
            .transpose()?;
        Ok(Self {
            sha256: module_engine_project::hash_bytes(data),
            entity: recording.entity,
            packets,
            intervals: (0..steps.len()).map(|_| OnceLock::new()).collect(),
            steps,
            probe,
            diagnostic_lockstep: OnceLock::new(),
            observed_tick: AtomicU64::new(0),
        })
    }

    // Use the same origin as the window's presentation samples. Keep a missing
    // observation explicitly null, including a step before manual arming.
    pub(super) fn timing_report(&self, origin: Instant, through: u64) -> serde_json::Value {
        let rows: Vec<_> = self
            .intervals
            .iter()
            .take(through as usize)
            .enumerate()
            .map(|(index, interval)| {
                let &(start, end) = interval.get()?;
                let offset = start.checked_duration_since(origin)?;
                let elapsed = end.checked_duration_since(start)?;
                Some(serde_json::json!({
                    "tick": index + 1,
                    "start_ms": offset.as_secs_f64() * 1000.,
                    "duration_ms": elapsed.as_secs_f64() * 1000.
                }))
            })
            .map(|row| row.unwrap_or(serde_json::Value::Null))
            .collect();
        serde_json::Value::Array(rows)
    }

    pub(super) fn configure_stand(&self, diagnostic: bool) {
        let _ = self.diagnostic_lockstep.set(diagnostic);
    }

    pub(super) fn available_ticks(&self) -> usize {
        self.steps.len()
    }

    pub(super) fn acknowledge_diagnostic_frame(&self, tick: u64) {
        if self.diagnostic_lockstep.get() == Some(&true) {
            self.observed_tick.fetch_max(tick, Ordering::Release);
        }
    }

    pub(super) fn input_link(&self, tick: u64) -> Option<InputLink> {
        let (segment, row) = self
            .steps
            .get(usize::try_from(tick.checked_sub(1)?).ok()?)?;
        Some(InputLink {
            replay_sha256: self.sha256.clone(),
            entity: self.entity,
            tick,
            segment: *segment,
            packet_sha256: self.probe.as_ref()?.packet_sha256.get(*segment)?.clone(),
            committed: row.get().is_some(),
            position: row.get().and_then(|r| r.position),
        })
    }

    pub(super) fn report(&self, tick: u64, started: Instant) -> (serde_json::Value, bool) {
        let observed: Vec<_> = self
            .steps
            .iter()
            .take(tick as usize)
            .map_while(|(_, row)| row.get())
            .collect();
        let valid = tick > 0
            && observed.len() as u64 == tick
            && observed.iter().all(|s| s.position.is_some());
        let mut report = serde_json::json!({
            "version":1, "sha256":self.sha256, "entity":self.entity,
            "available_ticks":self.steps.len(), "through_tick":tick,
            "complete_prefix":valid, "committed":observed
        });
        if let Some(probe) = &self.probe {
            report["worker"] = probe.report(tick, started, &self.intervals);
        }
        (report, valid)
    }
}

impl FixedInputReplay for Replay {
    fn diagnostic_step_ready(&self, tick: u64) -> bool {
        self.diagnostic_lockstep.get() != Some(&true)
            || self.observed_tick.load(Ordering::Acquire) >= tick
    }

    fn diagnostic_presentation_alpha(&self) -> Option<f64> {
        (self.diagnostic_lockstep.get() == Some(&true)).then_some(1.)
    }

    fn packet(&self, tick: u64) -> Option<&GameInput> {
        let (index, _) = self
            .steps
            .get(usize::try_from(tick.checked_sub(1)?).ok()?)?;
        self.packets.get(*index)
    }

    fn step_finished(&self, tick: u64, start: Instant, end: Instant) {
        if let Some(index) = tick.checked_sub(1).and_then(|t| usize::try_from(t).ok())
            && let Some(slot) = self.intervals.get(index)
        {
            let _ = slot.set((start, end));
        }
    }

    fn frame_produced(&self, serial: u64, frame: &Frame, counters: RendererPerformance) {
        if let Some(probe) = &self.probe {
            probe.produced(serial, frame.gpu.is_some(), frame.rgba.len(), counters);
        }
    }

    fn committed(&self, state: &GameState, events: &[GameEvent]) {
        if let Some((segment, row)) = self.steps.get(state.tick as usize - 1) {
            let _ = row.set(Observation {
                tick: state.tick,
                segment: *segment,
                position: state.world.transform(self.entity).map(|t| t.translation),
                halted: state.control.halted,
                events: events.iter().map(|e| e.name.clone()).collect(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn diagnostic_gate_requires_each_observed_tick_and_leaves_measurement_untouched() {
        let data = br#"{"version":1,"entity":1,"segments":[{"ticks":320}]}"#;
        let ordinary = Replay::parse(data).unwrap();
        assert!(ordinary.diagnostic_step_ready(20));
        assert_eq!(ordinary.diagnostic_presentation_alpha(), None);
        let diagnostic = Replay::parse(data).unwrap();
        diagnostic.configure_stand(true);
        assert!(diagnostic.diagnostic_step_ready(0));
        assert!(!diagnostic.diagnostic_step_ready(1));
        assert_eq!(diagnostic.diagnostic_presentation_alpha(), Some(1.));
        diagnostic.acknowledge_diagnostic_frame(1);
        assert!(diagnostic.diagnostic_step_ready(1));
        assert!(!diagnostic.diagnostic_step_ready(2));
        diagnostic.acknowledge_diagnostic_frame(0);
        assert!(!diagnostic.diagnostic_step_ready(2));
        assert_eq!(diagnostic.available_ticks(), 320);
    }

    #[test]
    fn producer_proof_rejects_missing_serial_cpu_frame_and_readback_even_between_ui_samples() {
        let start = Instant::now();
        let counters = RendererPerformance {
            gpu_presentation_frames: 3,
            ..Default::default()
        };
        for (serial, gpu, rgba, readback) in [
            (3, true, 0, 0),
            (2, false, 4, 0),
            (2, true, 4, 0),
            (2, true, 0, 4),
        ] {
            let probe = ReplayProbe::new(&[]).unwrap();
            assert_eq!(probe.report(1, start, &[])["all_produced_gpu"], false);
            probe.produced(1, true, 0, counters);
            assert_eq!(probe.report(1, start, &[])["all_produced_gpu"], true);
            probe.produced(
                serial,
                gpu,
                rgba,
                RendererPerformance {
                    cpu_readback_bytes: readback,
                    ..counters
                },
            );
            probe.produced(
                serial + 1,
                true,
                0,
                RendererPerformance {
                    gpu_presentation_frames: serial + 1,
                    ..counters
                },
            );
            let receipt = probe.report(1, start, &[]);
            assert_eq!(receipt["first_invalid_serial"], serial);
            assert_eq!(receipt["all_produced_gpu"], false);
            assert_eq!(receipt["step_series_complete"], false);
        }
    }

    #[test]
    fn replay_uses_committed_tick_and_does_not_repeat_edges() {
        let replay = Replay::parse(br#"{"version":1,"entity":1,"segments":[{"ticks":2,"values":{"movement":[1,0]}},{"ticks":1,"actions":["attack"]},{"ticks":1}]}"#).unwrap();
        assert!(replay.packet(0).is_none());
        assert_eq!(
            replay.packet(1).unwrap().values["movement"],
            serde_json::json!([1, 0])
        );
        assert_eq!(replay.packet(1), replay.packet(2));
        assert!(replay.packet(3).unwrap().pressed("attack"));
        assert!(replay.packet(3).unwrap().pressed("attack"));
        assert_eq!(replay.packet(4), Some(&GameInput::default()));
        assert!(replay.packet(5).is_none());
        assert!(!replay.report(4, Instant::now()).1);
    }

    #[test]
    fn step_timings_keep_missing_ticks_and_exclude_time_before_arming() {
        let replay =
            Replay::parse(br#"{"version":1,"entity":1,"segments":[{"ticks":4}]}"#).unwrap();
        let base = Instant::now();
        let origin = base + Duration::from_millis(5);
        let end = origin + Duration::from_millis(16);
        replay.step_finished(0, origin, end);
        replay.step_finished(1, base, end);
        replay.step_finished(3, origin, end);
        replay.step_finished(3, origin, origin);
        replay.step_finished(4, end, origin);
        replay.step_finished(5, origin, end);
        let rows = replay.timing_report(origin, 5);
        assert_eq!(rows.as_array().unwrap().len(), 4);
        assert!(rows[0].is_null() && rows[1].is_null() && rows[3].is_null());
        assert_eq!(rows[2]["tick"], 3);
        assert_eq!(rows[2]["duration_ms"], 16.);
        assert_eq!(rows[2]["start_ms"], 0.);
    }

    #[test]
    fn gpu_probe_and_plain_replay_share_the_committed_step_clock() {
        let mut replay =
            Replay::parse(br#"{"version":1,"entity":1,"segments":[{"ticks":3}]}"#).unwrap();
        replay.probe = None;
        let origin = Instant::now();
        let end = origin + Duration::from_millis(7);
        replay.step_finished(1, origin, end);
        replay.step_finished(3, end, end);
        let rows = replay.timing_report(origin, 3);
        assert_eq!(rows[0]["duration_ms"], 7.);
        assert!(rows[1].is_null());
        assert_eq!(rows[2]["tick"], 3);
        assert!(replay.report(3, origin).0.get("worker").is_none());

        replay.probe = Some(ReplayProbe::new(&replay.packets).unwrap());
        let partial = replay.report(3, origin).0;
        assert_eq!(partial["worker"]["steps"][0], rows[0]);
        assert_eq!(partial["worker"]["step_series_complete"], false);
        replay.step_finished(2, origin, end);
        let complete = replay.report(3, origin).0;
        assert_eq!(complete["worker"]["step_series_complete"], true);
        assert_eq!(complete["worker"]["steps"], replay.timing_report(origin, 3));
    }

    #[test]
    fn replay_rejects_out_of_scope_controls_and_ambiguous_edges() {
        for segment in [
            r#"{"ticks":0}"#,
            r#"{"ticks":36001}"#,
            r#"{"ticks":1,"restart":true}"#,
            r#"{"ticks":2,"actions":["attack"]}"#,
            r#"{"ticks":1,"action_values":{"aim":1}}"#,
        ] {
            let tape = format!(r#"{{"version":1,"entity":1,"segments":[{segment}]}}"#);
            assert!(Replay::parse(tape.as_bytes()).is_err());
        }
    }
}

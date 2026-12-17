//! Fixed-tick input for an explicit preset run. Neither arming nor the render
//! clock advances this track. Observations are published only after commit.
use module_engine_core::{GameEvent, GameInput, GameState};
use module_engine_host::game_worker::FixedInputReplay;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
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
        Ok(Self {
            sha256: module_engine_project::hash_bytes(data),
            entity: recording.entity,
            packets,
            steps,
        })
    }

    pub(super) fn report(&self, tick: u64) -> (serde_json::Value, bool) {
        let observed: Vec<_> = self
            .steps
            .iter()
            .take(tick as usize)
            .map_while(|(_, row)| row.get())
            .collect();
        let valid = tick > 0
            && observed.len() as u64 == tick
            && observed.iter().all(|s| s.position.is_some());
        (
            serde_json::json!({
                "version":1, "sha256":self.sha256, "entity":self.entity,
                "available_ticks":self.steps.len(), "through_tick":tick,
                "complete_prefix":valid, "committed":observed
            }),
            valid,
        )
    }
}

impl FixedInputReplay for Replay {
    fn packet(&self, tick: u64) -> Option<&GameInput> {
        let (index, _) = self
            .steps
            .get(usize::try_from(tick.checked_sub(1)?).ok()?)?;
        self.packets.get(*index)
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
        assert!(!replay.report(4).1);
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

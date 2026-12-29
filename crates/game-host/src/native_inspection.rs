//! Selected, runtime-only inspection for an explicitly attached local Editor.
//! Callers own authentication, rate limiting, revisions and command receipts.
use crate::GameHost;
use module_engine_core::{WorldCommand, WorldObject};

pub const MAX_INSPECTED_OBJECTS: usize = 16;

impl GameHost {
    /// Bounded discovery of real live IDs. No world DTO or component payload is
    /// copied, and ordinary Play never calls this without an attached client.
    pub fn native_object_ids(&self) -> Vec<u64> {
        // Keep both ends of the stable-ID space in bounded memory. Source
        // games often put interactive actors after background tiles (G1's
        // pawn, for example), so a prefix alone would hide useful objects.
        let mut first = Vec::new();
        let mut last = std::collections::VecDeque::new();
        for id in self.session.state().world.entity_ids() {
            if first.len() < 16 {
                first.push(id);
            } else {
                if last.len() == 16 {
                    last.pop_front();
                }
                last.push_back(id);
            }
        }
        first.extend(last);
        first
    }

    /// Resolve only the selected IDs. A missing ID rejects the entire request;
    /// it must not silently retain an Inspector from a previous generation.
    pub fn native_inspect_objects(&self, ids: &[u64]) -> Result<Vec<WorldObject>, String> {
        if ids.len() > MAX_INSPECTED_OBJECTS {
            return Err("Native Inspector selection exceeds 16 objects".into());
        }
        let mut selected = std::collections::BTreeSet::new();
        ids.iter()
            .map(|id| {
                if !selected.insert(*id) {
                    return Err(format!("Duplicate native object {id}"));
                }
                self.session
                    .state()
                    .world
                    .object(*id)
                    .ok_or_else(|| format!("Native object {id} is no longer available"))
            })
            .collect()
    }

    /// A narrow visible runtime parameter, independent of grid movement rules.
    /// The session validates the candidate transactionally. This never edits
    /// the authored document, files, history or the game's persistence payload.
    pub fn native_set_object_color(&mut self, id: u64, color: [u8; 4]) -> Result<(), String> {
        if self.session.state().world.object(id).is_none() {
            return Err(format!("Native object {id} is no longer available"));
        }
        self.session
            .apply_commands(&[WorldCommand::SetColor { id, color }])?;
        self.reset_presentation_history();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::neutral_tests::Fixture;

    #[test]
    fn selected_live_objects_and_runtime_color_do_not_edit_authored_data() {
        let fixture = Fixture::new(false);
        let mut host = fixture.host();
        let authored = serde_json::to_vec(host.accepted_document()).unwrap();
        let before = host.native_inspect_objects(&[1]).unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].id, 1);
        assert!(host.native_inspect_objects(&[1, 1]).is_err());
        assert!(host.native_inspect_objects(&[1, u64::MAX]).is_err());
        assert!(host.native_inspect_objects(&[1; 17]).is_err());
        assert!(host.native_set_object_color(u64::MAX, [0; 4]).is_err());
        assert_eq!(host.native_inspect_objects(&[1]).unwrap(), before);
        host.native_set_object_color(1, [10, 20, 30, 255]).unwrap();
        assert_eq!(
            host.native_inspect_objects(&[1]).unwrap()[0].color,
            [10, 20, 30, 255]
        );
        assert_eq!(
            serde_json::to_vec(host.accepted_document()).unwrap(),
            authored
        );
        assert_eq!(host.session.state().tick, 0);
    }
}

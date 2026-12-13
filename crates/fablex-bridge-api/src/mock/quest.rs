//! Synthetic quest notifications for a single ordered fixture stream.
//! Dispatcher labels and selector numbers are local to that fixture.

use std::collections::BTreeMap;

use super::{validate_non_empty, write_lock, EngineBridge, MockEngineBridge};
use crate::{BridgeResult, QuestStageEvent};

/// A selector has meaning only on its own dispatcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route<'a> {
    /// Symbolic fixture name.
    pub dispatcher: &'a str,
    /// Fixture message number.
    pub selector: u32,
}

/// Final outcome reported by the fixture before hook delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The transition became active.
    Committed,
    /// The attempted transition was abandoned.
    Cancelled,
    /// A load established a baseline without advancing the quest.
    Restored,
}

/// One replay per fixture, with monotonically increasing sequence numbers per quest.
/// Sequence numbers continue across loads so late duplicates cannot reapply old state.
#[derive(Debug)]
pub struct QuestReplay<'a> {
    engine: &'a MockEngineBridge,
    route: Route<'a>,
    last: BTreeMap<String, u64>,
}

impl<'a> QuestReplay<'a> {
    /// Binds the fixture's verified route without enabling any domain.
    pub fn new(engine: &'a MockEngineBridge, route: Route<'a>) -> BridgeResult<Self> {
        validate_non_empty("dispatcher", route.dispatcher.trim())?;
        Ok(Self {
            engine,
            route,
            last: BTreeMap::new(),
        })
    }

    /// Returns true only for a delivered transition. Restoration updates state silently.
    /// A committed payload must agree with the mock world's previous stage.
    pub fn observe(
        &mut self,
        route: Route<'_>,
        sequence: u64,
        outcome: Outcome,
        event: QuestStageEvent,
    ) -> BridgeResult<bool> {
        if route != self.route
            || self
                .engine
                .query_rpg_domain()
                .and_then(|rpg| rpg.world())
                .is_none()
        {
            return Ok(false);
        }
        validate_non_empty("quest_id", event.quest_id.trim())?;
        if self
            .last
            .get(&event.quest_id)
            .is_some_and(|&last| sequence <= last)
        {
            return Ok(false);
        }
        self.last.insert(event.quest_id.clone(), sequence);
        if outcome == Outcome::Cancelled {
            return Ok(false);
        }
        let world = self.engine.mock_world();
        {
            let mut stages = write_lock(&world.quest_stages);
            if outcome == Outcome::Committed
                && (stages.get(&event.quest_id).copied() != event.previous_stage
                    || event.previous_stage == Some(event.new_stage))
            {
                return Ok(false);
            }
            stages.insert(event.quest_id.clone(), event.new_stage);
        }
        if outcome == Outcome::Restored {
            return Ok(false);
        }
        let _ = world.trigger_quest_stage_changed(&event);
        Ok(true)
    }
}

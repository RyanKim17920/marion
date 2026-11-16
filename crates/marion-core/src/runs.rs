//! **Runs**: a group of nodes the operator opened to share one dollar budget and one wall clock
//! (`run/open`), spawned into it by name (`agent/spawn`'s `run`), cancelled together
//! (`run/cancel`) and read together (`run/get`).
//!
//! A run is to its members what a parent is to its children: each member's tree budget is narrowed
//! to what the run has left when it is spawned, every token a member or anything below it spends
//! counts against the run as a descendant's counts against an ancestor's tree budget, and a member's
//! clock is clamped under what is left of the run's. The supervisor's budget book holds a run as
//! one more entry above its members ([`RunId::budget_key`]), so there is one mechanism, not two.
//!
//! A node's run is decided once, on its spawn intent: the run its spawn named, or its parent's. So a
//! member's children, and a reviewer placed under a member, are in the run too.

use serde::{Deserialize, Serialize};

use crate::contract::AgentId;
use crate::ids::{RAND_BYTES, uuid_v7};

/// A run's id: a UUIDv7, like every other id marion mints.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RunId(pub String);

/// The prefix of a run's entry in the supervisor's budget book. Agent ids are UUIDs, which never
/// hold a `:`, so no node's id can take a run's place.
const BUDGET_KEY_PREFIX: &str = "run:";

impl RunId {
    /// The run's entry in the budget book, above its members: the one key under which a run's
    /// spend is counted and its limit checked.
    pub fn budget_key(&self) -> AgentId {
        AgentId(format!("{BUDGET_KEY_PREFIX}{}", self.0))
    }

    /// The run whose budget-book entry `key` is, or `None` for a node's own entry.
    pub fn of_budget_key(key: &AgentId) -> Option<RunId> {
        key.0
            .strip_prefix(BUDGET_KEY_PREFIX)
            .map(|id| RunId(id.to_string()))
    }
}

/// Mint a [`RunId`] from the caller's clock reading and entropy; this crate performs no I/O.
pub fn new_run_id(unix_millis: u64, rand: [u8; RAND_BYTES]) -> RunId {
    RunId(uuid_v7(unix_millis, rand))
}

/// Where a run is in its life. Every move between them is [`RunState::on`]'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    /// Taking members.
    Open,
    /// Asked to stop (`run/cancel`, or its budget spent): it takes no member, and its live
    /// members are being cancelled.
    Cancelling,
    /// Over: it takes no member and has none live.
    Closed,
}

/// What can happen to a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEvent {
    /// A node asks to join it.
    Join,
    /// The operator, or its spent budget, asks it to stop.
    Cancel,
    /// Its cancel has ended every live member.
    Close,
}

impl RunState {
    /// **The one table of a run's transitions**: the state `event` moves this one to, or `Err`
    /// with this state where the event is refused here (a member for a run that is stopping, a
    /// cancel of a closed run).
    pub fn on(self, event: RunEvent) -> Result<RunState, RunState> {
        match (self, event) {
            (RunState::Open, RunEvent::Join) => Ok(RunState::Open),
            (RunState::Open | RunState::Cancelling, RunEvent::Cancel) => Ok(RunState::Cancelling),
            (RunState::Open | RunState::Cancelling, RunEvent::Close) => Ok(RunState::Closed),
            (RunState::Cancelling | RunState::Closed, RunEvent::Join)
            | (RunState::Closed, RunEvent::Cancel | RunEvent::Close) => Err(self),
        }
    }

    /// The state as one word, as `run/get` and refusals say it.
    pub fn word(self) -> &'static str {
        match self {
            RunState::Open => "open",
            RunState::Cancelling => "cancelling",
            RunState::Closed => "closed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Every transition, in one table**: an open run takes members and stops; a stopping run
    /// takes none and closes; a closed run refuses everything.
    #[test]
    fn a_runs_transitions_are_the_table() {
        use RunEvent::*;
        use RunState::*;
        let table = [
            (Open, Join, Ok(Open)),
            (Open, Cancel, Ok(Cancelling)),
            (Open, Close, Ok(Closed)),
            (Cancelling, Join, Err(Cancelling)),
            (Cancelling, Cancel, Ok(Cancelling)),
            (Cancelling, Close, Ok(Closed)),
            (Closed, Join, Err(Closed)),
            (Closed, Cancel, Err(Closed)),
            (Closed, Close, Err(Closed)),
        ];
        for (from, event, to) in table {
            assert_eq!(from.on(event), to, "{from:?} on {event:?}");
        }
    }

    #[test]
    fn a_runs_budget_key_is_never_a_nodes_id_and_reads_back() {
        let run = RunId("019f0000-0000-7000-8000-000000000001".into());
        let key = run.budget_key();
        assert_eq!(RunId::of_budget_key(&key), Some(run));
        assert_eq!(
            RunId::of_budget_key(&AgentId("019f0000-0000-7000-8000-000000000002".into())),
            None
        );
        assert!(crate::ids::is_uuid_v7(&new_run_id(1, [0; RAND_BYTES]).0));
    }

    #[test]
    fn a_runs_state_is_one_lowercase_word_on_the_wire() {
        assert_eq!(
            serde_json::to_string(&RunState::Cancelling).unwrap(),
            "\"cancelling\""
        );
    }
}

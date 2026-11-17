//! **What each running node has spent so far**, published by its event sink as it meters the node's
//! frames — the one path from a usage frame to a figure.
//!
//! A node's stream passes through its [`EventSink`](crate::events::EventSink), which folds each
//! usage unit into the node's [`UsageMeter`](marion_harness::grammar::UsageMeter) as the frame is
//! recorded, and hands the run's figure here the moment it moves: no file is re-read and nothing
//! waits on a timer. When the run ends the same meter's figure is the contract's and the journal's
//! `UsageRecorded`, and from then on the journal is the only source — [`shown`] prefers it for an
//! ended node, so this map holds only runs in progress.
//!
//! A node driven by another process (a `marion run` outside any supervisor) publishes nothing here;
//! its row shows its figure once its record is on the journal. No harness is named here.
//!
//! [`shown`]: crate::spending::shown

use marion_core::contract::{AgentId, TokenUsage, add_usage_claims};
use marion_core::journal::MAX_RECORDED_TURNS;
use marion_core::price::Cost;
use marion_core::registry::{Replay, ReplayedNode};
use std::collections::HashMap;
use std::sync::Mutex;

/// What a node spent, as a view shows it: the total, and each turn's spend (the sparkline).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spent {
    /// `None` when nothing claimed any spend — which is not zero.
    pub usage: Option<TokenUsage>,
    /// Oldest first, the latest [`MAX_RECORDED_TURNS`].
    pub turns: Vec<u64>,
    /// The model the spend is priced at ([`marion_core::price`]): the run's, as its stream named
    /// it or its launch asked for it. `None` where neither said, or for a sum of recorded runs.
    pub model: Option<String>,
}

impl Spent {
    /// What this spend cost: its tokens priced at its model ([`marion_core::price::cost`]).
    pub fn cost(&self) -> Cost {
        marion_core::price::cost(self.model.as_deref(), self.usage.as_ref())
    }

    /// What the journal recorded for `node`: every run that has ended, added.
    pub fn recorded(node: &ReplayedNode) -> Spent {
        Spent {
            usage: node.usage,
            turns: node.turns.clone(),
            model: None,
        }
    }

    /// The journal's figure so far for `node`'s run in progress, if one was written
    /// ([`ReplayedNode::so_far`]) — the run's spend to a view with no live figure for it.
    pub fn so_far(node: &ReplayedNode) -> Option<Spent> {
        node.so_far.as_ref().map(|s| Spent {
            usage: Some(s.usage),
            turns: s.turns.clone(),
            model: s.model.clone(),
        })
    }
}

/// **The run in progress, as a view counts it**: the figure its sink published while the node
/// runs — the newest, and this run's whole so far — else the journal's figure so far for it, which
/// is all a view has once the supervisor that ran it is gone, or once the node ended before its
/// run's whole figure was journaled.
pub fn in_progress<'a>(
    exited: bool,
    live: Option<&'a Spent>,
    so_far: Option<&'a Spent>,
) -> Option<&'a Spent> {
    live.filter(|_| !exited).or(so_far)
}

/// What a view shows a node as having spent: every run the journal recorded, and the run in
/// progress ([`in_progress`]) on top of them — its earlier runs (a resume) are recorded, the
/// current one is not yet.
pub fn shown(recorded: &Spent, in_progress: Option<&Spent>) -> Spent {
    match in_progress {
        None => recorded.clone(),
        Some(live) => {
            let mut turns: Vec<u64> = recorded.turns.iter().chain(&live.turns).copied().collect();
            turns.drain(..turns.len().saturating_sub(MAX_RECORDED_TURNS));
            Spent {
                usage: add_usage_claims(recorded.usage, live.usage),
                turns,
                model: live.model.clone(),
            }
        }
    }
}

/// Every run in progress's figure, keyed by agent id.
#[derive(Debug, Default)]
pub struct Spending {
    runs: Mutex<HashMap<AgentId, Spent>>,
    /// Bumped whenever a published figure changes or a run is forgotten: the tree's "anything new
    /// to tell?" asks this beside the registry's generation, since a figure moves without a
    /// journal record (`RegistryHandle::flush`).
    version: std::sync::atomic::AtomicU64,
    /// Notified by the first figure change since the last [`Self::announced`], so the loop that
    /// tells subscribers wakes for it — once per telling, not once per frame. `None`: nobody to
    /// wake (a figure read only on request).
    wake: Option<std::sync::Arc<crate::wake::Signal>>,
    unannounced: std::sync::atomic::AtomicBool,
    /// Where each moved figure is checked against the budgets ([`crate::budget`]), and where the
    /// lines it crosses are sent to be acted on. `None` for a view that enforces nothing.
    budgets: Option<(
        std::sync::Arc<crate::budget::BudgetBook>,
        std::sync::mpsc::Sender<crate::budget::Crossing>,
    )>,
}

impl Spending {
    /// A map whose changes notify `wake`: the supervisor's, whose accept loop pushes figures to
    /// `tree/subscribe`rs and otherwise sleeps.
    pub fn notifying(wake: std::sync::Arc<crate::wake::Signal>) -> Spending {
        Spending {
            wake: Some(wake),
            ..Spending::default()
        }
    }

    /// This map, with its moved figures also checked against `book` and each line crossed sent to
    /// `crossed`.
    pub fn enforcing(
        self,
        book: std::sync::Arc<crate::budget::BudgetBook>,
        crossed: std::sync::mpsc::Sender<crate::budget::Crossing>,
    ) -> Self {
        Spending {
            budgets: Some((book, crossed)),
            ..self
        }
    }

    /// The run in progress of `id` now stands at `spent`. Called by the node's sink, on its reader
    /// thread, each time a frame moves the figure: a short lock, no I/O.
    pub fn publish(&self, id: &AgentId, spent: Spent) {
        use std::sync::atomic::Ordering::SeqCst;
        let cost = spent.cost();
        if self.lock().insert(id.clone(), spent.clone()).as_ref() != Some(&spent) {
            self.version.fetch_add(1, SeqCst);
            if !self.unannounced.swap(true, SeqCst)
                && let Some(wake) = &self.wake
            {
                wake.notify();
            }
            if let Some((book, crossed)) = &self.budgets {
                for c in book.observe(id, cost) {
                    // Acted on off this reader thread; a dropped receiver is a supervisor exiting.
                    let _ = crossed.send(c);
                }
            }
        }
    }

    /// The teller is about to read [`Self::version`] and tell what it finds: the next change after
    /// this notifies again. Call **before** reading the version, so a change in between is not
    /// lost.
    pub fn announced(&self) {
        self.unannounced
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many times a figure has changed — a change counter, not a count of anything shown.
    pub fn version(&self) -> u64 {
        self.version.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The run in progress of `id`, if one has published.
    pub fn get(&self, id: &AgentId) -> Option<Spent> {
        self.lock().get(id).cloned()
    }

    /// The nodes with a run in progress: the only ones whose figure can move with no journal record.
    pub fn running(&self) -> Vec<AgentId> {
        self.lock().keys().cloned().collect()
    }

    /// [`shown`]'s total for `node`, without copying any turns: what a row carries.
    pub fn shown_total(&self, node: &ReplayedNode) -> Option<u64> {
        let live = if node.state.is_terminal() {
            None
        } else {
            self.lock().get(&node.agent_id).and_then(|s| s.usage)
        };
        let run = live.or(node.so_far.as_ref().map(|s| s.usage));
        add_usage_claims(node.usage, run).map(|u| u.total())
    }

    /// What `node` has cost, as a row carries it: every run the journal recorded, priced at each
    /// run's model, and while it runs the run in progress on top. `None` where nothing claimed any
    /// spend. Its basis says whether any part was priced at the fallback rate.
    pub fn shown_cost(&self, node: &ReplayedNode) -> Option<Cost> {
        let live = if node.state.is_terminal() {
            None
        } else {
            self.lock()
                .get(&node.agent_id)
                .filter(|s| s.usage.is_some())
                .map(Spent::cost)
        };
        let live = live.or_else(|| Spent::so_far(node).map(|s| s.cost()));
        match (node.usage, live) {
            (None, None) => None,
            (_, live) => Some(node.cost.plus(live.unwrap_or_default())),
        }
    }

    /// Drop the runs whose node has ended on `tree`: the journal holds their figure now. A run the
    /// tree does not know yet (its intent not yet followed) is kept.
    pub fn forget_ended(&self, tree: &Replay) {
        let mut runs = self.lock();
        if !runs.is_empty() {
            let before = runs.len();
            runs.retain(|id, _| tree.get(id).is_none_or(|n| !n.state.is_terminal()));
            if runs.len() != before {
                self.version
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<AgentId, Spent>> {
        self.runs.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_core::price::Usd;

    /// **A figure that moves is priced and checked against the budgets, and only a move is**: the
    /// line it crosses is sent once, and publishing the same figure again sends nothing. Haiku 4.5
    /// input is $1 a million, a millionth of a dollar a token.
    #[test]
    fn a_published_figure_that_crosses_a_budget_line_sends_the_crossing() {
        let book = std::sync::Arc::new(crate::budget::BudgetBook::default());
        let id = AgentId("n".into());
        book.register(
            &id,
            None,
            Some(marion_core::budget::Budget {
                usd: Some(Usd::from_micros(100)),
                ..Default::default()
            }),
            Cost::default(),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let s = Spending::default().enforcing(book, tx);
        let spent = |n| Spent {
            model: Some("claude-haiku-4-5".into()),
            usage: Some(tokens(n)),
            turns: vec![],
        };
        s.publish(&id, spent(50));
        assert!(rx.try_recv().is_err());
        s.publish(&id, spent(120));
        s.publish(&id, spent(120));
        let c = rx.try_recv().expect("the limit crossed");
        assert_eq!(
            (c.level, c.spent),
            (
                marion_core::budget::BudgetLevel::Stop,
                Usd::from_micros(120)
            )
        );
        assert!(rx.try_recv().is_err(), "once");
    }

    fn tokens(input: u64) -> TokenUsage {
        TokenUsage {
            input,
            ..TokenUsage::default()
        }
    }

    /// **A running node shows its recorded runs plus the run in progress; an ended one shows the
    /// journal's figure alone**, whatever a stale live entry says. Turns follow one another in a
    /// window as bounded as the record's, and two silences stay silent.
    #[test]
    fn a_view_adds_the_run_in_progress_to_the_recorded_runs_only_while_the_node_runs() {
        let recorded = Spent {
            model: None,
            usage: Some(tokens(100)),
            turns: vec![100],
        };
        let live = Spent {
            model: None,
            usage: Some(tokens(7)),
            turns: vec![3, 4],
        };
        let running = shown(&recorded, in_progress(false, Some(&live), None));
        assert_eq!(running.usage, Some(tokens(107)));
        assert_eq!(running.turns, vec![100, 3, 4]);
        assert_eq!(
            shown(&recorded, in_progress(true, Some(&live), None)),
            recorded
        );
        assert_eq!(shown(&recorded, in_progress(false, None, None)), recorded);
        assert_eq!(shown(&Spent::default(), None), Spent::default());
        // The journal's figure so far stands in for the run where no live figure does — a
        // restarted supervisor's view, or a node that ended before its run's whole was written —
        // and never beside a live one, which already counts it.
        let so_far = Spent {
            model: None,
            usage: Some(tokens(5)),
            turns: vec![5],
        };
        assert_eq!(
            shown(&recorded, in_progress(false, None, Some(&so_far))).usage,
            Some(tokens(105))
        );
        assert_eq!(
            shown(&recorded, in_progress(true, Some(&live), Some(&so_far))).usage,
            Some(tokens(105))
        );
        assert_eq!(
            shown(&recorded, in_progress(false, Some(&live), Some(&so_far))).usage,
            Some(tokens(107))
        );

        let long = Spent {
            model: None,
            usage: None,
            turns: vec![1; MAX_RECORDED_TURNS],
        };
        assert_eq!(
            shown(&recorded, Some(&long)).turns.len(),
            MAX_RECORDED_TURNS
        );
    }
}

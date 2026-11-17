//! **Runs, served** ([`marion_core::runs`]): `run/open`, `run/get`, `run/list` and `run/cancel`, a spawn's
//! admission to a run, and a run's budget acted on.
//!
//! A run is one more entry in the budget book, above its members ([`RunId::budget_key`]): a member
//! is registered under it as a child is under its parent, so its spend and its descendants' count
//! against the run's tree limit, and what a new member may be given is what the run has left
//! ([`RegistryHandle::child_budget`]). The run's clock clamps a member's as a parent's clamps a
//! child's ([`RegistryHandle::run_wall_secs`]). No thread or timer per run: a run's budget is
//! checked as its members' figures move, and its clock by the members' own clocks.

use marion_core::budget::Budget;
use marion_core::contract::AgentId;
use marion_core::journal::{CancelBy, RecordKind, RunCancelRequested, RunClosed, RunOpened};
use marion_core::proto::params::{NodeKillParams, RunCancelParams, RunGetParams, RunOpenParams};
use marion_core::proto::result::{
    CancelledNode, RunCancelResult, RunGetResult, RunListResult, RunOpenResult, RunSummary,
};
use marion_core::registry::ReplayedRun;
use marion_core::runs::{RunEvent, RunId, RunState};

use super::{RegistryHandle, RpcError, lock};
use crate::serve::Peer;

/// The longest label a run takes.
const MAX_LABEL: usize = 120;

/// The one answer for a run this caller may not name: no such run, whether or not one exists.
fn unknown_run(run_id: &RunId) -> RpcError {
    RpcError::not_found(
        &run_id.0,
        format!(
            "this project's journal records no run `{}`. A workflow run is not a run: \
             `marion workflow status <id>` shows one.",
            run_id.0
        ),
        "run",
    )
}

impl RegistryHandle {
    /// `run/open`: journal the run, durable before anything joins it, and put its budget in the
    /// book. The operator's alone, authorized as a root spawn is.
    pub(super) fn run_open(
        &self,
        p: &RunOpenParams,
        peer: Peer,
    ) -> Result<RunOpenResult, RpcError> {
        super::root_spawn_authorized(peer)?;
        if self.spawn_env.is_none() {
            return Err(RpcError::unimplemented(
                "run/open",
                "this handle runs no nodes, so a run opened on it could have no member.",
                "run",
            ));
        }
        let refuse = |field: &str, why: &str| RpcError::refused(field, why, "run");
        if p.budget_usd == Some(marion_core::price::Usd::ZERO) {
            return Err(refuse("budget_usd", "a run of $0 could run nothing"));
        }
        if p.timeout_secs == Some(0) {
            return Err(refuse(
                "timeout_secs",
                "a run of 0 seconds could run nothing",
            ));
        }
        if let Some(label) = &p.label
            && (label.chars().count() > MAX_LABEL
                || marion_core::text::visible(label).as_ref() != label)
        {
            return Err(refuse(
                "label",
                "a run's label is at most 120 printable characters",
            ));
        }
        let run_id = crate::run::entropy()
            .map(|e| marion_core::runs::new_run_id(crate::run::unix_millis(), e))
            .map_err(|e| RpcError::internal(format!("marion could not mint a run id: {e}")))?;
        let deadline = p
            .timeout_secs
            .map(|s| s.min(crate::run::MAX_TIMEOUT_SECS))
            .map(|s| {
                marion_core::encoding::SystemTime(
                    std::time::SystemTime::now() + std::time::Duration::from_secs(s),
                )
            });
        self.journal_now(RecordKind::RunOpened(RunOpened {
            run_id: run_id.clone(),
            label: p.label.clone(),
            budget_usd: p.budget_usd,
            deadline,
        }))
        .map_err(|e| {
            RpcError::internal(format!(
                "marion could not journal the run, so none was opened: {e}"
            ))
        })?;
        self.book_run(&run_id, p.budget_usd);
        Ok(RunOpenResult { run_id, deadline })
    }

    /// The run's own entry in the budget book: no parent, its limit as a tree limit.
    fn book_run(&self, run_id: &RunId, budget_usd: Option<marion_core::price::Usd>) {
        let budget = budget_usd.map(|t| Budget {
            tree_usd: Some(t),
            ..Budget::default()
        });
        self.budgets
            .register(&run_id.budget_key(), None, budget, Default::default());
    }

    /// The run as the journal has it, opened: `NotFound` otherwise.
    fn opened_run(&self, run_id: &RunId) -> Result<ReplayedRun, RpcError> {
        self.live.refresh();
        self.live
            .read(|r| r.tree().run(run_id).cloned())
            .filter(|run| run.opened.is_some())
            .ok_or_else(|| unknown_run(run_id))
    }

    /// `run/get`: the run's state and budget, every member's row, and what they have spent. Read
    /// from the journal and the live figures, as `tree/subscribe` reads them.
    ///
    /// **A node reads only the run it is in**, and of it: the run's state, budget, deadline and
    /// whole spend — the limits that bind the node — and the members it may read
    /// ([`super::ReadScope`]). Any other run is answered as one the journal never recorded.
    pub(super) fn run_get(
        &self,
        scope: &super::ReadScope,
        p: &RunGetParams,
    ) -> Result<RunGetResult, RpcError> {
        let own = match scope {
            super::ReadScope::Everything => true,
            super::ReadScope::Subtree(me) => self.live.read(|r| {
                r.tree()
                    .get(me)
                    .and_then(|n| n.intent.as_ref()?.run.as_ref())
                    == Some(&p.run_id)
            }),
        };
        if !own {
            return Err(unknown_run(&p.run_id));
        }
        let run = self.opened_run(&p.run_id)?;
        let mut read = self.run_read(run);
        self.live
            .read(|r| read.nodes.retain(|n| scope.sees(r.tree(), &n.agent_id)));
        Ok(read)
    }

    /// `run/list`: every run the journal has opened, oldest first, each as `run/get` reads it with
    /// its members counted. The operator's alone (`session::node_may`): a node reads its own run
    /// with `run/get`.
    pub(super) fn run_list(&self) -> RunListResult {
        self.live.refresh();
        let runs = self.live.read(|r| {
            r.tree()
                .runs()
                .iter()
                .filter(|run| run.opened.is_some())
                .cloned()
                .collect::<Vec<_>>()
        });
        RunListResult {
            runs: runs
                .into_iter()
                .map(|run| {
                    let r = self.run_read(run);
                    RunSummary {
                        nodes: u32::try_from(r.nodes.len()).unwrap_or(u32::MAX),
                        run_id: r.run_id,
                        state: r.state,
                        label: r.label,
                        budget_usd: r.budget_usd,
                        spent_usd: r.spent_usd,
                        deadline: r.deadline,
                    }
                })
                .collect(),
        }
    }

    /// One opened run, read: its record, every member's row and what they have spent, from the
    /// journal and the live figures, as `tree/subscribe` reads them.
    fn run_read(&self, run: ReplayedRun) -> RunGetResult {
        let opened = run.opened.clone().unwrap_or_else(|| RunOpened {
            run_id: run.run_id.clone(),
            label: None,
            budget_usd: None,
            deadline: None,
        });
        let nodes = self.live.read(|r| {
            run.nodes
                .iter()
                .filter_map(|id| r.tree().get(id))
                .filter_map(|n| {
                    let pane = lock(&self.panes).has_live(&n.agent_id);
                    super::summary::summarize_spent(n, pane, &self.spending).ok()
                })
                .collect::<Vec<_>>()
        });
        let spent_usd = nodes.iter().filter_map(|n| n.spent_usd).fold(
            marion_core::price::Usd::ZERO,
            marion_core::price::Usd::saturating_add,
        );
        RunGetResult {
            run_id: run.run_id,
            state: run.state,
            label: opened.label,
            budget_usd: opened.budget_usd,
            spent_usd,
            deadline: opened.deadline,
            nodes,
        }
    }

    /// `run/cancel`: end the run. The operator's alone.
    pub(super) fn run_cancel(
        &self,
        p: &RunCancelParams,
        peer: Peer,
    ) -> Result<RunCancelResult, RpcError> {
        super::root_spawn_authorized(peer)?;
        self.end_run(&p.run_id, None, p.force.then_some(peer))
    }

    /// **End run `run_id`**: journal that it is stopping (so it admits nothing more, after a restart
    /// too), cancel each live member at the top of the run's tree — as `node/cancel` would, keeping
    /// the work each committed, or killed now where `force` carries the caller's peer — and journal
    /// it closed. `note` says why where it was not the operator's call.
    pub(super) fn end_run(
        &self,
        run_id: &RunId,
        note: Option<String>,
        force: Option<Peer>,
    ) -> Result<RunCancelResult, RpcError> {
        let run = self.opened_run(run_id)?;
        let stopping = run.state.on(RunEvent::Cancel).map_err(|state| {
            RpcError::refused(
                "run_id",
                format!(
                    "run `{}` is {}; there is nothing left to cancel.",
                    run_id.0,
                    state.word()
                ),
                "run",
            )
        })?;
        if run.state != stopping {
            self.journal_now(RecordKind::RunCancelRequested(RunCancelRequested {
                run_id: run_id.clone(),
                note,
            }))
            .map_err(|e| {
                RpcError::internal(format!(
                    "marion could not journal the cancel, so nothing was cancelled: {e}"
                ))
            })?;
        }
        // Listed under the spawn decision: a member's launch either journaled its intent before
        // this read, or reads the cancel under the same lock and is refused.
        let tops = {
            let _decision = lock(&self.spawn_decision);
            self.live_tops(run_id)
        };
        // At once rather than one grace after another: the members end together.
        let ended: Vec<CancelledNode> = std::thread::scope(|scope| {
            let each: Vec<_> = tops
                .iter()
                .map(|id| scope.spawn(move || self.end_member(id, run_id, force)))
                .collect();
            each.into_iter()
                .filter_map(|h| h.join().ok())
                .flatten()
                .collect()
        });
        self.journal_now(RecordKind::RunClosed(RunClosed {
            run_id: run_id.clone(),
        }))
        .map_err(|e| {
            RpcError::internal(format!(
                "marion ended the run's members and could not journal it closed: {e}"
            ))
        })?;
        Ok(RunCancelResult {
            run_id: run_id.clone(),
            nodes: ended,
        })
    }

    /// The run's live members whose parent is not a live member: cancelling each ends the rest.
    fn live_tops(&self, run_id: &RunId) -> Vec<AgentId> {
        self.live.refresh();
        self.live.read(|r| {
            let tree = r.tree();
            let Some(run) = tree.run(run_id) else {
                return Vec::new();
            };
            let live: Vec<&AgentId> = run
                .nodes
                .iter()
                .filter(|id| {
                    tree.get(id).is_some_and(|n| {
                        !n.state.is_terminal() && n.reap_state == marion_core::node::ReapState::Live
                    })
                })
                .collect();
            live.iter()
                .filter(|id| {
                    let parent = tree.get(id).and_then(|n| n.parent_id());
                    !parent.is_some_and(|p| live.contains(&p))
                })
                .map(|id| (*id).clone())
                .collect()
        })
    }

    /// End one member and everything below it; one that ended on its own meanwhile is no failure.
    fn end_member(&self, id: &AgentId, run_id: &RunId, force: Option<Peer>) -> Vec<CancelledNode> {
        let ended = match force {
            Some(peer) => self
                .node_kill(
                    &NodeKillParams {
                        agent_id: id.clone(),
                    },
                    peer,
                )
                .map(|_| {
                    vec![CancelledNode {
                        agent_id: id.clone(),
                        forced: true,
                    }]
                }),
            None => self.cancel_tree(
                id,
                CancelBy::Run {
                    run_id: run_id.clone(),
                },
            ),
        };
        ended.unwrap_or_else(|e| {
            eprintln!(
                "marion: run {}'s cancel did not end {}: {}",
                run_id.0, id.0, e.message
            );
            Vec::new()
        })
    }

    /// **The run a new node joins**: the one its spawn named, or its parent's. A node's children
    /// are in its own run, so a spawn under a parent may name only that run, and a parent in no
    /// run may name none — joining a run is the operator's to grant. The run must be taking members.
    /// Called under the spawn decision, so a run being cancelled admits no one past its cancel.
    pub(super) fn run_to_join(
        &self,
        asked: Option<&RunId>,
        parent: Option<&AgentId>,
    ) -> Result<Option<RunId>, RpcError> {
        self.live.refresh();
        let inherited = parent.and_then(|p| {
            self.live
                .read(|r| r.tree().get(p).and_then(|n| n.intent.as_ref()?.run.clone()))
        });
        let run = match (asked, inherited, parent) {
            (Some(asked), Some(own), _) if *asked != own => {
                return Err(RpcError::refused(
                    "run",
                    format!(
                        "a node's children are in its own run (`{}`), and this spawn named \
                         another; joining a run is the operator's to grant.",
                        own.0
                    ),
                    "run",
                ));
            }
            (Some(_), None, Some(_)) => {
                return Err(RpcError::refused(
                    "run",
                    "the node this spawn is under is in no run, so its children are in none; \
                     only the operator puts a node into a run.",
                    "run",
                ));
            }
            (asked, inherited, _) => asked.cloned().or(inherited),
        };
        let Some(run_id) = run else {
            return Ok(None);
        };
        let state = self.opened_run(&run_id)?.state;
        state.on(RunEvent::Join).map_err(|state| {
            RpcError::refused(
                "run",
                format!(
                    "run `{}` is {} and takes no new member.",
                    run_id.0,
                    state.word()
                ),
                "run",
            )
        })?;
        Ok(Some(run_id))
    }

    /// **A member's wall clock, never longer than what is left of its run's**: `asked`, clamped
    /// to the run's deadline. Refused where the run's clock is spent — a member that could only be
    /// killed at once. A spawn in no run, or in a run with no clock, keeps `asked`.
    pub(super) fn run_wall_secs(&self, asked: u64, run: Option<&RunId>) -> Result<u64, RpcError> {
        let Some(run_id) = run else {
            return Ok(asked);
        };
        let deadline = self.opened_run(run_id)?.opened.and_then(|o| o.deadline);
        let Some(deadline) = deadline else {
            return Ok(asked);
        };
        let left = deadline
            .0
            .duration_since(std::time::SystemTime::now())
            .map_or(0, |d| d.as_secs());
        if left == 0 {
            return Err(RpcError::refused(
                "timeout_secs",
                format!(
                    "run `{}`'s wall clock is spent, so a member could only be killed as it \
                     started. Nothing was spawned.",
                    run_id.0
                ),
                "run",
            ));
        }
        Ok(asked.min(left))
    }

    /// **A run's budget line crossed**: the limit ends the run, its members cancelled as by
    /// `run/cancel`; the warn line is said on the supervisor's log, since a run has no turn to
    /// take a warning. Run on the budget enforcer's thread.
    pub(super) fn run_budget_crossed(&self, run_id: &RunId, c: &crate::budget::Crossing) {
        match c.level {
            marion_core::budget::BudgetLevel::Warn => eprintln!(
                "marion: run {} has spent {} of its {} tokens",
                run_id.0, c.spent, c.limit
            ),
            marion_core::budget::BudgetLevel::Stop => {
                let note = format!(
                    "its budget was spent: {} tokens against a limit of {}",
                    c.spent, c.limit
                );
                if let Err(e) = self.end_run(run_id, Some(note), None) {
                    eprintln!(
                        "marion: run {} spent its budget and could not be ended: {}",
                        run_id.0, e.message
                    );
                }
            }
        }
    }

    /// **A restart keeps every run its predecessor left**: an open run's budget goes back in the
    /// book with every member's recorded spend under it, so what it has left is what it had; a run
    /// left stopping is ended, as its cancel would have.
    pub(super) fn reopen_runs(&self) {
        if self.spawn_env.is_none() {
            return;
        }
        self.live.refresh();
        let runs: Vec<ReplayedRun> = self.live.read(|r| {
            r.tree()
                .runs()
                .iter()
                .filter(|run| run.opened.is_some() && run.state != RunState::Closed)
                .cloned()
                .collect()
        });
        for run in runs {
            match run.state {
                RunState::Open => {
                    self.book_run(&run.run_id, run.opened.as_ref().and_then(|o| o.budget_usd));
                    for id in &run.nodes {
                        self.register_budget(id);
                    }
                }
                RunState::Cancelling => {
                    if let Err(e) = self.end_run(&run.run_id, None, None) {
                        eprintln!(
                            "marion: run {} was being cancelled and could not be ended: {}",
                            run.run_id.0, e.message
                        );
                    }
                }
                RunState::Closed => {}
            }
        }
    }
}

//! The forest's projection — §5.6's tree pane, and **M5 clause 3's greying** (§9, §3.3).
//!
//! # The two halves, and where the seam is
//!
//! §9's M5 asks for *"`marion doctor` reporting their differing capabilities and the UI greying out
//! what they cannot do"*. `marion-tui`'s [`marion_tui::tree`] is the *drawing*: it paints an
//! unavailable action in [`marion_tui::tree::greyed`] and an available one plain, and it has no way
//! to find out which is which — it does not depend on `marion-harness` and cannot name a harness.
//!
//! This module is the half that decides, and it decides through
//! [`crate::doctor::capabilities_at`] — **the same function `marion doctor` builds its capability
//! column from, on the same `(harness, harness_version, surfaces)` key §3.3 specifies**. Not a
//! table that agrees with doctor's; doctor's.
//! `the_trees_greying_is_doctors_own_answer_at_every_key` is what says so in a way that fails if it
//! stops being true.
//!
//! ## Why the key needs all three components, with the row that proves each
//!
//! * **harness** — obviously.
//! * **version** — `codex exec resume` was measured on 0.146.0 and marion claims nothing before it
//!   (§9's M1). A tree that dropped the version would publish `resume` for a 0.145.0 node.
//! * **surfaces** — §3.4 gives claude-code a `Typed(StreamJson)` control plane headless and §3.4's
//!   `opaque` on a pane, and the ceiling clips `permissions` off the second. A tree that keyed
//!   every node on the node row would offer a pane node a permission routing it does not have,
//!   which is precisely the defect clause 3 names. [`marion_core::proto::NodeSummary::pane`] is how the
//!   third component reaches a client.
//!
//! # Where the screen went
//!
//! The screen that drew this projection is now the home screen's Watch tab
//! ([`crate::home`]), which `marion ls` and `marion tree` open. What stays here is the part both it
//! and the line-oriented verbs (`list`, `steer`, `cancel`, `ls <id>`) read: the projection of a
//! [`NodeSummary`] into a row, its greying, its attention reason, short ids, and [`Subscription`] —
//! one live `tree/subscribe` kept current. Enter still runs [`crate::attach::run`] after leaving
//! the screen, for the reason this module always gave: a second attach client would be a second
//! write-lease story, and §5.3's one-writer rule is exactly the kind of invariant two
//! implementations diverge on.
//!
//! # What is not here
//!
//! §5.6 also lists *"permission and elicitation queues"*. They are not built. No acceptance
//! criterion names them, marion denies every permission today (§11 item 22), and a queue rendering
//! decisions marion has already made would be a widget with nothing to show.
//!
//! [`NodeSummary`]: marion_core::proto::NodeSummary
//! [`Subscription`]: crate::tree::Subscription

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use marion_core::contract::AgentId;
use marion_core::harness::Harness;
use marion_core::node::{NodeState, ReapState};
use marion_core::proto::{Call, Event, Frame, MethodResult, NodeSummary, RequestId};
use marion_harness::{Capabilities, ExecutionSurfaces};
use marion_tui::tree::{self, Action, Tone, Tree};

use crate::doctor::{SurfaceRole, capabilities_at, surfaces_at};
pub use crate::node_label::{
    label_of, race_note, resolve_node, review_note, short_id, state_label, widened_note,
    workflow_note,
};

/// **The greying, at §3.3's whole key.** All ten fields, always — the absent ones greyed rather
/// than omitted, because §9's clause is *"greying out what they cannot do"* and an action that is
/// simply not drawn tells an operator nothing about whether it exists.
///
/// The `None` arm is a node the supervisor reports as running on a pane surface whose adapter
/// declares none. `marion run --pane` refuses such a harness by name, so it is unreachable through
/// marion's own commands; it is answered with [`Capabilities::NONE`] rather than by falling back to
/// the node row, because §3.3's *degrade visibly* makes the understated answer the safe one and the
/// fallback would be the widening this whole module exists to prevent.
pub fn actions_for(node: &NodeSummary) -> Vec<Action> {
    let (harness, version, surfaces) = key_of(node);
    let caps = match surfaces {
        Some(s) => capabilities_at(harness, version, &s),
        None => Capabilities::NONE,
    };
    let granted = caps.granted();
    Capabilities::FIELDS
        .iter()
        .map(|f| Action::new(*f, granted.contains(f)))
        .collect()
}

/// **§3.3's key, read off one node summary** — `(harness, harness_version, surfaces)`.
///
/// Split out from [`actions_for`] rather than inlined, and the reason is a hole a test could not
/// otherwise reach. **No shipped adapter's surfaces vary with the version today**: claude-code's
/// `advertised` row ignores it, and codex's `resume` — the one row that reads it — is clipped by
/// the `LaunchOnly` ceiling on the surfaces `CodexAdapter` actually declares. So a mutation that
/// dropped `harness_version` on the way into `capabilities_at` would change **no capability of any
/// node marion can spawn**, and every end-to-end assertion would still pass while §3.3's key had
/// quietly become two components.
///
/// `the_version_reaches_the_key_rather_than_being_dropped_on_the_way` asserts against *this*
/// instead, which is a claim about the plumbing and stays true the day an adapter's surfaces do
/// vary with the version — which is the day the hole would otherwise become a wrong answer.
pub fn key_of(node: &NodeSummary) -> (Harness, Option<&str>, Option<ExecutionSurfaces>) {
    (
        node.harness,
        node.harness_version.as_deref(),
        surfaces_at(node.harness, SurfaceRole::of(node.pane)),
    )
}

/// One wire summary as one tree row.
///
/// The label is the node's `name` where it has one — §2's `node/rename` is what puts a name there —
/// and its agent type plus [`short_id`] where it does not. Not the whole id: a UUID is wider than
/// the tree column, and every id in one forest shares its leading time-ordered group, so the whole
/// id told nodes apart by exactly the characters that were clipped. The full id is in the detail
/// pane, where `marion attach` can be copied from.
pub fn row(node: &NodeSummary) -> tree::Node {
    let id = node.agent_id.0.as_str();
    tree::Node {
        id: id.to_string(),
        parent: node.parent_id.as_ref().map(|p| p.0.clone()),
        label: label_of(node),
        state: state_label(node.state, node.reap_state),
        tone: tone_of(node.state, node.reap_state),
        actions: actions_for(node),
        // What the operator is asked to do comes first; otherwise the conservative key is the
        // right answer for an unread version (§3.3), and the strip should say that is why, rather
        // than let ten greyed words read as "this harness cannot".
        note: node.attention.clone().or_else(|| {
            node.harness_version
                .is_none()
                .then(|| "harness version unknown".to_string())
        }),
    }
}

/// The tree id of a workflow run's header row. Not an agent id, like a race's
/// ([`race_row_id`]).
pub fn workflow_row_id(wf_id: &marion_core::workflow::WorkflowId) -> String {
    format!("workflow:{}", wf_id.0)
}

/// The workflow run a tree row heads, if it is a run's header row.
pub fn workflow_of_row(id: &str) -> Option<&str> {
    id.strip_prefix("workflow:")
}

/// **A workflow run, summed from its step nodes** — the header row's facts, as a race's are from
/// its seats: the run's name and step count, the step it is on (and the review round), which node
/// that is, its spend against its budget in dollars, its clock, and how it closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowSummary {
    pub name: String,
    pub steps: u8,
    /// `(step, round, step id)` of the latest step any node ran.
    pub current: Option<(u8, u8, String)>,
    /// The node the run is on: the latest step's running node, else its last.
    pub current_node: Option<String>,
    pub tokens: Option<u64>,
    /// What its steps' nodes spent, and how it was priced: an estimate where any part rested on
    /// the fallback rate, so a view showing it carries the mark ([`marion_core::price::Cost`]).
    pub spent: Option<marion_core::price::Cost>,
    pub budget: Option<marion_core::price::Usd>,
    /// From the first step's start to now, or to the last end once closed.
    pub elapsed_secs: Option<u64>,
    pub closed: Option<marion_core::workflow::Outcome>,
}

impl WorkflowSummary {
    pub fn of(
        wf_id: &marion_core::workflow::WorkflowId,
        nodes: &[NodeSummary],
        now: std::time::SystemTime,
    ) -> WorkflowSummary {
        let steps: Vec<(&NodeSummary, &marion_core::proto::model::WorkflowBadge)> = nodes
            .iter()
            .filter_map(|n| Some((n, n.workflow.as_ref().filter(|b| &b.wf_id == wf_id)?)))
            .collect();
        let latest = steps.iter().map(|(_, b)| (b.step, b.round)).max();
        let at_latest = || {
            steps
                .iter()
                .filter(move |(_, b)| Some((b.step, b.round)) == latest)
        };
        let current_node = at_latest()
            .find(|(n, _)| !n.state.is_terminal())
            .or_else(|| at_latest().next_back())
            .map(|(n, _)| n.agent_id.0.clone());
        let first = steps.first().map(|(_, b)| *b);
        let closed = steps.iter().find_map(|(_, b)| b.closed);
        let started = steps
            .iter()
            .filter_map(|(n, _)| n.started_at)
            .map(|t| t.0)
            .min();
        let until = if closed.is_some() {
            steps
                .iter()
                .filter_map(|(n, _)| n.ended_at)
                .map(|t| t.0)
                .max()
        } else {
            Some(now)
        };
        WorkflowSummary {
            name: first.map(|b| b.name.clone()).unwrap_or_default(),
            steps: first.map_or(0, |b| b.steps),
            current: at_latest()
                .next()
                .map(|(_, b)| (b.step, b.round, b.step_id.clone())),
            current_node,
            tokens: steps
                .iter()
                .filter_map(|(n, _)| n.tokens)
                .fold(None, |sum: Option<u64>, t| Some(sum.unwrap_or(0) + t)),
            spent: steps
                .iter()
                .filter_map(|(n, _)| {
                    n.spent_usd.map(|usd| marion_core::price::Cost {
                        usd,
                        basis: n.spent_basis,
                    })
                })
                .fold(None, |sum: Option<marion_core::price::Cost>, c| {
                    Some(sum.unwrap_or_default().plus(c))
                }),
            budget: first.and_then(|b| b.budget_usd),
            elapsed_secs: started
                .zip(until)
                .and_then(|(s, u)| u.duration_since(s).ok())
                .map(|d| d.as_secs()),
            closed,
        }
    }

    /// The header row's label: `workflow ship · 3/4 gate r2 · Σ$1.40/$20.00 · 12m04s`, or how it
    /// closed in place of the step once it has.
    pub fn label(&self) -> String {
        use marion_tui::home::text::elapsed;
        let mut parts = vec![format!("workflow {}", self.name)];
        match (self.closed, &self.current) {
            (Some(outcome), _) => parts.push(outcome.word().to_string()),
            (None, Some((step, round, id))) => {
                let mut at = format!("{}/{} {id}", u16::from(*step) + 1, self.steps);
                if *round > 0 {
                    at.push_str(&format!(" r{}", u16::from(*round) + 1));
                }
                parts.push(at);
            }
            (None, None) => parts.push("starting".into()),
        }
        // The row stays compact: dollars only; the preview's budget line carries the mark.
        match (self.spent.map(|c| c.usd), self.budget) {
            (t, Some(b)) => parts.push(format!("Σ{}/{b}", t.unwrap_or_default())),
            (Some(t), None) => parts.push(format!("Σ{t}")),
            (None, None) => {}
        }
        if let Some(secs) = self.elapsed_secs {
            parts.push(elapsed(secs));
        }
        parts.join(" · ")
    }

    pub fn tone(&self) -> Tone {
        match self.closed {
            Some(marion_core::workflow::Outcome::Succeeded) => Tone::Done,
            Some(_) => Tone::Failed,
            None => Tone::Live,
        }
    }

    /// The run's state as one word: how it closed, or `running`.
    pub fn state_word(&self) -> &'static str {
        self.closed.map_or("running", |o| o.word())
    }

    /// **What the run spent, against its budget**: `budget $1.40 of $20.00`, or
    /// `spent $1.40 (no budget)`. A [`marion_core::price::Cost`], so a figure resting on the
    /// fallback rate reads `$1.40 (estimate)`. The one spelling the preview, `marion workflow
    /// status` and `workflow run`'s last line print.
    pub fn spend_words(&self) -> String {
        let spent = self.spent.unwrap_or_default();
        match self.budget {
            Some(b) => format!("budget {spent} of {b}"),
            None => format!("spent {spent} (no budget)"),
        }
    }
}

/// The workflow run `target` names among `nodes`' step badges: its whole id, or a start of one
/// that only it has. `None` where no run matches, or more than one does.
pub fn resolve_workflow(
    target: &str,
    nodes: &[NodeSummary],
) -> Option<marion_core::workflow::WorkflowId> {
    let mut runs: Vec<&marion_core::workflow::WorkflowId> = nodes
        .iter()
        .filter_map(|n| n.workflow.as_ref().map(|b| &b.wf_id))
        .filter(|id| id.0.starts_with(target))
        .collect();
    runs.sort();
    runs.dedup();
    match runs.as_slice() {
        [one] => Some((*one).clone()),
        many => many
            .iter()
            .find(|id| id.0 == target)
            .map(|id| (*id).clone()),
    }
}

/// **A workflow run as one `marion ls` line**: `<glyph> <state> <label> <wf id>`, the header
/// `ls --plain` prints above the run's step nodes, as the tree's header row heads them.
pub fn workflow_list_line(
    wf_id: &marion_core::workflow::WorkflowId,
    nodes: &[NodeSummary],
    now: std::time::SystemTime,
) -> String {
    let s = WorkflowSummary::of(wf_id, nodes, now);
    format!(
        "{} {} {} {}",
        s.tone().glyph(),
        s.state_word(),
        s.label(),
        wf_id.0
    )
}

/// **A workflow run's status, as `marion workflow status` and `marion ls <wf id>` print it**: its
/// [`workflow_list_line`], what it spent against its budget, then every step of the run as
/// `marion workflow run`'s scoreboard prints it ([`StepRow::lines`]) — run, skipped, landed or
/// not yet reached — each followed by its nodes' `marion ls` lines. The head and spend are read off
/// the step nodes, as the home screen's header row and preview are; the steps off the journal's
/// workflow records ([`crate::workflow::recorded_steps`]). Where those are not to be had (`steps`
/// empty), each step's nodes in step order.
///
/// [`StepRow::lines`]: marion_core::workflow::StepRow::lines
pub fn workflow_status_lines(
    wf_id: &marion_core::workflow::WorkflowId,
    nodes: &[NodeSummary],
    now: std::time::SystemTime,
    steps: &[marion_core::workflow::StepRow],
) -> Vec<String> {
    let s = WorkflowSummary::of(wf_id, nodes, now);
    let mut ran: Vec<(&NodeSummary, &marion_core::proto::model::WorkflowBadge)> = nodes
        .iter()
        .filter_map(|n| Some((n, n.workflow.as_ref().filter(|b| &b.wf_id == wf_id)?)))
        .collect();
    ran.sort_by_key(|(_, b)| (b.step, b.round));
    let mut lines = vec![
        workflow_list_line(wf_id, nodes, now),
        format!("  {}", s.spend_words()),
    ];
    if steps.is_empty() {
        for (n, b) in ran {
            let mut step = format!("step {}/{} {}", u16::from(b.step) + 1, s.steps, b.step_id);
            if b.round > 0 {
                step.push_str(&format!(" r{}", u16::from(b.round) + 1));
            }
            lines.push(format!("  {step}  {}", list_line(n)));
        }
        return lines;
    }
    let closed = ran.iter().any(|(_, b)| b.closed.is_some());
    for (i, row) in steps.iter().enumerate() {
        let mine: Vec<_> = ran
            .iter()
            .filter(|(_, b)| usize::from(b.step) == i)
            .collect();
        lines.extend(row.lines(
            i + 1,
            undecided(closed, !mine.is_empty() || !row.nodes.is_empty()),
        ));
        for (n, b) in mine {
            let round = match b.round {
                0 => String::new(),
                r => format!("r{} ", u16::from(r) + 1),
            };
            lines.push(format!("   {round}{}", list_line(n)));
        }
    }
    lines
}

/// **What a step with no verdict yet is**: running where it has started a node and pending where
/// it has not, while the run is open; once it closed, not reached, or not decided where a node of
/// it had started.
fn undecided(closed: bool, started: bool) -> &'static str {
    match (closed, started) {
        (true, false) => "not reached",
        (true, true) => "not decided",
        (false, true) => "running",
        (false, false) => "pending",
    }
}

/// **The node a task id names**, from the project's journal: a backgrounded spawn hands its parent
/// the child's task id as its handle, and that is the id a parent's operator has to hand. Whole or
/// as an unambiguous prefix; `None` where no node's task matches, or more than one does.
pub fn agent_of_task(repo: &Path, state_dir: &Path, task: &str) -> Option<AgentId> {
    let project =
        marion_core::paths::ProjectDir::new(state_dir, &crate::socket::project_root(repo));
    let replay = crate::journal::read(&project).ok()?;
    agent_of_task_in(&replay, task)
}

/// [`agent_of_task`] over a journal already read.
pub fn agent_of_task_in(replay: &marion_core::registry::Replay, task: &str) -> Option<AgentId> {
    let tasks = || {
        replay
            .nodes()
            .iter()
            .filter_map(|n| Some((n.task_id()?.0.as_str(), &n.agent_id)))
    };
    if let Some((_, agent)) = tasks().find(|(t, _)| *t == task) {
        return Some(agent.clone());
    }
    let mut hits = tasks().filter(|(t, _)| !task.is_empty() && t.starts_with(task));
    match (hits.next(), hits.next()) {
        (Some((_, agent)), None) => Some(agent.clone()),
        _ => None,
    }
}

/// **A recorded workflow run's status**, for a run no step node names: its head line, then every
/// step as [`workflow_status_lines`] prints one ([`crate::workflow::recorded_steps`]'s rows).
pub fn workflow_record_lines(
    run: &marion_core::registry::ReplayedWorkflow,
    steps: &[marion_core::workflow::StepRow],
) -> Vec<String> {
    let mut lines = vec![workflow_record_head(run)];
    for (i, row) in steps.iter().enumerate() {
        lines.extend(row.lines(
            i + 1,
            undecided(run.closed.is_some(), !row.nodes.is_empty()),
        ));
    }
    lines
}

/// **The recorded workflow run `target` names**: by its whole id, or a start of it only one run
/// in the journal has.
pub fn recorded_workflow<'a>(
    replay: &'a marion_core::registry::Replay,
    target: &str,
) -> Option<&'a marion_core::registry::ReplayedWorkflow> {
    let runs: Vec<&marion_core::registry::ReplayedWorkflow> = replay
        .workflows()
        .iter()
        .filter(|w| w.wf_id.0.starts_with(target))
        .collect();
    match runs.as_slice() {
        [one] => Some(*one),
        many => many.iter().find(|w| w.wf_id.0 == target).copied(),
    }
}

/// A recorded workflow run's head line: `workflow <name> <wf id> — <state>`.
fn workflow_record_head(run: &marion_core::registry::ReplayedWorkflow) -> String {
    let name = run.opened.as_ref().map_or("?", |o| o.name.as_str());
    let state = match (&run.closed, run.cancel_requested) {
        (Some(outcome), _) => outcome.word(),
        (None, true) => "cancelling",
        (None, false) => "running",
    };
    format!("workflow {name} {} — {state}", run.wf_id.0)
}

/// **The workflow runs no step node names**, each as its recorded head line
/// ([`workflow_record_lines`]' first): a run whose first step failed before it launched a node,
/// which a list built from the nodes would otherwise leave out. In the journal's order.
pub fn nodeless_workflow_lines(
    replay: &marion_core::registry::Replay,
    nodes: &[NodeSummary],
) -> Vec<String> {
    replay
        .workflows()
        .iter()
        .filter(|w| {
            !nodes
                .iter()
                .any(|n| n.workflow.as_ref().is_some_and(|b| b.wf_id == w.wf_id))
        })
        .map(workflow_record_head)
        .collect()
}

/// The tree id of a race's header row. Not an agent id: nothing is launched or attached by it, and
/// [`race_of_row`] is how a view tells the two apart.
pub fn race_row_id(race_id: &marion_core::race::RaceId) -> String {
    format!("race:{}", race_id.0)
}

/// The race a tree row heads, if it is a race's header row.
pub fn race_of_row(id: &str) -> Option<&str> {
    id.strip_prefix("race:")
}

/// **A race, summed from its seats** — the header row's facts. A race has no node of its own, so
/// everything here is read off the seats' summaries: how many, how many ended, the verdict once
/// decided, and the tokens they have spent so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaceSummary {
    pub race_id: marion_core::race::RaceId,
    pub seats: usize,
    pub ended: usize,
    /// The winning seat's label, or `Some(None)` once decided with no winner.
    pub decided: Option<Option<String>>,
    pub tokens: Option<u64>,
}

impl RaceSummary {
    pub fn of(race_id: &marion_core::race::RaceId, nodes: &[NodeSummary]) -> RaceSummary {
        use marion_core::race::SeatVerdict;
        let seats: Vec<&NodeSummary> = nodes
            .iter()
            .filter(|n| n.race.as_ref().is_some_and(|b| &b.race_id == race_id))
            .collect();
        let decided = seats
            .iter()
            .any(|n| n.race.as_ref().is_some_and(|b| b.verdict.is_some()))
            .then(|| {
                seats
                    .iter()
                    .find(|n| {
                        n.race
                            .as_ref()
                            .is_some_and(|b| b.verdict == Some(SeatVerdict::Won))
                    })
                    .map(|n| {
                        let seat = n.race.as_ref().map_or(0, |b| b.seat);
                        format!("#{seat} {}", n.agent_type)
                    })
            });
        let tokens = seats
            .iter()
            .filter_map(|n| n.tokens)
            .fold(None, |sum: Option<u64>, t| Some(sum.unwrap_or(0) + t));
        RaceSummary {
            race_id: race_id.clone(),
            seats: seats.len(),
            ended: seats.iter().filter(|n| n.state.is_terminal()).count(),
            decided,
            tokens,
        }
    }

    /// The header row's label: the race, its seat count, and how far it has got.
    pub fn label(&self) -> String {
        let head = format!("race {} · {} agents", short_id(&self.race_id.0), self.seats);
        match &self.decided {
            Some(Some(winner)) => format!("{head} · {winner} won"),
            Some(None) => format!("{head} · no winner"),
            None => format!("{head} · {} of {} done", self.ended, self.seats),
        }
    }

    pub fn tone(&self) -> Tone {
        match &self.decided {
            Some(Some(_)) => Tone::Done,
            Some(None) => Tone::Failed,
            None => Tone::Live,
        }
    }
}

/// [`resolve_node`] over one `tree/subscribe` snapshot.
pub fn resolve_target(arg: &str, nodes: &[NodeSummary]) -> Result<AgentId, String> {
    resolve_node(arg, nodes.iter().map(|n| n.agent_id.0.as_str()))
}

/// The [`Tone`] of a node's state, decided from the same two fields as [`state_label`] and by
/// the same precedence: an exit outranks a reap state, which outranks the live state.
///
/// `Cancelled` and `Unreported` are not failures — the first is a decision and the second an
/// absence — and `Orphaned` is §7.2's *"no record of deciding"*, so all three take the grey the
/// strip uses for *unmeasured*: not a fault, and not a fact either.
fn tone_of(state: NodeState, reap: ReapState) -> Tone {
    use marion_core::contract::ExitStatus;
    match (state, reap) {
        (NodeState::Exited(ExitStatus::Ok), _) => Tone::Done,
        (NodeState::Exited(ExitStatus::Failed | ExitStatus::TimedOut | ExitStatus::Killed), _) => {
            Tone::Failed
        }
        (NodeState::Exited(ExitStatus::Cancelled | ExitStatus::Unreported), _) => Tone::Unknown,
        (NodeState::LaunchFailed, _) => Tone::Failed,
        (_, ReapState::Orphaned | ReapState::ReapedIdle) => Tone::Unknown,
        (NodeState::Blocked(_), ReapState::Live) => Tone::Blocked,
        (_, ReapState::Live) => Tone::Live,
    }
}

/// **Why `node` needs an operator, or `None` when it does not** — the attention queue's one rule.
///
/// Three classes, and the reason is the row's own [`state_label`] word so the queue and the tree
/// can never name one node two ways:
///
/// * **blocked** — waiting on somebody: a permission, an elicitation, its own descendants;
/// * **an exit that went wrong or went unreported** — `Failed`, `TimedOut`, `Killed`,
///   `Unreported`. A failed verification is already `Exited(Failed)` (§5.4), so it is here with
///   no field of its own — and a **launch that failed** before its process existed, with the
///   abort's reason;
/// * **orphaned** — §7.2's *no record of deciding*: marion cannot say what became of it.
///
/// Not a clean exit, not a cancel (a decision somebody already made) — **except a cancel whose
/// abort was ignored**, `abort ignored`: the node's row had an abort, and marion still had to kill
/// it — not a reap, not a live state. The precedence is [`state_label`]'s: an exit outranks a reap
/// state, which outranks the live state. Decided from the summary's state fields and its cancel
/// only — never from a pane's screen — with the supervisor's [`NodeSummary::attention`] after the
/// word where it says what to do.
pub fn attention_of(node: &NodeSummary) -> Option<String> {
    use marion_core::contract::ExitStatus;
    let (state, reap) = (node.state, node.reap_state);
    // A cancel is a decision, but a node that had an abort and ignored it — marion had to kill
    // it — is worth a look: its harness did not stop when asked.
    if matches!(state, NodeState::Exited(ExitStatus::Cancelled))
        && node
            .cancel
            .as_ref()
            .is_some_and(|c| c.forced && c.had_abort)
    {
        return Some("abort ignored".into());
    }
    let needs = match (state, reap) {
        (NodeState::Exited(ExitStatus::Ok | ExitStatus::Cancelled), _) => false,
        (NodeState::Exited(_), _) => true,
        (NodeState::LaunchFailed, _) => true,
        (_, ReapState::Orphaned) => true,
        (_, ReapState::ReapedIdle) => false,
        (NodeState::Blocked(_), ReapState::Live) => true,
        (_, ReapState::Live) => false,
    };
    let label = state_label(state, reap);
    needs.then(|| match &node.attention {
        Some(what) => format!("{label}: {what}"),
        None => label,
    })
}

/// What `Enter` does to `node`: the id to attach to, or the sentence saying why not.
///
/// [`NodeSummary::pane`] is the whole test. `attach::run` would reach the same refusal from the
/// supervisor — a headless node has no display plane to lease — but only after this screen had
/// left the alternate buffer, so its `eprintln!` landed under the frame that repainted over it.
pub fn open_target(node: &NodeSummary) -> Result<&str, String> {
    if node.pane {
        Ok(node.agent_id.0.as_str())
    } else {
        Err(format!(
            "{} {} is headless; Enter opens pane agents only.",
            node.agent_type,
            short_id(&node.agent_id.0)
        ))
    }
}

/// Build the flattened tree from a snapshot, preserving the selection where the node survives.
pub fn build(nodes: &[NodeSummary], keep: Option<&str>) -> Tree {
    let mut t = Tree::new(with_race_rows(nodes));
    if let Some(id) = keep {
        t.select(id);
    }
    t
}

/// Every node's row, with each race's seats gathered under one header row placed where its seats'
/// shared parent put them, and each workflow run's step nodes — a race step's header included —
/// under one header row of the run's. Neither has a node of its own, so each header is made here,
/// from the nodes under it, and carries no actions.
fn with_race_rows(nodes: &[NodeSummary]) -> Vec<tree::Node> {
    let mut rows: Vec<tree::Node> = Vec::with_capacity(nodes.len());
    let mut races: Vec<marion_core::race::RaceId> = Vec::new();
    let mut runs: Vec<marion_core::workflow::WorkflowId> = Vec::new();
    let now = std::time::SystemTime::now();
    for n in nodes {
        let mut r = row(n);
        if let Some(wf) = &n.workflow {
            if !runs.contains(&wf.wf_id) {
                runs.push(wf.wf_id.clone());
                let run = WorkflowSummary::of(&wf.wf_id, nodes, now);
                rows.push(tree::Node {
                    id: workflow_row_id(&wf.wf_id),
                    parent: r.parent.clone(),
                    label: run.label(),
                    state: match run.closed {
                        Some(outcome) => outcome.word().into(),
                        None => "running".into(),
                    },
                    tone: run.tone(),
                    actions: Vec::new(),
                    note: None,
                });
            }
            // A step node is the operator's own; a race step's seats go under the race's header,
            // which goes under the run's.
            if r.parent.is_none() {
                r.parent = Some(workflow_row_id(&wf.wf_id));
            }
        }
        if let Some(badge) = &n.race {
            if !races.contains(&badge.race_id) {
                races.push(badge.race_id.clone());
                let race = RaceSummary::of(&badge.race_id, nodes);
                rows.push(tree::Node {
                    id: race_row_id(&badge.race_id),
                    parent: r.parent.clone(),
                    label: race.label(),
                    state: if race.decided.is_some() {
                        "decided".into()
                    } else {
                        "racing".into()
                    },
                    tone: race.tone(),
                    actions: Vec::new(),
                    note: None,
                });
            }
            r.parent = Some(race_row_id(&badge.race_id));
        }
        rows.push(r);
    }
    rows
}

/// Everything that can stop `marion tree` before it starts. See `attach.rs` for why this is a
/// `String`: one exit code, one shape of message, one caller that prints it.
type Refusal = String;

/// **One `tree/subscribe` snapshot, and nothing kept open** — what `marion list` prints.
///
/// The screen's own dial and the screen's own subscribe, so the list and the tree cannot disagree
/// about which supervisor they asked or what its answer adds up to; the notifications that arrive
/// before the answer are folded exactly as the screen folds them. Refuses as `run` does, for
/// `run`'s reason, when nobody is serving.
pub fn snapshot(repo: &Path, state_dir: &Path) -> Result<Vec<NodeSummary>, Refusal> {
    Ok(Subscription::open(repo, state_dir)?.nodes)
}

/// **One node as one `marion list` line**: `<glyph> <state> <agent_type> <agent_id>`, then
/// `parent <short>` for a child.
///
/// The state word is [`state_label`]'s and so, for a node that needs attention, it *is*
/// [`attention_of`]'s reason — `--attention` filters these lines rather than printing another
/// shape. The whole id, unlike the tree row's short one, because a list is what `marion attach`
/// is copied from; the parent short, because it is only there to place the node. A child the
/// operator's opt-in let start wider than its caller ends in [`widened_note`], as its tree row does.
pub fn list_line(node: &NodeSummary) -> String {
    let what = attention_of(node).and(node.attention.as_deref());
    let line = line_of(
        node.state,
        node.reap_state,
        &node.agent_type,
        &node.agent_id,
        node.parent_id.as_ref(),
        what,
    );
    match widened_note(node) {
        Some(note) => format!("{line} · {note}"),
        None => line,
    }
}

/// **A node on a retired harness as one `marion list` line**: [`list_line`]'s shape, from the
/// journal's record of it, with `— retired harness (<name>)` where an attention reason would go —
/// marion can no longer act on it, and says so rather than presenting a harness it cannot run.
/// `None` for a node on a harness this build has.
pub fn retired_line(node: &marion_core::registry::ReplayedNode) -> Option<String> {
    let harness = node.recorded_harness().filter(|h| h.known().is_none())?;
    // Nothing runs a retired harness, so a node its journal leaves live is an orphan, as
    // [`stopped_with_its_supervisor`] reads any node nobody serves.
    let reap = match node.reap_state {
        ReapState::Live if !node.state.is_terminal() => ReapState::Orphaned,
        other => other,
    };
    Some(line_of(
        node.state,
        reap,
        node.agent_type().unwrap_or_default(),
        &node.agent_id,
        node.parent_id(),
        Some(&harness.cli_name()),
    ))
}

/// The one spelling of a list line, whichever record it is read from.
fn line_of(
    state: NodeState,
    reap: ReapState,
    agent_type: &str,
    id: &AgentId,
    parent: Option<&AgentId>,
    what: Option<&str>,
) -> String {
    let mut line = format!(
        "{} {} {agent_type} {}",
        tone_of(state, reap).glyph(),
        state_label(state, reap),
        id.0
    );
    if let Some(parent) = parent {
        line.push_str(" parent ");
        line.push_str(short_id(&parent.0));
    }
    if let Some(what) = what {
        line.push_str(" — ");
        line.push_str(what);
    }
    line
}

/// **A subtree in the words `marion ls` prints**: `Σ1.3M $4.20 14f 12m04s 6 nodes (2 running)` —
/// tokens and what they cost where some node reported them, files its contracts changed, wall
/// clock, and nodes.
pub fn subtree_words(t: &crate::rollup::Totals) -> String {
    use marion_tui::home::text::{elapsed, tokens};
    let mut words = Vec::new();
    if t.claimed > 0 {
        words.push(format!("Σ{} {}", tokens(t.tokens), t.cost()));
    }
    words.push(format!("{}f", t.changed));
    if let Some(wall) = t.wall_to(std::time::SystemTime::now()) {
        words.push(elapsed(wall.as_secs()));
    }
    words.push(format!("{} nodes ({} running)", t.nodes, t.live));
    words.join(" ")
}

/// Dial the supervisor for `repo`, **refusing to start one** (see `run`), and say how the status
/// row should name the project and where a steer dials.
///
/// A supervisor found holding its lock with no listener is waited out for up to
/// [`crate::socket::LEAVING`] ([`crate::client_auth::dial_unless_leaving`]). The TUI dials on its
/// UI thread, so a lock holder that never lets go freezes the screen for that long per dial; one
/// leaving after a run costs milliseconds.
fn dial(key: &Path, state_dir: &Path) -> Result<(UnixStream, String, PathBuf), Refusal> {
    let key = key.to_path_buf();
    let paths = crate::socket::socket_paths(state_dir, &key, crate::socket::own_uid());
    if crate::socket::nobody_is_serving(&paths) {
        // One line. Why marion will not start a supervisor here is `run`'s doc comment.
        return Err(nobody_serving(&key, state_dir));
    }
    // No read bound: the subscribe's own reads block until the answer, and a screen that follows
    // the forest waits on [`Subscription::fd`] in its own `poll(2)` with the socket non-blocking.
    let stream = crate::client_auth::dial_unless_leaving(&paths)
        .map_err(|e| format!("dialling the supervisor for `{}`: {e}", key.display()))?
        // It was on its way out: by now nobody is, as an instant later the check above would say.
        .ok_or_else(|| nobody_serving(&key, state_dir))?;
    // The status row names the worktree, not its `.git`: §2 keys on the common dir, and an
    // operator with three windows open recognises the directory they ran marion in.
    let shown = match key.file_name().and_then(|f| f.to_str()) {
        Some(".git") => key.parent().unwrap_or(&key),
        _ => &key,
    };
    Ok((
        stream,
        shown.display().to_string(),
        paths.socket().to_path_buf(),
    ))
}

/// The refusal for a project no supervisor serves: one line naming the project key and the state
/// dir, and how to start a session there. [`dial`]'s, and [`JournalView::open`]'s for a project
/// whose journal records nothing, so the two cannot drift into two wordings of one fact.
fn nobody_serving(key: &Path, state_dir: &Path) -> Refusal {
    format!(
        "no supervisor is serving `{}` under state dir `{}`; start a session here first \
         (`marion <harness>` or `marion run`) with the same --state-dir / $MARION_STATE_DIR",
        key.display(),
        state_dir.display()
    )
}

/// **The forest as the journal left it**, for a line-oriented verb asked about a project nobody
/// serves any more — every node finished and the supervisor gone.
///
/// The journal is the record the supervisor itself folds (§4.3), so reading it here is the same
/// fold ([`crate::journal::read`]), projected by the same [`crate::handler::summarize`] and detailed
/// by the same [`crate::node_detail::read`] a `tree/subscribe` and a `node/get` answer from. What
/// only a live supervisor knows is absent rather than guessed: no node has a pane, and a spend is
/// the journal's record with no run in progress on top.
///
/// **Strictly a reader.** It starts no supervisor, takes no lock beyond the instant's probe
/// [`crate::socket::nobody_is_serving`] already makes, appends nothing and creates no directory: a
/// look at a finished project must leave it exactly as it was, or looking would change what the
/// next supervisor replays.
pub struct JournalView {
    project: marion_core::paths::ProjectDir,
    replay: marion_core::registry::Replay,
}

impl JournalView {
    /// The journal of the project `repo` names under `state_dir` — **only when nobody is serving
    /// it**. `Ok(None)` is a supervisor serving: its answer is the live one, and the caller dials
    /// it. A project whose journal records no node refuses as `dial` does, because an empty
    /// listing would read as "nothing ran here" when the likelier fact is a different
    /// `--state-dir`.
    pub fn open(repo: &Path, state_dir: &Path) -> Result<Option<JournalView>, Refusal> {
        let key = crate::socket::project_root(repo);
        let paths = crate::socket::socket_paths(state_dir, &key, crate::socket::own_uid());
        if !crate::socket::nobody_is_serving(&paths) {
            return Ok(None);
        }
        let project = marion_core::paths::ProjectDir::new(state_dir, &key);
        let replay = crate::journal::read(&project).map_err(|e| {
            format!(
                "reading the journal at `{}`: {e}",
                project.journal().display()
            )
        })?;
        if replay.nodes().is_empty() {
            return Err(nobody_serving(&key, state_dir));
        }
        Ok(Some(JournalView { project, replay }))
    }

    /// Every node the journal describes, in journal order — what `tree/subscribe`'s snapshot would
    /// have said. A node the supervisor could not project is left out here as it is there.
    pub fn nodes(&self) -> Vec<NodeSummary> {
        let nothing_live = crate::spending::Spending::default();
        self.replay
            .nodes()
            .iter()
            .filter_map(|n| crate::handler::summarize_spent(n, false, &nothing_live).ok())
            .map(stopped_with_its_supervisor)
            .collect()
    }

    /// One node and its detail, by whole or short id ([`resolve_target`]) — what `node/get` with
    /// the activity's tail would have answered.
    pub fn node(
        &self,
        target: &str,
    ) -> Result<(NodeSummary, marion_core::proto::result::NodeDetail), Refusal> {
        let replayed = self.resolve(target)?;
        let mut node = crate::handler::summarize(replayed, false)
            .map_err(|e| e.as_error(&replayed.agent_id).message)?;
        let detail = self.detail(replayed);
        node.tokens = detail.usage.map(|u| u.total());
        Ok((stopped_with_its_supervisor(node), detail))
    }

    /// **A node on a retired harness**, by whole or short id: its [`retired_line`] and what its
    /// files still say — the task, how it ended, its spend. `None` for any other node, which
    /// [`Self::node`] answers. No `NodeSummary` exists for it (there is no `Harness` to name), so
    /// this is the one view `marion ls <id>` has of a node from before its harness's retirement.
    pub fn retired(
        &self,
        target: &str,
    ) -> Option<(String, marion_core::proto::result::NodeDetail)> {
        let replayed = self.resolve(target).ok()?;
        Some((retired_line(replayed)?, self.detail(replayed)))
    }

    /// The node `target` names ([`resolve_node`]) among every node the journal places — a retired
    /// harness's too, so a short id names the same node whichever view is asked.
    fn resolve(&self, target: &str) -> Result<&marion_core::registry::ReplayedNode, Refusal> {
        let placed = self
            .replay
            .nodes()
            .iter()
            .filter(|n| n.recorded_harness().is_some())
            .map(|n| n.agent_id.0.as_str());
        let id = resolve_node(target, placed)?;
        self.replay
            .get(&id)
            .ok_or_else(|| format!("no node `{target}` in this project's journal"))
    }

    /// `replayed`'s detail with its activity's tail, read from its files.
    fn detail(
        &self,
        replayed: &marion_core::registry::ReplayedNode,
    ) -> marion_core::proto::result::NodeDetail {
        match crate::node_detail::inputs(replayed) {
            Some(i) => crate::node_detail::read(
                &self.project,
                &replayed.agent_id,
                &i,
                Some(marion_core::proto::params::ActivityCursor::Tail),
                None,
            ),
            None => Default::default(),
        }
    }
}

/// **A node the journal leaves live, read while nobody serves the project, stopped with its
/// supervisor.** No process is owned for it any more, so it reads as §7.2's orphan — marion has no
/// record of deciding its fate — with what happened and the one command that brings it back:
/// `stopped (supervisor gone) — marion resume <id>`. A live-looking `running` line here would
/// describe a node nothing is running.
fn stopped_with_its_supervisor(mut node: NodeSummary) -> NodeSummary {
    if !node.state.is_terminal() && node.reap_state == ReapState::Live {
        node.reap_state = ReapState::Orphaned;
        node.attention = Some(format!(
            "stopped (supervisor gone) — marion resume {}",
            node.agent_id.0
        ));
    }
    node
}

/// How many of `nodes` the status row calls running: the ones §7.6 does not count as terminal.
/// An idle node is running — it is a process marion owns; an orphan is not counted, because §7.2
/// declines to say whether it is.
pub fn running(nodes: &[NodeSummary]) -> usize {
    nodes
        .iter()
        .filter(|n| !n.state.is_terminal() && !n.reap_state.is_terminal_for_gating())
        .count()
}

/// How many of `nodes` need the operator, by [`attention_of`]. The status row's count, and the
/// native status line's over a subtree, so the two cannot count by different rules.
pub fn attention_count(nodes: &[NodeSummary]) -> usize {
    nodes.iter().filter(|n| attention_of(n).is_some()).count()
}

/// **Whether `node` left work for the operator to land**: a child that ended well and changed
/// files, which it did on a branch of its own. A root changed the operator's own checkout, so it
/// has nothing to land.
pub fn to_land(node: &NodeSummary) -> bool {
    node.parent_id.is_some()
        && node.state == NodeState::Exited(marion_core::contract::ExitStatus::Ok)
        && node.changed.unwrap_or(0) > 0
}

/// How urgent one node is for the operator, most urgent first: it needs them, it has work to
/// land, it is running, or none of those.
fn urgency(node: &NodeSummary, landed: &dyn Fn(&NodeSummary) -> bool) -> u8 {
    if attention_of(node).is_some() {
        0
    } else if landed(node) {
        1
    } else if !node.state.is_terminal() {
        2
    } else {
        3
    }
}

/// **`nodes` in the order the home screen lists them**: every tree placed by its most urgent node
/// and every set of siblings sorted the same way — needs the operator, then work to land, then
/// running, then the rest — the newest first among equals. `landed` says which nodes still have
/// work to land, so one the operator just merged can drop out of that rank.
///
/// [`marion_tui::tree::Tree::new`] walks roots and children in input order, so sorting the flat
/// list by each node's subtree rank orders both at once. A node whose parent is not in the
/// snapshot is ranked as a root; a cycle (which §7.5 rules out) cannot loop, since each subtree
/// walk visits a node once.
pub fn by_urgency(
    nodes: &[NodeSummary],
    landed: &dyn Fn(&NodeSummary) -> bool,
) -> Vec<NodeSummary> {
    let mut children: std::collections::HashMap<&AgentId, Vec<usize>> = Default::default();
    for (i, n) in nodes.iter().enumerate() {
        if let Some(p) = &n.parent_id {
            children.entry(p).or_default().push(i);
        }
    }
    // Each node's subtree rank, children before parents: one pass over the forest. A node met
    // again while its own subtree is open is a cycle, and counts only for itself.
    let mut rank: Vec<u8> = nodes.iter().map(|n| urgency(n, landed)).collect();
    let mut done = vec![false; nodes.len()];
    let mut open = vec![false; nodes.len()];
    for root in 0..nodes.len() {
        let mut stack = vec![(root, false)];
        while let Some((i, kids_done)) = stack.pop() {
            if done[i] {
                continue;
            }
            let kids = children
                .get(&nodes[i].agent_id)
                .map_or(&[][..], Vec::as_slice);
            if kids_done {
                rank[i] = kids
                    .iter()
                    .filter(|&&k| done[k])
                    .fold(rank[i], |r, &k| r.min(rank[k]));
                done[i] = true;
                open[i] = false;
            } else if !open[i] {
                open[i] = true;
                stack.push((i, true));
                stack.extend(kids.iter().filter(|&&k| !open[k]).map(|&k| (k, false)));
            }
        }
    }
    let newest_first = |i: usize| std::cmp::Reverse(nodes[i].started_at.map(|t| t.0));
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by_key(|&i| (rank[i], newest_first(i), i));
    order.into_iter().map(|i| nodes[i].clone()).collect()
}

/// Fold one subscription notification into a `tree/subscribe` snapshot. Returns whether `nodes`
/// changed.
///
/// **Unknown events are ignored and known ones are never inferred**: a `node/state` for a node the
/// snapshot has not been told about is dropped rather than used to invent a summary, because a
/// summary invented here would have a fabricated harness and would then be greyed from the wrong
/// row of doctor's table. Shared by the tree screen and the native relay's status line, so the
/// two never disagree about what a snapshot plus its notifications adds up to.
pub(crate) fn fold_tree_event(nodes: &mut Vec<NodeSummary>, event: &Event) -> bool {
    match event {
        Event::NodeAdded { node, .. } => {
            match nodes.iter_mut().find(|n| n.agent_id == node.agent_id) {
                Some(existing) => *existing = (**node).clone(),
                None => nodes.push((**node).clone()),
            }
            true
        }
        Event::NodeState {
            agent_id,
            state,
            reap_state,
            ..
        } => match nodes.iter_mut().find(|n| n.agent_id == *agent_id) {
            Some(n) => {
                n.state = *state;
                n.reap_state = *reap_state;
                true
            }
            None => false,
        },
        _ => false,
    }
}

/// **A live `tree/subscribe`**: the snapshot, kept current from the subscription's notifications.
///
/// What a screen that watches the forest needs and nothing else — the home screen's Watch tab
/// holds one. Its connection carries only the subscription; an errand (a steer, a kill, a
/// `node/get`) dials its own through [`crate::courier`], so an answer never has to be told apart
/// from the notifications around it.
pub struct Subscription {
    lines: BufReader<UnixStream>,
    /// The forest as of the last notification folded.
    pub nodes: Vec<NodeSummary>,
    /// The project as the operator recognises it: the worktree, not its `.git`.
    pub shown: String,
    /// §2's socket, for the errands.
    pub socket: PathBuf,
    /// A frame whose end has not arrived yet: kept across reads, so a read that stops mid-line on
    /// a non-blocking socket loses nothing.
    partial: Vec<u8>,
    /// Desktop notices this connection was sent after [`Self::claim_notices`], oldest first, for
    /// the screen to ring between frames: `(title, body, ring)`.
    pub notices: Vec<(String, String, String)>,
}

impl Subscription {
    /// Dial this project's supervisor and subscribe. Refuses, as `marion tree` does, when nobody is
    /// serving: a supervisor started here would have an empty forest to show.
    pub fn open(repo: &Path, state_dir: &Path) -> Result<Subscription, Refusal> {
        Self::open_at(&crate::socket::project_root(repo), state_dir)
    }

    /// [`Self::open`] for a caller that has already resolved the project root §2 keys on
    /// (`socket::project_root`, which asks git), so a screen that dials again and again does not
    /// start a `git` process each time.
    pub fn open_at(project_root: &Path, state_dir: &Path) -> Result<Subscription, Refusal> {
        let (mut stream, shown, socket) = dial(project_root, state_dir)?;
        let frame = Frame::Request(marion_core::proto::Request::new(
            RequestId::Number(1),
            Call::TreeSubscribe(marion_core::proto::params::TreeSubscribeParams {}),
        ));
        stream
            .write_all(frame.to_line().as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|e| format!("sending tree/subscribe: {e}"))?;
        let mut sub = Subscription {
            lines: BufReader::new(stream),
            nodes: Vec::new(),
            shown,
            socket,
            partial: Vec::new(),
            notices: Vec::new(),
        };
        let mut early = Vec::new();
        let response = loop {
            match sub.frame()? {
                Some(Frame::Response(r)) => break r,
                Some(Frame::Notification(n)) => early.push(n.event),
                Some(_) | None => continue,
            }
        };
        let body = match response.outcome {
            marion_core::proto::Outcome::Result(b) => b,
            marion_core::proto::Outcome::Error(e) => {
                return Err(format!(
                    "the supervisor refused tree/subscribe: {}",
                    e.message
                ));
            }
        };
        let MethodResult::TreeSubscribe(snapshot) = marion_core::proto::Method::TreeSubscribe
            .decode_result(&body)
            .map_err(|e| format!("the supervisor's tree/subscribe answer did not decode: {e}"))?
        else {
            return Err(
                "the supervisor answered tree/subscribe with another method's result".into(),
            );
        };
        sub.nodes = snapshot.nodes;
        for event in &early {
            fold_tree_event(&mut sub.nodes, event);
        }
        Ok(sub)
    }

    /// **Ask to be shown the supervisor's desktop notices** where it has no desktop notifier
    /// (`notify/claim`). The answer arrives as a frame [`Self::drain`] skips; the notices then
    /// arrive in [`Self::notices`] while this connection is first in line.
    pub fn claim_notices(&mut self) -> Result<(), Refusal> {
        let frame = Frame::Request(marion_core::proto::Request::new(
            RequestId::Number(2),
            Call::NotifyClaim(marion_core::proto::params::NotifyClaimParams {}),
        ));
        let stream = self.lines.get_mut();
        stream
            .write_all(frame.to_line().as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|e| format!("sending notify/claim: {e}"))
    }

    /// For a caller that waits on [`Self::fd`] itself: reads stop rather than block, and
    /// [`Self::drain`] folds whatever has arrived.
    pub fn nonblocking(&mut self) -> std::io::Result<()> {
        self.lines.get_ref().set_nonblocking(true)
    }

    /// The socket, for a caller's `poll(2)`. Poll it only after [`Self::drain`] has returned:
    /// until then the reader may hold whole frames the socket no longer shows as readable.
    pub fn fd(&self) -> std::os::fd::BorrowedFd<'_> {
        use std::os::fd::AsFd;
        self.lines.get_ref().as_fd()
    }

    /// Fold every notification that has arrived, on a [`Self::nonblocking`] subscription.
    /// `Ok(true)` when the forest changed; `Err` when the supervisor went away.
    pub fn drain(&mut self) -> Result<bool, Refusal> {
        let mut changed = false;
        loop {
            match self.frame()? {
                Some(Frame::Notification(n)) => match n.event {
                    Event::NotifyNotice { title, body, ring } => {
                        self.notices.push((title, body, ring));
                    }
                    event => changed |= fold_tree_event(&mut self.nodes, &event),
                },
                Some(_) => {}
                None => return Ok(changed),
            }
        }
    }

    fn frame(&mut self) -> Result<Option<Frame>, Refusal> {
        // Bytes, not a `String`: a read that stops inside a multi-byte character must keep the
        // half it has, and `read_line` would drop it on the way to reporting the stop.
        match self.lines.read_until(b'\n', &mut self.partial) {
            Ok(0) => Err("the supervisor closed the connection".into()),
            Ok(_) if self.partial.last() != Some(&b'\n') => Ok(None),
            Ok(_) => {
                let line = std::mem::take(&mut self.partial);
                Frame::from_line(&String::from_utf8_lossy(&line))
                    .map(Some)
                    .map_err(|e| format!("the supervisor sent a frame marion cannot read: {e}"))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(format!("reading from the supervisor: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_core::contract::AgentId;
    use marion_core::harness::Harness;

    /// **A notice is kept for the screen to ring, never folded into the forest**, and a claim is
    /// one `notify/claim` request line.
    #[test]
    fn a_notice_on_the_subscription_is_kept_for_the_screen_and_changes_no_node() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let mut sub = Subscription {
            lines: BufReader::new(a),
            nodes: Vec::new(),
            shown: String::new(),
            socket: PathBuf::new(),
            partial: Vec::new(),
            notices: Vec::new(),
        };
        sub.nonblocking().unwrap();
        sub.claim_notices().unwrap();
        let mut sent = String::new();
        b.set_nonblocking(true).unwrap();
        let _ = std::io::Read::read_to_string(&mut b, &mut sent);
        assert!(sent.contains("\"notify/claim\""), "{sent}");
        let line =
            Frame::Notification(marion_core::proto::Notification::new(Event::NotifyNotice {
                title: "marion · p".into(),
                body: "codex-impl 8ea3 (codex) failed — exited:failed".into(),
                ring: "osc9".into(),
            }))
            .to_line();
        b.write_all(line.as_bytes()).unwrap();
        assert_eq!(sub.drain(), Ok(false), "no node moved");
        assert_eq!(sub.notices.len(), 1);
        assert_eq!(sub.notices[0].2, "osc9");
    }

    /// The home screen polls the socket itself and reads it without blocking, so a frame can
    /// arrive in pieces — even split inside a multi-byte character — and must be folded whole
    /// once its end arrives, never dropped or garbled.
    /// An endpoint node's row carries its `provider:model` after its name; any other node's does not.
    #[test]
    fn an_endpoint_nodes_label_carries_its_provider_and_model() {
        let mut n = summary(
            "01a091ba-8ea3-7000-8000-000000000001",
            Harness::Codex,
            false,
            None,
        );
        let plain = label_of(&n);
        assert!(!plain.contains(':'), "{plain}");
        n.endpoint = Some(marion_core::proto::NodeEndpoint {
            provider: "openrouter".into(),
            model: Some("qwen/qwen3-coder".into()),
            route: Some("native".into()),
        });
        assert_eq!(label_of(&n), format!("{plain} openrouter:qwen/qwen3-coder"));
        assert_eq!(
            row(&n).label,
            label_of(&n),
            "the row and the pane title agree"
        );
    }

    #[test]
    fn a_nonblocking_subscription_keeps_a_frame_split_across_reads() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let mut sub = Subscription {
            lines: BufReader::new(a),
            nodes: Vec::new(),
            shown: String::new(),
            socket: PathBuf::new(),
            partial: Vec::new(),
            notices: Vec::new(),
        };
        sub.nonblocking().unwrap();
        assert_eq!(sub.drain(), Ok(false), "nothing yet, and no wait for it");
        let mut node = summary("019f-a", Harness::Codex, false, None);
        node.name = Some("é-worker".into());
        let line = Frame::Notification(marion_core::proto::Notification::new(Event::NodeAdded {
            node: Box::new(node),
            ts: marion_core::encoding::SystemTime(std::time::SystemTime::now()),
        }))
        .to_line();
        let bytes = line.as_bytes();
        let split = line.find('é').unwrap() + 1;
        b.write_all(&bytes[..split]).unwrap();
        assert_eq!(sub.drain(), Ok(false), "half a frame folds nothing");
        b.write_all(&bytes[split..]).unwrap();
        assert_eq!(sub.drain(), Ok(true));
        assert_eq!(sub.nodes.len(), 1);
        assert_eq!(sub.nodes[0].name.as_deref(), Some("é-worker"));
        // `shutdown`, not only a drop: on macOS a test that forks concurrently can inherit `b`
        // before its close-on-exec flag lands, and a drop would then close only this copy.
        b.shutdown(std::net::Shutdown::Both).unwrap();
        drop(b);
        assert!(sub.drain().is_err(), "a closed supervisor is an error");
    }

    fn summary(id: &str, harness: Harness, pane: bool, version: Option<&str>) -> NodeSummary {
        NodeSummary {
            spent_usd: None,
            spent_basis: None,
            run: None,
            widened: vec![],
            budget: None,
            changed: None,
            review_of: None,
            review: None,
            agent_id: AgentId(id.into()),
            parent_id: None,
            name: None,
            agent_type: "codex-impl".into(),
            harness,
            harness_version: version.map(str::to_string),
            depth: 0,
            state: NodeState::Idle,
            reap_state: ReapState::Live,
            timeout: marion_core::encoding::Duration::from_secs(900),
            pane,
            started_at: None,
            ended_at: None,
            tokens: None,
            attention: None,
            endpoint: None,
            race: None,
            cancel: None,
            workflow: None,
        }
    }

    fn at(
        id: &str,
        parent: Option<&str>,
        state: NodeState,
        started_secs: u64,
        changed: Option<u32>,
    ) -> NodeSummary {
        NodeSummary {
            parent_id: parent.map(|p| AgentId(p.into())),
            state,
            changed,
            started_at: Some(marion_core::encoding::SystemTime::from_unix_millis(
                started_secs * 1000,
            )),
            ..summary(id, Harness::Codex, false, None)
        }
    }

    fn ids(nodes: &[NodeSummary]) -> Vec<&str> {
        nodes.iter().map(|n| n.agent_id.0.as_str()).collect()
    }

    /// **The list leads with what needs the operator**: siblings go needs-you, then work to land,
    /// then running, then done, the newest first among equals; and a tree is placed by its most
    /// urgent node, so a root whose grandchild is blocked comes before a newer running root.
    #[test]
    fn the_list_orders_trees_and_siblings_by_their_most_urgent_node() {
        use marion_core::contract::ExitStatus;
        use marion_core::node::BlockReason;
        let ok = NodeState::Exited(ExitStatus::Ok);
        let nodes = vec![
            at("calm", None, NodeState::Running, 90, None),
            at("busy", None, NodeState::Running, 10, None),
            at("done", Some("busy"), ok, 20, None),
            at("land", Some("busy"), ok, 21, Some(3)),
            at("run-old", Some("busy"), NodeState::Running, 22, None),
            at("run-new", Some("busy"), NodeState::Running, 23, None),
            at(
                "asks",
                Some("run-old"),
                NodeState::Blocked(BlockReason::Permission),
                30,
                None,
            ),
        ];
        let sorted = by_urgency(&nodes, &to_land);
        // Flat, by subtree rank then newest: `asks` lends its rank to `run-old` and `busy`.
        assert_eq!(
            ids(&sorted),
            ["asks", "run-old", "busy", "land", "calm", "run-new", "done"]
        );
        let t = Tree::new(sorted.iter().map(row).collect());
        let drawn: Vec<&str> = (0..t.rows())
            .map(|i| t.row(i).unwrap().1.id.as_str())
            .collect();
        assert_eq!(
            drawn,
            ["busy", "run-old", "asks", "land", "run-new", "done", "calm"],
            "the walk keeps each tree whole, in the sorted order"
        );
        // Once landed, a node is just done: the caller's predicate decides.
        let merged = by_urgency(&nodes, &|n| to_land(n) && n.agent_id.0 != "land");
        let t = Tree::new(merged.iter().map(row).collect());
        let drawn: Vec<&str> = (0..t.rows())
            .map(|i| t.row(i).unwrap().1.id.as_str())
            .collect();
        assert_eq!(
            drawn,
            ["busy", "run-old", "asks", "run-new", "land", "done", "calm"]
        );
    }

    /// A root has nothing to land, however many files it changed: it worked in the operator's own
    /// checkout.
    #[test]
    fn only_a_child_that_ended_well_and_changed_files_has_work_to_land() {
        use marion_core::contract::ExitStatus;
        let ok = NodeState::Exited(ExitStatus::Ok);
        assert!(to_land(&at("c", Some("r"), ok, 0, Some(1))));
        assert!(!to_land(&at("r", None, ok, 0, Some(1))));
        assert!(!to_land(&at("c", Some("r"), ok, 0, Some(0))));
        assert!(!to_land(&at("c", Some("r"), ok, 0, None)));
        let failed = NodeState::Exited(ExitStatus::Failed);
        assert!(!to_land(&at("c", Some("r"), failed, 0, Some(4))));
    }

    /// An orphan is ranked as the root it is drawn as, and a parent cycle (which the journal rules
    /// out) neither loops nor drops a node.
    #[test]
    fn ordering_survives_a_missing_parent_and_a_cycle() {
        let nodes = vec![
            at("a", Some("b"), NodeState::Running, 1, None),
            at("b", Some("a"), NodeState::Running, 2, None),
            at("orphan", Some("gone"), NodeState::Running, 3, None),
        ];
        let sorted = by_urgency(&nodes, &to_land);
        assert_eq!(sorted.len(), 3);
        assert_eq!(ids(&sorted)[0], "orphan", "the newest of three equals");
    }

    /// The snapshot is kept current by folding, and the fold is shared with the native relay's
    /// status line, so its rules are asserted once here: a known node is updated in place, an
    /// unknown node's state is dropped rather than invented, and only a change reports `true`.
    #[test]
    fn fold_tree_event_updates_known_nodes_and_never_invents_one() {
        let mut nodes = vec![summary("a", Harness::Codex, false, None)];
        let ts = marion_core::encoding::SystemTime::from_unix_millis(0);
        let a_exits = Event::NodeState {
            agent_id: AgentId("a".into()),
            state: NodeState::Exited(marion_core::contract::ExitStatus::Ok),
            reap_state: ReapState::Live,
            ts,
        };
        assert!(fold_tree_event(&mut nodes, &a_exits));
        assert!(nodes[0].state.is_terminal());

        let stranger = Event::NodeState {
            agent_id: AgentId("nobody".into()),
            state: NodeState::Running,
            reap_state: ReapState::Live,
            ts,
        };
        assert!(!fold_tree_event(&mut nodes, &stranger));
        assert_eq!(
            nodes.len(),
            1,
            "a state for an unknown node invented a summary"
        );

        let added = Event::NodeAdded {
            node: Box::new(summary("b", Harness::Codex, false, None)),
            ts,
        };
        assert!(fold_tree_event(&mut nodes, &added));
        assert_eq!(nodes.len(), 2);
        assert!(
            fold_tree_event(&mut nodes, &added),
            "a re-add replaces in place"
        );
        assert_eq!(nodes.len(), 2);

        let unrelated = Event::SupervisorExiting { ts, held_by: None };
        assert!(!fold_tree_event(&mut nodes, &unrelated));
    }

    fn offered(node: &NodeSummary) -> Vec<String> {
        actions_for(node)
            .into_iter()
            .filter(|a| a.available)
            .map(|a| a.name)
            .collect()
    }

    /// **The clause-3 test, and the one that says the greying is not a second table.**
    ///
    /// It walks every key the tree can construct — every harness, both surface roles, and a version
    /// on each side of the one floor marion has measured — and asserts the tree's answer is
    /// `doctor`'s at that exact key. Keyed, not compared as sets: a comparison of "the actions the
    /// tree offers somewhere" against "the capabilities doctor publishes somewhere" would pass
    /// while the two rows were **swapped**, which is the failure a previous test in this repo had.
    ///
    /// Required mutations, each of which fails here:
    /// * grey something the node can do — drop `interrupt` from claude-code's row, or return
    ///   [`Capabilities::NONE`] from `actions_for`;
    /// * offer something it cannot — use `SurfaceRole::Node` for every node, or drop the version
    ///   from the key;
    /// * source the greying from a second table — any table that is not
    ///   [`crate::doctor::capabilities_at`] must differ at one of the keys below, and the
    ///   `differing` assertion is what guarantees the keys are not all the same answer.
    #[test]
    fn the_trees_greying_is_doctors_own_answer_at_every_key() {
        let mut distinct = std::collections::BTreeSet::new();
        let mut checked = 0;
        for harness in Harness::ALL {
            for pane in [false, true] {
                let role = SurfaceRole::of(pane);
                let Some(surfaces) = surfaces_at(harness, role) else {
                    // No pane shape for this harness. `actions_for` must claim nothing rather than
                    // fall through to the node row.
                    let n = summary("x", harness, pane, Some("9.9.9"));
                    assert!(
                        offered(&n).is_empty(),
                        "{harness} has no {} surfaces and the tree offered {:?} anyway",
                        role.as_str(),
                        offered(&n)
                    );
                    continue;
                };
                for version in [None, Some("0.145.0"), Some("0.146.0"), Some("9.9.9")] {
                    let node = summary("x", harness, pane, version);
                    let doctor = capabilities_at(harness, version, &surfaces);
                    let want: Vec<String> =
                        doctor.granted().into_iter().map(str::to_string).collect();
                    assert_eq!(
                        offered(&node),
                        want,
                        "the tree and `marion doctor` disagree at ({harness}, {version:?}, {})",
                        role.as_str()
                    );
                    // Every field is drawn, available or not — clause 3 is about *greying*, and an
                    // action that is simply absent is not greyed.
                    assert_eq!(
                        actions_for(&node)
                            .iter()
                            .map(|a| a.name.as_str())
                            .collect::<Vec<_>>(),
                        Capabilities::FIELDS.to_vec(),
                        "every capability must be drawn, the unavailable ones greyed"
                    );
                    distinct.insert(want);
                    checked += 1;
                }
            }
        }
        assert!(checked >= 20, "only {checked} keys were exercised");
        assert!(
            distinct.len() >= 3,
            "every key produced the same answer ({distinct:?}), so this would pass for a tree \
             that ignored its key entirely"
        );
    }

    /// **The two named rows the general test above would pass for if it were only a set
    /// comparison.** Both directions of the clause, spelled out.
    #[test]
    fn a_pane_node_is_not_offered_what_only_its_headless_key_can_do() {
        // claude-code headless: §3.4's `Typed(StreamJson)`, and S9 measured a real `can_use_tool`
        // round trip — so `permissions` is offered, and its row delivers a mid-turn `user` frame,
        // so `steer` is.
        let headless = summary("a", Harness::ClaudeCode, false, Some("2.1.223"));
        assert_eq!(offered(&headless), ["steer", "interrupt", "permissions"]);

        // The same binary on a pane: §3.4's `opaque`, where marion "can write, but cannot address
        // a turn". The ceiling clips `permissions`, and `interrupt` survives because S1/S11
        // measured a real interrupt protocol over a pty.
        let paned = summary("a", Harness::ClaudeCode, true, Some("2.1.223"));
        assert_eq!(
            offered(&paned),
            ["interrupt"],
            "a pane node was offered a permission routing its surfaces cannot carry — §9's M5 \
             clause 3, failed"
        );
        // And the greyed one is *drawn*, not dropped.
        let permissions = actions_for(&paned)
            .into_iter()
            .find(|a| a.name == "permissions")
            .expect("`permissions` must still appear, greyed");
        assert!(!permissions.available);
    }

    /// **The version is the middle third of §3.3's key, and this is the only test that can catch
    /// it being dropped.** See [`key_of`]: no shipped adapter's surfaces vary with the version, so
    /// a `capabilities_at(h, None, &s)` in `actions_for` would change no visible answer and pass
    /// every other assertion in this file.
    ///
    /// Mutation: replace `node.harness_version.as_deref()` in `key_of` with `None`. This fails and
    /// nothing else in the workspace does.
    #[test]
    fn the_version_reaches_the_key_rather_than_being_dropped_on_the_way() {
        use marion_harness::TypedKind;

        for v in [None, Some("0.145.0"), Some("0.146.0")] {
            let node = summary("x", Harness::Codex, false, v);
            assert_eq!(
                key_of(&node).1,
                v,
                "the summary's recorded version must be the one the key is built from"
            );
        }

        // And the component is not inert *in the function it is handed to* — dropping it there
        // would publish `resume` on a binary that never had it, the moment a surface can carry one.
        let app_server = ExecutionSurfaces::headless(TypedKind::AppServer);
        assert!(
            !capabilities_at(Harness::Codex, Some("0.145.0"), &app_server).resume,
            "marion measured `codex exec resume` on 0.146.0 and claims nothing before it"
        );
        assert!(capabilities_at(Harness::Codex, Some("0.146.0"), &app_server).resume);
        assert!(
            !capabilities_at(Harness::Codex, None, &app_server).resume,
            "a node with no recorded version is unmeasured, not optimistically resumable"
        );
    }

    /// A node the tree is told about must be a row. The forbidden mutation is the one where a
    /// summary is dropped between the wire and the widget.
    #[test]
    fn every_summary_the_supervisor_sends_becomes_a_row() {
        let mut kid = summary("kid", Harness::Codex, false, None);
        kid.parent_id = Some(AgentId("root".into()));
        let mut orphan = summary("orphan", Harness::Codex, false, None);
        orphan.parent_id = Some(AgentId("compacted-away".into()));
        let nodes = vec![summary("root", Harness::Codex, false, None), kid, orphan];

        let t = build(&nodes, None);
        assert_eq!(
            t.rows(),
            nodes.len(),
            "a live node the journal records is missing"
        );
        let ids: Vec<String> = t.lines();
        for n in &nodes {
            assert!(
                ids.iter().any(|l| l.contains(&n.agent_id.0)),
                "`{}` is not on the screen: {ids:?}",
                n.agent_id.0
            );
        }
    }

    /// A UUID does not fit the tree column and every node in one forest shares its first eight
    /// characters, so an unnamed node is labelled by what does tell nodes apart: its agent type and
    /// the second group of its id. A name, once given, replaces both; an id that is not a UUID is
    /// shown whole.
    #[test]
    fn an_unnamed_node_is_labelled_by_type_and_short_id_and_a_named_one_by_its_name() {
        let uuid = "01a07275-5b04-78d7-8f77-ad154316f985";
        let mut n = summary(uuid, Harness::Codex, false, None);
        assert_eq!(row(&n).label, "codex-impl 5b04");
        n.name = Some("reviewer".into());
        assert_eq!(row(&n).label, "reviewer");
        assert_eq!(short_id("root-claude"), "root-claude");
        assert_eq!(short_id(uuid), "5b04");
    }

    /// **A reviewer is labelled as the review it is**, placed under the node it reviews, and says
    /// its findings once they are read — in the tree and in Home Watch alike.
    #[test]
    fn a_reviewer_row_says_it_reviews_and_counts_its_findings() {
        use marion_core::review::{Decision, ReviewTally};
        let mut n = summary("rev", Harness::ClaudeCode, false, None);
        n.parent_id = Some(AgentId("kid".into()));
        assert_eq!(review_note(&n), None, "not a reviewer");
        n.review_of = n.parent_id.clone();
        n.state = NodeState::Running;
        assert_eq!(row(&n).label, "codex-impl rev · reviewing");
        n.state = NodeState::Exited(marion_core::contract::ExitStatus::Ok);
        assert_eq!(review_note(&n).as_deref(), Some("review: no report read"));
        n.review = Some(ReviewTally {
            findings: 1,
            blocking: 0,
            decision: Decision::Allow,
        });
        assert_eq!(review_note(&n).as_deref(), Some("review: 1 finding"));
        n.review = Some(ReviewTally {
            findings: 3,
            blocking: 2,
            decision: Decision::Block,
        });
        assert_eq!(
            row(&n).label,
            "codex-impl rev · review: 3 findings, 2 blocking"
        );
    }

    /// **A child the operator's opt-in let a sandboxed caller start says so on its row**.
    #[test]
    fn a_widened_child_says_so_on_its_row() {
        let mut n = summary("kid", Harness::ClaudeCode, false, None);
        assert_eq!(widened_note(&n), None);
        n.widened = vec!["containment".into()];
        assert_eq!(
            row(&n).label,
            "codex-impl kid · uncontained child (operator opt-in)"
        );
        n.widened = vec!["write".into(), "shell".into()];
        assert_eq!(
            row(&n).label,
            "codex-impl kid · wider than its parent: write, shell (operator opt-in)"
        );
    }

    /// **`marion ls --plain` and `marion ls <id>` say it too**: both print [`list_line`], which
    /// ends in the same note the row carries, so no view of a widened child can leave it out.
    #[test]
    fn a_widened_child_says_so_on_its_list_line() {
        let mut n = summary("kid", Harness::Codex, false, None);
        assert_eq!(list_line(&n), "● idle codex-impl kid");
        n.widened = vec!["containment".into()];
        assert_eq!(
            list_line(&n),
            "● idle codex-impl kid · uncontained child (operator opt-in)"
        );
        n.widened = vec!["write".into()];
        assert!(
            list_line(&n).ends_with(&format!(" · {}", widened_note(&n).unwrap())),
            "{}",
            list_line(&n)
        );
    }

    /// A node whose version was never read is greyed at the conservative key, and the strip says
    /// so rather than leaving ten greyed words to be read as "this harness can do nothing".
    #[test]
    fn an_unread_version_is_named_on_the_strip() {
        let unread = summary("x", Harness::Codex, false, None);
        assert_eq!(
            row(&unread).note.as_deref(),
            Some("harness version unknown")
        );
        let read = summary("x", Harness::Codex, false, Some("0.146.0"));
        assert_eq!(row(&read).note, None);
    }

    /// "Running" on the status row is §7.6's complement: a node that is neither exited nor reaped
    /// nor orphaned. An idle node is running — it is a process marion owns — and an orphan is not
    /// counted, since §7.2 will not claim to know.
    #[test]
    fn the_status_rows_running_count_is_the_non_terminal_nodes() {
        use marion_core::contract::ExitStatus;
        let mut exited = summary("e", Harness::Codex, false, None);
        exited.state = NodeState::Exited(ExitStatus::Ok);
        let mut orphan = summary("o", Harness::Codex, false, None);
        orphan.reap_state = ReapState::Orphaned;
        let idle = summary("i", Harness::Codex, false, None);
        let mut busy = summary("b", Harness::Codex, true, None);
        busy.state = NodeState::Running;
        assert_eq!(running(&[exited, orphan, idle, busy]), 2);
        assert_eq!(running(&[]), 0);
    }

    /// The refusal an operator meets first is one line: the fact and the command. The paragraph
    /// it replaces explained why marion would not start a supervisor here, which is `run`'s doc
    /// comment's job and not stderr's.
    #[test]
    fn the_no_supervisor_refusal_is_one_sentence_and_the_command_to_run() {
        let dir = std::env::temp_dir().join(format!(
            "marion-tree-refusal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("a scratch dir");
        let state = dir.join("state");
        let refusal = Subscription::open(&dir, &state)
            .err()
            .expect("nobody is serving a fresh directory");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(refusal.lines().count(), 1, "{refusal}");
        assert!(refusal.contains("no supervisor is serving"), "{refusal}");
        // The state dir it looked in, because a supervisor started under another one (a different
        // `$MARION_STATE_DIR`) is the likeliest reason nothing answers.
        assert!(refusal.contains(&state.display().to_string()), "{refusal}");
        // Any run starts a supervisor; `--pane` is not what makes one appear.
        assert!(!refusal.contains("--pane"), "{refusal}");
        assert!(refusal.contains("`marion "), "{refusal}");
        assert!(
            refusal.len() < 2 * state.display().to_string().len() + 170,
            "{} chars is a paragraph, not a hint: {refusal}",
            refusal.len()
        );
    }

    /// **A one-shot snapshot refuses exactly as the home screen's subscription does** when nobody
    /// is serving: it dials the same way and, like the screen, starts no supervisor — an empty forest from a supervisor
    /// started here would read as "nothing needs attention" rather than "wrong project".
    #[test]
    fn a_snapshot_with_no_supervisor_refuses_with_the_screens_sentence() {
        let dir = std::env::temp_dir().join(format!(
            "marion-snapshot-refusal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("a scratch dir");
        let from_snapshot = snapshot(&dir, &dir).expect_err("nobody is serving a fresh directory");
        let from_screen = Subscription::open(&dir, &dir)
            .err()
            .expect("nobody is serving a fresh directory");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(from_snapshot, from_screen);
        assert!(
            crate::socket::nobody_is_serving(&crate::socket::socket_paths(
                &dir,
                &crate::socket::project_root(&dir),
                crate::socket::own_uid()
            )),
            "a snapshot must not have started a supervisor"
        );
    }

    /// **What `marion steer <id|short-id>` addresses**: a whole id as itself, a short id as the one
    /// node that carries it, an ambiguous short id refused with every candidate named, and anything
    /// else passed through untouched so the supervisor's own `not found` sentence answers it.
    #[test]
    fn a_steer_target_is_a_whole_id_or_one_nodes_short_id() {
        let a = "01a091ba-8ea3-7000-8000-000000000001";
        let b = "01a091ba-5b04-7000-8000-000000000002";
        let c = "01a091bb-5b04-7000-8000-000000000003";
        let nodes: Vec<_> = [a, b, c]
            .iter()
            .map(|id| summary(id, Harness::Codex, false, None))
            .collect();
        assert_eq!(resolve_target(a, &nodes), Ok(AgentId(a.into())));
        assert_eq!(resolve_target("8ea3", &nodes), Ok(AgentId(a.into())));
        let ambiguous = resolve_target("5b04", &nodes).expect_err("two nodes carry 5b04");
        assert!(
            ambiguous.contains(b) && ambiguous.contains(c),
            "{ambiguous}"
        );
        assert_eq!(
            resolve_target("nobody", &nodes),
            Ok(AgentId("nobody".into()))
        );
        assert_eq!(
            resolve_target("root-claude", &[]),
            Ok(AgentId("root-claude".into()))
        );
    }

    /// **`marion list`'s line: glyph, state, type, the whole id, and the parent's short id.** The
    /// whole id because a list is what an operator copies `marion attach` from; the parent short,
    /// because it is only there to place the node, and the tree's own short id is how it is named
    /// everywhere else. A root has no parent clause at all rather than an empty one.
    #[test]
    fn a_list_line_is_glyph_state_type_id_and_parent() {
        use marion_core::contract::ExitStatus;
        let root = summary(
            "01a091ba-8ea3-7000-8000-000000000001",
            Harness::Codex,
            false,
            None,
        );
        assert_eq!(
            list_line(&root),
            "● idle codex-impl 01a091ba-8ea3-7000-8000-000000000001"
        );
        let child = NodeSummary {
            parent_id: Some(root.agent_id.clone()),
            state: NodeState::Exited(ExitStatus::Failed),
            ..summary("kid", Harness::Codex, false, None)
        };
        assert_eq!(
            list_line(&child),
            "✗ exited:failed codex-impl kid parent 8ea3"
        );
    }

    /// A refresh must not move the cursor out from under the operator.
    #[test]
    fn the_selection_survives_a_snapshot_arriving() {
        let nodes = vec![
            summary("a", Harness::Codex, false, None),
            summary("b", Harness::Codex, false, None),
        ];
        let mut t = build(&nodes, None);
        t.move_by(1);
        assert_eq!(t.selected().unwrap().id, "b");
        let with_a_new_node = {
            let mut v = nodes.clone();
            v.insert(0, summary("zero", Harness::Codex, false, None));
            v
        };
        let t2 = build(&with_a_new_node, Some("b"));
        assert_eq!(
            t2.selected().unwrap().id,
            "b",
            "a node appearing above the cursor moved the selection"
        );
    }

    /// **A held node says what to do, wherever it is listed.** The supervisor's
    /// [`NodeSummary::attention`] follows the state word in the attention reason (Home's row, `!`),
    /// takes the tree strip's note, and ends the `marion list` line — but only while the node is in
    /// a state the queue shows; an exited node's stale words are not repeated.
    /// **Read with nobody serving, a node the journal left live stopped with its supervisor**, and
    /// its line says so and names the resume; an exited node and a supervisor's own orphan keep
    /// their lines.
    ///
    /// Mutation: return the node unchanged and the line says `running`.
    #[test]
    fn an_offline_live_node_reads_as_stopped_with_its_supervisor_and_names_its_resume() {
        let running = NodeSummary {
            state: NodeState::Running,
            ..summary("01a0e64e-433f", Harness::Codex, false, None)
        };
        let line = list_line(&stopped_with_its_supervisor(running));
        assert!(
            line.contains(" orphaned ")
                && line.ends_with(" — stopped (supervisor gone) — marion resume 01a0e64e-433f"),
            "{line}"
        );
        let done = NodeSummary {
            state: NodeState::Exited(marion_core::contract::ExitStatus::Ok),
            ..summary("d", Harness::Codex, false, None)
        };
        assert_eq!(stopped_with_its_supervisor(done.clone()), done);

        // A launch that failed is terminal: no orphan, no resume, and its reason on the line.
        let failed = NodeSummary {
            state: NodeState::LaunchFailed,
            attention: Some("codex: no mapping for marion tool `read`".into()),
            ..summary("01a0e64e-5b04", Harness::Codex, false, None)
        };
        assert_eq!(stopped_with_its_supervisor(failed.clone()), failed);
        let line = list_line(&failed);
        assert!(
            line.contains(" launch failed ")
                && line.ends_with(" — codex: no mapping for marion tool `read`")
                && !line.contains("resume"),
            "{line}"
        );
        assert_eq!(
            attention_of(&failed).as_deref(),
            Some("launch failed: codex: no mapping for marion tool `read`")
        );
    }

    #[test]
    fn attention_carries_the_supervisors_words_after_the_state_word() {
        use marion_core::node::BlockReason::BootDialog;
        let words = "claude is waiting on its boot dialog: trust /r in claude once";
        let held = NodeSummary {
            state: NodeState::Blocked(BootDialog),
            attention: Some(words.into()),
            ..summary("x", Harness::ClaudeCode, true, None)
        };
        assert_eq!(
            attention_of(&held).as_deref(),
            Some(format!("blocked:bootdialog: {words}").as_str())
        );
        assert_eq!(row(&held).note.as_deref(), Some(words));
        assert!(
            list_line(&held).ends_with(&format!(" — {words}")),
            "{}",
            list_line(&held)
        );
        let done = NodeSummary {
            state: NodeState::Exited(marion_core::contract::ExitStatus::Ok),
            ..held.clone()
        };
        assert_eq!(attention_of(&done), None);
        assert!(!list_line(&done).contains(words));
    }

    /// **The tone is decided here, with the label, from the same two fields.** A failed exit, a
    /// timeout and a kill are all trouble; a clean exit is done; a cancel, an unreported exit,
    /// an orphan and a reap are things marion does not claim to know the outcome of; anything
    /// blocked is waiting on someone; and everything else is alive.
    #[test]
    fn the_tone_partitions_every_state_the_label_can_say() {
        use marion_core::contract::ExitStatus;
        use marion_core::node::BlockReason;
        use marion_tui::tree::Tone;
        let live = ReapState::Live;
        for s in [
            NodeState::Spawning,
            NodeState::Ready,
            NodeState::Running,
            NodeState::Idle,
        ] {
            assert_eq!(tone_of(s, live), Tone::Live, "{s:?}");
        }
        for r in [
            BlockReason::Descendants,
            BlockReason::Permission,
            BlockReason::Elicitation,
        ] {
            assert_eq!(tone_of(NodeState::Blocked(r), live), Tone::Blocked, "{r:?}");
        }
        assert_eq!(tone_of(NodeState::Exited(ExitStatus::Ok), live), Tone::Done);
        for e in [ExitStatus::Failed, ExitStatus::TimedOut, ExitStatus::Killed] {
            assert_eq!(tone_of(NodeState::Exited(e), live), Tone::Failed, "{e:?}");
        }
        for e in [ExitStatus::Cancelled, ExitStatus::Unreported] {
            assert_eq!(tone_of(NodeState::Exited(e), live), Tone::Unknown, "{e:?}");
        }
        assert_eq!(
            tone_of(NodeState::Running, ReapState::Orphaned),
            Tone::Unknown,
            "§7.2: orphaned claims nothing about the process, so it is neither live nor failed"
        );
        assert_eq!(
            tone_of(NodeState::Idle, ReapState::ReapedIdle),
            Tone::Unknown
        );
        assert_eq!(
            tone_of(NodeState::Exited(ExitStatus::Failed), ReapState::Orphaned),
            Tone::Failed,
            "the exit is the more specific fact, for the tone as for the label"
        );
        let n = summary("x", Harness::Codex, false, None);
        assert_eq!(row(&n).tone, Tone::Live, "the row carries the tone");
    }
    /// **Which nodes need an operator, over every `(NodeState, ReapState)` pair there is.**
    ///
    /// Each class the attention queue names is here by literal, with the word it is reported by:
    /// a node waiting on somebody, an exit that went wrong or went unreported, and an orphan. A
    /// clean exit, a cancel (a decision somebody already made), a reap and every live state are
    /// not. The precedence is the label's — an exit outranks a reap state, which outranks the live
    /// state — so an orphan that exited cleanly is done, and a reaped node that was blocked is not
    /// still blocked. Every pair is listed, so a new state is a compile-visible hole in this table
    /// rather than a silent `None`.
    #[test]
    fn attention_is_blocked_failed_unreported_or_orphaned_and_nothing_else() {
        // Also: `attention_carries_the_supervisors_words_after_the_state_word` below.
        use NodeState::{Blocked, Exited, Idle, Ready, Running, Spawning};
        use ReapState::{Live, Orphaned, ReapedIdle};
        use marion_core::contract::ExitStatus::*;
        use marion_core::node::BlockReason::*;
        let table: &[(NodeState, ReapState, Option<&str>)] = &[
            (Spawning, Live, None),
            (Ready, Live, None),
            (Running, Live, None),
            (Idle, Live, None),
            (Blocked(Permission), Live, Some("blocked:permission")),
            (Blocked(Elicitation), Live, Some("blocked:elicitation")),
            (Blocked(Descendants), Live, Some("blocked:descendants")),
            (Blocked(BootDialog), Live, Some("blocked:bootdialog")),
            (Exited(Ok), Live, None),
            (Exited(Cancelled), Live, None),
            (Exited(Failed), Live, Some("exited:failed")),
            (Exited(TimedOut), Live, Some("exited:timedout")),
            (Exited(Killed), Live, Some("exited:killed")),
            (Exited(Unreported), Live, Some("exited:unreported")),
            (Spawning, Orphaned, Some("orphaned")),
            (Ready, Orphaned, Some("orphaned")),
            (Running, Orphaned, Some("orphaned")),
            (Idle, Orphaned, Some("orphaned")),
            (Blocked(Permission), Orphaned, Some("orphaned")),
            (Blocked(Elicitation), Orphaned, Some("orphaned")),
            (Blocked(Descendants), Orphaned, Some("orphaned")),
            (Blocked(BootDialog), Orphaned, Some("orphaned")),
            (Exited(Ok), Orphaned, None),
            (Exited(Cancelled), Orphaned, None),
            (Exited(Failed), Orphaned, Some("exited:failed")),
            (Exited(TimedOut), Orphaned, Some("exited:timedout")),
            (Exited(Killed), Orphaned, Some("exited:killed")),
            (Exited(Unreported), Orphaned, Some("exited:unreported")),
            (Spawning, ReapedIdle, None),
            (Ready, ReapedIdle, None),
            (Running, ReapedIdle, None),
            (Idle, ReapedIdle, None),
            (Blocked(Permission), ReapedIdle, None),
            (Blocked(Elicitation), ReapedIdle, None),
            (Blocked(Descendants), ReapedIdle, None),
            (Blocked(BootDialog), ReapedIdle, None),
            (Exited(Ok), ReapedIdle, None),
            (Exited(Cancelled), ReapedIdle, None),
            (Exited(Failed), ReapedIdle, Some("exited:failed")),
            (Exited(TimedOut), ReapedIdle, Some("exited:timedout")),
            (Exited(Killed), ReapedIdle, Some("exited:killed")),
            (Exited(Unreported), ReapedIdle, Some("exited:unreported")),
        ];
        assert_eq!(table.len(), 14 * 3, "every state under every reap state");
        for &(state, reap, want) in table {
            let n = NodeSummary {
                state,
                reap_state: reap,
                ..summary("x", Harness::Codex, false, None)
            };
            assert_eq!(attention_of(&n).as_deref(), want, "({state:?}, {reap:?})");
            if let Some(word) = want {
                assert_eq!(
                    word,
                    state_label(state, reap),
                    "the reason is the row's own state word, so the queue and the tree agree"
                );
            }
        }
    }

    /// A finished project under a scratch dir: its repo (no git, so the key is the directory),
    /// its state dir, and what the fixture wrote there.
    fn finished(
        tag: &str,
    ) -> (
        marion_testsupport::Scratch,
        PathBuf,
        PathBuf,
        marion_testsupport::FinishedProject,
    ) {
        let dir = marion_testsupport::scratch(tag);
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let state = dir.join("state");
        let project =
            marion_core::paths::ProjectDir::new(&state, &crate::socket::project_root(&repo));
        let fx = marion_testsupport::finished_project(&project);
        (dir, repo, state, fx)
    }

    /// Every path under `root` and its bytes, so "reading changed nothing" is a comparison.
    fn contents(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut todo = vec![root.to_path_buf()];
        while let Some(dir) = todo.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    out.push((path.clone(), Vec::new()));
                    todo.push(path);
                } else {
                    out.push((path.clone(), std::fs::read(&path).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    /// **The journal's listing is the live listing's lines**: the same [`list_line`] over the same
    /// projection, so a finished node reads exactly as it did while a supervisor served it — and
    /// reading it leaves every file under the state dir as it was.
    #[test]
    fn a_finished_project_lists_from_its_journal_and_is_left_untouched() {
        let (_dir, repo, state, fx) = finished("tree-journal-list");
        let before = contents(&state);
        let view = JournalView::open(&repo, &state)
            .expect("the journal reads")
            .expect("nobody is serving, so the journal answers");
        let lines: Vec<String> = view.nodes().iter().map(list_line).collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains(&fx.root.0), "{lines:?}");
        assert!(!lines[0].contains("parent"), "the root has none: {lines:?}");
        assert!(lines[1].contains(&fx.child.0), "{lines:?}");
        assert!(
            lines[1].ends_with(&format!("parent {}", short_id(&fx.root.0))),
            "{lines:?}"
        );
        assert!(
            lines.iter().all(|l| l.contains(" exited:ok ")),
            "both ended ok: {lines:?}"
        );
        drop(view.node(&fx.child.0).expect("the child resolves"));
        assert_eq!(
            contents(&state),
            before,
            "a look at a finished project wrote, created or removed something under its state dir"
        );
    }

    /// `ls <id>` from the journal: the node by its short id, with what its contract says — the
    /// task, the workspace and branch, how it ended — and the spend its run recorded.
    #[test]
    fn a_node_from_the_journal_carries_its_contract_and_its_recorded_spend() {
        let (_dir, repo, state, fx) = finished("tree-journal-node");
        let view = JournalView::open(&repo, &state).unwrap().unwrap();
        let (node, detail) = view
            .node(short_id(&fx.child.0))
            .expect("the short id resolves");
        assert_eq!(node.agent_id, fx.child);
        assert_eq!(node.tokens, Some(1200 + 340 + 5000), "{node:?}");
        let task = detail.task.expect("the contract's task");
        assert!(task.prompt.contains("--top N"), "{task:?}");
        let done = detail.completion.expect("the contract's completion");
        assert_eq!(done.status, marion_core::contract::ExitStatus::Ok);
        assert_eq!(done.branch.as_deref(), Some(fx.branch.as_str()));
        assert!(
            matches!(
                detail.workspace,
                Some(marion_core::contract::Workspace::Worktree { ref branch, .. })
                    if *branch == fx.branch
            ),
            "{:?}",
            detail.workspace
        );
        assert!(detail.stream.is_some(), "the activity's tail was asked for");
    }

    /// **`ls <id>` on a node from before its harness was retired**: the journal, its contract and
    /// its stream all name gemini, and the node still reads — headed `retired harness (gemini)`,
    /// with its task, its result and its spend — while `ls` itself leaves it out of the forest, as
    /// a supervisor's snapshot does. Its parent still lists and details as before.
    #[test]
    fn a_node_on_a_retired_harness_reads_from_the_journal_by_name() {
        let (_dir, repo, state, fx) = finished("tree-journal-retired");
        let project =
            marion_core::paths::ProjectDir::new(&state, &crate::socket::project_root(&repo));
        marion_testsupport::retire_node(&project, &fx.child, "gemini");
        let view = JournalView::open(&repo, &state).unwrap().unwrap();

        let (line, detail) = view
            .retired(short_id(&fx.child.0))
            .expect("the short id names the retired node");
        assert!(line.contains(&fx.child.0), "{line}");
        assert!(line.contains(" exited:ok "), "{line}");
        assert!(
            line.ends_with(&format!(
                "parent {} — retired harness (gemini)",
                short_id(&fx.root.0)
            )),
            "{line}"
        );
        let task = detail.task.expect("its contract still reads");
        assert!(task.prompt.contains("--top N"), "{task:?}");
        let done = detail.completion.expect("and says how it ended");
        assert_eq!(done.status, marion_core::contract::ExitStatus::Ok);
        assert_eq!(done.branch.as_deref(), Some(fx.branch.as_str()));
        assert_eq!(done.changed_paths, 1);
        assert_eq!(
            detail.usage.map(|u| u.total()),
            Some(1200 + 340 + 5000),
            "its recorded spend"
        );
        let why = detail
            .stream
            .and_then(|s| s.unread)
            .expect("activity says why");
        assert!(why.contains("`gemini`"), "{why}");

        let refusal = view
            .node(&fx.child.0)
            .expect_err("no summary names a retired harness");
        assert!(refusal.contains("retired"), "{refusal}");
        let ids: Vec<AgentId> = view.nodes().into_iter().map(|n| n.agent_id).collect();
        assert_eq!(ids, std::slice::from_ref(&fx.root));
        assert!(
            view.retired(&fx.root.0).is_none(),
            "the root is no retired node"
        );
        assert!(view.node(short_id(&fx.root.0)).is_ok());
    }

    /// A target the journal does not record is refused by name, not answered with an empty node.
    #[test]
    fn a_target_the_journal_does_not_record_is_refused_by_name() {
        let (_dir, repo, state, _fx) = finished("tree-journal-unknown");
        let view = JournalView::open(&repo, &state).unwrap().unwrap();
        let refusal = view.node("nobody").expect_err("no such node");
        assert!(refusal.contains("`nobody`"), "{refusal}");
    }

    /// A project that never ran here refuses as the live path does — naming the state dir, since a
    /// different `--state-dir` is the likelier explanation than an empty forest — and looking does
    /// not create the state dir it looked in.
    #[test]
    fn a_project_with_no_journal_refuses_like_the_live_path_and_creates_nothing() {
        let dir = marion_testsupport::scratch("tree-journal-none");
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let state = dir.join("state");
        let refusal = match JournalView::open(&repo, &state) {
            Err(e) => e,
            Ok(v) => panic!("an empty project answered: {:?}", v.map(|v| v.nodes())),
        };
        assert!(refusal.contains("no supervisor is serving"), "{refusal}");
        assert!(refusal.contains(&state.display().to_string()), "{refusal}");
        assert!(!state.exists(), "reading created the state dir");
    }

    /// **While a supervisor serves, the journal is not the answer**: `open` steps aside so the
    /// caller dials the live one, whose view includes what only it knows (panes, runs in progress).
    #[test]
    fn a_served_project_is_left_to_the_live_path() {
        let (_dir, repo, state, _fx) = finished("tree-journal-served");
        let paths = crate::socket::socket_paths(
            &state,
            &crate::socket::project_root(&repo),
            crate::socket::own_uid(),
        );
        let crate::socket::Acquired::Serving(_serving) = crate::socket::acquire(&paths).unwrap()
        else {
            panic!("nobody else can be serving a scratch project")
        };
        assert!(
            JournalView::open(&repo, &state).unwrap().is_none(),
            "the journal answered for a project a supervisor serves"
        );
    }

    /// **A supervisor on its way out reads as nobody serving, not as a failed dial**: its socket is
    /// gone while it still holds its lock, as `Serving`'s drop leaves it for an instant. Held here
    /// for a moment, then let go. Mutation: dial with `client_auth::dial` and the answer is
    /// `dialling ...: No such file or directory`.
    #[test]
    fn a_dial_while_the_supervisor_leaves_waits_and_finds_nobody_serving() {
        let dir = marion_testsupport::scratch("tree-leaving");
        let key = dir.join("repo");
        let state = dir.join("state");
        let paths = crate::socket::socket_paths(&state, &key, crate::socket::own_uid());
        let crate::socket::Acquired::Serving(serving) = crate::socket::acquire(&paths).unwrap()
        else {
            panic!("nobody else can be serving a scratch project")
        };
        std::fs::remove_file(paths.socket()).unwrap();
        let leaves = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(serving);
        });
        let refusal = Subscription::open_at(&key, &state)
            .err()
            .expect("nobody serves");
        leaves.join().unwrap();
        assert!(refusal.contains("no supervisor is serving"), "{refusal}");
    }

    /// **A supervisor that keeps its lock is never taken for gone**: with no socket to dial, the
    /// dial still fails once [`crate::socket::LEAVING`] has passed — a process that unlinks a live
    /// supervisor's socket is not handed the offline answer.
    #[test]
    fn a_socketless_supervisor_that_keeps_its_lock_is_still_a_failed_dial() {
        let dir = marion_testsupport::scratch("tree-socketless");
        let key = dir.join("repo");
        let state = dir.join("state");
        let paths = crate::socket::socket_paths(&state, &key, crate::socket::own_uid());
        let crate::socket::Acquired::Serving(_serving) = crate::socket::acquire(&paths).unwrap()
        else {
            panic!("nobody else can be serving a scratch project")
        };
        std::fs::remove_file(paths.socket()).unwrap();
        let held = open_on(paths.lock());
        let refusal = Subscription::open_at(&key, &state)
            .err()
            .expect("nothing to dial");
        assert!(refusal.contains("dialling the supervisor"), "{refusal}");
        // Nothing of the wait outlives it — no thread left blocked on the lock, holding it open —
        // or the long-lived TUI would gather one per failed dial.
        assert_eq!(
            open_on(paths.lock()),
            held,
            "the wait left the lock file open"
        );
    }

    /// How many of this process's descriptors are open on `path`'s file, by device and inode:
    /// each one `/dev/fd` lists, `fstat`ed in place (a `stat` of `/dev/fd/<n>` names the device
    /// on macOS, not the file).
    fn open_on(path: &Path) -> usize {
        let file = rustix::fs::stat(path).unwrap();
        let fds: Vec<i32> = std::fs::read_dir("/dev/fd")
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect();
        fds.into_iter()
            .filter_map(|fd| {
                // SAFETY: borrowed for one `fstat`, never closed; a descriptor gone since the
                // listing (the listing's own among them) answers `EBADF`, which is skipped.
                let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
                rustix::fs::fstat(fd).ok()
            })
            .filter(|st| (st.st_dev, st.st_ino) == (file.st_dev, file.st_ino))
            .count()
    }

    /// **A cancel needs no one — unless its abort was ignored**: a node whose row had an abort and
    /// still had to be killed is `abort ignored`; one killed because its row had none, or one that
    /// closed in its grace, is a decision somebody already made.
    #[test]
    fn a_cancel_needs_attention_only_when_its_abort_was_ignored() {
        use marion_core::contract::ExitStatus::Cancelled;
        let cancelled = |forced, had_abort| NodeSummary {
            state: NodeState::Exited(Cancelled),
            cancel: Some(marion_core::proto::NodeCancel {
                by: marion_core::journal::CancelBy::Operator,
                forced,
                had_abort,
            }),
            ..summary("x", Harness::Pi, false, None)
        };
        assert_eq!(
            attention_of(&cancelled(true, true)).as_deref(),
            Some("abort ignored")
        );
        assert_eq!(
            attention_of(&cancelled(true, false)),
            None,
            "no abort to ignore"
        );
        assert_eq!(
            attention_of(&cancelled(false, true)),
            None,
            "closed in its grace"
        );
    }
}

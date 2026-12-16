//! **Journal replay** — the registry, reconstructed from `journal.jsonl` (design §4.3, §7.4).
//!
//! §8 lists *"journal replay"* among the **L1 pure units**, and this is why it lives in
//! `marion-core` rather than beside the writer: replay takes bytes and returns a tree, touches no
//! filesystem and consults no clock, so it is testable against a byte string with no temp dir.
//!
//! # What replay is measured against
//!
//! §9's M2 criterion, in full: the replayed tree is *"**structurally identical** … same nodes,
//! same parent edges, same terminal states, same contracts. **Compared against the journal as of
//! the replay's own read, not against a live tree that kept moving**"*. That sentence is the
//! specification of this module: it reconstructs exactly what the journal records, and it neither
//! infers nor probes anything the journal does not say.
//!
//! # What replay deliberately does not do
//!
//! * **It never produces `Orphaned`.** §7.2 marks `Live` → `Orphaned` *on restart*, and only after
//!   deciding that marion has no record of the node's fate. That is a policy applied **to** a
//!   replayed tree, and applying it here would make replay unable to answer the question the
//!   policy needs answered — "what does the journal actually say?" A node recorded live with no
//!   exit record replays as [`ReapState::Live`] with [`ReplayedNode::is_unresolved`] true, which
//!   is where the marking reads from. The one door the verdict enters through is
//!   [`Replay::mark_orphaned`], which a policy calls; no record kind reaches it. The verdict
//!   leaves by two: a record that decides the fate (an exit, a kill, a reap, an abort), and a
//!   **second `Spawned`** — a resume, which starts a new process lifetime on the same node and is
//!   counted in [`ReplayedNode::spawn_generation`].
//! * **It never resolves an unconfirmed reap intent.** §7.2 resolves it by *checking for the
//!   process*, which is I/O and a decision, not a reading.
//! * **It never reads a contract file.** [`ContractPersisted`] says a contract exists and how it
//!   ended; the file is authoritative for its contents (§6.7).
//! * **It does not compact.** §4.3's `snapshot.json` is opportunistic compaction, and it is not
//!   this milestone's work.

use std::collections::HashMap;

use crate::contract::{AgentId, ExitStatus, ProcessExit, ResultStatus, TaskId};
use crate::harness::Harness;
use crate::ir::SrcSeq;
use crate::journal::{
    ContractPersisted, Exited, JournalRecord, KillConfirmed, PermissionDenied, RaceDecided,
    RaceOpened, RecordKind, SessionObserved, SpawnIntent, Spawned, StateChanged, WriterId, decode,
};
use crate::node::{NodeState, ReapState};
use crate::race::{RaceId, SeatVerdict};
use crate::root_change::{RootChanged, RootGrant, RootObservation};

/// A contract, as the journal knows it: that it exists, whose it is, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedContract {
    pub task_id: TaskId,
    pub requester: AgentId,
    pub status: Option<ResultStatus>,
    /// A reviewer's tally, from [`ContractPersisted::review`].
    pub review: Option<crate::review::ReviewTally>,
    /// How many files the run changed, from [`ContractPersisted::changed`].
    pub changed: Option<u32>,
}

/// [`ReplayedNode::on_record`]: a node's spend as the journal states it, its run in progress up
/// to its last figure so far included.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpentOnRecord {
    pub usage: Option<crate::contract::TokenUsage>,
    pub cost: crate::price::Cost,
    /// Oldest first, the latest [`crate::journal::MAX_RECORDED_TURNS`].
    pub turns: Vec<u64>,
}

/// One node of the replayed tree.
///
/// The immutable half is the [`SpawnIntent`] itself, held whole rather than copied field by field
/// — and **`Option`al, honestly**: a journal whose head was compacted away, or whose intent record
/// was lost, yields a node marion has records *about* but no identity *for*. Making `harness` a
/// non-optional field would have forced a fabricated default into exactly that case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedNode {
    pub agent_id: AgentId,
    /// The axes this child exceeds its caller on, where the operator's opt-in let it start
    /// ([`RecordKind::WiderDelegation`]). Empty for every child within its caller's authority.
    pub widened: Vec<String>,
    pub intent: Option<SpawnIntent>,
    /// **A node on a harness this build has retired** ([`crate::journal::RetiredHarness`]): the
    /// harness's wire spelling and, from its intent, where it sits in the tree. `Some` exactly
    /// where the journal's intent for this node named a retired harness, and then [`Self::intent`]
    /// is `None` — there is no [`Harness`] to hold — so [`Self::harness`] is `None` and nothing
    /// relaunches, resumes or steers it, while [`Self::parent_id`] and its siblings still answer.
    pub retired: Option<crate::journal::RetiredHarness>,
    /// §6.1 step 7's confirmation arrived.
    pub spawn_confirmed: bool,
    /// How many `Spawned` records this node has folded — how many process lifetimes the journal
    /// says it has had. `0` before any, `1` for every node marion has ever produced so far, and
    /// `2` or more for a node that was **resumed**: relaunched under its own agent id after a
    /// supervisor lost it. The count is the reader's handle for "this pid is not the pid the first
    /// records were about", which nothing else on the node says once [`Self::pid`] has been
    /// overwritten.
    pub spawn_generation: u32,
    /// **How many of its process lifetimes ended with no exit on record** — lost with the
    /// supervisor that ran them, before a later lifetime started. What such a lifetime spent is
    /// counted only as far as it recorded it: a turn in flight on a lane whose usage arrives at the
    /// turn's end (or a run on one whose usage arrives at the run's end) is lost for good, so
    /// [`Self::usage`] and [`Self::cost`] are then a floor, not the node's spend.
    pub lost_runs: u32,
    pub harness_version: Option<String>,
    pub model: Option<String>,
    pub pid: Option<i32>,
    /// The process start identity `Spawned` carried, if it carried one — what turns [`Self::pid`]
    /// from a signal target into an identity. `None` for a journal written before the field
    /// existed and for a platform that cannot read one; both mean the same thing to a reader, which
    /// is that a live pid proves nothing about this node.
    pub start_id: Option<crate::node::StartId>,
    /// The provider and route the last `Spawned` recorded — an endpoint node's, `None` on a canned
    /// or live one. A resume re-resolves the provider from this rather than from the agent type,
    /// which may have changed since.
    pub provider: Option<String>,
    pub route: Option<String>,
    pub credential: Option<String>,
    /// The repository config the last `Spawned` recorded as held back: the running generation's,
    /// which a contract (written only at the end) cannot yet say.
    pub repo_config_held: crate::journal::ConfigHeld,
    /// The harness's own name for this node's conversation, from the last [`SessionObserved`]
    /// the journal carries — the handle a resume hands back to the harness. `None` is honest and
    /// common: no producer has written the record yet, the harness's first frame never arrived, or
    /// the journal predates the record. A reader that needs one and finds `None` refuses by name
    /// rather than inventing a session.
    pub harness_session: Option<String>,
    /// The shape the last [`SessionObserved`] recorded this node was launched in — `true` a pane,
    /// `false` headless (and the default where no session was observed). A resume reads it so the
    /// relaunch takes the same shape rather than inferring one.
    pub harness_pane: bool,
    /// **The workspace the last [`SessionObserved`] recorded this node ran in** — its cwd and which
    /// of §6.6's two isolations produced it. `None` where the journal does not say: no session was
    /// observed, or the record predates the field. A resume reads it so a child is relaunched into
    /// the tree its session was created in, and refuses by name when it is `None` rather than
    /// picking a directory.
    pub launch_workspace: Option<crate::contract::Workspace>,
    /// **The profile the last [`SessionObserved`] recorded this node's session ran under** — the
    /// account a resume must continue on. `None` is the harness's own default login, or a journal
    /// that predates the field.
    pub profile: Option<String>,
    /// `Some` iff the intent was resolved by an abort rather than a confirmation.
    pub spawn_aborted: Option<String>,
    pub state: NodeState,
    /// The last `StateChanged`'s `reason`, cleared by one without — what the operator is asked to
    /// do about the current state.
    pub state_reason: Option<String>,
    pub reap_state: ReapState,
    /// Set by a `ReapIntent` with no `ReapConfirmed` yet. §7.2's restart resolution reads this;
    /// replay only reports it.
    pub reap_intent: Option<String>,
    pub exit: Option<ProcessExit>,
    pub contracts: Vec<ReplayedContract>,
    pub denied_permissions: Vec<PermissionDenied>,
    /// §9's root change record, as the journal knows it. **Last record wins**, and `None` means
    /// *the journal says nothing* — which is a third reading beside "marion did not look" and
    /// "marion looked and nothing changed". See [`Self::did_marion_look`].
    ///
    /// One `Option` and one match arm, because replay is total and infallible (see [`replay`]) and
    /// a record that could fail to fold would put a `Result` in the one place §7.4 already fixed
    /// the policy for.
    pub root_change: Option<RootChanged>,
    /// §9's grant, as the journal knew it **before the process started**. See
    /// [`Self::granted_without_a_record`] for the reading it makes possible.
    pub root_grant: Option<RootGrant>,
    /// **How this node came out of the race it was a seat of**, once a `RaceDecided` named it.
    /// `None` for a node in no race and for a seat whose race is still open; which race and seat
    /// is the intent's [`SpawnIntent::race`].
    pub race_verdict: Option<SeatVerdict>,
    /// **How the workflow step this node ran came out**, once a `WorkflowStepDecided` named it;
    /// which run and step is the intent's [`SpawnIntent::workflow`].
    pub workflow_verdict: Option<crate::workflow::StepVerdict>,
    /// How the workflow run this node was a step of ended, once it closed.
    pub workflow_closed: Option<crate::workflow::Outcome>,
    /// The run this node was a step of, as its opening record named it, for a view's header.
    pub workflow_head: Option<WorkflowHead>,
    /// How many records mentioned this node — the audit handle for "the journal says nothing
    /// more about it than that it started".
    pub records: usize,
    /// **When the journal first mentioned this node**, and when its state last moved.
    ///
    /// Two `Option`s and not one, because they answer the two questions a supervisor→client
    /// notification has to answer and they are different records: `tree/node-added` is about a node
    /// *appearing*, `node/state` is about a node *moving*. Reporting one for the other is off by
    /// however long the node has existed.
    ///
    /// They are here rather than stamped by whoever reads the tree because that reader's clock says
    /// when it *noticed*, not when it *happened* — and `proto::Event`'s `ts` is an event
    /// time throughout (`supervisor/exiting` is documented as *"sent as it is journaled"*). A
    /// follower that polls every 250 ms and stamps `now()` reports every transition up to 250 ms
    /// late, on a field a client renders as when the thing occurred.
    ///
    /// `None` is honest and reachable: a node whose records were all folded before this field
    /// existed replays without one, and a tree built by hand in a test has none either.
    pub first_ts: Option<crate::encoding::SystemTime>,
    /// The `ts` of the record that last moved [`Self::state`] or [`Self::reap_state`]. `None` for a
    /// node that has only ever been mentioned — it is still `Spawning`, which is where every node
    /// starts, and no record moved it there.
    pub state_ts: Option<crate::encoding::SystemTime>,
    /// The `ts` of the last `Spawned` — when its current process started, which a resume moves.
    /// `None` before any process existed.
    pub spawned_ts: Option<crate::encoding::SystemTime>,
    /// **What every run of this node spent**, the sum of its [`crate::journal::UsageRecorded`] records — so it
    /// survives a restart without a read of the node's stream. `None` while no run has recorded
    /// one: a node still running, a harness that states no usage, or a journal older than the
    /// record.
    pub usage: Option<crate::contract::TokenUsage>,
    /// Each turn's spend across those runs, oldest first, the latest
    /// [`crate::journal::MAX_RECORDED_TURNS`]: what a sparkline draws for an ended node.
    pub turns: Vec<u64>,
    /// What those runs cost: each run's tokens priced at the model its record names
    /// ([`crate::price`]). Zero, with no basis, while no run has recorded one.
    pub cost: crate::price::Cost,
    /// **The run in progress's figure so far**, its latest [`crate::journal::UsageExtent::SoFar`]
    /// record, until the run's whole figure replaces it. Not in [`Self::usage`], [`Self::cost`]
    /// or [`Self::turns`], which a view adds the running run's live figure to; a reader with no
    /// live figure (a supervisor that restarted, an offline view) asks [`Self::on_record`].
    pub so_far: Option<crate::journal::UsageRecorded>,
    /// **This process lifetime was cancelled**: who asked, and whether marion had to kill it
    /// after its grace ([`CancelView::forced`]). `None` for a node never cancelled; a resume
    /// clears it with the rest of the lifetime.
    pub cancel: Option<CancelView>,
}

/// A cancel as replay reads it: [`crate::journal::CancelRequested`]'s `by`, and whether the
/// confirmation that followed had to signal — the node ignored its abort, or its row had none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelView {
    pub by: crate::journal::CancelBy,
    pub forced: bool,
    /// The abort verb the row gave, by its stable name — so a forced end is read as "the abort
    /// was ignored" only where there was an abort to ignore.
    pub verb: String,
}

impl ReplayedNode {
    fn new(agent_id: AgentId) -> Self {
        Self {
            agent_id,
            widened: Vec::new(),
            intent: None,
            retired: None,
            spawn_confirmed: false,
            spawn_generation: 0,
            lost_runs: 0,
            harness_version: None,
            model: None,
            pid: None,
            start_id: None,
            provider: None,
            route: None,
            credential: None,
            repo_config_held: Default::default(),
            harness_session: None,
            harness_pane: false,
            launch_workspace: None,
            profile: None,
            spawn_aborted: None,
            // Before any state record, a node is `Spawning` — §3.2's first state, and the only one
            // an intent alone justifies.
            state: NodeState::Spawning,
            state_reason: None,
            reap_state: ReapState::Live,
            reap_intent: None,
            exit: None,
            contracts: Vec::new(),
            denied_permissions: Vec::new(),
            root_change: None,
            root_grant: None,
            race_verdict: None,
            workflow_verdict: None,
            workflow_closed: None,
            workflow_head: None,
            records: 0,
            first_ts: None,
            state_ts: None,
            spawned_ts: None,
            usage: None,
            turns: Vec::new(),
            cost: Default::default(),
            so_far: None,
            cancel: None,
        }
    }

    /// §7.5: immutable, so this is whatever the intent said and nothing later can move it.
    pub fn parent_id(&self) -> Option<&AgentId> {
        match &self.intent {
            Some(i) => i.parent_id.as_ref(),
            None => self.placement().and_then(|p| p.parent_id.as_ref()),
        }
    }

    /// [`crate::journal::SpawnIntent::is_root`], off this node's intent: `false` for a node whose
    /// intent was never read, which has no parent edge to call it one by.
    pub fn is_root(&self) -> bool {
        match &self.intent {
            Some(i) => i.is_root(),
            None => self
                .placement()
                .is_some_and(|p| p.parent_id.is_none() && p.task_id.is_none()),
        }
    }

    /// `None` for a node whose intent was never read, and for one on a retired harness.
    pub fn harness(&self) -> Option<Harness> {
        self.intent.as_ref().map(|i| i.harness)
    }

    /// The wire spelling of the retired harness this node ran on, where it ran on one.
    pub fn retired_harness(&self) -> Option<&str> {
        self.retired.as_ref().map(|r| r.harness.as_str())
    }

    /// The harness this node's records name, known or retired — what a view reads its files by.
    /// `None` only for a node whose intent was never read.
    pub fn recorded_harness(&self) -> Option<crate::harness::RecordedHarness> {
        use crate::harness::{RecordedHarness, retired};
        self.harness().map(RecordedHarness::Known).or_else(|| {
            self.retired_harness()
                .and_then(retired)
                .map(RecordedHarness::Retired)
        })
    }

    pub fn agent_type(&self) -> Option<&str> {
        match &self.intent {
            Some(i) => Some(i.agent_type.as_str()),
            None => self.placement().map(|p| p.agent_type.as_str()),
        }
    }

    pub fn depth(&self) -> Option<u32> {
        match &self.intent {
            Some(i) => Some(i.depth),
            None => self.placement().map(|p| p.depth),
        }
    }

    pub fn task_id(&self) -> Option<&TaskId> {
        match &self.intent {
            Some(i) => i.task_id.as_ref(),
            None => self.placement().and_then(|p| p.task_id.as_ref()),
        }
    }

    /// A retired node's placement, off its [`Self::retired`] record.
    fn placement(&self) -> Option<&crate::journal::RetiredPlacement> {
        self.retired.as_ref().and_then(|r| r.placement.as_ref())
    }

    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.state.exit_status()
    }

    /// **Is there a measurement behind this node's silence?** (§9, and `8a69f22`'s subject.)
    ///
    /// The question is not "did anything change" — it is whether marion *has a reading at all*.
    /// Before [`RootChanged`] existed, a root that wrote and a root that did not produced the same
    /// nothing, which is the exact byte pattern §11 item 24 describes and `8a69f22` was written to
    /// destroy for children. Three inputs, three answers, and a reader that keys on
    /// [`Self::root_change`] being `Some` would collapse two of them:
    ///
    /// | journal | `root_change` | this |
    /// |---|---|---|
    /// | says nothing | `None` | `false` |
    /// | `NotAttempted` | `Some` | `false` |
    /// | `Failed` | `Some` | `false` |
    /// | `Observed { changed_count: 0 }` | `Some` | `true` |
    ///
    /// **`Failed` is `false`, and that is not an oversight.** An attempt that could not see
    /// produced no delta, so reading it as a look would let a broken `git` masquerade as a clean
    /// bill of health — which is precisely the shape of failure this method exists to name.
    pub fn did_marion_look(&self) -> bool {
        matches!(
            self.root_change.as_ref().map(|c| &c.observation),
            Some(RootObservation::Observed { .. })
        )
    }

    /// **A grant was issued and nothing ever said what came of it** — the run marion did not
    /// survive (§9).
    ///
    /// [`Self::did_marion_look`] answers *is there a measurement*; this answers *was there
    /// something to measure*. The pair distinguishes a root that ran with no tools and produced an
    /// honest empty record from one that was handed `write` on the operator's own checkout and then
    /// disappeared — a distinction the journal could not make at all until the grant was written
    /// before the process rather than after it.
    ///
    /// **A reading, not a policy.** Like [`Self::is_unresolved`], it says what the journal shows;
    /// what to *do* about a root whose grant has no outcome is §7.2's restart question, and replay
    /// deliberately does not answer it.
    pub fn granted_without_a_record(&self) -> bool {
        self.root_grant.is_some() && self.root_change.is_none()
    }

    /// **Whether the journal says anything at all about how this node's fate was decided** — an
    /// exit observed, a kill confirmed, a reap intended or confirmed, a spawn abandoned.
    ///
    /// The negation of §7.2's *"marion has no record of deciding this node's fate"*, and it is
    /// factored out of [`Self::is_unresolved`] because [`Replay::apply`] needs the same predicate
    /// to know when a derived `Orphaned` has been overtaken. Two copies of this clause list is how
    /// a running tree and a fresh replay of the same bytes would come to disagree.
    ///
    /// `reap_state` is deliberately **not** read here: `Orphaned` is a judgement written over the
    /// tree rather than a record, so counting it as "on record" would make the marking justify
    /// itself.
    pub(crate) fn fate_on_record(&self) -> bool {
        self.state.is_terminal()
            || self.reap_state == ReapState::ReapedIdle
            || self.reap_intent.is_some()
            || self.spawn_aborted.is_some()
    }

    /// **The node §7.2's `Orphaned` marking will be about**: recorded live, no exit observed, no
    /// reap decided. Named as a question rather than answered as a state, because the answer is a
    /// policy decision taken on restart and this is a reading of the journal.
    pub fn is_unresolved(&self) -> bool {
        self.reap_state == ReapState::Live && !self.fate_on_record()
    }

    /// **Everything the journal says this node spent**: its ended runs, and the run in progress
    /// as far as its last figure so far — what a reader with no live figure for the run shows, so a
    /// supervisor killed mid-run loses only what its node spent since that figure.
    pub fn on_record(&self) -> SpentOnRecord {
        let Some(s) = &self.so_far else {
            return SpentOnRecord {
                usage: self.usage,
                cost: self.cost,
                turns: self.turns.clone(),
            };
        };
        let mut turns: Vec<u64> = self.turns.iter().chain(&s.turns).copied().collect();
        turns.drain(
            ..turns
                .len()
                .saturating_sub(crate::journal::MAX_RECORDED_TURNS),
        );
        SpentOnRecord {
            usage: crate::contract::add_usage_claims(self.usage, Some(s.usage)),
            cost: self
                .cost
                .plus(crate::price::cost(s.model.as_deref(), Some(&s.usage))),
            turns,
        }
    }

    /// **Whether the journal shows marion deciding this node's fate** — an exit observed or a reap
    /// confirmed. The observed half of `fate_on_record`: a reap *intent* or an abort says
    /// what marion meant to do, not what it saw happen, so neither counts here.
    ///
    /// Exposed rather than restated, for the reason `fate_on_record` gives about itself: a second
    /// copy of a clause is how two readers drift apart. Restart's partition takes this as its early
    /// return, and a process audit asks it to tell a node marion recorded finished from one it is
    /// merely no longer attached to. The audit asked it the wrong way first — by re-running the
    /// restart pass and treating "no marking" as "decided", which is true before the pass writes
    /// its verdicts and false after it, because [`Replay::mark_orphaned`] moves a node off `Live`
    /// and `is_unresolved` then stops firing. That made every orphan read as decided the moment the
    /// standard restart pass had run, which would have reported a fleet of healthy orphans as
    /// leaks.
    ///
    /// This is stable across the marking: `Orphaned` is precisely marion saying it did **not**
    /// decide.
    ///
    /// **A resume does not decide a fate, and this is deliberate.** A second `Spawned` on the same
    /// agent id returns the node to `Live` in the running tree as a new process lifetime, so a
    /// supervisor that relaunched an orphan stops showing it as one. But this predicate reads the
    /// *fate*, and a relaunched process whose journal ends at its `Spawned` has none on record — so
    /// the **next** boot over that journal marks it `Orphaned` again, which is correct: it is once
    /// more a node no supervisor holds. Counting the relaunch as a decision here would make the
    /// second orphaning silent.
    pub fn fate_decided(&self) -> bool {
        self.state.is_terminal() || self.reap_state == ReapState::ReapedIdle
    }
}

/// **The fold of one record kind onto one node** — [`Replay::apply`]'s arms, one function per kind
/// that has a rule about what it may overwrite, so each rule is read on its own. `apply` keeps
/// everything that is about the record rather than its kind: the count, the first timestamp, and
/// the two derived readings (`state_ts`, the `Orphaned` retraction) that must hold whatever kind
/// was folded.
impl ReplayedNode {
    /// Select the kind's fold. Pure dispatch: one arm per [`RecordKind`], with a kind whose whole
    /// fold is one assignment written in its arm rather than behind a name.
    fn fold(&mut self, kind: RecordKind) {
        match kind {
            RecordKind::SpawnIntent(i) => self.fold_spawn_intent(i),
            RecordKind::Spawned(s) => self.fold_spawned(s),
            RecordKind::SpawnAborted(a) => self.fold_spawn_aborted(a),
            RecordKind::StateChanged(s) => self.fold_state_changed(s),
            RecordKind::Exited(e) => self.fold_exited(e),
            RecordKind::ReapIntent(i) => self.reap_intent = Some(i.reason),
            RecordKind::ReapConfirmed(_) => self.fold_reap_confirmed(),
            RecordKind::KillIntent(_) => {}
            RecordKind::KillConfirmed(k) => self.fold_kill_confirmed(k),
            // The first cancel of a lifetime is the one that decided it; a second (an escalation,
            // a cascade reaching a node already cancelling) changes nothing about who asked.
            RecordKind::CancelRequested(c) => {
                if self.cancel.is_none() && !self.state.is_terminal() {
                    self.cancel = Some(CancelView {
                        by: c.by,
                        forced: false,
                        verb: c.verb,
                    });
                }
            }
            RecordKind::ContractPersisted(c) => self.fold_contract_persisted(c),
            // An audit line: the cancel that follows a `Stop` is what changes the node.
            RecordKind::BudgetCrossed(_) => {}
            // An audit line about who presented the node's token, not a change to the node.
            RecordKind::ForeignPeer(_) => {}
            RecordKind::PermissionDenied(d) => self.denied_permissions.push(d),
            RecordKind::WiderDelegation(d) => self.widened = d.axes,
            // Last record wins. A root is snapshotted twice in one run and journalled once, so a
            // second record for one node means a *re*-run of the same agent id, which cannot
            // happen, or a rewrite marion made deliberately — either way the later reading is the
            // one that was true last.
            RecordKind::RootChanged(c) => self.root_change = Some(c),
            // Written once, in `prepare`, before the process exists. Overwriting rather than
            // keeping the first has the same justification as the arm above: a second record for
            // one agent id cannot happen in a run, so the later one is the one that was true last.
            RecordKind::RootGrantDecided(g) => self.root_grant = Some(g),
            RecordKind::SessionObserved(s) => self.fold_session_observed(s),
            RecordKind::UsageRecorded(u) => self.fold_usage_recorded(u),
            // Turn delivery is an audit of messages, not a fact about the node's lifecycle: the
            // records are accepted and counted as mentions, and move nothing. Whether a turn ran
            // is `StateChanged`'s to say.
            RecordKind::MessageQueued(_)
            | RecordKind::MessageDelivered(_)
            | RecordKind::MessageDropped(_) => {}
            // An audit of why the node was relaunched; the relaunch's own records move the node.
            RecordKind::ProfileFailover(_) => {}
            // A retired harness's intent places the node, first writer winning as for any intent;
            // its session and failover records carry nothing a node without a harness can use.
            RecordKind::RetiredHarness(r) => {
                if r.placement.is_some() && self.intent.is_none() && self.retired.is_none() {
                    self.retired = Some(r);
                }
            }
            RecordKind::SupervisorExited(_)
            | RecordKind::RaceOpened(_)
            | RecordKind::RaceDecided(_)
            | RecordKind::WorkflowOpened(_)
            | RecordKind::WorkflowStepDecided(_)
            | RecordKind::WorkflowClosed(_)
            | RecordKind::WorkflowCancelRequested(_)
            | RecordKind::RunOpened(_)
            | RecordKind::RunCancelRequested(_)
            | RecordKind::RunClosed(_) => {
                unreachable!("a record about no one node returned before selecting a node")
            }
        }
    }

    /// One whole record per run, so a resumed node's runs add, and their turns follow one another
    /// in a window as bounded as each record's. A run's figure so far replaces the one before it,
    /// and its whole figure replaces both, so a run is counted once.
    fn fold_usage_recorded(&mut self, u: crate::journal::UsageRecorded) {
        if u.extent == crate::journal::UsageExtent::SoFar {
            self.so_far = Some(u);
            return;
        }
        self.so_far = None;
        self.usage = crate::contract::add_usage_claims(self.usage, Some(u.usage));
        self.cost = self
            .cost
            .plus(crate::price::cost(u.model.as_deref(), Some(&u.usage)));
        self.turns.extend(u.turns);
        let over = self
            .turns
            .len()
            .saturating_sub(crate::journal::MAX_RECORDED_TURNS);
        self.turns.drain(..over);
    }

    /// First writer wins: §7.5 makes `parent_id` immutable, and a duplicate intent for one agent
    /// id is a bug in the writer, not a re-parenting the tree should follow.
    fn fold_spawn_intent(&mut self, intent: SpawnIntent) {
        if self.intent.is_none() {
            self.intent = Some(intent);
        }
    }

    /// **A second `Spawned` is a resume**: marion relaunched this node under its own agent id, and
    /// the record names the new process. That is a decision about the node's fate — the only one
    /// §7.2's `Orphaned` was ever waiting for — so the marking goes, and a new process lifetime
    /// begins where every lifetime does: `Spawning`, with no exit and no reap outstanding, until
    /// this process's own records say otherwise. Everything that is about the *node* rather than
    /// the *process* — the intent, the contracts, the denials, the root readings, the record count,
    /// when it first appeared — is left exactly as the earlier records built it.
    fn fold_spawned(&mut self, s: Spawned) {
        // A lifetime before this one that never exited was lost, not ended.
        if self.spawn_generation > 0 && !self.state.is_terminal() {
            self.lost_runs += 1;
        }
        self.spawn_confirmed = true;
        self.spawn_generation += 1;
        self.harness_version = Some(s.harness_version);
        self.model = s.model;
        self.pid = s.pid;
        self.start_id = s.start_id;
        self.provider = s.provider;
        self.route = s.route;
        self.credential = s.credential;
        self.repo_config_held = s.repo_config_held;
        if self.spawn_generation > 1 {
            self.state = NodeState::Spawning;
            self.state_reason = None;
            self.exit = None;
            self.reap_state = ReapState::Live;
            self.reap_intent = None;
            self.cancel = None;
        }
    }

    /// **An abort before any process of this lifetime existed is a failed launch**: the node moves
    /// to [`NodeState::LaunchFailed`], terminal, with the abort's reason as what it says. One written
    /// over a process the journal saw spawn (`restart.rs`'s `AbortedOverALiveSpawn`) or one that
    /// already ended moves nothing: that process's own records say what became of it.
    fn fold_spawn_aborted(&mut self, a: crate::journal::SpawnAborted) {
        if !self.spawn_confirmed && !self.state.is_terminal() {
            self.state = NodeState::LaunchFailed;
            self.state_reason = Some(a.reason.clone());
        }
        self.spawn_aborted = Some(a.reason);
    }

    /// `Exited` is written by the `Exited` record, which carries the `ProcessExit` too. A
    /// `StateChanged` naming an exit is accepted all the same — it is what the journal says — but
    /// it cannot un-exit a node.
    fn fold_state_changed(&mut self, s: StateChanged) {
        if !self.state.is_terminal() {
            self.state = s.state;
            self.state_reason = s.reason;
        }
    }

    fn fold_exited(&mut self, e: Exited) {
        self.state = NodeState::Exited(e.status);
        self.state_reason = None;
        self.exit = Some(e.exit);
    }

    fn fold_reap_confirmed(&mut self) {
        self.reap_state = ReapState::ReapedIdle;
        self.reap_intent = None;
    }

    fn fold_kill_confirmed(&mut self, k: KillConfirmed) {
        if let Some(cancel) = self.cancel.as_mut() {
            cancel.forced = k.exit.signal.is_some();
        }
        self.state = NodeState::Exited(crate::contract::ExitStatus::Cancelled);
        self.state_reason = None;
        self.exit = Some(k.exit);
    }

    /// A contract is written once per run and may be *updated* — §6.7 finalizes it at the
    /// terminal transition — so a second record for the same task id replaces the first rather
    /// than appearing twice.
    fn fold_contract_persisted(&mut self, c: ContractPersisted) {
        let ContractPersisted {
            task_id,
            requester,
            status,
            review,
            changed,
            ..
        } = c;
        match self.contracts.iter_mut().find(|c| c.task_id == task_id) {
            Some(existing) => {
                existing.requester = requester;
                existing.status = status;
                existing.review = review;
                existing.changed = changed;
            }
            None => self.contracts.push(ReplayedContract {
                task_id,
                requester,
                status,
                review,
                changed,
            }),
        }
    }

    /// Last record wins, and it says nothing about state: the harness named the conversation, and
    /// a later observation — a resumed process re-announcing the same session, or a harness that
    /// forks one — is the one that was true last. `harness` is carried on the record for the
    /// reader; the node already knows its own from the intent.
    fn fold_session_observed(&mut self, s: SessionObserved) {
        let SessionObserved {
            session_id,
            pane,
            workspace,
            profile,
            ..
        } = s;
        self.harness_session = Some(session_id);
        self.harness_pane = pane;
        // Assigned rather than merged, for the same "last record wins" reason: the session and the
        // workspace it was created in are written together on one record, so folding one from this
        // record and keeping the other from an older one would describe a launch that never
        // happened. A record that names no workspace therefore leaves the node saying `None`.
        self.launch_workspace = workspace;
        // Written with the session, so read with it: the account and the conversation it owns.
        self.profile = profile;
    }
}

/// A per-writer ordinal gap: §4.2's `Ordinal` loss detection, applied to marion's own records.
///
/// Distinct from a torn tail. A tail is the end of the file; a gap is a record that was written
/// and is not there, which on an append-only local file means the file was edited or a write was
/// lost — worth reporting rather than papering over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqGap {
    pub writer: WriterId,
    pub expected: u64,
    pub found: u64,
}

/// Where the intact prefix ended, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Truncation {
    /// The file's last bytes are not newline-terminated: a crash mid-append, or a write that was
    /// cut short. §7.4: *"A truncated final line is discarded on replay."*
    UnterminatedTail { byte_offset: usize, bytes: usize },
    /// A complete line that is not a record. On an append-only file this is corruption rather than
    /// a torn write, so replay stops here rather than skipping — resuming past unexplained bytes
    /// would silently narrate a tree from a file it does not understand.
    Unparsable { byte_offset: usize, line: usize },
}

/// The tree, plus everything replay noticed about the reading itself.
///
/// **A reading, not a snapshot of a call.** [`replay`] is one [`Replay::extend`] over a whole file;
/// a reader tailing a growing file is many `extend`s over the same file's successive tails, and the
/// two must produce the same value. That is why the per-writer expectation map and the last
/// ordering evidence live *here* rather than as locals of [`replay`]: state kept in the function
/// would reset on every chunk, and the loss detection §4.2 asks for would work only when the whole
/// file happened to arrive in one read. See
/// [`Replay::extend`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Replay {
    nodes: Vec<ReplayedNode>,
    index: HashMap<String, usize>,
    /// Node indices by the parent they are filed under, each list in first-mention order, so
    /// [`Replay::children`] reads one list instead of scanning every node once per call.
    children: HashMap<String, Vec<usize>>,
    /// The parent each node is filed under in `children`, by node index. Kept beside the
    /// derived [`ReplayedNode::parent_id`] so a fold can tell whether the edge moved.
    filed: Vec<Option<AgentId>>,
    /// Which nodes moved, and when. See [`Replay::changed_since`].
    changes: Changes,
    /// Records accepted. Not lines in the file — the two differ exactly by [`Replay::truncation`].
    pub records: usize,
    /// Where **this** `extend` stopped, or `None` if it consumed everything offered. Recomputed per
    /// call, because a torn tail is resolved by the next call: reporting a tear that has since been
    /// finished would make a healthy tail look permanently damaged.
    pub truncation: Option<Truncation>,
    pub gaps: Vec<SeqGap>,
    /// The last source-side ordering evidence any record carried — §7.3.3's replay-to-subscribe
    /// seam, and the value `proto::ReplayPoint::src_seq` is built from.
    ///
    /// `None` on every journal marion writes today, and that is §4.2's rule rather than a gap:
    /// marion is the source of its own records and a source has no upstream ordinal to report. A
    /// record carrying none therefore **does not retract** one that did — where marion cannot
    /// detect loss it must not imply otherwise, and overwriting evidence with an absence would be
    /// implying the opposite.
    pub last_src_seq: Option<SrcSeq>,
    /// Each writer's next expected ordinal. Private: it is bookkeeping for [`Replay::gaps`], and a
    /// caller that could set it could suppress the loss signal it exists to raise.
    expected: HashMap<WriterId, u64>,
    /// Messages queued and not yet delivered or dropped, in queue order. See
    /// [`Replay::unresolved_messages`].
    unresolved: Vec<(AgentId, String)>,
    /// Races in first-mention order. See [`Replay::races`].
    races: Vec<ReplayedRace>,
    /// Workflow runs in first-mention order. See [`Replay::workflows`].
    workflows: Vec<ReplayedWorkflow>,
    /// Runs in first-mention order. See [`Replay::runs`].
    runs: Vec<ReplayedRun>,
}

/// **Which nodes a fold touched, in touch order**, so a reader that has seen the tree up to some
/// stamp walks only the nodes that moved since, rather than every node the journal ever recorded.
///
/// `log` holds one `(stamp, node index)` per touch, and an entry is current iff its stamp is the
/// node's `last`. Once the log outgrows twice the node count it is cut back to its current entries,
/// so it stays O(nodes) and a touch costs O(1) amortized. Compaction depends only on the sequence
/// of touches, so two readings of the same bytes hold the same log however the bytes arrived.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Changes {
    stamp: u64,
    last: Vec<u64>,
    log: Vec<(u64, usize)>,
}

impl Changes {
    fn touch(&mut self, i: usize) {
        self.stamp += 1;
        if self.last.len() <= i {
            self.last.resize(i + 1, 0);
        }
        self.last[i] = self.stamp;
        self.log.push((self.stamp, i));
        if self.log.len() > 2 * self.last.len() + 64 {
            let last = &self.last;
            self.log.retain(|(at, i)| last[*i] == *at);
        }
    }

    /// Node indices touched after `stamp`, ascending, each once.
    fn since(&self, stamp: u64) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .log
            .iter()
            .rev()
            .take_while(|(at, _)| *at > stamp)
            .filter(|(at, i)| self.last[*i] == *at)
            .map(|(_, i)| *i)
            .collect();
        out.sort_unstable();
        out
    }
}

/// **A step node's run, as a view heads it**: the run's name, how many steps it has, the node's own
/// step's id, and the run's dollar budget — copied off the run's opening record onto each node it
/// launched, so a node's summary can carry them without a second lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowHead {
    pub name: String,
    pub steps: u8,
    pub step_id: String,
    pub budget_usd: Option<crate::price::Usd>,
}

/// A workflow run, as the journal knows it: that it opened, which nodes ran each step, how each
/// step was decided and how the run closed. The run's `spec.json` holds what it was asked; this is
/// what the tree and a restart need to step it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedWorkflow {
    pub wf_id: crate::workflow::WorkflowId,
    /// `None` only where the journal's head no longer holds the opening record.
    pub opened: Option<crate::journal::WorkflowOpened>,
    /// `(seat, node)` for every node a step launched, in intent order.
    pub nodes: Vec<(crate::workflow::WorkflowSeat, AgentId)>,
    /// Every step decision, in journal order; a later one for a step (a review's later round)
    /// supersedes an earlier.
    pub decided: Vec<crate::journal::WorkflowStepDecided>,
    /// The operator asked the run to stop: it launches nothing more.
    pub cancel_requested: bool,
    pub closed: Option<crate::workflow::Outcome>,
}

impl ReplayedWorkflow {
    /// The last decision recorded for `step`, if any.
    pub fn decision(&self, step: u8) -> Option<&crate::journal::WorkflowStepDecided> {
        self.decided.iter().rev().find(|d| d.step == step)
    }

    /// The nodes launched for `step` in `round`.
    pub fn step_nodes(&self, step: u8, round: u8) -> Vec<&AgentId> {
        self.nodes
            .iter()
            .filter(|(s, _)| s.step == step && s.round == round)
            .map(|(_, a)| a)
            .collect()
    }
}

/// A run ([`crate::runs`]), as the journal knows it: how it opened, where it is in its life, and
/// which nodes are its members, in intent order (its members' descendants included, since a node's
/// run is its parent's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedRun {
    pub run_id: crate::runs::RunId,
    /// `None` only where the journal's head no longer holds the opening record.
    pub opened: Option<crate::journal::RunOpened>,
    pub state: crate::runs::RunState,
    pub nodes: Vec<AgentId>,
}

/// A race, as the journal knows it: that it opened, which nodes took its seats, and how it was
/// decided. `races/<race_id>.json` is authoritative for the scoreboard; this is what the tree and a
/// restart need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedRace {
    pub race_id: RaceId,
    /// `None` only where the journal's head no longer holds the opening record.
    pub opened: Option<RaceOpened>,
    /// `(seat, node)` in intent order.
    pub seats: Vec<(u8, AgentId)>,
    pub decided: Option<RaceDecided>,
}

impl Replay {
    /// Nodes in **first-mention order**, which is the journal's own order and therefore the same
    /// on every replay of the same bytes. §9's structural comparison needs a deterministic
    /// sequence, and file order is the only one the journal actually defines.
    pub fn nodes(&self) -> &[ReplayedNode] {
        &self.nodes
    }

    /// **Every `MessageQueued` no later `MessageDelivered` or `MessageDropped` resolved**, as
    /// `(recipient, message id)` in queue order — resolution is by message id alone.
    ///
    /// Tracked during the one fold so a restarting supervisor can journal the drop of every message
    /// its predecessor left queued without decoding the whole journal a second time; at 100k
    /// records that second decode was half the boot.
    pub fn unresolved_messages(&self) -> &[(AgentId, String)] {
        &self.unresolved
    }

    pub fn get(&self, id: &AgentId) -> Option<&ReplayedNode> {
        self.index.get(&id.0).map(|i| &self.nodes[*i])
    }

    /// **A number that moves whenever any node does**: each record folded into a node, each
    /// verdict a group record writes onto one, and each restart marking. Pass it back to
    /// [`Self::changed_since`] to learn what moved after it.
    pub fn stamp(&self) -> u64 {
        self.changes.stamp
    }

    /// **The nodes that moved after `stamp`**, in first-mention order — the same order
    /// [`Self::nodes`] answers in, so a reader that used to walk every node and skip the unchanged
    /// ones sees the same sequence. `0` is every node. A reader that tells clients about changes
    /// walks this rather than the tree, so an append costs the nodes it touched, not the journal.
    pub fn changed_since(&self, stamp: u64) -> Vec<&ReplayedNode> {
        self.changes
            .since(stamp)
            .into_iter()
            .map(|i| &self.nodes[i])
            .collect()
    }

    /// Every race the journal mentions, in first-mention order.
    pub fn races(&self) -> &[ReplayedRace] {
        &self.races
    }

    pub fn race(&self, id: &RaceId) -> Option<&ReplayedRace> {
        self.races.iter().find(|r| &r.race_id == id)
    }

    /// Every workflow run the journal mentions, in first-mention order.
    pub fn workflows(&self) -> &[ReplayedWorkflow] {
        &self.workflows
    }

    pub fn workflow(&self, id: &crate::workflow::WorkflowId) -> Option<&ReplayedWorkflow> {
        self.workflows.iter().find(|w| &w.wf_id == id)
    }

    /// Every run the journal mentions, in first-mention order.
    pub fn runs(&self) -> &[ReplayedRun] {
        &self.runs
    }

    pub fn run(&self, id: &crate::runs::RunId) -> Option<&ReplayedRun> {
        self.runs.iter().find(|r| &r.run_id == id)
    }

    fn run_mut(&mut self, id: &crate::runs::RunId) -> &mut ReplayedRun {
        let i = match self.runs.iter().position(|r| &r.run_id == id) {
            Some(i) => i,
            None => {
                self.runs.push(ReplayedRun {
                    run_id: id.clone(),
                    opened: None,
                    state: crate::runs::RunState::Open,
                    nodes: Vec::new(),
                });
                self.runs.len() - 1
            }
        };
        &mut self.runs[i]
    }

    /// A run's record, or a member's intent: the run's own entry. Each record moves the run's state
    /// through [`crate::runs::RunState::on`], and one the state refuses moves nothing.
    fn apply_run(&mut self, kind: &RecordKind) {
        use crate::runs::RunEvent;
        let mut step = |id: &crate::runs::RunId, event: RunEvent| {
            let run = self.run_mut(id);
            if let Ok(next) = run.state.on(event) {
                run.state = next;
            }
        };
        match kind {
            RecordKind::RunOpened(o) => self.run_mut(&o.run_id).opened = Some(o.clone()),
            RecordKind::RunCancelRequested(c) => step(&c.run_id, RunEvent::Cancel),
            RecordKind::RunClosed(c) => step(&c.run_id, RunEvent::Close),
            RecordKind::SpawnIntent(i) => {
                if let Some(id) = &i.run {
                    let run = self.run_mut(id);
                    if !run.nodes.contains(&i.agent_id) {
                        run.nodes.push(i.agent_id.clone());
                    }
                }
            }
            _ => {}
        }
    }

    fn workflow_mut(&mut self, id: &crate::workflow::WorkflowId) -> &mut ReplayedWorkflow {
        let i = match self.workflows.iter().position(|w| &w.wf_id == id) {
            Some(i) => i,
            None => {
                self.workflows.push(ReplayedWorkflow {
                    wf_id: id.clone(),
                    opened: None,
                    nodes: Vec::new(),
                    decided: Vec::new(),
                    cancel_requested: false,
                    closed: None,
                });
                self.workflows.len() - 1
            }
        };
        &mut self.workflows[i]
    }

    /// A workflow record, or a step node's intent: the run's own entry.
    fn apply_workflow(&mut self, kind: &RecordKind) {
        match kind {
            RecordKind::WorkflowOpened(o) => self.workflow_mut(&o.wf_id).opened = Some(o.clone()),
            RecordKind::WorkflowStepDecided(d) => {
                self.workflow_mut(&d.wf_id).decided.push(d.clone());
                for id in &d.nodes {
                    if let Some(&i) = self.index.get(&id.0) {
                        self.nodes[i].workflow_verdict = Some(d.verdict);
                        self.changes.touch(i);
                    }
                }
            }
            RecordKind::WorkflowClosed(c) => {
                let wf = self.workflow_mut(&c.wf_id);
                wf.closed = Some(c.outcome);
                let ids: Vec<AgentId> = wf.nodes.iter().map(|(_, a)| a.clone()).collect();
                for id in ids {
                    if let Some(&i) = self.index.get(&id.0) {
                        self.nodes[i].workflow_closed = Some(c.outcome);
                        self.changes.touch(i);
                    }
                }
            }
            RecordKind::WorkflowCancelRequested(c) => {
                self.workflow_mut(&c.wf_id).cancel_requested = true
            }
            RecordKind::SpawnIntent(i) => {
                if let Some(seat) = &i.workflow {
                    let wf = self.workflow_mut(&seat.wf_id);
                    if !wf.nodes.iter().any(|(_, a)| a == &i.agent_id) {
                        wf.nodes.push((seat.clone(), i.agent_id.clone()));
                    }
                }
            }
            _ => {}
        }
    }

    fn race_mut(&mut self, id: &RaceId) -> &mut ReplayedRace {
        let i = match self.races.iter().position(|r| &r.race_id == id) {
            Some(i) => i,
            None => {
                self.races.push(ReplayedRace {
                    race_id: id.clone(),
                    opened: None,
                    seats: Vec::new(),
                    decided: None,
                });
                self.races.len() - 1
            }
        };
        &mut self.races[i]
    }

    /// A race record: the race's own entry, and on a decision each seat node's verdict, so the
    /// tree's projection of a node reads its badge off the node alone.
    fn apply_race(&mut self, kind: &RecordKind) {
        match kind {
            RecordKind::RaceOpened(o) => self.race_mut(&o.race_id).opened = Some(o.clone()),
            RecordKind::RaceDecided(d) => {
                let race = self.race_mut(&d.race_id);
                race.decided = Some(d.clone());
                let seats = race.seats.clone();
                for (seat, verdict) in &d.verdicts {
                    for (_, id) in seats.iter().filter(|(s, _)| s == seat) {
                        if let Some(&i) = self.index.get(&id.0) {
                            self.nodes[i].race_verdict = Some(*verdict);
                            self.changes.touch(i);
                        }
                    }
                }
            }
            RecordKind::SpawnIntent(i) => {
                if let Some(seat) = i.race.as_ref().and_then(|r| r.seat().map(|n| (r, n))) {
                    let race = self.race_mut(&seat.0.race_id);
                    if !race.seats.iter().any(|(_, a)| a == &i.agent_id) {
                        race.seats.push((seat.1, i.agent_id.clone()));
                    }
                }
            }
            _ => {}
        }
    }

    /// Nodes with no parent edge — the roots of the forest. A forest, not a tree: one project's
    /// journal accumulates every `marion run` against that project.
    pub fn roots(&self) -> Vec<&ReplayedNode> {
        self.nodes
            .iter()
            .filter(|n| n.parent_id().is_none())
            .collect()
    }

    /// The children of a node, in first-mention order. Read off the parent index, so a walk over
    /// a subtree costs the subtree rather than the tree once per node in it.
    pub fn children(&self, id: &AgentId) -> Vec<&ReplayedNode> {
        self.children
            .get(&id.0)
            .map_or_else(Vec::new, |c| c.iter().map(|i| &self.nodes[*i]).collect())
    }

    /// Nodes §7.2's restart marking would consider — recorded live, fate unrecorded. Replay
    /// **reports** them; marking them `Orphaned` is the policy that reads this.
    pub fn unresolved(&self) -> Vec<&ReplayedNode> {
        self.nodes.iter().filter(|n| n.is_unresolved()).collect()
    }

    /// **Write §7.2's restart verdict into a node**, answering whether the node was there.
    ///
    /// The one door through which `Orphaned` can enter a replayed tree, and it is deliberately a
    /// *setter a policy calls* rather than an arm of `Replay::apply`. This module's contract is
    /// that folding records never produces `Orphaned` (see the module doc); that contract is about
    /// what the **journal** can say, and it is unchanged — no record kind reaches this. The caller
    /// is `marion_supervisor::restart`, which owns the judgement and argues it there.
    ///
    /// `false` means **the tree does not now say `Orphaned` about this id**, and there are exactly
    /// two ways to get it, both of which are the verdict not being about this node:
    ///
    /// * *No such node.* Answered rather than inserted: a marking is a verdict about a node replay
    ///   found, and creating one to be orphaned would invent the very thing the verdict is about.
    /// * *The journal already records the fate* ([`ReplayedNode::is_unresolved`] is false). §7.2's
    ///   `Orphaned` means marion has **no record of deciding**, so over an exit, a reap or an abort
    ///   the verdict is not merely unnecessary — it is false, and a tree reading `Exited` and
    ///   `Orphaned` at once contradicts itself.
    ///
    /// **Structural rather than remembered, at both ends.** The precondition is checked here rather
    /// than trusted of the caller, and `Self::apply` retracts the verdict the moment a later
    /// record decides the fate. Between them, `Orphaned` stands in this tree if and only if
    /// `is_unresolved` was true when it was written and has been true ever since — which is what
    /// lets the marking be derived instead of journaled, and what makes a running tree agree with a
    /// fresh replay of the same bytes.
    pub fn mark_orphaned(&mut self, id: &AgentId) -> bool {
        match self.index.get(&id.0) {
            Some(&i) if self.nodes[i].is_unresolved() => {
                self.nodes[i].reap_state = ReapState::Orphaned;
                self.changes.touch(i);
                true
            }
            _ => false,
        }
    }

    fn node_index(&mut self, id: &AgentId) -> usize {
        *self.index.entry(id.0.clone()).or_insert_with(|| {
            self.nodes.push(ReplayedNode::new(id.clone()));
            self.filed.push(None);
            self.nodes.len() - 1
        })
    }

    /// **File node `i` under the parent its records now name.** The edge is §7.5-immutable once
    /// an intent sets it, but a retired node's placement can name one before the intent arrives and
    /// the intent then wins, so the edge is compared rather than assumed set once. Kept in
    /// first-mention order because that is the order [`Self::children`] has always answered in.
    fn file_child(&mut self, i: usize) {
        let parent = self.nodes[i].parent_id();
        if self.filed[i].as_ref() == parent {
            return;
        }
        let parent = parent.cloned();
        if let Some(old) = self.filed[i].take()
            && let Some(siblings) = self.children.get_mut(&old.0)
        {
            siblings.retain(|c| *c != i);
        }
        if let Some(p) = &parent {
            let siblings = self.children.entry(p.0.clone()).or_default();
            let at = siblings.partition_point(|c| *c < i);
            siblings.insert(at, i);
        }
        self.filed[i] = parent;
    }

    fn apply(&mut self, r: JournalRecord) {
        match &r.kind {
            RecordKind::MessageQueued(q) => self
                .unresolved
                .push((q.agent_id.clone(), q.message_id.clone())),
            RecordKind::MessageDelivered(crate::journal::MessageDelivered {
                message_id, ..
            })
            | RecordKind::MessageDropped(crate::journal::MessageDropped { message_id, .. }) => {
                self.unresolved.retain(|(_, m)| m != message_id)
            }
            _ => {}
        }
        self.apply_race(&r.kind);
        self.apply_workflow(&r.kind);
        self.apply_run(&r.kind);
        let Some(agent_id) = r.agent_id().cloned() else {
            debug_assert!(
                matches!(r.kind, RecordKind::SupervisorExited(_)) || r.kind.is_group_record()
            );
            return;
        };
        let ts = r.ts;
        let head = match &r.kind {
            RecordKind::SpawnIntent(i) => i.workflow.as_ref().and_then(|seat| {
                let opened = self.workflow(&seat.wf_id)?.opened.as_ref()?;
                Some(WorkflowHead {
                    name: opened.name.clone(),
                    steps: u8::try_from(opened.step_ids.len()).unwrap_or(u8::MAX),
                    step_id: opened
                        .step_ids
                        .get(usize::from(seat.step))
                        .cloned()
                        .unwrap_or_default(),
                    budget_usd: opened.budget_usd,
                })
            }),
            _ => None,
        };
        let i = self.node_index(&agent_id);
        let node = &mut self.nodes[i];
        if head.is_some() {
            node.workflow_head = head;
        }
        node.records += 1;
        if node.first_ts.is_none() {
            node.first_ts = Some(ts);
        }
        if matches!(r.kind, RecordKind::Spawned(_)) {
            node.spawned_ts = Some(ts);
        }
        // Observed rather than predicted from the record kind, which is the difference between
        // stamping *this record's* time and stamping the time the state actually moved: a
        // `StateChanged` naming an exit on an already-exited node is accepted and changes nothing
        // (see the arm below), and a clock that moved for it would report a transition that did not
        // happen.
        let before = (node.state, node.reap_state);
        node.fold(r.kind);
        // **§7.2's derived marking, superseded by the record it was derived in the absence of.**
        //
        // `Orphaned` is a judgement a policy wrote over this tree, and its whole premise is that
        // the journal shows marion never decided this node's fate. A record that decides it — an
        // exit, a kill, a reap, an abort — retracts that premise, and the marking has to go with
        // it. It is derived rather than journaled *precisely so that it can*: `restart.rs` argues
        // that a node marion lost may still be driven by a live process (§11 items 28, 30) which
        // writes a truthful terminal record afterwards, and that argument is about this fold, not
        // about the next boot. Leaving the marking in place would make the running tree say
        // `state: Exited` and `reap_state: Orphaned` at once — a contradiction no reboot could
        // reproduce, which is what makes it a bug rather than a difference of opinion.
        //
        // Stated as *"an `Orphaned` node whose fate is now on record returns to `Live`"* rather
        // than as an arm of each record kind, so a record kind added later cannot forget it. The
        // rule is structural: `Orphaned` may only stand where [`ReplayedNode::fate_on_record`] is
        // false, which is the same predicate [`ReplayedNode::is_unresolved`] is built from, so the
        // running tree and a fresh replay of the same bytes cannot disagree.
        if node.reap_state == ReapState::Orphaned && node.fate_on_record() {
            node.reap_state = ReapState::Live;
        }
        if (node.state, node.reap_state) != before {
            node.state_ts = Some(ts);
        }
        self.file_child(i);
        self.changes.touch(i);
    }

    fn check_seq(&mut self, r: &JournalRecord) {
        let next = self.expected.entry(r.writer.clone()).or_insert(r.seq);
        if r.seq != *next {
            self.gaps.push(SeqGap {
                writer: r.writer.clone(),
                expected: *next,
                found: r.seq,
            });
        }
        *next = r.seq.saturating_add(1);
    }

    /// Fold more journal bytes onto this reading, and answer **how many were consumed**.
    ///
    /// The return value is the length of the intact prefix of `bytes`, which is exactly what a
    /// cursor over a growing file may advance by. Everything after it is a record that is not
    /// finished (the writer is still appending it) or a line replay refuses to guess at, and both
    /// must be offered again rather than skipped — the first because it will complete, the second
    /// because skipping it would narrate a tree from bytes marion does not understand. A caller
    /// therefore never has to reproduce the [`Truncation`] match to know where to stop; there is
    /// one rule and it lives here, so `JournalWatch` and the supervisor's registry cannot drift
    /// apart on it.
    ///
    /// **Total and infallible for the same reasons [`replay`] is**, and adding it does not change
    /// that: any byte string may be offered, an empty one included, and an already-torn reading may
    /// be extended. `bytes` **must** begin at a record boundary — the offset a previous `extend`
    /// consumed to — because there is no framing information for a reader that starts mid-line; a
    /// caller that starts elsewhere gets an [`Truncation::Unparsable`] on its first line rather
    /// than a wrong tree, which is the honest failure of the two available.
    pub fn extend(&mut self, bytes: &[u8]) -> usize {
        self.truncation = None;
        let mut offset = 0usize;
        for (line_no, line) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
            if line.last() != Some(&b'\n') {
                // No terminator: these bytes are a prefix of a record that was never finished. §7.4.
                if !line.is_empty() {
                    self.truncation = Some(Truncation::UnterminatedTail {
                        byte_offset: offset,
                        bytes: line.len(),
                    });
                }
                break;
            }
            let body = &line[..line.len() - 1];
            // A bare newline is not corruption: it is what the writer emits to close a torn line so
            // a concurrent writer's next record can never be glued onto it.
            if !body.is_empty() {
                match decode(body) {
                    Some(record) => {
                        self.check_seq(&record);
                        if record.src_seq.is_some() {
                            self.last_src_seq = record.src_seq.clone();
                        }
                        self.apply(record);
                        self.records += 1;
                    }
                    None => {
                        self.truncation = Some(Truncation::Unparsable {
                            byte_offset: offset,
                            line: line_no,
                        });
                        break;
                    }
                }
            }
            offset += line.len();
        }
        offset
    }
}

/// Replay a journal's bytes into the tree they record.
///
/// **Total and infallible**: every byte string is a valid input, including an empty one, one that
/// is not UTF-8, and one cut mid-record or mid-multi-byte-character. The result is the longest
/// intact prefix, with [`Replay::truncation`] saying where it ended. There is no error return
/// because there is no failure mode a caller could act on differently — §7.4 already fixes the
/// policy ("a truncated final line is discarded") and a `Result` would only invite a caller to
/// treat a crash-truncated journal, which is the *expected* state after a SIGKILL, as a fault.
///
/// One [`Replay::extend`] over the whole file. A reader tailing a growing one calls `extend`
/// repeatedly instead, and gets the same value — which is the property that lets the supervisor's
/// live registry and this function be the same reading rather than two.
pub fn replay(bytes: &[u8]) -> Replay {
    let mut out = Replay::default();
    out.extend(bytes);
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::encoding::SystemTime;
    use crate::ir::Provenance;
    use crate::journal::{
        Exited, KillConfirmed, KillIntent, ReapConfirmed, ReapIntent, SpawnAborted, Spawned,
        StateChanged, SupervisorExited, encode,
    };

    fn record(seq: u64, kind: RecordKind) -> JournalRecord {
        JournalRecord {
            writer: WriterId("w".into()),
            seq,
            ts: SystemTime::from_unix_millis(1_785_625_628_619),
            mono_ns: seq,
            provenance: Provenance::marion(),
            src_seq: None,
            kind,
        }
    }

    fn id(s: &str) -> AgentId {
        AgentId(s.into())
    }

    fn bytes(records: &[JournalRecord]) -> Vec<u8> {
        records.iter().flat_map(|r| encode(r).unwrap()).collect()
    }

    /// A root, a child under it, the child's contract, and both terminals — the M1 shape.
    fn m1_journal() -> Vec<JournalRecord> {
        let mut seq = 0;
        let mut next = |k| {
            let r = record(seq, k);
            seq += 1;
            r
        };
        vec![
            next(RecordKind::SpawnIntent(SpawnIntent {
                budget: None,
                review_of: None,
                agent_id: id("root"),
                parent_id: None,
                agent_type: "claude".into(),
                harness: Harness::ClaudeCode,
                depth: 0,
                task_id: None,
                timeout_secs: None,
                verification: vec![],
                race: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            })),
            next(RecordKind::Spawned(Spawned {
                repo_config_held: Default::default(),
                agent_id: id("root"),
                harness_version: "2.1.220".into(),
                model: None,
                pid: Some(11),
                start_id: None,
                provider: None,
                route: None,
                credential: None,
            })),
            next(RecordKind::SpawnIntent(SpawnIntent {
                budget: None,
                review_of: None,
                agent_id: id("child"),
                parent_id: Some(id("root")),
                agent_type: "codex-impl".into(),
                harness: Harness::Codex,
                depth: 1,
                task_id: Some(TaskId("t-1".into())),
                timeout_secs: None,
                verification: vec![],
                race: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            })),
            next(RecordKind::Spawned(Spawned {
                repo_config_held: Default::default(),
                agent_id: id("child"),
                harness_version: "0.9.0".into(),
                model: None,
                pid: Some(12),
                start_id: None,
                provider: None,
                route: None,
                credential: None,
            })),
            next(RecordKind::StateChanged(StateChanged {
                agent_id: id("child"),
                state: NodeState::Running,
                reason: None,
            })),
            next(RecordKind::Exited(Exited {
                agent_id: id("child"),
                status: ExitStatus::Ok,
                exit: ProcessExit {
                    code: Some(0),
                    signal: None,
                    description: "clean exit".into(),
                },
            })),
            next(RecordKind::ContractPersisted(ContractPersisted {
                changed: None,
                review: None,
                agent_id: id("child"),
                task_id: TaskId("t-1".into()),
                requester: id("root"),
                status: Some(ExitStatus::Ok),
            })),
            next(RecordKind::Exited(Exited {
                agent_id: id("root"),
                status: ExitStatus::Ok,
                exit: ProcessExit {
                    code: Some(0),
                    signal: None,
                    description: "clean exit".into(),
                },
            })),
        ]
    }

    /// **Turn-delivery records replay without moving a node.** Interleaved through the M1 journal —
    /// before and after each node's terminal — they are accepted as records, and every node reads
    /// back exactly as the journal without them does, down to when its state last moved.
    #[test]
    fn turn_delivery_records_replay_without_changing_any_node() {
        use crate::journal::{MessageDelivered, MessageDropped, MessageQueued, MessageSource};
        let queued = |to: &str, m: &str, source| {
            RecordKind::MessageQueued(MessageQueued {
                agent_id: id(to),
                message_id: m.into(),
                source,
                len: 5,
                sha256: "00".repeat(32),
            })
        };
        let plain = m1_journal();
        let mut kinds: Vec<RecordKind> = plain.iter().map(|r| r.kind.clone()).collect();
        // After the child's `StateChanged`, before its `Exited`.
        kinds.splice(
            5..5,
            [
                queued("child", "m-1", MessageSource::Ancestor(id("root"))),
                RecordKind::MessageDelivered(MessageDelivered {
                    agent_id: id("child"),
                    message_id: "m-1".into(),
                    via: "steer".into(),
                    note: None,
                }),
                queued("root", "m-2", MessageSource::Operator),
            ],
        );
        // After the root's `Exited`: a child-ended notice for a node that has already ended.
        kinds.extend([
            queued(
                "root",
                "m-3",
                MessageSource::ChildEnded {
                    child: id("child"),
                    task_id: TaskId("t-1".into()),
                    status: "ok".into(),
                },
            ),
            RecordKind::MessageDropped(MessageDropped {
                agent_id: id("root"),
                message_id: "m-3".into(),
                reason: "the node ended".into(),
            }),
        ]);
        let with: Vec<JournalRecord> = kinds
            .into_iter()
            .enumerate()
            .map(|(seq, k)| record(seq as u64, k))
            .collect();

        let (a, b) = (replay(&bytes(&plain)), replay(&bytes(&with)));
        assert_eq!(b.records, a.records + 5, "every record is accepted");
        assert_eq!(b.truncation, None);
        assert!(b.gaps.is_empty());
        assert_eq!(a.nodes().len(), b.nodes().len(), "no node is invented");
        for (x, y) in a.nodes().iter().zip(b.nodes()) {
            let extra = match y.agent_id.0.as_str() {
                "root" => 3,
                "child" => 2,
                other => panic!("{other}"),
            };
            assert_eq!(
                y.records,
                x.records + extra,
                "{}: counted as mentions",
                y.agent_id.0
            );
            assert_eq!(
                &ReplayedNode {
                    records: x.records,
                    ..y.clone()
                },
                x,
                "{}: nothing else moved",
                y.agent_id.0
            );
        }
    }

    /// **A journal written while the gemini CLI was a supported harness replays whole** after
    /// its retirement — the bytes below are what an earlier build wrote, record kinds and
    /// spellings exactly. Every record is read, none is a gap, the tree keeps the retired node and
    /// its edges both ways, its later records still move it, and it has no [`Harness`], so
    /// nothing can relaunch or resume it.
    #[test]
    fn a_journal_naming_a_retired_harness_replays_whole_and_the_node_cannot_be_relaunched() {
        const P: &str = r#""provenance":{"source":"Marion","source_id":null,"observed_live":true,"authoritative":true,"completeness":"Complete","transformation":"Native"}"#;
        let kinds = [
            r#"{"SpawnIntent":{"agent_id":"root","parent_id":null,"agent_type":"claude-orchestrator","harness":"claude-code","depth":0}}"#,
            r#"{"Spawned":{"agent_id":"root","harness_version":"2.1.220","pid":4100}}"#,
            r#"{"SpawnIntent":{"agent_id":"g-1","parent_id":"root","agent_type":"gemini-impl","harness":"gemini","depth":1,"task_id":"t-g1","timeout_secs":900}}"#,
            r#"{"Spawned":{"agent_id":"g-1","harness_version":"0.53.0","model":"gemini-2.5-flash","pid":4242}}"#,
            r#"{"SessionObserved":{"agent_id":"g-1","harness":"gemini","session_id":"ses-g1"}}"#,
            r#"{"StateChanged":{"agent_id":"g-1","state":"Running"}}"#,
            r#"{"ProfileFailover":{"agent_id":"g-1","harness":"gemini","from":"work","to":"home","cause":"auth"}}"#,
            r#"{"SpawnIntent":{"agent_id":"c-1","parent_id":"g-1","agent_type":"codex","harness":"codex","depth":2,"task_id":"t-c1"}}"#,
            r#"{"Exited":{"agent_id":"g-1","status":"Ok","exit":{"code":0,"signal":null,"description":"exit 0"}}}"#,
            r#"{"ContractPersisted":{"agent_id":"g-1","task_id":"t-g1","requester":"root","status":"Ok"}}"#,
            r#"{"Exited":{"agent_id":"root","status":"Ok","exit":{"code":0,"signal":null,"description":"exit 0"}}}"#,
        ];
        let journal: String = kinds
            .iter()
            .enumerate()
            .map(|(seq, kind)| {
                format!(
                    r#"{{"writer":"w-old","seq":{seq},"ts":"2026-09-10T12:00:0{}.000Z","mono_ns":{seq},{P},"kind":{kind}}}"#,
                    seq % 10
                ) + "\n"
            })
            .collect();
        let r = replay(journal.as_bytes());
        assert_eq!(r.truncation, None, "no line of an old journal stops replay");
        assert_eq!(r.records, kinds.len(), "every record was read");
        assert!(
            r.gaps.is_empty(),
            "the writer's ordinals are still gapless: {:?}",
            r.gaps
        );

        let g = r.get(&id("g-1")).expect("the retired node is kept");
        assert_eq!(
            g.harness(),
            None,
            "no harness, so nothing relaunches or resumes it"
        );
        assert_eq!(g.retired_harness(), Some("gemini"));
        assert_eq!(
            g.recorded_harness(),
            Some(crate::harness::RecordedHarness::Retired("gemini"))
        );
        assert!(g.intent.is_none());
        assert_eq!(g.parent_id(), Some(&id("root")));
        assert_eq!(g.agent_type(), Some("gemini-impl"));
        assert_eq!(g.depth(), Some(1));
        assert_eq!(g.task_id(), Some(&TaskId("t-g1".into())));
        assert!(!g.is_root());
        assert_eq!(g.state, NodeState::Exited(ExitStatus::Ok));
        assert_eq!(g.pid, Some(4242));
        assert_eq!(
            g.harness_session, None,
            "a session no harness can take back is not kept"
        );
        assert_eq!(g.contracts.len(), 1);
        assert!(!g.is_unresolved(), "its fate is on record");

        let children = |of: &str| -> Vec<&str> {
            r.children(&id(of))
                .into_iter()
                .map(|n| n.agent_id.0.as_str())
                .collect()
        };
        assert_eq!(children("root"), ["g-1"]);
        assert_eq!(
            children("g-1"),
            ["c-1"],
            "the retired node's own children keep their edge"
        );
        assert_eq!(
            r.roots()
                .into_iter()
                .map(|n| n.agent_id.0.as_str())
                .collect::<Vec<_>>(),
            ["root"]
        );
        let root = r.get(&id("root")).unwrap();
        assert_eq!(root.harness(), Some(Harness::ClaudeCode));
        assert_eq!(root.recorded_harness(), Some(Harness::ClaudeCode.into()));
        assert_eq!(root.state, NodeState::Exited(ExitStatus::Ok));
        assert_eq!(r.get(&id("c-1")).unwrap().harness(), Some(Harness::Codex));
    }

    #[test]
    fn replay_reconstructs_nodes_edges_terminals_and_contracts() {
        // §9's M2 criterion, as an assertion: same nodes, same parent edges, same terminal states,
        // same contracts.
        let r = replay(&bytes(&m1_journal()));
        assert_eq!(r.records, 8);
        assert_eq!(r.truncation, None);
        assert!(r.gaps.is_empty());

        assert_eq!(
            r.nodes()
                .iter()
                .map(|n| n.agent_id.0.as_str())
                .collect::<Vec<_>>(),
            ["root", "child"],
            "first-mention order, which is the journal's own"
        );
        assert_eq!(
            r.roots()
                .iter()
                .map(|n| n.agent_id.0.as_str())
                .collect::<Vec<_>>(),
            ["root"]
        );
        assert_eq!(
            r.children(&id("root"))
                .iter()
                .map(|n| n.agent_id.0.as_str())
                .collect::<Vec<_>>(),
            ["child"]
        );

        let child = r.get(&id("child")).unwrap();
        assert_eq!(child.parent_id(), Some(&id("root")));
        assert_eq!(child.harness(), Some(Harness::Codex));
        assert_eq!(child.agent_type(), Some("codex-impl"));
        assert_eq!(child.depth(), Some(1));
        assert_eq!(child.state, NodeState::Exited(ExitStatus::Ok));
        assert_eq!(child.exit_status(), Some(ExitStatus::Ok));
        assert_eq!(child.exit.as_ref().unwrap().code, Some(0));
        assert_eq!(child.harness_version.as_deref(), Some("0.9.0"));
        assert!(child.spawn_confirmed);
        assert_eq!(
            child.contracts,
            vec![ReplayedContract {
                changed: None,
                task_id: TaskId("t-1".into()),
                requester: id("root"),
                status: Some(ExitStatus::Ok),
                review: None,
            }]
        );
        assert!(r.unresolved().is_empty(), "both nodes exited on the record");
    }

    #[test]
    fn a_live_node_with_no_exit_record_is_where_orphaned_will_come_from() {
        // §7.2. Replay must represent it faithfully and must NOT mark it — the marking is a
        // restart policy applied to this reading, not part of the reading.
        let mut j = m1_journal();
        j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("root")));
        let r = replay(&bytes(&j));
        let root = r.get(&id("root")).unwrap();
        assert_eq!(root.state, NodeState::Spawning);
        assert_eq!(
            root.reap_state,
            ReapState::Live,
            "replay never produces Orphaned"
        );
        assert!(root.is_unresolved());
        assert_eq!(
            r.unresolved()
                .iter()
                .map(|n| n.agent_id.0.as_str())
                .collect::<Vec<_>>(),
            ["root"]
        );
    }

    /// The marking's **door**, and both of its refusals: a verdict is about a node replay found
    /// whose fate the journal does not already record.
    #[test]
    fn mark_orphaned_marks_only_a_node_replay_found_with_no_recorded_fate() {
        let mut j = m1_journal();
        j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("root")));
        let mut r = replay(&bytes(&j));
        let before = r.nodes().len();

        assert!(r.mark_orphaned(&id("root")));
        assert_eq!(r.get(&id("root")).unwrap().reap_state, ReapState::Orphaned);

        // **And it fabricates no death.** §7.2's `Orphaned` covers a node *"still running with
        // marion no longer attached"* just as much as a gone one, and marion takes no liveness
        // probe before writing it — so the verdict may not leave behind the two fields that are
        // written from an observation. A consumer reading either of them is reading something
        // marion measured.
        let root = r.get(&id("root")).unwrap();
        assert!(
            !root.state.is_terminal(),
            "Orphaned is not an exit; nothing observed one"
        );
        assert_eq!(root.exit, None, "no ProcessExit was invented to justify it");

        // The first refusal: a node whose fate the journal records. The verdict is not merely
        // unnecessary there, it is false — §7.2's Orphaned means *no record of deciding*.
        assert!(
            !r.mark_orphaned(&id("child")),
            "the child exited on the record"
        );
        assert_eq!(
            r.get(&id("child")).unwrap().reap_state,
            ReapState::Live,
            "and the refusal left it as replay read it",
        );

        // The second: an id this tree does not know.
        assert!(!r.mark_orphaned(&id("no-such-node")));
        assert_eq!(
            r.nodes().len(),
            before,
            "no node was invented to hold a verdict"
        );
        assert!(r.get(&id("no-such-node")).is_none());
    }

    /// **A marking lasts exactly as long as its premise**, and the premise is every clause of
    /// [`ReplayedNode::fate_on_record`] rather than the exit alone.
    ///
    /// One case per resolver, because the marking is retracted by a *predicate* and a narrower one
    /// would leave a tree that reads, say, `ReapedIdle` and `Orphaned` at once. Each is a record a
    /// live writer can append **after** a supervisor booted over the node and marked it — which is
    /// the whole reason §7.2's verdict is derived rather than journaled.
    #[test]
    fn every_record_that_decides_a_fate_retracts_a_derived_orphan_marking() {
        let resolvers = [
            (
                "an observed exit",
                RecordKind::Exited(Exited {
                    agent_id: id("root"),
                    status: ExitStatus::Ok,
                    exit: ProcessExit {
                        code: Some(0),
                        signal: None,
                        description: "exited cleanly".into(),
                    },
                }),
            ),
            (
                "a confirmed kill",
                RecordKind::KillConfirmed(KillConfirmed {
                    agent_id: id("root"),
                    exit: ProcessExit {
                        code: None,
                        signal: Some(9),
                        description: "killed".into(),
                    },
                }),
            ),
            (
                "a reap marion decided on",
                RecordKind::ReapIntent(ReapIntent {
                    agent_id: id("root"),
                    reason: "idle memory reclaim".into(),
                }),
            ),
            (
                "an abandoned spawn",
                RecordKind::SpawnAborted(SpawnAborted {
                    agent_id: id("root"),
                    reason: "the writer unwound out of the spawn path".into(),
                }),
            ),
        ];
        for (what, kind) in resolvers {
            let mut j = m1_journal();
            j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("root")));
            let mut r = replay(&bytes(&j));
            assert!(r.mark_orphaned(&id("root")));
            assert_eq!(r.get(&id("root")).unwrap().reap_state, ReapState::Orphaned);

            let n = j.len() as u64;
            r.extend(&bytes(&[record(n, kind)]));

            let root = r.get(&id("root")).unwrap();
            assert_ne!(
                root.reap_state,
                ReapState::Orphaned,
                "{what} decides the fate the marking said marion had no record of",
            );
            assert!(
                !root.is_unresolved(),
                "{what} is on the record, so a fresh replay would not mark it either",
            );
        }
    }

    /// **A state change's reason lasts as long as the state it came with**: kept on the node while
    /// it is `Blocked(BootDialog)`, gone at the next state change without one, and gone at an exit.
    #[test]
    fn a_state_changes_reason_is_kept_until_the_next_state_change_or_exit() {
        use crate::node::BlockReason;
        let mut j = m1_journal();
        j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("root")));
        let mut r = replay(&bytes(&j));
        let change = |n: u64, state: NodeState, reason: Option<&str>| {
            record(
                n,
                RecordKind::StateChanged(StateChanged {
                    agent_id: id("root"),
                    state,
                    reason: reason.map(str::to_string),
                }),
            )
        };
        let n = j.len() as u64;
        let held = NodeState::Blocked(BlockReason::BootDialog);
        r.extend(&bytes(&[change(n, held, Some("trust /r in claude once"))]));
        assert_eq!(
            r.get(&id("root")).unwrap().state_reason.as_deref(),
            Some("trust /r in claude once")
        );
        r.extend(&bytes(&[change(n + 1, NodeState::Running, None)]));
        assert_eq!(r.get(&id("root")).unwrap().state_reason, None);
        r.extend(&bytes(&[change(n + 2, held, Some("again"))]));
        r.extend(&bytes(&[record(
            n + 3,
            RecordKind::Exited(Exited {
                agent_id: id("root"),
                status: crate::contract::ExitStatus::Failed,
                exit: crate::contract::ProcessExit {
                    code: None,
                    signal: None,
                    description: "ended".into(),
                },
            }),
        )]));
        assert_eq!(r.get(&id("root")).unwrap().state_reason, None);
    }

    /// The other half of the same rule: a record that decides **nothing** leaves the verdict
    /// standing. Without this the clause above could be "retract on any record at all", which would
    /// un-mark an orphan the moment any unrelated writer touched it.
    #[test]
    fn a_record_that_decides_no_fate_leaves_the_marking_standing() {
        let mut j = m1_journal();
        j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("root")));
        let mut r = replay(&bytes(&j));
        assert!(r.mark_orphaned(&id("root")));

        let n = j.len() as u64;
        r.extend(&bytes(&[record(
            n,
            RecordKind::StateChanged(StateChanged {
                agent_id: id("root"),
                state: NodeState::Running,
                reason: None,
            }),
        )]));

        assert_eq!(
            r.get(&id("root")).unwrap().reap_state,
            ReapState::Orphaned,
            "a state change says what the node is doing, not what marion decided about it",
        );
    }

    /// **A resume is a second `Spawned` on the same agent id**, and it is a decision — marion
    /// relaunched the node — so it retracts an `Orphaned` marking the way an exit or a reap does,
    /// and it starts a new process lifetime: the node is `Live`, its pid and start identity are
    /// the new process's, and `spawn_generation` counts the relaunch. What the record does **not**
    /// do is rewrite history: the node's earlier records are still counted, the contracts it
    /// produced in its first life are still its, and the intent — §7.5's immutable half — is the
    /// one the first writer wrote.
    #[test]
    fn a_second_spawned_after_an_orphan_marking_returns_the_node_to_live_with_the_new_pid_and_start_id()
     {
        let mut j = m1_journal();
        j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("root")));
        let mut r = replay(&bytes(&j));
        assert!(r.mark_orphaned(&id("root")));
        let before = r.get(&id("root")).unwrap().clone();
        assert_eq!(before.reap_state, ReapState::Orphaned);
        assert_eq!(before.pid, Some(11));
        assert_eq!(before.spawn_generation, 1, "one Spawned is one generation");

        let n = j.len() as u64;
        let new_start = crate::node::StartId("macos:1725500000-relaunch".into());
        r.extend(&bytes(&[record(
            n,
            RecordKind::Spawned(Spawned {
                repo_config_held: Default::default(),
                agent_id: id("root"),
                harness_version: "2.1.221".into(),
                model: Some("opus".into()),
                pid: Some(99),
                start_id: Some(new_start.clone()),
                provider: None,
                route: None,
                credential: None,
            }),
        )]));

        let root = r.get(&id("root")).unwrap();
        assert_eq!(root.reap_state, ReapState::Live, "a relaunch is a decision");
        assert_eq!(root.spawn_generation, 2);
        assert_eq!(root.pid, Some(99), "the pid is the new process's");
        assert_eq!(root.start_id, Some(new_start), "and so is the identity");
        assert_eq!(root.harness_version.as_deref(), Some("2.1.221"));
        assert_eq!(root.model.as_deref(), Some("opus"));
        assert_eq!(
            root.state,
            NodeState::Spawning,
            "a new process has produced no state record yet"
        );
        assert_eq!(root.exit, None);
        assert_eq!(
            root.records,
            before.records + 1,
            "the old records still count"
        );
        assert_eq!(root.intent, before.intent, "§7.5: the intent is immutable");
        assert_eq!(
            root.first_ts, before.first_ts,
            "the node did not appear anew"
        );
        assert_eq!(
            r.nodes().len(),
            2,
            "a relaunch is the same node, not a second one"
        );
    }

    #[test]
    fn a_reap_intent_replays_unconfirmed_and_a_confirmation_replays_reaped() {
        let mut j = m1_journal();
        let n = j.len() as u64;
        j.push(record(
            n,
            RecordKind::ReapIntent(ReapIntent {
                agent_id: id("child"),
                reason: "idle memory reclaim".into(),
            }),
        ));
        let r = replay(&bytes(&j));
        let c = r.get(&id("child")).unwrap();
        assert_eq!(c.reap_intent.as_deref(), Some("idle memory reclaim"));
        assert_eq!(
            c.reap_state,
            ReapState::Live,
            "§7.2 resolves an unconfirmed intent by checking for the process, which replay does not do"
        );

        j.push(record(
            n + 1,
            RecordKind::ReapConfirmed(ReapConfirmed {
                agent_id: id("child"),
            }),
        ));
        let r = replay(&bytes(&j));
        assert_eq!(
            r.get(&id("child")).unwrap().reap_state,
            ReapState::ReapedIdle
        );
        assert_eq!(
            r.get(&id("child")).unwrap().reap_intent,
            None,
            "a confirmation resolves the intent; §5.7 blocks only an unconfirmed one"
        );
    }

    /// **A cancel replays who asked and whether it had to kill**: a confirmation with no signal
    /// is a node that closed its turn in its grace, one with a signal was forced; a second cancel
    /// never rewrites the first's `by`, and an unconfirmed cancel leaves the node unresolved —
    /// the process may still be running.
    #[test]
    fn a_cancel_replays_who_asked_and_whether_it_was_forced() {
        use crate::journal::{CancelBy, CancelRequested};
        let cancel = |n: u64, by: CancelBy| {
            record(
                n,
                RecordKind::CancelRequested(CancelRequested {
                    agent_id: id("child"),
                    was: NodeState::Running,
                    by,
                    verb: "channel".into(),
                    grace: crate::encoding::Millis(std::time::Duration::from_secs(5)),
                }),
            )
        };
        let confirm = |n: u64, signal: Option<i32>| {
            record(
                n,
                RecordKind::KillConfirmed(KillConfirmed {
                    agent_id: id("child"),
                    exit: ProcessExit {
                        code: None,
                        signal,
                        description: "cancelled".into(),
                    },
                }),
            )
        };
        let mut j = m1_journal();
        j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("child")));
        let n = j.len() as u64;
        j.push(cancel(n, CancelBy::Operator));
        let r = replay(&bytes(&j));
        let c = r.get(&id("child")).unwrap();
        assert_eq!(
            c.cancel,
            Some(CancelView {
                by: CancelBy::Operator,
                forced: false,
                verb: "channel".into()
            })
        );
        assert!(c.is_unresolved(), "a cancel intent is not a decided fate");

        let mut graceful = j.clone();
        graceful.push(cancel(n + 1, CancelBy::Cascade { from: id("root") }));
        graceful.push(confirm(n + 2, None));
        let r = replay(&bytes(&graceful));
        let c = r.get(&id("child")).unwrap();
        assert_eq!(c.state, NodeState::Exited(ExitStatus::Cancelled));
        assert_eq!(
            c.cancel,
            Some(CancelView {
                by: CancelBy::Operator,
                forced: false,
                verb: "channel".into()
            }),
            "the first cancel decided it, and it closed in its grace"
        );

        let mut forced = j.clone();
        forced.push(confirm(n + 1, Some(9)));
        let r = replay(&bytes(&forced));
        assert!(r.get(&id("child")).unwrap().cancel.as_ref().unwrap().forced);
    }

    #[test]
    fn a_kill_pair_replays_cancelled_and_a_supervisor_exit_creates_no_node() {
        let mut j = m1_journal();
        j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("root")));
        let n = j.len() as u64;
        j.extend([
            record(
                n,
                RecordKind::KillIntent(KillIntent {
                    agent_id: id("root"),
                    was: NodeState::Spawning,
                }),
            ),
            record(
                n + 1,
                RecordKind::KillConfirmed(KillConfirmed {
                    agent_id: id("root"),
                    exit: ProcessExit {
                        code: None,
                        signal: Some(9),
                        description: "marion sent SIGKILL".into(),
                    },
                }),
            ),
            record(n + 2, RecordKind::SupervisorExited(SupervisorExited {})),
        ]);
        let r = replay(&bytes(&j));
        assert_eq!(r.records, j.len());
        assert_eq!(
            r.nodes().len(),
            2,
            "supervisor exit is not a synthetic node"
        );
        let root = r.get(&id("root")).unwrap();
        assert_eq!(root.state, NodeState::Exited(ExitStatus::Cancelled));
        assert_eq!(root.exit.as_ref().unwrap().signal, Some(9));
        assert!(!root.is_unresolved());
    }

    #[test]
    fn an_aborted_spawn_is_not_an_unresolved_node() {
        // §6.1 step 8 / §7.2: marion knows what it intended for this process, so it must never
        // look like a node marion lost.
        let j = vec![
            record(
                0,
                RecordKind::SpawnIntent(SpawnIntent {
                    budget: None,
                    review_of: None,
                    agent_id: id("a"),
                    parent_id: None,
                    agent_type: "claude".into(),
                    harness: Harness::ClaudeCode,
                    depth: 0,
                    task_id: None,
                    timeout_secs: None,
                    verification: vec![],
                    race: None,
                    workflow: None,
                    trust: Default::default(),
                    run: None,
                    base: None,
                    report_schema: None,
                }),
            ),
            record(
                1,
                RecordKind::SpawnAborted(crate::journal::SpawnAborted {
                    agent_id: id("a"),
                    reason: "the bridge never handshook within 30 s".into(),
                }),
            ),
        ];
        let r = replay(&bytes(&j));
        assert!(!r.get(&id("a")).unwrap().is_unresolved());

        // **The abort is the node's terminal state**, with its reason, not `Spawning` forever: the
        // same bytes an older supervisor wrote replay to it, for nothing new is journaled.
        let a = r.get(&id("a")).unwrap();
        assert_eq!(a.state, NodeState::LaunchFailed);
        assert_eq!(
            a.state_reason.as_deref(),
            Some("the bridge never handshook within 30 s")
        );
        assert!(a.fate_decided() && a.state.is_terminal());
        assert!(a.state_ts.is_some(), "the abort is what moved it");

        // An abort written over a process the journal saw spawn moves nothing: that process's own
        // records say what became of it (`restart.rs`'s `AbortedOverALiveSpawn`).
        let mut over = j.clone();
        over.insert(
            1,
            record(
                1,
                RecordKind::Spawned(Spawned {
                    repo_config_held: Default::default(),
                    agent_id: id("a"),
                    harness_version: "2.1.220".into(),
                    model: None,
                    pid: Some(11),
                    start_id: None,
                    provider: None,
                    route: None,
                    credential: None,
                }),
            ),
        );
        for (seq, r) in over.iter_mut().enumerate() {
            r.seq = seq as u64;
        }
        let r = replay(&bytes(&over));
        assert_eq!(r.get(&id("a")).unwrap().state, NodeState::Spawning);
    }

    /// **`fate_decided` is the observed half of `fate_on_record`, and it survives the `Orphaned`
    /// marking.** An exit or a confirmed reap decides a fate; a bare reap intent, an abort, or a
    /// live node does not — and marking a live node `Orphaned` is marion recording that it did
    /// *not* decide, so the answer must not move when the marking lands.
    #[test]
    fn fate_decided_reads_observed_fates_and_is_stable_across_the_orphaned_marking() {
        let mut j = m1_journal();
        let r = replay(&bytes(&j));
        assert!(
            r.get(&id("root")).unwrap().fate_decided(),
            "an observed exit"
        );
        assert!(r.get(&id("child")).unwrap().fate_decided());

        j.retain(|r| !matches!(&r.kind, RecordKind::Exited(e) if e.agent_id == id("root")));
        let mut r = replay(&bytes(&j));
        assert!(
            !r.get(&id("root")).unwrap().fate_decided(),
            "live, nothing since"
        );
        assert!(r.mark_orphaned(&id("root")));
        assert!(
            !r.get(&id("root")).unwrap().fate_decided(),
            "`Orphaned` is precisely marion saying it did not decide"
        );

        let seq = j.len() as u64;
        j.push(record(
            seq,
            RecordKind::ReapIntent(ReapIntent {
                agent_id: id("root"),
                reason: "idle memory reclaim".into(),
            }),
        ));
        let r = replay(&bytes(&j));
        let root = r.get(&id("root")).unwrap();
        assert!(root.fate_on_record(), "an intent is on the record...");
        assert!(!root.fate_decided(), "...but is not yet a decided fate");

        j.push(record(
            seq + 1,
            RecordKind::ReapConfirmed(ReapConfirmed {
                agent_id: id("root"),
            }),
        ));
        let r = replay(&bytes(&j));
        assert!(
            r.get(&id("root")).unwrap().fate_decided(),
            "a confirmed reap is a decided fate"
        );
    }

    /// **When a node appeared and when it last moved are two different records**, and a reader that
    /// wanted an event time for either would otherwise have to stamp its own clock — reporting when
    /// it *noticed* on a field that says when it *happened*.
    ///
    /// The sharpest half is the last assertion. A `StateChanged` naming an exit on a node that has
    /// already exited is accepted (it is what the journal says) and moves nothing, so it must not
    /// move the clock either: a supervisor that pushed a `node/state` for it would be announcing a
    /// transition that did not occur.
    #[test]
    fn a_node_carries_when_it_appeared_and_when_its_state_last_moved() {
        let at = |ms: u64, seq: u64, kind: RecordKind| {
            let mut r = record(seq, kind);
            r.ts = SystemTime::from_unix_millis(ms);
            r
        };
        let j = vec![
            at(
                1_000,
                0,
                RecordKind::SpawnIntent(SpawnIntent {
                    budget: None,
                    review_of: None,
                    agent_id: id("a"),
                    parent_id: None,
                    agent_type: "codex-impl".into(),
                    harness: Harness::Codex,
                    depth: 0,
                    task_id: None,
                    timeout_secs: None,
                    verification: vec![],
                    race: None,
                    workflow: None,
                    trust: Default::default(),
                    run: None,
                    base: None,
                    report_schema: None,
                }),
            ),
            at(
                2_000,
                1,
                RecordKind::Spawned(Spawned {
                    repo_config_held: Default::default(),
                    agent_id: id("a"),
                    harness_version: "0.9.0".into(),
                    model: None,
                    pid: Some(1),
                    start_id: None,
                    provider: None,
                    route: None,
                    credential: None,
                }),
            ),
            at(
                3_000,
                2,
                RecordKind::StateChanged(StateChanged {
                    agent_id: id("a"),
                    state: NodeState::Running,
                    reason: None,
                }),
            ),
        ];
        let r = replay(&bytes(&j));
        let n = r.get(&id("a")).unwrap();
        assert_eq!(n.first_ts, Some(SystemTime::from_unix_millis(1_000)));
        assert_eq!(
            n.state_ts,
            Some(SystemTime::from_unix_millis(3_000)),
            "`Spawned` at 2 000 confirmed a spawn; it did not move the state"
        );

        // A node the journal has only mentioned is `Spawning`, which is where every node starts —
        // so nothing moved it there and there is no transition to time.
        let mentioned = replay(&bytes(&[at(
            9_000,
            0,
            RecordKind::PermissionDenied(PermissionDenied {
                agent_id: id("b"),
                tool: "Write".into(),
                reason: "no route to a human (§9)".into(),
            }),
        )]));
        let b = mentioned.get(&id("b")).unwrap();
        assert_eq!(b.first_ts, Some(SystemTime::from_unix_millis(9_000)));
        assert_eq!(b.state_ts, None, "nothing moved it, so nothing timed it");

        // And a record that changes nothing does not move the clock.
        let mut with_echo = j.clone();
        with_echo.push(at(
            4_000,
            3,
            RecordKind::Exited(Exited {
                agent_id: id("a"),
                status: ExitStatus::Ok,
                exit: ProcessExit {
                    code: Some(0),
                    signal: None,
                    description: "clean exit".into(),
                },
            }),
        ));
        with_echo.push(at(
            5_000,
            4,
            RecordKind::StateChanged(StateChanged {
                agent_id: id("a"),
                state: NodeState::Exited(ExitStatus::Ok),
                reason: None,
            }),
        ));
        let r = replay(&bytes(&with_echo));
        assert_eq!(
            r.get(&id("a")).unwrap().state_ts,
            Some(SystemTime::from_unix_millis(4_000)),
            "the exit happened at 4 000; the record at 5 000 restated it and moved nothing"
        );
    }

    #[test]
    fn a_node_whose_intent_is_missing_has_no_fabricated_identity() {
        let j = vec![record(
            0,
            RecordKind::Spawned(Spawned {
                repo_config_held: Default::default(),
                agent_id: id("orphan-record"),
                harness_version: "1".into(),
                model: None,
                pid: None,
                start_id: None,
                provider: None,
                route: None,
                credential: None,
            }),
        )];
        let r = replay(&bytes(&j));
        let n = r.get(&id("orphan-record")).unwrap();
        assert_eq!(n.harness(), None);
        assert_eq!(n.depth(), None);
        assert_eq!(n.parent_id(), None);
        assert!(n.spawn_confirmed);
    }

    #[test]
    fn a_contract_record_updates_rather_than_duplicates() {
        let tally = crate::review::ReviewTally {
            findings: 2,
            blocking: 1,
            decision: crate::review::Decision::Block,
        };
        let mut j = m1_journal();
        let n = j.len() as u64;
        j.push(record(
            n,
            RecordKind::ContractPersisted(ContractPersisted {
                changed: Some(14),
                review: Some(tally),
                agent_id: id("child"),
                task_id: TaskId("t-1".into()),
                requester: id("root"),
                status: Some(ExitStatus::Failed),
            }),
        ));
        let r = replay(&bytes(&j));
        let c = r.get(&id("child")).unwrap();
        assert_eq!(c.contracts.len(), 1);
        assert_eq!(c.contracts[0].status, Some(ExitStatus::Failed));
        assert_eq!(
            c.contracts[0].review,
            Some(tally),
            "a reviewer's tally is folded"
        );
        assert_eq!(
            c.contracts[0].changed,
            Some(14),
            "the changed-file count is folded"
        );
        let old: ContractPersisted =
            serde_json::from_str(r#"{"agent_id":"c","task_id":"t","requester":"r","status":"Ok"}"#)
                .unwrap();
        assert_eq!(
            old.changed, None,
            "a record from before the count decodes as unknown"
        );
    }

    #[test]
    fn an_ordinal_gap_is_reported_rather_than_hidden() {
        // §4.2's `Ordinal` form, applied to marion's own per-writer sequence.
        let j = vec![
            record(
                0,
                RecordKind::ReapConfirmed(ReapConfirmed { agent_id: id("a") }),
            ),
            record(
                2,
                RecordKind::ReapConfirmed(ReapConfirmed { agent_id: id("a") }),
            ),
        ];
        let r = replay(&bytes(&j));
        assert_eq!(
            r.gaps,
            vec![SeqGap {
                writer: WriterId("w".into()),
                expected: 1,
                found: 2
            }]
        );
        assert_eq!(r.records, 2, "a gap is reported, not a reason to stop");
    }

    #[test]
    fn two_writers_interleave_without_being_read_as_a_gap() {
        let a = JournalRecord {
            writer: WriterId("a".into()),
            ..record(
                0,
                RecordKind::ReapConfirmed(ReapConfirmed { agent_id: id("x") }),
            )
        };
        let b = JournalRecord {
            writer: WriterId("b".into()),
            ..record(
                0,
                RecordKind::ReapConfirmed(ReapConfirmed { agent_id: id("y") }),
            )
        };
        let a1 = JournalRecord {
            seq: 1,
            ..a.clone()
        };
        let r = replay(&bytes(&[a, b, a1]));
        assert!(r.gaps.is_empty(), "sequences are per-writer, not global");
        assert_eq!(r.records, 3);
    }

    #[test]
    fn an_empty_journal_replays_to_an_empty_tree() {
        let r = replay(b"");
        assert_eq!(r.records, 0);
        assert!(r.nodes().is_empty());
        assert_eq!(r.truncation, None);
    }

    /// A root's journal, with whatever change record it was given. `None` is the third case: a
    /// journal from a build that had no such record, or a run whose record was lost.
    fn root_journal(change: Option<RootObservation>) -> Vec<u8> {
        let mut j = vec![record(
            0,
            RecordKind::SpawnIntent(SpawnIntent {
                budget: None,
                review_of: None,
                agent_id: id("root"),
                parent_id: None,
                agent_type: "claude".into(),
                harness: Harness::ClaudeCode,
                depth: 0,
                task_id: None,
                timeout_secs: None,
                verification: vec![],
                race: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            }),
        )];
        if let Some(observation) = change {
            j.push(record(
                1,
                RecordKind::RootChanged(RootChanged {
                    agent_id: id("root"),
                    base_commit: Some(crate::contract::Oid("a".repeat(40))),
                    head_at_exit: Some(crate::contract::Oid("a".repeat(40))),
                    observation,
                }),
            ));
        }
        bytes(&j)
    }

    /// **NC-4 — the three readings, through replay.**
    ///
    /// *The journal is silent* / *marion did not look, here is why* / *marion looked and nothing
    /// changed*. That triple is what the whole record exists to produce, and the assertion is
    /// stated on [`ReplayedNode::did_marion_look`] rather than only on the `Option`, because a
    /// reader keying on `Some` gets two of the three right and the important one wrong.
    #[test]
    fn replay_tells_a_silent_journal_from_a_refusal_to_look_from_a_clean_reading() {
        let clean = RootObservation::Observed {
            pre_tree: crate::contract::Oid("b".repeat(40)),
            post_tree: crate::contract::Oid("b".repeat(40)),
            changed_count: 0,
            dirty_at_launch: 0,
            diff_bytes: 0,
            scope_violation_count: 0,
            ignored_not_measured: Some(0),
        };
        let cases = [
            ("the journal says nothing", None, false),
            (
                "marion did not look",
                Some(RootObservation::NotAttempted {
                    reason: crate::root_change::Reason::new("not a git worktree"),
                }),
                false,
            ),
            (
                "marion looked and could not see",
                Some(RootObservation::Failed {
                    reason: crate::root_change::Reason::new("git: command not found"),
                }),
                false,
            ),
            ("marion looked and nothing changed", Some(clean), true),
        ];
        let mut seen = Vec::new();
        for (label, observation, looked) in cases {
            let present = observation.is_some();
            let r = replay(&root_journal(observation));
            let n = r.get(&id("root")).unwrap();
            assert_eq!(n.root_change.is_some(), present, "{label}");
            assert_eq!(
                n.did_marion_look(),
                looked,
                "{label}: pre-`8a69f22` a root that wrote and a root that did not produced the \
                 same empty `changed_paths` and no record at all; collapsing these readings \
                 re-creates exactly that byte pattern (§11 item 24)"
            );
            seen.push(n.root_change.clone());
        }
        // …and the three are not merely differently *labelled*: no two of the four readings are
        // the same value, so nothing downstream can conflate them by accident.
        for i in 0..seen.len() {
            for k in i + 1..seen.len() {
                assert_ne!(
                    seen[i], seen[k],
                    "readings {i} and {k} are indistinguishable"
                );
            }
        }
    }

    /// The fold is last-record-wins, like `ContractPersisted`'s update — and one `Option`, so a
    /// second record cannot accumulate a list nobody reads.
    #[test]
    fn a_second_change_record_replaces_the_first() {
        let mut j = vec![record(
            0,
            RecordKind::RootChanged(RootChanged {
                agent_id: id("root"),
                base_commit: None,
                head_at_exit: None,
                observation: RootObservation::NotAttempted {
                    reason: crate::root_change::Reason::new("first"),
                },
            }),
        )];
        j.push(record(
            1,
            RecordKind::RootChanged(RootChanged {
                agent_id: id("root"),
                base_commit: None,
                head_at_exit: None,
                observation: RootObservation::Failed {
                    reason: crate::root_change::Reason::new("second"),
                },
            }),
        ));
        let r = replay(&bytes(&j));
        assert!(matches!(
            r.get(&id("root"))
                .unwrap()
                .root_change
                .as_ref()
                .unwrap()
                .observation,
            RootObservation::Failed { .. }
        ));
    }

    /// **NC-8 — replay stays total across a change record it cannot read.**
    ///
    /// Three journals: one whose `RootChanged` line is cut mid-record, one whose `observation` tag
    /// is a name no build ever wrote, and one that is valid. No panic and no `Result` — §7.4 fixes
    /// the policy already, and the reading is reported as [`Truncation`] exactly as
    /// `registry.rs`'s two variants specify.
    #[test]
    fn a_torn_or_garbled_change_record_ends_the_prefix_without_a_panic() {
        let valid = root_journal(Some(RootObservation::NotAttempted {
            reason: crate::root_change::Reason::new("not a git worktree"),
        }));
        assert_eq!(replay(&valid).truncation, None);
        assert!(
            replay(&valid)
                .get(&id("root"))
                .unwrap()
                .root_change
                .is_some()
        );

        // A crash mid-append: the last line has no terminator. §7.4 discards it, and the node
        // keeps the identity the intact prefix gave it.
        let torn = &valid[..valid.len() - 20];
        let r = replay(torn);
        assert!(
            matches!(r.truncation, Some(Truncation::UnterminatedTail { .. })),
            "{:?}",
            r.truncation
        );
        assert!(
            !r.get(&id("root")).unwrap().did_marion_look(),
            "a record that was never finished must not be read as a reading"
        );

        // A complete line naming a variant that does not exist. On an append-only file that is
        // corruption rather than a torn write, so the prefix ends here rather than skipping it.
        let garbled = String::from_utf8_lossy(&valid)
            .replace("NotAttempted", "SomethingNobodyWrote")
            .into_bytes();
        let r = replay(&garbled);
        assert!(
            matches!(r.truncation, Some(Truncation::Unparsable { line: 1, .. })),
            "{:?}",
            r.truncation
        );
        assert_eq!(r.records, 1, "the intact prefix is the intent alone");
        assert!(!r.get(&id("root")).unwrap().did_marion_look());
    }

    /// **A reading built in chunks is the same reading, and it detects a gap at a chunk seam.**
    ///
    /// This is the property a *tailing* reader needs and a one-shot one never exercises. Before
    /// [`Replay::extend`], the per-writer expectation map was a local inside [`replay`], so a
    /// caller polling a growing file called `replay` once per chunk and reset the map every time —
    /// the first record of every chunk became its own baseline and a gap **at a chunk boundary was
    /// undetectable**. `watch.rs` polls exactly that way. A gap that only shows up when the whole
    /// file happens to arrive in one read is not a gap check.
    #[test]
    fn a_reading_folded_in_chunks_equals_the_whole_and_still_sees_a_gap_at_the_seam() {
        let j = m1_journal();
        let whole = bytes(&j);

        // Same bytes, one record at a time.
        let mut chunked = Replay::default();
        let mut at = 0usize;
        for r in &j {
            let line = encode(r).unwrap();
            let n = chunked.extend(&whole[at..at + line.len()]);
            assert_eq!(n, line.len(), "a whole record is wholly consumed");
            at += line.len();
        }
        assert_eq!(chunked, replay(&whole), "one fold, however it is fed");

        // …and the gap check survives the seam it used to be blind to.
        let mut r = Replay::default();
        r.extend(&bytes(&[record(
            0,
            RecordKind::ReapConfirmed(ReapConfirmed { agent_id: id("a") }),
        )]));
        assert!(r.gaps.is_empty());
        r.extend(&bytes(&[record(
            2,
            RecordKind::ReapConfirmed(ReapConfirmed { agent_id: id("a") }),
        )]));
        assert_eq!(
            r.gaps,
            vec![SeqGap {
                writer: WriterId("w".into()),
                expected: 1,
                found: 2
            }],
            "the writer's ordinal is remembered across polls, or a tailing reader cannot see loss"
        );
    }

    /// **Extend consumes the intact prefix and no more**, which is what makes a caller's cursor
    /// safe: the torn bytes are re-offered on the next call and read once, when they are finished.
    #[test]
    fn extend_consumes_only_the_intact_prefix_so_a_torn_tail_is_read_once_when_it_completes() {
        let whole = bytes(&m1_journal());
        let cut = whole.len() - 20;
        let mut r = Replay::default();
        let n = r.extend(&whole[..cut]);
        assert!(
            matches!(r.truncation, Some(Truncation::UnterminatedTail { .. })),
            "{:?}",
            r.truncation
        );
        assert!(n < cut, "the torn tail is not consumed");
        assert_eq!(r.records, 7, "seven whole records, the eighth unfinished");

        // The caller re-offers from its cursor; the eighth record arrives exactly once.
        let n2 = r.extend(&whole[n..]);
        assert_eq!(n + n2, whole.len());
        assert_eq!(r.truncation, None, "a resolved tear is no longer reported");
        assert_eq!(r, replay(&whole), "and the reading is the whole reading");
    }

    /// The last ordering evidence any record carried, which is §7.3.3's seam value. `None` on
    /// every journal marion writes today (§4.2: marion is the source and has no upstream ordinal),
    /// so this is stated as *what it would be* rather than assumed — and a record with none must
    /// never erase one that had it.
    #[test]
    fn the_last_source_ordering_evidence_is_remembered_and_never_erased_by_a_record_without_one() {
        let r = replay(&bytes(&m1_journal()));
        assert_eq!(r.last_src_seq, None, "no marion writer emits one");

        let evidence = SrcSeq::Predecessor(crate::ir::EventId("u-9".into()));
        let mut with = record(
            0,
            RecordKind::ReapConfirmed(ReapConfirmed { agent_id: id("a") }),
        );
        with.src_seq = Some(evidence.clone());
        let without = record(
            1,
            RecordKind::ReapConfirmed(ReapConfirmed { agent_id: id("a") }),
        );
        let r = replay(&bytes(&[with, without]));
        assert_eq!(
            r.last_src_seq,
            Some(evidence),
            "§4.2: a record with no evidence reports no ordering — it does not retract one"
        );
    }

    #[test]
    fn a_blank_line_is_not_corruption() {
        // The writer emits one to close a torn line; it must not stop replay.
        let mut b = bytes(&m1_journal());
        b.extend_from_slice(b"\n");
        b.extend_from_slice(
            &encode(&record(
                9,
                RecordKind::ReapConfirmed(ReapConfirmed {
                    agent_id: id("child"),
                }),
            ))
            .unwrap(),
        );
        let r = replay(&b);
        assert_eq!(r.truncation, None);
        assert_eq!(
            r.get(&id("child")).unwrap().reap_state,
            ReapState::ReapedIdle
        );
    }

    /// The `SpawnIntent` a session observation lands on: the journal side's own fixture.
    fn intent() -> RecordKind {
        RecordKind::SpawnIntent(SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: id("a-1"),
            parent_id: Some(id("root")),
            agent_type: "codex-impl".into(),
            harness: Harness::Codex,
            depth: 1,
            task_id: Some(TaskId("t-1".into())),
            timeout_secs: None,
            verification: vec![],
            race: None,
            workflow: None,
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        })
    }

    /// **Each run is priced at the model its record names, and a node's cost is their sum** — so a
    /// resumed node's earlier runs count what they cost, and a record that names no model is
    /// priced at the fallback rate and marks the sum as an estimate.
    #[test]
    fn a_nodes_cost_on_replay_prices_each_run_at_its_own_model() {
        use crate::price::{Basis, Usd};
        let run = |model: Option<&str>, output| {
            RecordKind::UsageRecorded(crate::journal::UsageRecorded {
                extent: Default::default(),
                model: model.map(str::to_string),
                agent_id: id("a-1"),
                usage: crate::contract::TokenUsage {
                    output,
                    ..Default::default()
                },
                turns: vec![],
            })
        };
        let with_model = run(Some("claude-haiku-4-5"), 1_000_000);
        assert!(
            serde_json::to_string(&with_model)
                .unwrap()
                .contains(r#""model":"claude-haiku-4-5""#)
        );
        let mut bytes = Vec::new();
        for (seq, kind) in [
            intent(),
            with_model,
            run(Some("claude-sonnet-4-6"), 1_000_000),
        ]
        .into_iter()
        .enumerate()
        {
            bytes.extend(encode(&record(seq as u64, kind)).unwrap());
        }
        let node = replay(&bytes).get(&id("a-1")).unwrap().clone();
        assert_eq!(node.cost.usd, Usd::from_micros(5_000_000 + 15_000_000));
        assert_eq!(node.cost.basis, Some(Basis::Listed));

        bytes.extend(encode(&record(3, run(None, 1))).unwrap());
        let node = replay(&bytes).get(&id("a-1")).unwrap().clone();
        assert_eq!(node.cost.basis, Some(Basis::Fallback));
    }

    /// **A run's usage is one record, and a node's runs add on replay.** The record pins its wire
    /// shape, rides the timer, and names its node; replayed, a node with two runs (a resume) carries
    /// their sum, a node that never recorded one carries `None` rather than zero, and a journal
    /// holding no such record at all — every journal before the record existed — replays exactly
    /// as it did.
    #[test]
    fn usage_records_round_trip_and_a_nodes_runs_add_on_replay() {
        let spent = |input, output| {
            RecordKind::UsageRecorded(crate::journal::UsageRecorded {
                extent: Default::default(),
                model: None,
                agent_id: id("a-1"),
                usage: crate::contract::TokenUsage {
                    input,
                    output,
                    ..Default::default()
                },
                turns: vec![input + output],
            })
        };
        let first = spent(100, 20);
        assert_eq!(first.agent_id(), Some(&id("a-1")));
        assert!(
            !first.is_barrier(),
            "losing one costs a figure, not a process"
        );
        assert_eq!(
            serde_json::to_string(&first).unwrap(),
            r#"{"UsageRecorded":{"agent_id":"a-1","usage":{"input":100,"output":20,"cache_read":0,"cache_write":0},"turns":[120]}}"#,
        );
        let r = record(1, first.clone());
        let line = encode(&r).unwrap();
        assert_eq!(decode(&line[..line.len() - 1]).as_ref(), Some(&r));

        let mut bytes = Vec::new();
        for (seq, kind) in [intent(), first, spent(5, 1)].into_iter().enumerate() {
            bytes.extend(encode(&record(seq as u64, kind)).unwrap());
        }
        let node = replay(&bytes).get(&id("a-1")).unwrap().clone();
        assert_eq!(node.usage.map(|u| (u.input, u.output)), Some((105, 21)));
        assert_eq!(
            node.turns,
            vec![120, 6],
            "the runs' turns follow one another"
        );
        assert_eq!(node.records, 3);

        // The window across runs is as bounded as each record's.
        let mut bytes = encode(&record(0, intent())).unwrap();
        for seq in 1..=crate::journal::MAX_RECORDED_TURNS as u64 + 2 {
            bytes.extend(encode(&record(seq, spent(seq, 0))).unwrap());
        }
        let long = replay(&bytes).get(&id("a-1")).unwrap().turns.clone();
        assert_eq!(long.len(), crate::journal::MAX_RECORDED_TURNS);
        assert_eq!(long[0], 3, "the oldest turns go first");

        let silent = replay(&encode(&record(0, intent())).unwrap());
        assert_eq!(silent.get(&id("a-1")).unwrap().usage, None);
    }

    /// **A run's figures so far replace one another, its whole replaces them, and each run counts
    /// once**: a journal ending on a figure so far (a supervisor killed mid-run) keeps the latest
    /// one beside the ended runs; the run's whole, when it comes, is counted instead of it, never
    /// beside it; and a lost run settled at its last figure (what a resume writes) adds to the next
    /// run's. The wire spells the so-far extent and leaves the whole's out, as earlier builds wrote.
    #[test]
    fn a_runs_figures_so_far_are_kept_until_its_whole_replaces_them() {
        use crate::journal::UsageExtent::{SoFar, Whole};
        let spent = |extent, input| {
            RecordKind::UsageRecorded(crate::journal::UsageRecorded {
                extent,
                model: None,
                agent_id: id("a-1"),
                usage: crate::contract::TokenUsage {
                    input,
                    ..Default::default()
                },
                turns: vec![input],
            })
        };
        assert!(
            serde_json::to_string(&spent(SoFar, 1))
                .unwrap()
                .contains(r#""extent":"so_far""#)
        );
        assert!(
            !serde_json::to_string(&spent(Whole, 1))
                .unwrap()
                .contains("extent")
        );
        let fold = |kinds: Vec<RecordKind>| {
            let mut bytes = Vec::new();
            for (seq, kind) in std::iter::once(intent()).chain(kinds).enumerate() {
                bytes.extend(encode(&record(seq as u64, kind)).unwrap());
            }
            replay(&bytes).get(&id("a-1")).unwrap().clone()
        };
        let input = |n: &ReplayedNode| n.on_record().usage.map(|u| u.input);

        // An ended run, then a run killed after two figures so far: the latest is kept, once.
        let lost = fold(vec![spent(Whole, 100), spent(SoFar, 5), spent(SoFar, 9)]);
        assert_eq!(lost.usage.map(|u| u.input), Some(100), "only ended runs");
        assert_eq!(input(&lost), Some(109));
        assert_eq!(lost.on_record().turns, vec![100, 9]);
        let cost = |n: &ReplayedNode| n.on_record().cost.usd;
        assert_eq!(
            cost(&lost),
            fold(vec![spent(Whole, 100), spent(Whole, 9)]).cost.usd
        );

        // The run ends after all: its whole replaces the figures so far.
        let ended = fold(vec![spent(Whole, 100), spent(SoFar, 9), spent(Whole, 12)]);
        assert_eq!((ended.so_far.clone(), input(&ended)), (None, Some(112)));

        // A resume settles the lost run at its figure so far, then the new run goes its own way.
        let resumed = fold(vec![
            spent(SoFar, 9),
            spent(Whole, 9),
            spent(SoFar, 4),
            spent(Whole, 7),
        ]);
        assert_eq!(input(&resumed), Some(16));
    }

    /// **A lifetime lost with its supervisor is counted, and an ended one is not**: a resume after
    /// a `kill -9` (no exit between the two `Spawned`) makes the node's recorded spend a floor;
    /// a resume of a node that exited does not.
    #[test]
    fn a_lifetime_lost_before_its_resume_is_counted() {
        let spawned = |pid| {
            RecordKind::Spawned(Spawned {
                agent_id: id("a-1"),
                harness_version: "1".into(),
                model: None,
                pid: Some(pid),
                start_id: None,
                provider: None,
                route: None,
                credential: None,
                repo_config_held: Default::default(),
            })
        };
        let exited = || {
            RecordKind::Exited(crate::journal::Exited {
                agent_id: id("a-1"),
                status: crate::contract::ExitStatus::Ok,
                exit: crate::contract::ProcessExit {
                    code: Some(0),
                    signal: None,
                    description: "exited".into(),
                },
            })
        };
        let fold = |kinds: Vec<RecordKind>| {
            let mut bytes = Vec::new();
            for (seq, kind) in std::iter::once(intent()).chain(kinds).enumerate() {
                bytes.extend(encode(&record(seq as u64, kind)).unwrap());
            }
            replay(&bytes).get(&id("a-1")).unwrap().clone()
        };
        assert_eq!(fold(vec![spawned(1)]).lost_runs, 0, "running, not lost");
        assert_eq!(fold(vec![spawned(1), spawned(2), exited()]).lost_runs, 1);
        assert_eq!(fold(vec![spawned(1), exited(), spawned(2)]).lost_runs, 0);
        assert_eq!(
            fold(vec![spawned(1), spawned(2), spawned(3)]).lost_runs,
            2,
            "each lost lifetime counts"
        );
    }

    /// **The harness's own name for the conversation**, journaled as its own record. It cannot
    /// ride on `Spawned` — that record is written the instant the process exists, and the session
    /// id arrives in the harness's first frame, later — so it is a separate, additive variant with
    /// the same round-trip and the same rule about older journals. Replay puts it on the node as
    /// `harness_session`, which is what a resume will hand back to the harness.
    #[test]
    fn session_observed_round_trips_and_replays_onto_the_node() {
        let observed = RecordKind::SessionObserved(SessionObserved {
            agent_id: AgentId("a-1".into()),
            harness: Harness::ClaudeCode,
            session_id: "0a2f7d1e-session".into(),
            pane: false,
            workspace: None,
            profile: None,
        });
        assert_eq!(observed.agent_id(), Some(&AgentId("a-1".into())));
        assert!(
            !observed.is_barrier(),
            "losing one costs a resume, not an untracked process; §4.3 puts it on the timer"
        );

        let r = record(3, observed.clone());
        let line = encode(&r).unwrap();
        assert_eq!(
            serde_json::to_string(&r.kind).unwrap(),
            r#"{"SessionObserved":{"agent_id":"a-1","harness":"claude-code","session_id":"0a2f7d1e-session"}}"#,
            "the wire shape is pinned like every other record's"
        );
        assert_eq!(decode(&line[..line.len() - 1]).as_ref(), Some(&r));

        // Onto the node: after `SpawnIntent` + `Spawned`, the observation names the session.
        let spawned = RecordKind::Spawned(Spawned {
            repo_config_held: Default::default(),
            agent_id: AgentId("a-1".into()),
            harness_version: "2.1.220".into(),
            model: None,
            pid: Some(4242),
            start_id: None,
            provider: None,
            route: None,
            credential: None,
        });
        let mut bytes = Vec::new();
        for (seq, kind) in [intent(), spawned, observed].into_iter().enumerate() {
            bytes.extend(encode(&record(seq as u64, kind)).unwrap());
        }
        let tree = replay(&bytes);
        assert!(tree.gaps.is_empty() && tree.truncation.is_none());
        let node = tree.get(&AgentId("a-1".into())).unwrap();
        assert_eq!(node.harness_session.as_deref(), Some("0a2f7d1e-session"));
        assert_eq!(
            node.records, 3,
            "the observation is one more record about the node"
        );
        assert_eq!(
            node.state,
            NodeState::Spawning,
            "naming the session moves no state"
        );
        // And a node nobody named a session for says so, rather than inventing one.
        let mut bytes = Vec::new();
        for (seq, kind) in [intent()].into_iter().enumerate() {
            bytes.extend(encode(&record(seq as u64, kind)).unwrap());
        }
        let tree = replay(&bytes);
        assert_eq!(
            tree.get(&AgentId("a-1".into())).unwrap().harness_session,
            None
        );

        // **Pane is additive and byte-exact when false**, and folds onto the node when true.
        let headless = RecordKind::SessionObserved(SessionObserved {
            agent_id: AgentId("a-1".into()),
            harness: Harness::ClaudeCode,
            session_id: "s".into(),
            pane: false,
            workspace: None,
            profile: None,
        });
        assert_eq!(
            serde_json::to_string(&headless).unwrap(),
            r#"{"SessionObserved":{"agent_id":"a-1","harness":"claude-code","session_id":"s"}}"#,
            "a headless record omits pane, byte-identical to older builds"
        );
        let paned = RecordKind::SessionObserved(SessionObserved {
            agent_id: AgentId("a-1".into()),
            harness: Harness::ClaudeCode,
            session_id: "s".into(),
            pane: true,
            workspace: None,
            profile: None,
        });
        assert_eq!(
            serde_json::to_string(&paned).unwrap(),
            r#"{"SessionObserved":{"agent_id":"a-1","harness":"claude-code","session_id":"s","pane":true}}"#
        );
        let mut bytes = Vec::new();
        for (seq, kind) in [intent(), paned].into_iter().enumerate() {
            bytes.extend(encode(&record(seq as u64, kind)).unwrap());
        }
        let node = replay(&bytes).get(&AgentId("a-1".into())).cloned().unwrap();
        assert!(node.harness_pane, "the pane shape folds onto the node");
    }

    /// **Where the node ran, and under which of §6.6's two workspaces** — the second half of what a
    /// relaunch needs and the half a *child* could not do without. A root's cwd is derivable from
    /// the project this supervisor serves; a child's is a linked worktree under
    /// `.marion/worktrees/…` or a shared cwd, and nothing outside this record says which or where.
    /// It rides [`SessionObserved`] for the reason `pane` does: it is the record a resume reads,
    /// and one launch's shape belongs on one record rather than split across two.
    ///
    /// Additive on the same terms — absent replays as `None`, and a record without one is
    /// byte-identical to what earlier builds wrote.
    #[test]
    fn session_observed_carries_the_launch_workspace_and_replays_it_onto_the_node() {
        let wt = crate::contract::Workspace::Worktree {
            path: PathBuf::from("/p/.marion/worktrees/a-1"),
            branch: "marion/t-1".into(),
        };
        let observed = RecordKind::SessionObserved(SessionObserved {
            agent_id: id("a-1"),
            harness: Harness::Codex,
            session_id: "thr_01".into(),
            pane: false,
            workspace: Some(wt.clone()),
            profile: None,
        });
        assert_eq!(
            serde_json::to_string(&observed).unwrap(),
            r#"{"SessionObserved":{"agent_id":"a-1","harness":"codex","session_id":"thr_01","workspace":{"Worktree":{"path":"/p/.marion/worktrees/a-1","branch":"marion/t-1"}}}}"#,
            "the wire shape is pinned like every other record's"
        );
        let r = record(1, observed.clone());
        let line = encode(&r).unwrap();
        assert_eq!(decode(&line[..line.len() - 1]).as_ref(), Some(&r));

        let mut bytes = Vec::new();
        for (seq, kind) in [intent(), observed].into_iter().enumerate() {
            bytes.extend(encode(&record(seq as u64, kind)).unwrap());
        }
        let node = replay(&bytes).get(&id("a-1")).cloned().unwrap();
        assert_eq!(
            node.launch_workspace,
            Some(wt),
            "the cwd and the isolation kind the child ran under fold onto the node together"
        );

        // **Absent is `None`, not a guessed cwd**, and the record stays byte-identical to what
        // earlier builds wrote — a reader that needs one refuses by name rather than relaunching
        // in whatever directory happens to be at hand.
        let older = RecordKind::SessionObserved(SessionObserved {
            agent_id: id("a-1"),
            harness: Harness::Codex,
            session_id: "thr_01".into(),
            pane: false,
            workspace: None,
            profile: None,
        });
        assert_eq!(
            serde_json::to_string(&older).unwrap(),
            r#"{"SessionObserved":{"agent_id":"a-1","harness":"codex","session_id":"thr_01"}}"#
        );
        let mut bytes = Vec::new();
        for (seq, kind) in [intent(), older].into_iter().enumerate() {
            bytes.extend(encode(&record(seq as u64, kind)).unwrap());
        }
        assert_eq!(
            replay(&bytes).get(&id("a-1")).unwrap().launch_workspace,
            None
        );
    }

    /// **The profile a session ran under rides its `SessionObserved`**, so a resume reads the
    /// account the conversation belongs to rather than re-resolving one; an older record without
    /// the key replays as `None`. A `ProfileFailover` is an audit record that moves no state.
    #[test]
    fn the_session_profile_replays_onto_the_node_and_a_failover_moves_nothing() {
        let observed = |profile: Option<&str>| {
            RecordKind::SessionObserved(SessionObserved {
                agent_id: id("a-1"),
                harness: Harness::ClaudeCode,
                session_id: "s-1".into(),
                pane: false,
                workspace: None,
                profile: profile.map(str::to_string),
            })
        };
        let failover = RecordKind::ProfileFailover(crate::journal::ProfileFailover {
            agent_id: id("a-1"),
            harness: Harness::ClaudeCode,
            from: "work".into(),
            to: "personal".into(),
            cause: "auth".into(),
        });
        assert_eq!(failover.agent_id(), Some(&id("a-1")));
        assert!(!failover.is_barrier());
        assert_eq!(
            serde_json::to_string(&failover).unwrap(),
            r#"{"ProfileFailover":{"agent_id":"a-1","harness":"claude-code","from":"work","to":"personal","cause":"auth"}}"#
        );
        let mut bytes = Vec::new();
        for (seq, kind) in [
            intent(),
            observed(Some("work")),
            failover,
            observed(Some("personal")),
        ]
        .into_iter()
        .enumerate()
        {
            bytes.extend(encode(&record(seq as u64, kind)).unwrap());
        }
        let tree = replay(&bytes);
        let node = tree.get(&id("a-1")).unwrap();
        assert_eq!(
            node.profile.as_deref(),
            Some("personal"),
            "last session wins"
        );
        assert_eq!(node.state, NodeState::Spawning);
        let older: RecordKind = serde_json::from_str(
            r#"{"SessionObserved":{"agent_id":"a-1","harness":"claude-code","session_id":"s-1"}}"#,
        )
        .unwrap();
        assert_eq!(older, observed(None));
        assert_eq!(
            serde_json::to_string(&observed(None)).unwrap(),
            r#"{"SessionObserved":{"agent_id":"a-1","harness":"claude-code","session_id":"s-1"}}"#,
            "no profile is byte-identical to what earlier builds wrote"
        );
    }

    /// **A race folds beside the tree**: its opening, each seat's node off its intent, and on the
    /// decision every seat node's verdict — which is what a node's badge reads. An open race stays
    /// undecided, which is what a restart re-drives.
    #[test]
    fn a_race_folds_its_seats_and_its_verdicts() {
        use crate::journal::{RaceDecided, RaceOpened};
        use crate::race::{
            Candidate, DecidedBy, RaceId, RacePolicy, RaceRole, RaceSeat, SeatVerdict,
        };
        let race = RaceId("r-1".into());
        let seat = |agent: &str, n: u8| {
            RecordKind::SpawnIntent(SpawnIntent {
                agent_id: id(agent),
                parent_id: Some(id("root")),
                agent_type: "claude".into(),
                harness: Harness::ClaudeCode,
                depth: 1,
                task_id: Some(TaskId(format!("t-{agent}"))),
                timeout_secs: None,
                verification: vec!["true".into()],
                review_of: None,
                race: Some(RaceSeat {
                    race_id: race.clone(),
                    role: RaceRole::Candidate(n),
                }),
                budget: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            })
        };
        let opened = RecordKind::RaceOpened(RaceOpened {
            race_id: race.clone(),
            parent_id: Some(id("root")),
            policy: RacePolicy::default(),
            seats: vec![
                Candidate {
                    agent_type: "claude".into(),
                    model: None,
                },
                Candidate {
                    agent_type: "claude".into(),
                    model: Some("m".into()),
                },
            ],
        });
        let open = vec![
            record(0, opened),
            record(1, seat("a", 1)),
            record(2, seat("b", 2)),
        ];
        let r = replay(&bytes(&open));
        let fold = r.race(&race).expect("the race is on record");
        assert_eq!(fold.seats, vec![(1, id("a")), (2, id("b"))]);
        assert!(fold.opened.is_some() && fold.decided.is_none());
        assert_eq!(r.get(&id("a")).unwrap().race_verdict, None);

        let mut decided = open;
        decided.push(record(
            3,
            RecordKind::RaceDecided(RaceDecided {
                race_id: race.clone(),
                winner: Some(id("b")),
                decided_by: DecidedBy::Verification,
                verdicts: vec![(1, SeatVerdict::Failed), (2, SeatVerdict::Won)],
            }),
        ));
        let r = replay(&bytes(&decided));
        assert_eq!(
            r.get(&id("a")).unwrap().race_verdict,
            Some(SeatVerdict::Failed)
        );
        assert_eq!(
            r.get(&id("b")).unwrap().race_verdict,
            Some(SeatVerdict::Won)
        );
        assert_eq!(
            r.race(&race).unwrap().decided.as_ref().unwrap().winner,
            Some(id("b"))
        );
        // A race record names no node, so it adds none to the tree.
        assert_eq!(r.nodes().len(), 2);
    }

    /// **A workflow run folds beside the tree**: its opening, each step's nodes off their
    /// intents, every step decision (a later round superseding an earlier), and its close. Its
    /// records name no node; its step nodes are ordinary nodes.
    #[test]
    fn a_workflow_folds_its_step_nodes_decisions_and_close() {
        use crate::journal::{WorkflowClosed, WorkflowOpened, WorkflowStepDecided};
        use crate::workflow::{Outcome, StepVerdict, WorkflowId, WorkflowSeat};
        let wf = WorkflowId("w-1".into());
        let node = |agent: &str, step: u8, round: u8| {
            RecordKind::SpawnIntent(SpawnIntent {
                agent_id: id(agent),
                parent_id: None,
                agent_type: "claude".into(),
                harness: Harness::ClaudeCode,
                depth: 1,
                task_id: Some(TaskId(format!("t-{agent}"))),
                timeout_secs: None,
                verification: vec![],
                review_of: None,
                race: None,
                budget: None,
                workflow: Some(WorkflowSeat {
                    wf_id: wf.clone(),
                    step,
                    round,
                    part: 0,
                }),
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            })
        };
        let decided = |step: u8, round: u8, verdict: StepVerdict, nodes: &[&str]| {
            RecordKind::WorkflowStepDecided(WorkflowStepDecided {
                wf_id: wf.clone(),
                step,
                round,
                verdict,
                nodes: nodes.iter().map(|n| id(n)).collect(),
                note: None,
            })
        };
        let records = vec![
            record(
                0,
                RecordKind::WorkflowOpened(WorkflowOpened {
                    wf_id: wf.clone(),
                    name: "ship".into(),
                    digest: "ab".into(),
                    requester: id(crate::workflow::OPERATOR),
                    base: Some("c0ffee".into()),
                    deadline: None,
                    budget_usd: Some(crate::price::Usd::from_micros(1000)),
                    step_ids: vec!["plan".into(), "gate".into()],
                }),
            ),
            record(1, node("plan", 0, 0)),
            record(2, decided(0, 0, StepVerdict::Succeeded, &["plan"])),
            record(3, node("gate", 1, 0)),
            record(4, decided(1, 0, StepVerdict::Blocked, &["gate"])),
            record(5, node("gate2", 1, 1)),
            record(6, decided(1, 1, StepVerdict::Clean, &["gate2"])),
            record(
                7,
                RecordKind::WorkflowClosed(WorkflowClosed {
                    wf_id: wf.clone(),
                    outcome: Outcome::Succeeded,
                }),
            ),
        ];
        let r = replay(&bytes(&records));
        let fold = r.workflow(&wf).expect("the run is on record");
        assert_eq!(fold.opened.as_ref().unwrap().name, "ship");
        let head = r.get(&id("gate2")).unwrap().workflow_head.clone().unwrap();
        assert_eq!(
            (head.name.as_str(), head.steps, head.step_id.as_str()),
            ("ship", 2, "gate"),
            "each step node carries its run's head"
        );
        assert_eq!(fold.step_nodes(1, 1), vec![&id("gate2")]);
        assert_eq!(fold.step_nodes(0, 0), vec![&id("plan")]);
        assert_eq!(
            fold.decision(1).unwrap().verdict,
            StepVerdict::Clean,
            "the later round supersedes"
        );
        assert_eq!(fold.closed, Some(Outcome::Succeeded));
        assert!(!fold.cancel_requested);
        assert_eq!(r.nodes().len(), 3, "the run's own records add no node");
        assert_eq!(r.workflows().len(), 1);

        let mut cancelled = records;
        cancelled.insert(
            7,
            record(
                7,
                RecordKind::WorkflowCancelRequested(crate::journal::WorkflowCancelRequested {
                    wf_id: wf.clone(),
                }),
            ),
        );
        cancelled[8].seq = 8;
        let r = replay(&bytes(&cancelled));
        assert!(
            r.workflow(&wf).unwrap().cancel_requested,
            "a cancel request folds"
        );
    }

    /// **The parent index answers exactly what a scan over every node would**, in first-mention
    /// order: a node mentioned before its intent sorts by that first mention, not by when its
    /// edge was filed, and a reading built in chunks files the same edges as one built whole.
    #[test]
    fn children_read_off_the_index_match_a_scan_in_first_mention_order() {
        let spawn = |agent: &str, parent: Option<&str>| {
            RecordKind::SpawnIntent(SpawnIntent {
                budget: None,
                review_of: None,
                agent_id: id(agent),
                parent_id: parent.map(id),
                agent_type: "codex".into(),
                harness: Harness::Codex,
                depth: u32::from(parent.is_some()),
                task_id: None,
                timeout_secs: None,
                verification: vec![],
                race: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            })
        };
        let early = RecordKind::StateChanged(StateChanged {
            agent_id: id("late-intent"),
            state: NodeState::Running,
            reason: None,
        });
        let records: Vec<_> = [
            early,
            spawn("root", None),
            spawn("a", Some("root")),
            spawn("late-intent", Some("root")),
            spawn("a-1", Some("a")),
        ]
        .into_iter()
        .enumerate()
        .map(|(seq, k)| record(seq as u64, k))
        .collect();
        let whole = bytes(&records);
        let mut chunked = Replay::default();
        let mut at = 0;
        for r in &records {
            at += chunked.extend(&whole[at..at + encode(r).unwrap().len()]);
        }
        let r = replay(&whole);
        assert_eq!(r, chunked, "one reading, however it arrived");
        let names = |v: Vec<&ReplayedNode>| -> Vec<String> {
            v.into_iter().map(|n| n.agent_id.0.clone()).collect()
        };
        assert_eq!(names(r.children(&id("root"))), ["late-intent", "a"]);
        for n in r.nodes() {
            let scan: Vec<&ReplayedNode> = r
                .nodes()
                .iter()
                .filter(|c| c.parent_id() == Some(&n.agent_id))
                .collect();
            assert_eq!(
                names(r.children(&n.agent_id)),
                names(scan),
                "{}",
                n.agent_id.0
            );
        }
        assert!(r.children(&id("nobody")).is_empty());
    }

    /// **`changed_since` names exactly the nodes that moved**, once each and in first-mention
    /// order, across a log long enough to have been compacted, and counts a restart marking — which
    /// no record carries — as a move.
    #[test]
    fn changed_since_names_the_nodes_moved_after_a_stamp_and_nothing_else() {
        let names = |v: Vec<&ReplayedNode>| -> Vec<String> {
            v.into_iter().map(|n| n.agent_id.0.clone()).collect()
        };
        let journal = m1_journal();
        let mut r = replay(&bytes(&journal));
        assert_eq!(names(r.changed_since(0)), names(r.nodes().iter().collect()));
        assert!(r.changed_since(r.stamp()).is_empty(), "nothing after now");

        // Many more touches on one node than the tree has nodes: the log compacts underneath.
        let mut seq = journal.len() as u64;
        let before = r.stamp();
        let mut more = Vec::new();
        for _ in 0..200 {
            more.push(record(
                seq,
                RecordKind::StateChanged(StateChanged {
                    agent_id: id("child"),
                    state: NodeState::Running,
                    reason: None,
                }),
            ));
            seq += 1;
        }
        r.extend(&bytes(&more));
        assert!(r.changes.log.len() <= 2 * r.nodes().len() + 64, "compacted");
        assert_eq!(names(r.changed_since(before)), ["child"]);
        assert_eq!(
            names(r.changed_since(0)),
            names(r.nodes().iter().collect()),
            "compaction keeps every node's latest touch"
        );

        let mut fresh = Replay::default();
        fresh.extend(&bytes(&journal[..2]));
        let at = fresh.stamp();
        assert!(fresh.mark_orphaned(&id("root")));
        assert_eq!(
            names(fresh.changed_since(at)),
            ["root"],
            "a marking is a move"
        );
    }

    /// **A generation's `Spawned` replaces the held-back config the one before recorded**: a
    /// continuation that holds nothing back clears what generation 0 held.
    #[test]
    fn each_spawned_replaces_the_held_back_config() {
        let a = id("held");
        let spawned = |paths: &[&str]| {
            RecordKind::Spawned(Spawned {
                repo_config_held: crate::journal::ConfigHeld {
                    paths: paths.iter().map(|p| p.to_string()).collect(),
                    unverified: false,
                },
                agent_id: a.clone(),
                harness_version: "1".into(),
                model: None,
                pid: Some(1),
                start_id: None,
                provider: None,
                route: None,
                credential: None,
            })
        };
        let journal = |kinds: Vec<RecordKind>| {
            let intent = RecordKind::SpawnIntent(SpawnIntent {
                budget: None,
                review_of: None,
                agent_id: a.clone(),
                parent_id: None,
                agent_type: "claude".into(),
                harness: Harness::ClaudeCode,
                depth: 0,
                task_id: None,
                timeout_secs: None,
                verification: vec![],
                race: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            });
            let records: Vec<JournalRecord> = std::iter::once(intent)
                .chain(kinds)
                .enumerate()
                .map(|(i, k)| record(i as u64, k))
                .collect();
            replay(&bytes(&records))
        };
        let gen0 = journal(vec![spawned(&[".mcp.json"])]);
        assert_eq!(gen0.get(&a).unwrap().repo_config_held.paths, [".mcp.json"]);
        let gen1 = journal(vec![spawned(&[".mcp.json"]), spawned(&[])]);
        assert!(gen1.get(&a).unwrap().repo_config_held.is_empty());
    }
}

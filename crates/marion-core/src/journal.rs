//! The registry journal's **records and their framing** (design §4.3).
//!
//! > *"**The registry is an append-only journal**, replayed at startup, not a rewritten
//! > `registry.json`: rewriting the whole tree per state change is O(tree) per event against an
//! > intentionally unbounded tree. **Spawn is journaled as intent-then-confirm** — a crash between
//! > 'process started' and 'registry updated' would otherwise leave a live child with no registry
//! > entry, holding a session id the ownership invariant no longer knows about."*
//!
//! This module is pure data plus the line codec. The file lives in the supervisor
//! (`marion_supervisor::journal`), because `marion-core` performs no I/O; replay lives in
//! the registry module one layer up, because §8 lists *"journal replay"* as an **L1 pure unit**.
//!
//! # Framing
//!
//! One record per line, compact JSON, `\n`-terminated — the file is `journal.jsonl` (§4.3) and
//! §7.4 says *"a truncated final line is discarded on replay"*, so the delimiter **is** the frame.
//! Two properties make that safe rather than merely conventional:
//!
//! * `serde_json`'s compact form emits no literal newline (a newline inside a string is escaped as
//!   `\n`), so **any prefix of a record is a prefix of exactly one line**. A torn tail cannot
//!   forge a frame boundary.
//! * every record is capped at [`MAX_RECORD_BYTES`] and written with **one** `write(2)` under
//!   `O_APPEND`, which is what makes two writer processes interleave at record granularity rather
//!   than byte granularity. The cap is enforced here, at encode time, so the invariant the
//!   concurrency argument rests on cannot be violated by a caller.
//!
//! # Durability
//!
//! §4.3: *"Append without fsync; fsync on a ~50 ms timer **and** unconditionally at each state
//! transition that must survive a crash — `Spawned`, `Exited`, `ReapedIdle`."* [`RecordKind::is_barrier`]
//! is that list. Per-record fsync was **replaced** by group commit (§12) and is not reintroduced.

use serde::{Deserialize, Serialize};

use crate::contract::{AgentId, ExitStatus, ProcessExit, ResultStatus, TaskId};
use crate::harness::Harness;
use crate::ir::{Provenance, SrcSeq};
use crate::node::NodeState;

/// The hard cap on one encoded record, **newline included**.
///
/// It is the size limit the `O_APPEND` concurrency argument holds under: POSIX makes the
/// offset-and-write of an `O_APPEND` write atomic with respect to other writers, and a single
/// `write(2)` of this size to a local regular file is not split by any filesystem marion runs on.
/// 16 KiB is far above what any record here can reach — the largest field is a `ProcessExit`
/// description marion writes itself — and far below the point where a short write becomes a
/// practical concern. A record that would exceed it is a **refusal**, not a silent truncation:
/// truncating would produce a line that parses as a different, wrong record.
pub const MAX_RECORD_BYTES: usize = 16 * 1024;

/// Which process wrote a record.
///
/// **There is no global sequence number, and that is a decision.** `marion run` and each
/// `marion-supervisor mcp` bridge are separate processes that both cause lifecycle events, and a
/// monotonic counter shared across them would need exactly the coordination the append-only design
/// exists to avoid. So the journal's total order is the **file's byte order** — the order the
/// kernel serialized the appends in — and `seq` is per-writer, which is what makes loss detectable
/// at all: a gap in one writer's ordinals is a lost record, in precisely §4.2's `Ordinal` sense.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WriterId(pub String);

/// One line of `journal.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalRecord {
    pub writer: WriterId,
    /// This writer's ordinal, from 0, **gapless by construction**. See [`WriterId`].
    pub seq: u64,
    /// §4/§6.7 encoding: RFC3339 UTC, literal `Z`, three fractional digits. Display only — it is
    /// wall clock, and §4.2 says NTP steps and sleep/wake move it backwards.
    pub ts: crate::encoding::SystemTime,
    /// Monotonic since this writer started. Not comparable across writers, and not the order
    /// replay uses; it is here for the same reason §4.2 gives — aligning a record with `pty.cast`.
    pub mono_ns: u64,
    pub provenance: Provenance,
    /// §4.2. `None` on every record marion writes about its own decisions, because marion *is* the
    /// source and the source has no upstream ordering to report. Present when a record is caused by
    /// a harness event that carried evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src_seq: Option<SrcSeq>,
    pub kind: RecordKind,
}

impl JournalRecord {
    /// §4.3's barrier list, forwarded so callers need not reach through `kind`.
    pub fn is_barrier(&self) -> bool {
        self.kind.is_barrier()
    }

    /// The `AgentId` this record is about, or `None` for the supervisor's own exit.
    ///
    /// §5.7 makes that one absence load-bearing: assigning an arbitrary node to a process-wide
    /// exit would make the journal claim a relationship that did not occur. The replay remains a
    /// single pass because the exceptional record changes no node at all.
    pub fn agent_id(&self) -> Option<&AgentId> {
        self.kind.agent_id()
    }
}

/// What a record says. Externally tagged (`{"Spawned":{…}}`), matching §6.7's `Workspace` — one
/// tagging convention across marion's persisted JSON, not two.
///
/// **Additive by rule.** A new variant may be added; an existing one may only gain
/// `#[serde(default)]` fields. Both directions are exercised in this module's tests, because "an
/// older record must still deserialize" is the property the journal's whole value rests on.
///
/// `SpawnIntent` is the large variant. Left unboxed for [`crate::proto::method::Call`]'s reason: a
/// record is decoded, folded and dropped one at a time (replay keeps the intent, never the
/// record), so none is ever stored in bulk.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordKind {
    /// §6.1 step 7, first half: *"Journal the spawn intent, start the process, journal
    /// confirmation."* Written **before** any process exists, so a crash in the window leaves an
    /// intent with no confirmation — recoverable, rather than a live child with no registry entry.
    SpawnIntent(SpawnIntent),
    /// §6.1 step 7, second half. The process exists.
    Spawned(Spawned),
    /// The intent's other resolution: marion started the process and then abandoned the spawn
    /// (§6.1 step 8's 30 s bridge cap kills it and *"journal\[s\] the abort against the intent
    /// record"*). Recorded so the node is never mistaken for one marion *lost* — §7.2 is emphatic
    /// that a node marion decided the fate of is never `Orphaned`.
    SpawnAborted(SpawnAborted),
    /// §3.2's `state`, moved.
    StateChanged(StateChanged),
    /// The node's terminal transition. Carries the terminal status and the `ProcessExit` §6.7
    /// records, so replay reconstructs the outcome without reading the contract file.
    Exited(Exited),
    /// §7.2: *"Journaled **before** the kill, as an intent record."* A single record written
    /// before the kill would leave a crash window in which restart reads `ReapedIdle`, skips the
    /// `Orphaned` marking, and a live process survives untracked and unkillable.
    ReapIntent(ReapIntent),
    /// The process was observed dead. §7.2: an unconfirmed intent resolves to `ReapedIdle` either
    /// way — that resolution is restart policy and is **not** replay's job.
    ReapConfirmed(ReapConfirmed),
    /// §6.7/§7.3.2(a), durable before the first signal. `was` is the state in the rendered list the
    /// operator confirmed; omitting it would leave the audit record unable to say what was lost.
    KillIntent(KillIntent),
    /// The process was observed dead after marion's per-node two-step group kill. This is the
    /// terminal transition to `Cancelled`; an additional `Exited` would assert the same fact twice.
    KillConfirmed(KillConfirmed),
    /// **A graceful cancel was decided**, durable before the first abort byte or signal reaches
    /// the node: who asked, the state it was in, and the verb and grace the row gave it. The
    /// intent half of a cancel, as [`Self::KillIntent`] is of a kill; its confirmation is the same
    /// [`Self::KillConfirmed`], whose `exit.signal` is `None` where the node closed its turn within
    /// the grace and `Some(9)` where marion had to kill it.
    CancelRequested(CancelRequested),
    /// §4.3's `contracts/<task_id>.json` was written. The journal records *that a contract exists
    /// and how it ended*, never its contents: the file is the contract, and copying it here would
    /// be a second source of truth for a document §6.7 already makes authoritative.
    ContractPersisted(ContractPersisted),
    /// §7.1/§9: a permission marion refused. Recorded **in the journal, not in a contract** —
    /// §9 says so in as many words, because the node it happens to may be a root, and a root has
    /// no contract to record it in.
    PermissionDenied(PermissionDenied),
    /// **A caller was let start a child with more authority than its own because the operator
    /// opted the tree in** (`[delegation] allow_wider_children`, or `marion run
    /// --allow-wider-children`). Written right after the child's intent, so every widened
    /// delegation is on the record, with the axes it widened, and the node can say so wherever it
    /// is shown.
    WiderDelegation(WiderDelegation),
    /// §5.4: **a node's token was presented from a process outside that node's process tree** —
    /// a sibling that read the token file, or a harness whose bridge runs where marion does not
    /// look. The lateral attempt §5.4 promises to record, with whether it was refused.
    ForeignPeer(ForeignPeer),
    /// §9: what a **root** did to the operator's own repository, and whether marion looked at all.
    ///
    /// The same shape as [`Self::ContractPersisted`], for the same reason: this record is O(1) in
    /// what the root did, and `<agent-dir>/root-change.json` is authoritative for the paths and the
    /// patch. It carries no path to that file — the leaf is a constant derivable from the
    /// `AgentId` ([`crate::paths::AgentDir::root_change`]) — exactly as `ContractPersisted` carries
    /// none. See [`crate::root_change`] for why a path list cannot live in a journal record.
    RootChanged(crate::root_change::RootChanged),
    /// §9: a root's availability axis was decided, and this is the tree it was decided against.
    ///
    /// **The intent half of [`Self::RootChanged`]**, and it exists for §6.1 step 7's reason rather
    /// than for symmetry: `RootChanged` is written when the run *returns*, so a marion that dies
    /// mid-run left no evidence that a grant had been issued at all. Same discipline as
    /// [`Self::SpawnIntent`] — write the intent, do the act, confirm — applied to the other thing
    /// `root::prepare` does.
    RootGrantDecided(crate::root_change::RootGrant),
    /// The harness's own name for this node's conversation, as marion observed it.
    ///
    /// **A separate record, not a field on [`Self::Spawned`]**, because the two are known at
    /// different instants: `Spawned` is written the moment the process exists, and the session id
    /// arrives in the harness's first frame — Claude Code's `system/init.session_id`, Codex's
    /// `thread.started.thread_id` — some time after. Folding it onto `Spawned` would mean either
    /// delaying the barrier record past the window it exists to cover, or writing a `Spawned` and
    /// then rewriting it, which an append-only journal cannot do. It carries the `harness` beside
    /// the id because the id is meaningful only in that harness's own resume grammar, and a reader
    /// handing it back must not have to look up the intent to know whose grammar that is.
    ///
    /// **Not a barrier.** Losing one on the ~50 ms timer costs the ability to resume this node; it
    /// does not leave a process untracked, and §4.3 pays for a barrier only for the latter.
    SessionObserved(SessionObserved),
    /// §5.7's ordinary exit record. It deliberately carries no node id: the supervisor serves a
    /// forest, and choosing one node would fabricate ownership of a process-wide event.
    SupervisorExited(SupervisorExited),
    /// **What one run of this node spent**, as its harness's stream reported it: the counters,
    /// never a frame, written once as the run ends. A root's as much as a child's — a root has no
    /// contract to carry it — and one per run, so replay **adds** a node's records: a resumed node
    /// is several runs, each recording its own. No record is no claim, which is not zero.
    ///
    /// **And as the run goes, its figure so far** ([`UsageExtent::SoFar`]), at each usage unit its
    /// stream states between turns, so a supervisor killed mid-run leaves its spend on the record.
    /// Each replaces the one before it, and the run's closing record replaces them all: the run's
    /// figure is counted once, whichever of them the journal ends on.
    ///
    /// **Not a barrier**: losing one on the ~50 ms timer costs a usage figure a view falls back to
    /// reading the node's stream for, never an untracked process.
    UsageRecorded(UsageRecorded),
    /// A message was accepted for delivery to this node's next turn — the intent half of turn
    /// delivery, resolved by [`Self::MessageDelivered`] or [`Self::MessageDropped`] under the same
    /// `message_id`.
    ///
    /// **The message's length and digest, never its text.** Raw input is not persisted by
    /// default; the digest lets an audit match a delivery to what a sender says it sent without the
    /// journal becoming a second copy of every operator's and every parent's words.
    ///
    /// **Not a barrier**, nor are its two resolutions: losing one on the ~50 ms timer costs a stale
    /// delivery audit, not an untracked process, and §4.3 pays for a barrier only for the latter.
    MessageQueued(MessageQueued),
    /// A queued message reached the node, and by which verb (`via`).
    MessageDelivered(MessageDelivered),
    /// A queued message will never reach the node, and why.
    MessageDropped(MessageDropped),
    /// A node's run failed on an expired or refused login and was relaunched, fresh, on the next
    /// profile its agent type listed. An audit record: the relaunch's own `Spawned` and
    /// `SessionObserved` say what the node is now. **Never written for a usage limit.** Not a
    /// barrier — losing one costs the audit line, not a process.
    ProfileFailover(ProfileFailover),
    /// A race began: written just before its first seat's `SpawnIntent`, whose fsync makes it
    /// durable. Names the policy and the seats, never the prompt. About no one node.
    RaceOpened(RaceOpened),
    /// A race was decided; `races/<race_id>.json` is authoritative for its scoreboard. About no one
    /// node. Not a barrier: a lost record is re-derived, since a restart re-drives an open race.
    RaceDecided(RaceDecided),
    /// A workflow run began: written just before its first step's `SpawnIntent`, whose fsync makes
    /// it durable. Names the workflow, the digest of the file it was read from, who asked, and the
    /// commit the checkout was on — never the prompts or the inputs, which are in the run's own
    /// `spec.json`. About no one node.
    WorkflowOpened(WorkflowOpened),
    /// A workflow step ended, and how. Not a barrier: a restart re-derives it from the step's nodes.
    WorkflowStepDecided(WorkflowStepDecided),
    /// A workflow run ended. Not a barrier, for the same reason.
    WorkflowClosed(WorkflowClosed),
    /// The operator asked a workflow run to stop: durable before any of its nodes is cancelled,
    /// so a restart launches nothing past it. About no one node.
    WorkflowCancelRequested(WorkflowCancelRequested),
    /// A run opened ([`crate::runs`]): its budget and clock, before any member's `SpawnIntent`,
    /// whose fsync makes it durable. About no one node.
    RunOpened(RunOpened),
    /// A run was asked to stop — by the operator or by its spent budget — durable before any of its
    /// members is cancelled, so a restart admits no member past it. About no one node.
    RunCancelRequested(RunCancelRequested),
    /// A run ended: its cancel ended every live member. About no one node.
    RunClosed(RunClosed),
    /// A node's spend crossed a line of its budget ([`crate::budget`]): the warn line, which tells
    /// the owner once, or the limit, which the [`Self::CancelRequested`] it precedes acts on. Not a
    /// barrier: the cancel that follows a `Stop` is.
    BudgetCrossed(BudgetCrossed),
    /// **A record about a node on a harness this build has retired** ([`crate::harness::RETIRED`]).
    ///
    /// Never written. [`decode`] produces it from a line that names a retired harness where a
    /// [`Harness`] belongs — a `SpawnIntent`, `SessionObserved` or `ProfileFailover` a supported
    /// build wrote — because that line no longer parses as its own kind, and replay stops at the
    /// first line it cannot read. Keeping the record, rather than skipping it, keeps the writer's
    /// sequence gapless and the node's place in the tree; decoding it as this kind rather than as
    /// its own keeps every reader that dispatches on a `Harness` from being handed one that does
    /// not exist. The node replays with no [`Harness`] at all, so nothing can relaunch, resume or
    /// steer it.
    RetiredHarness(RetiredHarness),
}

impl RecordKind {
    /// §4.3's barrier set: *"`Spawned`, `Exited`, `ReapedIdle`"*, plus the **intent** records those
    /// three are the confirmations of — §4.3 extends the barrier to the intent explicitly ("fsync
    /// the intent, do the act, then append and fsync the confirmation"), and an intent that is not
    /// durable before the act buys nothing at all.
    ///
    /// Everything else rides the ~50 ms group-commit timer. The cost of losing one of those is a
    /// slightly stale replay; the cost of losing a barrier record is an untracked live process,
    /// and §4.3 says only the latter pays for a barrier.
    pub fn is_barrier(&self) -> bool {
        matches!(
            self,
            RecordKind::SpawnIntent(_)
                | RecordKind::Spawned(_)
                | RecordKind::SpawnAborted(_)
                | RecordKind::Exited(_)
                | RecordKind::ReapIntent(_)
                | RecordKind::ReapConfirmed(_)
                | RecordKind::KillIntent(_)
                | RecordKind::KillConfirmed(_)
                | RecordKind::CancelRequested(_)
                | RecordKind::SupervisorExited(_)
                // A record whose *whole purpose* is to survive a crash, and which is therefore
                // worth nothing on the ~50 ms group-commit timer: the window it exists to cover
                // opens the instant `prepare` returns. §4.3's rule — fsync the intent, then do the
                // act — is the same argument that puts `SpawnIntent` in this set, and the act here
                // is handing a root a tool on the operator's own checkout.
                | RecordKind::RootGrantDecided(_)
        )
    }

    pub fn agent_id(&self) -> Option<&AgentId> {
        match self {
            RecordKind::SpawnIntent(r) => Some(&r.agent_id),
            RecordKind::Spawned(r) => Some(&r.agent_id),
            RecordKind::SpawnAborted(r) => Some(&r.agent_id),
            RecordKind::StateChanged(r) => Some(&r.agent_id),
            RecordKind::Exited(r) => Some(&r.agent_id),
            RecordKind::ReapIntent(r) => Some(&r.agent_id),
            RecordKind::ReapConfirmed(r) => Some(&r.agent_id),
            RecordKind::KillIntent(r) => Some(&r.agent_id),
            RecordKind::KillConfirmed(r) => Some(&r.agent_id),
            RecordKind::CancelRequested(r) => Some(&r.agent_id),
            RecordKind::ContractPersisted(r) => Some(&r.agent_id),
            RecordKind::PermissionDenied(r) => Some(&r.agent_id),
            RecordKind::WiderDelegation(r) => Some(&r.agent_id),
            RecordKind::ForeignPeer(r) => Some(&r.agent_id),
            RecordKind::RootChanged(r) => Some(&r.agent_id),
            RecordKind::RootGrantDecided(r) => Some(&r.agent_id),
            RecordKind::SessionObserved(r) => Some(&r.agent_id),
            RecordKind::UsageRecorded(r) => Some(&r.agent_id),
            RecordKind::MessageQueued(r) => Some(&r.agent_id),
            RecordKind::MessageDelivered(r) => Some(&r.agent_id),
            RecordKind::MessageDropped(r) => Some(&r.agent_id),
            RecordKind::ProfileFailover(r) => Some(&r.agent_id),
            RecordKind::BudgetCrossed(r) => Some(&r.agent_id),
            RecordKind::RetiredHarness(r) => Some(&r.agent_id),
            RecordKind::SupervisorExited(_)
            | RecordKind::RaceOpened(_)
            | RecordKind::RaceDecided(_)
            | RecordKind::WorkflowOpened(_)
            | RecordKind::WorkflowStepDecided(_)
            | RecordKind::WorkflowClosed(_)
            | RecordKind::WorkflowCancelRequested(_)
            | RecordKind::RunOpened(_)
            | RecordKind::RunCancelRequested(_)
            | RecordKind::RunClosed(_) => None,
        }
    }

    /// A record about a run of many nodes rather than about one: a race's, a workflow's or a
    /// run's.
    pub fn is_group_record(&self) -> bool {
        matches!(
            self,
            RecordKind::RaceOpened(_)
                | RecordKind::RaceDecided(_)
                | RecordKind::WorkflowOpened(_)
                | RecordKind::WorkflowStepDecided(_)
                | RecordKind::WorkflowClosed(_)
                | RecordKind::WorkflowCancelRequested(_)
                | RecordKind::RunOpened(_)
                | RecordKind::RunCancelRequested(_)
                | RecordKind::RunClosed(_)
        )
    }
}

/// Everything about a node that never changes, written once, before the process exists.
///
/// This is §4's `Lifecycle::Spawned` payload **minus what `marion-core` cannot name**: `isolation`,
/// `caps` and `surfaces` are `marion-harness` types, and core does not depend on harness (the
/// dependency runs the other way). §4.3 makes `meta.json` the home of *"compiled spec, caps,
/// harness ref"*, so carrying them here too would be a second source of truth for the same three
/// facts — but **`meta.json` is declared and unwritten** ([`crate::paths`]), so today those three
/// are recoverable from *nothing*. That is a gap in what marion records, and naming it is worth more
/// than the layering argument: adding them here would put harness types in core and still be the
/// wrong home. `harness_version` and `model` are on [`Spawned`] instead of here, because both are
/// resolved by *launching* and are not known at intent time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnIntent {
    pub agent_id: AgentId,
    /// §7.5: **immutable**. The tree never silently re-parents, so this is written once and
    /// replay never updates it.
    pub parent_id: Option<AgentId>,
    /// The **canonical** agent-type name, not the alias the caller used.
    pub agent_type: String,
    pub harness: Harness,
    /// §3.1's depth, root = 0.
    pub depth: u32,
    /// The contract this node's run is under. `None` for a **root**, which §9 says has no
    /// contract — not a placeholder, an absence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    /// **§3.1's node-level bound, as it was resolved for *this* launch** — `marion run --timeout`
    /// or `spawn`'s `timeout_secs`, already clamped and defaulted, never the number the caller
    /// typed. It belongs on the intent for the same reason [`Self::depth`] does: it is decided
    /// before the process exists and never changes afterwards.
    ///
    /// **Recorded because it cannot be re-derived.** The agent type carries a bound too, but it is
    /// the type's *default* and not the node's: a reader that resolves the bound from the type
    /// reports 900 s for a root launched with `--timeout 300` and for a child spawned with
    /// `timeout_secs: 120`, which is what `marion tree`'s detail pane did. Two sources of one fact
    /// would be the worry if the type were still consulted for a node that has one here; it is not
    /// — this outranks it, and the type answers only where this is `None`.
    ///
    /// **Additive**, per this enum's rule: `#[serde(default)]` so every journal written before it
    /// still replays, and `skip_serializing_if` so an absent bound is byte-identical to what the
    /// previous build wrote. `None` means *the journal does not say* — an older record, or a
    /// launch marion placed no bound of its own on — and a reader falls back to the agent type
    /// rather than inventing a number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// **The race this node is a seat of**, when it was spawned as one of a `candidates` spawn's
    /// seats. Recorded because a resumed seat must keep its seat, and because the tree draws a
    /// seat under its race rather than as a plain child.
    ///
    /// **Additive**, per this enum's rule: absent on the wire when `None`, so every intent that is
    /// not a seat is byte-identical to what the previous build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub race: Option<crate::race::RaceSeat>,
    /// **The workflow step this node runs**, when a workflow started it. Recorded on the intent —
    /// durable before the process exists — so a restarted supervisor finds the step already
    /// launched and never launches it twice, and a resumed node keeps its step.
    ///
    /// **Additive**: absent when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<crate::workflow::WorkflowSeat>,
    /// **The spawn's `verification` lines, in the order the caller gave them** — the commands the
    /// supervisor runs after the child exits and records as the contract's evidence. Empty for a
    /// root, which has no contract, and for a spawn that asked for none.
    ///
    /// **Recorded because a resumed child must re-run them.** A restart relaunches a lost child
    /// from its journal alone; before this field the lines lived only in the spawn request, so the
    /// resumed run verified nothing and its contract's evidence was silently empty.
    ///
    /// **Additive**, per this enum's rule: `#[serde(default)]` so every journal written before it
    /// replays as *no lines*, and `skip_serializing_if` so an intent without any is byte-identical
    /// to what the previous build wrote. The spawn path caps the lines' total size well under
    /// [`MAX_RECORD_BYTES`], because an intent over the cap would be dropped and take the node's
    /// identity with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verification: Vec<String>,
    /// **The node this one reviews**, when it was spawned as a reviewer (`marion review`, or a
    /// `spawn` naming `review_of`). A reviewer is placed under the node it reviews, so this
    /// equals [`Self::parent_id`] and says *why* the node is there: a reader draws it as that
    /// node's review, not as a child it delegated to.
    ///
    /// **Recorded because a resumed reviewer must stay read-only.** The read-only launch and the
    /// review prompt are both decided from it, and a restart has only the journal.
    ///
    /// **Additive**, per this enum's rule: absent on the wire when `None`, so every intent that is
    /// not a review is byte-identical to what the previous build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_of: Option<AgentId>,
    /// **The node's dollar budget, as resolved at spawn** ([`crate::budget`]) — its tree limit
    /// already narrowed to what its nearest budgeted ancestor had left. Recorded so a restart
    /// enforces the budget the node was spawned under.
    ///
    /// **Additive**: absent on the wire when `None`, so an unbudgeted intent is byte-identical to
    /// what the previous build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<crate::budget::Budget>,
    /// **What this node's repository-config trust is held to** ([`TrustRecord`]): taken at its
    /// root's first launch, inherited below it, and carried, never re-taken, across a resume.
    ///
    /// **Additive**: absent on the wire when empty, so a node that records none is byte-identical
    /// to what the previous build wrote, and an older intent replays as recording none.
    #[serde(default, skip_serializing_if = "TrustRecord::is_empty")]
    pub trust: TrustRecord,
    /// **The run this node is a member of** ([`crate::runs`]): the run its spawn named, or its
    /// parent's. Recorded on the intent so a restart counts the node against the run's budget.
    ///
    /// **Additive**: absent when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<crate::runs::RunId>,
    /// **The ref its spawn named as the commit to cut its worktree from** (`agent/spawn`'s `base`),
    /// as the caller spelled it; the commit it resolved to is the contract's `base_commit`.
    /// Recorded so a resume's contract still says it.
    ///
    /// **Additive**: absent when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// **The spawn's `report_schema`**, as compact JSON — what the node's reports are held to.
    /// Recorded so a resumed node is held to the schema it was spawned with: the copy in its agent
    /// dir is the node's to write, so the journal, which it cannot, is the authority. A raw value
    /// rather than a checked [`crate::report_schema::ReportSchema`], so a schema this build could
    /// not check never costs the intent its replay; a resume checks it again and refuses by name.
    /// Sized with the verification lines under one cap, for the reason those are.
    ///
    /// **Additive**: absent when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_schema: Option<Box<serde_json::Value>>,
}

/// **What a node's repository-config trust is held to, decided once for its tree and never
/// re-read from a tree it runs in.** A root runs in the operator's own checkout and can write it,
/// so what the operator's checkout held when they launched the root is recorded before the root
/// runs; every later generation, every resume, and every node below it running in that checkout
/// counts the repository's config as the operator's only while it is still exactly that.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRecord {
    /// The commit the operator's checkout's HEAD named at the root's first launch: what a child
    /// tree's config is held to (where it meets the child's base), never a branch or HEAD as it is
    /// later, which a root running in the checkout can move. `None` where HEAD named no commit, or
    /// in an older intent (which recorded a branch name instead): then no child tree's config is
    /// the operator's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<crate::contract::Oid>,
    /// The operator's checkout's top level (`git rev-parse --show-toplevel`) at the root's first
    /// launch: where a harness's search for repository config up from its cwd stops, so a `.git`
    /// a node plants in a subdirectory does not cut it short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_root: Option<std::path::PathBuf>,
    /// The repository's own harness config in the operator's checkout at the root's first launch.
    /// `None` where none was taken (an older intent): nothing to hold a tree to, so no config in
    /// the operator's checkout counts as theirs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_config: Option<RepoConfigSnapshot>,
}

impl TrustRecord {
    pub fn is_empty(&self) -> bool {
        self.head.is_none() && self.checkout_root.is_none() && self.repo_config.is_none()
    }
}

/// **Each repository-config path's content, fingerprinted**: the path (relative to the checkout)
/// to a digest of every plain file at or under it, or `None` where it could not be read safely (a
/// link at any component, anything but a plain file or directory, a read error).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepoConfigSnapshot(pub std::collections::BTreeMap<String, Option<String>>);

impl RepoConfigSnapshot {
    /// **The paths of `now` not exactly as recorded here**: each whose digest differs, is new, or
    /// was not readable then or is not now — an unreadable path is never the operator's, since
    /// nothing says it is unchanged.
    pub fn held(&self, now: &RepoConfigSnapshot) -> Vec<String> {
        now.0
            .iter()
            .filter(|(path, is)| {
                !matches!((self.0.get(*path), is), (Some(Some(was)), Some(is)) if was == is)
            })
            .map(|(path, _)| path.clone())
            .collect()
    }
}

impl SpawnIntent {
    /// **A root**: no parent and no contract — the operator's own session on their checkout (§9).
    /// A node with no parent but a contract is a **top-level contracted node** the operator asked
    /// for directly (`marion mcp`, `marion run --worktree`, `marion race`): it has a worktree, a
    /// contract and verification like any child, and only its requester is not a node.
    pub fn is_root(&self) -> bool {
        self.parent_id.is_none() && self.task_id.is_none()
    }
}

/// See [`RecordKind::RaceOpened`]. Seat strings are capped at [`crate::race::CANDIDATE_CAP`] and
/// there are at most [`crate::race::MAX_SEATS`], so the record stays far under
/// [`MAX_RECORD_BYTES`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaceOpened {
    pub race_id: crate::race::RaceId,
    /// The node that asked for the race, `None` for one asked for from outside the tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<AgentId>,
    pub policy: crate::race::RacePolicy,
    /// In seat order: seat 1 first.
    pub seats: Vec<crate::race::Candidate>,
}

/// See [`RecordKind::RaceDecided`]: who won, what decided it, and every seat's verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaceDecided {
    pub race_id: crate::race::RaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner: Option<AgentId>,
    pub decided_by: crate::race::DecidedBy,
    /// `(seat, verdict)`, seat order.
    pub verdicts: Vec<(u8, crate::race::SeatVerdict)>,
}

/// See [`RecordKind::WorkflowOpened`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowOpened {
    pub wf_id: crate::workflow::WorkflowId,
    pub name: String,
    /// SHA-256 of the workflow file's text as it was read, lowercase hex: which file this run is.
    pub digest: String,
    /// The node that asked, or [`crate::workflow::OPERATOR`] for the operator.
    pub requester: AgentId,
    /// The commit the checkout was on at open — what a `land = "ff"` step requires it still to be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// When the run's wall clock ends, where it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<crate::encoding::SystemTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_usd: Option<crate::price::Usd>,
    /// Each step's id, in order: what a view names a step by. Ids only — never a prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub step_ids: Vec<String>,
}

/// See [`RecordKind::WorkflowStepDecided`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStepDecided {
    pub wf_id: crate::workflow::WorkflowId,
    pub step: u8,
    pub round: u8,
    pub verdict: crate::workflow::StepVerdict,
    /// The nodes the step ran, in launch order; empty for a skipped step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<AgentId>,
    /// What the step has to say beyond its verdict: where a land step put the work, or why it
    /// could not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// See [`RecordKind::WorkflowClosed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowClosed {
    pub wf_id: crate::workflow::WorkflowId,
    pub outcome: crate::workflow::Outcome,
}

/// See [`RecordKind::WorkflowCancelRequested`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowCancelRequested {
    pub wf_id: crate::workflow::WorkflowId,
}

/// See [`RecordKind::RunOpened`]. Never a prompt: a run holds no task of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOpened {
    pub run_id: crate::runs::RunId,
    /// The operator's own name for it, capped by the opening call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Tokens the run's members and everything below them may spend together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_usd: Option<crate::price::Usd>,
    /// When the run's wall clock ends, where it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<crate::encoding::SystemTime>,
}

/// See [`RecordKind::RunCancelRequested`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCancelRequested {
    pub run_id: crate::runs::RunId,
    /// Why, where it was not the operator's call: the run's budget was spent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// See [`RecordKind::RunClosed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunClosed {
    pub run_id: crate::runs::RunId,
}

/// §6.1 step 7's confirmation: the process exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spawned {
    pub agent_id: AgentId,
    /// Resolved at launch (§3.2), so it cannot be on the intent.
    pub harness_version: String,
    /// The model that actually reached the harness, in the harness's own spelling — the same
    /// measurement `TaskContract.child.model` records, and `None` for the same reason (`codex
    /// exec` takes no model argument at all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `None` where marion drove the process through a helper that does not surface one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    /// **What makes [`Self::pid`] identify a process rather than merely address one.**
    ///
    /// A pid is a signal target; it is not an identity. After a crash of unknown duration the
    /// kernel may have handed the number to something else, so §7.2's probe branch — *"resolved by
    /// checking for the process"* — could not be answered from `pid` alone, and `restart.rs`
    /// refuses to guess. With this beside it the answer becomes definite in both directions: the
    /// same identity means the node survived, a different one means the pid was recycled and the
    /// node is gone. See [`crate::node::StartId`] for why it is opaque and equality-only, and
    /// `marion-supervisor`'s `procid` for what reads it.
    ///
    /// **Additive**, per this enum's own rule: `#[serde(default)]` so every journal written before
    /// it still replays, and `skip_serializing_if` so a record without one is byte-identical to
    /// what the previous build wrote. `None` therefore means two things that need no distinguishing
    /// — an older journal, or a platform where marion cannot read one — and both resolve to
    /// *cannot-tell*, which is correct for each.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_id: Option<crate::node::StartId>,
    /// The provider an **endpoint** node's requests went to, by registry id
    /// (`marion_core::provider`) — `None` on a canned or live node. Additive: skipped when absent,
    /// so every record without one is byte-identical to what earlier builds wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// How an endpoint node's requests reached [`Self::provider`]: `native` where the provider
    /// serves the harness's own wire. `None` wherever `provider` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// Which of the provider's credentials the node presented, by id (`openrouter:work`) — never
    /// the key. `None` wherever `provider` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// The repository config this generation's tree held back ([`ConfigHeld`]), so a watcher
    /// sees it while the node runs rather than only from its contract. Additive: skipped when
    /// nothing was held back.
    #[serde(default, skip_serializing_if = "ConfigHeld::is_empty")]
    pub repo_config_held: ConfigHeld,
}

/// **The repository config a generation's tree held back**, in a repository the operator
/// trusted: the paths not as the operator's commit (or, in their checkout, the root's first
/// launch) has them, and whether that reference could not be read at all — then every path the
/// tree holds is held, and the line says so rather than that each differs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigHeld {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unverified: bool,
}

impl ConfigHeld {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnAborted {
    pub agent_id: AgentId,
    /// marion's own explanation, never derived from an exit code — the same discipline
    /// `ProcessExit.description` holds to.
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateChanged {
    pub agent_id: AgentId,
    pub state: NodeState,
    /// Why, in marion's words, where the state alone does not say what to do — a
    /// `Blocked(BootDialog)` names the harness, the repository and the one action. `None` on every
    /// other state and on journals written before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exited {
    pub agent_id: AgentId,
    pub status: ExitStatus,
    pub exit: ProcessExit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReapIntent {
    pub agent_id: AgentId,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReapConfirmed {
    pub agent_id: AgentId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KillIntent {
    pub agent_id: AgentId,
    pub was: NodeState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KillConfirmed {
    pub agent_id: AgentId,
    pub exit: ProcessExit,
}

/// See [`RecordKind::CancelRequested`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelRequested {
    pub agent_id: AgentId,
    /// The state the node was in when the cancel reached it.
    pub was: NodeState,
    pub by: CancelBy,
    /// The row's abort verb for the node's shape, by its stable name (`channel`, `keys`, `none`).
    pub verb: String,
    /// How long the node was given to close its turn before marion kills it; zero for `none`.
    pub grace: crate::encoding::Millis,
}

/// **Who cancelled a node** — the operator, a node above it, the cancel of an ancestor it was
/// cascaded from, or (with budgets) a limit it crossed. Recorded so a cancelled contract and a
/// view can say why the node stopped, not only that it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CancelBy {
    /// A client speaking for the operator: the TUI, `marion cancel`, a top-level `marion mcp`.
    Operator,
    /// A node above the cancelled one, proved by its token.
    Node { caller: AgentId },
    /// The cancel of an ancestor reached this node: `from` is the node the cancel was asked of.
    Cascade { from: AgentId },
    /// The cancel of workflow run `wf_id`, whose step the node was running.
    Workflow { wf_id: crate::workflow::WorkflowId },
    /// The cancel of run `run_id` ([`crate::runs`]), whose member the node was: the operator's
    /// `run/cancel`, or the run's spent budget.
    Run { run_id: crate::runs::RunId },
    /// `owner`'s budget on `scope` was spent: `spent` dollars against a limit of `limit`, priced
    /// on `basis` — [`crate::price::Basis::Fallback`] where some of it was a model with no price
    /// row, so the figure is an estimate.
    Budget {
        owner: AgentId,
        scope: crate::budget::BudgetScope,
        spent: crate::price::Usd,
        limit: crate::price::Usd,
        basis: crate::price::Basis,
        /// The models it was priced at, and whether a subscription login ran any of it.
        #[serde(default, skip_serializing_if = "crate::price::Priced::is_empty")]
        priced: crate::price::Priced,
    },
}

impl CancelBy {
    /// Who, in words, for a contract's description and a view.
    pub fn describe(&self) -> String {
        match self {
            CancelBy::Operator => "the operator".into(),
            CancelBy::Node { caller } => format!("its ancestor {}", caller.0),
            CancelBy::Cascade { from } => format!("the cancel of its ancestor {}", from.0),
            CancelBy::Workflow { wf_id } => format!("the cancel of workflow run {}", wf_id.0),
            CancelBy::Run { run_id } => format!("the cancel of run {}", run_id.0),
            CancelBy::Budget {
                owner,
                scope,
                spent,
                limit,
                basis,
                priced,
            } => format!(
                "the {} budget of {}: {spent} spent against a limit of {limit}{}{}{}",
                scope.word(),
                owner.0,
                match priced.models.as_slice() {
                    [] => String::new(),
                    models => format!(" (priced at {})", models.join(", ")),
                },
                basis.note(),
                priced.subscription_note()
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupervisorExited {}

/// How many of a run's latest turns [`UsageRecorded::turns`] keeps — what a sparkline draws — so the
/// record stays O(1) however many turns the run took.
pub const MAX_RECORDED_TURNS: usize = 64;

/// See [`RecordKind::UsageRecorded`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRecorded {
    pub agent_id: AgentId,
    pub usage: crate::contract::TokenUsage,
    /// Each turn's total spend, oldest first, the latest [`MAX_RECORDED_TURNS`] — empty where the
    /// harness's units are not turns. Absent on the wire when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<u64>,
    /// The model the run's tokens are priced at ([`crate::price`]): the one its stream named, else
    /// the one its launch asked for. Absent where neither said, and the run is then priced at the
    /// table's fallback rate — never as free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Whether this is the run's whole figure or its figure so far. Absent on the wire for the
    /// whole, so a closing record reads as every earlier build wrote it.
    #[serde(default, skip_serializing_if = "UsageExtent::is_whole")]
    pub extent: UsageExtent,
}

/// **How much of its run a [`UsageRecorded`] covers.**
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageExtent {
    /// The whole run: written as it ends. Replay adds it to the node's earlier runs.
    #[default]
    Whole,
    /// The run in progress, so far: written at a usage unit between turns. Replay keeps the latest
    /// one beside the node's ended runs until the run's [`Self::Whole`] replaces it, so a killed
    /// supervisor's spend is kept and never counted twice.
    SoFar,
}

impl UsageExtent {
    pub fn is_whole(&self) -> bool {
        *self == UsageExtent::Whole
    }
}

/// See [`RecordKind::SessionObserved`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionObserved {
    pub agent_id: AgentId,
    /// Whose grammar `session_id` belongs to. Written rather than looked up from the intent so the
    /// record is self-describing to a reader that has only this line.
    pub harness: Harness,
    /// Opaque to marion: the harness's spelling, kept verbatim, handed back verbatim.
    pub session_id: String,
    /// **The shape this node was launched in**, recorded here so a resume reconstructs the launch
    /// from a written value rather than inferring it (`plan-restart-resume.md` step 6): `true` is a
    /// pane (a pty marion owns), `false` the headless launch. It rides this record because this is
    /// the record a resume reads — a session and the shape that produced it, together — and because
    /// only a launch that emitted a frame has one at all. `false` today on every resumable node: a
    /// pane emits no `stream-json`, so it names no session, so a pane node is never resumed anyway;
    /// the field is written so that stays a checked refusal and never a silent headless relaunch.
    ///
    /// **Additive**, this enum's rule: `#[serde(default)]` so older journals replay, and
    /// `skip_serializing_if` so a headless node's record is byte-identical to what earlier builds
    /// wrote.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub pane: bool,
    /// **Where this node ran, and under which of §6.6's two workspaces** — the other half of the
    /// launch a relaunch has to reconstruct, and the half a *child* cannot do without.
    ///
    /// A root's cwd is derivable: it is the working tree of the project this supervisor is keyed
    /// on. A child's is not. Under [`Isolation::Worktree`](crate::contract::Isolation::Worktree) it
    /// is a linked worktree marion created under `.marion/worktrees/…` on a `marion/<task-id>`
    /// branch; under `SharedCwd` it is the caller's own directory. Nothing else on the journal says
    /// which of the two it was or where it is, and a harness resumes a session only from the cwd it
    /// was created in — so without this record a child's resume could only be refused by name.
    ///
    /// [`Workspace`](crate::contract::Workspace) rather than a bare path because the *kind* is
    /// load-bearing on the way back in: a worktree relaunch must reuse the existing tree and its
    /// branch (creating a second one would be a second tree the resumed session has never seen),
    /// and a `SharedCwd` relaunch must retake §6.6's occupancy claim. One value carries the cwd and
    /// the isolation kind together, so the two can never be recorded and read apart.
    ///
    /// **Additive**, this enum's rule: `#[serde(default)]` so older journals replay, and
    /// `skip_serializing_if` so a record without one is byte-identical to what earlier builds
    /// wrote. `None` means *the journal does not say*, and a reader that needs one refuses by name
    /// rather than relaunching in whatever directory is at hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::contract::Workspace>,
    /// **The profile this session ran under** — the name in the operator's `profiles.toml` whose
    /// directory the harness was pointed at. A resume reads it so the conversation continues on
    /// the account that owns it, never on whatever profile resolves today. `None` is the
    /// harness's own default login (or a record written before profiles existed).
    ///
    /// **Additive**: `#[serde(default)]` and `skip_serializing_if`, so a node without a profile
    /// writes exactly what earlier builds wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// See [`RecordKind::RetiredHarness`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetiredHarness {
    pub agent_id: AgentId,
    /// The retired harness's wire spelling, as the line wrote it.
    pub harness: String,
    /// The kind the line was written as: `SpawnIntent`, `SessionObserved` or `ProfileFailover`.
    pub was: String,
    /// On a `SpawnIntent`, the node's immutable placement — so the tree keeps the node, its
    /// parent edge and its children's. `None` on the other two kinds, which place nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<RetiredPlacement>,
}

/// The part of a retired node's `SpawnIntent` that places it in the tree. The launch-shaped
/// fields (bounds, verification, race and workflow seats) are dropped: nothing will launch it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetiredPlacement {
    pub parent_id: Option<AgentId>,
    pub agent_type: String,
    pub depth: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
}

/// See [`RecordKind::BudgetCrossed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetCrossed {
    /// The node whose budget it is — for a tree limit, the ancestor whose subtree spent it.
    pub agent_id: AgentId,
    pub scope: crate::budget::BudgetScope,
    pub level: crate::budget::BudgetLevel,
    pub spent: crate::price::Usd,
    pub limit: crate::price::Usd,
    /// How the spend was priced ([`crate::price::Basis`]).
    pub basis: crate::price::Basis,
}

/// See [`RecordKind::ProfileFailover`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFailover {
    pub agent_id: AgentId,
    pub harness: Harness,
    /// The profile whose run failed.
    pub from: String,
    /// The next profile the agent type listed, which the node was relaunched on.
    pub to: String,
    /// Why — only ever `auth`: an expired or refused login is the one cause that fails over.
    pub cause: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractPersisted {
    /// The node the contract is *about* — the child. `requester` is the node that asked.
    pub agent_id: AgentId,
    pub task_id: TaskId,
    pub requester: AgentId,
    /// `Some` iff the contract carries a `Completion` (§6.7): `None` while the run is live, and
    /// `None` if it ended unobserved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ResultStatus>,
    /// **A reviewer's tally**, on a reviewer node's contract only: marion's count and decision,
    /// never the findings' text (see [`crate::review::ReviewTally`]). Additive: absent on every
    /// other contract, so those records are byte-identical to what earlier builds wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<crate::review::ReviewTally>,
    /// **How many files the node changed**, counting any the contract's cap left out: its
    /// contract's `changed_paths` and `changed_paths_omitted`, added — what a view sums over a
    /// subtree without reading the contract. `None` on journals written before the field, and
    /// where marion could not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<u32>,
}

/// See [`RecordKind::WiderDelegation`]. `agent_id` is the child's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WiderDelegation {
    pub agent_id: AgentId,
    /// The caller's agent type.
    pub caller_type: String,
    /// The child's agent type, which holds more than its caller on [`Self::axes`].
    pub child_type: String,
    /// The axes the child exceeds its caller on (`write`, `shell`, `read-only`, `containment`,
    /// `approval-mode`, `writable-scope`).
    #[serde(default)]
    pub axes: Vec<String>,
}

/// See [`RecordKind::ForeignPeer`]. `agent_id` is the node whose token was presented.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignPeer {
    pub agent_id: AgentId,
    /// The process that presented it, as the kernel named it at connect; `None` where it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_pid: Option<u32>,
    /// Why the process is not in the node's tree, in a sentence.
    pub why: String,
    /// Whether the hello was refused (`true`) or only recorded and let through.
    pub refused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDenied {
    pub agent_id: AgentId,
    pub tool: String,
    pub reason: String,
}

/// See [`RecordKind::MessageQueued`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageQueued {
    /// The node the message is **for** — the recipient, not the sender (see [`Self::source`]).
    pub agent_id: AgentId,
    /// Marion's own name for this message, shared with the record that resolves it.
    pub message_id: String,
    pub source: MessageSource,
    /// The message's length in bytes. A `u32` because a message is bounded far below it at the
    /// protocol boundary (`proto::params::MAX_STEER_BYTES`).
    pub len: u32,
    /// The lowercase hex SHA-256 of the message's bytes.
    pub sha256: String,
}

/// Who a queued message is from. Externally tagged, as [`RecordKind`] is: `"Operator"`,
/// `{"Ancestor":"<agent id>"}`, `{"ChildEnded":{…}}`, `"ReportRequested"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageSource {
    /// A client speaking for the operator.
    Operator,
    /// A node above the recipient in the tree, named.
    Ancestor(AgentId),
    /// Marion itself, announcing that one of the recipient's children ended. `status` is the
    /// terminal as the child's contract spells it.
    ChildEnded {
        child: AgentId,
        task_id: TaskId,
        status: String,
    },
    /// Marion itself, asking a child that ended a turn without calling `report` to report — at
    /// most once per node (§7.6's grace turn).
    ReportRequested,
    /// Marion itself, warning the recipient that its budget's warn line is crossed.
    BudgetWarning {
        scope: crate::budget::BudgetScope,
        spent: crate::price::Usd,
        limit: crate::price::Usd,
    },
    /// Marion itself, announcing that a race the recipient backgrounded was decided, and which
    /// seat's node won (none where no seat passed).
    RaceDecided {
        race_id: crate::race::RaceId,
        winner: Option<AgentId>,
    },
}

/// See [`RecordKind::MessageDelivered`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDelivered {
    pub agent_id: AgentId,
    pub message_id: String,
    /// The verb that carried it — the harness-facing operation, spelled by the writer.
    pub via: String,
    /// Why this delivery departed from its lane's usual rule, when it did — marion's own words,
    /// never the message. Absent on every ordinary delivery, and on records written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// See [`RecordKind::MessageDropped`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDropped {
    pub agent_id: AgentId,
    pub message_id: String,
    pub reason: String,
}

/// Encoding refused a record. Both variants are refusals rather than repairs, for the same reason:
/// a shortened record is a *different* record, and one that parses.
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error(
        "a journal record of {0} bytes exceeds the {MAX_RECORD_BYTES}-byte cap that makes an \
         O_APPEND write atomic against a concurrent writer; refused rather than truncated, since \
         a truncated record would deserialize as a different one"
    )]
    TooLarge(usize),
    #[error("serializing a journal record: {0}")]
    Json(#[from] serde_json::Error),
}

/// One record as its line, newline included. **The only place a record becomes bytes.**
pub fn encode(record: &JournalRecord) -> Result<Vec<u8>, EncodeError> {
    let mut line = serde_json::to_vec(record)?;
    line.push(b'\n');
    if line.len() > MAX_RECORD_BYTES {
        return Err(EncodeError::TooLarge(line.len()));
    }
    debug_assert!(
        line[..line.len() - 1].iter().all(|b| *b != b'\n'),
        "compact JSON escapes newlines; a raw one would forge a frame boundary"
    );
    Ok(line)
}

/// One line back to a record. `None` for anything that is not a complete, valid record — replay
/// treats that as the end of the intact prefix.
///
/// A line that is a complete record of a kind naming a **retired** harness decodes as
/// [`RecordKind::RetiredHarness`]: it was valid when written, and a retirement must not turn an
/// operator's history into a truncated journal. Nothing else is rescued — a line naming a harness
/// that never existed is still not a record.
pub fn decode(line: &[u8]) -> Option<JournalRecord> {
    serde_json::from_slice(line)
        .ok()
        .or_else(|| decode_retired(line))
}

/// [`decode`]'s retired-harness reading: the record's own header, and a [`RetiredHarness`] in
/// place of the kind whose `harness` no longer parses.
fn decode_retired(line: &[u8]) -> Option<JournalRecord> {
    #[derive(Deserialize)]
    struct Header {
        writer: WriterId,
        seq: u64,
        ts: crate::encoding::SystemTime,
        mono_ns: u64,
        provenance: Provenance,
        #[serde(default)]
        src_seq: Option<SrcSeq>,
        kind: std::collections::BTreeMap<String, serde_json::Value>,
    }
    #[derive(Deserialize)]
    struct Named {
        agent_id: AgentId,
        harness: String,
    }
    let h: Header = serde_json::from_slice(line).ok()?;
    let mut kinds = h.kind.into_iter();
    let (was, body) = kinds.next()?;
    if kinds.next().is_some() {
        return None;
    }
    let named: Named = serde_json::from_value(body.clone()).ok()?;
    crate::harness::retired(&named.harness)?;
    let placement = match was.as_str() {
        "SpawnIntent" => Some(serde_json::from_value::<RetiredPlacement>(body).ok()?),
        "SessionObserved" | "ProfileFailover" => None,
        _ => return None,
    };
    Some(JournalRecord {
        writer: h.writer,
        seq: h.seq,
        ts: h.ts,
        mono_ns: h.mono_ns,
        provenance: h.provenance,
        src_seq: h.src_seq,
        kind: RecordKind::RetiredHarness(RetiredHarness {
            agent_id: named.agent_id,
            harness: named.harness,
            was,
            placement,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::SystemTime;

    fn rec(kind: RecordKind) -> JournalRecord {
        JournalRecord {
            writer: WriterId("w-1".into()),
            seq: 3,
            ts: SystemTime::from_unix_millis(1_785_625_628_619),
            mono_ns: 42,
            provenance: Provenance::marion(),
            src_seq: None,
            kind,
        }
    }

    fn intent() -> RecordKind {
        RecordKind::SpawnIntent(SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: AgentId("a-1".into()),
            parent_id: Some(AgentId("root".into())),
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

    /// **`StateChanged.reason` is additive on the wire**: absent when `None`, so every record an
    /// older reader parsed is byte-identical, and an older record reads back as `None`.
    #[test]
    fn a_state_change_without_a_reason_is_written_and_read_as_before() {
        let plain = RecordKind::StateChanged(StateChanged {
            agent_id: AgentId("a".into()),
            state: NodeState::Running,
            reason: None,
        });
        let line = serde_json::to_string(&plain).unwrap();
        assert!(!line.contains("reason"), "{line}");
        let old: RecordKind =
            serde_json::from_str(r#"{"StateChanged":{"agent_id":"a","state":"Running"}}"#).unwrap();
        assert_eq!(old, plain);
    }
    #[test]
    fn a_record_pins_its_wire_shape() {
        // The whole envelope, byte for byte. Every field here is read by a replayer that may be a
        // different build of marion than the one that wrote it.
        assert_eq!(
            serde_json::to_value(rec(intent())).unwrap(),
            serde_json::json!({
                "writer": "w-1",
                "seq": 3,
                "ts": "2026-08-01T23:07:08.619Z",
                "mono_ns": 42,
                "provenance": {
                    "source": "Marion",
                    "source_id": null,
                    "observed_live": true,
                    "authoritative": true,
                    "completeness": "Complete",
                    "transformation": "Native",
                },
                "kind": {"SpawnIntent": {
                    "agent_id": "a-1",
                    "parent_id": "root",
                    "agent_type": "codex-impl",
                    "harness": "codex",
                    "depth": 1,
                    "task_id": "t-1",
                }},
            }),
            "the harness must still be the bare wire string `codex`, as `ChildRef` writes it"
        );
    }

    #[test]
    fn an_absent_src_seq_is_absent_from_the_wire_not_null() {
        let json = serde_json::to_string(&rec(intent())).unwrap();
        assert!(
            !json.contains("src_seq"),
            "§4.2: where there is no ordering evidence the record must not imply any; got {json}"
        );
        let with = JournalRecord {
            src_seq: Some(SrcSeq::Predecessor(crate::ir::EventId("u-9".into()))),
            ..rec(intent())
        };
        assert!(
            serde_json::to_string(&with)
                .unwrap()
                .contains(r#""src_seq":{"Predecessor":"u-9"}"#)
        );
    }

    #[test]
    fn every_kind_round_trips_through_a_line() {
        let exit = ProcessExit {
            code: Some(0),
            signal: None,
            description: "clean exit".into(),
        };
        let kinds = [
            intent(),
            RecordKind::Spawned(Spawned {
                repo_config_held: Default::default(),
                agent_id: AgentId("a-1".into()),
                harness_version: "2.1.220".into(),
                model: Some("gpt-5.4".into()),
                pid: Some(4242),
                start_id: None,
                provider: None,
                route: None,
                credential: None,
            }),
            RecordKind::SpawnAborted(SpawnAborted {
                agent_id: AgentId("a-1".into()),
                reason: "the bridge never handshook within 30 s".into(),
            }),
            RecordKind::StateChanged(StateChanged {
                agent_id: AgentId("a-1".into()),
                state: NodeState::Blocked(crate::node::BlockReason::Descendants),
                reason: None,
            }),
            RecordKind::Exited(Exited {
                agent_id: AgentId("a-1".into()),
                status: ExitStatus::Ok,
                exit: exit.clone(),
            }),
            RecordKind::ReapIntent(ReapIntent {
                agent_id: AgentId("a-1".into()),
                reason: "idle memory reclaim".into(),
            }),
            RecordKind::ReapConfirmed(ReapConfirmed {
                agent_id: AgentId("a-1".into()),
            }),
            RecordKind::KillIntent(KillIntent {
                agent_id: AgentId("a-1".into()),
                was: NodeState::Running,
            }),
            RecordKind::KillConfirmed(KillConfirmed {
                agent_id: AgentId("a-1".into()),
                exit: ProcessExit {
                    code: None,
                    signal: Some(9),
                    description: "marion sent SIGKILL".into(),
                },
            }),
            RecordKind::CancelRequested(CancelRequested {
                agent_id: AgentId("a-1".into()),
                was: NodeState::Running,
                by: CancelBy::Operator,
                verb: "channel".into(),
                grace: crate::encoding::Millis(std::time::Duration::from_millis(5_000)),
            }),
            RecordKind::CancelRequested(CancelRequested {
                agent_id: AgentId("a-2".into()),
                was: NodeState::Idle,
                by: CancelBy::Cascade {
                    from: AgentId("a-1".into()),
                },
                verb: "none".into(),
                grace: crate::encoding::Millis(std::time::Duration::ZERO),
            }),
            RecordKind::CancelRequested(CancelRequested {
                agent_id: AgentId("a-3".into()),
                was: NodeState::Running,
                by: CancelBy::Node {
                    caller: AgentId("root".into()),
                },
                verb: "keys".into(),
                grace: crate::encoding::Millis(std::time::Duration::from_millis(1_500)),
            }),
            RecordKind::ContractPersisted(ContractPersisted {
                changed: None,
                review: None,
                agent_id: AgentId("a-1".into()),
                task_id: TaskId("t-1".into()),
                requester: AgentId("root".into()),
                status: Some(ExitStatus::Unreported),
            }),
            RecordKind::PermissionDenied(PermissionDenied {
                agent_id: AgentId("root".into()),
                tool: "Bash".into(),
                reason: "the root's Blocked bound expired unanswered".into(),
            }),
            RecordKind::SessionObserved(SessionObserved {
                agent_id: AgentId("a-1".into()),
                harness: Harness::Codex,
                session_id: "thr_01".into(),
                pane: false,
                workspace: None,
                profile: None,
            }),
            RecordKind::SupervisorExited(SupervisorExited {}),
            RecordKind::SpawnIntent(SpawnIntent {
                budget: Some(crate::budget::Budget {
                    usd: Some(crate::price::Usd::from_micros(500_000)),
                    tree_usd: Some(crate::price::Usd::from_micros(2_000_000)),
                    warn_pct: 90,
                }),
                ..match intent() {
                    RecordKind::SpawnIntent(i) => i,
                    _ => unreachable!(),
                }
            }),
            RecordKind::BudgetCrossed(BudgetCrossed {
                agent_id: AgentId("a-1".into()),
                scope: crate::budget::BudgetScope::Tree,
                level: crate::budget::BudgetLevel::Stop,
                spent: crate::price::Usd::from_micros(2_000_512),
                limit: crate::price::Usd::from_micros(2_000_000),
                basis: crate::price::Basis::Fallback,
            }),
            RecordKind::CancelRequested(CancelRequested {
                agent_id: AgentId("a-2".into()),
                was: NodeState::Running,
                by: CancelBy::Budget {
                    owner: AgentId("a-1".into()),
                    scope: crate::budget::BudgetScope::Tree,
                    spent: crate::price::Usd::from_micros(2_000_512),
                    limit: crate::price::Usd::from_micros(2_000_000),
                    basis: crate::price::Basis::Fallback,
                    priced: crate::price::Priced {
                        models: vec!["gpt-5-codex".into()],
                        subscription: true,
                    },
                },
                verb: "none".into(),
                grace: crate::encoding::Millis(std::time::Duration::ZERO),
            }),
        ];
        let kinds = kinds.into_iter().chain(message_records());
        for kind in kinds {
            let r = rec(kind);
            let line = encode(&r).unwrap();
            assert_eq!(line.last(), Some(&b'\n'));
            assert_eq!(decode(&line[..line.len() - 1]).as_ref(), Some(&r));
        }
    }

    /// **A root is no parent and no contract; a parentless node with a contract is not one.** The
    /// operator's own session and a contracted node the operator asked for directly both have no
    /// parent, and only the contract tells them apart.
    #[test]
    fn a_root_has_neither_a_parent_nor_a_contract() {
        let intent = |parent: Option<&str>, task: Option<&str>| SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: AgentId("a".into()),
            parent_id: parent.map(|p| AgentId(p.into())),
            agent_type: "claude".into(),
            harness: Harness::ClaudeCode,
            depth: u32::from(parent.is_some() || task.is_some()),
            task_id: task.map(|t| crate::contract::TaskId(t.into())),
            timeout_secs: None,
            verification: vec![],
            race: None,
            workflow: None,
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        };
        assert!(intent(None, None).is_root(), "the operator's own session");
        assert!(
            !intent(None, Some("t")).is_root(),
            "a top-level contracted node"
        );
        assert!(!intent(Some("p"), Some("t")).is_root(), "a child");
    }

    /// **A step node's intent names its workflow step, and an ordinary intent is unchanged**: the
    /// seat's round and part appear only when they are not 0, and no seat writes no key.
    #[test]
    fn a_step_nodes_intent_names_its_seat_and_an_ordinary_one_is_unchanged() {
        let mut intent = SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: AgentId("a".into()),
            parent_id: None,
            agent_type: "claude".into(),
            harness: Harness::ClaudeCode,
            depth: 1,
            task_id: Some(crate::contract::TaskId("t".into())),
            timeout_secs: None,
            verification: vec![],
            race: None,
            workflow: None,
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        };
        let plain = serde_json::to_string(&RecordKind::SpawnIntent(intent.clone())).unwrap();
        assert!(!plain.contains("workflow"), "{plain}");
        intent.workflow = Some(crate::workflow::WorkflowSeat {
            wf_id: crate::workflow::WorkflowId("w".into()),
            step: 2,
            round: 0,
            part: 1,
        });
        let line = serde_json::to_string(&RecordKind::SpawnIntent(intent.clone())).unwrap();
        assert!(
            line.contains(r#""workflow":{"wf_id":"w","step":2,"part":1}"#),
            "{line}"
        );
        assert_eq!(
            serde_json::from_str::<RecordKind>(&line).unwrap(),
            RecordKind::SpawnIntent(intent)
        );
    }

    #[test]
    fn the_barrier_set_is_section_4_3s_list_and_its_intents() {
        let a = AgentId("a".into());
        assert!(
            RecordKind::SpawnIntent(SpawnIntent {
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
            })
            .is_barrier()
        );
        assert!(
            RecordKind::ReapIntent(ReapIntent {
                agent_id: a.clone(),
                reason: String::new()
            })
            .is_barrier()
        );
        assert!(
            RecordKind::ReapConfirmed(ReapConfirmed {
                agent_id: a.clone()
            })
            .is_barrier()
        );
        assert!(
            RecordKind::KillIntent(KillIntent {
                agent_id: a.clone(),
                was: NodeState::Running,
            })
            .is_barrier()
        );
        assert!(
            RecordKind::KillConfirmed(KillConfirmed {
                agent_id: a.clone(),
                exit: ProcessExit {
                    code: None,
                    signal: Some(9),
                    description: "confirmed".into(),
                },
            })
            .is_barrier()
        );
        assert!(
            RecordKind::CancelRequested(CancelRequested {
                agent_id: a.clone(),
                was: NodeState::Running,
                by: CancelBy::Operator,
                verb: "none".into(),
                grace: crate::encoding::Millis(std::time::Duration::ZERO),
            })
            .is_barrier(),
            "the intent is durable before the first abort byte"
        );
        assert!(RecordKind::SupervisorExited(SupervisorExited {}).is_barrier());
        // Not barriers: losing one costs a stale replay, not an untracked process (§4.3).
        assert!(
            !RecordKind::StateChanged(StateChanged {
                agent_id: a.clone(),
                state: NodeState::Running,
                reason: None,
            })
            .is_barrier()
        );
        assert!(
            !RecordKind::ContractPersisted(ContractPersisted {
                changed: None,
                review: None,
                agent_id: a.clone(),
                task_id: TaskId("t".into()),
                requester: a,
                status: None,
            })
            .is_barrier()
        );
    }

    #[test]
    fn an_older_record_still_deserializes() {
        // Written by a build that had no `src_seq`, no `model`, no `pid` and no `status` — every
        // field this module marks `#[serde(default)]`. The rule is additive-only, and this is the
        // test that would fail the day someone makes a field required.
        let old = br#"{"writer":"w-0","seq":0,"ts":"2026-08-01T23:07:08.619Z","mono_ns":1,
            "provenance":{"source":"Marion"},
            "kind":{"Spawned":{"agent_id":"a-1","harness_version":"2.1.220"}}}"#;
        let compact: Vec<u8> = old.iter().copied().filter(|b| *b != b'\n').collect();
        let r = decode(&compact).expect("an older record must still read");
        assert_eq!(r.src_seq, None);
        match r.kind {
            RecordKind::Spawned(s) => {
                assert_eq!(s.harness_version, "2.1.220");
                assert_eq!(s.model, None);
                assert_eq!(s.pid, None);
                assert_eq!(s.start_id, None);
            }
            other => panic!("{other:?}"),
        }
    }

    /// **`start_id` is additive in both directions, which is what lets it be added at all.**
    ///
    /// This enum's rule is that an existing variant may only gain `#[serde(default)]` fields, and
    /// the reason is stated as *"an older record must still deserialize"* — the property the
    /// journal's whole value rests on. The half that rule does not say out loud, and that matters
    /// just as much here, is the **forward** direction: a build that has the field but nothing to
    /// put in it must keep writing exactly what the previous build wrote. Otherwise every existing
    /// journal gains a `"start_id":null` at the first append, every byte-comparison fixture moves,
    /// and the change stops being additive in practice however additive it is in principle.
    #[test]
    fn a_spawned_without_a_start_id_is_byte_identical_to_what_the_previous_build_wrote() {
        let without = Spawned {
            repo_config_held: Default::default(),
            agent_id: AgentId("a-1".into()),
            harness_version: "2.1.220".into(),
            model: None,
            pid: Some(4242),
            start_id: None,
            provider: None,
            route: None,
            credential: None,
        };
        let line = serde_json::to_string(&RecordKind::Spawned(without)).unwrap();
        assert_eq!(
            line, r#"{"Spawned":{"agent_id":"a-1","harness_version":"2.1.220","pid":4242}}"#,
            "`skip_serializing_if` is what keeps this true — without it the field would appear as \
             `null` on every record marion has ever written"
        );

        let with = Spawned {
            repo_config_held: Default::default(),
            agent_id: AgentId("a-1".into()),
            harness_version: "2.1.220".into(),
            model: None,
            pid: Some(4242),
            start_id: Some(crate::node::StartId("darwin-p_starttime:ab".into())),
            provider: None,
            route: None,
            credential: None,
        };
        let line = serde_json::to_string(&RecordKind::Spawned(with.clone())).unwrap();
        assert!(
            line.contains(r#""start_id":"darwin-p_starttime:ab""#),
            "and when there is one it is a plain string, not a wrapper object: {line}"
        );
        assert_eq!(
            serde_json::from_str::<RecordKind>(&line).unwrap(),
            RecordKind::Spawned(with),
            "round-trips, so a replay reads back the identity a spawn recorded"
        );
    }

    /// **The bound is additive in both directions, for [`Spawned::start_id`]'s reasons.**
    ///
    /// An intent written before the field existed must still replay — it does, as `None`, which a
    /// reader resolves through the agent type exactly as it did before the field was added — and a
    /// build that has the field but no bound to record must write the byte-identical line the
    /// previous build wrote.
    #[test]
    fn a_spawn_intent_carries_its_bound_and_omits_it_when_there_is_none() {
        let without = SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: AgentId("a-1".into()),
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
        };
        assert_eq!(
            serde_json::to_string(&RecordKind::SpawnIntent(without)).unwrap(),
            r#"{"SpawnIntent":{"agent_id":"a-1","parent_id":null,"agent_type":"claude","harness":"claude-code","depth":0}}"#,
            "`skip_serializing_if` is what keeps an unbounded intent byte-identical to what every \
             build before this field wrote"
        );

        let with = SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: AgentId("a-1".into()),
            parent_id: None,
            agent_type: "claude".into(),
            harness: Harness::ClaudeCode,
            depth: 0,
            task_id: None,
            timeout_secs: Some(300),
            verification: vec![],
            race: None,
            workflow: None,
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        };
        let line = serde_json::to_string(&RecordKind::SpawnIntent(with.clone())).unwrap();
        assert!(
            line.contains(r#""timeout_secs":300"#),
            "an operator's `--timeout 300` is on the record as a plain number: {line}"
        );
        assert_eq!(
            serde_json::from_str::<RecordKind>(&line).unwrap(),
            RecordKind::SpawnIntent(with),
            "round-trips, so replay reads back the clock the launch resolved"
        );

        // An intent from a build that predates the field.
        let old = br#"{"SpawnIntent":{"agent_id":"a-1","parent_id":null,"agent_type":"claude",
            "harness":"claude-code","depth":0}}"#;
        let compact: Vec<u8> = old.iter().copied().filter(|b| *b != b'\n').collect();
        match serde_json::from_slice::<RecordKind>(&compact).expect("an older intent must read") {
            RecordKind::SpawnIntent(i) => assert_eq!(
                i.timeout_secs, None,
                "the journal does not say, which is not the same as 900"
            ),
            other => panic!("{other:?}"),
        }
    }

    /// **A repository-config path is the operator's only while its digest is exactly as
    /// recorded**: changed, new, or unreadable on either side is held, and the record round-trips
    /// on the intent so a resume holds the tree to the same snapshot.
    #[test]
    fn a_trust_record_holds_every_path_not_exactly_as_recorded() {
        let snap = |rows: &[(&str, Option<&str>)]| {
            RepoConfigSnapshot(
                rows.iter()
                    .map(|(p, d)| (p.to_string(), d.map(str::to_string)))
                    .collect(),
            )
        };
        let was = snap(&[
            (".mcp.json", Some("aa")),
            (".codex/config.toml", Some("bb")),
            (".pi", None),
        ]);
        assert!(was.held(&snap(&[(".mcp.json", Some("aa"))])).is_empty());
        assert_eq!(
            was.held(&snap(&[
                (".mcp.json", Some("aa")),
                (".codex/config.toml", Some("cc")),
                (".pi", None),
                (".opencode", Some("dd")),
            ])),
            vec![".codex/config.toml", ".opencode", ".pi"],
            "changed, unrecorded and unreadable are each held"
        );
        assert_eq!(
            was.held(&snap(&[(".mcp.json", None)])),
            vec![".mcp.json"],
            "a path unreadable now is held even where it was recorded"
        );

        let intent = SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: AgentId("a-1".into()),
            parent_id: None,
            agent_type: "claude".into(),
            harness: Harness::ClaudeCode,
            depth: 0,
            task_id: None,
            timeout_secs: None,
            verification: vec![],
            race: None,
            workflow: None,
            run: None,
            base: None,
            report_schema: None,
            trust: TrustRecord {
                head: Some(crate::contract::Oid("c0ffee".into())),
                checkout_root: None,
                repo_config: Some(was),
            },
        };
        let line = serde_json::to_string(&RecordKind::SpawnIntent(intent.clone())).unwrap();
        assert!(
            line.contains(
                r#""trust":{"head":"c0ffee","repo_config":{".codex/config.toml":"bb",".mcp.json":"aa",".pi":null}}"#
            ),
            "{line}"
        );
        assert_eq!(
            serde_json::from_str::<RecordKind>(&line).unwrap(),
            RecordKind::SpawnIntent(intent)
        );
    }

    /// **The verification lines are additive in both directions, for the bound's reasons.** An
    /// intent written before the field existed replays as *no lines* — which is what a resumed
    /// child ran with before the lines were journaled — and an intent with none writes the
    /// byte-identical line every earlier build wrote.
    #[test]
    fn a_spawn_intent_carries_its_verification_and_omits_it_when_there_is_none() {
        let intent = |verification: Vec<String>| SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: AgentId("a-1".into()),
            parent_id: Some(AgentId("r-1".into())),
            agent_type: "codex".into(),
            harness: Harness::Codex,
            depth: 1,
            task_id: None,
            timeout_secs: None,
            verification,
            race: None,
            workflow: None,
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        };
        assert_eq!(
            serde_json::to_string(&RecordKind::SpawnIntent(intent(vec![]))).unwrap(),
            r#"{"SpawnIntent":{"agent_id":"a-1","parent_id":"r-1","agent_type":"codex","harness":"codex","depth":1}}"#,
            "`skip_serializing_if` keeps an intent without verification byte-identical to what \
             every build before this field wrote"
        );

        let with = intent(vec!["cargo test".into(), "touch VERIFIED".into()]);
        let line = serde_json::to_string(&RecordKind::SpawnIntent(with.clone())).unwrap();
        assert!(
            line.contains(r#""verification":["cargo test","touch VERIFIED"]"#),
            "the lines are on the record in order, as plain strings: {line}"
        );
        assert_eq!(
            serde_json::from_str::<RecordKind>(&line).unwrap(),
            RecordKind::SpawnIntent(with),
            "round-trips, so a resumed child re-runs what its spawn asked for"
        );

        // An intent from a build that predates the field.
        let old = r#"{"SpawnIntent":{"agent_id":"a-1","parent_id":"r-1","agent_type":"codex","harness":"codex","depth":1}}"#;
        match serde_json::from_str::<RecordKind>(old).expect("an older intent must read") {
            RecordKind::SpawnIntent(i) => assert!(
                i.verification.is_empty(),
                "an older journal names no lines, and replay invents none"
            ),
            other => panic!("{other:?}"),
        }
    }

    /// **`review_of` is additive the same way**: a reviewer's intent names the node it reviews
    /// and round-trips, and every other intent writes the line earlier builds wrote.
    #[test]
    fn a_spawn_intent_names_the_node_it_reviews_and_omits_it_otherwise() {
        let intent = |review_of: Option<AgentId>| SpawnIntent {
            budget: None,
            review_of,
            race: None,
            agent_id: AgentId("a-2".into()),
            parent_id: Some(AgentId("a-1".into())),
            agent_type: "claude".into(),
            harness: Harness::ClaudeCode,
            depth: 2,
            task_id: None,
            timeout_secs: None,
            verification: vec![],
            workflow: None,
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        };
        assert_eq!(
            serde_json::to_string(&RecordKind::SpawnIntent(intent(None))).unwrap(),
            r#"{"SpawnIntent":{"agent_id":"a-2","parent_id":"a-1","agent_type":"claude","harness":"claude-code","depth":2}}"#,
        );
        let with = intent(Some(AgentId("a-1".into())));
        let line = serde_json::to_string(&RecordKind::SpawnIntent(with.clone())).unwrap();
        assert!(line.contains(r#""review_of":"a-1""#), "{line}");
        assert_eq!(
            serde_json::from_str::<RecordKind>(&line).unwrap(),
            RecordKind::SpawnIntent(with)
        );
    }

    /// **NC — the supervisor exit is not assigned to a convenient node.** A fabricated id would
    /// make a process-wide event look like part of one task's history, and on an empty forest there
    /// is not even a candidate to fabricate.
    #[test]
    fn the_supervisor_exit_record_has_no_agent_id() {
        let r = rec(RecordKind::SupervisorExited(SupervisorExited {}));
        assert_eq!(r.agent_id(), None);
        assert_eq!(r.kind.agent_id(), None);
    }

    #[test]
    fn a_record_that_would_break_append_atomicity_is_refused_not_truncated() {
        let huge = RecordKind::SpawnAborted(SpawnAborted {
            agent_id: AgentId("a-1".into()),
            reason: "x".repeat(MAX_RECORD_BYTES),
        });
        let e = encode(&rec(huge)).unwrap_err();
        assert!(
            matches!(e, EncodeError::TooLarge(n) if n > MAX_RECORD_BYTES),
            "{e}"
        );
    }

    #[test]
    fn a_newline_in_a_field_is_escaped_and_never_forges_a_frame() {
        // The whole framing argument rests on this: a record's encoding contains exactly one raw
        // newline, its terminator. A description carrying a literal newline must not split it.
        let r = rec(RecordKind::Exited(Exited {
            agent_id: AgentId("a-1".into()),
            status: ExitStatus::Killed,
            exit: ProcessExit {
                code: None,
                signal: Some(9),
                description: "line one\nline two\r\n".into(),
            },
        }));
        let line = encode(&r).unwrap();
        assert_eq!(
            line.iter().filter(|b| **b == b'\n').count(),
            1,
            "one raw newline, the terminator"
        );
        assert_eq!(decode(&line[..line.len() - 1]).as_ref(), Some(&r));
    }

    /// One of each turn-delivery record, and a queued message from each [`MessageSource`].
    fn message_records() -> Vec<RecordKind> {
        let queued = |message_id: &str, source| {
            RecordKind::MessageQueued(MessageQueued {
                agent_id: AgentId("a-1".into()),
                message_id: message_id.into(),
                source,
                len: 12,
                sha256: "ab".repeat(32),
            })
        };
        vec![
            queued("m-1", MessageSource::Operator),
            queued("m-2", MessageSource::Ancestor(AgentId("root".into()))),
            queued(
                "m-3",
                MessageSource::ChildEnded {
                    child: AgentId("c-1".into()),
                    task_id: TaskId("t-1".into()),
                    status: "ok".into(),
                },
            ),
            RecordKind::MessageDelivered(MessageDelivered {
                agent_id: AgentId("a-1".into()),
                message_id: "m-1".into(),
                via: "steer".into(),
                note: None,
            }),
            RecordKind::MessageDropped(MessageDropped {
                agent_id: AgentId("a-1".into()),
                message_id: "m-2".into(),
                reason: "the node ended before its next turn".into(),
            }),
        ]
    }

    /// **A queued message is journaled as its length and digest, never its text.** Every field a
    /// turn-delivery record carries is pinned here, so a `text` added later moves this line.
    #[test]
    fn a_message_record_pins_its_wire_shape_and_carries_no_text() {
        let [operator, ancestor, child_ended, delivered, dropped]: [RecordKind; 5] =
            message_records().try_into().unwrap();
        let sha = "ab".repeat(32);
        assert_eq!(
            serde_json::to_value(&operator).unwrap(),
            serde_json::json!({"MessageQueued": {
                "agent_id": "a-1", "message_id": "m-1", "source": "Operator",
                "len": 12, "sha256": sha,
            }})
        );
        assert_eq!(
            serde_json::to_value(&ancestor).unwrap()["MessageQueued"]["source"],
            serde_json::json!({"Ancestor": "root"})
        );
        assert_eq!(
            serde_json::to_value(&child_ended).unwrap()["MessageQueued"]["source"],
            serde_json::json!({"ChildEnded": {"child": "c-1", "task_id": "t-1", "status": "ok"}})
        );
        assert_eq!(
            serde_json::to_value(&delivered).unwrap(),
            serde_json::json!({"MessageDelivered": {
                "agent_id": "a-1", "message_id": "m-1", "via": "steer",
            }}),
            "no note, no key: an ordinary delivery's bytes are unchanged"
        );
        let noted = RecordKind::MessageDelivered(MessageDelivered {
            agent_id: AgentId("a-1".into()),
            message_id: "m-1".into(),
            via: "pty:paste".into(),
            note: Some("delivered at the grace".into()),
        });
        let wire = serde_json::to_string(&noted).unwrap();
        assert_eq!(
            serde_json::from_str::<RecordKind>(&wire).unwrap(),
            noted,
            "a note round-trips: {wire}"
        );
        assert_eq!(
            serde_json::to_value(&dropped).unwrap(),
            serde_json::json!({"MessageDropped": {
                "agent_id": "a-1", "message_id": "m-2",
                "reason": "the node ended before its next turn",
            }})
        );
    }

    /// **Not barriers**, and each is about the node it names. Losing one on the group-commit timer
    /// costs a stale delivery audit, not an untracked process (§4.3).
    #[test]
    fn a_message_record_is_not_a_barrier_and_names_its_node() {
        for kind in message_records() {
            assert!(!kind.is_barrier(), "{kind:?}");
            assert_eq!(kind.agent_id(), Some(&AgentId("a-1".into())), "{kind:?}");
        }
    }

    /// **Required fields are required, and an unknown source is not guessed into a known one.**
    /// Unknown *keys* are tolerated, as on every neighbouring record: an older build must still
    /// replay the record a newer build extended additively, and a refusal here would read to it
    /// as the end of the journal's intact prefix.
    #[test]
    fn a_message_record_refuses_missing_fields_and_unknown_sources() {
        for bad in [
            r#"{"MessageQueued":{"agent_id":"a","message_id":"m","source":"Stranger","len":1,"sha256":"x"}}"#,
            r#"{"MessageQueued":{"agent_id":"a","message_id":"m","source":"Operator","len":-1,"sha256":"x"}}"#,
            r#"{"MessageDelivered":{"agent_id":"a","message_id":"m"}}"#,
            r#"{"MessageDropped":{"agent_id":"a","reason":"r"}}"#,
        ] {
            assert!(
                serde_json::from_str::<RecordKind>(bad).is_err(),
                "accepted {bad}"
            );
        }
    }

    #[test]
    fn decode_rejects_rather_than_guesses() {
        crate::encoding::assert_decode_rejects_rather_than_guesses(decode, b"{\"writer\":\"w\"");
    }

    /// **A record a supported build wrote about a since-retired harness still decodes**, as
    /// [`RecordKind::RetiredHarness`], with its header intact — and nothing else is rescued: a
    /// harness that never existed, a kind that carries no harness, and a malformed body are still
    /// not records.
    #[test]
    fn a_record_naming_a_retired_harness_decodes_as_retired_and_nothing_else_is_rescued() {
        let line = |kind: &str| {
            format!(
                r#"{{"writer":"w-1","seq":7,"ts":"2026-08-01T23:07:08.619Z","mono_ns":42,"provenance":{{"source":"Marion","source_id":null,"observed_live":true,"authoritative":true,"completeness":"Complete","transformation":"Native"}},"kind":{kind}}}"#
            )
        };
        let intent = line(
            r#"{"SpawnIntent":{"agent_id":"g-1","parent_id":"root","agent_type":"gemini-impl","harness":"gemini","depth":1,"task_id":"t-1","timeout_secs":900}}"#,
        );
        let r = decode(intent.as_bytes()).expect("a retired harness's intent still decodes");
        assert_eq!((r.writer.0.as_str(), r.seq, r.mono_ns), ("w-1", 7, 42));
        assert_eq!(
            r.kind,
            RecordKind::RetiredHarness(RetiredHarness {
                agent_id: AgentId("g-1".into()),
                harness: "gemini".into(),
                was: "SpawnIntent".into(),
                placement: Some(RetiredPlacement {
                    parent_id: Some(AgentId("root".into())),
                    agent_type: "gemini-impl".into(),
                    depth: 1,
                    task_id: Some(TaskId("t-1".into())),
                }),
            })
        );
        assert_eq!(r.agent_id(), Some(&AgentId("g-1".into())));
        for kind in [
            r#"{"SessionObserved":{"agent_id":"g-1","harness":"gemini","session_id":"s"}}"#,
            r#"{"ProfileFailover":{"agent_id":"g-1","harness":"gemini","from":"a","to":"b","cause":"auth"}}"#,
        ] {
            let r = decode(line(kind).as_bytes()).unwrap_or_else(|| panic!("{kind}"));
            assert!(
                matches!(&r.kind, RecordKind::RetiredHarness(h) if h.placement.is_none() && h.harness == "gemini"),
                "{kind}: {:?}",
                r.kind
            );
        }
        for bad in [
            // A name no retired harness had is not rescued as retired: a row's name decodes as its
            // own record (below), and one no row could have is not a record.
            r#"{"SpawnIntent":{"agent_id":"g-1","parent_id":null,"agent_type":"x","harness":"no-such","depth":0}}"#,
            r#"{"SpawnIntent":{"agent_id":"g-1","parent_id":null,"agent_type":"x","harness":"No Such","depth":0}}"#,
            // A retired name where no harness belongs changes nothing.
            r#"{"Spawned":{"agent_id":"g-1","harness_version":"gemini","harness":"gemini"}}"#,
            // An intent missing its depth is not a record, retired or not.
            r#"{"SpawnIntent":{"agent_id":"g-1","parent_id":null,"agent_type":"x","harness":"gemini"}}"#,
        ] {
            let got = decode(line(bad).as_bytes());
            assert!(
                !matches!(&got, Some(r) if matches!(r.kind, RecordKind::RetiredHarness(_))),
                "{bad}: {got:?}"
            );
        }
        assert!(decode(line(r#"{"SpawnIntent":{"harness":"gemini"}}"#).as_bytes()).is_none());
    }

    /// **A record naming a row this process never loaded replays as its own record**, and writes
    /// back byte for byte: a journal a process with other rows wrote is readable here, and only a
    /// launch needs the row.
    #[test]
    fn a_record_naming_an_unloaded_row_round_trips_as_itself() {
        let line = br#"{"writer":"w-1","seq":7,"ts":"2026-08-01T23:07:08.619Z","mono_ns":42,"provenance":{"source":"Marion","source_id":null,"observed_live":true,"authoritative":true,"completeness":"Complete","transformation":"Native"},"kind":{"SpawnIntent":{"agent_id":"n-1","parent_id":null,"agent_type":"goose2","harness":"tb8-goose2","depth":0}}}"#;
        let r = decode(line).expect("an unloaded row's intent decodes");
        let RecordKind::SpawnIntent(intent) = &r.kind else {
            panic!("{:?}", r.kind)
        };
        assert_eq!(intent.harness.as_str(), "tb8-goose2");
        assert!(!intent.harness.is_builtin() && !intent.harness.is_loaded());
        let again = decode(&encode(&r).unwrap()).unwrap();
        assert_eq!(again, r);
    }

    /// **`race` is additive too**: a seat's intent names its race and seat and round-trips, and
    /// the race records round-trip, name no node, and stay far under the record cap at their
    /// largest.
    #[test]
    fn race_records_round_trip_and_stay_small() {
        use crate::race::{
            CANDIDATE_CAP, Candidate, DecidedBy, MAX_SEATS, RaceId, RacePolicy, RaceRole, RaceSeat,
            SeatVerdict,
        };
        let race_id = RaceId("019f0000-0000-7000-8000-00000000000a".into());
        let seat = SpawnIntent {
            agent_id: AgentId("a-2".into()),
            parent_id: Some(AgentId("a-1".into())),
            agent_type: "claude".into(),
            harness: Harness::ClaudeCode,
            depth: 2,
            task_id: None,
            timeout_secs: None,
            verification: vec![],
            review_of: None,
            race: Some(RaceSeat {
                race_id: race_id.clone(),
                role: RaceRole::Candidate(3),
            }),
            budget: None,
            workflow: None,
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        };
        let line = serde_json::to_string(&RecordKind::SpawnIntent(seat.clone())).unwrap();
        assert!(line.contains(r#""race":{"race_id":"019f0000-0000-7000-8000-00000000000a","role":{"Candidate":3}}"#), "{line}");
        assert_eq!(
            serde_json::from_str::<RecordKind>(&line).unwrap(),
            RecordKind::SpawnIntent(seat)
        );

        let widest = "m".repeat(CANDIDATE_CAP);
        let opened = RecordKind::RaceOpened(RaceOpened {
            race_id: race_id.clone(),
            parent_id: Some(AgentId("019f0000-0000-7000-8000-00000000000b".into())),
            policy: RacePolicy::default(),
            seats: vec![
                Candidate {
                    agent_type: widest.clone(),
                    model: Some(widest)
                };
                MAX_SEATS
            ],
        });
        let decided = RecordKind::RaceDecided(RaceDecided {
            race_id,
            winner: None,
            decided_by: DecidedBy::NoPass,
            verdicts: (1..=MAX_SEATS as u8)
                .map(|n| (n, SeatVerdict::Failed))
                .collect(),
        });
        let wf = crate::workflow::WorkflowId("019f0000-0000-7000-8000-00000000000c".into());
        let wf_opened = RecordKind::WorkflowOpened(WorkflowOpened {
            wf_id: wf.clone(),
            name: "ship".into(),
            digest: "0".repeat(64),
            requester: AgentId(crate::workflow::OPERATOR.into()),
            base: Some("f".repeat(40)),
            deadline: None,
            budget_usd: Some(crate::price::Usd::from_micros(2_000_000)),
            step_ids: vec![],
        });
        let wf_decided = RecordKind::WorkflowStepDecided(WorkflowStepDecided {
            wf_id: wf.clone(),
            step: 3,
            round: 2,
            verdict: crate::workflow::StepVerdict::Blocked,
            nodes: vec![AgentId("019f0000-0000-7000-8000-00000000000d".into())],
            note: None,
        });
        let wf_closed = RecordKind::WorkflowClosed(WorkflowClosed {
            wf_id: wf,
            outcome: crate::workflow::Outcome::Failed { step: 3 },
        });
        for kind in [opened, decided, wf_opened, wf_decided, wf_closed] {
            assert!(kind.is_group_record());
            assert_eq!(kind.agent_id(), None);
            assert!(!kind.is_barrier());
            let line = serde_json::to_string(&kind).unwrap();
            assert!(line.len() < MAX_RECORD_BYTES / 4, "{}", line.len());
            assert_eq!(serde_json::from_str::<RecordKind>(&line).unwrap(), kind);
        }
    }
}

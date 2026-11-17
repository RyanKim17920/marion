//! **Turn delivery, supervisor side: one inbox per node** — the queue a message waits in until the
//! node's next turn boundary, whoever it is from.
//!
//! Push (a child's end, announced to its parent) and steer (a parent's or the operator's message
//! into a child) are one mechanism: a message for a node's next turn. The row says *how* a turn is
//! taken ([`marion_harness::spec::TurnDelivery`]); this module is the part that is the same on
//! every row — the queue, who a message is from, what it reads as when it arrives, and the journal
//! records that audit it.
//!
//! # Why marion queues rather than writes
//!
//! S31 (`tests/fixtures/s31-turn-delivery/`) measured every typed surface misbehaving under a write
//! made while a turn is in flight — folded into the running turn with one completion for two
//! messages, or a first prompt that never answers. So every message waits here, and a
//! [`DeliveryPort`] — the node's driver, whichever lane it is — takes it at a turn boundary.
//!
//! # The late-steer race, and why [`Inboxes::take_or_seal`] is one call
//!
//! A driver that finds the queue empty at its node's last turn boundary ends the node. A steer that
//! lands between "the queue is empty" and "the node is gone" would be accepted and then never
//! delivered — a message marion said it would hand over and silently did not. `take_or_seal` makes
//! the check and the seal one step under the inbox's lock, so a concurrent [`Inboxes::enqueue`]
//! either lands before it (and is taken) or after it (and is refused, "node ended"). Never both
//! accepted and lost.
//!
//! # A node owed a child's end is held open
//!
//! A node that backgrounded a child is owed that child's end as a message (§7.6's gate, applied
//! at a turn boundary rather than at process exit). [`Inboxes::owe`] records the debt when the
//! child starts; [`Inboxes::announce`] queues the end and settles the debt in one step. While a
//! debt is open `take_or_seal` does not seal, and [`TurnSource::held`] tells the driver to wait
//! on its port instead of ending the node — so "the child ended" can never land between a
//! driver's "nothing queued" and its seal.
//!
//! # What the journal holds
//!
//! `MessageQueued` / `MessageDelivered` / `MessageDropped`, keyed by the message id — **the
//! message's length and SHA-256, never its text**. They are not barriers (`journal.rs` says why).
//!
//! [`DeliveryPort`]: crate::inbox::DeliveryPort
//! [`Inboxes::take_or_seal`]: crate::inbox::Inboxes::take_or_seal
//! [`Inboxes::enqueue`]: crate::inbox::Inboxes::enqueue
//! [`Inboxes::owe`]: crate::inbox::Inboxes::owe
//! [`Inboxes::announce`]: crate::inbox::Inboxes::announce
//! [`TurnSource::held`]: crate::inbox::TurnSource::held

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

use marion_core::contract::{AgentId, TaskId};
use marion_core::journal::{
    MessageDelivered, MessageDropped, MessageQueued, MessageSource, RecordKind,
};
use marion_harness::spec::{MidTurn, OwedReport, TurnDelivery};

/// Marion's name for one message, shared by the records that audit it.
pub type MessageId = String;

/// The `via` of a child's end the node read for itself ([`Inboxes::received`]): no turn carried
/// it, and `note` says so.
const VIA_READ: &str = "wait";
const READ_NOTE: &str = "the node read this end itself (`wait` or `status`), so no turn carried it";

/// **The node's driver, as the inbox sees it**: something that takes the next message at a turn
/// boundary. The inbox only ever tells it there is one. Each lane (duplex, ACP, continuation, pty,
/// bridge) implements it in its own phase; none is wired yet.
pub trait DeliveryPort: Send + Sync {
    /// A message is waiting. Called after it is queued, outside the inbox's lock.
    fn wake(&self);

    /// This port will never be woken again: its node's inbox closed, or a reopen of the same id
    /// replaced it. A driver that holds a thread for the port lets it go here. Called once,
    /// outside the inbox's lock; a no-op for a driver with nothing to release.
    fn closed(&self) {}

    /// The node is being cancelled: end its running turn early, by the row's abort verb, and take
    /// nothing more. `true` when the driver will send the verb; `false` — the default, for a lane
    /// with no verb — tells the canceller the kill is all there is. Called once, outside the
    /// inbox's lock, after every waiting message was dropped.
    fn abort(&self) -> bool {
        false
    }
}

/// **One node's inbox, as that node's driver holds it** — the same queue as [`Inboxes`], bound
/// to the node, so a lane's driver never names another node's id.
///
/// `take_or_seal` is the only way a driver ends its node, for the late-steer race's reason, and
/// [`Self::held`] is how it tells "nothing now" from "nothing ever": a node owed a background
/// child's end (§7.6) is kept open, and its driver waits on its [`DeliveryPort`] instead of ending.
pub trait TurnSource: Send + Sync {
    /// The oldest waiting message, leaving the inbox open. For a delivery made mid-turn, where the
    /// node is not ending.
    fn take_next(&self) -> Option<Message>;
    /// The oldest waiting message, or — when there is none and nothing is owed — seal the inbox
    /// in the same step. See [`Inboxes::take_or_seal`].
    fn take_or_seal(&self) -> Option<Message>;
    /// A taken message reached the node, by `via`.
    fn delivered(&self, id: &str, via: &str);
    /// A taken message will never reach the node.
    fn dropped(&self, id: &str, reason: &str);
    /// Queue marion's one request that the node report ([`Inboxes::request_report`]). `false`
    /// where nothing was queued: asked already, sealed, or a source that never asks.
    fn request_report(&self) -> bool {
        false
    }
    /// Wake `port` for every message queued from now on (and once now if one waits).
    fn attach_port(&self, port: Arc<dyn DeliveryPort>);
    /// The inbox is still open after a `take_or_seal` found it empty: something is owed to it, so
    /// the driver must wait for its port rather than end the node. `false` for a source that
    /// never holds.
    fn held(&self) -> bool {
        false
    }
}

/// [`TurnSource`] over the supervisor's [`Inboxes`], for one node.
pub struct BoundInbox {
    inboxes: Arc<Inboxes>,
    agent: AgentId,
}

impl BoundInbox {
    pub fn new(inboxes: Arc<Inboxes>, agent: AgentId) -> Self {
        BoundInbox { inboxes, agent }
    }
}

impl TurnSource for BoundInbox {
    fn take_next(&self) -> Option<Message> {
        self.inboxes.take_next(&self.agent)
    }
    fn take_or_seal(&self) -> Option<Message> {
        self.inboxes.take_or_seal(&self.agent)
    }
    fn delivered(&self, id: &str, via: &str) {
        self.inboxes.delivered(&self.agent, id, via);
    }
    fn dropped(&self, id: &str, reason: &str) {
        self.inboxes.dropped(&self.agent, id, reason);
    }
    fn request_report(&self) -> bool {
        self.inboxes.request_report(&self.agent)
    }
    fn attach_port(&self, port: Arc<dyn DeliveryPort>) {
        self.inboxes.attach_port(&self.agent, port);
    }
    fn held(&self) -> bool {
        self.inboxes.held(&self.agent)
    }
}

/// Whether a stretch of a node's stdout holds its `report` call, read the row's way (its adapter's
/// `parse_stream`). What a feed asks with before it lets a child end unreported.
pub type ReportReader = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// **Everything a turn driver needs to take more than the turn it was launched with**: the node's
/// inbox, what its row does with a message that arrives while a turn is running ([`MidTurn`],
/// measured per harness and per ACP agent in S31), and whether its row can be asked for a report
/// it still owes ([`OwedReport`]).
#[derive(Clone)]
pub struct TurnFeed {
    pub source: Arc<dyn TurnSource>,
    pub mid_turn: MidTurn,
    /// What [`Self::boundary`] does with a turn that left the node's report owed — the row's
    /// [`TurnDelivery::owed_report`], narrowed by a lane that finds it cannot carry a turn after
    /// all (a relaunch whose stream named no session).
    pub owed_report: OwedReport,
    /// How to tell a turn that reported from one that did not — a child's feed only, since a root
    /// never reports. `None` owes nothing ([`Self::report_of`]).
    pub reports: Option<ReportReader>,
    /// How to tell a turn that ended on the harness's own failure claim (a usage limit, a refused
    /// key) — which marion does not answer with a request for a report, as the relaunch lane does
    /// not relaunch an involuntary stop. `None` reads no turn as failed.
    pub failures: Option<ReportReader>,
    /// How long a turn may run on after the node's report ([`AfterReport`]): [`REPORT_GRACE`].
    pub report_grace: std::time::Duration,
}

impl TurnFeed {
    /// The feed for a node whose row delivers by `delivery`. A strategy other than a typed turn
    /// cannot reach a typed driver's node mid-turn, so it is held for the boundary.
    pub fn new(source: Arc<dyn TurnSource>, delivery: TurnDelivery) -> Self {
        let mid_turn = match delivery {
            TurnDelivery::TypedTurn { mid_turn, .. } => mid_turn,
            _ => MidTurn::Queue,
        };
        TurnFeed {
            source,
            mid_turn,
            owed_report: delivery.owed_report(),
            reports: None,
            failures: None,
            report_grace: REPORT_GRACE,
        }
    }

    /// The same feed, able to tell a turn that failed ([`Self::failures`]).
    pub fn reading_failures(self, failures: ReportReader) -> Self {
        TurnFeed {
            failures: Some(failures),
            ..self
        }
    }

    /// The same feed, able to tell a reported turn from an unreported one.
    pub fn reading_reports(self, reports: ReportReader) -> Self {
        TurnFeed {
            reports: Some(reports),
            ..self
        }
    }

    /// **Where `since` — what the node wrote since its last turn was delivered — leaves its
    /// report**, read the row's way: [`Report::Excused`] for a feed that reads none (a root's) or
    /// a stretch that holds the harness's own failure claim.
    pub fn report_of(&self, since: &str) -> Report {
        match &self.reports {
            None => Report::Excused,
            Some(reported) if reported(since) => Report::Made,
            Some(_) if self.failures.as_ref().is_some_and(|failed| failed(since)) => {
                Report::Excused
            }
            Some(_) => Report::Owed,
        }
    }

    /// **Whether `stretch` holds the node's report**, read the row's way — `false` for a feed that
    /// reads none. A driver that finds its inbox held only for an owed child's end asks this of
    /// the node's whole stream: a node that reported has concluded (§7.6's reported-early
    /// exemption), so it ends rather than wait, and the end goes to its nearest live ancestor.
    pub fn reported(&self, stretch: &str) -> bool {
        self.reports.as_ref().is_some_and(|r| r(stretch))
    }

    /// [`AfterReport::after_line`], the turn's stream (`turn`, read only when `line` may carry the
    /// report) read the row's way. A feed that reads no report (a root's) never arms the grace.
    pub fn after_line(
        &self,
        state: AfterReport,
        line: &str,
        turn: impl FnOnce() -> String,
    ) -> AfterReport {
        state.after_line(line, self.report_grace, || self.reported(&turn()))
    }

    /// The same feed, its turns given `grace` after a report rather than [`REPORT_GRACE`]: a test's
    /// way to watch the grace run out without waiting a minute for it.
    pub fn with_report_grace(self, grace: std::time::Duration) -> Self {
        TurnFeed {
            report_grace: grace,
            ..self
        }
    }

    /// A message that arrives mid-turn is written at once rather than held for the boundary.
    pub fn folds(&self) -> bool {
        self.mid_turn == MidTurn::Fold
    }

    /// **The decision at every lane's turn boundary** — the duplex, ACP, app-server and
    /// continuation drivers all take it here, in this order:
    ///
    /// 1. **A message already waiting is the next turn**: `carried` (one the lane already holds),
    ///    else the inbox's oldest.
    /// 2. Otherwise a lane that holds for live descendants here ([`Descendants::Gate`]) holds, and
    ///    a message that ends the hold is the next turn.
    /// 3. Otherwise **a turn that left the report owed ([`Report::Owed`]), on a row that can take
    ///    one more ([`OwedReport::AskOnce`]), is answered with marion's one request**, which is
    ///    the next turn ([`Boundary::AskForReport`]). The inbox asks a node at most once, never
    ///    while a backgrounded child's end is still owed to it (that end is its next turn), and
    ///    never once it is cancelled, so the wait for a report is one turn inside the node's clock.
    /// 4. Otherwise the inbox is taken or sealed in one step; an empty inbox still owed a
    ///    background child's end holds ([`Boundary::Hold`]) — unless `reported` (asked only then,
    ///    as it reads the node's whole stream) says the node concluded.
    ///
    /// No turn starts past the node's clock: with `time_left` false, a message that would be the
    /// next turn is dropped by name ([`CLOCK_SPENT`]) with every other waiting one, nothing is
    /// asked, and the decision is [`Boundary::Expired`].
    pub fn boundary(
        &self,
        carried: Option<Message>,
        report: Report,
        time_left: bool,
        descendants: Descendants<'_>,
        reported: impl FnOnce() -> bool,
    ) -> Boundary {
        let waiting = match (carried.or_else(|| self.source.take_next()), descendants) {
            (Some(m), _) => Some(m),
            (None, Descendants::Gate(hold)) => hold(),
            (None, Descendants::AfterSession) => None,
        };
        if let Some(m) = waiting {
            return self.start(m, time_left);
        }
        if time_left && report == Report::Owed && self.owed_report == OwedReport::AskOnce {
            self.source.request_report();
        }
        match self.source.take_or_seal() {
            Some(m) => self.start(m, time_left),
            None if self.source.held() && !reported() => Boundary::Hold,
            None => Boundary::End,
        }
    }

    /// `m` as the next turn, or, past the clock, dropped with every other waiting message.
    fn start(&self, m: Message, time_left: bool) -> Boundary {
        if time_left {
            return match m.source {
                Source::ReportRequested => Boundary::AskForReport(m),
                _ => Boundary::Deliver(m),
            };
        }
        let mut next = Some(m);
        while let Some(m) = next {
            self.source.dropped(&m.id, CLOCK_SPENT);
            next = self.source.take_or_seal();
        }
        Boundary::Expired
    }
}

/// Why a message taken for a node's next turn was dropped at a boundary past the node's clock.
pub const CLOCK_SPENT: &str =
    "the node's wall clock is spent, so no next turn can carry this message";

/// **How long a turn may run on after the node's report** before marion ends it ([`AfterReport`]).
///
/// After `report` a well-behaved harness has one model round trip left: the tool's answer goes back
/// to the model, which closes the turn with a line of text. Sixty seconds covers that round trip on
/// a slow or loaded provider, and is short beside the default wall clock (900 s): a turn still
/// running past it is a harness retrying or looping on work that is already reported (opencode 2.x
/// retried a 503 for minutes after its report, backing off longer each time), and the contract
/// already holds everything it will record.
pub const REPORT_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

/// **The argument every `report` call carries** (its one required field): a line that does not
/// name it cannot be the one that holds the report, so [`AfterReport::after_line`] reads the
/// turn's stream only on a line that does.
const REPORT_ARGUMENT: &str = "narrative";

/// **Where a running turn stands toward the node's report** — the one rule every turn lane holds
/// a turn to once it has reported: armed once, by the first line of the turn that the row reads as
/// its report, then the turn has [`REPORT_GRACE`] to end on its own, after which the lane ends it
/// the way it ends a turn at the wall clock (the row's abort, then the process tree) and records
/// [`AfterReport::Spent`]. The grace is a deadline the lane's own wait already runs to
/// ([`Self::bound`]), so it costs no timer of its own and no wakeup until it is due.
///
/// A new turn marion delivers starts [`AfterReport::Unreported`] again: a report concludes the turn
/// it was made in, and a turn a steer asked for is work of its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AfterReport {
    /// No report in the running turn.
    #[default]
    Unreported,
    /// The node reported at `at`, the moment the line carrying its report arrived; the turn has
    /// until `until` to end.
    Grace {
        until: std::time::Instant,
        at: marion_core::encoding::SystemTime,
    },
    /// The grace ran out with the turn still running, and the lane ended it.
    Spent,
}

impl AfterReport {
    /// The state after the turn's stream gained `line`: [`Self::Grace`] for `grace` from now, the
    /// first time a line that may carry the report finds the turn's stream (`reported`) holding
    /// it; unchanged otherwise.
    pub fn after_line(
        self,
        line: &str,
        grace: std::time::Duration,
        reported: impl FnOnce() -> bool,
    ) -> Self {
        match self {
            AfterReport::Unreported if line.contains(REPORT_ARGUMENT) && reported() => {
                AfterReport::Grace {
                    until: std::time::Instant::now() + grace,
                    at: marion_core::encoding::SystemTime(std::time::SystemTime::now()),
                }
            }
            other => other,
        }
    }

    /// **When the running turn's report arrived**: the instant its grace armed, while it runs.
    /// A lane keeps it past the turn as `reported = after.reported_at().or(reported)`, so the
    /// contract's `timestamps.reported` is the arrival of the last report any turn made — the
    /// report whose narrative the contract states.
    pub fn reported_at(self) -> Option<marion_core::encoding::SystemTime> {
        match self {
            AfterReport::Grace { at, .. } => Some(at),
            AfterReport::Unreported | AfterReport::Spent => None,
        }
    }

    /// **What a wait inside the turn runs to**: the node's `clock`, or the grace's end where that
    /// is earlier.
    pub fn bound(self, clock: std::time::Instant) -> std::time::Instant {
        match self {
            AfterReport::Grace { until, .. } => clock.min(until),
            AfterReport::Unreported | AfterReport::Spent => clock,
        }
    }

    /// [`Self::bound`] for a lane whose clock may be absent (a root with no wall clock).
    pub fn bound_of(self, clock: Option<std::time::Instant>) -> Option<std::time::Instant> {
        match (self, clock) {
            (_, Some(clock)) => Some(self.bound(clock)),
            (AfterReport::Grace { until, .. }, None) => Some(until),
            (AfterReport::Unreported | AfterReport::Spent, None) => None,
        }
    }

    /// **A wait inside the turn reached its bound**: [`Self::Spent`] where the grace was what ran
    /// out (the lane then ends the turn as reported), unchanged where it was the clock.
    pub fn expired(self, clock: Option<std::time::Instant>) -> Self {
        match self {
            AfterReport::Grace { until, .. }
                if std::time::Instant::now() >= until && clock.is_none_or(|c| until < c) =>
            {
                AfterReport::Spent
            }
            other => other,
        }
    }

    /// Whether the lane ended the turn on the grace.
    pub fn spent(self) -> bool {
        self == AfterReport::Spent
    }
}

/// **Where the turn that just ended leaves the node's report** — what [`TurnFeed::boundary`]
/// reads to decide whether to ask for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    /// The turn reported.
    Made,
    /// The turn ended without the report the node owes.
    Owed,
    /// Nothing to ask for: the node owes no report (a root), or its turn ended on the harness's
    /// own failure claim, which a request would not cure.
    Excused,
}

/// **Where a lane holds its node for live descendants** (§7.6): the one difference between lanes
/// the boundary rule keeps, named here rather than left to which driver runs.
pub enum Descendants<'a> {
    /// The node is still in its session at the boundary, and the rule's own hold is the wait: a
    /// backgrounded child's end owed to it is waited for ([`Boundary::Hold`]) as its next turn,
    /// and it is not asked for its report while that end is owed. §7.6's gate runs once, after the
    /// session ends (`run.rs`). The typed lanes (duplex, ACP, app-server), whose event loops wait
    /// on the node's own channel and its inbox, with no registry signal to hold on.
    AfterSession,
    /// The node is a stopped process between runs, so the lane runs §7.6's gate here, before the
    /// rule asks: the hook waits for the node's live descendants on the registry's change signal
    /// and on the inbox, and returns a message that ends the hold early. The continuation lane.
    Gate(&'a mut dyn FnMut() -> Option<Message>),
}

/// What a turn driver does at a turn boundary ([`TurnFeed::boundary`]).
#[derive(Debug)]
pub enum Boundary {
    /// Write this message as the node's next turn.
    Deliver(Message),
    /// **The node's report is owed and its row can take another turn**: marion's one request for
    /// it is the node's next turn, written like any message. Not asked twice, so the node's next
    /// boundary without a message ends it.
    AskForReport(Message),
    /// Nothing waits, and a background child's end is still owed to a node that has not reported:
    /// wait for the node's port, then decide again.
    Hold,
    /// The node's wall clock is spent with a turn still waiting: it takes no more turns, the lane
    /// ends it as timed out, and what waited was dropped by name.
    Expired,
    /// The node takes no more turns: its inbox sealed, or it reported, which concludes it however
    /// much it is owed (§7.6's reported-early exemption). A report still owed here is missing.
    End,
}

impl std::fmt::Debug for TurnFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnFeed")
            .field("mid_turn", &self.mid_turn)
            .field("reads_reports", &self.reports.is_some())
            .finish_non_exhaustive()
    }
}

/// A [`DeliveryPort`] that **latches**: a wake with nobody waiting is kept until it is taken, so a
/// driver that checks between its own steps never misses one that landed in between.
///
/// A [`Self::ringing`] latch also rings a [`crate::wake::Pipe`] on every wake, for a driver that
/// waits in `poll(2)` on the pipe beside its other sources and then [`Self::take`]s. A close is a
/// wake too: a driver holding for an owed message must look again when the inbox seals.
#[derive(Default)]
pub struct Latch {
    set: Mutex<bool>,
    cv: Condvar,
    ring: Option<Arc<crate::wake::Pipe>>,
}

impl Latch {
    /// A latch that also rings `ring` on every wake.
    pub fn ringing(ring: Arc<crate::wake::Pipe>) -> Latch {
        Latch {
            ring: Some(ring),
            ..Latch::default()
        }
    }

    /// Whether a wake landed since the last take, clearing it.
    pub fn take(&self) -> bool {
        std::mem::take(&mut *self.set.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Wait for a wake until `deadline` (forever with `None`), clearing it. `false` on timeout.
    pub fn wait_until(&self, deadline: Option<std::time::Instant>) -> bool {
        let mut set = self.set.lock().unwrap_or_else(|e| e.into_inner());
        while !*set {
            match deadline {
                None => set = self.cv.wait(set).unwrap_or_else(|e| e.into_inner()),
                Some(d) => {
                    let left = d.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        return false;
                    }
                    set = self
                        .cv
                        .wait_timeout(set, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            }
        }
        *set = false;
        true
    }
}

impl DeliveryPort for Latch {
    fn wake(&self) {
        *self.set.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
        if let Some(ring) = &self.ring {
            ring.wake();
        }
    }

    fn closed(&self) {
        self.wake();
    }
}

/// Who a message is from, with what its rendering needs. Richer than the journal's
/// [`MessageSource`] (which it maps onto) by exactly the words the message is prefaced with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A client speaking for the operator — the TUI, the CLI, a top-level `marion mcp`.
    Operator,
    /// A node above the recipient, proved by its token.
    Ancestor {
        agent_id: AgentId,
        agent_type: String,
    },
    /// Marion itself: one of the recipient's backgrounded children (or a root it started) ended.
    ChildEnded {
        child: AgentId,
        task_id: TaskId,
        /// The terminal as the child's contract spells it (`completed`, `failed`, …).
        status: String,
        agent_type: String,
        /// Whether the ended node is a root, which has no contract (§9) and is named as one.
        root: bool,
        /// The ended node's own parent, where it ended first and this is its nearest live
        /// ancestor hearing it instead; `None` for the parent itself.
        relayed_for: Option<AgentId>,
    },
    /// Marion itself, asking a child whose turn ended without a `report` to make one.
    ReportRequested,
    /// Marion itself: the recipient's spend crossed its budget's warn line ([`crate::budget`]).
    BudgetWarning {
        scope: marion_core::budget::BudgetScope,
        spent: marion_core::price::Usd,
        limit: marion_core::price::Usd,
    },
    /// Marion itself: a race the recipient backgrounded was decided. The text is the decision as
    /// a `wait` on the race would return it.
    RaceDecided {
        race_id: marion_core::race::RaceId,
        winner: Option<AgentId>,
        /// The race's seats: a node that read the decision for itself (`wait`) says so by naming
        /// one of them ([`Inboxes::received`]), since each is its child.
        seats: Vec<AgentId>,
    },
}

impl Source {
    /// The journal's spelling of who this is from.
    pub fn journal(&self) -> MessageSource {
        match self {
            Source::Operator => MessageSource::Operator,
            Source::Ancestor { agent_id, .. } => MessageSource::Ancestor(agent_id.clone()),
            Source::ChildEnded {
                child,
                task_id,
                status,
                ..
            } => MessageSource::ChildEnded {
                child: child.clone(),
                task_id: task_id.clone(),
                status: status.clone(),
            },
            Source::ReportRequested => MessageSource::ReportRequested,
            Source::BudgetWarning {
                scope,
                spent,
                limit,
            } => MessageSource::BudgetWarning {
                scope: *scope,
                spent: *spent,
                limit: *limit,
            },
            Source::RaceDecided {
                race_id, winner, ..
            } => MessageSource::RaceDecided {
                race_id: race_id.clone(),
                winner: winner.clone(),
            },
        }
    }
}

/// One queued message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub source: Source,
    pub text: String,
    pub queued_at: SystemTime,
}

/// Why a message was not accepted. Each has one sentence, [`Refusal::sentence`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The node's inbox is sealed: its last turn has been taken and it is ending or ended.
    Ended,
    /// The row has no measured way to deliver a turn to a node of this shape.
    Unsupported { note: &'static str },
    /// The node has no inbox yet — it is still spawning.
    NotReady,
    /// The node is being cancelled: its running turn is being ended and it takes no more.
    Cancelled,
    /// `MessageQueued` could not be journaled, so the message was not accepted.
    Journal(String),
}

impl Refusal {
    pub fn sentence(&self) -> String {
        match self {
            Refusal::Ended => "the node has ended, so no later turn will take this message; \
                               `node/resume` relaunches it"
                .to_string(),
            Refusal::Unsupported { note } => format!(
                "this node's harness has no measured way to take a message into its next turn \
                 in this shape, so marion refuses rather than accept one it cannot hand over: \
                 {note}"
            ),
            Refusal::Cancelled => "the node is being cancelled, so it takes no further turn; \
                                   `node/resume` relaunches it once it has ended"
                .to_string(),
            Refusal::NotReady => "the node is still spawning and has no inbox yet; retry once \
                                  it is running"
                .to_string(),
            Refusal::Journal(e) => {
                format!("marion could not journal the message, so it did not accept it: {e}")
            }
        }
    }
}

/// **What a message reads as when it reaches the node's model** — one renderer for every source
/// and every lane, so a steer arrives worded the same way over a typed turn, a resume or a paste.
pub fn render(msg: &Message) -> String {
    match &msg.source {
        Source::Operator => format!("marion: message from the operator: {}", msg.text),
        Source::Ancestor {
            agent_id,
            agent_type,
        } => format!(
            "marion: message from your parent ({agent_type} {}): {}",
            crate::node_label::short_id(&agent_id.0),
            msg.text
        ),
        Source::ChildEnded {
            task_id,
            agent_type,
            relayed_for: Some(parent),
            ..
        } => relayed_end_text(agent_type, &parent.0, &task_id.0, &msg.text),
        Source::ChildEnded {
            task_id,
            agent_type,
            root,
            ..
        } => child_ended_text(agent_type, *root, &task_id.0, &msg.text),
        Source::ReportRequested => msg.text.clone(),
        Source::BudgetWarning { .. } => msg.text.clone(),
        Source::RaceDecided { race_id, .. } => race_decided_text(&race_id.0, &msg.text),
    }
}

/// **A backgrounded race's decision, told to the node that asked for it** — its seats announce
/// nothing one by one, so this is the one message the race sends.
pub fn race_decided_text(race_id: &str, body: &str) -> String {
    format!(
        "The race you backgrounded as {race_id:?} has been decided; a `wait` on that id returns \
         the same.\n\n{body}"
    )
}

/// **marion's one request for a missing report** ([`Inboxes::request_report`]): a best-effort
/// account of the work done, not a request to do more (§7.6's grace turn).
pub const REPORT_REQUEST: &str = "marion: your turn ended without a call to marion's `report` \
    tool, so whoever delegated this task has not heard what you did. Call `report` now, exactly \
    once, with a one-sentence `narrative` of all the work you did on this task (including any \
    since an earlier report) and the `result_commits` you made. Do not start new work.";

/// **marion's warning that a node's budget is nearly spent** — what its next turn reads.
pub fn budget_warning_text(
    scope: marion_core::budget::BudgetScope,
    spent: marion_core::price::Usd,
    limit: marion_core::price::Usd,
    basis: marion_core::price::Basis,
) -> String {
    let whose = match scope {
        marion_core::budget::BudgetScope::Node => "your budget",
        marion_core::budget::BudgetScope::Tree => {
            "the budget you share with the agents you spawned"
        }
    };
    format!(
        "marion: {spent} of the {limit} of {whose} is spent{}. At {limit} marion stops you and \
         everything below you, keeping the work you committed: wrap up, commit, and report now.",
        basis.note()
    )
}

/// **The announcement that a backgrounded node ended** — what the per-child bridge pushes over
/// MCP today (`mcp.rs`'s `watch`) and what [`render`] makes of a [`Source::ChildEnded`], one text
/// for both. `body` is its few-line summary (`bridge::announcement_of`).
///
/// The push **announces and does not deliver**: the handle stays uncollected, so the parent's
/// `wait` returns the whole result rather than "you already have this".
pub fn child_ended_text(agent_type: &str, root: bool, task_id: &str, body: &str) -> String {
    let node = if root { "root" } else { "child" };
    format!(
        "The {agent_type} {node} you backgrounded as task_id {task_id:?} has ended; a `wait` on \
         that task_id returns its whole result.\n\n{body}"
    )
}

/// **A descendant's end, told to its nearest live ancestor** because the node that backgrounded it
/// had already ended. The ancestor holds no handle for it, so the text points at `status` with no id.
pub fn relayed_end_text(agent_type: &str, parent: &str, task_id: &str, body: &str) -> String {
    format!(
        "The {agent_type} node that {} backgrounded as task_id {task_id:?} has ended. {} had \
         already ended, so marion tells you, its nearest live ancestor; `status` with no id \
         shows the node.\n\n{body}",
        crate::node_label::short_id(parent),
        crate::node_label::short_id(parent),
    )
}

/// `MessageDropped.reason` for a message still waiting when its node was cancelled.
pub const CANCELLED_BEFORE_DELIVERY: &str = "cancelled before delivery";

/// Where the inbox's records go. Injected so the unit tests read them back without a journal.
pub type Sink = Box<dyn Fn(RecordKind) -> Result<(), String> + Send + Sync>;

#[derive(Default)]
struct Inbox {
    queue: VecDeque<Message>,
    port: Option<Arc<dyn DeliveryPort>>,
    sealed: bool,
    /// Announcements this node is owed: one per backgrounded child still running (§7.6). The
    /// inbox cannot seal while any is owed, which is what makes the hold race-free — "the child
    /// ended" and "its announcement is queued" are one step ([`Inboxes::announce`]).
    owed: usize,
    /// Children whose end this node read for itself (`wait`) before marion announced it: their
    /// announcement is resolved as it arrives rather than queued ([`Inboxes::received`]).
    received: std::collections::HashSet<AgentId>,
    /// marion has asked this node for its report ([`Inboxes::request_report`]), which it does
    /// once in the node's life — continuation generations share one inbox, so once per node.
    asked_for_report: bool,
    /// [`Inboxes::cancel`] ran: nothing more is taken or accepted, and the driver ends the node
    /// however much it is owed.
    cancelled: bool,
}

/// Every node's inbox, keyed by the node. Held by the supervisor beside its node table.
pub struct Inboxes {
    boxes: Mutex<HashMap<AgentId, Inbox>>,
    sink: Sink,
}

impl Inboxes {
    pub fn new(sink: Sink) -> Self {
        Inboxes {
            boxes: Mutex::new(HashMap::new()),
            sink,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<AgentId, Inbox>> {
        self.boxes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The node exists and can be queued for. A node opened again — a resumed process under the
    /// same id — gets a fresh, unsealed inbox: its old lifetime's queue was already resolved when
    /// that lifetime was closed.
    pub fn open(&self, agent: &AgentId) {
        let replaced = self.lock().insert(agent.clone(), Inbox::default());
        if let Some(port) = replaced.and_then(|old| old.port) {
            port.closed();
        }
    }

    /// The node's driver is up: it will be woken for every message queued from now on, and once
    /// now if any are already waiting. `false`, and the port left untouched, for a node with no
    /// open inbox — a driver that started a thread for it releases the thread itself.
    pub fn attach_port(&self, agent: &AgentId, port: Arc<dyn DeliveryPort>) -> bool {
        let (waiting, replaced) = {
            let mut boxes = self.lock();
            let Some(inbox) = boxes.get_mut(agent).filter(|b| !b.sealed) else {
                return false;
            };
            let replaced = inbox.port.replace(Arc::clone(&port));
            (!inbox.queue.is_empty(), replaced)
        };
        if let Some(old) = replaced {
            old.closed();
        }
        if waiting {
            port.wake();
        }
        true
    }

    /// Accept `text` for `agent`'s next turn, or say why not. On success `MessageQueued` is
    /// journaled (length and digest only) before the message is visible to a taker.
    ///
    /// The refusals are checked in the order that makes each answer the most useful one: an
    /// ended node says so first; a row with no strategy says so whether or not the node is up yet,
    /// since waiting would not change it; only then is a node with no inbox "still spawning".
    pub fn enqueue(
        &self,
        agent: &AgentId,
        delivery: TurnDelivery,
        source: Source,
        text: String,
    ) -> Result<MessageId, Refusal> {
        self.accept(agent, delivery, source, text, false)
    }

    /// Record that `agent` is owed one announcement — a backgrounded child of it has started —
    /// so its inbox stays open until [`Self::announce`] or [`Self::release`] settles it. `false`
    /// (and nothing recorded) for a node with no inbox or a sealed one: it has taken its last
    /// turn, so there is nothing to hold open.
    pub fn owe(&self, agent: &AgentId) -> bool {
        match self.lock().get_mut(agent) {
            Some(inbox) if !inbox.sealed => {
                inbox.owed += 1;
                true
            }
            _ => false,
        }
    }

    /// [`Self::enqueue`] for an owed announcement: the message is queued and the debt settled
    /// **in one step**, so a driver can never see the debt gone and the message not yet there.
    /// A refusal settles the debt too — the announcement was attempted and will not come again.
    pub fn announce(
        &self,
        agent: &AgentId,
        delivery: TurnDelivery,
        source: Source,
        text: String,
    ) -> Result<MessageId, Refusal> {
        let accepted = self.accept(agent, delivery, source, text, true);
        if accepted.is_err() {
            self.release(agent);
        }
        accepted
    }

    /// Settle one debt with no message: the announcement goes another way (the parent's own lane
    /// pushes it) or nowhere. Wakes the driver, which may be holding for exactly this.
    pub fn release(&self, agent: &AgentId) {
        let port = {
            let mut boxes = self.lock();
            let Some(inbox) = boxes.get_mut(agent) else {
                return;
            };
            inbox.owed = inbox.owed.saturating_sub(1);
            inbox.port.clone()
        };
        if let Some(port) = port {
            port.wake();
        }
    }

    /// **`agent` read `child`'s end for itself** — its `wait` returned it, or its `status` said it
    /// finished — so announcing it too would spend a whole turn on news the node already has.
    /// A queued announcement is withdrawn; one not yet made is resolved the moment it is
    /// ([`Self::announce`]). Either way the journal records it delivered `via: "wait"`, and a
    /// driver held for it is woken. `true` iff a queued announcement was withdrawn.
    pub fn received(&self, agent: &AgentId, child: &AgentId) -> bool {
        let (withdrawn, port) = {
            let mut boxes = self.lock();
            let Some(inbox) = boxes.get_mut(agent).filter(|b| !b.sealed) else {
                return false;
            };
            let at = inbox.queue.iter().position(|m| match &m.source {
                Source::ChildEnded { child: c, .. } => c == child,
                Source::RaceDecided { seats, .. } => seats.contains(child),
                _ => false,
            });
            match at.and_then(|i| inbox.queue.remove(i)) {
                Some(m) => (Some(m.id), inbox.port.clone()),
                None => {
                    inbox.received.insert(child.clone());
                    (None, None)
                }
            }
        };
        if let Some(id) = &withdrawn {
            self.delivered_noting(agent, id, VIA_READ, Some(READ_NOTE));
        }
        if let Some(port) = port {
            port.wake();
        }
        withdrawn.is_some()
    }

    /// **Queue marion's request that `agent` report** ([`REPORT_REQUEST`]), journaled like any
    /// message and taken at the node's boundary like one. **At most once per node**: `false`,
    /// and nothing queued, when it was asked before, or its inbox is sealed, cancelled (a cancel
    /// or a spent budget asked the node to stop, not to say more) or absent — **or a
    /// backgrounded child's end is still owed to it**: that end is its next turn, and asking now
    /// would press it to report before its children are done (§7.6 holds first, then asks).
    pub fn request_report(&self, agent: &AgentId) -> bool {
        let port = {
            let mut boxes = self.lock();
            let Some(inbox) = boxes
                .get_mut(agent)
                .filter(|b| !b.sealed && !b.cancelled && !b.asked_for_report && b.owed == 0)
            else {
                return false;
            };
            let id = mint_message_id();
            let recorded = (self.sink)(RecordKind::MessageQueued(MessageQueued {
                agent_id: agent.clone(),
                message_id: id.clone(),
                source: MessageSource::ReportRequested,
                len: u32::try_from(REPORT_REQUEST.len()).unwrap_or(u32::MAX),
                sha256: sha256_hex(REPORT_REQUEST.as_bytes()),
            }));
            if let Err(e) = recorded {
                eprintln!("marion: `{}` was not asked for its report: {e}", agent.0);
                return false;
            }
            inbox.asked_for_report = true;
            inbox.queue.push_back(Message {
                id,
                source: Source::ReportRequested,
                text: REPORT_REQUEST.to_string(),
                queued_at: SystemTime::now(),
            });
            inbox.port.clone()
        };
        if let Some(port) = port {
            port.wake();
        }
        true
    }

    /// The inbox exists and is not sealed — after a `take_or_seal` found it empty, that means an
    /// announcement is owed and the driver must wait. See [`TurnSource::held`].
    pub fn held(&self, agent: &AgentId) -> bool {
        self.lock()
            .get(agent)
            .is_some_and(|b| !b.sealed && !b.cancelled)
    }

    fn accept(
        &self,
        agent: &AgentId,
        delivery: TurnDelivery,
        source: Source,
        text: String,
        settles_debt: bool,
    ) -> Result<MessageId, Refusal> {
        let port = {
            let mut boxes = self.lock();
            if boxes.get(agent).is_some_and(|b| b.sealed) {
                return Err(Refusal::Ended);
            }
            if boxes.get(agent).is_some_and(|b| b.cancelled) {
                return Err(Refusal::Cancelled);
            }
            if let TurnDelivery::None { note } = delivery {
                return Err(Refusal::Unsupported { note });
            }
            let Some(inbox) = boxes.get_mut(agent) else {
                return Err(Refusal::NotReady);
            };
            let id = mint_message_id();
            // Under the lock, so the intent record is on the journal before any taker can see the
            // message and write its resolution.
            (self.sink)(RecordKind::MessageQueued(MessageQueued {
                agent_id: agent.clone(),
                message_id: id.clone(),
                source: source.journal(),
                // Bounded far below `u32::MAX` at the protocol boundary (`MAX_STEER_BYTES`);
                // saturating rather than wrapping for a caller that bypassed it.
                len: u32::try_from(text.len()).unwrap_or(u32::MAX),
                sha256: sha256_hex(text.as_bytes()),
            }))
            .map_err(Refusal::Journal)?;
            // An end the node already read for itself is resolved here, never queued.
            let read = match &source {
                Source::ChildEnded { child, .. } if settles_debt => inbox.received.remove(child),
                Source::RaceDecided { seats, .. } if settles_debt => {
                    seats.iter().any(|s| inbox.received.remove(s))
                }
                _ => false,
            };
            if !read {
                inbox.queue.push_back(Message {
                    id: id.clone(),
                    source,
                    text,
                    queued_at: SystemTime::now(),
                });
            }
            if settles_debt {
                inbox.owed = inbox.owed.saturating_sub(1);
            }
            (id, inbox.port.clone(), read)
        };
        let (id, port, read) = port;
        if read {
            self.delivered_noting(agent, &id, VIA_READ, Some(READ_NOTE));
        }
        if let Some(port) = port {
            port.wake();
        }
        Ok(id)
    }

    /// The oldest waiting message, if any. Leaves the inbox open.
    pub fn take_next(&self, agent: &AgentId) -> Option<Message> {
        self.lock()
            .get_mut(agent)
            .filter(|b| !b.cancelled)?
            .queue
            .pop_front()
    }

    /// The oldest waiting message — or, when there is none, **seal the inbox in the same step**,
    /// so no message can be accepted after the driver decided the node has taken its last turn.
    ///
    /// **Except while an announcement is owed**: then the inbox is left open and `None` means
    /// "not yet" ([`Self::held`] says which). Sealing over a debt would refuse the child's end a
    /// moment after marion promised to announce it. A cancelled inbox seals whatever it is owed:
    /// the children it waits on are being cancelled with it.
    pub fn take_or_seal(&self, agent: &AgentId) -> Option<Message> {
        let mut boxes = self.lock();
        let inbox = boxes.get_mut(agent)?;
        if inbox.cancelled {
            inbox.sealed = true;
            return None;
        }
        let next = inbox.queue.pop_front();
        if next.is_none() && inbox.owed == 0 {
            inbox.sealed = true;
        }
        next
    }

    /// **Cancel beats a queued steer**: mark the inbox cancelled and drop every waiting message
    /// (`cancelled before delivery`) in one step under the lock, so no driver can take one after
    /// the cancel was decided. From here on nothing is taken or accepted ([`Refusal::Cancelled`])
    /// and the driver's next boundary seals. The running turn is ended separately, by
    /// [`Self::abort`]: a cancel freezes a whole tree top-down first and aborts it bottom-up.
    pub fn cancel(&self, agent: &AgentId) {
        let stranded: Vec<Message> = {
            let mut boxes = self.lock();
            let Some(inbox) = boxes.get_mut(agent) else {
                return;
            };
            inbox.cancelled = true;
            inbox.queue.drain(..).collect()
        };
        for m in stranded {
            self.dropped(agent, &m.id, CANCELLED_BEFORE_DELIVERY);
        }
    }

    /// Ask a cancelled node's driver to end its running turn by the row's abort verb, outside the
    /// lock. `true` when the driver took it; `false` for a node with no cancelled inbox, no driver,
    /// or a lane with no verb — which the canceller kills.
    pub fn abort(&self, agent: &AgentId) -> bool {
        let port = self
            .lock()
            .get(agent)
            .filter(|b| b.cancelled)
            .and_then(|b| b.port.clone());
        port.is_some_and(|p| p.abort())
    }

    /// A taken message reached the node, by `via` (the lane's verb). The record is an audit, so a
    /// failure to write it is reported and does not undo a delivery that happened.
    pub fn delivered(&self, agent: &AgentId, id: &str, via: &str) {
        self.delivered_noting(agent, id, via, None);
    }

    /// [`Self::delivered`], saying why the delivery departed from the lane's usual rule.
    pub fn delivered_noting(&self, agent: &AgentId, id: &str, via: &str, note: Option<&str>) {
        self.audit(RecordKind::MessageDelivered(MessageDelivered {
            agent_id: agent.clone(),
            message_id: id.to_string(),
            via: via.to_string(),
            note: note.map(str::to_string),
        }));
    }

    /// A taken message will never reach the node.
    pub fn dropped(&self, agent: &AgentId, id: &str, reason: &str) {
        self.audit(RecordKind::MessageDropped(MessageDropped {
            agent_id: agent.clone(),
            message_id: id.to_string(),
            reason: reason.to_string(),
        }));
    }

    /// The node's process ended: seal its inbox and drop every message still waiting, each with
    /// `reason`. A no-op for a node with no inbox.
    pub fn close(&self, agent: &AgentId, reason: &str) {
        let (port, stranded): (Option<Arc<dyn DeliveryPort>>, Vec<Message>) = {
            let mut boxes = self.lock();
            let Some(inbox) = boxes.get_mut(agent) else {
                return;
            };
            inbox.sealed = true;
            inbox.owed = 0;
            (inbox.port.take(), inbox.queue.drain(..).collect())
        };
        for m in stranded {
            self.dropped(agent, &m.id, reason);
        }
        if let Some(port) = port {
            port.closed();
        }
    }

    /// How many messages wait for `agent`.
    pub fn queued(&self, agent: &AgentId) -> usize {
        self.lock().get(agent).map_or(0, |b| b.queue.len())
    }

    fn audit(&self, kind: RecordKind) {
        if let Err(e) = (self.sink)(kind) {
            eprintln!("marion: a turn-delivery audit record was not journaled: {e}");
        }
    }
}

/// A message id: `m-` and 16 hex digits of entropy, unique for the life of any journal. Falls back
/// to the clock and a process counter if the entropy source is unreadable — an id need only be
/// unique, never secret.
fn mint_message_id() -> MessageId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        bytes = (nanos ^ COUNTER.fetch_add(1, Ordering::Relaxed).rotate_left(32)).to_be_bytes();
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("m-{hex}")
}

/// The lowercase hex SHA-256 of `bytes` — what `MessageQueued` records in place of the text.
pub use marion_harness::sha256_hex;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn id(s: &str) -> AgentId {
        AgentId(s.into())
    }

    const TYPED: TurnDelivery = TurnDelivery::TypedTurn {
        mid_turn: marion_harness::spec::MidTurn::Queue,
        note: "t",
    };

    /// An inbox set whose records land in a vector the test reads back.
    pub(crate) fn recording() -> (Inboxes, Arc<Mutex<Vec<RecordKind>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink_log = Arc::clone(&log);
        let inboxes = Inboxes::new(Box::new(move |k| {
            sink_log.lock().unwrap().push(k);
            Ok(())
        }));
        (inboxes, log)
    }

    pub(crate) fn records(log: &Arc<Mutex<Vec<RecordKind>>>) -> Vec<RecordKind> {
        log.lock().unwrap().clone()
    }

    #[test]
    fn the_digest_is_standard_sha256() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    /// **The one boundary rule, over every case a lane meets, under each policy.** Each row sets
    /// up the inbox and the turn that just ended, then states what the rule decides under
    /// [`OwedReport::AskOnce`] (a row that can take another turn) and [`OwedReport::EndMissing`]
    /// (one that cannot), and what it leaves behind: the inbox sealed, the whole stream read,
    /// messages dropped past the clock, the descendant hold run. Every row runs under both
    /// [`Descendants`] kinds; a gate that ends its hold with a message is its own row.
    #[test]
    fn the_boundary_rule_decides_every_case_under_each_policy() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Want {
            Deliver(&'static str),
            Ask,
            Hold,
            Expired,
            End,
        }
        #[derive(Clone, Copy, Default)]
        struct Given {
            queued: bool,
            carried: bool,
            child_end_owed: bool,
            asked_before: bool,
            cancelled: bool,
            clock_spent: bool,
            reported_whole: bool,
            gate_wakes: bool,
        }
        struct Case {
            name: &'static str,
            given: Given,
            report: Report,
            ask_once: Want,
            end_missing: Want,
            read_whole: bool,
            dropped: usize,
        }
        let g = Given::default();
        let case = |name, given, report, ask_once, end_missing| Case {
            name,
            given,
            report,
            ask_once,
            end_missing,
            read_whole: false,
            dropped: 0,
        };
        let cases = [
            // The turn reported.
            case("report delivered", g, Report::Made, Want::End, Want::End),
            case(
                "report delivered, a steer waits",
                Given { queued: true, ..g },
                Report::Made,
                Want::Deliver("queued"),
                Want::Deliver("queued"),
            ),
            // The report is owed and was never asked for.
            case(
                "report owed, never asked",
                g,
                Report::Owed,
                Want::Ask,
                Want::End,
            ),
            case(
                "report owed, a steer waits: the steer first, nothing asked yet",
                Given { queued: true, ..g },
                Report::Owed,
                Want::Deliver("queued"),
                Want::Deliver("queued"),
            ),
            case(
                "report owed, a carried steer beats the queue",
                Given {
                    queued: true,
                    carried: true,
                    ..g
                },
                Report::Owed,
                Want::Deliver("carried"),
                Want::Deliver("carried"),
            ),
            Case {
                read_whole: true,
                ..case(
                    "report owed, a child's end owed: hold, ask later",
                    Given {
                        child_end_owed: true,
                        ..g
                    },
                    Report::Owed,
                    Want::Hold,
                    Want::Hold,
                )
            },
            Case {
                read_whole: true,
                ..case(
                    "a child's end owed but the node reported: reported early, end",
                    Given {
                        child_end_owed: true,
                        reported_whole: true,
                        ..g
                    },
                    Report::Owed,
                    Want::End,
                    Want::End,
                )
            },
            // The report is still owed after marion's one request.
            case(
                "report owed after the nudge",
                Given {
                    asked_before: true,
                    ..g
                },
                Report::Owed,
                Want::End,
                Want::End,
            ),
            // The clock is spent.
            case(
                "clock spent, nothing waits: no ask",
                Given {
                    clock_spent: true,
                    ..g
                },
                Report::Owed,
                Want::End,
                Want::End,
            ),
            Case {
                dropped: 1,
                ..case(
                    "clock spent, a steer waits: dropped, expired",
                    Given {
                        clock_spent: true,
                        queued: true,
                        ..g
                    },
                    Report::Owed,
                    Want::Expired,
                    Want::Expired,
                )
            },
            Case {
                dropped: 2,
                ..case(
                    "clock spent, carried and queued: both dropped",
                    Given {
                        clock_spent: true,
                        queued: true,
                        carried: true,
                        ..g
                    },
                    Report::Owed,
                    Want::Expired,
                    Want::Expired,
                )
            },
            // A cancel (or a spent budget, which cancels the subtree).
            case(
                "cancel requested",
                Given {
                    cancelled: true,
                    ..g
                },
                Report::Owed,
                Want::End,
                Want::End,
            ),
            // The harness's own failure claim, or a node that owes no report (a root).
            case(
                "failure claim or no report owed",
                g,
                Report::Excused,
                Want::End,
                Want::End,
            ),
        ];
        let gate_case = case(
            "a descendant's end wakes the hold",
            Given {
                gate_wakes: true,
                ..g
            },
            Report::Owed,
            Want::Deliver("woken"),
            Want::Deliver("woken"),
        );
        let policies = [OwedReport::AskOnce, OwedReport::EndMissing];
        let runs = cases
            .iter()
            .flat_map(|c| [(c, false), (c, true)])
            .chain([(&gate_case, true)]);
        for (c, gated) in runs {
            for policy in policies {
                let name = format!("{} ({policy:?}, gate here: {gated})", c.name);
                let given = c.given;
                let (inboxes, log) = recording();
                let inboxes = Arc::new(inboxes);
                let a = id("a");
                inboxes.open(&a);
                if given.queued {
                    inboxes
                        .enqueue(&a, TYPED, Source::Operator, "queued".into())
                        .unwrap();
                }
                if given.child_end_owed {
                    assert!(inboxes.owe(&a));
                }
                if given.asked_before {
                    assert!(inboxes.request_report(&a));
                    let m = inboxes.take_next(&a).unwrap();
                    assert_eq!(m.source, Source::ReportRequested, "{name}");
                }
                if given.cancelled {
                    inboxes.cancel(&a);
                }
                let feed = TurnFeed {
                    owed_report: policy,
                    ..TurnFeed::new(
                        Arc::new(BoundInbox::new(Arc::clone(&inboxes), a.clone())),
                        TYPED,
                    )
                };
                let carried = given.carried.then(|| Message {
                    id: "m-carried".into(),
                    source: Source::Operator,
                    text: "carried".into(),
                    queued_at: SystemTime::now(),
                });
                let mut held = 0;
                let mut hold = || {
                    held += 1;
                    given.gate_wakes.then(|| Message {
                        id: "m-woken".into(),
                        source: Source::Operator,
                        text: "woken".into(),
                        queued_at: SystemTime::now(),
                    })
                };
                let descendants = if gated {
                    Descendants::Gate(&mut hold)
                } else {
                    Descendants::AfterSession
                };
                let mut read = false;
                let got = feed.boundary(carried, c.report, !given.clock_spent, descendants, || {
                    read = true;
                    given.reported_whole
                });
                let got = match got {
                    Boundary::Deliver(m) => match m.text.as_str() {
                        "queued" => Want::Deliver("queued"),
                        "carried" => Want::Deliver("carried"),
                        "woken" => Want::Deliver("woken"),
                        other => panic!("{name}: delivered {other:?}"),
                    },
                    Boundary::AskForReport(m) => {
                        assert_eq!(m.source, Source::ReportRequested, "{name}");
                        Want::Ask
                    }
                    Boundary::Hold => Want::Hold,
                    Boundary::Expired => Want::Expired,
                    Boundary::End => Want::End,
                };
                let want = match policy {
                    OwedReport::AskOnce => c.ask_once,
                    OwedReport::EndMissing => c.end_missing,
                };
                assert_eq!(got, want, "{name}");
                if given.queued && given.carried {
                    let left = usize::from(!given.clock_spent);
                    assert_eq!(inboxes.queued(&a), left, "{name}: the queued message stays");
                }
                let accepts = inboxes
                    .enqueue(&a, TYPED, Source::Operator, "late".into())
                    .is_ok();
                // A cancelled inbox refuses whether or not it sealed; an owed one does not seal.
                if !given.cancelled {
                    let sealed = matches!(want, Want::End | Want::Expired) && !given.child_end_owed;
                    assert_eq!(!accepts, sealed, "{name}: sealed");
                }
                assert_eq!(read, c.read_whole, "{name}: the whole stream read");
                let dropped = records(&log)
                    .iter()
                    .filter(
                        |r| matches!(r, RecordKind::MessageDropped(d) if d.reason == CLOCK_SPENT),
                    )
                    .count();
                assert_eq!(dropped, c.dropped, "{name}: dropped past the clock");
                let gate_ran = gated && !given.queued && !given.carried;
                assert_eq!(held, usize::from(gate_ran), "{name}: the hold ran");
                if matches!(want, Want::Deliver(_)) {
                    assert!(
                        given.asked_before
                            || !records(&log).iter().any(|r| {
                                matches!(
                                    r,
                                    RecordKind::MessageQueued(MessageQueued {
                                        source: MessageSource::ReportRequested,
                                        ..
                                    })
                                )
                            }),
                        "{name}: a waiting turn is taken before anything is asked"
                    );
                }
            }
        }
    }

    /// Messages come out in the order they went in, each once.
    #[test]
    fn messages_are_taken_first_in_first_out() {
        let (inboxes, _) = recording();
        let a = id("a");
        inboxes.open(&a);
        let ids: Vec<_> = ["one", "two", "three"]
            .into_iter()
            .map(|t| {
                inboxes
                    .enqueue(&a, TYPED, Source::Operator, t.into())
                    .unwrap()
            })
            .collect();
        assert_eq!(inboxes.queued(&a), 3);
        let taken: Vec<_> = std::iter::from_fn(|| inboxes.take_next(&a))
            .map(|m| (m.id, m.text))
            .collect();
        assert_eq!(
            taken,
            vec![
                (ids[0].clone(), "one".to_string()),
                (ids[1].clone(), "two".to_string()),
                (ids[2].clone(), "three".to_string()),
            ]
        );
        assert_ne!(ids[0], ids[1], "every message has its own id");
        assert_eq!(inboxes.queued(&a), 0);
    }

    /// A sealed inbox refuses with the one sentence that points at `node/resume`, and journals
    /// nothing for the refused message.
    #[test]
    fn a_sealed_inbox_refuses_and_names_resume() {
        let (inboxes, log) = recording();
        let a = id("a");
        inboxes.open(&a);
        assert_eq!(inboxes.take_or_seal(&a), None, "empty, so it seals");
        let refused = inboxes.enqueue(&a, TYPED, Source::Operator, "late".into());
        assert_eq!(refused, Err(Refusal::Ended));
        assert!(Refusal::Ended.sentence().contains("node/resume"));
        assert!(
            records(&log).is_empty(),
            "a refusal is not a queued message"
        );
    }

    /// A row with no measured strategy is refused by name, quoting the row's note — even before
    /// the node's inbox exists, because no later moment would change the answer.
    #[test]
    fn a_row_without_a_strategy_is_refused_quoting_its_note() {
        let (inboxes, log) = recording();
        let a = id("a");
        let none = TurnDelivery::None {
            note: "S31: the row's note",
        };
        for opened in [false, true] {
            if opened {
                inboxes.open(&a);
            }
            let r = inboxes.enqueue(&a, none, Source::Operator, "x".into());
            assert_eq!(
                r,
                Err(Refusal::Unsupported {
                    note: "S31: the row's note"
                })
            );
        }
        assert!(
            Refusal::Unsupported {
                note: "S31: the row's note"
            }
            .sentence()
            .contains("S31: the row's note")
        );
        assert!(records(&log).is_empty());
    }

    /// A node with no inbox yet is still spawning: refused with "retry", not "ended".
    #[test]
    fn a_node_with_no_inbox_yet_is_refused_as_not_ready() {
        let (inboxes, _) = recording();
        let r = inboxes.enqueue(&id("spawning"), TYPED, Source::Operator, "x".into());
        assert_eq!(r, Err(Refusal::NotReady));
        assert!(Refusal::NotReady.sentence().contains("retry"));
    }

    /// **The journal carries the length and digest, never the text** — for the queue, and for its
    /// two resolutions under the same id.
    #[test]
    fn queued_delivered_and_dropped_are_journaled_without_the_text() {
        let (inboxes, log) = recording();
        let a = id("a");
        inboxes.open(&a);
        let text = "a secret instruction";
        let m1 = inboxes
            .enqueue(
                &a,
                TYPED,
                Source::Ancestor {
                    agent_id: id("p"),
                    agent_type: "claude".into(),
                },
                text.into(),
            )
            .unwrap();
        let m2 = inboxes
            .enqueue(&a, TYPED, Source::Operator, "second".into())
            .unwrap();
        let first = inboxes.take_next(&a).unwrap();
        inboxes.delivered(&a, &first.id, "typed-turn");
        inboxes.close(&a, "the node ended before delivery");
        let got = records(&log);
        assert_eq!(
            got,
            vec![
                RecordKind::MessageQueued(MessageQueued {
                    agent_id: a.clone(),
                    message_id: m1.clone(),
                    source: MessageSource::Ancestor(id("p")),
                    len: text.len() as u32,
                    sha256: sha256_hex(text.as_bytes()),
                }),
                RecordKind::MessageQueued(MessageQueued {
                    agent_id: a.clone(),
                    message_id: m2.clone(),
                    source: MessageSource::Operator,
                    len: 6,
                    sha256: sha256_hex(b"second"),
                }),
                RecordKind::MessageDelivered(MessageDelivered {
                    agent_id: a.clone(),
                    message_id: m1,
                    via: "typed-turn".into(),
                    note: None,
                }),
                RecordKind::MessageDropped(MessageDropped {
                    agent_id: a.clone(),
                    message_id: m2,
                    reason: "the node ended before delivery".into(),
                }),
            ]
        );
        for r in &got {
            let line = serde_json::to_string(r).unwrap();
            assert!(!line.contains(text) && !line.contains("second\""), "{line}");
        }
        assert_eq!(
            inboxes.enqueue(&a, TYPED, Source::Operator, "x".into()),
            Err(Refusal::Ended),
            "a closed inbox is sealed"
        );
    }

    /// A message that could not be journaled was not accepted: nothing waits for a taker.
    #[test]
    fn a_message_the_journal_refused_is_not_queued() {
        let inboxes = Inboxes::new(Box::new(|_| Err("disk full".into())));
        let a = id("a");
        inboxes.open(&a);
        let r = inboxes.enqueue(&a, TYPED, Source::Operator, "x".into());
        assert_eq!(r, Err(Refusal::Journal("disk full".into())));
        assert_eq!(inboxes.queued(&a), 0);
    }

    struct Counting(AtomicUsize);
    impl DeliveryPort for Counting {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// The port is woken once per queued message, and once on attach when messages already wait.
    #[test]
    fn the_port_is_woken_for_each_message_and_on_attach_when_one_waits() {
        let (inboxes, _) = recording();
        let a = id("a");
        inboxes.open(&a);
        inboxes
            .enqueue(&a, TYPED, Source::Operator, "early".into())
            .unwrap();
        let port = Arc::new(Counting(AtomicUsize::new(0)));
        assert!(inboxes.attach_port(&a, port.clone()));
        assert_eq!(port.0.load(Ordering::SeqCst), 1, "a message was waiting");
        inboxes
            .enqueue(&a, TYPED, Source::Operator, "late".into())
            .unwrap();
        assert_eq!(port.0.load(Ordering::SeqCst), 2);
    }

    struct Closing(AtomicUsize);
    impl DeliveryPort for Closing {
        fn wake(&self) {}
        fn closed(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// **A port is told when it will never be woken again** — its node closed, or a reopen of the
    /// same id replaced its inbox — so a driver holding a thread for it can let it go. A port for
    /// a node with no inbox is refused, and told nothing: it was never attached.
    #[test]
    fn a_port_is_told_when_its_inbox_closes_or_is_replaced() {
        let (inboxes, _) = recording();
        let a = id("a");
        let orphan = Arc::new(Closing(AtomicUsize::new(0)));
        assert!(
            !inboxes.attach_port(&a, orphan.clone()),
            "no inbox, no attach"
        );
        inboxes.open(&a);
        let first = Arc::new(Closing(AtomicUsize::new(0)));
        assert!(inboxes.attach_port(&a, first.clone()));
        inboxes.open(&a);
        assert_eq!(first.0.load(Ordering::SeqCst), 1, "a reopen replaced it");
        let second = Arc::new(Closing(AtomicUsize::new(0)));
        assert!(inboxes.attach_port(&a, second.clone()));
        inboxes.close(&a, "ended");
        inboxes.close(&a, "ended again");
        assert_eq!(second.0.load(Ordering::SeqCst), 1, "closed once");
        assert_eq!(orphan.0.load(Ordering::SeqCst), 0);
    }

    /// A port that records whether it was asked to abort, and whether the inbox's lock was free
    /// when it was: the canceller calls `abort` outside the lock, so a driver that re-enters the
    /// inbox from it cannot deadlock.
    struct Aborting {
        inboxes: std::sync::Weak<Inboxes>,
        agent: AgentId,
        asked: AtomicUsize,
        takes: bool,
    }
    impl DeliveryPort for Aborting {
        fn wake(&self) {}
        fn abort(&self) -> bool {
            self.asked.fetch_add(1, Ordering::SeqCst);
            // Re-enter the inbox: a held lock would deadlock right here.
            if let Some(inboxes) = self.inboxes.upgrade() {
                assert_eq!(inboxes.take_next(&self.agent), None);
            }
            self.takes
        }
    }

    /// **Cancel beats a queued steer**: every waiting message is dropped by name and never taken,
    /// a later one is refused as cancelled, the driver is asked to abort once (outside the lock),
    /// and its answer is the canceller's.
    #[test]
    fn a_cancel_drops_every_queued_message_and_refuses_the_next() {
        let (inboxes, log) = recording();
        let inboxes = Arc::new(inboxes);
        let a = id("a");
        inboxes.open(&a);
        let queued = inboxes
            .enqueue(&a, TYPED, Source::Operator, "steer me".into())
            .unwrap();
        let port = Arc::new(Aborting {
            inboxes: Arc::downgrade(&inboxes),
            agent: a.clone(),
            asked: AtomicUsize::new(0),
            takes: true,
        });
        assert!(inboxes.attach_port(&a, port.clone()));
        assert!(!inboxes.abort(&a), "nothing to abort before the cancel");
        inboxes.cancel(&a);
        assert_eq!(
            port.asked.load(Ordering::SeqCst),
            0,
            "a freeze aborts nothing"
        );
        assert!(inboxes.abort(&a), "the driver took the abort");
        assert_eq!(port.asked.load(Ordering::SeqCst), 1);
        assert_eq!(inboxes.take_next(&a), None, "the steer was never delivered");
        assert_eq!(
            inboxes.enqueue(&a, TYPED, Source::Operator, "late".into()),
            Err(Refusal::Cancelled)
        );
        let dropped: Vec<_> = records(&log)
            .into_iter()
            .filter_map(|k| match k {
                RecordKind::MessageDropped(d) => Some((d.message_id, d.reason)),
                _ => None,
            })
            .collect();
        assert_eq!(
            dropped,
            [(queued, CANCELLED_BEFORE_DELIVERY.to_string())],
            "dropped once, by name"
        );
        assert!(
            !records(&log)
                .iter()
                .any(|k| matches!(k, RecordKind::MessageDelivered(_))),
            "a cancelled steer is never delivered"
        );
    }

    /// **A cancelled inbox seals at the driver's next boundary however much it is owed** — the
    /// children it would wait on are cancelled with it — and a port with no verb, or no port at
    /// all, tells the canceller the kill is all there is.
    #[test]
    fn a_cancelled_inbox_seals_over_a_debt_and_a_port_without_a_verb_says_so() {
        let (inboxes, _) = recording();
        let a = id("a");
        inboxes.open(&a);
        assert!(inboxes.owe(&a));
        inboxes.cancel(&a);
        assert!(!inboxes.abort(&a), "no driver attached, nothing to abort");
        assert!(!inboxes.held(&a), "a cancelled node is not held open");
        assert_eq!(inboxes.take_or_seal(&a), None);
        assert_eq!(
            inboxes.enqueue(&a, TYPED, Source::Operator, "late".into()),
            Err(Refusal::Ended),
            "sealed"
        );

        let b = id("b");
        inboxes.open(&b);
        assert!(inboxes.attach_port(&b, Arc::new(Counting(AtomicUsize::new(0)))));
        inboxes.cancel(&b);
        assert!(!inboxes.abort(&b), "the default port has no verb");
        inboxes.cancel(&id("nobody"));
        assert!(!inboxes.abort(&id("nobody")), "no inbox, nothing to abort");
    }

    /// A reopened node (a resume under the same id) starts unsealed and empty.
    #[test]
    fn reopening_a_closed_inbox_starts_a_fresh_lifetime() {
        let (inboxes, _) = recording();
        let a = id("a");
        inboxes.open(&a);
        inboxes.close(&a, "ended");
        inboxes.open(&a);
        assert!(
            inboxes
                .enqueue(&a, TYPED, Source::Operator, "x".into())
                .is_ok()
        );
    }

    /// **The late-steer race, closed.** An `enqueue` racing a `take_or_seal` on an empty inbox,
    /// released together by a barrier, many times: every round ends in exactly one of the two
    /// honest outcomes — the message was accepted *and* taken, or it was refused because the
    /// inbox sealed first. Accepted-and-lost is the outcome this function exists to make
    /// impossible, and it is what a check-then-seal in two lock acquisitions would produce.
    #[test]
    fn take_or_seal_and_a_concurrent_enqueue_never_lose_a_message() {
        let mut outcomes = [0usize; 2];
        for round in 0..400 {
            let (inboxes, _) = recording();
            let inboxes = Arc::new(inboxes);
            let a = id("a");
            inboxes.open(&a);
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let (i2, b2, a2) = (Arc::clone(&inboxes), Arc::clone(&barrier), a.clone());
            let sender = std::thread::spawn(move || {
                b2.wait();
                i2.enqueue(&a2, TYPED, Source::Operator, format!("m{round}"))
            });
            barrier.wait();
            let taken = inboxes.take_or_seal(&a);
            let sent = sender.join().unwrap();
            match (&sent, &taken) {
                (Ok(id), Some(m)) => {
                    assert_eq!(&m.id, id);
                    outcomes[0] += 1;
                }
                (Err(Refusal::Ended), None) => outcomes[1] += 1,
                other => {
                    panic!("round {round}: accepted and lost, or taken from nowhere: {other:?}")
                }
            }
        }
        assert_eq!(outcomes.iter().sum::<usize>(), 400);
    }

    fn ended(child: &str) -> Source {
        Source::ChildEnded {
            child: id(child),
            task_id: TaskId(format!("t-{child}")),
            status: "completed".into(),
            agent_type: "codex".into(),
            root: false,
            relayed_for: None,
        }
    }

    /// **A node owed a background child's end is held, not sealed**: `take_or_seal` finds nothing
    /// and leaves the inbox open while the announcement is owed, the announcement is then taken,
    /// and only after it does the empty inbox seal.
    #[test]
    fn an_inbox_owed_an_announcement_is_held_open_until_it_arrives() {
        let (inboxes, _) = recording();
        let (p, c) = (id("parent"), id("child"));
        inboxes.open(&p);
        assert!(inboxes.owe(&p), "an open inbox records what it is owed");
        assert_eq!(inboxes.take_or_seal(&p), None);
        assert!(inboxes.held(&p), "owed, so still open");
        let m = inboxes
            .announce(&p, TYPED, ended("child"), "the contract".into())
            .expect("an owed announcement is accepted");
        let taken = inboxes.take_or_seal(&p).expect("the announcement is taken");
        assert_eq!(taken.id, m);
        assert_eq!(taken.source, ended(c.0.as_str()));
        assert_eq!(inboxes.take_or_seal(&p), None);
        assert!(!inboxes.held(&p), "nothing owed and nothing queued: sealed");
        assert_eq!(
            inboxes.enqueue(&p, TYPED, Source::Operator, "late".into()),
            Err(Refusal::Ended)
        );
    }

    /// **A backgrounded race's decision is one held-for message, and a `wait` on the race withdraws
    /// it**: the node names any seat of the race (each is its child), whichever of the two comes
    /// first, and the decision renders as the race's.
    #[test]
    fn a_race_decision_holds_the_parent_and_a_wait_on_any_seat_withdraws_it() {
        let decided = || Source::RaceDecided {
            race_id: marion_core::race::RaceId("r-1".into()),
            winner: Some(id("seat-2")),
            seats: vec![id("seat-1"), id("seat-2")],
        };
        let (inboxes, _) = recording();
        let p = id("parent");
        inboxes.open(&p);
        inboxes.owe(&p);
        assert!(inboxes.held(&p), "held for the decision");
        inboxes
            .announce(&p, TYPED, decided(), "the board".into())
            .unwrap();
        let m = inboxes
            .take_next(&p)
            .expect("the decision is the next turn");
        assert!(render(&m).contains("\"r-1\"") && render(&m).contains("the board"));

        let (inboxes, log) = recording();
        inboxes.open(&p);
        inboxes.owe(&p);
        inboxes
            .announce(&p, TYPED, decided(), "the board".into())
            .unwrap();
        assert!(inboxes.received(&p, &id("seat-1")), "withdrawn by a seat");
        assert_eq!(inboxes.queued(&p), 0);

        let (inboxes, _) = recording();
        inboxes.open(&p);
        inboxes.owe(&p);
        assert!(
            !inboxes.received(&p, &id("seat-2")),
            "read before it is announced"
        );
        inboxes
            .announce(&p, TYPED, decided(), "the board".into())
            .unwrap();
        assert_eq!(inboxes.queued(&p), 0, "resolved as it arrives");
        assert_eq!(inboxes.take_or_seal(&p), None);
        assert!(!inboxes.held(&p), "the debt is settled");
        assert!(
            records(&log)
                .iter()
                .any(|r| matches!(r, RecordKind::MessageQueued(q) if matches!(q.source, MessageSource::RaceDecided { .. }))),
            "the journal names the race as the source"
        );
    }

    /// **A child's end its parent already read with `wait` costs the parent no turn** — whichever
    /// comes first. A live codex root got a whole extra generation just to hear about a child it
    /// had waited on. Read after the announcement is queued, the queued message is withdrawn;
    /// read before, the announcement is never queued. Either way the debt is settled, the driver
    /// is woken, and the journal says the end reached the node through `wait`.
    #[test]
    fn a_childs_end_the_parent_already_read_is_withdrawn_or_never_queued() {
        let delivered_via_wait = |log: &Arc<Mutex<Vec<RecordKind>>>| {
            records(log)
                .iter()
                .filter(|r| matches!(r, RecordKind::MessageDelivered(d) if d.via == "wait"))
                .count()
        };
        // The end is queued first, then read.
        let (inboxes, log) = recording();
        let p = id("parent");
        inboxes.open(&p);
        inboxes.owe(&p);
        inboxes
            .announce(&p, TYPED, ended("child"), "the end".into())
            .unwrap();
        inboxes
            .enqueue(&p, TYPED, Source::Operator, "keep me".into())
            .unwrap();
        assert!(
            inboxes.received(&p, &id("child")),
            "the queued end is withdrawn"
        );
        assert_eq!(
            inboxes.take_next(&p).map(|m| m.text),
            Some("keep me".into())
        );
        assert_eq!(inboxes.take_or_seal(&p), None);
        assert!(!inboxes.held(&p), "nothing owed, nothing queued: sealed");
        assert_eq!(delivered_via_wait(&log), 1);

        // The end is read first, then announced.
        let (inboxes, log) = recording();
        inboxes.open(&p);
        inboxes.owe(&p);
        let port = Arc::new(Counting(AtomicUsize::new(0)));
        inboxes.attach_port(&p, port.clone());
        assert!(!inboxes.received(&p, &id("child")), "nothing queued yet");
        inboxes
            .announce(&p, TYPED, ended("child"), "the end".into())
            .expect("accepted, and resolved at once");
        assert_eq!(inboxes.queued(&p), 0, "no turn is spent on it");
        assert!(
            port.0.load(Ordering::SeqCst) >= 1,
            "the held driver is told"
        );
        assert_eq!(inboxes.take_or_seal(&p), None);
        assert!(!inboxes.held(&p), "the debt is settled");
        assert_eq!(delivered_via_wait(&log), 1);

        // Another child's end is still announced.
        let (inboxes, _) = recording();
        inboxes.open(&p);
        inboxes.owe(&p);
        inboxes.received(&p, &id("child"));
        inboxes
            .announce(&p, TYPED, ended("other"), "the other end".into())
            .unwrap();
        assert_eq!(inboxes.queued(&p), 1);
    }

    /// **A node that ended a turn without reporting is asked once, never twice.** The request is
    /// an ordinary queued message — journaled as marion's, taken at the boundary like any other —
    /// so every lane carries it the way it carries a steer; a second ask in the same node's life
    /// is refused, which is what bounds the re-prompt.
    #[test]
    fn a_report_is_requested_once_as_a_queued_message_from_marion() {
        let (inboxes, log) = recording();
        let a = id("a");
        assert!(
            !inboxes.request_report(&a),
            "no inbox, nothing to ask through"
        );
        inboxes.open(&a);
        inboxes.owe(&a);
        assert!(
            !inboxes.request_report(&a),
            "a child's end is still owed: that is its next turn, not a request to report"
        );
        inboxes.release(&a);
        assert!(inboxes.request_report(&a));
        assert!(!inboxes.request_report(&a), "one re-prompt per node");
        let m = inboxes
            .take_or_seal(&a)
            .expect("the request is the next turn");
        assert_eq!(m.source, Source::ReportRequested);
        let words = render(&m);
        assert!(
            words.starts_with("marion: ") && words.contains("`report`"),
            "{words}"
        );
        assert!(matches!(
            records(&log).as_slice(),
            [RecordKind::MessageQueued(MessageQueued {
                source: MessageSource::ReportRequested,
                ..
            })]
        ));
        assert_eq!(inboxes.take_or_seal(&a), None);
        assert!(!inboxes.request_report(&a), "sealed: nothing more is asked");
    }

    /// **A cancelled node is not asked for its report**: a cancel (or a spent budget, which
    /// cancels the subtree) stops the node, and its boundary before the seal must not queue — and
    /// journal — a request no turn will carry.
    #[test]
    fn a_cancelled_node_is_not_asked_for_its_report() {
        let (inboxes, log) = recording();
        let a = id("a");
        inboxes.open(&a);
        inboxes.cancel(&a);
        assert!(!inboxes.request_report(&a));
        assert!(
            records(&log).is_empty(),
            "nothing queued, nothing journaled"
        );
        assert_eq!(inboxes.take_or_seal(&a), None);
    }

    /// **The feed reads where a turn leaves the report, the row's way**: a stretch with the
    /// report made it; one without owes it — unless it holds the harness's own failure claim, or
    /// the feed reads no reports at all (a root's, since a root never reports), which excuses it.
    #[test]
    fn a_feed_reads_a_turn_as_reported_owed_or_excused() {
        let (inboxes, _) = recording();
        let inboxes = Arc::new(inboxes);
        let a = id("a");
        inboxes.open(&a);
        let root = TurnFeed::new(Arc::new(BoundInbox::new(Arc::clone(&inboxes), a)), TYPED);
        let child = root
            .clone()
            .reading_reports(Arc::new(|since: &str| since.contains("REPORTED")))
            .reading_failures(Arc::new(|since: &str| since.contains("LIMIT")));
        assert_eq!(child.report_of("… REPORTED …"), Report::Made);
        assert_eq!(child.report_of("nothing"), Report::Owed);
        assert_eq!(child.report_of("… LIMIT …"), Report::Excused);
        assert_eq!(
            root.report_of("nothing"),
            Report::Excused,
            "a root owes none"
        );
        assert_eq!(
            root.owed_report,
            OwedReport::AskOnce,
            "a typed row takes one more turn"
        );
    }

    /// An announcement that will not be delivered by the inbox — the parent's lane pushes it
    /// itself, or has no way to take it — is released, which lets the inbox seal and wakes the
    /// driver so it notices.
    #[test]
    fn a_released_debt_lets_the_inbox_seal_and_wakes_the_driver() {
        let (inboxes, log) = recording();
        let p = id("parent");
        inboxes.open(&p);
        let port = Arc::new(Counting(AtomicUsize::new(0)));
        inboxes.attach_port(&p, port.clone());
        inboxes.owe(&p);
        assert_eq!(inboxes.take_or_seal(&p), None);
        assert!(inboxes.held(&p));
        inboxes.release(&p);
        assert_eq!(port.0.load(Ordering::SeqCst), 1, "the held driver is told");
        assert_eq!(inboxes.take_or_seal(&p), None);
        assert!(!inboxes.held(&p));
        assert!(records(&log).is_empty(), "a release is no message");
    }

    /// A sealed or unknown inbox records no debt, so it cannot be held open by one.
    #[test]
    fn a_sealed_or_unknown_inbox_is_owed_nothing() {
        let (inboxes, _) = recording();
        let p = id("parent");
        assert!(!inboxes.owe(&p), "no inbox");
        inboxes.open(&p);
        assert_eq!(inboxes.take_or_seal(&p), None);
        assert!(!inboxes.owe(&p), "sealed");
        assert_eq!(
            inboxes.announce(&p, TYPED, ended("c"), "x".into()),
            Err(Refusal::Ended)
        );
    }

    /// **The late-announcement race, closed** — the held driver's loop (`take_or_seal`, then
    /// `held`) against a concurrent `announce`, released together many times. Every round ends
    /// with the announcement taken: an owed inbox cannot seal, so "held says no" can only follow
    /// the announcement having been queued, and the next `take_or_seal` takes it.
    #[test]
    fn a_held_driver_never_loses_an_announcement_racing_its_boundary() {
        for round in 0..400 {
            let (inboxes, _) = recording();
            let inboxes = Arc::new(inboxes);
            let p = id("p");
            inboxes.open(&p);
            inboxes.owe(&p);
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let (i2, b2, p2) = (Arc::clone(&inboxes), Arc::clone(&barrier), p.clone());
            let child = std::thread::spawn(move || {
                b2.wait();
                i2.announce(&p2, TYPED, ended("c"), format!("m{round}"))
            });
            barrier.wait();
            let mut taken = None;
            loop {
                match inboxes.take_or_seal(&p) {
                    Some(m) => taken = Some(m),
                    None if inboxes.held(&p) => std::thread::yield_now(),
                    None => break,
                }
            }
            let sent = child.join().unwrap().expect("owed, so accepted");
            assert_eq!(taken.map(|m| m.id), Some(sent), "round {round}");
        }
    }

    /// A node's inbox, as its driver holds it: the same queue, bound to the one node.
    #[test]
    fn a_bound_inbox_is_the_nodes_own_queue() {
        let (inboxes, log) = recording();
        let inboxes = Arc::new(inboxes);
        let a = id("a");
        inboxes.open(&a);
        let turns: Arc<dyn TurnSource> = Arc::new(BoundInbox::new(Arc::clone(&inboxes), a.clone()));
        let port = Arc::new(Counting(AtomicUsize::new(0)));
        turns.attach_port(port.clone());
        let m = inboxes
            .enqueue(&a, TYPED, Source::Operator, "one".into())
            .unwrap();
        assert_eq!(port.0.load(Ordering::SeqCst), 1);
        let got = turns.take_next().unwrap();
        assert_eq!(got.id, m);
        turns.delivered(&got.id, "stream-json:mid-turn");
        assert!(matches!(
            records(&log).last(),
            Some(RecordKind::MessageDelivered(d)) if d.via == "stream-json:mid-turn" && d.message_id == m
        ));
        assert!(turns.held(), "open and unsealed");
        assert_eq!(turns.take_or_seal(), None);
        assert!(!turns.held());
    }

    /// **The rule after a report, as one value**: armed once, only by a line that names the report's
    /// argument and a turn the row reads as reported; it bounds a wait at the earlier of the clock
    /// and the grace; and a wait that ran out is the grace's ([`AfterReport::Spent`]) only where
    /// the grace was the earlier bound and has passed.
    #[test]
    fn a_turn_is_held_to_the_grace_only_once_it_has_reported() {
        use std::time::{Duration, Instant};
        let grace = Duration::from_millis(50);
        let never = AfterReport::Unreported.after_line("a plain line", grace, || panic!("read"));
        assert_eq!(never, AfterReport::Unreported, "no `narrative`, no read");
        let unread = AfterReport::Unreported.after_line(r#"{"narrative":"x"}"#, grace, || false);
        assert_eq!(unread, AfterReport::Unreported, "the row says not yet");
        let before = std::time::SystemTime::now();
        let armed = AfterReport::Unreported.after_line(r#"{"narrative":"x"}"#, grace, || true);
        let AfterReport::Grace { until, at } = armed else {
            panic!("armed: {armed:?}")
        };
        // The report's arrival is the instant the grace armed, and a lane reads it from the state.
        assert!(at.0 >= before && at.0 <= std::time::SystemTime::now());
        assert_eq!(armed.reported_at(), Some(at));
        assert_eq!(AfterReport::Unreported.reported_at(), None);
        assert_eq!(AfterReport::Spent.reported_at(), None);
        assert_eq!(
            armed.after_line(r#"{"narrative":"y"}"#, grace, || panic!("read")),
            armed,
            "armed once"
        );
        let clock = Instant::now() + Duration::from_secs(60);
        assert_eq!(armed.bound(clock), until);
        assert_eq!(AfterReport::Unreported.bound(clock), clock);
        assert_eq!(armed.bound_of(None), Some(until));
        assert_eq!(AfterReport::Unreported.bound_of(None), None);
        assert_eq!(armed.expired(Some(clock)), armed, "not yet passed");
        std::thread::sleep(grace);
        assert_eq!(armed.expired(Some(clock)), AfterReport::Spent);
        assert_eq!(armed.expired(None), AfterReport::Spent);
        let early = until - Duration::from_millis(1);
        assert_eq!(
            armed.expired(Some(early)),
            armed,
            "the clock was the earlier bound"
        );
        // A root's feed reads no report, so its turns never arm.
        let feed = TurnFeed::new(
            Arc::new(BoundInbox::new(Arc::new(recording().0), id("r"))),
            TYPED,
        );
        assert_eq!(
            feed.after_line(AfterReport::Unreported, r#"{"narrative":"x"}"#, || "x"
                .into()),
            AfterReport::Unreported
        );
    }

    #[test]
    fn a_message_renders_by_who_it_is_from() {
        let msg = |source| Message {
            id: "m".into(),
            source,
            text: "use the v2 API".into(),
            queued_at: SystemTime::UNIX_EPOCH,
        };
        assert_eq!(
            render(&msg(Source::Operator)),
            "marion: message from the operator: use the v2 API"
        );
        assert_eq!(
            render(&msg(Source::Ancestor {
                agent_id: id("019f0000-5b04-7000-8000-000000000000"),
                agent_type: "claude".into(),
            })),
            "marion: message from your parent (claude 5b04): use the v2 API"
        );
        let ended = render(&msg(Source::ChildEnded {
            child: id("c"),
            task_id: TaskId("t-1".into()),
            status: "completed".into(),
            agent_type: "codex-impl".into(),
            root: false,
            relayed_for: None,
        }));
        assert_eq!(
            ended,
            child_ended_text("codex-impl", false, "t-1", "use the v2 API")
        );
        assert!(
            ended
                .starts_with("The codex-impl child you backgrounded as task_id \"t-1\" has ended;")
        );
        assert!(ended.ends_with("\n\nuse the v2 API"));
    }
}

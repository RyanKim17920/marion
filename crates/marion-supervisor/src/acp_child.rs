//! §6.1 step 8 for the fifth harness: driving a spawned ACP agent through one real turn.
//!
//! marion can put a node on four harnesses. The fifth — §5.2's `acp` row — is compiled all the way
//! to an [`Invocation`] and an MCP declaration by `AcpAdapter`, and then has nowhere to go:
//! `duplex::launch_path` maps every `ControlTransport::Typed(_)` to `LaunchPath::Duplex`, and
//! `duplex::run_duplex` speaks claude-code's `stream-json`. An ACP agent handed a `stream-json`
//! frame answers nothing, so the declaration that S21 proved carries marion's bridge has never
//! reached a node. This module is the missing driver.
//!
//! # What it is, and what it is a second copy of
//!
//! The mechanism is `doctor`'s: `AcpChild`/`acp_live_turn` already take a real `opencode acp` from
//! spawn to `end_turn` from the shipped `marion-supervisor doctor` binary, and nothing here is a
//! new idea about ACP. What differs is what the two are *for*, and the differences are not
//! cosmetic:
//!
//! * **doctor probes; this runs a node.** doctor's `session/new` deliberately carries
//!   [`McpDeclaration::None`] so marion is not on both ends of its own assertion (§8). A node run
//!   carries the adapter's real declaration — the whole point of the fifth `McpRoute` — so the id
//!   this driver correlates its answer against is read *out of the declaration the adapter built*
//!   rather than assumed, and a declaration the driver cannot correlate or extend is refused
//!   before anything is spawned.
//! * **doctor answers nothing the agent asks; a node run must.** doctor's micro-prompt is chosen so
//!   the turn never needs a permission, and `AcpChild` consequently has no inbound request path at
//!   all. A real prompt can ask for one — S21's own probe grew `answer_agent_requests` for exactly
//!   this — and an unanswered client-bound request hangs the turn until the wall clock kills it.
//!   This driver answers that one surface against the exact session and launch allowlist. It
//!   advertises no filesystem or terminal authority and implements neither.
//! * **doctor reports prose; this returns a transcript.** The three fields every other child path
//!   returns, with `stdout` being the agent's own frames verbatim so `acp::parse_stream` and
//!   `acp::marion_calls` read what the agent wrote and not a re-serialisation of it.
//!
//! # The transcript is the agent's stdout and nothing else
//!
//! `tests/fixtures/s21/opencode-acp-session.jsonl` is one direction only — every line in it is a
//! frame `opencode acp` wrote — and `acp::json_frames` is a line splitter with no notion of
//! direction. Interleaving marion's own requests into `stdout` here would put frames carrying
//! `"method":"session/prompt"` in front of a reader that scans every frame for `result.stopReason`
//! and for `session/update` tool calls. It would not currently misread one, which is precisely why
//! it must not be done on the strength of that: the reader is written against a capture of one
//! direction, so this produces one direction.
//!
//! # Threads, not a runtime
//!
//! The workspace has no async runtime and `agent-client-protocol` 2.0.0 is not a dependency. One
//! detached reader thread per pipe and a poll loop, exactly as `doctor` and `run_bounded` do it.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use marion_harness::{AgentHandshake, ChildExit, Invocation, acp};

use crate::run::{DRAIN_GRACE, Drain, kill_process_tree};

mod cancel;
use cancel::CancelInbox;
pub(crate) use cancel::{AcpCancel, AcpCancelAck, AcpCancelError};
mod steer;
use steer::SteerInbox;
pub(crate) use steer::{AcpSteer, AcpSteerAck, AcpSteerError};
mod writer;
use writer::StdinWriter;
#[cfg(test)]
use writer::WriteCommand;

unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

const SIGINT: i32 = 2;
const SIGKILL: i32 = 9;

/// The JSON-RPC id marion stamps on `initialize`. doctor's number, kept, so a capture taken with
/// one and read against the other still correlates.
const INITIALIZE_ID: u64 = 0;
/// The id on `session/prompt`. `session/new`'s is **not** a constant here — it is read out of the
/// declaration the adapter compiled (`marion_harness::adapter::SESSION_NEW_ID` is where it is
/// stamped), because a driver that assumed the value and an adapter that changed it would not fail
/// loudly; they would wait out the whole session budget for an answer that had already arrived
/// under a different id.
const PROMPT_ID: u64 = 2;
#[cfg(test)]
const RECOVERY_PROMPT_ID: u64 = 3;
pub(crate) const REPORT_DECLINED_SENTINEL: &str = "MARION_REPORT_DECLINED";

/// How long the agent is given to answer `initialize`. A process start and one frame.
///
/// S22 measured what makes this a budget and not a formality: `npx -y @agentclientprotocol/codex-acp`
/// was still *downloading* when 30 s expired, returned zero frames, and looked exactly like a dead
/// agent. The same version run from `node_modules/.bin` handshakes in under a second. So an expiry
/// here is reported as an expiry with the agent's stderr attached, never as "the agent is broken".
const HANDSHAKE_BUDGET: Duration = Duration::from_secs(30);

/// How long `session/new` is given. Longer than the handshake because S20 measured it reaching a
/// vendor over the network before answering — including to say no (`gemini --acp`'s `-32000`).
const SESSION_BUDGET: Duration = Duration::from_secs(60);

/// How long the cancelled turn is given to answer after `session/cancel`.
///
/// `session/cancel` is a notification: the pending `session/prompt` answers it with
/// `stopReason: "cancelled"` (§5.2). That answer is worth waiting a few seconds for — it is the
/// agent's own statement that it stopped, and it lands in the transcript where a reader can see it
/// — but it is not worth waiting for indefinitely, because an agent that ignores the cancel is
/// exactly the agent the kill below exists for.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// Once the child and its process group are gone, a blocked pipe write should unwind immediately.
/// This second ceiling keeps teardown truthful even if the platform fails to wake that writer.
const WRITE_JOIN_BUDGET: Duration = Duration::from_millis(250);

/// How long the agent is given to go away on SIGINT before the process group is killed. doctor's
/// number, for the same reason: §8 calls a binary that hangs on interrupt a distinct finding from a
/// binary that is absent.
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);

/// How often a wait wakes to re-read the frame sink.
const POLL: Duration = Duration::from_millis(20);

/// How long after the agent's process is gone marion keeps reading its pipe before concluding the
/// answer is never coming. Not zero: the frames are drained by another thread, so an agent that
/// wrote its last frame and exited in the same breath has a window in which the process is dead and
/// the answer is still in flight through a pipe and a mutex.
const DEATH_GRACE: Duration = Duration::from_millis(250);

/// How much of the agent's stderr a refusal carries. Enough to hold a stack trace's last words;
/// bounded because an error message is read by a person and an agent that fails at startup can
/// write megabytes.
const STDERR_EXCERPT: usize = 2000;

#[derive(Clone, Copy)]
pub(crate) struct AcpSteerWitness<'a> {
    agent: &'a acp::Agent,
    program_version: &'a str,
}

impl<'a> AcpSteerWitness<'a> {
    pub(crate) fn new(agent: &'a acp::Agent, program_version: &'a str) -> Self {
        Self {
            agent,
            program_version,
        }
    }

    fn admits(&self, handshake: &AgentHandshake) -> bool {
        *self.agent == acp::OPENCODE
            && self.program_version == "1.17.3"
            && handshake.name == "OpenCode"
            && handshake.version.as_deref() == Some("1.17.3")
    }
}

fn capability_retractions(
    handshake: &AgentHandshake,
    steer_witness: Option<&AcpSteerWitness<'_>>,
) -> marion_core::CapabilityRetractions {
    let mut retractions = handshake.capability_retractions();
    if steer_witness.is_some_and(|witness| witness.admits(handshake)) {
        retractions.steer = false;
    }
    retractions
}

/// Why the prompt wait ended. This is separate from process shutdown: an ACP server normally
/// outlives a turn, so its exit status cannot identify the turn's outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcpTurnOutcome {
    Answered,
    ReportDeclined,
    Cancelled,
    TimedOut,
    AgentExited,
}

fn start_stdout_reader(
    out: ChildStdout,
    sink: Arc<Mutex<Vec<String>>>,
    eof: Arc<AtomicBool>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("marion-acp-stdout".into())
        .spawn(move || {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                sink.lock().expect("frame sink").push(line);
            }
            eof.store(true, Ordering::Relaxed);
        })
}

/// Owns every fallible post-spawn resource until a complete [`Driver`] can take them.
struct DriverStartGuard {
    armed: bool,
    child: Option<Child>,
    pid: i32,
    stdin: Option<StdinWriter>,
    stdout_thread: Option<std::thread::JoinHandle<()>>,
    stderr: Option<Drain>,
}

impl DriverStartGuard {
    fn new(child: Child) -> Self {
        let pid = child.id() as i32;
        Self {
            armed: true,
            child: Some(child),
            pid,
            stdin: None,
            stdout_thread: None,
            stderr: None,
        }
    }

    fn complete(mut self) -> (Child, StdinWriter, Drain) {
        assert!(self.child.is_some());
        assert!(self.stdin.is_some());
        assert!(self.stderr.is_some());
        self.armed = false;
        // The running Driver intentionally detaches its stdout reader: process-group teardown is
        // what closes every inherited write end. Until this point the guard retains the handle so
        // a later construction failure can prove that reader stopped.
        drop(self.stdout_thread.take());
        (
            self.child.take().expect("construction owns the child"),
            self.stdin.take().expect("construction owns stdin"),
            self.stderr.take().expect("construction owns stderr"),
        )
    }
}

impl Drop for DriverStartGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(stdin) = self.stdin.as_mut() {
            stdin.close();
        }
        kill_process_tree(self.pid);
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        kill_process_tree(self.pid);
        if let Some(stdin) = self.stdin.as_mut() {
            stdin.finish_after_reap();
        }
        if let Some(thread) = self.stdout_thread.take() {
            let deadline = Instant::now() + WRITE_JOIN_BUDGET;
            while !thread.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
        if let Some(stderr) = self.stderr.take() {
            let _ = stderr.finish(Instant::now() + DRAIN_GRACE);
        }
    }
}

enum SettleEvent {
    Response(String),
    Cancelled,
    Deadline,
    AgentExited,
}

#[derive(Clone, Copy)]
enum ResponseCancel {
    Close,
    Keep,
}

struct SteerTurn<'a> {
    session: &'a str,
    prompt_ids: &'a mut PromptIds,
    admitted: Option<u64>,
}

#[derive(Clone, Copy)]
struct PromptIds {
    next: Option<u64>,
}

impl PromptIds {
    fn after_setup(session_id: u64) -> Option<Self> {
        let after_setup = session_id.checked_add(1)?;
        Some(Self {
            next: Some(after_setup.max(PROMPT_ID)),
        })
    }

    fn reserve(&mut self) -> Option<u64> {
        let id = self.next?;
        self.next = id.checked_add(1);
        Some(id)
    }
}

enum ResponseState {
    Waiting { frame_fence: usize },
    Captured(String),
    Retired,
}

#[derive(Default)]
struct ResponseLedger {
    requests: HashMap<u64, ResponseState>,
}

impl ResponseLedger {
    fn register(&mut self, id: u64, frame_fence: usize) -> bool {
        match self.requests.entry(id) {
            Entry::Vacant(request) => {
                request.insert(ResponseState::Waiting { frame_fence });
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    fn abandon(&mut self, id: u64) {
        if let Some(request) = self.requests.get_mut(&id) {
            *request = ResponseState::Retired;
        }
    }

    fn capture(&mut self, frame_index: usize, id: u64, frame: String) {
        let Some(request) = self.requests.get_mut(&id) else {
            return;
        };
        let ResponseState::Waiting { frame_fence } = request else {
            return;
        };
        if frame_index >= *frame_fence {
            *request = ResponseState::Captured(frame);
        }
    }

    fn take(&mut self, id: u64) -> Option<String> {
        let request = self.requests.get_mut(&id)?;
        let ResponseState::Captured(frame) = request else {
            return None;
        };
        let frame = std::mem::take(frame);
        *request = ResponseState::Retired;
        Some(frame)
    }

    fn is_retired(&self, id: u64) -> bool {
        matches!(self.requests.get(&id), Some(ResponseState::Retired))
    }
}

/// What a driven ACP turn leaves behind, in the three fields every marion child path returns.
#[derive(Debug)]
pub struct AcpRun {
    /// Every frame the agent wrote, one per line, verbatim and in arrival order — including lines
    /// that are not JSON, because `acp::parse_stream` is given what the agent wrote and decides for
    /// itself. This is the string the adapter's reader consumes.
    pub stdout: String,
    pub stderr: String,
    /// **Deliberately not the turn's verdict.** `acp::parse_stream` ignores it, and this driver is
    /// the reason it can: an ACP agent is a long-lived stdio server that marion kills, so this
    /// describes marion's shutdown. What describes the turn is `stopReason` and the frames.
    pub exit: ChildExit,
    /// A pipe was still open when the drain bound expired, so the capture is a prefix (§6.7:
    /// recorded, never silent).
    pub capture_truncated: bool,
    /// The exact tool title from each permission request marion rejected. `run_spawn` records
    /// these through the same journal boundary used by duplex children.
    pub denied_permissions: Vec<String>,
}

/// One ACP turn, as plain data.
pub struct AcpChildSpec<'a> {
    /// Program, args, env and cwd, already compiled by `AcpAdapter::compile`.
    pub inv: &'a Invocation,
    /// The `session/new` **request** the adapter built (`HarnessAdapter::session_declaration`),
    /// whole — envelope, id and all — or `None` for a session with no MCP servers declared.
    ///
    /// The whole request rather than its params, because the id is half of what a driver needs and
    /// splitting the frame here would mean re-assembling it against a second idea of what the
    /// adapter stamped. `None` compiles `acp::session_new_request(_, cwd, &[])`: an **empty**
    /// `mcpServers`, which is the shape S21 sent on every probe, and never an absent key.
    pub session_declaration: Option<Value>,
    pub prompt: &'a str,
    /// The exact model-facing tool titles this launch permits without operator intervention.
    /// Sourced from the same [`marion_harness::LaunchSpec`] that compiled the ACP invocation.
    pub allowed_tools: &'a [String],
    /// The wall clock for the turn.
    ///
    /// It bounds the whole conversation, not each step: `initialize` and `session/new` take their
    /// own measured budgets clipped to whatever is left of this, and the prompt gets the remainder.
    /// The function returns within `bound` plus the shutdown grace (a cancel, an interrupt and a
    /// drain), which is bounded and small — never within `bound` exactly, because a kill that is
    /// not waited on is a leak.
    pub bound: Duration,
    /// Called with the pid the instant it is known, **before one byte is written to the node**.
    ///
    /// §6.1 step 7's confirmation is the caller's to write and this is the first instant it can be
    /// written truthfully. See the same call in `duplex::run_duplex`: putting it here rather than
    /// after the handshake means the window in which a process exists and no durable record names
    /// it is one append and one fsync wide, instead of the node's whole first turn.
    pub on_started: &'a dyn Fn(i32),
    /// Persist the validated handshake's capability withdrawals before the session is opened.
    pub on_capabilities_refined:
        &'a dyn Fn(marion_core::CapabilityRetractions) -> Result<(), crate::journal::JournalError>,
}

impl std::fmt::Debug for AcpChildSpec<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpChildSpec")
            .field("inv", &self.inv)
            .field("session_declaration", &self.session_declaration)
            .field("prompt", &self.prompt)
            .field("allowed_tools", &self.allowed_tools)
            .field("bound", &self.bound)
            .field("on_started", &"<on_started>")
            .field("on_capabilities_refined", &"<on_capabilities_refined>")
            .finish()
    }
}

/// One optional, same-session prompt after an otherwise completed primary turn.
///
/// The driver owns only timing and ACP correlation. The caller renders the harness-specific words
/// and supplies the transcript predicate, so this module does not acquire a second tool parser.
pub(crate) struct AcpRecovery<'a> {
    prompt: &'a str,
    eligible: &'a dyn Fn(&str) -> bool,
}

impl<'a> AcpRecovery<'a> {
    pub(crate) fn new(prompt: &'a str, eligible: &'a dyn Fn(&str) -> bool) -> Self {
        Self { prompt, eligible }
    }
}

/// Why marion has no transcript.
///
/// Every variant names what marion asked for and did not get, and carries the agent's own words
/// where it has any — its stderr, or the JSON-RPC error it answered with. A turn that *ran* and
/// went badly is not in here: a refused `session/prompt`, a cancelled turn and a tool call the
/// agent marked failed are all facts in the transcript, and `acp::parse_stream` is what reads them.
/// This enum is only for the cases where there is nothing to read.
#[derive(Debug, thiserror::Error)]
pub enum AcpChildError {
    #[error("could not start the ACP agent `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    /// A frame was not acknowledged as completely flushed before its deadline or pipe error.
    /// Delivery is indeterminate: the agent may have received none, part, or all of it, so the
    /// writer is poisoned and the frame is never retried or followed by another one.
    #[error(
        "could not confirm complete delivery of ACP frame for `{step}`; it may have been partially \
         or fully delivered: {source}"
    )]
    Unwritable {
        step: &'static str,
        #[source]
        source: std::io::Error,
    },
    /// The adapter handed over a session declaration the driver cannot correlate or extend.
    /// Checked before the agent is spawned, because the alternative is a live agent waiting on a
    /// frame it will never understand and a driver waiting on an id nobody stamped.
    #[error(
        "the session declaration marion compiled cannot be driven: {what}. \
         `AcpAdapter::session_declaration` must return a `session/new` request with a numeric id \
         distinct from `initialize` and leave a numeric id for each later request"
    )]
    Declaration { what: String },
    #[error(
        "the agent never answered `initialize` within {waited:?}, so marion never learned what it \
         is or what it can do and no session was opened. It wrote {frames} frames. Its stderr: \
         {stderr}"
    )]
    NoHandshake {
        waited: Duration,
        frames: usize,
        stderr: String,
    },
    /// It answered, and the answer is not one marion can key on — a wire version it does not speak,
    /// an anonymous agent, or a JSON-RPC error. `AcpError` already carries the agent's own words.
    #[error("the agent answered `initialize` with something marion cannot use: {0}")]
    Handshake(#[source] acp::AcpError),
    #[error(
        "the pinned ACP agent identified itself as {got_name} {got_version:?}, not the required \
         {expected_name} {expected_version}; marion refused it before opening a session"
    )]
    UnexpectedIdentity {
        expected_name: &'static str,
        expected_version: &'static str,
        got_name: String,
        got_version: Option<String>,
    },
    #[error("could not durably record the validated ACP capability refinement: {0}")]
    CapabilityRecord(#[source] crate::journal::JournalError),
    #[error(
        "the agent completed `initialize` and then never answered `session/new` within {waited:?}, \
         so there is no session to prompt. It wrote {frames} frames. Its stderr: {stderr}"
    )]
    NoSession {
        waited: Duration,
        frames: usize,
        stderr: String,
    },
    /// **The S20 blocker's shape**, and it is the agent's refusal rather than marion's failure to
    /// understand: `gemini --acp` answers `-32000`, *"This client is no longer supported for Gemini
    /// Code Assist for individuals"*. No adapter can route around it, so it is reported in the
    /// vendor's own sentence.
    #[error("the agent refused to open a session: {0}")]
    SessionRefused(#[source] acp::AcpError),
    #[error("could not durably record the validated ACP session binding: {0}")]
    SessionRecord(#[source] std::io::Error),
}

fn record_refinement_then_send_session(
    retracted: marion_core::CapabilityRetractions,
    record: &dyn Fn(marion_core::CapabilityRetractions) -> Result<(), crate::journal::JournalError>,
    send: impl FnOnce() -> Result<(), AcpChildError>,
) -> Result<(), AcpChildError> {
    record(retracted).map_err(AcpChildError::CapabilityRecord)?;
    send()
}

fn bind_session_then<T, E>(
    session: &str,
    bind: impl FnOnce(&str) -> Result<(), E>,
    continue_turn: impl FnOnce() -> T,
) -> Result<T, E> {
    bind(session).map(|()| continue_turn())
}

fn send_prompt_then_publish<T, E>(
    target: &mut T,
    send_prompt: impl FnOnce(&mut T) -> Result<(), E>,
    publish_cancel: impl FnOnce(&mut T),
    publish_steer: impl FnOnce(&mut T),
    publish_running: impl FnOnce(&mut T),
) -> Result<(), E> {
    send_prompt(target)?;
    publish_cancel(target);
    publish_steer(target);
    publish_running(target);
    Ok(())
}

/// Drive one ACP turn and hand back the transcript.
///
/// The order is ACP's, and each step is bounded and refuses by name rather than falling through to
/// the next:
///
/// 1. spawn, in **its own process group** — the group is what makes the kill able to reach marion's
///    own MCP bridge, which the *agent* starts from the `session/new` declaration and which
///    inherits the agent's stdout write end;
/// 2. [`AcpChildSpec::on_started`], before one byte goes out;
/// 3. `initialize`, and a handshake marion can key on (§3.3's stage two);
/// 4. [`AcpChildSpec::on_capabilities_refined`], before the session can widen on replay;
/// 5. `session/new`, carrying the adapter's declaration, correlated on that request's own id;
/// 6. `session/prompt`, answering the agent's client-bound requests as they arrive;
/// 7. on expiry, `session/cancel` and then the kill — with the frames collected so far kept, and an
///    exit that says marion ended it.
pub fn run_acp_child(spec: AcpChildSpec<'_>) -> Result<AcpRun, AcpChildError> {
    run_acp_child_with_policy(
        spec,
        |_| Ok(()),
        |_| {},
        || {},
        FinishAttribution::AnyUnanswered,
        None,
        None,
        None::<fn(AcpSteer)>,
    )
    .map(|(run, _)| run)
}

/// Drive one ACP turn and publish its admitted single-use controls once the prompt is live.
#[cfg(test)]
pub(crate) fn run_acp_child_controlled(
    spec: AcpChildSpec<'_>,
    publish_cancel: impl FnOnce(AcpCancel),
) -> Result<(AcpRun, AcpTurnOutcome), AcpChildError> {
    run_acp_child_with_policy(
        spec,
        |_| Ok(()),
        publish_cancel,
        || {},
        FinishAttribution::DeadlineOnly,
        None,
        None,
        None::<fn(AcpSteer)>,
    )
}

#[cfg(test)]
pub(crate) fn run_acp_child_controlled_with_recovery(
    spec: AcpChildSpec<'_>,
    recovery: AcpRecovery<'_>,
    publish_cancel: impl FnOnce(AcpCancel),
) -> Result<(AcpRun, AcpTurnOutcome), AcpChildError> {
    run_acp_child_controlled_observed(
        spec,
        |_| Ok(()),
        Some(recovery),
        None,
        publish_cancel,
        None::<fn(AcpSteer)>,
        || {},
    )
}

pub(crate) fn run_acp_child_controlled_observed(
    spec: AcpChildSpec<'_>,
    on_session_bound: impl FnOnce(&str) -> std::io::Result<()>,
    recovery: Option<AcpRecovery<'_>>,
    steer_witness: Option<&AcpSteerWitness<'_>>,
    publish_cancel: impl FnOnce(AcpCancel),
    publish_steer: Option<impl FnOnce(AcpSteer)>,
    on_running: impl FnMut(),
) -> Result<(AcpRun, AcpTurnOutcome), AcpChildError> {
    run_acp_child_with_policy(
        spec,
        on_session_bound,
        publish_cancel,
        on_running,
        FinishAttribution::DeadlineOnly,
        recovery,
        steer_witness,
        publish_steer,
    )
}

#[cfg(test)]
fn run_acp_child_controlled_steered(
    spec: AcpChildSpec<'_>,
    steer_witness: &AcpSteerWitness<'_>,
    publish_cancel: impl FnOnce(AcpCancel),
    publish_steer: impl FnOnce(AcpSteer),
    on_running: impl FnMut(),
) -> Result<(AcpRun, AcpTurnOutcome), AcpChildError> {
    run_acp_child_with_policy(
        spec,
        |_| Ok(()),
        publish_cancel,
        on_running,
        FinishAttribution::DeadlineOnly,
        None,
        Some(steer_witness),
        Some(publish_steer),
    )
}

#[derive(Clone, Copy)]
enum FinishAttribution {
    /// Compatibility with the original public driver: every unanswered prompt was attributed to
    /// marion cutting the turn short because process death and deadline were not distinguished.
    AnyUnanswered,
    /// The controlled seam reports the exhaustive turn outcome and attributes only actual expiry.
    DeadlineOnly,
}

impl FinishAttribution {
    fn marion_cut_it_short(self, outcome: AcpTurnOutcome) -> bool {
        match self {
            Self::AnyUnanswered => matches!(
                outcome,
                AcpTurnOutcome::Cancelled | AcpTurnOutcome::TimedOut | AcpTurnOutcome::AgentExited
            ),
            Self::DeadlineOnly => outcome == AcpTurnOutcome::TimedOut,
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "lifecycle callbacks stay explicit"
)]
fn run_acp_child_with_policy(
    spec: AcpChildSpec<'_>,
    on_session_bound: impl FnOnce(&str) -> std::io::Result<()>,
    publish_cancel: impl FnOnce(AcpCancel),
    mut on_running: impl FnMut(),
    finish_attribution: FinishAttribution,
    recovery: Option<AcpRecovery<'_>>,
    steer_witness: Option<&AcpSteerWitness<'_>>,
    publish_steer: Option<impl FnOnce(AcpSteer)>,
) -> Result<(AcpRun, AcpTurnOutcome), AcpChildError> {
    // Before the spawn: a declaration marion cannot correlate against is a hang, and a hang after a
    // process exists costs the whole wall clock to discover.
    let session_new = match spec.session_declaration {
        Some(d) => d,
        None => {
            acp::session_new_request(marion_harness::adapter::SESSION_NEW_ID, &spec.inv.cwd, &[])
        }
    };
    let session_new_id = declared_id(&session_new)?;
    if session_new_id == INITIALIZE_ID {
        return Err(AcpChildError::Declaration {
            what: format!(
                "its numeric id `{session_new_id}` collides with the id reserved for `initialize`"
            ),
        });
    }
    let mut prompt_ids =
        PromptIds::after_setup(session_new_id).ok_or_else(|| AcpChildError::Declaration {
            what: format!(
                "its numeric id `{session_new_id}` leaves no numeric id for `session/prompt`"
            ),
        })?;
    let prompt_id = prompt_ids
        .reserve()
        .ok_or_else(|| AcpChildError::Declaration {
            what: "its numeric id leaves no unused numeric id for `session/prompt`".into(),
        })?;
    let mut optional_capacity = prompt_ids;
    if publish_steer.is_some() {
        optional_capacity
            .reserve()
            .ok_or_else(|| AcpChildError::Declaration {
                what: "its numeric id leaves no unused numeric id for the in-flight follow-up \
                       `session/prompt`"
                    .into(),
            })?;
    }
    if recovery.is_some() {
        optional_capacity
            .reserve()
            .ok_or_else(|| AcpChildError::Declaration {
                what: "its numeric id leaves no unused numeric id for the recovery \
                       `session/prompt`"
                    .into(),
            })?;
    }
    // `checked_add`, for `run_bounded`'s reason: `Instant + Duration` panics on overflow, and every
    // escape from here on abandons a live process. Saturating to the bound's own ceiling keeps an
    // unrepresentable request finite instead of turning it into "kill it now" or "never".
    let deadline = Instant::now()
        .checked_add(spec.bound)
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400));

    let mut agent = Driver::spawn(spec.inv, spec.allowed_tools)?;
    (spec.on_started)(agent.pid);

    let handshake_deadline = clip(deadline, HANDSHAKE_BUDGET);
    agent.send_request(
        acp::initialize_request(INITIALIZE_ID),
        "initialize",
        handshake_deadline,
    )?;
    let handshake = match agent.settle(INITIALIZE_ID, handshake_deadline)? {
        SettleEvent::Response(f) => f,
        SettleEvent::Deadline | SettleEvent::AgentExited => {
            return Err(agent.refuse(|end, frames| AcpChildError::NoHandshake {
                waited: HANDSHAKE_BUDGET,
                frames,
                stderr: excerpt(&end.stderr),
            }));
        }
        SettleEvent::Cancelled => unreachable!("cancel control is unpublished before initialize"),
    };
    // Parsed, not merely received. §3.3's stage two is what narrows this agent's capabilities, and
    // an agent that answers with a wire version marion does not speak has to be refused here rather
    // than prompted anyway and read with a v1 reader.
    let handshake = match AgentHandshake::parse(&handshake) {
        Ok(handshake) => handshake,
        Err(e) => {
            let _ = agent.finish(true);
            return Err(AcpChildError::Handshake(e));
        }
    };
    if let Some(pin) = spec.inv.pin
        && (handshake.name != pin.initialize_name
            || handshake.version.as_deref() != Some(pin.initialize_version))
    {
        let _ = agent.finish(true);
        return Err(AcpChildError::UnexpectedIdentity {
            expected_name: pin.initialize_name,
            expected_version: pin.initialize_version,
            got_name: handshake.name,
            got_version: handshake.version,
        });
    }

    let session_deadline = clip(deadline, SESSION_BUDGET);
    let retractions = capability_retractions(&handshake, steer_witness);
    let steer_admitted = !retractions.steer;
    let session_sent =
        record_refinement_then_send_session(retractions, spec.on_capabilities_refined, || {
            agent
                .send_request(session_new, "session/new", session_deadline)
                .map(|_| ())
        });
    if matches!(&session_sent, Err(AcpChildError::CapabilityRecord(_))) {
        let _ = agent.finish(true);
    }
    session_sent?;
    let opened = match agent.settle(session_new_id, session_deadline)? {
        SettleEvent::Response(f) => f,
        SettleEvent::Deadline | SettleEvent::AgentExited => {
            return Err(agent.refuse(|end, frames| AcpChildError::NoSession {
                waited: SESSION_BUDGET,
                frames,
                stderr: excerpt(&end.stderr),
            }));
        }
        SettleEvent::Cancelled => unreachable!("cancel control is unpublished before session/new"),
    };
    let session = match acp::session_id(&opened) {
        Ok(s) => s,
        Err(e) => {
            let _ = agent.finish(true);
            return Err(AcpChildError::SessionRefused(e));
        }
    };
    let first_prompt = bind_session_then(&session, on_session_bound, || {
        agent.activate_session(&session);
        let prompt = acp::prompt_request(prompt_id, &session, spec.prompt);
        send_prompt_then_publish(
            &mut agent,
            |agent| {
                agent
                    .send_request(prompt, "session/prompt", deadline)
                    .map(|_| ())
            },
            |agent| agent.publish_cancel(publish_cancel),
            |agent| {
                if steer_admitted && let Some(publish_steer) = publish_steer {
                    agent.publish_steer(publish_steer);
                }
            },
            |_| on_running(),
        )
    });
    match first_prompt {
        Ok(sent) => sent?,
        Err(source) => {
            let _ = agent.finish(true);
            return Err(AcpChildError::SessionRecord(source));
        }
    }
    let final_recovery_eligible = recovery.as_ref().map(|recovery| recovery.eligible);
    let outcome =
        agent.settle_prompt_turn(&session, prompt_id, &mut prompt_ids, deadline, recovery)?;

    let (end, _) = agent.finish(finish_attribution.marion_cut_it_short(outcome));
    let outcome = if outcome == AcpTurnOutcome::ReportDeclined
        && (end.capture_truncated
            || !final_recovery_eligible.is_some_and(|eligible| eligible(&end.stdout)))
    {
        AcpTurnOutcome::Answered
    } else {
        outcome
    };
    let denied_permissions = std::mem::take(&mut agent.denied_permissions);
    Ok((
        AcpRun {
            stdout: end.stdout,
            stderr: end.stderr,
            exit: end.exit,
            capture_truncated: end.capture_truncated,
            denied_permissions,
        },
        outcome,
    ))
}

fn response_ended_turn(frame: &str) -> bool {
    serde_json::from_str::<Value>(frame)
        .ok()
        .is_some_and(|frame| {
            frame.pointer("/result/stopReason").and_then(Value::as_str) == Some("end_turn")
        })
}

/// The id the adapter stamped on its `session/new`, or a refusal naming what arrived instead.
fn declared_id(request: &Value) -> Result<u64, AcpChildError> {
    let method = request.get("method").and_then(Value::as_str);
    if method != Some("session/new") {
        return Err(AcpChildError::Declaration {
            what: match method {
                Some(m) => format!("its method is `{m}`"),
                None => "it names no method at all".into(),
            },
        });
    }
    request
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| AcpChildError::Declaration {
            what: "it carries no numeric `id`, so the agent's answer could not be told from a \
                   notification"
                .into(),
        })
}

/// A step's deadline: its own measured budget, clipped to what is left of the caller's wall clock.
/// Never the later of the two — the caller's number is a ceiling, and a step budget that outran it
/// would make the wall clock advisory.
fn clip(overall: Instant, budget: Duration) -> Instant {
    let step = Instant::now()
        .checked_add(budget)
        .unwrap_or_else(|| Instant::now() + budget / 2);
    step.min(overall)
}

/// The last of `s`, bounded. The *last*, because a process that failed at startup says why in its
/// final lines and buries them under whatever it logged on the way there.
fn excerpt(s: &str) -> String {
    let s = s.trim_end();
    if s.len() <= STDERR_EXCERPT {
        return if s.is_empty() {
            "<empty>".into()
        } else {
            s.into()
        };
    }
    let cut = s.len() - STDERR_EXCERPT;
    let cut = (cut..s.len())
        .find(|i| s.is_char_boundary(*i))
        .unwrap_or(s.len());
    format!("…{}", &s[cut..])
}

/// What the shutdown produced.
struct Finish {
    stdout: String,
    stderr: String,
    exit: ChildExit,
    capture_truncated: bool,
}

/// A spawned ACP agent with both pipes drained by threads, so a client-bound request can be
/// answered while frames are still arriving.
///
/// **Every exit from this struct kills the agent, and kills its group.** An ACP agent is a
/// long-lived stdio server that never closes stdout on its own — §8's leak check names exactly this
/// shape — and the agent's own children (marion's MCP bridge among them) inherit its pipes.
/// [`Drop`] is what makes that true on the paths that return an error; [`Driver::finish`] is the
/// one that also reports what the kill took.
struct Driver {
    child: Child,
    pid: i32,
    stdin: StdinWriter,
    /// Every line the agent has written, in order. Shared with the reader thread.
    frames: Arc<Mutex<Vec<String>>>,
    /// The reader thread reached EOF, i.e. every holder of the stdout write end let go. False at
    /// the end of a run means the transcript is a prefix.
    stdout_eof: Arc<AtomicBool>,
    stderr: Option<Drain>,
    /// How far into `frames` the classifier has read. Requests are answered once and responses are
    /// indexed once, however many times a wait loop wakes.
    cursor: usize,
    /// Registered response identities and the frames captured after each registration fence.
    /// Unknown, duplicate, and pre-registration responses remain in the transcript but cannot
    /// satisfy a later request.
    responses: ResponseLedger,
    /// Client-bound requests captured alongside a response are retained for the next settle step.
    /// That lets the awaited response win immediately without losing independent bidirectional
    /// work that the agent may still be waiting on.
    pending_requests: Vec<Value>,
    /// `None` until `session/new` has returned. A permission request before that point is answered
    /// fail-closed because there is no active resource identity to authorize against.
    permission_session: Option<String>,
    allowed_tools: Vec<String>,
    /// Tool-call identities whose unique `allow_once` option was already selected. A one-shot
    /// grant authorizes one request, not every later request that replays its id and title.
    granted_permission_ids: HashSet<String>,
    denied_permissions: Vec<String>,
    cancel: Option<CancelInbox>,
    steer: Option<SteerInbox>,
}

fn driver_start_error(
    inv: &Invocation,
    stage: &'static str,
    source: std::io::Error,
) -> AcpChildError {
    let kind = source.kind();
    AcpChildError::Spawn {
        program: inv.program.clone(),
        source: std::io::Error::new(kind, format!("could not start {stage}: {source}")),
    }
}

impl Driver {
    fn spawn(inv: &Invocation, allowed_tools: &[String]) -> Result<Self, AcpChildError> {
        Self::spawn_with_io(
            inv,
            allowed_tools,
            |_, stdin| StdinWriter::start(stdin),
            start_stdout_reader,
            Drain::try_start,
        )
    }

    fn spawn_with_io(
        inv: &Invocation,
        allowed_tools: &[String],
        start_writer: impl FnOnce(i32, ChildStdin) -> std::io::Result<StdinWriter>,
        start_stdout: impl FnOnce(
            ChildStdout,
            Arc<Mutex<Vec<String>>>,
            Arc<AtomicBool>,
        ) -> std::io::Result<std::thread::JoinHandle<()>>,
        start_stderr: impl FnOnce(ChildStderr) -> std::io::Result<Drain>,
    ) -> Result<Self, AcpChildError> {
        let mut cmd = Command::new(&inv.program);
        inv.apply_environment(&mut cmd);
        cmd.args(&inv.args)
            .current_dir(&inv.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own group. The agent starts marion's MCP bridge from the `session/new` declaration
        // (S21 watched it happen), that bridge inherits both of the agent's pipes, and a `read` on
        // a pipe returns EOF only when *every* write end is closed. So killing the agent alone
        // leaves the drains wedged — `duplex` measured that deadlock — and killing the group is
        // what closes them. `kill_process_tree` refuses marion's own pgid, so without a group of
        // its own the sweep would have nothing it is allowed to address.
        cmd.process_group(0);
        let child = crate::spawn_receive_gate::SPAWN_RECEIVE_GATE
            .spawn(&mut cmd)
            .map_err(|source| AcpChildError::Spawn {
                program: inv.program.clone(),
                source,
            })?;
        let mut construction = DriverStartGuard::new(child);
        let pid = construction.pid;
        let stdin_pipe = construction
            .child
            .as_mut()
            .expect("construction owns the child")
            .stdin
            .take()
            .expect("stdin was piped");
        construction.stdin =
            Some(start_writer(pid, stdin_pipe).map_err(|source| {
                driver_start_error(inv, "the bounded ACP stdin writer", source)
            })?);
        let frames = Arc::new(Mutex::new(Vec::new()));
        let stdout_eof = Arc::new(AtomicBool::new(false));
        let out = construction
            .child
            .as_mut()
            .expect("construction owns the child")
            .stdout
            .take()
            .expect("stdout was piped");
        construction.stdout_thread = Some(
            start_stdout(out, Arc::clone(&frames), Arc::clone(&stdout_eof))
                .map_err(|source| driver_start_error(inv, "the ACP stdout reader", source))?,
        );
        let stderr_pipe = construction
            .child
            .as_mut()
            .expect("construction owns the child")
            .stderr
            .take()
            .expect("stderr was piped");
        construction.stderr = Some(
            start_stderr(stderr_pipe)
                .map_err(|source| driver_start_error(inv, "the ACP stderr drain", source))?,
        );
        let (child, stdin, stderr) = construction.complete();
        Ok(Self {
            child,
            pid,
            stdin,
            frames,
            stdout_eof,
            stderr: Some(stderr),
            cursor: 0,
            responses: ResponseLedger::default(),
            pending_requests: Vec::new(),
            permission_session: None,
            allowed_tools: allowed_tools.to_vec(),
            granted_permission_ids: HashSet::new(),
            denied_permissions: Vec::new(),
            cancel: None,
            steer: None,
        })
    }

    fn activate_session(&mut self, session: &str) {
        self.permission_session = Some(session.to_string());
    }

    fn publish_cancel(&mut self, publish: impl FnOnce(AcpCancel)) {
        let (inbox, cancel) = CancelInbox::pair();
        self.cancel = Some(inbox);
        publish(cancel);
    }

    fn close_cancel(&mut self) {
        self.cancel.take();
    }

    fn publish_steer(&mut self, publish: impl FnOnce(AcpSteer)) {
        let (inbox, steer) = SteerInbox::pair();
        self.steer = Some(inbox);
        publish(steer);
    }

    fn close_steer(&mut self) {
        self.steer.take();
    }

    /// One frame, newline-terminated. The transport is newline-delimited, so a frame that contained
    /// one would be two frames; `serde_json`'s compact form never does.
    fn write(&mut self, frame: Value, deadline: Instant) -> std::io::Result<()> {
        self.stdin.write(frame, deadline)
    }

    /// [`Self::write`], with the failure named after the step that could not be sent.
    fn send(
        &mut self,
        frame: Value,
        step: &'static str,
        deadline: Instant,
    ) -> Result<(), AcpChildError> {
        match self.write(frame, deadline) {
            Ok(()) => Ok(()),
            Err(source) => {
                let _ = self.finish(true);
                Err(AcpChildError::Unwritable { step, source })
            }
        }
    }

    fn send_request(
        &mut self,
        frame: Value,
        step: &'static str,
        deadline: Instant,
    ) -> Result<usize, AcpChildError> {
        let id = frame
            .get("id")
            .and_then(Value::as_u64)
            .expect("a registered ACP request carries a numeric id");
        let frame_fence = self.frames.lock().expect("frame sink").len();
        if !self.responses.register(id, frame_fence) {
            let _ = self.finish(true);
            return Err(AcpChildError::Declaration {
                what: format!("request id `{id}` was already registered"),
            });
        }
        match self.send(frame, step, deadline) {
            Ok(()) => Ok(frame_fence),
            Err(error) => {
                self.responses.abandon(id);
                Err(error)
            }
        }
    }

    /// Wait for the response carrying `id`, **answering every client-bound request that arrives in
    /// the meantime**. The event distinguishes response, cancellation, deadline, and child exit.
    ///
    /// The answering is not a courtesy. ACP is bidirectional: the agent sends marion requests
    /// mid-turn, and a request marion never answers stops the turn dead — the agent is waiting on
    /// marion, marion is waiting on the agent, and the only thing that ends it is the wall clock.
    /// S21's probe grew `answer_agent_requests` for this; `doctor` has no equivalent only because
    /// its micro-prompt is chosen so nothing is ever asked.
    fn settle(&mut self, id: u64, deadline: Instant) -> Result<SettleEvent, AcpChildError> {
        self.settle_with_response_cancel(id, deadline, ResponseCancel::Close)
    }

    fn settle_with_response_cancel(
        &mut self,
        id: u64,
        deadline: Instant,
        response_cancel: ResponseCancel,
    ) -> Result<SettleEvent, AcpChildError> {
        self.settle_live(id, deadline, response_cancel, None)
    }

    fn settle_live(
        &mut self,
        id: u64,
        deadline: Instant,
        response_cancel: ResponseCancel,
        mut steer: Option<&mut SteerTurn<'_>>,
    ) -> Result<SettleEvent, AcpChildError> {
        let mut gone: Option<Instant> = None;
        loop {
            self.capture();
            if let Some(frame) = self.response(id) {
                if matches!(response_cancel, ResponseCancel::Close) {
                    self.close_cancel();
                }
                return Ok(SettleEvent::Response(frame));
            }
            // Classify terminal state before replying. An agent can write a client-bound request
            // and exit in the same breath; writing to its closed pipe is not a live-turn delivery
            // failure, and must not replace the exact exit status already available from wait.
            if gone.is_none() && matches!(self.child.try_wait(), Ok(Some(_))) {
                self.close_cancel();
                gone = Some(Instant::now());
            }
            if gone.is_none() && Instant::now() >= deadline {
                self.close_cancel();
                return Ok(SettleEvent::Deadline);
            }
            if gone.is_none() && self.poll_controls(deadline, steer.as_deref_mut())? {
                return Ok(SettleEvent::Cancelled);
            }
            let mut reply_deadline = self
                .cancel
                .as_ref()
                .map_or(deadline, |inbox| inbox.reply_deadline(deadline));
            if let Some(inbox) = self.steer.as_ref() {
                reply_deadline = inbox.reply_deadline(reply_deadline);
            }
            if gone.is_none()
                && let Some(source) = self.answer_pending(reply_deadline)
            {
                // The pipe write had a bounded wait, during which the reader can capture the
                // response that makes this best-effort reply irrelevant. Observe it once more
                // before turning the indeterminate write into a turn error.
                self.capture();
                if let Some(frame) = self.response(id) {
                    if matches!(response_cancel, ResponseCancel::Close) {
                        self.close_cancel();
                    }
                    return Ok(SettleEvent::Response(frame));
                }
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    self.close_cancel();
                    gone = Some(Instant::now());
                } else if Instant::now() >= deadline {
                    self.close_cancel();
                    return Ok(SettleEvent::Deadline);
                } else {
                    // Cancellation may have arrived while the client reply owned the writer. Poll
                    // it before surfacing the original failure so its requester observes whether
                    // execution began. A poisoned writer rejects the cancel before another frame
                    // is admitted, and `send` performs the same bounded teardown as every write
                    // failure.
                    // A failed cancel send has already run `send`'s teardown. If there was no
                    // command (or it had already been abandoned), this path still owns teardown.
                    let _ = self.poll_controls(deadline, steer.as_deref_mut());
                    let _ = self.finish(true);
                    return Err(AcpChildError::Unwritable {
                        step: "client response",
                        source,
                    });
                }
            }
            // A dead agent will not answer, and waiting out a 60 s budget to discover that turns
            // "the agent crashed" into "the agent hung" — two findings §8 insists on telling apart.
            // The grace is because the process dying and its last frame arriving are not ordered:
            // the frame crosses a pipe and a mutex after the exit status is readable.
            if let Some(gone) = gone {
                if gone.elapsed() >= DEATH_GRACE || Instant::now() >= deadline {
                    self.close_cancel();
                    return Ok(SettleEvent::AgentExited);
                }
            } else {
                if Instant::now() >= deadline {
                    self.close_cancel();
                    return Ok(SettleEvent::Deadline);
                }
                if self.poll_controls(deadline, steer.as_deref_mut())? {
                    return Ok(SettleEvent::Cancelled);
                }
            }
            std::thread::sleep(POLL);
        }
    }

    /// Execute at most one live cancellation command. The inbox grants a linear permit only when
    /// the requester still owns the pending transition.
    fn poll_cancel(&mut self, deadline: Instant) -> Result<bool, AcpChildError> {
        let permit = match self.cancel.as_mut().and_then(CancelInbox::poll) {
            Some(permit) => permit,
            None => return Ok(false),
        };

        // Control is published only after this exact opened session is activated and its prompt
        // has been flushed. The live process test pins both prompt and cancel to the same id.
        let session = self
            .permission_session
            .clone()
            .expect("cancel control requires an active prompt session");
        self.send(
            acp::cancel_notification(&session),
            "session/cancel",
            permit.wire_deadline(deadline),
        )?;
        permit.sent();
        Ok(true)
    }

    fn poll_controls(
        &mut self,
        deadline: Instant,
        steer: Option<&mut SteerTurn<'_>>,
    ) -> Result<bool, AcpChildError> {
        match self.poll_cancel(deadline) {
            Ok(false) => {}
            Ok(true) => {
                self.close_steer();
                return Ok(true);
            }
            Err(error) => {
                self.close_steer();
                return Err(error);
            }
        }
        if let Some(turn) = steer
            && let Some(prompt_id) = self.poll_steer(turn.session, turn.prompt_ids, deadline)?
        {
            turn.admitted = Some(prompt_id);
        }
        Ok(false)
    }

    fn poll_steer(
        &mut self,
        session: &str,
        prompt_ids: &mut PromptIds,
        deadline: Instant,
    ) -> Result<Option<u64>, AcpChildError> {
        let permit = match self.steer.as_mut().and_then(SteerInbox::poll) {
            Some(permit) => permit,
            None => return Ok(None),
        };
        // The cancel requester publishes PENDING before its command reaches the inbox. Recheck
        // after claiming steer so cancellation cannot begin between a preflight check and this
        // lower-priority permit; only an actual cancel wire write acknowledges cancellation.
        if self
            .cancel
            .as_ref()
            .is_some_and(CancelInbox::has_pending_request)
        {
            permit.close_stale();
            return Ok(None);
        }
        let prompt_id = prompt_ids
            .reserve()
            .ok_or_else(|| AcpChildError::Declaration {
                what: "its numeric id leaves no unused numeric id for the in-flight follow-up \
                       `session/prompt`"
                    .into(),
            })?;
        self.send_request(
            acp::prompt_request(prompt_id, session, permit.prompt()),
            "in-flight follow-up session/prompt",
            permit.wire_deadline(deadline),
        )?;
        permit.sent();
        Ok(Some(prompt_id))
    }

    fn response(&mut self, id: u64) -> Option<String> {
        self.responses.take(id)
    }

    fn transcript_snapshot(&self) -> String {
        let frames = self.frames.lock().expect("frame sink");
        let mut transcript = frames.join("\n");
        if !transcript.is_empty() {
            transcript.push('\n');
        }
        transcript
    }

    fn is_live_before(&mut self, deadline: Instant) -> bool {
        Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None))
    }

    fn settle_prompt_turn(
        &mut self,
        session: &str,
        primary_prompt_id: u64,
        prompt_ids: &mut PromptIds,
        deadline: Instant,
        recovery: Option<AcpRecovery<'_>>,
    ) -> Result<AcpTurnOutcome, AcpChildError> {
        let accepts_steer = self.steer.is_some();
        let response_cancel = if recovery.is_some() || accepts_steer {
            ResponseCancel::Keep
        } else {
            ResponseCancel::Close
        };
        let (mut settled, steer_prompt_id) = if accepts_steer {
            let mut steer = SteerTurn {
                session,
                prompt_ids,
                admitted: None,
            };
            let settled = self.settle_live(
                primary_prompt_id,
                deadline,
                response_cancel,
                Some(&mut steer),
            )?;
            (settled, steer.admitted)
        } else {
            (
                self.settle_with_response_cancel(primary_prompt_id, deadline, response_cancel)?,
                None,
            )
        };
        self.close_steer();

        let primary = match &settled {
            SettleEvent::Response(primary) => Some(primary.clone()),
            _ => None,
        };
        let mut steer_response = None;
        if primary.is_some()
            && let Some(steer_prompt_id) = steer_prompt_id
        {
            let response_cancel = if recovery.is_some() {
                ResponseCancel::Keep
            } else {
                ResponseCancel::Close
            };
            settled =
                self.settle_with_response_cancel(steer_prompt_id, deadline, response_cancel)?;
            if let SettleEvent::Response(response) = &settled {
                steer_response = Some(response.clone());
            }
        } else if primary.is_some() && recovery.is_none() {
            self.close_cancel();
        }

        let mut recovery_prompt_id = None;
        let mut report_declined = false;
        if matches!(settled, SettleEvent::Response(_))
            && let Some(primary) = primary.as_deref()
            && let Some(recovery) = recovery
        {
            (settled, recovery_prompt_id, report_declined) = self.settle_recovery_after_turn(
                primary,
                steer_response.as_deref(),
                prompt_ids,
                session,
                deadline,
                recovery,
            )?;
        }
        match settled {
            SettleEvent::Response(_) if report_declined => Ok(AcpTurnOutcome::ReportDeclined),
            SettleEvent::Response(_) => Ok(AcpTurnOutcome::Answered),
            SettleEvent::Cancelled => {
                // The request won before the wire write. Its outcome remains marion-enforced even
                // if the agent subsequently reports its own `cancelled` response during this grace.
                self.settle_registered(
                    primary_prompt_id,
                    steer_prompt_id,
                    recovery_prompt_id,
                    Instant::now() + CANCEL_GRACE,
                )?;
                Ok(AcpTurnOutcome::Cancelled)
            }
            SettleEvent::Deadline => {
                // §8's interrupt step in ACP's own vocabulary, and it runs *before* the signal
                // because it is the cleaner one. Best-effort on deadline: a closed stdin is handled
                // by finish.
                let cancel_deadline = Instant::now() + CANCEL_GRACE;
                if self
                    .write(acp::cancel_notification(session), cancel_deadline)
                    .is_ok()
                {
                    self.settle_registered(
                        primary_prompt_id,
                        steer_prompt_id,
                        recovery_prompt_id,
                        cancel_deadline,
                    )?;
                }
                Ok(AcpTurnOutcome::TimedOut)
            }
            SettleEvent::AgentExited => Ok(AcpTurnOutcome::AgentExited),
        }
    }

    fn settle_registered(
        &mut self,
        primary_prompt_id: u64,
        steer_prompt_id: Option<u64>,
        recovery_prompt_id: Option<u64>,
        deadline: Instant,
    ) -> Result<(), AcpChildError> {
        for prompt_id in std::iter::once(primary_prompt_id)
            .chain(steer_prompt_id)
            .chain(recovery_prompt_id)
        {
            if !self.responses.is_retired(prompt_id) {
                let _ = self.settle(prompt_id, deadline)?;
            }
        }
        Ok(())
    }

    fn settle_recovery_after_turn(
        &mut self,
        primary: &str,
        steer: Option<&str>,
        prompt_ids: &mut PromptIds,
        session: &str,
        deadline: Instant,
        recovery: AcpRecovery<'_>,
    ) -> Result<(SettleEvent, Option<u64>, bool), AcpChildError> {
        let transcript = self.transcript_snapshot();
        if !response_ended_turn(primary)
            || steer.is_some_and(|response| !response_ended_turn(response))
            || !self.is_live_before(deadline)
            || !(recovery.eligible)(&transcript)
        {
            self.close_cancel();
            return Ok((SettleEvent::Response(primary.to_string()), None, false));
        }
        if let Some(terminal) = self.terminal_before_recovery_prompt(deadline) {
            return Ok((terminal, None, false));
        }
        let recovery_prompt_id =
            prompt_ids
                .reserve()
                .ok_or_else(|| AcpChildError::Declaration {
                    what: "its numeric id leaves no unused numeric id for the recovery \
                           `session/prompt`"
                        .into(),
                })?;
        let frame_fence = self.send_request(
            acp::prompt_request(recovery_prompt_id, session, recovery.prompt),
            "recovery session/prompt",
            deadline,
        )?;
        let settled = self.settle(recovery_prompt_id, deadline)?;
        let report_declined = match &settled {
            SettleEvent::Response(response) => {
                self.recovery_message_declined(frame_fence, session, response)
            }
            _ => false,
        };
        Ok((settled, Some(recovery_prompt_id), report_declined))
    }

    fn recovery_message_declined(&self, frame_fence: usize, session: &str, response: &str) -> bool {
        if !response_ended_turn(response) {
            return false;
        }
        let frames = self.frames.lock().expect("frame sink");
        let Some(window) = frames.get(frame_fence..) else {
            return false;
        };
        let Some(response_index) = window.iter().position(|frame| frame == response) else {
            return false;
        };
        let mut message = String::with_capacity(REPORT_DECLINED_SENTINEL.len());
        for line in &window[..response_index] {
            let Ok(frame) = serde_json::from_str::<Value>(line) else {
                return false;
            };
            if frame.get("method").and_then(Value::as_str) != Some("session/update")
                || frame
                    .pointer("/params/update/sessionUpdate")
                    .and_then(Value::as_str)
                    != Some("agent_message_chunk")
            {
                continue;
            }
            let Some(frame_session) = frame.pointer("/params/sessionId").and_then(Value::as_str)
            else {
                return false;
            };
            if frame_session != session {
                continue;
            }
            if frame
                .pointer("/params/update/content/type")
                .and_then(Value::as_str)
                != Some("text")
            {
                return false;
            }
            let Some(text) = frame
                .pointer("/params/update/content/text")
                .and_then(Value::as_str)
            else {
                return false;
            };
            let Some(next_len) = message.len().checked_add(text.len()) else {
                return false;
            };
            if next_len > REPORT_DECLINED_SENTINEL.len() {
                return false;
            }
            message.push_str(text);
        }
        message == REPORT_DECLINED_SENTINEL
    }

    fn terminal_before_recovery_prompt(&mut self, deadline: Instant) -> Option<SettleEvent> {
        let terminal = if matches!(self.child.try_wait(), Ok(Some(_))) {
            Some(SettleEvent::AgentExited)
        } else if Instant::now() >= deadline {
            Some(SettleEvent::Deadline)
        } else {
            None
        };
        if terminal.is_some() {
            self.close_cancel();
        }
        terminal
    }

    /// Read every frame the agent has written since the last call: index responses, retain
    /// client-bound requests, and ignore notifications. No wire I/O happens here, so an awaited
    /// response already in the sink is always observable before a later request can block.
    fn capture(&mut self) {
        let (from, new): (usize, Vec<String>) = {
            let seen = self.frames.lock().expect("frame sink");
            if seen.len() <= self.cursor {
                return;
            }
            let from = self.cursor;
            self.cursor = seen.len();
            (from, seen[from..].to_vec())
        };
        for (offset, line) in new.into_iter().enumerate() {
            // A line that is not JSON is kept in the transcript verbatim and classified as nothing.
            // Agents write banners and warnings to stdout, and `acp::json_frames` already skips
            // them; inventing a reply to one would be worse than ignoring it.
            let Ok(frame) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let has_id = frame.get("id").is_some();
            if has_id && frame.get("method").is_some() {
                self.pending_requests.push(frame);
            } else if has_id
                && (frame.get("result").is_some() || frame.get("error").is_some())
                && let Some(k) = frame.get("id").and_then(Value::as_u64)
            {
                self.responses.capture(from + offset, k, line);
            }
        }
    }

    /// Answer each retained request once. The first indeterminate write poisons stdin, so the rest
    /// are dropped rather than retried on a stream that may already contain a partial JSON frame.
    fn answer_pending(&mut self, deadline: Instant) -> Option<std::io::Error> {
        let requests = std::mem::take(&mut self.pending_requests);
        for request in requests {
            if let Err(source) = self.answer(&request, deadline) {
                return Some(source);
            }
        }
        None
    }

    /// Answer one client-bound request. Permissions are authorized only when the JSON-RPC request
    /// is well formed and both resource identities match: the active session and an exact
    /// model-facing tool title in this launch's allowlist. Even then marion selects only one
    /// unambiguous `allow_once`; it never writes persistent policy on an operator's behalf.
    /// Anything else is answered, not dropped, so the turn cannot deadlock.
    ///
    /// S22's Codex shim omitted the title from its permission request. ACP only says a preceding
    /// `tool_call` update SHOULD exist, so this driver deliberately does not borrow authority from
    /// one: a title-less request stays denied until a real shipped slice justifies safe correlation.
    fn answer(&mut self, request: &Value, deadline: Instant) -> std::io::Result<()> {
        let id = request
            .get("id")
            .filter(|id| valid_request_id(id))
            .cloned()
            .unwrap_or(Value::Null);
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = request.get("params").unwrap_or(&Value::Null).clone();
        let reply = match method {
            "session/request_permission" => {
                let answer = permission_answer(
                    &params,
                    valid_permission_envelope(request),
                    self.permission_session.as_deref(),
                    &self.allowed_tools,
                    &mut self.granted_permission_ids,
                );
                if let Some(tool) = answer.denied_tool {
                    self.denied_permissions.push(tool);
                }
                ok(&id, answer.outcome)
            }
            other => err(
                &id,
                -32601,
                format!(
                    "marion's ACP client implements `session/request_permission` and not `{other}`"
                ),
            ),
        };
        self.write(reply, deadline)
    }

    /// Shut the agent down and collect everything.
    ///
    /// `marion_cut_it_short` is the caller's own statement that the turn did not finish, and it is
    /// what §6.7 calls an attributed kill — not something read off a signal number.
    fn finish(&mut self, marion_cut_it_short: bool) -> (Finish, usize) {
        self.close_cancel();
        self.close_steer();
        // EOF on the agent's stdin first: it is the polite end of a stdio session, and an agent
        // that honours it exits before the signal.
        self.stdin.close();
        let poisoned = self.stdin.is_poisoned();
        let (status, ended_on) = if poisoned {
            match self.child.try_wait() {
                Ok(Some(status)) => (Some(status), SIGINT),
                Ok(None) | Err(_) => {
                    kill_process_tree(self.pid);
                    let _ = self.child.kill();
                    (self.child.wait().ok(), SIGKILL)
                }
            }
        } else {
            let interruptible = matches!(self.child.try_wait(), Ok(None));
            if interruptible {
                unsafe { kill(self.pid, SIGINT) };
            }
            let status = wait_bounded(&mut self.child, INTERRUPT_GRACE);
            let ended_on = if status.is_some() { SIGINT } else { SIGKILL };
            (status, ended_on)
        };
        if !poisoned && status.is_none() {
            kill_process_tree(self.pid);
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // Unconditional, and it is what makes the drains below terminate. The agent is reaped by
        // here; what is not is whatever it started — marion's own MCP bridge, holding the write end
        // of both pipes. The group survives its leader, so `kill(-pgid)` still addresses them.
        kill_process_tree(self.pid);
        self.stdin.finish_after_reap();

        let drain_deadline = Instant::now() + DRAIN_GRACE;
        while !self.stdout_eof.load(Ordering::Relaxed) && Instant::now() < drain_deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let stdout_complete = self.stdout_eof.load(Ordering::Relaxed);
        let collected = self.frames.lock().expect("frame sink").clone();
        let (stderr, stderr_complete) = match self.stderr.take() {
            Some(d) => d.finish(drain_deadline),
            None => (Vec::new(), true),
        };

        // **Marion's kill, reported as marion's kill.** On the short path the agent's own status is
        // not the turn's: an agent that raced the cancel and exited 0 would otherwise hand a
        // downstream reader an exit 0 for a turn marion cut off. `timed_out` is the field that says
        // what happened, and the code is dropped rather than reported as a success nobody earned.
        let exit = if marion_cut_it_short {
            ChildExit {
                code: None,
                signal: Some(ended_on),
                timed_out: true,
            }
        } else {
            ChildExit {
                code: status.as_ref().and_then(std::process::ExitStatus::code),
                signal: status
                    .as_ref()
                    .and_then(ExitStatusExt::signal)
                    .or((status.is_none()).then_some(SIGKILL)),
                timed_out: false,
            }
        };
        (
            Finish {
                stdout: collected.join("\n"),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
                exit,
                capture_truncated: !(stdout_complete && stderr_complete),
            },
            collected.len(),
        )
    }

    /// Shut down and build a refusal out of what the agent left behind. The agent's stderr is the
    /// only thing an operator can act on when the frames say nothing, so no error path may skip it.
    fn refuse(&mut self, make: impl FnOnce(Finish, usize) -> AcpChildError) -> AcpChildError {
        let (end, frames) = self.finish(true);
        make(end, frames)
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.close_cancel();
        self.close_steer();
        self.stdin.close();
        if matches!(self.child.try_wait(), Ok(None)) {
            unsafe { kill(self.pid, SIGKILL) };
            let _ = self.child.wait();
        }
        // The group, for the reason `finish` sweeps it: the agent's children hold its pipes, and a
        // driver dropped on an error path has the same obligation as one that returned a
        // transcript.
        kill_process_tree(self.pid);
        self.stdin.finish_after_reap();
    }
}

/// The first well-formed option of exactly `kind`. `allow_always` is intentionally not related to
/// `allow_once`: prefix matching would turn a one-turn decision into persistent project policy.
fn option(params: &Value, kind: &str) -> Option<String> {
    let options = params.get("options")?.as_array()?;
    let mut candidates = options
        .iter()
        .filter(|option| option.get("kind").and_then(Value::as_str) == Some(kind))
        .filter_map(|option| option.get("optionId").and_then(nonblank_str));
    let picked = candidates.next()?;
    if candidates.next().is_some()
        || options
            .iter()
            .filter_map(|option| option.get("optionId").and_then(nonblank_str))
            .filter(|id| *id == picked)
            .count()
            != 1
    {
        return None;
    }
    Some(picked.to_string())
}

fn allow_option(params: &Value) -> Option<String> {
    option(params, "allow_once")
}

#[derive(Debug, PartialEq, Eq)]
struct PermissionAnswer {
    outcome: Value,
    denied_tool: Option<String>,
}

fn nonblank_str(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.trim().is_empty())
}

fn valid_request_id(id: &Value) -> bool {
    match id {
        Value::String(id) => !id.trim().is_empty(),
        Value::Number(id) => id.is_i64() || id.is_u64(),
        _ => false,
    }
}

fn valid_permission_envelope(request: &Value) -> bool {
    request.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        && request.get("id").is_some_and(valid_request_id)
        && request.get("method").and_then(Value::as_str) == Some("session/request_permission")
}

fn duplicate_option_id(params: &Value) -> bool {
    let Some(options) = params.get("options").and_then(Value::as_array) else {
        return false;
    };
    let mut seen = HashSet::new();
    options
        .iter()
        .filter_map(|option| option.get("optionId").and_then(nonblank_str))
        .any(|id| !seen.insert(id))
}

fn permission_answer(
    params: &Value,
    valid_envelope: bool,
    active_session: Option<&str>,
    allowed_tools: &[String],
    granted_permission_ids: &mut HashSet<String>,
) -> PermissionAnswer {
    let requested_session = params.get("sessionId").and_then(nonblank_str);
    let tool_call = params.get("toolCall").and_then(Value::as_object);
    let tool_call_id = tool_call
        .and_then(|call| call.get("toolCallId"))
        .and_then(nonblank_str);
    let tool = tool_call
        .and_then(|call| call.get("title"))
        .and_then(nonblank_str);
    let authorized = valid_envelope
        && active_session.is_some_and(|session| !session.trim().is_empty())
        && requested_session == active_session
        && tool_call_id.is_some_and(|id| !granted_permission_ids.contains(id))
        && tool.is_some_and(|title| allowed_tools.iter().any(|allowed| allowed == title));

    if authorized
        && !duplicate_option_id(params)
        && let Some(option_id) = allow_option(params)
        && let Some(tool_call_id) = tool_call_id
    {
        granted_permission_ids.insert(tool_call_id.to_string());
        return PermissionAnswer {
            outcome: json!({"outcome": {"outcome": "selected", "optionId": option_id}}),
            denied_tool: None,
        };
    }

    let outcome = match option(params, "reject_once") {
        Some(option_id) => {
            json!({"outcome": {"outcome": "selected", "optionId": option_id}})
        }
        None => json!({"outcome": {"outcome": "cancelled"}}),
    };
    PermissionAnswer {
        outcome,
        denied_tool: tool.map(str::to_string),
    }
}

fn ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn err(id: &Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// `Child::wait` with a ceiling. `None` is "still running at the deadline", which is a finding and
/// not an error.
fn wait_bounded(child: &mut Child, budget: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + budget;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s),
            Ok(None) => {}
            Err(_) => return None,
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_testsupport::scratch;
    use std::cell::{Cell, RefCell};
    use std::path::Path;
    use std::sync::atomic::AtomicU8;
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

    mod cancel;
    mod recovery;
    mod response;
    mod steer;
    mod writer_tests;

    static REAL_PIPE_STRESS: Mutex<()> = Mutex::new(());

    fn real_pipe_stress_guard() -> std::sync::MutexGuard<'static, ()> {
        REAL_PIPE_STRESS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A fake ACP agent, in `/bin/sh` — `duplex`'s technique, for its reason: the thing under test
    /// is a driver of a *process over pipes*, and a fake that is a Rust function tests the loop
    /// with the pipes taken out of it.
    ///
    /// Every script here carries its own self-destruct, so a regression that would hang **fails**
    /// instead of wedging the suite.
    fn agent(cwd: &Path, script: &str) -> Invocation {
        Invocation {
            program: "sh".into(),
            args: vec!["-c".into(), format!("( sleep 20; kill -9 $$ ) &\n{script}")],
            clear_env: false,
            env: vec![],
            pin: None,
            cwd: cwd.to_path_buf(),
            model: None,
        }
    }

    /// The `initialize` result, in the shape `AgentHandshake::parse` accepts — wire v1 and a named
    /// agent, since anything else is refused before a session is opened.
    const HELLO: &str = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"fake-acp","version":"0.1"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}"#;
    const MALFORMED_HELLO: &str = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}"#;
    const OPENED: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_fake"}}"#;
    const CALLBACK_REFUSAL: &str = "refused by the durable-record seam";

    fn session_agent(cwd: &Path, opened: &str) -> Invocation {
        agent(
            cwd,
            &format!(
                "read init\nprintf '%s\\n' '{HELLO}'\nread new\nprintf '%s\\n' '{opened}'\nsleep 15"
            ),
        )
    }

    fn accept_capability_retractions(
        _: marion_core::CapabilityRetractions,
    ) -> Result<(), crate::journal::JournalError> {
        Ok(())
    }

    fn unexpected_capability_retractions(
        _: marion_core::CapabilityRetractions,
    ) -> Result<(), crate::journal::JournalError> {
        panic!("a refused handshake must not publish capability retractions")
    }

    fn spec<'a>(
        inv: &'a Invocation,
        bound: Duration,
        on_started: &'a dyn Fn(i32),
    ) -> AcpChildSpec<'a> {
        AcpChildSpec {
            inv,
            session_declaration: None,
            prompt: "call marion's report tool",
            allowed_tools: &[],
            bound,
            on_started,
            on_capabilities_refined: &accept_capability_retractions,
        }
    }

    #[test]
    fn only_the_exact_typed_opencode_witness_lifts_the_steer_retraction() {
        fn handshake(name: &str, version: Option<&str>) -> AgentHandshake {
            AgentHandshake::parse(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 0,
                    "result": {
                        "protocolVersion": 1,
                        "agentInfo": {"name": name, "version": version},
                        "agentCapabilities": {
                            "loadSession": true,
                            "sessionCapabilities": {"fork": {}}
                        }
                    }
                })
                .to_string(),
            )
            .expect("the decision-table handshake is valid")
        }

        let profiles = [(&acp::CLAUDE_ACP, false), (&acp::OPENCODE, true)];
        let program_versions = [("1.17.4", false), ("1.17.3", true)];
        let initialize_names = [("OpenCode-dev", false), ("OpenCode", true)];
        let initialize_versions = [(Some("1.17.4"), false), (Some("1.17.3"), true)];

        for (agent, profile_matches) in profiles {
            for (program_version, program_matches) in program_versions {
                for (initialize_name, name_matches) in initialize_names {
                    for (initialize_version, version_matches) in initialize_versions {
                        let witness = AcpSteerWitness::new(agent, program_version);
                        let retractions = capability_retractions(
                            &handshake(initialize_name, initialize_version),
                            Some(&witness),
                        );
                        assert_eq!(
                            retractions.steer,
                            !(profile_matches
                                && program_matches
                                && name_matches
                                && version_matches),
                            "profile={}, program={program_version}, initialize={initialize_name} \
                             {initialize_version:?}",
                            agent.id
                        );
                        assert_eq!(
                            (retractions.fork, retractions.resume, retractions.view),
                            (false, true, false),
                            "steer admission must not alter the handshake's other retractions"
                        );
                    }
                }
            }
        }

        let exact = handshake("OpenCode", Some("1.17.3"));
        assert!(
            capability_retractions(&exact, None).steer,
            "the public and direct driver path has no typed witness and stays conservative"
        );
        let witness = AcpSteerWitness::new(&acp::OPENCODE, "1.17.3");
        assert!(
            capability_retractions(&handshake("OpenCode", None), Some(&witness)).steer,
            "a missing initialize version is not exact evidence"
        );
    }

    #[test]
    fn refinement_coordinator_records_before_sending_session_new() {
        let events = RefCell::new(Vec::new());
        let record = |_| {
            events.borrow_mut().push("callback");
            Ok(())
        };

        record_refinement_then_send_session(
            marion_core::CapabilityRetractions {
                fork: false,
                resume: true,
                view: false,
                steer: true,
            },
            &record,
            || {
                events.borrow_mut().push("session/new");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(events.into_inner(), ["callback", "session/new"]);
    }

    #[test]
    fn refinement_coordinator_returns_the_callback_error_without_sending() {
        let sent = Cell::new(false);
        let record = |_| {
            Err(crate::journal::JournalError::Io(std::io::Error::other(
                CALLBACK_REFUSAL,
            )))
        };

        let error = record_refinement_then_send_session(
            marion_core::CapabilityRetractions {
                fork: false,
                resume: true,
                view: false,
                steer: true,
            },
            &record,
            || {
                sent.set(true);
                Ok(())
            },
        )
        .expect_err("the callback error must stop session/new");
        assert_eq!(
            error.to_string(),
            format!(
                "could not durably record the validated ACP capability refinement: journal io: \
                 {CALLBACK_REFUSAL}"
            )
        );
        match error {
            AcpChildError::CapabilityRecord(crate::journal::JournalError::Io(source)) => {
                assert_eq!(source.to_string(), CALLBACK_REFUSAL);
            }
            other => panic!("expected CapabilityRecord(Io), got {other:?}"),
        }
        assert!(
            !sent.get(),
            "session/new was sent after the callback failed"
        );
    }

    #[test]
    fn session_binding_precedes_activation_and_prompt_and_failure_suppresses_both() {
        let order = RefCell::new(Vec::new());
        bind_session_then(
            "ses_validated",
            |_| {
                order.borrow_mut().push("bind");
                Ok::<(), std::io::Error>(())
            },
            || order.borrow_mut().extend(["activate", "prompt"]),
        )
        .unwrap();
        assert_eq!(*order.borrow(), ["bind", "activate", "prompt"]);
        order.borrow_mut().clear();
        let error = bind_session_then(
            "ses_refused",
            |_| Err(std::io::Error::other(CALLBACK_REFUSAL)),
            || order.borrow_mut().extend(["activate", "prompt"]),
        )
        .expect_err("a failed durable binding must suppress activation and the prompt");
        assert_eq!(error.to_string(), CALLBACK_REFUSAL);
        assert!(order.borrow().is_empty());
    }

    /// **A whole turn, end to end**, including the two things a probe never does: a client-bound
    /// request answered mid-turn, and a transcript that the shipped ACP reader parses into the call
    /// the model made.
    #[test]
    fn a_driven_turn_answers_the_agents_own_request_and_yields_a_transcript_marion_can_read() {
        let dir = scratch("acp-turn");
        let perm = dir.join("permission-answer.json");
        let replay = dir.join("permission-replay.json");
        let prompt_seen = dir.join("prompt.json");
        // Handshake, session, then: ask marion for permission and **block on the answer**, which is
        // the hang this driver exists to prevent. Only after it arrives does the turn produce the
        // two frames that make up a marion tool call, and its `stopReason`.
        let script = format!(
            r#"read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
printf '%s\n' "$prompt" > '{prompt}'
printf '%s\n' '{{"jsonrpc":"2.0","id":91,"method":"session/request_permission","params":{{"sessionId":"ses_fake","toolCall":{{"toolCallId":"c1","title":"marion_report"}},"options":[{{"optionId":"no","kind":"reject_once"}},{{"optionId":"yes-once","kind":"allow_once"}},{{"optionId":"yes-always","kind":"allow_always"}}]}}}}'
read answer
printf '%s\n' "$answer" > '{perm}'
printf '%s\n' '{{"jsonrpc":"2.0","id":92,"method":"session/request_permission","params":{{"sessionId":"ses_fake","toolCall":{{"toolCallId":"c1","title":"marion_report"}},"options":[{{"optionId":"no","kind":"reject_once"}},{{"optionId":"yes-once","kind":"allow_once"}},{{"optionId":"yes-always","kind":"allow_always"}}]}}}}'
read replay
printf '%s\n' "$replay" > '{replay}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"ses_fake","update":{{"sessionUpdate":"tool_call","toolCallId":"c1","title":"marion_report","status":"pending","rawInput":{{}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"ses_fake","update":{{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed","rawInput":{{"narrative":"hello from acp"}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
# A long-lived stdio server: it does not exit when the turn ends, and marion must kill it.
sleep 15"#,
            prompt = prompt_seen.display(),
            perm = perm.display(),
            replay = replay.display(),
        );
        let inv = agent(&dir, &script);
        let allowed = vec!["marion_report".to_string()];
        let cancel = RefCell::new(None);
        let (run, outcome) = run_acp_child_controlled(
            AcpChildSpec {
                allowed_tools: &allowed,
                ..spec(&inv, Duration::from_secs(20), &|_| {})
            },
            |handle| *cancel.borrow_mut() = Some(handle),
        )
        .expect("the fake agent completes a turn");
        assert_eq!(outcome, AcpTurnOutcome::Answered);
        let cancel = cancel.into_inner().unwrap();
        assert_eq!(
            [cancel.request(), cancel.request()],
            [Err(AcpCancelError::Stale), Err(AcpCancelError::Stale)],
            "finish leaves every later request stale"
        );

        // The prompt marion sent is ACP's own shape, and reached the agent.
        let sent: Value =
            serde_json::from_str(&std::fs::read_to_string(&prompt_seen).unwrap()).unwrap();
        assert_eq!(sent["method"], "session/prompt");
        assert_eq!(sent["params"]["sessionId"], "ses_fake");
        assert_eq!(
            sent["params"]["prompt"][0]["text"],
            "call marion's report tool"
        );

        // The agent asked, and marion answered — with the option the agent labelled as an allow,
        // not with the first one in the list.
        let answered: Value = serde_json::from_str(&std::fs::read_to_string(&perm).unwrap())
            .expect("marion answered the permission request");
        assert_eq!(answered["id"], 91);
        assert_eq!(answered["result"]["outcome"]["optionId"], "yes-once");
        let replayed: Value = serde_json::from_str(&std::fs::read_to_string(&replay).unwrap())
            .expect("marion answered the replay");
        assert_eq!(replayed["id"], 92);
        assert_eq!(replayed["result"]["outcome"]["optionId"], "no");
        assert_eq!(
            run.denied_permissions,
            vec!["marion_report"],
            "the first one-shot grant consumes this toolCallId"
        );

        // **The transcript is the agent's own frames and only those.** marion's requests are not in
        // it, which is the shape `tests/fixtures/s21/opencode-acp-session.jsonl` has.
        assert!(
            !run.stdout.contains(r#""method":"session/prompt""#),
            "marion's own writes must not be in the agent's transcript: {}",
            run.stdout
        );
        assert_eq!(
            run.stdout.lines().count(),
            7,
            "the initialize and session/new results, two permission asks, two updates and the \
             prompt result — and nothing of marion's: {}",
            run.stdout
        );

        // And it is what the shipped reader reads: the verb, its outcome and its arguments.
        let spelling = acp::ToolSpelling::ServerUnderscoreTool;
        assert_eq!(
            acp::marion_calls(&run.stdout, spelling),
            vec![marion_harness::MarionCall {
                verb: "report".into(),
                outcome: marion_harness::CallOutcome::Answered,
            }]
        );
        let out = acp::parse_stream(&run.stdout, run.exit, spelling);
        assert_eq!(out.narrative.as_deref(), Some("hello from acp"));
        assert_eq!(out.failure, None);

        assert!(!run.exit.timed_out, "the turn answered inside its bound");
        // **Not truncated**, and that is a claim about the kill and not about the fake: the script
        // leaves a `sleep` holding the stdout write end after `sh` dies, so the capture only
        // completes because the whole process group is swept.
        assert!(
            !run.capture_truncated,
            "a pipe was still held open: the group sweep did not reach the agent's children"
        );
    }

    /// **The wall clock, and a timeout that is not a lie.** The agent takes the prompt and never
    /// answers it. What must survive is everything it *did* say, plus its own `cancelled` — and the
    /// exit must say marion ended this, never exit 0.
    #[test]
    fn an_expired_turn_keeps_its_frames_and_reports_marions_own_kill() {
        let dir = scratch("acp-expiry");
        let script = format!(
            r#"read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"ses_fake","update":{{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"thinking"}}}}}}}}'
# The turn never answers. marion's `session/cancel` is what this reads, and ACP's own answer to a
# cancel is the pending prompt returning `cancelled`.
read cancel
printf '%s\n' "$cancel" > '{seen}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"cancelled"}}}}'
sleep 15"#,
            seen = dir.join("cancel.json").display(),
        );
        let inv = agent(&dir, &script);
        let started = Instant::now();
        let (run, outcome) =
            run_acp_child_controlled(spec(&inv, Duration::from_secs(2), &|_| {}), |_| {})
                .expect("an expired turn is a transcript, not an error");
        assert_eq!(outcome, AcpTurnOutcome::TimedOut);

        assert!(
            started.elapsed() < Duration::from_secs(15),
            "the bound was honoured"
        );
        // The cancel marion sent is ACP's notification shape: no id, or the agent would owe it an
        // answer instead of ending the prompt.
        let cancel: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("cancel.json")).unwrap())
                .expect("marion sent session/cancel on expiry");
        assert_eq!(cancel["method"], "session/cancel");
        assert!(cancel.get("id").is_none());

        // Everything the agent said before the expiry is still here, and so is its own last word.
        assert!(run.stdout.contains("agent_thought_chunk"), "{}", run.stdout);
        assert!(
            run.stdout.contains(r#""stopReason":"cancelled""#),
            "{}",
            run.stdout
        );

        // **Never an exit 0.** `timed_out` is marion's attributed kill (§6.7) and the code is
        // dropped rather than reported as a success the turn did not reach.
        assert!(run.exit.timed_out);
        assert_eq!(run.exit.code, None);
        assert!(run.exit.signal.is_some());
    }

    /// **An agent that never answers `initialize` is refused by name**, with its own stderr
    /// attached — which is the only thing an operator can act on when there are no frames. S22's
    /// zero-frame `npx` probe is this case, and it was a cold download rather than a broken agent.
    #[test]
    fn an_agent_that_never_answers_initialize_is_refused_by_name() {
        let dir = scratch("acp-mute");
        // Reads marion's `initialize`, says nothing on stdout, complains on stderr and dies.
        let inv = agent(
            &dir,
            "read init\necho 'fake-acp: this build has no ACP support' >&2\nexit 3",
        );
        let started = Instant::now();
        let e = run_acp_child(spec(&inv, Duration::from_secs(20), &|_| {}))
            .expect_err("no handshake, no run");
        match &e {
            AcpChildError::NoHandshake { frames, stderr, .. } => {
                assert_eq!(*frames, 0);
                assert!(stderr.contains("no ACP support"), "{stderr}");
            }
            other => panic!("expected NoHandshake, got {other:?}"),
        }
        assert!(e.to_string().contains("initialize"), "{e}");
        // And a dead agent is not waited out: the handshake budget is 30 s and this must not spend
        // it, or "the agent crashed" and "the agent hung" become the same finding.
        assert!(
            started.elapsed() < HANDSHAKE_BUDGET / 2,
            "waited {:?} on an agent that had already exited",
            started.elapsed()
        );
    }

    #[test]
    fn a_malformed_handshake_is_refused_before_refinement_or_session_new() {
        let dir = scratch("acp-malformed-handshake");
        let session_seen = dir.join("session-seen");
        let script = format!(
            "read init\nprintf '%s\\n' '{MALFORMED_HELLO}'\nread new && printf seen > '{}'",
            session_seen.display()
        );
        let inv = agent(&dir, &script);

        let error = run_acp_child(AcpChildSpec {
            on_capabilities_refined: &unexpected_capability_retractions,
            ..spec(&inv, Duration::from_secs(5), &|_| {})
        })
        .expect_err("the anonymous handshake must be refused");
        assert!(matches!(
            error,
            AcpChildError::Handshake(acp::AcpError::Anonymous)
        ));
        assert!(
            !session_seen.exists(),
            "session/new crossed the handshake gate"
        );
    }

    #[test]
    fn a_pinned_identity_mismatch_is_refused_before_session_new() {
        let dir = scratch("acp-pin-identity");
        let session_seen = dir.join("session-seen");
        let script = format!(
            "read init\nprintf '%s\\n' '{HELLO}'\nread new && printf seen > '{}'",
            session_seen.display()
        );
        let mut inv = agent(&dir, &script);
        inv.pin = acp::CannedRecipe::ClaudeAgentSdk.pin();

        let error = run_acp_child(AcpChildSpec {
            on_capabilities_refined: &unexpected_capability_retractions,
            ..spec(&inv, Duration::from_secs(5), &|_| {})
        })
        .expect_err("the fake identity must not receive session/new");
        assert!(matches!(error, AcpChildError::UnexpectedIdentity { .. }));
        assert!(
            !session_seen.exists(),
            "session/new crossed the identity gate"
        );
    }

    #[test]
    fn a_capability_record_failure_reaps_the_agent() {
        let dir = scratch("acp-capability-record");
        let script = format!("read init\nprintf '%s\\n' '{HELLO}'\nsleep 15");
        let inv = agent(&dir, &script);
        let started = Mutex::new(None);
        let on_started = |pid| *started.lock().unwrap() = Some(pid);
        let refuse = |_| {
            Err(crate::journal::JournalError::Io(std::io::Error::other(
                CALLBACK_REFUSAL,
            )))
        };

        let error = run_acp_child(AcpChildSpec {
            on_capabilities_refined: &refuse,
            ..spec(&inv, Duration::from_secs(5), &on_started)
        })
        .expect_err("a failed durable record must refuse the session");
        assert!(matches!(error, AcpChildError::CapabilityRecord(_)));
        let pid = started.lock().unwrap().expect("the process was started");
        // Signal zero observes existence without changing process state. `finish(true)` owns both
        // termination and wait, so the child must already be gone when the typed error returns.
        assert_eq!(
            unsafe { kill(pid, 0) },
            -1,
            "ACP child {pid} was not reaped"
        );
    }

    #[test]
    fn a_session_binding_failure_prevents_the_first_prompt_and_reaps_the_agent() {
        let dir = scratch("acp-session-binding-record");
        let inv = session_agent(&dir, OPENED);
        let started = Cell::new(None);
        let error = run_acp_child_controlled_observed(
            spec(&inv, Duration::from_secs(5), &|pid| started.set(Some(pid))),
            |session| {
                assert_eq!(session, "ses_fake");
                Err(std::io::Error::other(CALLBACK_REFUSAL))
            },
            None,
            None,
            |_| {},
            None::<fn(AcpSteer)>,
            || {},
        )
        .expect_err("a failed durable session binding must refuse the first prompt");
        assert!(matches!(
            error,
            AcpChildError::SessionRecord(ref source) if source.to_string() == CALLBACK_REFUSAL
        ));
        assert_eq!(unsafe { kill(started.get().unwrap(), 0) }, -1);
    }

    #[test]
    fn a_malformed_session_response_never_reaches_the_binding_callback() {
        let dir = scratch("acp-malformed-session");
        let inv = session_agent(&dir, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
        let error = run_acp_child_controlled_observed(
            spec(&inv, Duration::from_secs(5), &|_| {}),
            |_| panic!("the malformed session reached the binding callback"),
            None,
            None,
            |_| {},
            None::<fn(AcpSteer)>,
            || {},
        )
        .expect_err("a session without an id must be refused before binding");
        assert!(matches!(
            error,
            AcpChildError::SessionRefused(acp::AcpError::NeitherResultNorError)
        ));
    }

    /// **§6.1 step 7's ordering: the pid is confirmed before one byte reaches the node.** The
    /// callback here does what the real one does — a durable write — and the agent records whether
    /// that write had landed by the time marion's first frame arrived.
    #[test]
    fn the_pid_is_confirmed_before_the_first_byte_is_written_to_the_agent() {
        let dir = scratch("acp-order");
        let marker = dir.join("started");
        let order = dir.join("order");
        let script = format!(
            r#"read init
if [ -f '{marker}' ]; then printf 'confirmed-first\n' > '{order}'; else printf 'wrote-first\n' > '{order}'; fi
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
sleep 15"#,
            marker = marker.display(),
            order = order.display(),
        );
        let inv = agent(&dir, &script);
        let seen = Mutex::new(Vec::new());
        let on_started = |pid: i32| {
            seen.lock().unwrap().push(pid);
            // A journal append and an fsync take real time, and the ordering must hold because the
            // call happens first — not because it happens to be fast.
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(&marker, pid.to_string()).unwrap();
        };
        let run = run_acp_child(spec(&inv, Duration::from_secs(20), &on_started)).expect("a turn");

        assert_eq!(
            std::fs::read_to_string(&order).unwrap().trim(),
            "confirmed-first",
            "the agent had already been handed marion's `initialize` when the pid was confirmed"
        );
        let pids = seen.into_inner().unwrap();
        assert_eq!(pids.len(), 1, "confirmed once, not once per frame");
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap(),
            pids[0].to_string(),
            "the pid handed to the caller is the one that was spawned"
        );
        assert!(pids[0] > 1);
        assert!(run.stdout.contains("end_turn"));
    }

    /// A declaration the driver cannot correlate or extend is refused **before anything is
    /// spawned**. The id is read out of the adapter's own frame, so a driver and an adapter that
    /// disagreed about it would hang rather than fail — this is what keeps that from being possible.
    #[test]
    fn a_declaration_marion_cannot_correlate_against_is_refused_before_a_process_exists() {
        let dir = scratch("acp-decl");
        // A program that does not exist: reaching the spawn at all is the failure being excluded.
        let inv = Invocation {
            program: "/nonexistent/acp-agent".into(),
            args: vec![],
            clear_env: false,
            env: vec![],
            pin: None,
            cwd: dir.to_path_buf(),
            model: None,
        };
        let on_started = |_| panic!("nothing may be spawned");
        let declaration = |d: Value| AcpChildSpec {
            inv: &inv,
            session_declaration: Some(d),
            prompt: "hi",
            allowed_tools: &[],
            bound: Duration::from_secs(5),
            on_started: &on_started,
            on_capabilities_refined: &accept_capability_retractions,
        };
        let refuse = |d: Value| run_acp_child(declaration(d)).expect_err("refused");
        let no_report = |_: &str| true;
        let refuse_recovery = |d: Value| {
            run_acp_child_controlled_with_recovery(
                declaration(d),
                AcpRecovery::new("report now", &no_report),
                |_| {},
            )
            .expect_err("refused")
        };
        let refuse_steer = |d: Value| {
            run_acp_child_with_policy(
                declaration(d),
                |_| Ok(()),
                |_| {},
                || {},
                FinishAttribution::DeadlineOnly,
                None,
                None,
                Some(|_| {}),
            )
            .expect_err("refused")
        };
        let refuse_steer_recovery = |d: Value| {
            run_acp_child_with_policy(
                declaration(d),
                |_| Ok(()),
                |_| {},
                || {},
                FinishAttribution::DeadlineOnly,
                Some(AcpRecovery::new("report now", &no_report)),
                None,
                Some(|_| {}),
            )
            .expect_err("refused")
        };
        let wrong_method = refuse(json!({"jsonrpc": "2.0", "id": 1, "method": "session/prompt"}));
        assert!(matches!(&wrong_method, AcpChildError::Declaration { .. }));
        assert!(
            wrong_method.to_string().contains("cannot be driven"),
            "the shared declaration diagnostic became shape-specific: {wrong_method}"
        );
        let anonymous = refuse(json!({"jsonrpc": "2.0", "method": "session/new", "params": {}}));
        assert!(
            matches!(&anonymous, AcpChildError::Declaration { what } if what.contains("`id`")),
            "{anonymous}"
        );
        let colliding = refuse(acp::session_new_request(INITIALIZE_ID, &dir, &[]));
        assert!(
            matches!(&colliding, AcpChildError::Declaration { what }
                if what.contains("`0`") && what.contains("initialize")),
            "{colliding}"
        );
        let exhausted = refuse(acp::session_new_request(u64::MAX, &dir, &[]));
        assert!(
            matches!(&exhausted, AcpChildError::Declaration { what }
                if what.contains("session/prompt")),
            "{exhausted}"
        );
        let recovery_exhausted = refuse_recovery(acp::session_new_request(u64::MAX - 1, &dir, &[]));
        assert!(
            matches!(&recovery_exhausted, AcpChildError::Declaration { what }
                if what.contains("recovery") && what.contains("session/prompt")),
            "{recovery_exhausted}"
        );
        assert!(matches!(
            refuse(acp::session_new_request(u64::MAX - 1, &dir, &[])),
            AcpChildError::Spawn { .. }
        ));
        assert!(matches!(
            refuse_recovery(acp::session_new_request(u64::MAX - 2, &dir, &[])),
            AcpChildError::Spawn { .. }
        ));
        let combined_exhausted =
            refuse_steer_recovery(acp::session_new_request(u64::MAX - 2, &dir, &[]));
        assert!(
            matches!(&combined_exhausted, AcpChildError::Declaration { what }
                if what.contains("recovery") && what.contains("session/prompt")),
            "{combined_exhausted}"
        );
        assert!(matches!(
            refuse_steer(acp::session_new_request(u64::MAX - 2, &dir, &[])),
            AcpChildError::Spawn { .. }
        ));
        assert!(matches!(
            refuse_steer_recovery(acp::session_new_request(u64::MAX - 3, &dir, &[])),
            AcpChildError::Spawn { .. }
        ));
        // The real one passes this gate and fails at the spawn, which is the next thing that can go
        // wrong and proves the gate is not refusing everything.
        let real = acp::session_new_request(marion_harness::adapter::SESSION_NEW_ID, &dir, &[]);
        assert!(matches!(refuse(real), AcpChildError::Spawn { .. }));
    }

    /// Permission grants are one-shot or absent. A persistent allow is never selected on the
    /// operator's behalf.
    #[test]
    fn permission_option_selection_never_persists_an_allow() {
        let offered = json!({"options": [
            {"optionId": "n", "kind": "reject_once"},
            {"optionId": "y", "kind": "allow_once"},
            {"optionId": "forever", "kind": "allow_always"},
        ]});
        assert_eq!(allow_option(&offered).as_deref(), Some("y"));
        assert_eq!(
            allow_option(&json!({"options": [{
                "optionId": "persistent",
                "kind": "allow_always"
            }]})),
            None
        );
        assert_eq!(allow_option(&json!({"options": []})), None);
        assert_eq!(allow_option(&Value::Null), None);
        assert_eq!(
            allow_option(&json!({"options": [
                {"optionId": "", "kind": "allow_once"},
                {"optionId": "valid", "kind": "allow_once"},
            ]}))
            .as_deref(),
            Some("valid"),
            "a malformed first match must not hide a later valid one-shot option"
        );
    }

    #[test]
    fn permission_policy_correlates_session_tool_and_one_shot_option() {
        let allowed = vec!["marion_report".to_string()];
        let options = json!([
            {"optionId": "deny", "kind": "reject_once"},
            {"optionId": "once", "kind": "allow_once"},
            {"optionId": "persistent", "kind": "allow_always"},
        ]);
        let request = |session: Option<&str>, title: Option<&str>, offered: Value| {
            let mut params = json!({"options": offered});
            if let Some(session) = session {
                params["sessionId"] = session.into();
            }
            if let Some(title) = title {
                params["toolCall"] = json!({"toolCallId": "call-1", "title": title});
            }
            params
        };
        let missing_tool_call_id = {
            let mut params = request(Some("ses-live"), Some("marion_report"), options.clone());
            params["toolCall"]
                .as_object_mut()
                .unwrap()
                .remove("toolCallId");
            params
        };
        let selected = |id: &str| json!({"outcome": {"outcome": "selected", "optionId": id}});
        let cancelled = || json!({"outcome": {"outcome": "cancelled"}});

        let cases = [
            (
                "exact session, tool, and allow_once",
                request(Some("ses-live"), Some("marion_report"), options.clone()),
                Some("ses-live"),
                selected("once"),
                None,
            ),
            (
                "only a persistent allow",
                request(
                    Some("ses-live"),
                    Some("marion_report"),
                    json!([{"optionId": "persistent", "kind": "allow_always"}]),
                ),
                Some("ses-live"),
                cancelled(),
                Some("marion_report"),
            ),
            (
                "wrong session",
                request(Some("ses-other"), Some("marion_report"), options.clone()),
                Some("ses-live"),
                selected("deny"),
                Some("marion_report"),
            ),
            (
                "unlisted tool",
                request(Some("ses-live"), Some("bash"), options.clone()),
                Some("ses-live"),
                selected("deny"),
                Some("bash"),
            ),
            (
                "missing session",
                request(None, Some("marion_report"), options.clone()),
                Some("ses-live"),
                selected("deny"),
                Some("marion_report"),
            ),
            (
                "missing tool title",
                request(Some("ses-live"), None, options),
                Some("ses-live"),
                selected("deny"),
                None,
            ),
            (
                "missing tool call id",
                missing_tool_call_id,
                Some("ses-live"),
                selected("deny"),
                Some("marion_report"),
            ),
            (
                "missing options",
                request(Some("ses-live"), Some("marion_report"), Value::Null),
                Some("ses-live"),
                cancelled(),
                Some("marion_report"),
            ),
            (
                "malformed reject before a valid reject",
                request(
                    Some("ses-other"),
                    Some("marion_report"),
                    json!([
                        {"optionId": "", "kind": "reject_once"},
                        {"optionId": "valid-deny", "kind": "reject_once"},
                        {"optionId": "once", "kind": "allow_once"},
                    ]),
                ),
                Some("ses-live"),
                selected("valid-deny"),
                Some("marion_report"),
            ),
            (
                "ambiguous duplicate option id",
                request(
                    Some("ses-live"),
                    Some("marion_report"),
                    json!([
                        {"optionId": "same", "kind": "allow_once"},
                        {"optionId": "same", "kind": "allow_always"},
                        {"optionId": "deny", "kind": "reject_once"},
                    ]),
                ),
                Some("ses-live"),
                selected("deny"),
                Some("marion_report"),
            ),
        ];

        for (name, params, active, outcome, denied) in cases {
            let answer = permission_answer(&params, true, active, &allowed, &mut HashSet::new());
            assert_eq!(answer.outcome, outcome, "{name}");
            assert_eq!(answer.denied_tool.as_deref(), denied, "{name}");
            assert_ne!(
                answer.outcome["outcome"]["optionId"], "persistent",
                "{name}: persistent policy is never selected"
            );
        }
    }

    #[test]
    fn a_rejected_permission_title_survives_the_process_driver() {
        let dir = scratch("acp-permission-denied");
        let answer = dir.join("permission-answer.json");
        let invalid_version = dir.join("invalid-version-answer.json");
        let blank_id = dir.join("blank-id-answer.json");
        let script = format!(
            r#"read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
printf '%s\n' '{{"jsonrpc":"2.0","id":92,"method":"session/request_permission","params":{{"sessionId":"ses_fake","toolCall":{{"toolCallId":"c2","title":"bash"}},"options":[{{"optionId":"deny","kind":"reject_once"}},{{"optionId":"once","kind":"allow_once"}},{{"optionId":"persistent","kind":"allow_always"}}]}}}}'
read permission
printf '%s\n' "$permission" > '{answer}'
printf '%s\n' '{{"jsonrpc":"1.0","id":93,"method":"session/request_permission","params":{{"sessionId":"ses_fake","toolCall":{{"toolCallId":"c3","title":"marion_report"}},"options":[{{"optionId":"deny","kind":"reject_once"}},{{"optionId":"once","kind":"allow_once"}}]}}}}'
read permission
printf '%s\n' "$permission" > '{invalid_version}'
printf '%s\n' '{{"jsonrpc":"2.0","id":"","method":"session/request_permission","params":{{"sessionId":"ses_fake","toolCall":{{"toolCallId":"c4","title":"marion_report"}},"options":[{{"optionId":"deny","kind":"reject_once"}},{{"optionId":"once","kind":"allow_once"}}]}}}}'
read permission
printf '%s\n' "$permission" > '{blank_id}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
sleep 15"#,
            answer = answer.display(),
            invalid_version = invalid_version.display(),
            blank_id = blank_id.display(),
        );
        let inv = agent(&dir, &script);
        let allowed = vec!["marion_report".to_string()];
        let run = run_acp_child(AcpChildSpec {
            allowed_tools: &allowed,
            ..spec(&inv, Duration::from_secs(20), &|_| {})
        })
        .expect("a denied permission still lets the turn finish");

        let answered: Value =
            serde_json::from_str(&std::fs::read_to_string(answer).unwrap()).unwrap();
        assert_eq!(answered["id"], 92, "the reply belongs to the exact request");
        assert_eq!(answered["result"]["outcome"]["optionId"], "deny");
        let invalid: Value =
            serde_json::from_str(&std::fs::read_to_string(invalid_version).unwrap()).unwrap();
        assert_eq!(invalid["id"], 93);
        assert_eq!(invalid["result"]["outcome"]["optionId"], "deny");
        let blank: Value =
            serde_json::from_str(&std::fs::read_to_string(blank_id).unwrap()).unwrap();
        assert_eq!(blank["id"], Value::Null);
        assert_eq!(blank["result"]["outcome"]["optionId"], "deny");
        assert_eq!(
            run.denied_permissions,
            vec!["bash", "marion_report", "marion_report"]
        );
    }
}

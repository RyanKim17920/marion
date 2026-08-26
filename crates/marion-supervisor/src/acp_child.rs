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
//!   rather than assumed, and a declaration that is not a `session/new` request is refused before
//!   anything is spawned.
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

use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{
    Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError, sync_channel,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use marion_harness::{AgentHandshake, ChildExit, Invocation, acp};

use crate::run::{DRAIN_GRACE, Drain, kill_process_tree};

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

const CANCEL_IDLE: u8 = 0;
const CANCEL_PENDING: u8 = 1;
const CANCEL_EXECUTING: u8 = 2;
const CANCEL_SENT: u8 = 4;
const CANCEL_CLOSED: u8 = 5;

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

/// The driver flushed marion's semantic cancellation notification to the active ACP session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcpCancelAck {
    Sent,
}

/// Why a semantic cancellation request did not receive a definite acknowledgement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AcpCancelError {
    #[error("this ACP turn already has a cancellation request")]
    Duplicate,
    #[error("the ACP turn is no longer active")]
    Stale,
    #[error("the ACP driver did not begin cancellation before the acknowledgement bound")]
    AckTimeout,
    #[error("the ACP driver began cancellation but its acknowledgement was not observed")]
    Indeterminate,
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

/// One bounded, single-use request handle for an active ACP turn.
#[derive(Debug)]
pub(crate) struct AcpCancel {
    commands: SyncSender<CancelCommand>,
    state: Arc<AtomicU8>,
}

impl AcpCancel {
    const ACK_BUDGET: Duration = Duration::from_secs(1);
    const ABANDONED: u8 = 3;

    pub(crate) fn request(&self) -> Result<AcpCancelAck, AcpCancelError> {
        let ack_deadline = Instant::now() + Self::ACK_BUDGET;
        match self.state.compare_exchange(
            CANCEL_IDLE,
            CANCEL_PENDING,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {}
            Err(CANCEL_CLOSED) => return Err(AcpCancelError::Stale),
            Err(_) => return Err(AcpCancelError::Duplicate),
        }

        let state = Arc::clone(&self.state);
        let (ack, received) = sync_channel(1);
        let command = CancelCommand {
            state: Arc::clone(&state),
            ack,
            ack_deadline,
        };
        match self.commands.try_send(command) {
            Ok(()) => {}
            Err(TrySendError::Disconnected(_)) => {
                state.store(CANCEL_CLOSED, Ordering::Release);
                return Err(AcpCancelError::Stale);
            }
            Err(TrySendError::Full(_)) => return Err(AcpCancelError::Duplicate),
        }

        match received.recv_timeout(ack_deadline.saturating_duration_since(Instant::now())) {
            Ok(ack) => Ok(ack),
            Err(RecvTimeoutError::Disconnected)
                if state.load(Ordering::Acquire) == CANCEL_EXECUTING =>
            {
                Err(AcpCancelError::Indeterminate)
            }
            Err(RecvTimeoutError::Disconnected)
                if state.load(Ordering::Acquire) == Self::ABANDONED =>
            {
                Err(AcpCancelError::AckTimeout)
            }
            Err(RecvTimeoutError::Disconnected) => Err(AcpCancelError::Stale),
            Err(RecvTimeoutError::Timeout)
                if state
                    .compare_exchange(
                        CANCEL_PENDING,
                        Self::ABANDONED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok() =>
            {
                Err(AcpCancelError::AckTimeout)
            }
            Err(RecvTimeoutError::Timeout) if state.load(Ordering::Acquire) == Self::ABANDONED => {
                Err(AcpCancelError::AckTimeout)
            }
            Err(RecvTimeoutError::Timeout) if state.load(Ordering::Acquire) == CANCEL_CLOSED => {
                Err(AcpCancelError::Stale)
            }
            Err(RecvTimeoutError::Timeout) => received
                .try_recv()
                .map_err(|_| AcpCancelError::Indeterminate),
        }
    }

    #[cfg(test)]
    pub(crate) fn controlled_for_test(
        control: impl FnOnce() -> Option<AcpCancelAck> + Send + 'static,
    ) -> Self {
        let (commands, received) = sync_channel::<CancelCommand>(1);
        let state = Arc::new(AtomicU8::new(CANCEL_IDLE));
        std::thread::spawn(move || {
            let Ok(command) = received.recv() else {
                return;
            };
            if let Some(ack) = control() {
                command.state.store(CANCEL_SENT, Ordering::Release);
                let _ = command.ack.send(ack);
            } else {
                command.state.store(CANCEL_CLOSED, Ordering::Release);
            }
        });
        Self { commands, state }
    }
}

struct CancelCommand {
    state: Arc<AtomicU8>,
    ack: SyncSender<AcpCancelAck>,
    ack_deadline: Instant,
}

struct CancelControl {
    commands: Receiver<CancelCommand>,
    state: Arc<AtomicU8>,
}

struct WriteCommand {
    frame: Value,
    ack: SyncSender<std::io::Result<()>>,
}

/// The sole owner of the ACP child's stdin.
///
/// A dedicated thread is deliberately more portable than mutating pipe flags: every caller waits
/// on a bounded acknowledgement, and a timeout poisons the owner so a partially written JSON frame
/// can never be retried or followed by another frame.
struct StdinWriter {
    commands: Option<SyncSender<WriteCommand>>,
    finished: Receiver<()>,
    thread: Option<std::thread::JoinHandle<()>>,
    poisoned: bool,
}

impl StdinWriter {
    fn start(stdin: ChildStdin) -> std::io::Result<Self> {
        Self::start_with_serialization_hook(stdin, |_| {})
    }

    fn start_with_serialization_hook(
        mut stdin: ChildStdin,
        mut hook: impl FnMut(&Value) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (commands, received) = sync_channel::<WriteCommand>(1);
        let (finished, completion) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("marion-acp-stdin".into())
            .spawn(move || {
                while let Ok(command) = received.recv() {
                    hook(&command.frame);
                    let result = serde_json::to_writer(&mut stdin, &command.frame)
                        .map_err(|source| {
                            std::io::Error::new(
                                source
                                    .io_error_kind()
                                    .unwrap_or(std::io::ErrorKind::InvalidData),
                                source,
                            )
                        })
                        .and_then(|()| stdin.write_all(b"\n"))
                        .and_then(|()| stdin.flush());
                    let failed = result.is_err();
                    let _ = command.ack.try_send(result);
                    if failed {
                        break;
                    }
                }
                let _ = finished.try_send(());
            })?;
        Ok(Self {
            commands: Some(commands),
            finished: completion,
            thread: Some(thread),
            poisoned: false,
        })
    }

    fn write(&mut self, frame: Value, deadline: Instant) -> std::io::Result<()> {
        if self.poisoned {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "marion has poisoned the agent's stdin after an indeterminate write",
            ));
        }
        let Some(commands) = self.commands.as_ref() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "marion has already closed the agent's stdin",
            ));
        };

        let (ack, received) = sync_channel(1);
        match commands.try_send(WriteCommand { frame, ack }) {
            Ok(()) => {}
            Err(TrySendError::Disconnected(_)) => {
                self.poisoned = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "the ACP stdin writer has stopped",
                ));
            }
            Err(TrySendError::Full(_)) => {
                self.poisoned = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "the ACP stdin writer still owns an earlier frame",
                ));
            }
        }

        let budget = deadline.saturating_duration_since(Instant::now());
        match received.recv_timeout(budget) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(source)) => {
                self.poisoned = true;
                Err(source)
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.poisoned = true;
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "the ACP stdin writer stopped before acknowledging the frame",
                ))
            }
            Err(RecvTimeoutError::Timeout) => {
                self.poisoned = true;
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the ACP stdin write exceeded its wall-clock bound",
                ))
            }
        }
    }

    fn close(&mut self) {
        self.commands.take();
    }

    fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    /// Called only after the child and its group have been reaped, so closing the pipe's read end
    /// has already released any blocked operating-system write.
    fn finish_after_reap(&mut self) {
        self.close();
        if self.thread.is_none() {
            return;
        }
        if self.finished.recv_timeout(WRITE_JOIN_BUDGET).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        } else {
            // Detaching is the bounded last resort. The child and process group are already gone,
            // so this thread owns no live process and cannot delay its reap.
            self.thread.take();
        }
    }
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
    /// The adapter handed over something that is not a `session/new` request. Checked before the
    /// agent is spawned, because the alternative is a live agent waiting on a frame it will never
    /// understand and a driver waiting on an id nobody stamped.
    #[error(
        "the session declaration marion compiled is not a `session/new` request: {what}. \
         `AcpAdapter::session_declaration` builds it with `acp::session_new_request`, and this \
         driver correlates the agent's answer against the id that request carries"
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
}

fn record_refinement_then_send_session(
    retracted: marion_core::CapabilityRetractions,
    record: &dyn Fn(marion_core::CapabilityRetractions) -> Result<(), crate::journal::JournalError>,
    send: impl FnOnce() -> Result<(), AcpChildError>,
) -> Result<(), AcpChildError> {
    record(retracted).map_err(AcpChildError::CapabilityRecord)?;
    send()
}

fn send_prompt_then_publish<T, E>(
    target: &mut T,
    send_prompt: impl FnOnce(&mut T) -> Result<(), E>,
    publish_cancel: impl FnOnce(&mut T),
) -> Result<(), E> {
    send_prompt(target)?;
    publish_cancel(target);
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
    run_acp_child_with_policy(spec, |_| {}, FinishAttribution::AnyUnanswered, None)
        .map(|(run, _)| run)
}

/// Drive one ACP turn and publish its single-use cancellation handle once the prompt is live.
pub(crate) fn run_acp_child_controlled(
    spec: AcpChildSpec<'_>,
    publish_cancel: impl FnOnce(AcpCancel),
) -> Result<(AcpRun, AcpTurnOutcome), AcpChildError> {
    run_acp_child_with_policy(spec, publish_cancel, FinishAttribution::DeadlineOnly, None)
}

pub(crate) fn run_acp_child_controlled_with_recovery(
    spec: AcpChildSpec<'_>,
    recovery: AcpRecovery<'_>,
    publish_cancel: impl FnOnce(AcpCancel),
) -> Result<(AcpRun, AcpTurnOutcome), AcpChildError> {
    run_acp_child_with_policy(
        spec,
        publish_cancel,
        FinishAttribution::DeadlineOnly,
        Some(recovery),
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

fn run_acp_child_with_policy(
    spec: AcpChildSpec<'_>,
    publish_cancel: impl FnOnce(AcpCancel),
    finish_attribution: FinishAttribution,
    recovery: Option<AcpRecovery<'_>>,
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

    // `checked_add`, for `run_bounded`'s reason: `Instant + Duration` panics on overflow, and every
    // escape from here on abandons a live process. Saturating to the bound's own ceiling keeps an
    // unrepresentable request finite instead of turning it into "kill it now" or "never".
    let deadline = Instant::now()
        .checked_add(spec.bound)
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400));

    let mut agent = Driver::spawn(spec.inv, spec.allowed_tools)?;
    (spec.on_started)(agent.pid);

    let handshake_deadline = clip(deadline, HANDSHAKE_BUDGET);
    agent.send(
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
    let session_sent = record_refinement_then_send_session(
        handshake.capability_retractions(),
        spec.on_capabilities_refined,
        || agent.send(session_new, "session/new", session_deadline),
    );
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
    agent.activate_session(&session);

    let prompt = acp::prompt_request(PROMPT_ID, &session, spec.prompt);
    send_prompt_then_publish(
        &mut agent,
        |agent| agent.send(prompt, "session/prompt", deadline),
        |agent| agent.publish_cancel(publish_cancel),
    )?;
    let final_recovery_eligible = recovery.as_ref().map(|recovery| recovery.eligible);
    let outcome = agent.settle_prompt_turn(&session, deadline, recovery)?;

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
    /// `(id, frame)` for every response the agent has sent. Kept because S21 measured
    /// `session/update` notifications interleaved with, and arriving *before*, the response they
    /// belong to — so "the next line" is not the answer to anything, and an answer that arrives
    /// while marion is waiting on an earlier id must still be there when marion asks for it.
    responses: Vec<(u64, String)>,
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
    cancel: Option<CancelControl>,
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
            responses: Vec::new(),
            pending_requests: Vec::new(),
            permission_session: None,
            allowed_tools: allowed_tools.to_vec(),
            granted_permission_ids: HashSet::new(),
            denied_permissions: Vec::new(),
            cancel: None,
        })
    }

    fn activate_session(&mut self, session: &str) {
        self.permission_session = Some(session.to_string());
    }

    fn publish_cancel(&mut self, publish: impl FnOnce(AcpCancel)) {
        let (commands, received) = sync_channel(1);
        let state = Arc::new(AtomicU8::new(CANCEL_IDLE));
        self.cancel = Some(CancelControl {
            commands: received,
            state: Arc::clone(&state),
        });
        publish(AcpCancel { commands, state });
    }

    fn close_cancel(&mut self) {
        if let Some(control) = self.cancel.take() {
            let _ = control
                .state
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                    matches!(state, CANCEL_IDLE | CANCEL_PENDING | CANCEL_SENT)
                        .then_some(CANCEL_CLOSED)
                });
        }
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
            if gone.is_none() && self.poll_cancel(deadline)? {
                return Ok(SettleEvent::Cancelled);
            }
            let reply_deadline = if self.cancel.is_some() {
                clip(deadline, AcpCancel::ACK_BUDGET)
            } else {
                deadline
            };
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
                    if self.poll_cancel(deadline).is_ok() {
                        let _ = self.finish(true);
                    }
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
                if self.poll_cancel(deadline)? {
                    return Ok(SettleEvent::Cancelled);
                }
            }
            std::thread::sleep(POLL);
        }
    }

    /// Execute at most one live cancellation command. Only a successful
    /// `Pending -> Executing` transition authorizes the wire write; a requester that first changed
    /// it to `Abandoned` is guaranteed that this command cannot cancel later.
    fn poll_cancel(&mut self, deadline: Instant) -> Result<bool, AcpChildError> {
        let command = match self.cancel.as_ref() {
            Some(control) => match control.commands.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty) => return Ok(false),
                Err(TryRecvError::Disconnected) => {
                    self.close_cancel();
                    return Ok(false);
                }
            },
            None => return Ok(false),
        };
        if Instant::now() >= command.ack_deadline {
            let _ = command.state.compare_exchange(
                CANCEL_PENDING,
                AcpCancel::ABANDONED,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            self.cancel.take();
            return Ok(false);
        }
        if command
            .state
            .compare_exchange(
                CANCEL_PENDING,
                CANCEL_EXECUTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            self.cancel.take();
            return Ok(false);
        }

        // Control is published only after this exact opened session is activated and its prompt
        // has been flushed. The live process test pins both prompt and cancel to the same id.
        let session = self
            .permission_session
            .clone()
            .expect("cancel control requires an active prompt session");
        self.send(
            acp::cancel_notification(&session),
            "session/cancel",
            deadline.min(command.ack_deadline),
        )?;
        command
            .state
            .compare_exchange(
                CANCEL_EXECUTING,
                CANCEL_SENT,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .expect("an executing cancel remains owned until its wire flush finishes");
        // Capacity one and nonblocking: a requester that stopped waiting cannot hold the process
        // driver hostage merely by dropping its receive end.
        let _ = command.ack.try_send(AcpCancelAck::Sent);
        Ok(true)
    }

    fn response(&self, id: u64) -> Option<String> {
        self.responses
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, frame)| frame.clone())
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
        deadline: Instant,
        recovery: Option<AcpRecovery<'_>>,
    ) -> Result<AcpTurnOutcome, AcpChildError> {
        let response_cancel = if recovery.is_some() {
            ResponseCancel::Keep
        } else {
            ResponseCancel::Close
        };
        let mut active_prompt_id = PROMPT_ID;
        let mut report_declined = false;
        let mut settled = self.settle_with_response_cancel(PROMPT_ID, deadline, response_cancel)?;
        if let SettleEvent::Response(primary) = &settled
            && let Some(recovery) = recovery
        {
            (settled, active_prompt_id, report_declined) =
                self.settle_recovery_after_primary(primary, session, deadline, recovery)?;
        }
        match settled {
            SettleEvent::Response(_) if report_declined => Ok(AcpTurnOutcome::ReportDeclined),
            SettleEvent::Response(_) => Ok(AcpTurnOutcome::Answered),
            SettleEvent::Cancelled => {
                // The request won before the wire write. Its outcome remains marion-enforced even
                // if the agent subsequently reports its own `cancelled` response during this grace.
                self.settle(active_prompt_id, Instant::now() + CANCEL_GRACE)?;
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
                    self.settle(active_prompt_id, cancel_deadline)?;
                }
                Ok(AcpTurnOutcome::TimedOut)
            }
            SettleEvent::AgentExited => Ok(AcpTurnOutcome::AgentExited),
        }
    }

    fn settle_recovery_after_primary(
        &mut self,
        primary: &str,
        session: &str,
        deadline: Instant,
        recovery: AcpRecovery<'_>,
    ) -> Result<(SettleEvent, u64, bool), AcpChildError> {
        let transcript = self.transcript_snapshot();
        if !response_ended_turn(primary)
            || !self.is_live_before(deadline)
            || !(recovery.eligible)(&transcript)
        {
            self.close_cancel();
            return Ok((SettleEvent::Response(primary.to_string()), PROMPT_ID, false));
        }
        if let Some(terminal) = self.terminal_before_recovery_prompt(deadline) {
            return Ok((terminal, PROMPT_ID, false));
        }
        let frame_fence = self.frames.lock().expect("frame sink").len();
        self.send(
            acp::prompt_request(RECOVERY_PROMPT_ID, session, recovery.prompt),
            "recovery session/prompt",
            deadline,
        )?;
        let settled = self.settle(RECOVERY_PROMPT_ID, deadline)?;
        let report_declined = match &settled {
            SettleEvent::Response(response) => {
                self.recovery_message_declined(frame_fence, session, response)
            }
            _ => false,
        };
        Ok((settled, RECOVERY_PROMPT_ID, report_declined))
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
        let new: Vec<String> = {
            let seen = self.frames.lock().expect("frame sink");
            if seen.len() <= self.cursor {
                return;
            }
            let from = self.cursor;
            self.cursor = seen.len();
            seen[from..].to_vec()
        };
        for line in new {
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
                self.responses.push((k, line));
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

    mod cancel;
    mod recovery;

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

    /// A declaration that is not a `session/new` request is refused **before anything is spawned**.
    /// The id is read out of the adapter's own frame, so a driver and an adapter that disagreed
    /// about it would hang rather than fail — this is what keeps that from being possible.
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
        let refuse = |d: Value| {
            run_acp_child(AcpChildSpec {
                inv: &inv,
                session_declaration: Some(d),
                prompt: "hi",
                allowed_tools: &[],
                bound: Duration::from_secs(5),
                on_started: &|_| panic!("nothing may be spawned"),
                on_capabilities_refined: &accept_capability_retractions,
            })
            .expect_err("refused")
        };
        assert!(matches!(
            refuse(json!({"jsonrpc": "2.0", "id": 1, "method": "session/prompt"})),
            AcpChildError::Declaration { .. }
        ));
        let anonymous = refuse(json!({"jsonrpc": "2.0", "method": "session/new", "params": {}}));
        assert!(
            matches!(&anonymous, AcpChildError::Declaration { what } if what.contains("`id`")),
            "{anonymous}"
        );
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

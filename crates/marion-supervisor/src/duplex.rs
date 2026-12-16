//! The **typed control plane**, shared by the root and by a child (design §6.1 step 8, §3.4, §5.2).
//!
//! Everything here is the protocol marion speaks to a node whose `ExecutionSurfaces` declare
//! `ControlTransport::Typed(_)`: pipes rather than a pty, a readiness marker, an
//! `initialize` `control_request`/`control_response` round trip, a user frame written **after**
//! both, a frame loop, and a `can_use_tool` answer with nobody to ask.
//!
//! # Why it is one module and not two copies
//!
//! §6.1 step 8's gate is normative for *any* launcher driving Claude Code headlessly — it says so
//! in as many words — so it cannot be a property of the root's launch path. Until this module
//! existed it was: `root::launch_duplex` held the only implementation, and `run_spawn` drove every
//! child as if it were `LaunchOnly`, which is exactly why a `claude` child took turn one with
//! `"tools":[]` and `"mcp_servers":[{"name":"marion","status":"pending"}]`, got the session-title
//! stub back, and exited **0 having called nothing**. Writing the gate a second time inside
//! `run_spawn` would have been the drift §9 warns about — the same warning under which `marion run`
//! and the bridge share `run_spawn` *"by linkage — that is what stops the two paths drifting while
//! no socket exists to force agreement."*
//!
//! # What a root and a child do **not** share
//!
//! Only one thing, and it is not protocol: a child **has a `TaskContract`** and may `report`; a
//! root has neither (§9). That is an allowlist and a contract-assembly difference, both of which
//! live at the call sites.
//!
//! The bound is shared. Every node, root or child, runs under one **wall clock** — a child's
//! contract `timeout_secs`, a root's `marion run --timeout` — enforced here by
//! [`DuplexSpec::wall_clock`] and `crate::kill::kill_process_tree`, the one kill in the workspace
//! measured to leave no survivors (S7). A permission ask nobody can answer spends none of it: it is
//! denied the moment it arrives, on every node.
//!
//! [`DuplexSpec::wall_clock`]: crate::duplex::DuplexSpec::wall_clock

use std::io::Write;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command as SysCommand, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration as StdDuration, Instant};

use marion_harness::jsonl_channel::JsonlChannel;
use marion_harness::spec::AbortVerb;
use marion_harness::{ControlTransport, ExecutionSurfaces, surfaces::TypedKind};
use serde_json::{Value, json};

use crate::inbox::{Boundary, Descendants};
use crate::kill::{DRAIN_GRACE, kill_process_tree};
use crate::run::Drain;

/// Which launch path a node takes, derived from its adapter's [`ExecutionSurfaces`].
///
/// §3.4: *"branch code on `ExecutionSurfaces`"*, never on a harness name. **One derivation for the
/// root and the child both** — `root::root_path` and `run_spawn` are the same function under two
/// names, so a fifth harness gets the right path on *both* axes by declaring its surfaces and
/// changing nothing in either module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchPath {
    /// A typed control plane: prompt, steer, interrupt — Claude Code's `stream-json` pipe pair.
    /// The prompt is a frame written after the readiness gate, never an argv element.
    Duplex,
    /// The prompt rides argv and there is no channel afterwards. `codex exec --json` is this, and
    /// so are opencode and copilot.
    LaunchOnly,
    /// **A pty marion owns, and nothing parses it.** The node is a TUI: the prompt is seeded into
    /// argv, everything after it is keystrokes, and the only observation is
    /// [`marion_harness::ObservationSource::TerminalBytes`].
    ///
    /// This is the arm `pty/tests.rs` predicted, and it is reached only where a run asked for a
    /// pane — `HarnessAdapter::pane_surfaces`, never `surfaces()`. That is what keeps M1's
    /// `stream-json` path byte-identical for the runs that did not ask.
    ///
    /// **No frame reader runs on this path, and that is the whole safety argument.** The two
    /// hazards that kept the pane out of the tree — `PtyHost`'s reader thread and
    /// [`run_duplex`]'s `BufReader::lines` being two readers of one stream, and stderr merging
    /// into the frames because both fds are one file description — are properties of putting a
    /// *protocol* on a pty. A TUI has no protocol to put there.
    Terminal,
    /// **The other typed protocol, and it needs its own path rather than a branch inside
    /// [`run_duplex`].**
    ///
    /// ACP is typed for the same reason `stream-json` is — marion can address a turn — and nothing
    /// else about the two is shared. The frames are JSON-RPC rather than claude-code's envelopes,
    /// there is a three-step handshake before a prompt may be sent at all, the id on each request
    /// is what correlates an answer, and the agent sends *marion* requests mid-turn that stop the
    /// turn dead if nobody answers. A `Typed(Acp)` node sent down [`LaunchPath::Duplex`] would have
    /// marion writing `stream-json` `user` frames at a JSON-RPC server, which is the "named but not
    /// runnable" shape §12's correction rows keep recording.
    ///
    /// Driven by [`crate::acp_child::run_acp_child`].
    Acp,
    /// **An id-correlated JSON-RPC thread server** — codex's `app-server` — in the vocabulary the
    /// row states ([`marion_harness::spec::Surfaces::AppServer`]). The same pipes and the same
    /// id-correlated driver as ACP ([`crate::rpc`]), a different conversation: a thread, a
    /// readiness gate, turns that are steered and interrupted.
    ///
    /// Driven by [`crate::app_server::run_app_server`].
    AppServer,
}

/// The path a node with these surfaces takes.
///
/// An `Option` because a typed protocol can be named before marion drives it: `None` is a
/// transport with no path yet, which every call site refuses by name.
pub fn launch_path(surfaces: &ExecutionSurfaces) -> Option<LaunchPath> {
    match surfaces.control {
        // **Named, not a wildcard's leftover.** `Typed(_)` used to mean `stream-json` because it
        // was the only typed protocol shipped; ACP is the second, and it speaks JSON-RPC over the
        // same pipes with an entirely different conversation. Matching it explicitly is what makes
        // a *third* typed protocol a compile error here rather than a node driven with the wrong
        // frames — which is how `AppServer` came to have its own arm.
        ControlTransport::Typed(TypedKind::Acp) => Some(LaunchPath::Acp),
        ControlTransport::Typed(TypedKind::AppServer) => Some(LaunchPath::AppServer),
        // A row's JSONL command channel is driven by the same loop as stream-json, in the row's
        // own vocabulary ([`Dialect::Jsonl`]).
        ControlTransport::Typed(TypedKind::StreamJson | TypedKind::JsonlRpc) => {
            Some(LaunchPath::Duplex)
        }
        ControlTransport::LaunchOnly => Some(LaunchPath::LaunchOnly),
        ControlTransport::TerminalInput => Some(LaunchPath::Terminal),
    }
}

/// **What a typed pipe pair speaks**: the one thing that differs between the nodes [`run_duplex`]
/// drives. The loop — readiness marker, one handshake round trip, the prompt, turn boundaries, a
/// fold or a queue for each message after it, the wall clock — is the same for every dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Claude Code's `stream-json`: `initialize` control request, `user` frames, `system/init` and
    /// `result` as turn boundaries, `can_use_tool` answered.
    StreamJson,
    /// A row's JSONL command channel ([`marion_harness::jsonl_channel`]): every frame marion writes
    /// and every boundary it reads is the row's data. Its abort is written when the wall clock
    /// expires, before the kill.
    Jsonl(&'static JsonlChannel),
}

impl Dialect {
    /// The dialect a row's surfaces select: its JSONL channel where it has one, else stream-json.
    pub fn of(row: &marion_harness::spec::HarnessSpec) -> Self {
        row.surfaces
            .channel()
            .map_or(Dialect::StreamJson, Dialect::Jsonl)
    }

    pub fn handshake(self, id: &str) -> String {
        match self {
            Dialect::StreamJson => initialize_request(id),
            Dialect::Jsonl(c) => c.handshake.render(Some((c.id, id)), "").to_string(),
        }
    }

    pub fn is_handshake_reply(self, frame: &Value, id: &str) -> bool {
        match self {
            Dialect::StreamJson => is_control_response_to(frame, id),
            Dialect::Jsonl(c) => c.is_reply_to(frame, id),
        }
    }

    /// `text` as a turn: the next one (`mid_turn: false`) or folded into the running one.
    pub fn turn(self, text: &str, mid_turn: bool) -> String {
        match self {
            Dialect::StreamJson => user_message(text),
            Dialect::Jsonl(c) if mid_turn => c.steer.render(None, text).to_string(),
            Dialect::Jsonl(c) => c.prompt.render(None, text).to_string(),
        }
    }

    pub fn seen(self, frame: &Value) -> Seen {
        match self {
            Dialect::StreamJson => match frame.get("type").and_then(Value::as_str) {
                Some("result") => Seen::TurnEnded,
                Some("system") if frame.get("subtype").and_then(Value::as_str) == Some("init") => {
                    Seen::TurnStarted
                }
                _ => Seen::Other,
            },
            Dialect::Jsonl(c) if c.closes_turn(frame) => Seen::TurnEnded,
            Dialect::Jsonl(c) if c.opens_turn(frame) => Seen::TurnStarted,
            Dialect::Jsonl(_) => Seen::Other,
        }
    }

    /// The frame that ends a running turn early, where the dialect has one.
    pub fn abort(self) -> Option<String> {
        match self {
            Dialect::StreamJson => None,
            Dialect::Jsonl(c) => Some(c.abort.render(None, "").to_string()),
        }
    }

    /// `MessageDelivered.via`.
    fn via(self, mid_turn: bool) -> &'static str {
        match (self, mid_turn) {
            (Dialect::StreamJson, true) => VIA_MID_TURN,
            (Dialect::StreamJson, false) => VIA_NEXT_TURN,
            (Dialect::Jsonl(_), true) => VIA_JSONL_MID_TURN,
            (Dialect::Jsonl(_), false) => VIA_JSONL_NEXT_TURN,
        }
    }
}

/// One `stream-json` user turn, in the shape `tests/fixtures/s1/stdin.jsonl` records.
pub fn user_message(prompt: &str) -> String {
    json!({
        "type": "user",
        "session_id": "",
        "message": {"role": "user", "content": [{"type": "text", "text": prompt}]},
        "parent_tool_use_id": null,
    })
    .to_string()
}

/// The `initialize` control request. §5.2: optional, `request_id` client-generated.
pub fn initialize_request(request_id: &str) -> String {
    json!({
        "type": "control_request",
        "request_id": request_id,
        "request": {"subtype": "initialize", "hooks": {}},
    })
    .to_string()
}

/// Is this frame the `control_response` to `request_id`?
pub fn is_control_response_to(frame: &Value, request_id: &str) -> bool {
    frame.get("type").and_then(Value::as_str) == Some("control_response")
        && frame
            .pointer("/response/request_id")
            .and_then(Value::as_str)
            == Some(request_id)
}

/// The `request_id` and `tool_name` of an inbound `can_use_tool` request, if that is what this
/// frame is.
///
/// **Measured, not decompiled** — S9, `tests/fixtures/s9/`. Three fields and only three are common
/// to every ask 2.1.220 emits: the **top-level** `request_id`, `request.subtype`, and
/// `request.tool_name`. Everything else varies with the tool kind — an MCP verb carries
/// `display_name`, `input` and one `permission_suggestions` entry; a built-in `Bash` call adds
/// `description` and `blocked_path` and suggests three. So this reads the three and no more:
/// requiring `blocked_path` would work against Bash and fail against `mcp__marion__*`.
pub fn can_use_tool_request(frame: &Value) -> Option<(String, String)> {
    if frame.get("type").and_then(Value::as_str) != Some("control_request") {
        return None;
    }
    if frame.pointer("/request/subtype").and_then(Value::as_str) != Some("can_use_tool") {
        return None;
    }
    let request_id = frame.get("request_id").and_then(Value::as_str)?.to_string();
    let tool = frame
        .pointer("/request/tool_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some((request_id, tool))
}

/// The `request_id` and `request.subtype` of an inbound `control_request` marion has **no
/// implementation for**, if that is what this frame is. `can_use_tool` — the one kind marion does
/// answer — is deliberately excluded, so the two arms of the frame loop cannot both fire.
///
/// §5.2: the CLI emits `can_use_tool`, **hook callbacks** and **`request_user_dialog`** as
/// `control_request` frames on the same stdout stream, *"expecting a `control_response`"*. Only the
/// first is measured (S9). This reads the two fields §5.2 makes normative for the whole inbound
/// direction — the **top-level** `request_id` and `request.subtype` — because they are the only
/// ones a kind marion has never seen can be assumed to carry. A frame with no top-level
/// `request_id` is not answerable at all (§5.2: *"a frame without one could be neither answered nor
/// cancelled"*), so it yields `None` and is left on the transcript.
pub fn unanswerable_control_request(frame: &Value) -> Option<(String, String)> {
    if frame.get("type").and_then(Value::as_str) != Some("control_request") {
        return None;
    }
    let subtype = frame
        .pointer("/request/subtype")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if subtype == "can_use_tool" {
        return None;
    }
    let request_id = frame.get("request_id").and_then(Value::as_str)?.to_string();
    Some((request_id, subtype.to_string()))
}

/// marion's answer to an inbound `control_request` it does not implement — **an answer, because
/// silence is a deadlock.**
///
/// Until this existed the frame loop matched `can_use_tool` and nothing else, so any other inbound
/// `control_request` was pushed onto the transcript and never answered. The node would then wait
/// until its wall clock killed it as `TimedOut`, with no record of why — and a node driven with no
/// wall clock at all would wait **forever**.
///
/// **Why `subtype: "error"` and not a `"success"` carrying a refusal.** S9 measured that the
/// envelope's own `subtype` reports *whether an answer was produced*, not what the answer was — the
/// verdict lives in `response.response`. That is precisely why `success` is wrong here: marion has
/// produced no answer, and the `response` payload a `success` must carry is **subtype-specific** —
/// `{"still_queued":[]}` for `interrupt`, `{"behavior":…}` for `can_use_tool`, ~30 kB of session
/// catalogue for `initialize` (all §5.2, all measured). There is no generic success payload; sending
/// `{"behavior":"deny"}` in reply to `request_user_dialog` would be marion inventing a body for a
/// protocol it has never observed, and claiming to have answered while doing it. An error carries a
/// string, which is shape-free, and it is the one reply a requester must already be prepared for,
/// since any request it makes can fail. It is also **loud**: the far side learns marion cannot serve
/// this kind, rather than inferring it from a tool that silently does not work.
///
/// **Neither the request nor this reply is measured — §11 item 14.** Hook callbacks and
/// `request_user_dialog` are still designed-on-decompilation: no capture in this repo contains
/// either, so a faithful implementation would need fixtures that do not exist, and this is
/// deliberately *not* one. It is the narrower claim that marion must not deadlock on a frame it
/// cannot serve. (`initialize_request` sends `"hooks": {}`, so hook callbacks should not fire today
/// — but the whole point is not to depend on that.)
pub fn unsupported_request_response(request_id: &str, subtype: &str) -> String {
    let subtype = match subtype {
        "" => "<no request.subtype>",
        s => s,
    };
    json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": request_id,
            "error": format!(
                "marion does not implement the `{subtype}` control_request (it has not been \
                 measured against a real session yet). Answered rather than dropped, so the session is \
                 not left waiting for a control_response that would never arrive."
            ),
        },
    })
    .to_string()
}

/// What marion tells a node it denied because there was **nobody to ask** (§9). Sent the moment
/// the ask arrives: marion has no permission answerer, so holding the ask could only spend the
/// node's wall clock and then deny it anyway.
///
/// A constant because it is one of two answers rather than the only one: see
/// `decided_permission` for the asks a rule decides, and why saying this about one of them would
/// be a false diagnosis.
pub const NO_ANSWERER: &str =
    "marion: denied, because marion has nobody to ask for permission to use this tool";

/// **The ask marion can answer itself, by a rule rather than for want of an answerer.**
///
/// Both kinds of ask are denied at once; what differs is the reason the node is given. An ask whose
/// answer is fixed by §5.4 — a root's `report` — is refused by a rule, and the node is told which
/// rule. Answering it with [`NO_ANSWERER`] would blame a missing answerer for a decision marion had
/// already made.
///
/// **The spelling comes from the adapters and the rule comes from [`crate::bridge`]**, so this
/// function contains neither. `tool` arrives in the harness's own vocabulary
/// (`mcp__marion__report`, `marion_report`, …), and the mapping from marion's verb to that
/// spelling *is* §3.1's adapter contract — restating one here would keep passing after an adapter
/// changed it. Every adapter's spelling is checked rather than this node's, deliberately: §3.4
/// forbids branching on a harness name, and the question being asked ("does this frame name
/// marion's own `report`?") does not depend on which harness is asking.
fn decided_permission(depth: u32, tool: &str) -> Option<&'static str> {
    let is_report = marion_harness::adapter::every().iter().any(|h| {
        marion_harness::adapter_for(*h)
            .is_ok_and(|a| a.marion_tool_name(crate::bridge::REPORT) == tool)
    });
    is_report
        .then(|| crate::bridge::authorization_refusal(depth, crate::bridge::REPORT))
        .flatten()
}

/// marion's answer to a permission it has nobody to ask (§9).
///
/// marion has no permission answerer, so a genuine permission request is **denied** at once and the
/// node proceeds — it is not killed, because a denied call and a terminated node are different
/// events.
///
/// **Measured 2026-08-03 — S9, `tests/fixtures/s9/can-use-tool-deny.stdin.jsonl`.** This exact
/// string was written to a real 2.1.220's stdin and accepted: the CLI turned the denial into an
/// `is_error` `tool_result` carrying `message` verbatim, tagged it
/// `non_execution_kind: "permission-rule"`, listed the call under the run's `permission_denials`,
/// and **finished the turn normally** (`terminal_reason: "completed"`, exit 0).
/// `crates/marion-supervisor/tests/it_live/permission_round_trip.rs` re-runs it.
///
/// The corresponding allow is `{"behavior":"allow"}` with an **optional** `updatedInput`; S9
/// measured a bare allow running the tool with the model's original input. marion does not send
/// one — it has no permission answerer — so no function for it exists here.
pub fn deny_response(request_id: &str, reason: &str) -> String {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {"behavior": "deny", "message": reason},
        },
    })
    .to_string()
}

/// Wait for the bridge's readiness marker.
///
/// Watching a file rather than sleeping: §6.1 step 8 says a launcher **MUST NOT** substitute a
/// sleep for this, because a sleep encodes the very race it is covering and the failure it permits
/// is silent. The wait is a [`crate::wake::Watch`] on the marker (its directory, until it exists),
/// armed before the first look, so the marker's creation ends it at once and nothing polls.
pub fn wait_for_ready(path: &Path, timeout: StdDuration) -> bool {
    matches!(watch_for_ready(path, None, timeout), Ok(Readiness::Ready))
}

/// How a wait for the bridge's marker ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// The marker appeared.
    Ready,
    /// The node exited first: no marker can follow, so waiting out the bound would only hide why.
    Exited,
    /// The bound passed with the node still alive and no marker.
    TimedOut,
}

/// [`wait_for_ready`], ended as well by `child`'s exit. The exit is a [`crate::wake::ProcExit`]
/// beside the marker's watch in the one `poll`, so a node that dies during startup ends the wait
/// at once and nothing polls; a node that stays alive is still held to `timeout`.
pub fn wait_for_ready_or_exit(
    path: &Path,
    child: &std::process::Child,
    timeout: StdDuration,
) -> std::io::Result<Readiness> {
    watch_for_ready(path, Some(child), timeout)
}

fn watch_for_ready(
    path: &Path,
    child: Option<&std::process::Child>,
    timeout: StdDuration,
) -> std::io::Result<Readiness> {
    let deadline = Instant::now() + timeout;
    let mut watch = crate::wake::Watch::new(path);
    // Registered before the first look, as the marker's watch is: an exit between the two shows on
    // the look, and one after it on the descriptor.
    let exit = child.map(|c| crate::wake::ProcExit::new(c.id() as i32));
    loop {
        if path.exists() {
            return Ok(Readiness::Ready);
        }
        if let Some(child) = child
            && crate::wake::has_exited(child)?
        {
            return Ok(Readiness::Exited);
        }
        if Instant::now() >= deadline {
            return Ok(Readiness::TimedOut);
        }
        match &exit {
            Some(exit) => crate::wake::wait_until(&[watch.fd(), exit.fd()], Some(deadline)),
            None => crate::wake::wait_until(&[watch.fd()], Some(deadline)),
        };
        watch.rearm();
    }
}

/// Everything the driver observes on a node's stdout, handed to a [`DuplexSpec::sink`] **as it is
/// observed** rather than after the run returns.
///
/// Two variants and not one, because a stdout line that is not JSON is still something the node
/// said. `DuplexOutcome::stdout` keeps it verbatim either way, but a sink that only ever saw
/// `Frame` would render a run in which the node printed a stack trace as an unexplained silence —
/// the failure mode this module exists to stop.
#[derive(Debug, Clone, Copy)]
pub enum StreamEvent<'a> {
    /// One parsed `stream-json` frame, in the order it arrived.
    Frame(&'a Value),
    /// A stdout line that did not parse as JSON, verbatim and without its newline.
    Unparsed(&'a str),
}

/// Where a driver sends [`StreamEvent`]s while the node is still running.
///
/// **`Fn`, not `FnMut`, and borrowed rather than owned.** The driver is a single reader loop that
/// holds the spec by shared reference, so a sink that needs state carries its own `Cell`/`RefCell`
/// and a sink that needs none — the renderer in `bin/marion.rs` writes straight to a stream — costs
/// nothing. Nothing here is `Send`: the sink is called on the reader's own thread, between frames.
pub type StreamSink<'a> = &'a dyn Fn(StreamEvent<'_>);

/// What one duplex session needs, over and above the compiled [`marion_harness::Invocation`] the
/// caller has already turned into a `Command`.
#[derive(Clone)]
pub struct DuplexSpec<'a> {
    /// The marker the bridge touches **after flushing** its `tools/list` reply (§6.1 step 8).
    pub ready_file: &'a Path,
    /// The node's turn, written as a `user` frame once the gate has passed — never argv.
    pub prompt: &'a str,
    /// `request_id` for the `initialize` round trip. The node's own id, so one node's reply can
    /// never satisfy another's wait.
    pub init_id: String,
    /// How long the marker may take to appear before the run is refused.
    pub mcp_ready_timeout: StdDuration,
    /// Where in the tree the node being driven sits, **root = 0** (§3.1/§6.1 step 2).
    ///
    /// The driver needs it for the same reason `main::caller_from` does: some asks have an answer
    /// that depends on nothing but which node is asking, and a driver that was not told cannot tell
    /// them from the ones marion genuinely has nobody to ask about.
    pub depth: u32,
    /// The node's wall clock, after which its whole process group is killed and the run reported
    /// `timed_out`. `Some` for every production caller — a child's contract `timeout_secs`, a
    /// root's resolved `marion run --timeout` (§9: one bound, the same on every node); `None` only
    /// for a driver test that wants an unbounded node.
    pub wall_clock: Option<StdDuration>,
    /// Where to send each [`StreamEvent`] the moment it is read, or `None` to observe the run only
    /// through the returned [`DuplexOutcome`].
    ///
    /// **This is why the driver contains no `println!`, and must not grow one.** Both callers reach
    /// this same function, and only one of them has a human on the other end:
    ///
    /// - `marion run` is a person at a terminal, who otherwise learns nothing until the whole run
    ///   returns. It passes a sink.
    /// - `run_spawn` drives a child from *inside* `marion-supervisor`, whose own stdout **is** the
    ///   stdio MCP stream the root harness is parsing. A byte written there that is not a JSON-RPC
    ///   message corrupts the protocol marion itself speaks. It passes `None`, and
    ///   `a_child_run_writes_not_one_byte_of_the_nodes_stream_to_marions_own_stdout` is the test
    ///   that keeps it true whatever a future frame handler decides to be helpful about.
    pub sink: Option<StreamSink<'a>>,
    /// Called **once**, with the child's pid, at the first instant a process exists — between
    /// `command.spawn()` and the first byte written to its stdin.
    ///
    /// §6.1 step 7's confirmation is the caller's to write, not the driver's, but only the driver
    /// knows the pid and only the driver knows when the process came into being. This is that
    /// seam, and the position is the whole of it: a hook called after the run would name a process
    /// its caller had already watched die, which is exactly the record item 28 step 1 replaces.
    ///
    /// `&dyn Fn` for [`StreamSink`]'s reason — the driver holds the spec by shared reference and a
    /// hook that needs state carries its own cell. Called on the driver's own thread, so a hook
    /// that blocks delays the node's first turn; the one production hook appends one journal
    /// record and fsyncs it, which is the cost §6.1 step 7 is written to pay.
    pub on_started: Option<&'a dyn Fn(i32)>,
    /// **The node's inbox**, for every turn after the first — `None` for a node that takes only
    /// the one it was launched with (`marion run`, a test).
    ///
    /// With a feed the session does not end at the first `result`: a message queued while a turn
    /// runs is written at once on a folding row ([`marion_harness::spec::MidTurn::Fold`]) and at the next boundary
    /// otherwise; after each `result` the driver takes the next message, or holds while the node
    /// is owed a background child's end, and only a `take_or_seal` that seals ends the session.
    pub turns: Option<crate::inbox::TurnFeed>,
    /// **A frame that ends the run now**, with why — the row's refused-credential reading
    /// (`HarnessAdapter::auth_refusal`), which no retry of the harness's heals. The driver stops
    /// reading, kills the node's tree and records the reason ([`DuplexOutcome::stopped`]); a limit
    /// or an outage is never one, since those can recover inside the harness's own backoff.
    pub stop_on: Option<StopOn<'a>>,
    /// What the pipes speak ([`Dialect::of`] the node's row).
    pub dialect: Dialect,
    /// The row's headless [`AbortVerb`]: whether a turn past its wall clock, or cancelled, is sent
    /// the dialect's abort before the kill, and how long it is given to close.
    pub abort: AbortVerb,
}

/// [`DuplexSpec::stop_on`]'s shape: a frame in, the reason to end the run now out.
pub type StopOn<'a> = &'a dyn Fn(&Value) -> Option<String>;

/// Hand-written because a [`StreamSink`] is a `dyn Fn` and cannot derive it. The sink is reported as
/// present or absent, which is the only fact about it a debug print could honestly carry.
impl std::fmt::Debug for DuplexSpec<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DuplexSpec")
            .field("ready_file", &self.ready_file)
            .field("prompt", &self.prompt)
            .field("init_id", &self.init_id)
            .field("mcp_ready_timeout", &self.mcp_ready_timeout)
            .field("depth", &self.depth)
            .field("wall_clock", &self.wall_clock)
            .field("sink", &self.sink.map(|_| "<sink>"))
            .field("on_started", &self.on_started.map(|_| "<on_started>"))
            .field("turns", &self.turns)
            .field("stop_on", &self.stop_on.map(|_| "<stop_on>"))
            .field("dialect", &self.dialect)
            .field("abort", &self.abort.kind())
            .finish()
    }
}

/// What a duplex session produced.
#[derive(Debug, Default)]
pub struct DuplexOutcome {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    /// Every frame the node emitted, parsed.
    pub transcript: Vec<Value>,
    /// The same stdout as text, verbatim and including any non-JSON line, so an adapter's
    /// `parse_stream` reads exactly what the node wrote rather than a re-serialisation of it.
    pub stdout: String,
    pub stderr: String,
    /// `tool_name` of each permission request marion denied, every one of them at once.
    pub denied_permissions: Vec<String>,
    /// `request.subtype` of each inbound `control_request` marion had no implementation for and
    /// answered with an error rather than dropping. Empty on every run this repo has ever
    /// captured — §11 item 14's two unmeasured kinds are the only things that populate it — so a
    /// non-empty one is evidence a kind marion cannot serve is actually being emitted.
    pub unanswered_control_requests: Vec<String>,
    /// marion's own wall-clock bound expired and the node's process group was killed.
    pub timed_out: bool,
    /// marion ended the run on a frame [`DuplexSpec::stop_on`] named, for this reason.
    pub stopped: Option<String>,
    /// Where in [`Self::stdout`] the last turn marion delivered begins — 0 until a second turn is
    /// written. What the node wrote from here on is what it said in that turn.
    pub last_turn_at: usize,
    /// Where the last turn stood toward the node's report when the driver left it:
    /// [`crate::inbox::AfterReport::Spent`] where it ran past the grace and marion ended it.
    pub after_report: crate::inbox::AfterReport,
    /// When the last report any turn made arrived ([`crate::inbox::AfterReport::reported_at`]).
    /// `None` where no turn reported.
    pub reported_at: Option<marion_core::encoding::SystemTime>,
}

#[derive(Debug, thiserror::Error)]
pub enum DuplexError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// **The loud refusal §6.1 step 8 requires.** The alternative is a first turn that went out
    /// without marion's tools, ended as plain text, and exited 0 with nothing anywhere reporting it
    /// (§12).
    #[error(
        "the harness never fetched marion's tool list within {0:?}: no {1} appeared. The node \
         would have taken its first turn without marion's tools, so the run is refused rather than \
         allowed to end in plain text with no error anywhere."
    )]
    McpNeverReady(StdDuration, PathBuf),
    /// The node exited before it answered the opening handshake (stream-json's `initialize`, a
    /// JSONL row's own). Its stderr's last lines are the reason: measured live (2026-09-30, s5), a
    /// pi child given a model its operator's pi does not list wrote `Error: Model "…" not found`
    /// and exited, and the parent was told only that it had exited.
    #[error("the node exited before answering marion's opening handshake; {}", last_words(.stderr))]
    DiedBeforeInitialize { stderr: String },
    /// The node exited before the bridge's marker appeared. Its exit and its stderr's last lines
    /// are the reason, said at once rather than after the readiness bound as "never fetched".
    #[error(
        "the node {status} before fetching marion's tool list; {}",
        last_words(.stderr)
    )]
    DiedBeforeReady { status: ExitWords, stderr: String },
}

/// A process's exit, as a refusal says it: its code, or the signal that ended it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitWords {
    Code(i32),
    Signal(i32),
    Unknown,
}

impl ExitWords {
    pub fn of(status: std::process::ExitStatus) -> Self {
        Self::of_parts(status.code(), status.signal())
    }

    /// From an exit already read apart into its code and signal (a driver's `ChildExit`).
    pub fn of_parts(code: Option<i32>, signal: Option<i32>) -> Self {
        match (code, signal) {
            (Some(code), _) => Self::Code(code),
            (None, Some(signal)) => Self::Signal(signal),
            (None, None) => Self::Unknown,
        }
    }
}

impl std::fmt::Display for ExitWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Code(code) => write!(f, "exited with code {code}"),
            Self::Signal(signal) => write!(f, "was killed by signal {signal}"),
            Self::Unknown => write!(f, "exited with an unreadable status"),
        }
    }
}

/// The last few non-empty lines of a node's stderr, printable, for a refusal that quotes why the
/// node stopped; or a plain statement that it wrote nothing.
pub fn last_words(stderr: &str) -> String {
    const LINES: usize = 3;
    let text = crate::printable::printable(stderr);
    let mut tail: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .rev()
        .take(LINES)
        .collect();
    if tail.is_empty() {
        return "it wrote nothing to stderr".to_string();
    }
    tail.reverse();
    format!("its stderr ends: {}", tail.join(" | "))
}

/// Start `command` as a duplex node and drive it to completion.
///
/// The order is §6.1 step 8's, and every step of it is load-bearing:
///
/// 1. spawn with all three streams piped — never a pty, which §5.2 forbids for a headless node;
/// 2. **wait for the bridge's marker**, which is the event "the harness has been sent marion's tool
///    list". Observed on marion's own side, because 2.1.220 emits no `system/init` until *after*
///    the first user frame and gating on it would deadlock;
/// 3. an `initialize` round trip, proving the harness's event loop has run since the tool list
///    reached it. Observing the bridge's side proves the tools were *sent*; only a completed round
///    trip proves anything was processed;
/// 4. **then** the prompt;
/// 5. frames until the terminal `result`, answering `can_use_tool` on the way — and answering
///    **every other** inbound `control_request` too, with an error naming the unimplemented kind,
///    because §5.2 says each of them expects a `control_response` and one that never arrives stalls
///    the node until its wall clock — and, for a node with a [`DuplexSpec::turns`] feed, every turn after it:
///    the next queued message after each `result`, a hold while a background child's end is owed,
///    and on a folding row a message written into the running turn (see `drive`);
/// 6. `drop(stdin)`, which is what ends a `--input-format stream-json` session.
pub fn run_duplex(
    command: &mut SysCommand,
    spec: &DuplexSpec<'_>,
) -> Result<DuplexOutcome, DuplexError> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if spec.wall_clock.is_some() {
        // The group exists so marion's expiry kill can address the whole tree without touching its
        // own group — `signal_targets` refuses marion's own pgid, so without this the kill would
        // reach nothing. With no wall clock there is no kill and nothing to address.
        crate::kill::lead_own_session(command);
    }
    crate::node_limits::apply(command);
    let mut child = crate::spawn_receive_gate::SPAWN_RECEIVE_GATE.spawn(command)?;
    let pid = child.id() as i32;
    // **Before one byte reaches the node.** §6.1 step 7's confirmation is the caller's to write and
    // this is the first instant it can be written truthfully; putting it here rather than after the
    // ready gate means the window in which a process exists and no durable record names it is one
    // append and one fsync wide, instead of the node's whole first turn. See
    // [`DuplexSpec::on_started`].
    if let Some(started) = spec.on_started {
        started(pid);
    }

    let mut stdin = child.stdin.take().expect("stdin was piped");
    let stdout = child.stdout.take().expect("stdout was piped");
    // **Bounded, and that is load-bearing rather than tidy.** A `read_to_string` on this pipe
    // returns only when *every* holder of its write end has closed it — and the node's own MCP
    // bridge, which the harness started and marion did not, inherits that write end. So an
    // unconditional join makes marion's liveness rest on the bridge dying, and on the refusal path
    // below (kill the node, report the cause) it deadlocks outright: measured, the whole run wedged
    // in `read_to_string` after the node was killed. [`Drain`] is `run_bounded`'s answer to exactly
    // this, and it is reused rather than re-derived — one stoppable reader, so an abandoned drain
    // leaves neither a live thread nor a live fd behind.
    let stderr = Drain::start(child.stderr.take().expect("stderr was piped"));
    // stdout is read on [`Drain`]'s stoppable thread too, for the same reason, and its lines are
    // forwarded into the one channel the driver waits on — beside the inbox's wakes, so a message
    // queued mid-turn is seen while the node is still speaking, not after its next line.
    let (events, rx) = std::sync::mpsc::channel();
    let (lines_tx, lines_rx) = std::sync::mpsc::channel::<String>();
    let stdout = Drain::start_with_lines(stdout, Some(lines_tx), None);
    let forward = events.clone();
    std::thread::spawn(move || {
        for line in lines_rx {
            if forward.send(Event::Line(line)).is_err() {
                return;
            }
        }
        let _ = forward.send(Event::Eof);
    });
    // A row whose verb aborts a turn is given the chance to end on its own when the wall clock
    // expires: the driver writes the abort at the bound, and the watchdog's kill waits the row's
    // grace longer as the backstop.
    let aborts = abort_frame(spec);
    let abort_at = spec
        .wall_clock
        .filter(|_| aborts.is_some())
        .map(|bound| Instant::now() + bound);
    let backstop = match &aborts {
        Some((_, grace)) => spec.wall_clock.map(|bound| bound + *grace),
        None => spec.wall_clock,
    };
    let mut guard = RunGuard::start(pid, backstop, stderr, stdout);

    let mut outcome = DuplexOutcome::default();

    match wait_for_ready_or_exit(spec.ready_file, &child, spec.mcp_ready_timeout)? {
        Readiness::Ready => {}
        Readiness::TimedOut => {
            guard.stop(true, &mut child);
            return Err(DuplexError::McpNeverReady(
                spec.mcp_ready_timeout,
                spec.ready_file.to_path_buf(),
            ));
        }
        Readiness::Exited => {
            // The leader is gone; what it left in its session is swept and its status read, as
            // on a run's normal end, and only then is stderr drained to its end.
            let status = crate::kill::end_node(&mut child)?;
            let (stderr, _) = guard.stop(false, &mut child);
            return Err(DuplexError::DiedBeforeReady {
                status: ExitWords::of(status),
                stderr,
            });
        }
    }

    // One round trip through the harness's event loop, after the tool list was flushed to it.
    writeln!(stdin, "{}", spec.dialect.handshake(&spec.init_id))?;
    stdin.flush()?;
    if !await_initialize(&rx, spec, &mut outcome) {
        let (stderr, _) = guard.stop(true, &mut child);
        return Err(DuplexError::DiedBeforeInitialize { stderr });
    }

    writeln!(stdin, "{}", spec.dialect.turn(spec.prompt, false))?;
    stdin.flush()?;
    if let Some(feed) = &spec.turns {
        feed.source.attach_port(Arc::new(WakePort {
            tx: events,
            aborts: aborts.is_some(),
        }));
    } else {
        drop(events);
    }
    drive(&rx, &mut stdin, spec, abort_at, &mut outcome)?;

    // Closing stdin is what ends a `--input-format stream-json` session — but not one retrying a
    // refused credential, which runs its whole backoff first: that one marion ends itself.
    drop(stdin);
    if outcome.stopped.is_some() || outcome.after_report.spent() {
        guard.end_now(&mut child);
    }
    // The leader's exit, observed unreaped; then the watchdog is disarmed, so its expiry kill can
    // never land in the sweep below or after the reap, when the pid is no longer the node's.
    let exit = crate::wake::ProcExit::new(pid);
    while !crate::wake::step_child(&child, &exit, &[], None)? {}
    guard.disarm();
    // A node ends with everything in its session, as a launch-only node does (`run_bounded_with`):
    // a child the harness left behind is not the harness's to keep. A node with no wall clock led
    // no session of its own, and nothing is in one.
    let status = crate::kill::end_node(&mut child)?;
    let (stderr, timed_out) = guard.stop(false, &mut child);
    // What the node said after marion's last boundary — a turn it queued itself from a mid-turn
    // write and ran with stdin already closed (see [`FOLD_SETTLE`]). Recorded, never answered: the
    // stream that could carry an answer is gone, and claude errors such an ask rather than hanging.
    // One bound for the whole tail: the drains were joined above, so every line is already queued
    // and each receive returns at once until the forwarder's Eof.
    let tail = Instant::now() + DRAIN_GRACE;
    while let Ok(Event::Line(line)) =
        rx.recv_timeout(tail.saturating_duration_since(Instant::now()))
    {
        if let Some(frame) = record_line(spec, &mut outcome, &line) {
            outcome.transcript.push(frame);
        }
    }
    outcome.stderr = stderr;
    outcome.exit_code = status.code();
    outcome.signal = status.signal();
    // Either the watchdog killed the node or the driver aborted its turn at the bound.
    outcome.timed_out |= timed_out;
    Ok(outcome)
}

/// Everything `run_duplex` must settle before it may return: the wall-clock watchdog, if there is
/// one, and the stderr drain. Every exit from the run goes through [`RunGuard::stop`], so no path
/// can leave the watchdog running or the stderr drain wedged.
struct RunGuard {
    pid: i32,
    /// The node was launched in its own process group, so an expiry or abandon kill can address
    /// the whole tree (S7's two-step kill). Without one, `signal_targets` would refuse marion's
    /// own pgid and the sweep would reach nothing, so the direct kill is all there is.
    own_group: bool,
    /// Raised when the run settles; raising it wakes the watchdog at once.
    finished: Arc<crate::wake::Flag>,
    expired: Arc<AtomicBool>,
    watchdog: Option<std::thread::JoinHandle<()>>,
    stderr: Drain,
    stdout: Drain,
}

impl RunGuard {
    /// Start the wall clock, if there is one. A watchdog rather than a bound on each read: the
    /// reads are blocking and a node that hangs *between* frames must still be killed.
    fn start(pid: i32, wall_clock: Option<StdDuration>, stderr: Drain, stdout: Drain) -> Self {
        let finished = Arc::new(crate::wake::Flag::new());
        let expired = Arc::new(AtomicBool::new(false));
        let watchdog = wall_clock.map(|bound| {
            let finished = Arc::clone(&finished);
            let expired = Arc::clone(&expired);
            std::thread::spawn(move || watchdog(pid, bound, &finished, &expired))
        });
        Self {
            pid,
            own_group: wall_clock.is_some(),
            finished,
            expired,
            watchdog,
            stderr,
            stdout,
        }
    }

    /// End the wall clock now: the node's exit has been observed, so an expiry from here on would
    /// kill a node that already ended. Idempotent; [`Self::stop`] calls it too.
    fn disarm(&mut self) {
        self.finished.store(true, Ordering::SeqCst);
        if let Some(h) = self.watchdog.take() {
            let _ = h.join();
        }
    }

    /// Kill the node's tree now, leaving the settling to [`Self::stop`].
    fn end_now(&self, child: &mut std::process::Child) {
        if self.own_group {
            kill_process_tree(self.pid);
        }
        let _ = child.kill();
    }

    /// Settle the run and return the drained stderr and whether the wall clock expired.
    ///
    /// `kill` is set on the paths that abandon a live node: killing the direct child alone would
    /// leave its bridge holding the stderr pipe, which is the deadlock [`Drain`] exists to avoid.
    fn stop(mut self, kill: bool, child: &mut std::process::Child) -> (String, bool) {
        // Disarmed first: the watchdog's kill must not race marion's own, nor follow the reap.
        self.disarm();
        if kill {
            if self.own_group {
                kill_process_tree(self.pid);
            }
            let _ = child.kill();
            let _ = crate::kill::end_node(child);
        }
        let drained = Instant::now() + DRAIN_GRACE;
        // Its lines have already gone to the driver's channel; the bytes are a copy.
        let _ = self.stdout.finish(drained);
        let (bytes, _complete) = self.stderr.finish(drained);
        let stderr = String::from_utf8_lossy(&bytes).into_owned();
        (stderr, self.expired.load(Ordering::Relaxed))
    }
}

/// The watchdog thread's body: kill the node's tree once `bound` passes unless the run finished
/// first. It sleeps in `poll(2)` on the finished flag with the bound as its deadline, so it wakes
/// twice at most: at the finish or at the expiry.
fn watchdog(pid: i32, bound: StdDuration, finished: &crate::wake::Flag, expired: &AtomicBool) {
    let deadline = Instant::now() + bound;
    while Instant::now() < deadline && !finished.load(Ordering::SeqCst) {
        crate::wake::wait_until(&[finished.fd()], Some(deadline));
    }
    if finished.load(Ordering::SeqCst) {
        return;
    }
    expired.store(true, Ordering::Relaxed);
    kill_process_tree(pid);
}

/// Record one stdout line and hand it to the live observer, returning the parsed frame if any.
///
/// Every stdout line the driver reads passes through here, which is the one place a live observer
/// can be fed without any handler downstream having to remember to. The sink is called *before*
/// the frame is dispatched or recorded, so what a watcher sees is the arrival order, not marion's
/// handling order — and a frame that makes a later step fail has still been shown.
fn record_line(spec: &DuplexSpec<'_>, outcome: &mut DuplexOutcome, line: &str) -> Option<Value> {
    outcome.stdout.push_str(line);
    outcome.stdout.push('\n');
    let frame = serde_json::from_str::<Value>(line).ok();
    if let Some(sink) = spec.sink {
        match &frame {
            Some(v) => sink(StreamEvent::Frame(v)),
            None => sink(StreamEvent::Unparsed(line)),
        }
    }
    if let (None, Some(stop), Some(v)) = (&outcome.stopped, spec.stop_on, &frame) {
        outcome.stopped = stop(v);
    }
    frame
}

/// What the driver waits on: a line of the node's stdout, its end, a wake from the node's inbox,
/// or the node's cancel.
enum Event {
    Line(String),
    Eof,
    Wake,
    /// The node is being cancelled: end the running turn by the row's abort, then the session.
    Abort,
}

/// The node's inbox's [`crate::inbox::DeliveryPort`]: a wake is one more event on the driver's
/// channel. A wake after the driver has returned goes nowhere, which is right — the node's inbox
/// is sealed by then, or its driver died and the supervisor drops what it queued.
struct WakePort {
    tx: Sender<Event>,
    /// The row states an abort this dialect can write ([`abort_frame`]); without one a cancel is
    /// the canceller's kill, and the port says so.
    aborts: bool,
}

impl crate::inbox::DeliveryPort for WakePort {
    fn wake(&self) {
        let _ = self.tx.send(Event::Wake);
    }

    fn abort(&self) -> bool {
        self.aborts && self.tx.send(Event::Abort).is_ok()
    }
}

/// `MessageDelivered.via` for a message written while its turn ran, and for one written as the
/// node's next turn.
pub const VIA_MID_TURN: &str = "stream-json:mid-turn";
pub const VIA_NEXT_TURN: &str = "stream-json:next-turn";
/// The same two, for a message written on a row's JSONL command channel.
pub const VIA_JSONL_MID_TURN: &str = "jsonl-rpc:mid-turn";
pub const VIA_JSONL_NEXT_TURN: &str = "jsonl-rpc:next-turn";

/// The frame that ends this node's running turn early and the grace it gets to close — only where
/// the row's headless verb is [`AbortVerb::Channel`] **and** the dialect has the frame. A row whose
/// verb is `None` is killed at its bound, however its dialect could have been asked.
fn abort_frame(spec: &DuplexSpec<'_>) -> Option<(String, StdDuration)> {
    match spec.abort {
        AbortVerb::Channel { grace_ms, .. } => spec
            .dialect
            .abort()
            .map(|frame| (frame, StdDuration::from_millis(u64::from(grace_ms)))),
        AbortVerb::Keys { .. } | AbortVerb::None { .. } => None,
    }
}

/// **How long after a `result` the driver watches for a turn the node queued itself.** S31
/// (`p0a/b`, `p0a/b2`): a frame written mid-turn while the turn's *last* request is in flight is not
/// folded but run as the next turn, with a fresh `system/init` and its own `result`; nothing on the
/// stream says which of the two a write became until that `system/init` arrives or does not. It
/// follows the `result` at once when it comes (claude's queue is in-process), so this is margin,
/// spent only after a turn that had a mid-turn write. Not the correctness oracle: a turn that
/// starts later still has its frames recorded after stdin closes (`run_duplex`'s tail).
const FOLD_SETTLE: StdDuration = StdDuration::from_millis(1500);

/// Read frames until the node answers marion's `initialize` control request. `false` means stdout
/// ended first.
fn await_initialize(
    rx: &Receiver<Event>,
    spec: &DuplexSpec<'_>,
    outcome: &mut DuplexOutcome,
) -> bool {
    loop {
        match rx.recv() {
            Ok(Event::Line(line)) => {
                let Some(frame) = record_line(spec, outcome, &line) else {
                    continue;
                };
                let done = spec.dialect.is_handshake_reply(&frame, &spec.init_id);
                outcome.transcript.push(frame);
                if done {
                    return true;
                }
            }
            Ok(Event::Wake | Event::Abort) => {}
            Ok(Event::Eof) | Err(_) => return false,
        }
    }
}

/// What one line said about the node's turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// Anything else.
    Other,
    /// `system`/`init`: claude opens every turn with one (S31 `p0a/out/a`).
    TurnStarted,
    /// `result`: the turn is over.
    TurnEnded,
}

/// Record one line, answer it if it is a `control_request`, and say what it meant for the turn.
fn handle_line(
    stdin: &mut std::process::ChildStdin,
    spec: &DuplexSpec<'_>,
    outcome: &mut DuplexOutcome,
    line: &str,
) -> std::io::Result<Seen> {
    let Some(frame) = record_line(spec, outcome, line) else {
        return Ok(Seen::Other);
    };
    if spec.dialect == Dialect::StreamJson {
        answer_control_request(stdin, spec, &frame, outcome)?;
    }
    let seen = spec.dialect.seen(&frame);
    outcome.transcript.push(frame);
    Ok(seen)
}

/// Write a taken message as a user frame and journal how it went. `false` when the node's stdin
/// is gone — the message is dropped by name and the node's own exit says why.
fn deliver(
    stdin: &mut std::process::ChildStdin,
    spec: &DuplexSpec<'_>,
    feed: &crate::inbox::TurnFeed,
    msg: &crate::inbox::Message,
    mid_turn: bool,
) -> bool {
    let via = spec.dialect.via(mid_turn);
    let frame = spec.dialect.turn(&crate::inbox::render(msg), mid_turn);
    let written = writeln!(stdin, "{frame}").and_then(|()| stdin.flush());
    match written {
        Ok(()) => {
            feed.source.delivered(&msg.id, via);
            true
        }
        Err(e) => {
            feed.source
                .dropped(&msg.id, &format!("the node's stdin closed: {e}"));
            false
        }
    }
}

/// Whether the node has reported, memoized in `memo` as (answer, stdout length read).
fn concluded_by_report(
    feed: &crate::inbox::TurnFeed,
    outcome: &DuplexOutcome,
    memo: &mut (bool, usize),
) -> bool {
    if !memo.0 && memo.1 != outcome.stdout.len() {
        *memo = (feed.reported(&outcome.stdout), outcome.stdout.len());
    }
    memo.0
}

/// **Where [`drive`] is in the node's turns** — one value, moved only by `drive`'s loop. The
/// session's end (an `Ok` return) and the abort of a running turn ([`abort_turn`]) are where the
/// loop leaves, not phases it stays in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnPhase {
    /// A turn is running. `folded`: a message was written into it, which the node may yet run as
    /// a turn of its own after this one's end ([`FOLD_SETTLE`]).
    InTurn { folded: bool },
    /// The turn that took a mid-turn write has ended; watching until `until` for the turn the node
    /// queued from it. The only phase with a timer of its own.
    Settling { until: Instant },
    /// Between turns: the inbox decides the next one.
    Boundary,
    /// The inbox is empty but owed a background child's end: waiting for its wake, a turn the node
    /// starts itself, or the wall clock.
    Held,
}

/// Drive the node from its first turn to its last, answering every inbound `control_request` on
/// the way.
///
/// Without a feed that is one turn: frames until the `result`. With one, each `result` is a
/// boundary where the next queued message is written as the next turn; an empty inbox that is
/// still owed a background child's end is waited on (bounded by the wall clock's watchdog, whose
/// kill ends stdout); and an empty inbox that seals ends the session. On a folding row a message
/// queued mid-turn is written at once. A child's turn that ended without a report is asked once
/// for it before the inbox may seal ([`crate::inbox::TurnFeed::boundary`]).
///
/// The phases and every move between them are [`TurnPhase`]'s, all in this one loop.
fn drive(
    rx: &Receiver<Event>,
    stdin: &mut std::process::ChildStdin,
    spec: &DuplexSpec<'_>,
    abort_at: Option<Instant>,
    outcome: &mut DuplexOutcome,
) -> std::io::Result<()> {
    let feed = spec.turns.as_ref();
    let folds = feed.is_some_and(crate::inbox::TurnFeed::folds);
    // Whether the node's stream holds its report, and how much of it that was read over: a held
    // boundary re-reads only a stream that grew, and a report once made stays made.
    let mut concluded = (false, 0);
    let mut phase = TurnPhase::InTurn { folded: false };
    // The running turn's standing toward the report: its wait runs to the grace once it reported.
    let mut after = crate::inbox::AfterReport::Unreported;
    loop {
        phase = match phase {
            TurnPhase::InTurn { folded } => {
                let Some(event) = next_before(rx, after.bound_of(abort_at)) else {
                    // The grace, or the clock: the turn is ended the same way either way.
                    after = after.expired(abort_at);
                    outcome.after_report = after;
                    outcome.timed_out = !after.spent();
                    return abort_turn(rx, stdin, spec, outcome);
                };
                match event {
                    Event::Line(line) => {
                        let seen = handle_line(stdin, spec, outcome, &line)?;
                        if outcome.stopped.is_some() {
                            return Ok(());
                        }
                        if let Some(feed) = feed {
                            after = feed.after_line(after, &line, || {
                                let turn = outcome.stdout.get(outcome.last_turn_at..);
                                turn.unwrap_or_default().to_string()
                            });
                            outcome.reported_at = after.reported_at().or(outcome.reported_at);
                        }
                        match seen {
                            Seen::TurnEnded if folded => TurnPhase::Settling {
                                until: Instant::now() + FOLD_SETTLE,
                            },
                            Seen::TurnEnded => TurnPhase::Boundary,
                            // Recorded and answered; the turn runs on.
                            Seen::TurnStarted | Seen::Other => TurnPhase::InTurn { folded },
                        }
                    }
                    Event::Wake => {
                        let mut folded = folded;
                        if let Some(feed) = feed.filter(|_| folds) {
                            while let Some(msg) = feed.source.take_next() {
                                if !deliver(stdin, spec, feed, &msg, true) {
                                    return Ok(());
                                }
                                outcome.last_turn_at = outcome.stdout.len();
                                folded = true;
                            }
                        }
                        // A queueing row's message waits for the boundary.
                        TurnPhase::InTurn { folded }
                    }
                    // A cancel: end the turn by the row's abort; closing stdin then ends the session.
                    Event::Abort => return abort_turn(rx, stdin, spec, outcome),
                    Event::Eof => return Ok(()),
                }
            }
            TurnPhase::Settling { until } => {
                match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(Event::Line(line)) => {
                        match handle_line(stdin, spec, outcome, &line)? {
                            Seen::TurnStarted => TurnPhase::InTurn { folded: false },
                            // Not a turn of its own (yet): the window runs on to its end.
                            Seen::TurnEnded | Seen::Other => TurnPhase::Settling { until },
                        }
                    }
                    // Still queued; the boundary after the window takes it.
                    Ok(Event::Wake) => TurnPhase::Settling { until },
                    // Cancelled between turns: there is no turn to abort, and closing stdin ends
                    // the session.
                    Ok(Event::Abort) => return Ok(()),
                    Err(RecvTimeoutError::Timeout) => TurnPhase::Boundary,
                    Ok(Event::Eof) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
            TurnPhase::Boundary => {
                let Some(feed) = feed else {
                    return Ok(());
                };
                // The shared rule, §7.6's grace turn included (`TurnFeed::boundary`).
                let time_left = abort_at.is_none_or(|at| Instant::now() < at);
                let since = outcome
                    .stdout
                    .get(outcome.last_turn_at..)
                    .unwrap_or_default();
                let decided = feed.boundary(
                    None,
                    feed.report_of(since),
                    time_left,
                    Descendants::AfterSession,
                    || concluded_by_report(feed, outcome, &mut concluded),
                );
                match decided {
                    Boundary::Deliver(msg) | Boundary::AskForReport(msg) => {
                        if !deliver(stdin, spec, feed, &msg, false) {
                            return Ok(());
                        }
                        outcome.last_turn_at = outcome.stdout.len();
                        after = crate::inbox::AfterReport::Unreported;
                        TurnPhase::InTurn { folded: false }
                    }
                    Boundary::Hold => TurnPhase::Held,
                    // Idle at the clock with a turn waiting: no turn to abort, and closing stdin
                    // ends the session.
                    Boundary::Expired => {
                        outcome.timed_out = true;
                        return Ok(());
                    }
                    Boundary::End => return Ok(()),
                }
            }
            TurnPhase::Held => match next_before(rx, abort_at) {
                // A turn the node queued itself, starting late.
                Some(Event::Line(line)) => match handle_line(stdin, spec, outcome, &line)? {
                    Seen::TurnStarted => TurnPhase::InTurn { folded: false },
                    // Recorded; the boundary looks again.
                    Seen::TurnEnded | Seen::Other => TurnPhase::Boundary,
                },
                // Something reached the inbox (a message, a settled debt): the boundary looks.
                Some(Event::Wake) => TurnPhase::Boundary,
                Some(Event::Eof | Event::Abort) => return Ok(()),
                // The clock ran out while the node was idle and held: there is no turn to abort,
                // and closing stdin ends the session.
                None => {
                    outcome.timed_out = true;
                    return Ok(());
                }
            },
        };
    }
}

/// The next event, or `None` once `abort_at` has passed — never, with no bound. A closed channel is
/// the node's end of stdout.
fn next_before(rx: &Receiver<Event>, abort_at: Option<Instant>) -> Option<Event> {
    match abort_at {
        None => Some(rx.recv().unwrap_or(Event::Eof)),
        Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Event::Eof),
        },
    }
}

/// **The wall clock expired mid-turn on a row that aborts**: write the abort, then read until the
/// node closes the turn or the row's grace passes. The caller then closes stdin, which ends the
/// session; the watchdog's kill, one grace after the bound, is the backstop for a node that
/// ignores both.
fn abort_turn(
    rx: &Receiver<Event>,
    stdin: &mut std::process::ChildStdin,
    spec: &DuplexSpec<'_>,
    outcome: &mut DuplexOutcome,
) -> std::io::Result<()> {
    let Some((abort, grace)) = abort_frame(spec) else {
        return Ok(());
    };
    if writeln!(stdin, "{abort}")
        .and_then(|()| stdin.flush())
        .is_err()
    {
        return Ok(());
    }
    let until = Instant::now() + grace;
    loop {
        match next_before(rx, Some(until)) {
            Some(Event::Line(line)) => {
                if handle_line(stdin, spec, outcome, &line)? == Seen::TurnEnded {
                    return Ok(());
                }
            }
            Some(Event::Wake | Event::Abort) => {}
            Some(Event::Eof) | None => return Ok(()),
        }
    }
}

/// Answer `frame` if it is a `control_request`, at once: `can_use_tool` is denied with marion's
/// reason, and every other kind is refused by name, because §5.2 says each of them expects a
/// `control_response` and one that never arrives stalls the node until its wall clock kills it.
/// Any other frame is left alone.
fn answer_control_request(
    stdin: &mut std::process::ChildStdin,
    spec: &DuplexSpec<'_>,
    frame: &Value,
    outcome: &mut DuplexOutcome,
) -> std::io::Result<()> {
    if let Some((request_id, tool)) = can_use_tool_request(frame) {
        // A rule's refusal where one decides the ask; otherwise nobody to ask. Either way the
        // denial goes out now and the node proceeds: waiting could produce no answer.
        let reason = decided_permission(spec.depth, &tool).unwrap_or(NO_ANSWERER);
        writeln!(stdin, "{}", deny_response(&request_id, reason))?;
        stdin.flush()?;
        outcome.denied_permissions.push(tool);
    } else if let Some((request_id, subtype)) = unanswerable_control_request(frame) {
        // **Answered, not dropped.** See [`unsupported_request_response`]: a `control_request`
        // marion leaves unanswered stalls the node until its wall clock kills it.
        writeln!(
            stdin,
            "{}",
            unsupported_request_response(&request_id, &subtype)
        )?;
        stdin.flush()?;
        outcome.unanswered_control_requests.push(subtype);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_core::agent_type::builtin;
    use marion_core::harness::Harness;
    use marion_harness::adapter_for;
    use marion_testsupport::scratch;

    /// **The routing rule, asserted the way §3.4 requires it to be written.** Not one arm of this
    /// matches on a harness name: the expectation is derived from the adapter's own
    /// `ExecutionSurfaces`, so a fifth harness gets the right path by declaring its surfaces and
    /// this test keeps passing without being edited.
    ///
    /// It covers **both** axes at once, which is the point of there being one derivation: the same
    /// answer routes `marion run <type>` and `run_spawn`.
    #[test]
    fn every_harness_routes_to_the_path_its_surfaces_select_and_not_to_one_named_for_it() {
        for h in Harness::ALL {
            let surfaces = adapter_for(h).unwrap().surfaces();
            let expected = match surfaces.control {
                ControlTransport::Typed(TypedKind::Acp) => Some(LaunchPath::Acp),
                ControlTransport::Typed(TypedKind::AppServer) => Some(LaunchPath::AppServer),
                ControlTransport::Typed(_) => Some(LaunchPath::Duplex),
                ControlTransport::LaunchOnly => Some(LaunchPath::LaunchOnly),
                ControlTransport::TerminalInput => Some(LaunchPath::Terminal),
            };
            assert_eq!(launch_path(&surfaces), expected, "{h}");
            // And the derivation agrees with §3.4's plane table it has to agree with: a typed
            // control plane is exactly a node on one of the **two** driven paths.
            //
            // This used to read `== Duplex`, which was the same claim only while `stream-json` was
            // the one typed protocol. Widening it to the set is not a weakening: `LaunchOnly` and
            // `Terminal` are still required to be *outside* it, which is the direction the
            // assertion was written to catch — a node with a control plane driven as if it had
            // none is the toolless first turn that put this test here.
            assert_eq!(
                matches!(
                    launch_path(&surfaces),
                    Some(LaunchPath::Duplex | LaunchPath::Acp | LaunchPath::AppServer)
                ),
                surfaces.has_typed_control_plane(),
                "{h}: the launch path and the plane derivation must read the same axis"
            );
        }
    }

    /// Every built-in, landing where its harness's measured surface puts it — stated for
    /// **children**, which is the axis that was wrong: `run_spawn` drove all four as `LaunchOnly`,
    /// and claude-code is not one, so its turn went out toolless and it exited 0 having called
    /// nothing. Separate from the rule above because *which* built-in is on which path is a fact
    /// about today's harnesses, and a regression that flipped one would otherwise be invisible.
    ///
    /// Driven off `builtin_names()` rather than a list written here, so a type added later cannot
    /// be omitted from the sweep — it lands in the vector below and has to be ruled on. The path
    /// is asked of `adapter_for`, deliberately: it is a question about *surfaces*, which the ACP
    /// protocol row answers without being bound to an agent.
    #[test]
    fn the_builtin_agent_types_land_on_the_paths_their_harnesses_afford() {
        let got: Vec<(&str, Option<LaunchPath>)> = marion_core::agent_type::builtin_names()
            .iter()
            .map(|n| {
                let h = builtin(n).expect("built-in resolves").harness;
                (*n, launch_path(&adapter_for(h).unwrap().surfaces()))
            })
            .collect();
        assert_eq!(
            got,
            vec![
                // The ACP built-ins, every one on the second typed path it exists for.
                ("acp-claude-acp", Some(LaunchPath::Acp)),
                ("acp-codex-acp", Some(LaunchPath::Acp)),
                ("acp-copilot", Some(LaunchPath::Acp)),
                ("acp-fast-agent", Some(LaunchPath::Acp)),
                ("acp-goose", Some(LaunchPath::Acp)),
                ("acp-kilo", Some(LaunchPath::Acp)),
                ("acp-opencode", Some(LaunchPath::Acp)),
                ("acp-qwen", Some(LaunchPath::Acp)),
                ("acp-vibe", Some(LaunchPath::Acp)),
                ("acp-vtcode", Some(LaunchPath::Acp)),
                ("claude", Some(LaunchPath::Duplex)),
                ("claude-orchestrator", Some(LaunchPath::Duplex)),
                ("codex", Some(LaunchPath::AppServer)),
                ("opencode", Some(LaunchPath::LaunchOnly)),
                ("copilot", Some(LaunchPath::LaunchOnly)),
                ("copilot-orchestrator", Some(LaunchPath::LaunchOnly)),
                ("goose", Some(LaunchPath::LaunchOnly)),
                ("goose-orchestrator", Some(LaunchPath::LaunchOnly)),
                ("cline", Some(LaunchPath::LaunchOnly)),
                ("qwen", Some(LaunchPath::LaunchOnly)),
                ("qwen-orchestrator", Some(LaunchPath::LaunchOnly)),
                ("agy", Some(LaunchPath::LaunchOnly)),
                ("agy-orchestrator", Some(LaunchPath::LaunchOnly)),
                // pi's JSONL command channel runs on the typed-turn loop (`Dialect::Jsonl`).
                ("pi", Some(LaunchPath::Duplex)),
                ("pi-orchestrator", Some(LaunchPath::Duplex)),
            ]
        );
    }

    /// The two arms of the frame loop are disjoint, and the unknown arm reads only the two fields
    /// §5.2 makes normative for the inbound direction.
    #[test]
    fn an_inbound_control_request_marion_cannot_serve_is_recognised_and_can_use_tool_is_not() {
        let dialog: Value = serde_json::from_str(
            r#"{"type":"control_request","request_id":"d-1","request":{"subtype":"request_user_dialog"}}"#,
        )
        .unwrap();
        assert_eq!(
            unanswerable_control_request(&dialog),
            Some(("d-1".to_string(), "request_user_dialog".to_string()))
        );
        // The kind marion *does* answer must never fall into the generic arm.
        let ask: Value = serde_json::from_str(
            r#"{"type":"control_request","request_id":"<UUID-4>","request":{"subtype":"can_use_tool","tool_name":"Bash"}}"#,
        )
        .unwrap();
        assert_eq!(unanswerable_control_request(&ask), None);
        // Nor may an *outbound* reply or a cancel be mistaken for a request to answer.
        let reply: Value = serde_json::from_str(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"a","response":{}}}"#,
        )
        .unwrap();
        assert_eq!(unanswerable_control_request(&reply), None);
        let cancel: Value =
            serde_json::from_str(r#"{"type":"control_cancel_request","request_id":"d-1"}"#)
                .unwrap();
        assert_eq!(unanswerable_control_request(&cancel), None);
        // A frame with no top-level `request_id` cannot be answered or cancelled (§5.2), so it is
        // left alone rather than answered against an invented id.
        let anonymous: Value =
            serde_json::from_str(r#"{"type":"control_request","request":{"subtype":"hook"}}"#)
                .unwrap();
        assert_eq!(unanswerable_control_request(&anonymous), None);
    }

    /// The envelope of the generic answer. `error`, not `success`: marion produced no answer, and a
    /// `success` must carry a payload whose shape is specific to a subtype marion has never seen.
    #[test]
    fn the_generic_answer_is_an_error_subtype_naming_the_kind_and_correlating_on_the_request_id() {
        let v: Value =
            serde_json::from_str(&unsupported_request_response("d-1", "request_user_dialog"))
                .unwrap();
        assert_eq!(v["type"], "control_response");
        assert_eq!(v["response"]["request_id"], "d-1");
        assert_eq!(v["response"]["subtype"], "error");
        assert!(v["response"]["response"].is_null(), "no invented payload");
        let msg = v["response"]["error"].as_str().unwrap();
        assert!(msg.contains("request_user_dialog"), "{msg}");
        assert!(msg.contains("does not implement"), "{msg}");
        assert!(!msg.contains('§'), "{msg}");
        // A subtype-less request still gets an answer, since the hang is what matters.
        let v: Value = serde_json::from_str(&unsupported_request_response("d-2", "")).unwrap();
        assert_eq!(v["response"]["request_id"], "d-2");
        assert_eq!(v["response"]["subtype"], "error");
    }

    /// **The hang.** A node emits a `control_request` of a kind marion does not implement and then
    /// blocks on stdin, exactly as §5.2 says the CLI does. The node is driven with **no wall
    /// clock**, so nothing but marion's answer can end the wait: a dropped request would hang the
    /// run outright, and on a bounded node it would spend the whole bound and end `TimedOut`.
    ///
    /// The stub carries its own 10 s self-destruct so a regression **fails** rather than wedging
    /// the suite, and the elapsed assertion is what distinguishes the two: answered is immediate,
    /// unanswered is the self-destruct.
    #[test]
    fn an_unknown_inbound_control_request_is_answered_promptly_and_an_unbounded_node_does_not_hang()
    {
        let dir = scratch("duplex-unknown");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let answer = dir.join("answer.jsonl");
        // Answer `initialize`, take the prompt, then ask something marion has no implementation
        // for and **block on stdin for the reply**. The reply is written out for inspection; with
        // no reply the shell sits in `read` until its own watchdog kills it.
        let script = format!(
            r#"( sleep 10; kill -9 $$ ) 2>/dev/null &
read init
printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"marion-init-test","response":{{}}}}}}\n'
read user
printf '{{"type":"control_request","request_id":"dialog-1","request":{{"subtype":"request_user_dialog"}}}}\n'
read reply
printf '%s\n' "$reply" > '{}'
printf '{{"type":"result","subtype":"success"}}\n'"#,
            answer.display()
        );
        let started = Instant::now();
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &DuplexSpec {
                ready_file: &marker,
                prompt: "do the task",
                init_id: "marion-init-test".into(),
                mcp_ready_timeout: StdDuration::from_secs(5),
                depth: crate::depth::ROOT_DEPTH,
                // No wall clock, so nothing here can rescue a dropped request. That is the whole
                // point of the test.
                wall_clock: None,
                sink: None,
                on_started: None,
                turns: None,
                stop_on: None,
                dialect: Dialect::StreamJson,
                abort: AbortVerb::None { note: "test" },
            },
        )
        .expect("the run returns");
        let elapsed = started.elapsed();
        let written = std::fs::read_to_string(&answer).unwrap_or_default();
        assert!(
            !written.trim().is_empty(),
            "marion dropped an inbound control_request instead of answering it: the node waited \
             for a control_response that never came ({elapsed:?})"
        );
        let reply: Value = serde_json::from_str(written.trim()).expect("the answer is a frame");
        assert_eq!(reply["type"], "control_response");
        assert_eq!(
            reply["response"]["request_id"], "dialog-1",
            "the answer must correlate to the request that was asked"
        );
        assert_eq!(reply["response"]["subtype"], "error");
        assert!(
            elapsed < StdDuration::from_secs(5),
            "the node did not proceed promptly: {elapsed:?}"
        );
        assert!(
            out.transcript
                .iter()
                .any(|f| f.get("type").and_then(Value::as_str) == Some("result")),
            "the node reached its terminal frame"
        );
        assert_eq!(out.unanswered_control_requests, vec!["request_user_dialog"]);
        // Refused by name, not counted as a permission marion denied.
        assert!(out.denied_permissions.is_empty());
    }

    /// A node that asks permission for one tool, hands back marion's answer, and finishes.
    ///
    /// The ask carries the three fields S9 measured as common to every `can_use_tool` 2.1.220
    /// emits, and nothing else: what marion reads is what a real one would have carried.
    fn permission_asking_node(marker: &Path, tool: &str, answer: &Path) -> String {
        std::fs::write(marker, b"ready\n").unwrap();
        format!(
            r#"( sleep 30; kill -9 $$ ) 2>/dev/null &
read init
printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"marion-init-test","response":{{}}}}}}\n'
read user
printf '{{"type":"control_request","request_id":"ask-1","request":{{"subtype":"can_use_tool","tool_name":"{tool}"}}}}\n'
read reply
printf '%s\n' "$reply" > '{answer}'
printf '{{"type":"result","subtype":"success"}}\n'"#,
            answer = answer.display()
        )
    }

    /// The `response.message` of the denial marion wrote, or a panic naming what it wrote instead.
    fn denial_message(answer: &Path) -> String {
        let written = std::fs::read_to_string(answer).unwrap_or_default();
        let reply: Value = serde_json::from_str(written.trim())
            .unwrap_or_else(|e| panic!("marion never answered the permission ask ({e})"));
        assert_eq!(reply["response"]["request_id"], "ask-1");
        assert_eq!(
            reply["response"]["response"]["behavior"], "deny",
            "marion denies; the question here is only how long it takes and what it says: {reply}"
        );
        reply["response"]["response"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// "At once", as the pair of tests below asserts it: far inside the stub's own 30 s
    /// self-destruct, and far outside anything a deliberate wait would take.
    const AT_ONCE: StdDuration = StdDuration::from_secs(5);

    /// A root's wall clock, as `root::launch_duplex` passes one: long enough that neither test
    /// below comes near it, so a denial that waited for it would fail [`AT_ONCE`] rather than pass.
    const ROOT_WALL_CLOCK: StdDuration = StdDuration::from_secs(60);

    /// **An ask a rule decides is denied in that rule's terms.**
    ///
    /// §5.4: `report` is self-only and only on a node that has a contract — *"rejected on a root"*.
    /// A root's `report` therefore has a known answer that depends on nothing but which node is
    /// calling, and the node must be told that answer, not that marion had nobody to ask. Both
    /// halves are asserted: the answer is immediate **and** it says why.
    #[test]
    fn a_roots_report_is_denied_at_once_in_5_4s_terms() {
        let dir = scratch("duplex-decidable");
        let marker = dir.join("mcp-ready");
        let answer = dir.join("answer.jsonl");
        // The harness's own spelling of marion's verb, from the adapter that owns that mapping.
        let tool = adapter_for(Harness::ClaudeCode)
            .expect("claude has an adapter")
            .marion_tool_name("report");
        let started = Instant::now();
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &permission_asking_node(&marker, &tool, &answer)]),
            &DuplexSpec {
                ready_file: &marker,
                prompt: "do the task",
                init_id: "marion-init-test".into(),
                mcp_ready_timeout: StdDuration::from_secs(5),
                depth: crate::depth::ROOT_DEPTH,
                wall_clock: Some(ROOT_WALL_CLOCK),
                sink: None,
                on_started: None,
                turns: None,
                stop_on: None,
                dialect: Dialect::StreamJson,
                abort: AbortVerb::None { note: "test" },
            },
        )
        .expect("the run returns");
        let elapsed = started.elapsed();
        let message = denial_message(&answer);

        assert!(
            elapsed < AT_ONCE,
            "a rule decided this ask before it arrived, so nothing was worth waiting for \
             ({elapsed:?})"
        );
        for needle in ["self only", "contract", "root"] {
            assert!(
                message.contains(needle),
                "the denial must give §5.4's reason ({needle:?} missing), not blame a missing \
                 answerer for a rule marion decided: {message}"
            );
        }
        assert_ne!(
            message, NO_ANSWERER,
            "a rule decided this ask; blaming a missing answerer would be a false diagnosis"
        );
        assert!(!out.timed_out, "the wall clock was not what ended this ask");
        assert_eq!(out.denied_permissions, vec![tool]);
        assert!(
            out.transcript
                .iter()
                .any(|f| f.get("type").and_then(Value::as_str) == Some("result")),
            "§9: a denied node proceeds — it is not killed"
        );
    }

    /// **And an ask nobody can answer is denied at once too**, on a root exactly as on a child.
    ///
    /// A built-in `Bash` call is such an ask — no rule in §5.4 decides it, and only an operator
    /// could. marion has no permission answerer, so holding the ask could produce nothing: it used
    /// to be held for the root's whole bound (900 s by default) and then denied anyway. Now it is
    /// denied the moment it arrives, the node proceeds, and the root's wall clock is left untouched
    /// for the node's own work.
    #[test]
    fn an_ask_marion_cannot_answer_is_denied_at_once_and_the_node_proceeds() {
        let dir = scratch("duplex-undecidable");
        let marker = dir.join("mcp-ready");
        let answer = dir.join("answer.jsonl");
        let started = Instant::now();
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &permission_asking_node(&marker, "Bash", &answer)]),
            &DuplexSpec {
                ready_file: &marker,
                prompt: "do the task",
                init_id: "marion-init-test".into(),
                mcp_ready_timeout: StdDuration::from_secs(5),
                depth: crate::depth::ROOT_DEPTH,
                wall_clock: Some(ROOT_WALL_CLOCK),
                sink: None,
                on_started: None,
                turns: None,
                stop_on: None,
                dialect: Dialect::StreamJson,
                abort: AbortVerb::None { note: "test" },
            },
        )
        .expect("the run returns");
        let elapsed = started.elapsed();
        let message = denial_message(&answer);
        assert!(
            elapsed < AT_ONCE,
            "an ask nobody can answer must not be held: waiting produces no answer ({elapsed:?})"
        );
        assert_eq!(
            message, NO_ANSWERER,
            "and the reason is the honest one for this kind of ask"
        );
        assert!(
            !out.timed_out,
            "the ask did not spend the root's wall clock"
        );
        assert_eq!(out.denied_permissions, vec!["Bash".to_string()]);
        assert!(
            out.transcript
                .iter()
                .any(|f| f.get("type").and_then(Value::as_str) == Some("result")),
            "§9: a denied node proceeds — it is not killed"
        );
    }

    /// Set on the re-executed copy of this test binary that actually drives a child. See
    /// [`a_child_run_writes_not_one_byte_of_the_nodes_stream_to_marions_own_stdout`].
    const CHILD_STDOUT_PROBE: &str = "MARION_DUPLEX_CHILD_STDOUT_PROBE";
    /// A string the stub node says on stdout and marion must never repeat on its own.
    const SENTINEL: &str = "sentinel-4f1a-the-node-said-this";

    /// A node whose stream contains the sentinel in a frame, in a non-JSON line, and in a tool call.
    fn sentinel_node(marker: &Path) -> String {
        std::fs::write(marker, b"ready\n").unwrap();
        format!(
            r#"read init
printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"marion-init-probe","response":{{}}}}}}\n'
read user
printf '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{SENTINEL}"}}]}}}}\n'
printf 'this line is not json at all: {SENTINEL}\n'
printf '{{"type":"result","subtype":"success","result":"{SENTINEL}"}}\n'"#
        )
    }

    fn drive_sentinel_node(spec_sink: Option<StreamSink<'_>>, marker: &Path) -> DuplexOutcome {
        run_duplex(
            SysCommand::new("sh").args(["-c", &sentinel_node(marker)]),
            &DuplexSpec {
                ready_file: marker,
                prompt: "do the task",
                init_id: "marion-init-probe".into(),
                mcp_ready_timeout: StdDuration::from_secs(5),
                depth: crate::depth::ROOT_DEPTH + 1,
                // A **child**: bounded, exactly as `run_spawn` bounds one.
                wall_clock: Some(StdDuration::from_secs(30)),
                sink: spec_sink,
                on_started: None,
                turns: None,
                stop_on: None,
                dialect: Dialect::StreamJson,
                abort: AbortVerb::None { note: "test" },
            },
        )
        .expect("the run returns")
    }

    /// **The load-bearing test of the streaming change.** A child is driven from inside
    /// `marion-supervisor`, whose stdout *is* the stdio MCP stream the root harness parses — so a
    /// driver that prints a frame as it reads it does not merely produce noise, it injects
    /// non-JSON-RPC bytes into a protocol marion itself is speaking, and the root's tool calls stop
    /// working for a reason nothing reports.
    ///
    /// It cannot be asserted in-process: libtest captures `println!` from the test thread, so an
    /// in-process check would pass against a driver that prints unconditionally. So the driver runs
    /// in a **re-executed copy of this test binary** with `--nocapture`, where a stray write reaches
    /// a real pipe, and the parent asserts the sentinel the node said is nowhere in it.
    ///
    /// Mutation check (2026-08-05): with `sink` ignored and the frame `println!`ed unconditionally
    /// in `record`, this fails —
    /// *"marion echoed a child node's stream onto its own stdout"* — and passes as written.
    #[test]
    fn a_child_run_writes_not_one_byte_of_the_nodes_stream_to_marions_own_stdout() {
        if std::env::var(CHILD_STDOUT_PROBE).is_ok() {
            // The re-executed copy: drive a child with no sink and say nothing at all. Whatever
            // reaches this process's stdout from here on is marion's doing, not the test's.
            let dir = scratch("duplex-child-silence-probe");
            let out = drive_sentinel_node(None, &dir.join("mcp-ready"));
            // The stub must really have spoken, or the parent's assertion would hold vacuously.
            assert!(
                out.stdout.contains(SENTINEL),
                "the stub node never emitted the sentinel; the silence assertion would be vacuous"
            );
            return;
        }
        let exe = std::env::current_exe().expect("the test binary re-executes itself");
        // libtest names a test by its path without the crate segment.
        let name = format!(
            "{}::a_child_run_writes_not_one_byte_of_the_nodes_stream_to_marions_own_stdout",
            module_path!().split_once("::").expect("crate::module").1
        );
        let probe = SysCommand::new(&exe)
            .args(["--exact", "--nocapture", "--test-threads", "1", &name])
            .env(CHILD_STDOUT_PROBE, "1")
            .output()
            .expect("the probe runs");
        let stdout = String::from_utf8_lossy(&probe.stdout);
        let stderr = String::from_utf8_lossy(&probe.stderr);
        assert!(
            probe.status.success(),
            "the probe itself failed, so it proves nothing:\n{stdout}\n{stderr}"
        );
        assert!(
            !stdout.contains(SENTINEL),
            "marion echoed a child node's stream onto its own stdout — the stdio MCP stream the \
             root harness parses. Every byte there must be a JSON-RPC message marion wrote on \
             purpose.\n{stdout}"
        );
        assert!(
            !stderr.contains(SENTINEL),
            "marion echoed a child node's stream onto its own stderr; a child's output belongs in \
             its captured record, not in the supervisor's.\n{stderr}"
        );
    }

    /// The other half of the seam: with a sink, **every** line the node wrote is delivered live —
    /// frames as frames, and a line that was not JSON as itself rather than dropped. Delivery is in
    /// arrival order and happens before the run returns, which is the whole point.
    #[test]
    fn a_sink_sees_every_line_in_arrival_order_including_one_that_is_not_json() {
        let dir = scratch("duplex-sink-seam");
        let seen: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
        let sink = |e: StreamEvent<'_>| {
            seen.borrow_mut().push(match e {
                Frame(v) => format!("frame:{}", v["type"].as_str().unwrap_or("?")),
                Unparsed(s) => format!("unparsed:{s}"),
            });
        };
        use StreamEvent::{Frame, Unparsed};
        let out = drive_sentinel_node(Some(&sink), &dir.join("mcp-ready"));
        let seen = seen.into_inner();
        assert_eq!(
            seen.iter().map(String::as_str).collect::<Vec<_>>(),
            vec![
                "frame:control_response",
                "frame:assistant",
                &format!("unparsed:this line is not json at all: {SENTINEL}"),
                "frame:result",
            ],
            "the sink must see the initialize round trip and the turn, in arrival order"
        );
        // Streaming is additive: the accumulated record is untouched by the presence of a sink.
        assert_eq!(out.transcript.len(), 3);
        assert!(out.stdout.contains("not json at all"));
    }

    /// A pty-only surface takes the **third** path, and is not pushed down one of the other two.
    ///
    /// This used to assert `None` on both, on the reading that `TerminalInput` was unreachable. It
    /// is reachable now — `HarnessAdapter::pane_surfaces` returns exactly this shape for a run that
    /// asked for a pane — and the arm it reaches must be the one with no frame reader in it. The
    /// two negatives are the load-bearing half: pushing a keystroke-driven node down `Duplex` would
    /// give a headless harness a pty on stdin, which §5.2 forbids and S11 measured `claude -p`
    /// exiting 1 over.
    #[test]
    fn a_terminal_input_surface_takes_the_third_path_and_neither_of_the_other_two() {
        for s in [
            ExecutionSurfaces::opaque(),
            ExecutionSurfaces::interactive(),
        ] {
            assert_eq!(launch_path(&s), Some(LaunchPath::Terminal), "{s:?}");
            assert_ne!(launch_path(&s), Some(LaunchPath::Duplex));
            assert_ne!(launch_path(&s), Some(LaunchPath::LaunchOnly));
        }
    }

    #[test]
    fn a_user_turn_matches_the_shape_s1_recorded() {
        let v: Value = serde_json::from_str(&user_message("delegate")).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"]["role"], "user");
        assert_eq!(v["message"]["content"][0]["text"], "delegate");
        assert!(v["parent_tool_use_id"].is_null());
    }

    #[test]
    fn the_initialize_round_trip_is_matched_on_the_request_id_not_the_subtype() {
        let frame: Value = serde_json::from_str(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"a","response":{}}}"#,
        )
        .unwrap();
        assert!(is_control_response_to(&frame, "a"));
        assert!(
            !is_control_response_to(&frame, "b"),
            "another node's reply must not satisfy our wait"
        );
        let init: Value = serde_json::from_str(&initialize_request("a")).unwrap();
        assert_eq!(init["request_id"], "a");
        assert_eq!(init["request"]["subtype"], "initialize");
    }

    #[test]
    fn a_permission_ask_is_recognised_by_its_subtype_and_carries_its_request_id() {
        // Verbatim from tests/fixtures/s9/can-use-tool-deny.stdout.jsonl, recorded off a real
        // 2.1.220. The top-level request_id is load-bearing: a frame without one could be neither
        // answered nor cancelled.
        let frame: Value = serde_json::from_str(
            r#"{"type":"control_request","request_id":"<UUID-4>","request":{"subtype":"can_use_tool","tool_name":"mcp__marion__report","display_name":"Report","input":{"narrative":"s9 probe: a verb the root may not use"},"permission_suggestions":[{"type":"addRules","rules":[{"toolName":"mcp__marion__report"}],"behavior":"allow","destination":"localSettings"}],"tool_use_id":"toolu_marion_spawn_1"}}"#,
        )
        .unwrap();
        assert_eq!(
            can_use_tool_request(&frame),
            Some(("<UUID-4>".to_string(), "mcp__marion__report".to_string()))
        );
        let other: Value = serde_json::from_str(
            r#"{"type":"control_request","request_id":"r","request":{"subtype":"interrupt"}}"#,
        )
        .unwrap();
        assert!(can_use_tool_request(&other).is_none());
    }

    #[test]
    fn an_unanswerable_permission_is_denied_and_the_node_is_not_killed() {
        let v: Value = serde_json::from_str(&deny_response("req_7", "bound expired")).unwrap();
        assert_eq!(v["response"]["request_id"], "req_7");
        assert_eq!(
            v["response"]["response"]["behavior"], "deny",
            "§9: on expiry marion denies the pending permission and lets the node proceed"
        );
        // The envelope the CLI actually accepted (S9): the response's own `subtype` is `success` —
        // it reports that the *answer* was produced, not that the permission was granted. Sending
        // `subtype: "deny"` here would be a protocol error, not a denial.
        assert_eq!(v["response"]["subtype"], "success");
    }

    #[test]
    fn a_ready_marker_that_never_appears_is_a_refusal_not_a_silent_first_turn() {
        let missing = std::env::temp_dir().join(format!("marion-never-{}", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        assert!(!wait_for_ready(&missing, StdDuration::from_millis(30)));
        let e = DuplexError::McpNeverReady(StdDuration::from_millis(30), missing);
        assert!(e.to_string().contains("without marion's tools"));
        assert!(e.to_string().contains("refused"));
    }

    /// The marker lives **inside a [`temp`] dir**, exactly as the gate test below already puts its
    /// own there, rather than beside one in the system temp root with a `remove_file` at the end.
    ///
    /// That trailing call cleaned up only the passing run: a failing assertion unwinds straight
    /// past it, so the marker survived on precisely the runs a developer re-runs — the same
    /// asymmetry cb6ab2e removed from `temp` itself, one file at a time instead of one dir. The
    /// guard already exists and already covers a file placed under it, so this needs no second
    /// guard type; it needs the marker to be somewhere something owns.
    ///
    /// `dir` is bound for the whole test on purpose. `scratch("duplex-ready").join(…)` would drop the guard
    /// at the end of that statement and delete the directory out from under `wait_for_ready`.
    #[test]
    fn a_marker_written_after_the_wait_begins_is_still_seen() {
        let dir = scratch("duplex-ready");
        let path = dir.join("mcp-ready");
        let p = path.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(StdDuration::from_millis(50));
            std::fs::write(&p, b"").unwrap();
        });
        assert!(wait_for_ready(&path, StdDuration::from_secs(5)));
        // Joined before the guard drops, so the writing thread cannot still be holding a path
        // inside a directory this test has already removed.
        h.join().unwrap();
    }

    /// **A node that dies during startup ends the readiness wait at once**, with its exit and its
    /// last words, instead of the whole bound and a "never fetched" that hides why (live, codex: a
    /// child that exited at launch was held 30 s and recorded as never ready, its stderr dropped).
    #[test]
    fn a_node_that_exits_before_its_marker_is_refused_at_once_with_its_exit_and_stderr() {
        let dir = scratch("duplex-died-before-ready");
        let marker = dir.join("mcp-ready");
        let started = Instant::now();
        let err = run_duplex(
            SysCommand::new("sh").args(["-c", "echo 'error: no such model' >&2; exit 3"]),
            &DuplexSpec {
                ready_file: &marker,
                prompt: "do the task",
                init_id: "marion-init-test".into(),
                mcp_ready_timeout: StdDuration::from_secs(30),
                depth: crate::depth::ROOT_DEPTH + 1,
                wall_clock: Some(StdDuration::from_secs(60)),
                sink: None,
                on_started: None,
                turns: None,
                stop_on: None,
                dialect: Dialect::StreamJson,
                abort: AbortVerb::None { note: "test" },
            },
        )
        .expect_err("a node that died during startup is refused");
        assert!(
            started.elapsed() < StdDuration::from_secs(10),
            "the wait ended at the exit, not the bound: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(
                err,
                DuplexError::DiedBeforeReady {
                    status: ExitWords::Code(3),
                    ..
                }
            ),
            "{err}"
        );
        let said = err.to_string();
        assert!(
            said.contains("exited with code 3") && said.contains("error: no such model"),
            "{said}"
        );
    }

    #[test]
    fn a_signalled_exit_is_said_as_its_signal() {
        let status = std::process::ExitStatus::from_raw(9);
        assert_eq!(ExitWords::of(status), ExitWords::Signal(9));
        assert_eq!(ExitWords::Signal(9).to_string(), "was killed by signal 9");
    }

    /// The gate refuses **before** anything is written to the node's stdin: a marker that never
    /// lands must not become a prompt that goes out anyway.
    #[test]
    fn a_node_whose_marker_never_lands_is_killed_and_the_run_refused() {
        let dir = scratch("duplex-gate");
        let marker = dir.join("mcp-ready");
        let seen = dir.join("stdin-seen");
        // A node that echoes anything it is given. It is never given anything, because the marker
        // never appears — that is the assertion.
        let err = run_duplex(
            SysCommand::new("sh").args(["-c", &format!("cat > '{}'; sleep 30", seen.display())]),
            &DuplexSpec {
                ready_file: &marker,
                prompt: "do the task",
                init_id: "marion-init-test".into(),
                mcp_ready_timeout: StdDuration::from_millis(100),
                depth: crate::depth::ROOT_DEPTH + 1,
                wall_clock: Some(StdDuration::from_secs(10)),
                sink: None,
                on_started: None,
                turns: None,
                stop_on: None,
                dialect: Dialect::StreamJson,
                abort: AbortVerb::None { note: "test" },
            },
        )
        .expect_err("a node that never got marion's tools must be refused");
        assert!(matches!(err, DuplexError::McpNeverReady(_, _)), "{err}");
        assert!(
            !seen.exists()
                || std::fs::read_to_string(&seen)
                    .unwrap_or_default()
                    .is_empty(),
            "the prompt was written even though the gate never opened"
        );
    }

    /// The wall clock, and the group kill behind it. A node that hangs between frames must still
    /// be killed — which is why the bound is a watchdog and not a per-read deadline. **A root and a
    /// child alike** (§9: one bound, the same on every node): `marion run --timeout` on a headless
    /// claude root is this wall clock, not a budget for holding permission asks.
    #[test]
    fn a_node_that_hangs_between_frames_is_killed_on_its_wall_clock_root_or_child() {
        for depth in [crate::depth::ROOT_DEPTH, crate::depth::ROOT_DEPTH + 1] {
            let dir = scratch("duplex-hang");
            let marker = dir.join("mcp-ready");
            std::fs::write(&marker, b"ready\n").unwrap();
            // Answers the initialize round trip, then hangs forever without ever emitting `result`.
            let script = r#"read line; printf '{"type":"control_response","response":{"subtype":"success","request_id":"marion-init-test","response":{}}}\n'; sleep 600"#;
            let started = Instant::now();
            let out = run_duplex(
                SysCommand::new("sh").args(["-c", script]),
                &DuplexSpec {
                    ready_file: &marker,
                    prompt: "do the task",
                    init_id: "marion-init-test".into(),
                    mcp_ready_timeout: StdDuration::from_secs(5),
                    depth,
                    wall_clock: Some(StdDuration::from_millis(500)),
                    sink: None,
                    on_started: None,
                    turns: None,
                    stop_on: None,
                    dialect: Dialect::StreamJson,
                    abort: AbortVerb::None { note: "test" },
                },
            )
            .expect("the bounded run returns");
            assert!(
                started.elapsed() < StdDuration::from_secs(30),
                "depth {depth}: the wall clock did not fire: {:?}",
                started.elapsed()
            );
            assert!(
                out.timed_out,
                "depth {depth}: marion's own attributed kill (§6.7)"
            );
            assert_eq!(out.signal, Some(9), "depth {depth}");
        }
    }

    /// **A refused credential claude retries ends the run at once** — claude 2.1.283 retries a 401
    /// as ten `system/api_retry` frames over minutes, stdin's end does not stop it, and no retry
    /// heals the key. The driver stops at the first such frame the row reads, kills the node and
    /// says why; a 429 retry frame is not one, and the node runs on to its bound.
    #[test]
    fn a_refused_credential_the_node_retries_ends_the_run_at_once() {
        let run = |tag: &str, retry: &str| {
            let dir = scratch(tag);
            let marker = dir.join("mcp-ready");
            std::fs::write(&marker, b"ready\n").unwrap();
            let script = format!(
                "read line; printf '%s\\n' '{INIT_REPLY}'; read line; \
                 while :; do printf '%s\\n' '{retry}'; sleep 0.1; done"
            );
            let adapter =
                marion_harness::adapter::adapter_for(marion_core::harness::Harness::ClaudeCode)
                    .unwrap();
            let stop_on = |frame: &Value| adapter.auth_refusal(frame);
            let started = Instant::now();
            let out = run_duplex(
                SysCommand::new("sh").args(["-c", &script]),
                &DuplexSpec {
                    ready_file: &marker,
                    prompt: "do the task",
                    init_id: "marion-init-test".into(),
                    mcp_ready_timeout: StdDuration::from_secs(5),
                    depth: crate::depth::ROOT_DEPTH + 1,
                    wall_clock: Some(StdDuration::from_secs(3)),
                    sink: None,
                    on_started: None,
                    turns: None,
                    stop_on: Some(&stop_on),
                    dialect: Dialect::StreamJson,
                    abort: AbortVerb::None { note: "test" },
                },
            )
            .expect("the run returns");
            (out, started.elapsed())
        };
        let (out, took) = run(
            "duplex-auth-stop",
            r#"{"type":"system","subtype":"api_retry","attempt":1,"error":"authentication_failed","error_status":401,"max_retries":10}"#,
        );
        assert_eq!(
            out.stopped.as_deref(),
            Some("HTTP 401 authentication_failed")
        );
        assert!(!out.timed_out, "marion's own ending, not the wall clock");
        assert!(took < StdDuration::from_secs(3), "took {took:?}");
        let (out, _) = run(
            "duplex-limit-waits",
            r#"{"type":"system","subtype":"api_retry","attempt":1,"error":"rate_limit","error_status":429,"max_retries":10}"#,
        );
        assert_eq!(out.stopped, None);
        assert!(
            out.timed_out,
            "a rate limit is left to the harness's backoff"
        );
    }

    // ---- turn delivery (S31): the node's inbox, delivered at turn boundaries and mid-turn ----

    use crate::inbox::{BoundInbox, Inboxes, Message, Source, TurnFeed, render};
    use marion_core::contract::{AgentId, TaskId};
    use marion_core::journal::RecordKind;
    use marion_harness::spec::{MidTurn, TurnDelivery};
    use std::sync::Mutex;

    const INIT_REPLY: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"marion-init-test","response":{}}}"#;

    /// A node's inbox as the supervisor holds it, with its records captured, and the feed a driver
    /// is handed for it.
    struct Fed {
        inboxes: Arc<Inboxes>,
        log: Arc<Mutex<Vec<RecordKind>>>,
        agent: AgentId,
        feed: TurnFeed,
    }

    fn fed(mid_turn: MidTurn) -> Fed {
        let (inboxes, log) = crate::inbox::tests::recording();
        let inboxes = Arc::new(inboxes);
        let agent = AgentId("node".into());
        inboxes.open(&agent);
        let feed = TurnFeed::new(
            Arc::new(BoundInbox::new(Arc::clone(&inboxes), agent.clone())),
            TurnDelivery::TypedTurn {
                mid_turn,
                note: "t",
            },
        );
        Fed {
            inboxes,
            log,
            agent,
            feed,
        }
    }

    impl Fed {
        fn delivery(&self) -> TurnDelivery {
            TurnDelivery::TypedTurn {
                mid_turn: self.feed.mid_turn,
                note: "t",
            }
        }
        /// An operator steer, and the text the node's model must then read.
        fn steer(&self, text: &str) -> (String, String) {
            let id = self
                .inboxes
                .enqueue(&self.agent, self.delivery(), Source::Operator, text.into())
                .expect("the node's inbox is open");
            (id, self.rendered(Source::Operator, text))
        }
        fn rendered(&self, source: Source, text: &str) -> String {
            render(&Message {
                id: String::new(),
                source,
                text: text.into(),
                queued_at: std::time::SystemTime::now(),
            })
        }
        /// `(message_id, via)` of every `MessageDelivered`.
        fn delivered(&self) -> Vec<(String, String)> {
            crate::inbox::tests::records(&self.log)
                .into_iter()
                .filter_map(|r| match r {
                    RecordKind::MessageDelivered(d) => Some((d.message_id, d.via)),
                    _ => None,
                })
                .collect()
        }
        fn sealed(&self) -> bool {
            self.inboxes
                .enqueue(
                    &self.agent,
                    self.delivery(),
                    Source::Operator,
                    "late".into(),
                )
                .is_err()
        }
    }

    fn fed_spec<'a>(marker: &'a Path, feed: &TurnFeed, wall_clock: StdDuration) -> DuplexSpec<'a> {
        DuplexSpec {
            ready_file: marker,
            prompt: "do the task",
            init_id: "marion-init-test".into(),
            mcp_ready_timeout: StdDuration::from_secs(5),
            depth: 1,
            wall_clock: Some(wall_clock),
            sink: None,
            on_started: None,
            turns: Some(feed.clone()),
            stop_on: None,
            dialect: Dialect::StreamJson,
            abort: AbortVerb::None { note: "test" },
        }
    }

    /// The text of the user frame a script wrote to `path`.
    fn user_text(path: &Path) -> String {
        let line = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("the node never read a frame into {path:?}: {e}"));
        let v: Value = serde_json::from_str(line.trim()).expect("a frame");
        assert_eq!(v["type"], "user", "{v}");
        v["message"]["content"][0]["text"]
            .as_str()
            .expect("one text block")
            .to_string()
    }

    fn results(out: &DuplexOutcome) -> Vec<String> {
        out.transcript
            .iter()
            .filter(|f| f["type"] == "result")
            .map(|f| f["result"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    fn wait_for_file(path: &Path) {
        let until = Instant::now() + StdDuration::from_secs(10);
        while !path.exists() {
            assert!(Instant::now() < until, "{path:?} never appeared");
            std::thread::sleep(StdDuration::from_millis(10));
        }
    }

    /// **A message queued for a node on a queueing row is its next turn**: written after the first
    /// `result`, answered by a second, journaled as delivered — and only then, with nothing left
    /// and nothing owed, is the inbox sealed and the session ended.
    #[test]
    fn a_queued_message_is_the_nodes_next_turn_after_its_result() {
        let dir = scratch("duplex-next-turn");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (turn2, extra) = (dir.join("turn2"), dir.join("extra"));
        let fx = fed(MidTurn::Queue);
        let (id, want) = fx.steer("also check the docs");
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
read -r next
printf '%s\n' "$next" > '{turn2}'
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"two"}}\n'
read -r more && printf '%s\n' "$more" > '{extra}'
exit 0"#,
            turn2 = turn2.display(),
            extra = extra.display()
        );
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
        )
        .expect("the run returns");
        assert_eq!(user_text(&turn2), want);
        assert_eq!(
            results(&out),
            ["one", "two"],
            "the last result is the node's answer"
        );
        assert_eq!(fx.delivered(), [(id, "stream-json:next-turn".to_string())]);
        assert!(!extra.exists(), "a third turn was written");
        assert!(
            fx.sealed(),
            "the driver ended the node through take_or_seal"
        );
        assert_eq!(out.exit_code, Some(0));
    }

    /// **On a folding row a message is written into the running turn** — here while the node's
    /// request is held — and the node answers both with one `result` (S31 `p0a/b3`). The driver
    /// neither waits for a second `result` nor writes the message twice.
    #[test]
    fn a_message_for_a_folding_row_is_written_into_the_running_turn() {
        let dir = scratch("duplex-fold");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (held, folded, extra) = (dir.join("held"), dir.join("folded"), dir.join("extra"));
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"assistant","message":{{"content":[]}}}}\n'
: > '{held}'
read -r mid
printf '%s\n' "$mid" > '{folded}'
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
read -r more && printf '%s\n' "$more" > '{extra}'
exit 0"#,
            held = held.display(),
            folded = folded.display(),
            extra = extra.display()
        );
        let steer = std::thread::scope(|s| {
            let steer = s.spawn(|| {
                wait_for_file(&held);
                fx.steer("switch to plan B")
            });
            let out = run_duplex(
                SysCommand::new("sh").args(["-c", &script]),
                &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
            )
            .expect("the run returns");
            assert_eq!(results(&out), ["one"]);
            steer.join().unwrap()
        });
        let (id, want) = steer;
        assert_eq!(user_text(&folded), want, "written while the turn was held");
        assert_eq!(fx.delivered(), [(id, "stream-json:mid-turn".to_string())]);
        assert!(!extra.exists(), "the folded message was written twice");
        assert!(fx.sealed());
    }

    /// **A mid-turn write the node runs as a turn of its own is driven like one** (S31 `p0a/b`: the
    /// in-flight request was the turn's last). Its `result` is waited for with stdin still open,
    /// which the permission ask it makes proves — a closed stdin would leave it unanswered.
    #[test]
    fn a_folded_message_the_node_runs_as_its_own_turn_is_driven_to_its_result() {
        let dir = scratch("duplex-fold-own-turn");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (held, answer) = (dir.join("held"), dir.join("answer"));
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
: > '{held}'
read -r mid
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
sleep 0.2
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"control_request","request_id":"ask-1","request":{{"subtype":"can_use_tool","tool_name":"Bash"}}}}\n'
read -r reply
printf '%s\n' "$reply" > '{answer}'
printf '{{"type":"result","subtype":"success","result":"two"}}\n'
read -r more
exit 0"#,
            held = held.display(),
            answer = answer.display()
        );
        let (id, _) = std::thread::scope(|s| {
            let steer = s.spawn(|| {
                wait_for_file(&held);
                fx.steer("one more thing")
            });
            let out = run_duplex(
                SysCommand::new("sh").args(["-c", &script]),
                &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
            )
            .expect("the run returns");
            assert_eq!(results(&out), ["one", "two"]);
            steer.join().unwrap()
        });
        assert!(!denial_message_for(&answer, "ask-1").is_empty());
        assert_eq!(fx.delivered(), [(id, "stream-json:mid-turn".to_string())]);
    }

    fn denial_message_for(answer: &Path, request: &str) -> String {
        let written = std::fs::read_to_string(answer).unwrap_or_default();
        let reply: Value = serde_json::from_str(written.trim())
            .unwrap_or_else(|e| panic!("marion never answered the ask ({e}): stdin was closed"));
        assert_eq!(reply["response"]["request_id"], request);
        reply["response"]["response"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// **A node owed a background child's end is held open after its `result`**, not ended: the
    /// driver waits on its inbox, and the child's end, announced later, is the node's next turn.
    #[test]
    fn a_node_owed_a_childs_end_is_held_and_takes_it_as_its_next_turn() {
        let dir = scratch("duplex-held");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (done, turn2) = (dir.join("done"), dir.join("turn2"));
        let fx = fed(MidTurn::Fold);
        assert!(fx.inboxes.owe(&fx.agent));
        let ended = Source::ChildEnded {
            child: AgentId("child".into()),
            task_id: TaskId("t-child".into()),
            status: "completed".into(),
            agent_type: "codex".into(),
            root: false,
            relayed_for: None,
        };
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
: > '{done}'
read -r next
printf '%s\n' "$next" > '{turn2}'
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"two"}}\n'
read -r more
exit 0"#,
            done = done.display(),
            turn2 = turn2.display()
        );
        let id = std::thread::scope(|s| {
            let child = s.spawn(|| {
                wait_for_file(&done);
                // Well past the boundary: the driver has found nothing and is holding.
                std::thread::sleep(StdDuration::from_millis(300));
                fx.inboxes
                    .announce(
                        &fx.agent,
                        fx.delivery(),
                        ended.clone(),
                        "the contract".into(),
                    )
                    .expect("owed, so accepted")
            });
            let out = run_duplex(
                SysCommand::new("sh").args(["-c", &script]),
                &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
            )
            .expect("the run returns");
            assert_eq!(results(&out), ["one", "two"]);
            assert!(!out.timed_out);
            child.join().unwrap()
        });
        assert_eq!(user_text(&turn2), fx.rendered(ended, "the contract"));
        assert_eq!(fx.delivered(), [(id, "stream-json:next-turn".to_string())]);
        assert!(fx.sealed());
    }

    /// **A node that reported is not held for a child's end** (§7.6's reported-early exemption):
    /// its report concludes it, so the driver ends the session at once rather than spend its clock
    /// waiting, and the child's end goes to the nearest live ancestor instead.
    ///
    /// Mutation: drop the `concluded_by_report` guard and the node is held to its bound.
    #[test]
    fn a_node_that_reported_is_not_held_for_an_owed_childs_end() {
        let dir = scratch("duplex-reported-early");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let fx = fed(MidTurn::Queue);
        assert!(fx.inboxes.owe(&fx.agent));
        let feed = fx
            .feed
            .clone()
            .reading_reports(Arc::new(|stretch: &str| stretch.contains("REPORTED")));
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"result","subtype":"success","result":"REPORTED"}}\n'
read -r next
exit 0"#
        );
        let started = Instant::now();
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &fed_spec(&marker, &feed, StdDuration::from_secs(15)),
        )
        .expect("the run returns");
        assert!(!out.timed_out, "a reported node is not held to its bound");
        assert!(started.elapsed() < StdDuration::from_secs(10));
        assert_eq!(results(&out), ["REPORTED"]);
    }

    /// **A turn that runs on after its report is ended at the grace, not at the wall clock**: the
    /// frame that carries the report arms it, the turn never ends, and the driver aborts it one
    /// grace later and kills the tree, recording [`crate::inbox::AfterReport::Spent`] rather than a
    /// timeout.
    ///
    /// Mutation: drop the `after_line` arm and the node runs to its fifteen-second bound.
    #[test]
    fn a_turn_that_runs_on_after_its_report_is_ended_at_the_grace() {
        let dir = scratch("duplex-after-report");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let fx = fed(MidTurn::Queue);
        let feed = fx
            .feed
            .clone()
            .reading_reports(Arc::new(|stretch: &str| stretch.contains("REPORTED")))
            .with_report_grace(StdDuration::from_millis(300));
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"assistant","input":{{"narrative":"REPORTED"}}}}\n'
sleep 30"#
        );
        let started = Instant::now();
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &fed_spec(&marker, &feed, StdDuration::from_secs(15)),
        )
        .expect("the run returns");
        assert!(started.elapsed() < StdDuration::from_secs(10));
        assert_eq!(out.after_report, crate::inbox::AfterReport::Spent);
        assert!(!out.timed_out, "the grace ended it, not the clock");
        // Dated at the report's arrival, a whole grace before the turn was ended.
        let reported = out.reported_at.expect("the report's arrival is kept").0;
        assert!(reported.elapsed().unwrap() >= StdDuration::from_millis(300));
    }

    /// A hold is bounded by the node's wall clock: a child's end that never comes costs the node
    /// its bound, reported as marion's kill, and not an unbounded wait.
    #[test]
    fn a_held_node_is_still_bounded_by_its_wall_clock() {
        let dir = scratch("duplex-held-bound");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let fx = fed(MidTurn::Queue);
        assert!(fx.inboxes.owe(&fx.agent));
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
read -r next
exit 0"#
        );
        let started = Instant::now();
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &fed_spec(&marker, &fx.feed, StdDuration::from_millis(1500)),
        )
        .expect("the run returns");
        assert!(out.timed_out, "held past its bound");
        assert!(started.elapsed() < StdDuration::from_secs(10));
        assert_eq!(results(&out), ["one"]);
    }

    // --- the between-turns phases, pinned over the event sequences that move them ---------------

    /// **A turn that had a mid-turn write settles for the whole [`FOLD_SETTLE`] window**, and a
    /// frame that is not a turn's start does not end the window early: the driver records it and
    /// keeps watching, then seals.
    #[test]
    fn a_folded_turn_settles_its_whole_window_through_other_output_then_seals() {
        let dir = scratch("duplex-settle-window");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (held, extra) = (dir.join("held"), dir.join("extra"));
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
: > '{held}'
read -r mid
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
sleep 0.3
printf '{{"type":"assistant","message":{{"content":[]}}}}\n'
read -r more && printf '%s\n' "$more" > '{extra}'
exit 0"#,
            held = held.display(),
            extra = extra.display()
        );
        let started = Instant::now();
        let (out, id) = std::thread::scope(|s| {
            let steer = s.spawn(|| {
                wait_for_file(&held);
                fx.steer("fold this")
            });
            let out = run_duplex(
                SysCommand::new("sh").args(["-c", &script]),
                &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
            )
            .expect("the run returns");
            (out, steer.join().unwrap().0)
        });
        assert!(
            started.elapsed() >= FOLD_SETTLE,
            "the settle window was cut short"
        );
        assert_eq!(results(&out), ["one"]);
        let last = out.transcript.last().expect("frames");
        assert_eq!(last["type"], "assistant", "recorded during the settle");
        assert_eq!(fx.delivered(), [(id, "stream-json:mid-turn".to_string())]);
        assert!(!extra.exists(), "nothing was written after the settle");
        assert!(fx.sealed());
    }

    /// **No mid-turn write, no settle**: on a folding row a turn that took nothing mid-turn goes
    /// straight to its boundary, so the timer exists only after a write that could become a turn.
    #[test]
    fn a_turn_with_no_mid_turn_write_goes_to_its_boundary_without_settling() {
        let dir = scratch("duplex-no-settle");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
read -r more
exit 0"#
        );
        let started = Instant::now();
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
        )
        .expect("the run returns");
        assert!(started.elapsed() < FOLD_SETTLE, "a settle was armed");
        assert_eq!(results(&out), ["one"]);
        assert!(fx.sealed());
    }

    /// **A wake with nothing queued is a boundary like any other**: a held node whose debt is
    /// settled with no message (`release`) is woken, finds the inbox empty and owed nothing, and
    /// seals — it is neither held to its bound nor given a turn.
    #[test]
    fn a_held_node_whose_debt_is_released_with_no_message_seals_at_once() {
        let dir = scratch("duplex-held-released");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let done = dir.join("done");
        let fx = fed(MidTurn::Queue);
        assert!(fx.inboxes.owe(&fx.agent));
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
: > '{done}'
read -r next
exit 0"#,
            done = done.display()
        );
        let started = Instant::now();
        let out = std::thread::scope(|s| {
            s.spawn(|| {
                wait_for_file(&done);
                // Well past the boundary: the driver has found nothing and is holding.
                std::thread::sleep(StdDuration::from_millis(300));
                fx.inboxes.release(&fx.agent);
            });
            run_duplex(
                SysCommand::new("sh").args(["-c", &script]),
                &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
            )
            .expect("the run returns")
        });
        assert!(!out.timed_out, "held past a settled debt");
        assert!(started.elapsed() < StdDuration::from_secs(10));
        assert_eq!(results(&out), ["one"]);
        assert!(fx.delivered().is_empty());
        assert!(fx.sealed());
    }

    /// **A child's turn that ends without a report is asked for one once, as its next turn** —
    /// and a second unreported turn is not asked again: the inbox then seals.
    #[test]
    fn an_unreported_turn_is_asked_once_for_its_report_and_then_sealed() {
        let dir = scratch("duplex-ask-report");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (turn2, extra) = (dir.join("turn2"), dir.join("extra"));
        let fx = fed(MidTurn::Queue);
        let feed = fx
            .feed
            .clone()
            .reading_reports(Arc::new(|stretch: &str| stretch.contains("REPORTED")));
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
read -r next
printf '%s\n' "$next" > '{turn2}'
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"two"}}\n'
read -r more && printf '%s\n' "$more" > '{extra}'
exit 0"#,
            turn2 = turn2.display(),
            extra = extra.display()
        );
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &fed_spec(&marker, &feed, StdDuration::from_secs(20)),
        )
        .expect("the run returns");
        assert_eq!(
            user_text(&turn2),
            fx.rendered(Source::ReportRequested, crate::inbox::REPORT_REQUEST)
        );
        assert_eq!(results(&out), ["one", "two"]);
        let vias: Vec<String> = fx.delivered().into_iter().map(|(_, via)| via).collect();
        assert_eq!(vias, ["stream-json:next-turn"], "asked exactly once");
        assert!(!extra.exists(), "asked a second time");
        assert!(fx.sealed());
    }

    /// **A steer waiting at an unreported turn's end is taken first, and the report is asked for
    /// only at a boundary with nothing waiting**: a node that reports in the steered turn is never
    /// asked (the request used to be queued behind the steer and delivered after the report).
    #[test]
    fn a_waiting_steer_is_taken_before_the_report_is_asked_for() {
        let dir = scratch("duplex-steer-before-ask");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (turn2, extra) = (dir.join("turn2"), dir.join("extra"));
        let fx = fed(MidTurn::Queue);
        let (_, steer) = fx.steer("also check the docs");
        let feed = fx
            .feed
            .clone()
            .reading_reports(Arc::new(|stretch: &str| stretch.contains("REPORTED")));
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"one"}}\n'
read -r next
printf '%s\n' "$next" > '{turn2}'
printf '{{"type":"system","subtype":"init"}}\n'
printf '{{"type":"result","subtype":"success","result":"REPORTED"}}\n'
read -r more && printf '%s\n' "$more" > '{extra}'
exit 0"#,
            turn2 = turn2.display(),
            extra = extra.display()
        );
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &fed_spec(&marker, &feed, StdDuration::from_secs(20)),
        )
        .expect("the run returns");
        assert_eq!(user_text(&turn2), steer, "the steer first");
        assert_eq!(results(&out), ["one", "REPORTED"]);
        assert!(!extra.exists(), "a node that reported was asked anyway");
        let vias: Vec<String> = fx.delivered().into_iter().map(|(_, via)| via).collect();
        assert_eq!(vias, ["stream-json:next-turn"], "only the steer");
        assert!(fx.sealed());
    }

    /// **A node whose stdout ends mid-turn ends the drive there**: a message queued on a queueing
    /// row during that turn (its wake does nothing mid-turn) is never written, and the driver
    /// leaves the inbox unsealed for the node's close to resolve.
    #[test]
    fn a_node_whose_stdout_ends_mid_turn_leaves_its_queued_message_to_the_close() {
        let dir = scratch("duplex-eof-mid-turn");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (held, go) = (dir.join("held"), dir.join("go"));
        let fx = fed(MidTurn::Queue);
        // The watchdog's subshell must not hold stdout open, or the node's exit is no end of it.
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) >/dev/null 2>&1 &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r user
printf '{{"type":"system","subtype":"init"}}\n'
: > '{held}'
while [ ! -e '{go}' ]; do sleep 0.05; done
exit 0"#,
            held = held.display(),
            go = go.display()
        );
        let out = std::thread::scope(|s| {
            s.spawn(|| {
                wait_for_file(&held);
                fx.steer("too late");
                std::fs::write(&go, b"").unwrap();
            });
            run_duplex(
                SysCommand::new("sh").args(["-c", &script]),
                &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
            )
            .expect("the run returns")
        });
        assert!(results(&out).is_empty());
        assert!(fx.delivered().is_empty(), "written after the stream ended");
        assert!(
            !fx.sealed(),
            "the driver sealed an inbox it never reached a boundary of"
        );
        assert!(!out.timed_out);
    }

    // --- a row's JSONL command channel ([`Dialect::Jsonl`]) -------------------------------------

    use marion_harness::grammar::Cond;
    use marion_harness::jsonl_channel::Command;

    /// A channel of the pi shape (S34): row data, so the driver is exercised on vocabulary alone.
    static TEST_CHANNEL: JsonlChannel = JsonlChannel {
        id: "id",
        reply: &[Cond::Eq("/type", "response")],
        handshake: Command {
            fields: &[("type", "get_state")],
            text: None,
        },
        prompt: Command {
            fields: &[("type", "prompt")],
            text: Some("message"),
        },
        steer: Command {
            fields: &[("type", "prompt"), ("streamingBehavior", "steer")],
            text: Some("message"),
        },
        abort: Command {
            fields: &[("type", "abort")],
            text: None,
        },
        turn_started: &[Cond::Eq("/type", "agent_start")],
        turn_ended: &[
            Cond::Eq("/type", "agent_end"),
            Cond::Eq("/willRetry", "false"),
        ],
        note: "duplex test channel",
    };

    const JSONL_REPLY: &str =
        r#"{"id":"marion-init-test","type":"response","command":"get_state","success":true}"#;
    const AGENT_START: &str = r#"{"type":"agent_start"}"#;

    fn agent_end(text: &str) -> String {
        format!(r#"{{"type":"agent_end","willRetry":false,"text":"{text}"}}"#)
    }

    fn jsonl_spec<'a>(
        marker: &'a Path,
        feed: &TurnFeed,
        wall_clock: StdDuration,
    ) -> DuplexSpec<'a> {
        DuplexSpec {
            dialect: Dialect::Jsonl(&TEST_CHANNEL),
            abort: AbortVerb::Channel {
                grace_ms: 5_000,
                note: "test",
            },
            ..fed_spec(marker, feed, wall_clock)
        }
    }

    fn frame_in(path: &Path) -> Value {
        let line = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("the node never read a command into {path:?}: {e}"));
        serde_json::from_str(line.trim()).expect("a command")
    }

    fn ends(out: &DuplexOutcome) -> Vec<String> {
        out.transcript
            .iter()
            .filter(|f| f["type"] == "agent_end")
            .map(|f| f["text"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    /// **The channel's handshake, then its prompt, then a queued message as the next turn** — each
    /// frame in the row's vocabulary, the handshake carrying the node's id, the later turn a
    /// `prompt` written only after the first `agent_end`.
    #[test]
    fn a_jsonl_node_is_handshaken_prompted_and_given_its_next_turn_in_the_rows_vocabulary() {
        let dir = scratch("duplex-jsonl-next");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (hs, first, turn2) = (dir.join("hs"), dir.join("first"), dir.join("turn2"));
        // Queue, so the waiting message is held for the boundary rather than folded at once.
        let fx = fed(MidTurn::Queue);
        let (id, want) = fx.steer("also check the docs");
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r hs; printf '%s\n' "$hs" > '{hs}'
printf '%s\n' '{JSONL_REPLY}'
read -r first; printf '%s\n' "$first" > '{first}'
printf '%s\n' '{AGENT_START}' '{end1}'
read -r next; printf '%s\n' "$next" > '{turn2}'
printf '%s\n' '{AGENT_START}' '{end2}'
read -r more && exit 3
exit 0"#,
            hs = hs.display(),
            first = first.display(),
            turn2 = turn2.display(),
            end1 = agent_end("one"),
            end2 = agent_end("two"),
        );
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &jsonl_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
        )
        .expect("the run returns");
        assert_eq!(
            frame_in(&hs),
            serde_json::json!({"id": "marion-init-test", "type": "get_state"})
        );
        assert_eq!(
            frame_in(&first),
            serde_json::json!({"type": "prompt", "message": "do the task"})
        );
        assert_eq!(
            frame_in(&turn2),
            serde_json::json!({"type": "prompt", "message": want})
        );
        assert_eq!(ends(&out), ["one", "two"]);
        assert_eq!(fx.delivered(), [(id, VIA_JSONL_NEXT_TURN.to_string())]);
        assert!(fx.sealed());
        assert_eq!(out.exit_code, Some(0), "stdin closed after the last turn");
    }

    /// **A node that exits before answering the handshake is refused with its own last words.**
    /// pi 0.80.2 given a model it does not list prints `Error: Model "…" not found` on stderr and
    /// exits 0 before any reply (live s5, 2026-09-30); the refusal quotes that line, printable,
    /// rather than saying only that the node exited.
    #[test]
    fn a_node_that_exits_before_the_handshake_is_refused_with_its_stderr() {
        let dir = scratch("duplex-died-before-handshake");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let fx = fed(MidTurn::Queue);
        let script = r#"read -r hs
printf '\033[?2026hloaded\n' >&2
printf 'Error: Model "copilot/nope" not found.\n' >&2
exit 0"#;
        let e = run_duplex(
            SysCommand::new("sh").args(["-c", script]),
            &jsonl_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
        )
        .expect_err("no handshake reply, no run");
        assert!(matches!(e, DuplexError::DiedBeforeInitialize { .. }), "{e}");
        let said = e.to_string();
        assert!(
            said.contains(r#"Error: Model "copilot/nope" not found."#) && !said.contains('\x1b'),
            "the refusal quotes the node's last words, printable: {said}"
        );
    }

    /// **A message for a running JSONL node is written at once as the row's steer**, and the one
    /// `agent_end` that follows answers both: the driver neither writes it again nor waits for a
    /// second end.
    #[test]
    fn a_message_for_a_running_jsonl_node_is_written_as_the_rows_steer() {
        let dir = scratch("duplex-jsonl-fold");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (held, folded) = (dir.join("held"), dir.join("folded"));
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r hs
printf '%s\n' '{JSONL_REPLY}'
read -r first
printf '%s\n' '{AGENT_START}'
: > '{held}'
read -r mid; printf '%s\n' "$mid" > '{folded}'
printf '%s\n' '{end}'
read -r more && exit 3
exit 0"#,
            held = held.display(),
            folded = folded.display(),
            end = agent_end("both"),
        );
        let steer = std::thread::scope(|s| {
            let fx = &fx;
            let held = &held;
            let run = s.spawn(move || {
                run_duplex(
                    SysCommand::new("sh").args(["-c", &script]),
                    &jsonl_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
                )
            });
            wait_for_file(held);
            let steer = fx.steer("look at the tests too");
            let out = run.join().unwrap().expect("the run returns");
            assert_eq!(ends(&out), ["both"]);
            assert_eq!(out.exit_code, Some(0), "no second write reached the node");
            steer
        });
        let (id, want) = steer;
        assert_eq!(
            frame_in(&folded),
            serde_json::json!({"type": "prompt", "streamingBehavior": "steer", "message": want})
        );
        assert_eq!(fx.delivered(), [(id, VIA_JSONL_MID_TURN.to_string())]);
    }

    /// **A run the harness will retry is not the turn's end**: nothing queued is written until the
    /// `agent_end` the row reads as final.
    #[test]
    fn a_retried_agent_end_is_not_a_turn_boundary() {
        let dir = scratch("duplex-jsonl-retry");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (early, turn2) = (dir.join("early"), dir.join("turn2"));
        let fx = fed(MidTurn::Queue);
        let (_, want) = fx.steer("the next task");
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r hs
printf '%s\n' '{JSONL_REPLY}'
read -r first
printf '%s\n' '{AGENT_START}' '{{"type":"agent_end","willRetry":true}}'
if read -r -t 1 x; then printf '%s\n' "$x" > '{early}'; fi
printf '%s\n' '{AGENT_START}' '{end1}'
read -r next; printf '%s\n' "$next" > '{turn2}'
printf '%s\n' '{AGENT_START}' '{end2}'
read -r more && exit 3
exit 0"#,
            early = early.display(),
            turn2 = turn2.display(),
            end1 = agent_end("one"),
            end2 = agent_end("two"),
        );
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &jsonl_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
        )
        .expect("the run returns");
        assert!(!early.exists(), "a message was written at a retried end");
        assert_eq!(frame_in(&turn2)["message"], want);
        assert_eq!(ends(&out), ["", "one", "two"]);
    }

    /// **The wall clock expires mid-turn: marion writes the row's abort, the node ends its turn and
    /// exits on its own when stdin closes** — timed out, but never signalled. A dialect with no
    /// abort is still killed by the watchdog (`a_held_node_is_still_bounded_by_its_wall_clock`).
    #[test]
    fn a_jsonl_node_past_its_wall_clock_is_aborted_rather_than_killed() {
        let dir = scratch("duplex-jsonl-abort");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let aborted = dir.join("aborted");
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r hs
printf '%s\n' '{JSONL_REPLY}'
read -r first
printf '%s\n' '{AGENT_START}'
read -r abort; printf '%s\n' "$abort" > '{aborted}'
printf '%s\n' '{end}'
while read -r rest; do :; done
exit 0"#,
            aborted = aborted.display(),
            end = agent_end("aborted"),
        );
        let started = Instant::now();
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &jsonl_spec(&marker, &fx.feed, StdDuration::from_millis(1500)),
        )
        .expect("the run returns");
        assert_eq!(frame_in(&aborted), serde_json::json!({"type": "abort"}));
        assert!(out.timed_out, "the bound expired");
        assert_eq!(out.signal, None, "ended by its own exit, not marion's kill");
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(ends(&out), ["aborted"]);
        assert!(started.elapsed() < StdDuration::from_secs(10));
    }

    /// **A cancel mid-turn is the row's abort, and beats a queued steer**: the waiting message is
    /// dropped by name and never written, the abort is the next frame the node reads, and the node
    /// closes its turn and exits on its own once stdin closes — long before its wall clock, and
    /// never signalled.
    #[test]
    fn a_cancelled_jsonl_node_is_aborted_and_its_queued_steer_never_written() {
        let dir = scratch("duplex-jsonl-cancel");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (held, aborted) = (dir.join("held"), dir.join("aborted"));
        // Queue, so the steer waits for a boundary the cancel takes away.
        let fx = fed(MidTurn::Queue);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r hs
printf '%s\n' '{JSONL_REPLY}'
read -r first
printf '%s\n' '{AGENT_START}'
: > '{held}'
read -r abort; printf '%s\n' "$abort" > '{aborted}'
printf '%s\n' '{end}'
while read -r rest; do printf '%s\n' "$rest" >> '{aborted}'; done
exit 0"#,
            held = held.display(),
            aborted = aborted.display(),
            end = agent_end("aborted"),
        );
        let started = Instant::now();
        let out = std::thread::scope(|s| {
            let fx = &fx;
            let run = s.spawn(|| {
                run_duplex(
                    SysCommand::new("sh").args(["-c", &script]),
                    &jsonl_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
                )
            });
            wait_for_file(&held);
            let (steer, _) = fx.steer("do more");
            fx.inboxes.cancel(&fx.agent);
            assert!(fx.inboxes.abort(&fx.agent), "the driver takes the abort");
            let out = run.join().unwrap().expect("the run returns");
            let dropped: Vec<_> = crate::inbox::tests::records(&fx.log)
                .into_iter()
                .filter_map(|r| match r {
                    RecordKind::MessageDropped(d) => Some((d.message_id, d.reason)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                dropped,
                [(steer, crate::inbox::CANCELLED_BEFORE_DELIVERY.to_string())]
            );
            out
        });
        assert_eq!(
            std::fs::read_to_string(&aborted).unwrap().trim(),
            r#"{"type":"abort"}"#,
            "the abort was the only frame after the prompt"
        );
        assert!(fx.delivered().is_empty(), "the steer was never written");
        assert!(!out.timed_out, "a cancel is not a timeout");
        assert_eq!(out.signal, None, "ended by its own exit, not marion's kill");
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(ends(&out), ["aborted"]);
        assert!(fx.sealed());
        assert!(started.elapsed() < StdDuration::from_secs(10));
    }

    /// **A cancel during the fold settle writes no abort**: there is no turn to end, so the driver
    /// closes stdin at once rather than finish the settle window.
    #[test]
    fn a_cancel_during_the_fold_settle_ends_the_session_without_an_abort() {
        let dir = scratch("duplex-jsonl-settle-cancel");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let (held, ended, after) = (dir.join("held"), dir.join("ended"), dir.join("after"));
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r hs
printf '%s\n' '{JSONL_REPLY}'
read -r first
printf '%s\n' '{AGENT_START}'
: > '{held}'
read -r mid
printf '%s\n' '{end}'
: > '{ended}'
while read -r rest; do printf '%s\n' "$rest" >> '{after}'; done
exit 0"#,
            held = held.display(),
            ended = ended.display(),
            after = after.display(),
            end = agent_end("one"),
        );
        let (out, cut) = std::thread::scope(|s| {
            let fx = &fx;
            let run = s.spawn(|| {
                run_duplex(
                    SysCommand::new("sh").args(["-c", &script]),
                    &jsonl_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
                )
            });
            wait_for_file(&held);
            fx.steer("fold this");
            wait_for_file(&ended);
            // Past the turn's end: the driver is in its settle window.
            std::thread::sleep(StdDuration::from_millis(300));
            let cut = Instant::now();
            fx.inboxes.cancel(&fx.agent);
            assert!(fx.inboxes.abort(&fx.agent), "the driver takes the abort");
            let out = run.join().unwrap().expect("the run returns");
            (out, cut.elapsed())
        });
        assert!(!after.exists(), "a frame was written after the turn ended");
        assert!(cut < FOLD_SETTLE, "the settle ran on after the cancel");
        assert_eq!(ends(&out), ["one"]);
        assert!(!out.timed_out, "a cancel is not a timeout");
        assert_eq!(out.signal, None, "ended by its own exit, not marion's kill");
    }

    /// A row whose dialect cannot abort answers a cancel with `false`, so the canceller kills it:
    /// the port never claims a verb it will not send.
    #[test]
    fn a_stream_json_node_tells_its_canceller_it_cannot_abort() {
        let dir = scratch("duplex-sj-cancel");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let held = dir.join("held");
        let fx = fed(MidTurn::Queue);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r init
printf '%s\n' '{INIT_REPLY}'
read -r first
: > '{held}'
sleep 1
printf '%s\n' '{{"type":"result","subtype":"success"}}'
read -r more && exit 3
exit 0"#,
            held = held.display(),
        );
        let out = std::thread::scope(|s| {
            let fx = &fx;
            let run = s.spawn(|| {
                run_duplex(
                    SysCommand::new("sh").args(["-c", &script]),
                    &fed_spec(&marker, &fx.feed, StdDuration::from_secs(20)),
                )
            });
            wait_for_file(&held);
            fx.inboxes.cancel(&fx.agent);
            assert!(!fx.inboxes.abort(&fx.agent), "no abort to send");
            run.join().unwrap().expect("the run returns")
        });
        assert_eq!(
            out.exit_code,
            Some(0),
            "the turn's end sealed the cancelled inbox: no further turn was written"
        );
        assert!(fx.sealed());
    }

    /// **The row's verb decides, not the dialect**: a JSONL node whose row states no abort is
    /// killed at its bound and never sent the channel's `abort`, however the dialect could spell
    /// one — a verb that was never measured is never written.
    #[test]
    fn a_jsonl_node_whose_row_states_no_abort_is_killed_at_its_wall_clock() {
        let dir = scratch("duplex-jsonl-no-abort");
        let marker = dir.join("mcp-ready");
        std::fs::write(&marker, b"ready\n").unwrap();
        let aborted = dir.join("aborted");
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"( sleep 20; kill -9 $$ ) 2>/dev/null &
read -r hs
printf '%s\n' '{JSONL_REPLY}'
read -r first
printf '%s\n' '{AGENT_START}'
read -r abort; printf '%s\n' "$abort" > '{aborted}'
printf '%s\n' '{end}'
while read -r rest; do :; done
exit 0"#,
            aborted = aborted.display(),
            end = agent_end("aborted"),
        );
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &DuplexSpec {
                abort: AbortVerb::None { note: "test" },
                ..jsonl_spec(&marker, &fx.feed, StdDuration::from_millis(1500))
            },
        )
        .expect("the run returns");
        assert!(out.timed_out, "the bound expired");
        assert_eq!(out.signal, Some(9), "killed, not aborted");
        assert!(ends(&out).is_empty());
        assert!(
            matches!(std::fs::read(&aborted), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
            "an unmeasured abort was written"
        );
    }

    /// **What a duplex node's leader leaves in its session ends with the node**, as on a launch-only
    /// node (`run::tests::a_child_its_leader_left_behind_in_the_session_ends_with_the_node`). The
    /// node answers its turn, forks a child into a group of its own holding no pipe, and exits.
    #[test]
    fn a_child_a_duplex_leader_left_in_its_session_ends_with_the_node() {
        let dir = scratch("duplex-session-orphan");
        let marker = dir.join("mcp-ready");
        let pids = dir.join("pids");
        std::fs::write(&marker, b"ready\n").unwrap();
        let script = format!(
            r#"read init
printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"marion-init-test","response":{{}}}}}}\n'
read user
perl -e 'if (fork() == 0) {{ setpgrp(0, 0); close(STDIN); close(STDOUT); close(STDERR); open(my $f, ">>", "{p}"); print $f "$$\n"; close $f; sleep 900; exit 0; }} for (1..200) {{ last if -s "{p}"; select(undef, undef, undef, 0.01); }}'
printf '{{"type":"result","subtype":"success"}}\n'"#,
            p = pids.display()
        );
        let out = run_duplex(
            SysCommand::new("sh").args(["-c", &script]),
            &DuplexSpec {
                ready_file: &marker,
                prompt: "do the task",
                init_id: "marion-init-test".into(),
                mcp_ready_timeout: StdDuration::from_secs(5),
                depth: crate::depth::ROOT_DEPTH,
                wall_clock: Some(ROOT_WALL_CLOCK),
                sink: None,
                on_started: None,
                turns: None,
                stop_on: None,
                dialect: Dialect::StreamJson,
                abort: AbortVerb::None { note: "test" },
            },
        )
        .expect("the run returns");
        let orphans: Vec<i32> = std::fs::read_to_string(&pids)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect();
        let alive: Vec<i32> = orphans
            .iter()
            .copied()
            .filter(|p| {
                !matches!(
                    crate::procid::run_state(*p),
                    crate::procid::RunState::Gone | crate::procid::RunState::Zombie
                )
            })
            .collect();
        for p in &orphans {
            kill_process_tree(*p);
        }
        assert!(!out.timed_out);
        assert_eq!(orphans.len(), 1, "the child recorded itself");
        assert!(
            alive.is_empty(),
            "left running after the node ended: {alive:?}"
        );
    }

    /// **A disarmed watchdog never fires**: once the leader's exit is observed the wall clock is
    /// over, so its expiry can neither land in the session sweep nor follow the reap onto a pid that
    /// is no longer the node's. The bound passes after the disarm; the process it names lives, and
    /// the run is not called timed out.
    #[test]
    fn a_watchdog_disarmed_at_the_leaders_exit_never_fires() {
        let mut sleep = SysCommand::new("sleep");
        sleep.arg("30");
        // Its own session, as a node with a wall clock leads: what the watchdog's kill addresses.
        let mut child = crate::kill::lead_own_session(&mut sleep)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sleep");
        let pid = child.id() as i32;
        let stdout = Drain::start(child.stdout.take().unwrap());
        let stderr = Drain::start(child.stderr.take().unwrap());
        let bound = StdDuration::from_millis(200);
        let mut guard = RunGuard::start(pid, Some(bound), stderr, stdout);
        guard.disarm();
        std::thread::sleep(bound * 2);
        let state = crate::procid::run_state(pid);
        let _ = child.kill();
        let (_, timed_out) = guard.stop(false, &mut child);
        let _ = child.wait();
        assert_eq!(
            state,
            crate::procid::RunState::Running,
            "the watchdog fired"
        );
        assert!(!timed_out);
    }
}

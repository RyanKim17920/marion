//! `marion tree` — §5.6's tree pane, and **M5 clause 3's greying** (§9, §3.3).
//!
//! # The two halves, and where the seam is
//!
//! §9's M5 asks for *"`marion doctor` reporting their differing capabilities and the UI greying out
//! what they cannot do"*. `marion-tui`'s [`marion_tui::tree`] is the *drawing*: it paints an
//! unavailable action in [`marion_tui::tree::greyed`] and an available one plain, and it has no way
//! to find out which is which — it does not depend on `marion-harness` and cannot name a harness.
//!
//! This module is the half that decides. Stage one comes through
//! [`crate::doctor::capabilities_at`] — **the same function `marion doctor` builds its capability
//! column from, on the same `(harness, harness_version, surfaces)` key §3.3 specifies** — and ACP
//! steer then requires the typed OpenCode node plus its exact durable refinement record. Not a
//! second static table.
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
//!   which is precisely the defect clause 3 names. [`marion_proto::NodeSummary::pane`] is how the
//!   third component reaches a client.
//!
//! # Navigation, and why attaching is not reimplemented here
//!
//! `↑`/`↓`/`j`/`k` move the cursor, `Tab` moves focus between the tree and the content pane, `q`
//! (or the pane's own `^]`) leaves. **`Enter` runs [`crate::attach::run`]** — the same function
//! `marion attach <agent-id>` calls, reached by leaving this screen first and re-entering it when
//! the attach returns. A tree that spoke `node/attach` itself would be a second attach client with
//! a second write-lease story and a second `SIGWINCH` handler, and §5.3's one-writer rule is
//! exactly the kind of invariant two implementations diverge on.
//!
//! The cost is that this screen's socket and the attach's socket are two connections. That is
//! correct rather than merely tolerable: §5.3 leases the write half **per connection**, and an
//! attach that shared this one would hold the keyboard for a node the operator had already
//! navigated away from.
//!
//! # What is not here
//!
//! §5.6 also lists *"permission and elicitation queues"*. They are not built. No acceptance
//! criterion names them, marion denies every permission today (§11 item 22), and a queue rendering
//! decisions marion has already made would be a widget with nothing to show.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

use marion_core::agent_type;
use marion_core::contract::AgentId;
use marion_core::harness::Harness;
use marion_core::node::{NodeState, ReapState};
use marion_harness::{Capabilities, ExecutionSurfaces, acp};
use marion_proto::{Call, Delivery, Event, Frame, Method, MethodResult, NodeSummary, RequestId};
use marion_tui::tree::{self, Action, Focus, Nav, Tree};
use marion_tui::{Screen, ScreenBackend, Sticky};
use ratatui::Terminal;

use crate::doctor::{SurfaceRole, capabilities_at, surfaces_at};

/// Same as an attach's: a read bound so the loop can look at the keyboard between frames.
const POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// **The greying, at §3.3's whole key.** All ten fields, always — the absent ones greyed rather
/// than omitted, because §9's clause is *"greying out what they cannot do"* and an action that is
/// simply not drawn tells an operator nothing about whether it exists.
///
/// The `None` arm is a node the supervisor reports as running on a pane surface whose adapter
/// declares none. `marion run --pane` refuses such a harness by name, so it is unreachable through
/// marion's own commands; it is answered with [`Capabilities::NONE`] rather than by falling back to
/// the node row, because §3.3's *degrade visibly* makes the understated answer the safe one and the
/// fallback would be the widening this whole module exists to prevent.
pub(crate) fn effective_capabilities(node: &NodeSummary) -> Capabilities {
    let (harness, version, surfaces) = key_of(node);
    let mut caps = match surfaces {
        Some(s) => capabilities_at(harness, version, &s),
        None => Capabilities::NONE,
    };
    // Stage two can only narrow the static answer, and only for ACP. The three legacy fields keep
    // their old `None` semantics. Steer is stricter: it was measured at one exact typed agent and
    // version, so an absent durable refinement is not evidence and must remain grey.
    if harness == Harness::Acp
        && let Some(retracted) = node.capability_retractions.as_ref()
    {
        caps.fork &= !retracted.fork;
        caps.resume &= !retracted.resume;
        caps.view &= !retracted.view;
    }
    let typed_opencode = agent_type::builtin(&node.agent_type).is_some_and(|agent_type| {
        agent_type.harness == Harness::Acp
            && agent_type
                .acp_agent
                .as_deref()
                .and_then(acp::agent)
                .is_some_and(|agent| agent == acp::OPENCODE)
    });
    caps.steer &= harness == Harness::Acp
        && typed_opencode
        && version == Some("1.17.3")
        && node
            .capability_retractions
            .as_ref()
            .is_some_and(|retracted| !retracted.steer);
    caps
}

pub fn actions_for(node: &NodeSummary) -> Vec<Action> {
    let caps = effective_capabilities(node);
    let granted = caps.granted();
    Capabilities::FIELDS
        .iter()
        .map(|f| Action::new(*f, granted.contains(f)))
        .collect()
}

fn operator_actions(node: &NodeSummary) -> Vec<Action> {
    let mut actions = actions_for(node);
    let interrupt_reachable = node.harness == Harness::Acp
        && node.parent_id.is_some()
        && node.reap_state == ReapState::Live
        && !node.state.is_exited();
    if let Some(interrupt) = actions.iter_mut().find(|action| action.name == "interrupt") {
        interrupt.available &= interrupt_reachable;
    }
    let steer_reachable = node.parent_id.is_some()
        && node.reap_state == ReapState::Live
        && Delivery::for_state(node.state) == Some(Delivery::Steer);
    if let Some(steer) = actions.iter_mut().find(|action| action.name == "steer") {
        steer.available &= steer_reachable;
    }
    actions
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

/// Minimum number of UUID entropy characters shown when that is enough to distinguish the current
/// snapshot. Six is compact enough to leave a visible label on a depth-one blocked row at the
/// fixed tree width; collisions lengthen only the affected tokens.
const MIN_IDENTITY_TOKEN_CHARS: usize = 6;

/// Deterministic, hyphen-free suffix tokens that distinguish every distinct id in this snapshot.
///
/// UUIDv7 prefixes are timestamps and routinely collide for agents born in the same window. Its
/// random field is at the other end, so the shortest unique suffix is both more compact and more
/// useful. No input-order ordinal participates: reordering an unchanged snapshot leaves every
/// token unchanged.
fn identity_tokens(nodes: &[NodeSummary]) -> Vec<String> {
    let compact = nodes
        .iter()
        .map(|node| {
            node.agent_id
                .0
                .chars()
                .filter(|c| *c != '-')
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();

    compact
        .iter()
        .enumerate()
        .map(|(at, id)| {
            let minimum = MIN_IDENTITY_TOKEN_CHARS.min(id.len());
            let width = (minimum..=id.len())
                .find(|&width| {
                    let candidate = &id[id.len() - width..];
                    compact.iter().enumerate().all(|(other_at, other)| {
                        other_at == at
                            || other.len() < width
                            || other[other.len() - width..] != *candidate
                    })
                })
                .unwrap_or(id.len());
            id[id.len() - width..].iter().collect()
        })
        .collect()
}

/// One wire summary as one tree row.
///
/// The snapshot-derived token keeps stable, distinguishing identity context visible beside the
/// optional human label (or canonical agent type fallback). The complete id remains in
/// [`tree::Node::id`], which is what selection, navigation, and attach use; both visible fields are
/// presentation only.
fn row(node: &NodeSummary, identity_token: String) -> tree::Node {
    let display = node.name.as_deref().unwrap_or(&node.agent_type);
    tree::Node {
        id: node.agent_id.0.clone(),
        parent: node.parent_id.as_ref().map(|p| p.0.clone()),
        identity_token,
        label: display.to_owned(),
        state: state_label(node.state, node.reap_state),
        actions: operator_actions(node),
    }
}

/// A node's state in one short word.
///
/// `reap_state` is folded in rather than shown beside it, and only when it is not `Live`: §7.2 is
/// emphatic that `Orphaned` is *not* a claim the process died, so it is shown as its own word
/// instead of being collapsed into an exit. A node that is both `Exited` and reaped shows the exit,
/// which is the more specific fact.
fn state_label(state: NodeState, reap: ReapState) -> String {
    match (state, reap) {
        (NodeState::Exited(s), _) => format!("exited:{s:?}").to_lowercase(),
        (_, ReapState::Orphaned) => "orphaned".into(),
        (_, ReapState::ReapedIdle) => "reaped".into(),
        (NodeState::Blocked(r), _) => format!("blocked:{r:?}").to_lowercase(),
        (s, ReapState::Live) => format!("{s:?}").to_lowercase(),
    }
}

/// Build the flattened tree from a snapshot, preserving the selection where the node survives.
pub fn build(nodes: &[NodeSummary], keep: Option<&str>) -> Tree {
    let mut t = Tree::new(
        nodes
            .iter()
            .zip(identity_tokens(nodes))
            .map(|(node, token)| row(node, token))
            .collect(),
    );
    if let Some(id) = keep {
        t.select(id);
    }
    t
}

/// Everything that can stop `marion tree` before it starts. See `attach.rs` for why this is a
/// `String`: one exit code, one shape of message, one caller that prints it.
type Refusal = String;

fn configure_socket(stream: &UnixStream) -> Result<(), Refusal> {
    stream
        .set_read_timeout(Some(POLL))
        .map_err(|e| format!("setting a read bound on the supervisor socket: {e}"))?;
    stream
        .set_write_timeout(Some(POLL))
        .map_err(|e| format!("setting a write bound on the supervisor socket: {e}"))
}

/// `marion tree [--repo <path>] [--state-dir <path>]`.
///
/// Dials the supervisor the same way an attach does — §2 keys one on the git common dir — and, like
/// an attach, **refuses to start one**. A supervisor started here would answer `tree/subscribe`
/// with an empty forest, which reads as "no agents are running" rather than as "marion is not
/// looking where you think".
pub fn run(repo: &Path, state_dir: &Path) -> Result<(), Refusal> {
    let key = crate::socket::project_root(repo);
    let paths = crate::socket::socket_paths(state_dir, &key, crate::attach::uid());
    if crate::socket::nobody_is_serving(&paths) {
        return Err(format!(
            "no supervisor is serving `{}`, so there is no tree to show. Starting one here would \
             show an empty forest, which reads as \"no agents are running\" rather than as \
             \"marion is not looking where you think\". Run `marion run <agent-type>` in this \
             project first.",
            key.display()
        ));
    }
    let stream = UnixStream::connect(paths.socket())
        .map_err(|e| format!("dialling the supervisor for `{}`: {e}", key.display()))?;
    configure_socket(&stream)?;
    Session::open(stream)?.pump(repo, state_dir)
}

/// One `marion tree` screen.
struct Session {
    stream: UnixStream,
    lines: BufReader<UnixStream>,
    /// Bytes carried across polls until a whole UTF-8 line is present.
    pending_line: Vec<u8>,
    /// The snapshot, kept current from the subscription rather than re-fetched: §2's
    /// `tree/node-added` exists precisely so a client is not polling for nodes being created.
    nodes: Vec<NodeSummary>,
    tree: Tree,
    focus: Focus,
    next_request_id: i64,
    pending_cancel: Option<PendingCancel>,
    status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingCancel {
    Request { id: i64, agent_id: AgentId },
    AwaitingTerminal { agent_id: AgentId },
}

#[derive(Debug, PartialEq, Eq)]
enum ScreenAction {
    Stay,
    Quit,
    Open(String),
}

impl Session {
    fn open(stream: UnixStream) -> Result<Session, Refusal> {
        let lines = BufReader::new(
            stream
                .try_clone()
                .map_err(|e| format!("cloning the supervisor socket: {e}"))?,
        );
        let mut s = Session {
            stream,
            lines,
            pending_line: Vec::new(),
            nodes: Vec::new(),
            tree: Tree::new(Vec::new()),
            focus: Focus::Tree,
            next_request_id: 2,
            pending_cancel: None,
            status: None,
        };
        s.subscribe()?;
        Ok(s)
    }

    fn subscribe(&mut self) -> Result<(), Refusal> {
        let frame = Frame::Request(marion_proto::Request::new(
            RequestId::Number(1),
            Call::TreeSubscribe(marion_proto::params::TreeSubscribeParams {}),
        ));
        self.stream
            .write_all(frame.to_line().as_bytes())
            .and_then(|()| self.stream.flush())
            .map_err(|e| format!("sending tree/subscribe: {e}"))?;
        let response = loop {
            match self.next_frame()? {
                Some(Frame::Response(r)) => break r,
                Some(other) => {
                    self.absorb(other);
                    continue;
                }
                None => continue,
            }
        };
        let body = match response.outcome {
            marion_proto::Outcome::Result(b) => b,
            marion_proto::Outcome::Error(e) => {
                return Err(format!(
                    "the supervisor refused tree/subscribe: {}",
                    e.message
                ));
            }
        };
        let MethodResult::TreeSubscribe(snapshot) = marion_proto::Method::TreeSubscribe
            .decode_result(&body)
            .map_err(|e| format!("the supervisor's tree/subscribe answer did not decode: {e}"))?
        else {
            return Err(
                "the supervisor answered tree/subscribe with another method's result".into(),
            );
        };
        self.nodes = snapshot.nodes;
        self.rebuild();
        Ok(())
    }

    /// Fold one notification into the snapshot. A same-id `tree/node-added` is a full-summary
    /// upsert: replacement preserves row identity and selection while updating derived actions.
    /// **Unknown events are ignored and known ones are never inferred**: a `node/state` for a node
    /// this client has not been told about is dropped rather than used to invent a summary, because
    /// a summary invented here would have a fabricated harness and would then be greyed from the
    /// wrong row of doctor's table.
    fn absorb(&mut self, frame: Frame) {
        let event = match frame {
            Frame::Notification(notification) => notification.event,
            Frame::Response(response) => {
                self.absorb_cancel_response(response);
                return;
            }
            Frame::Request(_) | Frame::Input(_) => return,
        };
        match event {
            Event::NodeAdded { node, .. } => {
                let agent_id = node.agent_id.clone();
                let terminal = node.state.is_exited();
                match self.nodes.iter_mut().find(|n| n.agent_id == node.agent_id) {
                    Some(existing) => *existing = node,
                    None => self.nodes.push(node),
                }
                self.rebuild();
                if terminal {
                    self.clear_terminal_cancel(&agent_id);
                }
            }
            Event::NodeState {
                agent_id,
                state,
                reap_state,
                ..
            } => {
                if let Some(n) = self.nodes.iter_mut().find(|n| n.agent_id == agent_id) {
                    n.state = state;
                    n.reap_state = reap_state;
                    self.rebuild();
                    if state.is_exited() {
                        self.clear_terminal_cancel(&agent_id);
                    }
                }
            }
            _ => {}
        }
    }

    fn clear_terminal_cancel(&mut self, agent_id: &AgentId) {
        if matches!(
            self.pending_cancel.as_ref(),
            Some(PendingCancel::AwaitingTerminal { agent_id: pending }) if pending == agent_id
        ) {
            self.pending_cancel = None;
        }
    }

    fn absorb_cancel_response(&mut self, response: marion_proto::Response) {
        let Some(PendingCancel::Request { id, agent_id }) = self.pending_cancel.as_ref() else {
            return;
        };
        if response.id != RequestId::Number(*id) {
            return;
        }
        let agent_id = agent_id.clone();
        let (status, await_terminal) = match response.outcome {
            marion_proto::Outcome::Error(error) => {
                let kind = error
                    .kind()
                    .map(|kind| format!("{kind:?}"))
                    .unwrap_or_else(|| format!("code {}", error.code));
                (
                    bounded_status(&format!("interrupt failed ({kind}): {}", error.message)),
                    false,
                )
            }
            marion_proto::Outcome::Result(body) => match Method::NodeCancel.decode_result(&body) {
                Ok(MethodResult::NodeCancel(result))
                    if result.state
                        == NodeState::Exited(marion_core::contract::ExitStatus::Cancelled) =>
                {
                    (
                        bounded_status(&format!("interrupted {} (exited:cancelled)", agent_id.0)),
                        true,
                    )
                }
                Ok(MethodResult::NodeCancel(result)) => (
                    bounded_status(&format!(
                        "interrupt failed: supervisor returned {:?}",
                        result.state
                    )),
                    false,
                ),
                Ok(_) => (
                    "interrupt failed: supervisor returned another method's result".into(),
                    false,
                ),
                Err(error) => (
                    bounded_status(&format!(
                        "interrupt failed: supervisor returned an invalid result: {error}"
                    )),
                    false,
                ),
            },
        };
        let authoritative_terminal = self
            .nodes
            .iter()
            .any(|node| node.agent_id == agent_id && node.state.is_exited());
        self.pending_cancel = if await_terminal && !authoritative_terminal {
            Some(PendingCancel::AwaitingTerminal { agent_id })
        } else {
            None
        };
        self.status = Some(status);
    }

    fn rebuild(&mut self) {
        let keep = self.tree.selected().map(|n| n.id.clone());
        self.tree = build(&self.nodes, keep.as_deref());
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, Refusal> {
        match self.lines.read_until(b'\n', &mut self.pending_line) {
            Ok(0) => Err("the supervisor closed the connection".into()),
            Ok(_) if !self.pending_line.ends_with(b"\n") => {
                Err("the supervisor closed the connection with an unfinished frame".into())
            }
            Ok(_) => {
                let line = std::mem::take(&mut self.pending_line);
                let line = std::str::from_utf8(&line).map_err(|_| {
                    "reading from the supervisor: stream did not contain valid UTF-8".to_string()
                })?;
                Frame::from_line(line)
                    .map(Some)
                    .map_err(|e| format!("the supervisor sent a frame marion cannot read: {e}"))
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(format!("reading from the supervisor: {e}")),
        }
    }

    /// Apply one stdin chunk. Kept separate from terminal ownership so the byte-to-action path can
    /// be exercised without replacing process stdin in a test.
    fn dispatch_bytes(&mut self, bytes: &[u8]) -> Result<ScreenAction, Refusal> {
        for action in tree::nav(bytes) {
            match action {
                Nav::Quit => return Ok(ScreenAction::Quit),
                Nav::ToggleFocus => {
                    self.focus = match self.focus {
                        Focus::Tree => Focus::Content,
                        Focus::Content => Focus::Tree,
                    }
                }
                Nav::Up if self.focus == Focus::Tree => self.tree.move_by(-1),
                Nav::Down if self.focus == Focus::Tree => self.tree.move_by(1),
                Nav::Up | Nav::Down => {}
                Nav::Interrupt if self.focus == Focus::Tree => self.interrupt_selected()?,
                Nav::Interrupt => {}
                Nav::Open => {
                    if let Some(node) = self.tree.selected() {
                        return Ok(ScreenAction::Open(node.id.clone()));
                    }
                }
            }
        }
        Ok(ScreenAction::Stay)
    }

    fn interrupt_selected(&mut self) -> Result<(), Refusal> {
        if self.pending_cancel.is_some() {
            return Ok(());
        }
        let Some(selected) = self.tree.selected().map(|node| node.id.clone()) else {
            return Ok(());
        };
        let Some(node) = self.nodes.iter().find(|node| {
            node.agent_id.0 == selected
                && operator_actions(node)
                    .iter()
                    .any(|action| action.name == "interrupt" && action.available)
        }) else {
            return Ok(());
        };
        let id = self.next_request_id;
        let agent_id = node.agent_id.clone();
        let frame = Frame::Request(marion_proto::Request::new(
            RequestId::Number(id),
            Call::NodeCancel(marion_proto::params::NodeCancelParams {
                agent_id: agent_id.clone(),
            }),
        ));
        self.stream
            .write_all(frame.to_line().as_bytes())
            .and_then(|()| self.stream.flush())
            .map_err(|error| format!("sending node/cancel: {error}"))?;
        self.next_request_id = self.next_request_id.checked_add(1).unwrap_or(2);
        self.pending_cancel = Some(PendingCancel::Request { id, agent_id });
        self.status = Some(bounded_status(&format!(
            "interrupt requested for {}…",
            node.agent_id.0
        )));
        Ok(())
    }

    /// The loop: paint, poll the socket, read the keyboard, repeat.
    ///
    /// **Single-threaded, unlike an attach's**, and that is what makes `Enter` work. An attach reads
    /// stdin on its own thread because it has to forward every byte; this screen consumes a handful
    /// of keys, and a reader thread here would still be blocked in `read(2)` while the attach it
    /// launched was trying to read the same fd — stealing the operator's first keystroke into a
    /// pane. Non-blocking stdin on this one thread has no such window.
    fn pump(&mut self, repo: &Path, state_dir: &Path) -> Result<(), Refusal> {
        loop {
            // Re-measured each pass: an attach the operator just left may have been resized, and
            // `marion attach` forwards its own geometry to the node rather than this screen's.
            let (cols, rows) = marion_tui::guard::window_size(0).unwrap_or((80, 24));
            let screen = Screen::enter(std::io::stdout(), 0, &Sticky::initial(cols, rows))
                .map_err(|e| format!("entering the terminal: {e}"))?;
            let opened = self.draw_loop(screen, cols, rows)?;
            let Some(agent) = opened else { return Ok(()) };
            // The attach owns the terminal from here until the operator detaches with `^] d`. Its
            // refusal is printed and the tree comes back, rather than ending the session: a node
            // with no display plane is a fact about that node, not a reason to close the tree.
            if let Err(e) = crate::attach::run(&agent, repo, state_dir) {
                eprintln!("marion: {e}");
            }
        }
    }

    /// One pass of the screen, returning the node to attach to if the operator chose one.
    fn draw_loop(
        &mut self,
        screen: Screen,
        cols: u16,
        rows: u16,
    ) -> Result<Option<String>, Refusal> {
        let mut terminal = Terminal::new(ScreenBackend::new(screen, cols, rows))
            .map_err(|e| format!("starting the tree's renderer: {e}"))?;
        // **The terminal is restored on every exit from this function**, including the one that
        // hands stdin to an attach. `ScreenBackend` owns the guard and `Drop` would do it — but the
        // order matters on the way out for the same reason `attach::Session::drop` says: an error
        // printed onto the alternate screen disappears with it.
        let leave = |t: &Terminal<ScreenBackend>| t.backend().screen().leave();
        // Restored when this drops, which is before the attach below reads a byte.
        let mut stdin = marion_tui::guard::NonBlocking::set(0);
        let mut buf = [0u8; 256];
        loop {
            self.paint(&mut terminal);
            match self.next_frame() {
                Ok(Some(frame)) => self.absorb(frame),
                Ok(None) => {}
                // The supervisor going away closes the tree, and is not a failure of it.
                Err(_) => {
                    leave(&terminal);
                    return Ok(None);
                }
            }
            let n = match stdin.read(&mut buf) {
                Ok(0) => {
                    leave(&terminal);
                    return Ok(None);
                }
                Ok(n) => n,
                Err(_) => 0,
            };
            match self.dispatch_bytes(&buf[..n])? {
                ScreenAction::Stay => {}
                ScreenAction::Quit => {
                    leave(&terminal);
                    return Ok(None);
                }
                ScreenAction::Open(id) => {
                    leave(&terminal);
                    return Ok(Some(id));
                }
            }
        }
    }

    fn paint(&mut self, terminal: &mut Terminal<ScreenBackend>) {
        let tree = &self.tree;
        let focus = self.focus;
        let status = self.status.as_deref();
        let _ = terminal.draw(|f| {
            let panes = tree::split(f.area());
            f.render_widget(
                tree::TreeView {
                    tree,
                    focused: focus == Focus::Tree,
                },
                panes.tree,
            );
            f.render_widget(
                tree::ActionBar {
                    node: tree.selected(),
                },
                panes.actions,
            );
            f.render_widget(Hint { status }, panes.content);
        });
    }
}

const STATUS_CHARS: usize = 160;

fn bounded_status(message: &str) -> String {
    let printable: String = message
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    printable
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(STATUS_CHARS)
        .collect()
}

/// What the content pane says before anything is attached.
///
/// A placeholder and named as one. §5.6's content pane is a node's terminal, and this screen
/// deliberately does not open one until `Enter`: two panes both feeding a `marion_term::Term` would
/// hold two [`marion_tui::MAX_SCROLLBACK`] budgets for a node the operator is only browsing past.
struct Hint<'a> {
    status: Option<&'a str>,
}

impl ratatui::widgets::Widget for Hint<'_> {
    fn render(self, area: ratatui::layout::Rect, buf: &mut ratatui::buffer::Buffer) {
        for (i, line) in [
            "enter  attach to the selected node",
            "i interrupt  j/k move  tab focus  q quit",
            self.status.unwrap_or(""),
        ]
        .into_iter()
        .enumerate()
        {
            let Ok(i) = u16::try_from(i) else { break };
            if i >= area.height {
                break;
            }
            buf.set_stringn(
                area.x.saturating_add(2),
                area.y.saturating_add(i),
                line,
                area.width.saturating_sub(2) as usize,
                ratatui::style::Style::default(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_core::contract::AgentId;
    use marion_core::harness::Harness;
    use marion_core::node::BlockReason;
    use marion_proto::result::NodeCancelResult;

    fn summary(id: &str, harness: Harness, pane: bool, version: Option<&str>) -> NodeSummary {
        NodeSummary {
            agent_id: AgentId(id.into()),
            parent_id: None,
            name: None,
            agent_type: "codex-impl".into(),
            harness,
            harness_version: version.map(str::to_string),
            capability_retractions: None,
            depth: 0,
            state: NodeState::Idle,
            reap_state: ReapState::Live,
            timeout: marion_core::encoding::Duration::from_secs(900),
            pane,
        }
    }

    fn offered(node: &NodeSummary) -> Vec<String> {
        actions_for(node)
            .into_iter()
            .filter(|a| a.available)
            .map(|a| a.name)
            .collect()
    }

    fn tree_interrupt_available(node: &NodeSummary) -> bool {
        build(std::slice::from_ref(node), None)
            .selected()
            .unwrap()
            .actions
            .iter()
            .find(|action| action.name == "interrupt")
            .expect("every capability is rendered")
            .available
    }

    fn tree_action_available(node: &NodeSummary, name: &str) -> bool {
        build(std::slice::from_ref(node), None)
            .selected()
            .unwrap()
            .actions
            .iter()
            .find(|action| action.name == name)
            .expect("every capability is rendered")
            .available
    }

    #[test]
    fn native_claude_interrupt_is_grey_when_tree_has_no_executable_route() {
        let mut node = summary("claude-child", Harness::ClaudeCode, false, Some("2.1.223"));
        node.parent_id = Some(AgentId("root".into()));
        node.state = NodeState::Spawning;

        assert!(
            !tree_interrupt_available(&node),
            "advertised native capability is not an executable tree route"
        );
    }

    #[test]
    fn non_routable_acp_rows_grey_interrupt() {
        let mut child = summary("acp-child", Harness::Acp, false, Some("1.17.3"));
        child.parent_id = Some(AgentId("root".into()));
        child.state = NodeState::Spawning;

        let mut root = child.clone();
        root.parent_id = None;
        let mut orphan = child.clone();
        orphan.reap_state = ReapState::Orphaned;
        let mut reaped = child.clone();
        reaped.reap_state = ReapState::ReapedIdle;
        let mut exited = child;
        exited.state = NodeState::Exited(marion_core::contract::ExitStatus::Cancelled);

        for (why, node) in [
            ("root", root),
            ("orphan", orphan),
            ("reaped", reaped),
            ("exited", exited),
        ] {
            assert!(
                !tree_interrupt_available(&node),
                "{why} ACP row exposed an interrupt the operator cannot route"
            );
        }
    }

    #[test]
    fn tree_socket_bounds_reads_and_writes_to_the_poll_interval() {
        let (stream, _peer) = UnixStream::pair().unwrap();

        configure_socket(&stream).unwrap();

        assert_eq!(stream.read_timeout().unwrap(), Some(POLL));
        assert_eq!(
            stream.write_timeout().unwrap(),
            Some(POLL),
            "tree input and repaint must not wait forever on supervisor backpressure"
        );
    }

    #[test]
    fn default_width_tree_shows_the_complete_operator_hint() {
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| {
                let panes = tree::split(frame.area());
                frame.render_widget(Hint { status: None }, panes.content);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let content = tree::split(buffer.area).content;
        let hint: String = (content.x..content.x.saturating_add(content.width))
            .map(|x| {
                buffer[(x, content.y.saturating_add(1))]
                    .symbol()
                    .chars()
                    .next()
                    .unwrap_or(' ')
            })
            .collect();

        assert_eq!(
            hint.trim(),
            "i interrupt  j/k move  tab focus  q quit",
            "all operator controls must fit the default 80-column layout"
        );
    }

    fn interrupt_session() -> (Session, std::io::BufReader<UnixStream>, AgentId) {
        let (stream, peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(std::time::Duration::from_millis(20)))
            .unwrap();
        let lines = BufReader::new(stream.try_clone().unwrap());
        let agent_id = AgentId("0198d2e4-7a00-7000-8000-00000000cafe".into());
        let mut child = summary(&agent_id.0, Harness::Acp, false, Some("1.17.3"));
        child.parent_id = Some(AgentId("root".into()));
        child.depth = 1;
        child.state = NodeState::Spawning;
        let tree = Tree::new(vec![tree::Node {
            id: agent_id.0.clone(),
            parent: None,
            identity_token: "00cafe".into(),
            label: "implementation".into(),
            state: "spawning".into(),
            actions: vec![Action::new("interrupt", true)],
        }]);
        (
            Session {
                stream,
                lines,
                pending_line: Vec::new(),
                nodes: vec![child],
                tree,
                focus: Focus::Tree,
                next_request_id: 2,
                pending_cancel: None,
                status: None,
            },
            BufReader::new(peer),
            agent_id,
        )
    }

    fn peer_frame(peer: &mut impl BufRead) -> Option<Frame> {
        let mut line = String::new();
        match peer.read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(Frame::from_line(&line).expect("the tree writes one typed frame")),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                None
            }
            Err(error) => panic!("reading the tree's request: {error}"),
        }
    }

    #[test]
    fn lowercase_i_sends_exactly_one_typed_cancel_for_the_selected_full_agent_id() {
        let (mut session, mut peer, agent_id) = interrupt_session();

        assert_eq!(session.dispatch_bytes(b"ii").unwrap(), ScreenAction::Stay);
        assert_eq!(
            peer_frame(&mut peer),
            Some(Frame::Request(marion_proto::Request::new(
                RequestId::Number(2),
                Call::NodeCancel(marion_proto::params::NodeCancelParams { agent_id }),
            ))),
            "lowercase i must cross selection and dispatch as the typed full-id request"
        );
        assert_eq!(
            peer_frame(&mut peer),
            None,
            "key repeat while the first cancellation is pending must not send a duplicate"
        );
    }

    fn assert_interrupt_sends_nothing(mut session: Session, mut peer: impl BufRead, why: &str) {
        assert_eq!(session.dispatch_bytes(b"i").unwrap(), ScreenAction::Stay);
        assert_eq!(peer_frame(&mut peer), None, "{why}");
    }

    #[test]
    fn interrupt_dispatch_is_grey_at_every_unreachable_route() {
        let (mut session, peer, _) = interrupt_session();
        session.tree = Tree::new(Vec::new());
        assert_interrupt_sends_nothing(session, peer, "no selection has no address");

        let (mut session, peer, _) = interrupt_session();
        session.focus = Focus::Content;
        assert_interrupt_sends_nothing(session, peer, "content focus does not act on the tree");

        let (mut session, peer, _) = interrupt_session();
        session.nodes[0].pane = true;
        session.rebuild();
        assert!(
            session
                .tree
                .selected()
                .unwrap()
                .actions
                .iter()
                .any(|action| action.name == "interrupt" && !action.available),
            "an ACP shape with no static control surface must visibly grey interrupt"
        );
        assert_interrupt_sends_nothing(
            session,
            peer,
            "an ACP shape with no static interrupt surface stays disabled",
        );

        let (mut session, peer, _) = interrupt_session();
        session.nodes[0].harness = Harness::Codex;
        session.rebuild();
        assert_interrupt_sends_nothing(session, peer, "a disabled capability stays disabled");

        let (mut session, peer, _) = interrupt_session();
        session.nodes[0].harness = Harness::ClaudeCode;
        session.rebuild();
        assert_interrupt_sends_nothing(
            session,
            peer,
            "native Claude capability truth is not this supervisor route",
        );

        let (mut session, peer, _) = interrupt_session();
        session.nodes[0].parent_id = None;
        session.rebuild();
        assert_interrupt_sends_nothing(session, peer, "an ACP root has no cancel owner");

        for reap_state in [ReapState::Orphaned, ReapState::ReapedIdle] {
            let (mut session, peer, _) = interrupt_session();
            session.nodes[0].reap_state = reap_state;
            session.rebuild();
            assert_interrupt_sends_nothing(
                session,
                peer,
                "a non-live node has no reachable control owner",
            );
        }

        let (mut session, peer, _) = interrupt_session();
        session.nodes[0].state = NodeState::Exited(marion_core::contract::ExitStatus::Cancelled);
        session.rebuild();
        assert_interrupt_sends_nothing(session, peer, "a terminal row cannot be interrupted");
    }

    fn cancel_result(id: i64, state: NodeState) -> Frame {
        Frame::Response(marion_proto::Response::ok(
            RequestId::Number(id),
            &MethodResult::NodeCancel(NodeCancelResult { state }),
        ))
    }

    fn node_state(agent_id: AgentId, state: NodeState) -> Frame {
        Frame::Notification(marion_proto::Notification::new(Event::NodeState {
            agent_id,
            state,
            reap_state: ReapState::Live,
            ts: marion_core::encoding::SystemTime::from_unix_millis(0),
        }))
    }

    #[test]
    fn successful_cancel_response_blocks_repeat_until_authoritative_terminal_event() {
        let (mut session, mut peer, agent_id) = interrupt_session();
        session.dispatch_bytes(b"i").unwrap();
        assert!(peer_frame(&mut peer).is_some());

        session.absorb(cancel_result(
            2,
            NodeState::Exited(marion_core::contract::ExitStatus::Cancelled),
        ));
        assert_eq!(session.nodes[0].state, NodeState::Spawning);
        assert_eq!(
            session.pending_cancel.as_ref(),
            Some(&PendingCancel::AwaitingTerminal {
                agent_id: agent_id.clone(),
            })
        );
        session.dispatch_bytes(b"i").unwrap();
        assert_eq!(
            peer_frame(&mut peer),
            None,
            "an RPC result is not authoritative enough to permit a repeat cancel"
        );

        session.absorb(node_state(
            agent_id,
            NodeState::Exited(marion_core::contract::ExitStatus::Cancelled),
        ));
        assert!(session.pending_cancel.is_none());
    }

    #[test]
    fn cancel_responses_are_correlated_without_optimistic_terminal_state() {
        let (mut session, mut peer, agent_id) = interrupt_session();
        let selected = agent_id.0.clone();
        session.dispatch_bytes(b"i").unwrap();
        assert!(peer_frame(&mut peer).is_some());
        assert_eq!(session.nodes[0].state, NodeState::Spawning);
        assert!(
            session
                .status
                .as_deref()
                .unwrap()
                .contains("interrupt requested")
        );

        session.absorb(Frame::Response(marion_proto::Response::err(
            RequestId::Number(99),
            marion_proto::RpcError::conflict(&selected, "stale", "§6.7"),
        )));
        assert_eq!(
            session.pending_cancel.as_ref(),
            Some(&PendingCancel::Request {
                id: 2,
                agent_id: agent_id.clone(),
            })
        );
        assert_eq!(session.nodes[0].state, NodeState::Spawning);
        assert_eq!(session.tree.selected().unwrap().id, selected);

        session.absorb(Frame::Response(marion_proto::Response::err(
            RequestId::Number(2),
            marion_proto::RpcError::conflict(
                &agent_id.0,
                format!("already answered\n{}", "x".repeat(240)),
                "§6.7",
            ),
        )));
        assert!(session.pending_cancel.is_none());
        assert_eq!(session.nodes[0].state, NodeState::Spawning);
        assert_eq!(session.tree.selected().unwrap().id, selected);
        let failure = session.status.as_deref().unwrap();
        assert!(failure.starts_with("interrupt failed (Conflict): already answered "));
        assert!(failure.chars().all(|ch| !ch.is_control()));
        assert!(failure.chars().count() <= 160);

        session.dispatch_bytes(b"i").unwrap();
        assert_eq!(
            peer_frame(&mut peer),
            Some(Frame::Request(marion_proto::Request::new(
                RequestId::Number(3),
                Call::NodeCancel(marion_proto::params::NodeCancelParams {
                    agent_id: agent_id.clone(),
                }),
            )))
        );
        session.absorb(cancel_result(
            3,
            NodeState::Exited(marion_core::contract::ExitStatus::Cancelled),
        ));
        assert_eq!(
            session.pending_cancel.as_ref(),
            Some(&PendingCancel::AwaitingTerminal {
                agent_id: agent_id.clone(),
            })
        );
        assert_eq!(session.nodes[0].state, NodeState::Spawning);
        assert_eq!(session.tree.selected().unwrap().id, selected);
        assert!(
            session
                .status
                .as_deref()
                .unwrap()
                .contains("exited:cancelled")
        );

        session.absorb(node_state(
            agent_id,
            NodeState::Exited(marion_core::contract::ExitStatus::Cancelled),
        ));
        assert_eq!(
            session.nodes[0].state,
            NodeState::Exited(marion_core::contract::ExitStatus::Cancelled)
        );
        assert!(session.pending_cancel.is_none());
        assert_eq!(session.tree.selected().unwrap().id, selected);
    }

    #[test]
    fn terminal_upsert_can_win_the_cancel_response_without_losing_selection() {
        let (mut session, mut peer, agent_id) = interrupt_session();
        session.dispatch_bytes(b"i").unwrap();
        assert!(peer_frame(&mut peer).is_some());
        let mut terminal = session.nodes[0].clone();
        terminal.state = NodeState::Exited(marion_core::contract::ExitStatus::Cancelled);
        session.absorb(Frame::Notification(marion_proto::Notification::new(
            Event::NodeAdded {
                node: terminal,
                ts: marion_core::encoding::SystemTime::from_unix_millis(0),
            },
        )));
        assert_eq!(session.tree.selected().unwrap().id, agent_id.0);
        assert_eq!(
            session.pending_cancel.as_ref(),
            Some(&PendingCancel::Request {
                id: 2,
                agent_id: agent_id.clone(),
            }),
            "an authoritative notification arriving first must retain response correlation"
        );
        session.dispatch_bytes(b"i").unwrap();
        assert_eq!(
            peer_frame(&mut peer),
            None,
            "notification-before-response must not permit a duplicate cancel"
        );

        session.absorb(cancel_result(
            2,
            NodeState::Exited(marion_core::contract::ExitStatus::Cancelled),
        ));
        assert!(session.pending_cancel.is_none());
        assert_eq!(
            session.nodes[0].state,
            NodeState::Exited(marion_core::contract::ExitStatus::Cancelled)
        );
        assert_eq!(session.tree.selected().unwrap().id, agent_id.0);
    }

    #[test]
    fn a_non_cancelled_cancel_result_is_visible_but_never_applied_to_the_row() {
        let (mut session, mut peer, agent_id) = interrupt_session();
        session.dispatch_bytes(b"i").unwrap();
        assert!(peer_frame(&mut peer).is_some());
        session.absorb(cancel_result(
            2,
            NodeState::Exited(marion_core::contract::ExitStatus::Failed),
        ));

        assert!(session.pending_cancel.is_none());
        assert_eq!(session.nodes[0].state, NodeState::Spawning);
        assert_eq!(session.tree.selected().unwrap().id, agent_id.0);
        assert!(
            session
                .status
                .as_deref()
                .unwrap()
                .contains("returned Exited(Failed)")
        );
    }

    #[test]
    fn a_tree_frame_split_inside_utf8_by_a_socket_timeout_is_retained_and_decoded_once() {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_millis(20)))
            .unwrap();
        let lines = BufReader::new(stream.try_clone().unwrap());
        let mut session = Session {
            stream,
            lines,
            pending_line: Vec::new(),
            nodes: Vec::new(),
            tree: Tree::new(Vec::new()),
            focus: Focus::Tree,
            next_request_id: 2,
            pending_cancel: None,
            status: None,
        };
        let expected = Frame::Request(marion_proto::Request::new(
            RequestId::Text("東京🙂".into()),
            Call::TreeSubscribe(marion_proto::params::TreeSubscribeParams {}),
        ));
        let line = expected.to_line();
        let scalar = line
            .as_bytes()
            .windows("🙂".len())
            .position(|bytes| bytes == "🙂".as_bytes())
            .expect("serde_json preserves safe Unicode in a JSON string");
        let split = scalar + 1;
        assert!(!line.is_char_boundary(split));

        peer.write_all(&line.as_bytes()[..split]).unwrap();
        assert_eq!(
            session.next_frame().unwrap(),
            None,
            "a timeout after a partial frame is not a malformed frame"
        );
        peer.write_all(&line.as_bytes()[split..]).unwrap();
        assert_eq!(session.next_frame().unwrap(), Some(expected));

        let next = Frame::Request(marion_proto::Request::new(
            RequestId::Number(3),
            Call::TreeSubscribe(marion_proto::params::TreeSubscribeParams {}),
        ));
        peer.write_all(next.to_line().as_bytes()).unwrap();
        assert_eq!(session.next_frame().unwrap(), Some(next));
        assert_eq!(
            session.next_frame().unwrap(),
            None,
            "one complete frame is never replayed from the retained buffer"
        );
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
                    let doctor = crate::doctor::refine_for_probe(
                        harness,
                        capabilities_at(harness, version, &surfaces),
                        None,
                    );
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
        // round trip — so `permissions` is offered.
        let headless = summary("a", Harness::ClaudeCode, false, Some("2.1.223"));
        assert_eq!(offered(&headless), ["interrupt", "permissions"]);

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

    /// A repeated `tree/node-added` id is a full-summary upsert: it neither duplicates the row nor
    /// moves the cursor, and an ACP stage-two withdrawal can only narrow the three fields it types.
    #[test]
    fn a_same_id_capability_upsert_preserves_the_tree_and_greys_only_resume() {
        let nodes = vec![
            summary("root", Harness::Acp, false, Some("0.66.0")),
            summary("selected", Harness::Acp, false, Some("0.66.0")),
        ];
        let tree = build(&nodes, Some("selected"));
        let mut expected_actions = tree.selected().unwrap().actions.clone();
        let resume = expected_actions
            .iter_mut()
            .find(|action| action.name == "resume")
            .expect("stage one offers resume");
        assert!(resume.available);
        resume.available = false;

        let (stream, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let lines = std::io::BufReader::new(stream.try_clone().unwrap());
        let mut session = Session {
            stream,
            lines,
            pending_line: Vec::new(),
            nodes,
            tree,
            focus: Focus::Tree,
            next_request_id: 2,
            pending_cancel: None,
            status: None,
        };
        let mut refined = session.nodes[1].clone();
        refined.capability_retractions = Some(marion_core::CapabilityRetractions {
            fork: false,
            resume: true,
            view: false,
            steer: true,
        });
        session.absorb(Frame::Notification(marion_proto::Notification::new(
            Event::NodeAdded {
                node: refined,
                ts: marion_core::encoding::SystemTime::from_unix_millis(2_400),
            },
        )));

        assert_eq!(session.nodes.len(), 2, "an upsert must not append a row");
        assert_eq!(session.tree.rows(), 2);
        let selected = session.tree.selected().expect("the cursor survives");
        assert_eq!(selected.id, "selected");
        assert_eq!(
            selected.actions, expected_actions,
            "only the typed resume withdrawal may narrow the stage-one answer"
        );
    }

    #[test]
    fn capability_retractions_do_not_narrow_a_non_acp_node() {
        let mut node = summary("claude", Harness::ClaudeCode, false, Some("2.1.223"));
        let stage_one = offered(&node);
        node.capability_retractions = Some(marion_core::CapabilityRetractions {
            fork: true,
            resume: true,
            view: true,
            steer: true,
        });
        assert_eq!(
            offered(&node),
            stage_one,
            "an ACP handshake record is not authority over another harness"
        );
    }

    #[test]
    fn only_exact_measured_opencode_acp_evidence_enables_steer() {
        let acp = Harness::Acp;
        let opencode = "acp-opencode";
        let exact = Some("1.17.3");
        for (case, harness, agent_type, version, retracted, expected) in [
            ("exact witness", acp, opencode, exact, Some(false), true),
            (
                "missing durable refinement",
                acp,
                opencode,
                exact,
                None,
                false,
            ),
            ("durably retracted", acp, opencode, exact, Some(true), false),
            (
                "wrong typed ACP agent",
                acp,
                "acp-claude",
                exact,
                Some(false),
                false,
            ),
            (
                "unknown ACP agent",
                acp,
                "unknown-acp",
                exact,
                Some(false),
                false,
            ),
            (
                "wrong version",
                acp,
                opencode,
                Some("1.17.2"),
                Some(false),
                false,
            ),
            ("missing version", acp, opencode, None, Some(false), false),
            (
                "non-ACP harness",
                Harness::OpenCode,
                opencode,
                exact,
                Some(false),
                false,
            ),
        ] {
            let mut node = summary("child", harness, false, version);
            node.agent_type = agent_type.into();
            node.capability_retractions =
                retracted.map(|steer| marion_core::CapabilityRetractions {
                    fork: false,
                    resume: false,
                    view: false,
                    steer,
                });
            assert_eq!(
                offered(&node)
                    .iter()
                    .any(|capability| capability == "steer"),
                expected,
                "case={case}"
            );
        }
    }

    #[test]
    fn operator_steer_requires_a_live_owned_node_with_a_turn_in_flight() {
        let mut node = summary("child", Harness::Acp, false, Some("1.17.3"));
        node.agent_type = "acp-opencode".into();
        node.capability_retractions = Some(marion_core::CapabilityRetractions {
            fork: false,
            resume: false,
            view: false,
            steer: false,
        });
        node.parent_id = Some(AgentId("root".into()));
        for (state, expected) in [
            (NodeState::Running, true),
            (NodeState::Blocked(BlockReason::Permission), true),
            (NodeState::Blocked(BlockReason::Elicitation), true),
            (NodeState::Idle, false),
            (NodeState::Blocked(BlockReason::Descendants), false),
        ] {
            node.state = state;
            assert_eq!(tree_action_available(&node, "steer"), expected, "{state:?}");
        }
        node.state = NodeState::Running;
        node.parent_id = None;
        assert!(!tree_action_available(&node, "steer"));
        node.parent_id = Some(AgentId("root".into()));
        node.reap_state = ReapState::Orphaned;
        assert!(!tree_action_available(&node, "steer"));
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

    /// A human label is presentation only: the snapshot-unique id suffix stays visible while the
    /// complete id remains the row key used by selection and, downstream, attach.
    #[test]
    fn labels_keep_id_context_without_becoming_node_identity() {
        let root_id = "018f7b18-7f6a-7c61-9d4f-8e6c1d2a3b4c";
        let child_id = "f17d2c04-88a1-4e2c-a6b9-3d5f7a9c0e12";
        let mut named = summary(root_id, Harness::Codex, false, None);
        named.name = Some("release shepherd".into());
        let mut unnamed = summary(child_id, Harness::Codex, false, None);
        unnamed.parent_id = Some(AgentId(root_id.into()));

        let tree = build(&[named, unnamed], Some(child_id));
        assert_eq!(
            tree.selected().map(|node| node.id.as_str()),
            Some(child_id),
            "a composed label never changes full-id navigation"
        );
        assert_eq!(
            tree.lines(),
            [
                "2a3b4c · release shepherd [idle]",
                "  └ 9c0e12 · codex-impl [idle]",
            ],
            "labels are presentation beside entropy-bearing id context"
        );
    }

    #[test]
    fn identity_tokens_are_shortest_unique_suffixes_and_ignore_snapshot_order() {
        let a = summary(
            "0198d2e4-7a00-7000-8000-00000000a1b2",
            Harness::Codex,
            false,
            None,
        );
        let b = summary(
            "0198d2e4-7a00-7000-8000-00000000c3d4",
            Harness::Codex,
            false,
            None,
        );
        let collision = summary(
            "0198d2e4-7a00-7000-8000-00000100a1b2",
            Harness::Codex,
            false,
            None,
        );

        assert_eq!(
            identity_tokens(&[a.clone(), b.clone()]),
            ["00a1b2", "00c3d4"]
        );
        assert_eq!(
            identity_tokens(&[a.clone(), collision.clone(), b.clone()]),
            ["000a1b2", "100a1b2", "00c3d4"],
            "only colliding six-character suffixes lengthen"
        );
        assert_eq!(
            identity_tokens(&[b, collision, a]),
            ["00c3d4", "100a1b2", "000a1b2"],
            "tokens derive from ids, never input-order ordinals"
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

        let mut t = build(&nodes, None);
        assert_eq!(
            t.rows(),
            nodes.len(),
            "a live node the journal records is missing"
        );
        for n in &nodes {
            assert!(
                t.select(&n.agent_id.0),
                "`{}` is not addressable as a row",
                n.agent_id.0
            );
        }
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

    #[test]
    fn a_state_is_labelled_by_the_more_specific_of_the_two_fields() {
        use marion_core::contract::ExitStatus;
        assert_eq!(state_label(NodeState::Idle, ReapState::Live), "idle");
        assert_eq!(
            state_label(NodeState::Running, ReapState::Orphaned),
            "orphaned",
            "§7.2: orphaned is not an exit, so it is its own word"
        );
        assert_eq!(
            state_label(NodeState::Exited(ExitStatus::Ok), ReapState::Orphaned),
            "exited:ok",
            "an exit is the more specific fact"
        );
        assert!(
            state_label(
                NodeState::Blocked(marion_core::node::BlockReason::Permission),
                ReapState::Live
            )
            .contains("permission")
        );
    }
}

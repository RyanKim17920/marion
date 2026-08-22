//! **§9's M3 criteria C1 and C2, end to end: a real `claude` and a real `codex` in panes marion
//! owns, driven over the socket by a real `marion attach`.**
//!
//! Every other pty test in this workspace drives `/bin/sh` and registers its host by hand. These
//! start nothing by hand: `marion run <harness> --pane` is a subprocess, the supervisor it wakes is
//! a subprocess, `marion attach` is a third — and the only thing this file constructs is the
//! **operator's terminal**, because there has to be one and a test harness has no tty of its own.
//!
//! Two harnesses and one bed, because the criteria are two readings of one seam and the second is
//! not reachable through the first: C2's subject is codex for a measured reason (§5.3) — it keeps
//! its session on the **main** screen and emits `ESC[3J` on every resize, while Claude Code enters
//! its own alternate screen seconds after boot and an alternate screen has no scrollback to lose.
//!
//! # What each clause of C1 is made to mean here
//!
//! * **bytes rendering** — asserted on the operator's own pty master, not on the node's recording.
//!   The node's `pty.cast` proves claude wrote something; only the operator's master proves marion
//!   emulated it and painted it back out. Those are different failures and one of them is
//!   `marion attach` rendering a blank screen for ever.
//! * **a keystroke arriving** — asserted at the far end, in the node's `pty.cast` `i` record. A
//!   `node/pty-write` that the supervisor accepted and never wrote to the master would satisfy any
//!   assertion made on the client side.
//! * **a resize taking effect** — asserted as an `r` record carrying the operator's geometry. Not
//!   the client's local grid: §5.3 gives the node one writer and the geometry is part of what that
//!   means, so the thing being tested is that `TIOCSWINSZ` reached the one master.
//! * **detach leaves the node running** — §7.3.1. Asserted on the supervisor's own tree over a
//!   *separate* connection, after the attaching process has exited.
//! * **the alt-screen switch handled** — asserted as an *agreement*: marion's grid must be on
//!   whichever screen the node's own bytes put it on, taking the switch when told and inventing
//!   none when not. Stated that way because the harness moved — see the clause in the test.
//! * **the mouse through** — asserted as an SGR-1006 press and release written to the operator's
//!   pty master and read back out of the node's `i` record, press and release both.
//!
//! # What this file does not cover, and where it is covered instead
//!
//! **Covered here**: a real `claude` in a marion-owned pane; a client attaching; bytes rendering;
//! the pre-alt-screen trust dialog rendered on the main screen (§9 names that clause explicitly,
//! and it is this file's render anchor); a keystroke arriving *and changing what the node does*; a
//! resize reaching the one master and the client repainting at the new geometry; a click reaching
//! the node intact; marion's own alternate-screen restore not depending on the node's; and detach
//! leaving the node running.
//!
//! **Not covered here, named rather than left to be assumed:**
//!
//! * **the alt-screen switch's *positive* direction, live.** claude 2.1.225 takes no switch at all
//!   — probed 2026-08-08, zero `?1049h` over a boot, a trust dialog, a turn and a resize — so the
//!   agreement asserted here can only catch a spurious switch on this version. The direction that
//!   needs a harness that switches is pinned over the committed 2.1.220 captures, in
//!   `marion-term/tests/replay.rs::the_alt_screen_switch_is_handled_including_the_restore_that_never_arrives`.
//! * **the mouse's *enabling* leg, live.** No harness marion can pane asks for a mouse today:
//!   2.1.225 enables no tracking mode and codex never has (§5.3). 2.1.220 enabled all four, so
//!   `attach.rs`'s `the_nodes_mouse_modes_are_mirrored_onto_the_operators_terminal` pins the mirror
//!   against those sequences rather than against a harness that stopped sending them.
//! * **permission prompt correct** — a pane's permission ask is answered *in the pane*, by the
//!   operator, in the harness's own dialog. That reading is not a shrug: `compile_pane`
//!   deliberately omits `--permission-prompt-tool stdio`, which is the flag that would route the
//!   ask to marion instead (§5.2, §11 item 22), and `marion-harness`'s
//!   `the_pane_argv_is_a_tui_with_the_headless_shape_isolation` asserts the omission. What is left
//!   is the dialog itself, and provoking one needs a paned node **granted a tool it must ask
//!   about**.
//!
//!   This used to read *"today a pane compiles `--tools \"\"`, so claude has nothing to ask
//!   permission for"*. That was false about panes: `claude_code::compile_pane` passes `spec.tools`
//!   through, and `marion run claude-impl --pane` over a git repository compiles
//!   `--tools Read,Write`. The empty axis belonged to the **`claude` agent type**, not to the pane
//!   shape. The true obstacle is one axis further on and is asserted rather than described, in
//!   `marion-harness`'s
//!   `a_paned_node_compiles_its_grant_on_both_axes_and_names_no_permission_prompt_tool`: §3.1's
//!   two axes come from one declaration, so the same names land in `--allowedTools`, which is
//!   pre-approval — a paned node is already allowed to use every tool it has. `MILESTONES.md`'s
//!   M3 entry carries the correction and the two probes the manual session should try.
//! * **the recorded 10-minute manual session** C1 names. A human has to sit at a screen for it;
//!   nothing here or anywhere else can stand in, and C1 is not met without it. `MILESTONES.md`'s
//!   M3 entry carries the runbook.
//!
//! # Running it
//!
//! ```sh
//! cargo test -p marion-supervisor --test pane_attach
//! ```
//!
//! Needs a real `claude` **and** a real `codex` on `PATH` and does **not** skip when either is
//! missing, for the reason `journal_wiring.rs` gives. Every model call is served by the
//! CannedServer: no paid tokens.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus as ProcessExitStatus};
use std::time::{Duration, Instant};

use marion_core::contract::{AgentId, ExitStatus};
use marion_core::node::{NodeState, ReapState};
use marion_proto::{Call, Frame, Method, MethodResult, Outcome, Request, RequestId};
use marion_provider::{CannedServer, Config, Script};
use marion_supervisor::journal::read_path;
use marion_supervisor::pty::{PtyHost, PtyMaster, StdinPlan, WinSize, spawn_pty};
use marion_supervisor::socket::{SocketPaths, read_identity, socket_paths};
use marion_testsupport::{
    Liveness, alive, fixture_repo, liveness, on_path, pinned_version, scratch, survivors, sweep,
};

unsafe extern "C" {
    fn getuid() -> u32;
}

/// How long anything here may take before it is a failure. Never a verdict: every assertion below
/// is over a byte, a record or a node's state, and no failure may be repaired by widening this.
const BOUND: Duration = Duration::from_secs(180);

/// The root's wall-clock bound. On a pane `--timeout` *is* the wall clock (there is no `Blocked`
/// state to budget on a node with no typed control plane), so this is how long the node lives if
/// nothing kills it — long enough for an attach, a keystroke, a resize and a detach, and short
/// enough that a failed run cleans itself up.
const ROOT_SECS: &str = "150";

/// Seeded into claude's composer by `compile_pane`, and therefore the string that must appear on
/// the operator's screen if marion is rendering the pane at all. Deliberately one unbroken token:
/// a TUI may wrap around spaces, and an assertion that a *phrase* survived word-wrap is an
/// assertion about the harness's layout engine rather than about marion.
const PROMPT_MARK: &str = "MARIONPANEPROMPT7f3c";

/// Typed into the pane by the test. **No carriage return**: this asserts a keystroke *arrived*, and
/// submitting a turn would make the assertion depend on what the canned provider said next.
const TYPED_MARK: &str = "MARIONTYPED9a2b";

/// Typed by the **second** operator, after the first has detached. Distinct from `TYPED_MARK` so
/// that finding it in the node's recording cannot be the first client's keystroke read twice.
const SECOND_MARK: &str = "MARIONAGAIN4e71";

/// The operator's terminal, in the geometry `PANE_SIZE` is not. Different from the launcher's 80x24
/// on purpose — the first thing `marion attach` does is forward its own size, so a test that used
/// 80x24 could not tell a resize that worked from one that never happened.
const OPERATOR_SIZE: WinSize = WinSize {
    cols: 100,
    rows: 30,
};

/// The shipped tree's real compact viewport. Kept distinct from every pane geometry so entering
/// the selected node also proves the same operator PTY, rather than a coincidentally equal one,
/// is handed from the tree screen to the attach path and back.
const TREE_OPERATOR_SIZE: WinSize = WinSize { cols: 96, rows: 12 };

/// The size the test resizes the operator's terminal to, mid-attach.
const RESIZED: WinSize = WinSize {
    cols: 112,
    rows: 34,
};

/// A left-button press at row 5, column 12, in SGR-1006 — one-based on the wire, which is what a
/// real terminal emits and therefore what this test must emit to stand in for one.
const MOUSE_PRESS: &str = "\u{1b}[<0;12;5M";

/// The matching release. Lowercase `m` is SGR-1006's whole reason for existing over X10, where
/// every release is button 3 and a child cannot tell which button came up.
const MOUSE_RELEASE: &str = "\u{1b}[<0;12;5m";

// ---------------------------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------------------------

/// Everything a paned run leaves behind, undone whether the test passes or not.
///
/// A guard rather than trailing statements, for `marion_testsupport::Scratch`'s reason: a failing
/// assertion unwinds straight past cleanup, so the runs that leak are exactly the runs that failed.
/// **The node is not this guard's child** — `marion run --pane` returns the moment the node exists
/// and the supervisor owns it from then on, which is the property under test — so the sweep is by
/// scratch-path needle rather than by pid.
struct Leftovers {
    needle: String,
    /// §2's shared fallback cannot be removed with Scratch. When a test deliberately exercises it,
    /// remove only this project's exact artifacts after every matching process has been reaped.
    fallback_paths: Option<SocketPaths>,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        // Waited on, not merely signalled: the `Scratch` guard removes this tree the moment this
        // returns, and a SIGKILLed process can still land the write it was already inside.
        let survivors = sweep(&self.needle);
        if survivors.is_empty()
            && let Some(paths) = &self.fallback_paths
        {
            for path in [
                paths.socket(),
                paths.native_bootstrap(),
                paths.identity(),
                paths.log(),
                paths.lock(),
            ] {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Start the paned root and **return when it exists**, which is `marion run --pane`'s whole
/// contract: a node an operator is about to attach to is not a node this call should hold.
///
/// `agent_type` is a parameter because C1 and C2 name two different harnesses and share one bed.
fn start_paned_run(
    agent_type: &str,
    prompt: &str,
    dir: &Path,
    repo: &Path,
    state: &Path,
    base_url: &str,
    path_env: Option<&str>,
) -> AgentId {
    start_paned_run_with_report(agent_type, prompt, dir, repo, state, base_url, path_env).0
}

/// The same shipped run, retaining the human report for assertions about recovery guidance.
fn start_paned_run_with_report(
    agent_type: &str,
    prompt: &str,
    dir: &Path,
    repo: &Path,
    state: &Path,
    base_url: &str,
    path_env: Option<&str>,
) -> (AgentId, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_marion"));
    command
        .args([
            "run",
            agent_type,
            // The flag under test. Without it this is M1's launch, byte for byte.
            "--pane",
            "--prompt",
            prompt,
            "--repo",
            &repo.to_string_lossy(),
            "--state-dir",
            &state.to_string_lossy(),
            "--base-url",
            base_url,
            "--canned",
            "--timeout",
            ROOT_SECS,
        ])
        .current_dir(dir);
    if let Some(path_env) = path_env {
        // Command-local on purpose: tests in this binary run concurrently, and changing the
        // process environment would let an unrelated real-harness test inherit this shim.
        command.env("PATH", path_env);
    }
    let out = command.output().expect("marion run starts");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "`marion run {agent_type} --pane` failed: {}\n{err}",
        out.status
    );
    // The one thing this call is for, besides the node: telling the operator how to reach it.
    assert!(
        err.contains("marion attach "),
        "a paned run must name the attach that reaches it, or the node it just started is \
         unreachable by anything but a `tree/subscribe`:\n{err}"
    );
    let agent = paned_agent(&err);
    let root_line = format!("marion: root {} (", agent.0);
    assert!(
        err.lines().any(|line| line.starts_with(&root_line)),
        "the attach guidance named {agent:?}, but no successful root line named it:\n{err}"
    );
    (agent, err)
}

/// The one exact machine-readable token inside the otherwise human-facing run report.
fn paned_agent(stderr: &str) -> AgentId {
    const PREFIX: &str = "marion: attach with `marion attach ";
    let mut found = stderr.lines().filter_map(|line| {
        line.strip_prefix(PREFIX)
            .and_then(|rest| rest.strip_suffix('`'))
    });
    let id = found
        .next()
        .unwrap_or_else(|| panic!("the run printed no exact attach command:\n{stderr}"));
    assert!(
        found.next().is_none(),
        "the run printed more than one exact attach command:\n{stderr}"
    );
    assert!(
        !id.is_empty() && id.split_whitespace().count() == 1 && !id.contains('`'),
        "the attach command did not carry one opaque AgentId token: {id:?}"
    );
    AgentId(id.to_string())
}

// ---------------------------------------------------------------------------------------------
// A client of the supervisor: used only to find the node and to ask whether it is still running
// ---------------------------------------------------------------------------------------------

/// **Deliberately never attaches.** `node/attach` leases the write half, and the whole point of
/// this file is that the *real* client holds it. A helper that attached here would be competing
/// with the process under test for the keyboard.
struct Client {
    sock: UnixStream,
    lines: BufReader<UnixStream>,
    next_id: i64,
}

impl Client {
    fn dial(paths: &SocketPaths) -> Client {
        let sock = UnixStream::connect(paths.socket()).expect("the supervisor is listening");
        sock.set_read_timeout(Some(BOUND)).unwrap();
        let lines = BufReader::new(sock.try_clone().unwrap());
        Client {
            sock,
            lines,
            next_id: 1,
        }
    }

    fn tree(&mut self) -> Vec<marion_proto::NodeSummary> {
        let id = self.next_id;
        self.next_id += 1;
        let f = Frame::Request(Request::new(
            RequestId::Number(id),
            Call::TreeSubscribe(marion_proto::params::TreeSubscribeParams {}),
        ));
        self.sock.write_all(f.to_line().as_bytes()).unwrap();
        self.sock.flush().unwrap();
        loop {
            let mut line = String::new();
            let n = self.lines.read_line(&mut line).expect("a frame arrives");
            assert!(n > 0, "the supervisor closed the connection");
            match Frame::from_line(&line).expect("well-formed frames") {
                Frame::Notification(_) => continue,
                Frame::Response(r) => {
                    let Outcome::Result(body) = r.outcome else {
                        panic!("tree/subscribe was refused")
                    };
                    let MethodResult::TreeSubscribe(s) =
                        Method::TreeSubscribe.decode_result(&body).unwrap()
                    else {
                        panic!("wrong result")
                    };
                    return s.nodes;
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The operator's terminal
// ---------------------------------------------------------------------------------------------

/// `marion attach`, running on a pty this test owns — which is the only way to drive the real
/// client: it refuses to start without a terminal, and rightly so.
///
/// The recording is a second `PtyHost`, so what the operator "saw" is a file this test can read
/// back the same way `pty.cast` is read back for the node. Two hosts, two casts, one direction of
/// travel between them.
struct Operator {
    host: PtyHost,
    cast: PathBuf,
    size: WinSize,
}

impl Operator {
    fn attach(dir: &Path, repo: &Path, state: &Path, agent: &AgentId) -> Operator {
        let cast = dir.join("operator.cast");
        let master = PtyMaster::open(OPERATOR_SIZE).expect("the operator's pty");
        let host = PtyHost::start(
            AgentId("operator".into()),
            master,
            &cast,
            OPERATOR_SIZE,
            "xterm-256color",
            Instant::now(),
        )
        .expect("recording the operator's screen");

        let mut cmd = Command::new(env!("CARGO_BIN_EXE_marion"));
        cmd.args([
            "attach",
            &agent.0,
            "--repo",
            &repo.to_string_lossy(),
            "--state-dir",
            &state.to_string_lossy(),
        ])
        .current_dir(dir)
        .env("TERM", "xterm-256color");

        // The witness is the pane shape's, exactly as `root::launch_terminal` obtains it: a client
        // that is a full-screen TUI is a node with a display plane, whatever else it is.
        let witness = marion_harness::ExecutionSurfaces::opaque()
            .display_plane()
            .expect("the opaque shape declares a display plane");
        let child = spawn_pty(
            witness,
            &mut cmd,
            host.master(),
            StdinPlan::TerminalSlave,
            None,
        )
        .expect("marion attach starts on the operator's pty");
        host.adopt(child);
        Operator {
            host,
            cast,
            size: OPERATOR_SIZE,
        }
    }

    fn tree(dir: &Path, repo: &Path, state: &Path) -> Operator {
        let cast = dir.join("tree-attach-operator.cast");
        let master = PtyMaster::open(TREE_OPERATOR_SIZE).expect("the tree operator's pty");
        let host = PtyHost::start(
            AgentId("tree-attach-operator".into()),
            master,
            &cast,
            TREE_OPERATOR_SIZE,
            "xterm-256color",
            Instant::now(),
        )
        .expect("recording the tree operator's screen");

        let mut cmd = Command::new(env!("CARGO_BIN_EXE_marion"));
        cmd.args([
            "tree",
            "--repo",
            &repo.to_string_lossy(),
            "--state-dir",
            &state.to_string_lossy(),
        ])
        .current_dir(dir)
        .env("TERM", "xterm-256color");

        let witness = marion_harness::ExecutionSurfaces::opaque()
            .display_plane()
            .expect("the full-screen tree declares a display plane");
        let child = spawn_pty(
            witness,
            &mut cmd,
            host.master(),
            StdinPlan::TerminalSlave,
            None,
        )
        .expect("marion tree starts on the operator's pty");
        host.adopt(child);
        Operator {
            host,
            cast,
            size: TREE_OPERATOR_SIZE,
        }
    }

    /// **What the operator can read**, not what arrived on the wire.
    ///
    /// The distinction is the whole point of asserting here. A TUI addresses every word by cursor
    /// position — `trust\x1b[15;20Hthis\x1b[15;25Hfolder` — so a substring search over the byte
    /// stream cannot find a sentence that is plainly on the screen, and a search that *did* match
    /// would be matching a byte marion forwarded rather than a cell marion painted. So the bytes
    /// are put back through a terminal emulator and the grid is read out, which is the operation a
    /// human eye performs.
    fn screen(&self) -> String {
        let term = self.term();
        let mut lines = term.scrollback_lines();
        lines.extend(term.viewport_lines());
        lines.join("\n")
    }

    fn term(&self) -> marion_term::Term {
        let mut term = marion_term::Term::with_options(
            marion_term::Size::new(self.size.cols as usize, self.size.rows as usize),
            marion_tui::grid_options(),
        );
        for (code, data) in cast_records(&self.cast) {
            match code.as_str() {
                "o" => term.advance(data.as_bytes()),
                "r" => resize_from(&mut term, &data),
                _ => {}
            }
        }
        term
    }

    /// Whether the decoded operator grid displayed `needle` at any recorded output boundary.
    ///
    /// Terminal End can restore the main screen immediately after the last pane repaint. Reading
    /// only the final grid would then erase the very DONE frame whose rendering is the witness, so
    /// this replays the real operator cast cumulatively and inspects each actual rendered state.
    fn rendered(&self, needle: &str) -> bool {
        let mut term = marion_term::Term::with_options(
            marion_term::Size::new(self.size.cols as usize, self.size.rows as usize),
            marion_tui::grid_options(),
        );
        for (code, data) in cast_records(&self.cast) {
            match code.as_str() {
                "o" => term.advance(data.as_bytes()),
                "r" => resize_from(&mut term, &data),
                _ => continue,
            }
            let mut lines = term.scrollback_lines();
            lines.extend(term.viewport_lines());
            if lines.join("\n").contains(needle) {
                return true;
            }
        }
        false
    }

    /// The raw byte stream, for the one assertion that is genuinely about bytes: marion attach's
    /// own read-only banner, which it writes before any emulator exists.
    fn seen(&self) -> String {
        cast_text(&self.cast, "o")
    }

    fn type_in(&self, bytes: &[u8]) {
        self.host
            .master()
            .write_all(bytes)
            .expect("writing to the operator's terminal");
    }

    fn child_pid(&self) -> i32 {
        self.host
            .child_pid()
            .expect("the operator process has not been reaped")
    }

    /// The operator drags the corner of their window. `TIOCSWINSZ` on the operator's master is what
    /// delivers `SIGWINCH` to `marion attach`, which is the signal its resize path is written
    /// against — a test that called some marion function directly would be testing the function it
    /// is trying to prove is reached.
    fn resize_window(&self, size: WinSize) {
        self.host
            .master()
            .set_size(size)
            .expect("resizing the operator's terminal");
    }

    /// **Asked through the host, which reaps.** `kill(pid, 0)` succeeds against a *zombie*, and
    /// nothing else in this test ever waits on `marion attach` — so a liveness probe by signal
    /// would report a client that exited cleanly as still running, for ever.
    fn exited(&self) -> bool {
        self.exit_status().is_some()
    }

    fn exit_status(&self) -> Option<ProcessExitStatus> {
        if !self
            .host
            .poll_exited_unreaped()
            .expect("polling the attaching client")
        {
            return None;
        }
        self.host
            .shutdown()
            .expect("reaping the exited attaching client")
    }
}

// ---------------------------------------------------------------------------------------------
// Reading a cast
// ---------------------------------------------------------------------------------------------

/// Every record of one code in an asciicast, concatenated. `o` is what the terminal showed, `i` is
/// what was typed into it, `r` is each geometry it was resized to.
fn cast_text(path: &Path, code: &str) -> String {
    cast_records(path)
        .into_iter()
        .filter(|(c, _)| c == code)
        .map(|(_, d)| d)
        .collect()
}

fn cast_records(path: &Path) -> Vec<(String, String)> {
    let Ok(s) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    s.lines()
        .skip(1)
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| {
            let a = v.as_array()?;
            Some((
                a.get(1)?.as_str()?.to_string(),
                a.get(2)?.as_str()?.to_string(),
            ))
        })
        .collect()
}

fn until(mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + BOUND;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    cond()
}

fn paths_for(state: &Path, repo: &Path) -> SocketPaths {
    socket_paths(
        state,
        &marion_supervisor::socket::project_root(repo),
        // SAFETY: no arguments, no pointers.
        unsafe { getuid() },
    )
}

/// **An empty script, and that is the design rather than an omission.**
///
/// This pane never submits a turn: the test types into the composer and never presses return
/// after the trust dialog, because what C1 asks is whether a keystroke *arrives*, and submitting
/// would make every assertion after it depend on what a model said. So the provider is here to be
/// the endpoint a canned credential can point at, and nothing else. A script carrying a root turn
/// would advertise a turn that is never taken, and the next reader would take its absence for a
/// failure of this test instead of for its shape.
fn script() -> Script {
    Script::default()
}

// ---------------------------------------------------------------------------------------------
// A user-facing natural exit
// ---------------------------------------------------------------------------------------------

const NATURAL_PROMPT: &str = "MARION-PANE-NATURAL-PROMPT-2d7f";
const NATURAL_READY: &str = "MARION-PANE-NATURAL-READY-1a8c";
const NATURAL_DONE: &str = "MARION-PANE-NATURAL-DONE-6e4b";
const TREE_PING: &str = "PING";
const TREE_PONG: &str = "MARION-PANE-TREE-PONG-3c91";
const SHIM_WATCHDOG_SECS: u64 = 60;

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

struct MortalCodex {
    path_env: String,
    pid: PathBuf,
    argv: PathBuf,
    codex_home: PathBuf,
    input: PathBuf,
    watchdog_pid: PathBuf,
    timer_pid: PathBuf,
    release: PathBuf,
    gate_helper_pids: PathBuf,
}

/// A deterministic TUI-shaped external boundary, not a replacement for the production path.
///
/// Its watchdog owns no terminal descriptor: the whole subshell redirects all three standard
/// streams before it forks `/bin/sleep`, and the main shim kills and waits it on every normal exit.
fn mortal_codex(root: &Path) -> MortalCodex {
    for dir in ["/usr/bin", "/bin"] {
        assert!(
            !Path::new(dir).join("codex").exists(),
            "{dir} holds a `codex`, so a broken shim could fall through to a real harness"
        );
    }

    let shim_dir = root.join("bin");
    std::fs::create_dir_all(&shim_dir).expect("the shim directory");
    let pid = root.join("shim.pid");
    let argv = root.join("shim.argv");
    let codex_home = root.join("shim.codex-home");
    let input = root.join("shim.input");
    let watchdog_pid = root.join("shim.watchdog.pid");
    let timer_pid = root.join("shim.timer.pid");
    let release = root.join("shim.release");
    let gate_helper_pids = root.join("shim.gate-helper.pids");
    let bin = shim_dir.join("codex");
    let sleep_bin = shim_dir.join("marion-pane-sleep");
    std::os::unix::fs::symlink("/bin/sleep", &sleep_bin)
        .expect("the watchdog sleep has a scratch-visible argv[0]");
    let body = format!(
        r#"#!/bin/sh
case "${{1-}}" in
  --version) printf '%s\n' 'codex-cli 0.146.0-marion-pane-shim'; exit 0 ;;
esac
printf '%s\n' "$$" > {pid}
printf '%s\n' "$@" > {argv}
printf '%s\n' "${{CODEX_HOME-}}" > {codex_home}

shim_pid=$$
/bin/sh -c '
  parent=$1
  timer=
  cleanup_watchdog() {{
    if [ -n "${{timer-}}" ]; then
      kill "$timer" 2>/dev/null || :
      wait "$timer" 2>/dev/null || :
    fi
  }}
  trap "cleanup_watchdog; exit 0" HUP INT TERM
  {sleep_bin} {watchdog_secs} &
  timer=$!
  printf "%s\n" "$timer" > {timer_pid}
  wait "$timer"
  current=$(ps -o ppid= -p "$$")
  if [ "$current" -eq "$parent" ] 2>/dev/null; then
    kill -TERM "$parent"
  fi
' marion-pane-watchdog "$shim_pid" </dev/null >/dev/null 2>&1 &
watchdog=$!
printf '%s\n' "$watchdog" > {watchdog_pid}
cleanup() {{
  kill "$watchdog" 2>/dev/null || :
  wait "$watchdog" 2>/dev/null || :
}}
trap cleanup EXIT
trap 'exit 124' HUP INT TERM

while [ ! -s {timer_pid} ]; do
  if ! kill -0 "$watchdog" 2>/dev/null; then
    wait "$watchdog" 2>/dev/null || :
    exit 127
  fi
done

printf '%s\n' '{ready}'
line=
if ! IFS= read -r line; then
  exit 125
fi
printf '%s\n' "$line" > {input}
case "$line" in
  exit) ;;
  {tree_ping})
    printf '%s\n' '{tree_pong}'
    while [ ! -s {release} ]; do
      {sleep_bin} 0.05 &
      gate_helper=$!
      printf '%s\n' "$gate_helper" >> {gate_helper_pids}
      wait "$gate_helper"
    done
    ;;
  *) exit 126 ;;
esac
printf '%s\n' '{done}'
exit 0
"#,
        pid = shell_quote(&pid),
        argv = shell_quote(&argv),
        codex_home = shell_quote(&codex_home),
        input = shell_quote(&input),
        watchdog_pid = shell_quote(&watchdog_pid),
        timer_pid = shell_quote(&timer_pid),
        release = shell_quote(&release),
        gate_helper_pids = shell_quote(&gate_helper_pids),
        sleep_bin = shell_quote(&sleep_bin),
        watchdog_secs = SHIM_WATCHDOG_SECS,
        ready = NATURAL_READY,
        tree_ping = TREE_PING,
        tree_pong = TREE_PONG,
        done = NATURAL_DONE,
    );
    std::fs::write(&bin, body).expect("the codex shim");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))
        .expect("the codex shim is executable");

    MortalCodex {
        path_env: format!("{}:/usr/bin:/bin", shim_dir.to_string_lossy()),
        pid,
        argv,
        codex_home,
        input,
        watchdog_pid,
        timer_pid,
        release,
        gate_helper_pids,
    }
}

fn recorded_pid(path: &Path, owner: &str) -> i32 {
    let pid = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("READY must follow the {owner} pid record: {error}"))
        .trim()
        .parse()
        .unwrap_or_else(|error| panic!("the {owner} recorded a non-numeric pid: {error}"));
    assert!(pid > 1, "the {owner} recorded an invalid pid: {pid}");
    pid
}

fn recorded_pids(path: &Path, owner: &str) -> Vec<i32> {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("the {owner} pid ledger must be readable: {error}"));
    let pids = text
        .lines()
        .map(|line| {
            let pid = line
                .parse::<i32>()
                .unwrap_or_else(|error| panic!("the {owner} recorded a non-numeric pid: {error}"));
            assert!(pid > 1, "the {owner} recorded an invalid pid: {pid}");
            pid
        })
        .collect::<Vec<_>>();
    assert!(!pids.is_empty(), "the {owner} pid ledger was empty");
    pids
}

fn term_columns(term: &marion_term::Term, y: u16, from: u16, to: u16) -> String {
    let buffer = marion_term::render(term);
    let mut text = (from..to)
        .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
        .collect::<String>();
    text.truncate(text.trim_end().len());
    text
}

fn tree_row_is_selected(term: &marion_term::Term, y: u16) -> bool {
    let buffer = marion_term::render(term);
    (0..marion_tui::tree::TREE_COLUMN).all(|x| {
        buffer[(x, y)]
            .style()
            .add_modifier
            .contains(ratatui::style::Modifier::REVERSED)
    })
}

fn screen_switches(output: &str) -> (usize, usize) {
    (
        output.matches("\u{1b}[?1049h").count(),
        output.matches("\u{1b}[?1049l").count(),
    )
}

/// The shipped construction boundary, not a handler fixture: a real `marion run` starts detached
/// stage three on §2's overflow path, then prints the guidance returned by that supervisor.
///
/// Mutation: pass `ProjectDir::supervisor_sock()` (or any path other than `Serving::path()`) from
/// `run_stage_three` into `RegistryHandle`.
#[test]
fn a_shipped_overflow_run_prints_the_socket_stage_three_actually_bound() {
    let dir = scratch("pane-overflow-guidance");
    let root_dir = dir.to_path_buf();
    let shim = mortal_codex(&root_dir);
    let repo = fixture_repo(&root_dir);
    let state = root_dir.join("s".repeat(100));
    let paths = paths_for(&state, &repo);
    assert!(
        paths.overflow().is_some(),
        "the shipped regression must force §2's overflow branch: {}",
        state.display()
    );
    let primary = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    )
    .supervisor_sock();
    assert_ne!(paths.socket(), primary);
    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: root_dir.join("provider-requests.jsonl"),
        script: Script::default(),
    })
    .expect("the unused canned endpoint starts");
    let needle = root_dir.display().to_string();
    let _leftovers = Leftovers {
        needle: needle.clone(),
        fallback_paths: Some(paths.clone()),
    };

    let (agent, report) = start_paned_run_with_report(
        "codex",
        NATURAL_PROMPT,
        &root_dir,
        &repo,
        &state,
        &server.base_url(),
        Some(&shim.path_env),
    );
    let canonical = paths.socket().display().to_string();
    let primary = primary.display().to_string();
    for (name, prefix) in [
        ("re-attach", "marion: to re-attach: "),
        ("stop-fleet", "marion: to stop the fleet: "),
    ] {
        let line = report
            .lines()
            .find(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("the shipped run omitted {name} guidance:\n{report}"));
        assert!(
            line.contains(&format!("Reconnect to {canonical} and call ")),
            "the shipped {name} guidance did not name the bound socket: {line}"
        );
        assert!(
            !line.contains(&primary),
            "the shipped {name} guidance named the unbound primary socket: {line}"
        );
    }

    assert!(
        until(|| paths.socket().exists()),
        "the canonical socket named by guidance was never serving"
    );
    let supervisor = read_identity(&paths).expect("the overflow supervisor publishes identity");
    let op = Operator::attach(&root_dir, &repo, &state, &agent);
    assert!(
        until(|| op.screen().contains(NATURAL_READY)),
        "the overflow pane never reached its deterministic READY state"
    );
    op.type_in(b"exit\r");
    assert!(
        until(|| std::fs::read_to_string(&shim.input).is_ok_and(|line| line == "exit\n")),
        "the cleanup attach did not deliver the natural-exit line"
    );
    let mut attach_status = None;
    assert!(
        until(|| {
            attach_status = op.exit_status();
            attach_status.is_some()
        }),
        "the cleanup attach did not consume terminal End"
    );
    assert!(
        attach_status
            .expect("the attach status was observed")
            .success()
    );
    drop(op);
    drop(server);
    assert!(
        until(|| {
            !alive(supervisor.pid)
                && !paths.socket().exists()
                && !paths.identity().exists()
                && survivors(&needle).is_empty()
        }),
        "the overflow workflow did not cleanly exit: supervisor={:?}, socket={}, identity={}, \
         survivors={:?}",
        liveness(supervisor.pid),
        paths.socket().exists(),
        paths.identity().exists(),
        survivors(&needle)
    );
}

/// **A shipped-command/process-boundary proof of clean pane EOF and teardown.**
///
/// Mutations that must kill it: suppress the retained End, fail to forward the operator's input,
/// classify exit zero as anything but `Exited(Ok)`, leave the PTY child waitable, or forget the
/// original run's voluntary DetachAll/grace waiver. The fallback [`Leftovers`] guard runs only
/// after every natural-disappearance assertion, so it cannot heal any of those verdicts.
#[test]
fn a_user_can_run_codex_in_a_pane_attach_and_reach_natural_exit() {
    let dir = scratch("pane-natural-exit");
    let root_dir = dir.to_path_buf();
    // This preflight must precede `fixture_repo`'s first `git` child. A fallback real codex is a
    // test that silently left its fixture, not a harmless environmental difference.
    let shim = mortal_codex(&root_dir);
    let repo = fixture_repo(&root_dir);
    let state = root_dir.join("state");
    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: root_dir.join("provider-requests.jsonl"),
        script: Script::default(),
    })
    .expect("the unused canned endpoint starts");
    let needle = root_dir.display().to_string();
    let _leftovers = Leftovers {
        needle: needle.clone(),
        fallback_paths: None,
    };

    let agent = start_paned_run(
        "codex",
        NATURAL_PROMPT,
        &root_dir,
        &repo,
        &state,
        &server.base_url(),
        Some(&shim.path_env),
    );
    let paths = paths_for(&state, &repo);
    assert!(
        until(|| paths.socket().exists()),
        "the user-facing run never left a serving supervisor socket"
    );
    let supervisor = read_identity(&paths).expect("a serving supervisor publishes its identity");
    let mut client = Client::dial(&paths);
    let mut root = None;
    assert!(
        until(|| {
            root = client
                .tree()
                .into_iter()
                .find(|node| node.agent_id == agent);
            root.is_some()
        }),
        "the AgentId printed by `marion run --pane` never appeared in its supervisor tree"
    );
    let root = root.expect("just observed the printed root");
    assert_eq!(root.depth, 0, "the printed pane must be the root");
    assert!(
        !root.state.is_exited(),
        "the shim must still be waiting for its operator: {root:?}"
    );
    assert_eq!(root.reap_state, ReapState::Live);

    let agent_dir = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    )
    .agent(&agent);
    let node_cast = agent_dir.pty_cast();
    assert!(
        until(|| node_cast.exists()),
        "the paned root never opened its PTY recording at {}",
        node_cast.display()
    );

    let op = Operator::attach(&root_dir, &repo, &state, &agent);
    assert!(
        until(|| op.screen().contains(NATURAL_READY)),
        "the shim's READY marker never crossed the real pane and attach. Operator screen:\n{}",
        op.screen()
    );
    assert!(
        !op.seen().contains("read-only"),
        "the real attach did not receive the pane's write lease:\n{}",
        tail(&op.seen())
    );

    let shim_pid = recorded_pid(&shim.pid, "shim");
    let watchdog_pid = recorded_pid(&shim.watchdog_pid, "watchdog");
    let timer_pid = recorded_pid(&shim.timer_pid, "timer");
    assert_ne!(
        watchdog_pid, timer_pid,
        "the watchdog and timer must be distinct processes"
    );
    assert_eq!(
        liveness(shim_pid),
        Liveness::Alive,
        "the process that printed READY must still be blocked on PTY input"
    );
    let live = survivors(&needle);
    assert!(
        live.iter()
            .any(|(pid, line)| *pid == watchdog_pid && line.contains("marion-pane-watchdog")),
        "the exact watchdog pid must carry its marker and scratch needle: {live:?}"
    );
    assert!(
        live.iter()
            .any(|(pid, line)| *pid == timer_pid && line.contains("marion-pane-sleep")),
        "the distinct timer pid must carry its marker and scratch needle: {live:?}"
    );
    let argv_text = std::fs::read_to_string(&shim.argv).expect("the shim argv record");
    let argv: Vec<&str> = argv_text.lines().collect();
    let cwd = argv
        .iter()
        .position(|arg| *arg == "-C")
        .expect("the production pane argv carries codex's working-root flag");
    assert_eq!(
        argv.get(cwd + 1).copied(),
        Some(repo.to_string_lossy().as_ref()),
        "codex's production pane argv must name the fixture repository: {argv:?}"
    );
    assert!(
        argv.contains(&NATURAL_PROMPT),
        "the user prompt did not reach codex's real pane argv: {argv:?}"
    );
    assert!(
        !argv.contains(&"exec") && !argv.contains(&"--json"),
        "a pane must launch the interactive shape, not headless codex: {argv:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&shim.codex_home).expect("the CODEX_HOME record"),
        format!("{}\n", agent_dir.config_dir().display()),
        "the shim must inherit the isolated config directory production generated for this node"
    );

    op.type_in(b"exit\r");
    // Opaque pane-v1 input deliberately carries byte-count evidence in `pty.stream`, not the
    // compatibility cast's UTF-8 `i` record. The far end is the stronger oracle here: only the
    // child reading one exact canonical line can create this file.
    assert!(
        until(|| std::fs::read_to_string(&shim.input).is_ok_and(|line| line == "exit\n")),
        "the real attach never delivered one exact `exit` line to the shim's PTY stdin"
    );
    assert!(
        until(|| op.seen().contains(NATURAL_DONE)),
        "the shim's DONE marker was lost before terminal EOF reached attach. Operator bytes:\n{}",
        tail(&op.seen())
    );
    assert!(
        until(|| matches!(
            cast_records(&node_cast).last(),
            Some((code, status)) if code == "x" && status == "0"
        )),
        "the node cast never sealed with final x=0: {:?}",
        cast_records(&node_cast).last()
    );

    let mut attach_status = None;
    assert!(
        until(|| {
            attach_status = op.exit_status();
            attach_status.is_some()
        }),
        "the real attach did not exit after the pane published terminal End"
    );
    assert!(
        attach_status.expect("just reaped attach").success(),
        "the real attach observed End but returned failure"
    );

    let mut exited = None;
    assert!(
        until(|| {
            exited = client
                .tree()
                .into_iter()
                .find(|node| node.agent_id == agent && node.state.is_exited());
            exited.is_some()
        }),
        "the naturally ended pane never became terminal in the supervisor tree"
    );
    let exited = exited.expect("just observed the terminal pane");
    assert_eq!(
        exited.state,
        NodeState::Exited(ExitStatus::Ok),
        "a shim that returned zero must journal Exited(Ok)"
    );
    assert_eq!(
        exited.reap_state,
        ReapState::Live,
        "natural process completion is not the separate idle-node ReapConfirmed transition"
    );
    assert!(
        server
            .requests()
            .expect("the provider request log is readable")
            .is_empty(),
        "the PATH-local shim must not reach external auth or the canned model boundary"
    );
    assert!(
        until(|| !alive(shim_pid)),
        "the exited shim remained waitable after the tree recorded its exit: {:?}",
        liveness(shim_pid)
    );
    assert_eq!(
        liveness(shim_pid),
        Liveness::Gone,
        "the production PTY owner must reap the naturally exited shim"
    );

    // No second `session/quit`: the only voluntary departure was the original user-facing run's
    // own SupervisorSession guard. The observer and the already-exited attach simply disappear.
    drop(client);
    drop(op);
    drop(server);
    assert!(
        until(|| {
            !alive(supervisor.pid)
                && !paths.socket().exists()
                && !paths.identity().exists()
                && survivors(&needle).is_empty()
        }),
        "the original run's DetachAll/grace waiver did not finish natural cleanup: pid={:?}, \
         socket={}, identity={}, survivors={:?}",
        liveness(supervisor.pid),
        paths.socket().exists(),
        paths.identity().exists(),
        survivors(&needle)
    );
    assert_eq!(
        liveness(supervisor.pid),
        Liveness::Gone,
        "the empty supervisor must exit after its last observing client drops"
    );
    assert!(!paths.socket().exists(), "a clean exit removes the socket");
    assert!(
        !paths.identity().exists(),
        "a clean exit removes the published identity"
    );
    let leaked = survivors(&needle);
    assert!(
        leaked.is_empty(),
        "natural cleanup left scratch-path processes for the fallback guard: {leaked:?}"
    );
}

/// The runnable composition missing from the private seams: one shipped `marion tree` process
/// leaves its own full-screen view, drives the selected live pane through the real attach path,
/// detaches back into the same selected tree, and quits only the viewer before the pane ends.
///
/// The file gate is owned by this test and the shim's independent watchdog bounds every panic
/// path. [`Leftovers`] is installed before the first product process starts, so none of the
/// assertions below can strand a detached supervisor or a helper whose argv names the scratch.
#[test]
fn a_user_can_enter_a_live_pane_from_tree_detach_and_return() {
    let dir = scratch("pane-tree-attach-return");
    let root_dir = dir.to_path_buf();
    let shim = mortal_codex(&root_dir);
    let repo = fixture_repo(&root_dir);
    let state = root_dir.join("state");
    let paths = paths_for(&state, &repo);
    assert!(
        !paths.socket().exists() && !paths.identity().exists(),
        "the fixture must start with a genuinely fresh detached-supervisor namespace"
    );
    assert!(
        !shim.release.exists(),
        "the pane's test-owned release gate must start closed"
    );
    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: root_dir.join("provider-requests.jsonl"),
        script: Script::default(),
    })
    .expect("the unused canned endpoint starts");
    let needle = root_dir.display().to_string();
    let _leftovers = Leftovers {
        needle: needle.clone(),
        fallback_paths: None,
    };

    let agent = start_paned_run(
        "codex",
        NATURAL_PROMPT,
        &root_dir,
        &repo,
        &state,
        &server.base_url(),
        Some(&shim.path_env),
    );
    assert!(
        until(|| paths.socket().exists()),
        "the shipped pane run never left a serving supervisor socket"
    );
    let supervisor = read_identity(&paths).expect("the detached supervisor publishes its identity");
    let mut client = Client::dial(&paths);
    let mut live_root = None;
    assert!(
        until(|| {
            live_root = client
                .tree()
                .into_iter()
                .find(|node| node.agent_id == agent);
            live_root.is_some()
        }),
        "the printed pane root never appeared in the supervisor tree"
    );
    let live_root = live_root.expect("the pane root was just observed");
    assert_eq!(live_root.depth, 0);
    assert_eq!(live_root.state, NodeState::Spawning);
    assert_eq!(live_root.reap_state, ReapState::Live);
    let project = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    );
    let pane_pid = read_path(&project.journal())
        .expect("the live pane journal replays")
        .get(&agent)
        .and_then(|node| node.pid)
        .expect("the live pane has a durable pid");
    assert_eq!(liveness(pane_pid), Liveness::Alive);

    let agent_dir = project.agent(&agent);
    let node_cast = agent_dir.pty_cast();
    assert!(
        until(|| node_cast.exists() && cast_text(&node_cast, "o").contains(NATURAL_READY)),
        "the held pane never recorded its READY marker"
    );
    let shim_pid = recorded_pid(&shim.pid, "shim");
    let watchdog_pid = recorded_pid(&shim.watchdog_pid, "watchdog");
    let timer_pid = recorded_pid(&shim.timer_pid, "timer");
    assert_ne!(watchdog_pid, timer_pid);
    assert_ne!(shim_pid, watchdog_pid);
    assert_ne!(shim_pid, timer_pid);
    for (owner, pid) in [
        ("shim", shim_pid),
        ("watchdog", watchdog_pid),
        ("timer", timer_pid),
    ] {
        assert_eq!(
            liveness(pid),
            Liveness::Alive,
            "the {owner} must be live behind the closed gate"
        );
    }
    let argv_text = std::fs::read_to_string(&shim.argv).expect("the shim argv record");
    let argv = argv_text.lines().collect::<Vec<_>>();
    let cwd = argv
        .iter()
        .position(|arg| *arg == "-C")
        .expect("the production pane argv carries codex's working-root flag");
    assert_eq!(
        argv.get(cwd + 1).copied(),
        Some(repo.to_string_lossy().as_ref())
    );
    assert!(argv.contains(&NATURAL_PROMPT));
    assert_eq!(
        std::fs::read_to_string(&shim.codex_home).expect("the CODEX_HOME record"),
        format!("{}\n", agent_dir.config_dir().display())
    );

    let operator = Operator::tree(&root_dir, &repo, &state);
    let tree_pid = operator.child_pid();
    let id_prefix = agent
        .0
        .get(..12)
        .expect("production AgentIds carry a compact UUID prefix");
    assert!(
        until(|| {
            let term = operator.term();
            term.on_alt_screen()
                && term.size()
                    == marion_term::Size::new(
                        TREE_OPERATOR_SIZE.cols as usize,
                        TREE_OPERATOR_SIZE.rows as usize,
                    )
                && term_columns(&term, 0, 0, marion_tui::tree::TREE_COLUMN).starts_with(id_prefix)
                && term_columns(&term, 0, 0, marion_tui::tree::TREE_COLUMN).ends_with("[spawning]")
                && tree_row_is_selected(&term, 0)
        }),
        "the shipped tree never painted the selected live pane row at 96x12"
    );
    let initial = operator.term();
    assert!(initial.on_alt_screen());
    let initial_row = term_columns(&initial, 0, 0, marion_tui::tree::TREE_COLUMN);
    assert!(
        initial_row.starts_with(id_prefix) && initial_row.ends_with("[spawning]"),
        "the compact live row must preserve identity and state: {initial_row:?}"
    );
    assert!(tree_row_is_selected(&initial, 0));
    assert!(
        term_columns(
            &initial,
            0,
            marion_tui::tree::TREE_COLUMN,
            TREE_OPERATOR_SIZE.cols,
        )
        .contains("enter  attach to the selected node")
    );
    assert!(
        !operator.screen().contains(NATURAL_READY),
        "the tree hint must not pretend it is already rendering the selected pane"
    );
    let switches_before_open = screen_switches(&operator.seen());
    assert!(switches_before_open.0 >= 1 && switches_before_open.1 == 0);

    operator.type_in(b"\r");
    assert!(
        until(|| {
            let switches = screen_switches(&operator.seen());
            switches.0 > switches_before_open.0
                && switches.1 > switches_before_open.1
                && operator.screen().contains(NATURAL_READY)
        }),
        "Enter did not restore the tree screen and transition the same process into real attach"
    );
    assert_eq!(
        operator.child_pid(),
        tree_pid,
        "tree and attach must be phases of the same shipped process"
    );
    assert_eq!(liveness(tree_pid), Liveness::Alive);
    assert!(
        !operator.seen().contains("read-only"),
        "the tree's observer connection must not consume the pane write lease"
    );

    operator.type_in(format!("{TREE_PING}\r").as_bytes());
    assert!(
        until(|| {
            std::fs::read_to_string(&shim.input).is_ok_and(|line| line == format!("{TREE_PING}\n"))
        }),
        "the far-end shim never read one exact PING line from the real pane"
    );
    assert!(
        until(|| operator.screen().contains(TREE_PONG)),
        "the far-end PONG never rendered through the real attach"
    );
    assert!(
        until(|| std::fs::metadata(&shim.gate_helper_pids).is_ok_and(|meta| meta.len() > 0)),
        "the held pane never entered its bounded scratch-visible gate poll"
    );
    assert!(
        !shim.release.exists(),
        "observing PONG must not open the gate"
    );
    assert_eq!(liveness(pane_pid), Liveness::Alive);

    let switches_before_detach = screen_switches(&operator.seen());
    operator.type_in(b"\x1d");
    operator.type_in(b"d");
    assert!(
        until(|| {
            let term = operator.term();
            let switches = screen_switches(&operator.seen());
            term.on_alt_screen()
                && term_columns(&term, 0, 0, marion_tui::tree::TREE_COLUMN).starts_with(id_prefix)
                && term_columns(&term, 0, 0, marion_tui::tree::TREE_COLUMN).ends_with("[spawning]")
                && tree_row_is_selected(&term, 0)
                && switches.0 > switches_before_detach.0
                && switches.1 > switches_before_detach.1
        }),
        "Ctrl-] then d did not restore the full-screen tree with the same selected live row"
    );
    assert_eq!(operator.child_pid(), tree_pid);
    assert_eq!(liveness(tree_pid), Liveness::Alive);
    assert_eq!(
        read_identity(&paths).expect("detach leaves the supervisor serving"),
        supervisor,
        "detach replaced the serving supervisor"
    );
    let after_detach = client
        .tree()
        .into_iter()
        .find(|node| node.agent_id == agent)
        .expect("the detached pane remains in the same tree");
    assert_eq!(after_detach.state, NodeState::Spawning);
    assert_eq!(after_detach.reap_state, ReapState::Live);
    assert_eq!(
        read_path(&project.journal())
            .expect("the post-detach journal replays")
            .get(&agent)
            .and_then(|node| node.pid),
        Some(pane_pid),
        "detach must preserve the exact journal-backed pane pid"
    );
    assert_eq!(liveness(pane_pid), Liveness::Alive);

    operator.type_in(b"q");
    let mut tree_status = None;
    assert!(
        until(|| {
            tree_status = operator.exit_status();
            tree_status.is_some()
        }),
        "q did not exit and reap the shipped tree"
    );
    assert!(tree_status.expect("the tree status was observed").success());
    assert_eq!(liveness(tree_pid), Liveness::Gone);
    assert!(
        !operator.term().on_alt_screen(),
        "q must restore the operator's main screen"
    );
    assert_eq!(liveness(pane_pid), Liveness::Alive, "q killed the pane");
    assert_eq!(
        liveness(shim_pid),
        Liveness::Alive,
        "q released the shim gate"
    );
    assert!(!shim.release.exists(), "q must not release the pane's gate");
    assert!(paths.socket().exists());
    assert_eq!(read_identity(&paths), Some(supervisor));
    let after_q = client
        .tree()
        .into_iter()
        .find(|node| node.agent_id == agent)
        .expect("viewer-only q leaves the pane in the tree");
    assert_eq!(after_q.state, NodeState::Spawning);
    assert_eq!(after_q.reap_state, ReapState::Live);
    assert_eq!(
        read_path(&project.journal())
            .expect("the post-q journal replays")
            .get(&agent)
            .and_then(|node| node.pid),
        Some(pane_pid),
        "viewer-only q must preserve the exact journal-backed pane pid"
    );

    let terminal_attach = Operator::attach(&root_dir, &repo, &state, &agent);
    let terminal_attach_pid = terminal_attach.child_pid();
    assert!(
        until(|| {
            let screen = terminal_attach.screen();
            screen.contains(NATURAL_READY) && screen.contains(TREE_PONG)
        }),
        "the second real attach did not render the retained READY/PONG pane history"
    );
    assert!(
        !terminal_attach.seen().contains("read-only"),
        "the tree detach must release the pane write lease before the second attach"
    );

    std::fs::write(&shim.release, b"release\n").expect("opening the test-owned pane gate");
    assert!(
        until(|| terminal_attach.rendered(NATURAL_DONE)),
        "the released pane's DONE marker never rendered on the second real attach"
    );
    let mut terminal_attach_status = None;
    assert!(
        until(|| {
            terminal_attach_status = terminal_attach.exit_status();
            terminal_attach_status.is_some()
        }),
        "the second real attach did not exit after pane-v1 terminal End"
    );
    assert!(
        terminal_attach_status
            .expect("the terminal attach status was observed")
            .success(),
        "the second real attach observed pane End but returned failure"
    );
    assert_eq!(
        liveness(terminal_attach_pid),
        Liveness::Gone,
        "the terminal-End observer must be reaped"
    );
    assert!(
        cast_text(&node_cast, "o").contains(NATURAL_DONE),
        "the decoded attach witness must also originate in the node's recorded output"
    );
    assert!(
        until(|| matches!(
            cast_records(&node_cast).last(),
            Some((code, status)) if code == "x" && status == "0"
        )),
        "the released pane cast never sealed with final x=0: {:?}",
        cast_records(&node_cast).last()
    );
    let mut exited = None;
    assert!(
        until(|| {
            exited = client
                .tree()
                .into_iter()
                .find(|node| node.agent_id == agent && node.state.is_exited());
            exited.is_some()
        }),
        "the released pane never became terminal in the supervisor tree"
    );
    let exited = exited.expect("the released pane was just observed");
    assert_eq!(exited.state, NodeState::Exited(ExitStatus::Ok));
    assert_eq!(exited.reap_state, ReapState::Live);
    assert_eq!(
        read_path(&project.journal())
            .expect("the terminal pane journal replays")
            .get(&agent)
            .and_then(|node| node.pid),
        Some(pane_pid),
        "natural exit retains the exact pid as historical identity"
    );

    assert!(
        until(|| {
            !alive(pane_pid) && !alive(shim_pid) && !alive(watchdog_pid) && !alive(timer_pid)
        }),
        "natural pane cleanup did not reap the exact pane/shim/watchdog/timer pids: pane={:?}, \
         shim={:?}, watchdog={:?}, timer={:?}",
        liveness(pane_pid),
        liveness(shim_pid),
        liveness(watchdog_pid),
        liveness(timer_pid)
    );
    assert_eq!(
        liveness(pane_pid),
        Liveness::Gone,
        "the exact journal-derived pane pid must be gone"
    );
    let gate_helper_pids = recorded_pids(&shim.gate_helper_pids, "gate helper");
    assert!(
        gate_helper_pids
            .iter()
            .all(|pid| liveness(*pid) == Liveness::Gone),
        "natural pane cleanup left an exact gate helper alive: {:?}",
        gate_helper_pids
            .iter()
            .map(|pid| (*pid, liveness(*pid)))
            .collect::<Vec<_>>()
    );
    assert!(
        server
            .requests()
            .expect("the provider request log is readable")
            .is_empty(),
        "the PATH-local shim must not reach ambient auth or the canned provider"
    );

    drop(client);
    drop(operator);
    drop(terminal_attach);
    drop(server);
    assert!(
        until(|| {
            !alive(supervisor.pid)
                && !paths.socket().exists()
                && !paths.identity().exists()
                && survivors(&needle).is_empty()
        }),
        "the completed pane left its exact supervisor or a scratch survivor: supervisor={:?}, \
         socket={}, identity={}, survivors={:?}",
        liveness(supervisor.pid),
        paths.socket().exists(),
        paths.identity().exists(),
        survivors(&needle)
    );
    assert_eq!(liveness(supervisor.pid), Liveness::Gone);
    assert!(!paths.socket().exists());
    assert!(!paths.identity().exists());
    assert!(survivors(&needle).is_empty());
}

// ---------------------------------------------------------------------------------------------
// C1
// ---------------------------------------------------------------------------------------------

/// **The criterion, in one run.**
///
/// # Mutations
///
/// * `root::launch_terminal`: skip `owner.opened(...)`. The attach is refused for having no display
///   plane and the operator's screen carries marion's own refusal instead of claude's TUI.
/// * `handler::deliver_input`, `Input::NodePtyWrite` arm: drop the write. The `i` record never
///   appears.
/// * `handler::deliver_input`, `Input::NodeResize` arm: drop the resize. No `r` record carries the
///   operator's geometry.
/// * `attach::Session::start_keyboard`, `Action::Detach`: fall through to `Forward` instead of
///   setting `leaving`. The client never exits.
/// * `root::launch_terminal`: kill the node when the pane is forgotten. The node is gone after the
///   detach and §7.3.1 is broken.
/// * `attach::View::mirror_modes`: drop the `screen().mirror(...)` call, or return early. The
///   operator's terminal is never put into a tracking mode and the mouse clause fails.
/// * `marion_tui::guard::leave_bytes`: drop the `?1049l`. The operator is left on the alternate
///   screen by a node that never sent a `?1049l` of its own, which is the whole absent-restore
///   case.
#[test]
fn a_real_claude_runs_in_a_pane_a_client_attaches_types_resizes_and_detaches_without_ending_it() {
    assert!(
        on_path("claude"),
        "M3's C1 is a claim about a real harness in a real pane. Put `claude` ({}) on PATH.",
        pinned_version("claude")
    );

    let dir = scratch("pane-attach");
    let root_dir = dir.to_path_buf();
    let repo = root_dir.join("repo");
    let state = root_dir.join("state");
    fixture_repo(&root_dir);

    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: root_dir.join("provider-requests.jsonl"),
        script: script(),
    })
    .expect("the canned provider starts");

    let _leftovers = Leftovers {
        needle: root_dir.display().to_string(),
        fallback_paths: None,
    };
    start_paned_run(
        "claude",
        PROMPT_MARK,
        &root_dir,
        &repo,
        &state,
        &server.base_url(),
        None,
    );
    let paths = paths_for(&state, &repo);

    // The supervisor and the node, found the way any client would find them.
    assert!(
        until(|| paths.socket().exists()),
        "no supervisor ever came up for this project"
    );
    let mut client = Client::dial(&paths);
    let mut agent = None;
    assert!(
        until(|| {
            agent = client
                .tree()
                .into_iter()
                .find(|n| n.depth == 0)
                .map(|n| n.agent_id);
            agent.is_some()
        }),
        "the paned root never appeared in the supervisor's tree"
    );
    let agent = agent.expect("a root");

    // Its recording, which is where the far end of everything below is asserted.
    let node_cast = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    )
    .agent(&agent)
    .pty_cast();
    assert!(
        until(|| node_cast.exists()),
        "the node has no pty recording at {}, so `launch_terminal` never opened a pty for it",
        node_cast.display()
    );

    // ---- the client attaches, and bytes render on the operator's own screen ----
    //
    // The anchor is claude's **trust dialog**, which is what a fresh checkout gets, and it is a
    // better anchor than anything painted later: §9's C1 names *"pre-alt-screen trust dialog
    // rendered on the main screen"* as a clause of its own, and this is that clause. It is drawn
    // by claude before it enters its own alternate screen, so a pane that only forwarded
    // alt-screen frames would show nothing here at all.
    let op = Operator::attach(&root_dir, &repo, &state, &agent);
    assert!(
        until(|| op.screen().contains("trust this folder")),
        "claude's trust dialog never reached the operator's screen. Either the pane was not \
         registered (`marion attach` prints its own refusal in that case) or nothing was \
         rendered. What the operator saw:\n{}",
        op.screen()
    );
    // **Pre-alt-screen, and not merely "before the composer".** The clause says *"on the main
    // screen"*, and the assertion above would be satisfied by a claude that drew its dialog after
    // switching. So the node's recorded output up to this point must contain no `?1049h` at all —
    // which is the same fact stated where a regression could actually change it.
    assert!(
        !cast_text(&node_cast, "o").contains("\u{1b}[?1049h"),
        "claude had already entered its alternate screen by the time the trust dialog was on the \
         operator's screen, so this run cannot say whether marion renders pre-alt-screen output. \
         §5.3 measured the switch at byte 1900 on a run that shows this dialog"
    );
    // **And this client got the keyboard.** `marion attach` prints its read-only banner when
    // somebody else holds the write half, and a run that watched its own paned node over the
    // socket used to be that somebody — for the node's entire life, from a process with no
    // terminal to type from.
    assert!(
        !op.seen().contains("read-only"),
        "the operator was refused the write half of a node they started. Something else attached \
         first and is holding a keyboard it cannot use:\n{}",
        tail(&op.seen())
    );

    // ---- a keystroke arrives, and changes what the node does ----
    //
    // Asserted twice over, because the two halves fail separately. The `i` record is the far end:
    // a `node/pty-write` the supervisor accepted and never wrote to the master would satisfy
    // anything asserted on the client side. The screen is the *consequence*: claude dismissed its
    // dialog and drew the composer, with the prompt `compile_pane` seeded into argv in it.
    op.type_in(b"\r");
    assert!(
        until(|| cast_text(&node_cast, "i").contains('\r')),
        "the keystroke never reached the node's pty. Its recorded input was {:?}",
        cast_text(&node_cast, "i")
    );
    assert!(
        until(|| op.screen().contains(PROMPT_MARK)),
        "the node never got past its trust dialog, so the keystroke reached the pty and did \
         nothing — or the prompt marion seeded into the composer was never drawn. What the \
         operator saw:\n{}",
        op.screen()
    );

    op.type_in(TYPED_MARK.as_bytes());
    assert!(
        until(|| cast_text(&node_cast, "i").contains(TYPED_MARK)),
        "the typed marker never reached the node's pty. Its recorded input was {:?}",
        cast_text(&node_cast, "i")
    );

    // ---- the alt-screen switch is handled ----
    //
    // **Stated as an agreement rather than as a switch, because which one the harness takes has
    // moved.** §5.3 measured 2.1.220 entering `?1049h` at byte 67 (trusted directory) or 1900
    // (after the trust dialog) and never leaving; probed on 2026-08-08, **2.1.225 takes no switch
    // at all** — a boot, a trust dialog, a submitted turn and a resize at 100x30 emit zero
    // `?1049h`, and the only private modes are `?1004`, `?2004`, `?2026` and `?2031`.
    //
    // So a live assertion that the grid *is* on the alternate screen would pin a harness version
    // rather than marion, and one that it is *not* would break the day claude changes back. What
    // is true of marion on both is that its grid must be on whichever screen the node's own bytes
    // put it on: it must take the switch when told, and must not invent one when not. The positive
    // direction is pinned where it is still live — `marion-term`'s
    // `the_alt_screen_switch_is_handled_including_the_restore_that_never_arrives`, over the
    // committed 2.1.220 captures that do switch.
    let node_bytes = cast_text(&node_cast, "o");
    let switched = match node_bytes.rfind("\u{1b}[?1049h") {
        None => false,
        Some(h) => node_bytes.rfind("\u{1b}[?1049l").is_none_or(|l| l < h),
    };
    assert_eq!(
        replay_node(&node_cast, true).on_alt_screen(),
        switched,
        "marion's grid disagrees with the node about which screen the node is on. The node's own \
         bytes {} it on the alternate screen",
        if switched { "put" } else { "do not put" }
    );

    // ---- the mouse goes through ----
    //
    // **What is asserted live is the forwarding leg, and the reason the enabling leg is not is a
    // measurement rather than a gap.** A mouse report is input: the operator's terminal produces
    // it and `Keys` forwards it to `node/pty-write` untouched. What puts a terminal into a
    // tracking mode is `attach::View::mirror_modes`, which mirrors whatever modes the node asked
    // for — and **no harness marion can pane asks for one today**. 2.1.225 enables none (probed
    // above); codex enables none and never has (§5.3). 2.1.220 enabled all four, at bytes 98–122,
    // and the committed captures still carry them, so the mirror is unit-tested against those
    // sequences in `attach.rs` rather than left to a harness that stopped sending them.
    //
    // The bytes below are what an SGR-1006 terminal emits when the left button goes down and comes
    // up at one cell. The test stands in for the operator's mouse exactly as `type_in` stands in
    // for their keyboard, and at the same seam: a write to the master of the pty `marion attach`
    // is reading. Nothing here calls into marion.
    op.type_in(MOUSE_PRESS.as_bytes());
    op.type_in(MOUSE_RELEASE.as_bytes());
    assert!(
        until(|| cast_text(&node_cast, "i").contains(MOUSE_PRESS)),
        "the click never reached the node's pty. `Keys` forwards a mouse report as it forwards any \
         other input, so a report that stops here stopped in the client or in `deliver_input`. Its \
         recorded input was {:?}",
        cast_text(&node_cast, "i")
    );
    // Third, **it arrived intact**. A report re-encoded on the way — X10 rather than SGR, or a
    // coordinate off by the one-based conversion — reaches the node and tells it about a click
    // somewhere else, which is the failure `marion_tui::mouse`'s module doc calls "clicks land in
    // the wrong place when the window is wide".
    assert!(
        cast_text(&node_cast, "i").contains(MOUSE_RELEASE),
        "the press arrived and the release did not, so the node has a button held down for ever. \
         Its recorded input was {:?}",
        cast_text(&node_cast, "i")
    );

    // ---- a resize takes effect on the one master ----
    let want = RESIZED.as_cast();
    op.resize_window(RESIZED);
    assert!(
        until(|| cast_records(&node_cast)
            .iter()
            .any(|(c, d)| c == "r" && *d == want)),
        "the node's pty was never resized to {want}, so `TIOCSWINSZ` did not reach the one \
         master. Its recorded geometries were {:?}",
        geometries(&node_cast)
    );
    // Not a tautology beside the line above: the launcher's own 80x24 must be there too, or the
    // "resize" being asserted is a pane that was born at the operator's size and never moved.
    assert!(
        geometries(&node_cast).len() >= 2,
        "the node only ever had one geometry ({:?}), so nothing was resized",
        geometries(&node_cast)
    );

    // **The pane is still being rendered at the new geometry**, which is the half of a resize the
    // `r` record cannot show. A client that forwarded `TIOCSWINSZ` and then stopped repainting —
    // or repainted into a grid still 100 columns wide — passes every assertion above and shows the
    // operator a frozen or clipped screen.
    assert!(
        until(|| {
            let mut term = marion_term::Term::with_options(
                marion_term::Size::new(RESIZED.cols as usize, RESIZED.rows as usize),
                marion_tui::grid_options(),
            );
            for (code, data) in cast_records(&op.cast) {
                match code.as_str() {
                    "o" => term.advance(data.as_bytes()),
                    "r" => resize_from(&mut term, &data),
                    _ => {}
                }
            }
            // Read at the **new** width: a repaint that never happened leaves the reflowed old
            // frame, which loses the marker at the wrap point rather than redrawing it.
            term.viewport_lines().join("\n").contains(PROMPT_MARK)
                && term.size().cols == RESIZED.cols as usize
        }),
        "after the resize the operator's screen no longer shows the node at the new geometry:\n{}",
        op.screen()
    );

    // **And marion never erased the operator's own scrollback doing it.** `CSI 3J` is
    // erase-saved: `marion_term`'s `Suppressor` swallows the node's, and this is the other side —
    // marion must not emit one of its own. The check is here rather than only in
    // `marion_tui::backend` because the resize above is exactly what provokes a full clear, so a
    // backend that cleared with `3J` would have just thrown away everything above this attach in
    // the operator's terminal.
    assert!(
        !op.seen().contains("\u{1b}[3J"),
        "marion emitted erase-saved at the operator's terminal, which discards the scrollback of \
         whatever they were doing before they attached"
    );

    // ---- detach, and the node is left exactly as it was (§7.3.1) ----
    op.type_in(&[marion_tui::keys::PREFIX, marion_tui::keys::DETACH_KEY]);
    assert!(until(|| op.exited()), "`marion attach` did not exit on ^]d");

    // **The other half of "the alt-screen switch is handled": the restore leg is never exercised,
    // and marion must not wait for it.**
    //
    // Measured (§5.3, and again on this run): claude emits `?1049l` only on a clean exit. This node
    // does not have one — the operator walks away and the supervisor kills it on its bound — so the
    // node's own restore never arrives, and a client that mirrored the node's alt-screen state
    // instead of owning its own would hand the operator's shell back on the alternate screen, with
    // their scrollback apparently gone. `guard::leave_bytes` is unconditional for exactly this
    // reason and this is the case that proves it rather than restating it.
    assert!(
        !cast_text(&node_cast, "o").contains("\u{1b}[?1049l"),
        "the node left its alternate screen on its own, so this run is not the absent-restore case \
         C1 is about and the assertion below no longer proves anything. §5.3 measured `?1049l` only \
         on a clean exit; if that has changed, the measurement moved"
    );
    assert!(
        op.seen().contains("\u{1b}[?1049l"),
        "`marion attach` exited leaving the operator's terminal on the alternate screen. The node \
         never sent a `?1049l`, which is the ordinary case, so marion's own restore is the only \
         thing that can put the shell back. Last bytes marion wrote:\n{}",
        tail(&op.seen())
    );
    // And the mirror it opened is closed too, or the operator's shell keeps emitting mouse reports
    // as text for ever. `leave_bytes` sends all four unconditionally for the same reason.
    assert!(
        op.seen().contains("\u{1b}[?1006l") && op.seen().contains("\u{1b}[?1000l"),
        "marion turned the operator's mouse tracking on and left it on:\n{}",
        tail(&op.seen())
    );
    // **The node is proved alive by using it, not by failing to observe its death.**
    //
    // The first shape of this assertion read the tree once and checked the node was not exited,
    // and it was vacuous: a supervisor that ended the node on detach takes a moment to journal the
    // exit, so the read raced the teardown and passed. Asserting an *absence* over a fixed wait
    // would only have made the race longer.
    //
    // So a second operator attaches to the same node and types. A marker that lands in the node's
    // pty after the first client is gone is positive evidence of three things at once: the node
    // still exists, its pty is still marion's, and the write half the first client held was
    // released — which is §7.3.1's actual content, and the half a crashed client makes urgent.
    let again = Operator::attach(&root_dir, &repo, &state, &agent);
    // **Wait for its first paint before typing into it.** `marion_tui::guard::Screen::enter` puts
    // the terminal into raw mode with `TCSAFLUSH`, which *discards* whatever is already pending on
    // the input queue — so a keystroke sent between spawning the client and its setup is dropped on
    // the floor, and the assertion below would fail for a reason that has nothing to do with the
    // node. This is also the re-attach's own evidence: a second client is rendering the same pane.
    assert!(
        until(|| again.screen().contains(PROMPT_MARK)),
        "the second client attached but never rendered the node:\n{}",
        again.screen()
    );
    again.type_in(SECOND_MARK.as_bytes());
    assert!(
        until(|| again.screen().contains(SECOND_MARK)),
        "after the first client detached, a second one could not drive the node. What is asserted \
         is the *echo*, not the write: a `node/pty-write` lands an `i` record in the recording \
         whether or not anything is alive on the other end of the master, so a marker that comes \
         back **through the harness's own composer** is the only form of this assertion that a \
         dead node fails. What the second operator saw:\n{}",
        again.screen()
    );
    // And the supervisor agrees, on a connection that never attached.
    let mut after = Client::dial(&paths);
    let node = after
        .tree()
        .into_iter()
        .find(|n| n.agent_id == agent)
        .expect("the node is still in the tree");
    assert!(
        !node.state.is_exited(),
        "the node died when its client detached: {:?}. §7.3.1 — a client going away must leave \
         every node exactly as it was",
        node.state
    );

    drop(again);
    drop(op);
}

// ---------------------------------------------------------------------------------------------
// C2
// ---------------------------------------------------------------------------------------------

/// Seeded into codex's composer — and **submitted** by codex 0.147.0 the moment the TUI opens,
/// which is where the two panes differ (`marion_harness::codex::compile_tui`).
const CODEX_MARK: &str = "MARIONCODEXPANE5d19";

/// The geometry C2's operator resizes to. Distinct from [`RESIZED`] only so a failure message
/// cannot be misread as C1's.
const CODEX_RESIZED: WinSize = WinSize {
    cols: 108,
    rows: 32,
};

/// How many `/status` panels the operator may ask for before the pane is declared to have produced
/// no scrollback. Three fill a 30-row screen; the rest is headroom for a panel that renders
/// shorter than measured, and the loop stops as soon as [`MIN_HISTORY`] rows exist.
const STATUS_SENDS: usize = 12;

/// How much scrollback this test insists on **before** it resizes anything.
///
/// Not `> 0`, and the difference is the test's margin. The first shape of this asserted merely that
/// some history existed, and the run it passed on had **5** rows against 3 retained without the
/// interception — a two-row verdict, which is close enough to noise that a codex whose panel
/// rendered one line shorter could have inverted it. 20 rows is more than one `/status` panel, so
/// the differential below is a panel wide rather than a rounding error.
const MIN_HISTORY: usize = 20;

/// How long each `/status` is given to render before another is typed. Below codex's own redraw
/// cadence the second submission lands in a composer the first has not left.
const STATUS_SETTLE: Duration = Duration::from_millis(1200);

/// **§9's M3 criterion C2, end to end: a real `codex` TUI in a pane marion owns, and the
/// scrollback it accumulated is still there after a resize.**
///
/// # Why this is not `marion-term/tests/replay.rs::scrollback_survives_codex_resize` again
///
/// That test is the *mechanism*, and it is a good one: it replays a committed asciicast through
/// `marion_term::Term` and pins 16 retained rows against 1. But there is no process in it, no pty,
/// no pane and no resize — the "resize" is an `r` record in a file. C2's sentence is *"a real
/// `codex` TUI **runs in a pane**"*, and until `CodexAdapter::pane_surfaces` existed the launch
/// itself was refused, so the criterion was open however green the replay was.
///
/// Here codex is a real process on a real pty that `marion run codex --pane` opened, a real
/// `marion attach` is rendering it, and the resize is `TIOCSWINSZ` on the **operator's** terminal
/// travelling over the socket to the one master — which is what makes codex emit the `ESC[3J` at
/// all. Nothing about the sequence is scripted by this test.
///
/// # Where the retention is asserted, and why it is not the operator's screen
///
/// The grid that holds the scrollback is the **client's** (`attach.rs`'s `View::term`, built with
/// `marion_tui::grid_options()`), and `marion attach` paints only its *viewport* — there is no
/// scroll key, so no screen the operator's pty could record ever shows a history row. Asserting on
/// `Operator::screen()` would therefore assert nothing about scrollback at all.
///
/// So the assertion replays the **node's own `pty.cast`** — every byte the real codex wrote, and
/// every geometry the master was really set to — through `marion_tui::grid_options()`, which is
/// the client's grid configuration and not a copy of it. That reconstruction is exact: the client
/// is fed those bytes and resized to those geometries and nothing else.
///
/// # Why the assertion cannot pass vacuously
///
/// Three separate guards, because "scrollback survived" is easy to assert about a session that had
/// none:
///
/// 1. **There is history before the resize.** The test waits for it and fails by name if codex
///    never produced any, so a run that scrolled nothing cannot reach the interesting part.
/// 2. **There is an `ESC[3J` to suppress, and it lands after the resize.** Asserted on the node's
///    recorded output. Without this the whole test would pass on a harness that never threatens
///    the history.
/// 3. **The same bytes lose that history with suppression off.** The differential is what makes
///    this an assertion about `CSI 3J` interception rather than about codex being quiet.
///
/// # Mutations
///
/// * `marion_tui::grid_options`: `suppress_erase_saved: false`. Guard 3 fails — and so does the
///   absolute assertion above it, so this dies twice.
/// * `marion_term`'s `Suppressor`: pass `ClearMode::Saved` through. Same two.
/// * `CodexAdapter::pane_surfaces` → `None`. `marion run codex --pane` is refused and the run
///   never starts.
/// * `CodexAdapter::compile_pane` → `codex::compile_exec`. `codex exec --json …` is not the TUI:
///   no pane renders and no history accumulates.
/// * `handler::deliver_input`, `Input::NodeResize`: drop the write. No `r` record, and guard 2
///   never sees the `ESC[3J` the resize provokes.
#[test]
fn a_real_codex_tui_keeps_its_scrollback_across_a_resize_in_a_marion_pane() {
    assert!(
        on_path("codex"),
        "M3's C2 is a claim about a real harness in a real pane. Put `codex` ({}) on PATH.",
        pinned_version("codex")
    );

    let dir = scratch("pane-codex");
    let root_dir = dir.to_path_buf();
    let repo = root_dir.join("repo");
    let state = root_dir.join("state");
    fixture_repo(&root_dir);

    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: root_dir.join("provider-requests.jsonl"),
        script: Script::default(),
    })
    .expect("the canned provider starts");

    let _leftovers = Leftovers {
        needle: root_dir.display().to_string(),
        fallback_paths: None,
    };
    start_paned_run(
        "codex",
        CODEX_MARK,
        &root_dir,
        &repo,
        &state,
        &server.base_url(),
        None,
    );
    let paths = paths_for(&state, &repo);
    assert!(
        until(|| paths.socket().exists()),
        "no supervisor ever came up for this project"
    );
    let mut client = Client::dial(&paths);
    let mut agent = None;
    assert!(
        until(|| {
            agent = client
                .tree()
                .into_iter()
                .find(|n| n.depth == 0)
                .map(|n| n.agent_id);
            agent.is_some()
        }),
        "the paned codex root never appeared in the supervisor's tree"
    );
    let agent = agent.expect("a root");
    let node_cast = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    )
    .agent(&agent)
    .pty_cast();
    assert!(
        until(|| node_cast.exists()),
        "the codex node has no pty recording at {}, so `launch_terminal` never opened a pty",
        node_cast.display()
    );

    // **A client is really attached and really rendering it**, so the retention below is asserted
    // about a pane an operator could be watching rather than about a pty nobody reached.
    let op = Operator::attach(&root_dir, &repo, &state, &agent);
    assert!(
        until(|| op.screen().contains("Codex")),
        "codex's TUI never reached the operator's screen. What the operator saw:\n{}",
        op.screen()
    );

    // ---- guard 1: there is scrollback to lose, before anything is resized ----
    //
    // **Produced by driving the pane, not by waiting.** A codex session that is merely *open* fills
    // one screen and repaints it in place for ever: measured on 0.147.0, a boot and a settled turn
    // at 100x30 wrote 2.3 MB to the pty and scrolled **zero** rows into history. So the operator
    // types, and what they type is `/status` — measured to print a 14-row panel into the
    // main-screen transcript, three of which push this pane's banner off the top. It is a slash
    // command rather than a turn on purpose: nothing here depends on what a model said.
    //
    // Codex queues a `\r` typed while a turn is in flight rather than submitting it, so the turn
    // the argv prompt started is waited out first — `esc to interrupt` is codex's own word for
    // "working", and its disappearance is the harness saying it is ready for input.
    assert!(
        until(|| !op.screen().contains("esc to interrupt")),
        "codex's opening turn never settled, so nothing typed into the composer would be \
         submitted. What the operator saw:\n{}",
        op.screen()
    );
    let mut sent = 0usize;
    assert!(
        until(|| {
            if replay_node(&node_cast, true).history_size() >= MIN_HISTORY {
                return true;
            }
            if sent < STATUS_SENDS {
                op.type_in(b"/status\r");
                sent += 1;
                std::thread::sleep(STATUS_SETTLE);
            }
            false
        }),
        "the codex pane never scrolled {MIN_HISTORY} rows into history after {sent} `/status` \
         panels, \
         so there is nothing for a `CSI 3J` to erase and this test would pass whatever marion \
         did. Its recording is {} bytes over {:?}. What the operator saw:\n{}",
        std::fs::metadata(&node_cast).map(|m| m.len()).unwrap_or(0),
        geometries(&node_cast),
        op.screen()
    );
    let before = replay_node(&node_cast, true).history_size();

    // ---- the operator drags the corner of their window ----
    let want = CODEX_RESIZED.as_cast();
    op.resize_window(CODEX_RESIZED);
    assert!(
        until(|| cast_records(&node_cast)
            .iter()
            .any(|(c, d)| c == "r" && *d == want)),
        "the codex node's pty was never resized to {want}, so `TIOCSWINSZ` did not reach the one \
         master. Its recorded geometries were {:?}",
        geometries(&node_cast)
    );

    // ---- guard 2: the resize really provoked an erase-saved ----
    //
    // §5.3: codex emits `ESC[r ESC[0m ESC[H ESC[2J ESC[3J ESC[H` on **every** resize. If a future
    // codex stops, this test must say so rather than keep passing — the criterion is about
    // intercepting a sequence, and a harness that no longer sends it has moved the measurement.
    assert!(
        until(|| erase_saved_after_the_resize(&node_cast, &want)),
        "codex emitted no `ESC[3J` after being resized to {want}. §5.3 measured one per resize on \
         0.146.0 and 0.147.0; without it there is nothing for marion's `Suppressor` to intercept, \
         so C2's mechanism is untested by this run rather than proved by it"
    );

    // ---- the criterion: the history is still there, and only because it was intercepted ----
    let kept = replay_node(&node_cast, true);
    assert!(
        kept.history_size() >= before,
        "the codex pane lost scrollback across the resize: {} rows before, {} after. `CSI 3J` is \
         erase-saved, and marion's whole answer to it is `marion_tui::grid_options`'s \
         `suppress_erase_saved`",
        before,
        kept.history_size()
    );
    assert!(
        kept.stats().suppressed_erase_saved > 0,
        "the grid marion attaches with honoured the node's erase-saved instead of suppressing it"
    );

    // The differential, over the very same bytes: without the interception those pre-resize rows
    // are gone. This is what stops the assertion above from being a statement about codex having
    // been quiet.
    let lost = replay_node(&node_cast, false);
    assert!(
        lost.history_size() < before,
        "with `CSI 3J` honoured the same recording still holds {} of the {} rows it had before \
         the resize, so the assertion above is not measuring the interception. Suppressed: {}",
        lost.history_size(),
        before,
        kept.history_size()
    );

    drop(op);
}

/// Replay a node's `pty.cast` through the grid a marion client attaches with.
///
/// `suppress` is `marion_tui::grid_options()`'s own value when true, and its negation when false —
/// read off the real thing rather than restated, so a client that stopped intercepting cannot
/// leave this helper still describing the old behaviour.
fn replay_node(cast: &Path, suppress: bool) -> marion_term::Term {
    let options = marion_term::Options {
        suppress_erase_saved: suppress && marion_tui::grid_options().suppress_erase_saved,
        ..marion_tui::grid_options()
    };
    // The pane is born at `root::PANE_SIZE`; every later geometry arrives as an `r` record below.
    let mut term = marion_term::Term::with_options(marion_term::Size::new(80, 24), options);
    for (code, data) in cast_records(cast) {
        match code.as_str() {
            "o" => term.advance(data.as_bytes()),
            "r" => resize_from(&mut term, &data),
            _ => {}
        }
    }
    term
}

/// Whether the node wrote an `ESC[3J` **after** it was resized to `geometry`.
///
/// Ordered rather than counted: an erase-saved from somewhere earlier in the session would satisfy
/// a bare `contains`, and the sequence C2 is about is the one the resize provokes.
fn erase_saved_after_the_resize(cast: &Path, geometry: &str) -> bool {
    let records = cast_records(cast);
    let Some(at) = records.iter().position(|(c, d)| c == "r" && d == geometry) else {
        return false;
    };
    records[at..]
        .iter()
        .any(|(c, d)| c == "o" && d.contains("\u{1b}[3J"))
}

/// Every geometry the node's pty was ever set to, in order.
fn geometries(cast: &Path) -> Vec<String> {
    cast_records(cast)
        .into_iter()
        .filter(|(c, _)| c == "r")
        .map(|(_, d)| d)
        .collect()
}

/// Apply one `r` record's geometry to a replaying grid.
fn resize_from(term: &mut marion_term::Term, record: &str) {
    if let Some((c, r)) = record.split_once('x')
        && let (Ok(c), Ok(r)) = (c.parse(), r.parse())
    {
        term.resize(marion_term::Size::new(c, r));
    }
}

fn tail(s: &str) -> String {
    let n = s.len().saturating_sub(2000);
    s[n..].escape_debug().to_string()
}

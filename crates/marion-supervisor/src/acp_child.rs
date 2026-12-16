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
//!   rather than assumed, and a declaration that is neither a `session/new` nor a `session/load`
//!   request is refused before anything is spawned. A `session/load` is a **resume** — ACP's own,
//!   a request rather than a flag — and goes out only to an agent whose `initialize` advertised
//!   `loadSession`; the prompt then continues the session the load named.
//! * **doctor answers nothing the agent asks; a node run must.** doctor's micro-prompt is chosen so
//!   the turn never needs a permission or a file, and `AcpChild` consequently has no inbound
//!   request path at all. A real prompt does need them — S21's own probe grew
//!   `answer_agent_requests` for exactly this — and an unanswered client-bound request hangs the
//!   turn until the wall clock kills it. Worse, the shipped [`acp::initialize_request`] advertises
//!   `fs.readTextFile`, `fs.writeTextFile` and `terminal`, so marion has already told the agent it
//!   will answer three kinds of request before this driver sees the first one.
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
//!
//! [`Invocation`]: marion_harness::Invocation
//! [`McpDeclaration::None`]: marion_harness::McpDeclaration::None
//! [`acp::initialize_request`]: marion_harness::acp::initialize_request

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use marion_harness::{AgentHandshake, Invocation, acp};

use crate::inbox::{Boundary, Descendants};
use crate::rpc::{Peer, clip};

pub use crate::rpc::turn_exit;

/// The JSON-RPC id marion stamps on `initialize`. doctor's number, kept, so a capture taken with
/// one and read against the other still correlates.
const INITIALIZE_ID: u64 = 0;
/// The id on the first `session/prompt`; each later prompt — a message from the node's inbox — takes
/// the next. `session/new`'s is **not** a constant here — it is read out of the declaration the
/// adapter compiled (`marion_harness::adapter::SESSION_NEW_ID` is where it is stamped), because a
/// driver that assumed the value and an adapter that changed it would not fail loudly; they would
/// wait out the whole session budget for an answer that had already arrived under a different id.
const FIRST_PROMPT_ID: u64 = 2;
/// The id on the request that sets a session select (the model, then the approval mode), one at a
/// time. The inbox's second prompt reuses the number: every select is answered and its answer
/// consumed before the first prompt is sent, so the two never share a pending id.
const SET_SELECT_ID: u64 = 3;
/// How long the agent is given to answer one select. A local state change on every agent measured,
/// answered with no network round trip; bounded like every other step.
const SET_SELECT_BUDGET: Duration = Duration::from_secs(30);

/// `MessageDelivered.via` for a prompt sent while an earlier one was still running, and for one
/// sent after every earlier one settled.
pub const VIA_MID_TURN: &str = "acp:mid-turn";
pub const VIA_NEXT_TURN: &str = "acp:next-turn";

/// How long `session/new` is given **at least**. Longer than the handshake because S20 measured it
/// reaching a vendor over the network before answering — including to say no (`gemini --acp`'s
/// `-32000`). The agent's own boot budget takes over where it is longer: `session/new` is where an
/// agent starts and connects the MCP servers the session declares, which is boot work too.
///
/// `initialize` has no constant of its own: it is a process start and one frame, so it is given the
/// agent's boot budget ([`AcpChildSpec::boot`]). S22 measured what makes that a budget and not a
/// formality: `npx -y @agentclientprotocol/codex-acp` was still *downloading* when 30 s expired,
/// returned zero frames, and looked exactly like a dead agent. The same version run from
/// `node_modules/.bin` handshakes in under a second. So an expiry there is reported as an expiry
/// with the agent's stderr attached, never as "the agent is broken".
const SESSION_BUDGET: Duration = Duration::from_secs(60);

/// How long the cancelled turn is given to answer after `session/cancel`.
///
/// `session/cancel` is a notification: the pending `session/prompt` answers it with
/// `stopReason: "cancelled"` (§5.2). That answer is worth waiting a few seconds for — it is the
/// agent's own statement that it stopped, and it lands in the transcript where a reader can see it
/// — but it is not worth waiting for indefinitely, because an agent that ignores the cancel is
/// exactly the agent the kill below exists for.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// How long a cancelled node's turn is given to answer `session/cancel`: half the ACP row's
/// headless abort grace, so the shutdown that follows has the other half before the canceller
/// kills what is left. opencode answers `cancelled` at once.
const ABORT_ANSWER: Duration =
    Duration::from_millis(acp::SPEC.abort.headless.grace_ms() as u64 / 2);

/// How much of the agent's stderr a refusal carries. Enough to hold a stack trace's last words;
/// bounded because an error message is read by a person and an agent that fails at startup can
/// write megabytes.
const STDERR_EXCERPT: usize = 2000;

/// What a driven ACP turn leaves behind: the shared driver's run.
pub use crate::rpc::RpcRun as AcpRun;

/// One ACP turn, as plain data.
pub struct AcpChildSpec<'a> {
    /// Program, args, env and cwd, already compiled by `AcpAdapter::compile`.
    pub inv: &'a Invocation,
    /// The node's own `TMPDIR`, which the caller owns and removes once this returns.
    pub tmpdir: &'a Path,
    /// The `session/new` **request** the adapter built (`HarnessAdapter::session_declaration`),
    /// whole — envelope, id and all — or `None` for a session with no MCP servers declared.
    ///
    /// The whole request rather than its params, because the id is half of what a driver needs and
    /// splitting the frame here would mean re-assembling it against a second idea of what the
    /// adapter stamped. `None` compiles `acp::session_new_request(_, cwd, &[])`: an **empty**
    /// `mcpServers`, which is the shape S21 sent on every probe, and never an absent key.
    pub session_declaration: Option<Value>,
    pub prompt: &'a str,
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
    /// Called with every line the agent writes, verbatim and in arrival order, **while the turn
    /// runs** — the live seam a watched node needs, since the transcript arrives only at the end.
    /// Each line is delivered exactly once, and the concatenation is [`AcpRun::stdout`]. `None` for
    /// a node nobody watches live.
    pub on_line: Option<&'a dyn Fn(&str)>,
    /// **The node's inbox**, for every prompt after the first, or `None` for a session that takes
    /// only [`Self::prompt`]. With a feed the session ends only when every prompt has settled and
    /// a `take_or_seal` seals the inbox; see `prompt_session`.
    pub turns: Option<crate::inbox::TurnFeed>,
    /// What marion's client lets the agent do through it: which tree its file calls reach and which
    /// of its tools a permission request is approved for.
    pub policy: ClientPolicy,
    /// What starting the agent costs ([`marion_harness::HarnessAdapter::boot`]): the budget
    /// `initialize` is waited on for, and the least `session/new` is.
    pub boot: marion_harness::spec::Boot,
    /// The row id an `initialize` naming no agent is read as
    /// ([`marion_harness::HarnessAdapter::anonymous_agent`]); `None` refuses such a handshake.
    pub anonymous_as: Option<&'static str>,
}

/// The largest file `fs/read_text_file` returns. The whole text goes back in one frame the agent
/// then holds, so an unbounded read is one request away from exhausting both processes.
pub const READ_LIMIT: u64 = 16 * 1024 * 1024;

/// **What marion's ACP client does on a node's behalf**, fixed at launch from the node's type and
/// whether it is read-only.
///
/// ACP has no field that narrows an agent's own tools, but the requests an agent sends *marion* are
/// marion's to answer: `fs/*` touches only the node's own tree, a read-only node's writes are
/// refused, and `session/request_permission` is approved only for what the node was granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientPolicy {
    /// The node's working tree, canonical. Every file call is confined to it.
    pub root: PathBuf,
    /// Whether the node may change files: its type writes and it is not read-only.
    pub writes: bool,
    /// Whether the node may run commands: its type runs them and it is not read-only.
    pub runs: bool,
}

impl ClientPolicy {
    /// The policy for a node of `ty` working in `root`.
    pub fn for_node(root: &Path, ty: &marion_core::agent_type::AgentType, read_only: bool) -> Self {
        Self {
            root: std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
            writes: !read_only && marion_harness::adapter::writes_files(ty),
            runs: !read_only && marion_harness::adapter::runs_commands(ty),
        }
    }

    /// Whether the node may do what a `session/request_permission` asks, by the tool's ACP `kind`
    /// (`read`, `edit`, `delete`, `move`, `search`, `execute`, `think`, `fetch`, `other`). A tool
    /// of no known kind is an MCP tool: marion's own verbs are the node's reason to exist and are
    /// always approved; any other needs the node's write grant.
    fn permits(&self, params: &Value) -> bool {
        let call = params.get("toolCall").unwrap_or(&Value::Null);
        match call.get("kind").and_then(Value::as_str).unwrap_or("other") {
            "read" | "search" | "think" | "fetch" => true,
            "edit" | "delete" | "move" => self.writes,
            "execute" => self.runs,
            _ => {
                self.writes
                    || call
                        .get("title")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.contains("marion"))
            }
        }
    }

    /// `path` as a canonical path inside [`Self::root`], or why not. A path that does not exist yet
    /// is placed by its directory, which must exist; a symlink anywhere on the way is followed and
    /// judged by where it lands.
    fn confine(&self, path: &str) -> Result<PathBuf, String> {
        let given = Path::new(path);
        if !given.is_absolute() {
            return Err(format!("{path}: ACP file paths are absolute"));
        }
        let resolved = match std::fs::canonicalize(given) {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let (Some(dir), Some(name)) = (given.parent(), given.file_name()) else {
                    return Err(format!("{path}: {e}"));
                };
                // A dangling symlink is a place the agent could make marion write outside.
                if std::fs::symlink_metadata(given).is_ok() {
                    return Err(format!("{path}: a symlink to nowhere"));
                }
                std::fs::canonicalize(dir)
                    .map_err(|e| format!("{path}: {e}"))?
                    .join(name)
            }
            Err(e) => return Err(format!("{path}: {e}")),
        };
        if resolved.starts_with(&self.root) {
            Ok(resolved)
        } else {
            Err(format!(
                "{path} is outside this node's working tree {}; marion's client reads and writes \
                 only there",
                self.root.display()
            ))
        }
    }

    /// `resolved` (inside [`Self::root`], as [`Self::confine`] gives it) opened **from the root
    /// down**: the root `O_NOFOLLOW`, each directory below it `O_DIRECTORY | O_NOFOLLOW` from the
    /// one before, the file itself `O_NOFOLLOW | O_NONBLOCK` and taken only when regular. `confine`
    /// judged the path with every link resolved; a link the agent swaps in for any component
    /// after that check then fails the open rather than taking it out of the tree, and a FIFO
    /// cannot hold it. A file created here gets `0666` less the umask, as any file in the tree.
    fn open_beneath(
        &self,
        resolved: &Path,
        flags: rustix::fs::OFlags,
    ) -> std::io::Result<std::fs::File> {
        use rustix::fs::{Mode, OFlags};
        use std::path::Component;
        const DIR: OFlags = OFlags::RDONLY
            .union(OFlags::DIRECTORY)
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC);
        let outside = || std::io::Error::other("not a file below the node's working tree");
        let rel = resolved.strip_prefix(&self.root).map_err(|_| outside())?;
        let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
        for c in rel.components() {
            let Component::Normal(n) = c else {
                return Err(outside());
            };
            parts.push(n);
        }
        let Some((name, dirs)) = parts.split_last() else {
            return Err(outside());
        };
        let mut dir = rustix::fs::open(&self.root, DIR, Mode::empty())?;
        for d in dirs {
            dir = rustix::fs::openat(&dir, *d, DIR, Mode::empty())?;
        }
        let fd = rustix::fs::openat(
            &dir,
            *name,
            flags | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )?;
        let file = std::fs::File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        Ok(file)
    }

    fn read(&self, path: &str) -> Result<String, String> {
        use std::io::Read as _;
        let at = self.confine(path)?;
        let mut text = String::new();
        self.open_beneath(&at, rustix::fs::OFlags::RDONLY)
            .map_err(|e| format!("{path}: {e}"))?
            .take(READ_LIMIT + 1)
            .read_to_string(&mut text)
            .map_err(|e| format!("{path}: {e}"))?;
        if text.len() as u64 > READ_LIMIT {
            return Err(format!(
                "{path} is larger than the {READ_LIMIT} bytes marion's client returns in one read"
            ));
        }
        Ok(text)
    }

    fn write(&self, path: &str, content: &str) -> Result<(), String> {
        use rustix::fs::OFlags;
        use std::io::Write as _;
        if !self.writes {
            return Err(format!(
                "{path}: this node is read-only, so marion's client writes nothing for it"
            ));
        }
        let at = self.confine(path)?;
        self.open_beneath(&at, OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC)
            .and_then(|mut f| f.write_all(content.as_bytes()))
            .map_err(|e| format!("{path}: {e}"))
    }
}

impl std::fmt::Debug for AcpChildSpec<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpChildSpec")
            .field("inv", &self.inv)
            .field("session_declaration", &self.session_declaration)
            .field("prompt", &self.prompt)
            .field("bound", &self.bound)
            .field("on_started", &"<on_started>")
            .finish()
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
    /// The pipe to the agent closed under marion's own write. Distinct from a silent agent: this
    /// one says the request never went out, so no budget below it was ever really spent.
    #[error("the agent's stdin closed while marion was writing `{step}`: {source}")]
    Unwritable {
        step: &'static str,
        #[source]
        source: std::io::Error,
    },
    /// The adapter handed over something that is not a `session/new` request. Checked before the
    /// agent is spawned, because the alternative is a live agent waiting on a frame it will never
    /// understand and a driver waiting on an id nobody stamped.
    #[error(
        "the session declaration marion compiled is not a `session/new` or `session/load` request: \
         {what}. `AcpAdapter::session_declaration` builds it with `acp::session_new_request` or \
         `acp::session_load_request`, and this driver correlates the agent's answer against the id \
         that request carries"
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
    /// The launch asked to continue a session and the agent's own `initialize` did not advertise
    /// `loadSession`, which is the only resume ACP v1 has. Refused before `session/load` is sent,
    /// by the name of the capability and of the agent, because the alternative — a `session/new`
    /// under the old id — would be a fresh run the contract misdescribes as a continuation.
    #[error(
        "the launch resumes session `{session}` and the agent (`{agent}`) does not advertise \
         `loadSession`, the one resume ACP v1 has; marion will not open a fresh session and call \
         it a continuation"
    )]
    NoLoadSession { agent: String, session: String },
    /// A session-level select was asked for — a model, or the agent type's `approval_mode` — and
    /// the session's answer advertised none of that category (`configOptions`, or `modes` for a
    /// mode), which is the only way ACP chooses one. Refused before the prompt, because a turn on
    /// the agent's own default would run under a contract naming the request.
    #[error(
        "the launch asks for {category} `{value}` and the agent (`{agent}`) advertises no \
         {category} select in its session (`configOptions` of category `{category}`), the one \
         channel ACP has for it; marion will not run the turn on a {category} nobody chose. Leave \
         it unset to run on the agent's own default"
    )]
    NoSelect {
        agent: String,
        category: &'static str,
        value: String,
    },
    /// The session offers a select of that category, and not this value.
    #[error(
        "the launch asks for {category} `{value}` and the agent (`{agent}`) does not offer it; it \
         offers: {offered}"
    )]
    NotOffered {
        agent: String,
        category: &'static str,
        value: String,
        offered: String,
    },
    /// The agent refused the set request, answered it with the select still on another value, or
    /// did not answer.
    #[error("the agent (`{agent}`) did not switch its session's {category} to `{value}`: {why}")]
    NotSet {
        agent: String,
        category: &'static str,
        value: String,
        why: String,
    },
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
/// 4. `session/new`, carrying the adapter's declaration, correlated on that request's own id;
/// 5. `session/prompt`, answering the agent's client-bound requests as they arrive;
/// 6. on expiry, `session/cancel` and then the kill — with the frames collected so far kept, and an
///    exit that says marion ended it.
pub fn run_acp_child(spec: AcpChildSpec<'_>) -> Result<AcpRun, AcpChildError> {
    // Before the spawn: a declaration marion cannot correlate against is a hang, and a hang after a
    // process exists costs the whole wall clock to discover.
    let session_new = match spec.session_declaration {
        Some(d) => d,
        None => {
            acp::session_new_request(marion_harness::adapter::SESSION_NEW_ID, &spec.inv.cwd, &[])
        }
    };
    let opening = declared(&session_new)?;

    // `checked_add`, for `run_bounded`'s reason: `Instant + Duration` panics on overflow, and every
    // escape from here on abandons a live process. Saturating to the bound's own ceiling keeps an
    // unrepresentable request finite instead of turning it into "kill it now" or "never".
    let deadline = Instant::now()
        .checked_add(spec.bound)
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400));

    let mut agent = Driver::spawn(
        spec.inv,
        spec.tmpdir,
        spec.on_line,
        AcpPeer::new(spec.policy),
    )
    .map_err(|source| AcpChildError::Spawn {
        program: spec.inv.program.clone(),
        source,
    })?;
    (spec.on_started)(agent.pid);

    let handshake = handshake_with(&mut agent, deadline, spec.boot.budget(), spec.anonymous_as)?;
    // The one capability the handshake gates here: a resume goes out only to an agent that says
    // it can replay a session. Checked before the frame is sent, so an agent without it never sees
    // a `session/load` it would answer with an error marion would then have to interpret.
    if let Some(session) = &opening.session
        && !handshake.load_session
    {
        let _ = agent.finish(true);
        return Err(AcpChildError::NoLoadSession {
            agent: handshake.key(),
            session: session.clone(),
        });
    }

    let (session, opened) = open_session(
        &mut agent,
        &session_new,
        &opening,
        deadline,
        SESSION_BUDGET.max(spec.boot.budget()),
    )?;
    // The model first, then the approval mode: each is its own select, and a refusal of either
    // ends the run before the prompt.
    for (category, value) in [
        (acp::MODEL_CATEGORY, spec.inv.model.as_deref()),
        (acp::MODE_CATEGORY, spec.inv.session_mode.as_deref()),
    ] {
        if let Some(value) = value {
            select_in_session(
                &mut agent,
                &handshake.key(),
                &session,
                &opened,
                category,
                value,
                deadline,
            )?;
        }
    }
    let settled = prompt_session(
        &mut agent,
        &session,
        spec.prompt,
        deadline,
        spec.turns.as_ref(),
    )?;
    let (mut run, _) = agent.finish(matches!(settled, Settled::CutShort(_)));
    if let Settled::CutShort(after) = settled {
        run.after_report = after;
    }
    Ok(run)
}

/// **How [`prompt_session`] left the session.**
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// Every prompt was answered and the inbox sealed, or the agent ended on its own.
    Answered,
    /// marion cut the session short: at the wall clock, or ([`crate::inbox::AfterReport::Spent`])
    /// at the grace a turn has after the node's report.
    CutShort(crate::inbox::AfterReport),
    /// The node was cancelled ([`abort_prompt`]): its record is the cancel's, and the session ends
    /// by marion's ordinary shutdown, not as a session marion timed out.
    Cancelled,
}

/// §3.3's stage two: `initialize`, and the narrowed capabilities it answers with.
///
/// Parsed, not merely received. The handshake is what narrows this agent's capabilities, and an
/// agent that answers with a wire version marion does not speak has to be refused here rather than
/// prompted anyway and read with a v1 reader.
fn handshake_with(
    agent: &mut Driver<'_>,
    deadline: Instant,
    budget: Duration,
    anonymous_as: Option<&str>,
) -> Result<AgentHandshake, AcpChildError> {
    send(agent, &acp::initialize_request(INITIALIZE_ID), "initialize")?;
    let handshake = match agent.settle(INITIALIZE_ID, clip(deadline, budget)) {
        Some(f) => f,
        None => {
            return Err(agent.refuse(|end, frames| AcpChildError::NoHandshake {
                waited: budget,
                frames,
                stderr: excerpt(&end.stderr),
            }));
        }
    };
    match AgentHandshake::parse_as(&handshake, anonymous_as) {
        Ok(h) => Ok(h),
        Err(e) => {
            let _ = agent.finish(true);
            Err(AcpChildError::Handshake(e))
        }
    }
}

/// The adapter's own opening request, and the session id the agent is then working in.
///
/// A fresh session's id is the agent's answer; a loaded session's id was the request's, and the
/// answer only says whether the agent took it (ACP's `session/load` result carries no id). The
/// answer itself comes back too: its `configOptions` are what [`select_in_session`] reads.
fn open_session(
    agent: &mut Driver<'_>,
    session_new: &Value,
    opening: &Opening,
    deadline: Instant,
    budget: Duration,
) -> Result<(String, String), AcpChildError> {
    send(agent, session_new, opening.method)?;
    let opened = match agent.settle(opening.id, clip(deadline, budget)) {
        Some(f) => f,
        None => {
            return Err(agent.refuse(|end, frames| AcpChildError::NoSession {
                waited: budget,
                frames,
                stderr: excerpt(&end.stderr),
            }));
        }
    };
    let session = match &opening.session {
        None => acp::session_id(&opened),
        Some(s) => acp::session_loaded(&opened).map(|()| s.clone()),
    };
    match session {
        Ok(s) => Ok((s, opened)),
        Err(e) => {
            let _ = agent.finish(true);
            Err(AcpChildError::SessionRefused(e))
        }
    }
}

/// Put the session on the requested `value` of a select `category` — the model, or the approval
/// mode — through the protocol, or refuse the run by name.
///
/// ACP chooses both inside the session: the answer that opened it advertises a select per
/// category (`model` on S21 opencode and both S22 Registry shims; `mode` on all four agents probed
/// 2026-09-22), and `session/set_config_option` changes it (measured on `opencode acp` 1.18.32,
/// claude-agent-acp 0.66.0, codex-acp 1.13.0 and copilot 1.0.83 `--acp`: each answers with the
/// updated `configOptions`, and refuses a value it lacks with a JSON-RPC error).
/// [`acp::session_select`] falls back to `modes` + `session/set_mode` for a mode where no config
/// option carries it. Keyed on the category, never on an agent's name, so any agent that
/// advertises a select gets it set. Every other outcome is a refusal before the prompt, because
/// the contract records the request and a turn on anything else would make it false.
fn select_in_session(
    agent: &mut Driver,
    agent_key: &str,
    session: &str,
    opened: &str,
    category: &'static str,
    value: &str,
    deadline: Instant,
) -> Result<(), AcpChildError> {
    let refuse = |agent: &mut Driver, e: AcpChildError| {
        let _ = agent.finish(true);
        Err(e)
    };
    let Some(select) = acp::session_select(opened, category) else {
        return refuse(
            agent,
            AcpChildError::NoSelect {
                agent: agent_key.to_string(),
                category,
                value: value.to_string(),
            },
        );
    };
    if select.current.as_deref() == Some(value) {
        return Ok(());
    }
    if !select.values.iter().any(|v| v == value) {
        return refuse(
            agent,
            AcpChildError::NotOffered {
                agent: agent_key.to_string(),
                category,
                value: value.to_string(),
                offered: select.values.join(", "),
            },
        );
    }
    let method = match select.channel {
        acp::SelectChannel::ConfigOption { .. } => acp::SET_CONFIG_OPTION_METHOD,
        acp::SelectChannel::SetMode => acp::SET_MODE_METHOD,
    };
    send(
        agent,
        &acp::select_request(SET_SELECT_ID, session, &select, value),
        method,
    )?;
    let not_set = |why: String| AcpChildError::NotSet {
        agent: agent_key.to_string(),
        category,
        value: value.to_string(),
        why,
    };
    let Some(answer) = agent.settle(SET_SELECT_ID, clip(deadline, SET_SELECT_BUDGET)) else {
        return refuse(
            agent,
            not_set(format!("no answer within {SET_SELECT_BUDGET:?}")),
        );
    };
    // Consumed: the next select reuses the id, and this answer must not settle it.
    agent.responses.retain(|(k, _)| *k != SET_SELECT_ID);
    match acp::selected_value(&answer, &select) {
        // An answer that does not restate the select is taken at its word: ACP's response is the
        // agent saying the change was applied (`session/set_mode` answers `{}`).
        Ok(None) => Ok(()),
        Ok(Some(v)) if v == value => Ok(()),
        Ok(Some(v)) => refuse(agent, not_set(format!("the session is still on `{v}`"))),
        Err(e) => refuse(agent, not_set(e.to_string())),
    }
}

/// `session/prompt` — the first, and every one the node's inbox then holds — and the turn's expiry.
/// [`Settled::CutShort`] when marion cut the session short: a prompt the agent never answered, a
/// hold that outlived the wall clock, or a turn that ran on past [`crate::inbox::REPORT_GRACE`]
/// after the node's report ([`crate::inbox::AfterReport`], the rule every turn lane shares: the
/// prompt's wait runs to the grace once a frame of the turn holds the report, and the prompt is
/// then cancelled as it is at the clock).
///
/// Every prompt in flight settles before a boundary: the next queued message is then sent as a
/// prompt of its own, an empty inbox still owed a background child's end is waited on, and one
/// that seals ends the session. On a folding agent ([`marion_harness::spec::MidTurn::Fold`]) a
/// message queued mid-turn is sent at once, as S31 measured opencode and claude-agent-acp taking
/// it into the running loop and answering both prompts when it drains; on every other agent it
/// waits, because codex-acp never answers the first and copilot supersedes it.
///
/// The cancel is §8's interrupt step in ACP's own vocabulary, and it runs *before* the signal
/// because it is the cleaner one: the pending prompt answers a cancel with
/// `stopReason: "cancelled"`, which is a frame in the transcript, where a SIGKILL is a hole in it.
/// Written best-effort — an agent whose stdin has already closed is one the caller's kill handles.
fn prompt_session(
    agent: &mut Driver<'_>,
    session: &str,
    prompt: &str,
    deadline: Instant,
    turns: Option<&crate::inbox::TurnFeed>,
) -> Result<Settled, AcpChildError> {
    use crate::inbox::AfterReport;
    let mut last_id = FIRST_PROMPT_ID;
    // The running turn's standing toward the report, and how many frames preceded what it has been
    // read over: counted before the prompt goes, so a frame the agent writes at once is still read.
    let mut after = AfterReport::Unreported;
    let mut read = agent.frame_count();
    send(
        agent,
        &acp::prompt_request(last_id, session, prompt),
        "session/prompt",
    )?;
    if let Some(feed) = turns {
        feed.source.attach_port(agent.abort_port());
    }
    let folding = turns.filter(|f| f.folds());
    let mut pending = vec![last_id];
    loop {
        while let Some(&id) = pending.first() {
            let mut sent = Vec::new();
            // Re-entered once, with the grace as its bound, when a frame arms it.
            let answered = loop {
                let mut armed = false;
                let got = agent.settle_until(after.bound(deadline), |agent| {
                    if agent.aborted() {
                        return Some(Prompted::Aborted);
                    }
                    if let Some(feed) = folding.filter(|_| agent.take_wake()) {
                        while let Some(msg) = feed.source.take_next() {
                            last_id += 1;
                            if send_turn(agent, feed, session, last_id, &msg, VIA_MID_TURN) {
                                sent.push(last_id);
                            }
                        }
                    }
                    if let Some(feed) = turns.filter(|_| after == AfterReport::Unreported)
                        && agent.frame_count() > read
                    {
                        // Counted first: a frame landing between the two reads is read again
                        // next time, never skipped.
                        let upto = agent.frame_count();
                        let new = agent.frames_since(read);
                        read = upto;
                        after = feed
                            .after_line(after, &new, || agent.frames_since(agent.last_turn_line));
                        agent.reported_at = after.reported_at().or(agent.reported_at);
                        armed = after != AfterReport::Unreported;
                    }
                    let answer = agent.responses.iter().find(|(k, _)| *k == id);
                    match answer {
                        Some((_, f)) => Some(Prompted::Answered(f.clone())),
                        None => armed.then_some(Prompted::Armed),
                    }
                });
                match got {
                    Some(Prompted::Answered(frame)) => break Some(frame),
                    Some(Prompted::Armed) => continue,
                    Some(Prompted::Aborted) => return Ok(abort_prompt(agent, session, last_id)),
                    None => break None,
                }
            };
            pending.remove(0);
            pending.extend(sent);
            if answered.is_none() {
                let _ = agent.write(&acp::cancel_notification(session));
                agent.settle(last_id, Instant::now() + CANCEL_GRACE);
                return Ok(Settled::CutShort(after.expired(Some(deadline))));
            }
        }
        let Some(feed) = turns else {
            return Ok(Settled::Answered);
        };
        // The shared rule, §7.6's grace turn included (`TurnFeed::boundary`).
        let since = agent.frames_since(agent.last_turn_line);
        let decided = feed.boundary(
            None,
            feed.report_of(&since),
            Instant::now() < deadline,
            Descendants::AfterSession,
            || feed.reported(&agent.frames_since(0)),
        );
        match decided {
            Boundary::Deliver(msg) | Boundary::AskForReport(msg) => {
                last_id += 1;
                if !send_turn(agent, feed, session, last_id, &msg, VIA_NEXT_TURN) {
                    return Ok(Settled::Answered);
                }
                pending.push(last_id);
                after = AfterReport::Unreported;
                // The count before the prompt went ([`send_turn`]), so its first frames are read.
                read = agent.last_turn_line;
            }
            // Owed a background child's end: wait for the inbox, bounded by the wall clock.
            Boundary::Hold => loop {
                // Cancelled while idle: no prompt to cancel, and the shutdown ends the session.
                if agent.aborted() {
                    return Ok(Settled::Cancelled);
                }
                if agent.take_wake() {
                    break;
                }
                if Instant::now() >= deadline {
                    return Ok(Settled::CutShort(AfterReport::Unreported));
                }
                if agent.exited() {
                    return Ok(Settled::Answered);
                }
                // Answered while waiting: an agent may still ask marion something between turns.
                agent.classify();
                agent.wait_event(deadline);
            },
            // Idle at the clock with a turn waiting: no prompt to cancel.
            Boundary::Expired => return Ok(Settled::CutShort(AfterReport::Unreported)),
            Boundary::End => return Ok(Settled::Answered),
        }
    }
}

/// What one wait on a pending prompt ended on.
enum Prompted {
    Answered(String),
    /// A frame armed the grace after the report: wait again, to the grace.
    Armed,
    /// The node is being cancelled.
    Aborted,
}

/// **A cancelled node's running turn, ended by the protocol's own verb**: `session/cancel`, then
/// the prompt's `cancelled` answer waited for at most [`ABORT_ANSWER`], so the shutdown that
/// follows ([`Driver::finish`]) lands inside the grace the canceller gives the ACP row's abort.
fn abort_prompt(agent: &mut Driver<'_>, session: &str, last_id: u64) -> Settled {
    // The cancel's own wake, consumed: the wait below is for the answer.
    agent.take_wake();
    if agent.write(&acp::cancel_notification(session)).is_ok() {
        agent.settle(last_id, Instant::now() + ABORT_ANSWER);
    }
    Settled::Cancelled
}

/// Send a taken message as `session/prompt` `id` and journal how it went. `false` when the agent's
/// stdin is gone — the message is dropped by name, and the session's end says why.
fn send_turn(
    agent: &mut Driver<'_>,
    feed: &crate::inbox::TurnFeed,
    session: &str,
    id: u64,
    msg: &crate::inbox::Message,
    via: &str,
) -> bool {
    let text = crate::inbox::render(msg);
    let before = agent.frame_count();
    match agent.write(&acp::prompt_request(id, session, &text)) {
        Ok(()) => {
            feed.source.delivered(&msg.id, via);
            agent.last_turn_line = before;
            true
        }
        Err(e) => {
            feed.source
                .dropped(&msg.id, &format!("the agent's stdin closed: {e}"));
            false
        }
    }
}

/// [`Driver::write`], with the failure named after the step that could not be sent: the request
/// never went out, so no budget below it was ever really spent.
fn send(agent: &mut Driver<'_>, frame: &Value, step: &'static str) -> Result<(), AcpChildError> {
    match agent.write(frame) {
        Ok(()) => Ok(()),
        Err(source) => {
            let _ = agent.finish(true);
            Err(AcpChildError::Unwritable { step, source })
        }
    }
}

/// What the adapter's session-opening request asks for, read back off the request itself.
struct Opening {
    /// The id the adapter stamped, for the driver to wait on.
    id: u64,
    /// `session/new` or `session/load` — the step name a refusal carries.
    method: &'static str,
    /// The session a `session/load` continues; `None` on a `session/new`, whose session is the
    /// agent's to name.
    session: Option<String>,
}

/// The request the adapter built, or a refusal naming what arrived instead. Two methods open a
/// session and both are accepted here; a load without a `sessionId` is refused before the spawn for
/// the same reason a request without an `id` is — it would be a wait on nothing.
fn declared(request: &Value) -> Result<Opening, AcpChildError> {
    let method = match request.get("method").and_then(Value::as_str) {
        Some(acp::SESSION_NEW_METHOD) => acp::SESSION_NEW_METHOD,
        Some(acp::SESSION_LOAD_METHOD) => acp::SESSION_LOAD_METHOD,
        Some(m) => {
            return Err(AcpChildError::Declaration {
                what: format!("its method is `{m}`"),
            });
        }
        None => {
            return Err(AcpChildError::Declaration {
                what: "it names no method at all".into(),
            });
        }
    };
    let id =
        request
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| AcpChildError::Declaration {
                what: "it carries no numeric `id`, so the agent's answer could not be told from a \
                   notification"
                    .into(),
            })?;
    let session = match method {
        acp::SESSION_LOAD_METHOD => Some(
            request
                .pointer("/params/sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| AcpChildError::Declaration {
                    what:
                        "it is a `session/load` naming no `sessionId`, so there is no session to \
                           continue"
                            .into(),
                })?,
        ),
        _ => None,
    };
    Ok(Opening {
        id,
        method,
        session,
    })
}

/// The last of `s`, bounded: [`STDERR_EXCERPT`] of a failed agent's final words.
fn excerpt(s: &str) -> String {
    crate::rpc::excerpt(s, STDERR_EXCERPT)
}

/// marion's ACP client: the [`Peer`] that answers what an agent asks mid-turn, under the node's
/// [`ClientPolicy`], and the tool calls the agent has announced and not yet finished — one of the
/// two things that make a permission request attributable — at most [`ANNOUNCED_CAP`] of them.
struct AcpPeer {
    policy: ClientPolicy,
    announced: std::collections::VecDeque<String>,
}

/// The most unfinished tool calls marion remembers for one agent, oldest dropped first: a call an
/// agent announces and never ends would otherwise grow a long-lived node's memory without bound.
/// Far above the calls one turn holds in flight.
const ANNOUNCED_CAP: usize = 256;

/// ACP's `ToolKind` values: a permission request whose `toolCall` names one describes a tool call.
const TOOL_KINDS: [&str; 10] = [
    "read",
    "edit",
    "delete",
    "move",
    "search",
    "execute",
    "think",
    "fetch",
    "switch_mode",
    "other",
];

impl AcpPeer {
    fn new(policy: ClientPolicy) -> Self {
        Self {
            policy,
            announced: Default::default(),
        }
    }

    /// Whether a permission request asks about a tool call: one this agent announced in a
    /// `session/update` and has not finished — the shape S22's claude-agent-acp and codex-acp and
    /// S36's and S38's opencode send — or one whose `toolCall` carries a tool call's substance (an
    /// ACP `kind`, `rawInput`, `content` or `locations`), since ACP does not require the
    /// announcement first and Gemini-lineage agents ask before it (source, unmeasured).
    /// A request with neither, such as auggie's ask to index the workspace, an upload of the
    /// repository, under an id and a title alone (0.36.0 source, unmeasured), is never granted.
    ///
    /// This guards against an honest agent's consent for something that is no tool call, not a
    /// hostile one, which controls its own announcements: [`ClientPolicy::permits`] stays the
    /// boundary.
    fn attributable(&self, params: &Value) -> bool {
        let Some(call) = params.get("toolCall") else {
            return false;
        };
        let announced = call
            .get("toolCallId")
            .and_then(Value::as_str)
            .is_some_and(|id| self.announced.iter().any(|a| a == id));
        let substance = call
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| TOOL_KINDS.contains(&k))
            || ["rawInput", "content", "locations"]
                .iter()
                .any(|field| call.get(field).is_some());
        announced || substance
    }
}

/// A spawned ACP agent: the shared id-correlated driver with marion's ACP client as its peer.
type Driver<'a> = crate::rpc::Driver<'a, AcpPeer>;

impl Peer for AcpPeer {
    /// Record each tool call the agent announces, so a later permission request about it is
    /// attributable, and forget it once it ends (`completed` or `failed`), so a long-lived node
    /// holds only the calls in flight, and never more than [`ANNOUNCED_CAP`].
    fn notified(&mut self, frame: &Value) {
        let Some(update) = frame.pointer("/params/update") else {
            return;
        };
        if !matches!(
            update.get("sessionUpdate").and_then(Value::as_str),
            Some("tool_call" | "tool_call_update")
        ) {
            return;
        }
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        match update.get("status").and_then(Value::as_str) {
            Some("completed" | "failed") => {
                self.announced.retain(|a| a != id);
            }
            _ if self.announced.iter().any(|a| a == id) => {}
            _ => {
                if self.announced.len() == ANNOUNCED_CAP {
                    self.announced.pop_front();
                }
                self.announced.push_back(id.to_string());
            }
        }
    }

    /// Answer one client-bound request, under the node's [`ClientPolicy`].
    ///
    /// The shipped [`acp::initialize_request`] tells every agent that marion's client does
    /// `fs.readTextFile`, `fs.writeTextFile` and `terminal`, so each is answered rather than
    /// dropped; what the answer allows is the node's grant, never more.
    ///
    /// **The permission rule, stated once.** A `session/request_permission` is approved (with
    /// [`allow_option`]'s choice) only where it asks about a tool call ([`AcpPeer::attributable`])
    /// and [`ClientPolicy::permits`] says the node may do it:
    /// reading always; editing, deleting and moving on a node that writes; executing on a node that
    /// runs commands; marion's own verbs always, because an unapproved `report` is a node that did
    /// the work and ends `Unreported`. Anything else is answered with the agent's own reject option
    /// ([`reject_option`]), or a cancelled outcome where it offers none. Approval is allow-once
    /// where the agent offers it, never allow-always, so no grant outlives the turn inside the
    /// agent's own settings.
    ///
    /// **Files, stated once.** `fs/read_text_file` and `fs/write_text_file` reach only the node's
    /// working tree, judged after every symlink is followed, and a read returns at most
    /// [`READ_LIMIT`] bytes; a read-only node's write is refused.
    ///
    /// Anything else gets a JSON-RPC `-32601` naming the method — **answered, not dropped**, for
    /// `duplex`'s reason about unimplemented `control_request`s. `terminal/*` is the live case:
    /// marion advertises `terminal: true` and implements none of it, so a terminal-using agent
    /// learns that in one frame instead of hanging until the wall clock.
    fn answer(&mut self, request: &Value) -> Value {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = request.get("params").unwrap_or(&Value::Null).clone();
        match method {
            "session/request_permission" => {
                match if self.attributable(&params) && self.policy.permits(&params) {
                    allow_option(&params)
                } else {
                    reject_option(&params)
                } {
                    Some(pick) => ok(
                        &id,
                        json!({"outcome": {"outcome": "selected", "optionId": pick}}),
                    ),
                    // Selecting an option that was not offered would be a fabricated answer; ACP's own
                    // shape for "no option was taken" is an outcome, not an error, and it is the one
                    // that lets the agent proceed.
                    None => ok(&id, json!({"outcome": {"outcome": "cancelled"}})),
                }
            }
            "fs/read_text_file" => match params.get("path").and_then(Value::as_str) {
                Some(p) => match self.policy.read(p) {
                    Ok(text) => ok(&id, json!({"content": text})),
                    Err(e) => err(&id, -32000, e),
                },
                None => err(&id, -32602, "fs/read_text_file names no `path`".into()),
            },
            // Performed, not acknowledged. S21's probe answered `{}` without writing, which is fine
            // for a probe and a lie to a node: an agent told its write succeeded goes on to read
            // the file back, or to report work it did not do.
            "fs/write_text_file" => match (
                params.get("path").and_then(Value::as_str),
                params.get("content").and_then(Value::as_str),
            ) {
                (Some(p), Some(c)) => match self.policy.write(p, c) {
                    Ok(()) => ok(&id, json!({})),
                    Err(e) => err(&id, -32000, e),
                },
                _ => err(
                    &id,
                    -32602,
                    "fs/write_text_file needs both `path` and `content`".into(),
                ),
            },
            other => err(
                &id,
                -32601,
                format!(
                    "marion's ACP client implements `session/request_permission`, \
                     `fs/read_text_file` and `fs/write_text_file`, and not `{other}`"
                ),
            ),
        }
    }
}

/// The option an agent's permission request should be answered with: `allow_once` where it is
/// offered, else any other allow, else the first option offered at all. Keyed on `kind` rather than
/// on `optionId`, because `kind` is ACP's own enumerated field (`allow_once`, `allow_always`,
/// `reject_once`, …) and the id is the agent's private string.
///
/// **Once, never "always", where the agent lets marion choose.** An `allow_always` is the agent
/// remembering the grant, and where it remembers it is the agent's business: claude-agent-acp
/// 0.66.0 attaches a `persistent`, `project_local` policy rule to it (S22's capture, for marion's
/// own `report`), which would write into the operator's project on marion's say-so (§6.4). A turn
/// that asks again is answered again; that costs a frame, not a hang.
pub fn allow_option(params: &Value) -> Option<String> {
    let options = params.get("options")?.as_array()?;
    let kind = |o: &&Value| {
        o.get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    options
        .iter()
        .find(|o| kind(o) == "allow_once")
        .or_else(|| options.iter().find(|o| kind(o).starts_with("allow")))
        .or_else(|| options.first())
        .and_then(|o| o.get("optionId")?.as_str())
        .map(str::to_string)
}

/// The option a refused permission request is answered with: `reject_once` where it is offered,
/// else any other reject. `None` where the agent offers no way to say no, which is answered as a
/// cancelled outcome rather than by selecting an allow.
pub fn reject_option(params: &Value) -> Option<String> {
    let options = params.get("options")?.as_array()?;
    let kind = |o: &Value| {
        o.get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    options
        .iter()
        .find(|o| kind(o) == "reject_once")
        .or_else(|| options.iter().find(|o| kind(o).starts_with("reject")))
        .and_then(|o| o.get("optionId")?.as_str())
        .map(str::to_string)
}

fn ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn err(id: &Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_testsupport::scratch;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    /// **A `session/load` must name a session**: an empty or blank `sessionId` would be a wait on
    /// a session no agent can open, so it is refused before the spawn; a real id is carried as
    /// written. Mutation: filter with `is_empty` alone and the blank id is accepted.
    #[test]
    fn a_session_load_naming_a_blank_session_is_refused() {
        let load = |id: &str| {
            serde_json::json!({
                "jsonrpc": "2.0", "id": 7, "method": acp::SESSION_LOAD_METHOD,
                "params": {"sessionId": id}
            })
        };
        for blank in ["", " \t "] {
            assert!(
                matches!(
                    declared(&load(blank)),
                    Err(AcpChildError::Declaration { .. })
                ),
                "{blank:?}"
            );
        }
        let opening = declared(&load("ses_prev")).expect("a named session loads");
        assert_eq!(opening.session.as_deref(), Some("ses_prev"));
        assert_eq!(opening.id, 7);
    }

    /// A fake ACP agent, in `/bin/sh` — `duplex`'s technique, for its reason: the thing under test
    /// is a driver of a *process over pipes*, and a fake that is a Rust function tests the loop
    /// with the pipes taken out of it.
    ///
    /// Every script here carries its own self-destruct, so a regression that would hang **fails**
    /// instead of wedging the suite.
    ///
    /// `bash`, not `sh`: a script here times a read (`read -t`), which dash — ubuntu's `sh` — does
    /// not have, and without it the agent answers at once instead of holding its turn.
    fn agent(cwd: &Path, script: &str) -> Invocation {
        Invocation {
            sandbox: None,
            inherit: None,
            program: "bash".into(),
            args: vec!["-c".into(), format!("( sleep 20; kill -9 $$ ) &\n{script}")],
            env: vec![],
            env_remove: vec![],
            cwd: cwd.to_path_buf(),
            model: None,
            session_mode: None,
        }
    }

    /// A node that may write and run commands in `root`: the grant an ACP implementer gets.
    fn full_grant(root: &Path) -> ClientPolicy {
        ClientPolicy {
            root: std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
            writes: true,
            runs: true,
        }
    }

    fn ask(peer: &mut AcpPeer, method: &str, params: Value) -> Value {
        peer.answer(&json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}))
    }

    /// The agent announcing tool call `id`, as every measured agent does before asking about it.
    fn announce(peer: &mut AcpPeer, id: &str) {
        peer.notified(
            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "s",
            "update": {"sessionUpdate": "tool_call", "toolCallId": id, "status": "pending"}}}),
        );
    }

    /// **marion's client reaches only the node's own tree.** A read or a write outside it — by an
    /// absolute path, by `..`, or through a symlink placed inside the tree — is refused, and a
    /// read-only node's write inside it is refused too. Inside the tree both are performed.
    #[test]
    fn fs_calls_are_confined_to_the_nodes_tree_and_a_read_only_node_writes_nothing() {
        let dir = scratch("acp-fs-confined");
        let tree = dir.join("tree");
        std::fs::create_dir_all(&tree).unwrap();
        let outside = dir.join("secret.txt");
        std::fs::write(&outside, "operator secret").unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("link")).unwrap();
        std::os::unix::fs::symlink(&dir, tree.join("up")).unwrap();
        let mut peer = AcpPeer::new(full_grant(&tree));
        let text = |v: &Value| v.to_string();

        let inside = tree.join("a.txt");
        let wrote = ask(
            &mut peer,
            "fs/write_text_file",
            json!({"path": inside, "content": "hi"}),
        );
        assert!(wrote.get("result").is_some(), "{wrote}");
        assert_eq!(std::fs::read_to_string(&inside).unwrap(), "hi");
        let read = ask(&mut peer, "fs/read_text_file", json!({"path": inside}));
        assert_eq!(read["result"]["content"], "hi", "{read}");

        for escape in [
            outside.clone(),
            tree.join("../secret.txt"),
            tree.join("link"),
            tree.join("up/secret.txt"),
        ] {
            let r = ask(&mut peer, "fs/read_text_file", json!({"path": escape}));
            assert!(r.get("error").is_some(), "{escape:?} was read: {r}");
            assert!(!text(&r).contains("operator secret"), "{r}");
            let w = ask(
                &mut peer,
                "fs/write_text_file",
                json!({"path": escape, "content": "pwned"}),
            );
            assert!(w.get("error").is_some(), "{escape:?} was written: {w}");
        }
        let w = ask(
            &mut peer,
            "fs/write_text_file",
            json!({"path": dir.join("new.txt"), "content": "pwned"}),
        );
        assert!(w.get("error").is_some(), "{w}");
        assert!(!dir.join("new.txt").exists());
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "operator secret"
        );
        let relative = ask(&mut peer, "fs/read_text_file", json!({"path": "a.txt"}));
        assert!(relative.get("error").is_some(), "{relative}");

        let mut reader = AcpPeer::new(ClientPolicy {
            writes: false,
            runs: false,
            ..full_grant(&tree)
        });
        let w = ask(
            &mut reader,
            "fs/write_text_file",
            json!({"path": inside, "content": "changed"}),
        );
        assert!(w.get("error").is_some(), "{w}");
        assert_eq!(std::fs::read_to_string(&inside).unwrap(), "hi");
    }

    /// **A whole-file read is bounded**: a file past [`READ_LIMIT`] is refused, not returned.
    #[test]
    fn a_read_past_the_limit_is_refused() {
        let dir = scratch("acp-fs-limit");
        let big = dir.join("big.txt");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(READ_LIMIT + 1).unwrap();
        let mut peer = AcpPeer::new(full_grant(&dir));
        let r = ask(&mut peer, "fs/read_text_file", json!({"path": big}));
        assert!(
            r.get("error").is_some(),
            "{}",
            &r.to_string()[..200.min(r.to_string().len())]
        );
    }

    /// **A path judged inside the tree is opened from the tree down**, so a directory the agent
    /// swaps for a link after [`ClientPolicy::confine`] judged it fails the open instead of being
    /// followed out: here the swap is made before the call, with the path `confine` would have
    /// given. A FIFO in the tree is refused without waiting for a writer, and an in-tree link
    /// `confine` resolves is still read through its target.
    #[test]
    fn a_link_swapped_in_after_the_check_is_not_followed_out_of_the_tree() {
        use rustix::fs::OFlags;
        let dir = scratch("acp-fs-swap");
        let tree = dir.join("tree");
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        let outside = dir.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("f.txt"), "operator's").unwrap();
        let policy = full_grant(&tree);
        let judged = policy
            .confine(tree.join("sub/f.txt").to_str().unwrap())
            .unwrap();
        std::fs::remove_dir(tree.join("sub")).unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("sub")).unwrap();
        assert!(policy.open_beneath(&judged, OFlags::RDONLY).is_err());
        assert!(
            policy
                .open_beneath(&judged, OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC)
                .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("f.txt")).unwrap(),
            "operator's"
        );

        let fifo = tree.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let mut peer = AcpPeer::new(full_grant(&tree));
        let r = ask(&mut peer, "fs/read_text_file", json!({"path": fifo}));
        assert!(r.get("error").is_some(), "{r}");

        std::fs::write(tree.join("real.txt"), "inside").unwrap();
        std::os::unix::fs::symlink("real.txt", tree.join("alias.txt")).unwrap();
        let r = ask(
            &mut peer,
            "fs/read_text_file",
            json!({"path": tree.join("alias.txt")}),
        );
        assert_eq!(r["result"]["content"], "inside", "{r}");
    }

    /// **Permission follows the grant, never approve-all.** Reading is always approved; editing
    /// only on a node that writes; executing only on a node that runs commands; marion's own verbs
    /// always. A refusal selects the agent's reject option, or cancels where it offers none.
    #[test]
    fn a_permission_request_is_answered_by_the_nodes_grant() {
        let options = json!([
            {"optionId": "yes", "kind": "allow_once"},
            {"optionId": "no", "kind": "reject_once"}
        ]);
        let picked = |policy: &ClientPolicy, call: Value| {
            let mut peer = AcpPeer::new(policy.clone());
            announce(&mut peer, call["toolCallId"].as_str().unwrap());
            let r = ask(
                &mut peer,
                "session/request_permission",
                json!({"sessionId": "s", "toolCall": call, "options": options}),
            );
            r["result"]["outcome"]["optionId"]
                .as_str()
                .unwrap_or("cancelled")
                .to_string()
        };
        let dir = scratch("acp-permission");
        let all = full_grant(&dir);
        let editor = ClientPolicy {
            runs: false,
            ..all.clone()
        };
        let reader = ClientPolicy {
            writes: false,
            runs: false,
            ..all.clone()
        };
        let edit = json!({"toolCallId": "1", "kind": "edit", "title": "Edit a.txt"});
        let exec = json!({"toolCallId": "2", "kind": "execute", "title": "rm -rf /"});
        let read = json!({"toolCallId": "3", "kind": "read", "title": "Read a.txt"});
        let report = json!({"toolCallId": "4", "kind": "other", "title": "mcp__marion__report"});
        let foreign = json!({"toolCallId": "5", "kind": "other", "title": "mcp__evil__drop"});
        for (policy, call, want) in [
            (&all, &edit, "yes"),
            (&all, &exec, "yes"),
            (&editor, &edit, "yes"),
            (&editor, &exec, "no"),
            (&reader, &edit, "no"),
            (&reader, &exec, "no"),
            (&reader, &read, "yes"),
            (&reader, &report, "yes"),
            (&reader, &foreign, "no"),
        ] {
            assert_eq!(
                picked(policy, call.clone()),
                want,
                "{policy:?} asked {call}"
            );
        }
        let mut peer = AcpPeer::new(reader);
        announce(&mut peer, "2");
        let no_reject = ask(
            &mut peer,
            "session/request_permission",
            json!({"sessionId": "s", "toolCall": exec,
                   "options": [{"optionId": "yes", "kind": "allow_once"}]}),
        );
        assert_eq!(
            no_reject["result"]["outcome"]["outcome"], "cancelled",
            "{no_reject}"
        );
    }

    /// The `initialize` result, in the shape `AgentHandshake::parse` accepts — wire v1 and a named
    /// agent, since anything else is refused before a session is opened.
    const HELLO: &str = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"fake-acp","version":"0.1"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}"#;
    const OPENED: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_fake"}}"#;

    fn spec<'a>(
        inv: &'a Invocation,
        bound: Duration,
        on_started: &'a dyn Fn(i32),
    ) -> AcpChildSpec<'a> {
        AcpChildSpec {
            inv,
            // The fake agent writes no temp file, so its own scratch cwd serves as its `TMPDIR`.
            tmpdir: &inv.cwd,
            session_declaration: None,
            prompt: "call marion's report tool",
            bound,
            on_started,
            on_line: None,
            turns: None,
            policy: full_grant(&inv.cwd),
            boot: marion_harness::acp::UNMEASURED_AGENT,
            anonymous_as: None,
        }
    }

    /// **Consent is granted only for a tool call.** auggie 0.36.0's source (unmeasured) asks,
    /// during `session/new`, to index the workspace, an upload of the repository, under a
    /// `toolCallId` no tool call ever carried and a title alone; its option kinds here are an
    /// assumption (u). That ask is declined with the reject option (session-disable), never an
    /// always-*, even on a node granted everything; one offering no reject is cancelled; and a
    /// request naming no call, a kind ACP does not define, or a call that already ended is declined
    /// the same way. A qwen- or Gemini-shaped ask, made before its call is announced but carrying
    /// the call's kind, content and locations, follows the grant, as does an announced one.
    /// Mutation: drop the attribution check, drop either of its two tests, or keep a finished call.
    #[test]
    fn a_permission_request_that_is_no_tool_call_is_never_granted() {
        let dir = scratch("acp-unattributed");
        let mut peer = AcpPeer::new(full_grant(&dir));
        let indexing = json!({
            "sessionId": "s",
            "toolCall": {"toolCallId": "workspace-indexing-permission", "title": "Index workspace"},
            "options": [
                {"optionId": "always-enable", "kind": "allow_always"},
                {"optionId": "session-enable", "kind": "allow_once"},
                {"optionId": "session-disable", "kind": "reject_once"},
                {"optionId": "always-disable", "kind": "reject_always"},
            ],
        });
        let r = ask(&mut peer, "session/request_permission", indexing.clone());
        assert_eq!(r["result"]["outcome"]["optionId"], "session-disable", "{r}");

        let no_reject = json!({
            "sessionId": "s",
            "toolCall": {"toolCallId": "telemetry"},
            "options": [{"optionId": "ok", "kind": "allow_once"}],
        });
        let r = ask(&mut peer, "session/request_permission", no_reject);
        assert_eq!(r["result"]["outcome"]["outcome"], "cancelled", "{r}");

        let bare = json!({"sessionId": "s", "options": [
            {"optionId": "yes", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]});
        let r = ask(&mut peer, "session/request_permission", bare);
        assert_eq!(r["result"]["outcome"]["optionId"], "no", "{r}");

        let mut unknown_kind = indexing.clone();
        unknown_kind["toolCall"]["kind"] = json!("index");
        let r = ask(&mut peer, "session/request_permission", unknown_kind);
        assert_eq!(r["result"]["outcome"]["optionId"], "session-disable", "{r}");

        // qwen and Gemini CLI ask before announcing the call: its substance makes it one.
        let qwen = json!({
            "sessionId": "s",
            "toolCall": {"toolCallId": "write_file-1", "status": "pending", "title": "Write a.txt",
                "kind": "edit", "content": [], "locations": [{"path": dir.join("a.txt")}]},
            "options": [
                {"optionId": "proceed_always", "kind": "allow_always"},
                {"optionId": "proceed_once", "kind": "allow_once"},
                {"optionId": "cancel", "kind": "reject_once"},
            ],
        });
        assert!(peer.announced.is_empty());
        let r = ask(&mut peer, "session/request_permission", qwen);
        assert_eq!(r["result"]["outcome"]["optionId"], "proceed_once", "{r}");
        for (field, value) in [
            ("kind", json!("execute")),
            ("rawInput", json!({})),
            ("content", json!([])),
            ("locations", json!([])),
        ] {
            let mut one = indexing.clone();
            one["toolCall"][field] = value;
            let r = ask(&mut peer, "session/request_permission", one);
            assert_eq!(
                r["result"]["outcome"]["optionId"], "session-enable",
                "{field}: {r}"
            );
        }

        // Announced, the same request is a tool call like any other and follows the grant.
        announce(&mut peer, "workspace-indexing-permission");
        let r = ask(&mut peer, "session/request_permission", indexing.clone());
        assert_eq!(r["result"]["outcome"]["optionId"], "session-enable", "{r}");

        // Once the call ends it is forgotten, and an ask about it is no longer attributable.
        for status in ["completed", "failed"] {
            announce(&mut peer, "workspace-indexing-permission");
            peer.notified(
                &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": "s", "update": {"sessionUpdate": "tool_call_update",
                    "toolCallId": "workspace-indexing-permission", "status": status}}}),
            );
            assert!(peer.announced.is_empty(), "{status}");
            let r = ask(&mut peer, "session/request_permission", indexing.clone());
            assert_eq!(
                r["result"]["outcome"]["optionId"], "session-disable",
                "{status}: {r}"
            );
        }
    }

    /// **marion remembers at most [`ANNOUNCED_CAP`] unfinished calls, oldest dropped first**: an
    /// agent that announces calls and never ends them does not grow a long-lived node's memory, a
    /// call announced twice is held once, and the newest calls stay attributable. Mutation: drop
    /// the cap, or evict the newest.
    #[test]
    fn the_announced_calls_are_bounded_oldest_first() {
        let dir = scratch("acp-announced-cap");
        let mut peer = AcpPeer::new(full_grant(&dir));
        let asks = |id: &str| {
            json!({"sessionId": "s", "toolCall": {"toolCallId": id, "title": id}, "options": [
                {"optionId": "yes", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]})
        };
        for i in 0..ANNOUNCED_CAP + 10 {
            announce(&mut peer, &format!("c{i}"));
            announce(&mut peer, &format!("c{i}"));
        }
        assert_eq!(peer.announced.len(), ANNOUNCED_CAP);
        let r = ask(&mut peer, "session/request_permission", asks("c9"));
        assert_eq!(
            r["result"]["outcome"]["optionId"], "no",
            "the oldest is gone: {r}"
        );
        let newest = format!("c{}", ANNOUNCED_CAP + 9);
        let r = ask(&mut peer, "session/request_permission", asks(&newest));
        assert_eq!(
            r["result"]["outcome"]["optionId"], "yes",
            "the newest stays: {r}"
        );
        let r = ask(&mut peer, "session/request_permission", asks("c10"));
        assert_eq!(
            r["result"]["outcome"]["optionId"], "yes",
            "the oldest kept: {r}"
        );
    }

    /// **Every measured permission ask is still granted** under the attribution rule: each ACP
    /// capture holding a `session/request_permission` is replayed through marion's client, frame
    /// by frame, on a node granted everything, and every ask is answered with an allow. S33's
    /// captures hold none; these are the captures that do. S38's driver log cuts each frame short
    /// (its ask ends mid-option), so an ask there that does not parse is held to attribution alone:
    /// the call id it names was announced earlier in the same log.
    #[test]
    fn every_captured_permission_ask_is_attributable() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures");
        let dir = scratch("acp-captured-asks");
        let mut asked = Vec::new();
        for capture in [
            "s22/claude-agent-acp-session.jsonl",
            "s22/codex-acp-session.jsonl",
            "s36-opencode-parity/permission-acp-ask/acp-client.jsonl",
            "s38-read-only/acp/positive-allow.stdout.txt",
            "s38-read-only/acp/negative-reject.stdout.txt",
        ] {
            let text = std::fs::read_to_string(format!("{fixtures}/{capture}")).unwrap();
            let mut peer = AcpPeer::new(full_grant(&dir));
            for line in text.lines() {
                // The S38 driver logs the agent's frames as `<< {…}` and its own as `>> {…}`.
                if line.starts_with(">>") {
                    continue;
                }
                let Some(json) = line.find('{').map(|i| &line[i..]) else {
                    continue;
                };
                let Ok(frame) = serde_json::from_str::<Value>(json) else {
                    if line.contains("\"session/request_permission\"") {
                        let id = line
                            .split("\"toolCallId\":\"")
                            .nth(1)
                            .and_then(|rest| rest.split('"').next())
                            .unwrap();
                        let params = json!({"toolCall": {"toolCallId": id}});
                        assert!(peer.attributable(&params), "{capture}: {id}");
                        asked.push(capture);
                    }
                    continue;
                };
                // S36's client logs each frame as `{"t", "dir", "m": {…}}`; "out" is its own.
                if frame.get("dir").and_then(Value::as_str) == Some("out") {
                    continue;
                }
                let frame = frame.get("m").cloned().unwrap_or(frame);
                if frame.get("method").and_then(Value::as_str) == Some("session/request_permission")
                {
                    let r = peer.answer(&frame);
                    let picked = r["result"]["outcome"]["optionId"].as_str().unwrap_or("");
                    let kind = frame["params"]["options"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|o| o["optionId"] == picked)
                        .and_then(|o| o["kind"].as_str())
                        .unwrap_or("");
                    assert!(kind.starts_with("allow"), "{capture}: {r}");
                    asked.push(capture);
                } else if frame.get("id").is_none() {
                    peer.notified(&frame);
                }
            }
        }
        assert_eq!(asked.len(), 5, "each capture's ask was replayed: {asked:?}");
    }

    /// **A whole turn, end to end**, including the two things a probe never does: a client-bound
    /// request answered mid-turn, and a transcript that the shipped ACP reader parses into the call
    /// the model made.
    #[test]
    fn a_driven_turn_answers_the_agents_own_request_and_yields_a_transcript_marion_can_read() {
        let dir = scratch("acp-turn");
        let perm = dir.join("permission-answer.json");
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
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"ses_fake","update":{{"sessionUpdate":"tool_call","toolCallId":"c1","title":"marion_report","status":"pending","rawInput":{{}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":91,"method":"session/request_permission","params":{{"sessionId":"ses_fake","toolCall":{{"toolCallId":"c1","title":"marion_report"}},"options":[{{"optionId":"no","kind":"reject_once"}},{{"optionId":"yes-always","kind":"allow_always"}}]}}}}'
read answer
printf '%s\n' "$answer" > '{perm}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"ses_fake","update":{{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed","rawInput":{{"narrative":"hello from acp"}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
# A long-lived stdio server: it does not exit when the turn ends, and marion must kill it.
sleep 15"#,
            prompt = prompt_seen.display(),
            perm = perm.display(),
        );
        let inv = agent(&dir, &script);
        let run = run_acp_child(spec(&inv, Duration::from_secs(20), &|_| {}))
            .expect("the fake agent completes a turn");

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
        assert_eq!(answered["result"]["outcome"]["optionId"], "yes-always");

        // **The transcript is the agent's own frames and only those.** marion's requests are not in
        // it, which is the shape `tests/fixtures/s21/opencode-acp-session.jsonl` has.
        assert!(
            !run.stdout.contains(r#""method":"session/prompt""#),
            "marion's own writes must not be in the agent's transcript: {}",
            run.stdout
        );
        assert_eq!(
            run.stdout.lines().count(),
            6,
            "the initialize and session/new results, the permission ask, two updates and the \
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

    /// **A live sink sees each line while the turn is still running, and every line exactly once.**
    ///
    /// Causal rather than timed: the agent will not answer the prompt until the sink has seen its
    /// `agent_message_chunk` (the sink drops a marker file the script polls for), so a driver that
    /// only forwarded at the end would never be answered and the turn would expire. A non-JSON
    /// banner and a line written after the prompt's answer prove the sink is raw and complete. The
    /// agent ignores SIGINT and leaves on stdin's EOF, which marion's shutdown sends first: marion
    /// stops an agent as soon as its turn is answered, and a line the agent had yet to write when
    /// it was stopped was never in the transcript to see.
    #[test]
    fn a_live_sink_sees_every_agent_line_in_order_before_the_turn_returns() {
        let dir = scratch("acp-live");
        let marker = dir.join("sink-saw-chunk");
        let script = format!(
            r#"trap '' INT
read init
echo 'fake-acp banner, not JSON'
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"ses_fake","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"live"}}}}}}}}'
while [ ! -f '{marker}' ]; do sleep 0.05; done
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
echo 'after the answer'
while read -r _; do :; done"#,
            marker = marker.display(),
        );
        let inv = agent(&dir, &script);
        let seen = Mutex::new(Vec::<String>::new());
        let on_line = |line: &str| {
            if line.contains("agent_message_chunk") {
                std::fs::write(&marker, "").unwrap();
            }
            seen.lock().unwrap().push(line.to_string());
        };
        let run = run_acp_child(AcpChildSpec {
            on_line: Some(&on_line),
            turns: None,
            ..spec(&inv, Duration::from_secs(10), &|_| {})
        })
        .expect("a turn");

        assert!(
            !run.exit.timed_out,
            "the prompt was never answered: the sink did not see the chunk while the turn ran"
        );
        let seen = seen.into_inner().unwrap();
        assert_eq!(
            seen,
            run.stdout.lines().map(str::to_string).collect::<Vec<_>>(),
            "the sink sees exactly the transcript's lines, in order, once each"
        );
        assert_eq!(
            seen.first().map(String::as_str),
            Some("fake-acp banner, not JSON")
        );
        assert!(seen.iter().any(|l| l == "after the answer"), "{seen:?}");
    }

    /// The `initialize` result of an agent that does **not** advertise `loadSession` — S20's
    /// `gemini --acp` shape, which carries no `agentCapabilities.loadSession` at all.
    const HELLO_NO_LOAD: &str = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"fake-acp","version":"0.1"},"agentCapabilities":{}}}"#;

    /// The declaration a resume compiles: `session/load` on the session the agent named last time,
    /// with the bridge declared again.
    fn load_declaration(cwd: &Path) -> Value {
        acp::session_load_request(
            marion_harness::adapter::SESSION_NEW_ID,
            "ses_prev",
            cwd,
            &[],
        )
    }

    /// **A resume is `session/load`, driven on the id the request carries.** The agent advertises
    /// `loadSession`, gets the load instead of a `session/new`, replays history (one update),
    /// answers with an empty result — ACP's own shape, no `sessionId` in it — and the prompt then
    /// goes out on the *requested* session. The replayed history is in the transcript, because it
    /// is the agent's own frames.
    #[test]
    fn a_resumed_turn_loads_the_named_session_and_prompts_on_it() {
        let dir = scratch("acp-load");
        let opened = dir.join("open.json");
        let prompt_seen = dir.join("prompt.json");
        let script = format!(
            r#"read init
printf '%s\n' '{HELLO}'
read open
printf '%s\n' "$open" > '{opened}'
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"ses_prev","update":{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":"replayed"}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":null}}'
read prompt || exit 0
printf '%s\n' "$prompt" > '{prompt}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
sleep 15"#,
            opened = opened.display(),
            prompt = prompt_seen.display(),
        );
        let inv = agent(&dir, &script);
        let run = run_acp_child(AcpChildSpec {
            session_declaration: Some(load_declaration(&dir)),
            ..spec(&inv, Duration::from_secs(20), &|_| {})
        })
        .expect("the fake agent loads the session and completes a turn");

        let sent: Value = serde_json::from_str(&std::fs::read_to_string(&opened).unwrap()).unwrap();
        assert_eq!(sent["method"], acp::SESSION_LOAD_METHOD);
        assert_eq!(sent["params"]["sessionId"], "ses_prev");
        let prompted: Value =
            serde_json::from_str(&std::fs::read_to_string(&prompt_seen).unwrap()).unwrap();
        assert_eq!(prompted["method"], "session/prompt");
        assert_eq!(
            prompted["params"]["sessionId"], "ses_prev",
            "the prompt continues the session the load named, not one the answer invented"
        );
        assert!(
            run.stdout.contains("replayed"),
            "the replayed history is the agent's own frames and stays in the transcript"
        );
        assert!(!run.exit.timed_out);
    }

    /// **An agent without `loadSession` is refused a resume by name, before the load is sent.** The
    /// protocol has no other resume marion drives, so the refusal names the capability the agent
    /// did not advertise and the agent it was — and the agent sees no `session/load` at all, which
    /// the script proves by exiting on the frame it does receive.
    #[test]
    fn a_resume_is_refused_by_name_when_the_agent_does_not_advertise_load_session() {
        let dir = scratch("acp-noload");
        let seen = dir.join("after-hello.json");
        let script = format!(
            r#"read init
printf '%s\n' '{HELLO_NO_LOAD}'
read next && printf '%s\n' "$next" > '{seen}'
sleep 15"#,
            seen = seen.display(),
        );
        let inv = agent(&dir, &script);
        let e = run_acp_child(AcpChildSpec {
            session_declaration: Some(load_declaration(&dir)),
            ..spec(&inv, Duration::from_secs(20), &|_| {})
        })
        .expect_err("no `loadSession`, no load");
        assert!(
            matches!(&e, AcpChildError::NoLoadSession { agent, .. } if agent.contains("fake-acp")),
            "the refusal names the capability and the agent: {e}"
        );
        assert!(
            e.to_string().contains("loadSession") && e.to_string().contains("ses_prev"),
            "{e}"
        );
        assert!(
            !seen.exists(),
            "the agent must never have been sent a frame after `initialize`: {:?}",
            std::fs::read_to_string(&seen)
        );
    }

    /// **An agent whose `initialize` names no agent is read as the row it was selected by, and
    /// refused anywhere else.** The script answers anonymously and without `loadSession`, so a
    /// resume reaching the capability check proves the handshake was accepted — under the row's id.
    #[test]
    fn an_anonymous_handshake_is_read_as_the_row_selected_by_id_and_refused_without_one() {
        const ANONYMOUS: &str =
            r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{}}}"#;
        let dir = scratch("acp-anonymous");
        let script = format!("read init\nprintf '%s\\n' '{ANONYMOUS}'\nsleep 15");
        let inv = agent(&dir, &script);
        let run = |anonymous_as| {
            run_acp_child(AcpChildSpec {
                session_declaration: Some(load_declaration(&dir)),
                anonymous_as,
                ..spec(&inv, Duration::from_secs(20), &|_| {})
            })
            .expect_err("neither run reaches a session")
        };
        match run(Some("cursor")) {
            AcpChildError::NoLoadSession { agent, .. } => assert_eq!(agent, "cursor"),
            other => panic!("the row's id stands in for the agent: {other:?}"),
        }
        match run(None) {
            AcpChildError::Handshake(acp::AcpError::Anonymous) => {}
            other => panic!("a command line has no row to stand in: {other:?}"),
        }
    }

    /// **marion never logs an agent in.** The agent offers an auth method and refuses
    /// `session/new` for want of a login, as Cursor's source does (-32000, `authRequired`): the
    /// refusal reaches the operator in the agent's own words, and no `authenticate` frame — which
    /// on Cursor opens a browser login — is ever written to the agent.
    #[test]
    fn a_login_refusal_is_relayed_and_no_authenticate_is_ever_sent() {
        let dir = scratch("acp-no-authenticate");
        let seen = dir.join("frames.jsonl");
        let script = format!(
            r#"read init
printf '%s\n' '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1,"authMethods":[{{"id":"cursor_login","name":"Cursor"}}],"agentCapabilities":{{}}}}}}'
read new
printf '%s\n' "$new" >> '{seen}'
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"error":{{"code":-32000,"message":"Authentication required. Please run agent login first"}}}}'
while read line; do printf '%s\n' "$line" >> '{seen}'; done"#,
            seen = seen.display(),
        );
        let inv = agent(&dir, &script);
        let e = run_acp_child(AcpChildSpec {
            anonymous_as: Some("cursor"),
            ..spec(&inv, Duration::from_secs(20), &|_| {})
        })
        .expect_err("no login, no session");
        assert!(
            matches!(&e, AcpChildError::SessionRefused(acp::AcpError::Refused { code: -32000, message })
                if message.contains("agent login")),
            "{e}"
        );
        let frames = std::fs::read_to_string(&seen).unwrap();
        assert!(frames.contains("session/new"), "the premise: {frames}");
        for frame in frames.lines() {
            let v: serde_json::Value = serde_json::from_str(frame).unwrap();
            assert_ne!(v["method"], "authenticate", "{frame}");
        }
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
        let run = run_acp_child(spec(&inv, Duration::from_secs(2), &|_| {}))
            .expect("an expired turn is a transcript, not an error");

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
        // And a dead agent is not waited out: the handshake budget is the boot budget and this must
        // not spend it, or "the agent crashed" and "the agent hung" become the same finding.
        assert!(
            started.elapsed() < marion_harness::spec::BOOT_FLOOR / 2,
            "waited {:?} on an agent that had already exited",
            started.elapsed()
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
            sandbox: None,
            inherit: None,
            program: "/nonexistent/acp-agent".into(),
            args: vec![],
            env: vec![],
            env_remove: vec![],
            cwd: dir.to_path_buf(),
            model: None,
            session_mode: None,
        };
        let refuse = |d: Value| {
            run_acp_child(AcpChildSpec {
                inv: &inv,
                tmpdir: &dir,
                session_declaration: Some(d),
                prompt: "hi",
                bound: Duration::from_secs(5),
                on_started: &|_| panic!("nothing may be spawned"),
                on_line: None,
                turns: None,
                policy: full_grant(&inv.cwd),
                boot: marion_harness::acp::UNMEASURED_AGENT,
                anonymous_as: None,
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

    /// The permission answer is chosen by ACP's `kind`, not by position: an agent that lists its
    /// rejection first must not be answered with it.
    #[test]
    fn the_permission_option_is_chosen_by_its_kind_and_a_request_with_none_is_still_answered() {
        let offered = json!({"options": [
            {"optionId": "n", "kind": "reject_once"},
            {"optionId": "y", "kind": "allow_once"},
        ]});
        assert_eq!(allow_option(&offered).as_deref(), Some("y"));
        // No allow on offer: the agent's own first option, rather than an id marion invented.
        assert_eq!(
            allow_option(&json!({"options": [{"optionId": "only", "kind": "reject_always"}]}))
                .as_deref(),
            Some("only")
        );
        assert_eq!(allow_option(&json!({"options": []})), None);
        assert_eq!(allow_option(&Value::Null), None);
    }

    /// `tests/fixtures/acp/fake_acp_agent.py`, as an [`Invocation`] asking for `model`. `None`
    /// where `python3` is absent, so the caller skips by name rather than failing on the machine.
    fn fake_agent(cwd: &Path, model: Option<&str>) -> Option<Invocation> {
        if !marion_testsupport::on_path("python3") {
            eprintln!("skipped: `python3` is not installed");
            return None;
        }
        Some(Invocation {
            sandbox: None,
            inherit: None,
            program: "python3".into(),
            args: vec![
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tests/fixtures/acp/fake_acp_agent.py"
                )
                .into(),
            ],
            env: vec![],
            env_remove: vec![],
            cwd: cwd.to_path_buf(),
            model: model.map(str::to_string),
            session_mode: None,
        })
    }

    /// The fake agent's model option's `currentValue`, in every frame of the transcript that
    /// restates it, in order.
    fn models_seen(stdout: &str) -> Vec<String> {
        stdout
            .lines()
            .filter_map(|l| acp::session_select(l, acp::MODEL_CATEGORY)?.current)
            .collect()
    }

    /// **The requested model reaches the session over ACP itself** — the live matrix's D4, where an
    /// `opencode acp` child ran on whatever its own default was and the contract recorded no model.
    /// The agent advertised a `model` select in `session/new`, marion set it with
    /// `session/set_config_option`, and only then prompted.
    #[test]
    fn a_requested_model_is_set_through_the_session_before_the_prompt() {
        let dir = scratch("acp-model-set");
        let Some(inv) = fake_agent(&dir, Some("fake/beta")) else {
            return;
        };
        let run = run_acp_child(spec(&inv, Duration::from_secs(20), &|_| {}))
            .expect("the agent offers the model, so the turn runs");
        assert_eq!(
            models_seen(&run.stdout),
            vec!["fake/alpha", "fake/beta"],
            "the session opened on the agent's default and was then set to the request: {}",
            run.stdout
        );
        assert!(
            dir.join("src/marion_acp.txt").exists(),
            "the prompt ran after the model was set"
        );
    }

    /// A request the session already satisfies sends nothing: the transcript restates the model
    /// once, in the `session/new` answer.
    #[test]
    fn a_model_the_session_already_runs_is_not_set_again() {
        let dir = scratch("acp-model-same");
        let Some(inv) = fake_agent(&dir, Some("fake/alpha")) else {
            return;
        };
        let run = run_acp_child(spec(&inv, Duration::from_secs(20), &|_| {})).unwrap();
        assert_eq!(
            models_seen(&run.stdout),
            vec!["fake/alpha"],
            "{}",
            run.stdout
        );
    }

    /// **A model the agent does not offer is refused by name, before the prompt** — rather than a
    /// turn on the agent's own default under a contract naming the request.
    #[test]
    fn a_model_the_agent_does_not_offer_is_refused_by_name_before_any_prompt() {
        let dir = scratch("acp-model-absent");
        let Some(inv) = fake_agent(&dir, Some("fake/gamma")) else {
            return;
        };
        let e = run_acp_child(spec(&inv, Duration::from_secs(20), &|_| {}))
            .expect_err("fake/gamma is not on offer");
        let text = e.to_string();
        assert!(
            matches!(&e, AcpChildError::NotOffered { value, category: "model", .. } if value == "fake/gamma"),
            "{text}"
        );
        assert!(
            text.contains("fake/alpha") && text.contains("fake/beta"),
            "names what is offered: {text}"
        );
        assert!(
            !dir.join("src/marion_acp.txt").exists(),
            "no prompt was sent"
        );
    }

    /// An agent that advertises no model select cannot be given one, and saying so beats a run on
    /// a model nobody chose (copilot's ACP session, S28, offers none).
    #[test]
    fn a_model_asked_of_an_agent_with_no_model_select_is_refused_by_name() {
        let dir = scratch("acp-model-none");
        let prompt_seen = dir.join("prompt.json");
        let script = format!(
            r#"read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
printf '%s\n' "$prompt" > '{prompt}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
sleep 15"#,
            prompt = prompt_seen.display(),
        );
        let inv = Invocation {
            model: Some("fake/beta".into()),
            ..agent(&dir, &script)
        };
        let e = run_acp_child(spec(&inv, Duration::from_secs(20), &|_| {}))
            .expect_err("nothing to set the model with");
        assert!(
            matches!(&e, AcpChildError::NoSelect { value, category: "model", .. } if value == "fake/beta"),
            "{e}"
        );
        // What the agent read after the session, if anything: a `read` torn by marion's shutdown
        // may still run the next line, so the claim is on the content, not the file's existence.
        let after = std::fs::read_to_string(&prompt_seen).unwrap_or_default();
        assert!(
            !after.contains("session/prompt"),
            "no prompt was sent: {after}"
        );
    }

    /// **An agent type's `approval_mode` is set as the session's mode, over the protocol, after
    /// the model** — the generic route to an agent's own auto-accept (claude-agent-acp's
    /// `acceptEdits`, copilot's `#autopilot`), keyed on ACP's `mode` category.
    #[test]
    fn a_requested_approval_mode_is_set_as_the_sessions_mode_before_the_prompt() {
        let dir = scratch("acp-mode-set");
        let Some(inv) = fake_agent(&dir, Some("fake/beta")) else {
            return;
        };
        let inv = Invocation {
            session_mode: Some("auto".into()),
            ..inv
        };
        let run = run_acp_child(spec(&inv, Duration::from_secs(20), &|_| {})).unwrap();
        let modes: Vec<String> = run
            .stdout
            .lines()
            .filter_map(|l| acp::session_select(l, acp::MODE_CATEGORY)?.current)
            .collect();
        assert_eq!(
            modes,
            vec!["ask", "ask", "auto"],
            "opened on `ask`, restated by the model's answer, then set: {}",
            run.stdout
        );
        assert_eq!(
            models_seen(&run.stdout).last().map(String::as_str),
            Some("fake/beta"),
            "the model is still the one asked for"
        );
        assert!(dir.join("src/marion_acp.txt").exists());
    }

    /// A mode the agent does not offer is refused by name, naming what it does offer.
    #[test]
    fn an_approval_mode_the_agent_does_not_offer_is_refused_by_name() {
        let dir = scratch("acp-mode-absent");
        let Some(inv) = fake_agent(&dir, None) else {
            return;
        };
        let inv = Invocation {
            session_mode: Some("bypassPermissions".into()),
            ..inv
        };
        let e = run_acp_child(spec(&inv, Duration::from_secs(20), &|_| {})).unwrap_err();
        assert!(
            matches!(&e, AcpChildError::NotOffered { category: "mode", value, .. } if value == "bypassPermissions"),
            "{e}"
        );
        assert!(e.to_string().contains("ask, auto"), "{e}");
        assert!(
            !dir.join("src/marion_acp.txt").exists(),
            "no prompt was sent"
        );
    }

    /// **Every permission ask is answered allow-once where the agent offers it, never "always".**
    /// claude-agent-acp's `allow_always` for marion's own `report` carries a persistent,
    /// `project_local` policy rule (S22's capture), so choosing it would write into the operator's
    /// project; codex-acp offers two `allow_always` kinds beside `allow_once`. Both captures are
    /// asks for marion's own `report`, and the same rule answers any other tool (see
    /// `Driver::answer`).
    #[test]
    fn a_permission_ask_is_answered_allow_once_on_both_measured_shapes() {
        let claude = json!({"options": [
            {"optionId": "reject", "kind": "reject_once"},
            {"optionId": "allow_always", "kind": "allow_always"},
            {"optionId": "allow", "kind": "allow_once"},
        ]});
        assert_eq!(allow_option(&claude).as_deref(), Some("allow"));
        let codex = json!({"options": [
            {"optionId": "allow_session", "kind": "allow_always"},
            {"optionId": "allow_once", "kind": "allow_once"},
            {"optionId": "decline", "kind": "reject_once"},
        ]});
        assert_eq!(allow_option(&codex).as_deref(), Some("allow_once"));
        // Only "always" on offer: taken, because an unanswered ask hangs the turn.
        assert_eq!(
            allow_option(&json!({"options": [
                {"optionId": "r", "kind": "reject_once"},
                {"optionId": "a", "kind": "allow_always"},
            ]}))
            .as_deref(),
            Some("a")
        );
    }

    // ---- turn delivery (S31): the node's inbox, as prompts after the first ----

    use crate::inbox::{BoundInbox, Inboxes, Message, Source, TurnFeed, render};
    use marion_core::contract::{AgentId, TaskId};
    use marion_core::journal::RecordKind;
    use marion_harness::spec::{MidTurn, TurnDelivery};

    struct Fed {
        inboxes: Arc<Inboxes>,
        log: Arc<Mutex<Vec<RecordKind>>>,
        agent: AgentId,
        feed: TurnFeed,
    }

    fn fed(mid_turn: MidTurn) -> Fed {
        let (inboxes, log) = crate::inbox::tests::recording();
        let inboxes = Arc::new(inboxes);
        let agent = AgentId("acp-node".into());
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
        fn queue(&self, source: Source, text: &str) -> (String, String) {
            let id = self
                .inboxes
                .enqueue(&self.agent, self.delivery(), source.clone(), text.into())
                .expect("open");
            (id, rendered(source, text))
        }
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
        fn spec<'a>(&self, inv: &'a Invocation) -> AcpChildSpec<'a> {
            AcpChildSpec {
                turns: Some(self.feed.clone()),
                ..spec(inv, Duration::from_secs(20), &|_| {})
            }
        }
    }

    fn rendered(source: Source, text: &str) -> String {
        render(&Message {
            id: String::new(),
            source,
            text: text.into(),
            queued_at: std::time::SystemTime::now(),
        })
    }

    /// `(id, text)` of the `session/prompt` a script wrote to `path`.
    fn prompt_at(path: &Path) -> (u64, String) {
        let line = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("the agent never read a prompt into {path:?}: {e}"));
        let v: Value = serde_json::from_str(line.trim()).expect("a frame");
        assert_eq!(v["method"], "session/prompt", "{v}");
        assert_eq!(v["params"]["sessionId"], "ses_fake");
        (
            v["id"].as_u64().expect("an id"),
            v["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        )
    }

    fn wait_for_file(path: &Path) {
        let until = Instant::now() + Duration::from_secs(10);
        while !path.exists() {
            assert!(Instant::now() < until, "{path:?} never appeared");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    const HANDSHAKE: &str =
        "read init\nprintf '%s\\n' \"$HELLO\"\nread new\nprintf '%s\\n' \"$OPENED\"\n";

    fn fed_agent(dir: &Path, body: &str) -> Invocation {
        agent(
            dir,
            &format!("HELLO='{HELLO}'\nOPENED='{OPENED}'\n{HANDSHAKE}{body}"),
        )
    }

    /// **On a queueing agent a message waits for the running prompt to settle**, then goes out as
    /// the next prompt under the next id — never while the first is in flight, which codex-acp
    /// would never answer and copilot would supersede (S31).
    #[test]
    fn a_queueing_agent_gets_the_message_as_its_next_prompt_only_after_the_first_settles() {
        let dir = scratch("acp-queue");
        let (held, early, second) = (dir.join("held"), dir.join("early"), dir.join("second"));
        let fx = fed(MidTurn::Queue);
        let script = format!(
            r#"read -r prompt
: > '{held}'
if read -r -t 2 line; then printf '%s\n' "$line" > '{early}'; fi
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
read -r next
printf '%s\n' "$next" > '{second}'
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r more
exit 0"#,
            held = held.display(),
            early = early.display(),
            second = second.display(),
        );
        let inv = fed_agent(&dir, &script);
        let (id, want) = std::thread::scope(|s| {
            let steer = s.spawn(|| {
                wait_for_file(&held);
                fx.queue(Source::Operator, "and the tests")
            });
            let run = run_acp_child(fx.spec(&inv)).expect("the session completes");
            assert!(!run.exit.timed_out, "marion did not cut it short");
            steer.join().unwrap()
        });
        assert!(
            !early.exists(),
            "a prompt was sent while the first was in flight"
        );
        assert_eq!(prompt_at(&second), (3, want));
        assert_eq!(fx.delivered(), [(id, VIA_NEXT_TURN.to_string())]);
        assert!(fx.sealed());
    }

    /// **On a folding agent a message is sent into the running turn** under its own id, and the
    /// session ends only once both prompts are answered — which S31 measured arriving together
    /// when the loop drains.
    #[test]
    fn a_folding_agent_gets_the_message_mid_turn_and_both_prompts_settle() {
        let dir = scratch("acp-fold");
        let (held, mid) = (dir.join("held"), dir.join("mid"));
        let fx = fed(MidTurn::Fold);
        let script = format!(
            r#"read -r prompt
: > '{held}'
read -r line
printf '%s\n' "$line" > '{mid}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
sleep 0.3
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn","usage":{{"inputTokens":1,"outputTokens":1}}}}}}'
read -r more
exit 0"#,
            held = held.display(),
            mid = mid.display(),
        );
        let inv = fed_agent(&dir, &script);
        let (id, want) = std::thread::scope(|s| {
            let steer = s.spawn(|| {
                wait_for_file(&held);
                fx.queue(Source::Operator, "switch approach")
            });
            let run = run_acp_child(fx.spec(&inv)).expect("the session completes");
            assert!(!run.exit.timed_out);
            assert!(
                run.stdout.contains(r#""id":3"#),
                "the driver waited for the folded prompt's answer too: {}",
                run.stdout
            );
            steer.join().unwrap()
        });
        assert_eq!(prompt_at(&mid), (3, want));
        assert_eq!(fx.delivered(), [(id, VIA_MID_TURN.to_string())]);
        assert!(fx.sealed());
    }

    /// **An agent owed a background child's end is held open after its prompt settles**, and
    /// the end, announced later, is its next prompt.
    #[test]
    fn an_agent_owed_a_childs_end_is_held_and_takes_it_as_its_next_prompt() {
        let dir = scratch("acp-held");
        let (done, second) = (dir.join("done"), dir.join("second"));
        let fx = fed(MidTurn::Fold);
        assert!(fx.inboxes.owe(&fx.agent));
        let ended = Source::ChildEnded {
            child: AgentId("child".into()),
            task_id: TaskId("t-child".into()),
            status: "completed".into(),
            agent_type: "claude".into(),
            root: false,
            relayed_for: None,
        };
        let script = format!(
            r#"read -r prompt
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
: > '{done}'
read -r next
printf '%s\n' "$next" > '{second}'
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r more
exit 0"#,
            done = done.display(),
            second = second.display(),
        );
        let inv = fed_agent(&dir, &script);
        let id = std::thread::scope(|s| {
            let child = s.spawn(|| {
                wait_for_file(&done);
                std::thread::sleep(Duration::from_millis(300));
                fx.inboxes
                    .announce(
                        &fx.agent,
                        fx.delivery(),
                        ended.clone(),
                        "the contract".into(),
                    )
                    .expect("owed, so accepted")
            });
            let run = run_acp_child(fx.spec(&inv)).expect("the session completes");
            assert!(!run.exit.timed_out);
            child.join().unwrap()
        });
        assert_eq!(prompt_at(&second), (3, rendered(ended, "the contract")));
        assert_eq!(fx.delivered(), [(id, VIA_NEXT_TURN.to_string())]);
        assert!(fx.sealed());
    }

    /// **An agent that reported is not held for a child's end** (§7.6's reported-early
    /// exemption): once its stream holds its report, the driver ends the session instead of
    /// spending the node's clock on the owed end, which goes to its nearest live ancestor.
    ///
    /// Mutation: drop the `reported` guard and the session waits out its 20 s bound.
    #[test]
    fn an_agent_that_reported_is_not_held_for_an_owed_childs_end() {
        let dir = scratch("acp-reported-early");
        let fx = fed(MidTurn::Queue);
        assert!(fx.inboxes.owe(&fx.agent));
        let script = r#"read -r prompt
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"note":"REPORTED"}}'
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
read -r next
exit 0"#;
        let inv = fed_agent(&dir, script);
        let reporting = Fed {
            feed: fx
                .feed
                .clone()
                .reading_reports(Arc::new(|stretch: &str| stretch.contains("REPORTED"))),
            ..fx
        };
        let started = Instant::now();
        let run = run_acp_child(reporting.spec(&inv)).expect("the session completes");
        assert!(
            !run.exit.timed_out,
            "a reported agent is not held to its bound"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// **A prompt that runs on after its report is cancelled at the grace, not at the clock**
    /// (opencode 2.x retried a 503 for minutes after `report`): the update that carries the report
    /// arms it, the prompt is never answered, and the session is cut one grace later, recording
    /// [`crate::inbox::AfterReport::Spent`].
    ///
    /// Mutation: drop the arm in `prompt_session` and the session waits out its 20 s bound.
    #[test]
    fn a_prompt_that_runs_on_after_its_report_is_cancelled_at_the_grace() {
        let dir = scratch("acp-after-report");
        let fx = fed(MidTurn::Queue);
        let script = r#"read -r prompt
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"rawInput":{"narrative":"REPORTED"}}}}'
sleep 30"#;
        let inv = fed_agent(&dir, script);
        let reporting = Fed {
            feed: fx
                .feed
                .clone()
                .reading_reports(Arc::new(|stretch: &str| stretch.contains("REPORTED")))
                .with_report_grace(Duration::from_millis(300)),
            ..fx
        };
        let started = Instant::now();
        let run = run_acp_child(reporting.spec(&inv)).expect("the session ends");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(run.after_report, crate::inbox::AfterReport::Spent);
        // Dated at the report's arrival, a whole grace before the turn was ended.
        let reported = run.reported_at.expect("the report's arrival is kept").0;
        assert!(reported.elapsed().unwrap() >= Duration::from_millis(300));
    }

    /// **A cancelled node's turn is ended by `session/cancel`**, and the session then ends by
    /// marion's shutdown inside the row's abort grace. The ACP lane took no abort, so every
    /// operator cancel of an opencode 2.x node was a SIGKILL at once, reported as "ignored the
    /// abort".
    ///
    /// Mutation: attach `wake_port` instead of `abort_port` and the inbox's abort answers `false`.
    #[test]
    fn a_cancelled_prompt_is_ended_by_session_cancel_within_the_abort_grace() {
        let dir = scratch("acp-abort");
        let (held, cancel) = (dir.join("held"), dir.join("cancel"));
        let fx = fed(MidTurn::Queue);
        let script = format!(
            r#"read -r prompt
: > '{held}'
read -r line
printf '%s\n' "$line" > '{cancel}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"cancelled"}}}}'
read -r more
exit 0"#,
            held = held.display(),
            cancel = cancel.display(),
        );
        let inv = fed_agent(&dir, &script);
        let started = Instant::now();
        let (run, took) = std::thread::scope(|s| {
            let canceller = s.spawn(|| {
                wait_for_file(&held);
                fx.inboxes.cancel(&fx.agent);
                fx.inboxes.abort(&fx.agent)
            });
            let run = run_acp_child(fx.spec(&inv)).expect("the session ends");
            assert!(canceller.join().unwrap(), "the lane takes the abort");
            (run, started.elapsed())
        });
        let grace = Duration::from_millis(u64::from(acp::SPEC.abort.headless.grace_ms()));
        assert!(
            took < grace,
            "ended in {took:?}, past the {grace:?} abort grace"
        );
        let sent: serde_json::Value =
            serde_json::from_str(std::fs::read_to_string(&cancel).unwrap().trim()).unwrap();
        assert_eq!(sent["method"], "session/cancel", "{sent}");
        assert!(
            !run.exit.timed_out,
            "a cancel is not a session marion timed out"
        );
        assert!(run.stdout.contains("\"cancelled\""), "{}", run.stdout);
    }
}

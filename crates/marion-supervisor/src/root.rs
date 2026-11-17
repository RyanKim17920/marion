//! Launching the **root node** (design §9).
//!
//! > *"marion launches the root node itself. The `claude` root is not hand-started: `marion run
//! > <agent-type> --prompt <…>` spawns it through the same §6.1 path as any child, which is what
//! > gives it an `AgentId`, an agent-dir, and a capability token — without which its `spawn` call
//! > cannot be stamped and `TaskContract.requester` has no value. **A root has no `TaskContract`**
//! > […]; `requester` for a top-level `spawn` is the root's `AgentId`."*
//!
//! So this module mints the id, writes the `--mcp-config` declaration that carries that id to the
//! bridge, compiles the root argv through `ClaudeCodeAdapter::compile`, and drives the
//! `stream-json` conversation.
//!
//! # Why the prompt is not written the moment the process starts
//!
//! Measured on 2.1.220: MCP servers declared through `--mcp-config` are connected
//! **asynchronously and non-blockingly** — the debug log says so in as many words — and the first
//! turn is *not* held for them. Against a real endpoint that is invisible, because a model reply
//! takes seconds and the ~70 ms connect has long finished. Against the CannedProvider the reply
//! comes back in microseconds, so the root's first request goes out with `tools: []`, marion's
//! `spawn` is not among the tools, and the turn ends with plain text. **Nothing anywhere reports
//! an error** — the same class of silent failure the provider's shape-dispatch exists to prevent.
//!
//! marion owns both ends of that race, so it closes it rather than sleeping through it. The bridge
//! touches [`READY_FILE_ENV`] once it has answered `tools/list`, which is the actual event that
//! matters ("the harness has marion's tool list"), and the root's prompt is written only after
//! that file appears. A `control_request`/`control_response` round trip then follows, so the
//! prompt is written only after the harness's event loop has demonstrably run at least once since
//! the tool list was flushed to it.
//!
//! **None of that lives here.** §6.1 step 8 states the gate normatively, binding on *any* launcher
//! driving Claude Code headlessly — root or child — so the whole protocol sits in [`crate::duplex`]
//! and this module drives it. `run_spawn` drives the same code for a `Typed(_)` child, which is
//! what closed the last red cell of the harness matrix: until then it drove every child as
//! `LaunchOnly` and a `claude` child took turn one with `tools: []`.
//!
//! # Two root paths, chosen by the surface and never by the name
//!
//! Everything above is Claude-Code-specific *scaffolding*, not something a root needs in general.
//! §3.4 is explicit that code branches on `ExecutionSurfaces`, so [`launch`] dispatches on
//! `surfaces().control`:
//!
//! - **`Typed(_)`** — the path described above: pipes, a readiness marker, an `initialize` round
//!   trip, a user frame written after launch, and `can_use_tool` answered over the same channel.
//!   `Typed(Acp)` is its ACP spelling: `crate::acp_child` drives the session, the answer to
//!   `session/new` is the readiness gate, and every agent line is teed live ([`launch`]).
//! - **`LaunchOnly`** — the prompt rides argv, so there is no frame to withhold and nothing to
//!   steer. §6.1 step 8 binds *"only surfaces whose prompt is written after launch"*, and says such
//!   a node's MCP readiness *"is asserted post hoc from the `mcp_tool_call` items in its stream"*.
//!   Permissions on those three harnesses are settled at **config** time — codex's
//!   `default_tools_approval_mode = "approve"`, gemini's `"trust": true`, opencode's allow-by-
//!   default — which is why no runtime permission channel is missing from this path rather than
//!   merely unimplemented.
//!
//! A root on either path has **no `TaskContract` and cannot `report`** (§9). Its result is its
//! stream and its exit.

use std::path::{Path, PathBuf};
#[cfg(test)]
use std::process::Command as SysCommand;
use std::time::Duration as StdDuration;

use marion_core::contract::{
    AgentId, Capped, ExitStatus, FailureCause, Oid, ProcessExit, TokenUsage, new_agent_id,
};
use marion_core::harness::Harness;
use marion_core::ids::uuid_v7;
use marion_core::journal::{
    CancelBy, Exited, RecordKind, SpawnAborted, SpawnIntent, Spawned, TrustRecord,
};
use marion_core::paths::{AgentDir, ProjectDir};
use marion_core::proto::NativeLaunchContext;
use marion_core::root_change::{
    Reason, RootChange, RootChanged, RootDelta, RootGrant, RootObservation, RootScope,
};
use marion_core::secret::Secret;
use marion_harness::{
    Auth, CallOutcome, ExecutionSurfaces, Extras, HarnessAdapter, Invocation, LaunchSpec,
    MarionCall, McpDeclaration, SpawnCtx, adapter_for, adapter_for_type, json_frames,
};
use serde_json::Value;

use crate::duplex::{self, DuplexError, DuplexSpec};
use crate::run::{entropy, run_bounded_watched, unix_millis};
use crate::spawn::SpawnError;

pub use crate::depth::ROOT_DEPTH;

/// The typed-control-plane protocol, which a root shares with a child (`crate::duplex`).
///
/// Re-exported rather than reimplemented: §6.1 step 8's gate is normative for **any** launcher
/// driving Claude Code headlessly, so one implementation serves `marion run` and `run_spawn` both.
/// `permission_round_trip.rs` drives these directly.
pub use crate::duplex::{
    can_use_tool_request, deny_response, initialize_request, is_control_response_to, user_message,
};

// The bridge's contract — the variables every harness's declaration carries — lives once, in
// `marion_harness::mcp_bridge`, and is re-exported here for the tests that drive a root.
pub use marion_harness::mcp_bridge::{
    AGENT_ID_ENV, AGENT_TYPE_ENV, AUTH_ENV, BASE_URL_ENV, BridgeEnv, DEPTH_ENV, READY_FILE_ENV,
};

/// The permission axis for an M1 root (§9), in **marion's** vocabulary.
///
/// `spawn` is the load-bearing one; without it the root's single call is denied. The other three
/// are the only descendant verbs an M1 root can reach — `spawn` blocks and backgrounding is M2+,
/// so its child is terminal by the time the root regains control and §5.4 denies `send`/`cancel`
/// against terminal targets. `report` is rejected on a root. Omitting a *reachable* verb would
/// deny calls that then block until the root's bound expires, which is why the list is stated in
/// full rather than trimmed to what the canned script happens to use.
///
/// Verbs, not spellings. This was `ROOT_VERBS`, four `mcp__marion__*` strings — Claude
/// Code's spelling, compiled into every root's `LaunchSpec` whatever its harness. That was
/// invisible while Claude Code was the only adapter reading `allowed_tools`; copilot reads them
/// into `--available-tools`, where `mcp__marion__spawn` names no tool and the root would launch
/// with none of marion's verbs, at exit 0. So the root does what `run_spawn` does for a child:
/// name the verb, and let the adapter spell it (`HarnessAdapter::marion_tool_name`, §3.1).
///
/// The same five a child below its bound is granted (`agent_type::child_verbs`), so the root's
/// delegation grant and a child's are one list.
pub const ROOT_VERBS: [&str; 5] = marion_core::agent_type::DELEGATION_VERBS;

/// §3.1's **availability** axis for a root — *"the agent type's `tools:` list"*, exactly as
/// `run::run_spawn` gives a child, **and the gate the grant is conditional on.**
///
/// # What replaced the invariant that used to live here
///
/// This was `ROOT_TOOLS: [&str; 0]` — a compiled empty constant, deliberately *not* a read of
/// `AgentType::tools`, on two arguments. Only one of them was ever about the operator's tree, and
/// the other is now answered by a mechanism rather than by an absence. Both are restated here
/// because a deleted invariant that leaves a blank behind is how the next reader re-derives the
/// wrong half of it:
///
/// - **Containment (overruled, by the operator, deliberately).** A root's cwd is `RootSpec::repo`,
///   the operator's own repository, where a child gets a worktree marion made and later removes.
///   The old constant generalised the child's case one step too far: a child is unwatched, and a
///   root is the operator's own node, launched by their own hand and watched live as it runs
///   (`marion run`'s frame view). Nothing here *contains* a root, and nothing claims to — see the
///   "what this does not solve" list on `marion_core::root_change`.
/// - **Audit (survives, and is what this function now enforces).** A root that writes with no diff
///   behind it produces `changed_paths: []` and no record — byte-identical to a child whose write
///   escaped its worktree (§11 item 24), which is the ambiguity `8a69f22` exists to destroy.
///   **Rule: no audit, no grant.** Not "grant it anyway and note the absence".
///
/// # What the audit is, exactly — because that bullet used to claim more than it delivers
///
/// The record behind the grant is a **git-visible** working-tree delta ([`crate::spawn::TreeSnapshot`]),
/// and `git add -A` respects `.gitignore`. A root that writes only `.env`, in a repository that
/// ignores `.env`, therefore produces the very reading the bullet above calls indistinguishable.
/// So what this gate buys is the difference between *a measurement* and *no measurement*, which is
/// the rule it enforces; it is **not** the difference between a complete account of the root's
/// writes and a partial one, and nothing here can be. §11 item 26 has always said so, and
/// `marion_core::root_change::RootDelta::Observed::ignored_not_measured` is what lets a reader see
/// the size of the gap instead of taking this comment's word for it.
///
/// # Why this is a gate and not a refusal to run
///
/// The rule is *no audit, no grant* — not *no audit, no run*. So the refusal is **co-extensive with
/// the grant**: a root whose type declares nothing meets no gate at all and runs in an unversioned
/// directory exactly as it always has, recording `RootObservation::Failed` with git's own words. A
/// gate that fired where nothing was at stake would teach an operator to pass
/// `--no-change-record` by reflex, and then it is off for the one run that matters. That is the
/// judgement call in this change, and it is stated rather than hidden: the design document's own
/// gate paragraph refuses *any* unsnapshotable root, which is stronger than the rule it is derived
/// from and costs a capability — `marion run claude` in a directory nobody `git init`ed — for a
/// safety gain of zero, since a `tools: []` root has no built-in tool to write with.
///
/// # The shape, which is the part that must not be undone
///
/// A non-empty axis is reachable through **one** arm, the one holding a `pre_tree`. Every other
/// path either returns an empty list or returns [`RootError::NoChangeRecord`]. So a later edit
/// cannot hand a root a tool without a change record behind it by forgetting to check something —
/// it would have to delete an arm of this match. A `debug_assert` would be a reminder; this is a
/// compile-time one, and `a_non_empty_availability_axis_is_reachable_only_from_a_recorded_base`
/// asserts the implication over roots `prepare` really built.
///
/// **The permission axis follows from the same list and is not this function's to add.** §11 item
/// 24 measured what happens when only availability opens: the call goes to
/// `--permission-prompt-tool stdio`, marion has no answerer, and the node gets item 22's dead-end
/// string instead of the file. `ClaudeCodeAdapter::permission_axis` unions this list into
/// `--allowedTools` from the same declaration, so the two cannot be declared apart — which is why
/// [`ROOT_VERBS`] carries marion's own verbs *only*, and nothing here appends to it.
/// marion never compiles `--disallowedTools`, on this path or any other (§3.1).
fn availability_axis(
    declared: &[String],
    base: &RootChangeBase,
    repo: &std::path::Path,
) -> Result<Vec<String>, RootError> {
    match base {
        // Nothing was declared, so there is nothing to gate and nothing to refuse. Checked first so
        // the two arms below are only ever reached by a root that actually asked for a tool.
        _ if declared.is_empty() => Ok(Vec::new()),
        RootChangeBase::Taken { .. } => Ok(declared.to_vec()),
        // The operator said so, in as many words, on the command line. A grant-free run is what
        // they asked for, so this is not a refusal — it is the flag doing what it says.
        RootChangeBase::NotAttempted { .. } => Ok(Vec::new()),
        // marion looked and could not see. **No audit, no grant** — and loudly, because the
        // alternative is a root that quietly gets no tools, does no work, and exits 0.
        RootChangeBase::Unavailable { reason } => Err(RootError::NoChangeRecord {
            repo: repo.to_path_buf(),
            declared: declared.join(", "),
            reason: reason.clone(),
        }),
    }
}

/// Which of the two launch paths a root takes, derived from its adapter's `ExecutionSurfaces`.
///
/// **One derivation, two names.** A root and a child face the same question — is this node's prompt
/// a frame written after launch, or an argv element? — and it has the same answer, so the enum and
/// the function both live in [`crate::duplex`] and are re-exported here under the names this
/// module has always used. Two copies of §3.4's dispatch would be exactly the drift §9 warns about.
pub use crate::duplex::{LaunchPath as RootPath, launch_path as root_path};

/// What a root's second life is reconstructed from — all of it read off the journal, as
/// `run::ChildResume` is for a child. See [`RootSpec::resume`].
#[derive(Debug, Clone)]
pub struct RootResume {
    /// The node's own id, reused so the relaunch is a second lifetime and not a second node.
    pub agent_id: AgentId,
    /// The harness's own name for the conversation, handed back verbatim — or `None` where the
    /// harness has none to hand back (a row whose session exists only once the model has replied,
    /// for a root lost before its first reply): that root starts again in place, under its id,
    /// with its kept task, as `run::ChildResume` does for a child.
    pub session: Option<String>,
    /// What the node's earlier runs recorded spending (`ReplayedNode::usage`).
    pub usage: Option<TokenUsage>,
    /// What the root's repository-config trust was held to at its first launch, from its intent:
    /// carried, never re-taken, since the root may have written its checkout since.
    pub trust: TrustRecord,
}

/// What `marion run` was asked for.
#[derive(Debug, Clone)]
pub struct RootSpec {
    /// Agent type of the root itself, e.g. `claude`.
    pub agent_type: String,
    /// The root's single turn.
    ///
    /// Held here rather than passed to [`launch`] because on a `LaunchOnly` surface it is compiled
    /// **into argv** at `prepare` time. One field, so the prompt that was compiled and the prompt
    /// that is written can never be two different strings.
    pub prompt: String,
    /// Byte-exact native process state captured at the facade boundary.
    ///
    /// This slice carries the context into the root domain unchanged but never compiles or launches
    /// it: the handler's readiness gate refuses production native requests before construction.
    /// Keeping it here is the preparatory threading proof and prevents a later transport from
    /// recovering these values from lossy generic fields.
    pub native_launch: Option<NativeLaunchContext>,
    /// Canonical repository root. The root's cwd, and the repo its children are worktrees of.
    pub repo: PathBuf,
    /// Resolved state directory (`<state>` of §4.3), *not* the per-project subdirectory.
    pub state: PathBuf,
    /// Whether the root runs under marion's own OS sandbox where its row and auth allow — the
    /// supervisor's [`crate::run::Env::os_sandbox`].
    pub os_sandbox: bool,
    /// The CannedProvider's base URL, in the `…/v1` form a Codex `model_providers` entry takes.
    ///
    /// `None` under [`Auth::Inherited`], where marion overrides no endpoint and the harness resolves
    /// its own — which is the point: a live node talks to the vendor it is already logged in to.
    /// Adapters that *require* one (codex's `model_providers`, opencode's provider block) refuse by
    /// name rather than compiling a config that points nowhere.
    pub base_url: Option<String>,
    /// Path to the `marion-supervisor` binary the harness will start as the MCP server.
    pub bridge: PathBuf,
    pub model: Option<String>,
    /// Whether the root presents a credential marion minted or the operator's own login (`--live`).
    pub auth: Auth,
    /// `marion run --no-change-record`: do not snapshot the operator's working tree.
    ///
    /// **Named for the flag, so there is no translation layer between what an operator typed and
    /// what marion branched on.** What it buys is a run in a directory marion cannot snapshot —
    /// or one the operator would rather marion did not walk — and what it costs is the grant: a
    /// root launched this way gets `tools: []` whatever its agent type declares, and journals
    /// `RootObservation::NotAttempted` naming the flag. It is the escape hatch on
    /// `availability_axis`'s gate and never a way past it.
    pub no_change_record: bool,
    /// `marion run --pane`: run this root in a terminal marion owns, so a client can `marion
    /// attach` to it and drive it by keystrokes (§9's M3).
    ///
    /// **Per run, and that is the whole design of the pane.** It selects
    /// [`marion_harness::HarnessAdapter::pane_surfaces`] and
    /// [`marion_harness::HarnessAdapter::compile_pane`] in place of `surfaces`/`compile`, which is
    /// why a run that does not ask is compiled from bytes this field cannot reach: M1's measured
    /// `stream-json` path stays exactly the path it was measured on. Threading the request into
    /// `surfaces()` instead — a fact about the harness, not about a run — would have moved *every*
    /// `claude` node onto a pty to serve the runs that attach.
    ///
    /// A harness with no interactive shape refuses by name
    /// ([`marion_harness::HarnessError::NoPaneSurface`]) rather than quietly launching headless: a
    /// caller that asked for a pane is a caller that is about to attach, and a headless node would
    /// answer that attach with *"no display plane"* — a true sentence about a node marion made
    /// headless after being told not to.
    pub pane: bool,
    /// **A resume, or a fresh run** (`plan-restart-resume.md` step 6). `Some(resume)`
    /// relaunches a lost node **under its own id** and hands the harness back the session its
    /// stream named, through the row's measured resume flag — a launch a `node/resume` reconstructs
    /// from the node's own journal. `None` is a fresh run, where `prepare` mints a new id. The id
    /// rides here rather than being minted so a resumed node keeps the identity every other record
    /// about it already names.
    pub resume: Option<RootResume>,
    /// **§9's node-level bound for this run, already resolved** by [`blocked_bound_secs`] from
    /// `marion run --timeout` and the agent type — not the operator's `Option<u64>`.
    ///
    /// It rides on the spec rather than being passed to [`launch`] alone because `prepare` is what
    /// writes the `SpawnIntent`, and the intent is where the bound has to be recorded for anything
    /// downstream to be able to say what clock the node is under. One resolution, one field: the
    /// number the launch enforces and the number the journal reports are the same value, so
    /// `marion tree` cannot show a bound the run is not actually keeping to.
    pub bound_secs: u64,
    /// The release a headless root's lane is chosen at: the installed one for every real launch;
    /// a test states one so its outcome is the same on any machine.
    pub lane_release: crate::run::LaneRelease,
    /// **The profile this root runs on**, overriding its agent type's `profile` and
    /// `profiles.toml`'s `[default]` — a caller's own choice, or on a resume the profile the
    /// session was recorded under. See [`crate::profiles::Launch::resolve`].
    pub profile: Option<String>,
    /// **The operator's `marion run --allow-wider-children`**: nodes in this root's tree may start
    /// children with more authority than their own, each one journaled. Or-ed with their user-level config
    /// when the root starts ([`crate::user_config`]); nothing in the repository can set it.
    pub wider_children: bool,
    /// **The root's dollar budget, resolved** — its type's, with the tree limit `marion run
    /// --budget-usd` states — or on a resume the budget its intent recorded.
    pub budget: Option<marion_core::budget::Budget>,
}

/// **Whether the operator started this root's session in a read-only mode**, as far as marion can
/// see: a native launch's own flags against its row's read-only modes
/// ([`marion_harness::authority::session_read_only`]). A mode picked inside the session later, or
/// set in the harness's own config, is not visible here.
fn read_only_session(spec: &RootSpec) -> bool {
    let Some(native) = &spec.native_launch else {
        return false;
    };
    let argv = match native {
        NativeLaunchContext::V1(c) => &c.argv,
        NativeLaunchContext::V2(c) => &c.argv,
    };
    let argv: Vec<std::ffi::OsString> = argv.iter().filter_map(|a| a.to_os_string().ok()).collect();
    let Some(harness) = marion_core::agent_type::builtin(&spec.agent_type).map(|t| t.harness)
    else {
        return false;
    };
    marion_harness::authority::session_read_only(
        marion_harness::adapter::harness_spec(harness).read_only_modes,
        &argv,
    )
}

/// The base point of the root's change record, or why there is none (§9).
///
/// Taken at `prepare`, **before** the launch spec is compiled, because `availability_axis` reads
/// it: what a root may do has to be decided after marion knows whether it can record what was done.
///
/// Two arms and not an `Option<Oid>`: an absence has to say *why*, or the record it produces is
/// only a shorter silence — the same reason `marion_core::root_change::RootObservation` has a
/// `reason` on both of its non-measuring variants.
#[derive(Debug, Clone)]
pub enum RootChangeBase {
    Taken {
        /// The isolated git environment, kept so the **post**-snapshot is taken with the same
        /// index copy and the same object store. Re-deriving it at exit would mean a second
        /// resolution of the same three paths, and a warm stat cache thrown away.
        snapshot: std::sync::Arc<crate::spawn::TreeSnapshot>,
        /// `HEAD` at prepare — context only. See `RootChanged::base_commit`.
        base_commit: Option<Oid>,
        pre_tree: Oid,
    },
    /// marion looked and could not see: the directory is not a git worktree, `git` is not on
    /// `PATH`, the object directory could not be created. Journalled as
    /// `RootObservation::Failed` with this sentence, never as a clean reading.
    Unavailable { reason: String },
    /// marion did not look, because the operator said not to (`marion run --no-change-record`).
    ///
    /// **A third arm and not an `Unavailable` with a different sentence**, because the two are
    /// different journal readings and the whole deliverable is that a reader can tell them apart:
    /// `RootObservation::NotAttempted` is *marion did not look, here is why*, and `Failed` is
    /// *marion looked and could not see*. Collapsing them would put a false event in the audit
    /// record — a git failure that never happened — for the one run where the absence was a
    /// decision. It also decides the gate differently: `availability_axis` refuses a declared
    /// grant on `Unavailable` and simply withholds it here, since a run with no tools is precisely
    /// what the operator asked for.
    NotAttempted { reason: String },
}

/// A prepared, not-yet-started root node.
#[derive(Debug, Clone)]
pub struct RootNode {
    pub agent_id: AgentId,
    pub agent_dir: AgentDir,
    /// `<state>/<project-hash>` — §4.3's per-project directory, and therefore the journal this
    /// node's records go to. Carried on the node rather than re-derived in [`launch`] because
    /// re-deriving it would need `spec.state` and `spec.repo` again, and two resolutions of the
    /// same path are two chances to write a run's records into two different files.
    pub project: ProjectDir,
    /// The first configuration document the adapter emitted — the one carrying marion's MCP server
    /// declaration.
    ///
    /// `None` when this node's declaration travels by another route: a live opencode node carries
    /// it in `OPENCODE_CONFIG_CONTENT` ([`marion_harness::McpRoute::Environment`]) and a live codex
    /// node on `-c` flags ([`marion_harness::McpRoute::Argv`]), so neither writes a file — and that
    /// absence has already been checked against the route the adapter stated, not passed over.
    pub mcp_config: Option<PathBuf>,
    /// The bridge's readiness marker. `None` on a `LaunchOnly` root: its prompt is already in argv,
    /// so there is no frame to withhold and nothing to gate (§6.1 step 8).
    pub ready_file: Option<PathBuf>,
    /// The per-run bearer token (§9). Never a real credential: the endpoint is the canned server.
    pub token: Secret,
    pub invocation: Invocation,
    /// **The release [`Self::invocation`] was compiled against**, read off the launch: what the
    /// release gate asks before the process starts ([`launch_inner`]). Preparing a root needs no
    /// binary; starting one of a row that reads its release at an unread one is refused.
    pub release: marion_harness::spec::Release,
    /// Which harness this root is, for the error messages that must name a cause.
    pub harness: Harness,
    /// The auth the launch compiled under — read off the launch, since an endpoint root's type or
    /// model named a provider. It decides whether marion may answer the pane's boot dialog
    /// (`Remembers::marion_may_answer`).
    pub auth: Auth,
    /// The operator had trusted this root's repository when it launched (`marion trust allow
    /// --repo`): read off the launch, beside [`Self::auth`], for the same decision.
    pub repo_trusted: bool,
    /// The shapes this run selected (§3.4) — `HarnessAdapter::surfaces` for an ordinary run,
    /// `pane_surfaces` for one that asked for a pane.
    ///
    /// **Carried rather than re-derived, because `launch_terminal` needs the `PtyWitness` and the
    /// witness may only come from the surfaces the argv was compiled for.** Asking the adapter
    /// again at launch would be a second answer to a question already answered — and the two could
    /// differ for exactly the node where it matters, since which method is asked depends on
    /// `RootSpec::pane`, which `RootNode` does not carry.
    pub surfaces: marion_harness::ExecutionSurfaces,
    pub path: RootPath,
    pub prompt: String,
    /// The agent type the root was launched as, as the operator named it: what its search line
    /// says it was.
    pub agent_type: String,
    /// An endpoint root's resolution: its provider for the journal, its key so what the root
    /// writes is redacted before it is kept. `None` on a canned or live root.
    pub endpoint: Option<crate::endpoint::Endpoint>,
    /// The gateway a translated route runs through (`crate::endpoint::open`), shared by every clone
    /// of the node and stopped when the last one drops — which is when the root is done.
    pub gateway: Option<std::sync::Arc<crate::gateway::Gateway>>,
    /// §9's change record, half-built: what the root's directory looked like when it started.
    pub change_base: RootChangeBase,
    /// The scope the root's writes are judged against (§5.4).
    ///
    /// Resolved here rather than at exit because the agent type is resolved here, and re-resolving
    /// `spec.agent_type` at the terminal transition would be a second lookup that could answer
    /// differently. `CeilingOnly` and not a ceiling-plus-request pair: **no parent authored a
    /// request** — see `marion_core::root_change::RootScope`.
    pub scope: RootScope,
    /// What marion's ACP client lets an ACP root do through it (`acp_child::ClientPolicy`): its
    /// own tree only, under its type's grant.
    pub acp_client: crate::acp_child::ClientPolicy,
    /// The `session/new` request an ACP root is opened with — the one object
    /// `McpRoute::verify` checked carries marion's bridge, so the frame sent is the frame verified.
    /// `None` on every other path, whose declaration travels at launch.
    pub session_declaration: Option<Value>,
    /// The profile the root runs on, if any: its name rides the session record and its stream's
    /// usage readings are kept. A root takes the first profile only — an operator watching a root
    /// sees a refused login directly.
    pub profiles: crate::profiles::Launch,
    /// [`marion_core::agent_type::AgentType::acp_agent`], for the adapter `launch` asks again to
    /// read the root's stream: on ACP the harness alone names a protocol, not an agent.
    pub acp_agent: Option<String>,
    /// What the root's harness costs to start ([`marion_harness::HarnessAdapter::boot`]) — the
    /// budget of every wait that holds its boot: the duplex path's tool-list marker and the ACP
    /// path's `initialize` and `session/new`. Resolved with the adapter here, as `surfaces` is.
    pub boot: marion_harness::spec::Boot,
    /// The root's inbox and its row's mid-turn behaviour, for a headless root whose owner keeps
    /// one (the supervisor's; `marion run` keeps none) — what lets a steer or a background child's
    /// end reach the root as a turn after its first: through the typed driver on the duplex and
    /// ACP paths, as a continuation ([`Self::relaunch`]) on the `LaunchOnly` one. `None` on the
    /// pane, which takes its turns from a human.
    pub turns: Option<crate::inbox::TurnFeed>,
    /// The harness session this launch resumes, where it resumes one — what the stream is checked
    /// against ([`marion_harness::HarnessAdapter::resume_refusal`]).
    pub resumed: Option<String>,
    /// What the node's earlier runs recorded spending, where this launch resumes one — the total a
    /// row whose counters run over the session subtracts (`UsageMeter::resumed_from`).
    pub resumed_usage: Option<TokenUsage>,
    /// Where its sink publishes its live spend: its owner's ([`crate::run::SpawnObserver::spending`]).
    pub spending: Option<std::sync::Arc<crate::spending::Spending>>,
    /// What a `LaunchOnly` root's next generation is compiled from — the launch and context its
    /// first was, which a continuation resumes under the observed session with the message as the
    /// prompt (`crate::continuation`). `None` on every other path, and on a `LaunchOnly` row with
    /// no measured continuation (`TurnDelivery::Continuation`).
    pub relaunch: Option<RootRelaunch>,
    /// **What a key rotation recompiles the root from**: its launch before any endpoint was
    /// applied, and its context. `Some` only for a headless root whose endpoint has another stated
    /// credential to move to (`rotated`); a pane root's operator sees a refused key directly.
    pub rotation: Option<RootRelaunch>,
    /// What every later launch of this root asks its repository-config trust of ([`RootTrust`]).
    pub trust: RootTrust,
    /// **What this launch held back of the repository's config** that a trusted repository would
    /// load (`crate::run::RepoTrust::held`): its `Spawned`'s. Empty on a first launch, which
    /// is what the trust record was taken from; asked again on a resume and a rotation, and per
    /// generation by a continuation (`launch_only`).
    pub repo_config_held: marion_core::journal::ConfigHeld,
}

/// **A root's repository-config trust, for its later launches**: its checkout, and what the
/// checkout held at the root's first launch ([`TrustRecord`]). A root runs in the operator's own
/// checkout and can write it, so a continuation, a rotation or a resume loads the repository's
/// config only while it is still exactly that.
#[derive(Debug, Clone)]
pub struct RootTrust {
    checkout: PathBuf,
    project_root: PathBuf,
    record: TrustRecord,
}

impl RootTrust {
    /// The checkout's standing as it is now, against what the first launch recorded.
    fn now(&self) -> crate::run::RepoTrust {
        crate::run::repo_trust_of(
            crate::spawn::Tree::Operator(&self.checkout),
            &self.project_root,
            None,
            &self.record,
        )
    }

    /// `launch`, with its trust asked again of the checkout as it is now, and what that holds back.
    fn applied(&self, mut launch: LaunchSpec) -> (LaunchSpec, marion_core::journal::ConfigHeld) {
        let now = self.now();
        (launch.extra.repo_config_own, launch.extra.repo_trusted) = (now.own, now.trusted);
        (launch, now.held)
    }
}

impl RootNode {
    /// **Every credential this root's process or its provider holds**, for scrubbing what the root
    /// writes: the provider's key, and on a translated route the gateway's bearer the harness was
    /// handed instead.
    fn held_keys(&self) -> impl Iterator<Item = &str> {
        self.endpoint
            .as_ref()
            .and_then(|e| e.key.as_ref())
            .map(|k| k.expose())
            .into_iter()
            .chain(self.gateway.as_ref().map(|g| g.bearer().expose()))
    }
}

/// The inputs of a `LaunchOnly` root's compile, kept for its continuations. See
/// [`RootNode::relaunch`].
#[derive(Debug, Clone)]
pub struct RootRelaunch {
    launch: LaunchSpec,
    ctx: SpawnCtx,
}

/// What the root's run produced.
#[derive(Debug, Default)]
pub struct RootOutcome {
    pub exit_code: Option<i32>,
    /// Every frame the root emitted, parsed. `stream-json` on the duplex path, the harness's own
    /// JSONL on the `LaunchOnly` one.
    pub transcript: Vec<Value>,
    pub stderr: String,
    /// `tool_name` of each permission request marion denied on expiry of the root's bound.
    pub denied_permissions: Vec<String>,
    /// marion's verbs the root's stream shows it calling **and what came of each** — the post-hoc
    /// readiness evidence on a `LaunchOnly` root (§6.1 step 8). Empty on the duplex path, where
    /// readiness was gated *before* the turn instead and this would only restate it.
    ///
    /// The outcome is carried, not just the verb, because a verb that was *called* is not evidence
    /// the root could delegate — see `assert_a_verb_was_answered`.
    pub marion_calls: Vec<MarionCall>,
    /// marion's own wall-clock bound expired and the root's process group was killed.
    pub timed_out: bool,
    /// The root's stream made a failure claim of its own, in the harness's words. Populated on the
    /// `LaunchOnly` path, where it is often the *only* diagnosis there is: S13 measured opencode
    /// failing with exit 1 and an empty stderr. `None` never means "it succeeded" — only that the
    /// stream itself claimed nothing (see [`marion_harness::StreamOutcome::failure`]).
    pub failure: Option<String>,
    /// A `LaunchOnly` root that answered and exited cleanly **without calling any marion tool** —
    /// a legitimate run (a prompt that needed no delegation), reported as `Ok` with
    /// [`ANSWERED_WITHOUT_DELEGATING`] in its exit description. Set only by the post-hoc check,
    /// the one place that can tell; `false` everywhere else.
    pub bridge_unused: bool,
    /// marion ended the node itself, and why, in its own words: a pane whose boot dialog marion
    /// may not answer stayed up past the paste grace. `Failed`, with this as the description.
    pub ended: Option<String>,
}

/// The note an `Ok` root's exit description carries when it answered without calling any marion
/// tool. `marion run` prints it, so a run that delegated nothing still says so rather than
/// ending in silence.
pub const ANSWERED_WITHOUT_DELEGATING: &str =
    "the root answered without calling any marion tool, so nothing was delegated";

#[derive(Debug, thiserror::Error)]
pub enum RootError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A profile the run named cannot be used — refused before anything is written.
    #[error(transparent)]
    Profile(#[from] crate::profiles::ProfileError),
    #[error(
        "the harness never fetched marion's tool list within {0:?}: no {1} appeared. \
         The root would have taken its first turn without mcp__marion__spawn, so the run is \
         refused rather than allowed to end in plain text with no error anywhere."
    )]
    McpNeverReady(StdDuration, PathBuf),
    #[error(
        "the root exited before answering marion's opening handshake; {}",
        crate::duplex::last_words(.stderr)
    )]
    DiedBeforeInitialize { stderr: String },
    #[error(
        "the root {status} before fetching marion's tool list; {}",
        crate::duplex::last_words(.stderr)
    )]
    DiedBeforeReady {
        status: crate::duplex::ExitWords,
        stderr: String,
    },
    #[error("compiling the root's launch: {0}")]
    Harness(#[from] marion_harness::HarnessError),
    #[error("unknown agent type {0}")]
    UnknownAgentType(String),
    /// The root names a provider marion cannot point it at ([`crate::endpoint::EndpointError`]).
    #[error("{0}")]
    Endpoint(#[from] crate::endpoint::EndpointError),
    /// §9's grant gate: the type declared a built-in tool and marion cannot record what the root
    /// does with it.
    ///
    /// **The refusal is of the *grant*, never of a write** — nothing here contains a root. What it
    /// refuses is issuing a tool whose use would leave `changed_paths: []` and no record, which
    /// §11 item 24 measured as byte-identical to a child whose write escaped its worktree. The
    /// error names the directory, the declaration and git's own words, because all three are
    /// separately actionable: the wrong directory, the wrong agent type, or a git that is not
    /// installed are three different fixes.
    ///
    /// **The sentence says "git-visible", and that word is load-bearing rather than hedging.** The
    /// record this refusal is protecting is a diff of two git tree objects, and `git add -A`
    /// respects `.gitignore` (§11 item 26) — so an operator told they would get "a record of what
    /// the root did" and then handed one that cannot see `.env` was promised something marion never
    /// builds. An error message is the one place that promise is made to a person, so it is the
    /// first place the narrowing has to appear.
    ///
    /// It fires **only** when a grant would otherwise be issued. A root whose type declares no tool
    /// never reaches it — see `availability_axis` for why the gate is co-extensive with the grant
    /// rather than with the snapshot.
    #[error(
        "the agent type declares built-in tool(s) [{declared}] and marion cannot record what a \
         root does with them in {repo}: {reason}. A grant with no diff behind it produces \
         `changed_paths: []` and no record — indistinguishable from a write that escaped — so \
         the grant is refused rather than issued blind. What the grant would have bought is a \
         git-visible working-tree delta: paths git ignores are outside it either way. Either `git init` that directory, or run an agent type that declares no \
         tools, or pass `--no-change-record` to launch with no built-in tool at all."
    )]
    NoChangeRecord {
        repo: PathBuf,
        /// What the type asked for, in marion's vocabulary. Quoted rather than counted: "read,
        /// write" tells an operator which agent type they picked, and "2 tools" does not.
        declared: String,
        /// Why the snapshot could not be taken, in git's words or marion's — never marion's guess.
        reason: String,
    },
    #[error(
        "{0} drives its node through a terminal, and marion MUST NOT give a headless node a pty \
         on stdin. There is no root launch path for that surface, so the run is refused \
         rather than pushed down one that does not fit it."
    )]
    UnsupportedRootSurface(Harness),
    /// An ACP root's session never produced a transcript: no handshake, no session, a pipe that
    /// closed under marion's write. The driver's own sentence, which carries the agent's stderr.
    #[error("driving the ACP root: {0}")]
    Acp(#[from] crate::acp_child::AcpChildError),
    /// An app-server root's session never produced a transcript; the driver's own sentence.
    #[error("driving the app-server root: {0}")]
    AppServer(#[from] crate::app_server::AppServerError),
    #[error("running the root: {0}")]
    Run(#[from] SpawnError),
    /// **Relaxed in shape, not in strength.** It used to read an empty `config_files` as the
    /// failure, which was wrong for an adapter whose declaration is legitimately fileless — a live
    /// opencode node carries it in `OPENCODE_CONFIG_CONTENT`, because a file under an isolated
    /// `$XDG_CONFIG_HOME` would isolate away the login the node exists to use. The fix is *not* to
    /// accept an empty vec: that would let any adapter that simply forgot its declaration launch a
    /// node with no bridge at all, which is §6.1 step 8's failure class and §12's silent one — a
    /// turn taken without marion's tools, ending in plain text, exit 0. So the adapter states its
    /// route ([`marion_harness::McpRoute`]) and marion checks *that* route was taken.
    #[error(
        "the adapter for {harness} declares marion's bridge by {route}, and none arrived — the \
         node would take its turn with no bridge at all, so the run is refused rather than allowed \
         to end in plain text with no error anywhere"
    )]
    NoMcpDeclaration { harness: Harness, route: String },
    /// §6.1 step 8's post-hoc assertion, failed. **The loud error that must exist**: the alternative
    /// is a run whose turn went out without marion's tools, ended as plain text, and exited 0 with
    /// nothing anywhere reporting it (§12).
    #[error(
        "{harness}: {cause}the root never reached marion's bridge — not one marion tool call appears in \
         the {frames} frame(s) it emitted, so its turn went out without marion's tools and it \
         cannot have delegated anything. Refused rather than reported as a success, which is what \
         a plain-text run that exits 0 is indistinguishable from. child exit \
         {exit:?}{failure}{stderr}"
    )]
    BridgeNeverReached {
        harness: Harness,
        /// The harness's own authentication failure, quoted off stderr, when it printed one — or
        /// empty. Pre-formatted and **first**, because it is the cause: a root that could not log
        /// in never took a turn, and opening with "never reached marion's bridge … 0 frame(s)"
        /// sends the operator to re-check a bridge declaration that was never the problem.
        cause: String,
        frames: usize,
        exit: Option<i32>,
        /// The harness's own words about the failure, taken from its stream. Pre-formatted, like
        /// `stderr`. S13 measured opencode failing with **exit 1 and an empty stderr**, its whole
        /// description in-stream; `spawn::build_contract` already keeps that beside the exit
        /// numbers, and without it here a live root's refusal read "child exit Some(1)" and nothing
        /// else — true, and useless for telling a retired model from a dead credential.
        failure: String,
        /// Pre-formatted, so the empty case adds no dangling label.
        stderr: String,
    },
    /// The **other half** of §6.1 step 8, and the one that was missing. The root did reach marion's
    /// bridge — so [`Self::BridgeNeverReached`] is the wrong diagnosis and would send an operator to
    /// the wrong fix — and every call it made came back refused, or came back not at all.
    ///
    /// Measured: a gemini root whose `spawn` was refused by gemini's own schema validator finished
    /// its turn, exited 0, and was journalled `ExitStatus::Ok` for a run that delegated nothing
    /// (`tasks/todo.md`, owed item 0). The `exit:?` is in the sentence for the same reason it is in
    /// the variant above — a clean exit code beside a run that did nothing is the whole trap.
    #[error(
        "{harness}: the root reached marion's bridge and not one of the {calls} verb(s) it called \
         was answered — {detail}. It cannot have delegated anything, so the run is refused rather \
         than reported as the success its exit code claims. child exit \
         {exit:?}{failure}{stderr}"
    )]
    NoVerbAnswered {
        harness: Harness,
        /// How many marion calls the stream showed. Non-zero by construction — zero is the variant
        /// above — so the two refusals can never be confused by a reader counting.
        calls: usize,
        /// Each call and what became of it, pre-formatted. The verb matters as much as the verdict:
        /// "spawn was refused" and "status was refused" are different runs.
        detail: String,
        exit: Option<i32>,
        /// The harness's own words about the failure, taken from its stream. Pre-formatted, like
        /// `stderr`. S13 measured opencode failing with **exit 1 and an empty stderr**, its whole
        /// description in-stream; `spawn::build_contract` already keeps that beside the exit
        /// numbers, and without it here a live root's refusal read "child exit Some(1)" and nothing
        /// else — true, and useless for telling a retired model from a dead credential.
        failure: String,
        /// Pre-formatted, so the empty case adds no dangling label.
        stderr: String,
    },
    /// **The root started and the journal would not take it, so the root was unwound.**
    ///
    /// The mirror of [`crate::spawn::SpawnError::UnaccountableNode`], and deliberately the same
    /// decision spelled the same way: a policy that differed between a root and a child would make
    /// the journal's meaning depend on which node it is about, which is the argument
    /// `journal::record` already makes about itself.
    ///
    /// `Spawned` is the only record that carries a pid, so losing it does not leave a stale reading
    /// of the root — it leaves a live process `procid::audit`, scoped to `node.pid.is_some()`,
    /// cannot see. By the time a caller sees this variant there is no such process: the tree was
    /// killed at the failed barrier and reaped by the driver, and the node replays as a bare
    /// `SpawnIntent`, which means no process exists.
    #[error(
        "the root started, but marion could not record it and so did not keep it: writing the \
         `Spawned` barrier failed ({why}). The process and its descendants were killed and reaped \
         rather than left running with nothing on the record able to name them."
    )]
    UnaccountableNode { why: String },
}

/// **The root's node-level bound (§9), resolved from the flag and the agent type.**
///
/// Lives here rather than in `bin/marion.rs` because since §11 item 28 step 6 the value is decided
/// by the **supervisor** — `marion run` states `--timeout` on the wire as an `Option<u64>` and the
/// bound is resolved where the root is built. One function, so the number an operator typed and the
/// number the node runs under cannot be two resolutions of the same rule.
///
/// Zero from either source means *unset*, not *instant*: an agent type with `timeout: 0` and a
/// `--timeout 0` are both a bound nobody chose, and §3.1's default is what a node gets then.
///
/// The name predates §9's single bound: what it resolves is the root's wall clock on every path,
/// not a budget for a `Blocked` episode.
pub fn blocked_bound_secs(explicit: Option<u64>, agent_type_secs: u64) -> u64 {
    match explicit.filter(|s| *s > 0) {
        Some(s) => s,
        None if agent_type_secs > 0 => agent_type_secs,
        None => marion_core::agent_type::DEFAULT_TIMEOUT_SECS,
    }
}

/// Mint the root's identity, write its configuration, and compile its argv.
///
/// For a caller that owns the node's lifecycle, see [`prepare_watched`].
pub fn prepare(spec: &RootSpec) -> Result<RootNode, RootError> {
    prepare_watched(spec, &crate::run::Unwatched)
}

/// [`prepare`], with the node's **owner** told the moment the root has an identity.
///
/// The hook is [`crate::run::SpawnObserver::identified`], the same one `run_spawn` calls for a
/// child, and it is called at the same place in the same sense: the instant the node has an
/// `AgentId` and **before any side effect** — before the agent directory exists, before the working
/// tree is snapshotted, before a configuration document is written. That position is what makes the
/// token it returns reach the one file that carries it: the MCP declaration compiled below.
///
/// **It differs from a child's in one respect, and the difference is stated rather than smoothed
/// over.** For a child the `SpawnIntent` is already durable when `identified` fires; a root's is
/// journaled once its agent type resolves, since the intent records the type and its harness. A
/// `prepare` refused before that (a type no table names) leaves no record, and the supervisor's
/// root thread says so; one refused after it journals a `SpawnAborted` with the refusal's words
/// beside the intent, so the root is in the tree as `LaunchFailed` — never an *unresolved* intent,
/// which §7.2 reads as a node marion may have lost.
pub fn prepare_watched(
    spec: &RootSpec,
    observer: &dyn crate::run::SpawnObserver,
) -> Result<RootNode, RootError> {
    // **A resume reuses the node's own id; a fresh run mints one.** The id is minted here for a
    // fresh run so it is marion's own entropy and never a caller's, and carried in on a resume so
    // the second `Spawned` lands on the same node every earlier record names — which is the whole
    // of what a resume is (`registry.rs` folds a second `Spawned` on a known id as generation two).
    let agent_id = match &spec.resume {
        Some(r) => r.agent_id.clone(),
        None => new_agent_id(unix_millis(), entropy()?),
    };
    // **Before `create_dir_all`, which is this function's first side effect.** See the doc above.
    let node_token = observer.identified(&agent_id);
    // **What the operator's checkout held when they launched this root**, taken before it runs —
    // or, on a resume, what its first launch took, never what the root may have written since.
    let trust_record = match &spec.resume {
        Some(r) => r.trust.clone(),
        None => crate::spawn::trust_record_taken(&spec.repo),
    };
    observer.trust_recorded(&agent_id, &trust_record);
    // §2: *"both the supervisor and its state are keyed on the project root (git common-dir,
    // falling back to cwd)"*. `spec.repo` is the root's cwd and the base of §6.6's worktrees, which
    // is a different question — keying the journal on it gave a linked worktree its own tree while
    // `socket::resolve` pointed every bridge and TUI at the main repository's supervisor. The same
    // call is made in `marion run` and in the bridge's `spawn_env`, so the three cannot drift.
    let project_root = crate::socket::project_root(&spec.repo);
    let project = ProjectDir::new(&spec.state, &project_root);
    let agent_dir = project.agent(&agent_id);
    crate::agent_fs::AgentFs::open(agent_dir.path())?.dir(&agent_dir.config_dir())?;

    // §6.1 step 5, through the seam, **dispatched on the root's own agent type** — the root used to
    // be `Harness::ClaudeCode` by constant, which is why `marion run codex` compiled a Claude Code
    // launch and then failed somewhere else entirely.
    //
    // Through the tree's own table (`run::agent_types`), so a `.marion/agents.toml` row runs as a
    // root exactly as a built-in does; the file's own refusal arrives as `RootError::Run`.
    //
    // **Read once, here, and kept**: the table this root's tree starts with is written into its
    // agent directory and every descendant resolves through it (see [`crate::types_snapshot`]). A
    // resumed root keeps the table it first started with.
    let snapshot = match crate::types_snapshot::TypesSnapshot::read(&project, &agent_id) {
        Ok(Some(kept)) if spec.resume.is_some() => kept,
        Ok(_) => {
            // The operator's containment opt-in, fixed for the whole tree here: their CLI flag, or
            // their user-level config — never anything in the repository.
            let allow = spec.wider_children
                || crate::user_config::allow_wider_children().map_err(|error| {
                    RootError::Run(SpawnError::AgentTypesFile {
                        path: crate::user_config::path().unwrap_or_default(),
                        error,
                    })
                })?;
            crate::types_snapshot::TypesSnapshot::take(&spec.repo, Some(&spec.agent_type))
                .map_err(RootError::Run)?
                .allowing_wider_children(allow)
                .with_read_only_session(read_only_session(spec))
        }
        Err(e) => return Err(RootError::Run(e)),
    };
    let agent_type = match snapshot.launch_type(&spec.agent_type) {
        Err(SpawnError::UnknownAgentType(name)) => Err(RootError::UnknownAgentType(name)),
        other => other.map_err(RootError::Run),
    }?;
    // A headless root runs on its row's lane for the installed release; a pane is the row's TUI.
    let agent_type = match spec.pane {
        true => agent_type,
        false => crate::run::on_headless_lane_at(agent_type, &spec.lane_release),
    };
    // §6.1 step 7, first half, for a **root**: *"journal the spawn intent, start the process,
    // journal confirmation."* Written **the moment the node's type is known**, the first instant
    // everything the intent records is: its canonical type, its harness, its bound and the
    // operator's checkout. Every refusal after this line is journaled beside it as the node's
    // `SpawnAborted` (below), so a root that cannot launch is in the tree as `LaunchFailed` with
    // its reason, as a child is; a refusal before it (a type no table names) journals nothing and
    // says so. A crash in the window leaves an intent with no confirmation — recoverable — rather
    // than a live root marion has no record of, which is the untracked live process M2's criteria
    // forbid.
    //
    // §9's two absences are written as absences, not placeholders: a root has **no parent** and
    // **no `TaskContract`**. Its depth is `ROOT_DEPTH`, from the same constant the declaration its
    // own bridge reads is stamped from.
    //
    // A barrier: `append`, and the root is refused when it fails, because a root launched without
    // its intent is exactly the untracked live process this ordering exists to prevent.
    crate::journal::append(
        &project,
        RecordKind::SpawnIntent(SpawnIntent {
            budget: spec.budget,
            review_of: None,
            agent_id: agent_id.clone(),
            parent_id: None,
            // The **canonical** name, not `spec.agent_type`: `marion run codex` and `marion run
            // codex-impl` are one definition, and the journal must not record two.
            agent_type: agent_type.name.clone(),
            harness: agent_type.harness,
            depth: ROOT_DEPTH,
            task_id: None,
            // §3.1's bound as this run resolved it (`blocked_bound_secs`, on the spec), so the
            // tree reports the clock the operator asked for instead of the agent type's default.
            timeout_secs: Some(spec.bound_secs),
            verification: vec![],
            race: None,
            workflow: None,
            trust: trust_record.clone(),
            run: None,
            base: None,
            report_schema: None,
        }),
    )
    .map_err(|source| SpawnError::SpawnIntentBarrier {
        agent_id: agent_id.clone(),
        source,
    })?;
    let journaled = (project.clone(), agent_id.clone());
    let prepared = prepare_journaled(
        spec,
        observer,
        Journaled {
            agent_id,
            node_token,
            trust_record,
            project_root,
            project,
            agent_dir,
            snapshot,
            agent_type,
        },
    );
    // The intent is on the record, so a refusal from here on is the node's end, in its words.
    if let Err(e) = &prepared {
        crate::journal::record(
            &journaled.0,
            RecordKind::SpawnAborted(SpawnAborted {
                agent_id: journaled.1,
                reason: e.to_string(),
            }),
        );
    }
    prepared
}

/// What [`prepare_watched`] has decided about a root by the time its `SpawnIntent` is journaled.
struct Journaled {
    agent_id: AgentId,
    node_token: Option<Secret>,
    trust_record: TrustRecord,
    project_root: PathBuf,
    project: ProjectDir,
    agent_dir: marion_core::paths::AgentDir,
    snapshot: crate::types_snapshot::TypesSnapshot,
    agent_type: marion_core::agent_type::AgentType,
}

/// The rest of [`prepare_watched`], once the root's `SpawnIntent` is journaled: whatever fails
/// here, the caller journals as the node's `SpawnAborted`.
fn prepare_journaled(
    spec: &RootSpec,
    observer: &dyn crate::run::SpawnObserver,
    journaled: Journaled,
) -> Result<RootNode, RootError> {
    let Journaled {
        agent_id,
        node_token,
        trust_record,
        project_root,
        project,
        agent_dir,
        snapshot,
        agent_type,
    } = journaled;
    // A type that may only read runs read-only, decided as its child's launch decides it, and
    // refused before anything is written where its row cannot refuse a write.
    let hold = crate::run::read_only_launch(&agent_type, false, false).map_err(RootError::Run)?;
    let read_only = hold.is_read_only();
    // **The authority the root's own spawns are judged by**, recorded by this launch over the type
    // as it runs (its lane, its switch) — or, for a session the operator started in its harness's
    // read-only mode, that mode, which delegates nothing that writes.
    let hold = match snapshot.read_only_session() {
        true => marion_harness::authority::Hold::OperatorSession,
        false => hold,
    };
    let host = marion_harness::containment::Host::here(spec.auth, spec.os_sandbox);
    snapshot
        .launched_with(marion_harness::authority::Authority::launched(
            &agent_type,
            host,
            hold,
        ))
        .write(&project, &agent_id)
        .map_err(RootError::Run)?;
    crate::run::check_budget_enforceable(
        agent_type.harness,
        agent_type.acp_agent.as_deref(),
        spec.budget.as_ref(),
    )?;
    // Kept as the operator asked it, as a child's task is: for a watcher to show (a root has no
    // contract to hold it, §9), and for a start-again, which is prefixed below like any launch.
    // A resume's prompt is its next message, not the task, and leaves it alone.
    if spec.resume.is_none() {
        crate::node_detail::persist_prompt(&project, &agent_id, &spec.prompt);
    }
    // The type's standing instruction, once, exactly where `run_spawn_watched` applies it; `spec`
    // is the prefixed spec from this line on, so the node and the record read one prompt.
    let spec = &RootSpec {
        prompt: crate::run::prefixed_prompt(&agent_type, &spec.prompt),
        ..spec.clone()
    };
    let harness = agent_type.harness;
    // Which of the operator's own logins the root runs on, refused before any side effect.
    let mut profiles = crate::profiles::Launch::resolve(
        spec.auth,
        &spec.state,
        crate::profiles::harness_of(&agent_type),
        spec.profile.as_deref(),
        spec.resume.is_some(),
        &agent_type.profiles,
    )?;
    profiles.chain.truncate(1);
    // `adapter_for_type`, the seam `run_spawn` uses for a child: on ACP the harness names a
    // protocol, and the agent type's `acp_agent` names the agent.
    let adapter = adapter_for_type(harness, agent_type.acp_agent.as_deref())?;
    // Endpoint mode, where the root's type or model names a provider — refused by name here, before
    // anything is written, where it is unknown, logged out or shares no wire with this harness.
    let endpoint = crate::endpoint::resolve_for_launch(
        spec.model.as_deref(),
        &agent_type,
        &adapter.endpoint_wires(),
    )?;
    // **§3.4's two shapes, and which one this *run* asked for.** `surfaces()` is a fact about the
    // harness; the pane is a fact about the run. Selecting here — once, before anything is
    // compiled — is what keeps the two from being decided in two places and disagreeing: the
    // `Invocation` below and the launch path are both derived from this one value, and it is
    // carried onto the node so `launch_terminal` reads the same surfaces that chose it rather than
    // asking the adapter a second question.
    let surfaces = root_surfaces(adapter.as_ref(), spec.pane, harness)?;
    let path = root_path(&surfaces).ok_or(RootError::UnsupportedRootSurface(harness))?;

    let ready_file = root_ready_file(path, &agent_dir);

    // **§9's change record, first half — taken before anything decides what the root may do.**
    //
    // The order is the point. `availability_axis` below reads this value, so marion knows whether
    // it can record what the root did *before* it decides what the root is allowed to do. Taking
    // the snapshot after compiling the launch would put the two in the other order and make the
    // gate a comment rather than a control flow.
    let change_base = root_change_base(spec, &agent_dir);

    // §9's grant gate, evaluated **here** rather than inside the `LaunchSpec` literal, so the
    // refusal precedes every side effect the launch has — no configuration written, no journal
    // record, no process. A gate whose failure left files behind would be a gate that ran too late.
    let tools = availability_axis(&agent_type.tools, &change_base, &spec.repo)?;

    let token = per_run_token()?;
    // The adapter decides argv, env, and which configuration files exist. marion writes what it is
    // handed and derives none of those paths itself — one derivation, so `--mcp-config` can never
    // name a document nobody wrote.
    let mut launch = root_launch_spec(
        spec,
        path,
        tools,
        &token,
        adapter.as_ref(),
        &agent_dir,
        Extras {
            read_only,
            // A node: marion's own sandbox applies wherever its row and auth allow.
            os_sandbox: spec.os_sandbox,
            // The repository's own harness config loads only where the operator trusted it.
            repo_trusted: crate::trust::repo_trusted(&project_root),
            // A root runs in the operator's own checkout: its config is theirs as they launched
            // it. A resume asks again below ([`RootTrust`]).
            repo_config_own: true,
            // The only admin dir the sandbox writes: proven against the registration.
            git_admin_dir: crate::gitcmd::admin_dir(&spec.repo, &project_root),
            // Where a search for repository config up from the cwd stops: the checkout's top
            // level as the first launch found it.
            checkout_root: trust_record.checkout_root.clone(),
            acp_agent: agent_type.acp_agent.clone(),
            approval_mode: agent_type.approval_mode.clone(),
            profile_dir: profiles.dir(0),
            env_passthrough: crate::child_env::passthrough(&agent_type.name)
                .map_err(|e| RootError::Run(SpawnError::EnvFile(e)))?,
            release: crate::run::launch_release(adapter.as_ref()),
            ..Extras::default()
        },
    );
    let trust = RootTrust {
        checkout: spec.repo.clone(),
        project_root: project_root.clone(),
        record: trust_record.clone(),
    };
    let mut repo_config_held = marion_core::journal::ConfigHeld::default();
    if spec.resume.is_some() {
        (launch, repo_config_held) = trust.applied(launch);
    }
    let gateway = match &endpoint {
        Some(ep) => crate::endpoint::open(ep)?.map(std::sync::Arc::new),
        None => None,
    };
    // The launch as it was before the endpoint, for a rotation to point at the next credential.
    // Every headless path: a thread server's opening request names no credential, so the rotated
    // launch's config and environment are the whole of what changes.
    let unapplied = endpoint
        .as_ref()
        .filter(|e| !e.fallbacks.is_empty())
        .filter(|_| {
            matches!(
                path,
                RootPath::Duplex | RootPath::LaunchOnly | RootPath::AppServer
            )
        })
        .map(|_| launch.clone());
    if let Some(ep) = &endpoint {
        crate::endpoint::apply(&mut launch, ep, gateway.as_deref());
    }
    profiles.used(0);
    let ctx = SpawnCtx {
        agent_id: agent_id.clone(),
        // The canonical name, not `spec.agent_type`: `marion run codex` and `marion run codex-impl`
        // are one type, and the root's own bridge has to re-resolve exactly one of them.
        agent_type: agent_type.name.clone(),
        // **§3.1: the root is depth 0, by definition.** Its `spawn` therefore creates depth 1, and
        // this is the value that makes the whole chain measurable — without it every node in the
        // tree would look like a root to its own bridge.
        depth: ROOT_DEPTH,
        // **§5.4's per-node capability, minted by whoever owns this node's lifecycle** — which
        // since §11 item 28 step 6 is the supervisor, for every root a person can start. It arrives
        // through [`crate::run::SpawnObserver::identified`] and is written into exactly one place:
        // the declaration compiled a few lines below, which is the only channel the root's own
        // bridge reads. That is what will let the root's bridge present a `SpawnCaller` the
        // supervisor can check, rather than a name any process on this socket could assert.
        //
        // `None` is still reachable and still means the same thing it always did: nobody owns this
        // node's lifecycle beyond the call that started it ([`crate::run::Unwatched`], which is
        // every in-process `prepare` in the tests and every caller outside the supervisor). A token
        // minted by a process that is about to exit would be a credential with nothing behind it.
        node_token,
        ready_file: ready_file.clone(),
        repo: spec.repo.clone(),
        state_dir: spec.state.clone(),
        bridge: spec.bridge.clone(),
        bridge_args: vec!["mcp".into()],
    };
    let written = crate::run::write_config_documents(
        &launch.config_dir,
        adapter.launch_documents(&launch, &ctx)?,
    )?;
    let invocation = compile_root(adapter.as_ref(), spec.pane, &launch, &ctx)?;

    // §6.1 step 8, checked against the route the adapter *stated* rather than against the presence
    // of a file. Every branch here is a refusal except the two that positively found the
    // declaration, which is what keeps "this harness declares MCP some other way" from becoming
    // "this node silently got no bridge".
    // §6.1 step 8, checked against the route the adapter *stated* rather than against the presence
    // of a file. The check itself is `McpRoute::verify`, beside the enum whose promise it is
    // checking, because `marion doctor --try` reports the same finding and a second copy here
    // is exactly where the two would drift.
    // The post-launch half is compiled here, before the check, for the same reason the files above
    // are written before it: the check must see the values this launch will actually use, not a
    // second derivation of them.
    let session = adapter.session_declaration(&launch, &ctx)?;
    let mcp_config = adapter
        .mcp_route(&launch)
        .verify(&written, &invocation, session.as_ref())
        .map_err(|route| RootError::NoMcpDeclaration { harness, route })?;
    // **§6.1 step 7's shape, applied to the other thing this function decides.**
    //
    // `journal_the_roots_outcome` writes the change record when `launch_watched` *returns*, so
    // until this record existed a marion that panicked, was SIGKILLed or lost power mid-run left
    // the journal saying nothing at all — not that a grant had been issued, not what the operator's
    // tree looked like when it was. Written **after** the intent, because a record about a node the
    // journal has not yet introduced is a record with nowhere to attach; written **before** the
    // process, because that is the whole point, and it is a barrier so "before" survives the crash
    // it is about.
    //
    // The oid is recoverable evidence and not a bare number: the tree object lives in
    // the node's git scratch `objects/`, so it can be read back after the run that produced no
    // post-tree.
    crate::journal::record(
        &project,
        root_grant_record(&agent_id, &change_base, &launch.tools),
    );

    // Bound before `agent_id` moves into the node. Headless, since a pane takes no queued turn.
    let turns = matches!(
        path,
        RootPath::Duplex | RootPath::Acp | RootPath::AppServer | RootPath::LaunchOnly
    )
    .then(|| observer.turn_source(&agent_id))
    .flatten()
    .map(|source| {
        crate::inbox::TurnFeed::new(
            source,
            adapter.turn_delivery(marion_harness::spec::NodeShape::Headless),
        )
    });
    // Only where the row measured a resume that continues the session (`TurnDelivery::Continuation`).
    let continues = matches!(
        adapter.turn_delivery(marion_harness::spec::NodeShape::Headless),
        marion_harness::spec::TurnDelivery::Continuation { .. }
    );
    let relaunch = (path == RootPath::LaunchOnly && continues).then(|| RootRelaunch {
        launch: launch.clone(),
        ctx: ctx.clone(),
    });
    let rotation = unapplied.map(|launch| RootRelaunch {
        launch,
        ctx: ctx.clone(),
    });
    Ok(RootNode {
        turns,
        relaunch,
        rotation,
        trust,
        repo_config_held,
        agent_id,
        project,
        agent_dir,
        mcp_config,
        ready_file,
        token,
        harness,
        release: launch.extra.release.clone(),
        auth: launch.auth,
        repo_trusted: launch.extra.repo_trusted,
        surfaces,
        path,
        prompt: spec.prompt.clone(),
        agent_type: spec.agent_type.clone(),
        endpoint,
        gateway,
        change_base,
        scope: RootScope::CeilingOnly {
            ceiling: agent_type.scope_ceiling.clone(),
        },
        session_declaration: session,
        profiles,
        acp_client: crate::acp_child::ClientPolicy::for_node(&invocation.cwd, &agent_type, false),
        invocation,
        acp_agent: agent_type.acp_agent.clone(),
        boot: adapter.boot(),
        resumed: spec.resume.as_ref().and_then(|r| r.session.clone()),
        resumed_usage: spec.resume.as_ref().and_then(|r| r.usage),
        spending: observer.spending(),
    })
}

/// A token scoped to this run and nothing else. Not a credential — the endpoint is canned — but
/// distinct per run so a request log attributes traffic to one run.
fn per_run_token() -> Result<Secret, RootError> {
    Ok(Secret::new(format!(
        "marion-run-{}",
        uuid_v7(unix_millis(), entropy()?)
    )))
}

/// **§3.4's two shapes, and which one this *run* asked for.** `surfaces()` is a fact about the
/// harness; the pane is a fact about the run. Selecting once, before anything is compiled, is what
/// keeps the two from being decided in two places and disagreeing: the `Invocation` and the launch
/// path are both derived from this one value, and it is carried onto the node so `launch_terminal`
/// reads the same surfaces that chose it rather than asking the adapter a second question.
fn root_surfaces(
    adapter: &dyn HarnessAdapter,
    pane: bool,
    harness: Harness,
) -> Result<ExecutionSurfaces, RootError> {
    Ok(match pane {
        false => adapter.surfaces(),
        true => adapter
            .pane_surfaces()
            .ok_or(marion_harness::HarnessError::NoPaneSurface(harness))?,
    })
}

/// **Whether a root on `harness` runs under a wall clock** — in a pane or headless, as `pane`
/// says. Every path does but the duplex one, whose bound is §9's `Blocked`-only budget (see
/// [`launch`]); a child's clock is clamped under its root's only where the root has one.
pub(crate) fn wall_clocked(harness: Harness, pane: bool) -> bool {
    adapter_for(harness)
        .ok()
        .and_then(|a| root_surfaces(a.as_ref(), pane, harness).ok())
        .and_then(|s| root_path(&s))
        .is_some_and(|path| path != RootPath::Duplex)
}

/// The compile half of [`root_surfaces`]'s selection. Two methods rather than a flag inside one,
/// for the reason `HarnessAdapter::pane_surfaces` states: the pane's argv is a different launch of
/// the same harness (a TUI with a seeded composer), not the headless launch with a switch on it.
fn compile_root(
    adapter: &dyn HarnessAdapter,
    pane: bool,
    launch: &LaunchSpec,
    ctx: &SpawnCtx,
) -> Result<Invocation, RootError> {
    Ok(match pane {
        false => adapter.compile(launch, ctx)?,
        true => adapter.compile_pane(launch, ctx)?,
    })
}

/// Not one of §4.3's normative files: this is marion's own start-up handshake with a process it
/// did not spawn, so it lives beside the node's state rather than in the layout. Only the duplex
/// path has a frame to withhold, so only it has a marker to wait on (§6.1 step 8).
fn root_ready_file(path: RootPath, agent_dir: &AgentDir) -> Option<PathBuf> {
    match path {
        // The agent's answer to `session/new` is the gate: an ACP agent connects the servers a
        // session declares before it answers, so the prompt goes out after the tools exist.
        RootPath::Acp => None,
        // The server's own startup notification for marion's MCP server is the gate
        // (`app_server::run_app_server`, S36 P3).
        RootPath::AppServer => None,
        // **The marker is minted on the pane path too, and it is deliberately not a gate there.**
        //
        // Two different things have been collapsed under one name: the *file*, which the bridge
        // touches when the harness fetches marion's tool list, and the *wait* on it, which is §6.1
        // step 8's gate. A pane needs no wait — its prompt is seeded into the composer and the
        // operator presses return, so there is no frame being withheld for a marker to release —
        // but Claude Code's declaration requires somewhere to write it, and `compile_pane` emits
        // the same `--mcp-config` document the headless shape does. Withholding the path here
        // failed the whole launch with a sentence about a readiness gate this path does not have.
        //
        // It is not wasted either way: the file's existence afterwards is the pane's only evidence
        // that the bridge was ever reached, and it is the only such evidence a TUI can leave.
        RootPath::Duplex | RootPath::Terminal => {
            let f = agent_dir.path().join("mcp-ready");
            let _ = std::fs::remove_file(&f);
            Some(f)
        }
        // A `LaunchOnly` node's readiness is asserted post hoc, over its stream
        // (`assert_a_verb_was_answered`), and its adapters ask for no marker.
        RootPath::LaunchOnly => None,
    }
}

/// **§9's change record, first half: the operator's tree as it stood at launch.**
///
/// A failure here is fatal **only for a type that declares a tool** — `availability_axis` turns
/// it into `RootError::NoChangeRecord` there and into an empty axis everywhere else. So a root
/// in a directory that is not a git worktree still runs when it asked for nothing, and its
/// record still says `Failed` with git's own words.
fn root_change_base(spec: &RootSpec, agent_dir: &AgentDir) -> RootChangeBase {
    match spec.no_change_record {
        // Not even attempted: `TreeSnapshot::open` is not called, so `--no-change-record` really
        // does mean marion does not walk the operator's tree — not "walks it and discards the
        // result", which would cost exactly as much and be a different claim from the one the flag
        // makes.
        true => RootChangeBase::NotAttempted {
            reason: "the operator passed --no-change-record".into(),
        },
        false => match crate::spawn::TreeSnapshot::open(&spec.repo, &agent_dir.git_scratch()) {
            Ok(snapshot) => {
                let base_commit = snapshot.head(&spec.repo);
                match snapshot.take(&spec.repo) {
                    Ok(pre_tree) => RootChangeBase::Taken {
                        snapshot: std::sync::Arc::new(snapshot),
                        base_commit,
                        pre_tree,
                    },
                    Err(e) => RootChangeBase::Unavailable {
                        reason: format!("snapshotting the working tree at launch: {e}"),
                    },
                }
            }
            Err(e) => RootChangeBase::Unavailable {
                reason: format!(
                    "preparing an isolated git environment for {}: {e}",
                    spec.repo.display()
                ),
            },
        },
    }
}

/// The root's launch, in the neutral vocabulary the adapter compiles from. `tools` is the axis
/// [`availability_axis`] already gated, and `token` the per-run credential [`per_run_token`] minted.
/// `acp_agent` is the agent type's, read only by the ACP adapter.
fn root_launch_spec(
    spec: &RootSpec,
    path: RootPath,
    tools: Vec<String>,
    token: &Secret,
    adapter: &dyn HarnessAdapter,
    agent_dir: &AgentDir,
    extra: Extras,
) -> LaunchSpec {
    LaunchSpec {
        cwd: spec.repo.clone(),
        model: spec.model.clone(),
        prompt: match path {
            // Written after launch, not compiled into argv (§6.1 step 8). On ACP the prompt is a
            // `session/prompt` frame and reaches argv on no agent.
            RootPath::Duplex | RootPath::Acp | RootPath::AppServer => String::new(),
            // A positional, and what the harness then does with it **differs by harness** —
            // stated rather than generalised, because marion compiles the same field twice and
            // gets two behaviours. Claude Code seeds its composer and waits for a return
            // (`marion_harness::claude_code::SPEC`'s pane row); codex 0.147.0 **submits** it, so a
            // paned codex has taken a turn before anybody attaches
            // (`marion_harness::codex::SPEC`'s pane row). Neither is a race the way an argv prompt on
            // `--print` is: a TUI's MCP servers are connected before it accepts the turn.
            //
            // Both are safe for the reason the headless refusal is not: see the same two doc
            // comments for the measurement.
            RootPath::LaunchOnly | RootPath::Terminal => spec.prompt.clone(),
        },
        // §3.1's availability axis: the agent type's own `tools:` list, exactly as
        // `run::run_spawn` gives a child — but only ever through `availability_axis`, which is
        // where the list and the audit that justifies it are decided together rather than in two
        // places. `ROOT_VERBS` below stays a constant, and for a different reason: it carries
        // marion's own verbs, which no agent type may widen — spelled per harness by the adapter.
        tools,
        allowed_tools: ROOT_VERBS
            .iter()
            .map(|verb| adapter.marion_tool_name(verb))
            .collect(),
        mcp: McpDeclaration::Marion,
        // The session this launch resumes, handed to the row's measured resume flag — or `None`
        // for a fresh run. A row with no measured flag for this shape refuses at `compile`, by
        // name, rather than starting fresh under the resumed session's id.
        resume: spec.resume.as_ref().and_then(|r| r.session.clone()),
        base_url: spec.base_url.clone(),
        // The per-run token, through the neutral field on every path: it is **not** an env var
        // marion can push after the fact — claude wants `ANTHROPIC_AUTH_TOKEN` beside a blanked
        // `ANTHROPIC_API_KEY`, gemini `GEMINI_API_KEY`, opencode a key *inside* the generated
        // config — so each row puts it where that harness reads it, and no caller knows which.
        //
        // Under `Inherited` there is no credential to place at all, on any path: the node is meant
        // to present the login the operator already has, and a placeholder beside it would be a
        // second credential competing with the real one.
        api_key: match (spec.auth, path) {
            // On ACP, under a canned provider the credential travels in the agent's own config
            // document (S23), never in this field.
            (Auth::Inherited, _) | (Auth::Canned, RootPath::Acp) => None,
            // A thread server reads its provider key from the environment its row compiles, as the
            // `LaunchOnly` rows do.
            (
                Auth::Canned,
                RootPath::Duplex | RootPath::LaunchOnly | RootPath::Terminal | RootPath::AppServer,
            ) => Some(token.clone()),
            // An endpoint node's key is the user's stored one, placed by `resolve_endpoint`.
            (Auth::Endpoint, _) => None,
        },
        auth: spec.auth,
        config_dir: agent_dir.config_dir(),
        // Filled by endpoint resolution, where the root names a provider.
        wire: None,
        provider: None,
        extra,
    }
}

/// **§6.1 step 7's shape, applied to the other thing `prepare` decides.**
///
/// `journal_the_roots_outcome` writes the change record when `launch_watched` *returns*, so until
/// this record existed a marion that panicked, was SIGKILLed or lost power mid-run left the journal
/// saying nothing at all — not that a grant had been issued, not what the operator's tree looked
/// like when it was. Written **after** the intent, because a record about a node the journal has
/// not yet introduced is a record with nowhere to attach; written **before** the process, because
/// that is the whole point, and it is a barrier so "before" survives the crash it is about.
///
/// The oid is recoverable evidence and not a bare number: the tree object lives in
/// the node's git scratch `objects/`, so it can be read back after the run that produced no
/// post-tree.
fn root_grant_record(
    agent_id: &AgentId,
    change_base: &RootChangeBase,
    granted: &[String],
) -> RecordKind {
    RecordKind::RootGrantDecided(RootGrant {
        agent_id: agent_id.clone(),
        base_commit: match change_base {
            RootChangeBase::Taken { base_commit, .. } => base_commit.clone(),
            _ => None,
        },
        pre_tree: match change_base {
            RootChangeBase::Taken { pre_tree, .. } => Some(pre_tree.clone()),
            _ => None,
        },
        // The **compiled** axis, not `agent_type.tools`: what a crash investigator needs is what
        // the root was actually handed, and those two differ in exactly the case this record is
        // most useful in — a declaration the gate withheld.
        granted: Reason::new(granted.join(", ")),
    })
}

/// Start the root and run it to completion, on whichever path its **surfaces** select (§3.4).
///
/// `bound` is the root's node-level timeout (§9) — `marion run --timeout`, resolved by
/// [`blocked_bound_secs`] — and it has **one meaning on every path**: a wall clock on the whole run.
/// When it passes, the root's process group is killed and the run ends [`ExitStatus::TimedOut`],
/// whether the root is duplex, launch-only, ACP or a pane. It is not optional: measured in S13,
/// **opencode never exits on a provider hang** — a 500 still retrying at 90 s, a connection-refused
/// still hung at 180 s, no backoff ceiling. Without a bound `marion run opencode` is an unbounded
/// hang.
///
/// No part of it is spent holding a permission ask: marion has nobody to ask, so a duplex root's
/// unanswerable ask is denied the moment it arrives (`duplex::NO_ANSWERER`).
pub fn launch(
    node: &RootNode,
    bound: StdDuration,
    mcp_ready_timeout: StdDuration,
) -> Result<RootOutcome, RootError> {
    launch_watched(node, bound, mcp_ready_timeout, None)
}

/// [`launch`], with somewhere to send the root's frames **as they arrive**.
///
/// A run is minutes long and, until this existed, produced nothing at all until it returned, so a
/// person could not tell a root that was delegating from one that was wedged. `watcher` is what
/// `marion run` passes to render those frames for a human; `launch` is the same call with none, and
/// is what every non-interactive caller uses.
///
/// **Additive, and only on the duplex and ACP paths.** The accumulated `RootOutcome::transcript` is
/// unchanged whether a watcher is present or not — many tests read it, and a live view is a second
/// way to observe the same run, not a replacement for the record of it. A `LaunchOnly` root is
/// launched through `run_bounded`, which has no frame loop to watch: its prompt is already in argv
/// and marion reads its stream only after it exits, so there is nothing to stream and this
/// deliberately does not pretend otherwise.
pub fn launch_watched(
    node: &RootNode,
    bound: StdDuration,
    mcp_ready_timeout: StdDuration,
    watcher: Option<duplex::StreamSink<'_>>,
) -> Result<RootOutcome, RootError> {
    launch_owned(
        node,
        bound,
        mcp_ready_timeout,
        watcher,
        None,
        None,
        None,
        None,
    )
}

/// **Where a root's pane goes**, for an owner that can serve it.
///
/// A pane is only useful to a process that answers `node/attach` — the supervisor — and `root.rs`
/// must not know what a `RegistryHandle` is, so the seam is this pair of calls rather than a
/// registry parameter. It is the display-plane counterpart of
/// [`crate::run::SpawnObserver::started`]: the same "tell the owner at the one instant it becomes
/// true" shape, on the other axis of §3.4.
///
/// **`closed` is not tidiness.** The `Arc` the owner holds keeps the host — and therefore the
/// master fd — alive for as long as the entry exists, and an entry left behind answers a later
/// `node/attach` with a pane onto a pty whose child marion reaped. `launch_terminal` calls it
/// **before** it shuts the host down, so the node stops being advertised at the instant marion
/// decides to stop rather than at the instant the fd closes.
pub trait PaneOwner: Send + Sync {
    /// This node now owns a pty, and a client may attach to it.
    fn opened(&self, agent_id: &AgentId, host: std::sync::Arc<crate::pty::PtyHost>);
    /// Stop admitting live operations while the launcher drains this exact host.
    fn closing(&self, agent_id: &AgentId, host: &std::sync::Arc<crate::pty::PtyHost>);
    /// Publish this exact, successfully drained host for read-only replay.
    fn completed(
        &self,
        agent_id: &AgentId,
        host: &std::sync::Arc<crate::pty::PtyHost>,
        charged_bytes: usize,
    );
    /// Permanently forget and invalidate the pane after a failed close or explicit removal.
    fn failed(&self, agent_id: &AgentId, host: &std::sync::Arc<crate::pty::PtyHost>);
}

/// [`launch_watched`], with the node's **owner** told the instant a process exists.
///
/// `on_started` is the second half of [`crate::run::SpawnObserver`] for a root — see
/// [`prepare_watched`] for the first. It is `Option` because ownership is: a caller that holds this
/// blocking call for the root's whole turn already knows everything the hook announces, while a
/// supervisor that answers `agent/spawn` from another thread does not, and its answer is a claim
/// about a process that must not be made before one exists.
///
/// **The journal does not depend on it.** `Spawned { pid: Some(_) }` is written from the same
/// instant whether or not anybody is listening — see `launch_inner` — so the record is a property
/// of the run rather than of who asked for it.
/// `pane` is the same idea on §3.4's display axis — see [`PaneOwner`]. `None` is a caller with
/// nowhere to put a pty, and on [`RootPath::Terminal`] it means the node runs and records exactly
/// as it would have, with nobody able to attach: the recording at `AgentDir::pty_cast()` is written
/// either way, because what marion observed is not a function of who was watching.
///
/// `ended_by` is the owner's [`crate::run::SpawnObserver::process_ended`] for this root, asked
/// once when the process has ended and before anything terminal is written, answered with who the
/// owner ended it for ([`crate::run::SpawnObserver::ended_by`]) where it did. `None` is a caller
/// that holds the root for its whole turn and so can never have been asked to end it from outside.
/// `kill_requested` is its `crate::run::SpawnObserver::kill_requested`: the check between one
/// attempt and a key rotation's next, which settles nothing.
#[allow(clippy::too_many_arguments)]
pub fn launch_owned(
    node: &RootNode,
    bound: StdDuration,
    mcp_ready_timeout: StdDuration,
    watcher: Option<duplex::StreamSink<'_>>,
    on_started: Option<&dyn Fn(i32)>,
    pane: Option<&dyn PaneOwner>,
    ended_by: Option<&dyn Fn() -> Option<CancelBy>>,
    kill_requested: Option<&dyn Fn() -> bool>,
) -> Result<RootOutcome, RootError> {
    launch_inner(
        node,
        bound,
        mcp_ready_timeout,
        watcher,
        on_started,
        pane,
        ended_by,
        kill_requested,
    )
}

#[allow(clippy::too_many_arguments)]
fn launch_inner(
    node: &RootNode,
    bound: StdDuration,
    mcp_ready_timeout: StdDuration,
    watcher: Option<duplex::StreamSink<'_>>,
    on_started: Option<&dyn Fn(i32)>,
    pane: Option<&dyn PaneOwner>,
    ended_by: Option<&dyn Fn() -> Option<CancelBy>>,
    kill_requested: Option<&dyn Fn() -> bool>,
) -> Result<RootOutcome, RootError> {
    // **The release gate, before anything of this launch exists** — a row whose argv depends on
    // the installed release refuses one its `--version` did not answer, by name, rather than start
    // a process without the token that release may need. `prepare` compiled against it and needed
    // no binary; this is the real launch.
    let adapter = adapter_for_type(node.harness, node.acp_agent.as_deref())?;
    marion_harness::adapter::launchable_at(adapter.spec(), &node.release)?;
    // **§6.1 step 7's confirmation, at the instant the process exists** — §11 item 28 step 1's rule,
    // applied to the node it had left out. Written here rather than after the run returns, and
    // carrying the pid rather than an absence, because both halves are what a *second* process needs
    // to act on this node at all: `SpawnIntent` alone now means "no process exists, full stop", and
    // a `Spawned` with a pid is a signal target §6.7's kill can reach.
    //
    // The window this opens is the one §6.1 step 7 is written to have: one `write(2)` plus one
    // fsync between the process existing and the journal saying so. Today's equivalent window was
    // the root's entire turn.
    //
    // **The append is fallible and its failure is not survivable**, which is why this one record
    // does not go through `journal::record`'s never-fail-the-run policy. `Spawned` is the only
    // record carrying a pid, so losing it does not leave a stale reading of the root — it leaves a
    // live process `procid::audit`, whose scope is `node.pid.is_some()`, cannot see at all. That is
    // §11 item 30's untracked live process, and §9 criterion 3 is decided by that audit. The only
    // two states marion may leave behind are *recorded and live* or *not live*, and `spawn` cannot
    // be taken back — so the tree is killed here, the driver below reaps it, and the run fails as
    // [`RootError::UnaccountableNode`] rather than succeeding over a node nothing can name.
    let spawned = std::cell::Cell::new(false);
    let unaccountable: std::cell::Cell<Option<crate::journal::JournalError>> =
        std::cell::Cell::new(None);
    // **§6.1 step 3's probe, on the root too**, and it is the same call `run_spawn` makes for a
    // child rather than a second one: `<program> --version`, bounded, `"unknown"` on silence. It
    // used to be skipped here on the grounds that a root has no contract to carry the answer —
    // but the `Spawned` record carries it, and `marion tree` showed `unknown` beside every
    // headless root while a child of the same binary showed a measured version. Probed before
    // the launch, where the version of the process about to run can still be asked of the same
    // resolved program, and at the cost `run.rs` states: [`crate::run::harness_version`]'s bound
    // sits on the pre-launch path, inside `handler/launch.rs`'s `LAUNCH_BOUND`.
    let harness_version = crate::run::harness_version(&node.invocation.program, node.harness);
    // **§7.3.3's replay leg for a root**, alongside the journal's record of the same run and for the
    // complementary reason: the journal says a root existed and how it ended, this says what it
    // said. `None` on an open failure — a viewer may never fail a run (`events::EventSink::open`).
    let mut events = crate::events::EventSink::open(
        &node.agent_dir,
        &node.agent_id,
        node.harness,
        crate::run::init_request_id(&node.agent_id),
    )
    .map(|es| {
        for key in node.held_keys() {
            es.scrub_key(key);
        }
        for key in node.invocation.credential_values() {
            es.scrub_key(&key);
        }
        es.asked_for(node.invocation.model.as_deref());
        es.publishing_to(&node.agent_id, node.spending.clone())
            .journaling_to(&node.project, &node.agent_id)
    });
    if let Some(es) = &events {
        es.lifecycle(marion_core::event::Lifecycle::Opened);
        es.resumed_from(node.resumed_usage);
    }
    // The root's harness session, journaled on the frame that names it — what a later
    // `node/resume` hands back to the harness. Beside `events` for the same reason it is on the
    // child path: a root lost mid-run never reaches its capture.
    // A root's shape is its launch path: a pane is the pty marion owns (`Terminal`), everything
    // else is headless. Recorded on the session so a resume takes the same shape.
    let session = crate::session_watch::SessionWatch::new(
        &node.project,
        &node.agent_id,
        node.harness,
        node.path == RootPath::Terminal,
    )
    .with_profiles(&node.profiles);
    // **One attempt loop, the children's policy** (`crate::run::relaunch_on`): a headless endpoint
    // root whose provider refused, rate-limited or failed its key before any turn of it succeeded
    // is relaunched fresh on its next stated credential, on what is left of its one wall clock.
    // Each attempt is its own `Spawned`, naming the credential it ran on — by id, never the key.
    //
    // The root's own `TMPDIR`, held across every attempt and generation below and removed once the
    // last process is reaped (see [`crate::node_tmp`]). A failure to make it is a failure to
    // launch, carried into `result` rather than returned, so the outcome is journaled like any
    // other.
    let node_tmp = crate::node_tmp::NodeTmp::create(&node.agent_dir);
    let mut current = std::borrow::Cow::Borrowed(node);
    let launched_at = std::time::Instant::now();
    let launched_wall = marion_core::encoding::SystemTime(std::time::SystemTime::now());
    let whole_bound = bound;
    let result = loop {
        let node: &RootNode = &current;
        let bound = whole_bound.saturating_sub(launched_at.elapsed());
        // A `LaunchOnly` root's continuation names what its own generation held back.
        let started_held = |pid: i32, held: &marion_core::journal::ConfigHeld| {
            confirm_root_started(
                node,
                held,
                &harness_version,
                on_started,
                &spawned,
                &unaccountable,
                pid,
            )
        };
        let started = |pid: i32| started_held(pid, &node.repo_config_held);
        let tmpdir = match node_tmp.as_ref().map(crate::node_tmp::NodeTmp::path) {
            Ok(tmpdir) => tmpdir,
            Err(e) => break Err(RootError::Io(std::io::Error::new(e.kind(), e.to_string()))),
        };
        let result = match node.path {
            // The same three readers as the duplex tee, fed from the ACP driver's live line seam.
            RootPath::Acp => {
                let tee = |ev: duplex::StreamEvent<'_>| {
                    tee_root_frame(events.as_ref(), &session, watcher, ev)
                };
                launch_acp(node, tmpdir, bound, &tee, &started)
            }
            // The same tee over the app-server driver's line seam.
            RootPath::AppServer => {
                let tee = |ev: duplex::StreamEvent<'_>| {
                    tee_root_frame(events.as_ref(), &session, watcher, ev)
                };
                launch_app_server(node, tmpdir, bound, mcp_ready_timeout, &tee, &started)
            }
            // The root's frames go to **two** places now, and they are different kinds of destination:
            // `watcher` renders them for a human as they arrive and keeps nothing, `events` keeps them
            // and renders nothing. Teeing rather than choosing, because a run watched by a person must
            // still be re-attachable afterwards — and a run nobody watched must be re-attachable too.
            RootPath::Duplex => {
                let tee = |ev: duplex::StreamEvent<'_>| {
                    tee_root_frame(events.as_ref(), &session, watcher, ev)
                };
                launch_duplex(
                    node,
                    tmpdir,
                    bound,
                    mcp_ready_timeout,
                    Some(&tee as duplex::StreamSink<'_>),
                    &started,
                )
            }
            // No live seam at all on this path — `run_bounded` drains the pipe whole — so the stream is
            // recovered from the capture inside `launch_only`, where the raw stdout still exists.
            // Recovering it from `RootOutcome::transcript` out here would silently drop every non-JSON
            // line, which is the unexplained-silence failure `duplex::StreamEvent` has two variants to
            // prevent.
            RootPath::LaunchOnly => launch_only(
                node,
                tmpdir,
                bound,
                events.as_mut(),
                &started_held,
                &unaccountable,
                &session,
            ),
            // §9's M3: a node in a terminal marion owns. No stream to tee — a TUI emits bytes, not
            // frames — so `events` gets only the lifecycle bookends `launch_inner` writes itself, and
            // the byte-level record is `AgentDir::pty_cast()`.
            RootPath::Terminal => launch_terminal(node, tmpdir, bound, &started, pane),
        };
        // **Substituted for whatever the kill made the driver return.** The kill above produces a
        // signalled exit on one path and a torn stream on the other, and reporting either as itself
        // would name the symptom and bury the cause. `journal_the_roots_outcome` then journals this as
        // a `SpawnAborted` — the record for a node marion decided the fate of before it produced
        // anything — and, because `spawned` is still false, does not claim a confirmation either.
        let result = match unaccountable.take() {
            // The error's shape, never a copy of the record that would not fit: this string is
            // journaled, and pasting an over-cap record into the explanation of why it was over the cap
            // would fail the same cap twice.
            Some(why) => Err(RootError::UnaccountableNode {
                why: why.to_string(),
            }),
            None => result,
        };
        let killed = kill_requested.is_some_and(|asked| asked());
        let remaining = whole_bound.saturating_sub(launched_at.elapsed());
        let spent = events.as_ref().and_then(|es| es.spent().usage);
        let next =
            root_failure_before_a_turn(node, &result, spent, remaining, killed).and_then(|cause| {
                crate::run::relaunch_on(node.endpoint.as_ref(), &node.profiles, 0, &cause)
            });
        let Some(crate::run::Next::Credential(next)) = next else {
            break result;
        };
        // A rotation that cannot be compiled leaves the failed attempt standing, as it ended.
        let Ok(next) = rotated(node, next) else {
            break result;
        };
        if let Some(es) = &events {
            for key in next.held_keys() {
                es.scrub_key(key);
            }
            for key in next.invocation.credential_values() {
                es.scrub_key(&key);
            }
        }
        crate::run::clear_ready_marker(next.ready_file.as_deref());
        current = std::borrow::Cow::Owned(next);
    };
    let node: &RootNode = &current;
    // **The process has ended; nothing terminal is written yet** — the one instant the owner's
    // attribution can be asked and settled (`SpawnObserver::process_ended`).
    let ended_by = ended_by.and_then(|asked| asked());
    // A root has no contract (§9), so the journal's record is the one place its spend is kept.
    crate::journal::record_usage(
        &node.project,
        &node.agent_id,
        events.as_ref().map(|es| es.spent()).unwrap_or_default(),
    );
    let change = journal_the_roots_outcome(
        node,
        &result,
        spawned.get(),
        &harness_version,
        ended_by.is_some(),
    );
    // The closing bookend, from the same reading the journal's `Exited` record is written from.
    let terminal = roots_terminal_lifecycle(&result, spawned.get(), ended_by.as_ref());
    // The run's search line, from that reading too: a root that never started has no run to find.
    if let marion_core::event::Lifecycle::Exited { status, .. } = &terminal {
        let mut keys: Vec<Secret> = node.held_keys().map(Secret::new).collect();
        keys.extend(events.iter().flat_map(|es| es.scrub_keys()));
        crate::search::digest::append(
            &node.project,
            crate::search::digest::Run::of_root(crate::search::digest::RootFacts {
                agent_id: node.agent_id.clone(),
                agent_type: &node.agent_type,
                harness: node.harness.as_str(),
                model: events.as_ref().and_then(|es| es.model()),
                status: Some(*status),
                started: Some(launched_wall),
                ended: Some(marion_core::encoding::SystemTime(
                    std::time::SystemTime::now(),
                )),
                tokens: events
                    .as_ref()
                    .and_then(|es| es.spent().usage)
                    .map(|u| u.total()),
                prompt: &node.prompt,
                change: Some(&change),
            }),
            &crate::export::scrub::Scrubber::from_process(keys),
        );
    }
    if let Some(es) = &events {
        es.lifecycle(terminal);
    }
    result
}

/// **A root attempt, as the relaunch policy reads it** (`crate::run::relaunch_on`): the cause it
/// failed on, from the one classifier — or `None` where it stands as it ended.
///
/// A candidate is a root that can rotate at all ([`RootNode::rotation`]) whose process ended on
/// its own with wall clock left and no kill asked for, failed (a nonzero exit or a stream that
/// says so), and shows no sign that any turn succeeded: no marion call, no token spent, and
/// nothing git saw change in its directory.
fn root_failure_before_a_turn(
    node: &RootNode,
    result: &Result<RootOutcome, RootError>,
    spent: Option<marion_core::contract::TokenUsage>,
    remaining: StdDuration,
    killed: bool,
) -> Option<marion_core::contract::FailureCause> {
    node.rotation.as_ref()?;
    if killed || remaining.is_zero() || spent.is_some_and(|u| u.total() > 0) {
        return None;
    }
    let (failed, called, (said, stdout)) = match result {
        Ok(o) if !o.timed_out => (
            o.exit_code != Some(0) || o.failure.is_some(),
            !o.marion_calls.is_empty(),
            what_the_root_said(o),
        ),
        // A `LaunchOnly` root's post-hoc refusal for never reaching marion's bridge: not one marion
        // call, and the harness's own words — its stream's failure and its stderr — in the error.
        Err(e @ RootError::BridgeNeverReached { .. }) => {
            (true, false, (e.to_string(), String::new()))
        }
        _ => return None,
    };
    if !failed || called {
        return None;
    }
    if let RootDelta::Observed { changed_paths, .. } =
        observe_the_roots_change(node).working_tree_delta
        && !changed_paths.is_empty()
    {
        return None;
    }
    let adapter = adapter_for_type(node.harness, node.acp_agent.as_deref()).ok()?;
    adapter
        .failure_cause(&said, &stdout, crate::run::billing(node.endpoint.as_ref()))
        .map(|c| crate::run::scrubbed(c, node.endpoint.as_ref()))
}

/// What a root said about how it ended, as the one classifier reads it: its stderr with its
/// stream's own failure claim, and its stream's frames.
fn what_the_root_said(o: &RootOutcome) -> (String, String) {
    (
        format!("{}\n{}", o.stderr, o.failure.as_deref().unwrap_or_default()),
        o.transcript
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// **Why a root that did not end well failed**, by the one classifier — what a child's contract
/// keeps as its `failure_cause` (`run::attempt_cause`). A root has no contract, so its journal's
/// exit description leads with it, where `marion ls <id>` and a watcher read it.
fn roots_failure_cause(node: &RootNode, o: &RootOutcome) -> Option<FailureCause> {
    let (said, stdout) = what_the_root_said(o);
    let adapter = adapter_for_type(node.harness, node.acp_agent.as_deref()).ok()?;
    adapter
        .failure_cause(&said, &stdout, crate::run::billing(node.endpoint.as_ref()))
        .map(|c| crate::run::scrubbed(c, node.endpoint.as_ref()))
}

/// **The same root on its next credential**: the launch from before any endpoint was applied,
/// pointed at `next` (through a fresh gateway where its route is translated), its documents
/// written again and its invocation compiled again — everything else the node's own, its identity
/// included.
/// **A continuation generation's launch**: the root's relaunch resumed under `resume` with
/// `message` as its prompt, its trust asked again of the checkout, which the generation before
/// could write.
fn continuation_spec(
    node: &RootNode,
    relaunch: &RootRelaunch,
    resume: String,
    message: &crate::inbox::Message,
) -> (LaunchSpec, marion_core::journal::ConfigHeld) {
    node.trust.applied(LaunchSpec {
        resume: Some(resume),
        prompt: crate::inbox::render(message),
        ..relaunch.launch.clone()
    })
}

fn rotated(node: &RootNode, next: crate::endpoint::Endpoint) -> Result<RootNode, RootError> {
    let r = node
        .rotation
        .as_ref()
        .ok_or(RootError::UnsupportedRootSurface(node.harness))?;
    let adapter = adapter_for_type(node.harness, node.acp_agent.as_deref())?;
    let gateway = crate::endpoint::open(&next)?.map(std::sync::Arc::new);
    // The process it replaces ran in the checkout: its trust is asked again.
    let (mut launch, repo_config_held) = node.trust.applied(r.launch.clone());
    crate::endpoint::apply(&mut launch, &next, gateway.as_deref());
    crate::run::write_config_documents(
        &launch.config_dir,
        adapter.launch_documents(&launch, &r.ctx)?,
    )?;
    let invocation = compile_root(adapter.as_ref(), false, &launch, &r.ctx)?;
    Ok(RootNode {
        invocation,
        relaunch: node.relaunch.as_ref().map(|rl| RootRelaunch {
            launch: launch.clone(),
            ctx: rl.ctx.clone(),
        }),
        endpoint: Some(next),
        gateway,
        repo_config_held,
        ..node.clone()
    })
}

/// `launch_inner`'s `on_started` hook: `Spawned { pid: Some(_) }` through the fallible barrier,
/// then the owner — or the tree killed and the run marked unaccountable.
///
/// The owner is told **after** the record is durable-ordered, so a supervisor that answers its
/// caller on this hook is making a claim the journal already backs. On the failure arm it is
/// deliberately not told at all: the claim would not be backed, and there is about to be no
/// process to make it about.
fn confirm_root_started(
    node: &RootNode,
    held: &marion_core::journal::ConfigHeld,
    harness_version: &str,
    on_started: Option<&dyn Fn(i32)>,
    spawned: &std::cell::Cell<bool>,
    unaccountable: &std::cell::Cell<Option<crate::journal::JournalError>>,
    pid: i32,
) {
    match crate::journal::confirm_spawned(
        &node.project,
        spawned_record(node, held, harness_version, Some(pid)),
    ) {
        Ok(_) => {
            spawned.set(true);
            if let Some(hook) = on_started {
                hook(pid);
            }
        }
        Err(e) => {
            // The whole tree, not the pid alone: a root is a group leader and may already have
            // descendants, and they are as unnameable as it is. Not `_and_wait` — the driver in
            // `launch_inner` is already waiting on this exact child.
            crate::kill::kill_process_tree(pid);
            unaccountable.set(Some(e));
        }
    }
}

/// One duplex frame to its three readers, in order: the event file keeps it, the session watch
/// reads the session id off it, and the watcher renders it for a human and keeps nothing.
fn tee_root_frame(
    events: Option<&crate::events::EventSink>,
    session: &crate::session_watch::SessionWatch<'_>,
    watcher: Option<duplex::StreamSink<'_>>,
    ev: duplex::StreamEvent<'_>,
) {
    if let Some(es) = events {
        es.record(ev);
    }
    session.observe_event(ev);
    if let Some(w) = watcher {
        w(ev);
    }
}

/// §6.1 step 7's second half and the node's terminal transition, for a root.
///
/// **Both are written after the run returns, and the ordering is honest rather than convenient.**
/// A root's process is started and reaped inside a single blocking call — `run_bounded` on the
/// `LaunchOnly` path, `duplex::run_duplex` on the other — so the first instant at which marion can
/// truthfully say *"the process exists"* and the instant it says *"it exited"* are the same
/// instant. Writing `Spawned` **before** the call would be a confirmation of something that had
/// not happened, which is exactly the claim §6.1's intent-then-confirm split exists to keep marion
/// from making; and the alternative reading — a crash mid-run leaves the intent unconfirmed — is
/// the *right* one, because that is a node whose fate marion genuinely does not know (§7.2).
///
/// Every failure of `launch` is recorded too, and none of them is left as silence: §7.2 is emphatic
/// that a node marion decided the fate of must never be mistaken for one marion *lost*.
///
/// **"Every exit path" below means every path on which this function is called — that is, every way
/// `launch_watched` can *return*.** It does not and cannot mean every way a run can end. If marion
/// itself panics, is SIGKILLed or loses power while the root is running, nothing here executes and
/// there is no change record, because there is no post-snapshot: the tree was never read a second
/// time. That window is covered by a different record and not by a stronger claim about this one —
/// `RecordKind::RootGrantDecided`, written in `prepare` before the process starts, which leaves the
/// grant and the pre-tree oid on disk so a crashed run is evidence rather than silence. The old
/// sentence said "survives every exit path" flatly, and a reader who took it at face value would
/// have concluded the crash case was covered when it was the one case it was not.
/// **A root's terminal transition, derived once.**
///
/// Extracted so the journal's `Exited` record and `events.jsonl`'s closing bookend read the *same*
/// derivation rather than each computing it. `run_spawn` gets this for free by reading both off the
/// contract's `completion`, and states the reason there: two derivations of one status are two
/// chances to disagree about the same run. A root has no contract, so the shared source has to be a
/// function.
///
/// §6.7's derivation, applied to a node that has no contract to record it in. `Unreported` is
/// deliberately absent: it means *no `report` arrived*, and §9 says a root **cannot `report`** at
/// all, so spending that status here would make every root look like a child that stayed silent. A
/// timeout outranks everything for the same reason it does in `build_contract` — it is marion's own
/// attributed kill.
fn roots_exit(outcome: &RootOutcome) -> (ExitStatus, ProcessExit) {
    if let Some(why) = &outcome.ended {
        let exit = ProcessExit {
            code: outcome.exit_code,
            signal: None,
            description: why.clone(),
        };
        return (ExitStatus::Failed, exit);
    }
    let status = if outcome.timed_out {
        ExitStatus::TimedOut
    } else if outcome.failure.is_some() || outcome.exit_code.unwrap_or(0) != 0 {
        ExitStatus::Failed
    } else {
        ExitStatus::Ok
    };
    let description = if outcome.timed_out {
        "the root exceeded marion's bound and its process group was killed".to_string()
    } else {
        match outcome.exit_code {
            Some(code) => format!("root exited with code {code}"),
            None => "root exit status was unavailable".to_string(),
        }
    };
    let description = match &outcome.failure {
        Some(f) => format!("{description}; the root's stream reported: {f}"),
        None => description,
    };
    let description = match outcome.bridge_unused && status == ExitStatus::Ok {
        true => format!("{description}; {ANSWERED_WITHOUT_DELEGATING}"),
        false => description,
    };
    (
        status,
        ProcessExit {
            code: outcome.exit_code,
            // `run_bounded` reports one, but a root's outcome does not carry it: `RootOutcome` is
            // the shared shape of both paths and the duplex driver has none. Left absent rather
            // than guessed at — §6.7's description carries what marion actually observed.
            signal: None,
            description,
        },
    )
}

/// The `ProcessExit` both records of a refused run that **happened** carry ([`refused_after_running`]).
///
/// **The description is marion's own sentence, not a summary of it** — and since §11 item 28 step 6
/// that is load-bearing rather than tidy. The refusal names the harness, how many frames the root
/// emitted, the exit code it claimed and whatever the stream said about the failure; a `marion run`
/// that drove the root in-process printed all of it from the `RootError` in its hand, and a client
/// watching over the socket has only this field. A fixed string here is the difference between
/// *"opencode: the root never reached marion's bridge … child exit Some(1)"* and a run that failed
/// for no stated reason — which is the same silence §6.1 step 8 exists to refuse.
///
/// One function, so the journal's `Exited` and `events.jsonl`'s closing bookend cannot come to
/// describe one refusal two ways.
fn refused_run_exit(e: &RootError) -> ProcessExit {
    let code = match e {
        RootError::BridgeNeverReached { exit, .. } | RootError::NoVerbAnswered { exit, .. } => {
            *exit
        }
        _ => None,
    };
    ProcessExit {
        code,
        signal: None,
        description: e.to_string(),
    }
}

/// **Whether a root that ended in `e` ran**, and so ends in `Exited` rather than `SpawnAborted`.
///
/// A node past `Spawned` had a process, and §7.2 reserves `SpawnAborted` for a node marion decided
/// the fate of before it produced anything. Measured live (2026-09-22): a `NoVerbAnswered` root was
/// journalled `Spawned`, `Running`, then `SpawnAborted`; replay held it non-terminal, the
/// supervisor stayed resident on a node with no process, and `marion run` told the operator it was
/// "unattended at a permission gate". The two §6.1 step 8 refusals are post-run readings too, so
/// they count as having run even if the hook's confirmation was never observed.
fn refused_after_running(e: &RootError, spawned: bool) -> bool {
    spawned
        || matches!(
            e,
            RootError::BridgeNeverReached { .. } | RootError::NoVerbAnswered { .. }
        )
}

/// **§6.7's reading of a root marion ended for `by`** — an operator's kill or cancel, a budget, a
/// workflow's cancel: `Cancelled`, whatever the run would otherwise have been read as — the
/// precedence a timeout has in [`roots_exit`], because both are marion's own attributed act. The
/// description names who it was ended for, then keeps what marion observed of the process.
///
/// Only the stream's bookend is written from this: the journal's terminal record for such a root
/// is the killer's `KillConfirmed`, which folds to the same `Exited(Cancelled)`.
fn cancelled_exit(exit: ProcessExit, by: &CancelBy) -> (ExitStatus, ProcessExit) {
    (
        ExitStatus::Cancelled,
        ProcessExit {
            description: crate::run::ended_on_cancel("root", by, &exit.description),
            ..exit
        },
    )
}

/// The closing bookend for `events.jsonl`, mirroring [`journal_the_roots_outcome`]'s three arms so
/// the two records of one run never disagree about which of them happened.
fn roots_terminal_lifecycle(
    result: &Result<RootOutcome, RootError>,
    spawned: bool,
    ended_by: Option<&CancelBy>,
) -> marion_core::event::Lifecycle {
    use marion_core::event::Lifecycle;
    let exited = |status: ExitStatus, exit: ProcessExit| {
        let (status, exit) = match ended_by {
            Some(by) => cancelled_exit(exit, by),
            None => (status, exit),
        };
        Lifecycle::Exited { status, exit }
    };
    match result {
        Ok(o) => {
            let (status, exit) = roots_exit(o);
            exited(status, exit)
        }
        // The run happened and marion refused the *result*, so this is an exit — the same reading
        // the journal takes of it.
        Err(e) if refused_after_running(e, spawned) => {
            exited(ExitStatus::Failed, refused_run_exit(e))
        }
        Err(e) => Lifecycle::Aborted {
            reason: e.to_string(),
        },
    }
}

/// `spawned` is whether [`launch_inner`]'s hook already journaled the confirmation. See
/// [`spawned_record`]: after §11 item 28 step 6 that is the ordinary path and this function writes
/// no `Spawned` at all, which is the whole point — the record now names the instant the process
/// existed rather than the instant it stopped existing.
///
/// `ended_by_kill` writes no `Exited` on either exit arm: the root's terminal record is the kill's
/// `KillConfirmed` (see [`cancelled_exit`]), and a second one would fold in over it.
fn journal_the_roots_outcome(
    node: &RootNode,
    result: &Result<RootOutcome, RootError>,
    spawned: bool,
    harness_version: &str,
    ended_by_kill: bool,
) -> RootChange {
    // A confirmation for a process whose existence this function is only *inferring*, and only when
    // nothing observed it directly. Unreachable through either driver today — both call the hook
    // between `spawn()` and the first byte — and kept as an absence rather than an `unreachable!()`
    // because the thing it would be asserting is exactly the thing that must not fail silently: a
    // run that reached a terminal reading with no `Spawned` behind it would replay as a node whose
    // intent was never resolved (§7.2), which is the reading reserved for a node marion *lost*.
    let confirm = |node: &RootNode| {
        if !spawned {
            crate::journal::record(
                &node.project,
                RecordKind::Spawned(spawned_record(
                    node,
                    &node.repo_config_held,
                    harness_version,
                    None,
                )),
            );
        }
    };
    // **First, and before the match on `result`** — §9's change record is written on every path
    // that reaches this function, which is every path `launch_watched` returns on. (A crash inside
    // the run reaches nothing here; see this function's doc comment for what covers that instead.)
    //
    // The record derives from the filesystem at two instants, not from the stream, so it does not
    // inherit the visibility asymmetry `RootOutcome::marion_calls` exists to paper over: a duplex
    // root and a `LaunchOnly` one produce the same shape of record, which is the point. Putting
    // this on the `Ok` arm would lose it for exactly the runs that need it most — a `LaunchOnly`
    // root killed on the wall-clock bound (`launch_only`), and a root refused as
    // `BridgeNeverReached` below, both of which are runs where a write already happened and marion
    // is about to say the run failed.
    let change = record_the_roots_change(node);
    let outcome = match result {
        Ok(o) => o,
        // The run happened, the process exited, and marion refused the *result* — so this is an
        // exit, not an abandonment. See [`refused_after_running`].
        Err(e) if refused_after_running(e, spawned) => {
            confirm(node);
            if !ended_by_kill {
                crate::journal::record(
                    &node.project,
                    RecordKind::Exited(Exited {
                        agent_id: node.agent_id.clone(),
                        status: ExitStatus::Failed,
                        exit: refused_run_exit(e),
                    }),
                );
            }
            return change;
        }
        Err(e) => {
            crate::journal::record(
                &node.project,
                RecordKind::SpawnAborted(SpawnAborted {
                    agent_id: node.agent_id.clone(),
                    // marion's own explanation, which is what these errors already are — never
                    // derived from an exit code.
                    reason: e.to_string(),
                }),
            );
            return change;
        }
    };
    confirm(node);
    // §6.7's status derivation, read onto a node that has no contract to record it in.
    // `Unreported` is deliberately absent: it means *no `report` arrived*, and §9 says a root
    // **cannot `report`** at all — spending that status on a root would make every root look like
    // a child that stayed silent. A timeout outranks everything for the same reason it does in
    // `build_contract`: it is marion's own attributed kill.
    if !ended_by_kill {
        let (status, mut exit) = roots_exit(outcome);
        if status != ExitStatus::Ok
            && let Some(cause) = roots_failure_cause(node, outcome)
        {
            // The cause carries a line of the harness's stderr: one line, no control byte, no key.
            let key = node.endpoint.as_ref().and_then(|e| e.key.clone());
            let words = crate::export::scrub::Scrubber::from_process(key).one_line(&cause.words());
            exit.description = format!("{words}; {}", exit.description);
        }
        crate::journal::record(
            &node.project,
            RecordKind::Exited(Exited {
                agent_id: node.agent_id.clone(),
                status,
                exit,
            }),
        );
    }
    // Every permission marion refused, in the journal rather than in a contract — §9 says so in as
    // many words, *because* the node it happens to may be a root and a root has no contract. The
    // emitter is shared with the **child** path (`run::run_spawn`), which used to discard its
    // denials outright; see `journal::record_permission_denials` for why the journal stays the one
    // destination even for a node that does have a contract.
    crate::journal::record_permission_denials(
        &node.project,
        &node.agent_id,
        &outcome.denied_permissions,
        // **One sentence for two routes to the same denial**, because `denied_permissions` carries
        // tool names and not reasons: an ask nobody can answer is denied because marion has nobody
        // to ask (§9), while one §5.4 decides — a root's `report` — is denied by that rule
        // (`duplex::decided_permission`). Both are denied the moment they arrive. The per-ask
        // sentence is not lost: it is written to the node itself as the denial's `message`, and a
        // root's transcript is what `marion run` prints.
        "denied: no one is attached to approve it, or a marion rule denies it",
    );
    change
}

/// §9's change record, written: the sidecar first, then the journal's pointer at it.
///
/// **The order is load-bearing and the failure is not silent.** `RootChanged` carries counts whose
/// authority rests on `<agent-dir>/root-change.json` being there — that is the whole
/// `ContractPersisted` shape. So if the file cannot be written, the journal is told marion could
/// not see, rather than being handed counts with nothing behind them. A record pointing at a file
/// that does not exist is a *worse* artifact than an honest `Failed`.
fn record_the_roots_change(node: &RootNode) -> RootChange {
    let change = observe_the_roots_change(node);
    let record = match serde_json::to_vec_pretty(&change)
        .map_err(|e| e.to_string())
        .and_then(|bytes| {
            crate::agent_fs::AgentFs::open(node.agent_dir.path())
                .and_then(|dir| dir.replace(&node.agent_dir.root_change(), &bytes))
                .map_err(|e| e.to_string())
        }) {
        Ok(()) => change.record(),
        Err(e) => {
            let path = node.agent_dir.root_change();
            eprintln!("marion: writing {}: {e}", path.display());
            RootChanged {
                agent_id: node.agent_id.clone(),
                base_commit: change.base_commit.clone(),
                head_at_exit: change.head_at_exit.clone(),
                observation: RootObservation::Failed {
                    reason: Reason::new(format!(
                        "the delta was measured and {} could not be written: {e}",
                        path.display()
                    )),
                },
            }
        }
    };
    crate::journal::record(&node.project, RecordKind::RootChanged(record));
    change
}

/// Take the second snapshot and assemble what the two say.
///
/// **The subject is `invocation.cwd`, the directory the process actually had** — not `RootSpec::repo`
/// re-read from somewhere. They are the same value by construction, and reading the compiled one
/// keeps them one value: a record measuring a directory the root did not run in would be the same
/// class of lie as `TaskContract.child.harness` sourced from the request rather than the adapter.
///
/// Nothing here reads `RootOutcome::transcript` or `marion_calls`. §6.7 is explicit that a stream's
/// `locations` are **corroboration and never a source**, and a root would be the one place that
/// rule got quietly inverted.
fn observe_the_roots_change(node: &RootNode) -> RootChange {
    let repo = &node.invocation.cwd;
    let (snapshot, base_commit, pre_tree) = match &node.change_base {
        RootChangeBase::Taken {
            snapshot,
            base_commit,
            pre_tree,
        } => (snapshot, base_commit.clone(), pre_tree.clone()),
        // marion never got a base point. `Failed` and not `NotAttempted`: it tried and could not
        // see. The two are kept apart deliberately — see the arm below and `RootChangeBase`.
        RootChangeBase::Unavailable { reason } => {
            return RootChange {
                agent_id: node.agent_id.clone(),
                base_commit: None,
                head_at_exit: None,
                scope: node.scope.clone(),
                working_tree_delta: RootDelta::Failed {
                    reason: Reason::new(reason),
                },
            };
        }
        // marion did not look, and the record says which decision that was. This is the variant
        // `RootDelta::NotAttempted` was written for: *the journal is silent* / *marion did not
        // look, here is why* / *marion looked and nothing changed* are three distinct readings, and
        // that triple is the whole deliverable of the change record (§9).
        RootChangeBase::NotAttempted { reason } => {
            return RootChange {
                agent_id: node.agent_id.clone(),
                base_commit: None,
                head_at_exit: None,
                scope: node.scope.clone(),
                working_tree_delta: RootDelta::NotAttempted {
                    reason: Reason::new(reason),
                },
            };
        }
    };
    let head_at_exit = snapshot.head(repo);
    let (scope, delta) = match observe(node, snapshot, repo, &pre_tree) {
        Ok(v) => v,
        Err(e) => (
            node.scope.clone(),
            RootDelta::Failed {
                reason: Reason::new(format!("snapshotting the working tree at exit: {e}")),
            },
        ),
    };
    // Both snapshots are taken; the copied index has nothing left to carry.
    snapshot.release();
    RootChange {
        agent_id: node.agent_id.clone(),
        base_commit,
        head_at_exit,
        scope,
        working_tree_delta: delta,
    }
}

/// The measurement itself, as one fallible expression so a partial reading is impossible: either
/// every term of the delta was derived from the same pair of trees, or there is no delta at all.
fn observe(
    node: &RootNode,
    snapshot: &crate::spawn::TreeSnapshot,
    repo: &std::path::Path,
    pre_tree: &Oid,
) -> Result<(RootScope, RootDelta), SpawnError> {
    let post_tree = snapshot.take(repo)?;
    let changed_paths = snapshot.changed_paths(repo, pre_tree, &post_tree)?;
    // Against `base_commit`, which is what that field is *for*. Absent where there is no commit to
    // measure from — an empty list, not a failure, because "no commits yet" is a normal repository.
    let pre_dirty_paths = match &node.change_base {
        RootChangeBase::Taken {
            base_commit: Some(b),
            ..
        } => snapshot.changed_paths(repo, b, pre_tree)?,
        _ => Vec::new(),
    };
    let (scope, scope_violations) = judge_scope(&node.scope, &changed_paths);
    let patch = snapshot.diff(repo, pre_tree, &post_tree)?;
    // **Not `?`.** Every term above is part of the delta, and a delta assembled from two different
    // pairs of trees would be a lie — hence one fallible expression. This is not part of the delta:
    // it is a statement about how much the delta could not see, and losing it must not turn a
    // measured run into `Failed`. `None` says the count was not obtained, which is a weaker record
    // than `Some(0)` and a truthful one; `Some(0)` obtained by swallowing an error would be the
    // strongest claim in this record made by accident.
    let ignored_not_measured = snapshot.ignored_entries(repo).ok();
    Ok((
        scope,
        RootDelta::Observed {
            pre_tree: pre_tree.clone(),
            post_tree,
            changed_paths,
            pre_dirty_paths,
            scope_violations,
            // **`Some("")` for an empty patch, never `None`.** `run_spawn` used to drop an empty
            // diff, and `worktree_reap.rs` pins what that cost: a contract carrying `changed_paths`
            // with no bytes anywhere behind them. Here an empty patch is a *measurement* — the
            // trees were identical — and the sidecar is authoritative, so it is stored complete
            // and uncapped. `Capped` is the type only so a reader never has to guess whether it is.
            diff: Some(Capped::whole(patch)),
            ignored_not_measured,
        },
    ))
}

/// §5.4's detective check, asked with **one** list.
///
/// `Scope::new(ceiling, ceiling)` and not `Scope::new(ceiling, &["**"])`: the conjunction of a list
/// with itself is that list, so this puts the one-list question to the two-list API without
/// inventing a second author. `["**"]` in the request slot would be a *fabricated* request — the
/// exact thing `RootScope::CeilingOnly` exists to make unsayable in the record.
///
/// A ceiling that will not compile yields `NotEnforced` with globset's own words. Never an empty
/// violation list beside a `CeilingOnly` claim, which would read as "checked, nothing wrong".
fn judge_scope(scope: &RootScope, changed: &[PathBuf]) -> (RootScope, Vec<PathBuf>) {
    let RootScope::CeilingOnly { ceiling } = scope else {
        return (scope.clone(), Vec::new());
    };
    match marion_core::scope::Scope::new(ceiling, ceiling) {
        Ok(s) => (scope.clone(), s.violations(changed)),
        Err(e) => (
            RootScope::NotEnforced {
                reason: Reason::new(format!(
                    "the agent type's scope ceiling does not compile: {e}"
                )),
            },
            Vec::new(),
        ),
    }
}

/// §6.1 step 7's confirmation for a root. `harness_version` and `model` are resolved by *launching*
/// (§3.2), which is why they are here and not on the intent.
///
/// **`pid` is `Some` on every path a process took**, since §11 item 28 step 6. It used to be `None`
/// with the reason *"marion drives the root through a helper that owns the child and does not
/// surface one"* — true when `marion run` held the whole turn in one blocking call, and false the
/// moment the supervisor started owning roots: there is now a second process that can act on this
/// number, and §6.7's kill needs a signal target. It is still not an *identity* — a bare pid does
/// not distinguish a survivor from a recycled number, which is `restart.rs`'s standing reason for
/// refusing §7.2's probe branch, and step 6 does not change that.
///
/// `None` is left constructible for the one case where it is the honest answer: a terminal reading
/// reached without the launch hook ever firing, i.e. a process whose existence is inferred rather
/// than observed. See [`journal_the_roots_outcome`].
///
/// **`harness_version` is what `launch_inner`'s probe of the root's own program answered** —
/// [`crate::run::harness_version`], the same `<program> --version` a child gets, asked once before
/// the launch and carried to both call sites so the confirmation and the no-process fallback
/// cannot name two versions of one node. It used to be `"unknown"` on every root, on the grounds
/// that a root has no contract to need it and the probe would be an extra process execution per
/// `marion run`; the tree then said `unknown` beside every headless root for its whole life while
/// a child of the same binary showed a measured version. The extra execution is real and stated:
/// a fake harness on `PATH` is invoked once with `--version` before its run, so a stub that
/// records or parks on every invocation has to answer that argv first (`launch_only_root.rs`'s
/// `stub_harness` does).
fn spawned_record(
    node: &RootNode,
    held: &marion_core::journal::ConfigHeld,
    harness_version: &str,
    pid: Option<i32>,
) -> Spawned {
    Spawned {
        repo_config_held: held.clone(),
        agent_id: node.agent_id.clone(),
        harness_version: harness_version.to_string(),
        // The **compiled** invocation's model, for §6.7's reason: what went on the wire, not what
        // was asked for. `None` on codex, whose `exec` surface takes no model argument at all.
        model: node.invocation.model.clone(),
        pid,
        // **Derived from `pid` here rather than passed in, so the two cannot disagree.**
        //
        // Both call sites are covered by construction: `launch_inner`'s `on_started` hook passes a
        // real pid and gets an identity, and the no-process fallback passes `None` and gets `None`.
        // Deriving it at the one place the pid is turned into a record is what stops a future third
        // call site from recording a signal target with no identity beside it — which is exactly
        // what this path did until the criterion-3 measurement caught it.
        //
        // The read is only sound at `on_started`, while marion still holds the `Child`: a pid read
        // later may already belong to someone else, and a reaped pid stops resolving at all
        // (measured). That is where the hook fires, so that is where this runs.
        start_id: pid.and_then(|p| match crate::procid::read(p) {
            crate::procid::Read::Id(id) => Some(id),
            // The process was spawned moments ago and marion holds it, so neither should be
            // reachable — and a wrong identity would be far worse than a missing one, which
            // resolves to an honest `cannot-tell`.
            crate::procid::Read::NoSuchProcess | crate::procid::Read::Unavailable(_) => None,
        }),
        provider: node.endpoint.as_ref().map(|e| e.provider.clone()),
        route: node.endpoint.as_ref().map(|e| e.route.as_str().to_string()),
        credential: node.endpoint.as_ref().map(|e| e.credential.to_string()),
    }
}

/// The `LaunchOnly` root: spawn with the prompt already in argv, read the stream, assert post hoc
/// that it reached marion's bridge (§6.1 step 8).
///
/// **The bounded run and the kill are [`run_bounded`]'s, not a second copy.** It already does every
/// part of what a root needs — a session and group of its own, `stdin(Stdio::null())`, piped stdout/stderr with
/// bounded drains, and §9's two-step group kill whose ordering is load-bearing (enumerate the
/// descendants' distinct pgids *first*, because once the parent dies its descendants reparent to
/// pid 1 and no `ps` walk recovers them). A second implementation of that kill is exactly the drift
/// §9 warns about, so there is one.
///
/// stdin is `null` rather than a pty for two independent reasons: §5.2 says marion **MUST NOT**
/// give a headless node a pty on stdin, and on this surface there is nothing to write to it.
///
/// [`run_bounded`]: crate::run::run_bounded
fn launch_only(
    node: &RootNode,
    tmpdir: &Path,
    bound: StdDuration,
    mut events: Option<&mut crate::events::EventSink>,
    on_started: &dyn Fn(i32, &marion_core::journal::ConfigHeld),
    unaccountable: &std::cell::Cell<Option<crate::journal::JournalError>>,
    session: &crate::session_watch::SessionWatch<'_>,
) -> Result<RootOutcome, RootError> {
    let adapter = adapter_for(node.harness)?;
    let deadline = std::time::Instant::now() + bound;
    // **The root's inbox, on the continuation lane** (`crate::continuation`): attached before the
    // first launch, so a message queued while it runs is waiting at its stop.
    let turns = node
        .relaunch
        .as_ref()
        .and(node.turns.as_ref())
        .map(|feed| crate::continuation::Turns::attach(feed.clone()));
    let mut outcome = launch_only_generation(
        node,
        &node.invocation,
        tmpdir,
        bound,
        events.as_deref_mut(),
        &|pid| on_started(pid, &node.repo_config_held),
        session,
        adapter.as_ref(),
    )?;
    // **Every stop is a turn boundary.** A root has no §7.6 gate of its own (it has no contract
    // to hold), so its only hold is the inbox's: while a background child's end is owed it waits
    // for it on its own clock, and a message waiting or arriving is its next generation — the same
    // launch resumed under the session its stream named, with the message as the prompt.
    let mut generation = 1u32;
    loop {
        let stop = crate::spawn::ChildOutcome {
            exit_code: outcome.exit_code,
            timed_out: outcome.timed_out,
            failure: outcome.failure.clone(),
            ..Default::default()
        };
        let mut gate =
            |_: &crate::spawn::ChildOutcome,
             _: &mut crate::descendant_gate::Pause<'_, crate::inbox::Message>| {
                crate::descendant_gate::Waited::Settled(crate::descendant_gate::Gated::default())
            };
        let (message, resume) = match crate::continuation::boundary(
            turns.as_ref(),
            &stop,
            // A root never reports (§9), so it is never asked to.
            false,
            session.session().as_deref(),
            deadline,
            &mut gate,
        ) {
            crate::continuation::Turn::Last(_) => break,
            crate::continuation::Turn::Next { message, session } => (message, session),
        };
        let (Some(turns), Some(relaunch)) = (turns.as_ref(), node.relaunch.as_ref()) else {
            unreachable!("a next turn is only ever taken from a LaunchOnly root's inbox")
        };
        generation += 1;
        let via = format!("continuation:gen{generation}");
        let (launch, held) = continuation_spec(node, relaunch, resume, &message);
        let inv = adapter
            .launch_documents(&launch, &relaunch.ctx)
            .map_err(RootError::from)
            .and_then(|files| {
                crate::run::write_config_documents(&launch.config_dir, files)
                    .map_err(RootError::from)
            })
            .and_then(|_| compile_root(adapter.as_ref(), false, &launch, &relaunch.ctx));
        let inv = match inv {
            Ok(inv) => inv,
            Err(e) => {
                turns.dropped(
                    &message.id,
                    &format!("the continuation that would carry it could not be compiled: {e}"),
                );
                continue;
            }
        };
        // Delivered at the instant the process that carries it exists and is journaled — the
        // generation's own `Spawned`, through the first generation's confirmation.
        let carried = std::cell::Cell::new(false);
        let started = |pid: i32| {
            on_started(pid, &held);
            let failed = unaccountable.take();
            if failed.is_none() {
                turns.delivered(&message.id, &via);
                carried.set(true);
            }
            unaccountable.set(failed);
        };
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let next = launch_only_generation(
            node,
            &inv,
            tmpdir,
            left,
            events.as_deref_mut(),
            &started,
            session,
            adapter.as_ref(),
        );
        match next {
            Ok(later) => outcome = fold_generations(outcome, later),
            Err(e) if !carried.get() => turns.dropped(
                &message.id,
                &format!("the continuation that would carry it did not start: {e}"),
            ),
            Err(e) => return Err(e),
        }
        // A generation marion could not journal is killed; `launch_inner` reports it as such.
        if !carried.get() && unaccountable_is_set(unaccountable) {
            turns.dropped(
                &message.id,
                "the continuation's process could not be journaled",
            );
            break;
        }
    }
    // Evaluated **after** the transcript is assembled and before anything is returned, so the
    // refusal is the run's outcome rather than a warning printed beside a success — over every
    // generation's calls, since a resumed turn need not call marion again.
    //
    // A root marion killed on its own bound also reached no bridge, trivially — but "it never got
    // marion's tools" is the wrong diagnosis for it, and the expiry is the one marion observed. So
    // the expiry wins the report, exactly as §6.7's status derivation lets `TimedOut` outrank every
    // other claim about the same run.
    if !outcome.timed_out {
        let delegated = started_a_child(node);
        assert_the_root_delegated(node.harness, &outcome, delegated)?;
        outcome.bridge_unused = !delegated && outcome.marion_calls.is_empty();
    }
    Ok(outcome)
}

fn unaccountable_is_set(cell: &std::cell::Cell<Option<crate::journal::JournalError>>) -> bool {
    let failed = cell.take();
    let set = failed.is_some();
    cell.set(failed);
    set
}

/// **A root's outcome after one more generation**: the process facts (exit, expiry, the stream's
/// failure claim) are the last generation's, and what was said and called accumulates in order.
fn fold_generations(earlier: RootOutcome, later: RootOutcome) -> RootOutcome {
    let mut transcript = earlier.transcript;
    transcript.extend(later.transcript);
    let mut marion_calls = earlier.marion_calls;
    marion_calls.extend(later.marion_calls);
    let mut denied_permissions = earlier.denied_permissions;
    denied_permissions.extend(later.denied_permissions);
    RootOutcome {
        exit_code: later.exit_code,
        transcript,
        stderr: match (earlier.stderr.is_empty(), later.stderr.is_empty()) {
            (_, true) => earlier.stderr,
            (true, false) => later.stderr,
            (false, false) => format!("{}\n{}", earlier.stderr, later.stderr),
        },
        denied_permissions,
        marion_calls,
        timed_out: later.timed_out,
        failure: later.failure,
        bridge_unused: false,
        ended: None,
    }
}

/// One process of a `LaunchOnly` root: `inv` run under `bound`, its stream watched for the session
/// and recorded whole, read into an outcome.
// Eight: the node's temp dir joined the seven. It stays a parameter rather than being re-derived
// from `node`, so every root launcher takes it from the one guard `launch_inner` holds.
#[allow(clippy::too_many_arguments)]
fn launch_only_generation(
    node: &RootNode,
    inv: &Invocation,
    tmpdir: &Path,
    bound: StdDuration,
    events: Option<&mut crate::events::EventSink>,
    on_started: &dyn Fn(i32),
    session: &crate::session_watch::SessionWatch<'_>,
    adapter: &dyn HarnessAdapter,
) -> Result<RootOutcome, RootError> {
    let mut cmd = inv.command(tmpdir);
    let redact = |text: &str| {
        node.held_keys()
            .fold(text.to_string(), |t, k| crate::endpoint::redact(&t, k))
    };
    // The one live seam this path has, with two readers: the session watch reads the session off
    // the first frame, and `events` keeps every line **as it lands**, so a running root's
    // `events.jsonl` already says what it has done — the home screen's stream and `status`'s peek
    // read it — exactly as a `LaunchOnly` child's does. Every stdout line is recorded, JSON or not
    // (S12 measured gemini interleaving `[STARTUP] Phase 1` on stdout; dropping those would render
    // a root that printed a stack trace as an unexplained silence), and an endpoint node's key is
    // scrubbed from each line by the sink itself (`EventSink::scrub_key`) before it is kept. The
    // capture below is therefore never recorded again.
    //
    // A refused credential ends the run at once: a harness retrying a 401 would otherwise hold it
    // for its whole backoff, up to the root's wall clock (`run::launch_only_child`).
    let events = events.map(|es| &*es);
    let stopped: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    let on_line = |line: &str| {
        if let Some(es) = events {
            es.record_line(line);
        }
        session.observe_line(line);
        let refusal = serde_json::from_str::<serde_json::Value>(line.trim())
            .ok()
            .and_then(|frame| adapter.auth_refusal(&frame));
        match refusal {
            Some(why) => {
                stopped.borrow_mut().get_or_insert(why);
                crate::run::LineStep::Stop
            }
            None => crate::run::LineStep::Continue,
        }
    };
    let out = run_bounded_watched(&mut cmd, bound, on_started, Some(&on_line));
    // The process is over, however it ended: what it spent is settled, and a continuation's frames
    // are the next generation's.
    if let Some(es) = events {
        es.end_generation();
    }
    let out = out?;
    let stdout = redact(&String::from_utf8_lossy(&out.stdout));
    let stderr = redact(&String::from_utf8_lossy(&out.stderr));
    Ok(RootOutcome {
        exit_code: out.code,
        transcript: json_frames(&stdout),
        marion_calls: adapter.marion_calls(&stdout),
        // The stream's own failure claims, asked of the root's stream — **not** the child's
        // refused-`report` rule: a root has no contract (§9), so §5.4 turning its `report` away is
        // a refused call, not the run failing. Measured live (2026-09-22): an opencode root's
        // refused `report` read as "the child's marion_report call ended in error" and failed a run
        // whose child finished `Ok`. A root has no `TaskContract` to record the claim in, so its
        // only destination is the refusal below and `roots_exit`. A resume the harness answered
        // with a fresh session is the more specific claim.
        failure: adapter
            .resume_refusal(&stdout, node.resumed.as_deref())
            .or_else(|| adapter.stream_failure(&stdout))
            .or_else(|| stopped.into_inner().map(crate::run::stopped_words)),
        stderr,
        denied_permissions: vec![],
        timed_out: out.timed_out,
        bridge_unused: false,
        ended: None,
    })
}

/// The ACP root: one driven turn, with every agent line teed live to `tee` as it arrives.
///
/// No post-hoc [`assert_a_verb_was_answered`]: the agent's answer to `session/new` is the readiness
/// gate, because an ACP agent connects the servers a session declares before it answers, so the
/// prompt goes out after marion's tools exist — the same ordering the duplex path buys with its
/// marker. The outcome is read exactly as a child's ACP stream is read (`run_spawn`'s arm).
fn launch_acp(
    node: &RootNode,
    tmpdir: &Path,
    bound: StdDuration,
    tee: duplex::StreamSink<'_>,
    on_started: &dyn Fn(i32),
) -> Result<RootOutcome, RootError> {
    let on_line = |line: &str| tee_line(tee, line);
    let adapter = adapter_for_type(node.harness, node.acp_agent.as_deref())?;
    let run = crate::acp_child::run_acp_child(crate::acp_child::AcpChildSpec {
        inv: &node.invocation,
        tmpdir,
        session_declaration: node.session_declaration.clone(),
        prompt: &node.prompt,
        bound,
        on_started,
        on_line: Some(&on_line),
        turns: node.turns.clone(),
        policy: node.acp_client.clone(),
        boot: node.boot,
        anonymous_as: adapter.anonymous_agent(),
    })?;
    Ok(RootOutcome {
        // **The turn's code, not the process's** (`acp_child::turn_exit`): a turn the agent
        // answered is a finished run, and its stream is what can still fail it (`failure` below);
        // an unanswered one is `timed_out`, which outranks every code.
        exit_code: crate::acp_child::turn_exit(run.exit).code,
        transcript: json_frames(&run.stdout),
        marion_calls: adapter.marion_calls(&run.stdout),
        failure: adapter.parse_stream(&run.stdout, run.exit).failure,
        stderr: run.stderr,
        // marion answers the agent's permission asks permissively in the driver, so it refused
        // nothing — the same reading `run_spawn`'s ACP arm records.
        denied_permissions: vec![],
        timed_out: run.exit.timed_out,
        bridge_unused: false,
        ended: None,
    })
}

/// The app-server root: its turns driven over the row's thread channel, every server line teed
/// live to `tee`. No post-hoc [`assert_a_verb_was_answered`] is needed for readiness — the first
/// turn waited for marion's MCP server to report ready — and the outcome is read exactly as a
/// child's app-server stream is read.
fn launch_app_server(
    node: &RootNode,
    tmpdir: &Path,
    bound: StdDuration,
    mcp_ready: StdDuration,
    tee: duplex::StreamSink<'_>,
    on_started: &dyn Fn(i32),
) -> Result<RootOutcome, RootError> {
    let adapter = adapter_for_type(node.harness, node.acp_agent.as_deref())?;
    let channel = adapter
        .spec()
        .surfaces
        .rpc()
        .ok_or(RootError::UnsupportedRootSurface(node.harness))?;
    let opening = node
        .session_declaration
        .clone()
        .ok_or(RootError::UnsupportedRootSurface(node.harness))?;
    let on_line = |line: &str| tee_line(tee, line);
    let stop_on = |frame: &Value| adapter.auth_refusal(frame);
    let run = crate::app_server::run_app_server(crate::app_server::AppServerSpec {
        inv: &node.invocation,
        tmpdir,
        channel,
        opening,
        // A root always declares marion's server (`root_launch_spec`'s `McpDeclaration::Marion`).
        gate: Some(marion_harness::spec::MCP_ALIAS),
        mcp_ready,
        prompt: &node.prompt,
        bound,
        on_started,
        on_line: Some(&on_line),
        turns: node.turns.clone(),
        stop_on: Some(&stop_on),
        abort: adapter.spec().abort.headless,
    })?;
    let exit = crate::rpc::turn_exit(run.exit);
    Ok(RootOutcome {
        exit_code: exit.code,
        transcript: json_frames(&run.stdout),
        marion_calls: adapter.marion_calls(&run.stdout),
        // A root has no contract, so its stream's own failure claims judge it (§9) — and a resume
        // the server answered with another thread is the more specific claim.
        failure: adapter
            .resume_refusal(&run.stdout, node.resumed.as_deref())
            .or_else(|| adapter.stream_failure(&run.stdout))
            .or_else(|| run.stopped.map(crate::run::stopped_words)),
        stderr: run.stderr,
        denied_permissions: vec![],
        timed_out: run.exit.timed_out,
        bridge_unused: false,
        ended: None,
    })
}

/// One server line to a [`duplex::StreamSink`]: a JSON object as a frame, anything else verbatim.
fn tee_line(tee: duplex::StreamSink<'_>, line: &str) {
    let line = line.trim_end_matches('\r');
    if line.is_empty() {
        return;
    }
    match serde_json::from_str::<Value>(line) {
        Ok(v) if v.is_object() => tee(duplex::StreamEvent::Frame(&v)),
        _ => tee(duplex::StreamEvent::Unparsed(line)),
    }
}

/// Whether the journal records a child of this root whose `Spawned` landed — a `spawn` the
/// supervisor answered with a real node, whatever the tool result then said about how that node
/// ended. An unreadable journal is no evidence either way, so it falls through to the stream.
fn started_a_child(node: &RootNode) -> bool {
    crate::journal::read_path(&node.project.journal()).is_ok_and(|tree| {
        tree.children(&node.agent_id)
            .iter()
            .any(|c| c.spawn_confirmed)
    })
}

/// §6.1 step 8's gate with the journal's answer beside the stream's.
///
/// [`assert_a_verb_was_answered`] reads the root's stream, and a stream records a `spawn` whose
/// child ran and did not finish `Ok` exactly as it records one marion refused: both came back
/// `isError`. Measured live (2026-09-22): opencode roots whose children ran, wrote their files and
/// ended `Unreported` were refused as "cannot have delegated anything" about runs with a child and
/// a persisted contract. A root that started a child delegated, so `delegated` passes the gate;
/// the stream's reading still decides for a root the journal names no child of.
fn assert_the_root_delegated(
    harness: Harness,
    outcome: &RootOutcome,
    delegated: bool,
) -> Result<(), RootError> {
    if delegated {
        return Ok(());
    }
    assert_a_verb_was_answered(harness, outcome)
}

/// The pane's geometry before anybody has attached.
///
/// **Somebody has to choose, and it cannot be the operator's terminal**: the master is sized before
/// the child exists, by a supervisor that does not know what will eventually attach — or whether
/// anything ever will. 80x24 is the size every harness's own fallback assumes when `TIOCGWINSZ`
/// answers nothing, so it is the one shape a TUI is certain to lay out for. `node/attach` reports
/// it back rather than letting the client render its own guess, and the first `NodeResize` replaces
/// it; the `r` record in `pty.cast` is what makes the change legible afterwards.
const PANE_SIZE: crate::pty::WinSize = crate::pty::WinSize { cols: 80, rows: 24 };

/// What `TERM` the pane's recording claims, and it is a claim about marion's emulator rather than
/// about the operator's.
///
/// The bytes on the pty are produced by a harness reading *this* value out of its environment, and
/// they are replayed by `marion_term`, whose capability set is what the name has to describe. It is
/// the same string the five committed captures were made under, so `pty.cast` stays comparable with
/// the corpus §5.3's claims are read off.
const PANE_TERM: &str = "xterm-256color";

/// Block until the node exits, `bound` expires, or `end` says marion is ending it, whichever comes
/// first. `end` is asked on each of the loop's existing looks, so it adds no wakeup of its own.
///
/// Whether the wait timed out. Split out of [`launch_terminal`] so its one fallible step can be
/// held as a value across the un-advertisement — see the call site. Exit observation deliberately
/// does not reap: shutdown must sweep the still-pinned process group before consuming the status.
pub(crate) fn wait_for_the_pane_to_end(
    host: &crate::pty::PtyHost,
    bound: Option<StdDuration>,
    end: &mut dyn FnMut() -> bool,
) -> std::io::Result<bool> {
    let deadline = bound.map(|bound| std::time::Instant::now() + bound);
    // Armed before the first look, so an exit between the look and the wait still wakes it.
    let exit = host.child_pid().map(crate::wake::ProcExit::new);
    // And a change in what the screen shows (a dialog, an ask), so `end` sees it when it happens.
    let dialogs = crate::wake::Pipe::new().ok().map(std::sync::Arc::new);
    if let Some(pipe) = &dialogs {
        host.dialogs_changed().attach(pipe);
    }
    loop {
        if let Some(pipe) = &dialogs {
            pipe.drain();
        }
        if host.poll_exited_unreaped()? || end() {
            return Ok(false);
        }
        if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            return Ok(true);
        }
        // And the end of the node's boot, which no byte announces: it is due after a quiet.
        let look = match (deadline, host.settle_boot()) {
            (Some(d), Some(b)) => Some(d.min(b)),
            (d, b) => d.or(b),
        };
        crate::wake::wait_until(
            &[
                exit.as_ref().and_then(|e| e.fd()),
                dialogs.as_ref().map(|p| p.fd()),
            ],
            look,
        );
    }
}

/// Finish one advertised terminal without letting any fallible teardown step strand it live.
///
/// The closures keep the lifecycle decision in one place while [`launch_terminal`] retains the
/// concrete host operations: core shutdown success is independent of whether the drained replay
/// is safe to cache.
pub(crate) fn finish_terminal_pane<Shutdown, ReplayCharge>(
    pane: Option<&dyn PaneOwner>,
    agent_id: &AgentId,
    host: &std::sync::Arc<crate::pty::PtyHost>,
    waited: std::io::Result<bool>,
    shutdown: Shutdown,
    replay_charge: ReplayCharge,
) -> std::io::Result<(Option<std::process::ExitStatus>, bool)>
where
    Shutdown: FnOnce(bool) -> std::io::Result<Option<std::process::ExitStatus>>,
    ReplayCharge: FnOnce() -> std::io::Result<usize>,
{
    if let Some(owner) = pane {
        owner.closing(agent_id, host);
    }

    let timed_out = match waited {
        Ok(waited) => waited,
        Err(error) => {
            let _ = shutdown(false);
            tell_pane_owner_failed(pane, agent_id, host);
            return Err(error);
        }
    };

    let status = match shutdown(timed_out) {
        Ok(status) => status,
        Err(error) => {
            tell_pane_owner_failed(pane, agent_id, host);
            return Err(error);
        }
    };

    if let Some(owner) = pane {
        match replay_charge() {
            Ok(charged_bytes) => owner.completed(agent_id, host, charged_bytes),
            Err(_) => owner.failed(agent_id, host),
        }
    }

    Ok((status, timed_out))
}

/// The pane's terminal transition on a failed teardown, for an owner that has one. A caller with
/// nowhere to put a pty (`None`) has nobody to tell.
fn tell_pane_owner_failed(
    pane: Option<&dyn PaneOwner>,
    agent_id: &AgentId,
    host: &std::sync::Arc<crate::pty::PtyHost>,
) {
    if let Some(owner) = pane {
        owner.failed(agent_id, host);
    }
}

/// **§9's M3 criterion C1: the root, in a terminal marion owns.**
///
/// The whole of what makes this a *production* node rather than the pty module's test scaffolding
/// is the four things it does in order, and the order is the argument:
///
/// 1. **The master, then the recorder, then the child.** `PtyHost::start` opens `pty.cast` and
///    starts the reader thread *before* anything is spawned, so there is no window in which the
///    node is writing and nobody is reading — a pty whose buffer fills with nobody draining it
///    blocks the harness in `write(2)`, which looks exactly like a hung model.
/// 2. **`Spawned` with a real pid, through the fallible barrier.** `on_started` is `launch_inner`'s
///    closure: it appends the record, fsyncs, and only then tells the owner. If the append fails it
///    kills the tree and the run is refused as [`RootError::UnaccountableNode`] — because the one
///    thing marion may never leave behind is a live process no record can name (§11 item 30), and
///    on this path that process owns a terminal.
/// 3. **The pane is advertised only after the process exists.** Registering earlier would answer a
///    `node/attach` with a pane onto a pty no child is on: the client would attach successfully,
///    see nothing for ever, and have no way to tell that from a quiet node.
/// 4. **Un-advertised, then killed and reaped, then the master closes.** [`PtyHost::shutdown`] owns
///    the last two and states why: closing the master first hangs up the slave, the kernel SIGHUPs
///    the foreground group, and the record then reads *"the terminal hung up"* on every node, every
///    time, when the truth is that marion decided to stop.
///
/// # What `bound` means here
///
/// The wall clock, as on every root path ([`launch`]). A node still running when it expires is
/// killed and reported `timed_out`, which `roots_exit` turns into [`ExitStatus::TimedOut`] —
/// marion's own attributed kill, and not a failure of the harness.
///
/// # What this deliberately does not do
///
/// **No [`assert_a_verb_was_answered`].** §6.1 step 8's post-hoc gate asks whether the node reached
/// marion's bridge, and it is read off a stream this node does not produce. A TUI takes no turn at
/// all until a human presses return, so a root launched in a pane and looked at for ten seconds has
/// legitimately called nothing — and refusing it would make "the operator did not type anything"
/// indistinguishable from "the bridge never came up". The evidence for a pane is the recording.
///
/// **No transcript and no `marion_calls`.** `RootOutcome`'s stream fields stay empty rather than
/// being filled from a scrape of the pty bytes: those bytes are a *rendering*, full of cursor
/// motion and repaints, and anything recovered from them would be a guess presented in the same
/// shape as a parsed frame.
///
/// [`PtyHost::shutdown`]: crate::pty::PtyHost::shutdown
fn launch_terminal(
    node: &RootNode,
    tmpdir: &Path,
    bound: StdDuration,
    on_started: &dyn Fn(i32),
    pane: Option<&dyn PaneOwner>,
) -> Result<RootOutcome, RootError> {
    use crate::pty::{PtyHost, PtyMaster, spawn_pty, stdin_plan};

    // **Unforgeable, and from the surfaces this run selected.** `spawn_pty` cannot be called
    // without it, and it exists only where `display == NativePty` — so the refusal for a harness
    // with no pane shape has already happened in `prepare_watched`, and this is the type-level
    // restatement rather than a second check that could disagree.
    let witness = node
        .surfaces
        .display_plane()
        .ok_or(RootError::UnsupportedRootSurface(node.harness))?;
    // **S11 MUST #2, derived rather than assumed.** `StdinPlan::TerminalSlave` is the right answer
    // here and writing the constant would still be wrong: `stdin_plan` is a total match on the
    // control axis, and a surface that reached this path with `Typed(_)` control must get a
    // **pipe** on fd 0, because S11 measured `claude -p` exiting 1 with *"Input must be provided…"*
    // on an `isatty(0)` stdin. Reading the answer off the axis is what keeps that impossible to get
    // wrong by editing one adapter.
    let stdin = stdin_plan(node.surfaces.control);

    let master = PtyMaster::open(PANE_SIZE)?;
    let host = std::sync::Arc::new(PtyHost::start(
        node.agent_id.clone(),
        master,
        &node.agent_dir.pty_cast(),
        PANE_SIZE,
        PANE_TERM,
        std::time::Instant::now(),
    )?);
    host.scrub_cast(
        node.invocation
            .credential_values()
            .into_iter()
            .chain(node.held_keys().map(str::to_string))
            .collect(),
    );

    let inv = &node.invocation;
    let mut cmd = inv.command(tmpdir);
    cmd
        // The harness lays out for the terminal it thinks it is on, and the one it is on is
        // marion's. Pushed here rather than compiled into the `Invocation` because it is a fact
        // about the pty this launcher just opened, which no adapter can know.
        .env("TERM", PANE_TERM);

    // The pid is announced by `spawn_pty` itself, through `on_started`, between `spawn()` and the
    // first byte — that is the only instant at which a durable record can name this process while
    // marion still holds the handle.
    host.adopt(spawn_pty(
        witness,
        &mut cmd,
        host.master(),
        stdin,
        Some(on_started),
    )?);
    // A boot dialog (folder trust) is marion's to answer only in a worktree marion created for
    // this node, of a repository the operator trusted, and only where the answer cannot land in
    // the operator's own config: in a git worktree claude and codex key trust on the main
    // repository, so answering there would trust the operator's repository for good. Before
    // `opened`, so the paste driver that publication starts reads it.
    // First-run setup is harness UI state in its config, so where marion owns that config it is
    // marion's to answer in any directory.
    let dialogs = marion_harness::adapter::harness_spec(node.harness).boot_dialogs;
    host.license_boot_dialog_answers(crate::paste::Answers {
        workspace: dialogs
            .remembers
            .marion_may_answer(node.auth, node.repo_trusted)
            && inv.cwd.starts_with(node.agent_dir.worktree()),
        config: dialogs.remembers.marion_owns_config(node.auth),
        decline: true,
    });
    // Read for whether the node needs its operator, message or none: a pane started on its task
    // can sit on a dialog with nothing queued for it. Boot dialogs only until the row's boot mark
    // and settle, where it has them: a pane nobody steers would otherwise read a heading its
    // session draws as a dialog for its whole life.
    let boot =
        crate::paste::PasteParams::for_row(marion_harness::adapter::harness_spec(node.harness))
            .map(|p| p.boot());
    host.watch_dialogs(dialogs.dialogs, dialogs.asks, boot);
    // **After the process exists, never before.** See this function's doc, point 3.
    if let Some(owner) = pane {
        owner.opened(&node.agent_id, std::sync::Arc::clone(&host));
    }

    // **Not `?`, and that is the point of the binding.** From the `opened` above until the `closed`
    // below there is a registry entry pointing at this host, and an early return through `?` would
    // leave it there — answering a later `node/attach` with a pane onto a master that is about to
    // close, which is precisely what `forget_pane` exists to prevent. So the wait's failure is
    // *carried* past the un-advertisement rather than thrown through it.
    // **The node needs its operator while its screen shows one of its row's dialogs or asks**:
    // raise its attention item while one is up, lower it once dismissed — whether or not a
    // message waits behind it — and end the node where a boot dialog held its first message past
    // the grace.
    let repository = repository_of(&inv.cwd);
    let program = marion_harness::adapter::harness_spec(node.harness)
        .program
        .unwrap_or(node.harness.as_str());
    let mut shown = (marion_core::node::NodeState::Running, None);
    let mut ended = None;
    let mut end = || {
        let hold = host.dialog_hold();
        if let crate::pty::DialogHold::Expired(d) = hold {
            ended = Some(dialog_expired(program, d, &repository, bound.as_secs()));
            return true;
        }
        let now = needs_operator(program, hold, &host.input_state(), &repository);
        if now == shown {
            return false;
        }
        shown = now.clone();
        let (state, reason) = now;
        crate::journal::record(
            &node.project,
            RecordKind::StateChanged(marion_core::journal::StateChanged {
                agent_id: node.agent_id.clone(),
                state,
                reason,
            }),
        );
        false
    };
    let waited = wait_for_the_pane_to_end(&host, Some(bound), &mut end);
    // The bound ran out with the dialog still up: that, not the clock, is why the node ends.
    if matches!(waited, Ok(true))
        && let crate::pty::DialogHold::Held(d) = host.dialog_hold()
    {
        ended = Some(dialog_expired(program, d, &repository, bound.as_secs()));
    }

    // Stop admitting live attaches and control before teardown, but retain the same host while the
    // reader drains its final bytes and terminal End. The polling loop deliberately left even a
    // naturally exited leader waitable, so shutdown sweeps while its process identity is pinned.
    let (status, timed_out) = finish_terminal_pane(
        pane,
        &node.agent_id,
        &host,
        waited,
        |timed_out| host.shutdown_with_timeout_outcome(timed_out),
        || host.completed_replay_charge(),
    )?;
    Ok(RootOutcome {
        exit_code: status.and_then(|s| s.code()),
        // Empty, deliberately. See this function's doc.
        transcript: vec![],
        marion_calls: vec![],
        failure: None,
        // Nothing of the node's output belongs here: on a pty stdout *is* the pane, and copying the
        // rendering into a field a reader will print would reproduce a screenful of escape
        // sequences in an error message.
        stderr: String::new(),
        denied_permissions: vec![],
        timed_out,
        bridge_unused: false,
        ended,
    })
}

/// The repository a pane's boot dialog is about: the main checkout of the git repository `cwd`
/// is in (a worktree's trust is keyed there), or `cwd` itself outside git.
fn repository_of(cwd: &std::path::Path) -> String {
    let root = crate::socket::project_root(cwd);
    let main = match root.file_name().and_then(|f| f.to_str()) {
        Some(".git") => root.parent().unwrap_or(&root),
        _ => &root,
    };
    main.display().to_string()
}

/// **What a pane's screen says of whether it needs its operator**: blocked on the boot dialog its
/// paste driver holds a message on, or on one the screen shows; else on an ask (an approval
/// prompt) the screen shows; else running. The reason is the one action that unblocks it.
fn needs_operator(
    program: &str,
    hold: crate::pty::DialogHold,
    screen: &crate::pty::InputState,
    repo: &str,
) -> (marion_core::node::NodeState, Option<String>) {
    use marion_core::node::{BlockReason, NodeState};
    let boot = match hold {
        crate::pty::DialogHold::Held(d) => Some(d),
        _ => screen.boot_dialog,
    };
    match (boot, screen.ask) {
        (Some(d), _) => (
            NodeState::Blocked(BlockReason::BootDialog),
            Some(dialog_held(program, d, repo)),
        ),
        (None, Some(a)) => (
            NodeState::Blocked(BlockReason::Permission),
            Some(format!(
                "{program} is asking (`{}`), which marion never answers: {}",
                a.header,
                a.action_for(repo)
            )),
        ),
        (None, None) => (NodeState::Running, None),
    }
}

/// The held node's attention item: the harness, the repository and the one action.
fn dialog_held(program: &str, d: &marion_harness::spec::BootDialog, repo: &str) -> String {
    format!(
        "{program} is waiting on its boot dialog (`{}`), which marion does not answer: {}",
        d.needle,
        d.action_for(repo)
    )
}

/// Why marion ended a pane whose boot dialog stayed up for the node's whole bound (`secs`).
fn dialog_expired(
    program: &str,
    d: &marion_harness::spec::BootDialog,
    repo: &str,
    secs: u64,
) -> String {
    format!(
        "{program}'s boot dialog (`{}`) stayed up for the node's whole bound ({secs} s) and marion \
         does not answer it, so its first message could not be delivered and marion ended the \
         node: {}",
        d.needle,
        d.action_for(repo)
    )
}

/// §6.1 step 8's post-hoc readiness assertion, as a decision over what the run produced.
///
/// A `LaunchOnly` node's MCP readiness is not observable before its turn — the prompt is already in
/// argv — so the only honest check is afterwards, over its stream. §6.1 is emphatic that a turn
/// taken without marion's tools **MUST NOT** be allowed to end as plain text: it terminates
/// `exit 0` with no diagnostic anywhere, which is indistinguishable from success. §12 records the
/// Claude Code version of exactly this bug — first request toolless, a session title, exit 0 in
/// 63 ms.
///
/// **The question this asks used to be "was a verb *called*", and that was the defect.** The old
/// reasoning here argued that a call the bridge refused still proves the node had marion's tools,
/// *"which is the only thing being asserted"* — and the second half of that sentence is what was
/// wrong. What §6.1 step 8 is protecting is not the node's possession of a tool list; it is the
/// operator's ability to tell a run that delegated from one that did not. A gemini root whose
/// `spawn` was refused by gemini's own schema validator satisfied the old gate, exited 0, and was
/// journalled `ExitStatus::Ok` having delegated nothing (`tasks/todo.md`, owed item 0) — the same
/// silent success the gate exists to prevent, one level in. It is also why the root-`report` defect
/// fixed in `7ff470e` stayed invisible for as long as it did: once marion started *refusing* a
/// root's `report` (and `36fbbee` widened that to an unreadable depth), every one of those refusals
/// still read here as evidence the run had worked. A gate that passes on its own refusals is not a
/// gate.
///
/// So the assertion is now: **at least one verb was answered.** Three shapes, three sentences:
///
/// * no marion call at all → [`RootError::BridgeNeverReached`], unchanged. The node never got the
///   tools, and the fix is in the launch;
/// * calls, none answered → [`RootError::NoVerbAnswered`]. The node had the tools and the bridge
///   turned it away, and the fix is in whatever refused it. Two different pieces of news, so two
///   errors — the same split `36fbbee` made between "you broke a rule" and "you were started
///   wrong";
/// * one answered call → `Ok`, whatever became of the rest. One is sufficient because the claim
///   being made is about *the bridge*, not about the run's quality.
///
/// It is deliberately *not* keyed on `spawn` specifically. Which verb the node reached for is the
/// node's business, and a check that demanded one would refuse a legitimate root that only listed
/// its children.
///
/// **What this still cannot see is a limit of the streams, and is written down rather than papered
/// over.** [`CallOutcome::Refused`] is populated from each harness's *structural* error signal; a
/// refusal marion's own bridge issued arrives as an MCP result with `isError: true`, and whether
/// codex and gemini re-surface that as a stream-level error is unmeasured — see
/// [`marion_harness::CallOutcome`] for exactly which fixtures record what. On opencode the shape is
/// recorded. Where a harness hides it, this gate will read a marion-side refusal as an answer, and
/// closing that needs a recording, not a cleverer predicate.
fn assert_a_verb_was_answered(harness: Harness, outcome: &RootOutcome) -> Result<(), RootError> {
    if outcome.marion_calls.iter().any(|c| c.outcome.is_answered()) {
        return Ok(());
    }
    // **A plain answer is a normal run.** No marion call, a clean exit, a stream with frames in
    // it and no failure claim: the root answered a prompt that needed no delegation (measured
    // live: `marion run codex --prompt "say hello"` → "Hello!"). It is `Ok` with a note
    // ([`ANSWERED_WITHOUT_DELEGATING`]) rather than silent, which is what §6.1 step 8 forbids.
    // The loud refusal below is kept for what a broken bridge actually looks like: no frame at
    // all, a non-zero exit, or the stream's own failure claim.
    if outcome.marion_calls.is_empty()
        && outcome.exit_code == Some(0)
        && outcome.failure.is_none()
        && !outcome.transcript.is_empty()
    {
        return Ok(());
    }
    // Pre-formatted once, so both variants below quote the run's own words the same way.
    let failure = match &outcome.failure {
        Some(f) => format!("; the root's stream reported: {f}"),
        None => String::new(),
    };
    let stderr = match outcome.stderr.trim() {
        "" => String::new(),
        s => format!("; stderr: {}", s.chars().take(512).collect::<String>()),
    };
    if outcome.marion_calls.is_empty() {
        let cause = match marion_harness::auth_failure_line(&outcome.stderr) {
            Some(line) => format!("{line} — the harness could not authenticate, so "),
            None => String::new(),
        };
        return Err(RootError::BridgeNeverReached {
            harness,
            cause,
            frames: outcome.transcript.len(),
            exit: outcome.exit_code,
            failure,
            stderr,
        });
    }
    Err(RootError::NoVerbAnswered {
        harness,
        calls: outcome.marion_calls.len(),
        detail: outcome
            .marion_calls
            .iter()
            .map(describe_call)
            .collect::<Vec<_>>()
            .join(", "),
        exit: outcome.exit_code,
        failure,
        stderr,
    })
}

/// One call, as a clause an operator can act on.
///
/// `Unknown` says what was observed — a call with no result frame — rather than guessing which way
/// it went. It is a different fix from a refusal (a run that stopped mid-call, against a rule that
/// turned the node away), and naming it "refused" would send someone looking for a rule that does
/// not exist.
fn describe_call(call: &MarionCall) -> String {
    match &call.outcome {
        CallOutcome::Answered => format!("{} was answered", call.verb),
        CallOutcome::Refused(why) => format!("{} was refused: {why}", call.verb),
        CallOutcome::Unknown => format!(
            "{} was called and its stream never showed a result",
            call.verb
        ),
    }
}

/// The duplex root: §6.1 step 8's gate, then the prompt — **driven by [`crate::duplex`], the one
/// implementation a root and a child share.**
///
/// What is left here is only what a root *is*: it has no `TaskContract`, so its result is its
/// stream and its exit (§9). Its `bound` is the same wall clock as any node's — a child's contract
/// `timeout_secs`, this root's `marion run --timeout` — so an expiry kills its process group and
/// ends the run `TimedOut`, as on every other root path.
fn launch_duplex(
    node: &RootNode,
    tmpdir: &Path,
    bound: StdDuration,
    mcp_ready_timeout: StdDuration,
    watcher: Option<duplex::StreamSink<'_>>,
    on_started: &dyn Fn(i32),
) -> Result<RootOutcome, RootError> {
    let ready_file = node
        .ready_file
        .clone()
        .ok_or(RootError::UnsupportedRootSurface(node.harness))?;
    let inv = &node.invocation;
    let adapter = marion_harness::adapter::adapter_for(node.harness)
        .map_err(|_| RootError::UnsupportedRootSurface(node.harness))?;
    let stop_on = |frame: &serde_json::Value| adapter.auth_refusal(frame);
    let out = duplex::run_duplex(
        &mut inv.command(tmpdir),
        &DuplexSpec {
            ready_file: &ready_file,
            prompt: &node.prompt,
            init_id: format!("marion-init-{}", node.agent_id.0),
            mcp_ready_timeout,
            // A root, by construction: this is `root::launch`.
            depth: ROOT_DEPTH,
            // §9: one bound, a wall clock on the whole run, the same on every node and path.
            wall_clock: Some(bound),
            // A root's frames are the only ones with a human on the other end; a child's stream is
            // never streamed anywhere, see `duplex::DuplexSpec::sink`.
            sink: watcher,
            // **The root's half of §11 item 28, closed by step 6.** A child's `Spawned` goes out
            // at the instant its process exists and carries its pid (`run_spawn`); a root's now
            // does too. The old absence was justified by `marion run` owning the whole turn in one
            // blocking call, so that *"nothing outside this process could act on the pid if it had
            // it"* — and the supervisor owning the root is precisely something outside that can.
            // See `launch_inner` for the hook and `spawned_record` for the record.
            on_started: Some(on_started),
            turns: node.turns.clone(),
            stop_on: Some(&stop_on),
            dialect: duplex::Dialect::of(marion_harness::adapter::harness_spec(node.harness)),
            abort: marion_harness::adapter::harness_spec(node.harness)
                .abort
                .headless,
        },
    )
    .map_err(|e| root_error(e, mcp_ready_timeout))?;
    Ok(RootOutcome {
        exit_code: out.exit_code,
        transcript: out.transcript,
        stderr: out.stderr,
        denied_permissions: out.denied_permissions,
        // Gated *before* the turn on this path, so restating it post hoc would add nothing.
        marion_calls: vec![],
        // Same reason: the duplex driver never reaches the post-hoc assertion, so there is nowhere
        // for a stream failure claim to be read from here — save marion's own ending of the run.
        failure: out.stopped.map(crate::run::stopped_words),
        timed_out: out.timed_out,
        bridge_unused: false,
        ended: None,
    })
}

/// The shared driver's refusals, in the root's own words. The cause is the same event; the sentence
/// names the node it happened to, which is what a reader of `marion run`'s stderr needs.
fn root_error(e: DuplexError, mcp_ready_timeout: StdDuration) -> RootError {
    match e {
        DuplexError::Io(e) => RootError::Io(e),
        DuplexError::McpNeverReady(_, path) => RootError::McpNeverReady(mcp_ready_timeout, path),
        DuplexError::DiedBeforeInitialize { stderr } => RootError::DiedBeforeInitialize { stderr },
        DuplexError::DiedBeforeReady { status, stderr } => {
            RootError::DiedBeforeReady { status, stderr }
        }
    }
}

#[cfg(test)]
mod tests;

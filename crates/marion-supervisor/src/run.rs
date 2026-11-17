//! Executing one `spawn`: worktree → child → persisted contract → capped return (design §6.1).
//!
//! **The bound is finite by construction, and does not depend on the kill sweep being complete.**
//! `run_bounded` returns within `timeout + DRAIN_GRACE` no matter what survives: the deadline is
//! enforced by `kill_process_tree`, and the *output drain* is enforced separately by its own bound
//! (see `Drain`). That separation is deliberate. A drain thread blocks until every holder of the
//! pipe's write end closes it, and an escaped descendant inherits that write end — so joining the
//! drains unconditionally would make marion's liveness rest on the sweep's completeness, which has
//! a known residual race (a child forking into a fresh group between the `ps` snapshot and the
//! first signal). When the drain bound expires the capture is short, and — like every other
//! shortening in this system (design §6.7) — the shortening is *recorded*, in
//! `ProcessExit.description`, never silent.

use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command as SysCommand, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration as StdDuration, Instant};

use marion_core::agent_type::{AgentType, AgentTypes, check_spawn_gates};
use marion_core::cap::cap_for_return;
use marion_core::contract::*;
use marion_core::encoding::{Duration, Millis, SystemTime};
use marion_core::journal::{
    ContractPersisted, Exited, RecordKind, SpawnAborted, SpawnIntent, Spawned, TrustRecord,
};
use marion_core::paths::{AgentDir, ProjectDir};
use marion_core::scope::check_spawn_scope;
use marion_core::secret::Secret;
use marion_harness::{
    Auth, ChildExit, Extras, Invocation, LaunchSpec, McpDeclaration, SpawnCtx, adapter_for_type,
};

pub(crate) use crate::clock::{entropy, unix_millis};
use crate::duplex::{self, DuplexSpec, LaunchPath, launch_path};
use crate::kill::{DRAIN_GRACE, kill_process_tree};
use crate::spawn::{ChildOutcome, SpawnError, build_contract, changed_paths, diff_text};

/// **The longest wall clock marion will hold for one child**, and the reason there has to be one.
///
/// `timeout_secs` is caller-controlled and the caller is a *language model* — on the background path
/// it is a child agent, which §3.1 item 2 says is data and never authority. It arrives as a bare
/// `u64` off the JSON-RPC frame, and every value in that type is syntactically legal. Without a cap
/// the value reached `Instant::now() + Duration::from_secs(n)` in [`run_bounded`], which **panics**
/// on overflow — and it panicked *after* `Command::spawn` had already started an OS process, so the
/// unwind left a live child behind (dropping `std::process::Child` kills nothing), plus its
/// worktree, branch and agent directory. On the synchronous path the panic was on the bridge's own
/// thread and took the whole MCP server, and every *other* live child of that node, with it.
///
/// **24 hours, and the number is a policy rather than a measurement.** It is chosen to be far
/// beyond any plausible agent run — s16 measured the harness that hosts the bridge tearing it down
/// in under a second at its own exit, so nothing marion can hold is bounded by this in practice —
/// and far below the point where a deadline stops being representable. What matters is not the
/// particular number but that it is finite and stated: any finite cap makes the arithmetic below
/// total, and an unstated one would be rediscovered as a panic.
///
/// **Clamped, not refused, and it is recorded.** §6.7's rule throughout this file is that the
/// contract records *the compiled value, never the asked-for one* — `harness`, `model` and
/// `allowed_tools` are all sourced that way. The wall clock joins them: `TaskContract`'s `timeout`
/// is built from [`effective_timeout`]'s output, so a caller that asked for more can read exactly
/// what it got. Refusing instead would fail a spawn over a number marion is perfectly able to
/// honour a defensible version of, and would put the refusal in the one place — the result slot —
/// this whole design keeps free of surprises.
pub const MAX_TIMEOUT_SECS: u64 = 24 * 60 * 60;

/// **The most a spawn's `verification` lines may cost on the node's `SpawnIntent`**, measured as
/// the journal encodes them (JSON, escapes included).
///
/// The lines are journaled so a resumed child re-runs them, and a record over
/// [`marion_core::journal::MAX_RECORD_BYTES`] is refused by the codec and dropped — for an intent,
/// that loses the node's identity record, not merely its verification. Half the record cap leaves
/// the intent's other fields and the record envelope room to spare, and 8 KiB of shell is far
/// beyond a list of check commands; a longer check belongs in a script the child's tree carries.
/// Refused, not truncated: a truncated line would run a different command.
pub const MAX_VERIFICATION_BYTES: usize = 8 * 1024;
const _: () = assert!(MAX_VERIFICATION_BYTES * 2 <= marion_core::journal::MAX_RECORD_BYTES);

/// Refuses `verification` whose encoded size exceeds [`MAX_VERIFICATION_BYTES`], and a
/// `report_schema` that with it would: both ride the intent, so they share the one cap.
///
/// The encoded size rather than the raw one, because the record carries the escaped bytes: a NUL
/// is one byte raw and six on disk, so a raw-length guard would pass an intent the journal drops.
/// The schema is journaled as the compact JSON it is measured as.
pub(crate) fn check_verification_size(
    verification: &[String],
    schema: Option<&marion_core::report_schema::ReportSchema>,
) -> Result<(), SpawnError> {
    let bytes = match verification {
        [] => 0,
        lines => serde_json::to_vec(lines)?.len(),
    };
    if bytes > MAX_VERIFICATION_BYTES {
        return Err(SpawnError::VerificationTooLarge {
            bytes,
            cap: MAX_VERIFICATION_BYTES,
        });
    }
    let schema = schema.map_or(0, |s| s.to_json().len());
    if bytes + schema > MAX_VERIFICATION_BYTES {
        return Err(SpawnError::IntentPayloadTooLarge {
            verification: bytes,
            schema,
            cap: MAX_VERIFICATION_BYTES,
        });
    }
    Ok(())
}

/// The wall clock a request of `secs` actually gets: **its own, or [`MAX_TIMEOUT_SECS`]**.
///
/// One function rather than a `min` at each use, so the bound the child runs under and the bound
/// its contract records cannot diverge — two spellings of one clamp are two chances to disagree
/// about how long a node was allowed to live, which is the same class of defect as two derivations
/// of one status.
pub fn effective_timeout(secs: u64) -> StdDuration {
    StdDuration::from_secs(secs.min(MAX_TIMEOUT_SECS))
}

/// **A budget is only as real as the spend marion can read**: refused on a harness whose row states
/// no usage rule, before the node exists. The one check for a child and a root. Asked of the
/// adapter bound to the type's ACP agent, since one ACP agent can report no usage where the
/// protocol's others do.
pub(crate) fn check_budget_enforceable(
    harness: marion_core::harness::Harness,
    acp_agent: Option<&str>,
    budget: Option<&marion_core::budget::Budget>,
) -> Result<(), SpawnError> {
    let counted = adapter_for_type(harness, acp_agent)
        .ok()
        .and_then(|a| a.usage_rule())
        .is_some();
    match budget {
        Some(_) if !counted => Err(SpawnError::BudgetUnenforceable {
            harness: match acp_agent {
                Some(agent) => format!("{harness} agent `{agent}`"),
                None => harness.to_string(),
            },
        }),
        _ => Ok(()),
    }
}

/// How long `program --version` may take before marion records the version as unknown.
///
/// The probe is a second process marion starts on the spawn path, and until it was bounded it was
/// the one step with **no deadline at all**: the child's `timeout_secs` bounds the harness
/// invocation and nothing else, so a harness that answered its run and then hung on `--version`
/// left `run_spawn` unable to return — and, on the background path, left `wait` blocked on a thread
/// that would never finish, which stalls every later frame the bridge would have read.
///
/// Generous against the measurement (a real `--version` answers in milliseconds) and short against
/// the thing it protects: a node's whole run must not be lost to a version string, which is why
/// expiry degrades to `"unknown"` rather than failing the spawn.
const HARNESS_VERSION_TIMEOUT: StdDuration = StdDuration::from_secs(5);

/// `Clone` because a **backgrounded** spawn runs on a thread that outlives the JSON-RPC frame the
/// request arrived on ([`crate::background`]). Borrowing was fine while every spawn was served
/// inside `handle_tool_call`'s own stack frame; a `'static` thread body cannot borrow from it.
#[derive(Clone)]
pub struct SpawnRequest {
    pub agent_type: String,
    pub prompt: String,
    /// **The tree this child branches from** — the argument [`crate::spawn::make_worktree`] takes,
    /// and the one thing about a spawn that is *not* a property of the supervisor serving it.
    ///
    /// It used to live on [`Env`], which was wrong the moment a supervisor stopped being one per
    /// directory. §2 keys a supervisor on `git rev-parse --git-common-dir`, so `/r` and **every
    /// linked worktree of `/r`** reach the same supervisor over the same journal; but
    /// `make_worktree` runs `git -C <repo> rev-parse HEAD`, so a single supervisor-wide `repo`
    /// would branch a feature-worktree root's children off the *other* tree's HEAD — silently,
    /// with a real worktree and a real branch and nothing anywhere reporting a problem.
    ///
    /// So it rides the request, beside the prompt and the scope: one value per spawn, resolved by
    /// whoever knows which tree the spawn is *of*. On the socket that is the caller's own node
    /// entry (`handler::NodeHandle::repo`); in the bridge it is `MARION_REPO`; in `marion run` it
    /// is `--repo`. Putting it here rather than in a sixth argument also means every existing
    /// carrier of a spawn — `background::Background::start`'s owned clone in particular — carries
    /// it already, so there is no second channel that could disagree with this one.
    pub repo: PathBuf,
    pub acceptance_criteria: Vec<String>,
    /// §5.4's `verification`: shell lines, each run by `sh -c` in the child's workspace at its
    /// terminal transition (see [`run_verification`]). Any non-zero exit fails the contract.
    pub verification: Vec<String>,
    /// The race this child is a seat of, recorded on its intent; `None` for every other spawn.
    pub race: Option<marion_core::race::RaceSeat>,
    pub writable_scope: Vec<String>,
    pub timeout_secs: u64,
    /// The model to run the child on, in marion's request vocabulary. **Optional, with the agent
    /// type's own `model` key as the default** (§3.1) — see `resolve_model`.
    pub model: Option<String>,
    /// §5.4's `isolation`: **which of §6.6's two workspaces this child gets** (see
    /// [`marion_core::contract::Isolation`]).
    ///
    /// Resolved, not optional. The wire carries an `Option` because absence and a stated value are
    /// different requests, but by the time a spawn is a `SpawnRequest` the question is settled — the
    /// same discipline `timeout_secs` follows one field up, and for the same reason: two call sites
    /// that each turn absence into a value are two places for the default to disagree. `run_spawn`
    /// reads this field and nothing else to decide where the child runs.
    pub isolation: Isolation,
    /// §5.4/§6.6's escape hatch: may this child share a cwd with a live write-capable sibling?
    ///
    /// Only ever `true` under [`Isolation::SharedCwd`] — the request edge refuses the combination
    /// with `worktree`, where there is no sibling to share with. It suppresses the §6.6 occupancy
    /// claim and nothing else; it does not widen scope, and a child that takes it is still judged
    /// against `writable_scope`.
    pub allow_concurrent_writes: bool,
    /// **A resume, or a fresh spawn** — [`crate::root::RootSpec::resume`]'s counterpart on the
    /// child path, and `None` on every `agent/spawn`.
    ///
    /// `Some` makes this launch the **second life of a node that already exists** rather than a new
    /// one: `run_spawn_watched` reuses the recorded id instead of minting one (so the second
    /// `Spawned` lands on the node every earlier record names, which replay folds as generation
    /// two), `select_workspace` reuses the recorded workspace instead of cutting a new worktree,
    /// and the session reaches the harness through its row's measured resume flag.
    ///
    /// One field carrying all three, because they are one decision. Splitting it into three
    /// `Option`s would admit the combinations that are not launches at all — an id without a
    /// session, a session without the tree it was created in — and each of those relaunches
    /// *something*, quietly, in the wrong place or under the wrong name.
    pub resume: Option<ChildResume>,
    /// **The profile this launch runs on**, overriding the agent type's `profile` and
    /// `profiles.toml`'s `[default]` — a spawn's own choice, or, on a resume, the profile the
    /// node's session was recorded under. `None` resolves as `profiles::resolve` says.
    pub profile: Option<String>,
    /// **The node's dollar budget, resolved** by the caller ([`marion_core::budget::resolve`]) —
    /// or, on a resume, the budget its intent recorded. Journaled on the intent.
    pub budget: Option<marion_core::budget::Budget>,
    /// **A review, or ordinary work** — `Some` makes this child a reviewer of an ended node
    /// ([`crate::review`]): journaled as its intent's `review_of`, cut at the reviewed work,
    /// launched read-only under an empty writable scope, and its report read into findings.
    /// `None` on every other spawn.
    pub review: Option<crate::review::Target>,
    /// **A node that may change nothing**, with no review target: a workflow's read-only step. Held
    /// read-only exactly as a reviewer is — no write tool, the row's read-only switch, an empty
    /// writable scope — without a reviewed node to read.
    pub read_only: bool,
    /// The workflow step this node runs, journaled on its intent ([`SpawnIntent::workflow`]).
    pub workflow: Option<StepLaunch>,
    /// **The run this node joins** ([`marion_core::runs`]), journaled on its intent. Set by the
    /// handler's launch from the spawn's `run` or the parent's own.
    pub run: Option<marion_core::runs::RunId>,
    /// **The commit its worktree is cut from**, in place of `HEAD`: the spawn's `base`, resolved
    /// (`landing::resolve_commit`). `None` on every other launch.
    pub base: Option<marion_core::contract::Oid>,
    /// The spawn's `base` as the caller named it, for the intent and the contract's `base_ref`.
    pub base_ref: Option<String>,
    /// **The schema the child's report must carry `data` for**: the spawn's `report_schema`,
    /// checked. Shown to the child in its prompt, written where its bridge reads it
    /// ([`marion_core::paths::AgentDir::report_schema`]), and held against its reports when its
    /// contract is built ([`crate::spawn::ChildOutcome::from_stream`]). `None` on every other
    /// launch.
    pub report_schema: Option<marion_core::report_schema::ReportSchema>,
}

/// **A workflow step's node, as launched**: its seat (journaled on its intent) and the commit its
/// worktree is cut at — the earlier step's work it builds on — or the repository's `HEAD`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepLaunch {
    pub seat: marion_core::workflow::WorkflowSeat,
    pub base: Option<marion_core::contract::Oid>,
    /// The operator's task the run was given ([`crate::workflow::Spec::task`]), which the step's
    /// prompt wraps in its role's words: what the node's branch is named from.
    pub task: Option<String>,
}

impl SpawnRequest {
    /// Whether this node may change nothing: a reviewer, or a read-only step.
    pub fn is_read_only(&self) -> bool {
        self.read_only || self.review.is_some()
    }
}

/// What a child's second life is reconstructed from — all of it read off the journal, none of it
/// from a caller. See [`SpawnRequest::resume`].
#[derive(Clone)]
pub struct ChildResume {
    /// The node's own id, reused so the relaunch is a second lifetime and not a second node.
    pub agent_id: AgentId,
    /// The harness's own name for the conversation, handed back verbatim — or `None` where the
    /// harness has none to hand back: a row whose session exists only once the model has replied
    /// ([`marion_harness::spec::Resume::written_once_replied`]), for a node lost before its first
    /// reply. That node starts again in place, under its id and in its tree, with its task.
    pub session: Option<String>,
    /// The tree the session was created in, from the node's `SessionObserved`. A harness resumes a
    /// session only from the cwd that created it, and the caller has already proved this one is
    /// still on disk.
    pub workspace: Workspace,
    /// What the node's earlier runs recorded spending (`ReplayedNode::usage`) — the total a row
    /// whose counters run over the session subtracts (`UsageMeter::resumed_from`).
    pub usage: Option<TokenUsage>,
    /// What the node's repository-config trust was held to, from its intent: carried, never
    /// re-taken, since the node may have written its tree since.
    pub trust: TrustRecord,
}

/// The node whose `spawn` this is — §6.1 step 2's gates read the **caller's** agent type, never
/// the child's just-resolved one.
///
/// One struct rather than three loose arguments because the three travel together and are wrong
/// apart: `agent_id` stamps `TaskContract.requester` (§9), `agent_type` carries the `max_depth` /
/// `max_concurrent_children` the gates read (§3.1), and `depth` is the position in the tree the
/// child's is derived from. Passing the *child's* type here would make the concurrency gate
/// vacuous — the child has no children yet — which is the mistake
/// [`marion_core::agent_type::check_spawn_gates`]'s signature already exists to prevent.
///
/// A root builds one of these from what `marion run` minted; a child's bridge rebuilds it from the
/// per-server MCP `env` block marion wrote (`marion_harness::AGENT_ID_ENV` and friends), because
/// marion is not the bridge's parent and that declaration is the only channel there is.
#[derive(Debug, Clone)]
pub struct Caller {
    /// `TaskContract.requester` (§9): the caller's own `AgentId`.
    pub agent_id: String,
    pub agent_type: AgentType,
    /// The caller's depth, **root = 0**. The child lands at `depth + 1`.
    pub depth: u32,
    /// **How many children of this caller are live and unreaped right now** — §6.1 step 2's
    /// concurrency gate reads exactly this, and it is a field rather than a constant since
    /// backgrounding landed.
    ///
    /// It was `LIVE_CHILDREN_OF_A_SYNCHRONOUS_CALLER: u32 = 0`, a constant whose own doc comment
    /// said *"this constant is the one place to revisit when backgrounding lands"*. The reasoning
    /// that justified the zero was true and is now false: `spawn` ran the child to completion
    /// before returning, and the bridge answered one JSON-RPC line at a time, so a caller could
    /// not have a second live child. A backgrounded `spawn` returns while its child runs, so it
    /// can — and 0 is never `>= 4`, which means leaving the constant would have left
    /// `max_concurrent_children` inert on the very change that made it bind.
    ///
    /// It belongs on `Caller` because it is a fact *about the caller*, exactly as `depth` and
    /// `agent_type` are, and §6.1 step 2 reads all three off the same node. Living here also means
    /// [`Caller::root`] answers it once for every test and call site that does not background.
    ///
    /// **The count has two sources, and which one is right depends on who owns the node.** The
    /// argument that used to sit here — that the bridge's own [`crate::background::Background`] is
    /// the complete set by construction, and that a journal read cannot see a child started but
    /// not yet journaled `Spawned` — was true and its second half is now false. §11 item 28 step 1
    /// journals `SpawnIntent` before every side effect, so a child is in the journal from the first
    /// instant it exists. `background.rs`'s module docs carry the whole inversion.
    ///
    /// A caller reached through a **bridge** still fills this from that bridge's table, because
    /// that process follows no journal. A caller reached through the **supervisor's**
    /// `agent/spawn` fills it from the registry (`handler::RegistryHandle::live_children_of`),
    /// which is exact, survives a restart, and can see a sibling this caller's own bridge never
    /// started.
    pub live_children: u32,
}

impl Caller {
    /// The root of a tree: depth 0, which §6.1 step 2 says the gates are simply inapplicable to
    /// (it has no parent to have been gated by). Its own `spawn` is gated like anyone else's.
    pub fn root(agent_id: impl Into<String>, agent_type: AgentType) -> Self {
        Self {
            agent_id: agent_id.into(),
            agent_type,
            // The same constant `root::prepare` writes into the root's own declaration, not a
            // second literal beside it: two spellings of "the root is 0" could disagree.
            depth: crate::depth::ROOT_DEPTH,
            // A caller that is not going through a bridge has no background table to count, and a
            // `marion run` root calling this has not spawned anything yet. Zero is the measurement,
            // not the old constant's assumption: the bridge overwrites it from
            // `Background::live_children` on every `spawn` it serves.
            live_children: 0,
        }
    }
}

/// **Who asked for a contracted node**: a node, through its own bridge, or the operator directly.
///
/// Both get the same node — a worktree, a contract, verification, usage on the record — through
/// the one spawn path ([`run_spawn_watched`]). They differ in what bounds it:
///
/// * a **node**'s child is gated by its caller's type and depth (§6.1 step 2) and may hold no more
///   authority than its caller (`marion_harness::authority`);
/// * the **operator**'s is the implicit root above it, at [`crate::depth::ROOT_DEPTH`]: there is no
///   caller's type to gate by or to bound the node's authority, so the node holds its requested
///   type's authority, bounded by the type's own scope ceiling and the operator's config — whether
///   its own children may be wider than it ([`crate::user_config`]). Its tree's agent types are
///   read from the repository it was asked for, once, as a root's are, and its type is that
///   tree's top: its `max_depth` bounds its descendants.
#[derive(Debug, Clone)]
pub enum Requester {
    /// Boxed for its size: a caller carries its whole agent type.
    Node(Box<Caller>),
    /// `marion mcp`, `marion run --worktree`, `marion race`. `allow_wider_children` is the
    /// operator's own `--allow-wider-children` for this node's tree.
    Operator { allow_wider_children: bool },
}

/// [`TaskContract::requester`] for a node the operator asked for directly: not a node's id, because
/// no node asked.
pub const OPERATOR_REQUESTER: &str = "operator";

impl Requester {
    /// The contract's requester.
    pub fn id(&self) -> AgentId {
        match self {
            Requester::Node(c) => AgentId(c.agent_id.clone()),
            Requester::Operator { .. } => AgentId(OPERATOR_REQUESTER.into()),
        }
    }

    /// The node's parent in the tree: the calling node, or none — a top-level entry.
    pub fn parent_id(&self) -> Option<AgentId> {
        match self {
            Requester::Node(c) => Some(AgentId(c.agent_id.clone())),
            Requester::Operator { .. } => None,
        }
    }

    /// The requester's depth; the node lands one below it.
    pub fn depth(&self) -> u32 {
        match self {
            Requester::Node(c) => c.depth,
            Requester::Operator { .. } => crate::depth::ROOT_DEPTH,
        }
    }
}

impl From<Caller> for Requester {
    fn from(caller: Caller) -> Self {
        Requester::Node(Box::new(caller))
    }
}

/// Where `LIVE_CHILDREN_OF_A_SYNCHRONOUS_CALLER` went, since §11 item 23, `MILESTONES.md` and
/// `spawn::SpawnError` all cite that name and a reader grepping it should land somewhere.
///
/// It was a `u32 = 0` whose own doc said *"this constant is the one place to revisit when
/// backgrounding lands"*. Backgrounding landed; the count is now [`Caller::live_children`], read
/// from the bridge's [`crate::background::Background`] table, and that field carries the reasoning.
///
/// `Clone` here is part of the same change: a backgrounded child's thread owns its environment
/// outright rather than borrowing the bridge's stack frame.
///
/// **Everything here is a property of the supervisor, not of a spawn.** That is now a checkable
/// claim rather than a habit: `repo` used to sit at the top of this struct and it was the one field
/// that failed the test — see [`SpawnRequest::repo`] for what a supervisor-wide repository does to
/// a linked worktree's children. What is left is derivable by a detached stage 3 from what §5.7
/// already tells it (`project_dir` from `(state, project root)`, `bridge` from
/// `current_exe`) or is carried to it explicitly on argv (`base_url`, `auth`).
#[derive(Clone)]
pub struct Env {
    pub project_dir: ProjectDir,
    /// `<state>` of §4.3 — the directory [`Self::project_dir`] is a `<project-hash>` inside.
    ///
    /// **Carried rather than recovered from `project_dir.path().parent()`.** That derivation is
    /// true by construction today and is exactly the kind of fact a later `ProjectDir` constructor
    /// could quietly falsify, and what depends on it is not internal: it is `MARION_STATE_DIR` in every
    /// node's MCP declaration (`marion_harness::SpawnCtx::state_dir`), which is how that node's own
    /// bridge finds this project again. A supervisor is told `<state>` on its argv (`detach::Launch`)
    /// and a bridge reads it from its declaration, so both already have it; this is where the two
    /// meet.
    pub state: PathBuf,
    /// **The project root this supervisor serves** — §2's key, the git common dir. Carried so a
    /// `node/resume` can reconstruct a lost **root**'s launch, whose cwd and worktree base is
    /// exactly this directory. It is **not** a spawn input: a child's tree is its own
    /// [`SpawnRequest::repo`] resolved from the caller's node entry (a linked worktree branches its
    /// children off its own HEAD, not this one), so nothing on the `agent/spawn` path reads it.
    pub project_root: PathBuf,
    pub bridge: PathBuf,
    /// The canned provider's base URL, `None` where marion overrides no endpoint (`Auth::Inherited`)
    /// and each harness resolves its own.
    pub base_url: Option<String>,
    /// Whether children present a credential marion minted or the operator's own login.
    pub auth: Auth,
    /// **Whether this supervisor puts its nodes under marion's own OS sandbox**, wherever a
    /// node's row, its auth and the host allow ([`marion_harness::os_sandbox`]). `true` unless the
    /// operator started marion with `MARION_SANDBOX=off`
    /// ([`marion_harness::os_sandbox::enabled_by_operator`]); a node's containment is judged by
    /// the same flag, so turning it off loosens no label.
    pub os_sandbox: bool,
}

pub struct CommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
    /// The run was ended at an instant a line's hook asked for ([`LineStep::EndBy`]), before its
    /// own bound.
    pub ended_early: bool,
    /// A pipe was still open when the drain bound expired, so the captured bytes are a prefix of
    /// what the child wrote. Recorded, never silent (design §6.7).
    pub capture_truncated: bool,
}

/// The credential a spawned child presents to marion's own endpoint.
///
/// Not a secret and not checked by anything: the endpoint is marion's canned provider or its proxy,
/// which authenticates nothing. It exists because a harness can refuse to *start* over an absent
/// credential — see the `api_key` field in [`run_spawn`]'s `LaunchSpec` — and because codex's
/// generated config names a variable that has to hold something (`env_key =
/// "MARION_PROVIDER_KEY"`, compiled from this field by codex's row).
pub const PLACEHOLDER_API_KEY: &str = "dummy";

/// A pipe drain that can be stopped while the pipe is still open.
///
/// The thread never blocks in `read`: it waits in `poll(2)` on the pipe **and on its stop flag's
/// descriptor**, with no timeout, and reads only bytes it knows are there. So an idle drain costs
/// no wakeups, a stop request is honoured the moment it is made, and the thread *exits* — it is not
/// detached and left wedged. That matters because `spawn` is called repeatedly by a long-lived
/// supervisor: one leaked thread (and one leaked fd, and its buffer) per timed-out spawn would be
/// its own unbounded leak, traded for the hang it fixed.
pub(crate) struct Drain {
    handle: thread::JoinHandle<(Vec<u8>, bool)>,
    stop: Arc<crate::wake::Flag>,
    /// Closed by the thread as it returns, so [`Self::finish`] waits for it on a channel with the
    /// deadline as its only timeout.
    done: std::sync::mpsc::Receiver<()>,
}

impl Drain {
    pub(crate) fn start<R: Read + AsRawFd + Send + 'static>(pipe: R) -> Self {
        Self::start_with_lines(pipe, None, None)
    }

    /// [`Self::start`], and every **complete line** forwarded on `lines` as it lands — the live
    /// seam the `LaunchOnly` path otherwise lacks. The drain thread only forwards; whoever holds the
    /// receiver reads it on its own thread, so nothing a caller does with a line has to be `Send`.
    /// Bytes after the last newline are forwarded at EOF, so a stream whose final frame has no
    /// trailing newline is not read one frame short. The whole capture is still returned by
    /// [`Self::finish`]: the lines are a copy, not a diversion.
    ///
    /// `wake`, when given, is rung after every forward (and at the end), so a caller waiting in its
    /// own `poll` for lines learns of them at once.
    pub(crate) fn start_with_lines<R: Read + AsRawFd + Send + 'static>(
        mut pipe: R,
        lines: Option<std::sync::mpsc::Sender<String>>,
        wake: Option<Arc<crate::wake::Pipe>>,
    ) -> Self {
        let stop = Arc::new(crate::wake::Flag::new());
        let flag = Arc::clone(&stop);
        let (done_tx, done) = std::sync::mpsc::channel::<()>();
        let handle = thread::spawn(move || {
            // Dropped on every return, which is what `finish` waits for.
            let _done = done_tx;
            let ring = || {
                if let Some(wake) = &wake {
                    wake.wake();
                }
            };
            // SAFETY: `pipe` owns the descriptor for the whole of this thread.
            let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(pipe.as_raw_fd()) };
            let mut bytes = Vec::new();
            let mut buf = [0u8; 8192];
            // The start of the first byte not yet forwarded as part of a line.
            let mut forwarded = 0usize;
            loop {
                if flag.load(Ordering::SeqCst) {
                    // Abandoned with the pipe still open: what we have is a prefix.
                    return (bytes, false);
                }
                // Readable, hung up, errored, or the stop was raised. An interrupted wait reports
                // nothing ready and comes round again.
                if !crate::wake::wait_until(&[Some(fd), flag.fd()], None)[0] {
                    continue;
                }
                // Readable, hung up, or errored. Only `read` can tell the three apart, and with a
                // single reader it cannot block now.
                match pipe.read(&mut buf) {
                    Ok(0) => {
                        // EOF: every write end is closed.
                        forward_lines(lines.as_ref(), &bytes, &mut forwarded, true);
                        ring();
                        return (bytes, true);
                    }
                    Ok(n) => {
                        bytes.extend_from_slice(&buf[..n]);
                        if forward_lines(lines.as_ref(), &bytes, &mut forwarded, false) {
                            ring();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return (bytes, false),
                }
            }
        });
        Self { handle, stop, done }
    }

    /// Collect the drained bytes, waiting no later than `deadline` for a natural EOF.
    ///
    /// Returns `(bytes, complete)`; `complete` is false exactly when the pipe was still open at the
    /// deadline, i.e. when the capture is a prefix. The wait is one receive on the thread's
    /// completion channel, bounded by what is left of the deadline; a stop raised past it wakes the
    /// thread's `poll`, so the join is immediate.
    pub(crate) fn finish(self, deadline: Instant) -> (Vec<u8>, bool) {
        let _ = self
            .done
            .recv_timeout(deadline.saturating_duration_since(Instant::now()));
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap_or((Vec::new(), false))
    }
}

/// Forward every complete line in `bytes[*forwarded..]` on `lines`, advancing `forwarded` past
/// them. At EOF the bytes after the last newline are forwarded too, so a stream whose final frame
/// has no trailing newline is not read one frame short. A `None` sender forwards nothing. Whether
/// anything was forwarded.
fn forward_lines(
    lines: Option<&std::sync::mpsc::Sender<String>>,
    bytes: &[u8],
    forwarded: &mut usize,
    at_eof: bool,
) -> bool {
    let Some(tx) = lines else { return false };
    let from = *forwarded;
    while let Some(nl) = bytes[*forwarded..].iter().position(|b| *b == b'\n') {
        let line = &bytes[*forwarded..*forwarded + nl];
        let _ = tx.send(String::from_utf8_lossy(line).into_owned());
        *forwarded += nl + 1;
    }
    if at_eof && *forwarded < bytes.len() {
        let _ = tx.send(String::from_utf8_lossy(&bytes[*forwarded..]).into_owned());
        *forwarded = bytes.len();
    }
    *forwarded > from
}

/// Run `command` to completion or to `timeout`, whichever comes first, killing its whole
/// descendant tree on expiry. Public because the end-to-end test bounds a real `marion run` with
/// it: a test that leaked a `claude`, a `codex` and their tool-call grandchildren would be the
/// very failure S7 exists for, and this is the one implementation in the workspace that has been
/// measured to leave no survivors.
pub fn run_bounded(
    command: &mut SysCommand,
    timeout: StdDuration,
) -> Result<CommandOutput, SpawnError> {
    run_bounded_with(
        command,
        timeout,
        kill_process_tree,
        AfterExit::ReapOnly,
        None,
        None,
    )
}

/// §6.7's default bound for one verification command: killed on expiry with `timed_out: true`.
pub const VERIFICATION_TIMEOUT: StdDuration = StdDuration::from_secs(300);

/// §5.4's `verification` lines as the [`Command`]s the contract records: each line is one
/// `sh -c <line>` in `cwd`, under [`VERIFICATION_TIMEOUT`], in the parent's order.
///
/// Built before anything runs, so the contract carries what was *asked for* even where nothing
/// ran (a timed-out child gets no verification, see `run_spawn`) — "asked for and never run" and
/// "never asked for" are the two answers the old hardcoded `verification: vec![]` could not tell
/// apart.
///
/// `sandbox` is the child's row's own sandbox, where it has one
/// ([`marion_harness::containment::verify_prefix`]): the line then runs as `<program> <prefix…>
/// sh -c <line>`, kept to the workspace exactly as the child was, and the contract records that
/// command. `None` runs it as the operator.
pub fn verification_commands(
    lines: &[String],
    cwd: &Path,
    sandbox: Option<&(&str, Vec<String>)>,
) -> Vec<Command> {
    lines
        .iter()
        .map(|line| {
            let sh = ["sh".to_string(), "-c".into(), line.clone()];
            let (program, args) = match sandbox {
                Some((program, prefix)) => (
                    program.to_string(),
                    prefix.iter().cloned().chain(sh).collect(),
                ),
                None => (sh[0].clone(), sh[1..].to_vec()),
            };
            Command {
                program,
                args,
                cwd: cwd.to_path_buf(),
                timeout: Duration::from_secs(VERIFICATION_TIMEOUT.as_secs()),
            }
        })
        .collect()
}

/// **What a verification process must not inherit**: marion's own variables (a node token, the
/// state directory, a bridge's identity), every provider key, and every variable that would point
/// its git at another repository ([`marion_harness::env_filter::is_git_redirect`]). A verification
/// line is the parent's words run over the child's work — a `cargo test` whose `build.rs` the
/// child wrote — so it runs with none of marion's credentials in reach, contained or not, and its
/// git acts on the child's tree.
pub fn is_withheld_from_verification(key: &str) -> bool {
    key.starts_with("MARION_")
        || key.ends_with("_API_KEY")
        || key.ends_with("_AUTH_TOKEN")
        || marion_harness::env_filter::is_git_redirect(key)
}

/// **marion's own sandbox a verification line runs under**: the plan the node itself ran under,
/// and the node's own `TMPDIR`, which the plan leaves writable. A line the child's work can steer
/// (a test's build script) is then kept to what the child could write.
#[derive(Clone, Copy)]
pub struct VerifyUnder<'a> {
    pub plan: &'a marion_harness::os_sandbox::SandboxPlan,
    pub tmpdir: &'a Path,
}

/// The process one verification [`Command`] runs as: its program, arguments and directory, under
/// `under` where the node ran under marion's sandbox, with every variable
/// [`is_withheld_from_verification`] names removed from what it inherits.
pub fn verification_process(command: &Command, under: Option<VerifyUnder<'_>>) -> SysCommand {
    let mut sys = match under {
        Some(u) => {
            let mut sys = u.plan.command(&command.program, &command.args, u.tmpdir);
            sys.env(marion_harness::invocation::TMPDIR_ENV, u.tmpdir);
            sys
        }
        None => {
            let mut sys = SysCommand::new(&command.program);
            sys.args(&command.args);
            sys
        }
    };
    sys.current_dir(&command.cwd);
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(is_withheld_from_verification) {
            sys.env_remove(&key);
        }
    }
    sys
}

/// Run `commands` one after another, in order, each bounded as [`run_bounded`] bounds a command,
/// so an expired one is killed with its whole process group. Sequential on purpose: `cargo build`
/// before `cargo test` is the ordinary shape, and a later line must see what an earlier one wrote.
///
/// **Each line is self-contained.** Its session is ended when it exits
/// (`AfterExit::EndSession`), as on expiry: what it left running in the background (`cargo test
/// &`, a server it started) goes with it, so a later line cannot rely on a server an earlier one
/// left up, and nothing outlives the run that asked for it.
///
/// Every stream is recorded `Capped::whole`: the persisted contract is the uncapped record
/// (`cross_product.rs` asserts it) and `cap_for_return` alone shortens the copy handed back. A
/// command that could not be started at all is an outcome too — `exit_code: None`, the error in
/// `stderr` — never a gap in the evidence, which would read as "one fewer command was asked
/// for".
pub fn run_verification(
    commands: &[Command],
    under: Option<VerifyUnder<'_>>,
) -> Vec<CommandOutcome> {
    commands
        .iter()
        .map(|command| {
            let started = Instant::now();
            let mut sys = verification_process(command, under);
            let (exit_code, stdout, stderr, timed_out) = match run_bounded_with(
                &mut sys,
                command.timeout.0,
                kill_process_tree,
                AfterExit::EndSession,
                None,
                None,
            ) {
                Ok(out) => (
                    out.code,
                    String::from_utf8_lossy(&out.stdout).into_owned(),
                    String::from_utf8_lossy(&out.stderr).into_owned(),
                    out.timed_out,
                ),
                Err(e) => (None, String::new(), e.to_string(), false),
            };
            CommandOutcome {
                command: command.clone(),
                exit_code,
                stdout: Capped::whole(stdout),
                stderr: Capped::whole(stderr),
                duration: Millis(started.elapsed()),
                timed_out,
            }
        })
        .collect()
}

/// §5.4's evidence for one child: [`run_verification`] over `commands`, or nothing at all for a
/// child marion cut short.
///
/// **A child that had reported is verified however marion then stopped it**
/// ([`ChildOutcome::stop_after_report`]): the work it reported is what the commands judge, and a
/// turn that ran on after the report is not a reason to leave the contract without evidence.
///
/// **Otherwise the condition is `timed_out`, and only that.** It is the one field both child drivers set
/// exactly when marion ended the run for its own reasons: `run_bounded` sets it on the deadline
/// kill of a pty or headless child, and `acp_child::finish` sets it from `marion_cut_it_short`,
/// the caller's attributed statement that the turn did not finish. Such a workspace is whatever
/// the kill left, and evidence gathered over it would be judged against work that never finished.
///
/// `signal` is deliberately *not* consulted. This used to skip on `signal.is_some()` as well, and
/// that silently disabled verification for every ACP child: an ACP agent is a long-lived stdio
/// server that marion itself shuts down after the turn — stdin EOF, then SIGINT, then the group
/// kill — so its exit carries a signal on every ordinary run (`AcpRun::exit` documents that the
/// status describes marion's shutdown, not the turn). A live opencode child finished `Ok` with
/// `evidence: []` beside three verification lines. For a pty child a signal that is not marion's
/// timeout is something else's kill; the commands still run over what the child left, and their
/// outcomes are recorded so the contract judges the work rather than guessing at it.
pub fn verification_evidence(
    outcome: &ChildOutcome,
    commands: &[Command],
    under: Option<VerifyUnder<'_>>,
) -> Vec<CommandOutcome> {
    if outcome.timed_out && outcome.stop_after_report() == crate::spawn::StopAfterReport::No {
        vec![]
    } else {
        run_verification(commands, under)
    }
}

/// [`run_bounded`], plus the pid of the process it started, handed over at the instant it exists,
/// and each stdout line as it lands.
///
/// The counterpart of [`crate::duplex::DuplexSpec::on_started`], and it exists for exactly the same
/// reason: §6.1 step 7's confirmation belongs to the caller, but only this function knows the pid
/// and only this function knows when there is one. A separate entry point rather than a fourth
/// parameter on [`run_bounded`] — that signature is public, has callers outside `run_spawn`, and
/// widening it would make every one of them state an absence they have nothing to say about.
///
/// `on_line` is the `LaunchOnly` path's one live seam, and it exists for a node that never reaches
/// its capture: the harness names its session in its first frame, and a node whose supervisor is
/// lost mid-run is exactly the node a resume needs that name for. Called on the caller's thread,
/// between polls of the child, so the capture returned afterwards is still whole.
/// A live stdout line's hook, which says what the line asks of the run ([`LineStep`]).
pub(crate) type LineHook<'a> = &'a dyn Fn(&str) -> LineStep;

/// **What a live stdout line asks of the run it was read from** ([`LineHook`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineStep {
    /// Nothing: the run goes on.
    Continue,
    /// End the run now (marion kills the tree).
    Stop,
    /// End the run at this instant if it has not ended by then and it is earlier than the run's
    /// own bound (marion kills the tree, and the run's output says it ended so,
    /// [`CommandOutput::ended_early`]): the grace a turn has after its report
    /// ([`crate::inbox::AfterReport`]). The earliest one asked for holds.
    EndBy(Instant),
}

pub(crate) fn run_bounded_watched(
    command: &mut SysCommand,
    timeout: StdDuration,
    on_started: &dyn Fn(i32),
    on_line: Option<LineHook<'_>>,
) -> Result<CommandOutput, SpawnError> {
    run_bounded_with(
        command,
        timeout,
        kill_process_tree,
        AfterExit::EndSession,
        Some(on_started),
        on_line,
    )
}

/// What [`run_bounded_with`] does once its child is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterExit {
    /// A node ([`run_bounded_watched`]) or a verification line ([`run_verification`]): everything
    /// left in its session ends with it ([`crate::kill::end_node`]). A verification line is a
    /// node's evidence, and what it forked is the node's leftover, as on expiry.
    EndSession,
    /// A command marion runs for itself ([`run_bounded`]): a version probe, a login status, a
    /// session listing. Reaped alone: a daemon it started on purpose is the operator's.
    ReapOnly,
}

/// `run_bounded` with the expiry kill injected, so tests can run the path where the sweep *fails*
/// to reach an escapee — the case whose liveness must not depend on the sweep.
fn run_bounded_with(
    command: &mut SysCommand,
    timeout: StdDuration,
    kill_tree: fn(i32),
    after: AfterExit,
    on_started: Option<&dyn Fn(i32)>,
    on_line: Option<LineHook<'_>>,
) -> Result<CommandOutput, SpawnError> {
    crate::kill::lead_own_session(command);
    crate::node_limits::apply(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = crate::spawn_receive_gate::SPAWN_RECEIVE_GATE.spawn(command)?;
    // **Before the pipes are drained, let alone before the process is waited on.** Everything below
    // this line can block for the child's whole lifetime, so a hook called anywhere else would be
    // reporting the existence of a process the caller had already finished with — see
    // [`run_bounded_watched`].
    if let Some(started) = on_started {
        started(child.id() as i32);
    }
    let stdout = child.stdout.take().expect("stdout was piped");
    let stderr = child.stderr.take().expect("stderr was piped");
    // The line channel exists only when someone listens; a drain nobody reads would otherwise
    // buffer the whole stream twice.
    let (lines_tx, lines_rx) = match on_line {
        Some(_) => {
            let (tx, rx) = std::sync::mpsc::channel();
            (Some(tx), Some(rx))
        }
        None => (None, None),
    };
    // Rung by the stdout drain after it forwards lines, so the wait below wakes for them. Only
    // when someone listens; `None` inside if no descriptor could be had (lines are then looked at
    // on the degraded re-check).
    let lines_wake = on_line.map(|_| crate::wake::Pipe::new().ok().map(Arc::new));
    let stdout_drain = Drain::start_with_lines(stdout, lines_tx, lines_wake.clone().flatten());
    let stderr_drain = Drain::start(stderr);
    // `Stop` from the hook: the caller read a line that ends the run now; `EndBy`, one that ends
    // it by an earlier instant than its bound. Every line is still delivered, so the live view
    // misses nothing said before the kill.
    let deliver_lines = |by: &mut Option<Instant>| {
        let mut stop = false;
        if let (Some(hook), Some(rx)) = (on_line, &lines_rx) {
            for line in rx.try_iter() {
                match hook(&line) {
                    LineStep::Continue => {}
                    LineStep::Stop => stop = true,
                    LineStep::EndBy(at) => *by = Some(by.map_or(at, |b| b.min(at))),
                }
            }
        }
        stop
    };

    // **`checked_add`, because the child is already running by this line.** `Instant + Duration`
    // panics on overflow, and every escape from this function from here on abandons the process
    // started four lines above — `Child`'s `Drop` does not kill it. `run_spawn` clamps its caller's
    // number to [`MAX_TIMEOUT_SECS`] before it ever gets here, so this is unreachable through the
    // bridge; it is kept because `run_bounded` is `pub`, has callers that are not `run_spawn` (the
    // end-to-end test bounds a real `marion run` with it), and a public function whose liveness
    // depends on an invariant enforced by one of its callers is a defect waiting for the second one.
    //
    // The fallback is the cap rather than `Instant::now()`: saturating to *now* would kill a
    // healthy child instantly, turning an unrepresentable request into the most aggressive possible
    // answer, and saturating to "never" would leave the process unbounded — the failure this whole
    // function exists to prevent. The cap is the only choice that is both finite and honest.
    let deadline = Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(|| Instant::now() + StdDuration::from_secs(MAX_TIMEOUT_SECS));
    // Event-driven: the wait between looks ends on the child's exit, a forwarded line, or the
    // deadline — never on a timer.
    let exit = crate::wake::ProcExit::new(child.id() as i32);
    // The child is waited on unreaped until the loop ends, so its pid names it alone while the
    // kill below, and a node's session sweep, address it.
    let mut exited = false;
    // The earlier end a line asked for, if one did.
    let mut early: Option<Instant> = None;
    let (timed_out, ended_early) = loop {
        if let Some(Some(wake)) = &lines_wake {
            wake.drain();
        }
        if deliver_lines(&mut early) {
            kill_tree(child.id() as i32);
            break (false, false);
        }
        if exited {
            break (false, false);
        }
        let bound = early.filter(|e| *e < deadline);
        if Instant::now() >= bound.unwrap_or(deadline) {
            kill_tree(child.id() as i32);
            break (bound.is_none(), bound.is_some());
        }
        let lines = lines_wake
            .as_ref()
            .map(|wake| wake.as_ref().map(|w| w.fd()));
        exited = crate::wake::step_child(
            &child,
            &exit,
            lines.as_slice(),
            Some(bound.unwrap_or(deadline)),
        )?;
    };
    // **A node is over, so is everything in its session.** The leader led a session of its own
    // (above), and a child it left behind keeps that session: copilot's npm launcher exits on
    // SIGTERM and leaves its platform binary running. Swept before the leader's reap
    // (`end_node`), while its pid still pins the session id.
    let status = match after {
        AfterExit::EndSession => crate::kill::end_node(&mut child)?,
        AfterExit::ReapOnly => child.wait()?,
    };
    // The child is reaped; anything still holding a write end is an escapee. One deadline for both
    // drains, so the total wait is `DRAIN_GRACE`, not twice it.
    let drain_deadline = Instant::now() + DRAIN_GRACE;
    let (stdout, stdout_complete) = stdout_drain.finish(drain_deadline);
    let (stderr, stderr_complete) = stderr_drain.finish(drain_deadline);
    // Whatever landed between the last poll and the drain's end, including a final unterminated
    // line: the live view sees every line the capture does.
    let _ = deliver_lines(&mut early);
    Ok(CommandOutput {
        stdout,
        stderr,
        code: status.code(),
        signal: status.signal(),
        timed_out,
        ended_early,
        capture_truncated: !(stdout_complete && stderr_complete),
    })
}

/// Append the drain-bound truncation to a `ProcessExit.description`, keeping what
/// `build_contract` already derived. §6.7's rule for caps — shortening is always *recorded* — read
/// onto the one shortening that happens outside the cap machinery.
fn note_truncated_capture(description: &str) -> String {
    format!(
        "{description}; output capture truncated: a pipe was still held open {} s after the child \
         was reaped, so stdout/stderr are a prefix",
        DRAIN_GRACE.as_secs()
    )
}

/// **The node is over: its contract to disk, then the journal's terminal record.**
///
/// One function because the two are one rule, and a rule spread over two statements in the middle of
/// a five-hundred-line launcher is a rule that gets reordered by someone fixing something else — which
/// is how it came to be the wrong way round. Named, it can also be tested, which the inline version
/// could not be: the difference between the right order and the wrong one is purely temporal, so the
/// only way to see it is from inside the window (see `at_contract_write`).
///
/// **`ended_by_kill` leaves the terminal record to the kill.** A node marion ended on an operator's
/// kill already has one coming — the killer's `KillConfirmed`, §6.7's `Exited(Cancelled)` — and an
/// `Exited` written here as well would be a second terminal record for one end, folding in over the
/// confirmation in whichever order the two happened to land. See [`SpawnObserver::process_ended`].
fn persist_contract_then_record_exit(
    project_dir: &ProjectDir,
    agent_dir: &AgentDir,
    agent_id: &AgentId,
    contract: &TaskContract,
    ended_by_kill: bool,
) -> Result<TaskContract, SpawnError> {
    let persisted = persist_then_cap(agent_dir, contract);
    if let Some(completion) = contract.completion.as_ref().filter(|_| !ended_by_kill) {
        crate::journal::record(
            project_dir,
            RecordKind::Exited(Exited {
                agent_id: agent_id.clone(),
                status: completion.status,
                exit: completion.exit.clone(),
            }),
        );
    }
    persisted
}

fn persist_then_cap(agent: &AgentDir, contract: &TaskContract) -> Result<TaskContract, SpawnError> {
    // **The one instant the ordering rule is about.** See [`at_contract_write`]: the test that
    // guards `Exited`-after-the-contract reads the journal from here, because the window is far
    // too narrow to sample from outside.
    #[cfg(test)]
    at_contract_write::fire();
    let mut body = serde_json::to_vec_pretty(contract)?;
    body.push(b'\n');
    // `contracts/` is the node's to write on Linux, where Landlock grants the whole agent dir.
    crate::agent_fs::AgentFs::open(agent.path())?
        .replace(&agent.contract(&contract.task_id), &body)?;
    Ok(cap_for_return(contract.clone()))
}

/// **The instant the contract is about to be written**, so the ordering around it can be *observed*
/// rather than raced for.
///
/// The rule [`persist_contract_then_record_exit`] enforces is temporal: the journal's terminal
/// record must not exist yet at this point. In production the window is one `create` plus one
/// `write`, far too narrow to sample from outside — a test that polled would pass against the
/// broken order most of the time, and a test that usually passes against the defect is worse than
/// no test. So the seam offers the one instant that matters and the test looks at the journal from
/// inside it.
///
/// **Thread-local, not process-wide**, for the reason `handler.rs`'s injected panic gives and one
/// more: the lib tests share one process and run in parallel, so a hook that outlived its test
/// would fire inside an unrelated spawn — and a hook installed in a `static` fires inside an
/// unrelated spawn *while its own test is still running*. That second case is not hypothetical. A
/// global hook was invoked by every other test's contract write, on that test's thread, against
/// *this* test's journal; once this test's own terminal record was on disk any such foreign firing
/// latched the observation `true` and failed the assertion, so the rule's guard flaked under load
/// precisely because it was watching the whole process instead of its own call. The observer
/// belongs to the thread that performs the write it is about. It clears on drop, including on an
/// unwind.
#[cfg(test)]
pub(crate) mod at_contract_write {
    use std::cell::RefCell;

    type Hook = Box<dyn Fn() + 'static>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(crate) fn fire() {
        HOOK.with(|h| {
            if let Some(f) = h.borrow().as_ref() {
                f();
            }
        });
    }

    pub(crate) struct Installed(());

    impl Drop for Installed {
        fn drop(&mut self) {
            HOOK.with(|h| *h.borrow_mut() = None);
        }
    }

    pub(crate) fn install(f: impl Fn() + 'static) -> Installed {
        HOOK.with(|h| *h.borrow_mut() = Some(Box::new(f)));
        Installed(())
    }
}

/// Which model a spawn runs on: **the request, else the agent type's default, else none**.
///
/// Optional rather than required, and this is the one decision here with a real alternative. Making
/// it required would have forced every caller — including the two harnesses that have always run
/// without one — to name a model, changing `codex exec`'s measured argv for nothing and giving
/// `spawn`'s schema a mandatory field two of its four harnesses cannot use. Optional-with-a-default
/// keeps codex and claude-code byte-identical (both resolve to `None`, exactly what they passed
/// before) while making gemini and opencode launchable without the caller having to know which
/// harness needs what.
///
/// It follows §3.1's precedent for tools rather than inventing one. Tool names are *"marion's
/// vocabulary, and the mapping is part of the adapter contract"*; so is this. The name here is what
/// the request or the type asked for, in marion's terms; the **adapter** maps it to that harness's
/// own spelling — a bare id for gemini's `-m`, a `provider/model` pair that opencode's argv and its
/// generated provider block must both repeat, `--model` for Claude Code, and *nothing at all* for
/// codex, whose `exec` surface takes no model argument. And, as with `allowed_tools`, the contract
/// records **the compiled value, not the asked-for one**: `TaskContract.child.model` is read off
/// the compiled `Invocation`, so a codex contract records `None` however loudly a caller asked.
///
/// On a live run the type's default is [`AgentType::default_model`]'s: one that names marion's
/// canned plumbing is dropped, so the harness uses the operator's own default model.
///
/// [`AgentType::default_model`]: marion_core::agent_type::AgentType::default_model
fn resolve_model(
    req: &SpawnRequest,
    agent_type: &marion_core::agent_type::AgentType,
    auth: Auth,
) -> Option<String> {
    req.model
        .clone()
        .or_else(|| agent_type.default_model(auth == Auth::Canned))
}

/// The `request_id` a node's `initialize` goes out with — **one derivation, three readers**.
///
/// The driver waits on it (`DuplexSpec::init_id`), and `events::EventSink` needs the *same* string
/// to recognise the one `control_response` §5.2 forbids journaling verbatim. Two spellings of this
/// would mean the sink withholding a frame the driver never sent, or — worse, and silently — not
/// withholding the one it did.
pub(crate) fn init_request_id(agent_id: &AgentId) -> String {
    format!("marion-init-{}", agent_id.0)
}

/// Ask a harness what version it is, **under a deadline**, degrading to `"unknown"` rather than
/// hanging.
///
/// Driven through [`run_bounded`] rather than `Command::output` for the one property `output` does
/// not have: `output` blocks until the process closes its pipes, with no bound and no way out. A
/// harness that hangs here — or that forks something holding the write end — stalled `run_spawn`
/// forever, after the child had already run and been reaped. `run_bounded` gives it
/// [`HARNESS_VERSION_TIMEOUT`] and kills its whole process group on expiry, which is the same
/// treatment the child itself gets and for the same reason.
///
/// A timed-out, failed or refused probe is `"unknown"`, never an error: the version is a field in
/// an audit record, and losing a whole node's contract because a version string did not arrive
/// would trade a large truth for a small one.
///
/// **Read once per binary, not once per spawn** ([`VersionCache`]): a fan-out of twenty children
/// of one harness used to fork twenty `--version` probes of the same unchanged file.
pub(crate) fn harness_version(program: &str, harness: marion_core::harness::Harness) -> String {
    harness_version_within(program, harness, HARNESS_VERSION_TIMEOUT)
}

/// **The release a launch is compiled against** ([`marion_harness::adapter::Extras::release`]):
/// the row's program's [`harness_version`], asked only of a row that renders a token some releases
/// take and others refuse ([`marion_harness::spec::Arg::FromRelease`]), and
/// [`Release::Unread`](marion_harness::spec::Release::Unread) for every other row and wherever the
/// probe did not answer. Reading it never fails, so a launch can be prepared on a machine without
/// the program; starting the process is what an unread release refuses, on a row that reads one
/// ([`marion_harness::adapter::launchable_at`], asked by [`declare_and_compile`] and by a root's
/// launch). The same cached probe the audit record reads, so the release compiled against is the
/// one recorded.
pub fn launch_release(
    adapter: &dyn marion_harness::HarnessAdapter,
) -> marion_harness::spec::Release {
    let spec = adapter.spec();
    match spec.program.filter(|_| spec.reads_release()) {
        Some(program) => release_in(&harness_version(program, adapter.harness())),
        None => marion_harness::spec::Release::Unread,
    }
}

/// **The agent type a headless launch of `ty` runs as**: `ty` itself, unless its row drives a
/// headless node of the installed release through an ACP agent on the same binary
/// ([`marion_harness::spec::HeadlessLane`]) — opencode 2.x through `opencode acp` — and then `ty`
/// bound to that agent under the protocol's row, its name and every other field unchanged, so the
/// journal, the contract and a resume all name the lane the node ran on. The release is the row's
/// program's cached `--version` ([`harness_version`]); one that did not answer keeps the row's
/// own lane, whose launch refuses it. Asked once per launch, before anything reads the harness.
pub fn on_headless_lane(
    ty: marion_core::agent_type::AgentType,
) -> marion_core::agent_type::AgentType {
    on_headless_lane_at(ty, &LaneRelease::Installed)
}

/// **The release a headless launch's lane is chosen at** ([`on_headless_lane_at`]): the one
/// installed, which every launch asks, or one stated, which a test pins so the lane it prepares
/// on does not depend on the release of a harness the machine running it has on `PATH`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LaneRelease {
    /// The row's program's cached `--version` ([`harness_version`]).
    #[default]
    Installed,
    /// This release, whatever is installed.
    Stated(marion_harness::spec::Release),
}

/// [`on_headless_lane`] at the release `at` names.
pub fn on_headless_lane_at(
    ty: marion_core::agent_type::AgentType,
    at: &LaneRelease,
) -> marion_core::agent_type::AgentType {
    let row = marion_harness::adapter::harness_spec(ty.harness);
    if ty.acp_agent.is_some() || row.headless_lane == marion_harness::spec::HeadlessLane::Own {
        return ty;
    }
    let release = lane_release_read(ty.harness, at);
    on_lane_at(ty, &release)
}

/// **The release `at` names for a row of `harness`**: the stated one, or the row's program's cached
/// `--version` ([`harness_version`]), unread where the row has no program or the probe did not
/// answer. What [`on_headless_lane_at`] picks a lane at, and what a refusal that names the lane
/// quotes.
pub(crate) fn lane_release_read(
    harness: marion_core::harness::Harness,
    at: &LaneRelease,
) -> marion_harness::spec::Release {
    match at {
        LaneRelease::Stated(release) => release.clone(),
        LaneRelease::Installed => marion_harness::adapter::harness_spec(harness)
            .program
            .map_or(marion_harness::spec::Release::Unread, |p| {
                release_in(&harness_version(p, harness))
            }),
    }
}

/// [`on_headless_lane`] at a release already read.
pub(crate) fn on_lane_at(
    ty: marion_core::agent_type::AgentType,
    release: &marion_harness::spec::Release,
) -> marion_core::agent_type::AgentType {
    let lane = marion_harness::adapter::harness_spec(ty.harness).headless_lane;
    match lane
        .acp_agent_at(release)
        .filter(|_| ty.acp_agent.is_none())
    {
        Some(agent) => marion_core::agent_type::AgentType {
            harness: marion_core::harness::Harness::Acp,
            acp_agent: Some(agent.to_string()),
            ..ty
        },
        None => ty,
    }
}

/// **The release a `--version` answer names, as an [`Arg::FromRelease`] floor compares it**: the
/// `major.minor.patch` token ([`marion_harness::probe::version_in`], the reading every version gate
/// makes), not the whole line. opencode 2.x answers `opencode v2.2.6`, which no floor parses, so
/// carrying the line rendered every 2.x launch without its `--standalone` and attached the node to
/// the operator's background service. An answer with no such token, or none at all (`"unknown"`),
/// is unread.
///
/// [`Arg::FromRelease`]: marion_harness::spec::Arg::FromRelease
pub(crate) fn release_in(answer: &str) -> marion_harness::spec::Release {
    use marion_harness::spec::Release;
    marion_harness::probe::version_in(answer)
        .map_or(Release::Unread, |r| Release::Known(r.to_string()))
}

/// [`harness_version`] under `bound` rather than [`HARNESS_VERSION_TIMEOUT`]. The bound is a
/// parameter so a test of what the probe carries or caches is not also a test of how fast the
/// machine schedules a shell: under a loaded machine a fake `--version` can miss a 5 s bound,
/// which is the degradation the bound exists for, not a fault in what the test asserts.
pub(crate) fn harness_version_within(
    program: &str,
    harness: marion_core::harness::Harness,
    bound: StdDuration,
) -> String {
    let identity = BinaryIdentity::of(program);
    if let Some(version) = identity
        .as_ref()
        .and_then(|id| VERSION_CACHE.get(id, harness))
    {
        return version;
    }
    let version = probe_version(program, harness, bound);
    if let (Some(id), Some(v)) = (identity, &version) {
        VERSION_CACHE.put(id, harness, v.clone());
    }
    version.unwrap_or_else(|| "unknown".into())
}

/// One `--version` probe under `bound`, uncached: the version line, or `None` for anything else.
fn probe_version(
    program: &str,
    harness: marion_core::harness::Harness,
    bound: StdDuration,
) -> Option<String> {
    let mut probe = version_probe(program, harness).ok()?;
    run_bounded(&mut probe.command, bound)
        .ok()
        .filter(|o| !o.timed_out && o.code == Some(0))
        .and_then(|o| version_line(&String::from_utf8_lossy(&o.stdout)))
}

/// `<program> --version` as every marion probe runs it: under the harness row's no-self-update
/// switch, whatever its shape ([`marion_harness::probe`]) — or not at all, where the row's binary
/// may update itself and no switch is known. Without it copilot 1.0.83 downloads a newer build and
/// answers with *that* version, and gemini 0.53.0 updated the operator's install. The doctor and
/// every spawn's audit probe build their command here; keep the returned probe alive until the
/// child exits, since it owns a document switch's settings file.
pub(crate) fn version_probe(
    program: impl AsRef<std::ffi::OsStr>,
    harness: marion_core::harness::Harness,
) -> Result<marion_harness::probe::VersionProbe, marion_harness::probe::ProbeError> {
    marion_harness::probe::version_probe(marion_harness::adapter::harness_spec(harness), program)
}

/// Which file a program names, and which *contents* of it: a binary replaced on disk is a
/// different identity, so its version is read again.
///
/// The canonical path (symlinks resolved, so an installer's `current` link moving to a new release
/// is a new path) plus the file's inode, size, mtime and ctime. mtime alone is not enough: npm
/// extracts every package file with the same fixed mtime, so two releases' same-sized entry
/// scripts would collide; a replaced file has a new inode, and any write moves ctime, which no
/// installer can set back.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BinaryIdentity {
    path: std::path::PathBuf,
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl BinaryIdentity {
    /// Resolved the way the probe will resolve it — through this process's `PATH` for a bare
    /// name. `None` where the program cannot be found; such a probe runs uncached.
    fn of(program: &str) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let path = crate::doctor::which(program)?;
        let m = std::fs::metadata(&path).ok()?;
        Some(Self {
            path,
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
        })
    }
}

/// The process-wide cache behind [`harness_version`]: one entry per `(path, harness)`, holding
/// the identity it was read at. Keyed by path and harness rather than by the whole identity so a
/// replaced binary **overwrites** its entry — the map is bounded by the distinct harness programs
/// this process has run, never by how often they changed. The harness is in the key because the
/// probe itself is the row's: the same file probed as two harnesses runs two different commands.
///
/// Only a version actually read is stored. A timeout or a failed exit is re-probed next time, so
/// a binary that was slow once under load is not recorded as `"unknown"` for the process's life.
/// The lock is never held across a probe; two concurrent first spawns may both probe, and agree.
static VERSION_CACHE: VersionCache = VersionCache(std::sync::LazyLock::new(Default::default));

type VersionKey = (std::path::PathBuf, marion_core::harness::Harness);

struct VersionCache(
    std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<VersionKey, (BinaryIdentity, String)>>,
    >,
);

impl VersionCache {
    fn get(&self, id: &BinaryIdentity, harness: marion_core::harness::Harness) -> Option<String> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&(id.path.clone(), harness))
            .filter(|(seen, _)| seen == id)
            .map(|(_, version)| version.clone())
    }

    fn put(&self, id: BinaryIdentity, harness: marion_core::harness::Harness, version: String) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.insert((id.path.clone(), harness), (id, version));
    }
}

/// The line of a `--version` output that names the version: the first non-blank one, trimmed.
///
/// Generic across every harness rather than a per-harness branch — the version is the first thing
/// each of them prints, and anything after it is advice (`copilot` follows
/// `GitHub Copilot CLI 1.0.83.` with `Run 'copilot update' to check for updates.`). Before this the
/// contract's `child.version` carried the whole output, so a copilot child's audit record named
/// its version in two lines. `None` where nothing was printed at all.
fn version_line(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

/// What one child run produced, in the two terms `build_contract` needs: what the harness wrote,
/// and what marion observed of the process. One shape for both launch paths, so nothing downstream
/// has to know which one ran.
struct ChildRun {
    stdout: String,
    stderr: String,
    exit: ChildExit,
    capture_truncated: bool,
    /// `tool_name` of each permission marion denied on this child's behalf. Always empty on the
    /// `LaunchOnly` path, which has no control plane for an ask to arrive on; populated on the
    /// duplex path, where Claude Code really does ask (see [`duplex_child`]). Carried out here
    /// because `run_spawn` journals them — before this field existed `DuplexOutcome`'s copy was
    /// dropped on the floor and a child's denial appeared in no contract and no journal record.
    denied_permissions: Vec<String>,
    /// marion ended the run itself on a frame that said it had failed already — a refused
    /// credential the harness was retrying ([`marion_harness::HarnessAdapter::auth_refusal`]) —
    /// with the harness's words. `None` for a run that ended on its own or on its bound.
    stopped: Option<String>,
    /// Where in `stdout` the process's last delivered turn begins: 0 for a process that took one
    /// turn, later for a typed lane that took more. What the last turn said is from here on.
    last_turn_at: usize,
    /// Where the last turn stood toward the node's report when its lane left it
    /// ([`crate::inbox::AfterReport`]).
    after_report: crate::inbox::AfterReport,
    /// When the last report a turn of this process made arrived: the instant its lane's
    /// [`crate::inbox::AfterReport`] armed. `None` where no turn reported.
    reported_at: Option<SystemTime>,
}

impl ChildRun {
    /// What the process wrote in its last turn ([`Self::last_turn_at`] onwards).
    fn last_turn(&self) -> &str {
        self.stdout.get(self.last_turn_at..).unwrap_or(&self.stdout)
    }
}

/// **The final words of a turn that did not report**, for the contract to quote as marion's
/// (`ChildOutcome::unreported_tail`) — `None` when `stretch` holds the report, or no words.
fn unreported_tail(
    adapter: &(dyn marion_harness::HarnessAdapter + Send + Sync),
    stretch: &str,
) -> Option<String> {
    if adapter.reported(stretch) {
        None
    } else {
        adapter.final_words(stretch)
    }
}

/// **A run marion ended on a refused credential failed, and says so**: where the stream made no
/// failure claim of its own, marion's reason is the claim, so the contract reads `Failed` in the
/// harness's words rather than a bare signal.
fn note_stopped(outcome: &mut ChildOutcome, run: &ChildRun) {
    if outcome.failure.is_none() {
        outcome.failure = run.stopped.clone().map(stopped_words);
    }
}

/// What a run marion ended on a refused credential says of itself.
pub(crate) fn stopped_words(why: String) -> String {
    format!("marion ended the run: the harness was retrying a refused credential ({why})")
}

/// **Every credential an endpoint node held, removed from what it wrote**: the provider's key, and on
/// a translated route the gateway's bearer the harness was handed instead.
fn redact_run(
    run: &mut ChildRun,
    endpoint: Option<&crate::endpoint::Endpoint>,
    gateway: Option<&crate::gateway::Gateway>,
) {
    let held = endpoint
        .and_then(|e| e.key.as_ref())
        .into_iter()
        .chain(gateway.map(|g| g.bearer()));
    for key in held {
        run.stdout = crate::endpoint::redact(&run.stdout, key.expose());
        run.stderr = crate::endpoint::redact(&run.stderr, key.expose());
    }
}

/// What a failed attempt relaunches on, where it relaunches at all.
pub(crate) enum Next {
    /// The endpoint's next stated API key.
    Credential(crate::endpoint::Endpoint),
    /// The next profile the agent type listed, by index into the node's profiles.
    Profile(usize),
}

/// **The node's billing**: an endpoint node spends an API key, and every other node the operator's
/// own login — a subscription, whether or not it runs on a profile.
pub(crate) fn billing(endpoint: Option<&crate::endpoint::Endpoint>) -> marion_harness::Billing {
    match endpoint {
        Some(_) => marion_harness::Billing::ApiKey,
        None => marion_harness::Billing::Subscription,
    }
}

/// **What a finished attempt said about why it failed** — the one classifier, read through the
/// row ([`marion_harness::HarnessAdapter::failure_cause`]): its stderr, its stream's own failure
/// claim and the provider errors the row's grammar reads off its stream, with the node's billing.
/// A run killed on its wall clock while the harness retried is read the same way: the retries
/// said why (claude's `api_retry` carries the status on every attempt).
fn attempt_cause(
    adapter: &(dyn marion_harness::HarnessAdapter + Send + Sync),
    run: &ChildRun,
    stream_failure: Option<&str>,
    endpoint: Option<&crate::endpoint::Endpoint>,
) -> Option<marion_core::contract::FailureCause> {
    let said = format!("{}\n{}", run.stderr, stream_failure.unwrap_or_default());
    adapter
        .failure_cause(&said, &run.stdout, billing(endpoint))
        .map(|c| scrubbed(c, endpoint))
}

/// **A cause as it may be kept**: the harness's line it quotes made one line safe to journal, to
/// print and to hand a parent agent (`Scrubber::one_line`), with the node's own endpoint key
/// masked beside every key shape — a vendor's error can echo the key it refused, and a key with
/// no known shape is caught only by its value.
pub(crate) fn scrubbed(
    cause: marion_core::contract::FailureCause,
    endpoint: Option<&crate::endpoint::Endpoint>,
) -> marion_core::contract::FailureCause {
    let scrub = crate::export::scrub::Scrubber::from_process(endpoint.and_then(|e| e.key.clone()));
    cause.map_line(|line| scrub.one_line(line))
}

/// **A child attempt, as the relaunch policy reads it**: the cause it failed on, from the one
/// classifier — or `None` for any run that must stand as it is.
///
/// A child is a relaunch candidate when every one of these holds: the process ended on its own,
/// with wall clock left to spend; it failed (a nonzero exit or a stream that says so) with no
/// report and nothing changed in its worktree — the evidence available that no turn of it
/// succeeded. A root's evidence is read by `root`'s own gatherer; both then go to [`relaunch_on`].
#[allow(clippy::too_many_arguments)]
fn next_attempt(
    endpoint: Option<&crate::endpoint::Endpoint>,
    profiles: &crate::profiles::Launch,
    at: usize,
    run: &ChildRun,
    adapter: &(dyn marion_harness::HarnessAdapter + Send + Sync),
    wt: crate::spawn::Tree<'_>,
    base: Option<&Oid>,
    remaining: StdDuration,
) -> Option<(Next, marion_core::contract::FailureCause)> {
    if run.exit.timed_out || remaining.is_zero() {
        return None;
    }
    let stream = adapter.parse_stream(&run.stdout, run.exit);
    // A run marion stopped on a refused credential failed, whatever exit its driver reports (a
    // typed driver's turn exit is the session's, code 0).
    let failed = run.exit.code != Some(0) || stream.failure.is_some() || run.stopped.is_some();
    if !failed || stream.narrative.is_some() {
        return None;
    }
    if base.is_some_and(|b| changed_paths(wt, b).map_or(true, |c| !c.is_empty())) {
        return None;
    }
    let cause = attempt_cause(adapter, run, stream.failure.as_deref(), endpoint)?;
    Some((relaunch_on(endpoint, profiles, at, &cause)?, cause))
}

/// **The one relaunch policy**, for a child and a root alike: given an attempt that failed before
/// any turn of it succeeded, and the cause the one classifier read, what it relaunches on — `None`
/// where it must stand as it ended.
///
/// * an **endpoint** node rotates to its next stated API key on a rate limit, a refused key or an
///   outage — each credential tried once;
/// * a node on the operator's **own login** fails over to the next profile its type listed on an
///   auth failure only (a root lists one profile, so never);
/// * a **usage limit** relaunches nothing, on either: it is reported and never worked around.
pub(crate) fn relaunch_on(
    endpoint: Option<&crate::endpoint::Endpoint>,
    profiles: &crate::profiles::Launch,
    at: usize,
    cause: &marion_core::contract::FailureCause,
) -> Option<Next> {
    use marion_core::contract::FailureCause;
    match (endpoint, cause) {
        (
            Some(ep),
            FailureCause::RateLimit { .. }
            | FailureCause::Auth { .. }
            | FailureCause::Outage { .. },
        ) if !ep.fallbacks.is_empty() => {
            // A store that cannot be read now is no reason to lose the failed run's own record:
            // the run stands as it ended, and the failure it recorded says why.
            Some(Next::Credential(
                crate::endpoint::next_for_launch(ep).ok().flatten()?,
            ))
        }
        (None, FailureCause::Auth { .. }) => Some(Next::Profile(profiles.next_after(at)?)),
        _ => None,
    }
}

/// **The readiness marker a relaunch must not inherit.** The failed attempt's bridge touched it; left
/// in place, it would let the prompt reach the next attempt before that attempt's own bridge has
/// the tool list. Found on the profile failover (`ccf06a3`); the credential rotation relaunches the
/// same way and needs the same.
pub(crate) fn clear_ready_marker(marker: Option<&Path>) {
    if let Some(m) = marker {
        let _ = std::fs::remove_file(m);
    }
}

/// **The one turn of a `LaunchOnly` process, held to the rule every turn lane shares after a report**
/// ([`crate::inbox::AfterReport`]): its stream is kept until it reports (and only until then), and
/// the line that carries the report gives the instant the run must have ended by.
pub(crate) struct ReportWatch {
    grace: StdDuration,
    after: std::cell::Cell<crate::inbox::AfterReport>,
    turn: std::cell::RefCell<String>,
    reported_at: std::cell::Cell<Option<SystemTime>>,
}

impl ReportWatch {
    pub(crate) fn new(grace: StdDuration) -> Self {
        ReportWatch {
            grace,
            after: Default::default(),
            turn: Default::default(),
            reported_at: Default::default(),
        }
    }

    /// When the turn's report arrived: the instant the grace armed. `None` where it has not.
    pub(crate) fn reported_at(&self) -> Option<SystemTime> {
        self.reported_at.get()
    }

    /// Take `line`: the grace's end, the one time a line arms it (`reported` reads the turn's
    /// stream the row's way), and `None` otherwise.
    pub(crate) fn line(&self, line: &str, reported: impl FnOnce(&str) -> bool) -> Option<Instant> {
        let was = self.after.get();
        if was != crate::inbox::AfterReport::Unreported {
            return None;
        }
        let mut turn = self.turn.borrow_mut();
        turn.push_str(line);
        turn.push('\n');
        let now = was.after_line(line, self.grace, || reported(&turn));
        self.after.set(now);
        self.reported_at
            .set(now.reported_at().or(self.reported_at.get()));
        match now {
            crate::inbox::AfterReport::Grace { until, .. } => {
                // Read for the last time: what the turn says from here on is not kept twice.
                *turn = String::new();
                Some(until)
            }
            crate::inbox::AfterReport::Unreported | crate::inbox::AfterReport::Spent => None,
        }
    }
}

/// The `LaunchOnly` child, **unchanged**: the prompt is already in argv, so there is nothing to
/// withhold and nothing to steer. codex, gemini and opencode all declare
/// `launch_only_with_protocol_events()` and all take this path; §6.1 step 8 asserts their MCP
/// readiness *post hoc* from their own streams instead.
///
/// A line the row reads as a refused credential ([`marion_harness::HarnessAdapter::auth_refusal`])
/// ends the run at once: no retry heals one, and codex, copilot and the rest retry a 401 before
/// giving up (S37). Rate limits and outages are left to the harness's backoff.
fn launch_only_child(
    inv: &Invocation,
    tmpdir: &Path,
    bound: StdDuration,
    on_started: &dyn Fn(i32),
    session: &crate::session_watch::SessionWatch<'_>,
    events: Option<&crate::events::EventSink>,
    adapter: &(dyn marion_harness::HarnessAdapter + Send + Sync),
) -> Result<ChildRun, SpawnError> {
    let mut cmd = inv.command(tmpdir);
    // **Recorded as it lands**, so a running child's `events.jsonl` already says what it has done
    // — `status`'s peek reads it — and a child killed on its wall clock has recorded everything it
    // said before the kill. The capture this returns is still whole, and is not recorded again:
    // every child path records its lines live, so nothing is read back after the fact.
    // An endpoint node's key is scrubbed by the sink itself (`EventSink::scrub_key`), on this
    // live seam as on every other, before a line is kept.
    let stopped: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    let watch = ReportWatch::new(crate::inbox::REPORT_GRACE);
    let on_line = |line: &str| {
        if let Some(es) = events {
            es.record_line(line);
        }
        session.observe_line(line);
        let armed = watch.line(line, |turn| adapter.reported(turn));
        let refusal = serde_json::from_str::<serde_json::Value>(line.trim())
            .ok()
            .and_then(|frame| adapter.auth_refusal(&frame));
        match (refusal, armed) {
            (Some(why), _) => {
                stopped.borrow_mut().get_or_insert(why);
                LineStep::Stop
            }
            (None, Some(until)) => LineStep::EndBy(until),
            (None, None) => LineStep::Continue,
        }
    };
    let output = run_bounded_watched(&mut cmd, bound, on_started, Some(&on_line));
    // The process is over, however it ended: what it spent is settled, and a continuation's frames
    // are the next generation's.
    if let Some(es) = events {
        es.end_generation();
    }
    let output = output?;
    Ok(ChildRun {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        exit: ChildExit {
            code: output.code,
            signal: output.signal,
            timed_out: output.timed_out,
        },
        capture_truncated: output.capture_truncated,
        // No control plane, so no ask can reach marion at all: the prompt is already in argv and
        // there is no channel afterwards. An absence by construction, not an empty measurement.
        denied_permissions: vec![],
        stopped: stopped.into_inner(),
        // One turn per process on this path: a next one is a new generation.
        last_turn_at: 0,
        after_report: match output.ended_early {
            true => crate::inbox::AfterReport::Spent,
            false => crate::inbox::AfterReport::Unreported,
        },
        reported_at: watch.reported_at(),
    })
}

/// The **duplex child**: §6.1 step 8's gate, then the prompt as a `user` frame.
///
/// Driven by [`crate::duplex`], which is the same code `marion run` drives a duplex *root* with —
/// deliberately, because the gate is normative for any launcher driving Claude Code headlessly and
/// a second implementation of it here would be exactly the drift §9 warns about. What a child adds
/// is what a child *is*: a contract, and a wall clock its contract records (`timeout_secs`) — the
/// same kind of bound a root runs under.
///
/// **An ask is reachable here, and it is denied at once.** There is one compile path for a Claude
/// Code node — `ClaudeCodeAdapter::compile` over `claude_code::SPEC` — and it emits
/// `--permission-prompt-tool stdio` **unconditionally**, guarded by its own test
/// (`permission_prompt_tool_is_set_or_can_use_tool_never_fires`). A duplex child is compiled with
/// `--tools ""` plus exactly one allowlisted verb (`report`), so **every other tool call it makes
/// asks**. marion has nobody to ask, so the driver denies the ask the moment it arrives and the
/// node proceeds, on a child exactly as on a root (§9): holding it could only spend the task's own
/// wall clock and turn a run that should have been `Ok` into `TimedOut`. The denial leaves a
/// `PermissionDenied` record.
/// What a child's duplex launch needs beyond its compiled [`Invocation`] — the node, rather than the
/// program.
///
/// A struct because these travel together and always have: they are one node's identity, its
/// turn and its bounds, and every one of them is read straight into a [`DuplexSpec`] field. Passing
/// them positionally was already at the edge of readable and went over it when recording landed.
struct ChildDuplex<'a> {
    agent_id: &'a AgentId,
    /// The node's own `TMPDIR` ([`crate::node_tmp`]).
    tmpdir: &'a Path,
    ready_file: &'a Path,
    prompt: &'a str,
    bound: StdDuration,
    depth: u32,
    /// Where this node's stream is recorded, or `None` if nothing is recording it (§7.3.3).
    events: Option<&'a crate::events::EventSink>,
    /// §6.1 step 7's confirmation, run at the instant the child's process exists. Not `Option`
    /// here the way it is on [`DuplexSpec`]: a child marion journals an intent for is a child
    /// marion must journal a confirmation for, so this path has nothing to say about an absence.
    on_started: &'a dyn Fn(i32),
    /// The watch for the frame that names this node's harness session.
    session: &'a crate::session_watch::SessionWatch<'a>,
    /// The node's inbox, for its turns after the first ([`DuplexSpec::turns`]).
    turns: Option<crate::inbox::TurnFeed>,
    /// The frames that end the run now ([`DuplexSpec::stop_on`]).
    stop_on: &'a dyn Fn(&serde_json::Value) -> Option<String>,
    /// What the child's pipes speak ([`DuplexSpec::dialect`]).
    dialect: duplex::Dialect,
    /// The row's headless abort verb ([`DuplexSpec::abort`]).
    abort: marion_harness::spec::AbortVerb,
    /// What the child's harness costs to start ([`marion_harness::spec::Boot`]): how long it may
    /// take to have marion's tool list before the run is refused (§6.1 step 8), capped at the
    /// child's own bound — a child may not spend longer waiting to be ready than it may live.
    boot: marion_harness::spec::Boot,
}

fn duplex_child(inv: &Invocation, child: ChildDuplex<'_>) -> Result<ChildRun, SpawnError> {
    let ChildDuplex {
        agent_id,
        tmpdir,
        ready_file,
        prompt,
        bound,
        depth,
        events,
        on_started,
        session,
        turns,
        stop_on,
        dialect,
        abort,
        boot,
    } = child;
    let mut cmd = inv.command(tmpdir);
    // **A sink that writes to a file, never to stdout** — which is what makes this path's long-held
    // `sink: None` safe to lift. This runs inside `marion-supervisor`, whose stdout *is* the stdio
    // MCP stream the root harness parses, so the rule was never "no sink"; it was "nothing that
    // writes to marion's stdout". `EventSink` writes to `<agent-dir>/events.jsonl` and nowhere else,
    // and `a_child_run_writes_not_one_byte_of_the_nodes_stream_to_marions_own_stdout` is asserted
    // against a run that *has* one, so the invariant is proved rather than preserved by absence.
    //
    // Live rather than recovered from `out.stdout` afterwards, because this path genuinely has a
    // live seam and §4.1's `observed_live` should be true only when it is. It also means a run
    // killed on its wall clock has already recorded everything it said before the kill.
    // The session watch rides the same sink: a `SessionObserved` is a journal record, not a byte
    // of the node's stream, so the stdout invariant above is untouched by it.
    let record = |ev: duplex::StreamEvent<'_>| {
        if let Some(es) = events {
            es.record(ev);
        }
        session.observe_event(ev);
    };
    let sink = Some(&record as duplex::StreamSink<'_>);
    let out = duplex::run_duplex(
        &mut cmd,
        &DuplexSpec {
            ready_file,
            prompt,
            init_id: init_request_id(agent_id),
            mcp_ready_timeout: boot.budget().min(bound),
            // The child's own depth, not the caller's — the same value its bridge is told, so the
            // driver and the bridge answer the same question about the same node.
            depth,
            wall_clock: Some(bound),
            sink,
            on_started: Some(on_started),
            turns,
            stop_on: Some(stop_on),
            dialect,
            abort,
        },
    )?;
    Ok(ChildRun {
        stdout: out.stdout,
        stderr: out.stderr,
        exit: ChildExit {
            code: out.exit_code,
            signal: out.signal,
            timed_out: out.timed_out,
        },
        // The duplex reader consumes the pipe inline and stops at the terminal frame, so there is
        // no abandoned drain and nothing to record as short.
        capture_truncated: false,
        denied_permissions: out.denied_permissions,
        stopped: out.stopped,
        last_turn_at: out.last_turn_at,
        after_report: out.after_report,
        reported_at: out.reported_at,
    })
}

/// Resolves a written [`SpawnIntent`] as an **abort** unless the spawn path reaches its own
/// terminal record.
///
/// A guard rather than a line before each `return`, because `run_spawn` leaves through a dozen `?`
/// operators — the worktree, the config writes, `compile`, the child's own driver — and any one of
/// them that left the intent unresolved would produce precisely the node §7.2 forbids: one that
/// *looks* like a node marion lost, when in fact marion decided its fate and simply never said so.
/// `Drop` catches every one of those exits, plus a panic, which no explicit call site can.
///
/// The reason is generic by default because the error is gone by the time `Drop` runs — a `?` has
/// already moved it into the caller's `Err`. That is the honest trade: the journal records *that*
/// marion abandoned the spawn (which is what replay needs, and what keeps the node out of
/// `unresolved()`), and the error itself reaches the caller, who is the one who can act on it.
///
/// **Except where the refusal is marion's own sentence**, which is worth more than "marion left".
/// An adapter that refuses to compile a launch — codex asked for a `read` tool it has none of —
/// says which tool on which harness, and a `?` routed through [`Self::filed`] keeps that sentence
/// for the record while still returning the error untouched. The root path already journals its
/// refusals this way (`root.rs` writes `e.to_string()` into its `SpawnAborted`); this is the child
/// path catching up at the one site whose sentence a reader most needs.
struct AbortOnDrop<'a> {
    project: &'a ProjectDir,
    agent_id: AgentId,
    armed: bool,
    /// The refusal's own words, when a `?` passed through [`Self::filed`]; `None` is the generic
    /// reason above.
    reason: Option<String>,
}

impl AbortOnDrop<'_> {
    /// Pass a fallible step's result through, remembering its error's sentence for the abort
    /// record. The error itself is returned exactly as it was: this files a copy, not a diversion.
    fn filed<T>(&mut self, result: Result<T, SpawnError>) -> Result<T, SpawnError> {
        if let Err(e) = &result {
            self.reason = Some(e.to_string());
        }
        result
    }
}

impl Drop for AbortOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            let reason = self.reason.take().unwrap_or_else(|| {
                "marion stopped before the child reached a final state; the error went back to the \
                 caller"
                    .into()
            });
            crate::journal::record(
                self.project,
                RecordKind::SpawnAborted(SpawnAborted {
                    agent_id: self.agent_id.clone(),
                    reason,
                }),
            );
        }
    }
}

/// **Whoever owns this node's lifecycle, watching the spawn from outside it.**
///
/// `run_spawn` is a blocking call that returns a finished node. That was the whole story while
/// every caller *was* the owner — `marion run` holds the root for its entire turn, and the bridge
/// holds a backgrounded child on a thread of its own. §11 item 28 moves ownership into the
/// supervisor, and a supervisor that learned a node's identity from the **return value** would
/// learn it after the node had run: too late to answer `agent/spawn`, too late to mint the node a
/// capability, and too late to hold a handle on it.
///
/// So two facts are pushed out at the instant they become true, and each hook is placed *before*
/// the thing it is about becomes irreversible:
///
/// * [`Self::identified`] — the node has an identity and nothing else. Its `SpawnIntent` is
///   fsynced and no side effect has been taken: no worktree, no config document, no process. The
///   token it returns is written into the declaration a few lines later, so minting it here is
///   what makes it reach the one file the node's own bridge reads.
/// * [`Self::started`] — a process exists and this is its pid, at the same instant step 1's
///   `Spawned { pid: Some(_) }` is journaled. An owner that answers its caller when this fires is
///   making a claim the journal already backs, rather than one it is about to.
///
/// **Not a channel, and not a return value.** A channel would let the spawn proceed past a point
/// the owner has not yet recorded; the declaration is written between the two hooks, so
/// `identified` has to be answered *synchronously* or the token is decided after the file that
/// carries it. `&dyn` for [`crate::duplex::DuplexSpec::on_started`]'s reason.
///
/// Neither hook may block or panic. Both run on the spawning thread inside the node's own critical
/// path — a hook that blocks delays a real process's launch, and one that panics unwinds through
/// `AbortOnDrop`, journaling `SpawnAborted` for a node that was fine.
pub trait SpawnObserver: Sync {
    /// The node's identity, the instant it has one and nothing more. Returns §5.4's per-node
    /// capability token to write into its declaration, or `None` for an owner that mints none.
    fn identified(&self, agent_id: &AgentId) -> Option<Secret>;
    /// A process exists. `pid` is a signal target, not an identity — see the `Spawned` writer below
    /// and `restart.rs` for why those are different claims.
    fn started(&self, agent_id: &AgentId, pid: i32);
    /// **The node's inbox, for its driver** — the queue `node/steer` and a background child's end
    /// land in, bound to this node, or `None` for an owner that keeps none. A typed-turn driver
    /// delivers from it at the node's turn boundaries (and mid-turn where the row folds); with
    /// `None` it takes the one turn it was launched with, as before.
    fn turn_source(
        &self,
        _agent_id: &AgentId,
    ) -> Option<std::sync::Arc<dyn crate::inbox::TurnSource>> {
        None
    }
    /// **The branch marion recorded for the node whose tree is `tree`** — the worktree a caller
    /// runs in, whose uncommitted work its child is cut from. Asked of whoever holds the tree,
    /// never of the tree itself, whose HEAD the node can point anywhere. `None` for an owner that
    /// records none, and then no work is carried.
    fn recorded_branch(&self, _tree: &Path) -> Option<String> {
        None
    }
    /// **What the node `agent_id`'s repository-config trust is held to**
    /// ([`marion_core::journal::TrustRecord`]), as it recorded at its launch — what a node it
    /// spawns inherits. `None` for an owner that records none, and then the child takes its own
    /// at its launch.
    fn trust_record(&self, _agent_id: &AgentId) -> Option<TrustRecord> {
        None
    }
    /// The node `agent_id`'s [`TrustRecord`], decided before its process exists: kept by an owner
    /// for [`Self::trust_record`].
    fn trust_recorded(&self, _agent_id: &AgentId, _record: &TrustRecord) {}
    /// **§7.6's subtree scan, answered by whoever holds the tree.** The live descendants of
    /// `agent_id` — the whole subtree, in the gating sense `descendant_gate::live_descendants`
    /// states — or `None` for an owner that holds no registry and so cannot see the tree at all.
    ///
    /// `None` and `Some(vec![])` are different answers on purpose: the second is a check that ran
    /// and found nothing, the first is a check that could not run. Defaulted to `None` so an owner
    /// that cannot look never reports a clean bill of health by failing to.
    ///
    /// Unlike the two hooks above this **may block the spawning thread**: the gate's hold polls it
    /// until the descendants are terminal or the node's bound expires, which is §7.6 step 3.
    fn live_descendants(&self, _agent_id: &AgentId) -> Option<Vec<AgentId>> {
        None
    }
    /// **Asked once, the instant the node's process has ended and before anything terminal is
    /// written: did marion end it on an operator's kill?** `true` is the same kind of fact as the
    /// driver's own `timed_out` — marion's attributed act, known to marion rather than read off the
    /// exit — except that the kill came from outside this thread (`node/kill`, or `session/quit`'s
    /// KillTree). The node then ends `Cancelled` (§6.7), and its terminal record is the killer's
    /// `KillConfirmed`, never an `Exited` of this thread's.
    ///
    /// Asking also settles the race the other way: once this has answered `false`, the owner
    /// refuses a kill of the node rather than signalling a process already reaped. Defaulted to
    /// `false` for an owner that cannot be asked to kill anything.
    ///
    /// `reported`: the node's stream holds its report. A budget's stop that arrives after it is an
    /// overrun beside the node's result, not a cancellation of it ([`Self::marion_end`]).
    fn process_ended(&self, _agent_id: &AgentId, _reported: bool) -> bool {
        false
    }
    /// **How marion ended the node** — who for, and the signal it sent — or the budget stop its
    /// report overtook, settling nothing: what the contract says of the end. `None` for a node
    /// marion did not end.
    fn marion_end(&self, _agent_id: &AgentId) -> Option<MarionEnd> {
        None
    }
    /// **Who marion ended the node for** — an operator's kill, or a cancel and who asked for it —
    /// **without** settling anything: the check between one launch attempt and the next (a key
    /// rotation), where [`Self::process_ended`]'s answer would make the next attempt unkillable,
    /// and what the cancelled contract names. `None` for a node nobody ended.
    fn ended_by(&self, _agent_id: &AgentId) -> Option<marion_core::journal::CancelBy> {
        None
    }
    /// **Where a node's sink publishes its live spend** ([`crate::spending`]), or `None` for an
    /// owner that shows no live figures — its node's figure still reaches the contract and the
    /// journal when it ends.
    fn spending(&self) -> Option<std::sync::Arc<crate::spending::Spending>> {
        None
    }
    /// **The tree the node runs in, the instant it is chosen** — the tree the node's own children
    /// will branch from. A worktree child's children branch from its worktree (and from the work in
    /// it, `spawn::make_worktree`), not from the tree its parent named. Defaulted to nothing for an
    /// owner whose node has no children to hand it to.
    fn workspace_chosen(&self, _agent_id: &AgentId, _workspace: &Workspace) {}
}

/// The observer for a caller that owns the node **by holding this call** — which is every caller
/// but the supervisor's `agent/spawn`.
///
/// `marion run` blocks on the root for its whole turn and the bridge holds a backgrounded child on
/// a thread it owns, so both already know everything these hooks announce. Neither mints a token:
/// §5.4's capability is bound to a node whose lifecycle the *supervisor* owns, and a token minted
/// by a process that is about to exit would be a credential with nothing behind it.
pub struct Unwatched;

impl SpawnObserver for Unwatched {
    fn identified(&self, _: &AgentId) -> Option<Secret> {
        None
    }
    fn started(&self, _: &AgentId, _: i32) {}
}

/// [`run_spawn_watched`] for a caller that owns the node by holding this call.
///
/// Kept as the name with the plain signature — rather than making every caller pass [`Unwatched`] —
/// for the reason [`run_bounded`] keeps its own next to `run_bounded_watched`: it is `pub`, it
/// has callers outside this crate's spawn path, and a widened signature would make five integration
/// files re-state a parameter none of them has an opinion about.
pub fn run_spawn(
    env: &Env,
    req: &SpawnRequest,
    task_id: &TaskId,
    caller: &Caller,
) -> Result<TaskContract, SpawnError> {
    run_spawn_watched(
        env,
        req,
        task_id,
        &Requester::from(caller.clone()),
        &Unwatched,
    )
}

/// **What a new node's repository-config trust is held to**, decided before it exists: a
/// resume's own, carried; below a node, that node's record; for the operator's own request, the
/// checkout `repo` as it is now ([`crate::spawn::trust_record_taken`]). Only the operator's
/// request takes a fresh record: below a node with none (one launched before records, or whose
/// record was lost), the checkout as it is now may be what that node made of it, so the record is
/// empty and nothing is the operator's.
pub(crate) fn trust_record_for(
    resume: Option<&TrustRecord>,
    requester: &Requester,
    observer: &dyn SpawnObserver,
    repo: &Path,
) -> TrustRecord {
    if let Some(carried) = resume {
        return carried.clone();
    }
    match requester.parent_id() {
        Some(parent) => observer.trust_record(&parent).unwrap_or_default(),
        None => crate::spawn::trust_record_taken(repo),
    }
}

/// **How far marion trusts the git configuration of `dir`.** A tree under this project's agent
/// directories is a worktree marion made for a child, so its gitfile is checked and its git
/// directory pinned ([`crate::gitcmd::Tree::Child`]); any other directory is the operator's own
/// checkout. Decided by where marion put the tree, never by what is in it, which the child controls.
pub fn tree_of<'a>(env: &'a Env, dir: &'a Path) -> crate::spawn::Tree<'a> {
    tree_in(&env.project_dir, &env.project_root, dir)
}

/// One generation's standing on the repository's own harness config ([`repo_trust`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoTrust {
    /// The tree's config is the operator's.
    pub own: bool,
    /// It loads: the operator's, in a repository they trusted.
    pub trusted: bool,
    /// **What was held back that the operator would expect to load**: in a repository they
    /// trusted, the config paths the tree holds otherwise than their branch. Empty anywhere else
    /// — an untrusted repository loads none, and Setup says why. The contract's
    /// `repo_config_held` and `repo_config_unverified`, and the generation's `Spawned`'s.
    pub held: marion_core::journal::ConfigHeld,
}

/// **Whether the repository's own harness config in `wt` is the operator's, and whether it
/// loads**. Trust is by place, and a child writes its own tree: in a worktree marion made, the
/// config is the operator's only while it is exactly their commit, and loads only then. Asked
/// again for every generation of a node, never carried from an earlier one: a child that planted
/// a config in one generation must not have it load in the next as the operator's. A child tree
/// is held to the commit `record` names, the operator's checkout's at the root's first launch.
///
/// The operator's own checkout is theirs, but a root (or a `shared-cwd` node) runs in it and can
/// write it: there the config is the operator's only while it is exactly what `record` took at
/// the root's first launch ([`marion_core::journal::RepoConfigSnapshot::held`]).
fn repo_trust(env: &Env, wt: &Path, base: Option<&Oid>, record: &TrustRecord) -> RepoTrust {
    repo_trust_of(tree_of(env, wt), &env.project_root, base, record)
}

/// [`repo_trust`] of a tree already placed: a root's checkout is always
/// [`crate::spawn::Tree::Operator`], wherever it is.
pub(crate) fn repo_trust_of(
    tree: crate::spawn::Tree<'_>,
    project_root: &Path,
    base: Option<&Oid>,
    record: &TrustRecord,
) -> RepoTrust {
    let paths = crate::trust::repo_config_paths();
    let head = record.head.as_ref();
    let differs = match tree {
        crate::spawn::Tree::Child { wt, .. } => {
            let mut held = match base {
                Some(b) => crate::spawn::repo_config_held(tree, b, project_root, head, &paths),
                None => marion_core::journal::ConfigHeld {
                    paths: paths.iter().take(1).map(|p| p.to_string()).collect(),
                    unverified: true,
                },
            };
            // The node's agent dir above its worktree, which its sandbox may write and a harness
            // reading up from its cwd (claude's `.mcp.json`) loads: nothing there is the
            // operator's. The levels above it are marion's own state, which no node writes.
            if let Some(agent_dir) = wt.parent() {
                held.paths.extend(
                    paths
                        .iter()
                        .filter(|p| std::fs::symlink_metadata(agent_dir.join(p)).is_ok())
                        .map(|p| format!("../{p}")),
                );
            }
            held
        }
        crate::spawn::Tree::Operator(dir) => match &record.repo_config {
            Some(was) => marion_core::journal::ConfigHeld {
                paths: was.held(&crate::spawn::repo_config_snapshot(
                    dir,
                    record.checkout_root.as_deref(),
                    &paths,
                )),
                unverified: false,
            },
            None => crate::spawn::config_held_unverified(dir, &paths),
        },
    };
    let own = differs.is_empty();
    let in_trusted_repo = crate::trust::repo_trusted(project_root);
    RepoTrust {
        own,
        trusted: own && in_trusted_repo,
        held: if in_trusted_repo {
            differs
        } else {
            Default::default()
        },
    }
}

/// A continuation generation's launch: `launch` resumed under `resume` with `prompt` — the
/// row's resume grammar, compiled and declared as the first generation was — with its
/// [`repo_trust`] asked again of the tree as it is now.
fn continuation_launch(
    env: &Env,
    wt: &Path,
    (base, record): (Option<&Oid>, &TrustRecord),
    launch: &LaunchSpec,
    resume: String,
    prompt: String,
) -> (LaunchSpec, marion_core::journal::ConfigHeld) {
    let mut next = LaunchSpec {
        resume: Some(resume),
        prompt,
        ..launch.clone()
    };
    let trust = repo_trust(env, wt, base, record);
    (next.extra.repo_config_own, next.extra.repo_trusted) = (trust.own, trust.trusted);
    (next, trust.held)
}

/// [`tree_of`] from its two parts: the project's state directory and the operator's repository.
pub fn tree_in<'a>(
    project: &ProjectDir,
    project_root: &'a Path,
    dir: &'a Path,
) -> crate::spawn::Tree<'a> {
    if dir.starts_with(project.agents_dir()) {
        crate::spawn::Tree::Child {
            wt: dir,
            repo: project_root,
        }
    } else {
        crate::spawn::Tree::Operator(dir)
    }
}

/// **`marion run`'s own flags, and whether each takes a value.** The `n` line splits the options
/// typed before a task with it ([`crate::home::options`]), and `marion run`'s parser, which a test
/// holds to this table, reads them when the line runs.
pub const RUN_FLAGS: &[(&str, bool)] = &[
    ("--prompt", true),
    ("--model", true),
    ("--timeout", true),
    ("--profile", true),
    ("--budget-usd", true),
    ("--worktree", false),
    ("--verify", true),
    ("--run", true),
    ("--base", true),
    ("--report-schema", true),
    ("--pane", false),
    ("--detach", false),
    ("--no-change-record", false),
    ("--allow-wider-children", false),
];

/// The flags that say which project a command is for, each taking a value: the CLI's place flags,
/// which the home screen states itself, so its `n` line refuses them.
pub const PLACE_FLAGS: &[&str] = &["--repo", "--state-dir"];

/// Where a working tree declares its own agent types, relative to the tree's root.
pub const AGENT_TYPES_FILE: &str = ".marion/agents.toml";

/// The agent types a working tree can spawn: the built-ins plus [`AGENT_TYPES_FILE`]'s rows.
///
/// Keyed on the **tree**, not on [`Env::project_root`] — that is the git common dir, which a
/// linked worktree shares with the main repository, and the file is a tracked file of the tree
/// the node runs in. No file is the built-in table; any other failure to read it, or to parse it,
/// is [`SpawnError::AgentTypesFile`] naming the path, so a mistyped row refuses every spawn
/// against that tree rather than silently spawning the built-ins.
pub fn agent_types(tree: &Path) -> Result<AgentTypes, SpawnError> {
    agent_types_read(tree).map(|(types, _)| types)
}

/// [`agent_types`] with the file's path and text it was read from, for a caller that must check
/// the operator's trust over exactly those bytes.
pub(crate) fn agent_types_read(
    tree: &Path,
) -> Result<(AgentTypes, Option<(PathBuf, String)>), SpawnError> {
    match read_agent_types(tree)? {
        Some((path, text)) => Ok((agent_types_text(path.clone(), &text)?, Some((path, text)))),
        None => Ok((AgentTypes::builtins_only(), None)),
    }
}

/// [`AGENT_TYPES_FILE`]'s path and text, or `None` where the tree has none.
///
/// **Never through a link that leaves the tree.** The file is the tree's own; a `.marion` or an
/// `agents.toml` that resolves outside it would let a checkout name rows it does not hold — a
/// file another user can write, or one a child planted elsewhere — so it is refused by name.
pub(crate) fn read_agent_types(tree: &Path) -> Result<Option<(PathBuf, String)>, SpawnError> {
    let path = tree.join(AGENT_TYPES_FILE);
    let refused = |error: String| SpawnError::AgentTypesFile {
        path: path.clone(),
        error,
    };
    // Resolved first, so the read follows no link: an in-tree one is the tree's own and is read
    // where it points, one leaving the tree is refused.
    match marion_harness::tree_file::read_to_string_within(&path, tree) {
        Ok(text) => Ok(Some((path, text))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(refused(format!(
            "{e}; marion reads a tree's agent types only from the tree itself"
        ))),
        Err(e) => Err(refused(e.to_string())),
    }
}

/// [`agent_types`]' checks over `text` as the contents of `path`, without reading it: so a writer
/// can hold a new file to the very rules a spawn will, before it replaces the old one.
pub fn agent_types_text(path: PathBuf, text: &str) -> Result<AgentTypes, SpawnError> {
    let types = AgentTypes::parse(text).map_err(|e| SpawnError::AgentTypesFile {
        path: path.clone(),
        error: e.to_string(),
    })?;
    check_providers(&types, crate::credentials::user_registry)
        .and_then(|()| check_tools(&types))
        .map_err(|error| SpawnError::AgentTypesFile { path, error })?;
    Ok(types)
}

/// Every row's `tools` are ones its harness provides, by the rule its launch maps them with
/// ([`marion_harness::HarnessAdapter::map_tools`]): read-only for a type that may only read, as it
/// is always launched, else writable. Without this a type whose harness cannot provide a tool is
/// trusted, listed and checked as ready, and refused only at spawn. A harness this process cannot
/// build an adapter for (an unloaded row, an ACP type naming no agent) is left to the launch,
/// which says why in its own words.
fn check_tools(types: &AgentTypes) -> Result<(), String> {
    for t in types.user() {
        let Ok(adapter) = marion_harness::adapter_for_type(t.harness, t.acp_agent.as_deref())
        else {
            continue;
        };
        if let Err(e @ marion_harness::HarnessError::UnsupportedTool { .. }) =
            adapter.map_tools(&t.tools, launches_read_only(t, false))
        {
            return Err(format!(
                "agent type {:?} declares tools = [{}], which its harness cannot launch: {e}. \
                 Drop the tool from the row or put the type on a harness that provides it",
                t.name,
                t.tools
                    .iter()
                    .map(|x| format!("\"{x}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    Ok(())
}

/// Every row's `provider` is one the user's registry knows. `registry` is called only when some
/// row names a provider, so a tree that uses none never depends on the user's `providers.toml`.
fn check_providers(
    types: &AgentTypes,
    registry: impl FnOnce() -> Result<marion_core::provider::Registry, String>,
) -> Result<(), String> {
    let named: Vec<(&str, &str)> = types
        .user()
        .iter()
        .filter_map(|t| t.provider.as_deref().map(|p| (t.name.as_str(), p)))
        .collect();
    if named.is_empty() {
        return Ok(());
    }
    let registry = registry()?;
    for (name, provider) in named {
        if registry.get(provider).is_none() {
            return Err(format!(
                "agent type {name:?} names provider `{provider}`, which is neither built in nor \
                 in your providers.toml; `marion key list` shows the ones marion knows"
            ));
        }
    }
    Ok(())
}

/// The prompt a node of `ty` is given for `prompt`: the type's `prompt_prefix` in front of it,
/// once, or the prompt untouched — byte for byte — for a type that states none.
///
/// **One newline between the two, unless the author already put whitespace there.** A prefix is
/// a standing instruction and the prompt is a task; joined byte-to-byte they read as one run-on
/// sentence (`"…do not edit.DEMO-1: review …"`), which is what a node was handed before this
/// rule. A prefix that ends in whitespace — an author's own `"\n\n"`, a trailing space — is
/// joined exactly as written, so the separator is the author's whenever they chose one and
/// marion's only when they chose none.
///
/// Applied exactly once, at the top of `run_spawn_watched` and of `root::prepare_watched`, right
/// after the type resolves; every later reader — the launch, the frame, the contract — sees the
/// prefixed text, so the audit record names the prompt the node actually saw.
pub fn prefixed_prompt(ty: &AgentType, prompt: &str) -> String {
    match &ty.prompt_prefix {
        Some(prefix) if prefix.is_empty() || prefix.ends_with(char::is_whitespace) => {
            format!("{prefix}{prompt}")
        }
        Some(prefix) => format!("{prefix}\n{prompt}"),
        None => prompt.to_string(),
    }
}

/// The prompt a **child** of `ty` is given: [`prefixed_prompt`], then marion's
/// [`crate::bridge::REPORT_INSTRUCTION`] after a blank line.
///
/// A child and not a root: §9 gives a root no contract and no `report`, so `root::prepare_watched`
/// keeps [`prefixed_prompt`] alone. Applied once, where the child's type resolves, so the launch,
/// the frame and the contract all read the text the node actually saw.
///
/// A worktree child is told next that marion commits its work and it must not
/// ([`crate::bridge::WORKTREE_COMMIT_INSTRUCTION`]); a shared-cwd child writes the operator's own
/// directory, where marion commits nothing, so it is told nothing about commits.
///
/// A child asked for a typed report is also told the schema its `data` must match
/// ([`crate::bridge::typed_report_instruction`]), after the report instruction.
pub fn child_prompt(
    ty: &AgentType,
    prompt: &str,
    isolation: Isolation,
    schema: Option<&marion_core::report_schema::ReportSchema>,
) -> String {
    let commits = match isolation {
        Isolation::Worktree => format!(" {}", crate::bridge::WORKTREE_COMMIT_INSTRUCTION),
        Isolation::SharedCwd => String::new(),
    };
    let typed = schema
        .map(|s| format!(" {}", crate::bridge::typed_report_instruction(s)))
        .unwrap_or_default();
    format!(
        "{}\n\n{}{commits}{typed}",
        prefixed_prompt(ty, prompt),
        crate::bridge::REPORT_INSTRUCTION
    )
}

/// §6.1 step 2's gates and the delegation rule for a node's child: the caller's type and depth
/// admit one more child, and the child holds no more authority than its caller on any axis. Answers
/// the writable scope the child is asked for and the axes the operator's opt-in let it widen.
fn node_authority(
    snapshot: &crate::types_snapshot::TypesSnapshot,
    caller: &Caller,
    agent_type: &AgentType,
    child_authority: &marion_harness::authority::Authority,
    req: &SpawnRequest,
    host: marion_harness::containment::Host,
) -> Result<(Vec<marion_core::contract::Glob>, Vec<String>), SpawnError> {
    // **§6.1 step 2, and it runs before every side effect there is** — before the worktree, before
    // `config_files`, before `compile`, before any process. That ordering is the whole point: the
    // things this refuses are a real git worktree, a real branch, a real agent-dir and a real OS
    // process tree, and a gate evaluated after any of them would be cleaning up rather than
    // preventing.
    //
    // It reads the **caller's** type (§6.1 step 2 says so in as many words), not `agent_type`
    // above: the child has no children yet, so the concurrency bound of *its* type would be
    // vacuous, and its `max_depth` is a bound on its own descendants rather than on its existence.
    //
    // Until this call existed `check_spawn_gates` had no production caller at all, nothing computed
    // a depth, and `max_depth` was an inert number: a child could spawn a grandchild, and that
    // grandchild another, without bound. Only Claude Code reads `allowed_tools`, so on the other
    // three harnesses the ungated `spawn` was simply *served* — real processes, real worktrees, no
    // error anywhere.
    //
    // The third argument was the constant `LIVE_CHILDREN_OF_A_SYNCHRONOUS_CALLER = 0` until
    // backgrounding landed, which made the concurrency half of this gate unreachable while the
    // depth half was live. It is now the caller's real count (see [`Caller::live_children`]), so a
    // parent that backgrounds more children than its type allows is refused here — before the
    // worktree, before the process — rather than served.
    // The caller's type bounded by its root's `max_depth`, so no type in the tree extends
    // delegation past what the root was started with.
    check_spawn_gates(
        &snapshot.bounded(caller.agent_type.clone())?,
        caller.depth,
        caller.live_children,
    )?;
    // **A child never receives more authority than its caller holds**, on any axis — write,
    // shell, read-only, containment, approval mode, writable scope (`marion_harness::authority`) —
    // refused before anything exists, unless the operator opted this tree in; then the widened
    // axes are journaled below, beside the child's intent.
    //
    // A spawn that names no scope inherits its caller's granted one rather than `**`, so a child
    // of a narrowly scoped node is as narrow by default; one that names a scope must stay inside.
    let granted = snapshot.granted_scope();
    let requested = match (
        granted,
        req.writable_scope.is_empty() && !req.is_read_only(),
    ) {
        (Some(granted), true) => granted.to_vec(),
        _ => requested_scope(req),
    };
    // **The caller's authority as its launch recorded it** — what marion enforced on it, never
    // what its type declares: a type declaring only `read` on a row that grants writing without a
    // declaration is read-only because its launch held it so, a reviewer or read-only step is
    // read-only whatever its type, and an operator's read-only session delegates nothing that
    // writes. The child's is the same function over its own launch, decided by the caller of
    // this; both on this tree's `host`, where marion's own sandbox contains a node it runs.
    let caller_type = snapshot.bounded(caller.agent_type.clone())?;
    let caller_authority = snapshot.caller_authority(&caller_type, host);
    let mut refused = marion_harness::authority::permits_between(
        &caller_authority,
        &caller_type.name,
        child_authority,
        &agent_type.name,
    )
    .err();
    if let Some(granted) = granted
        && let Err(outside) = marion_harness::authority::permits_scope(granted, &requested)
    {
        let axis = marion_harness::authority::Axis::WritableScope;
        let why = format!("the spawn's scope {outside}.");
        match refused.as_mut() {
            Some(r) if !r.axes.contains(&axis) => {
                r.axes.push(axis);
                r.why = format!("{} {why}", r.why);
            }
            Some(_) => {}
            None => {
                refused = Some(marion_harness::authority::Refusal {
                    axes: vec![axis],
                    parent: caller.agent_type.name.clone(),
                    child: agent_type.name.clone(),
                    why: format!(
                        "{} may write only inside its own scope, and {why}",
                        caller.agent_type.name
                    ),
                });
            }
        }
    }
    let widened: Vec<String> = match refused {
        None => Vec::new(),
        Some(r) if snapshot.allows_wider_children() => {
            r.axes.iter().map(|a| a.as_str().to_string()).collect()
        }
        Some(r) => return Err(SpawnError::WiderThanParent(r)),
    };
    Ok((requested, widened))
}

/// §6.1's spawn, with the node's owner told about it as it happens. See [`SpawnObserver`].
pub fn run_spawn_watched(
    env: &Env,
    req: &SpawnRequest,
    task_id: &TaskId,
    requester: &Requester,
    observer: &dyn SpawnObserver,
) -> Result<TaskContract, SpawnError> {
    // **The table the caller's tree started with**, never the file in the tree the caller runs in:
    // a child's worktree is its own to edit, and what it writes there must not decide what its
    // descendants are (see [`crate::types_snapshot`]). A type the table does not define is refused
    // here, before the intent is journaled. The operator's node starts a tree of its own, so its
    // table is read from the repository it was asked for, as a root's is.
    let snapshot = match requester {
        Requester::Node(caller) => crate::types_snapshot::for_caller(
            &env.project_dir,
            &AgentId(caller.agent_id.clone()),
            &req.repo,
            &caller.agent_type.name,
        )?,
        Requester::Operator {
            allow_wider_children,
        } => crate::types_snapshot::for_operator(
            &env.project_dir,
            req.resume.as_ref().map(|r| &r.agent_id),
            &req.repo,
            &req.agent_type,
            *allow_wider_children,
        )?,
    };
    // A child is always headless, so its row's lane for the installed release decides how it runs.
    let agent_type = on_headless_lane(snapshot.launch_type(&req.agent_type)?);
    // What the operator passes this type's nodes past the inherit filter, read now so a broken
    // file refuses before any side effect.
    let passthrough =
        crate::child_env::passthrough(&agent_type.name).map_err(SpawnError::EnvFile)?;
    // The type's standing instruction and marion's report instruction, once, here — and `req` is
    // the child's full request from this line on, so the four places that read its prompt read
    // one value.
    let task: &str = &req.prompt;
    // **How this launch holds the child, decided once**: what its launch renders (the row's
    // read-only switch, its tools) and the authority it is judged by and recorded with, from one
    // function over the type as it will run — so the two cannot disagree.
    let hold = read_only_launch(&agent_type, req.is_read_only(), req.review.is_some())?;
    let host = marion_harness::containment::Host::here(env.auth, env.os_sandbox);
    let authority = marion_harness::authority::Authority::launched(&agent_type, host, hold);
    let req = &SpawnRequest {
        prompt: child_prompt(
            &agent_type,
            &req.prompt,
            req.isolation,
            req.report_schema.as_ref(),
        ),
        // A type that may only read runs read-only, so its row's switch holds it to that.
        read_only: hold.is_read_only(),
        ..req.clone()
    };
    let (requested, widened) = match requester {
        Requester::Node(caller) => {
            node_authority(&snapshot, caller, &agent_type, &authority, req, host)?
        }
        // No caller to gate by or to bound it: the requested type's own authority, held to its
        // scope ceiling below like every other node's.
        Requester::Operator { .. } => (requested_scope(req), Vec::new()),
    };
    check_spawn_scope(&agent_type.scope_ceiling, &requested)?;
    // The verification lines ride on the intent below, so a set too large to journal is refused
    // here, with the other refusals and before the node has an identity at all.
    check_verification_size(&req.verification, req.report_schema.as_ref())?;
    // **Which of the operator's own logins this node runs on**, refused here — before the node
    // exists — when a named profile is unknown, belongs to another harness, or has lost its
    // directory. Empty under canned auth and wherever nothing names a profile.
    let profiles = crate::profiles::Launch::resolve(
        env.auth,
        &env.state,
        crate::profiles::harness_of(&agent_type),
        req.profile.as_deref(),
        req.resume.is_some(),
        &agent_type.profiles,
    )?;
    // Endpoint mode, where the child's type or model names a provider: refused by name here, with
    // the other refusals and before the node has an identity. The wires are the row's; an adapter
    // that cannot be built at all is refused below, in its own words, as it always was.
    let endpoint = crate::endpoint::resolve_for_launch(
        req.model.as_deref(),
        &agent_type,
        &adapter_for_type(agent_type.harness, agent_type.acp_agent.as_deref())
            .map(|a| a.endpoint_wires())
            .unwrap_or_default(),
    )?;

    let spawned_at = SystemTime(std::time::SystemTime::now());
    // **A resume reuses the node's own id; a fresh spawn mints one** — `root::prepare_watched`'s
    // rule, on the child path and for the same reason: the second `Spawned` has to land on the node
    // every earlier record names, which is the whole of what replay folds as generation two.
    let agent_id = match &req.resume {
        Some(r) => r.agent_id.clone(),
        None => new_agent_id(unix_millis(), entropy()?),
    };
    // §6.1 step 7, first half: *"journal the spawn intent, start the process, journal
    // confirmation."* **Written at the first instant the node has an identity at all**, and
    // deliberately before the worktree, the config files and the process — everything below this
    // line is a side effect marion would otherwise have taken on behalf of a node the journal has
    // never heard of. A node that is spawned and never recorded is exactly the untracked live
    // process §9's M2 criteria exist to forbid.
    //
    // The gates (§6.1 step 2) and the scope check run **above** it, unchanged: a spawn that is
    // refused creates no node, and recording an intent for one would put a node in the tree that
    // never existed.
    //
    // **The caller's number, clamped once, here.** Everything downstream — the child's wall clock,
    // the MCP readiness cap, the contract's recorded `timeout` — reads this one value, so the bound
    // the node ran under and the bound its audit record claims are the same by construction. See
    // [`MAX_TIMEOUT_SECS`] for why an unclamped `u64` was a live process left behind. It is
    // resolved *above* the intent rather than at its first use because the intent now records it:
    // one clamp, and the journal's copy is the compiled value §6.7 records everywhere else.
    let bound = effective_timeout(req.timeout_secs);
    //
    // **A barrier, not a best-effort record**: `append`, and the spawn is refused if it fails. The
    // intent is the only record naming the node before anything exists, so a child launched after
    // its intent was lost is invisible to a restart — the untracked live process this ordering
    // exists to prevent.
    check_budget_enforceable(
        agent_type.harness,
        agent_type.acp_agent.as_deref(),
        req.budget.as_ref(),
    )?;
    let trust_record = trust_record_for(
        req.resume.as_ref().map(|r| &r.trust),
        requester,
        observer,
        &req.repo,
    );
    crate::journal::append(
        &env.project_dir,
        RecordKind::SpawnIntent(SpawnIntent {
            budget: req.budget,
            review_of: req.review.as_ref().map(|t| t.agent_id.clone()),
            agent_id: agent_id.clone(),
            // §3.1's bound for *this* child, from the one clamp above — so `marion tree` shows the
            // clock the node is running under rather than its agent type's default.
            timeout_secs: Some(bound.as_secs()),
            // The lines a restart re-runs when it resumes this child, sized by the check above.
            verification: req.verification.clone(),
            // §7.5: immutable, written once. The caller is the parent by construction; the
            // operator's node is a top-level entry.
            parent_id: requester.parent_id(),
            // The canonical name off the resolved type, not the alias `req.agent_type` used —
            // the same value `SpawnCtx` carries to the child's own bridge.
            agent_type: agent_type.name.clone(),
            harness: agent_type.harness,
            // §3.1's depth, one level below the caller's — the same derivation `SpawnCtx` uses, so
            // the journal and the child's declaration can never disagree about where it sits.
            depth: requester.depth() + 1,
            // A child runs under a contract; §9's `None` is for a root.
            task_id: Some(task_id.clone()),
            // A seat keeps its seat across a resume: the resume rebuilds this request from the
            // intent.
            race: req.race.clone(),
            workflow: req.workflow.as_ref().map(|w| w.seat.clone()),
            trust: trust_record.clone(),
            run: req.run.clone(),
            base: req.base_ref.clone(),
            // What a resume holds its reports to, sized with the verification lines above.
            report_schema: req
                .report_schema
                .as_ref()
                .map(|s| Box::new(s.as_value().clone())),
        }),
    )
    .map_err(|source| SpawnError::SpawnIntentBarrier {
        agent_id: agent_id.clone(),
        source,
    })?;
    // Every child the operator's opt-in let start with more than its caller is on the record,
    // with the axes it widened, so the node can say so wherever it is shown.
    if !widened.is_empty() {
        crate::journal::record(
            &env.project_dir,
            RecordKind::WiderDelegation(marion_core::journal::WiderDelegation {
                agent_id: agent_id.clone(),
                caller_type: match requester {
                    Requester::Node(c) => c.agent_type.name.clone(),
                    Requester::Operator { .. } => OPERATOR_REQUESTER.into(),
                },
                child_type: agent_type.name.clone(),
                axes: widened.clone(),
            }),
        );
    }
    // **§11 item 28 step 4's first hook, and its position is the argument.** The intent is on disk,
    // so a supervisor that crashes after this line has a record naming the node; and nothing below
    // has happened yet, so the token this returns is decided before the document that carries it is
    // written. Between the two there is exactly one durable fact and no side effect — which is the
    // only window in which "the node exists and nothing about it is irreversible" is true.
    let node_token = observer.identified(&agent_id);
    observer.trust_recorded(&agent_id, &trust_record);
    // Every path out of this function from here on resolves that intent — including the `?`
    // returns below, which is what this guard is for. See [`AbortOnDrop`].
    let mut resolution = AbortOnDrop {
        project: &env.project_dir,
        agent_id: agent_id.clone(),
        armed: true,
        reason: None,
    };
    let agent_dir = env.project_dir.agent(&agent_id);
    let ch = agent_dir.config_dir();
    crate::agent_fs::AgentFs::open(agent_dir.path())?.dir(&ch)?;
    // The task as the caller asked it, kept for a node that has to start again: one lost before
    // its harness wrote a session has nothing to resume but this. A resume's message is not the
    // task and leaves it alone. Kept where the node cannot write it, so it is the task it was given.
    if req.resume.is_none() {
        crate::node_detail::persist_prompt(&env.project_dir, &agent_id, task);
    }
    // The node's bridge states the schema in `report`'s own and refuses data that does not match,
    // so the child can correct a report within its turn. Before the process exists, so the first
    // `tools/list` sees it.
    if let Some(schema) = &req.report_schema {
        crate::private_fs::write_atomic(&agent_dir.report_schema(), schema.to_json().as_bytes())?;
    }
    // The child's children resolve through the same table, and are held inside the scope this
    // child was granted: handed down before the child exists.
    snapshot
        .clone()
        .granting(requested.clone(), authority)
        .write(&env.project_dir, &agent_id)?;
    // Everything that can be refused is refused before this line — see [`select_workspace`] for
    // why a worktree is the first irreversible thing a spawn does.
    let carry_branch = observer.recorded_branch(&req.repo);
    let (workspace, base, cwd_claim, mut prelaunch) = select_workspace(
        req,
        &agent_type,
        &env.project_dir,
        &env.project_root,
        &agent_id,
        &[
            worktree_branch(&agent_id, branch_words(req, task)),
            legacy_worktree_branch(task_id),
        ],
        carry_branch.as_deref(),
    )?;
    // The tree this child's own children branch from is the one it runs in.
    observer.workspace_chosen(&agent_id, &workspace);
    // Held for the child's whole run. Named rather than `_`, because `let _ = ..` drops immediately
    // and would release §6.6's claim before the child it is protecting had started — the guard would
    // still compile, still be tested by a single-spawn test, and protect nothing.
    let _cwd_claim = cwd_claim;
    let wt = workspace.path().clone();

    // §6.1 step 5, through the seam, **dispatched on the agent type's harness**. This was a
    // constant until now, which meant a `claude` agent type wrote a Codex config, exec'd `codex`,
    // and still recorded `"claude-code"` in the contract below — §6.7's audit record asserting
    // something that never happened.
    //
    // A harness marion can *name* but not yet *run* stops here, as a typed
    // `HarnessError::Unimplemented` naming it. There is deliberately no fallback: silently running
    // some other harness is the failure mode §12's correction rows keep recording, and a loud
    // refusal is always the cheaper one to diagnose.
    // **`adapter_for_type`, not `adapter_for`**, because on the fifth harness a name is not a
    // program: `acp` is a protocol, one adapter serves many agents, and they spell marion's verbs
    // three different ways (S21/S22). The second half of the selection is the agent type's
    // `acp_agent`, and this is the seam where it becomes behaviour. `adapter_for` would hand back
    // the protocol row, which refuses to compile anything at all — an ACP type that resolved,
    // dispatched, and then failed at `compile`, which is the shape of the dispatch bug above.
    // Shared, so the child's inbox can read its reports the row's way (`TurnFeed::reports`).
    let adapter: Arc<dyn marion_harness::HarnessAdapter + Send + Sync> =
        adapter_for_type(agent_type.harness, agent_type.acp_agent.as_deref())?.into();
    // §3.4, the same derivation `marion run` uses for a root: **branch on the surfaces, never on a
    // harness name.** Until this branch existed `run_spawn` drove every child as `LaunchOnly` —
    // correct for the three harnesses that declare it, and the reason a `claude` child took turn
    // one with `"tools":[]` and exited 0 having called nothing.
    let path = launch_path(&adapter.surfaces())
        .ok_or(SpawnError::UnsupportedChildSurface(agent_type.harness))?;
    let ready_file = child_ready_file(path, &agent_dir);
    let ctx = SpawnCtx {
        agent_id: agent_id.clone(),
        // The **canonical** name, read off the resolved type rather than off `req.agent_type`: the
        // alias `codex` and the name `codex-impl` are one definition (`agent_type::builtin`), and
        // writing the alias would make the child's bridge re-resolve a spelling marion had already
        // resolved once.
        agent_type: agent_type.name.clone(),
        // §3.1's depth, one level below the caller's. This is what reaches the child's own bridge
        // through the per-server `env` block, and it is what makes the gate above evaluable at all
        // when *this* child spawns in turn.
        depth: requester.depth() + 1,
        // `Some` only on the duplex path. On a `LaunchOnly` child the prompt rides argv, so there
        // is no frame to withhold and no marker to wait on (§6.1 step 8); its MCP readiness is
        // asserted post hoc from its JSONL stream.
        ready_file: ready_file.clone(),
        // §5.4's capability, from whoever owns this node — `None` under [`Unwatched`], which is
        // every caller that owns the node by holding this call. It reaches the child's bridge
        // through the same per-server `env` block `agent_id` and `depth` ride, because that block
        // is the only channel marion has to a process the *harness* starts.
        node_token: node_token.clone(),
        repo: req.repo.clone(),
        // §4.3's `<state>` **root**, which is `<state>/<project-hash>`'s parent — not the project
        // dir itself. This used to be the project dir behind a `TODO(phase-3)` that called itself
        // harmless because codex's `config_toml` emitted no per-server `env` and so read neither
        // this nor `agent_id`. That is no longer true (`CodexAdapter::config_files`), and it was
        // never harmless on the three harnesses that *did* pass it through: a node that spawned in
        // turn would have handed its own bridge `MARION_STATE_DIR=<state>/<hash>`, which
        // `spawn_env` re-hashes into `<state>/<hash>/<hash>` — a second, invisible state tree for
        // the same project. `ProjectDir` is `<state>/<hash>` by construction, so the root is its
        // parent; the fallback is the dir itself, which is what it already was.
        state_dir: env
            .project_dir
            .path()
            .parent()
            .unwrap_or_else(|| env.project_dir.path())
            .to_path_buf(),
        bridge: env.bridge.clone(),
        bridge_args: vec!["mcp".into()],
    };
    // **§7.3.3's replay leg, for the node it needs most.** A child spawned, run and terminated
    // entirely inside a detached window is the case re-attach cannot answer from anything else: it
    // has no live channel to re-subscribe to, and the journal records that it existed and how it
    // ended but not one word of what it *said*. This is where those words get written, and the
    // bridge's process is the only process that ever has them (`registry.rs` makes the same point
    // about a child's lifecycle records).
    //
    // `Option`, because a viewer may never fail a run: a node that cannot open its event file still
    // runs, and `EventReader::ever_written` is what later tells "nobody recorded this" from "it said
    // nothing" rather than presenting the first as the second.
    let events = crate::events::EventSink::open(
        &agent_dir,
        &agent_id,
        adapter.harness(),
        init_request_id(&agent_id),
    )
    .map(|es| {
        es.publishing_to(&agent_id, observer.spending())
            .journaling_to(&env.project_dir, &agent_id)
    });
    // The opening bookend, before the process exists — the stream begins where marion started
    // watching, not where the node first spoke, so a node that says nothing at all is still
    // distinguishable from one that was never recorded.
    if let Some(es) = &events {
        es.lifecycle(marion_core::event::Lifecycle::Opened);
        es.resumed_from(req.resume.as_ref().and_then(|r| r.usage));
    }
    // From here every way out of this function records what the stream said the node spent — the
    // contract path below does it before the terminal records, and every early return does it as
    // it leaves. See [`SpendOnEveryEnd`].
    let mut spend = SpendOnEveryEnd {
        project: &env.project_dir,
        agent_id: &agent_id,
        events: events.as_ref(),
        recorded: false,
        aborted: None,
        closes: true,
    };
    // The node's harness session, journaled the moment its stream names one — the handle a later
    // `node/resume` hands back. Beside `events` because both read the same live frames, and for
    // the same reason: a node killed mid-run never reaches a capture.
    // **And where it ran**, from the workspace `select_workspace` chose a few lines above and from
    // nothing else. A child's cwd is a linked worktree marion made or the caller's own directory,
    // and neither is recoverable from anything else on the journal — so a child resume can only
    // relaunch into the tree its session was created in if this launch writes it down.
    let session = crate::session_watch::SessionWatch::new(
        &env.project_dir,
        &agent_id,
        adapter.harness(),
        false,
    )
    .in_workspace(Some(workspace.clone()))
    .with_profiles(&profiles);
    // The child's inbox, for the typed paths' turns after the first (duplex and ACP): a steer, or
    // the end of a child it backgrounded. A child is always headless (a pane belongs to a root).
    // A child owes a report, so its feed can tell a turn that made one (§7.6's grace turn).
    let turns = observer.turn_source(&agent_id).map(|source| {
        let (reads, fails) = (Arc::clone(&adapter), Arc::clone(&adapter));
        crate::inbox::TurnFeed::new(
            source,
            adapter.turn_delivery(marion_harness::spec::NodeShape::Headless),
        )
        .reading_reports(Arc::new(move |stretch: &str| reads.reported(stretch)))
        .reading_failures(Arc::new(move |stretch: &str| {
            fails.stream_failure(stretch).is_some()
        }))
    });
    // **The same inbox, on the lane whose next turn is a relaunch** (`crate::continuation`): a
    // `LaunchOnly` node whose row measured a resume that continues its session. Attached before
    // the first launch, so a message queued while it runs is waiting at its stop. The typed lanes
    // take their turns inside their own drivers, from `turns`.
    let continuation = match (
        path,
        adapter.turn_delivery(marion_harness::spec::NodeShape::Headless),
    ) {
        (LaunchPath::LaunchOnly, marion_harness::spec::TurnDelivery::Continuation { .. }) => turns
            .as_ref()
            .map(|feed| crate::continuation::Turns::attach(feed.clone())),
        _ => None,
    };
    // **§6.1 step 7's confirmation, moved to the instant it becomes true.**
    //
    // It used to be written here-ish in the source but *after* the whole run: `spawn` is
    // synchronous, so the first instant marion had observed a process was also the instant it had
    // observed the exit, and the record could only honestly carry `pid: None`. That absence was
    // load-bearing in the wrong direction — `session/quit`'s `KillTree` preflight refused whenever
    // there was anything to kill, and §11 item 30's two runaway shapes, a live reparented process
    // and a process already dead, were indistinguishable on disk.
    //
    // Handed to the launch path as a hook because only the launch path knows the pid and when
    // there is one. `Spawned` is in §4.3's barrier set, so the append fsyncs before the driver
    // writes a byte to the child's stdin.
    //
    // **The window this creates, named rather than apologised for.** Between `command.spawn()` and
    // this append a process exists and the journal does not say so — one `write(2)` plus one
    // fsync wide. It cannot be made smaller: the pid does not exist before the spawn, so there is
    // nothing earlier to record. Today's equivalent window was the child's *entire lifetime*, and
    // what it left behind was a `SpawnIntent` that could mean either "no process was ever started"
    // or "a process is running and marion cannot name it". After this, `SpawnIntent` alone means
    // **no process exists**, full stop — a worktree leak, never a process leak.
    //
    // **And that sentence is a claim about the append, not about the spawn**, which is why this one
    // record goes through the fallible `journal::append` rather than `journal::record`. If the
    // barrier does not land — a full disk, a revoked state directory, a short write, a record the
    // 16 KiB cap refuses — then a process exists that replay cannot name, and `procid::audit`, whose
    // scope is `node.pid.is_some()`, cannot see it at all. Answering `agent/spawn` successfully
    // there would be marion reporting a node its own authoritative record says does not exist, and
    // it would recreate §11 item 30's untracked live process under §9 criterion 3's nose.
    //
    // **So the process is unwound instead of the record being wished into existence.** The only two
    // states marion can honestly leave behind are *recorded and live* or *not live*; `command.spawn`
    // cannot be taken back, so the second is reached by killing the tree here and letting the driver
    // below reap it. The owner is **not** told — `observer.started` is the claim that must stay
    // backed — and `run_spawn_watched` returns [`SpawnError::UnaccountableNode`] instead of a
    // contract. The node then replays as `SpawnIntent` with no pid, which is exactly what it now
    // means: no process exists.
    let unaccountable: std::cell::Cell<Option<crate::journal::JournalError>> =
        std::cell::Cell::new(None);
    // The latest generation's repository config held back: what its `Spawned` and the contract
    // record. A cell, because `announce` reads it for every generation and each one replaces it.
    let repo_config_held = std::cell::RefCell::new(marion_core::journal::ConfigHeld::default());
    // Asked of each process with what that process carries: its attempt's version, model and
    // endpoint on the first generation, and the same on every continuation generation after.
    let announce = |pid: i32,
                    version: &str,
                    model: Option<&str>,
                    endpoint: Option<&crate::endpoint::Endpoint>| {
        let appended = crate::journal::confirm_spawned(
            &env.project_dir,
            child_spawned_record(
                &agent_id,
                version,
                model,
                pid,
                endpoint,
                repo_config_held.borrow().clone(),
            ),
        );
        match appended {
            // **After the append, never before.** The owner's whole reason for wanting this instant
            // is that the response it sends is a claim the journal already backs; telling it first
            // would let it answer "the node exists" a `write(2)` before the only record that says
            // so.
            Ok(_) => observer.started(&agent_id, pid),
            Err(e) => {
                // `kill_process_tree` rather than a bare `kill(pid)`: the child is a group leader
                // and may already have started tool-call descendants of its own, and those are as
                // unaccountable as it is. Not `_and_wait` — the driver below is already about to
                // wait on this exact child, and a second five-second poll here would only delay it.
                kill_process_tree(pid);
                unaccountable.set(Some(e));
            }
        }
    };
    // Each attempt's driver takes its own handle on the one inbox: a typed driver consumes the
    // feed it is given, and a rotated attempt is a fresh process with the same inbox behind it.
    let feed = || turns.clone();
    // **One attempt loop, two failovers, one policy** (`next_attempt` below the launch): an
    // endpoint node rotates to its next API key, and a node on the operator's own login fails over
    // to the next profile its type listed — each only for a finished process that reported
    // nothing, and every attempt on what is left of the node's one wall clock.
    //
    // **API-key rotation, before the first successful turn.** An endpoint node whose provider
    // refused its key (401/403), rate-limited it (429) or failed or could not be reached (5xx, a
    // connection error) — with no report and nothing changed in its worktree, so no turn of it had
    // succeeded — is relaunched fresh on the next credential in the stated order, and the move is
    // recorded on its contract. Only a finished process is rotated, so never mid-turn; each
    // credential is tried once; and every attempt shares the node's one wall clock.
    let mut endpoint = endpoint;
    // The attempt's gateway, where its route is translated: replaced with each attempt (a rotated
    // key is the next gateway's), and held to the end of this function — the node's whole life,
    // continuations included — so it stops when the node does.
    let mut gateway: Option<crate::gateway::Gateway> = None;
    let mut failovers: Vec<marion_core::contract::CredentialFailover> = Vec::new();
    let mut probed_version: Option<String> = None;
    // The node's own `TMPDIR`, for every attempt below and removed when this function returns —
    // after the last attempt's process has been reaped. See [`crate::node_tmp`].
    let node_tmp = crate::node_tmp::NodeTmp::create(&agent_dir)?;
    let launched_at = Instant::now();
    let trust = repo_trust(env, &wt, base.as_ref(), &trust_record);
    let (repo_config_own, repo_trusted) = (trust.own, trust.trusted);
    *repo_config_held.borrow_mut() = trust.held;
    // The profile this attempt runs on: an index into `profiles`, 0 for the first.
    let mut at = 0;
    let (launch, inv, mut run, version) = loop {
        let attempt_bound = bound.saturating_sub(launched_at.elapsed());
        // The live stream is scrubbed of every key this node has been launched on, as it arrives.
        if let (Some(es), Some(key)) = (&events, endpoint.as_ref().and_then(|e| e.key.as_ref())) {
            es.scrub_key(key.expose());
        }
        drop(gateway.take());
        gateway = match &endpoint {
            Some(ep) => crate::endpoint::open(ep)?,
            None => None,
        };
        // And of the gateway's bearer, which is what the harness itself holds on that route.
        if let (Some(es), Some(gw)) = (&events, &gateway) {
            es.scrub_key(gw.bearer().expose());
        }
        let mut launch = child_launch_spec(
            env,
            req,
            &agent_type,
            adapter.as_ref(),
            path,
            requester.depth() + 1,
            &wt,
            &ch,
        );
        launch.extra.env_passthrough = passthrough.clone();
        launch.extra.repo_trusted = repo_trusted;
        launch.extra.repo_config_own = repo_config_own;
        // A worktree marion made is its own checkout's root; the operator's is as recorded.
        launch.extra.checkout_root = match tree_of(env, &wt) {
            crate::spawn::Tree::Child { .. } => Some(wt.clone()),
            crate::spawn::Tree::Operator(_) => trust_record.checkout_root.clone(),
        };
        if let Some(ep) = &endpoint {
            crate::endpoint::apply(&mut launch, ep, gateway.as_ref());
        }
        launch.extra.profile_dir = profiles.dir(at);
        // The adapter's refusal — a tool this harness has none of, a pane it cannot draw — is the
        // one sentence on this path a reader of the journal needs verbatim, so it is filed for the
        // abort record on the way out rather than replaced by the guard's generic reason.
        let inv = resolution.filed(declare_and_compile(adapter.as_ref(), &launch, &ctx))?;
        // And of every credential the process will hold — the operator's own login key on a live
        // node — which a harness can echo into a frame.
        if let Some(es) = &events {
            for key in inv.credential_values() {
                es.scrub_key(&key);
            }
            es.asked_for(inv.model.as_deref());
        }
        profiles.used(at);
        // **§6.1 step 3's position, and it is a move rather than a new call.** The version used to be
        // asked for after the child had been run and reaped, which was the only place it *could* be
        // asked while `Spawned` was written there too. Step 7's confirmation now goes out at the
        // instant the process exists, and it carries this field, so the probe has to precede the
        // launch — which is where §6.1 step 3 put it in the first place.
        //
        // The cost is stated rather than hidden: [`HARNESS_VERSION_TIMEOUT`] now sits on the
        // pre-launch critical path, so a harness that hangs answering `--version` delays the child by
        // that bound instead of delaying its caller by that bound after the child is done. It is the
        // same total, spent before rather than after, and it is bounded for the same reason.
        //
        // Asked **once**, not once per reader. The `Spawned` record below and `contract.child.version`
        // further down both need it, and each used to run its own `--version` — two processes, two
        // deadlines to hang on, and two chances for the journal and the contract to disagree about the
        // version of a single node's harness.
        let version = probed_version
            .get_or_insert_with(|| harness_version(&inv.program, agent_type.harness))
            .clone();
        let announce_started =
            |pid: i32| announce(pid, &version, inv.model.as_deref(), endpoint.as_ref());
        // **A contracted child does not get a pane, and the refusal is the design rather than a
        // gap.** A child is defined by §9's `TaskContract`: it is spawned to do a task and to
        // `report`, under the wall clock its contract records. A pane node is a TUI, which takes
        // no turn at all until a human presses return — so a contracted child in a pane is a task
        // that can only ever time out, and the contract would record that as the child's failure.
        // A pane belongs to a **root**: a node an operator started and is watching. Refused here,
        // still before the seam below, so the worktree it never used is taken back.
        if path == LaunchPath::Terminal {
            return Err(SpawnError::UnsupportedChildSurface(agent_type.harness));
        }
        // **The first-execution seam.** Every prelaunch refusal is behind this line; the child
        // process starts in the match below and may write the only copy of its work into the
        // worktree before a contract is durable, so from here the success tail decides the reap.
        prelaunch.disarm();
        let run = match path {
            LaunchPath::Terminal => unreachable!("a terminal child is refused above"),
            LaunchPath::LaunchOnly => launch_only_child(
                &inv,
                node_tmp.path(),
                attempt_bound,
                &announce_started,
                &session,
                events.as_ref(),
                adapter.as_ref(),
            ),
            // **The fifth harness, as a child.** §9's M5 clause 1 asks for ACP agents running *as
            // children through the single ACP adapter*, and until this arm existed the only thing that
            // had ever driven one was `marion doctor --try` — a probe, which has no worktree, no
            // contract, no journal and no bridge, so it could not answer the clause however green it
            // was. That is the sixth "fully tested in isolation and unreachable from any binary" of
            // the day, and this arm is the fix.
            //
            // The declaration is asked of the adapter here rather than rebuilt in the driver, so the
            // frame marion sends and the frame `McpRoute::Session` verified are the same object.
            //
            // **Recorded as it lands**, as the other two paths are: every line the agent writes
            // reaches the child's `events.jsonl` while the turn runs (the sink scrubs an endpoint
            // key), and the session watch reads the `sessionId` its `session/new` answered with —
            // the id a resume's `session/load` hands back.
            LaunchPath::Acp => crate::acp_child::run_acp_child(crate::acp_child::AcpChildSpec {
                inv: &inv,
                tmpdir: node_tmp.path(),
                session_declaration: adapter.session_declaration(&launch, &ctx)?,
                prompt: &req.prompt,
                bound: attempt_bound,
                on_started: &announce_started,
                on_line: Some(&|line: &str| {
                    if let Some(es) = events.as_ref() {
                        es.record_line(line);
                    }
                    session.observe_line(line);
                }),
                turns: feed(),
                policy: crate::acp_child::ClientPolicy::for_node(
                    &inv.cwd,
                    &agent_type,
                    req.is_read_only(),
                ),
                boot: adapter.boot(),
                anonymous_as: adapter.anonymous_agent(),
            })
            .map(|r| ChildRun {
                stdout: r.stdout,
                stderr: r.stderr,
                exit: crate::acp_child::turn_exit(r.exit),
                capture_truncated: r.capture_truncated,
                // ACP has a permission surface (`session/request_permission`) and marion answers it
                // permissively in the driver, so nothing is denied on this path yet. An empty vector
                // here is therefore "marion refused nothing", which is true, and **not** the
                // `LaunchOnly` arm's "no ask could reach marion at all". When a policy lands, this is
                // the field it fills; §11 item 24's two axes are why the distinction is written down
                // rather than left to look identical.
                denied_permissions: vec![],
                // ACP's reader is code, and no refused-credential frame was measured on it.
                stopped: None,
                last_turn_at: r.last_turn_at,
                after_report: r.after_report,
                reported_at: r.reported_at,
            })
            .map_err(SpawnError::from),
            // **codex over app-server**: the same driver as ACP under a thread vocabulary. The
            // opening request is the adapter's (`thread/start`, or `thread/resume` of the node's
            // session), and the gate is marion's MCP server reporting ready — where the launch
            // declares it. Recorded as it lands, exactly as the ACP arm records.
            LaunchPath::AppServer => crate::app_server::run_app_server(app_server_spec(
                adapter.as_ref(),
                &inv,
                node_tmp.path(),
                &launch,
                &ctx,
                &req.prompt,
                attempt_bound,
                &announce_started,
                &|line: &str| {
                    if let Some(es) = events.as_ref() {
                        es.record_line(line);
                    }
                    session.observe_line(line);
                },
                feed(),
                &|frame| adapter.auth_refusal(frame),
            )?)
            .map(|r| ChildRun {
                stdout: r.stdout,
                stderr: r.stderr,
                exit: crate::rpc::turn_exit(r.exit),
                capture_truncated: r.capture_truncated,
                // The row's answers decline every approval; a decline is the model's to read, not a
                // permission marion withheld from an operator, so nothing is recorded here.
                denied_permissions: vec![],
                stopped: r.stopped,
                last_turn_at: r.last_turn_at,
                after_report: r.after_report,
                reported_at: r.reported_at,
            })
            .map_err(SpawnError::from),
            LaunchPath::Duplex => duplex_child(
                &inv,
                ChildDuplex {
                    agent_id: &agent_id,
                    tmpdir: node_tmp.path(),
                    ready_file: ready_file
                        .as_deref()
                        .expect("the duplex path always mints a marker"),
                    prompt: &req.prompt,
                    bound: attempt_bound,
                    depth: ctx.depth,
                    events: events.as_ref(),
                    on_started: &announce_started,
                    session: &session,
                    turns: feed(),
                    stop_on: &|frame| adapter.auth_refusal(frame),
                    dialect: duplex::Dialect::of(adapter.spec()),
                    abort: adapter.spec().abort.headless,
                    boot: adapter.boot(),
                },
            ),
        };
        // **Checked before the launch's own `?`, and that ordering is the whole point.** The kill above
        // makes the driver return *something* — a signalled exit on one path, a `DuplexError` on the
        // other — and either of those, reported as itself, would name the symptom and bury the cause.
        // Reading the cell first means the caller is told the one thing that is true about this node:
        // marion could not record it, so marion does not have it.
        if let Some(why) = unaccountable.take() {
            return Err(SpawnError::UnaccountableNode {
                agent_id: agent_id.clone(),
                // The error's *shape*, never a copy of the record that would not fit. This string is
                // journaled inside a `SpawnAborted`, and pasting a 16 KiB record into the explanation
                // of why a 16 KiB record was refused would fail the same cap twice.
                why: why.to_string(),
            });
        }
        // An attempt the operator killed is the node's end, never a reason to rotate to the next
        // key: asked without settling the race, which `process_ended` does once, after the loop.
        let killed = observer.ended_by(&agent_id).is_some();
        // A driver that failed because the kill landed before its first turn (the node died before
        // `initialize`, say) is a node marion *did* decide the fate of: the kill's `KillConfirmed`
        // is its terminal record, so the abort guard must not add a `SpawnAborted` beside it. The
        // error still goes back to the caller as the driver reported it.
        if run.is_err() && killed {
            resolution.armed = false;
            spend.closes = false;
        }
        let mut run = spend.aborting(resolution.filed(run))?;
        // An endpoint node's key never outlives the process in what it wrote: a harness that echoes
        // its credential in an error would otherwise put it in the contract and the event log.
        redact_run(&mut run, endpoint.as_ref(), gateway.as_ref());
        // A kill never becomes a failover: an attempt the operator ended is the node's end.
        if killed {
            break (launch, inv, run, version);
        }
        match next_attempt(
            endpoint.as_ref(),
            &profiles,
            at,
            &run,
            adapter.as_ref(),
            tree_of(env, &wt),
            base.as_ref(),
            bound.saturating_sub(launched_at.elapsed()),
        ) {
            Some((Next::Credential(next), cause)) => {
                failovers.push(marion_core::contract::CredentialFailover {
                    from: endpoint
                        .as_ref()
                        .map(|e| e.credential.to_string())
                        .unwrap_or_default(),
                    to: next.credential.to_string(),
                    cause,
                });
                endpoint = Some(next);
            }
            // Journaled before the relaunch, as the profile it names.
            Some((Next::Profile(next), cause)) => {
                profiles.record_failover(at, next, &cause, &env.project_dir, &agent_id);
                at = next;
                session.restart(at);
            }
            None => break (launch, inv, run, version),
        }
        clear_ready_marker(ready_file.as_deref());
    };
    let announce_started =
        |pid: i32| announce(pid, &version, inv.model.as_deref(), endpoint.as_ref());
    // **Every permission marion refused on this child's behalf**, through the same emitter the root
    // uses (`journal::record_permission_denials`), which is also where the argument for the journal
    // being the *only* destination lives. Until this call existed `duplex_child` discarded
    // `DuplexOutcome.denied_permissions` and a child's denial appeared in no contract and no
    // journal record at all — while §5.2's ask is genuinely reachable on a duplex child, since
    // `claude_code::SPEC` carries `--permission-prompt-tool stdio` unconditionally.
    //
    // Written after `Spawned` and before `Exited`, which is the order the events happened in: the
    // ask can only arrive from a process that exists, and only before it has finished.
    crate::journal::record_permission_denials(
        &env.project_dir,
        &agent_id,
        &run.denied_permissions,
        "denied: no one is attached to approve it and no rule allows it",
    );
    // §6.1 step 9, through the same seam as step 5. This was codex-JSONL-specific until now, so a
    // gemini or opencode child's report was unreadable and its contract said `Unreported` about a
    // run that had reported — the §12 silent-failure shape, one layer down from the dispatch bug.
    let mut parsed = adapter.parse_stream(&run.stdout, run.exit);
    // A resume the harness answered with a fresh session (agy's unknown `--conversation`, exit 0)
    // is a run with none of the resumed node's history: the more specific claim, so it wins.
    if let Some(why) = adapter.resume_refusal(
        &run.stdout,
        req.resume.as_ref().and_then(|r| r.session.as_deref()),
    ) {
        parsed.failure = Some(why);
    }
    let row = marion_harness::adapter::harness_spec(adapter.harness());
    let mut outcome = ChildOutcome::from_stream(
        parsed,
        run.exit,
        row.quiet_stderr(&run.stderr),
        req.report_schema.as_ref(),
    );
    outcome.unreported_tail = unreported_tail(adapter.as_ref(), run.last_turn());
    outcome.after_report = run.after_report;
    outcome.reported_at = run.reported_at;
    note_stopped(&mut outcome, &run);
    // **The process has ended; nothing terminal is written yet.** The one instant at which "did
    // marion end this on a kill?" can be asked and answered for good — see
    // [`SpawnObserver::process_ended`] — told whether the node had reported, which a budget's
    // stop does not undo.
    let ended_by_kill = observer.process_ended(&agent_id, outcome.narrative.is_some());
    // **§7.6's descendant gate, at the only moment it can run**: the process has stopped and
    // nothing terminal is written yet — no `Exited`, no contract, no closing bookend. A voluntary,
    // unreported stop with a live descendant is *held* here, on the remainder of `bound`, and the
    // verdict is applied to the contract below once `build_contract` has assembled it.
    //
    // A node marion killed did not *stop*: it was ended, and holding it for its descendants — or
    // continuing it into another generation — would hold a cancellation the operator asked for.
    // It is exempt the way a timeout is.
    // **And every stop is a turn boundary** (`crate::continuation::boundary`): on the
    // continuation lane a message waiting now, or arriving during the hold, relaunches this same
    // node under its observed session as its next generation, on what is left of the one `bound`.
    // The gate runs again at that generation's stop, over the outcome folded so far, and only the
    // last stop's verdict reaches the contract. Every other lane passes no inbox and gates once.
    let deadline =
        Instant::now() + bound.saturating_sub(spawned_at.0.elapsed().unwrap_or_default());
    let mut generation = 1u32;
    let gated = if ended_by_kill {
        crate::descendant_gate::Gated::default()
    } else {
        loop {
            let mut gate =
            |o: &ChildOutcome,
             wait: &mut crate::descendant_gate::Pause<'_, crate::inbox::Message>| {
                crate::descendant_gate::gate_or_woken(
                    observer,
                    &agent_id,
                    &env.project_dir,
                    o,
                    spawned_at.0,
                    bound,
                    wait,
                )
            };
            let turn = crate::continuation::boundary(
                continuation.as_ref(),
                &outcome,
                !adapter.reported(run.last_turn()),
                session.session().as_deref(),
                deadline,
                &mut gate,
            );
            let (message, resume) = match turn {
                crate::continuation::Turn::Last(gated) => break gated,
                crate::continuation::Turn::Next { message, session } => (message, session),
            };
            let Some(turns) = continuation.as_ref() else {
                unreachable!("a next turn is only ever taken from an inbox")
            };
            generation += 1;
            let via = format!("continuation:gen{generation}");
            // The same launch, resumed: `node/resume`'s spelling (the row's resume grammar), with the
            // message as the prompt, compiled and declared exactly as the first generation was.
            let (next_launch, held) = continuation_launch(
                env,
                &wt,
                (base.as_ref(), &trust_record),
                &launch,
                resume,
                crate::inbox::render(&message),
            );
            *repo_config_held.borrow_mut() = held;
            let next_inv = match declare_and_compile(adapter.as_ref(), &next_launch, &ctx) {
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
            let announce_generation = |pid: i32| {
                announce_started(pid);
                let failed = unaccountable.take();
                if failed.is_none() {
                    turns.delivered(&message.id, &via);
                    carried.set(true);
                }
                unaccountable.set(failed);
            };
            let left = deadline.saturating_duration_since(Instant::now());
            let next = launch_only_child(
                &next_inv,
                node_tmp.path(),
                left,
                &announce_generation,
                &session,
                events.as_ref(),
                adapter.as_ref(),
            );
            if let Some(why) = unaccountable.take() {
                turns.dropped(
                    &message.id,
                    "the continuation's process could not be journaled",
                );
                return Err(SpawnError::UnaccountableNode {
                    agent_id: agent_id.clone(),
                    why: why.to_string(),
                });
            }
            let mut next = match next {
                Ok(next) => next,
                // A process that never started carried nothing; one that did was already delivered to,
                // and its failure is the node's outcome of the turn it did not finish.
                Err(e) if !carried.get() => {
                    turns.dropped(
                        &message.id,
                        &format!("the continuation that would carry it did not start: {e}"),
                    );
                    continue;
                }
                Err(e) => return Err(e),
            };
            // Redacted like the first generation's capture, and for the same reason.
            redact_run(&mut next, endpoint.as_ref(), gateway.as_ref());
            let mut later = ChildOutcome::from_stream(
                adapter.parse_stream(&next.stdout, next.exit),
                next.exit,
                row.quiet_stderr(&next.stderr),
                req.report_schema.as_ref(),
            );
            note_stopped(&mut later, &next);
            later.unreported_tail = unreported_tail(adapter.as_ref(), next.last_turn());
            later.after_report = next.after_report;
            later.reported_at = next.reported_at;
            outcome = crate::continuation::fold(outcome, later);
            run = ChildRun {
                capture_truncated: run.capture_truncated || next.capture_truncated,
                ..next
            };
        }
    };

    // **§6.7's honest degradation, and the `Option` is the whole of it.**
    //
    // Both routes need a `base_commit` to diff against, so with no commit there is no route — which
    // is precisely the case §6.7 reserves `scope_enforced: false` for: the flag records whether the
    // check *ran*, not whether it passed. `None` propagates that into `build_contract`, which is the
    // only thing that can turn it into the flag.
    //
    // `changed_paths(..)` used to be `.unwrap_or_default()`, which collapsed *failed* into *empty*
    // and left the flag `true` — a clean bill of health issued by a check that never ran. Failure
    // and absence now travel the same honest path, because a git call that errored told marion
    // nothing about what changed either.
    //
    // No `changed_paths` is fabricated for the no-git case, and there is deliberately no filesystem
    // fallback (mtimes, a directory walk): git is §6.7's one authority for this field, so a second
    // source would be a different measurement wearing the same field name.
    let tree = tree_of(env, &wt);
    let changed = base.as_ref().and_then(|b| changed_paths(tree, b).ok());
    let diff = base
        .as_ref()
        .and_then(|b| diff_text(tree, &agent_dir.git_scratch(), b).ok())
        .filter(|d| !d.is_empty());
    // **The child's work onto its own branch, over the same sealed tree the diff describes** —
    // before verification can write into it, and before the reap below removes it. Without this
    // the reap deleted uncommitted work and the diff text was the only copy left.
    // A reviewer's change is a violation to record, never work to land.
    let landed = crate::spawn::Landed::land(
        tree,
        &workspace,
        base.as_ref().filter(|_| req.review.is_none()),
        changed.as_deref(),
        &crate::spawn::commit_message(
            &req.agent_type,
            &task_id.0,
            outcome.narrative.as_deref(),
            &req.prompt,
        ),
    );
    // **After `changed_paths` and the diff, never before.** Verification writes into the worktree
    // — a `cargo test` leaves a `target/`, a formatter rewrites files — and §6.7's diff is the
    // child's work, so the measurement is taken first and the commands run over the sealed
    // result. The request itself is always recorded (`verification_commands`), so the contract
    // says what was asked even where `verification_evidence` decides nothing ran.
    // Inside the sandbox the child itself ran under, so a verification line the child's work can
    // steer (a test's build script) is kept to the workspace as the child was: marion's own where
    // it applied to the node, else the child's harness sandbox where its row has one; as the
    // operator otherwise, which the contract then says (`verification_containment`).
    let under = inv.sandbox.as_ref().map(|plan| VerifyUnder {
        plan,
        tmpdir: node_tmp.path(),
    });
    let sandbox = match under {
        Some(_) => None,
        None => marion_harness::containment::verify_prefix(&agent_type),
    };
    let verification = verification_commands(&req.verification, &wt, sandbox.as_ref());
    // Nothing runs over a killed node's workspace, for `verification_evidence`'s own reason about a
    // timed-out one: it is whatever the kill left.
    let evidence = if ended_by_kill {
        vec![]
    } else {
        verification_evidence(&outcome, &verification, under)
    };
    // Every lane and generation handed its lines to the one session watch, which kept the first.
    outcome.first_output = session.first_output();
    let mut contract = build_contract(
        task_id.clone(),
        requester.id(),
        // Read off the **adapter**, not off `agent_type`: the contract is §6.7's audit record, so
        // the harness it names must be the one that actually produced the work, never the one that
        // was asked for. Sourcing it here makes that an invariant the code enforces rather than one
        // a reader has to check.
        adapter.harness(),
        RepoIdentity {
            git_common_dir: crate::socket::git_common_dir(&req.repo),
            head_branch: None,
        },
        base,
        workspace,
        &req.prompt,
        &req.acceptance_criteria,
        &agent_type.scope_ceiling,
        &requested,
        // **`bound`, not `req.timeout_secs`** — §6.7's compiled-value rule applied to the wall
        // clock. The contract is the audit record of what marion did, so it must name the clock the
        // node actually ran under; recording the asked-for number would let a clamped request
        // (see [`MAX_TIMEOUT_SECS`]) produce a contract asserting a bound that was never enforced.
        Duration::from_secs(bound.as_secs()),
        spawned_at,
        &outcome,
        changed,
        diff,
        verification,
        evidence,
    );
    contract.base_ref = req.base_ref.clone();
    let held = repo_config_held.into_inner();
    contract.repo_config_held = held.paths;
    contract.repo_config_unverified = held.unverified;
    // Said plainly beside the evidence it describes: whether those lines were kept to the
    // workspace, or ran as the operator.
    if let Some(completion) = contract.completion.as_mut()
        && !completion.evidence.is_empty()
    {
        completion.verification_containment = Some(if under.is_some() || sandbox.is_some() {
            marion_core::contract::VerificationContainment::Sandboxed
        } else {
            marion_core::contract::VerificationContainment::Uncontained
        });
    }
    note_capture_truncated(&mut contract, run.capture_truncated);
    // The run's cause, and on a usage limit the notice the parent reads — nothing more.
    if contract
        .completion
        .as_ref()
        .is_some_and(|c| c.status != marion_core::contract::ExitStatus::Ok)
    {
        let stream = adapter.parse_stream(&run.stdout, run.exit);
        profiles.settle(
            at,
            // Named as its profiles are: `opencode`, on either lane.
            adapter.profile_harness(),
            &mut contract,
            attempt_cause(
                adapter.as_ref(),
                &run,
                stream.failure.as_deref(),
                endpoint.as_ref(),
            ),
        );
    }
    contract.child.version = version;
    // Read off the **compiled invocation** for the same reason, one step further: §3.1 makes the
    // marion-name → harness-name mapping the adapter's, and §6.7's `allowed_tools` records "the
    // compiled, harness-native constraint". So this records what went on the wire — which is
    // `None` for codex, whose `exec` surface carries no model argument, even when the request or
    // the agent type named one.
    //
    // **Except where the stream names the model that ran**, which answers the one case argv cannot:
    // a launch that named no model ran the harness's own default, and argv's `None` would record
    // an absence about a model that did run (live smoke s2: claude's `init` said
    // `claude-haiku-4-5-20251001` for `--model haiku`).
    contract.child.model = events
        .as_ref()
        .and_then(|es| es.model())
        .or_else(|| inv.model.clone());
    // Where an endpoint node's requests went, beside the model that went there.
    contract.child.provider = endpoint.as_ref().map(|e| e.provider.clone());
    contract.child.route = endpoint.as_ref().map(|e| e.route.as_str().to_string());
    contract.child.credential = endpoint.as_ref().map(|e| e.credential.to_string());
    contract.child.credential_failover = failovers;
    // **The third field sourced from what ran rather than from what was asked for**, joining
    // `harness` and `model` above (`32ec905`). §6.7's `allowed_tools` records *"the compiled,
    // harness-native constraint — or the harness's coarsest equivalent where it has no per-tool
    // allowlist at all"*, and only the adapter that just compiled `launch` knows which of those
    // this node got, or what it says.
    //
    // Derived from the same `launch` the invocation was compiled from, so the record cannot
    // describe a launch that did not happen. It varies per node now that an agent type can declare
    // tools: before this axis every child was `[report]` and a constant lost nothing, which is
    // exactly why the constant survived so long — the contract is the only durable record of what a
    // given child was actually permitted, and §11 item 24 is what happens when that record and the
    // run disagree.
    //
    // The `?` cannot fire in practice — `compile` above maps the same declaration and would have
    // refused first — and it is propagated rather than swallowed because an audit record that
    // silently guesses is worse than a spawn that stops.
    contract.allowed_tools = adapter.compiled_permissions(&launch)?;
    let tally = req
        .review
        .as_ref()
        .and_then(|t| record_review(&mut contract, t, adapter.read_only_rule()));
    // §7.6's flags, from the gate that ran above — `reported_early`, `held_to_timeout`,
    // `died_before_gate` and the live set — written onto the completion before it reaches disk.
    gated.apply(&mut contract);
    landed.apply(&mut contract);
    // How marion ended it, read once and matched whole: the contract says what the journal does.
    match observer.marion_end(&agent_id) {
        Some(MarionEnd::Ended { by, signal }) if ended_by_kill => {
            record_cancelled(&mut contract, &by, signal)
        }
        Some(MarionEnd::Overrun { by }) => record_overrun(&mut contract, &by),
        Some(MarionEnd::Ended { .. }) | None => {}
    }
    // **What the node spent, from the stream as it was recorded** — every generation's, added —
    // into the contract, and into the journal's one record of it, before the terminal records.
    let spent = spend.record();
    if let Some(completion) = contract.completion.as_mut() {
        completion.usage = spent;
    }
    // Only a tree marion made is marion's to remove. A `shared-cwd` child ran in the caller's own
    // directory, and git refuses `worktree remove` only on the *main* working tree — so a caller in
    // a linked worktree would have its checkout deleted by the cleanup of a child it lent it to.
    // And not while it holds the only copy of work marion failed to commit.
    //
    // **Before the terminal record, never after it.** `Exited` is what every client is told the node
    // ended by; a `node/resume` sent on that news found the tree still there, launched into it, and
    // lost it to this removal mid-spawn. Removed first, the tree is gone by the time anyone hears
    // the node is over, and the resume is refused by name instead.
    if let Workspace::Worktree { path, branch } = &contract.workspace
        && landed.may_reap()
    {
        cleanup(
            &env.project_root,
            path,
            &agent_dir.git_scratch(),
            branch,
            contract.base_commit.as_ref(),
        );
    }
    let returned = persist_contract_and_close_stream(
        env,
        &agent_dir,
        &agent_id,
        &contract,
        events.as_ref(),
        &req.agent_type,
        ended_by_kill,
    )?;
    // §4.3: the journal records **that a contract exists and how it ended**, never its contents —
    // the file is the contract (§6.7), and copying it here would be a second source of truth.
    // Written after `persist_then_cap` returns, so the record cannot claim a file that was never
    // written; the node is `agent_id` (the child the contract is about) and `requester` is the
    // caller, which is §6.7's own distinction, kept.
    crate::journal::record(
        &env.project_dir,
        RecordKind::ContractPersisted(ContractPersisted {
            review: tally,
            agent_id: agent_id.clone(),
            task_id: task_id.clone(),
            requester: requester.id(),
            status: contract.completion.as_ref().map(|c| c.status),
            changed: contract
                .completion
                .as_ref()
                .and_then(|c| u32::try_from(c.changed_paths.len() + c.changed_paths_omitted).ok()),
        }),
    );
    // The run's search line, from the contract as it was persisted, with the keys its stream was
    // scrubbed of. After the record, so the digest never names a run the journal does not.
    let mut keys = events
        .as_ref()
        .map(|es| es.scrub_keys())
        .unwrap_or_default();
    keys.extend(endpoint.as_ref().and_then(|e| e.key.clone()));
    crate::search::digest::append(
        &env.project_dir,
        crate::search::digest::Run::of_child(
            &returned,
            &agent_id,
            requester.parent_id(),
            &req.agent_type,
        ),
        &crate::export::scrub::Scrubber::from_process(keys),
    );
    // The intent is resolved: `Spawned` and `Exited` are on the record above, so the abort this
    // guard would otherwise write would contradict them.
    resolution.armed = false;
    Ok(returned)
}

/// **§6.7's classification of a child marion ended on an operator's kill**: `Cancelled`, whatever
/// the stream or the exit code would have made of the signalled process — the same precedence a
/// timeout has in `build_contract`, because both are marion's own attributed act. The description
/// keeps what marion observed of the process and names marion as the sender first, as §6.7 asks.
/// A reviewer's contract, finished: the row's read-only switch named in `allowed_tools` beside the
/// constraint the row always records, and its report read into `Completion::findings`. Returns the
/// tally the journal carries, or `None` where there is nothing to count — the reviewer never
/// reported, or its report could not be read, which is said in the exit description and is never
/// a block.
fn record_review(
    contract: &mut TaskContract,
    target: &crate::review::Target,
    read_only: marion_harness::spec::ReadOnly,
) -> Option<marion_core::review::ReviewTally> {
    contract
        .allowed_tools
        .push(format!("read-only:{}", read_only.kind()));
    let completion = contract.completion.as_mut()?;
    if !read_only.blocks_writes() {
        completion.exit.description = format!(
            "{}; {}",
            completion.exit.description,
            crate::review::UNGUARDED
        );
    }
    let narrative = completion.narrative.as_ref().map(|n| n.value.as_str());
    match crate::review::verdict(narrative, target)? {
        Ok(v) => {
            let tally = marion_core::review::ReviewTally::of(&v);
            completion.findings = Some(v.findings);
            Some(tally)
        }
        Err(e) => {
            completion.exit.description = format!("{}; {e}", completion.exit.description);
            None
        }
    }
}

/// **How marion ended a node**, as its thread writes it into the contract: one value read under the
/// nodes lock, so the contract and the cancel's `KillConfirmed` say the same thing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarionEnd {
    /// Marion ended it for `by`. `signal` is the signal marion sent, where it sent one: then that
    /// signal is the node's end, not the exit the thread happened to read.
    Ended {
        by: marion_core::journal::CancelBy,
        signal: Option<i32>,
    },
    /// A budget stop arrived after the node had reported: its result stands, and the stop is said
    /// beside it as an overrun.
    Overrun { by: marion_core::journal::CancelBy },
}

fn record_cancelled(
    contract: &mut TaskContract,
    by: &marion_core::journal::CancelBy,
    signal: Option<i32>,
) {
    if let Some(completion) = contract.completion.as_mut() {
        completion.status = ExitStatus::Cancelled;
        // **The end is the signal marion sent, where it sent one**, as its `KillConfirmed` says:
        // what the thread read off the exit raced that signal (a codex child read "exited with
        // code 0" under a SIGKILL the journal recorded).
        if let Some(signal) = signal {
            completion.exit.code = None;
            completion.exit.signal = Some(signal);
            completion.exit.description =
                format!("marion sent SIGKILL (signal {signal}) to end its process");
        }
        // A budget that stopped the run is its cause, for a parent to read without parsing words.
        if let marion_core::journal::CancelBy::Budget {
            owner,
            scope,
            spent,
            limit,
            basis,
            priced,
        } = by
        {
            completion.failure_cause = Some(marion_core::contract::FailureCause::Budget {
                owner: owner.clone(),
                scope: *scope,
                spent: *spent,
                limit: *limit,
                basis: *basis,
                priced: priced.clone(),
            });
        }
        completion.exit.description = ended_on_cancel("node", by, &completion.exit.description);
    }
}

/// **A budget's stop that arrived after the node had reported**: the result stands — status,
/// evidence and all — and the stop is said beside it as an overrun.
fn record_overrun(contract: &mut TaskContract, by: &marion_core::journal::CancelBy) {
    if let Some(completion) = contract.completion.as_mut() {
        completion.exit.description = format!(
            "{}; its report had landed when marion stopped it on {} — an overrun after finished \
             work, so its result is kept",
            completion.exit.description,
            by.describe()
        );
    }
}

/// **The words for a `what` (a node, a root) marion ended for `by`**, then what marion observed of
/// its process: the one sentence both paths write, so a budget's stop is never told as the
/// operator's kill.
pub(crate) fn ended_on_cancel(
    what: &str,
    by: &marion_core::journal::CancelBy,
    observed: &str,
) -> String {
    format!(
        "marion ended this {what} on a cancel by {}; {observed}",
        by.describe()
    )
}

/// **Whether a launch of `agent_type` runs read-only**: asked for (a read-only step) or a type
/// that may only read ([`marion_harness::authority::Hold::of`]). One function for a root, a child
/// and the checks that judge a type before either launches, so the three cannot disagree about it.
pub fn launches_read_only(agent_type: &AgentType, asked: bool) -> bool {
    marion_harness::authority::Hold::of(agent_type, asked).is_read_only()
}

/// [`marion_harness::authority::Hold::of`] for a launch about to happen, **refused on a row that
/// cannot refuse a write**: such a node is never run with more than it was given, since a write
/// would land before marion could only record it. A reviewer is the one exception, chosen
/// explicitly and told so (`crate::review::UNGUARDED`) — and its authority says it writes
/// ([`marion_harness::authority::acts`]).
pub fn read_only_launch(
    agent_type: &AgentType,
    asked: bool,
    reviewer: bool,
) -> Result<marion_harness::authority::Hold, SpawnError> {
    let hold = marion_harness::authority::Hold::of(agent_type, asked);
    let rule = marion_harness::adapter::read_only_rule(
        agent_type.harness,
        agent_type.acp_agent.as_deref(),
    );
    if hold.is_read_only() && !reviewer && !rule.blocks_writes() {
        return Err(SpawnError::Harness(
            marion_harness::HarnessError::CannotBeReadOnly {
                harness: agent_type.harness,
                agent_type: agent_type.name.clone(),
                note: rule.note(),
            },
        ));
    }
    Ok(hold)
}

/// The availability axis a node is launched with, in marion's vocabulary: its type's tools, and
/// for a read-only node (a reviewer, a read-only step, a type that may only read) none that
/// changes anything — not `write`, and not `edit` or `bash` either, each of which changes files
/// on a tools-axis row. Its row's `ReadOnly` switch does the rest.
fn launch_tools(req: &SpawnRequest, agent_type: &AgentType) -> Vec<String> {
    agent_type
        .tools
        .iter()
        .filter(|t| !req.is_read_only() || t.as_str() == marion_core::agent_type::TOOL_READ)
        .cloned()
        .collect()
}

/// The scope a child asked for, in §5.4's vocabulary: an empty `writable_scope` is the whole
/// workspace, not nothing.
fn requested_scope(req: &SpawnRequest) -> Vec<Glob> {
    // A reviewer (or a read-only step) may write nothing: an empty list matches no path, so every
    // change it makes is a scope violation on its contract — the record every row's read-only
    // switch backs up.
    if req.is_read_only() {
        return Vec::new();
    }
    if req.writable_scope.is_empty() {
        vec![Glob("**".into())]
    } else {
        req.writable_scope.iter().cloned().map(Glob).collect()
    }
}

/// **§6.6's two workspaces, selected by §5.4's `isolation` and by nothing else.**
///
/// `make_worktree` used to run unconditionally, which is what made git a *precondition* for
/// running marion at all rather than one strategy for containing a child: §2 keys a project on
/// *"the git common-dir, falling back to cwd"* and is explicit that the alternative was
/// "refusing to run outside git", but a `spawn` in a directory with no repository died on git's
/// own stderr several steps further in. The two arms below are the whole of that fix.
///
/// The order matters. Everything that can be refused is refused before `make_worktree`, because
/// a worktree is the first *irreversible* thing a spawn does — a failed spawn that already added
/// one leaves a directory, a `.git/worktrees/` entry and a branch behind.
///
/// Returns the workspace, the commit §6.7's diff is taken against (`None` where there is none),
/// and the cwd claim the caller must hold for the child's whole run.
fn select_workspace(
    req: &SpawnRequest,
    agent_type: &AgentType,
    project: &ProjectDir,
    project_root: &Path,
    agent_id: &AgentId,
    branches: &[String],
    carry_branch: Option<&str>,
) -> Result<
    (
        Workspace,
        Option<Oid>,
        crate::spawn::CwdClaim,
        PrelaunchWorktree,
    ),
    SpawnError,
> {
    let agent_dir = &project.agent(agent_id);
    // **A resume takes the tree it left, and this arm is why the workspace is journaled at all.**
    // Neither branch below is right for a second life: `make_worktree` on a tree that already
    // exists fails, and a *fresh* worktree would be a directory the resumed session has never seen
    // — the harness would refuse it or start over, and marion would have called that a resume.
    // §6.6's occupancy claim is retaken for a `shared-cwd` node, because the claim died with the
    // supervisor that held it and the guarantee it makes has not changed.
    if let Some(r) = &req.resume {
        // `node/resume` checked the tree, and a cleanup may have removed it since; checked again
        // at the launch, so nothing is started into a directory that is not there.
        if !r.workspace.path().is_dir() {
            return Err(SpawnError::ResumeTreeGone {
                path: r.workspace.path().to_path_buf(),
            });
        }
        let base = crate::spawn::head_commit(tree_in(project, project_root, r.workspace.path()));
        let claim = match &r.workspace {
            Workspace::SharedCwd { path }
                if marion_harness::writes_files(agent_type) && !req.allow_concurrent_writes =>
            {
                crate::spawn::CwdClaim::claim(path, agent_id)?
            }
            _ => crate::spawn::CwdClaim::none(),
        };
        return Ok((r.workspace.clone(), base, claim, PrelaunchWorktree::none()));
    }
    match req.isolation {
        Isolation::Worktree => {
            // **Asked before it is attempted**, so the answer is marion's sentence and not git's.
            // `git_common_dir` is §2's own derivation, so "not a repository" here and "keyed on cwd"
            // there are one determination rather than two that could drift.
            if crate::socket::git_common_dir(&req.repo).is_none() {
                return Err(SpawnError::NotAGitRepo {
                    cwd: req.repo.clone(),
                });
            }
            let wt = agent_dir.worktree();
            crate::agent_fs::AgentFs::open(wt.parent().expect("agent worktree has a parent"))?;
            // A reviewer's tree is the reviewed work as it landed, so it reads what it judges.
            // A workflow step's tree is the earlier step's work it builds on.
            let at = req
                .review
                .as_ref()
                .and_then(|t| t.commit.as_ref())
                .or_else(|| req.workflow.as_ref().and_then(|w| w.base.as_ref()))
                // A spawn's own `base`, resolved by its handler.
                .or(req.base.as_ref());
            // A caller in a worktree marion made (under this project's agent dirs) hands its child
            // its current state, committed onto the branch marion recorded for it; the operator's
            // own checkout is never committed to. See `make_worktree`.
            let carry_onto = carry_branch.filter(|_| req.repo.starts_with(project.agents_dir()));
            let (base, branch) = crate::spawn::make_worktree_at(
                tree_in(project, project_root, &req.repo),
                &wt,
                branches,
                at,
                carry_onto,
            )?;
            let prelaunch = PrelaunchWorktree {
                repo: project_root.to_path_buf(),
                hold: agent_dir.git_scratch(),
                target: Some((wt.clone(), branch.clone(), base.clone())),
            };
            Ok((
                Workspace::Worktree { path: wt, branch },
                Some(base),
                crate::spawn::CwdClaim::none(),
                prelaunch,
            ))
        }
        Isolation::SharedCwd => {
            // **The caller's own directory, untouched.** No worktree, no branch, and deliberately
            // no `git init`: §6.6 says marion never auto-merges, and creating a repository in
            // someone's directory is a larger uninvited act than merging into one.
            //
            // `base_commit` is HEAD *if there is a HEAD* — a `shared-cwd` child in a repository
            // still affords §6.7's diff. Outside a repository there is no commit, and `None` is the
            // honest value; `head_commit` returns it rather than inventing a zero oid, and
            // everything downstream that needs a base is `Option`-typed for exactly this case.
            let base = crate::spawn::head_commit(tree_in(project, project_root, &req.repo));
            // §6.6: at most one write-capable node per cwd. Taken *before* the child exists and
            // released when this claim drops, which is every exit from `run_spawn_watched`.
            let claim = if marion_harness::writes_files(agent_type) && !req.allow_concurrent_writes
            {
                crate::spawn::CwdClaim::claim(&req.repo, agent_id)?
            } else {
                crate::spawn::CwdClaim::none()
            };
            Ok((
                Workspace::SharedCwd {
                    path: req.repo.clone(),
                },
                base,
                claim,
                PrelaunchWorktree::none(),
            ))
        }
    }
}

/// **A child's spend reaches the journal on every way out of its run.**
///
/// Measured live (s2, 2026-09-27): a claude child killed at its 180 s timeout recorded no usage,
/// and a run whose driver returns an error — a torn duplex stream, a process marion could not
/// journal — left through a `?` before the one line that recorded it. Whatever the stream stated,
/// every generation's, is written once: by [`Self::record`] on the contract path, before the
/// terminal records, or on drop by any other exit.
///
/// **And any other exit closes the node's stream.** A parent's blocking `spawn` reads the child's
/// stream until its closing bookend (`courier::await_contract`), and only the contract path wrote
/// one. Measured live (s5, 2026-09-30): an `opencode acp` child refused the model its launch named
/// left through the driver's `?` after its process existed, so the stream never closed and its
/// claude parent sat in `spawn` until the run's 420 s wall. The drop writes `Aborted` with the
/// error's own sentence ([`Self::aborting`]), which the parent's `spawn` then answers with.
struct SpendOnEveryEnd<'a> {
    project: &'a ProjectDir,
    agent_id: &'a AgentId,
    events: Option<&'a crate::events::EventSink>,
    recorded: bool,
    /// Why the run is leaving early, once a `?` passed through [`Self::aborting`].
    aborted: Option<String>,
    /// Whether an early exit closes the stream: not for a node the operator's kill ended, whose
    /// `KillConfirmed` is its end (see the driver's `?` in `run_spawn`).
    closes: bool,
}

impl SpendOnEveryEnd<'_> {
    /// Record the spend now and say what it was; the drop then records nothing more.
    fn record(&mut self) -> Option<TokenUsage> {
        self.recorded = true;
        let spent = self.events.map(|es| es.spent()).unwrap_or_default();
        let usage = spent.usage;
        crate::journal::record_usage(self.project, self.agent_id, spent);
        usage
    }

    /// Pass a fallible step's result through, keeping its error's sentence for the stream's
    /// closing bookend. The error itself is returned exactly as it was.
    fn aborting<T>(&mut self, result: Result<T, SpawnError>) -> Result<T, SpawnError> {
        if let Err(e) = &result {
            self.aborted = Some(e.to_string());
        }
        result
    }
}

impl Drop for SpendOnEveryEnd<'_> {
    fn drop(&mut self) {
        if !self.recorded {
            self.record();
            if self.closes
                && let Some(es) = self.events
            {
                es.lifecycle(marion_core::event::Lifecycle::Aborted {
                    reason: self.aborted.take().unwrap_or_else(|| {
                        "marion left the spawn path before the child reached a terminal record"
                            .into()
                    }),
                });
            }
        }
    }
}

/// A node's [`crate::app_server::AppServerSpec`], shared by a child and a root: the row's channel,
/// the adapter's opening request, and the readiness gate on marion's server where the launch
/// declares it. `None` for a row with no thread channel, which no app-server path reaches.
#[allow(clippy::too_many_arguments)]
pub(crate) fn app_server_spec<'a>(
    adapter: &dyn marion_harness::HarnessAdapter,
    inv: &'a Invocation,
    tmpdir: &'a std::path::Path,
    launch: &LaunchSpec,
    ctx: &SpawnCtx,
    prompt: &'a str,
    bound: StdDuration,
    on_started: &'a dyn Fn(i32),
    on_line: &'a dyn Fn(&str),
    turns: Option<crate::inbox::TurnFeed>,
    stop_on: duplex::StopOn<'a>,
) -> Result<crate::app_server::AppServerSpec<'a>, SpawnError> {
    let channel = adapter
        .spec()
        .surfaces
        .rpc()
        .ok_or(SpawnError::UnsupportedChildSurface(adapter.harness()))?;
    let opening = adapter
        .session_declaration(launch, ctx)?
        .ok_or(SpawnError::UnsupportedChildSurface(adapter.harness()))?;
    Ok(crate::app_server::AppServerSpec {
        inv,
        tmpdir,
        channel,
        opening,
        gate: (launch.mcp == marion_harness::McpDeclaration::Marion)
            .then_some(marion_harness::spec::MCP_ALIAS),
        mcp_ready: adapter.boot().budget().min(bound),
        prompt,
        bound,
        on_started,
        on_line: Some(on_line),
        turns,
        stop_on: Some(stop_on),
        abort: adapter.spec().abort.headless,
    })
}

/// Not one of §4.3's normative files: marion's own start-up handshake with a process it did not
/// spawn. Only the duplex path has a frame to withhold, so only it has a marker to wait on.
fn child_ready_file(path: LaunchPath, agent_dir: &AgentDir) -> Option<PathBuf> {
    match path {
        LaunchPath::Duplex => {
            let f = agent_dir.path().join("mcp-ready");
            let _ = std::fs::remove_file(&f);
            Some(f)
        }
        // **The ACP gate is `session/new`'s own response, and it is the agent's rather than
        // marion's.** marion does not start this bridge: the agent does, off the `mcpServers` block
        // in the declaration, and it answers `session/new` when the session — its declared MCP
        // servers included — is open. That answer is what `run_acp_child` waits on before a prompt
        // goes out, so the frame *is* withheld behind a gate; the gate is just not a file marion
        // touches. S21 and S23 both measured the tool call landing after it, on two different
        // providers, which is the evidence a marker would otherwise be standing in for.
        //
        // A marker would also be a second gate with nothing behind it: the bridge writes it, and on
        // this path marion has no way to tell whether the agent even intends to start the bridge
        // before it has answered.
        LaunchPath::Acp => None,
        // **The app-server gate is the server's own startup notification** for marion's MCP
        // server, which `run_app_server` waits on before the first turn (S36 P3): the server
        // starts the bridge, and says when it is ready.
        LaunchPath::AppServer => None,
        // §9 gives a child a `TaskContract`, and a pane node takes no turn until a human presses
        // return — so there is no readiness gate to hold, and see `run_spawn_watched`'s launch arm
        // for why a contracted child does not get one at all.
        LaunchPath::LaunchOnly | LaunchPath::Terminal => None,
    }
}

/// The child's launch, in the neutral vocabulary the adapter compiles from. Every field is either
/// read off the resolved agent type, decided by the launch path, or decided by the child's `depth`
/// — never by a harness name.
///
/// Public for its second reader, the conformance battery (`tests/conformance`), which must drive
/// each harness under exactly the launch a spawn compiles rather than a copy that could drift.
#[allow(clippy::too_many_arguments)]
pub fn child_launch_spec(
    env: &Env,
    req: &SpawnRequest,
    agent_type: &AgentType,
    adapter: &dyn marion_harness::HarnessAdapter,
    path: LaunchPath,
    depth: u32,
    wt: &Path,
    ch: &Path,
) -> LaunchSpec {
    LaunchSpec {
        cwd: wt.to_path_buf(),
        // Was a hard `None` until now, which is why a gemini or opencode agent type could be named,
        // resolved and dispatched — and then refused at `compile`, since both adapters make an
        // explicit model a MUST. See `resolve_model`.
        model: resolve_model(req, agent_type, env.auth),
        // §6.1 step 8: on a typed control plane the prompt is a frame written **after** the
        // readiness gate, so nothing is compiled into argv and the adapter is told so by the empty
        // string — the neutral vocabulary's own signal for "written after launch".
        prompt: match path {
            // ACP for the same reason, one protocol over: the prompt is a `session/prompt` frame
            // and reaches argv on no ACP agent. `AcpAdapter::compile` ignores this field entirely,
            // and passing `req.prompt` here would put the task text in the audit record's argv
            // where the launch never put it.
            LaunchPath::Duplex | LaunchPath::Acp | LaunchPath::AppServer => String::new(),
            LaunchPath::LaunchOnly | LaunchPath::Terminal => req.prompt.clone(),
        },
        // The **availability** axis (§3.1), straight off the resolved agent type and still in
        // marion's vocabulary — the adapter about to run maps it, and refuses by name what its
        // harness cannot provide (`HarnessError::UnsupportedTool`).
        //
        // **This is the field `--tools ""` was hardcoded for want of** (§11 item 24). Until it
        // existed a claude or gemini child was read-only by construction: marion spawned it to do
        // work and declared it no tool with which to change anything, and the contract it persisted
        // — `changed_paths: []`, `scope_violations: []`, `scope_enforced: true` — was byte-identical
        // to a child whose write escaped its worktree. Empty on every built-in, so nothing marion
        // spawns today is launched any differently.
        tools: launch_tools(req, agent_type),
        // The **permission** axis (§3.1), in marion's vocabulary translated by the adapter that is
        // about to run. A child's one load-bearing call is `report`; on Claude Code an unlisted
        // tool is auto-denied *in process*, and on a `LaunchOnly` child there is no control plane
        // for the denial to be asked about — so an empty list here is a run that completes having
        // reported nothing, with no error anywhere. The three harnesses whose adapters read no
        // permission list are unaffected: they ignore it, exactly as they did when it was empty.
        //
        // **Which of marion's verbs: one rule for every harness** (`agent_type::child_verbs`).
        // `report` always, and the delegation verbs while this child may still spawn — so an
        // allowlist harness (claude's `--allowedTools`, copilot's `--allow-tool`, qwen's
        // `--core-tools`) grants a grandchild exactly where codex, gemini and opencode, which
        // compile no allowlist, already reach the depth gate. It was `[report]` alone, which made a
        // claude child unable to delegate while a codex child could. At the bound it is `[report]`
        // again, and the gate still refuses a `spawn` that arrives anyway.
        //
        // **marion's own verbs only, and the declared tools are unioned in by the adapter.** §3.1's
        // table compiles this axis from *"the same list, plus marion's own `mcp__marion__*`"*, and
        // doing the union at the one place both axes are compiled is what makes them unable to
        // disagree. Appending here instead would grant permission without availability — the mirror
        // of item 24's dead end, and just as silent.
        allowed_tools: marion_core::agent_type::child_verbs(agent_type, depth)
            .into_iter()
            // A reviewer reports and does nothing else: it delegates no part of a judgement.
            .filter(|verb| req.review.is_none() || *verb == marion_core::agent_type::REPORT_VERB)
            .map(|verb| adapter.marion_tool_name(verb))
            .collect(),
        mcp: McpDeclaration::Marion,
        base_url: env.base_url.clone(),
        // **Present, and deliberately a placeholder.** The endpoint is marion's own, so this
        // authenticates nothing — but a credential *slot* that is empty is not the same as one that
        // is unused, and two of the four harnesses refuse outright when it is: gemini's adapter
        // selects `security.auth.selectedType = "gemini-api-key"` (without which S12 measured
        // `Invalid auth method selected.`, code 41), and 0.53.0 then exits **41** with *"you must
        // specify the GEMINI_API_KEY environment variable"* when the variable it named is absent.
        // A hard `None` here made that harness unlaunchable through `spawn` no matter what the
        // adapter compiled. codex has always been seeded the same way — its generated config names
        // `env_key = "MARION_PROVIDER_KEY"` and its row compiles it from this field — so this generalises an
        // existing decision rather than making a new one.
        //
        // Under `Auth::Inherited` there is nothing to placehold: the endpoint is the vendor's, the
        // credential is the operator's already-established login, and a placeholder pushed beside it
        // would be a second credential competing with the real one.
        api_key: match env.auth {
            Auth::Canned => Some(PLACEHOLDER_API_KEY.into()),
            // A supervisor never runs in endpoint mode; a node's stored key is placed by
            // `resolve_endpoint`.
            Auth::Inherited | Auth::Endpoint => None,
        },
        auth: env.auth,
        config_dir: ch.to_path_buf(),
        // **The agent type's own `acp_agent`, and the reason it is stated twice.** The adapter was
        // bound from this same value above, and `AcpAdapter::agent` refuses a launch where the two
        // disagree rather than letting one win. That is not redundancy: they are two routes to one
        // answer, and a launch that compiled agent A's argv while reading agent B's tool spelling
        // out of the transcript is precisely the bug the `HarnessAdapter` seam exists to end. One
        // assignment here keeps them the same value by construction, and the adapter's check is
        // what catches a second assignment appearing later.
        //
        // The session this launch resumes, handed to the row's measured resume flag — or `None` on
        // every fresh spawn. A row whose caps refuse resume refuses the launch by name here rather
        // than starting fresh under a resumed node's id.
        resume: req.resume.as_ref().and_then(|r| r.session.clone()),
        // Filled by endpoint resolution, where the child names a provider.
        wire: None,
        provider: None,
        extra: Extras {
            read_only: req.is_read_only(),
            // A node: marion's own sandbox applies wherever its row and auth allow.
            os_sandbox: env.os_sandbox,
            // Decided by the spawn, which can compare the tree with the operator's commit: the
            // repository must be trusted and the child's tree hold its config unchanged.
            repo_trusted: false,
            // The only admin dir the sandbox writes: proven against the registration.
            git_admin_dir: crate::gitcmd::admin_dir(wt, &env.project_root),
            // The tree the bridge's `MARION_REPO` names: a parent node's worktree for a child of
            // a node, which the sandbox otherwise refuses as another node's agent dir.
            parent_tree: Some(req.repo.clone()),
            acp_agent: agent_type.acp_agent.clone(),
            // The type's ACP session mode; any non-ACP adapter refuses a launch carrying one.
            approval_mode: agent_type.approval_mode.clone(),
            release: launch_release(adapter),
            ..Extras::default()
        },
    }
}

/// **The branch a child's worktree is cut on**, readable: `marion/<short-id>-<task words>`, the
/// short id the node's row shows and the first few words of its prompt — `marion/433f-add-a-top-n`
/// — so the branch fits a screen and says whose it is and what for. The full task id stays in the
/// contract, beside the branch it names; nothing reads an id back out of a branch name.
///
/// **Collision-safe** through [`make_worktree`], which falls back to [`legacy_worktree_branch`]
/// where the readable name is already taken (two siblings spawned in the same millisecond with the
/// same opening words).
///
/// **Migration.** Branches cut before this, `marion/<task_id>`, stay as they are: a resumed node
/// takes its workspace — branch included — from the journal and its contract, never by recomputing
/// a name, and a listed workspace reads the branch its worktree has checked out
/// ([`crate::spawn::checked_out_branch`]), so an old node's branch and a new one's are found the
/// same way.
///
/// [`make_worktree`]: crate::spawn::make_worktree
pub(crate) fn worktree_branch(agent_id: &AgentId, prompt: &str) -> String {
    let short = crate::node_label::short_id(&agent_id.0);
    match slug(prompt) {
        s if s.is_empty() => format!("marion/{short}"),
        s => format!("marion/{short}-{s}"),
    }
}

/// **What a node's branch is named from: the operator's task, never the words wrapped round it.**
/// A workflow step's is the run's task, which its prompt wraps in the step's role; anyone else's is
/// `task`, the prompt as the caller asked it, before the agent type's `prompt_prefix` and marion's
/// own instructions are added.
fn branch_words<'a>(req: &'a SpawnRequest, task: &'a str) -> &'a str {
    req.workflow
        .as_ref()
        .and_then(|w| w.task.as_deref())
        .unwrap_or(task)
}

/// The branch a task's worktree was cut on before names were readable, and the fallback when a
/// readable one is taken: the task id, which no other task shares.
pub(crate) fn legacy_worktree_branch(task_id: &TaskId) -> String {
    format!("marion/{}", task_id.0)
}

/// The most characters of prompt a branch name carries.
const SLUG_CHARS: usize = 24;

/// The first words of `prompt` as a ref-safe slug: ASCII letters and digits lowercased, every
/// other run of characters one `-`, whole words only up to [`SLUG_CHARS`] (a first word longer than
/// that cut to it). Empty where the prompt has no ASCII word.
fn slug(prompt: &str) -> String {
    let mut out = String::new();
    for word in prompt
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let word = word.to_ascii_lowercase();
        let need = if out.is_empty() { 0 } else { 1 } + word.len();
        if out.len() + need > SLUG_CHARS {
            if out.is_empty() {
                out = word[..SLUG_CHARS].to_string();
            }
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&word);
    }
    out
}

/// **One launch of a node, declared and compiled**: the adapter's configuration documents written,
/// then its invocation compiled from the same spec. A node's first generation and every
/// continuation of it (`crate::continuation`) go through this one step, so a relaunch is declared
/// exactly as the launch it resumes was.
///
/// A process is started from what this returns, so it is where a child passes the release gate
/// ([`marion_harness::adapter::launchable_at`]): before any document is written.
fn declare_and_compile(
    adapter: &dyn marion_harness::HarnessAdapter,
    launch: &LaunchSpec,
    ctx: &SpawnCtx,
) -> Result<Invocation, SpawnError> {
    marion_harness::adapter::launchable_at(adapter.spec(), &launch.extra.release)?;
    write_config_documents(&launch.config_dir, adapter.launch_documents(launch, ctx)?)?;
    Ok(adapter.compile(launch, ctx)?)
}

/// Write the configuration documents an adapter decided on, creating each document's directory.
///
/// The adapter decides *what and where*; marion writes. "Where" is not always directly under
/// `config_dir`: opencode's document lands at `<config_dir>/config/opencode/opencode.json`,
/// because `$XDG_CONFIG_HOME` is a directory whose layout the harness owns. Creating only
/// `config_dir` failed the whole launch with a bare `No such file or directory` naming nothing.
///
/// Every document lies below `config_dir`, which the node can write: a node can leave a link at a
/// document's path, or in place of `config_dir` or a directory under it, before its next
/// generation, rotation or resume. So each is replaced through [`crate::agent_fs::AgentFs`] on
/// the node's agent dir (`config_dir`'s parent): a link at the document is replaced, and a link
/// or file in place of a directory refuses the launch, rather than marion writing the operator's
/// own file.
///
/// Returns the paths written, in order, for a caller that checks the declaration against them.
pub(crate) fn write_config_documents(
    config_dir: &Path,
    files: Vec<(PathBuf, String)>,
) -> std::io::Result<Vec<PathBuf>> {
    let agent = crate::agent_fs::AgentFs::open(config_dir.parent().unwrap_or(config_dir))?;
    let mut written = Vec::with_capacity(files.len());
    for (path, contents) in files {
        if !path.starts_with(config_dir) {
            return Err(std::io::Error::other(format!(
                "config document {} is not under {}",
                path.display(),
                config_dir.display()
            )));
        }
        // Owner-only: a document can carry the node's capability token and, on an endpoint node,
        // the user's key.
        agent.replace(&path, contents.as_bytes())?;
        written.push(path);
    }
    Ok(written)
}

/// §6.1 step 7's confirmation for a child, built at the one instant `pid` is an identity.
///
/// **The identity is read here and nowhere else.** `announce_started` is the only instant at which
/// the read is race-free by construction: marion holds the `Child`, so the pid cannot be reaped and
/// cannot be recycled between `command.spawn()` returning it and this line. Reading it later — at
/// the exit, on a restart, from any other thread — would be reading a number that may already
/// belong to someone else, which is the very confusion the field exists to end. Measured: a zombie
/// still resolves, but a *reaped* pid does not, so anywhere after the reap is too late.
///
/// `None` on a platform that cannot read one. That is not a failure of the spawn and must not be
/// treated as one: it resolves to *cannot-tell* later, which is the honest answer, and refusing to
/// launch over it would take marion off every platform whose start-time read has not been measured
/// yet.
fn child_spawned_record(
    agent_id: &AgentId,
    version: &str,
    model: Option<&str>,
    pid: i32,
    endpoint: Option<&crate::endpoint::Endpoint>,
    repo_config_held: marion_core::journal::ConfigHeld,
) -> Spawned {
    Spawned {
        repo_config_held,
        agent_id: agent_id.clone(),
        harness_version: version.to_string(),
        // The **compiled** value, for §6.7's reason: what went on the wire, never what was asked
        // for. `None` on codex, whose `exec` surface carries no model argument.
        model: model.map(str::to_string),
        // A real signal target: where to send a signal *now*.
        pid: Some(pid),
        start_id: match crate::procid::read(pid) {
            crate::procid::Read::Id(id) => Some(id),
            // The process was spawned moments ago and marion is holding it, so neither of these
            // should be reachable here — but a `Spawned` record is not the place to assert that,
            // and a wrong identity would be far worse than a missing one.
            crate::procid::Read::NoSuchProcess | crate::procid::Read::Unavailable(_) => None,
        },
        provider: endpoint.map(|e| e.provider.clone()),
        route: endpoint.map(|e| e.route.as_str().to_string()),
        credential: endpoint.map(|e| e.credential.to_string()),
    }
}

/// Say so when the capture is a prefix. §6.7's rule for caps is that shortening is always
/// recorded; a drain abandoned with the pipe still open shortens stdout and stderr the same way,
/// and the reader would otherwise see a truncated transcript as a complete one.
fn note_capture_truncated(contract: &mut TaskContract, capture_truncated: bool) {
    if capture_truncated && let Some(completion) = contract.completion.as_mut() {
        completion.exit.description = note_truncated_capture(&completion.exit.description);
    }
}

/// **The contract reaches disk before the stream says the node is over**, and since §11 item 28
/// step 5 that ordering is load-bearing rather than incidental.
///
/// The bridge's synchronous `spawn` is now a composition over this stream: `agent/spawn`,
/// `node/attach`, read until the closing bookend, then read `contracts/<task_id>.json`. With the
/// bookend written first there is a window — one `create` plus one `write` wide — in which a
/// reader that did exactly what the stream told it to would open a file that does not exist yet
/// and report a finished child as one that produced nothing. That is a race no reader can close
/// from its own side: it cannot distinguish "not written yet" from "never written", which is the
/// absence-versus-silence distinction §4.1 exists to keep. Writing the file first makes the
/// bookend mean what a reader needs it to mean — *everything about this node is now on disk*.
///
/// **And the failing half must close the stream too**, or the invariant above holds only when
/// nothing goes wrong. Before this, a contract marion could not write still got an `Exited`
/// bookend, so the stream asserted a finished node whose contract was never there — the
/// false-success shape, arriving in the one place a reader trusts. The abort says what actually
/// happened; `AbortOnDrop` writes the matching `SpawnAborted` on the way out, so the journal and
/// the stream agree.
///
/// The closing bookend is read off the **same** `completion` the journal record is read from: two
/// derivations of one status are two chances to disagree about the same run. Without it a replayed
/// stream cannot tell a node that finished from one whose stream stopped mid-turn, which is the
/// single question §7.3.3's replay leg exists to answer about a node the client never saw.
fn persist_contract_and_close_stream(
    env: &Env,
    agent_dir: &AgentDir,
    agent_id: &AgentId,
    contract: &TaskContract,
    events: Option<&crate::events::EventSink>,
    requested_agent_type: &str,
    ended_by_kill: bool,
) -> Result<TaskContract, SpawnError> {
    let persisted = persist_contract_then_record_exit(
        &env.project_dir,
        agent_dir,
        agent_id,
        contract,
        ended_by_kill,
    );
    let returned = match persisted {
        Ok(returned) => returned,
        Err(e) => {
            if let Some(es) = events {
                es.lifecycle(marion_core::event::Lifecycle::Aborted {
                    reason: format!(
                        "the {requested_agent_type} node ran to a terminal state and marion could \
                         not persist its task contract: {e}"
                    ),
                });
            }
            return Err(e);
        }
    };
    if let (Some(completion), Some(es)) = (contract.completion.as_ref(), events) {
        es.lifecycle(marion_core::event::Lifecycle::Exited {
            status: completion.status,
            exit: completion.exit.clone(),
        });
    }
    Ok(returned)
}

/// The other half of [`crate::spawn::make_worktree`]'s serialization, and it needs the guard for
/// the same reason: `git worktree remove` takes the repository's own locks, so a sibling thread's
/// `worktree add` racing it fails with `index.lock: File exists`. The failure lands on the
/// *sibling's* spawn — a child refused because an unrelated child happened to be finishing — which
/// is exactly the kind of scheduling-dependent flake the guard exists to make impossible.
///
/// **The task branch goes too, but only while it is still at `base`.** A branch that never moved
/// holds no work, and leaving it made the task id single-use: `git worktree add -b` cannot recreate
/// it. `update-ref -d <ref> <base>` is git's compare-and-delete, so a branch that moved — marion's
/// commit of the child's work, or the child's own — fails the compare and survives. Both steps run
/// under the one guard so a sibling cannot recreate the branch between them, and a worktree that
/// could not be removed keeps its branch. Best-effort, as the removal always was.
///
/// Run in the operator's own repository `repo` — never in the caller's tree, which may be a child's
/// worktree whose configuration is the child's — through [`crate::gitcmd::command`].
///
/// **Removed from `hold`, never by its own name** ([`crate::gitcmd::hold_child_tree`]): the node
/// can write its agent dir, and a link left in place of its worktree, even after any check, would
/// have `--force` remove whichever registered tree it names. Such a tree is left, with its
/// branch. Moved, the tree's registration is repaired to its new path and proven again before
/// git removes it there.
fn cleanup(repo: &Path, wt: &Path, hold: &Path, branch: &str, base: Option<&Oid>) {
    let _serialized = crate::spawn::repo_write_guard();
    let held = match crate::gitcmd::hold_child_tree(wt, hold) {
        Ok(held) => held,
        Err(e) => {
            eprintln!("marion: not removing {}: {e}", wt.display());
            return;
        }
    };
    let git = |args: &[&str]| {
        crate::gitcmd::command(&crate::spawn::Tree::Operator(repo), args).is_ok_and(
            |mut command| {
                crate::spawn_receive_gate::SPAWN_RECEIVE_GATE
                    .spawn(&mut command)
                    .and_then(std::process::Child::wait_with_output)
                    .is_ok_and(|out| out.status.success())
            },
        )
    };
    let held_arg = held.to_string_lossy();
    let removed = git(&["worktree", "repair", &held_arg])
        && crate::gitcmd::admin_dir(&held, repo).is_some()
        && git(&["worktree", "remove", "--force", &held_arg]);
    if !removed {
        eprintln!(
            "marion: could not remove {} (held at {})",
            wt.display(),
            held.display()
        );
    }
    if let (true, Some(task_ref), Some(base)) = (removed, task_branch_ref(branch), base) {
        git(&["update-ref", "-d", &task_ref, &base.0]);
    }
}

/// **A worktree this spawn created and no process has run in yet**: [`cleanup`] on drop, so a
/// refusal anywhere between [`select_workspace`] and the launch takes back the directory, its
/// `.git/worktrees/` registration and the unchanged task branch rather than stranding them in the
/// operator's repository. Minted only by the arm that calls `make_worktree`: a resumed worktree or
/// a `shared-cwd` directory is not this spawn's to remove, and gets [`Self::none`].
struct PrelaunchWorktree {
    repo: PathBuf,
    /// Where [`cleanup`] moves the tree to remove it: the node's git scratch.
    hold: PathBuf,
    target: Option<(PathBuf, String, Oid)>,
}

impl PrelaunchWorktree {
    fn none() -> Self {
        PrelaunchWorktree {
            repo: PathBuf::new(),
            hold: PathBuf::new(),
            target: None,
        }
    }

    /// At the first-execution seam: from here the worktree may hold child work.
    fn disarm(&mut self) {
        self.target = None;
    }
}

impl Drop for PrelaunchWorktree {
    fn drop(&mut self) {
        if let Some((path, branch, base)) = self.target.take() {
            cleanup(&self.repo, &path, &self.hold, &branch, Some(&base));
        }
    }
}

/// The ref of a branch marion made for a task — exactly one segment under `marion/`, made of the
/// characters [`worktree_branch`] and [`legacy_worktree_branch`] write (ASCII letters, digits,
/// `-`, `_`, `.`), not starting with `-` or `.` — or `None`, so cleanup can never be pointed at
/// another branch, and a name a node picked cannot reach the operator's merge command.
pub(crate) fn task_branch_ref(branch: &str) -> Option<String> {
    let task = branch.strip_prefix("marion/")?;
    let shaped = !task.starts_with(['-', '.'])
        && !task.contains("..")
        && task
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    (!task.is_empty() && shaped).then(|| format!("refs/heads/{branch}"))
}

/// **The branch a node's worktree is listed on**: the one it has checked out where that is a task
/// branch ([`task_branch_ref`]), else its task's [`legacy_worktree_branch`]. A node may check out
/// any name in its own worktree, and the listed one is what the operator's merge command names.
pub(crate) fn listed_branch(checked_out: Option<String>, task: &TaskId) -> String {
    checked_out
        .filter(|b| task_branch_ref(b).is_some())
        .unwrap_or_else(|| legacy_worktree_branch(task))
}

/// A fake harness for the `--version` probe tests: a shell script at `<dir>/<name>` that, run with
/// `--version`, appends one record to [`version_fake::log`] — its argv, the value of each variable
/// in `watch`, and the contents of the file that value names if it is one — then prints `version`.
/// So a test can see what switch reached the process, including a document deleted since.
#[cfg(test)]
pub(crate) mod version_fake {
    use std::path::{Path, PathBuf};

    pub(crate) fn write(dir: &Path, name: &str, version: &str, watch: &[&str]) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let log = log(dir);
        let mut script = format!(
            "#!/bin/sh\ncase \" $* \" in *\" --version \"*) ;; *) exit 64 ;; esac\n\
             printf 'probe\\n' >> '{log}'\n\
             for a in \"$@\"; do printf 'arg:%s\\n' \"$a\" >> '{log}'; done\n",
            log = log.display()
        );
        for var in watch {
            script.push_str(&format!(
                "printf 'var:{var}=%s\\n' \"${{{var}:-}}\" >> '{log}'\n\
                 [ -f \"${{{var}:-}}\" ] && {{ printf 'doc:' >> '{log}'; cat \"${var}\" >> '{log}'; \
                 printf '\\n' >> '{log}'; }}\n",
                log = log.display()
            ));
        }
        script.push_str(&format!("echo '{version}'\n"));
        let path = dir.join(name);
        std::fs::write(&path, script).expect("the fake harness is written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("the fake harness is executable");
        path
    }

    /// What a probe of `h`'s row must carry, read off the row's own data: the variables a
    /// [`version_fake`] should record, and a check of one probe's record.
    pub(crate) fn switch_evidence(h: marion_core::harness::Harness) -> (Vec<String>, Vec<String>) {
        use marion_harness::probe::{DocumentChannel, ProbeSwitch};
        match ProbeSwitch::for_row(marion_harness::adapter::harness_spec(h)).unwrap() {
            ProbeSwitch::Env { key, value } => {
                (vec![key.clone()], vec![format!("var:{key}={value}")])
            }
            ProbeSwitch::Args(args) => {
                let mut want = vec!["arg:--version".to_string()];
                want.extend(args.iter().map(|a| format!("arg:{a}")));
                (vec![], want)
            }
            ProbeSwitch::Document {
                via: DocumentChannel::Env(key),
                body,
            } => (vec![key.to_string()], vec![format!("doc:{body}")]),
            other => panic!("{h}: no switch to look for: {other:?}"),
        }
    }

    pub(crate) fn log(dir: &Path) -> PathBuf {
        dir.join("probes.log")
    }

    /// Each probe's record, in order.
    pub(crate) fn probes(dir: &Path) -> Vec<Vec<String>> {
        let text = std::fs::read_to_string(log(dir)).unwrap_or_default();
        let mut out: Vec<Vec<String>> = Vec::new();
        for line in text.lines() {
            if line == "probe" {
                out.push(Vec::new());
            } else if let Some(last) = out.last_mut() {
                last.push(line.to_string());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests;

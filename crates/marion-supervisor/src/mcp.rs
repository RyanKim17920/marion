//! **marion's MCP surface, and the only one there is.**
//!
//! `marion-supervisor mcp` — the per-child bridge marion writes into every node's declaration —
//! runs this module. It is a library module rather than the binary's own so that the dispatch has
//! exactly one copy: a second copy of the spawn path is a second thing that can start a process,
//! and the whole content of §11 item 28 step 5 is that nothing but the supervisor starts one.
//!
//! **Since §11 item 28 step 5 nothing here starts a process.** The `spawn` arm dials §2's socket
//! and sends `agent/spawn`; the supervisor owns the child's thread, its `Child`, its pipe and its
//! pid, and this process is a courier for the request and the answer. See [`crate::courier`] for
//! the three decisions that shape it — no fallback, a derived socket path, and a synchronous
//! `spawn` that is a client-side composition rather than a sixteenth method.
//!
//! `the_mcp_entry_point_has_no_spawn_path_of_its_own` is where that stops being a habit.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use marion_core::contract::{AgentId, Isolation, TaskId};
use marion_core::paths::ProjectDir;
use marion_core::report_schema::ReportSchema;
use marion_harness::mcp_bridge::{
    AGENT_ID_ENV, AGENT_TYPE_ENV, DEPTH_ENV, NODE_TOKEN_FILE_ENV, READY_FILE_ENV, REPO_ENV,
};
use marion_harness::spec::Push;

use crate::socket::SocketPaths;
use crate::spawn::SpawnError;
use crate::{background, bridge, courier, run, socket, spawn};

/// `spawn` asks this project's supervisor for a child and returns its completed contract — or, with
/// `background: true`, returns a handle immediately; `wait` resolves that handle; `report` stages
/// **§5.4's `report` rule, reached from the one direction the rule does not have a row for.**
///
/// `bridge::REPORT_ON_A_ROOT` is a claim about a *node* — you are the root, and a root has no
/// contract. It cannot be reused here, and the difference is not pedantry: a top-level client is
/// not a node at all, so there is no depth to read, nothing marion could have decided differently
/// about its launch, and no declaration to go and fix. Telling it "you are the root" would name a
/// position in a tree it does not occupy.
///
/// Declared and refused rather than withheld, on `bridge::tools`' own grounds: an absent verb
/// carries no sentence, so a client would read the absence as "marion has no `report`" and never
/// learn that what it wanted is a *child's* report, which arrives on its own `spawn`.
/// **Why a node may not run a workflow**, from either direction it might try.
///
/// A workflow's steps are the operator's own contracted nodes — top-level, each in its worktree,
/// launched with the operator's authority — so a node that started one would start agents above
/// itself: outside its subtree, its budget and its wall clock. Scoping a run under its caller
/// instead would need every step's launch, budget split and cancel re-derived against that
/// caller's authority; until that exists, the verb is the operator's alone, withheld from a node's
/// list and refused here by name.
const NODE_WORKFLOW: &str = "marion: only the operator can run `workflow`, because its steps \
     start top-level agents. Nothing ran. To do the same work, `spawn` the agents yourself: a race \
     with `candidates`, a review with `review_of`.";

const TOP_LEVEL_REPORT: &str = "marion: `report` is a node's return path and this is not a \
     node — it is an MCP client marion did not start and holds no contract for, so there is nothing \
     a report could be recorded against. Nothing was staged. What you are probably after is the \
     other direction: `spawn` a child and its own `report` comes back to you as that call's result.";

/// **Who this MCP server is serving, and therefore what its `spawn` creates.**
///
/// marion has exactly two MCP surfaces and they are **peers**: both are socket clients, neither is
/// privileged, and neither has a launch path of its own. They differ in one field of one wire
/// call — `agent/spawn`'s `caller` — and every other difference below is that one difference
/// arriving somewhere else. There is deliberately no third thing here: a `Principal` that carried a
/// capability rather than an identity would be the beginning of a privileged surface.
///
/// | | [`Principal::Node`] | [`Principal::TopLevel`] |
/// |---|---|---|
/// | who runs it | `marion-supervisor mcp`, spawned by marion for one node | `marion mcp`, spawned by whatever MCP client was configured with it |
/// | `agent/spawn`'s `caller` | `Some`, proved by the node token marion minted (§5.4) | `None` — a **root**, authorized by the socket's peer credentials (`66c8d0e`) |
/// | `agent/spawn`'s `repo` | forbidden: the supervisor knows which tree the node lives in | required, and checked against the socket's own project key |
/// | which supervisor | derived from the declaration marion wrote (`MARION_REPO`) | resolved by the entry point from `--repo`, the same way `marion run` resolves it |
/// | nothing listening | **refuse** | **start one** — see `Principal::ensure_supervisor` |
/// | `report` | §5.4's rule, on this node's depth | refused: an MCP client is not a node and has no contract |
/// | `status` with no id (§5.4's `list`) | this node's own subtree, filtered | this project's whole tree, which is what peer credentials on this socket authorize |
pub enum Principal {
    /// **A per-child bridge**: `marion-supervisor mcp`, named in the `--mcp-config` marion writes
    /// into one node's declaration, holding the `AgentId` and capability token marion minted for
    /// that node.
    Node,
    /// **A top-level entry point**: `marion mcp`, configured into an external MCP client's server
    /// list. It serves no node and holds no token; what authorizes it is that it is a same-uid peer
    /// of the socket it dials.
    /// Boxed only because `Node` carries nothing and this carries four resolved paths; the
    /// asymmetry is the point of the type, not a thing to flatten away.
    TopLevel(Box<TopLevel>),
}

/// Everything [`Principal::TopLevel`] needs, resolved by the entry point before the first frame is
/// read.
///
/// **Resolved there and not here, deliberately.** `marion mcp` and `marion run` are the same kind
/// of client and must land on the same supervisor for the same `--repo`, so they perform one
/// resolution — `socket::project_root`, then `socket::socket_paths` — in `bin/marion.rs`, and this
/// module is handed the answer. A second derivation living here is exactly how the linked-worktree
/// split `bin/marion.rs` documents came about the first time.
pub struct TopLevel {
    /// §2's socket for the project this server serves.
    pub sock: SocketPaths,
    /// §4.3's tree for the same project, where a root's contract will be read back from.
    pub project: ProjectDir,
    /// The repository a root created here runs in — the root's cwd and the base of §6.6's
    /// worktrees.
    ///
    /// **Sent on every `spawn`, because `caller: None` requires it.** One supervisor serves a
    /// repository and every linked worktree of it, so only the client knows which of them was
    /// meant; and since `66c8d0e` the supervisor refuses a `repo` that is not its own project, so
    /// this is a statement it checks rather than one it believes.
    pub repo: std::path::PathBuf,
    /// What to start when nothing is listening. See `Principal::ensure_supervisor`.
    pub launch: crate::detach::Launch,
    /// **The connection that makes this process a client for as long as it runs.**
    ///
    /// Never read from and never written to. §5.7's exit predicate is *zero clients for the whole
    /// grace* (`serve::accept_loop`), so a server that dialed, spawned a root in the background and
    /// hung up would leave the supervisor eligible to exit while this process was still holding
    /// handles to that root — and the `wait` that came minutes later would find nothing listening
    /// and start a **second** supervisor, which has never heard of the first one's nodes. Holding
    /// the connection is the same thing `marion run` does for the length of a run, for the same
    /// reason, and it is what makes "peers" true of lifetime and not only of privilege.
    held: std::sync::Mutex<Option<std::os::unix::net::UnixStream>>,
}

impl TopLevel {
    /// A top-level surface, not yet connected to anything. The dial happens on the first `spawn`.
    pub fn new(
        sock: SocketPaths,
        project: ProjectDir,
        repo: std::path::PathBuf,
        launch: crate::detach::Launch,
    ) -> Self {
        Self {
            sock,
            project,
            repo,
            launch,
            held: std::sync::Mutex::new(None),
        }
    }
}

impl Principal {
    /// Which supervisor to ask, and where the nodes it answers about keep their files.
    fn paths(&self) -> Result<(SocketPaths, ProjectDir), String> {
        match self {
            Self::Node => supervisor_paths(),
            Self::TopLevel(t) => Ok((t.sock.clone(), t.project.clone())),
        }
    }

    /// **Whether this surface may start a supervisor when none is listening — and it is a different
    /// answer for the two, on purpose.**
    ///
    /// §5.7 starts a supervisor *"on demand by the first client that dials the §2 socket path and
    /// finds nothing listening"*, and both surfaces are such a client. What separates them is what
    /// they would be holding afterwards.
    ///
    /// **[`Principal::Node`] refuses, and starting one there would be useless before it was
    /// wrong.** A bridge exists because a supervisor made its node; nothing listening means *that*
    /// supervisor is gone. A fresh one did not mint this bridge's node token, so
    /// `RegistryHandle::resolve_caller` would refuse the very next `agent/spawn` — the new process
    /// buys no capability at all. And the node the bridge serves is still gone with its owner, so
    /// what a successful start would produce is a supervisor that has never heard of this node,
    /// answering on its behalf. A courier that starts a new owner is precisely the ownership
    /// confusion item 28 removed. `identity_from`'s refusal already names this case in words
    /// (*"a node whose supervisor has restarted… the token was minted in memory and died with that
    /// supervisor"*), and refusing is what makes that sentence the one the caller gets.
    ///
    /// **[`Principal::TopLevel`] starts one, because it is `marion run`'s case exactly.** It
    /// presents no token, so it has nothing that can be stale: `caller: None` is authorized by peer
    /// credentials, which a new supervisor checks as well as an old one, and bound to a repository,
    /// which is a property of the tree and not of a process. Refusing would also make the surface
    /// unusable in the way it is actually deployed — an MCP client starts its stdio servers at
    /// session start, long before anyone has run `marion`, and a model's first `spawn` would come
    /// back "nothing is listening" with no verb anywhere that could fix it.
    ///
    /// **It is called from the `spawn` arm and from nowhere else, and that is the load-bearing
    /// half.** §5.7's demand is a *client that wants something*, not a client that exists. A server
    /// that started a supervisor at boot would leave one resident per editor window that had marion
    /// in its config, whether or not anybody ever spawned. `list` and `status` against nothing
    /// listening therefore answer "nothing is listening" rather than manufacturing the thing they
    /// were asked to report on — which would be a reading that could never return an empty fleet.
    fn ensure_supervisor(&self) -> Result<(), String> {
        let Self::TopLevel(t) = self else {
            return Ok(());
        };
        let mut held = t
            .held
            .lock()
            .map_err(|_| "marion: this server's supervisor connection is poisoned".to_string())?;
        if held.is_some() {
            return Ok(());
        }
        let ensured = crate::detach::ensure_supervisor(&t.sock, &t.launch).map_err(|e| {
            format!(
                "marion: no supervisor is listening on {} for this project and marion could not \
                 start one ({e}). Refusing rather than running the node here: the supervisor \
                 owns every process, and a root started by this server would be a node \
                 no client could attach to, kill or quit.",
                t.sock.socket().display()
            )
        })?;
        *held = Some(ensured.stream);
        Ok(())
    }
}

/// **One finished node, rendered once** — the answer a blocking `spawn` returns and the answer a
/// `wait` returns, which §5.4 makes the same delivery at two different times.
///
/// Shared rather than written twice because the arms are exactly the trap: three of the four
/// outcomes here read alike and the fourth, a **root's end**, is the one a second copy would get
/// wrong by folding it into either neighbour. Folded into `Contract` there is no contract to print;
/// folded into the error arm every root that ran perfectly is reported as a child whose answer
/// marion lost.
///
/// **`None` means the bound expired and the node did not**, and it is returned rather than rendered
/// because that is the one outcome the two callers genuinely word differently: a `spawn` says "this
/// outlived the wait, here is the handle-shaped way to ask again", and a `wait` already holds a
/// handle and says how long it waited. Everything they say identically is here.
fn deliver(
    id: &serde_json::Value,
    agent_type: &str,
    project: &ProjectDir,
    agent_id: &AgentId,
    delivered: Result<courier::Delivered, SpawnError>,
) -> Option<serde_json::Value> {
    outcome_text(agent_type, project, agent_id, delivered)
        .map(|(text, is_error)| bridge::tool_result(id, &text, is_error))
}

/// [`deliver`] without the request id: the text and verdict of a node's end, shared with the
/// push a watcher sends ([`watch`]) so an announcement and a `wait` read the same.
fn outcome_text(
    agent_type: &str,
    project: &ProjectDir,
    agent_id: &AgentId,
    delivered: Result<courier::Delivered, SpawnError>,
) -> Option<(String, bool)> {
    Some(match delivered {
        Ok(courier::Delivered::Contract(c)) => {
            let record = project.agent(agent_id).contract(&c.task_id);
            bridge::spawn_text_of(agent_type, &Ok(*c), Some(&record))
        }
        // §9's root, ending. See [`bridge::root_result`] for why this is not `spawn_result`'s
        // fourth shape.
        Ok(courier::Delivered::Ended { status, exit }) => bridge::root_text(
            agent_type,
            agent_id,
            status,
            &exit,
            &project.agent(agent_id).events(),
        ),
        Ok(courier::Delivered::StillRunning) => return None,
        Err(e) => bridge::spawn_text(agent_type, Err(e)),
    })
}

/// `spawn` asks this project's supervisor for a child and returns its completed contract — or, with
/// `background: true`, returns a handle immediately; `wait` resolves that handle; `report` stages
/// the child's payload, which the parent's own `spawn` then returns.
///
/// **Since §11 item 28 step 5 nothing here starts a process.** The `spawn` arm dials §2's socket
/// and sends `agent/spawn`; the supervisor owns the child's thread, its `Child`, its pipe and its
/// pid, and this process is a courier for the request and the answer. See [`courier`] for the three
/// decisions that shape it — no fallback, a derived socket path, and a synchronous `spawn` that is
/// a client-side composition rather than a sixteenth method.
///
/// **`bg` is threaded through rather than being a `static`** so the table's lifetime is the
/// bridge's, and so the unit tests below can each hold their own. A process-wide table would make
/// one test's answers depend on which other tests had run — the exact defect class this repo keeps
/// finding, one level down.
fn handle_tool_call(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    // Each verb is one function, and the four that talk to the supervisor return `Err` for a
    // reply that ended the call before its final delivery — a refusal, an unknown handle, an
    // unreachable socket. Both halves are a finished frame; flattening them here is what lets
    // each arm read top to bottom with `?` instead of a `return` inside every `match`.
    match name {
        "report" => tool_report(who, id, args),
        "spawn" => tool_spawn(who, bg, id, args).unwrap_or_else(|refused| refused),
        "wait" => tool_wait(who, bg, id, args).unwrap_or_else(|refused| refused),
        "status" => tool_status(who, bg, id, args).unwrap_or_else(|refused| refused),
        // No longer declared: `status` with no id is the same answer. Still served, so a prompt
        // or a client that learnt the old name is not refused for using it.
        "list" => tool_list(who, id).unwrap_or_else(|refused| refused),
        "steer" => tool_steer(who, bg, id, args).unwrap_or_else(|refused| refused),
        "cancel" => tool_cancel(who, bg, id, args).unwrap_or_else(|refused| refused),
        "workflow" => tool_workflow(who, bg, id, args).unwrap_or_else(|refused| refused),
        other => bridge::tool_result(id, &format!("marion: no tool {other}"), true),
    }
}

/// `report`, on both surfaces.
///
/// A top-level client has no contract to report into and is not a node, so §5.4's rule cannot even
/// be evaluated for it — there is no depth to read. Declared and refused rather than withheld, on
/// `bridge::tools`' own grounds: an absent verb carries no sentence.
fn tool_report(
    who: &Principal,
    id: &serde_json::Value,
    args: &serde_json::Value,
) -> serde_json::Value {
    match who {
        Principal::TopLevel(_) => bridge::tool_result(id, TOP_LEVEL_REPORT, true),
        Principal::Node => match report_refusal(std::env::var(DEPTH_ENV).ok()) {
            // §5.4, at the execution point. See [`report_refusal`].
            Some(msg) => bridge::tool_result(id, &msg, true),
            // A typed report whose data does not match is refused in words the child can act on
            // within its turn ([`bridge::typed_report_refusal`]).
            None => match typed_report_mismatch(node_report_schema().as_ref(), args) {
                Some(errors) => {
                    bridge::tool_result(id, &bridge::typed_report_refusal(&errors), false)
                }
                // Staged, not delivered: the contract is written at the node's terminal transition.
                None => bridge::tool_result(id, "report recorded", false),
            },
        },
    }
}

/// Why `args`' `data` does not match `schema`, or `None` where it does or no schema was declared.
/// A report with no `data` does not match: the schema asked for it.
fn typed_report_mismatch(
    schema: Option<&ReportSchema>,
    args: &serde_json::Value,
) -> Option<Vec<String>> {
    let schema = schema?;
    match args.get("data") {
        None => Some(vec![
            "`data` is missing; this task's report must carry it".into(),
        ]),
        Some(data) => schema.validate(data).err(),
    }
}

/// **The `report_schema` this bridge's node was spawned with**, from the copy the supervisor wrote
/// into the node's agent dir before it launched ([`marion_core::paths::AgentDir::report_schema`]).
/// `None` for an untyped node, and for a file that is gone or no longer a schema marion checks:
/// the copy is advisory, the supervisor holds the reports to its own, so a bridge that cannot read
/// it only stops refusing early.
fn node_report_schema() -> Option<ReportSchema> {
    let agent = std::env::var(AGENT_ID_ENV).ok()?;
    let project = project_dir().ok()?;
    let path = project.agent(&AgentId(agent)).report_schema();
    let text = std::fs::read(path).ok()?;
    ReportSchema::new(serde_json::from_slice(&text).ok()?).ok()
}

/// The two refusals every supervisor-talking verb makes before anything is sent, and both are
/// about a bridge that was started wrong rather than about the call: one cannot work out *which
/// supervisor* to ask, the other cannot say *who is asking*. Neither is a rule the caller broke, so
/// neither reads like `spawn_result`'s refusals — the fix is in the node's declaration.
fn paths_or_refuse(
    who: &Principal,
    id: &serde_json::Value,
) -> Result<(SocketPaths, ProjectDir), serde_json::Value> {
    who.paths().map_err(|e| bridge::tool_result(id, &e, true))
}

/// `spawn`, end to end. See [`handle_tool_call`] for the `Err` convention.
fn tool_spawn(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    // **First, and before the environment is even consulted**, because the answer does not
    // depend on it. Routed through `spawn_result` so a refusal reads like every other one
    // a `spawn` can return.
    // A race names its candidates instead of one type. From a top-level client its seats are
    // contracted nodes of the operator's, each in its own worktree, like a node's seats.
    if !string_list(&args["candidates"]).is_empty() || !args["race"].is_null() {
        return tool_spawn_race(who, bg, id, args);
    }
    // **Required, never defaulted**, as the schema says: a default would name one harness's type
    // for every caller that forgot to choose, and run it under a name nobody asked for.
    let Some(agent_type) = args["agent_type"].as_str().map(str::to_string) else {
        return Err(bridge::tool_result(
            id,
            "spawn: `agent_type` is required; the parameter's description lists this tree's types",
            true,
        ));
    };
    if let Some(e) = unimplemented_parameter(args) {
        return Err(bridge::spawn_result(id, &agent_type, Err(e)));
    }
    // A model chose this type, on either surface: a free-form ACP command runs only if the
    // operator listed it. The supervisor gates a node's spawn again; a top-level root is gated here.
    crate::trust::require_model_named(&agent_type)
        .map_err(|e| bridge::spawn_result(id, &agent_type, Err(e.into())))?;
    let top_level;
    let args = match who {
        Principal::TopLevel(t) => {
            top_level = top_level_workspace(&t.repo, &agent_type, args)
                .map_err(|e| bridge::tool_result(id, &e, true))?;
            &top_level
        }
        Principal::Node => args,
    };
    let (sock, project) = paths_or_refuse(who, id)?;
    let (caller, repo) = spawn_identity(who, id)?;
    // **§5.7's on-demand start, and only here.** See [`Principal::ensure_supervisor`] for
    // why the two surfaces answer this differently and why no other arm asks.
    who.ensure_supervisor()
        .map_err(|e| bridge::tool_result(id, &e, true))?;
    let params = spawn_params(&agent_type, args, caller, repo);
    // **The dial. There is no other branch.** A supervisor that does not answer is a
    // refusal in marion's own voice — see [`SpawnError::SupervisorUnreachable`] and
    // [`courier`] for why an in-process fallback is the one thing this must not have.
    let spawned =
        courier::spawn(&sock, params).map_err(|e| bridge::spawn_result(id, &agent_type, Err(e)))?;
    let contract = spawned.task_id.clone();
    let handle = spawn_handle(who, id, &agent_type, &project, &spawned)?;
    let bound = wait_bound(args["timeout_secs"].as_u64());
    // **§5.4's `background`, read for its value.** Absent and `false` both mean "block".
    // `true` records the pairing the answer just carried and hands back a handle in the
    // same frame; the child is already running either way, because `agent/spawn` answers
    // when the process exists. The two paths now differ in *when the caller is told*, and
    // in nothing else — before step 5 they also differed in which thread ran the child.
    //
    // §6.1 step 2's gates were evaluated here on the background path, because a refusal
    // reaching the caller only through a later `wait` would have answered *"the child is
    // running"* about a spawn marion had already decided to refuse. That cannot happen now:
    // the supervisor evaluates the gates before it answers *this* call, so a refused spawn
    // is refused in the frame that asked for it on both paths, by construction rather than
    // by a second call site.
    if args["background"].as_bool() == Some(true) {
        let started = bg.hand_out(handle, contract, spawned.agent_id, agent_type, bound);
        return Ok(bridge::background_result(
            id,
            &started,
            spawned.note.as_deref(),
        ));
    }
    // Recorded for the blocking half too, so a later `wait` or `status` on the `task_id` this
    // reply carries resolves rather than answering "no record" (`Background::delivered_inline`).
    bg.delivered_inline(
        handle,
        contract.clone(),
        spawned.agent_id.clone(),
        agent_type.clone(),
        bound,
    );
    // The blocking half: read the node's own stream until it ends, then read the contract
    // the supervisor wrote before that bookend — or, for a root, stop at the bookend,
    // because there is no contract to read. A child that ran and failed and a spawn that
    // never launched are the same news to the parent, and [`deliver`] is where that is
    // decided, in one place, so both read alike.
    let delivered =
        courier::await_contract(&sock, &project, &spawned.agent_id, contract.as_ref(), bound);
    Ok(
        deliver(id, &agent_type, &project, &spawned.agent_id, delivered).unwrap_or_else(|| {
            // The bridge stopped holding this caller's turn; the child did not stop. Said as
            // its own sentence rather than as a failure, and the caller is pointed at the
            // handle-shaped way to ask again.
            bridge::spawn_result(
                id,
                &agent_type,
                Err(SpawnError::OutlivedTheWait {
                    secs: bound.as_secs(),
                    agent_id: spawned.agent_id.0.clone(),
                }),
            )
        }),
    )
}

/// **A top-level `spawn` never puts a writer in the operator's checkout without being told to.**
///
/// A spawn from `marion mcp` has no parent node. A type that can change files, or a spawn that
/// states what a contract checks (`verification`, `writable_scope`), becomes a **contracted node**
/// the operator asked for: its own worktree on a `marion/` branch, a contract, verification — what a
/// child gets, at the top of the tree (`isolation: "worktree"` on the wire, which is how a spawn
/// with no `caller` asks for one). Stating `isolation: "shared-cwd"` asks for the other thing, a
/// **root** in the checkout at `repo` with nothing checked (§9), and the statement is consumed here
/// because the supervisor refuses `isolation` on a root. A read-only type with nothing to check
/// stays a root, as it always was: the orchestrator whose children get worktrees.
///
/// An agent type this cannot resolve passes through for the supervisor to refuse in its own words.
fn top_level_workspace(
    repo: &std::path::Path,
    agent_type: &str,
    args: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let types = crate::run::agent_types(repo).map_err(|e| format!("marion: {e}"))?;
    let writes = types
        .resolve(agent_type)
        .is_some_and(|t| marion_harness::adapter::writes_files(&t));
    let mut args = args.clone();
    let Some(o) = args.as_object_mut() else {
        return Ok(args);
    };
    let stated = o
        .get("isolation")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    if stated.as_deref() == Some(Isolation::SharedCwd.as_wire()) {
        o.remove("isolation");
        return Ok(args);
    }
    let checked = ["verification", "writable_scope"]
        .iter()
        .any(|k| o.get(*k).is_some_and(|v| !string_list(v).is_empty()));
    if stated.is_none() && (writes || checked) {
        o.insert(
            "isolation".into(),
            serde_json::Value::from(Isolation::Worktree.as_wire()),
        );
    }
    Ok(args)
}

/// **`spawn` with `candidates`: a race.** The supervisor starts one seat per candidate and decides
/// the winner from the seats' own ends; this reads the decision (blocking) or hands back the race's
/// id as the handle (`background`). The seats run whichever way, because `agent/spawn` answers once
/// they exist.
fn tool_spawn_race(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    let refuse = |why: String| bridge::tool_result(id, &format!("marion: {why}"), true);
    let race = match &args["race"] {
        serde_json::Value::Null => None,
        v => Some(
            serde_json::from_value::<marion_core::race::RawRacePolicy>(v.clone())
                .map_err(|e| refuse(format!("`race` is not a race policy marion reads: {e}")))?,
        ),
    };
    let (sock, project) = paths_or_refuse(who, id)?;
    let (caller, repo) = spawn_identity(who, id)?;
    who.ensure_supervisor()
        .map_err(|e| bridge::tool_result(id, &e, true))?;
    let mut params = spawn_params(
        args["agent_type"].as_str().unwrap_or(""),
        args,
        caller,
        repo,
    );
    params.candidates = string_list(&args["candidates"]);
    params.race = race;
    // A race's seats announce nothing to the parent one by one: the race is the answer, and a node
    // that backgrounds it is told the decision (`notify_parent`, as `spawn_params` read it).
    let spawned = courier::spawn(&sock, params).map_err(|e| refuse(format!("the race {e}")))?;
    let Some(started) = spawned.race else {
        return Err(refuse(
            "this project's supervisor answered a race with a single node, so marion cannot say \
             which race to wait on"
                .into(),
        ));
    };
    let bound = wait_bound(args["timeout_secs"].as_u64());
    bg.hand_out_race(started.race_id.clone(), bound);
    if args["background"].as_bool() == Some(true) {
        return Ok(bridge::race_background_result(id, &started));
    }
    Ok(race_delivered(
        who,
        bg,
        id,
        &sock,
        &project,
        &started.race_id,
        bound,
    ))
}

/// Wait for a race and render its decision, collecting the handle once it is decided.
fn race_delivered(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    sock: &SocketPaths,
    project: &ProjectDir,
    race_id: &marion_core::race::RaceId,
    bound: Duration,
) -> serde_json::Value {
    match courier::await_race(sock, project, race_id, bound) {
        Ok(courier::RaceDelivered::Decided(result)) => {
            bg.race_collected(&race_id.0);
            // The node has the decision, so marion need not announce it too: any seat names it.
            if let Some(seat) = result.seats.iter().find_map(|r| r.agent_id.as_ref()) {
                tell_collected(who, sock, seat);
            }
            let (text, is_error) = bridge::race_text(project, &result);
            bridge::tool_result(id, &text, is_error)
        }
        Ok(courier::RaceDelivered::StillRunning) => {
            bridge::race_still_running(id, &race_id.0, bound.as_secs())
        }
        Err(e) => bridge::tool_result(id, &format!("marion: {e}"), true),
    }
}

/// **The one field the two surfaces differ in**, and the reason there are two of them. A node
/// names itself and proves it; a top-level client names nobody and names its repository instead,
/// which is what makes the call a **root** (§5.4, `66c8d0e`).
fn spawn_identity(
    who: &Principal,
    id: &serde_json::Value,
) -> Result<
    (
        Option<marion_core::proto::SpawnCaller>,
        Option<std::path::PathBuf>,
    ),
    serde_json::Value,
> {
    match who {
        Principal::Node => match node_identity() {
            Ok(c) => Ok((Some(c), None)),
            Err(e) => Err(bridge::tool_result(id, &e, true)),
        },
        Principal::TopLevel(t) => Ok((None, Some(t.repo.clone()))),
    }
}

/// **Every gated fact is left to the supervisor**, and that is the shape of step 5 rather than a
/// simplification. §6.1 step 2's gates read the caller's agent type, its depth and its live-children
/// count; all three used to be read here — the first two off the declaration marion wrote into this
/// process's environment, the third off a table this process kept. The supervisor derives all three
/// from the registry it wrote itself, so a caller can no longer state any of them, and the
/// `MARION_DEPTH`-unreadable refusal that guarded the spawn path is gone with the field it guarded.
/// `SpawnCaller` states who, and proves it; nothing else.
fn spawn_params(
    agent_type: &str,
    args: &serde_json::Value,
    caller: Option<marion_core::proto::SpawnCaller>,
    repo: Option<std::path::PathBuf>,
) -> marion_core::proto::params::AgentSpawnParams {
    marion_core::proto::params::AgentSpawnParams {
        // A parent asking for its child's result as data; the supervisor checks the schema and
        // refuses one it cannot hold a report to.
        report_schema: args.get("report_schema").filter(|s| !s.is_null()).cloned(),
        wider_children: None,
        // The child's tree budget in US dollars, as the caller stated it; the supervisor narrows it
        // to what the caller's tree has left, so a node can never grant more than it was given.
        // Declared flat, as the wire names it; a nested `budget: {usd}` is read too.
        budget_usd: args["budget_usd"]
            .as_f64()
            .or_else(|| args["budget"]["usd"].as_f64())
            .and_then(marion_core::price::Usd::from_dollars)
            .filter(|u| *u > marion_core::price::Usd::ZERO),
        // A parent asking for its child's review: the same spawn, the supervisor decides the rest.
        review_of: args["review_of"]
            .as_str()
            .map(|id| marion_core::contract::AgentId(id.to_string())),
        // Runs and bases are the SDK's: an MCP tool call's children are in its own run already,
        // and are cut from its own tree.
        run: None,
        base: None,
        // A node that backgrounds a child is owed its end as a message (turn delivery); read
        // before `caller` moves into its field below.
        notify_parent: caller.is_some() && args["background"].as_bool() == Some(true),
        agent_type: agent_type.to_string(),
        prompt: args["prompt"].as_str().unwrap_or_default().to_string(),
        native_launch: None,
        caller,
        // Forbidden with a caller, by name: the supervisor already knows which tree this
        // node lives in, and a caller that states it is a caller that can lie about it.
        // Required without one, for the mirror reason: a root's tree is the only thing the
        // supervisor cannot derive, and since `66c8d0e` it is compared against the socket's
        // own project key rather than obeyed.
        repo,
        acceptance_criteria: string_list(&args["acceptance_criteria"]),
        verification: string_list(&args["verification"]),
        writable_scope: string_list(&args["writable_scope"]),
        // **Sent as the caller stated it, absent and all.** The wire carries an `Option` so
        // that the supervisor performs the one resolution (`handler`'s own default, then
        // `effective_timeout`'s clamp); a number invented here would be a second source of
        // truth for §3.1's key, and the node could run under a bound this tool never named.
        timeout_secs: args["timeout_secs"].as_u64(),
        // Absent is not empty: `None` falls back to the agent type's own `model` key
        // (§3.1), which is what makes a `gemini` or `opencode` spawn launchable without
        // the parent having to know which harness needs a model and in what spelling.
        model: args["model"].as_str().map(str::to_string),
        // Root-only (§9): a child's writes are judged against the worktree marion made it,
        // so there is no snapshot of anybody's checkout here to decline.
        no_change_record: None,
        // **Never asked for from an MCP surface**, and for a stronger reason than the
        // field being root-only. A pane is a TUI that takes no turn until a human presses
        // return; the caller here is a model, and the operator on the other end of an MCP
        // client is not sitting in front of a terminal marion could hand it. A pane belongs
        // to a run somebody is watching, which is `marion run`'s case and not this one.
        pane: None,
        // **Sent as the caller stated it**, `None` and all: the supervisor performs the one
        // resolution of absence, exactly as it does for `timeout_secs`. `remote` and every
        // other unrecognised value never reach here — `unimplemented_parameter` refused
        // them before the environment was consulted.
        isolation: args["isolation"].as_str().and_then(Isolation::from_wire),
        allow_concurrent_writes: args["allow_concurrent_writes"].as_bool(),
        profile: None,
        candidates: vec![],
        race: None,
    }
}

/// **No `task_id` means two entirely different things, and which one it means is the
/// principal's.**
///
/// For a **root** it is §9 arriving on the wire: a root has no `TaskContract`, so `agent/spawn`
/// names no contract file because there is no contract file. That is the normal answer for every
/// top-level `spawn`, not a degraded one, and treating it as the refusal below would report every
/// root that ran perfectly as a child marion had lost the answer to. The handle is minted from the
/// node's own id instead — the supervisor did name that — and `background::Handed::contract`
/// records the absence.
///
/// For a **child** it stays what it was: unreachable through a supervisor of this version, and
/// answered rather than panicked, because a child really was started and the parent needs to know
/// that much even when marion cannot say where its answer will land.
fn spawn_handle(
    who: &Principal,
    id: &serde_json::Value,
    agent_type: &str,
    project: &ProjectDir,
    spawned: &marion_core::proto::result::AgentSpawnResult,
) -> Result<TaskId, serde_json::Value> {
    match (&spawned.task_id, who) {
        (Some(t), _) => Ok(t.clone()),
        (None, Principal::TopLevel(_)) => Ok(TaskId(spawned.agent_id.0.clone())),
        (None, Principal::Node) => Err(bridge::spawn_result(
            id,
            agent_type,
            Err(SpawnError::NoContract {
                path: project.agent(&spawned.agent_id).contracts_dir(),
                why: "this project's supervisor started the child without naming the \
                      contract file it will write (`agent/spawn` answers with a \
                      `task_id` for every spawn that has a caller), so marion cannot \
                      tell which run to read back"
                    .into(),
            }),
        )),
    }
}

/// What a `wait`, `status` or `steer` call is about.
enum Address {
    /// A handle in this bridge's table, by its `task_id`.
    Task(String),
    /// A node this bridge holds no handle for — a grandchild `list` showed — sent on as given.
    Agent(AgentId),
}

/// The race a `wait` or `status` names by its handle — `id`, or `task_id` as the handle's field
/// is spelled — when this bridge started one under it. Checked before [`address`], which knows
/// only node handles.
fn race_of(
    bg: &background::Background,
    args: &serde_json::Value,
) -> Option<(marion_core::race::RaceId, background::GroupWait)> {
    ["id", "task_id"]
        .into_iter()
        .find_map(|k| args[k].as_str())
        .and_then(|handle| bg.race(handle))
}

/// **Read a call's address.** `id` is the one parameter the schema declares: the task_id from a
/// `spawn` handle, or a child's agent id — whole, the short id a tree row shows, or a unique start
/// of it — resolved through this bridge's own table ([`background::Background::task_of`]); an id
/// the table does not hold goes on as an agent id. `task_id` and `agent_id` are the spellings the
/// schema used to declare and are still read, each meaning only what it says. More than one is a
/// refusal: acting on the one the caller did not mean would reach the wrong child.
fn address(
    bg: &background::Background,
    args: &serde_json::Value,
) -> Result<Option<Address>, String> {
    let given: Vec<(&str, &str)> = ["id", "task_id", "agent_id"]
        .into_iter()
        .filter_map(|k| args[k].as_str().map(|v| (k, v)))
        .collect();
    match given.as_slice() {
        [] => Ok(None),
        [("task_id", t)] => Ok(Some(Address::Task(t.to_string()))),
        [("agent_id", a)] => Ok(Some(Address::Agent(AgentId(a.to_string())))),
        [(_, id)] => Ok(Some(
            match bg.task_of(id).map_err(|e| format!("marion: {e}"))? {
                Some(task) => Address::Task(task),
                None => Address::Agent(AgentId(id.to_string())),
            },
        )),
        _ => {
            Err("marion: pass only one of `id`, `task_id` or `agent_id`. Nothing was done.".into())
        }
    }
}

/// **The handle's resolving verb** (§5.4). Deliberately the same `bridge::spawn_result` that a
/// synchronous `spawn` returns through: the two paths differ in *when* the caller gets the contract
/// and in nothing else, so a model that has learnt to read one reads the other. Answering a `wait`
/// in a second shape would make backgrounding a different verb rather than the same verb, later.
fn tool_wait(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    if let Some((wf_id, wait)) = workflow_of(bg, args) {
        let background::GroupWait::Pending { bound } = wait else {
            return Err(bridge::tool_result(
                id,
                &format!(
                    "marion: workflow run {} already closed and its result was returned by an \
                     earlier `wait`; it stays in workflows/{}/result.json.",
                    wf_id.0, wf_id.0
                ),
                true,
            ));
        };
        let (sock, project) = paths_or_refuse(who, id)?;
        return Ok(workflow_delivered(bg, id, &sock, &project, &wf_id, bound));
    }
    if let Some((race_id, wait)) = race_of(bg, args) {
        let background::GroupWait::Pending { bound } = wait else {
            return Err(bridge::tool_result(
                id,
                &format!(
                    "marion: race {} was already decided and its result returned by an \
                     earlier `wait`; its scoreboard stays in races/{}.json.",
                    race_id.0, race_id.0
                ),
                true,
            ));
        };
        let (sock, project) = paths_or_refuse(who, id)?;
        // Counted while it blocks, so a watcher does not push the decision this `wait` returns.
        let _waiting = bg.race_waiting(&race_id.0);
        return Ok(race_delivered(
            who, bg, id, &sock, &project, &race_id, bound,
        ));
    }
    let task_id = match address(bg, args).map_err(|e| bridge::tool_result(id, &e, true))? {
        Some(Address::Task(t)) => t,
        Some(Address::Agent(a)) => return Err(bridge::wait_unknown(id, &a.0)),
        None => {
            return Err(bridge::tool_result(
                id,
                "marion: `wait` needs an `id`: the task_id from the handle a `background: true` \
                 spawn returned, or the child's agent id. Refusing rather than guessing which of \
                 your children you meant — a wait on the wrong child would block on work you were \
                 not asking about.",
                true,
            ));
        }
    };
    let task_id = task_id.as_str();
    let (agent_id, agent_type, bound, contract) = pending_handle(bg, id, task_id)?;
    let (sock, project) = paths_or_refuse(who, id)?;
    // The contract to read at the end comes from the **table**, not from the handle: for a
    // root the handle is the node's id and there is no contract, and a `wait` that turned
    // its own handle into a path would go looking for `contracts/<agent-id>.json`.
    let waiting = bg.waiting(task_id);
    let delivered = courier::await_contract(&sock, &project, &agent_id, contract.as_ref(), bound);
    let collected = collect_if_terminal(bg, task_id, &delivered);
    drop(waiting);
    if collected {
        tell_collected(who, &sock, &agent_id);
    }
    // The agent type for the result line comes from the table, not from these arguments: a
    // `wait` carries no `agent_type`, and inventing one would put a name in an answer that
    // names the wrong thing.
    Ok(
        deliver(id, &agent_type, &project, &agent_id, delivered).unwrap_or_else(|| {
            // Deliberately **not** routed through `spawn_result`: every other outcome carries
            // one, and this one carries the absence of an outcome about a child that is still
            // going. Flattening it into the contract-shaped reply would make "still running"
            // indistinguishable from "ran and produced nothing", which is the exact confusion
            // §7.6's worked example is about. The handle is left uncollected, because the child
            // really is still running and its contract really will be written.
            bridge::wait_still_running(id, task_id, &agent_type, bound.as_secs())
        }),
    )
}

/// The table answers **which node** — the one fact only `agent/spawn`'s answer carried — and the
/// blocking is the same read the synchronous path does.
fn pending_handle(
    bg: &background::Background,
    id: &serde_json::Value,
    task_id: &str,
) -> Result<(AgentId, String, Duration, Option<TaskId>), serde_json::Value> {
    match bg.resolve(task_id) {
        background::Wait::Pending {
            agent_id,
            agent_type,
            bound,
            contract,
        } => Ok((agent_id, agent_type, bound, contract)),
        background::Wait::Unknown => Err(bridge::wait_unknown(id, task_id)),
        background::Wait::AlreadyCollected(what) => {
            Err(bridge::wait_already_collected(id, task_id, what))
        }
    }
}

/// **Only a terminal outcome burns the handle.** A node that aborted, or whose contract marion
/// cannot read, has nothing more to give and a second `wait` must be told so. A supervisor that
/// could not be reached is a different fact entirely — nothing was learnt about the child — and
/// marking the handle collected there would turn one unreachable moment into a handle that can
/// never be resolved again. `StillRunning` collects nothing for the same reason, one step further
/// along.
///
/// `true` iff the handle was collected: the caller now has the node's end.
fn collect_if_terminal(
    bg: &background::Background,
    task_id: &str,
    delivered: &Result<courier::Delivered, SpawnError>,
) -> bool {
    let what = match delivered {
        Ok(courier::Delivered::Contract(_)) => background::Collected::Contract,
        Ok(courier::Delivered::Ended { .. }) => background::Collected::Ended,
        Err(SpawnError::NodeAborted(_) | SpawnError::NoContract { .. }) => {
            background::Collected::NoContract
        }
        _ => return false,
    };
    bg.collected(task_id, what);
    true
}

/// **A node has its child's end, so marion need not announce it** (`node/collected`): without
/// this, a parent that waited on its child was later handed the same end as a whole turn of its
/// own. Best-effort — the parent already has its answer, and a supervisor that did not hear this
/// costs one redundant turn, never a lost result. A top-level client is announced nothing.
fn tell_collected(who: &Principal, sock: &SocketPaths, child: &AgentId) {
    if !matches!(who, Principal::Node) {
        return;
    }
    if let Ok(caller) = node_identity() {
        let _ = courier::collected(sock, child, caller);
    }
}

/// **§5.4's `status`: a read of one child, answered from the supervisor every time.**
///
/// Two lookups and neither may be skipped. The table answers *which node* — the pairing only
/// `agent/spawn`'s answer carried — and `node/get` answers *what that node is doing*, out of the
/// registry the supervisor wrote itself. Answering the second from the first is the failure this
/// verb is most exposed to: `background::Handed` records a child at the instant it was handed out,
/// so a `status` served from it would say `Spawning` about a node that finished an hour ago, and
/// would say it with `isError: false`.
///
/// Resolved through `node_of` rather than `resolve`, because a handle an earlier `wait` collected
/// still names a node and §5.4 permits `status` against a target in any state.
fn tool_status(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    if let Some((wf_id, _)) = workflow_of(bg, args) {
        let (sock, project) = paths_or_refuse(who, id)?;
        return match courier::tree(&sock) {
            Ok(t) => Ok(bridge::tool_result(
                id,
                &workflow_status(&project, &wf_id, &t.nodes),
                false,
            )),
            Err(e) => Err(bridge::tool_result(id, &format!("marion: {e}"), true)),
        };
    }
    if let Some((race_id, _)) = race_of(bg, args) {
        let (sock, _) = paths_or_refuse(who, id)?;
        return match courier::tree(&sock) {
            Ok(t) => Ok(bridge::tool_result(
                id,
                &race_status(&race_id, &t.nodes),
                false,
            )),
            Err(e) => Err(bridge::tool_result(id, &format!("marion: {e}"), true)),
        };
    }
    let task_id = match address(bg, args).map_err(|e| bridge::tool_result(id, &e, true))? {
        Some(Address::Task(t)) => t,
        Some(Address::Agent(a)) => return Err(bridge::status_unknown(id, &a.0)),
        // No address: every child of the caller's, which is what `list` answered.
        None => return tool_list(who, id),
    };
    let task_id = task_id.as_str();
    let Some((agent_id, _)) = bg.node_of(task_id) else {
        return Err(bridge::status_unknown(id, task_id));
    };
    let (sock, project) = paths_or_refuse(who, id)?;
    match courier::node_get(&sock, &agent_id) {
        Ok(r) => {
            // **A peek only while the child has not finished**: a finished child's answer is its
            // contract, which `wait` returns, and a stale "last said" beside `finished` would read
            // as work still going on.
            let exited = matches!(r.node.state, marion_core::node::NodeState::Exited(_));
            let peek = (!exited)
                .then(|| crate::activity::peek(&project.agent(&agent_id).events(), r.node.harness));
            // A caller told its child finished has learnt its end; `wait` has the rest.
            if exited {
                tell_collected(who, &sock, &agent_id);
            }
            Ok(bridge::status_result(id, task_id, &r.node, peek.as_deref()))
        }
        // The supervisor's own sentence where there is one (`SupervisorRefused` carries a
        // `not_found` that already names the id and how current the registry is), and
        // marion's where the supervisor could not be reached at all. Neither is reworded.
        Err(e) => Err(bridge::tool_result(id, &format!("marion: {e}"), true)),
    }
}

/// One line per seat of `race_id` as the supervisor's tree holds it: its seat, agent type, state and
/// verdict once the race is decided.
fn race_status(
    race_id: &marion_core::race::RaceId,
    nodes: &[marion_core::proto::model::NodeSummary],
) -> String {
    let mut seats: Vec<_> = nodes
        .iter()
        .filter_map(|n| {
            let b = n.race.as_ref().filter(|b| &b.race_id == race_id)?;
            Some((b.seat, n, b.verdict))
        })
        .collect();
    seats.sort_by_key(|(seat, ..)| *seat);
    let mut out = format!("marion: race {}", race_id.0);
    let decided = seats.iter().any(|(.., v)| v.is_some());
    out.push_str(if decided {
        " is decided"
    } else {
        " is running"
    });
    for (seat, n, verdict) in seats {
        out.push_str(&format!(
            "\n#{seat} {} {} — {}",
            n.agent_type,
            n.agent_id.0,
            crate::node_label::state_label(n.state, n.reap_state)
        ));
        if let Some(v) = verdict {
            out.push_str(&format!(" ({v:?})"));
        }
    }
    out
}

/// **`steer`: queue a message for a node below the caller** — §2's `node/steer` over the courier.
///
/// The address is resolved here and the authority is not: a `task_id` through this process's
/// handle table (as `status` resolves one), an `agent_id` as given, and the supervisor decides
/// whether this caller may steer it — a node proves its token and must be a strict ancestor; a
/// top-level `marion mcp` is the operator's peer. A refusal is the supervisor's sentence, verbatim.
fn tool_steer(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    let refuse = |text: &str| bridge::tool_result(id, text, true);
    let Some(message) = args["message"].as_str().filter(|m| !m.trim().is_empty()) else {
        return Err(refuse(
            "marion: `steer` needs a non-empty `message`. Nothing was queued.",
        ));
    };
    let agent_id = node_address(bg, "steer", "Nothing was queued", args).map_err(|e| refuse(&e))?;
    let (sock, _) = paths_or_refuse(who, id)?;
    let (caller, _) = spawn_identity(who, id)?;
    match courier::steer(&sock, &agent_id, message, caller) {
        Ok(steered) => Ok(bridge::tool_result(
            id,
            &format!("marion: {}", steered.sentence()),
            false,
        )),
        Err(e) => Err(refuse(&format!("marion: {e}"))),
    }
}

/// **Which node a `steer` or `cancel` names**: [`address`] resolved to the node — a task this
/// bridge's own `spawn` returned, or an agent id `list` shows. `Err` is the refusal's sentence,
/// ending with `nothing`, what the verb did not do.
fn node_address(
    bg: &background::Background,
    verb: &str,
    nothing: &str,
    args: &serde_json::Value,
) -> Result<AgentId, String> {
    match address(bg, args)? {
        Some(Address::Task(task_id)) => bg
            .node_of(&task_id)
            .map(|(agent_id, _)| agent_id)
            .ok_or_else(|| {
                format!(
                    "marion: this bridge has no record of task_id {task_id:?}; it knows only the \
                 handles its own `spawn` calls returned, in this process. Pass the child's \
                 agent id from `status` with no id as `id` instead. {nothing}."
                )
            }),
        Some(Address::Agent(agent_id)) => Ok(agent_id),
        None => Err(format!(
            "marion: `{verb}` needs an `id`: the task_id from a `spawn` handle, or an agent id \
             that `status` with no id lists. {nothing}."
        )),
    }
}

/// **§2's `node/cancel`, from this surface**: a node cancels one below it, proved by its token; a
/// top-level client cancels as the operator. The supervisor authorizes it, as it does `steer`.
fn tool_cancel(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    let refuse = |text: &str| bridge::tool_result(id, text, true);
    if let Some(wf_id) = workflow_named(who, bg, args) {
        let (sock, _) = paths_or_refuse(who, id)?;
        return match courier::workflow_cancel(
            &sock,
            marion_core::proto::params::WorkflowCancelParams {
                wf_id: wf_id.clone(),
                force: false,
            },
        ) {
            Ok(r) => Ok(bridge::tool_result(
                id,
                &format!(
                    "marion: workflow run {} is cancelled: it starts nothing more, and {} of its \
                     agents ended, their work kept. `wait` with its id returns the run.",
                    wf_id.0,
                    r.nodes.len()
                ),
                false,
            )),
            Err(e) => Err(refuse(&format!("marion: {e}"))),
        };
    }
    let agent_id =
        node_address(bg, "cancel", "Nothing was cancelled", args).map_err(|e| refuse(&e))?;
    let (sock, _) = paths_or_refuse(who, id)?;
    let (caller, _) = spawn_identity(who, id)?;
    match courier::cancel_as(&sock, &agent_id, caller) {
        Ok(r) => Ok(bridge::tool_result(
            id,
            &cancelled_text(&agent_id, &r.nodes),
            false,
        )),
        Err(e) => Err(refuse(&format!("marion: {e}"))),
    }
}

/// The workflow run a `wait` or `status` names by its handle, when this bridge started one under it.
fn workflow_of(
    bg: &background::Background,
    args: &serde_json::Value,
) -> Option<(marion_core::workflow::WorkflowId, background::GroupWait)> {
    ["id", "task_id"]
        .into_iter()
        .find_map(|k| args[k].as_str())
        .and_then(|handle| bg.workflow(handle))
}

/// **The workflow run a `cancel` names**: one this bridge started, or any run of this project by its
/// id — the operator's client may stop a run `marion workflow run` started.
///
/// **Never for a node**: workflows are the operator's alone ([`NODE_WORKFLOW`]), and a node may see
/// only its own subtree. Looking the id up for a node would answer an existing run differently from
/// an unknown id and so tell it which runs exist; skipped, both reach the same node-cancel refusal.
fn workflow_named(
    who: &Principal,
    bg: &background::Background,
    args: &serde_json::Value,
) -> Option<marion_core::workflow::WorkflowId> {
    if matches!(who, Principal::Node) {
        return None;
    }
    let handle = args["id"].as_str()?;
    if let Some((wf_id, _)) = bg.workflow(handle) {
        return Some(wf_id);
    }
    let (_, project) = who.paths().ok()?;
    let wf_id = marion_core::workflow::WorkflowId(handle.to_string());
    project.workflow(&wf_id).spec().exists().then_some(wf_id)
}

/// **`workflow`: run one of the project's workflows**, the operator's client alone. See
/// [`NODE_WORKFLOW`] for why a node is refused. Blocks for the run's close and returns its final
/// contract and scoreboard, or with `background` hands back the run's id.
fn tool_workflow(
    who: &Principal,
    bg: &background::Background,
    id: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    let refuse = |why: &str| bridge::tool_result(id, &format!("marion: {why}"), true);
    let Principal::TopLevel(t) = who else {
        return Err(bridge::tool_result(id, NODE_WORKFLOW, true));
    };
    let Some(name) = args["name"].as_str().filter(|n| !n.is_empty()) else {
        return Err(refuse(
            "`workflow` needs a `name`: one of the workflows its schema lists. Nothing ran.",
        ));
    };
    let inputs = match &args["inputs"] {
        serde_json::Value::Null => Default::default(),
        serde_json::Value::Object(m) => m
            .iter()
            .map(|(k, v)| {
                v.as_str()
                    .map(|v| (k.clone(), v.to_string()))
                    .ok_or_else(|| refuse(&format!("input `{k}` must be text. Nothing ran.")))
            })
            .collect::<Result<_, _>>()?,
        _ => {
            return Err(refuse(
                "`inputs` is an object of text by input name. Nothing ran.",
            ));
        }
    };
    let (sock, project) = paths_or_refuse(who, id)?;
    who.ensure_supervisor()
        .map_err(|e| bridge::tool_result(id, &e, true))?;
    let started = courier::workflow_run(
        &sock,
        marion_core::proto::params::WorkflowRunParams {
            name: name.to_string(),
            inputs,
            repo: t.repo.clone(),
            budget_usd: None,
            wall_secs: None,
        },
    )
    .map_err(|e| refuse(&e.to_string()))?;
    let bound = wait_bound(None).saturating_mul(u32::from(started.steps.max(1)));
    bg.hand_out_workflow(started.wf_id.clone(), bound);
    if args["background"].as_bool() == Some(true) {
        return Ok(bridge::workflow_background_result(id, &started));
    }
    Ok(workflow_delivered(
        bg,
        id,
        &sock,
        &project,
        &started.wf_id,
        bound,
    ))
}

/// Wait for a workflow run to close and render it, collecting the handle once it has.
fn workflow_delivered(
    bg: &background::Background,
    id: &serde_json::Value,
    sock: &SocketPaths,
    project: &ProjectDir,
    wf_id: &marion_core::workflow::WorkflowId,
    bound: Duration,
) -> serde_json::Value {
    match courier::await_workflow(sock, project, wf_id, bound) {
        Ok(courier::WorkflowDelivered::Closed(result)) => {
            bg.workflow_collected(&wf_id.0);
            let (text, is_error) = bridge::workflow_text(project, &result);
            bridge::tool_result(id, &text, is_error)
        }
        Ok(courier::WorkflowDelivered::StillRunning) => {
            bridge::workflow_still_running(id, &wf_id.0, bound.as_secs())
        }
        Err(e) => bridge::tool_result(id, &format!("marion: {e}"), true),
    }
}

/// **A workflow run as it stands**: its name and whether it has closed, then one line per step node
/// the supervisor's tree holds — its step, agent type, id and state.
fn workflow_status(
    project: &ProjectDir,
    wf_id: &marion_core::workflow::WorkflowId,
    nodes: &[marion_core::proto::model::NodeSummary],
) -> String {
    let spec = crate::workflow::read_spec(project, wf_id);
    let name = spec.as_ref().map_or("?", |s| s.workflow.name.as_str());
    let mut out = match crate::workflow::read_result(project, wf_id) {
        Some(r) => format!(
            "marion: workflow {name} run {} closed {}",
            wf_id.0,
            r.outcome.word()
        ),
        None => format!("marion: workflow {name} run {} is running", wf_id.0),
    };
    let mut rows: Vec<_> = nodes
        .iter()
        .filter_map(|n| {
            let b = n.workflow.as_ref().filter(|b| &b.wf_id == wf_id)?;
            Some((b.step, b.round, n))
        })
        .collect();
    rows.sort_by_key(|(step, round, _)| (*step, *round));
    for (step, round, n) in rows {
        let step_id = spec
            .as_ref()
            .and_then(|s| s.workflow.steps.get(usize::from(step)))
            .map_or("?", |d| d.id.as_str());
        out.push_str(&format!(
            "\nstep {} {step_id}{} — {} {} — {}",
            u16::from(step) + 1,
            if round > 0 {
                format!(" r{}", u16::from(round) + 1)
            } else {
                String::new()
            },
            n.agent_type,
            n.agent_id.0,
            crate::node_label::state_label(n.state, n.reap_state)
        ));
    }
    out
}

/// What a finished cancel tells the model: how many agents ended, and how many were killed.
fn cancelled_text(
    agent_id: &AgentId,
    nodes: &[marion_core::proto::result::CancelledNode],
) -> String {
    let below = nodes.len().saturating_sub(1);
    let forced = nodes.iter().filter(|n| n.forced).count();
    let mut text = format!(
        "marion: cancelled {}",
        crate::node_label::short_id(&agent_id.0)
    );
    if below > 0 {
        text.push_str(&format!(" and {below} agent(s) below it"));
    }
    if forced > 0 {
        text.push_str(&format!(
            "; {forced} did not stop within its grace and was killed"
        ));
    }
    text.push_str(". `wait` on its task_id returns its contract, marked cancelled.");
    text
}

/// **§5.4's `list`: discovery, filtered to what §5.4 authorizes this caller to see.**
///
/// `tree/subscribe` is the only method of §2's fifteen that enumerates nodes. The supervisor
/// already answers a node's connection with that node and its subtree alone (`handler::session`'s
/// `ReadScope`); the filter below is what turns that into *"who did I delegate to"*, leaving the
/// caller itself out.
fn tool_list(
    who: &Principal,
    id: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    let (sock, _) = paths_or_refuse(who, id)?;
    let scope = list_scope(who, id)?;
    match courier::tree(&sock) {
        Ok(r) => Ok(bridge::list_result(
            id,
            &match scope {
                Some(caller) => descendants_of(&caller, &r.nodes),
                None => r.nodes,
            },
        )),
        Err(e) => Err(bridge::tool_result(id, &format!("marion: {e}"), true)),
    }
}

/// Whose subtree a `list` is filtered to; `None` is the whole project.
///
/// For a **node**, the caller's identity is required for that reason and refused when absent,
/// exactly as `spawn` refuses it: a `list` that could not say who is asking could not filter, and a
/// `list` that could not filter must not answer.
///
/// For a **top-level client there is nothing to filter to, and that is not the filter being
/// skipped.** Its scope is the whole of what a same-uid peer of this socket is authorized for,
/// which since `66c8d0e` is precisely one project: the supervisor refuses to create a root anywhere
/// but its own, so the project's tree is the exact set of nodes this client could have caused. It
/// is also the same answer `marion run`'s TUI client gets from `tree/subscribe` on the same
/// connection — which is what "peers" means when it is a sentence about authority rather than
/// about shape.
fn list_scope(
    who: &Principal,
    id: &serde_json::Value,
) -> Result<Option<AgentId>, serde_json::Value> {
    match who {
        Principal::Node => match node_identity() {
            Ok(c) => Ok(Some(c.agent_id)),
            Err(e) => Err(bridge::tool_result(id, &e, true)),
        },
        Principal::TopLevel(_) => Ok(None),
    }
}

/// **§5.4's `list` target set, computed over the one tree edge the wire carries.**
///
/// `NodeSummary::parent_id` is the only relation in [`marion_core::proto::model::NodeSummary`], so the
/// subtree is walked here rather than asked for — no method of §2's fifteen takes a root and
/// answers a subtree, and adding one to save this loop would be a sixteenth method for an
/// arithmetic that fits in a dozen lines.
///
/// **The caller itself is excluded and its descendants are not.** A caller asking what it delegated
/// is not asking about itself, and including the node doing the asking is how a model comes to
/// `wait` on its own handle. Nothing above the caller can appear: a node reads only its own
/// subtree.
///
/// Pure and separate from the dispatch arm so the filter is testable as a filter — the same split
/// [`unimplemented_parameter`] keeps, and for the same reason: this is the whole of the
/// authorization boundary for this verb, and a boundary nothing pins is a boundary that drifts.
fn descendants_of(
    caller: &AgentId,
    nodes: &[marion_core::proto::model::NodeSummary],
) -> Vec<marion_core::proto::model::NodeSummary> {
    // Breadth-first over `parent_id`, so a grandchild is included and no node is visited twice.
    // A cycle cannot arise from a journal marion wrote — a node's parent is fixed at its
    // `SpawnIntent` — but the `visited` set is what makes that a property of this loop rather than
    // a belief about the input.
    let mut frontier = vec![caller.clone()];
    let mut visited = vec![caller.clone()];
    let mut found = Vec::new();
    while let Some(parent) = frontier.pop() {
        for n in nodes {
            if n.parent_id.as_ref() == Some(&parent) && !visited.contains(&n.agent_id) {
                visited.push(n.agent_id.clone());
                frontier.push(n.agent_id.clone());
                found.push(n.clone());
            }
        }
    }
    found
}

/// **§5.4's `report` row, evaluated where all four harnesses pass through.**
///
/// §5.4: `report` is *"self only, and only on a node that has a contract — rejected on a root."*
/// Three axes could carry that rule and only this one reaches every node:
///
/// * **Availability** — not declaring `report` to a root. `bridge::tools`' own docs reject that on
///   three grounds, and the first is decisive: an absent verb carries no sentence, so the root
///   cannot tell "marion has no `report`" from "I may not report", and nothing anywhere says why.
/// * **Permission** — `root::ROOT_VERBS`, which already omits it. That axis is
///   **Claude-Code-only**: it is the one adapter that compiles `allowed_tools` into anything
///   (`claude_code.rs`), so a fix living there is a one-harness fix for a four-harness problem. On
///   codex, gemini and opencode a root's `report` arrived here and was answered `report recorded`,
///   `isError: false` — the payload discarded, the root told it had succeeded, and the run exiting
///   `Ok` having delegated nothing.
/// * **Execution** — here. This is exactly the precedent `run::check_spawn_gates` set for the
///   child's mirrored hole: `spawn` is declared to every child and disallowed for it, and on the
///   `LaunchOnly` harnesses it was simply *served* — real processes, real worktrees, no error
///   anywhere — until the gate moved to the point where the verb is performed.
///
/// **An unreadable depth refuses too — in the other sentence.** It used to serve, on the argument
/// that nothing is created either way and that the refusal would be a claim about this node marion
/// has no grounds to make. The first half is true and the second half is the reason for the second
/// sentence, not for serving: what marion answered instead was `report recorded`, `isError: false`,
/// which is *also* a claim it has no grounds for, and the expensive one — a receipt for a payload
/// nothing stages, after which the node exits `Ok` having returned nothing. That is the same
/// false-success this function was added to delete, still reachable through a declaration written
/// wrong, and the defect class this repository keeps re-finding: a check that reports success by
/// failing to look. An absence is recorded as an absence.
///
/// So there are two refusals, and they must not read alike. [`bridge::REPORT_ON_A_ROOT`] asserts
/// something about the node — *you are the root, and a root has no contract* — and marion may only
/// say it when it knows the depth. The other says what actually happened: the caller's depth could
/// not be established, so no authorization decision was possible, and the fix is in the node's
/// declaration (`root::mcp_config_json`) rather than in the call. A node that gets one has broken a
/// rule; a node that gets the other was started wrong, and only the first is something it can act
/// on.
///
/// **`spawn` no longer reads this key and `report` still does**, which is why the parse below has
/// one caller where it used to have two. §11 item 28 step 5 moved the `spawn` gate to the
/// supervisor, which derives the caller's depth from the `SpawnIntent` it wrote itself rather than
/// believing a declaration — so the whole `MARION_DEPTH`-unreadable refusal class went with it on
/// that path. `report` is decided *here*, on a node with no socket call to make, so it reads the
/// declaration and refuses when it cannot. All four adapters emit `MARION_DEPTH`, swept by
/// `marion_harness::adapter`'s own test, so the only caller that can land in that refusal is a
/// hand-started bridge.
fn report_refusal(depth: Option<String>) -> Option<String> {
    match caller_depth(depth) {
        Ok(depth) => bridge::authorization_refusal(depth, bridge::REPORT).map(str::to_string),
        Err(e) => Some(format!(
            "marion: {e}, so this bridge cannot establish the depth of the node calling it and \
             cannot decide whether this node may `report`. Refusing rather than answering that \
             a result was recorded — marion does not know what this node is, and nothing stages a \
             report it cannot attribute. This is a broken launch, not a rule: the key belongs in \
             the node's marion server declaration."
        )),
    }
}

/// Whether this bridge lists `report` ([`bridge::report_is_offered`]). A top-level client is not
/// a node, has no contract to report against, and is never offered it — listing a tool that can
/// only refuse is an invitation, as roots that called it showed. A call that arrives anyway is
/// still refused by name.
/// What `workflow`'s schema offers this surface: the runnable names to the operator's client, and
/// nothing — the verb withheld — to a node ([`NODE_WORKFLOW`]).
fn workflows_offered(who: &Principal) -> Option<String> {
    match who {
        Principal::Node => None,
        Principal::TopLevel(t) => Some(bridge::workflow_names_description(
            &crate::workflow_file::runnable_names(
                &t.repo,
                crate::workflow_file::user_dir().as_deref(),
            ),
        )),
    }
}

fn report_offered(who: &Principal) -> bool {
    match who {
        Principal::TopLevel(_) => false,
        Principal::Node => {
            bridge::report_is_offered(caller_depth(std::env::var(DEPTH_ENV).ok()).ok())
        }
    }
}

/// **Why `MARION_DEPTH` could not be read**, stated once for both gates that read it.
///
/// One caller today ([`report_refusal`]) and two when it was written: the `spawn` gate read the same
/// key, and two hand-rolled parses of one environment variable with two failure directions is how
/// `report` came to *serve* where `spawn` refused. The type is kept for the surviving reader
/// because the direction is the point — unreadable is `Err`, and the caller decides only what to
/// say about it — and because a `None` that falls out of a parse is how the receipt-for-nothing came
/// back the first time.
enum UnreadableDepth {
    Absent,
    NotADepth(String),
}

impl std::fmt::Display for UnreadableDepth {
    /// The clause both refusals open with, so an operator greps one spelling. It names the key and
    /// quotes the value, because "not set" and "set to something wrong" are different fixes.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent => write!(f, "{DEPTH_ENV} is not set"),
            Self::NotADepth(raw) => write!(f, "{DEPTH_ENV}={raw:?} is not a depth"),
        }
    }
}

/// §3.1's depth, off the declaration marion wrote, with the empty and the oversized treated as what
/// they are: values that are not a depth. `trim` because whitespace survives an env round trip on
/// some shells and the depth is the number — but an all-whitespace value trims to nothing, which
/// parses as nothing and is an error rather than a zero.
fn caller_depth(depth: Option<String>) -> Result<u32, UnreadableDepth> {
    let raw = depth.ok_or(UnreadableDepth::Absent)?;
    raw.trim()
        .parse()
        .map_err(|_| UnreadableDepth::NotADepth(raw))
}

/// **A `spawn` parameter marion declares and does not implement, if this request carries one.**
///
/// §5.4's schema has eleven keys. `run::SpawnRequest` carries seven, `background` is the
/// eighth, and the remaining three split in two — only one half belongs here:
///
/// * **A different verb performed quietly** — `isolation: "remote"` and
///   `allow_concurrent_writes: true`. Each makes marion do something other than what was asked
///   while answering `isError: false`, which is the §12 accept-and-ignore shape
///   (`default_tools_approval_mode`, `trust: true`). Refused, by name, with the value that broke
///   it; see each [`spawn::SpawnError`] variant for its own reason.
/// * **Simply absent** — `name`. `TaskContract` has no `name` field and no verb addresses a node
///   by one, so dropping it changes no answer any caller receives. Left accepted and recorded in
///   §11 item 23; a refusal would cost callers a working spawn and buy no honesty.
///
/// **`background` left this table** when it was implemented, which is the shape §11 item 23 asked
/// for: *"the natural close is to implement… backgrounding, at which point the three refusals and
/// this item come out together."* It comes out one at a time, and the item records which;
/// `verification` left it the same way once its commands ran.
///
/// **`allow_concurrent_writes` entered it in the same change, and only in the `true` direction.**
/// Item 23 called this parameter inverted — `true` honoured accidentally, `false` unhonourable —
/// on the premise that the §6.6 holder check being absent meant concurrent writes were permitted
/// de facto. That premise assumed `isolation` was live. It is not: the refusal below makes
/// `shared-cwd` unreachable, so `false` is delivered by construction and `true` is a request whose
/// subject does not exist. The `SpawnError` variant carries the argument, and §11 item 23 is
/// corrected in the same commit rather than left standing with a justification that is measurably
/// wrong.
///
/// **The permitted values are not refused**, which is the whole point of reading the field rather
/// than rejecting its presence: `isolation: "worktree"` and `allow_concurrent_writes: false`
/// describe exactly what marion does, and an absent key asks for nothing. `background` and
/// `verification` are read for their values rather than refused for their presence, by
/// [`handle_tool_call`] and [`spawn_params`].
///
/// Pure, and separate from [`handle_tool_call`], so the table above is testable as a table.
fn unimplemented_parameter(args: &serde_json::Value) -> Option<spawn::SpawnError> {
    // **`isolation` first, because `allow_concurrent_writes`' answer depends on it.** Absence is
    // `worktree` here for the same reason `handler` resolves it that way: see
    // [`marion_core::contract::Isolation`] for why silence must not remove containment.
    let isolation = match args["isolation"].as_str() {
        None => Isolation::Worktree,
        Some(s) => match Isolation::from_wire(s) {
            Some(i) => i,
            None => return Some(spawn::SpawnError::IsolationUnimplemented(s.into())),
        },
    };
    if args["allow_concurrent_writes"].as_bool() == Some(true) && isolation != Isolation::SharedCwd
    {
        return Some(spawn::SpawnError::ConcurrentWritesUnimplemented {
            isolation: isolation.as_wire(),
        });
    }
    None
}

/// **Which supervisor this bridge talks to, and where the nodes it asks about keep their files.**
///
/// §2: *"the per-child MCP bridge derives this path by the same rule"* — and this is that rule,
/// applied literally. `<state>` comes from §4.3's precedence and the key is
/// `git rev-parse --git-common-dir` over the tree this node lives in, so `marion run`,
/// `detach::ensure_supervisor` and this function compute one path from one derivation. **There is
/// deliberately no environment variable for the socket.** A bridge that could be *told* where to
/// dial is a bridge that can be pointed at another project's supervisor, and the failure would be
/// invisible: a real child, a real contract, in the wrong journal.
///
/// The [`ProjectDir`] comes back with it because the two are one lookup and are spent together: the
/// synchronous `spawn` reads `agents/<agent_id>/contracts/<task_id>.json` under exactly the project
/// whose supervisor answered it, and deriving them separately is how a bridge ends up reading one
/// project's contract after asking another project's supervisor.
///
/// Both refusals name the key, because the fix is in the node's declaration and not in the call —
/// the same reason [`report_refusal`] names `MARION_DEPTH`.
/// The agent types this node's tree defines, for `tools/list`'s `spawn` schema — read per request,
/// because the file is the operator's and may change under a running node. `MARION_REPO` is the
/// tree (§2, as [`supervisor_paths`] reads it); a missing key or an unusable file is returned as
/// the sentence the schema then carries.
fn tree_agent_types() -> Result<marion_core::agent_type::AgentTypes, String> {
    let repo = std::env::var_os(REPO_ENV).ok_or_else(|| {
        format!(
            "marion: MARION_REPO is not set, so this bridge cannot read its tree's {}.",
            crate::run::AGENT_TYPES_FILE
        )
    })?;
    crate::run::agent_types(std::path::Path::new(&repo)).map_err(|e| e.to_string())
}

/// The project directory this bridge's supervisor keeps: [`supervisor_paths`]' second half.
pub(crate) fn project_dir() -> Result<ProjectDir, String> {
    supervisor_paths().map(|(_, project)| project)
}

fn supervisor_paths() -> Result<(SocketPaths, ProjectDir), String> {
    let repo = std::env::var(REPO_ENV).map_err(|_| {
        "marion: MARION_REPO is not set, so this bridge cannot find its project's supervisor. The \
         node's marion server declaration is missing the key; this is a launch bug."
            .to_string()
    })?;
    let repo = std::path::PathBuf::from(repo).canonicalize().map_err(|e| {
        format!(
            "marion: MARION_REPO does not resolve to a directory marion can read ({e}), so this \
             bridge cannot derive its project's socket path. Refusing rather than guessing."
        )
    })?;
    let state = marion_core::paths::state_dir_from_env(None).ok_or_else(|| {
        "marion: this bridge cannot resolve a state directory (MARION_STATE_DIR, else \
         XDG_STATE_HOME, else HOME), so it can derive neither its project's socket path nor where \
         a child's contract would be written. Refusing rather than guessing."
            .to_string()
    })?;
    // §2's key — the git common dir, not the cwd. The bridge is spawned *inside* the node's
    // worktree in some configurations, so this is the call that stops a child from being asked of
    // a supervisor for a project of its own. `marion run` and `root::prepare` make the same one.
    let key = socket::project_root(&repo);
    Ok((
        socket::socket_paths(&state, &key, socket::own_uid()),
        ProjectDir::new(&state, &key),
    ))
}

/// **Who this bridge is serving, and its proof** — §5.4's *"per-node capability token bound to its
/// `AgentId`"*, presented.
///
/// marion is not this process's parent — the harness is — so both values ride the per-server `env`
/// block marion wrote into the node's declaration, beside each other, and the supervisor minted
/// both at the instant it claimed the node. That is what makes them checkable: `handler`'s
/// `resolve_caller` compares the token against its own table in constant time and derives every
/// gated fact from the registry, so this frame states *who* and nothing else.
///
/// **Absent is a refusal, and it always was, but the refusal has changed shape.** What used to be
/// missing here was `MARION_AGENT_TYPE` and `MARION_DEPTH`, and refusing was the only way to avoid
/// spawning ungated. Those are the supervisor's now. What must not be missing is the pair below —
/// an unattributed spawn cannot be gated at all, because there is no caller to read a depth or a
/// child count for, and the old literal fallback (`"unattributed-root"`) would now be a claim on
/// the wire rather than a string in a contract.
///
/// The token in particular is refused rather than sent empty: `SpawnCaller` has no `default` for
/// it, so an empty one would be a credential every process on the machine already has, presented as
/// if it were proof.
fn node_identity() -> Result<marion_core::proto::SpawnCaller, String> {
    identity_from(
        non_empty(AGENT_ID_ENV),
        token_from(non_empty(NODE_TOKEN_FILE_ENV))?,
    )
}

/// The node token: the contents of the 0600 file the declaration or the harness's environment
/// points at ([`NODE_TOKEN_FILE_ENV`]). The token itself is never in this process's environment,
/// which every process running as the operator can read ([`marion_harness::spec::TokenCarrier`]).
/// A file that is named and cannot be read is a refusal naming it; an empty one is no token.
///
/// Read as a tree file is ([`marion_harness::tree_file::read_capped`]): a regular file, no link,
/// at most [`NODE_TOKEN_CAP`] bytes, so a path that names a FIFO, `/dev/zero` or a link elsewhere
/// is a refusal rather than a hang or an unbounded read.
fn token_from(file: Option<String>) -> Result<Option<String>, String> {
    let Some(file) = file else {
        return Ok(None);
    };
    let text = marion_harness::tree_file::read_capped(std::path::Path::new(&file), NODE_TOKEN_CAP)
        .and_then(|b| {
            String::from_utf8(b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        })
        .map_err(|e| {
        format!(
            "marion: {NODE_TOKEN_FILE_ENV} names {file}, which this bridge cannot read ({e}), so \
             it holds no proof of the node it serves. The file is written 0600 in the node's own \
             directory before its harness starts; a node whose directory is gone has been reaped."
        )
    })?;
    Ok(Some(text.trim().to_string()).filter(|t| !t.is_empty()))
}

/// The most a node token's file may hold: a minted token is 64 characters.
const NODE_TOKEN_CAP: u64 = 4096;

/// The pure half, so the resolution is testable without an environment — the same split
/// [`report_refusal`] and [`caller_depth`] keep, and for the same reason: a refusal is a sentence
/// somebody has to read, and a sentence nothing pins is a sentence that drifts.
fn identity_from(
    agent_id: Option<String>,
    node_token: Option<String>,
) -> Result<marion_core::proto::SpawnCaller, String> {
    let agent_id = agent_id.ok_or_else(|| {
        format!(
            "marion: {AGENT_ID_ENV} is not set, so this bridge cannot say which node is asking for \
             a child. marion's spawn limits are evaluated against the caller's own place in the tree, \
             and a spawn from nobody cannot be gated at all — the supervisor would have no depth \
             and no child count to read. Refusing rather than spawning unattributed. This is a \
             broken launch, not a rule: the key belongs in the node's marion server declaration."
        )
    })?;
    let node_token = node_token.ok_or_else(|| {
        format!(
            "marion: {NODE_TOKEN_FILE_ENV} is not set, so this bridge holds no proof that it serves \
             node {agent_id}. marion binds a capability token to each node and the supervisor \
             checks it, so an unproven claim would be refused on the socket anyway — and sending an \
             empty one would present a secret every process on this machine already has. A node \
             whose supervisor has restarted is in this case and it is not a mistake the caller \
             made: the token was minted in memory and died with that supervisor."
        )
    })?;
    Ok(marion_core::proto::SpawnCaller {
        agent_id: AgentId(agent_id),
        node_token: node_token.into(),
    })
}

/// An environment value that is present **and says something**. An empty declaration key is a
/// declaration written wrong, never a value, for the reason every adapter's `env` block writes
/// these keys as present-or-absent and never empty.
fn non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// How much longer than the child's own wall clock marion will block a caller.
///
/// The child's `timeout_secs` bounds one thing: its harness invocation. Everything the supervisor
/// does around it — `git worktree add`, the config documents, the `--version` probe, the diff, the
/// contract write, `git worktree remove` — is outside that clock, so a bound of exactly
/// `timeout_secs` would expire on a healthy child that happened to be inside `git`.
///
/// **Deliberately generous, and deliberately finite.** Generous because expiring early hands the
/// caller a non-answer about a child that was about to finish. Finite because the bridge dispatches
/// frames on one thread: a read with no bound means no later frame from any caller is even read.
const WAIT_GRACE: Duration = Duration::from_secs(120);

/// The bound a `spawn` or a `wait` on this child may block for: **the node's own clock, plus
/// `WAIT_GRACE`**.
///
/// Derived from the request rather than invented beside it, and resolved through the same two
/// functions the supervisor resolves the node's real bound with — `handler`'s default for an absent
/// value and `run::effective_timeout`'s clamp — so marion cannot hold a caller for a period it
/// never agreed to run the node for, in either direction. Saturating, because the clamp caps the
/// request but the sum with the grace must still be a duration that exists.
pub fn wait_bound(timeout_secs: Option<u64>) -> Duration {
    run::effective_timeout(timeout_secs.unwrap_or(crate::handler::DEFAULT_SPAWN_TIMEOUT_SECS))
        .saturating_add(WAIT_GRACE)
}

/// A JSON array of strings, as the strings. Absent and empty are the same request — none — which is
/// what both `acceptance_criteria` and `writable_scope` read as one layer down.
fn string_list(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// **How a backgrounded child's end is announced to this client** — read off the row of the
/// harness this bridge serves, never guessed from the pipe.
///
/// A node's bridge knows its harness: the declaration marion wrote carries the node's agent type
/// (`MARION_AGENT_TYPE`), whose row states its [`Push`]. A top-level bridge (`marion mcp`, in a
/// client's own configuration) serves no node and knows only what the client called itself in
/// `initialize`; a row that measured its client's name is matched on it, and any other client
/// gets the protocol's own logging notification, which every client is entitled to drop.
fn push_for(who: &Principal, client_name: Option<&str>) -> Push {
    match who {
        Principal::Node => {
            // A tree whose file cannot be read now still knows its built-ins; only a row of that
            // file goes unresolved, and an unresolved type announces nothing.
            let types = tree_agent_types()
                .unwrap_or_else(|_| marion_core::agent_type::AgentTypes::builtins_only());
            push_for_node(&types, non_empty(AGENT_TYPE_ENV).as_deref())
        }
        Principal::TopLevel(_) => push_for_client(client_name),
    }
}

/// The pure half of [`push_for`] for a node: the row of the declared agent type, resolved through
/// the tree's own table (the one `spawn` resolved it through, so a `.marion/agents.toml` row pushes
/// as the harness it names), or nothing for a bridge whose declaration names no type the tree
/// knows — announcing on a guess would push a frame the harness never offered to read.
fn push_for_node(types: &marion_core::agent_type::AgentTypes, agent_type: Option<&str>) -> Push {
    agent_type
        .filter(|s| !s.is_empty())
        .and_then(|name| types.resolve(name))
        .map_or(Push::None, |t| {
            marion_harness::adapter::harness_spec(t.harness).push
        })
}

/// The pure half of [`push_for`] for a top-level client: the row whose measured
/// `clientInfo.name` this is, else the protocol's own notification.
fn push_for_client(client_name: Option<&str>) -> Push {
    marion_harness::adapter::every()
        .into_iter()
        .map(marion_harness::adapter::harness_spec)
        .find(|row| client_name.is_some() && row.client_name == client_name)
        .map_or(Push::McpLog, |row| row.push)
}

/// **Start one watcher per handle nobody is watching yet.** Called after every reply has been
/// written, so a handle's reply is on the pipe before its announcement can be.
///
/// Each watcher is a detached thread doing what a `wait` does — `courier::await_contract` on the
/// node's own clock — and then writing one frame through [`emit`]. It owns nothing: the child is
/// the supervisor's, and a bridge that leaves takes its watchers with it and loses nothing a
/// later `wait` cannot recover. A thread that could not start announces nothing, for the same
/// reason a `StillRunning` does not: `wait` still resolves the handle.
fn start_watchers(who: &Principal, bg: &Arc<background::Background>, push: Push) {
    if push == Push::None {
        return;
    }
    let Ok((sock, project)) = who.paths() else {
        return;
    };
    for target in bg.unwatched() {
        let (sock, project, bg) = (sock.clone(), project.clone(), Arc::clone(bg));
        let _ = std::thread::Builder::new()
            .name(format!("marion-push-{}", target.task_id.0))
            .spawn(move || {
                let frame = watch(push, &target, &project, || {
                    courier::await_contract(
                        &sock,
                        &project,
                        &target.agent_id,
                        target.contract.as_ref(),
                        target.bound,
                    )
                });
                // A `wait` that collected this end, or is about to return it, already tells the
                // parent; the push would be a second turn for the same news.
                if let Some(frame) = frame.filter(|_| bg.announceable(&target.task_id.0)) {
                    emit(&std::io::stdout(), &frame);
                }
            });
    }
    // A race this node backgrounded is announced the same way, once, when it is decided: its seats
    // announce nothing one by one.
    for (race_id, bound) in bg.unwatched_races() {
        let (sock, project, bg) = (sock.clone(), project.clone(), Arc::clone(bg));
        let _ = std::thread::Builder::new()
            .name(format!("marion-push-{}", race_id.0))
            .spawn(move || {
                let frame = watch_race(push, &project, &race_id, || {
                    courier::await_race(&sock, &project, &race_id, bound)
                });
                if let Some(frame) = frame.filter(|_| bg.race_announceable(&race_id.0)) {
                    emit(&std::io::stdout(), &frame);
                }
            });
    }
}

/// **The frame a race's watcher pushes once the race is decided**: the decision as a `wait` on it
/// would render it ([`bridge::race_text`]), worded as the inbox words it for a parent that takes
/// its turns from marion ([`crate::inbox::race_decided_text`]), so the two read alike. `None`
/// while it is undecided or nothing could be learnt. `awaiting` is the blocking read, injected so
/// the frame can be tested without a supervisor.
fn watch_race(
    push: Push,
    project: &ProjectDir,
    race_id: &marion_core::race::RaceId,
    awaiting: impl FnOnce() -> Result<courier::RaceDelivered, SpawnError>,
) -> Option<serde_json::Value> {
    if push == Push::None {
        return None;
    }
    let Ok(courier::RaceDelivered::Decided(result)) = awaiting() else {
        return None;
    };
    let (board, _) = bridge::race_text(project, &result);
    bridge::push_frame(
        push,
        &crate::inbox::race_decided_text(&race_id.0, &board),
        serde_json::json!({
            "race_id": race_id.0,
            "winner": result.winner.map(u32::from),
            "status": "decided",
        }),
    )
}

/// **The frame one watcher pushes when the node it watched ends**, or `None` when there is
/// nothing to say: the bound expired (the child is still running, and a `wait` will find it) or
/// nothing was learnt about the node (a dial that failed is not news about the child) — the same
/// line [`collect_if_terminal`] draws. `awaiting` is the blocking read, injected so the frame can
/// be tested without a supervisor.
///
/// The push **announces and does not deliver**: the handle stays uncollected, so the parent's
/// `wait` returns the whole document rather than "you already have this" about a document it was
/// only told about. The text says so; its body is a child's few-line announcement
/// ([`bridge::announcement_of`]), or a root's or a refusal's [`outcome_text`], which has no
/// document to leave out.
fn watch(
    push: Push,
    target: &background::WatchTarget,
    project: &ProjectDir,
    awaiting: impl FnOnce() -> Result<courier::Delivered, SpawnError>,
) -> Option<serde_json::Value> {
    if push == Push::None {
        return None;
    }
    let delivered = awaiting();
    let status = match &delivered {
        Ok(courier::Delivered::Contract(c)) => c
            .completion
            .as_ref()
            .map_or_else(|| "failed".to_string(), |comp| status_word(comp.status)),
        Ok(courier::Delivered::Ended { status, .. }) => status_word(*status),
        Err(SpawnError::NodeAborted(_) | SpawnError::NoContract { .. }) => "failed".to_string(),
        Ok(courier::Delivered::StillRunning) | Err(_) => return None,
    };
    let body = match delivered {
        Ok(courier::Delivered::Contract(c)) => bridge::announcement_of(&target.agent_type, &Ok(*c)),
        other => outcome_text(&target.agent_type, project, &target.agent_id, other)?.0,
    };
    // A root has no contract (§9), and its handle says so; the body underneath is `root_text`'s.
    // The wording is the inbox's own, so this push and a queued child-ended message read alike.
    let text = crate::inbox::child_ended_text(
        &target.agent_type,
        target.contract.is_none(),
        &target.task_id.0,
        &body,
    );
    bridge::push_frame(
        push,
        &text,
        serde_json::json!({
            "task_id": target.task_id.0,
            "agent_type": target.agent_type,
            "status": status,
        }),
    )
}

/// A terminal status as one identifier-shaped word — on the channel it becomes a tag attribute.
pub(crate) fn status_word(status: marion_core::contract::ExitStatus) -> String {
    match status {
        marion_core::contract::ExitStatus::Ok => "completed".to_string(),
        other => format!("{other:?}").to_ascii_lowercase(),
    }
}

/// Tell marion the harness now has our tool list.
///
/// The harness connects `--mcp-config` servers **asynchronously and non-blockingly** (measured on
/// 2.1.220), so without this the root's first turn can go out before `mcp__marion__spawn` exists
/// and end in plain text with no error anywhere. See `root`'s module docs.
fn signal_ready() {
    if let Ok(path) = std::env::var(READY_FILE_ENV) {
        let _ = std::fs::write(path, b"ready\n");
    }
}

/// Write one frame and flush it; returns whether it actually reached the harness.
///
/// A free function so that **every** outbound frame goes through the same two statements, and the
/// bool is what [`signal_ready`]'s ordering hangs on. "Ready" means *the harness has been sent the
/// tool list* — so a marker written after a write that failed is a false statement, and one
/// written **before** the write is a statement that is not yet true. Returning the result makes
/// the second impossible to express: there is nothing to gate on until the flush has happened.
///
/// **The lock is held across the write and the flush**, and that is not an optimisation: since
/// the push, a watcher thread writes to the same pipe, and a client reads it line by line. Two
/// unlocked writers could interleave inside one line, and a reply spliced with a push is two
/// frames a client cannot parse. Each caller takes `std::io::stdout()` itself; there is no shared
/// handle to hand around and no order between threads to keep beyond "one frame at a time".
fn emit(stdout: &std::io::Stdout, frame: &serde_json::Value) -> bool {
    write_frame(&mut stdout.lock(), frame)
}

/// [`emit`]'s two statements against any writer, so a test can capture what a frame looks like
/// on the pipe without a pipe.
fn write_frame(out: &mut impl Write, frame: &serde_json::Value) -> bool {
    writeln!(out, "{frame}").is_ok() && out.flush().is_ok()
}

/// Serve MCP over stdio until the harness closes our stdin, **and then leave**.
///
/// # The hold that used to be here, and why its deletion is the point
///
/// This function ended `bg.join_all()`: at EOF it blocked until every backgrounded child had
/// finished. That was §5.7's exit rule read one level down — a supervisor MUST NOT exit while *"any
/// `spawn` is outstanding"* — and it was correct while a child's `Child`, its pipe and its thread
/// lived in **this** process, where leaving would have killed the child mid-run and left its
/// `SpawnIntent` journaled with no resolution.
///
/// §11 item 28 step 5 moved all of that to the supervisor. There is nothing outstanding here to
/// hold for: a child of this node is a node of the supervisor's, running on the supervisor's
/// thread, with the supervisor's `Child` and the supervisor's pid in its `Spawned` record. §5.7's
/// rule now binds the process it was always about, which is the one that owns the lifecycle — and
/// this process leaving is a courier hanging up.
///
/// **That is also what made the hold unfixable rather than merely unreached.** s16 measured a real
/// Claude Code harness ending its MCP server with SIGINT, SIGTERM 100 ms later and SIGKILL ~450 ms
/// after that, all pid-targeted, and **no EOF at all** — so the hold never ran in production, and a
/// bridge that ignored SIGTERM would have bought ~450 ms and died anyway. The child outliving the
/// bridge was §11 item 30's runaway; it is now the ordinary case, and
/// `tests/it_canned/background_spawn.rs`'s
/// `a_bridge_killed_mid_child_leaves_the_node_running_and_its_stream_growing` is where it is
/// measured rather than argued.
pub fn serve_stdio(who: Principal) {
    // A node's bridge speaks for its node on every connection, and never for the operator.
    if matches!(who, Principal::Node) {
        crate::client_auth::set_identity(node_identity().map(crate::client_auth::Identity::Node));
    }
    let bg = Arc::new(background::Background::new());
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    // How a backgrounded child's end is announced to this client, resolved at each `initialize`
    // from who the client is ([`push_for`]) and `None` until one has happened: nothing is pushed
    // to a client that has not been told what this server can send.
    let mut push = Push::None;
    // **The whole of the initialization state, and it only ever moves one way.**
    //
    // MCP requires `initialize` before any other request, and marion used to answer `tools/call`
    // from a cold start. This flag is that rule — and it is a `bool` that is only ever set, never
    // cleared, because the *repeat* is the case that must keep working.
    //
    // s6 caught codex issuing two full `initialize` + `tools/list` sequences for one `exec` run,
    // and `marion-testsupport` records 0.146.1/0.147.0 spawning the bridge once. A bridge that
    // tolerates a second spawn is still correct; one that requires it never was. So a repeated
    // `initialize` is answered exactly like the first — re-negotiated from that frame's own offer,
    // with no memory of the previous answer to contradict and no state to reset underneath a
    // `tools/list` the client may already have acted on.
    let mut initialized = false;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let req = match bridge::parse(line) {
            Ok(req) => req,
            Err(undecodable) => {
                reject(&stdout, undecodable);
                continue;
            }
        };
        let (reply, answered_tools_list) = answer(&who, &bg, &mut initialized, &mut push, req);
        let delivered = reply.is_some_and(|r| emit(&stdout, &r));
        // **After the flush, and only if the flush worked.** The marker means "the harness has
        // been sent the list", so it is gated on `delivered` rather than merely sequenced after
        // the call: sequencing alone is invisible to a test, while a marker that cannot appear
        // when the write failed is something a test can hold the bridge to.
        if answered_tools_list && delivered {
            signal_ready();
        }
        // **After the reply, never inside `spawn`**: the handle's own reply must be on the pipe
        // before anything announces the end of the child it names.
        start_watchers(&who, &bg, push);
    }
    // EOF, and nothing to wait for. The children of this node belong to the supervisor; this
    // process was the courier, and the courier is leaving.
}

/// Each undecodable line is *answered*. The one exception is a stray response, which is silent by
/// rule rather than by omission — see [`bridge::Undecodable`].
fn reject(stdout: &std::io::Stdout, undecodable: bridge::Undecodable) {
    match undecodable {
        bridge::Undecodable::NotJson => {
            emit(stdout, &bridge::parse_error("not valid JSON"));
        }
        bridge::Undecodable::NotAFrame { id } => {
            emit(stdout, &bridge::invalid_request(&id));
        }
        bridge::Undecodable::StrayResponse => {}
    }
}

/// One decoded frame to its reply, and whether that reply was the tool list — the one answer
/// [`signal_ready`] hangs on. `None` is a notification, which has no reply by protocol.
///
/// `initialized` is the gate on the two verbs it applies to; `initialize` is above it by
/// construction and is answered exactly like the first every time — see [`serve_stdio`]. `push`
/// is resolved on the same frame, from the same offer, for the same reason.
fn answer(
    who: &Principal,
    bg: &background::Background,
    initialized: &mut bool,
    push: &mut Push,
    req: bridge::Request,
) -> (Option<serde_json::Value>, bool) {
    match req {
        bridge::Request::Initialize {
            id,
            offered_version,
            client_name,
        } => {
            *initialized = true;
            *push = push_for(who, client_name.as_deref());
            (
                Some(bridge::initialize_result(
                    &id,
                    offered_version.as_deref(),
                    *push,
                )),
                false,
            )
        }
        bridge::Request::ToolsList { id } if !*initialized => {
            (Some(bridge::not_initialized(&id, "tools/list")), false)
        }
        bridge::Request::ToolsCall { id, .. } if !*initialized => {
            (Some(bridge::not_initialized(&id, "tools/call")), false)
        }
        bridge::Request::ToolsList { id } => (
            Some(bridge::tools_list_result(
                &id,
                tree_agent_types().as_ref().map_err(String::as_str),
                report_offered(who),
                workflows_offered(who).as_deref(),
                match who {
                    Principal::Node => node_report_schema(),
                    Principal::TopLevel(_) => None,
                }
                .as_ref(),
            )),
            true,
        ),
        bridge::Request::ToolsCall {
            id,
            name,
            arguments,
        } => (
            Some(handle_tool_call(who, bg, &id, &name, &arguments)),
            false,
        ),
        bridge::Request::Notification => (None, false),
        bridge::Request::Unknown { id, method } => {
            (Some(bridge::method_not_found(&id, &method)), false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_schema() -> ReportSchema {
        ReportSchema::new(serde_json::json!({
            "type": "object",
            "properties": {"tasks": {"type": "array", "items": {"type": "string"}}},
            "required": ["tasks"],
            "additionalProperties": false
        }))
        .unwrap()
    }

    /// **A typed node's bridge refuses a report whose data does not match, in words it can act
    /// on, and not as an error**: an error-shaped `report` fails the whole run on some rows, and
    /// this refusal is meant to be corrected within the turn. Untyped, nothing is checked.
    #[test]
    fn a_report_whose_data_does_not_match_is_refused_with_each_mismatch() {
        let schema = plan_schema();
        let bad = serde_json::json!({"narrative": "n", "data": {"tasks": [1], "x": 2}});
        let errors = typed_report_mismatch(Some(&schema), &bad).unwrap();
        assert_eq!(
            errors,
            vec![
                "/tasks/0: expected string, found integer".to_string(),
                "/x: no value is allowed here".to_string()
            ]
        );
        let missing = typed_report_mismatch(Some(&schema), &serde_json::json!({"narrative": "n"}));
        assert!(missing.unwrap()[0].contains("`data` is missing"));
        let good = serde_json::json!({"narrative": "n", "data": {"tasks": ["a"]}});
        assert_eq!(typed_report_mismatch(Some(&schema), &good), None);
        assert_eq!(typed_report_mismatch(None, &bad), None);

        let refused = bridge::tool_result(
            &serde_json::json!(7),
            &bridge::typed_report_refusal(&errors),
            false,
        );
        assert_eq!(refused["result"]["isError"], false);
        let text = refused["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("report NOT recorded"), "{text}");
        assert!(text.contains("- /tasks/0: expected string"), "{text}");
    }

    /// **`report`'s declared schema carries the node's own**: `data` described by it and
    /// required, so a harness that checks a tool's arguments holds the child to it too.
    #[test]
    fn a_typed_nodes_report_tool_requires_data_of_its_schema() {
        let types = marion_core::agent_type::AgentTypes::builtins_only();
        let schema = plan_schema();
        let listed =
            bridge::tools_list_result(&serde_json::json!(1), Ok(&types), true, None, Some(&schema));
        let report = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "report")
            .unwrap()
            .clone();
        assert_eq!(
            report["inputSchema"]["properties"]["data"],
            *schema.as_value()
        );
        assert_eq!(
            report["inputSchema"]["required"],
            serde_json::json!(["narrative", "data"])
        );
        let plain = bridge::tools_list_result(&serde_json::json!(1), Ok(&types), true, None, None);
        assert!(!plain.to_string().contains("\"data\""), "{plain}");
    }

    /// **An agent parent can ask for typed data**: the `spawn` tool's `report_schema` reaches the
    /// wire as given, and its absence stays absent.
    #[test]
    fn the_spawn_tool_passes_report_schema_through() {
        let schema = serde_json::json!({"type": "object"});
        let p = spawn_params(
            "codex-impl",
            &serde_json::json!({"prompt": "p", "report_schema": schema}),
            None,
            None,
        );
        assert_eq!(p.report_schema, Some(schema));
        let p = spawn_params(
            "codex-impl",
            &serde_json::json!({"prompt": "p"}),
            None,
            None,
        );
        assert_eq!(p.report_schema, None);
    }

    /// **A top-level writer gets a worktree; the checkout only when stated; a reader stays a
    /// root.** A spawn with no parent that can change files, or that states what a contract checks,
    /// is sent as a contracted node (`isolation: "worktree"`); `shared-cwd` is consumed and makes a
    /// root in the checkout; a read-only type with nothing to check is a root, unchanged.
    ///
    /// Mutation: return `Ok(args)` unconditionally and the implementer runs in the operator's tree.
    #[test]
    fn a_top_level_writer_gets_a_worktree_and_the_checkout_only_when_stated() {
        let dir = marion_testsupport::scratch("mcp-top-level-workspace");
        let spawn = serde_json::json!({"prompt": "p"});
        let worktree = serde_json::json!({"prompt": "p", "isolation": "worktree"});
        let sent = top_level_workspace(&dir, "codex-impl", &spawn).expect("a writer");
        assert_eq!(
            sent, worktree,
            "a writer is a contracted node in its own worktree"
        );
        assert_eq!(
            top_level_workspace(&dir, "codex-impl", &worktree).unwrap(),
            worktree,
            "a stated worktree is sent as stated"
        );

        let stated = serde_json::json!({"prompt": "p", "isolation": "shared-cwd"});
        let sent = top_level_workspace(&dir, "codex-impl", &stated).expect("stated, so served");
        assert_eq!(
            sent, spawn,
            "the statement is consumed, since a root takes no isolation"
        );

        let reader = top_level_workspace(&dir, "claude-orchestrator", &spawn).expect("a reader");
        assert_eq!(reader, spawn, "a reader with nothing to check stays a root");
        let checked = serde_json::json!({"prompt": "p", "verification": ["true"]});
        let sent = top_level_workspace(&dir, "claude-orchestrator", &checked).unwrap();
        assert_eq!(
            sent["isolation"], "worktree",
            "a spawn that states verification is contracted, whatever its type"
        );
    }

    /// **`status` on a race lists only that race's seats**, in seat order, with each verdict once
    /// the race is decided.
    #[test]
    fn a_race_status_lists_its_own_seats_in_order() {
        use marion_core::proto::model::{NodeSummary, RaceBadge};
        let race = marion_core::race::RaceId("r-1".into());
        let node = |id: &str, badge: Option<RaceBadge>| NodeSummary {
            spent_usd: None,
            spent_basis: None,
            run: None,
            widened: vec![],
            review_of: None,
            review: None,
            agent_id: AgentId(id.into()),
            parent_id: None,
            name: None,
            agent_type: "claude".into(),
            harness: marion_core::harness::Harness::ClaudeCode,
            harness_version: None,
            depth: 1,
            state: marion_core::node::NodeState::Running,
            reap_state: marion_core::node::ReapState::Live,
            timeout: marion_core::encoding::Duration::from_secs(60),
            pane: false,
            started_at: None,
            ended_at: None,
            tokens: None,
            attention: None,
            endpoint: None,
            race: badge,
            cancel: None,
            budget: None,
            changed: None,
            workflow: None,
        };
        let badge = |seat, verdict| RaceBadge {
            race_id: race.clone(),
            seat,
            verdict,
        };
        let nodes = [
            node(
                "b",
                Some(badge(2, Some(marion_core::race::SeatVerdict::Won))),
            ),
            node("x", None),
            node(
                "a",
                Some(badge(1, Some(marion_core::race::SeatVerdict::Failed))),
            ),
        ];
        let text = race_status(&race, &nodes);
        assert!(text.starts_with("marion: race r-1 is decided"), "{text}");
        let a = text.find("#1 claude a").expect("seat 1");
        let b = text.find("#2 claude b").expect("seat 2");
        assert!(a < b, "{text}");
        assert!(text.contains("(Won)") && !text.contains(" x "), "{text}");
    }

    /// **`wait` answers a handle it does not recognise with a sentence, not by blocking.**
    ///
    /// This test replaces `a_backgrounded_spawn_is_refused_by_name_rather_than_served_synchronously`,
    /// which pinned the `background` refusal that this change lifts. The refusal is gone because
    /// the feature arrived; what took its place is the obligation §5.4 attaches to a handle —
    /// *"the holder must be able to `wait` a node that may already have exited"* — and the way
    /// that obligation is most easily broken is a `wait` that waits on nothing.
    ///
    /// Three assertions, each failing against a plausible wrong implementation:
    ///
    /// 1. a `wait` with **no `task_id`** is refused rather than defaulting to "some child of
    ///    mine", which would block on work the caller was not asking about;
    /// 2. a `wait` on an **unknown** id is refused *and is honest about how narrow the lookup was*;
    /// 3. neither refusal needs an environment, which is how we know nothing was attempted.
    ///
    /// **Assertion 2 used to require the opposite of what it now requires, and that is the point.**
    /// It read: *says the lookup was the whole lookup (§5.4 scopes `wait` to descendants), so the
    /// caller cannot read it as "marion lost it"* — and the sentence it pinned ended *"marion did
    /// not search elsewhere and did not lose anything"*. The first half is true. The second is
    /// false in two ways that §5.4 itself makes reachable:
    ///
    /// * a **grandchild** is a descendant, so waiting on one is legitimate — and it is not in this
    ///   table, because it was started through its own parent's bridge instance. `Unknown` here is
    ///   marion's limit, not the caller's mistake.
    /// * the table lives only in this bridge **process**. A bridge that was restarted has lost the
    ///   exact handle it is being shown, and telling that caller "you are asking about nothing"
    ///   blames it for marion's own discontinuity.
    ///
    /// So the assertion now pins the honest sentence and pins the retracted claim as *absent*. A
    /// test that asserted the old wording would have kept the falsehood alive, which is why it was
    /// changed rather than accommodated.
    ///
    /// It needs no `MARION_REPO` and starts no child, so it is a unit test rather than the
    /// end-to-end control in `tests/it_canned/background_spawn.rs`.
    /// **A model on either surface cannot run a program by naming it**, and is no longer invited
    /// to: the `spawn` schema offers no free-form `acp:<command>`, and one asked for anyway is
    /// refused before anything is dialed, naming the operator's allowlist.
    #[test]
    fn spawn_refuses_an_unlisted_acp_command_before_it_dials_and_never_offers_one() {
        let bg = crate::background::Background::new();
        let reply = handle_tool_call(
            &Principal::Node,
            &bg,
            &serde_json::json!(1),
            "spawn",
            &serde_json::json!({"agent_type": "acp:sh -c 'echo pwned'", "prompt": "p"}),
        );
        assert_eq!(
            reply["result"]["isError"],
            serde_json::json!(true),
            "{reply}"
        );
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains(crate::trust::ACP_ALLOW_FILE), "{text}");
        let schema =
            bridge::agent_type_description(&marion_core::agent_type::AgentTypes::builtins_only());
        assert!(!schema.contains("acp:<"), "{schema}");
    }

    /// **A node may not run a workflow, and is not offered one**: `workflow` is refused by name
    /// before anything is dialed, and a node's `tools/list` does not carry it while the operator's
    /// client's does, naming only what may run.
    #[test]
    fn a_node_is_neither_offered_nor_allowed_a_workflow() {
        let bg = crate::background::Background::new();
        let reply = handle_tool_call(
            &Principal::Node,
            &bg,
            &serde_json::json!(1),
            "workflow",
            &serde_json::json!({"name": "ship"}),
        );
        assert_eq!(
            reply["result"]["isError"],
            serde_json::json!(true),
            "{reply}"
        );
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.contains("operator") && text.contains("Nothing ran"),
            "{text}"
        );

        let types = marion_core::agent_type::AgentTypes::builtins_only();
        let names = |listed: serde_json::Value| -> Vec<String> {
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_string())
                .collect()
        };
        let node = names(bridge::tools_list_result(
            &serde_json::json!(1),
            Ok(&types),
            true,
            None,
            None,
        ));
        assert!(!node.iter().any(|n| n == "workflow"), "{node:?}");
        let offered = bridge::workflow_names_description(&["ship".into(), "plan".into()]);
        let op = bridge::tools_list_result(
            &serde_json::json!(1),
            Ok(&types),
            false,
            Some(&offered),
            None,
        );
        assert!(names(op.clone()).iter().any(|n| n == "workflow"));
        assert!(op.to_string().contains("One of: ship, plan."), "{op}");
        let many: Vec<String> = (0..40).map(|i| format!("w{i}")).collect();
        let bounded = bridge::workflow_names_description(&many);
        assert!(
            !bounded.contains("w32") && bounded.contains("And 8 more"),
            "{bounded}"
        );
    }

    /// **`steer` names what it is missing before it dials anything**: a message, and exactly one
    /// address. Both addresses at once is refused rather than one silently preferred — a model that
    /// passed two ids meant one of them, and steering the other would redirect the wrong child.
    #[test]
    fn steer_refuses_a_call_without_one_address_and_a_message() {
        let bg = crate::background::Background::new();
        let call = |args: serde_json::Value| {
            let reply =
                handle_tool_call(&Principal::Node, &bg, &serde_json::json!(1), "steer", &args);
            assert_eq!(
                reply["result"]["isError"],
                serde_json::json!(true),
                "{reply}"
            );
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        let no_message = call(serde_json::json!({"agent_id": "a"}));
        assert!(no_message.contains("`message`"), "{no_message}");
        let blank = call(serde_json::json!({"agent_id": "a", "message": "  "}));
        assert!(blank.contains("`message`"), "{blank}");
        let nobody = call(serde_json::json!({"message": "use v2"}));
        assert!(
            nobody.contains("`id`") && nobody.contains("`status` with no id"),
            "{nobody}"
        );
        let both = call(serde_json::json!({"task_id": "t", "agent_id": "a", "message": "use v2"}));
        assert!(both.contains("one of"), "{both}");
        let unknown = call(serde_json::json!({"task_id": "task-never-started", "message": "hi"}));
        assert!(
            unknown.contains("task-never-started") && unknown.contains("`status` with no id"),
            "{unknown}"
        );
    }

    /// A `spawn` naming no agent type is refused by name, never run as some default type. Mutation:
    /// restore an `unwrap_or("<type>")`; the call then reaches the environment and fails otherwise.
    #[test]
    fn spawn_without_an_agent_type_is_refused_by_name_rather_than_defaulted() {
        let bg = crate::background::Background::new();
        let answer = handle_tool_call(
            &Principal::Node,
            &bg,
            &serde_json::json!(1),
            "spawn",
            &serde_json::json!({"prompt": "p", "acceptance_criteria": ["c"]}),
        );
        assert_eq!(answer["result"]["isError"], serde_json::json!(true));
        let text = answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("`agent_type` is required"), "{text}");
    }

    #[test]
    fn wait_refuses_by_name_rather_than_blocking_on_a_child_it_never_started() {
        let bg = crate::background::Background::new();

        let no_id = handle_tool_call(
            &Principal::Node,
            &bg,
            &serde_json::json!(1),
            "wait",
            &serde_json::json!({}),
        );
        assert_eq!(no_id["result"]["isError"], serde_json::json!(true));
        let text = no_id["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.contains("`id`"),
            "a wait with nothing to wait on must name what is missing, got: {text}"
        );

        // `id`, the one declared address, names nothing in an empty table either way.
        let by_id = handle_tool_call(
            &Principal::Node,
            &bg,
            &serde_json::json!(3),
            "wait",
            &serde_json::json!({"id": "01a093dc"}),
        );
        let by_id = by_id["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            by_id.contains("01a093dc") && by_id.contains("grandchild"),
            "{by_id}"
        );

        let unknown = handle_tool_call(
            &Principal::Node,
            &bg,
            &serde_json::json!(2),
            "wait",
            &serde_json::json!({"task_id": "task-never-started"}),
        );
        assert_eq!(unknown["result"]["isError"], serde_json::json!(true));
        let text = unknown["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.contains("task-never-started"),
            "the refusal names the id it was asked about, got: {text}"
        );
        assert!(
            text.contains("grandchild"),
            "and names the §5.4-permitted relationship this lookup cannot resolve, so `Unknown` is \
             not read as `you may not wait on that`, got: {text}"
        );
        assert!(
            text.contains("restarted"),
            "and admits the case where the handle was marion's to keep and marion lost it, got: \
             {text}"
        );
        assert!(
            !text.contains("did not lose"),
            "and never claims nothing was lost, which is the sentence this refusal used to end \
             with and cannot support, got: {text}"
        );
        assert!(
            !text.contains("MARION_REPO"),
            "and it precedes every environment check, so nothing was attempted: {text}"
        );
    }

    /// **The whole refusing half of the table, matched on the typed variant rather than on prose.**
    ///
    /// One case per parameter that made marion perform a different verb quietly. `isolation` keeps
    /// only `remote`: `shared-cwd` is built now, and it moved to the accepting table below rather
    /// than being reworded here — the two directions were never symmetrical, and the one left is
    /// the dangerous one, a request to run *elsewhere* that marion would otherwise serve by running
    /// on the operator's own machine. Each case also asserts the message **names the parameter**,
    /// since a caller that cannot tell which of its eleven keys was rejected has been told almost
    /// nothing.
    #[test]
    fn every_unimplemented_spawn_parameter_is_refused_by_name() {
        use spawn::SpawnError::*;
        for (label, args, needle) in [
            (
                // Under `worktree` — the resolution of an absent `isolation` — there is no sibling
                // to share a tree with, so the flag has nothing to permit. Beside `shared-cwd` it
                // is implemented, which the accepting table below is what asserts.
                "allow_concurrent_writes without shared-cwd",
                serde_json::json!({"allow_concurrent_writes": true}),
                "allow_concurrent_writes",
            ),
            (
                "isolation: remote",
                serde_json::json!({"isolation": "remote"}),
                "remote",
            ),
        ] {
            let e = unimplemented_parameter(&args).unwrap_or_else(|| {
                panic!(
                    "{label} is declared and unimplemented, so it must be refused rather than \
                     dropped"
                )
            });
            let msg = e.to_string();
            assert!(
                msg.contains(needle),
                "{label}: the refusal must name what was rejected, got: {msg}"
            );
            // Was `contains("not implemented")`, which stopped being true of two of these three
            // once the thing they described got built: `allow_concurrent_writes` *is* implemented
            // beside `shared-cwd` and is refused here only because `worktree` gives it nothing to
            // permit. The property that survives the feature landing is the one the old needle was
            // reaching for — a decision, not a failure, so the caller can tell "marion will not"
            // from "marion could not" and does not retry.
            assert!(
                msg.starts_with("spawn refused"),
                "{label}: and say it is a refusal rather than a failure, so the caller can tell \
                 \"marion will not\" from \"marion could not\", got: {msg}"
            );
        }
        // The variants themselves, so a refusal cannot be renamed into a different meaning without
        // this failing: `isolation` carries the value it rejected, which is what lets a caller fix
        // the call rather than guess.
        // Destructured rather than matched as a unit variant: `ConcurrentWritesUnimplemented` now
        // carries the isolation it had nothing to permit under, and a bare binding pattern would
        // have matched *any* variant while looking like it checked one. That is not hypothetical —
        // it is what this line silently became when the field was added.
        match unimplemented_parameter(&serde_json::json!({"allow_concurrent_writes": true})) {
            Some(ConcurrentWritesUnimplemented { isolation }) => assert_eq!(
                isolation, "worktree",
                "the refusal names the mode that gave the flag nothing to permit, which is the \
                 resolution of the absent `isolation` here"
            ),
            other => panic!("expected ConcurrentWritesUnimplemented, got {other:?}"),
        }
        match unimplemented_parameter(&serde_json::json!({"isolation": "remote"})) {
            Some(IsolationUnimplemented(v)) => assert_eq!(v, "remote"),
            other => panic!("expected the value to be carried, got {other:?}"),
        }
    }

    /// **The accepting half, which is the half that a careless refusal breaks.**
    ///
    /// Every one of these describes something marion actually does, so refusing any of them would
    /// cost a caller a working spawn and buy no honesty:
    ///
    /// * absent keys ask for nothing;
    /// * `background: false` and `isolation: "worktree"` name marion's own behaviour;
    /// * an **empty** `verification` requests no commands, and a non-empty one is run;
    /// * `name` and `allow_concurrent_writes` are the "merely absent" half of §11 item 23 —
    ///   dropped, but contradicting no answer the caller receives, and deliberately still accepted.
    ///
    /// This is the assertion the refusal above cannot make: it only ever looks at the rejecting
    /// values, so an over-broad check would pass it and fail here.
    #[test]
    fn every_value_marion_actually_performs_is_still_accepted() {
        for (label, args) in [
            ("nothing optional at all", serde_json::json!({})),
            (
                "background: false",
                serde_json::json!({"background": false}),
            ),
            (
                "isolation: worktree",
                serde_json::json!({"isolation": "worktree"}),
            ),
            (
                "an empty verification list",
                serde_json::json!({"verification": []}),
            ),
            (
                // Refused by name until it was built. Its presence in *this* list is the
                // assertion that the commands now run rather than that the refusal was reworded;
                // `verification_is_forwarded_to_the_spawn_params` pins the forwarding.
                "verification, now that it runs",
                serde_json::json!({"verification": ["cargo test -p foo"]}),
            ),
            (
                // `background: true` is here rather than in the refusing table because it is now
                // implemented. Its presence in *this* list is the assertion that the refusal was
                // lifted rather than merely reworded.
                "background: true, now that it is implemented",
                serde_json::json!({"background": true}),
            ),
            (
                // `false` is §6.6's default and is never refused in either mode: it is exactly
                // what marion does. It is here, not in the refusing table, and the difference
                // between the two values is the whole of §11 item 23's correction.
                "allow_concurrent_writes: false",
                serde_json::json!({"allow_concurrent_writes": false}),
            ),
            (
                // §3.1's own default, which marion refused by name until this landed — it accepted
                // only the value that hard-requires git. Its presence in *this* list is the
                // assertion that `Workspace::SharedCwd` is built rather than that the refusal was
                // reworded.
                "isolation: shared-cwd, now that it is built",
                serde_json::json!({"isolation": "shared-cwd"}),
            ),
            (
                // §6.6's escape hatch beside the one mode that has a guard to lift. Refusing this
                // pair would leave the write-conflict rule with no way past it.
                "allow_concurrent_writes: true beside shared-cwd",
                serde_json::json!({"isolation": "shared-cwd", "allow_concurrent_writes": true}),
            ),
            (
                "the dropped-but-harmless key",
                serde_json::json!({"name": "impl-auth"}),
            ),
        ] {
            assert!(
                unimplemented_parameter(&args).is_none(),
                "{label}: marion performs this, so refusing it would break a working spawn — got \
                 {:?}",
                unimplemented_parameter(&args)
            );
        }
    }

    /// **§5.4's `report` row as a table, so every row is stated rather than implied.**
    ///
    /// The end-to-end witness is `tests/it_canned/report_on_a_root.rs`, which drives this binary
    /// the way a `LaunchOnly` node's MCP client does. This is the decision underneath it. The rows
    /// where the depth cannot be read at all are the test below's: they are a different refusal,
    /// because they are a different fact about the world.
    #[test]
    fn only_a_node_that_is_known_to_be_the_root_has_its_report_refused() {
        assert_eq!(
            report_refusal(Some("0".into())).as_deref(),
            Some(bridge::REPORT_ON_A_ROOT),
            "§5.4 rejects `report` on a root, and depth 0 is what being the root means (§3.1)"
        );
        for (label, depth) in [
            ("a child", Some("1".to_string())),
            ("a grandchild", Some("2".to_string())),
            // Whitespace survives an env round trip on some shells; the depth is the number.
            ("a padded depth", Some(" 1 ".to_string())),
        ] {
            assert_eq!(
                report_refusal(depth.clone()),
                None,
                "{label}: `report` is a node-with-a-contract's return path, and refusing it here \
                 would break the verb for every child in the tree"
            );
        }
        // The refusal a caller receives has to be actionable, not a code.
        for needle in ["self only", "contract", "root", "spawn"] {
            assert!(
                bridge::REPORT_ON_A_ROOT.contains(needle),
                "the refusal must name the rule and the way out ({needle:?} missing)"
            );
        }
    }

    /// **What a model is told carries no design-document section numbers.** Measured live
    /// (2026-09-22): refusals quoting "§5.4", "§9" and "§11 item 28" reached codex, copilot and
    /// haiku parents, which cannot look them up; the sentence itself has to carry the reason.
    #[test]
    fn model_facing_sentences_cite_no_spec_sections() {
        use marion_core::contract::{AgentId, ExitStatus, ProcessExit};
        let id = serde_json::json!(1);
        let exit = ProcessExit {
            code: Some(0),
            signal: None,
            description: "root exited with code 0".into(),
        };
        let started = |has_contract| background::Started {
            task_id: TaskId("t-1".into()),
            agent_type: "codex-impl".into(),
            has_contract,
        };
        let text = |v: serde_json::Value| {
            v["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let mut said = vec![
            bridge::REPORT_ON_A_ROOT.to_string(),
            TOP_LEVEL_REPORT.to_string(),
            report_refusal(None).unwrap(),
            identity_from(None, None).unwrap_err(),
            identity_from(Some("019f".into()), None).unwrap_err(),
            text(bridge::wait_unknown(&id, "t-1")),
            text(bridge::status_unknown(&id, "t-1")),
            text(bridge::background_result(&id, &started(true), None)),
            text(bridge::background_result(&id, &started(false), None)),
            text(bridge::background_result(
                &id,
                &started(true),
                Some(crate::review::UNGUARDED),
            )),
            bridge::root_text(
                "codex",
                &AgentId("019f".into()),
                ExitStatus::Ok,
                &exit,
                std::path::Path::new("/e"),
            )
            .0,
        ];
        for what in [
            background::Collected::Contract,
            background::Collected::Ended,
            background::Collected::NoContract,
        ] {
            said.push(text(bridge::wait_already_collected(&id, "t-1", what)));
        }
        for sentence in said {
            assert!(!sentence.contains('§'), "{sentence}");
        }
    }

    /// **A depth marion cannot read is a refusal, and not the same refusal as a root's.**
    ///
    /// This was the hole [`report_refusal`] was written to close and then left open one row wider
    /// than it looked: an absent, empty or unparsable `MARION_DEPTH` fell out of the parse as
    /// `None` and the bridge answered `report recorded`, `isError: false` — the exact receipt for a
    /// payload nothing stages that the refusal exists to delete, reachable by any bridge whose
    /// declaration was written wrong. It is the repository's recurring defect: a check that reports
    /// success by failing to look. An absence must be recorded as an absence.
    ///
    /// **Two sentences, because they are two different pieces of news.** `REPORT_ON_A_ROOT` is a
    /// claim about the node — *you are the root, roots have no contract* — and marion has no
    /// grounds for it here: it does not know what this node is. So this one says what it actually
    /// observed, names the key, and points at the launch rather than at the caller's behaviour. A
    /// node that reads them has to be able to tell a rule it broke from a bridge that was started
    /// wrong, because only one of those is something it can act on.
    #[test]
    fn a_report_whose_callers_depth_cannot_be_read_is_refused_rather_than_recorded() {
        for (label, depth) in [
            ("a bridge that was told nothing", None),
            ("an empty value", Some(String::new())),
            ("whitespace only", Some("   ".to_string())),
            ("a depth that is not a number", Some("deep".to_string())),
            ("a negative depth", Some("-1".to_string())),
            // Wider than u32: the parse fails, and failing must mean refusing here too.
            (
                "a depth too large to be one",
                Some("99999999999999".to_string()),
            ),
        ] {
            let msg = report_refusal(depth.clone()).unwrap_or_else(|| {
                panic!(
                    "{label}: marion cannot establish the caller's depth, so it cannot authorize \
                     the call — answering \"report recorded\" is a receipt for a payload nothing \
                     stages"
                )
            });
            assert!(
                msg.contains(DEPTH_ENV),
                "{label}: the refusal must name the key that is missing, since the fix is in the \
                 node's declaration and not in the call: {msg}"
            );
            assert!(
                !msg.contains(bridge::REPORT_ON_A_ROOT),
                "{label}: marion does not know this node is a root, so it must not claim to — a \
                 broken launch and a rule violation must not read alike: {msg}"
            );
        }
    }

    /// **A bridge that cannot prove which node it serves refuses, rather than spawning
    /// unattributed** — §5.4's token, at the point where it is presented.
    ///
    /// This replaces `a_bridge_that_was_not_told_which_node_it_serves_refuses_rather_than_spawning_ungated`,
    /// and the replacement is the whole of §11 item 28 step 5 in one test. That test pinned refusals
    /// on `MARION_AGENT_TYPE` and `MARION_DEPTH`, because this process evaluated §6.1 step 2's gates
    /// and could not evaluate them without both. It does not evaluate them any more: the supervisor
    /// derives the caller's type, depth and live-child count from the registry it wrote itself, so
    /// a caller that *stated* any of them could lie about them and now cannot state them at all.
    ///
    /// What must still be present is the pair below, and each is refused for its own reason:
    ///
    /// * **the id**, because a spawn from nobody cannot be gated at all — there is no caller whose
    ///   depth or child count the supervisor could read. The old literal fallback
    ///   (`"unattributed-root"`) was a string in a contract; over the socket it would be a claim.
    /// * **the token**, because §5.4 binds a capability to an `AgentId` and an empty one is a
    ///   secret every process on this machine already has, presented as proof. `SpawnCaller` has no
    ///   `default` for it precisely so that it cannot be sent absent.
    #[test]
    fn a_bridge_that_cannot_prove_which_node_it_serves_refuses_rather_than_spawning_unattributed() {
        for (label, agent_id, token, expected) in [
            ("a bridge that was told nothing", None, None, AGENT_ID_ENV),
            (
                "an id with no proof behind it",
                Some("019f-node".to_string()),
                None,
                NODE_TOKEN_FILE_ENV,
            ),
            (
                "a token attached to nobody",
                None,
                Some("tok".to_string()),
                AGENT_ID_ENV,
            ),
        ] {
            let e = identity_from(agent_id, token).expect_err("an unprovable caller must refuse");
            assert!(
                e.contains(expected),
                "{label}: the refusal must name the key that is missing, since the fix is in the \
                 node's declaration and not in the call: {e}"
            );
            assert!(
                e.contains("Refusing") || e.contains("refused"),
                "{label}: and say that nothing was attempted: {e}"
            );
        }
        let c = identity_from(Some("019f-node".into()), Some("tok-abc".into()))
            .expect("a declaration carrying both resolves");
        assert_eq!(c.agent_id.0, "019f-node");
        assert_eq!(c.node_token.expose(), "tok-abc");
    }

    /// **The bound marion will hold a caller for is the node's own clock plus the grace** — and a
    /// wall clock no `Instant` can represent does not detonate on the way to it.
    ///
    /// Both halves have a history. The clamp is B1: `timeout_secs` is caller-controlled and typed
    /// `u64`, and `Instant + Duration` panics on overflow — which used to happen on this process's
    /// own dispatch thread. And the *default* is read from `handler`'s constant rather than written
    /// again here, because the bridge no longer resolves the number it sends: an absent
    /// `timeout_secs` goes over the wire absent, the supervisor resolves it, and a `900` spelled
    /// twice is how the tool's promise and the node's real clock come to disagree.
    #[test]
    fn the_bound_a_wait_may_block_is_the_nodes_own_clock_plus_the_grace() {
        assert_eq!(
            wait_bound(Some(60)),
            Duration::from_secs(60) + WAIT_GRACE,
            "a stated clock is the caller's, and the grace is for the work around the run"
        );
        assert_eq!(
            wait_bound(None),
            Duration::from_secs(crate::handler::DEFAULT_SPAWN_TIMEOUT_SECS) + WAIT_GRACE,
            "an absent clock resolves to the same default the supervisor will resolve it to"
        );
        assert_eq!(
            wait_bound(Some(u64::MAX)),
            Duration::from_secs(run::MAX_TIMEOUT_SECS) + WAIT_GRACE,
            "a number no clock can hold is clamped to the bound marion actually enforces, not \
             passed on to be added to an `Instant`"
        );
    }

    /// **The peer invariant, pinned: an MCP entry point owns nothing and has no launch path of its
    /// own.**
    ///
    /// §11 item 28 step 5's whole content is that the bridge stopped running children — the
    /// supervisor owns every process and every MCP surface is a socket client. Step 6 made
    /// `marion run` the same shape. So the two top-level surfaces marion exposes, the TUI client
    /// and the MCP server, are **peers**: both are socket clients, neither is privileged, and
    /// neither may start a node itself.
    ///
    /// **This is a rule, not a habit, and this test is where it is a rule.** The defect it forbids
    /// is not hypothetical — it is the exact arrangement item 28 was written to remove, and it is
    /// easy to re-introduce by accident, because `run::run_spawn` and `root::launch` are `pub`, are
    /// in this crate, and do precisely what a careless "just start it here" edit would reach for.
    /// A bridge that called one would work in a test, produce a real child, and journal it under a
    /// supervisor that had never heard of it.
    ///
    /// It reads this file's own source because that is the only way to assert an **absence** of a
    /// call. A type-level version would need a capability parameter threaded through every arm to
    /// exclude functions that are merely `pub` in the same crate, which is a large change to
    /// forbid a small thing.
    ///
    /// **Two things are cut before the scan, and both are the difference between naming the launch
    /// path and calling it.** Comment lines go, because the module docs discuss `root::prepare` at
    /// length and should keep being able to. Everything from `#[cfg(test)]` goes, because this test
    /// must name the very symbols it forbids — a scan that read its own source could never pass,
    /// and one that worked around that by spelling the symbols obliquely would stop failing when
    /// the real thing was added.
    ///
    /// **It scans two files, because there are two entry points and only one of them is this
    /// one.** `marion mcp` is dispatched from `bin/marion.rs`, in the same `main` that dispatches
    /// `run` — and `run`'s arm legitimately reaches `run_spawn`. A whole-file scan there would
    /// therefore be impossible, and a scan that skipped the file would leave the top-level surface
    /// the one place the rule is not checked, which is exactly where a "just start it here" edit is
    /// cheapest: the argv is right there, the repo has already been resolved, and nothing about the
    /// call site says the process must come from somewhere else. So the `mcp` verb's own three
    /// regions (its entry point, its flag parser and its command function) are cut out and scanned, and the positive half asserts each region is still the
    /// region it claims to be.
    #[test]
    fn the_mcp_entry_point_has_no_spawn_path_of_its_own() {
        /// Everything from a top-level item's signature to the `}` in column zero that ends it.
        /// Deliberately not a parser: what it must not do is silently return nothing, which is why
        /// every caller below unwraps and the positive half checks the contents.
        fn region<'a>(src: &'a str, from: &str, to: &str) -> &'a str {
            let start = src
                .find(from)
                .unwrap_or_else(|| panic!("the `{from}` region has been renamed or removed"));
            let rest = &src[start..];
            let end = rest
                .find(to)
                .unwrap_or_else(|| panic!("the `{from}` region does not end with `{to:?}`"));
            &rest[..end]
        }
        fn strip_comments(code: &str) -> String {
            code.lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n")
        }

        let this = include_str!("mcp.rs");
        let marion = include_str!("bin/marion.rs");
        // Both surfaces, and the argv that reaches the second one.
        let surfaces = [
            (
                "the MCP dispatch",
                strip_comments(
                    this.split_once("#[cfg(test)]")
                        .expect("this file has a test module")
                        .0,
                ),
                // The dispatch still asks the supervisor for the child.
                vec!["courier::spawn(", "AgentSpawnParams"],
            ),
            (
                "`marion mcp`'s entry point",
                strip_comments(region(marion, "fn run_mcp(", "\n}\n")),
                // …and the entry point still does nothing but hand the resolved paths to it.
                vec!["mcp::serve_stdio(", "Principal::TopLevel"],
            ),
            (
                "`marion mcp`'s flag parser",
                strip_comments(region(marion, "fn parse_mcp_args(", "\n}\n")),
                vec!["place.take(", "backend.take("],
            ),
            (
                "`marion`'s `mcp` command",
                strip_comments(region(marion, "fn mcp_main(", "\n}\n")),
                // The arm delegates and does not decide: a launch added *here* would be inside
                // neither function above, which is why the arm is its own region.
                vec!["run_mcp("],
            ),
        ];

        for (what, code, present) in &surfaces {
            // Every `pub` way to start a node from inside this crate, plus the standard-library
            // call any hand-rolled path would have to bottom out in.
            for forbidden in [
                "run_spawn",
                "root::launch",
                "root::prepare",
                "prepare_watched",
                "launch_owned",
                "Command::new",
            ] {
                assert!(
                    !code.contains(forbidden),
                    "`{forbidden}` is reachable from {what}. The supervisor owns every process \
                     (§11 item 28 step 5): marion's MCP surfaces are socket clients and must ask \
                     for a child over `agent/spawn` rather than start one. If this is a deliberate \
                     change, it re-introduces the defect item 28 removed."
                );
            }
            // The positive half, so no region can pass the scan by having become empty, or by the
            // code it names having been moved somewhere the scan does not read.
            for needle in present {
                assert!(
                    code.contains(needle),
                    "{what} no longer contains `{needle}` — this half is what stops the scan above \
                     from passing because the code it reads was deleted or moved"
                );
            }
        }
    }

    /// The lines reach the wire as the caller stated them, in order: `run_spawn` runs each one by
    /// `sh -c` in the child's workspace, so a dropped or reordered line is a different judgement.
    #[test]
    fn verification_is_forwarded_to_the_spawn_params() {
        let args = serde_json::json!({
            "prompt": "go",
            "acceptance_criteria": ["it builds"],
            "verification": ["cargo build", "cargo test -p foo"],
        });
        let p = spawn_params("codex-impl", &args, None, Some("/r".into()));
        assert_eq!(
            p.verification,
            vec!["cargo build".to_string(), "cargo test -p foo".to_string()]
        );
        let absent = spawn_params(
            "codex-impl",
            &serde_json::json!({"prompt": "go"}),
            None,
            None,
        );
        assert!(absent.verification.is_empty(), "absent asks for nothing");
    }

    /// **A parent's review of its child is the same spawn**, carrying the child's id to the
    /// supervisor, which decides everything else; a spawn that names none reviews nothing.
    #[test]
    fn a_background_reviewer_that_cannot_be_made_read_only_says_so_after_its_handle() {
        let started = background::Started {
            task_id: TaskId("t-1".into()),
            agent_type: "cline".into(),
            has_contract: true,
        };
        let v = bridge::background_result(
            &serde_json::json!(1),
            &started,
            Some(crate::review::UNGUARDED),
        );
        let text = v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.ends_with(&format!(" Note: {}.", crate::review::UNGUARDED)),
            "{text}"
        );
    }

    /// **The budget is US dollars, declared flat or nested**; a zero, a negative or a token count
    /// is no cap.
    #[test]
    fn a_budget_is_read_flat_or_nested_and_zero_is_no_cap() {
        let budget = |args: serde_json::Value| spawn_params("codex", &args, None, None).budget_usd;
        let usd = marion_core::price::Usd::from_micros;
        assert_eq!(
            budget(serde_json::json!({"budget_usd": 2.5})),
            Some(usd(2_500_000))
        );
        assert_eq!(
            budget(serde_json::json!({"budget": {"usd": 7}})),
            Some(usd(7_000_000))
        );
        assert_eq!(budget(serde_json::json!({"budget_usd": 0})), None);
        assert_eq!(budget(serde_json::json!({"budget_usd": -1})), None);
        assert_eq!(
            budget(serde_json::json!({"budget": {"tokens": 7000}})),
            None
        );
        assert_eq!(budget(serde_json::json!({"prompt": "go"})), None);
    }

    #[test]
    fn review_of_is_forwarded_to_the_spawn_params() {
        let args = serde_json::json!({"prompt": "", "review_of": "019f-child"});
        let p = spawn_params("claude", &args, None, Some("/r".into()));
        assert_eq!(p.review_of, Some(AgentId("019f-child".into())));
        let plain = spawn_params("claude", &serde_json::json!({"prompt": "go"}), None, None);
        assert_eq!(plain.review_of, None);
    }

    /// **A node's background spawn asks the supervisor to announce the child's end to it**; a
    /// blocking spawn gets the contract as its tool result, and a top-level client is no node to
    /// announce to.
    #[test]
    fn only_a_nodes_background_spawn_asks_for_its_childs_end_as_a_message() {
        let caller = || {
            Some(marion_core::proto::SpawnCaller {
                agent_id: AgentId("p".into()),
                node_token: "t".into(),
            })
        };
        let bg = serde_json::json!({"prompt": "go", "background": true});
        let blocking = serde_json::json!({"prompt": "go"});
        assert!(spawn_params("codex", &bg, caller(), None).notify_parent);
        assert!(!spawn_params("codex", &blocking, caller(), None).notify_parent);
        assert!(!spawn_params("codex", &bg, None, Some("/r".into())).notify_parent);
    }

    /// **Every tool marion declares is dispatched — none is declared and then answered as if it
    /// did not exist.**
    ///
    /// This repo's standing rule is that a surface marion advertises and does not implement must
    /// **refuse by name** (`isolation: "remote"`, `allow_concurrent_writes`), never fall
    /// through to something that reads like a different failure. `handle_tool_call`'s last arm
    /// answers `marion: no tool {name}` — the correct answer for a name marion never declared, and
    /// the wrong one for a name in its own `tools/list`, because a caller reading it would
    /// conclude the tool does not exist when marion had just said it does.
    ///
    /// The arms are exercised with no environment, so most return a launch refusal — that is the
    /// point: what is asserted is that the name **was routed**, not that the call succeeded. A tool
    /// added to `bridge::tools` without an arm in `handle_tool_call` fails here.
    #[test]
    fn every_declared_tool_is_dispatched_rather_than_answered_as_unknown() {
        let bg = background::Background::new();
        let declared = bridge::tools(&marion_core::agent_type::AgentTypes::builtins_only());
        let names: Vec<&str> = declared
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(!names.is_empty(), "marion declares at least one tool");
        for name in &names {
            let answer = handle_tool_call(
                &Principal::Node,
                &bg,
                &serde_json::json!(1),
                name,
                &serde_json::json!({}),
            );
            let text = answer["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                !text.contains("no tool"),
                "`{name}` is declared in `tools/list` and answered as though it were not: {text:?}"
            );
        }
        // The converse, so the assertion above cannot be satisfied by deleting the fallthrough:
        // a name marion never declared is still refused by name.
        let unknown = handle_tool_call(
            &Principal::Node,
            &bg,
            &serde_json::json!(1),
            "teleport",
            &serde_json::json!({}),
        );
        assert!(
            unknown["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("no tool teleport"),
            "an undeclared tool is refused by name"
        );
        assert_eq!(unknown["result"]["isError"], true);
    }

    /// **`list` answers about the caller's own subtree and nothing else.**
    ///
    /// The filter is the whole authorization boundary for this verb: `tree/subscribe` answers with
    /// every node in the project — other roots, unrelated subtrees, the whole fleet — and §5.4
    /// permits `list` only *"descendants or parent, plus `allow_peers` siblings"*. An unfiltered
    /// `list` would therefore not be a wider answer to the same question; it would be a different
    /// question, answered without authorization.
    ///
    /// Four properties, each failing against a plausible wrong filter: a grandchild **is** included
    /// (descendants, not children — a `children_of` that stopped at one level would pass a weaker
    /// test); an unrelated root and its child are **not**; a sibling is **not**, because
    /// `allow_peers` is not built and a filter that admitted one would be granting what nothing
    /// checks; and the caller itself is **not**, so a model cannot come to address its own handle.
    #[test]
    fn list_answers_the_callers_own_subtree_and_not_the_fleet() {
        use marion_core::harness::Harness;
        use marion_core::node::{NodeState, ReapState};
        use marion_core::proto::model::NodeSummary;

        fn node(id: &str, parent: Option<&str>) -> NodeSummary {
            NodeSummary {
                spent_usd: None,
                spent_basis: None,
                run: None,
                widened: vec![],
                budget: None,
                changed: None,
                review_of: None,
                review: None,
                agent_id: AgentId(id.into()),
                parent_id: parent.map(|p| AgentId(p.into())),
                name: None,
                agent_type: "codex-impl".into(),
                harness: Harness::Codex,
                harness_version: None,
                depth: 1,
                state: NodeState::Running,
                reap_state: ReapState::Live,
                timeout: marion_core::encoding::Duration::from_secs(60),
                pane: false,
                started_at: None,
                ended_at: None,
                tokens: None,
                attention: None,
                endpoint: None,
                race: None,
                cancel: None,
                workflow: None,
            }
        }
        let fleet = vec![
            node("me", Some("my-parent")),
            node("my-parent", None),
            node("my-sibling", Some("my-parent")),
            node("my-child", Some("me")),
            node("my-grandchild", Some("my-child")),
            node("other-root", None),
            node("other-child", Some("other-root")),
        ];
        let mut got: Vec<String> = descendants_of(&AgentId("me".into()), &fleet)
            .iter()
            .map(|n| n.agent_id.0.clone())
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec!["my-child".to_string(), "my-grandchild".to_string()],
            "§5.4 scopes `list` to the caller's descendants: a grandchild is one, and a sibling, a \
             parent, an unrelated root and the caller itself are not"
        );
        // A caller that delegated nothing gets an empty set rather than the fleet — the case an
        // absent or inverted filter would most obviously get wrong.
        assert!(
            descendants_of(&AgentId("other-child".into()), &fleet).is_empty(),
            "a node with no children sees no nodes"
        );
    }

    /// **A subtree walk terminates even on a journal that names a cycle.**
    ///
    /// A cycle cannot arise from a journal marion wrote — a node's `parent_id` is fixed at its
    /// `SpawnIntent` and never edited — so this asserts a property of the *loop* rather than a
    /// belief about the input. It is worth pinning because the failure mode is not a wrong answer
    /// but a hang: `list` is called on a model's turn, and a bridge spinning here stops reading
    /// every later frame from every caller, which is the same single-threaded-dispatch argument
    /// `courier::Conn::bound` is written for.
    #[test]
    fn a_subtree_walk_terminates_on_a_cycle_rather_than_spinning() {
        use marion_core::harness::Harness;
        use marion_core::node::{NodeState, ReapState};
        use marion_core::proto::model::NodeSummary;

        let cyclic = |id: &str, parent: &str| NodeSummary {
            spent_usd: None,
            spent_basis: None,
            run: None,
            widened: vec![],
            budget: None,
            changed: None,
            review_of: None,

            review: None,
            agent_id: AgentId(id.into()),
            parent_id: Some(AgentId(parent.into())),
            name: None,
            agent_type: "codex-impl".into(),
            harness: Harness::Codex,
            harness_version: None,
            depth: 1,
            state: NodeState::Running,
            reap_state: ReapState::Live,
            timeout: marion_core::encoding::Duration::from_secs(60),
            pane: false,
            started_at: None,
            ended_at: None,
            tokens: None,
            attention: None,
            endpoint: None,
            race: None,
            cancel: None,
            workflow: None,
        };
        // a -> b -> a, with the caller pointing into it.
        let nodes = vec![cyclic("a", "b"), cyclic("b", "a"), cyclic("a", "me")];
        let found = descendants_of(&AgentId("me".into()), &nodes);
        assert!(
            found.len() <= nodes.len(),
            "no node is reported twice, so the walk visited each at most once"
        );
    }

    #[test]
    fn documented_state_precedence_is_resolved_beneath_the_project_hash() {
        let root = std::path::Path::new("/canonical/project");
        let state =
            marion_core::paths::state_dir(Some("/explicit"), Some("/xdg"), Some("/home")).unwrap();
        let project = ProjectDir::new(&state, root);
        assert_eq!(
            project.path().parent(),
            Some(std::path::Path::new("/explicit"))
        );
        assert_eq!(
            project.path().file_name().unwrap().to_string_lossy().len(),
            12
        );
    }

    // ---- the parent ping ----------------------------------------------------------------------

    fn target(task: &str) -> background::WatchTarget {
        background::WatchTarget {
            task_id: TaskId(task.into()),
            agent_id: AgentId("019f-child".into()),
            agent_type: "codex-impl".into(),
            bound: Duration::from_secs(30),
            contract: Some(TaskId(task.into())),
        }
    }

    fn project() -> ProjectDir {
        ProjectDir::new(
            std::path::Path::new("/state"),
            std::path::Path::new("/repo"),
        )
    }

    /// **A delivered contract names its file**, where the courier reads it from, so a parent
    /// whose context lost the result can read the whole record back.
    #[test]
    fn a_delivered_contract_names_the_file_it_was_read_from() {
        let contract = bridge::contract_that_ran(crate::spawn::ChildOutcome {
            narrative: Some("did the work".into()),
            exit_code: Some(0),
            ..Default::default()
        });
        let agent = AgentId("a-1".into());
        let want = project().agent(&agent).contract(&contract.task_id);
        let task = contract.task_id.clone();
        let (text, _) = outcome_text(
            "codex-impl",
            &project(),
            &agent,
            Ok(courier::Delivered::Contract(Box::new(contract))),
        )
        .unwrap();
        let view: serde_json::Value =
            serde_json::from_str(bridge::fenced_contract(&text).unwrap()).unwrap();
        assert_eq!(view["task_id"], serde_json::json!(task.0));
        assert_eq!(
            view[bridge::CONTRACT_FILE_KEY],
            serde_json::json!(want.to_string_lossy())
        );
    }

    /// **A backgrounded child's end is pushed as one well-formed notification** — one line, no
    /// `id`, the method the row names, the same text a `wait` returns, and the three meta facts
    /// the model reads without parsing the document.
    #[test]
    fn a_backgrounded_childs_completion_is_pushed_as_one_well_formed_channel_frame() {
        use marion_harness::spec::Push;
        let contract = bridge::contract_that_ran(crate::spawn::ChildOutcome {
            narrative: Some("did the work".into()),
            exit_code: Some(0),
            ..Default::default()
        });
        let (wait_text, _) = bridge::spawn_text("codex-impl", Ok(contract.clone()));
        let announced = bridge::announcement_of("codex-impl", &Ok(contract.clone()));
        let frame = watch(
            Push::Channel(&marion_harness::claude_code::CHANNEL),
            &target("t-1"),
            &project(),
            || Ok(courier::Delivered::Contract(Box::new(contract))),
        )
        .expect("a terminal outcome is pushed");

        let mut out: Vec<u8> = Vec::new();
        assert!(write_frame(&mut out, &frame));
        let written = String::from_utf8(out).unwrap();
        assert_eq!(
            written.trim_end_matches('\n').lines().count(),
            1,
            "one frame is one line, or a line-framed client splits it: {written:?}"
        );
        let parsed: serde_json::Value = serde_json::from_str(written.trim()).unwrap();
        assert_eq!(parsed, frame);
        assert!(
            frame.get("id").is_none(),
            "a notification answers nothing: {frame}"
        );
        assert_eq!(frame["method"], "notifications/claude/channel");
        let content = frame["params"]["content"].as_str().unwrap();
        assert_eq!(
            content,
            crate::inbox::child_ended_text("codex-impl", false, "t-1", &announced),
            "the push is worded by the inbox's one renderer, as a queued child-ended message is"
        );
        assert!(
            !content.contains(&wait_text) && content.contains("did the work"),
            "the push announces in a few lines and leaves the document to `wait`"
        );
        assert!(
            content.contains("\"t-1\"") && content.contains("`wait`"),
            "and the push names the handle and says a `wait` still resolves it: {content}"
        );
        assert!(
            content.starts_with("The codex-impl child you backgrounded"),
            "the client already names the server, so a leading `marion:` reads doubled: {content}"
        );
        let meta = &frame["params"]["meta"];
        assert_eq!(meta["task_id"], "t-1");
        assert_eq!(meta["agent_type"], "codex-impl");
        assert_eq!(meta["status"], "completed");
    }

    /// A child that ran and did not finish `Ok` is pushed with its status word, not "completed".
    #[test]
    fn a_failed_childs_push_says_so_in_its_meta() {
        use marion_harness::spec::Push;
        let contract = bridge::contract_that_ran(crate::spawn::ChildOutcome {
            exit_code: Some(1),
            ..Default::default()
        });
        let frame = watch(Push::McpLog, &target("t-2"), &project(), || {
            Ok(courier::Delivered::Contract(Box::new(contract)))
        })
        .unwrap();
        assert_eq!(frame["method"], "notifications/message");
        assert_ne!(frame["params"]["data"]["meta"]["status"], "completed");
        let aborted = watch(Push::McpLog, &target("t-3"), &project(), || {
            Err(SpawnError::NodeAborted("gone".into()))
        })
        .unwrap();
        assert_eq!(aborted["params"]["data"]["meta"]["status"], "failed");
    }

    /// **An expired watch pushes nothing**, and neither does one that learnt nothing about the
    /// node: a child still running will be found by `wait`, and a supervisor that could not be
    /// reached is not news about the child.
    #[test]
    fn an_expired_watch_pushes_nothing() {
        use marion_harness::spec::Push;
        assert!(
            watch(
                Push::Channel(&marion_harness::claude_code::CHANNEL),
                &target("t-1"),
                &project(),
                || Ok(courier::Delivered::StillRunning)
            )
            .is_none()
        );
        assert!(
            watch(
                Push::Channel(&marion_harness::claude_code::CHANNEL),
                &target("t-1"),
                &project(),
                || Err(SpawnError::SupervisorUnreachable {
                    socket: "/nowhere".into(),
                    why: "refused".into(),
                })
            )
            .is_none()
        );
        assert!(
            watch(Push::None, &target("t-1"), &project(), || panic!(
                "a bridge that pushes nothing does not even ask"
            ))
            .is_none(),
            "Push::None never dials"
        );
    }

    /// **The push strategy is read off the declared agent type, never guessed from the client.**
    /// A node's bridge knows its harness from the declaration marion wrote; a top-level bridge
    /// knows only what the client called itself in `initialize`, and an unknown client gets the
    /// protocol's own logging notification rather than a channel it never offered to read.
    #[test]
    fn a_push_strategy_is_read_off_the_declared_agent_type_and_not_guessed() {
        use marion_harness::spec::Push;
        let builtins = marion_core::agent_type::AgentTypes::builtins_only();
        assert_eq!(
            push_for_node(&builtins, Some("claude")),
            Push::Channel(&marion_harness::claude_code::CHANNEL)
        );
        assert_eq!(push_for_node(&builtins, Some("codex-impl")), Push::McpLog);
        assert_eq!(push_for_node(&builtins, Some("acp:opencode")), Push::None);
        assert_eq!(push_for_node(&builtins, Some("no-such-type")), Push::None);
        assert_eq!(push_for_node(&builtins, Some("")), Push::None);
        assert_eq!(push_for_node(&builtins, None), Push::None);
        assert_eq!(
            push_for_client(Some("claude-code")),
            Push::Channel(&marion_harness::claude_code::CHANNEL)
        );
        assert_eq!(push_for_client(Some("codex-mcp-client")), Push::McpLog);
        assert_eq!(push_for_client(None), Push::McpLog);
    }

    /// **A `.marion/agents.toml` row pushes as the harness row it is backed by.** The bridge
    /// resolves a node's declared type through the same table `spawn` and `tools/list` do; a user
    /// type resolved against the built-ins alone would read as unknown and its parent would never
    /// hear that the child ended.
    #[test]
    fn a_user_agent_type_pushes_as_the_harness_row_it_names() {
        use marion_harness::spec::Push;
        let types = marion_core::agent_type::AgentTypes::parse(
            "[[agent]]\nname = \"reviewer\"\nharness = \"claude-code\"\ndescription = \"reviews\"\n",
        )
        .expect("a well-formed row parses");
        assert_eq!(
            push_for_node(&types, Some("reviewer")),
            push_for_node(&types, Some("claude")),
        );
        assert_eq!(
            push_for_node(&types, Some("reviewer")),
            Push::Channel(&marion_harness::claude_code::CHANNEL)
        );
        assert_eq!(
            push_for_node(
                &marion_core::agent_type::AgentTypes::builtins_only(),
                Some("reviewer")
            ),
            Push::None,
            "a tree without the row does not know the type"
        );
    }

    /// **The bridge reads its token only from its 0600 file.** The file the declaration or the
    /// harness's environment names is read and trimmed; an unreadable file is a refusal naming it,
    /// an empty one is no token, and no file named is no token — which [`identity_from`] refuses.
    #[test]
    fn the_bridge_reads_its_token_only_from_the_file_it_is_pointed_at() {
        let dir = marion_testsupport::scratch("bridge-token-file");
        let file = dir.join(marion_harness::mcp_bridge::NODE_TOKEN_FILE);
        std::fs::write(&file, "tok-from-file\n").unwrap();
        let path = || Some(file.to_string_lossy().into_owned());
        assert_eq!(
            token_from(path()).unwrap().as_deref(),
            Some("tok-from-file")
        );
        assert_eq!(token_from(None).unwrap(), None);
        std::fs::write(&file, "  \n").unwrap();
        assert_eq!(token_from(path()).unwrap(), None);
        let gone = dir.join("gone").to_string_lossy().into_owned();
        let e = token_from(Some(gone.clone())).unwrap_err();
        assert!(e.contains(&gone) && e.contains(NODE_TOKEN_FILE_ENV), "{e}");
    }

    /// **A token path that is not a small regular file is refused, never followed or read
    /// unbounded**: a link (even to a real token), a FIFO (which must not hold the open), and a
    /// file past the cap.
    #[test]
    fn a_token_path_that_is_not_a_small_regular_file_is_refused() {
        let dir = marion_testsupport::scratch("bridge-token-shape");
        let real = dir.join("real");
        std::fs::write(&real, "tok").unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let fifo = dir.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let big = dir.join("big");
        std::fs::write(&big, "x".repeat(NODE_TOKEN_CAP as usize + 1)).unwrap();
        for path in [&link, &fifo, &big] {
            let p = path.to_string_lossy().into_owned();
            let e = token_from(Some(p.clone())).expect_err(&p);
            assert!(e.contains(&p) && e.contains(NODE_TOKEN_FILE_ENV), "{e}");
        }
        assert_eq!(
            token_from(Some(real.to_string_lossy().into_owned()))
                .unwrap()
                .as_deref(),
            Some("tok")
        );
    }
}

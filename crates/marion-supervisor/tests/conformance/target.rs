//! **What the battery runs against: every row marion has**, and each launch compiled the way a
//! marion spawn compiles it.
//!
//! The target list is `adapter::every()` — the built-ins, then each row loaded from a file — with
//! the ACP row expanded over `acp::AGENTS` exactly as `marion doctor` expands it, so a new row, or a
//! new ACP refinement, is in the battery the day it lands and nothing here names it. Each target's
//! agent type is the built-in marion would spawn for that harness (the plain implementer), or for a
//! row from a file the type an agent-types file naming it gets by default; each launch goes through
//! `run::child_launch_spec` → `launch_documents` → `compile` → `session_declaration`, the one
//! derivation a real child takes; the battery adds nothing to the launch but the provider URL.

use std::path::{Path, PathBuf};

use marion_core::agent_type::{AgentType, builtin, builtin_names};
use marion_core::contract::Isolation;
use marion_core::harness::Harness;
use marion_core::paths::ProjectDir;
use marion_harness::adapter::{every, harness_spec};
use marion_harness::invocation::Invocation;
use marion_harness::spec::HarnessSpec;
use marion_harness::{Auth, HarnessAdapter, SpawnCtx, acp, adapter_for_type};
use marion_supervisor::duplex::{Dialect, LaunchPath, launch_path};
use marion_supervisor::run::{Env, SpawnRequest, child_launch_spec, child_prompt};
use serde_json::Value;

pub struct Target {
    /// `claude-code`, `opencode`, …, `acp:opencode` — the matrix row's name.
    pub selector: String,
    pub agent_type: AgentType,
    pub adapter: Box<dyn HarnessAdapter + Send + Sync>,
    pub spec: &'static HarnessSpec,
    pub path: LaunchPath,
}

impl Target {
    /// marion's `report` as this target's model spells it.
    pub fn report_name(&self) -> String {
        self.adapter.marion_tool_name("report")
    }

    /// The program the row launches: its own, or the ACP agent's first argv word.
    pub fn program(&self) -> Option<String> {
        match self.acp_agent() {
            Some(a) => a.argv.first().map(|s| s.to_string()),
            None => self.spec.program.map(str::to_string),
        }
    }

    pub fn acp_agent(&self) -> Option<acp::Agent> {
        self.agent_type.acp_agent.as_deref().and_then(acp::agent)
    }

    /// The releases the row is verified on: an ACP agent's own ([`acp::Release::verified`]), else
    /// the row's list.
    pub fn verified(&self) -> Vec<&'static str> {
        match self.acp_agent() {
            Some(a) => a.release.verified(),
            None => self.spec.verified.to_vec(),
        }
    }

    /// The program whose file an admission record names: an ACP agent's release program (its
    /// twin row's, or its own), `None` for a pinned one, which has no file to admit; else the
    /// row's own.
    pub fn release_program(&self) -> Option<String> {
        match self.acp_agent().map(|a| a.release) {
            Some(acp::Release::Row(h)) => harness_spec(h).program.map(str::to_string),
            Some(acp::Release::Handshake { program, .. }) => Some(program.to_string()),
            Some(acp::Release::Pinned(_)) => None,
            None => self.spec.program.map(str::to_string),
        }
    }
}

/// Every row, as `(selector, target or the reason none could be built)`.
pub fn all() -> Vec<(String, Result<Target, String>)> {
    let mut out = Vec::new();
    for h in every() {
        if h == Harness::Acp {
            for a in acp::AGENTS {
                let selector = format!("acp:{}", a.id);
                out.push((selector.clone(), build(selector, h, acp_type(a.id))));
            }
        } else {
            let selector = h.as_str().to_string();
            out.push((selector.clone(), build(selector, h, plain_type(h))));
        }
    }
    out
}

/// The model name marion's canned plumbing carries (`agent_type::GOOSE_DEFAULT_MODEL` and its
/// siblings); the canned endpoint answers any name.
const CANNED_MODEL: &str = "marion-canned";

/// The built-in marion spawns for a harness when asked for it by name: the first built-in on that
/// harness that is not an orchestrator. A row from a file has no built-in, and gets the type a
/// `[[agent]]` naming only its harness would.
fn plain_type(h: Harness) -> Option<AgentType> {
    if !h.is_builtin() {
        return Some(AgentType {
            // Every probe runs against marion's canned endpoint, which ignores the name: the one
            // every canned built-in carries, for a row that must name a model.
            model: Some(CANNED_MODEL.into()),
            ..AgentType::defaults(h.as_str(), "A harness row loaded from a file.", h)
        });
    }
    builtin_names()
        .iter()
        .filter(|n| !n.ends_with("-orchestrator"))
        .filter_map(|n| builtin(n))
        .find(|t| t.harness == h && t.acp_agent.is_none())
}

/// A built-in bound to this ACP agent, or the open-ended `acp:<id>` type every agent has.
fn acp_type(id: &str) -> Option<AgentType> {
    builtin_names()
        .iter()
        .filter_map(|n| builtin(n))
        .find(|t| t.harness == Harness::Acp && t.acp_agent.as_deref() == Some(id))
        .or_else(|| builtin(&format!("acp:{id}")))
}

/// A row's target is the lane marion drives a headless node of it on for the installed release
/// (`run::on_headless_lane`): opencode 2.x is judged on `opencode acp`, under the row's own name, so
/// its record is the one a launch of `opencode` is held to.
fn build(selector: String, h: Harness, ty: Option<AgentType>) -> Result<Target, String> {
    let agent_type = ty.ok_or_else(|| format!("no built-in agent type runs on {h}"))?;
    let agent_type = marion_supervisor::run::on_headless_lane(agent_type);
    let h = agent_type.harness;
    let adapter = adapter_for_type(h, agent_type.acp_agent.as_deref())
        .map_err(|e| format!("adapter: {e}"))?;
    let path = launch_path(&adapter.surfaces())
        .ok_or_else(|| format!("{h} declares no surface marion drives a node over"))?;
    Ok(Target {
        selector,
        agent_type,
        adapter,
        spec: harness_spec(h),
        path,
    })
}

/// One probe's world: a scratch tree with a repo, a state dir and the node's config dir.
pub struct World {
    pub root: PathBuf,
    pub repo: PathBuf,
    pub state: PathBuf,
    pub config: PathBuf,
}

impl World {
    pub fn new(root: &Path, name: &str) -> Self {
        let root = root.join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("probe world");
        let repo = marion_testsupport::fixture_repo(&root);
        let state = root.join("state");
        std::fs::create_dir_all(&state).expect("state dir");
        let config = root.join("node");
        std::fs::create_dir_all(&config).expect("config dir");
        Self {
            root,
            repo,
            state,
            config,
        }
    }
}

/// The real bridge, as every marion spawn declares it.
pub fn bridge() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_marion-supervisor"))
}

/// A launch as marion compiles it, and what the probe needs to drive it.
pub struct Launch {
    pub inv: Invocation,
    /// The documents the adapter decided on, already written.
    pub files: Vec<PathBuf>,
    /// ACP's `session/new` (or `session/load`), with marion's declaration in it.
    pub session: Option<Value>,
    /// The file marion's bridge writes once MCP is up (the duplex gate), where the path has one.
    pub ready_file: Option<PathBuf>,
    /// The row's JSON-RPC thread vocabulary, on an app-server row (`session` is then its opening).
    pub rpc: Option<&'static marion_harness::rpc_channel::RpcChannel>,
    /// What the typed pipe pair speaks, on a duplex row: stream-json or the row's JSONL channel.
    pub dialect: Dialect,
}

/// What a probe may change in a launch before it is compiled.
#[derive(Default)]
pub struct Knobs {
    pub resume: Option<String>,
    /// The bridge program declared to the harness, in place of the real one (the readiness probe's
    /// slow bridge).
    pub bridge: Option<PathBuf>,
    /// Compile the row's pane shape (a TUI opened at its composer) instead of the headless one.
    pub pane: bool,
    /// Take argv from the **live** launch (`Auth::Inherited`) in a repository the operator has
    /// (`Some(true)`) or has not trusted, and keep everything else — environment, config home,
    /// documents — the canned launch's: the repository rules a live node carries, run on the
    /// canned provider and nobody's login.
    pub live: Option<bool>,
}

pub fn compile(
    t: &Target,
    w: &World,
    base_url: &str,
    prompt: &str,
    knobs: &Knobs,
) -> Result<Launch, String> {
    compile_as(t, w, Auth::Canned, Some(base_url), prompt, knobs)
}

/// **A launch for the probes that need no model** (the version, the help, the handshake), where
/// the row has no canned one: the launch marion compiles on the operator's own login, run with
/// none of it — every login variable withheld, `HOME` and the XDG directories under the probe's
/// scratch tree, the row's no-self-update switch as that launch carries it. No model request can
/// leave it: no probe that uses it sends a prompt.
pub fn scratch(t: &Target, w: &World) -> Result<Launch, String> {
    let mut launch = compile_as(t, w, Auth::Inherited, None, "", &Knobs::default())?;
    let home = w.root.join("home");
    let homes = marion_harness::acp_probe::scratch_homes(&home)
        .map_err(|e| format!("{}: {e}", home.display()))?;
    launch
        .inv
        .env
        .retain(|(k, _)| !homes.iter().any(|(h, _)| h == k));
    launch.inv.env.extend(homes);
    launch
        .inv
        .env_remove
        .extend(marion_harness::acp_probe::credential_removals());
    Ok(launch)
}

fn compile_as(
    t: &Target,
    w: &World,
    auth: Auth,
    base_url: Option<&str>,
    prompt: &str,
    knobs: &Knobs,
) -> Result<Launch, String> {
    let bridge = knobs.bridge.clone().unwrap_or_else(bridge);
    let env = Env {
        os_sandbox: true,
        project_dir: ProjectDir::new(&w.state, &w.repo),
        state: w.state.clone(),
        project_root: w.repo.clone(),
        bridge: bridge.clone(),
        base_url: base_url.map(str::to_string),
        auth,
    };
    let req = SpawnRequest {
        report_schema: None,
        budget: None,
        review: None,
        agent_type: t.agent_type.name.clone(),
        prompt: child_prompt(&t.agent_type, prompt, Isolation::SharedCwd, None),
        repo: w.repo.clone(),
        acceptance_criteria: vec![],
        verification: vec![],
        writable_scope: vec!["**".into()],
        timeout_secs: 120,
        model: None,
        isolation: Isolation::SharedCwd,
        allow_concurrent_writes: true,
        resume: None,
        // A canned launch runs on no profile (`profiles::Launch::resolve` refuses every
        // non-inherited auth).
        profile: None,
        race: None,
        read_only: false,
        workflow: None,
        run: None,
        base: None,
        base_ref: None,
    };
    let mut spec = child_launch_spec(
        &env,
        &req,
        &t.agent_type,
        t.adapter.as_ref(),
        if knobs.pane {
            LaunchPath::Terminal
        } else {
            t.path
        },
        // A child of a root, the one depth every probe drives.
        1,
        &w.repo,
        &w.config,
    );
    spec.resume = knobs.resume.clone();
    if knobs.pane {
        // A pane opens at its composer; the probe types the prompt itself.
        spec.prompt = String::new();
    }
    // The duplex gate's marker. A pane gets one too: an adapter whose headless prompt is written
    // after launch refuses to declare its bridge without it, and on a pane nobody waits on it.
    let ready_file =
        (knobs.pane || matches!(t.path, LaunchPath::Duplex)).then(|| w.config.join("mcp-ready"));
    if let Some(f) = &ready_file {
        let _ = std::fs::remove_file(f);
    }
    let ctx = SpawnCtx {
        agent_id: marion_core::contract::AgentId("conformance-node".into()),
        agent_type: t.agent_type.name.clone(),
        depth: 1,
        node_token: None,
        ready_file: ready_file.clone(),
        repo: w.repo.clone(),
        state_dir: w.state.clone(),
        bridge,
        bridge_args: vec!["mcp".into()],
    };
    // Every document a real spawn writes, the overlay's seeds included (claude's onboarding).
    let files = t
        .adapter
        .launch_documents(&spec, &ctx)
        .map_err(|e| format!("launch_documents: {e}"))?;
    let mut written = Vec::new();
    for (path, body) in files {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(&path, body).map_err(|e| format!("{}: {e}", path.display()))?;
        written.push(path);
    }
    let shape = |spec: &marion_harness::adapter::LaunchSpec| {
        if knobs.pane {
            t.adapter.compile_pane(spec, &ctx)
        } else {
            t.adapter.compile(spec, &ctx)
        }
        .map_err(|e| format!("compile: {e}"))
    };
    let mut inv = shape(&spec)?;
    if let Some(trusted) = knobs.live {
        let mut live = spec.clone();
        live.auth = Auth::Inherited;
        live.extra.repo_trusted = trusted;
        inv.args = shape(&live)?.args;
    }
    let session = t
        .adapter
        .session_declaration(&spec, &ctx)
        .map_err(|e| format!("session_declaration: {e}"))?;
    t.adapter
        .mcp_route(&spec)
        .verify(&written, &inv, session.as_ref())
        .map_err(|e| format!("the compiled launch does not carry marion's declaration: {e}"))?;
    Ok(Launch {
        inv,
        files: written,
        session,
        ready_file,
        rpc: t.adapter.spec().surfaces.rpc(),
        dialect: Dialect::of(t.adapter.spec()),
    })
}

/// **A probe's launch writes every document a real spawn writes** (`launch_documents`, not only
/// `config_files`): claude's pane opened on the theme picker in the battery alone, because the
/// onboarding seed a canned launch writes was never on disk.
#[test]
fn a_probes_launch_writes_every_document_a_real_spawn_writes() {
    let scratch = marion_testsupport::scratch("conformance-launch-documents");
    let mut checked = 0;
    for (selector, built) in all() {
        let Ok(t) = built else { continue };
        if t.spec.overlay_documents.is_empty() {
            continue;
        }
        let w = World::new(&scratch, &selector.replace(':', "-"));
        let knobs = Knobs {
            pane: t.spec.pane.is_some(),
            ..Knobs::default()
        };
        compile(&t, &w, "http://127.0.0.1:9", "", &knobs)
            .unwrap_or_else(|e| panic!("{selector}: {e}"));
        for (rel, body) in t.spec.overlay_documents {
            let path = w.config.join(rel);
            assert_eq!(
                std::fs::read_to_string(&path).ok().as_deref(),
                Some(*body),
                "{selector}: {} is written before the harness starts",
                path.display()
            );
        }
        checked += 1;
    }
    assert!(checked > 0, "some row carries an overlay document");
}

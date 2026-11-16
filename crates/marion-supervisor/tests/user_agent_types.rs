//! **A user-defined agent type runs a real child, end to end, at zero cost.**
//!
//! `harness_matrix.rs` proves every built-in row; this file proves the one row that is not
//! built in: a `[[agent]]` in the tree's `.marion/agents.toml`, resolved by `run_spawn` from the
//! tree the spawn is against. One cell, on codex, because codex is the harness whose headless
//! surface carries the prompt on argv — so the provider's request log is a direct witness of the
//! prompt the child was actually given, prefix included.
//!
//! Three cases, one file:
//! 1. the row resolves: the contract names the harness the row declared, the journal's
//!    `SpawnIntent` names the row's own name, and the provider saw the prompt;
//! 2. the file is gone: the same name is an unknown type, refused before anything is journaled;
//! 3. the row grants a tool its harness has none of: the launch is refused by name, before any
//!    process, and both the error and the journal's `SpawnAborted` say which tool on which harness.
//!
//! The first case drives a REAL `codex` and skips loudly by name on a runner that declared it has
//! no harness binaries ([`marion_testsupport::harness_available`]); the other two need no binary
//! and never skip — the third is refused at `compile`, which runs before any process.

use std::path::PathBuf;

use marion_core::contract::{ExitStatus, Isolation, TaskContract, TaskId};
use marion_core::harness::Harness;
use marion_core::paths::ProjectDir;
use marion_provider::{CannedServer, Config, Script};
use marion_supervisor::run::{AGENT_TYPES_FILE, Caller, SpawnRequest, run_spawn};
use marion_supervisor::spawn::SpawnError;
use marion_testsupport::{
    carries, fixture_repo, git, harness_available, kill_hard, scratch, survivors,
};

mod common;

use common::canned::canned_env;

const CHILD_TIMEOUT_SECS: u64 = 60;
const NARRATIVE: &str = "Reviewed the tree and reported back.";
const PROMPT: &str = "Review src/keep.txt and report back through marion.";
const PREFIX: &str = "You are a code reviewer. Do not modify files.\n\n";

const AGENTS_TOML: &str = r#"
[[agent]]
name = "reviewer"
harness = "codex"
model = "gpt-5.6-sol"
description = "Reviews a diff and reports findings; never edits."
prompt_prefix = "You are a code reviewer. Do not modify files.\n\n"
"#;

/// A fixture repo whose tree root carries a committed `.marion/agents.toml` defining `reviewer`.
///
/// The row states a `model` for the same reason the matrix's codex cell asks for one: `codex exec`
/// records none (the contract's `child.model` is `None` regardless), but codex 0.153.4 under its
/// *default* model took a code-mode first turn that raced the bridge's tool registration and
/// ended `unsupported call` three runs in four. An explicit model is the measured stable path,
/// and here it is also the witness that a row's `model` reaches the launch.
fn repo_with_reviewer(root: &std::path::Path) -> PathBuf {
    let data = trust_store_home();
    let repo = fixture_repo(root);
    let file = repo.join(AGENT_TYPES_FILE);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, AGENTS_TOML).unwrap();
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &[
            "-c",
            "user.email=marion@example.invalid",
            "-c",
            "user.name=marion",
            "commit",
            "-qm",
            "agent types",
        ],
    );
    // The row's `prompt_prefix` widens what its node is told, so the file runs only once trusted:
    // the operator's `marion trust allow`, into this binary's own store.
    marion_supervisor::trust::run(
        &["allow".into()],
        &repo,
        data.join("marion")
            .join(marion_supervisor::trust::STORE_FILE),
        &mut Vec::new(),
    )
    .expect("the reviewer row is allowed");
    repo
}

/// This binary's trust store root, set as `XDG_DATA_HOME` exactly once and before any test reads
/// the environment: every test calls this first, so the one write happens-before every read.
fn trust_store_home() -> PathBuf {
    static HOME: std::sync::OnceLock<marion_testsupport::Scratch> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let data = scratch("user-types-trust-data");
        // SAFETY: inside the `OnceLock` every test enters before touching the environment, so no
        // other thread of this binary reads it concurrently.
        // An exported `MARION_STATE_DIR` would hold the store instead (`trust::store_path_from`).
        unsafe {
            std::env::set_var("XDG_DATA_HOME", data.to_path_buf());
            std::env::remove_var("MARION_STATE_DIR");
        }
        data
    })
    .to_path_buf()
}

fn request(repo: &std::path::Path) -> SpawnRequest {
    SpawnRequest {
        report_schema: None,
        budget: None,
        review: None,
        agent_type: "reviewer".into(),
        prompt: PROMPT.into(),
        repo: repo.to_path_buf(),
        acceptance_criteria: vec!["a report arrived".into()],
        writable_scope: vec!["src/**".into()],
        timeout_secs: CHILD_TIMEOUT_SECS,
        // `None`: the row's own `model` is the default, exactly as a built-in's would be.
        model: None,
        isolation: Isolation::Worktree,
        allow_concurrent_writes: false,
        resume: None,
        verification: vec![],
        profile: None,
        race: None,
        read_only: false,
        workflow: None,
        run: None,
        base: None,
        base_ref: None,
    }
}

fn root_caller() -> Caller {
    Caller::root(
        "root",
        marion_core::agent_type::builtin("claude").expect("the root type resolves"),
    )
}

/// The one `SpawnIntent` the project's journal holds, as (agent_type, harness).
fn journaled_intents(project: &ProjectDir) -> Vec<(String, Harness)> {
    let bytes = std::fs::read(project.journal()).unwrap_or_default();
    marion_core::registry::replay(&bytes)
        .nodes()
        .iter()
        .filter_map(|n| n.intent.as_ref())
        .map(|i| (i.agent_type.clone(), i.harness))
        .collect()
}

#[test]
fn a_user_defined_reviewer_runs_on_codex_and_is_journaled_under_its_own_name() {
    trust_store_home();
    if !harness_available("codex") {
        return;
    }
    let root = scratch("user-types-reviewer");
    let repo = repo_with_reviewer(&root);
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: root.join("provider-requests.jsonl"),
        script: Script {
            child_narrative: NARRATIVE.into(),
            ..Script::default()
        },
    })
    .expect("the canned provider binds");
    let env = canned_env(&state, &repo, Some(server.base_url()));

    let contract = run_spawn(
        &env,
        &request(&repo),
        &TaskId("reviewer".into()),
        &root_caller(),
    )
    .map_err(|e| e.to_string());
    let requests = server.requests().unwrap_or_default();
    let intents = journaled_intents(&env.project_dir);

    drop(server);
    let leaked = survivors(&root.to_string_lossy());
    for (pid, _) in &leaked {
        kill_hard(*pid);
    }
    assert!(leaked.is_empty(), "processes outlived the run: {leaked:?}");

    let contract: TaskContract = contract.unwrap_or_else(|e| panic!("run_spawn failed: {e}"));
    assert_eq!(
        contract.child.harness,
        Harness::Codex,
        "the contract names the harness the row declared"
    );
    let comp = contract
        .completion
        .as_ref()
        .expect("a finished run has a completion");
    assert_eq!(
        comp.status,
        ExitStatus::Ok,
        "exit: {}",
        comp.exit.description
    );
    assert_eq!(
        intents,
        vec![("reviewer".to_string(), Harness::Codex)],
        "the journal names the row's own name, so a resume re-resolves the same row"
    );
    let prefixed = format!("{PREFIX}{PROMPT}");
    assert!(
        requests.iter().any(|r| carries(r, &prefixed)),
        "the provider saw the prompt the child was given, prefix first; requests: {}",
        requests.len()
    );
    assert_eq!(
        contract.instructions.value,
        format!(
            "{prefixed}\n\n{} {}",
            marion_supervisor::bridge::REPORT_INSTRUCTION,
            marion_supervisor::bridge::WORKTREE_COMMIT_INSTRUCTION
        ),
        "and the contract records that prompt, with marion's report instruction last, not the \
         request's"
    );
}

#[test]
fn a_reviewer_whose_file_is_gone_is_an_unknown_type_and_nothing_is_journaled() {
    trust_store_home();
    let root = scratch("user-types-gone");
    let repo = repo_with_reviewer(&root);
    std::fs::remove_file(repo.join(AGENT_TYPES_FILE)).unwrap();
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let env = canned_env(&state, &repo, Some("http://127.0.0.1:9/v1".into()));

    let err = run_spawn(
        &env,
        &request(&repo),
        &TaskId("gone".into()),
        &root_caller(),
    )
    .expect_err("no file defines `reviewer`");
    assert!(
        matches!(&err, SpawnError::UnknownAgentType(t) if t == "reviewer"),
        "{err:?}"
    );
    assert!(journaled_intents(&env.project_dir).is_empty());
    assert!(
        !env.project_dir.journal().exists(),
        "nothing was journaled: the refusal precedes the intent"
    );
}

/// **A row that promises a tool its harness cannot provide is refused by name, and the name
/// survives to every reader.** goose has no `read` tool: its row maps none, and its read-only
/// switch is its tool list, so a read-only launch cannot answer `read` either (asserted below off
/// the row, so this stays a pair that is genuinely unmappable). A spawn on such a row must fail
/// *before any process exists* with a sentence that names the tool and the harness — in the error
/// the parent's `spawn` reads, and in the journal's `SpawnAborted` beside the intent. Before this,
/// the journal carried only the generic "marion left the spawn path" reason, and the supervisor's
/// `agent/spawn` answer carried nothing at all.
///
/// It was written on codex `read`, which a read-only codex node now answers with its process-wide
/// read-only switch, so that launch went ahead: against the dead canned endpoint below, codex
/// retried until the node's 60 s bound killed it. The bound here is short, so a pair that starts
/// mapping fails this test in seconds rather than a minute.
#[test]
fn a_row_granting_a_tool_its_harness_lacks_is_refused_by_name_before_any_process() {
    let row = marion_harness::adapter::harness_spec(Harness::Goose);
    assert!(
        !row.tool_names
            .iter()
            .any(|(verb, _)| *verb == marion_core::agent_type::TOOL_READ)
            && !row.read_only.satisfies_read(),
        "goose answers `read` now: pick another unmappable pair"
    );
    trust_store_home();
    let root = scratch("user-types-no-read-tool");
    let repo = repo_with_reviewer(&root);
    std::fs::write(
        repo.join(AGENT_TYPES_FILE),
        "[[agent]]\nname = \"reviewer\"\nharness = \"goose\"\nmodel = \"m\"\ndescription = \"r\"\n\
         tools = [\"read\"]\n",
    )
    .unwrap();
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let env = canned_env(&state, &repo, Some("http://127.0.0.1:9/v1".into()));

    let err = run_spawn(
        &env,
        &SpawnRequest {
            timeout_secs: 5,
            ..request(&repo)
        },
        &TaskId("no-read".into()),
        &root_caller(),
    )
    .expect_err("goose has no `read` tool, so the launch is refused");
    let msg = err.to_string();
    assert!(
        msg.contains("`read`") && msg.contains("goose"),
        "the refusal names the tool and the harness: {msg}"
    );

    let bytes = std::fs::read(env.project_dir.journal()).expect("the intent was journaled");
    let replay = marion_core::registry::replay(&bytes);
    let nodes = replay.nodes();
    assert_eq!(nodes.len(), 1, "one node, the refused one: {nodes:?}");
    let node = &nodes[0];
    assert_eq!(
        node.intent.as_ref().map(|i| i.agent_type.as_str()),
        Some("reviewer")
    );
    assert!(
        !node.spawn_confirmed && node.pid.is_none(),
        "nothing was journaled as Spawned: {node:?}"
    );
    let reason = node
        .spawn_aborted
        .as_deref()
        .expect("the intent is resolved by a SpawnAborted beside it");
    assert!(
        reason.contains("`read`") && reason.contains("goose"),
        "the journal's refusal carries the adapter's own sentence: {reason}"
    );
}

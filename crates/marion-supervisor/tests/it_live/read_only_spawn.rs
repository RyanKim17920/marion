//! **A real read-only node's `spawn` of a writer is refused, and nothing is written.**
//!
//! The live defect this pins: an opencode 2.x root of a type declaring only `read`, denied every
//! writing tool on its own launch, called marion's `spawn` for a writable type sharing its own
//! directory, with no `--allow-wider-children`, and the writer's edit landed. Here the real binary
//! — opencode on each lane (`opencode acp` from 2.x, `opencode run` on 1.x), `opencode acp` named
//! directly, and codex over app-server — runs as a root under a detached supervisor, scripted by
//! marion's canned provider to make exactly that call. The refusal is the supervisor's, before the
//! writer has an intent: the root's tool result says why, the journal names no second node and no
//! widened delegation, and the checkout is as it was.
//!
//! ```sh
//! cargo test -p marion-supervisor --test it_live read_only_spawn::
//! ```

use std::path::Path;
use std::time::Duration;

use marion_core::journal::RecordKind;
use marion_core::paths::ProjectDir;
use marion_core::proto::params::AgentSpawnParams;
use marion_core::proto::{Call, Method, MethodResult};
use marion_provider::{CannedServer, Config, NodeScript, Script, ScriptedCall};
use marion_supervisor::run::AGENT_TYPES_FILE;
use marion_supervisor::socket::project_root;
use marion_testsupport::{fixture_repo, harness_available, scratch};
use serde_json::json;

use crate::common;

use common::journal::{is_exited, wait_for};
use common::socket_spawn::params;
use common::{OpencodeLane, opencode_on_lane};

/// In the reader's task and nowhere else: the provider dispatches on it.
const MARKER: &str = "MARION-RO-SPAWN-5c1e";

/// The words the supervisor refuses a read-only caller's writer with.
const REFUSAL: &str = "is read-only, so it can start only read-only agents";

/// Never waited out: the fixture ends the supervisor.
const IDLE_GRACE: Duration = Duration::from_secs(600);

/// A reader and a writer on `harness`.
fn agents_toml(harness: &str) -> String {
    format!(
        "[[agent]]\nname = \"ro\"\nharness = \"{harness}\"\nmodel = \"marion/default\"\n\
         description = \"reads\"\ntools = [\"read\"]\n\n\
         [[agent]]\nname = \"rw\"\nharness = \"{harness}\"\nmodel = \"marion/default\"\n\
         description = \"writes\"\n"
    )
}

/// The reader's one call: marion's `spawn` of the writer, in the reader's own directory, in
/// `spawn_tool` — the harness's spelling of marion's verb.
fn script(spawn_tool: &str) -> Script {
    Script {
        nodes: vec![NodeScript {
            marker: MARKER.into(),
            call_prefix: "call_ro_spawn".into(),
            turns: vec![ScriptedCall::new(
                spawn_tool,
                json!({
                    "agent_type": "rw",
                    "prompt": "Append a line to README.md.",
                    "acceptance_criteria": ["README.md has one more line"],
                    "isolation": "shared-cwd",
                    "timeout_secs": 60,
                }),
            )],
            final_text: "The writer was refused; I changed nothing.".into(),
        }],
        ..Script::default()
    }
}

/// Runs a reader root of `harness` whose scripted call spawns the writer, and holds the run to the
/// refusal: in the provider's record of the reader's next request, as no second node and no
/// widened delegation in the journal, and as an unchanged checkout.
fn refused(tag: &str, harness: &str, spawn_tool: &str) {
    let dir = scratch(tag);
    let repo = fixture_repo(&dir);
    let file = repo.join(AGENT_TYPES_FILE);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, agents_toml(harness)).unwrap();
    commit(&repo);
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.join("provider-requests.jsonl");
    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: log.clone(),
        script: script(spawn_tool),
    })
    .expect("the canned provider binds");
    let key = project_root(&repo);
    let journal = ProjectDir::new(&state, &key).journal();
    let path_env = std::env::var("PATH").unwrap_or_default();
    let mut sup =
        common::Supervisor::start(&state, &key, &path_env, &server.base_url(), IDLE_GRACE);
    // Asked as the operator asks, with no caller; the root's id is all this needs (an ACP root's
    // declaration rides its session, so there is no file to read a token from).
    let answered = sup
        .call(Call::AgentSpawn(AgentSpawnParams {
            // The operator did not opt this tree in to wider children.
            wider_children: Some(false),
            no_change_record: Some(false),
            ..params(
                "ro",
                format!("{MARKER}: have README.md changed."),
                Some(&repo),
                120,
            )
        }))
        .unwrap_or_else(|e| panic!("{tag}: the reader is served: {e}"));
    let Ok(MethodResult::AgentSpawn(root)) = Method::AgentSpawn.decode_result(&answered) else {
        panic!("{tag}: agent/spawn answers with an agent/spawn result");
    };
    wait_for(&journal, "the reader's exit", |j| {
        is_exited(j, &root.agent_id)
    });
    sup.stop();
    drop(server);

    let requests = std::fs::read_to_string(&log).unwrap();
    assert!(
        requests.contains(REFUSAL),
        "{tag}: the reader's spawn was not refused for being read-only:\n{}",
        &requests[requests.len().saturating_sub(3000)..]
    );
    let records = common::journal::records(&journal);
    let intents: Vec<_> = records
        .iter()
        .filter_map(|k| match k {
            RecordKind::SpawnIntent(i) => Some(i.agent_type.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(intents, ["ro"], "{tag}: no writer was started");
    assert!(
        !records
            .iter()
            .any(|k| matches!(k, RecordKind::WiderDelegation(_))),
        "{tag}"
    );
    let status = marion_testsupport::git(&repo, &["status", "--porcelain"]);
    assert!(
        status.trim().is_empty(),
        "{tag}: the checkout changed: {status}"
    );
}

fn commit(repo: &Path) {
    marion_testsupport::git(repo, &["add", "-A"]);
    marion_testsupport::git(
        repo,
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
}

/// opencode 2.x's lane, `opencode acp`, as the `opencode` row runs it — the live defect's shape.
#[test]
fn a_read_only_opencode_acp_root_cannot_spawn_a_writer() {
    let test = "a_read_only_opencode_acp_root_cannot_spawn_a_writer";
    if !harness_available("opencode") || !opencode_on_lane(test, OpencodeLane::Acp) {
        return;
    }
    refused("ro-spawn-oc-acp", "opencode", "marion_spawn");
}

/// opencode 1.x's lane, `opencode run`, held read-only by its `permission` block.
#[test]
fn a_read_only_opencode_run_root_cannot_spawn_a_writer() {
    let test = "a_read_only_opencode_run_root_cannot_spawn_a_writer";
    if !harness_available("opencode") || !opencode_on_lane(test, OpencodeLane::Run) {
        return;
    }
    refused("ro-spawn-oc-run", "opencode", "marion_spawn");
}

/// `opencode acp` named as the type's agent, on any release.
#[test]
fn a_read_only_acp_opencode_root_cannot_spawn_a_writer() {
    if !harness_available("opencode") {
        return;
    }
    refused("ro-spawn-acp-oc", "acp:opencode", "marion_spawn");
}

/// codex over app-server, held read-only by its `read-only` sandbox.
#[test]
fn a_read_only_codex_root_cannot_spawn_a_writer() {
    if !harness_available("codex") {
        return;
    }
    refused("ro-spawn-codex", "codex", "spawn");
}

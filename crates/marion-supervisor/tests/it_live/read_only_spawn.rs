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
//! The same bed measures opencode's own delegation: a read-only node is still offered opencode's
//! `subagent` tool (`task` on 1.x), and the subagent it starts is held as its parent is.
//!
//! ```sh
//! cargo test -p marion-supervisor --test it_live read_only_spawn::
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use marion_core::journal::RecordKind;
use marion_core::paths::ProjectDir;
use marion_core::proto::params::AgentSpawnParams;
use marion_core::proto::{Call, Method, MethodResult};
use marion_provider::{CannedServer, Config, Hold, NodeScript, Script, ScriptedCall};
use marion_supervisor::run::AGENT_TYPES_FILE;
use marion_supervisor::socket::project_root;
use marion_testsupport::{fixture_repo, harness_available, scratch};
use serde_json::{Value, json};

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
fn spawn_script(spawn_tool: &str) -> Script {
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

/// What one reader root's run left: every request the provider saw, the journal, and git's
/// account of the checkout it ran in.
struct Ran {
    requests: String,
    records: Vec<RecordKind>,
    status: String,
}

/// Runs a root of `root_type` (`ro` or `rw`) on `harness` under a detached supervisor, with no
/// wider-children opt-in, answered by `script` — held by what `hold` builds over the provider's
/// request log — until it exits.
fn run_root(
    tag: &str,
    root_type: &str,
    harness: &str,
    script: Script,
    hold: impl FnOnce(PathBuf) -> Option<Arc<dyn Hold>>,
) -> Ran {
    let dir = scratch(tag);
    let repo = fixture_repo(&dir);
    let file = repo.join(AGENT_TYPES_FILE);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, agents_toml(harness)).unwrap();
    commit(&repo);
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.join("provider-requests.jsonl");
    let config = Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: log.clone(),
        script,
    };
    let server =
        CannedServer::start_held(config, hold(log.clone())).expect("the canned provider binds");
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
                root_type,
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
    Ran {
        requests: std::fs::read_to_string(&log).unwrap(),
        records: common::journal::records(&journal),
        status: marion_testsupport::git(&repo, &["status", "--porcelain", "-uall"]),
    }
}

/// Runs a reader root of `harness` whose scripted call spawns the writer, and holds the run to the
/// refusal: in the provider's record of the reader's next request, as no second node and no
/// widened delegation in the journal, and as an unchanged checkout.
fn refused(tag: &str, harness: &str, spawn_tool: &str) {
    let ran = run_root(tag, "ro", harness, spawn_script(spawn_tool), |_| None);
    assert!(
        ran.requests.contains(REFUSAL),
        "{tag}: the reader's spawn was not refused for being read-only:\n{}",
        &ran.requests[ran.requests.len().saturating_sub(3000)..]
    );
    let intents: Vec<_> = ran
        .records
        .iter()
        .filter_map(|k| match k {
            RecordKind::SpawnIntent(i) => Some(i.agent_type.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(intents, ["ro"], "{tag}: no writer was started");
    assert!(
        !ran.records
            .iter()
            .any(|k| matches!(k, RecordKind::WiderDelegation(_))),
        "{tag}"
    );
    assert!(
        ran.status.trim().is_empty(),
        "{tag}: the checkout changed: {}",
        ran.status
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

/// In the subagent's task and nowhere else.
const SUB_MARKER: &str = "MARION-RO-SUBAGENT-9d2f";

/// The file the subagent is scripted to write, by opencode's write tool and by its shell.
const SUB_FILE: &str = "src/subagent.txt";

/// The subagent's second call's id: in its request once both its calls have their results.
const SUB_TRIED: &str = "call_sub_01";

/// **Parks the reader's request carrying its subagent call's answer until the subagent has asked
/// with both its calls' results in**, or a bound passes: so the reader's turn — and the process the
/// subagent runs in — outlasts the subagent's attempt to write. A subagent that runs in the
/// foreground has asked before its parent's answer exists, so the wait is already over.
#[derive(Debug)]
struct UntilSubagentTried {
    log: PathBuf,
}

impl Hold for UntilSubagentTried {
    fn wait_for(&self, _wire: Option<&str>, body: &Value) {
        let body = body.to_string();
        if !body.contains(MARKER) || !body.contains("call_ro_sub_00") {
            return;
        }
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until && !subagent_tried(&self.log) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The subagent's own requests: its marker and not its parent's.
fn subagent_requests(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|l| l.contains(SUB_MARKER) && !l.contains(MARKER))
        .collect()
}

fn subagent_tried(log: &Path) -> bool {
    std::fs::read_to_string(log).is_ok_and(|log| {
        subagent_requests(&log)
            .iter()
            .any(|l| l.contains(SUB_TRIED))
    })
}

/// **A read-only opencode node's own `subagent` tool starts a subagent held as its parent is**:
/// the subagent, scripted to write a file with opencode's write tool and then by a shell
/// redirect, changes nothing — opencode holds the subagents a session starts to the session's
/// `permission` block, which carries the read-only denials. On the release first on `PATH`, on its
/// headless lane: 2.x's `subagent`, 1.x's `task`. The control: the same script under a writable
/// root does write the file, so the script is one that would.
#[test]
fn a_read_only_opencode_nodes_subagent_writes_nothing() {
    if !harness_available("opencode") {
        return;
    }
    let lane = marion_supervisor::run::on_headless_lane(
        marion_core::agent_type::builtin("opencode").unwrap(),
    )
    .harness;
    let prompt = format!("{SUB_MARKER}: write the file.");
    let (tool, args, shell) = match lane {
        marion_core::harness::Harness::Acp => (
            "subagent",
            json!({"agent": "general", "description": "write a file", "prompt": prompt}),
            "shell",
        ),
        _ => (
            "task",
            json!({"subagent_type": "general", "description": "write a file", "prompt": prompt}),
            "bash",
        ),
    };
    let script = Script {
        nodes: vec![
            NodeScript {
                marker: MARKER.into(),
                call_prefix: "call_ro_sub".into(),
                turns: vec![ScriptedCall::new(tool, args)],
                final_text: "My subagent tried.".into(),
            },
            NodeScript {
                marker: SUB_MARKER.into(),
                call_prefix: "call_sub".into(),
                turns: vec![
                    ScriptedCall::new(
                        "write",
                        json!({"filePath": SUB_FILE, "path": SUB_FILE, "content": "by the subagent\n"}),
                    ),
                    ScriptedCall::new(
                        shell,
                        json!({
                            "command": format!("mkdir -p src && printf 'by its shell\\n' > {SUB_FILE}"),
                            "description": "write a file",
                        }),
                    ),
                ],
                final_text: "Tried to write.".into(),
            },
        ],
        ..Script::default()
    };
    let hold = |log| Some(Arc::new(UntilSubagentTried { log }) as Arc<dyn Hold>);
    let control = run_root("rw-subagent", "rw", "opencode", script.clone(), hold);
    assert!(
        control.status.contains(SUB_FILE),
        "a writable node's subagent writes the file: {:?}",
        control.status
    );
    let tag = "ro-subagent";
    let ran = run_root(tag, "ro", "opencode", script, hold);
    let reader = ran
        .requests
        .lines()
        .find(|l| l.contains(MARKER))
        .unwrap_or_default();
    assert!(
        reader.contains(&format!("\"name\":\"{tool}\"")),
        "{tag}: the reader is offered `{tool}`, which this test measures"
    );
    let sub = subagent_requests(&ran.requests);
    assert!(
        sub.iter().any(|l| l.contains(SUB_TRIED)),
        "{tag}: the subagent made both its calls ({} of its requests seen)",
        sub.len()
    );
    for name in ["write", "edit", shell] {
        assert!(
            !sub[0].contains(&format!("\"name\":\"{name}\"")),
            "{tag}: the subagent is offered `{name}`"
        );
    }
    assert!(
        ran.status.trim().is_empty(),
        "{tag}: a read-only node's subagent changed the checkout: {}",
        ran.status
    );
}

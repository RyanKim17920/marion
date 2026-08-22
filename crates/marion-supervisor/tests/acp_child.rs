//! **M5's clause 1: an ACP agent runs as a marion child.**
//!
//! §9's M5 asks for ACP agents that *run as children*, not merely for an adapter that can compile
//! one. Everything under `tests/fixtures/s20..s23` measured the protocol from a probe — S21 drove a
//! turn on a real login, S22 measured three agents' tool spellings, S23 proved a turn runs against
//! a canned provider at $0.00. None of them went through `run_spawn`, and a path reachable only
//! from a probe is the shape this repo has now found seven times: fully tested in isolation and
//! wired to nothing an operator can reach.
//!
//! This is the production path. `run_spawn` derives `LaunchPath::Acp` from the agent type's
//! surfaces, `run_acp_child` drives the session, and marion's bridge is declared over ACP's
//! `session/new` rather than in a configuration document — the one harness where those arrive by
//! different channels.
//!
//! Canned, per S23: `opencode acp` honours the same `$XDG_CONFIG_HOME` document the `run` surface
//! honours, so the child talks to `127.0.0.1` and the suite pays nothing. The other two measured
//! agents are `npx` shims — long-lived stdio children behind a network download that once made a
//! probe return zero frames — so they stay out of the default suite deliberately.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use marion_core::contract::Isolation;
use marion_core::contract::{ExitStatus, TaskContract, TaskId, Workspace};
use marion_core::event::{Event, Lifecycle, Payload};
use marion_core::harness::Harness;
use marion_core::node::NodeState;
use marion_core::paths::ProjectDir;
use marion_provider::script::ROOT_CALL_ID;
use marion_provider::{CannedServer, Config, EditTurn, RootScript, RootTurn, Script};
use marion_supervisor::events::EventReader;
use marion_supervisor::journal::read_path;
use marion_supervisor::run::run_bounded;
use marion_supervisor::run::{Caller, Env, SpawnRequest, run_spawn};
use marion_supervisor::socket::{project_root, read_identity, socket_paths};
use marion_testsupport::{
    Liveness, fixture_repo, kill_hard, liveness, on_path, persisted_contracts, pinned_version,
    scratch, survivors,
};
use serde_json::{Value, json};

unsafe extern "C" {
    fn getuid() -> u32;
}

const CHILD_TIMEOUT_SECS: u64 = 90;
const NARRATIVE: &str = "Edited the worktree over ACP and reported back through marion.";
const RUN_BOUND: Duration = Duration::from_secs(180);
const ROOT_TIMEOUT_SECS: &str = "120";
const ROOT_MARKER: &str = "MARION-SHIPPED-ACP-ROOT-8f11";
const SHIPPED_CHILD_PROMPT: &str =
    "Create the ACP marker file under src/ and report back through marion.";
const SHIPPED_ACCEPTANCE: &str = "the ACP marker file exists under src/";

/// The child creates one file, so `changed_paths` has something git can see that no report can
/// fabricate — §6.7 sources it from a diff of the child's own worktree.
///
/// Written through opencode's **own** `write` tool rather than a `*** Begin Patch` document: the
/// patch form is the Responses wire's, consumed only by `respond_responses`, and opencode speaks
/// chat completions. Scripting the wrong one is not a harmless mismatch — the first run of this
/// test returned `status: Ok` with a narrative claiming the file had been added and
/// `changed_paths: []` beside it, which is the escaped-write signature §11 item 24 exists to catch.
/// Marion was telling the truth there and the *model* was not; the assertion below is on
/// `changed_paths` for exactly that reason.
const CHILD_FILE: &str = "src/marion_acp.txt";
const CHILD_FILE_CONTENT: &str = "marion M5: written by the canned opencode ACP child\n";

fn carries(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(s) => s.contains(needle),
        Value::Array(values) => values.iter().any(|v| carries(v, needle)),
        Value::Object(values) => values.values().any(|v| carries(v, needle)),
        _ => false,
    }
}

fn loopback_addr(base_url: &str) -> SocketAddr {
    base_url
        .strip_prefix("http://")
        .and_then(|s| s.split('/').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("the canned endpoint is a loopback socket: {base_url}"))
}

fn codex_spawn_result(requests: &[Value]) -> String {
    let output = requests
        .iter()
        .rev()
        .filter(|r| r["wire"] == "responses" && carries(&r["body"], ROOT_MARKER))
        .filter_map(|r| r["body"]["input"].as_array())
        .flatten()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == ROOT_CALL_ID)
        .and_then(|item| item["output"].as_str())
        .unwrap_or_else(|| {
            panic!("the real Codex root never replayed the result of its spawn call: {requests:#?}")
        });
    let blocks = output
        .split_once("\nOutput:\n")
        .unwrap_or_else(|| panic!("Codex changed its MCP result frame: {output}"))
        .1;
    let blocks: Value = serde_json::from_str(blocks)
        .unwrap_or_else(|e| panic!("Codex's MCP output is not JSON: {e}: {blocks}"));
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect()
}

fn process_group_members(pgids: &[i32]) -> Vec<(i32, String)> {
    let out = Command::new("ps")
        .args(["-axo", "pid=,pgid=,command="])
        .output()
        .expect("ps is the process-group cleanup witness");
    assert!(
        out.status.success(),
        "ps could not witness process-group cleanup: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields
                .next()
                .and_then(|field| field.parse::<i32>().ok())
                .unwrap_or_else(|| panic!("ps row carries no pid: {line:?}"));
            let pgid = fields
                .next()
                .and_then(|field| field.parse::<i32>().ok())
                .unwrap_or_else(|| panic!("ps row carries no process group: {line:?}"));
            pgids.contains(&pgid).then(|| (pid, line.to_string()))
        })
        .collect()
}

struct ShippedEvidence {
    timed_out: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
    requests: Vec<Value>,
    persisted: Result<Vec<Value>, String>,
    journal: Result<marion_core::registry::Replay, String>,
    child_events: Result<Vec<Event>, String>,
    supervisor_log: bool,
    supervisor_exited: bool,
    socket_left: bool,
    identity_left: bool,
    worktree_left: Option<PathBuf>,
    agent_worktree_link_left: bool,
    recorded_liveness: Vec<(String, i32, Liveness)>,
    process_group_members: Vec<String>,
    leaked: Vec<String>,
    provider_closed: bool,
}

fn shipped_script() -> Script {
    Script {
        root: Some(RootScript {
            marker: ROOT_MARKER.into(),
            turn: RootTurn {
                tool: "spawn".into(),
                args: json!({
                    "agent_type": "acp-opencode",
                    "prompt": SHIPPED_CHILD_PROMPT,
                    "acceptance_criteria": [SHIPPED_ACCEPTANCE],
                    "writable_scope": ["src/**"],
                    "timeout_secs": CHILD_TIMEOUT_SECS,
                }),
                final_text: "The ACP child completed and its contract was received.".into(),
            },
        }),
        child_narrative: NARRATIVE.into(),
        openai_report_tool: "marion_report".into(),
        openai_report_args: json!({ "narrative": NARRATIVE }),
        openai_edit: Some(EditTurn {
            tool: "write".into(),
            args: json!({
                "filePath": CHILD_FILE,
                "content": CHILD_FILE_CONTENT,
            }),
        }),
        ..Script::default()
    }
}

fn drive_shipped_path() -> ShippedEvidence {
    assert!(on_path("codex"), "this acceptance drives real pinned Codex");
    assert!(
        on_path("opencode"),
        "this acceptance drives real pinned OpenCode"
    );

    let dir = scratch("shipped-acp-child");
    let repo = fixture_repo(&dir);
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let key = project_root(&repo);
    let project = ProjectDir::new(&state, &key);
    let paths = socket_paths(&state, &key, unsafe { getuid() });

    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: dir.join("provider-requests.jsonl"),
        script: shipped_script(),
    })
    .expect("the loopback canned provider binds");
    let base_url = server.base_url();
    let provider_addr = loopback_addr(&base_url);
    assert!(
        provider_addr.ip().is_loopback(),
        "canned traffic must remain on loopback: {base_url}"
    );

    let prompt = format!("{ROOT_MARKER}: delegate one ACP child and return its exact contract.");
    let out = run_bounded(
        Command::new(env!("CARGO_BIN_EXE_marion"))
            .args([
                "run",
                "codex",
                "--prompt",
                &prompt,
                "--repo",
                &repo.to_string_lossy(),
                "--state-dir",
                &state.to_string_lossy(),
                "--canned",
                "--base-url",
                &base_url,
                "--timeout",
                ROOT_TIMEOUT_SECS,
            ])
            .current_dir(&*dir)
            .stdin(Stdio::null()),
        RUN_BOUND,
    )
    .expect("the shipped marion command starts");

    let requests = server.requests().unwrap_or_default();
    let walked = persisted_contracts(&state)
        .map_err(|e| format!("{} cannot be walked for contracts: {e}", state.display()));
    let journal = read_path(&project.journal()).map_err(|e| e.to_string());
    let child_agent_id = journal.as_ref().map_err(Clone::clone).and_then(|tree| {
        let roots = tree.roots();
        let root = roots
            .first()
            .ok_or_else(|| "the journal has no root".to_string())?;
        let children = tree.children(&root.agent_id);
        let child = children
            .first()
            .ok_or_else(|| "the journal root has no child".to_string())?;
        Ok(child.agent_id.clone())
    });
    let child_events = child_agent_id
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|child| {
            EventReader::open_path(&project.agent(child).events())
                .map(|(_, events)| events)
                .map_err(|e| e.to_string())
        });
    let journal_text = std::fs::read_to_string(project.journal()).unwrap_or_default();
    let supervisor_log = paths.log().exists();

    let persisted = walked.and_then(|contracts| {
        contracts
            .into_iter()
            .map(|contract| contract.parsed)
            .collect::<Result<Vec<_>, _>>()
    });
    let typed_contract = persisted
        .as_ref()
        .ok()
        .and_then(|values| values.first())
        .and_then(|value| serde_json::from_value::<TaskContract>(value.clone()).ok());
    let worktree_left = typed_contract
        .as_ref()
        .map(|contract| contract.workspace.path().clone())
        .filter(|path| path.exists());
    let agent_worktree_link_left = child_agent_id
        .as_ref()
        .ok()
        .is_some_and(|child| std::fs::symlink_metadata(project.agent(child).worktree()).is_ok());

    let recorded_pids: Vec<(String, i32)> = journal
        .as_ref()
        .map(|tree| {
            tree.nodes()
                .iter()
                .filter_map(|node| {
                    node.pid
                        .map(|pid| (node.agent_type().unwrap_or("unknown").to_string(), pid))
                })
                .collect()
        })
        .unwrap_or_default();
    let supervisor_pid = read_identity(&paths).map(|identity| identity.pid);
    drop(server);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let pids_gone = recorded_pids
            .iter()
            .all(|(_, pid)| liveness(*pid) == Liveness::Gone);
        let supervisor_gone = supervisor_pid.is_none_or(|pid| liveness(pid) == Liveness::Gone);
        if pids_gone
            && supervisor_gone
            && !paths.socket().exists()
            && !paths.identity().exists()
            && survivors(&dir.to_string_lossy()).is_empty()
        {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let recorded_liveness = recorded_pids
        .iter()
        .map(|(label, pid)| (label.clone(), *pid, liveness(*pid)))
        .collect::<Vec<_>>();
    let pgids = recorded_pids
        .iter()
        .map(|(_, pid)| *pid)
        .collect::<Vec<_>>();
    let process_group_members = process_group_members(&pgids);
    let leaked = survivors(&dir.to_string_lossy());
    let socket_left = paths.socket().exists();
    let identity_left = paths.identity().exists();
    let provider_closed =
        TcpStream::connect_timeout(&provider_addr, Duration::from_millis(100)).is_err();

    for (_, pid, state) in &recorded_liveness {
        if *state != Liveness::Gone {
            kill_hard(*pid);
        }
    }
    if let Some(pid) = supervisor_pid
        && liveness(pid) != Liveness::Gone
    {
        kill_hard(pid);
    }
    for (pid, _) in &leaked {
        kill_hard(*pid);
    }
    for (pid, _) in &process_group_members {
        kill_hard(*pid);
    }

    ShippedEvidence {
        timed_out: out.timed_out,
        code: out.code,
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        requests,
        persisted,
        journal,
        child_events,
        supervisor_log,
        supervisor_exited: journal_text.contains("\"SupervisorExited\""),
        socket_left,
        identity_left,
        worktree_left,
        agent_worktree_link_left,
        recorded_liveness,
        process_group_members: process_group_members
            .into_iter()
            .map(|(_, line)| line)
            .collect(),
        leaked: leaked.into_iter().map(|(_, line)| line).collect(),
        provider_closed,
    }
}

struct Fixture {
    repo: PathBuf,
    env: Env,
    /// Held, not dropped: dropping the server closes the port the child talks to.
    _server: CannedServer,
}

fn fixture(root: &Path) -> Fixture {
    let repo = fixture_repo(root);
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();

    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: root.join("provider-requests.jsonl"),
        script: Script {
            child_narrative: NARRATIVE.into(),
            // S22 measured opencode's model-facing spelling as `marion_report` — `<server>_<tool>`
            // — where the claude shim uses `mcp__marion__report` and the codex shim
            // `mcp.marion.report`. Three agents behind one adapter, three answers, so this is named
            // rather than derived.
            openai_report_tool: "marion_report".into(),
            openai_report_args: serde_json::json!({ "narrative": NARRATIVE }),
            openai_edit: Some(EditTurn {
                tool: "write".into(),
                args: serde_json::json!({
                    "filePath": CHILD_FILE,
                    "content": CHILD_FILE_CONTENT,
                }),
            }),
            ..Script::default()
        },
    })
    .expect("the canned provider binds");

    let env = Env {
        project_dir: ProjectDir::new(&state, &repo),
        state,
        bridge: PathBuf::from(env!("CARGO_BIN_EXE_marion-supervisor")),
        base_url: Some(server.base_url()),
        auth: marion_harness::Auth::Canned,
    };
    Fixture {
        repo,
        env,
        _server: server,
    }
}

fn spawn_acp_child(fx: &Fixture, task_id: &str) -> Result<TaskContract, String> {
    let req = SpawnRequest {
        agent_type: "acp-opencode".into(),
        prompt: "Create a file under src/ and report back through marion.".into(),
        repo: fx.repo.clone(),
        acceptance_criteria: vec!["a file under src/ was created".into()],
        writable_scope: vec!["src/**".into()],
        timeout_secs: CHILD_TIMEOUT_SECS,
        model: None,
        isolation: Isolation::Worktree,
        allow_concurrent_writes: false,
    };
    // A root caller at depth 0, exactly what `marion run` hands the bridge.
    let caller = Caller::root(
        "root",
        marion_core::agent_type::builtin("claude").expect("the root type resolves"),
    );
    run_spawn(&fx.env, &req, &TaskId(task_id.into()), &caller).map_err(|e| e.to_string())
}

/// The user-runnable vertical slice: a shipped Codex root crosses the detached-supervisor socket,
/// calls marion's real spawn MCP tool, and waits synchronously for a real OpenCode ACP child.
/// Nothing here is a shim: both CLIs pass the repository's version gate and both model turns are
/// served by the same loopback canned provider.
#[test]
fn a_shipped_codex_run_spawns_an_acp_child_and_receives_its_contract() {
    let ev = drive_shipped_path();
    let run = format!("stdout:\n{}\nstderr:\n{}", ev.stdout, ev.stderr);

    assert!(!ev.timed_out, "marion run exceeded {RUN_BOUND:?}\n{run}");
    assert_eq!(ev.code, Some(0), "marion run failed\n{run}");
    assert!(
        ev.supervisor_log && ev.supervisor_exited,
        "the shipped client must have crossed a real detached supervisor that logged and journaled its exit"
    );

    assert!(
        ev.requests.iter().all(|request| {
            ["authorization", "x-api-key", "x-goog-api-key"]
                .iter()
                .all(|header| {
                    request["headers"][header]
                        .as_str()
                        .is_none_or(|value| value == "<redacted>")
                })
        }),
        "the loopback request log contains an unredacted vendor credential: {:#?}",
        ev.requests
    );
    let root_requests = ev
        .requests
        .iter()
        .filter(|request| request["wire"] == "responses" && carries(&request["body"], ROOT_MARKER))
        .collect::<Vec<_>>();
    let child_requests = ev
        .requests
        .iter()
        .filter(|request| {
            request["wire"] == "openai" && carries(&request["body"], SHIPPED_CHILD_PROMPT)
        })
        .collect::<Vec<_>>();
    assert!(
        root_requests.len() >= 2,
        "Codex must call spawn and take another turn with its result: {:#?}",
        ev.requests
    );
    assert!(
        !child_requests.is_empty(),
        "the real OpenCode ACP child never reached the loopback provider: {:#?}",
        ev.requests
    );
    assert!(
        root_requests.iter().any(|request| {
            request["body"]["input"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| {
                    item["type"] == "function_call"
                        && item["name"] == "spawn"
                        && item["namespace"] == "mcp__marion"
                        && item["call_id"] == ROOT_CALL_ID
                })
        }),
        "the real root request did not replay marion's structured spawn call: {:#?}",
        ev.requests
    );

    let persisted = ev
        .persisted
        .as_ref()
        .unwrap_or_else(|e| panic!("the contract walk failed after cleanup: {e}"));
    assert_eq!(persisted.len(), 1, "one child produces one contract");
    let contract: TaskContract = serde_json::from_value(persisted[0].clone())
        .expect("the persisted child contract deserializes");
    let completion = contract
        .completion
        .as_ref()
        .expect("an exited child has a completion");
    assert_eq!(contract.child.harness, Harness::Acp);
    assert_eq!(contract.child.version, pinned_version("opencode"));
    assert_eq!(contract.instructions.value, SHIPPED_CHILD_PROMPT);
    assert_eq!(
        contract
            .acceptance_criteria
            .iter()
            .map(|criterion| criterion.value.as_str())
            .collect::<Vec<_>>(),
        vec![SHIPPED_ACCEPTANCE]
    );
    assert_eq!(persisted[0]["scope_requested"], json!(["src/**"]));
    assert!(matches!(contract.workspace, Workspace::Worktree { .. }));
    assert_eq!(completion.status, ExitStatus::Ok);
    assert_eq!(
        completion.narrative.as_ref().map(|n| n.value.as_str()),
        Some(NARRATIVE)
    );
    assert!(!completion.narrative_synthesized);
    assert!(completion.scope_enforced);
    assert_eq!(completion.changed_paths, vec![PathBuf::from(CHILD_FILE)]);
    assert!(completion.scope_violations.is_empty());

    let tree = ev
        .journal
        .as_ref()
        .unwrap_or_else(|e| panic!("the production journal does not replay: {e}"));
    assert_eq!(tree.nodes().len(), 2, "exactly one root and one child");
    assert!(tree.unresolved().is_empty(), "no node remains unresolved");
    assert!(
        tree.nodes().iter().all(|node| node.spawn_aborted.is_none()),
        "no spawn was aborted: {:?}",
        tree.nodes()
    );
    let roots = tree.roots();
    assert_eq!(roots.len(), 1);
    let root = roots[0];
    let children = tree.children(&root.agent_id);
    assert_eq!(children.len(), 1);
    let child = children[0];
    assert_eq!(root.agent_type(), Some("codex-impl"));
    assert_eq!(root.harness(), Some(Harness::Codex));
    assert_eq!(root.depth(), Some(0));
    assert_eq!(child.parent_id(), Some(&root.agent_id));
    assert_eq!(child.agent_type(), Some("acp-opencode"));
    assert_eq!(child.harness(), Some(Harness::Acp));
    assert_eq!(child.depth(), Some(1));
    assert_eq!(contract.requester, root.agent_id);
    for node in [root, child] {
        assert!(
            node.spawn_confirmed,
            "the process was durably named: {node:?}"
        );
        assert!(node.pid.is_some(), "the process pid was recorded: {node:?}");
        assert_eq!(node.state, NodeState::Exited(ExitStatus::Ok));
    }

    let events = ev
        .child_events
        .as_ref()
        .unwrap_or_else(|e| panic!("the ACP event stream is unreadable: {e}"));
    assert!(
        matches!(
            events.first().map(|event| &event.payload),
            Some(Payload::Lifecycle(Lifecycle::Opened))
        ),
        "the ACP event stream has no opening bookend: {events:#?}"
    );
    assert!(
        matches!(
            events.last().map(|event| &event.payload),
            Some(Payload::Lifecycle(Lifecycle::Exited {
                status: ExitStatus::Ok,
                ..
            }))
        ),
        "the ACP event stream has no successful terminal bookend: {events:#?}"
    );
    assert_eq!(
        events
            .iter()
            .map(|event| event.agent_seq)
            .collect::<Vec<_>>(),
        (0..events.len() as u64).collect::<Vec<_>>()
    );
    let acp_frames = events
        .iter()
        .filter_map(|event| match &event.payload {
            Payload::Vendor {
                harness: Harness::Acp,
                json,
                ..
            } => Some(json),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        acp_frames
            .iter()
            .any(|frame| frame["method"] == "session/update"),
        "the ACP session produced no protocol event"
    );
    assert!(
        acp_frames.iter().any(|frame| {
            frame["method"] == "session/update"
                && frame["params"]["update"]["title"] == "marion_report"
        }),
        "the model-facing ACP stream never called marion_report"
    );
    assert!(
        acp_frames
            .iter()
            .any(|frame| { frame["params"]["update"]["rawInput"]["narrative"] == NARRATIVE }),
        "the ACP report arguments never carried the exact narrative"
    );
    assert!(
        acp_frames.iter().any(|frame| {
            frame["params"]["update"]["sessionUpdate"] == "tool_call_update"
                && frame["params"]["update"]["status"] == "completed"
        }),
        "the ACP report tool never completed"
    );
    assert!(
        acp_frames
            .iter()
            .any(|frame| frame["result"]["stopReason"] == "end_turn"),
        "the real ACP session did not end its turn"
    );

    let returned: TaskContract = serde_json::from_str(&codex_spawn_result(&ev.requests))
        .expect("the root's function_call_output is the child TaskContract");
    assert_eq!(
        returned, contract,
        "the Codex root must receive the same contract marion persisted"
    );

    assert!(
        ev.worktree_left.is_none(),
        "worktree survived: {:?}",
        ev.worktree_left
    );
    assert!(
        !ev.agent_worktree_link_left,
        "the agent-dir worktree link survived cleanup"
    );
    assert!(!ev.socket_left, "the empty supervisor socket survived");
    assert!(!ev.identity_left, "the supervisor identity survived");
    assert!(
        ev.recorded_liveness
            .iter()
            .all(|(_, _, state)| *state == Liveness::Gone),
        "recorded root/child processes survived: {:?}",
        ev.recorded_liveness
    );
    assert!(
        ev.process_group_members.is_empty(),
        "a recorded node's process group still contains its harness or MCP bridge: {:?}",
        ev.process_group_members
    );
    assert!(
        ev.leaked.is_empty(),
        "scratch-path processes survived: {:?}",
        ev.leaked
    );
    assert!(
        ev.provider_closed,
        "the loopback provider listener survived Drop"
    );
}

/// **The clause itself.** A real `opencode acp` agent, spawned as a child through `run_spawn`,
/// reporting through marion's bridge — the bridge it was told about over `session/new` rather than
/// in a document on disk.
///
/// The assertion is on `changed_paths` rather than on the narrative, deliberately: the narrative is
/// whatever the canned script says and a child could return it having done nothing, whereas
/// `changed_paths` is derived from a git diff of the worktree marion made. It is the one field of a
/// contract no report can influence, which is why M4's clause-4 defect — comparing two *sets* and
/// so being unable to see a swap between them — was caught by pinning against it.
#[test]
fn an_acp_agent_runs_as_a_child_and_reports_through_marions_bridge() {
    if !on_path("opencode") {
        eprintln!("skipped: `opencode` is not installed");
        return;
    }
    let root = scratch("acp-child");
    let fx = fixture(&root);

    let contract = spawn_acp_child(&fx, "acp-child-1").expect("the ACP child runs and reports");
    let comp = contract
        .completion
        .as_ref()
        .expect("a child that reported has a completion");

    assert_eq!(
        comp.changed_paths,
        vec![PathBuf::from(CHILD_FILE)],
        "the child's write must reach the contract by git's account, not the report's: {comp:?}"
    );
    assert!(
        comp.scope_enforced,
        "a worktree child affords the diff, so §6.7 records that the check ran"
    );
}

/// The negative control the clause needs: **the path is chosen by the agent type's surfaces**, not
/// by anything this test arranges.
///
/// Without it, the test above could pass for a node that had quietly gone down `LaunchOnly` — the
/// failure that put `the_builtin_agent_types_land_on_the_paths_their_harnesses_afford` in
/// `duplex.rs`, where all four built-ins were driven as `LaunchOnly` and claude-code's turn went
/// out toolless. Asserted here at the type rather than the process, so it fails in milliseconds and
/// names the reason rather than surfacing as an empty contract.
#[test]
fn the_acp_agent_type_resolves_to_the_acp_harness_and_names_its_agent() {
    let t = marion_core::agent_type::builtin("acp-opencode").expect("the built-in resolves");
    assert_eq!(t.harness, marion_core::harness::Harness::Acp);
    assert_eq!(
        t.acp_agent.as_deref(),
        Some("opencode"),
        "`acp` is a protocol, not a program: the type must name which agent it runs"
    );
}

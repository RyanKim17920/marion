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
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use marion_core::contract::Isolation;
use marion_core::contract::{ExitStatus, Glob, Oid, TaskContract, TaskId, Workspace};
use marion_core::event::{Event, Lifecycle, Payload};
use marion_core::harness::Harness;
use marion_core::journal::{RecordKind, SupervisorExited, WriterId, decode};
use marion_core::node::NodeState;
use marion_core::paths::ProjectDir;
use marion_harness::acp::NO_TOOL_AVAILABILITY_SURFACE;
use marion_provider::script::ROOT_CALL_ID;
use marion_provider::{CannedServer, Config, EditTurn, RootScript, RootTurn, Script};
use marion_supervisor::events::EventReader;
use marion_supervisor::journal::{Journal, read_path};
use marion_supervisor::run::run_bounded;
use marion_supervisor::run::{Caller, Env, SpawnRequest, run_spawn};
use marion_supervisor::socket::{project_root, read_identity, socket_paths};
use marion_testsupport::{
    Liveness, Scratch, fixture_repo, git, kill_hard, liveness, on_path, persisted_contracts,
    pinned_version, scratch, survivors, sweep,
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

#[derive(Debug, PartialEq, Eq)]
struct AcpProof {
    session_id: String,
    report_tool_call_id: String,
}

fn one_acp_response<'a>(
    frames: &'a [Value],
    id: u64,
    step: &str,
) -> Result<(usize, &'a Value), String> {
    let found = frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| frame["id"].as_u64() == Some(id))
        .collect::<Vec<_>>();
    match found.as_slice() {
        [(index, frame)] => Ok((*index, *frame)),
        _ => Err(format!(
            "ACP {step} must have exactly one response with id {id}, saw {}",
            found.len()
        )),
    }
}

fn correlate_acp_proof(frames: &[Value], expected_agent_version: &str) -> Result<AcpProof, String> {
    let (initialize_index, initialize) = one_acp_response(frames, 0, "initialize")?;
    if initialize["result"]["protocolVersion"].as_u64() != Some(1)
        || initialize["result"]["agentInfo"]["name"] != "OpenCode"
        || initialize["result"]["agentInfo"]["version"] != expected_agent_version
    {
        return Err("ACP initialize response is not OpenCode protocol v1".into());
    }

    let (opened_index, opened) = one_acp_response(frames, 1, "session/new")?;
    let session_id = opened["result"]["sessionId"]
        .as_str()
        .filter(|session| !session.trim().is_empty())
        .ok_or_else(|| "ACP session/new response has no nonblank sessionId".to_string())?
        .to_string();

    let (opening_index, opening) = frames
        .iter()
        .enumerate()
        .find(|(_, frame)| {
            frame["method"] == "session/update"
                && frame["params"]["sessionId"].as_str() == Some(session_id.as_str())
                && frame["params"]["update"]["sessionUpdate"] == "tool_call"
                && frame["params"]["update"]["title"] == "marion_report"
                && frame["params"]["update"]["status"] == "pending"
        })
        .ok_or_else(|| "ACP session has no marion_report opening update".to_string())?;
    let report_tool_call_id = opening["params"]["update"]["toolCallId"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| "ACP marion_report opening has no nonblank toolCallId".to_string())?
        .to_string();

    let same_report = |frame: &Value| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"].as_str() == Some(session_id.as_str())
            && frame["params"]["update"]["toolCallId"].as_str()
                == Some(report_tool_call_id.as_str())
            && frame["params"]["update"]["sessionUpdate"] == "tool_call_update"
    };
    let narrative_index = frames
        .iter()
        .enumerate()
        .find(|(_, frame)| {
            same_report(frame) && frame["params"]["update"]["rawInput"]["narrative"] == NARRATIVE
        })
        .map(|(index, _)| index)
        .ok_or_else(|| "ACP report identity has no exact narrative update".to_string())?;
    let completed_index = frames
        .iter()
        .enumerate()
        .find(|(_, frame)| {
            same_report(frame)
                && frame["params"]["update"]["status"] == "completed"
                && frame["params"]["update"]["rawInput"]["narrative"] == NARRATIVE
        })
        .map(|(index, _)| index)
        .ok_or_else(|| "ACP report identity has no exact completed update".to_string())?;

    let (prompted_index, prompted) = one_acp_response(frames, 2, "session/prompt")?;
    if prompted["result"]["stopReason"] != "end_turn" {
        return Err("ACP session/prompt did not stop with end_turn".into());
    }
    if !(initialize_index < opened_index
        && opened_index < opening_index
        && opening_index < narrative_index
        && narrative_index <= completed_index
        && completed_index < prompted_index)
    {
        return Err("ACP initialize/session/report/prompt frames are out of order".into());
    }

    Ok(AcpProof {
        session_id,
        report_tool_call_id,
    })
}

fn correlation_frames() -> Vec<Value> {
    vec![
        json!({"jsonrpc": "2.0", "id": 0, "result": {
            "protocolVersion": 1,
            "agentInfo": {"name": "OpenCode", "version": "1.17.3"}
        }}),
        json!({"jsonrpc": "2.0", "id": 1, "result": {"sessionId": "ses_exact"}}),
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "ses_exact",
            "update": {"sessionUpdate": "tool_call", "toolCallId": "write-1", "title": "write", "status": "pending"}
        }}),
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "ses_exact",
            "update": {"sessionUpdate": "tool_call_update", "toolCallId": "write-1", "title": "write", "status": "completed"}
        }}),
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "ses_exact",
            "update": {"sessionUpdate": "tool_call", "toolCallId": "report-1", "title": "marion_report", "status": "pending"}
        }}),
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "ses_exact",
            "update": {"sessionUpdate": "tool_call_update", "toolCallId": "report-1", "title": "marion_report", "status": "in_progress", "rawInput": {"narrative": NARRATIVE}}
        }}),
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "ses_exact",
            "update": {"sessionUpdate": "tool_call_update", "toolCallId": "report-1", "status": "completed", "rawInput": {"narrative": NARRATIVE}}
        }}),
        json!({"jsonrpc": "2.0", "id": 2, "result": {"stopReason": "end_turn"}}),
    ]
}

#[test]
fn report_completion_is_correlated_to_its_opening_tool_call_and_session() {
    let frames = correlation_frames();
    assert_eq!(
        correlate_acp_proof(&frames, "1.17.3"),
        Ok(AcpProof {
            session_id: "ses_exact".into(),
            report_tool_call_id: "report-1".into(),
        })
    );

    for (field, replacement) in [
        ("toolCallId", "other-report"),
        ("sessionId", "ses_other"),
        ("status", "in_progress"),
    ] {
        let mut changed = frames.clone();
        if field == "sessionId" {
            changed[6]["params"][field] = replacement.into();
        } else {
            changed[6]["params"]["update"][field] = replacement.into();
        }
        assert!(
            correlate_acp_proof(&changed, "1.17.3").is_err(),
            "changing the report completion's {field} must break correlation even though write completed"
        );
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

fn process_group_members(pgids: &[i32]) -> Result<Vec<(i32, String)>, String> {
    let out = Command::new("ps")
        .args(["-axo", "pid=,pgid=,command="])
        .output()
        .map_err(|e| format!("ps could not witness process-group cleanup: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ps could not witness process-group cleanup: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let listing = String::from_utf8_lossy(&out.stdout);
    if listing.trim().is_empty() {
        return Err("ps printed no process-group rows".into());
    }
    listing
        .lines()
        .map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields
                .next()
                .and_then(|field| field.parse::<i32>().ok())
                .ok_or_else(|| format!("ps row carries no pid: {line:?}"))?;
            let pgid = fields
                .next()
                .and_then(|field| field.parse::<i32>().ok())
                .ok_or_else(|| format!("ps row carries no process group: {line:?}"))?;
            Ok(pgids.contains(&pgid).then(|| (pid, line.to_string())))
        })
        .collect::<Result<Vec<_>, String>>()
        .map(|rows| rows.into_iter().flatten().collect())
}

fn witnessed_survivors(needle: &str) -> Result<Vec<(i32, String)>, String> {
    catch_unwind(AssertUnwindSafe(|| survivors(needle)))
        .map_err(|_| "scratch-path process witness panicked".to_string())
}

fn wait_until(bound: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + bound;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn supervisor_exited_in_journal(path: &Path) -> Result<bool, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("{} cannot be read for terminal state: {e}", path.display()))?;
    let mut byte_offset = 0;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        if line.last() != Some(&b'\n') {
            break;
        }
        let record = decode(&line[..line.len() - 1]).ok_or_else(|| {
            format!(
                "{} has an invalid journal record at byte {byte_offset}",
                path.display()
            )
        })?;
        if matches!(record.kind, RecordKind::SupervisorExited(_)) {
            return Ok(true);
        }
        byte_offset += line.len();
    }
    Ok(false)
}

#[test]
fn terminal_journal_witness_observes_a_record_appended_after_its_first_read() {
    let root = scratch("late-supervisor-exit");
    let path = root.join("journal.jsonl");
    let mut journal =
        Journal::open_path(&path, WriterId("late-exit-writer".into())).expect("the journal opens");

    assert_eq!(supervisor_exited_in_journal(&path), Ok(false));
    journal
        .append(RecordKind::SupervisorExited(SupervisorExited {}))
        .expect("the terminal record appends");
    assert_eq!(supervisor_exited_in_journal(&path), Ok(true));
}

#[test]
fn cleanup_wait_rechecks_until_the_witness_says_every_process_is_gone() {
    let mut observations = 0;
    assert!(wait_until(Duration::from_secs(1), || {
        observations += 1;
        observations == 3
    }));
    assert_eq!(observations, 3, "one still-live answer cannot end cleanup");
}

#[derive(Debug)]
struct CleanupSnapshot {
    recorded_liveness: Vec<(String, i32, Liveness)>,
    process_group_members: Result<Vec<(i32, String)>, String>,
    leaked: Result<Vec<(i32, String)>, String>,
}

impl CleanupSnapshot {
    fn is_clean(&self) -> bool {
        self.recorded_liveness
            .iter()
            .all(|(_, _, state)| *state == Liveness::Gone)
            && self.process_group_members.as_ref().is_ok_and(Vec::is_empty)
            && self.leaked.as_ref().is_ok_and(Vec::is_empty)
    }
}

/// Owns the scratch tree before the first process can exist. On either the ordinary return or an
/// unwind, every captured node group/PID and every scratch-named escapee is killed and observed
/// gone before `Scratch` is allowed to remove the paths that identify it.
struct ShippedCleanup {
    scratch: Option<Scratch>,
    needle: String,
    processes: Vec<(String, i32)>,
    process_groups: Vec<i32>,
    clean: bool,
}

impl ShippedCleanup {
    fn new(scratch: Scratch) -> Self {
        Self {
            needle: scratch.to_string_lossy().into_owned(),
            scratch: Some(scratch),
            processes: Vec::new(),
            process_groups: Vec::new(),
            clean: false,
        }
    }

    fn path(&self) -> &Path {
        self.scratch.as_deref().expect("scratch remains owned")
    }

    fn capture_group_processes(&mut self, processes: &[(String, i32)]) {
        self.processes.extend_from_slice(processes);
        self.process_groups
            .extend(processes.iter().map(|(_, pid)| *pid));
        self.process_groups.sort_unstable();
        self.process_groups.dedup();
    }

    fn capture_process(&mut self, label: &str, pid: i32) {
        if !self.processes.iter().any(|(_, known)| *known == pid) {
            self.processes.push((label.into(), pid));
        }
    }

    fn snapshot(&self) -> CleanupSnapshot {
        CleanupSnapshot {
            recorded_liveness: self
                .processes
                .iter()
                .map(|(label, pid)| (label.clone(), *pid, liveness(*pid)))
                .collect(),
            process_group_members: process_group_members(&self.process_groups),
            leaked: witnessed_survivors(&self.needle),
        }
    }

    fn finish(&mut self) -> CleanupSnapshot {
        let initial = self.snapshot();
        if initial.is_clean() {
            self.clean = true;
            return initial;
        }

        for pgid in &self.process_groups {
            if *pgid > 1 {
                kill_hard(-*pgid);
            }
        }
        for (_, pid) in &self.processes {
            if *pid > 1 {
                kill_hard(*pid);
            }
        }
        let _ = catch_unwind(AssertUnwindSafe(|| sweep(&self.needle)));

        let _ = wait_until(Duration::from_secs(10), || self.snapshot().is_clean());
        let final_snapshot = self.snapshot();
        self.clean = final_snapshot.is_clean();
        final_snapshot
    }
}

impl Drop for ShippedCleanup {
    fn drop(&mut self) {
        if !self.clean {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let _ = self.finish();
            }));
        }
        let scratch = self.scratch.take();
        if self.clean {
            drop(scratch);
        } else if let Some(scratch) = scratch {
            // Preserve the path rather than deleting the only name a still-live process carries.
            std::mem::forget(scratch);
        }
    }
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
    supervisor_exited: Result<bool, String>,
    socket_left: bool,
    identity_left: bool,
    worktree_left: Option<PathBuf>,
    agent_worktree_link_left: bool,
    recorded_liveness: Vec<(String, i32, Liveness)>,
    process_group_members: Result<Vec<String>, String>,
    leaked: Result<Vec<String>, String>,
    cleanup_postflight: CleanupSnapshot,
    provider_closed: bool,
    repo_common_dir: PathBuf,
    base_commit: String,
    expected_worktree: Result<PathBuf, String>,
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

    let mut cleanup = ShippedCleanup::new(scratch("shipped-acp-child"));
    let dir = cleanup.path().to_path_buf();
    let repo = fixture_repo(&dir);
    let base_commit = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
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
    let expected_worktree = child_agent_id
        .as_ref()
        .map_err(Clone::clone)
        .map(|child| project.agent(child).worktree());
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
    cleanup.capture_group_processes(&recorded_pids);
    if let Some(pid) = supervisor_pid {
        cleanup.capture_process("supervisor", pid);
    }
    drop(server);

    let _ = wait_until(Duration::from_secs(10), || {
        cleanup.snapshot().is_clean()
            && !paths.socket().exists()
            && !paths.identity().exists()
            && supervisor_exited_in_journal(&project.journal()).is_ok_and(|exited| exited)
    });
    let normal_cleanup = cleanup.snapshot();
    let supervisor_exited = supervisor_exited_in_journal(&project.journal());
    let socket_left = paths.socket().exists();
    let identity_left = paths.identity().exists();
    let provider_closed =
        TcpStream::connect_timeout(&provider_addr, Duration::from_millis(100)).is_err();
    let cleanup_postflight = cleanup.finish();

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
        supervisor_exited,
        socket_left,
        identity_left,
        worktree_left,
        agent_worktree_link_left,
        recorded_liveness: normal_cleanup.recorded_liveness,
        process_group_members: normal_cleanup
            .process_group_members
            .map(|members| members.into_iter().map(|(_, line)| line).collect()),
        leaked: normal_cleanup
            .leaked
            .map(|members| members.into_iter().map(|(_, line)| line).collect()),
        cleanup_postflight,
        provider_closed,
        repo_common_dir: key,
        base_commit,
        expected_worktree,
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
        ev.supervisor_log && ev.supervisor_exited.as_ref().is_ok_and(|exited| *exited),
        "the shipped client must have crossed a real detached supervisor that logged and journaled its exit: {:?}",
        ev.supervisor_exited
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
    let opencode_version = pinned_version("opencode");
    assert!(!contract.task_id.0.trim().is_empty());
    assert_eq!(contract.child.harness, Harness::Acp);
    assert_eq!(contract.child.version, opencode_version);
    assert_eq!(contract.child.model.as_deref(), Some("marion/default"));
    assert_eq!(
        contract.repo.git_common_dir.as_ref(),
        Some(&ev.repo_common_dir)
    );
    assert_eq!(contract.repo.head_branch, None);
    assert_eq!(contract.base_commit, Some(Oid(ev.base_commit.clone())));
    assert_eq!(contract.instructions.value, SHIPPED_CHILD_PROMPT);
    assert!(!contract.instructions.truncated);
    assert_eq!(
        contract.instructions.original_bytes,
        SHIPPED_CHILD_PROMPT.len()
    );
    assert_eq!(contract.acceptance_criteria.len(), 1);
    assert_eq!(contract.acceptance_criteria[0].value, SHIPPED_ACCEPTANCE);
    assert!(!contract.acceptance_criteria[0].truncated);
    assert_eq!(
        contract.acceptance_criteria[0].original_bytes,
        SHIPPED_ACCEPTANCE.len()
    );
    assert_eq!(
        contract.allowed_tools,
        vec![NO_TOOL_AVAILABILITY_SURFACE.to_string()]
    );
    assert_eq!(contract.scope_ceiling, vec![Glob("**".into())]);
    assert_eq!(contract.scope_requested, vec![Glob("src/**".into())]);
    assert_eq!(contract.timeout.0, Duration::from_secs(CHILD_TIMEOUT_SECS));
    assert!(contract.verification.is_empty());
    match &contract.workspace {
        Workspace::Worktree { path, branch } => {
            assert_eq!(
                path,
                ev.expected_worktree
                    .as_ref()
                    .unwrap_or_else(|e| panic!("the expected child worktree is unknown: {e}"))
            );
            assert_eq!(branch, &format!("marion/{}", contract.task_id.0));
        }
        Workspace::SharedCwd { path } => panic!("ACP child ran in shared cwd: {}", path.display()),
    }
    assert!(contract.timestamps.first_output.is_none());
    let reported = contract
        .timestamps
        .reported
        .expect("the exact report set its timestamp");
    let exited = contract
        .timestamps
        .exited
        .expect("the child exit set its timestamp");
    assert!(contract.timestamps.spawned.0 <= reported.0);
    assert!(reported.0 <= exited.0);

    assert_eq!(completion.status, ExitStatus::Ok);
    assert!(!completion.died_before_gate);
    assert!(!completion.reported_early);
    assert!(!completion.held_to_timeout);
    assert!(completion.live_descendants_at_report.is_empty());
    let narrative = completion
        .narrative
        .as_ref()
        .expect("the correlated report supplies the narrative");
    assert_eq!(narrative.value, NARRATIVE);
    assert!(!narrative.truncated);
    assert_eq!(narrative.original_bytes, NARRATIVE.len());
    assert!(!completion.narrative_synthesized);
    assert!(completion.result_commits.is_empty());
    assert_eq!(completion.changed_paths, vec![PathBuf::from(CHILD_FILE)]);
    assert_eq!(completion.acceptance_criteria_omitted, 0);
    assert_eq!(completion.changed_paths_omitted, 0);
    assert_eq!(completion.result_commits_omitted, 0);
    assert_eq!(completion.scope_violations_omitted, 0);
    assert!(completion.scope_enforced);
    assert!(completion.scope_violations.is_empty());
    let diff = completion
        .diff
        .as_ref()
        .expect("the one scripted write produces a diff");
    let diff_lines = diff.value.lines().collect::<Vec<_>>();
    let header = diff_lines
        .iter()
        .find_map(|line| line.strip_prefix("diff --git "))
        .expect("the child diff has a Git patch header");
    let header_paths = header.split_whitespace().collect::<Vec<_>>();
    assert_eq!(header_paths.len(), 2, "unexpected diff header: {header}");
    assert!(
        header_paths.iter().all(|path| path.ends_with(CHILD_FILE)),
        "both dialect-specific header paths identify the changed file: {header}"
    );
    assert!(
        diff_lines.contains(&"new file mode 100644")
            && diff_lines.contains(&"--- /dev/null")
            && diff_lines.iter().any(|line| {
                line.strip_prefix("+++ ")
                    .is_some_and(|path| path.ends_with(CHILD_FILE))
            }),
        "the patch semantically creates {CHILD_FILE}: {}",
        diff.value
    );
    assert!(
        diff_lines
            .iter()
            .any(|line| line.starts_with("@@ -0,0 +1 @@")),
        "the patch has no one-line creation hunk: {}",
        diff.value
    );
    let added_line = format!("+{}", CHILD_FILE_CONTENT.trim_end_matches('\n'));
    assert!(
        diff_lines.contains(&added_line.as_str()),
        "the patch does not add the scripted content: {}",
        diff.value
    );
    assert!(!diff.truncated);
    assert_eq!(diff.original_bytes, diff.value.len());
    assert!(completion.evidence.is_empty());
    assert_eq!(completion.evidence_omitted, 0);
    assert_eq!(completion.exit.code, None);
    assert_eq!(completion.exit.signal, Some(2));
    assert_eq!(completion.exit.description, "child terminated by signal 2");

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
            } => Some(json.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let acp_proof = correlate_acp_proof(&acp_frames, opencode_version)
        .unwrap_or_else(|e| panic!("the real ACP transcript is not one correlated turn: {e}"));
    assert!(!acp_proof.session_id.trim().is_empty());
    assert!(!acp_proof.report_tool_call_id.trim().is_empty());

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
        ev.process_group_members.as_ref().is_ok_and(Vec::is_empty),
        "a recorded node's process group still contains its harness or MCP bridge: {:?}",
        ev.process_group_members
    );
    assert!(
        ev.leaked.as_ref().is_ok_and(Vec::is_empty),
        "scratch-path processes survived: {:?}",
        ev.leaked
    );
    assert!(
        ev.cleanup_postflight.is_clean(),
        "panic-safe teardown did not synchronously observe every target gone: {:?}",
        ev.cleanup_postflight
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

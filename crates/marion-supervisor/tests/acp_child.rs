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
use std::process::{Command, ExitStatus as ProcessExitStatus, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use marion_core::contract::Isolation;
use marion_core::contract::{AgentId, ExitStatus, Glob, Oid, TaskContract, TaskId, Workspace};
use marion_core::event::{Event, Lifecycle, Payload};
use marion_core::harness::{CapabilityRetractions, Harness};
use marion_core::journal::{RecordKind, SupervisorExited, WriterId, decode};
use marion_core::node::{NodeState, ReapState};
use marion_core::paths::ProjectDir;
use marion_harness::acp::{AgentHandshake, NO_TOOL_AVAILABILITY_SURFACE};
use marion_provider::script::ROOT_CALL_ID;
use marion_provider::{
    CannedServer, Config, EditTurn, NodeScript, RootScript, RootTurn, Script, ScriptedCall,
    TurnGate,
};
use marion_supervisor::events::EventReader;
use marion_supervisor::journal::{Journal, read_path};
use marion_supervisor::pty::{PtyHost, PtyMaster, StdinPlan, WinSize, spawn_pty};
use marion_supervisor::run::{Caller, CommandOutput, Env, SpawnRequest, run_bounded, run_spawn};
use marion_supervisor::socket::{SocketPaths, project_root, read_identity, socket_paths};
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
const CANCEL_ROOT_CALL_PREFIX: &str = "call_tree_cancel_root";
const ROOT_DISPLAY_NAME: &str = "release";
const CHILD_DISPLAY_NAME: &str = "OC-ACP";
const SHIPPED_CHILD_PROMPT: &str =
    "Create the ACP marker file under src/ and report back through marion.";
const SHIPPED_ACCEPTANCE: &str = "the ACP marker file exists under src/";
const REPORT_RECOVERY_CHILD_PROMPT: &str =
    "Complete a read-only check and report the outcome. Do not modify files.";
const REPORT_RECOVERY_ACCEPTANCE: &str = "the child reports the read-only check's outcome";
const REPORT_RECOVERY_NARRATIVE: &str =
    "The read-only check completed successfully; no changes were needed.";
const REPORT_DECLINED_SENTINEL: &str = "MARION_REPORT_DECLINED";
const REPORT_DECLINED_ROOT_CALL_PREFIX: &str = "call_report_declined_root";
const REPORT_DECLINED_EXIT_DESCRIPTION: &str =
    "child exited with code 0; child explicitly declined to report after marion's recovery prompt";
const REPORT_RECOVERY_PROMPT: &str = concat!(
    "Your previous turn ended without any observed call to `marion_report`. If the task is ",
    "complete, call `marion_report` now with the truthful result. If you explicitly decline to ",
    "report, make your entire assistant message exactly `MARION_REPORT_DECLINED`; add no character ",
    "before or after it, do not wrap it in quotes or a code block, and do not call a tool. If you ",
    "are still waiting on monitors or subagents, keep this same turn open; do not send a final ",
    "answer, and call `marion_report` when the awaited work finishes. Marion will not send another ",
    "recovery prompt."
);
const TREE_SIZE: WinSize = WinSize { cols: 96, rows: 12 };
const TREE_BOUND: Duration = Duration::from_secs(30);
const ACTIONS: [&str; 10] = [
    "steer",
    "interrupt",
    "fork",
    "resume",
    "view",
    "permissions",
    "elicitation",
    "set_model",
    "token_deltas",
    "usage",
];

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
    let handshake = AgentHandshake::parse(&initialize.to_string())
        .map_err(|error| format!("ACP initialize response is not a handshake: {error}"))?;
    if handshake.name != "OpenCode" || handshake.version.as_deref() != Some(expected_agent_version)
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
            "agentInfo": {"name": "OpenCode", "version": "1.17.3"},
            "agentCapabilities": {"loadSession": true, "sessionCapabilities": {"fork": {}, "resume": {}}}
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

fn codex_call_result(requests: &[Value], call_id: &str) -> String {
    let output = requests
        .iter()
        .rev()
        .filter(|r| r["wire"] == "responses" && carries(&r["body"], ROOT_MARKER))
        .filter_map(|r| r["body"]["input"].as_array())
        .flatten()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == call_id)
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

fn codex_spawn_result(requests: &[Value]) -> String {
    codex_call_result(requests, ROOT_CALL_ID)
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
    worktree_registered: Option<bool>,
    task_ref_left: Option<bool>,
    recorded_liveness: Vec<(String, i32, Liveness)>,
    process_group_members: Result<Vec<String>, String>,
    leaked: Result<Vec<(i32, String)>, String>,
    cleanup_postflight: CleanupSnapshot,
    provider_closed: bool,
    repo_common_dir: PathBuf,
    base_commit: String,
    expected_worktree: Result<PathBuf, String>,
}

fn assert_shipped_cleanup(ev: &ShippedEvidence, supervisor: Liveness) {
    assert_eq!(
        ev.worktree_registered,
        Some(false),
        "the child worktree remains registered"
    );
    assert_eq!(
        ev.task_ref_left,
        Some(false),
        "the child task ref survived cleanup"
    );
    let nodes = ev
        .recorded_liveness
        .iter()
        .filter(|(label, _, _)| label != "supervisor")
        .map(|(label, _, state)| (label.as_str(), *state))
        .collect::<Vec<_>>();
    assert_eq!(
        nodes,
        vec![
            ("codex-impl", Liveness::Gone),
            ("acp-opencode", Liveness::Gone),
        ]
    );
    let recorded_supervisor = ev
        .recorded_liveness
        .iter()
        .filter_map(|(label, pid, state)| (label == "supervisor").then_some((*pid, *state)))
        .collect::<Vec<_>>();
    assert!(ev.process_group_members.as_ref().is_ok_and(Vec::is_empty));
    if supervisor == Liveness::Alive {
        let [(supervisor_pid, Liveness::Alive)] = recorded_supervisor.as_slice() else {
            panic!("the failed run must retain one live supervisor: {recorded_supervisor:?}")
        };
        let leaked = ev.leaked.as_ref().expect("the natural leak witness runs");
        assert_eq!(
            leaked.len(),
            1,
            "only the supervisor may survive: {leaked:?}"
        );
        assert_eq!(
            leaked[0].0, *supervisor_pid,
            "the survivor row must name that PID"
        );
    } else {
        assert_eq!(supervisor, Liveness::Gone);
        assert!(
            recorded_supervisor.len() <= 1
                && recorded_supervisor
                    .iter()
                    .all(|(_, state)| *state == Liveness::Gone)
        );
        // A natural shutdown can remove its identity before PID capture. Its journaled exit and
        // absent endpoints prove that fast path; a captured PID, when present, is still Gone.
        assert!(ev.supervisor_exited.as_ref().is_ok_and(|exited| *exited));
        assert!(!ev.socket_left && !ev.identity_left);
        assert!(ev.leaked.as_ref().is_ok_and(Vec::is_empty));
    }
    assert!(
        ev.cleanup_postflight.is_clean(),
        "{:?}",
        ev.cleanup_postflight
    );
    assert!(ev.provider_closed);
}

fn shipped_script() -> Script {
    Script {
        root: Some(RootScript {
            marker: ROOT_MARKER.into(),
            turn: RootTurn {
                tool: "spawn".into(),
                args: json!({
                    "agent_type": "acp-opencode",
                    "name": CHILD_DISPLAY_NAME,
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

#[derive(Clone, Copy)]
enum ReportRecoveryReply {
    Report,
    Decline,
}

fn shipped_report_recovery_script(reply: ReportRecoveryReply) -> Script {
    let mut script = Script {
        root: Some(RootScript {
            marker: ROOT_MARKER.into(),
            turn: RootTurn {
                tool: "spawn".into(),
                args: json!({
                    "agent_type": "acp-opencode",
                    "name": CHILD_DISPLAY_NAME,
                    "prompt": REPORT_RECOVERY_CHILD_PROMPT,
                    "acceptance_criteria": [REPORT_RECOVERY_ACCEPTANCE],
                    "writable_scope": [],
                    "timeout_secs": CHILD_TIMEOUT_SECS,
                }),
                final_text: "The ACP child completed its read-only check and reported.".into(),
            },
        }),
        child_narrative: REPORT_RECOVERY_NARRATIVE.into(),
        openai_report_tool: "marion_report".into(),
        openai_report_args: json!({ "narrative": REPORT_RECOVERY_NARRATIVE }),
        ..Script::default()
    };
    if matches!(reply, ReportRecoveryReply::Decline) {
        let root = script.root.take().expect("the recovery script has a root");
        script.nodes = vec![NodeScript {
            marker: root.marker,
            call_prefix: REPORT_DECLINED_ROOT_CALL_PREFIX.into(),
            turns: vec![
                ScriptedCall::new(root.turn.tool, root.turn.args),
                ScriptedCall::new("list", json!({})),
            ],
            final_text: "The ACP child declined to report; marion confirmed its terminal state."
                .into(),
        }];
    }
    script
}

fn shipped_cancel_script() -> Script {
    let mut script = shipped_script();
    let root = script.root.take().expect("the shipped script has a root");
    script.nodes = vec![NodeScript {
        marker: root.marker,
        call_prefix: CANCEL_ROOT_CALL_PREFIX.into(),
        turns: vec![
            ScriptedCall::new(root.turn.tool, root.turn.args),
            ScriptedCall::new("list", json!({})),
        ],
        final_text: "The ACP child was cancelled; marion confirmed its terminal state.".into(),
    }];
    script
}

/// The shipped run stays inside production's bounded process owner while this test inspects it.
/// The gate is released before joining on both the ordinary path and unwind, so a failed screen
/// assertion cannot strand CannedServer's connection thread on its condvar.
struct HeldShippedRun {
    gate: Arc<TurnGate>,
    release_before_join: Option<Box<dyn FnOnce()>>,
    handle: Option<JoinHandle<Result<CommandOutput, marion_supervisor::spawn::SpawnError>>>,
}

impl HeldShippedRun {
    fn start(gate: Arc<TurnGate>, release: Box<dyn FnOnce()>, mut command: Command) -> Self {
        let handle = std::thread::spawn(move || run_bounded(&mut command, RUN_BOUND));
        Self {
            gate,
            release_before_join: Some(release),
            handle: Some(handle),
        }
    }

    fn parked(&self) -> u64 {
        self.gate.parked()
    }

    fn release(&mut self) {
        if let Some(release_before_join) = self.release_before_join.take() {
            self.gate.release();
            release_before_join();
        }
    }

    fn finish(&mut self) -> CommandOutput {
        self.release();
        self.handle
            .take()
            .expect("the shipped run is joined once")
            .join()
            .expect("the bounded shipped-run owner does not panic")
            .expect("the shipped marion command starts")
    }
}

impl Drop for HeldShippedRun {
    fn drop(&mut self) {
        self.release();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Read-only handles exposed while the real Codex root is synchronously waiting on its real ACP
/// child. Every process and path remains owned by `drive_shipped_path_while` around this borrow.
struct LiveShippedPath<'a> {
    dir: &'a Path,
    repo: &'a Path,
    state: &'a Path,
    project: &'a ProjectDir,
    paths: &'a SocketPaths,
    gate: &'a HeldShippedRun,
}

/// A shipped `marion tree`, with its stdin/stdout attached to a real operator PTY and its output
/// durably recorded as asciicast. `PtyHost` owns and reaps the process even if an assertion fails.
struct TreeOperator {
    host: PtyHost,
    cast: PathBuf,
}

impl TreeOperator {
    fn open(dir: &Path, repo: &Path, state: &Path) -> Self {
        let cast = dir.join("tree-operator.cast");
        let master = PtyMaster::open(TREE_SIZE).expect("the tree operator's PTY opens");
        let host = PtyHost::start(
            AgentId("tree-operator".into()),
            master,
            &cast,
            TREE_SIZE,
            "xterm-256color",
            Instant::now(),
        )
        .expect("the tree operator's asciicast starts");

        let mut command = Command::new(env!("CARGO_BIN_EXE_marion"));
        command
            .args([
                "tree",
                "--repo",
                &repo.to_string_lossy(),
                "--state-dir",
                &state.to_string_lossy(),
            ])
            .current_dir(dir)
            .env("TERM", "xterm-256color");
        let witness = marion_harness::ExecutionSurfaces::opaque()
            .display_plane()
            .expect("a full-screen operator client has a display plane");
        let child = spawn_pty(
            witness,
            &mut command,
            host.master(),
            StdinPlan::TerminalSlave,
            None,
        )
        .expect("the shipped tree starts on the operator PTY");
        host.adopt(child);
        Self { host, cast }
    }

    fn type_in(&self, bytes: &[u8]) {
        self.host
            .master()
            .write_all(bytes)
            .expect("the operator types into the tree PTY");
    }

    fn term(&self) -> marion_term::Term {
        let mut term = marion_term::Term::with_options(
            marion_term::Size::new(TREE_SIZE.cols as usize, TREE_SIZE.rows as usize),
            marion_tui::grid_options(),
        );
        for (code, data) in tree_cast_records(&self.cast) {
            match code.as_str() {
                "o" => term.advance(data.as_bytes()),
                "r" => {
                    if let Some((cols, rows)) = data.split_once('x')
                        && let (Ok(cols), Ok(rows)) = (cols.parse(), rows.parse())
                    {
                        term.resize(marion_term::Size::new(cols, rows));
                    }
                }
                _ => {}
            }
        }
        term
    }

    fn exit_status(&self) -> Option<ProcessExitStatus> {
        if !self
            .host
            .poll_exited_unreaped()
            .expect("the tree client can be polled")
        {
            return None;
        }
        self.host
            .shutdown()
            .expect("the exited tree client is reaped")
    }
}

fn tree_cast_records(path: &Path) -> Vec<(String, String)> {
    let Ok(cast) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    cast.lines()
        .skip(1)
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|record| {
            let fields = record.as_array()?;
            Some((
                fields.get(1)?.as_str()?.to_string(),
                fields.get(2)?.as_str()?.to_string(),
            ))
        })
        .collect()
}

fn buffer_row(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
    let mut row = (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
        .collect::<String>();
    row.truncate(row.trim_end().len());
    row
}

fn buffer_columns(buffer: &ratatui::buffer::Buffer, y: u16, from: u16, to: u16) -> String {
    let mut text = (from..to)
        .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
        .collect::<String>();
    text.truncate(text.trim_end().len());
    text
}

fn assert_named_tree_row(
    row: &str,
    hierarchy: &str,
    full_id: &str,
    display_name: &str,
    state: &str,
) -> String {
    let suffix = format!(" · {display_name} [{state}]");
    let token = row
        .strip_prefix(hierarchy)
        .and_then(|content| content.strip_suffix(&suffix))
        .unwrap_or_else(|| {
            panic!(
                "row does not preserve exact hierarchy, name, and state: {row:?}; expected \
                 {hierarchy:?}<token>{suffix:?}"
            )
        });
    assert!(
        token.len() >= 6 && token.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "the visible identity token is not a compact UUID suffix: {token:?}"
    );
    let compact_id = full_id.replace('-', "");
    assert!(
        compact_id.ends_with(token),
        "visible token {token:?} does not come from the full id {full_id:?}"
    );
    token.to_string()
}

fn selected_style(
    buffer: &ratatui::buffer::Buffer,
    row: u16,
    modifier: ratatui::style::Modifier,
) -> bool {
    (0..marion_tui::tree::TREE_COLUMN)
        .all(|x| buffer[(x, row)].style().add_modifier.contains(modifier))
}

fn assert_action_strip(buffer: &ratatui::buffer::Buffer, offered: &[&str]) {
    use ratatui::style::{Color, Modifier};

    let y = buffer.area.height - 1;
    let mut expected_text = ACTIONS
        .iter()
        .map(|name| format!(" {name} "))
        .collect::<String>();
    expected_text.truncate(expected_text.trim_end().len());
    assert_eq!(
        buffer_row(buffer, y),
        expected_text,
        "the live action strip must contain all ten labels in §3.3 order"
    );

    let mut x = 0u16;
    for action in ACTIONS {
        let available = offered.contains(&action);
        for _ in 0..action.len() + 2 {
            let style = buffer[(x, y)].style();
            if available {
                assert_ne!(
                    style.fg,
                    Some(Color::DarkGray),
                    "available `{action}` was greyed"
                );
                assert!(
                    !style.add_modifier.contains(Modifier::CROSSED_OUT),
                    "available `{action}` was struck"
                );
            } else {
                assert_eq!(
                    style.fg,
                    Some(Color::DarkGray),
                    "unavailable `{action}` was not grey"
                );
                assert!(
                    style.add_modifier.contains(Modifier::CROSSED_OUT),
                    "unavailable `{action}` was not struck"
                );
            }
            x += 1;
        }
    }
    assert_eq!(
        x, TREE_SIZE.cols,
        "the ten action cells fill the 96-column strip"
    );
}

#[cfg(unix)]
fn retained_fifo(path: &Path) -> std::fs::File {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path_bytes = CString::new(path.as_os_str().as_bytes()).expect("a FIFO path has no NUL");
    let made = unsafe { libc::mkfifo(path_bytes.as_ptr(), 0o600) };
    assert!(
        made == 0,
        "cannot create {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .expect("the retained O_RDWR FIFO opens")
}

#[cfg(unix)]
fn fifo_line(file: &mut std::fs::File, step: &str) -> String {
    use std::io::BufRead;
    use std::os::fd::AsRawFd;
    let mut ready = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    assert_eq!(
        unsafe { libc::poll(&mut ready, 1, TREE_BOUND.as_millis() as i32) },
        1,
        "timed out waiting for fake OpenCode: {step}"
    );
    let mut line = String::new();
    let read = std::io::BufReader::new(file).read_line(&mut line).unwrap();
    assert!(
        read > 0,
        "fake OpenCode closed its witness FIFO before {step}"
    );
    line.trim_end().to_string()
}

#[cfg(unix)]
fn assert_fifo_quiet(file: &std::fs::File, budget: Duration, step: &str) {
    use std::os::fd::AsRawFd;
    let mut ready = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let observed = unsafe { libc::poll(&mut ready, 1, budget.as_millis() as i32) };
    assert!(observed >= 0, "failed to poll fake OpenCode: {step}");
    assert_eq!(observed, 0, "unexpected fake OpenCode marker: {step}");
}

#[cfg(unix)]
fn fake_opencode(bin: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin).unwrap();
    let program = bin.join("opencode");
    let script = r#"#!/bin/sh
if [ "${1-}" = "--version" ]; then printf '%s\n' '@VERSION@'; exit 0; fi
IFS= read -r initialize_request || exit 21
printf 'initialize-waiting\n' > "$MARION_TEST_WITNESS_FIFO" || exit 22
IFS= read -r release_initialize < "$MARION_TEST_CONTROL_FIFO" || exit 23
printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"@VERSION@"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}'
IFS= read -r session_new || exit 24
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_live_refinement"}}'
IFS= read -r session_prompt || exit 25
printf 'prompt-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 26
IFS= read -r release_turn < "$MARION_TEST_CONTROL_FIFO" || exit 27
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
IFS= read -r shutdown || exit 0
"#
    .replace("@VERSION@", version);
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn fake_report_recovery_opencode(bin: &Path, version: &str, reply: ReportRecoveryReply) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin).unwrap();
    let program = bin.join("opencode");
    let recovery_update = match reply {
        ReportRecoveryReply::Report => {
            r#"printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_report_recovery","update":{"sessionUpdate":"tool_call","toolCallId":"report-recovery-1","title":"marion_report","status":"pending","rawInput":{}}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_report_recovery","update":{"sessionUpdate":"tool_call_update","toolCallId":"report-recovery-1","title":"marion_report","status":"completed","rawInput":{"narrative":"@NARRATIVE@"}}}}'"#
        }
        ReportRecoveryReply::Decline => {
            r#"printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_report_recovery","update":{"sessionUpdate":"agent_message_chunk","messageId":"msg_report_declined","content":{"type":"text","text":"MARION_REPORT_DECLINED"}}}}'"#
        }
    };
    let script = r#"#!/bin/sh
if [ "${1-}" = "--version" ]; then printf '%s\n' '@VERSION@'; exit 0; fi
trap '' INT
printf '%s\n' "$$" > "$MARION_TEST_FAKE_PID" || exit 20
: > "$MARION_TEST_ACP_WIRE" || exit 21
IFS= read -r initialize_request || exit 22
printf '%s\n' "$initialize_request" >> "$MARION_TEST_ACP_WIRE" || exit 23
printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"@VERSION@"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}'
IFS= read -r session_new || exit 24
printf '%s\n' "$session_new" >> "$MARION_TEST_ACP_WIRE" || exit 25
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_report_recovery"}}'
IFS= read -r primary_prompt || exit 26
printf '%s\n' "$primary_prompt" >> "$MARION_TEST_ACP_WIRE" || exit 27
exec 3<&0 || exit 28
(
  IFS= read -r recovery_prompt <&3 || exit 0
  printf '%s\n' "$recovery_prompt" >> "$MARION_TEST_ACP_WIRE" || exit 29
  (
    if IFS= read -r after_recovery <&3; then
      printf '%s\n' "$after_recovery" >> "$MARION_TEST_ACP_WIRE" || exit 30
    else
      printf 'recovery-stdin-closed\n' > "$MARION_TEST_STDIN_WITNESS_FIFO" || exit 31
    fi
  ) &
  stdin_reader=$!
  printf 'recovery-prompt-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 30
  IFS= read -r release_recovery < "$MARION_TEST_RECOVERY_CONTROL_FIFO" || exit 31
  @RECOVERY_UPDATE@
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
  kill "$stdin_reader" 2>/dev/null || :
  wait "$stdin_reader" 2>/dev/null || :
) &
recovery_reader=$!
printf 'primary-prompt-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 33
IFS= read -r release_primary < "$MARION_TEST_CONTROL_FIFO" || exit 34
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
printf 'primary-response-sent\n' > "$MARION_TEST_RESPONSE_WITNESS_FIFO" || exit 35
wait "$recovery_reader"
IFS= read -r release_exit < "$MARION_TEST_EXIT_CONTROL_FIFO" || exit 0
"#
    .replace("@VERSION@", version)
    .replace("@RECOVERY_UPDATE@", recovery_update)
    .replace("@NARRATIVE@", REPORT_RECOVERY_NARRATIVE);
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn fake_cancellable_opencode(bin: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin).unwrap();
    let program = bin.join("opencode");
    let script = r#"#!/bin/sh
if [ "${1-}" = "--version" ]; then printf '%s\n' '@VERSION@'; exit 0; fi
printf '%s\n' "$$" > "$MARION_TEST_FAKE_PID" || exit 21
IFS= read -r initialize_request || exit 22
printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"@VERSION@"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}'
IFS= read -r session_new || exit 23
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_tree_cancel"}}'
IFS= read -r session_prompt || exit 24
printf 'prompt-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 25
IFS= read -r cancel_request || exit 26
printf '%s\n' "$cancel_request" > "$MARION_TEST_CANCEL_WIRE" || exit 27
printf 'cancel-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 28
IFS= read -r release_cancel < "$MARION_TEST_CONTROL_FIFO" || exit 29
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}'
if IFS= read -r final_frame; then
  printf '%s\n' "$final_frame" >> "$MARION_TEST_CANCEL_WIRE" || exit 30
fi
"#
    .replace("@VERSION@", version);
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn drive_shipped_path() -> ShippedEvidence {
    drive_shipped_path_while(|_| {})
}

fn drive_shipped_path_while(inspect: impl FnOnce(&LiveShippedPath<'_>)) -> ShippedEvidence {
    assert!(
        on_path("opencode"),
        "this acceptance drives real pinned OpenCode"
    );
    drive_shipped_path_configured(
        0,
        shipped_script(),
        |_| {},
        || {},
        |live| {
            assert!(
                wait_until(TREE_BOUND, || live.gate.parked() > 0),
                "the real OpenCode child's first provider request must park before live inspection"
            );
            inspect(live);
        },
    )
}

fn drive_shipped_path_configured(
    expected_root_status: i32,
    script: Script,
    configure_command: impl FnOnce(&mut Command),
    release_before_join: impl FnOnce() + 'static,
    inspect: impl FnOnce(&LiveShippedPath<'_>),
) -> ShippedEvidence {
    assert!(on_path("codex"), "this acceptance drives real pinned Codex");

    let mut cleanup = ShippedCleanup::new(scratch("shipped-acp-child"));
    let dir = cleanup.path().to_path_buf();
    let repo = fixture_repo(&dir);
    let base_commit = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let key = project_root(&repo);
    let project = ProjectDir::new(&state, &key);
    let paths = socket_paths(&state, &key, unsafe { getuid() });

    let gate = TurnGate::holding_from("openai", 1);
    let server = CannedServer::start_gated(
        Config {
            addr: ([127, 0, 0, 1], 0).into(),
            reqlog: dir.join("provider-requests.jsonl"),
            script,
        },
        Some(Arc::clone(&gate)),
    )
    .expect("the loopback canned provider binds");
    let base_url = server.base_url();
    let provider_addr = loopback_addr(&base_url);
    assert!(
        provider_addr.ip().is_loopback(),
        "canned traffic must remain on loopback: {base_url}"
    );

    let prompt = format!("{ROOT_MARKER}: delegate one ACP child and return its exact contract.");
    let mut command = Command::new(env!("CARGO_BIN_EXE_marion"));
    command
        .args([
            "run",
            "codex",
            "--name",
            ROOT_DISPLAY_NAME,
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
        .stdin(Stdio::null());
    configure_command(&mut command);
    let mut run = HeldShippedRun::start(gate, Box::new(release_before_join), command);
    inspect(&LiveShippedPath {
        dir: &dir,
        repo: &repo,
        state: &state,
        project: &project,
        paths: &paths,
        gate: &run,
    });
    let out = run.finish();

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
    let worktree_registered = typed_contract.as_ref().map(|contract| {
        let path = contract.workspace.path().to_string_lossy();
        git(&repo, &["worktree", "list", "--porcelain"])
            .lines()
            .any(|line| line.strip_prefix("worktree ") == Some(path.as_ref()))
    });
    let task_ref_left = typed_contract.as_ref().and_then(|contract| {
        let Workspace::Worktree { branch, .. } = &contract.workspace else {
            return None;
        };
        let reference = format!("refs/heads/{branch}");
        let status = Command::new("git")
            .args(["show-ref", "--verify", "--quiet", &reference])
            .current_dir(&repo)
            .status()
            .expect("git show-ref witnesses task-ref cleanup");
        assert!(
            matches!(status.code(), Some(0 | 1)),
            "git show-ref failed while checking {reference}: {status:?}"
        );
        Some(status.success())
    });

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
    drop(cleanup);
    assert!(!paths.socket().exists(), "postflight socket survived");
    assert!(!paths.identity().exists(), "postflight identity survived");
    assert_eq!(
        out.code,
        Some(expected_root_status),
        "unexpected shipped root status\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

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
        worktree_registered,
        task_ref_left,
        recorded_liveness: normal_cleanup.recorded_liveness,
        process_group_members: normal_cleanup
            .process_group_members
            .map(|members| members.into_iter().map(|(_, line)| line).collect()),
        leaked: normal_cleanup.leaked,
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
        name: None,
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
    assert_shipped_evidence(&ev);
}

#[cfg(unix)]
#[test]
fn a_live_refinement_greys_only_resume_without_replacing_the_selected_child() {
    use ratatui::style::Modifier;
    use std::io::Write;
    let fake = scratch("live-acp-refinement");
    let bin = fake.join("bin");
    let control_path = fake.join("control.fifo");
    let witness_path = fake.join("witness.fifo");
    let mut control = retained_fifo(&control_path);
    let mut witness = retained_fifo(&witness_path);
    fake_opencode(&bin, pinned_version("opencode"));
    let inherited_path = std::env::var_os("PATH").unwrap_or_default();
    let command_path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&inherited_path)))
            .expect("the fake PATH joins");
    let mut panic_release = control.try_clone().expect("the control FIFO clones");
    let ev = drive_shipped_path_configured(
        1,
        shipped_script(),
        move |command| {
            command
                .env("PATH", &command_path)
                .env("MARION_TEST_CONTROL_FIFO", &control_path)
                .env("MARION_TEST_WITNESS_FIFO", &witness_path);
        },
        move || {
            let _ = panic_release.write_all(b"initialize\nturn\n");
        },
        move |live| {
            assert_eq!(
                fifo_line(&mut witness, "the pre-initialize hold"),
                "initialize-waiting"
            );
            let journal = read_path(&live.project.journal()).expect("the held journal replays");
            let root = journal.roots()[0];
            let child = journal.children(&root.agent_id)[0];
            assert_eq!(child.capability_retractions, None);
            let child_id = child.agent_id.clone();

            let operator = TreeOperator::open(live.dir, live.repo, live.state);
            let render = || marion_term::render(&operator.term());
            assert!(
                wait_until(TREE_BOUND, || {
                    let term = operator.term();
                    term.on_alt_screen()
                        && buffer_columns(&render(), 1, 0, marion_tui::tree::TREE_COLUMN)
                            .ends_with("[spawning]")
                }),
                "the shipped tree never painted the held ACP child"
            );
            operator.type_in(b"j");
            assert!(
                wait_until(TREE_BOUND, || selected_style(
                    &render(),
                    1,
                    Modifier::REVERSED
                )),
                "the operator could not select the held ACP child"
            );
            let stage_one = render();
            let child_row = buffer_columns(&stage_one, 1, 0, marion_tui::tree::TREE_COLUMN);
            assert_named_tree_row(
                &child_row,
                "  └ ",
                &child_id.0,
                CHILD_DISPLAY_NAME,
                "spawning",
            );
            let assert_render = |buffer: &ratatui::buffer::Buffer, offered: &[&str]| {
                assert_eq!(
                    buffer_columns(buffer, 1, 0, marion_tui::tree::TREE_COLUMN),
                    child_row
                );
                assert!(selected_style(buffer, 1, Modifier::REVERSED));
                assert_action_strip(buffer, offered);
            };
            assert_render(
                &stage_one,
                &[
                    "interrupt",
                    "fork",
                    "resume",
                    "view",
                    "token_deltas",
                    "usage",
                ],
            );

            control.write_all(b"initialize\n").unwrap();
            assert_eq!(
                fifo_line(&mut witness, "session/prompt receipt"),
                "prompt-seen"
            );
            let refined = read_path(&live.project.journal()).expect("the refined journal replays");
            assert_eq!(
                refined
                    .get(&child_id)
                    .expect("the child remains")
                    .capability_retractions,
                Some(CapabilityRetractions {
                    fork: false,
                    resume: true,
                    view: false
                })
            );

            assert!(
                wait_until(TREE_BOUND, || render() != stage_one),
                "the durable same-ID refinement never reached the selected live row"
            );
            let narrowed = render();
            let offered = ["interrupt", "fork", "view", "token_deltas", "usage"];
            assert_render(&narrowed, &offered);
            let duplicate = render();
            assert_render(&duplicate, &offered);
            assert_eq!(
                duplicate, narrowed,
                "an unchanged duplicate render must be stable"
            );

            operator.type_in(b"q");
            assert!(
                wait_until(TREE_BOUND, || operator.exit_status().is_some()),
                "the fake-run tree viewer did not reap"
            );
            control.write_all(b"turn\n").unwrap();
        },
    );

    assert!(!ev.timed_out, "fake shipped run exceeded {RUN_BOUND:?}");
    let persisted = ev
        .persisted
        .as_ref()
        .expect("the fake contract walk succeeds");
    let contract: TaskContract = serde_json::from_value(persisted[0].clone()).unwrap();
    assert_eq!(contract.completion.unwrap().status, ExitStatus::Unreported);
    let tree = ev.journal.as_ref().expect("the fake journal replays");
    let root = tree.roots()[0];
    assert_eq!(
        tree.children(&root.agent_id)[0].state,
        NodeState::Exited(ExitStatus::Unreported)
    );
    assert!(
        ev.stderr.contains(
            "not one of the 1 verb(s) it called was answered — spawn was refused: failed"
        )
    );
    // This expected-Unreported fake leaves only its supervisor to the bounded cleanup owner; the
    // real OpenCode sibling below owns the natural successful-shutdown proof.
    assert_shipped_cleanup(&ev, Liveness::Alive);
}

#[cfg(unix)]
fn drive_shipped_report_recovery_path(reply: ReportRecoveryReply) -> ShippedEvidence {
    use std::io::Write;

    let fake = scratch(match reply {
        ReportRecoveryReply::Report => "acp-report-recovery",
        ReportRecoveryReply::Decline => "acp-report-decline",
    });
    let bin = fake.join("bin");
    let control_path = fake.join("control.fifo");
    let recovery_control_path = fake.join("recovery-control.fifo");
    let witness_path = fake.join("witness.fifo");
    let response_witness_path = fake.join("response-witness.fifo");
    let stdin_witness_path = fake.join("stdin-witness.fifo");
    let exit_control_path = fake.join("exit-control.fifo");
    let fake_pid_path = fake.join("fake.pid");
    let wire_path = fake.join("requests.jsonl");
    let mut control = retained_fifo(&control_path);
    let mut recovery_control = retained_fifo(&recovery_control_path);
    let mut witness = retained_fifo(&witness_path);
    let mut response_witness = retained_fifo(&response_witness_path);
    let stdin_witness = retained_fifo(&stdin_witness_path);
    let exit_control = retained_fifo(&exit_control_path);
    fake_report_recovery_opencode(&bin, pinned_version("opencode"), reply);
    let inherited_path = std::env::var_os("PATH").unwrap_or_default();
    let command_path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&inherited_path)))
            .expect("the fake PATH joins");
    let mut panic_release = control.try_clone().expect("the control FIFO clones");
    let mut panic_recovery_release = recovery_control
        .try_clone()
        .expect("the recovery control FIFO clones");
    let mut panic_exit_release = exit_control
        .try_clone()
        .expect("the exit control FIFO clones");
    let command_wire = wire_path.clone();
    let command_response_witness = response_witness_path.clone();
    let command_exit_control = exit_control_path.clone();
    let command_fake_pid = fake_pid_path.clone();
    let inspect_wire = wire_path.clone();
    let inspect_fake_pid = fake_pid_path.clone();
    let ev = drive_shipped_path_configured(
        0,
        shipped_report_recovery_script(reply),
        move |command| {
            command
                .env("PATH", &command_path)
                .env("MARION_TEST_CONTROL_FIFO", &control_path)
                .env("MARION_TEST_RECOVERY_CONTROL_FIFO", &recovery_control_path)
                .env("MARION_TEST_WITNESS_FIFO", &witness_path)
                .env(
                    "MARION_TEST_RESPONSE_WITNESS_FIFO",
                    &command_response_witness,
                )
                .env("MARION_TEST_STDIN_WITNESS_FIFO", &stdin_witness_path)
                .env("MARION_TEST_EXIT_CONTROL_FIFO", &command_exit_control)
                .env("MARION_TEST_FAKE_PID", &command_fake_pid)
                .env("MARION_TEST_ACP_WIRE", &command_wire);
        },
        move || {
            let _ = panic_release.write_all(b"release\n");
            let _ = panic_recovery_release.write_all(b"report\n");
            let _ = panic_exit_release.write_all(b"exit\n");
        },
        move |live| {
            assert_eq!(
                fifo_line(&mut witness, "the primary prompt"),
                "primary-prompt-seen"
            );
            let before_response = std::fs::read_to_string(&inspect_wire)
                .expect("the fake records requests before answering the primary turn")
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).expect("ACP request is JSON"))
                .filter(|frame| frame["method"] == "session/prompt")
                .collect::<Vec<_>>();
            assert_eq!(
                before_response
                    .iter()
                    .map(|frame| frame["id"].as_u64())
                    .collect::<Vec<_>>(),
                vec![Some(2)],
                "the recovery prompt must not be sent before the primary end_turn response"
            );
            assert_eq!(
                before_response[0]["params"]["prompt"],
                json!([{"type": "text", "text": REPORT_RECOVERY_CHILD_PROMPT}])
            );

            control.write_all(b"release\n").unwrap();
            assert_eq!(
                fifo_line(&mut response_witness, "the primary end_turn response"),
                "primary-response-sent"
            );
            let fake_pid = std::fs::read_to_string(&inspect_fake_pid)
                .expect("the fake records its pid before accepting ACP requests")
                .trim()
                .parse::<i32>()
                .expect("the fake pid is numeric");
            assert_eq!(
                liveness(fake_pid),
                Liveness::Alive,
                "the live ACP child must still exist after sending the primary end_turn response"
            );
            assert_eq!(
                fifo_line(&mut witness, "the recovery prompt"),
                "recovery-prompt-seen"
            );
            let recovery = std::fs::read_to_string(&inspect_wire)
                .expect("the fake records the recovery request before reporting")
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).expect("ACP request is JSON"))
                .filter(|frame| frame["method"] == "session/prompt")
                .collect::<Vec<_>>();
            assert_eq!(recovery.len(), 2, "only one recovery prompt may be sent");
            assert_eq!(recovery[1]["id"].as_u64(), Some(3));
            assert_eq!(
                recovery[1]["params"]["sessionId"].as_str(),
                Some("ses_report_recovery")
            );
            assert_eq!(
                recovery[1]["params"]["prompt"],
                json!([{"type": "text", "text": REPORT_RECOVERY_PROMPT}])
            );
            let held =
                read_path(&live.project.journal()).expect("the held recovery journal replays");
            let root = held.roots()[0];
            let children = held.children(&root.agent_id);
            let [child] = children.as_slice() else {
                panic!("the held recovery journal must contain one child")
            };
            assert_eq!(child.state, NodeState::Spawning);
            assert_eq!(child.reap_state, ReapState::Live);
            assert_eq!(child.pid, Some(fake_pid));
            assert!(child.contracts.is_empty());
            assert!(
                persisted_contracts(live.state)
                    .expect("the held contract store is readable")
                    .is_empty(),
                "no child contract may exist while ID3 is awaiting its report"
            );
            assert_eq!(
                liveness(fake_pid),
                Liveness::Alive,
                "the fake ACP child must stay alive while ID3 is held"
            );
            assert_fifo_quiet(
                &stdin_witness,
                Duration::from_secs(1),
                "Marion closed the live ID3 session",
            );
            recovery_control.write_all(b"reply\n").unwrap();
        },
    );

    let requests = std::fs::read_to_string(&wire_path)
        .expect("the fake records every ACP request")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("recorded ACP request is JSON"))
        .collect::<Vec<_>>();
    let prompts = requests
        .iter()
        .filter(|frame| frame["method"] == "session/prompt")
        .collect::<Vec<_>>();
    assert_eq!(
        prompts
            .iter()
            .map(|frame| frame["id"].as_u64())
            .collect::<Vec<_>>(),
        vec![Some(2), Some(3)],
        "one primary prompt and one recovery prompt must cross the live ACP session"
    );
    ev
}

#[cfg(unix)]
#[test]
fn an_acp_child_that_ends_without_reporting_gets_one_same_session_recovery_prompt() {
    let ev = drive_shipped_report_recovery_path(ReportRecoveryReply::Report);

    let persisted = ev
        .persisted
        .as_ref()
        .expect("the recovered report contract is persisted");
    let [value] = persisted.as_slice() else {
        panic!("one child must produce one contract: {persisted:#?}")
    };
    let contract: TaskContract =
        serde_json::from_value(value.clone()).expect("the recovered report contract deserializes");
    let completion = contract
        .completion
        .as_ref()
        .expect("the recovered child has a completion");
    assert_eq!(completion.status, ExitStatus::Ok);
    assert_eq!(
        completion
            .narrative
            .as_ref()
            .map(|narrative| narrative.value.as_str()),
        Some(REPORT_RECOVERY_NARRATIVE)
    );

    let tree = ev.journal.as_ref().expect("the recovered journal replays");
    let root = tree.roots()[0];
    let child = tree.children(&root.agent_id)[0];
    assert_eq!(child.state, NodeState::Exited(ExitStatus::Ok));
    let events = ev
        .child_events
        .as_ref()
        .expect("the recovered child events replay");
    assert!(matches!(
        events.last().map(|event| &event.payload),
        Some(Payload::Lifecycle(Lifecycle::Exited {
            status: ExitStatus::Ok,
            ..
        }))
    ));
    let frames = events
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
    assert!(frames.iter().any(|frame| {
        frame["params"]["update"]["toolCallId"] == "report-recovery-1"
            && frame["params"]["update"]["status"] == "completed"
            && frame["params"]["update"]["rawInput"]["narrative"] == REPORT_RECOVERY_NARRATIVE
    }));
    assert_shipped_cleanup(&ev, Liveness::Gone);
}

#[cfg(unix)]
#[test]
fn an_acp_child_can_explicitly_decline_the_one_report_recovery_prompt() {
    assert_eq!(REPORT_DECLINED_SENTINEL.len(), 22);
    let ev = drive_shipped_report_recovery_path(ReportRecoveryReply::Decline);

    assert!(!ev.timed_out, "decline run exceeded {RUN_BOUND:?}");
    assert_eq!(
        ev.code,
        Some(0),
        "the root must handle an explicit decline and exit normally: {}",
        ev.stderr
    );
    assert!(
        !ev.stderr.contains("not one of the") && !ev.stderr.contains("spawn was refused"),
        "the answered list call must satisfy the root's semantic guard: {}",
        ev.stderr
    );

    let persisted = ev
        .persisted
        .as_ref()
        .expect("the explicitly declined contract is persisted");
    let [value] = persisted.as_slice() else {
        panic!("one child must produce one contract: {persisted:#?}")
    };
    let contract: TaskContract = serde_json::from_value(value.clone())
        .expect("the explicitly declined contract deserializes");
    let completion = contract
        .completion
        .as_ref()
        .expect("an explicit decline is terminal");
    assert_eq!(completion.status, ExitStatus::Unreported);
    assert!(completion.narrative.is_none());
    assert_eq!(contract.timestamps.reported, None);
    assert_eq!(
        completion.exit.description,
        REPORT_DECLINED_EXIT_DESCRIPTION
    );

    let tree = ev
        .journal
        .as_ref()
        .expect("the explicitly declined journal replays");
    let root = tree.roots()[0];
    let child = tree.children(&root.agent_id)[0];
    assert_eq!(child.state, NodeState::Exited(ExitStatus::Unreported));
    assert_eq!(child.contracts.len(), 1);
    assert_eq!(child.contracts[0].status, Some(ExitStatus::Unreported));

    let events = ev
        .child_events
        .as_ref()
        .expect("the explicitly declined child events replay");
    let terminal_exit = match events.last().map(|event| &event.payload) {
        Some(Payload::Lifecycle(Lifecycle::Exited {
            status: ExitStatus::Unreported,
            exit,
        })) => exit,
        terminal => panic!("the child must durably exit Unreported: {terminal:#?}"),
    };
    assert_eq!(terminal_exit.description, REPORT_DECLINED_EXIT_DESCRIPTION);
    let frames = events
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
    let message_chunks = frames
        .iter()
        .filter(|frame| frame["params"]["update"]["sessionUpdate"] == "agent_message_chunk")
        .map(|frame| {
            frame["params"]["update"]["content"]["text"]
                .as_str()
                .expect("an ACP message chunk carries text")
        })
        .collect::<Vec<_>>();
    assert_eq!(message_chunks, [REPORT_DECLINED_SENTINEL]);
    assert_eq!(message_chunks.join(""), REPORT_DECLINED_SENTINEL);
    assert!(
        !frames.iter().any(|frame| {
            frame["params"]["update"]["sessionUpdate"] == "tool_call"
                && frame["params"]["update"]["title"] == "marion_report"
        }),
        "an explicit decline must contain no report call: {frames:#?}"
    );

    let list_call_id = format!("{REPORT_DECLINED_ROOT_CALL_PREFIX}_01");
    let listed = codex_call_result(&ev.requests, &list_call_id);
    assert!(
        listed.contains("marion: 1 child agent of yours")
            && listed.contains(&child.agent_id.0)
            && listed.contains("acp-opencode")
            && listed.contains("finished (Unreported)"),
        "list must truthfully report the explicitly declined child: {listed}"
    );
    assert!(ev.worktree_left.is_none());
    assert!(!ev.agent_worktree_link_left);
    assert_shipped_cleanup(&ev, Liveness::Gone);
}

#[cfg(unix)]
#[test]
fn a_user_can_interrupt_a_live_acp_child_from_the_shipped_tree() {
    use ratatui::style::Modifier;
    use std::io::Write;

    let fake = scratch("tree-cancel-acp");
    let bin = fake.join("bin");
    let control_path = fake.join("control.fifo");
    let witness_path = fake.join("witness.fifo");
    let cancel_wire_path = fake.join("cancel-wire.jsonl");
    let fake_pid_path = fake.join("fake.pid");
    let mut control = retained_fifo(&control_path);
    let mut witness = retained_fifo(&witness_path);
    fake_cancellable_opencode(&bin, pinned_version("opencode"));
    let inherited_path = std::env::var_os("PATH").unwrap_or_default();
    let command_path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&inherited_path)))
            .expect("the fake PATH joins");
    let mut panic_release = control.try_clone().expect("the control FIFO clones");
    let panic_pid = fake_pid_path.clone();

    let ev = drive_shipped_path_configured(
        0,
        shipped_cancel_script(),
        |command| {
            command
                .env("PATH", &command_path)
                .env("MARION_TEST_CONTROL_FIFO", &control_path)
                .env("MARION_TEST_WITNESS_FIFO", &witness_path)
                .env("MARION_TEST_CANCEL_WIRE", &cancel_wire_path)
                .env("MARION_TEST_FAKE_PID", &fake_pid_path);
        },
        move || {
            let _ = panic_release.write_all(b"cancel\n");
            if let Ok(pid) = std::fs::read_to_string(&panic_pid)
                .map(|pid| pid.trim().to_string())
                .and_then(|pid| {
                    pid.parse::<i32>()
                        .map_err(|error| std::io::Error::other(error.to_string()))
                })
                && liveness(pid) == Liveness::Alive
            {
                kill_hard(pid);
            }
        },
        move |live| {
            assert_eq!(
                fifo_line(&mut witness, "session/prompt receipt"),
                "prompt-seen"
            );
            let journal = read_path(&live.project.journal()).expect("the held journal replays");
            let root = journal.roots()[0];
            let child = journal.children(&root.agent_id)[0];
            assert_eq!(child.state, NodeState::Spawning);
            assert_eq!(child.reap_state, ReapState::Live);
            let root_pid = root.pid.expect("the root has a recorded pid");
            let child_pid = child.pid.expect("the ACP child has a recorded pid");
            let child_id = child.agent_id.0.clone();
            assert_eq!(liveness(root_pid), Liveness::Alive);
            assert_eq!(liveness(child_pid), Liveness::Alive);

            let operator = TreeOperator::open(live.dir, live.repo, live.state);
            let render = || marion_term::render(&operator.term());
            assert!(
                wait_until(TREE_BOUND, || {
                    let term = operator.term();
                    term.on_alt_screen()
                        && buffer_columns(&render(), 1, 0, marion_tui::tree::TREE_COLUMN)
                            .ends_with("[spawning]")
                        && buffer_row(&render(), TREE_SIZE.rows - 1).contains(" interrupt ")
                }),
                "the shipped tree never painted the interruptible live ACP child"
            );
            operator.type_in(b"j");
            assert!(
                wait_until(TREE_BOUND, || selected_style(
                    &render(),
                    1,
                    Modifier::REVERSED
                )),
                "the operator could not select the live ACP child"
            );
            let selected = render();
            let child_row = buffer_columns(&selected, 1, 0, marion_tui::tree::TREE_COLUMN);
            let child_token = assert_named_tree_row(
                &child_row,
                "  └ ",
                &child_id,
                CHILD_DISPLAY_NAME,
                "spawning",
            );
            assert_action_strip(
                &selected,
                &["interrupt", "fork", "view", "token_deltas", "usage"],
            );

            operator.type_in(b"i");
            assert_eq!(
                fifo_line(&mut witness, "the tree's cancel request"),
                "cancel-seen"
            );
            let pending = read_path(&live.project.journal()).expect("the pending journal replays");
            let pending_child = pending
                .get(&AgentId(child_id.clone()))
                .expect("the selected child remains while cancel is pending");
            assert_eq!(pending_child.state, NodeState::Spawning);
            assert!(pending_child.contracts.is_empty());
            let pending_screen = render();
            assert_eq!(
                buffer_columns(&pending_screen, 1, 0, marion_tui::tree::TREE_COLUMN),
                child_row,
                "the UI claimed cancellation before the ACP response was durable"
            );
            assert!(selected_style(&pending_screen, 1, Modifier::REVERSED));

            control.write_all(b"cancel\n").unwrap();
            let cancelled_prefix = format!("  └ {child_token} · ");
            let cancelled_suffix = " [exited:cancelled]";
            assert!(
                wait_until(TREE_BOUND, || {
                    let screen = render();
                    let row = buffer_columns(&screen, 1, 0, marion_tui::tree::TREE_COLUMN);
                    row.starts_with(&cancelled_prefix)
                        && row.ends_with(cancelled_suffix)
                        && selected_style(&screen, 1, Modifier::REVERSED)
                }),
                "the durable Cancelled transition never reached the selected identity"
            );
            let cancelled = render();
            let final_row = buffer_columns(&cancelled, 1, 0, marion_tui::tree::TREE_COLUMN);
            assert!(
                final_row.starts_with(&cancelled_prefix) && final_row.ends_with(cancelled_suffix),
                "the selected child identity or terminal state changed: {final_row:?}"
            );
            assert!(selected_style(&cancelled, 1, Modifier::REVERSED));

            operator.type_in(b"q");
            assert!(
                wait_until(TREE_BOUND, || operator.exit_status().is_some()),
                "the cancelled-run tree viewer did not reap"
            );
            assert!(
                wait_until(TREE_BOUND, || liveness(child_pid) == Liveness::Gone),
                "the cancelled ACP child process was not reaped"
            );
        },
    );

    assert!(
        !ev.timed_out,
        "cancelled shipped run exceeded {RUN_BOUND:?}"
    );
    assert_eq!(
        ev.code,
        Some(0),
        "the parent handled the cancelled child and exited normally: {}",
        ev.stderr
    );
    assert!(
        !ev.stderr.contains("not one of the") && !ev.stderr.contains("spawn was refused"),
        "the answered list call must satisfy the root's semantic guard: {}",
        ev.stderr
    );
    let persisted = ev.persisted.as_ref().expect("the contract walk succeeds");
    assert_eq!(persisted.len(), 1, "one child produces one contract");
    let contract: TaskContract = serde_json::from_value(persisted[0].clone()).unwrap();
    let completion = contract
        .completion
        .as_ref()
        .expect("cancellation is terminal");
    assert_eq!(completion.status, ExitStatus::Cancelled);
    assert!(completion.changed_paths.is_empty());
    assert!(completion.scope_violations.is_empty());
    assert!(completion.scope_enforced);
    assert!(
        completion
            .diff
            .as_ref()
            .is_none_or(|diff| diff.value.is_empty())
    );

    let tree = ev.journal.as_ref().expect("the terminal journal replays");
    assert_eq!(tree.nodes().len(), 2);
    assert!(tree.unresolved().is_empty());
    let root = tree.roots()[0];
    let child = tree.children(&root.agent_id)[0];
    assert_eq!(root.state, NodeState::Exited(ExitStatus::Ok));
    assert_eq!(child.state, NodeState::Exited(ExitStatus::Cancelled));
    assert_eq!(child.contracts.len(), 1, "ContractPersisted must replay");
    assert_eq!(child.contracts[0].task_id, contract.task_id);
    assert_eq!(child.contracts[0].requester, root.agent_id);
    assert_eq!(child.contracts[0].status, Some(ExitStatus::Cancelled));
    assert_eq!(contract.requester, root.agent_id);

    let events = ev
        .child_events
        .as_ref()
        .expect("the ACP event stream reads");
    assert!(matches!(
        events.first().map(|event| &event.payload),
        Some(Payload::Lifecycle(Lifecycle::Opened))
    ));
    assert!(matches!(
        events.last().map(|event| &event.payload),
        Some(Payload::Lifecycle(Lifecycle::Exited {
            status: ExitStatus::Cancelled,
            ..
        }))
    ));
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
    one_acp_response(&acp_frames, 0, "initialize").unwrap();
    let opened = one_acp_response(&acp_frames, 1, "session/new").unwrap().1;
    let session_id = opened["result"]["sessionId"]
        .as_str()
        .expect("session/new returns an id");
    let prompted = one_acp_response(&acp_frames, 2, "session/prompt")
        .unwrap()
        .1;
    assert_eq!(prompted["result"]["stopReason"], "cancelled");

    let cancel_frames = std::fs::read_to_string(&cancel_wire_path)
        .expect("the fake recorded its ACP stdin")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("recorded ACP stdin is JSON"))
        .collect::<Vec<_>>();
    let cancels = cancel_frames
        .iter()
        .filter(|frame| frame["method"] == "session/cancel")
        .collect::<Vec<_>>();
    let [cancel] = cancels.as_slice() else {
        panic!("exactly one session/cancel must cross the fake ACP stdin: {cancel_frames:#?}")
    };
    assert!(
        cancel.get("id").is_none(),
        "session/cancel is a notification"
    );
    assert_eq!(cancel["params"]["sessionId"], session_id);

    let spawn_call_id = format!("{CANCEL_ROOT_CALL_PREFIX}_00");
    let list_call_id = format!("{CANCEL_ROOT_CALL_PREFIX}_01");
    let root_requests = ev
        .requests
        .iter()
        .filter(|request| request["wire"] == "responses" && carries(&request["body"], ROOT_MARKER))
        .collect::<Vec<_>>();
    assert_eq!(
        root_requests.len(),
        3,
        "the root must request spawn, then list, then its final text: {root_requests:#?}"
    );
    let final_input = root_requests
        .last()
        .and_then(|request| request["body"]["input"].as_array())
        .expect("the final Responses request carries the root transcript");
    let root_calls = final_input
        .iter()
        .filter(|item| item["type"] == "function_call" && item["namespace"] == "mcp__marion")
        .collect::<Vec<_>>();
    let [spawn_call, list_call] = root_calls.as_slice() else {
        panic!("the final root transcript must carry exactly spawn then list: {root_calls:#?}")
    };
    assert_eq!(spawn_call["call_id"].as_str(), Some(spawn_call_id.as_str()));
    assert_eq!(spawn_call["name"], "spawn");
    let spawn_args: Value = serde_json::from_str(
        spawn_call["arguments"]
            .as_str()
            .expect("the spawn arguments are JSON text"),
    )
    .expect("the spawn arguments parse");
    assert_eq!(spawn_args["agent_type"], "acp-opencode");
    assert_eq!(spawn_args["name"], CHILD_DISPLAY_NAME);
    assert_eq!(list_call["call_id"].as_str(), Some(list_call_id.as_str()));
    assert_eq!(list_call["name"], "list");
    assert_eq!(
        serde_json::from_str::<Value>(
            list_call["arguments"]
                .as_str()
                .expect("the list arguments are JSON text")
        )
        .expect("the list arguments parse"),
        json!({})
    );
    let output_ids = final_input
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .filter_map(|item| item["call_id"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        output_ids,
        vec![spawn_call_id.as_str(), list_call_id.as_str()],
        "both calls must be answered in authored order"
    );

    let spawn_result = codex_call_result(&ev.requests, &spawn_call_id);
    assert!(
        spawn_result.starts_with("marion: the acp child was cancelled"),
        "the parent must receive cancellation as the spawn result: {spawn_result}"
    );
    let returned: TaskContract = serde_json::from_str(
        spawn_result
            .split_once("\n\n")
            .map(|(_, contract)| contract)
            .expect("a cancelled spawn returns its persisted contract after the diagnosis"),
    )
    .expect("the root received a TaskContract");
    assert_eq!(returned, contract);
    let listed = codex_call_result(&ev.requests, &list_call_id);
    assert!(
        listed.contains("marion: 1 child agent of yours")
            && listed.contains(&child.agent_id.0)
            && listed.contains("acp-opencode")
            && listed.contains("finished (Cancelled)"),
        "list must truthfully report the cancelled descendant: {listed}"
    );
    assert!(ev.worktree_left.is_none());
    assert!(!ev.agent_worktree_link_left);
    assert_shipped_cleanup(&ev, Liveness::Gone);
}

/// The runnable M5 slice: the shipped tree opens over the shipped Codex -> real MCP spawn ->
/// OpenCode ACP run while both nodes are genuinely alive, accepts operator navigation on a real
/// PTY, and quits the viewer while the ongoing root and child work stays live.
#[test]
fn a_user_can_open_navigate_and_quit_the_live_root_child_tree() {
    use ratatui::style::Modifier;

    let ev = drive_shipped_path_while(|live| {
        assert!(
            live.gate.parked() > 0,
            "the panic-safe run owner must still hold the ACP turn during inspection"
        );
        assert!(
            live.paths.socket().exists(),
            "the live supervisor serves a socket"
        );
        let identity_before =
            read_identity(live.paths).expect("the live supervisor has an identity");

        let journal = read_path(&live.project.journal()).expect("the live journal replays");
        assert_eq!(journal.nodes().len(), 2, "one live root and one live child");
        assert_eq!(
            journal.unresolved().len(),
            2,
            "both live nodes have no terminal fate on record yet"
        );
        let roots = journal.roots();
        assert_eq!(roots.len(), 1, "the live forest has one root");
        let root = roots[0];
        let children = journal.children(&root.agent_id);
        assert_eq!(children.len(), 1, "the live root has one ACP child");
        let child = children[0];
        assert_eq!(root.parent_id(), None);
        assert_eq!(root.depth(), Some(0));
        assert_eq!(root.agent_type(), Some("codex-impl"));
        assert_eq!(root.harness(), Some(Harness::Codex));
        assert_eq!(
            root.intent
                .as_ref()
                .and_then(|intent| intent.name.as_deref()),
            Some(ROOT_DISPLAY_NAME),
            "the root CLI name must already be durable while the process is live"
        );
        assert_eq!(child.parent_id(), Some(&root.agent_id));
        assert_eq!(child.depth(), Some(1));
        assert_eq!(child.agent_type(), Some("acp-opencode"));
        assert_eq!(child.harness(), Some(Harness::Acp));
        assert_eq!(
            child
                .intent
                .as_ref()
                .and_then(|intent| intent.name.as_deref()),
            Some(CHILD_DISPLAY_NAME),
            "the MCP child name must already be durable while the process is live"
        );
        let root_pid = root.pid.expect("the live root has a recorded pid");
        let child_pid = child.pid.expect("the live child has a recorded pid");
        assert_ne!(root_pid, child_pid);
        for (name, node, pid) in [("root", root, root_pid), ("child", child, child_pid)] {
            assert!(
                node.spawn_confirmed,
                "the live {name} was durably confirmed"
            );
            assert_eq!(
                node.state,
                NodeState::Spawning,
                "Spawned confirms the pid but does not itself invent a Running transition"
            );
            assert_eq!(
                node.reap_state,
                ReapState::Live,
                "the live {name} reap state"
            );
            assert_eq!(liveness(pid), Liveness::Alive, "the live {name} process");
        }
        let root_id = root.agent_id.0.clone();
        let child_id = child.agent_id.0.clone();

        let operator = TreeOperator::open(live.dir, live.repo, live.state);
        assert!(
            wait_until(TREE_BOUND, || {
                let term = operator.term();
                if !term.on_alt_screen() || term.size() != marion_term::Size::new(96, 12) {
                    return false;
                }
                let buffer = marion_term::render(&term);
                let root_row = buffer_columns(&buffer, 0, 0, marion_tui::tree::TREE_COLUMN);
                let child_row = buffer_columns(&buffer, 1, 0, marion_tui::tree::TREE_COLUMN);
                root_row.ends_with("[spawning]")
                    && child_row.ends_with("[spawning]")
                    && buffer_row(&buffer, TREE_SIZE.rows - 1).contains(" token_deltas ")
            }),
            "the shipped tree never painted the two live rows and complete action strip"
        );

        let initial = operator.term();
        assert_eq!(initial.size(), marion_term::Size::new(96, 12));
        assert!(
            initial.on_alt_screen(),
            "the live tree uses the alternate screen"
        );
        let initial = marion_term::render(&initial);
        let root_row = buffer_columns(&initial, 0, 0, marion_tui::tree::TREE_COLUMN);
        let child_row = buffer_columns(&initial, 1, 0, marion_tui::tree::TREE_COLUMN);
        let root_token =
            assert_named_tree_row(&root_row, "", &root_id, ROOT_DISPLAY_NAME, "spawning");
        let child_token = assert_named_tree_row(
            &child_row,
            "  └ ",
            &child_id,
            CHILD_DISPLAY_NAME,
            "spawning",
        );
        assert_ne!(
            root_token, child_token,
            "distinct live AgentIds need distinct visible tokens"
        );
        assert_ne!(root_row, child_row, "root and child are distinct rows");
        assert!(
            selected_style(&initial, 0, Modifier::REVERSED),
            "the initially selected root is reversed across the whole tree column"
        );
        assert!(
            !selected_style(&initial, 1, Modifier::REVERSED),
            "the child is not initially selected"
        );
        assert!(
            buffer_columns(&initial, 0, marion_tui::tree::TREE_COLUMN, TREE_SIZE.cols)
                .contains("enter  attach to the selected node"),
            "Enter is advertised as a full-screen attach"
        );
        assert!(
            buffer_columns(&initial, 1, marion_tui::tree::TREE_COLUMN, TREE_SIZE.cols)
                .contains("i interrupt  j/k move  tab focus  q quit"),
            "the live screen shows every interrupt, navigation, focus, and quit hint"
        );
        assert_action_strip(&initial, &[]);

        // Exactly Tab, j, Tab, j. Ordered PTY input makes the root selection after the second Tab
        // the causal proof that the first j was consumed while content had focus and was ignored.
        operator.type_in(b"\t");
        assert!(
            wait_until(TREE_BOUND, || {
                let buffer = marion_term::render(&operator.term());
                selected_style(&buffer, 0, Modifier::BOLD)
                    && !selected_style(&buffer, 0, Modifier::REVERSED)
            }),
            "Tab did not move focus to content and render the root selection bold"
        );
        operator.type_in(b"j");
        operator.type_in(b"\t");
        assert!(
            wait_until(TREE_BOUND, || {
                let buffer = marion_term::render(&operator.term());
                selected_style(&buffer, 0, Modifier::REVERSED)
                    && !selected_style(&buffer, 1, Modifier::REVERSED)
            }),
            "content-focus j moved the cursor, or the second Tab did not return focus to the tree"
        );
        operator.type_in(b"j");
        assert!(
            wait_until(TREE_BOUND, || {
                let buffer = marion_term::render(&operator.term());
                selected_style(&buffer, 1, Modifier::REVERSED)
                    && buffer_row(&buffer, TREE_SIZE.rows - 1).contains(" fork ")
            }),
            "tree-focus j did not select the ACP child"
        );
        let child_selected = marion_term::render(&operator.term());
        assert_action_strip(
            &child_selected,
            &[
                "interrupt",
                "fork",
                "resume",
                "view",
                "token_deltas",
                "usage",
            ],
        );

        assert!(
            live.gate.parked() > 0,
            "navigation must not release the ACP turn"
        );
        assert_eq!(liveness(root_pid), Liveness::Alive);
        assert_eq!(liveness(child_pid), Liveness::Alive);
        operator.type_in(b"q");
        let mut tree_status = None;
        assert!(
            wait_until(TREE_BOUND, || {
                tree_status = operator.exit_status();
                tree_status.is_some()
            }),
            "q did not close the shipped tree"
        );
        let tree_status = tree_status.expect("the tree status was observed");
        assert!(
            tree_status.success(),
            "the shipped tree exited: {tree_status:?}"
        );
        let restored = operator.term();
        assert!(
            !restored.on_alt_screen(),
            "q must restore the operator's main screen"
        );
        assert!(
            tree_cast_records(&operator.cast)
                .iter()
                .any(|(code, _)| code == "o"),
            "the real PTY produced decoded asciicast output events"
        );

        // The user-visible guarantee: q owns only the viewer. The run's synchronous spawn, both
        // processes, and the same serving supervisor remain live, so ongoing work was not ended.
        assert!(
            live.gate.parked() > 0,
            "q must not release the held child turn"
        );
        assert_eq!(liveness(root_pid), Liveness::Alive, "q killed the root");
        assert_eq!(liveness(child_pid), Liveness::Alive, "q killed the child");
        assert!(
            live.paths.socket().exists(),
            "q removed the live supervisor socket"
        );
        let identity_after = read_identity(live.paths).expect("q leaves the supervisor serving");
        assert_eq!(
            identity_after.pid, identity_before.pid,
            "q replaced the supervisor"
        );
        let after_q = read_path(&live.project.journal()).expect("the post-q journal replays");
        assert_eq!(after_q.nodes().len(), 2);
        assert!(after_q.nodes().iter().all(|node| {
            node.state == NodeState::Spawning && node.reap_state == ReapState::Live
        }));
        let after_root = after_q.roots()[0];
        let after_child = after_q.children(&after_root.agent_id)[0];
        assert_eq!(
            after_root
                .intent
                .as_ref()
                .and_then(|intent| intent.name.as_deref()),
            Some(ROOT_DISPLAY_NAME)
        );
        assert_eq!(
            after_child
                .intent
                .as_ref()
                .and_then(|intent| intent.name.as_deref()),
            Some(CHILD_DISPLAY_NAME)
        );
    });

    assert_shipped_evidence(&ev);
}

/// Shared so the live tree acceptance ends at the same production contract/journal/cleanup
/// verdict as the direct shipped-path acceptance, rather than weakening the second half of the
/// run after proving its interactive middle.
fn assert_shipped_evidence(ev: &ShippedEvidence) {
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
                        && item["arguments"]
                            .as_str()
                            .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
                            .is_some_and(|arguments| arguments["name"] == CHILD_DISPLAY_NAME)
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
    assert_eq!(
        root.intent
            .as_ref()
            .and_then(|intent| intent.name.as_deref()),
        Some(ROOT_DISPLAY_NAME),
        "root display metadata survives terminal journal replay"
    );
    assert_eq!(child.parent_id(), Some(&root.agent_id));
    assert_eq!(child.agent_type(), Some("acp-opencode"));
    assert_eq!(child.harness(), Some(Harness::Acp));
    assert_eq!(child.depth(), Some(1));
    assert_eq!(
        child
            .intent
            .as_ref()
            .and_then(|intent| intent.name.as_deref()),
        Some(CHILD_DISPLAY_NAME),
        "child display metadata survives terminal journal replay"
    );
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
    let initialize = one_acp_response(&acp_frames, 0, "initialize").unwrap().1;
    let derived = AgentHandshake::parse(&initialize.to_string())
        .expect("the correlated initialize parses")
        .capability_retractions();
    assert_eq!(
        child.capability_retractions,
        Some(derived),
        "replay must retain the refinement derived from that exact correlated initialize"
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
    assert_shipped_cleanup(ev, Liveness::Gone);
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

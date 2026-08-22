//! One user-runnable process boundary: packaged provider → shipped Marion → real Codex root/child.
//!
//! Cargo exposes `CARGO_BIN_EXE_*` only for the package under test, so this supervisor integration
//! builds `marion-canned` from its owning package into a fresh, scratch-owned target.

use std::fs::{self, File};
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use marion_core::contract::{ExitStatus, TaskContract, Workspace};
use marion_core::event::{Lifecycle, Payload};
use marion_core::harness::Harness;
use marion_core::journal::{RecordKind, decode};
use marion_core::node::NodeState;
use marion_core::paths::ProjectDir;
use marion_core::registry::Replay;
use marion_provider::script::{
    CODEX_OPENCODE_GEMINI_CHILD_MARKER, CODEX_OPENCODE_GEMINI_GRANDCHILD_MARKER,
    CODEX_OPENCODE_GEMINI_ROOT_MARKER, CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO,
    ROOT_CALL_ID,
};
use marion_provider::{CODEX_ROOT_CODEX_CHILD_SCENARIO, CODEX_ROOT_MARKER, Script};
use marion_supervisor::events::EventReader;
use marion_supervisor::journal::read_path;
use marion_supervisor::run::{CommandOutput, run_bounded};
use marion_supervisor::socket::{project_root, read_identity, socket_paths};
use marion_supervisor::spawn::SpawnError;
use marion_testsupport::{
    Liveness, PINNED_HARNESSES, Scratch, fixture_repo, git, judge, kill_hard, liveness, on_path,
    persisted_contracts, pinned_version, scratch, survivors, sweep,
};
use serde_json::Value;

unsafe extern "C" {
    fn getuid() -> u32;
    fn getpgrp() -> i32;
}

const BUILD_BOUND: Duration = Duration::from_secs(300);
const RUN_BOUND: Duration = Duration::from_secs(180);
const WAIT_BOUND: Duration = Duration::from_secs(15);
const CLEAN_BOUND: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);
const CHILD_FILE: &str = "src/marion_m1.txt";
const CHILD_LINE: &str = "marion M1: written by the canned codex child";
const RECURSIVE_CHILD_FILE: &str = "src/marion_recursive_child.txt";
const RECURSIVE_CHILD_LINE: &str = "marion recursive: written by the canned opencode child";
const RECURSIVE_CHILD_NARRATIVE: &str =
    "The OpenCode child wrote its marker and the Gemini grandchild reported successfully.";
const RECURSIVE_GRANDCHILD_FILE: &str = "src/marion_recursive_grandchild.txt";
const RECURSIVE_GRANDCHILD_LINE: &str = "marion recursive: written by the canned gemini grandchild";
const RECURSIVE_GRANDCHILD_NARRATIVE: &str =
    "The Gemini grandchild wrote its recursive marker and is reporting back.";

fn wait_until(bound: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + bound;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

fn admitted_version_line(program: &str) -> String {
    assert!(
        on_path(program),
        "put real admitted {program} {} on PATH",
        pinned_version(program)
    );
    let output = Command::new(program)
        .arg("--version")
        .output()
        .expect("the admitted harness version can be re-read");
    let line = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let authority = PINNED_HARNESSES
        .iter()
        .find(|entry| entry.program == program)
        .expect("the admitted harness has one version authority");
    assert_eq!(pinned_version(program), authority.accepted[0]);
    assert!(
        authority
            .accepted
            .iter()
            .any(|accepted| { line.split_whitespace().any(|token| token == *accepted) })
    );
    line
}

fn build_packaged_provider(target: &Path) -> PathBuf {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("supervisor is below the workspace");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = run_bounded(
        Command::new(cargo)
            .args([
                "build",
                "--locked",
                "--offline",
                "--manifest-path",
                &workspace.join("Cargo.toml").to_string_lossy(),
                "-p",
                "marion-provider",
                "--bin",
                "marion-canned",
            ])
            .env("CARGO_TARGET_DIR", target)
            .current_dir(workspace)
            .stdin(Stdio::null()),
        BUILD_BOUND,
    )
    .expect("the owned offline Cargo build starts");
    assert!(!out.timed_out, "provider build timed out");
    assert!(
        !out.capture_truncated,
        "provider build pipes never reached EOF"
    );
    assert_eq!(
        out.code,
        Some(0),
        "provider build failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let binary = target
        .join("debug")
        .join(format!("marion-canned{}", std::env::consts::EXE_SUFFIX));
    assert!(binary.is_file(), "missing {}", binary.display());
    binary
}

/// Provider readiness must be inspected while it is live, so this direct child needs its own
/// minimal owner. Drop always terminates and synchronously reaps it.
struct Provider {
    child: Option<Child>,
    pid: i32,
    addr: SocketAddr,
    base_url: String,
}

impl Provider {
    fn start(binary: &Path, reqlog: &Path, stderr_path: &Path, scenario: &str) -> Self {
        let stderr = File::create(stderr_path).expect("provider stderr is owned");
        let child = Command::new(binary)
            .env("MARION_CANNED_PORT", "0")
            .env("MARION_CANNED_REQLOG", reqlog)
            .env("MARION_CANNED_SCENARIO", scenario)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr))
            .spawn()
            .expect("packaged provider starts");
        let pid = child.id() as i32;
        let mut owner = Self {
            child: Some(child),
            pid,
            addr: ([127, 0, 0, 1], 1).into(),
            base_url: String::new(),
        };
        let mut ready = None;
        assert!(
            wait_until(WAIT_BOUND, || {
                if let Some(status) = owner
                    .child
                    .as_mut()
                    .expect("provider remains owned")
                    .try_wait()
                    .expect("provider can be polled")
                {
                    panic!("provider exited before readiness: {status}");
                }
                let log = fs::read_to_string(stderr_path).unwrap_or_default();
                ready = log
                    .split_inclusive('\n')
                    .filter_map(|line| line.strip_suffix('\n'))
                    .find_map(|line| {
                        let rest = line.strip_prefix("marion-canned listening on ")?;
                        let (addr, rest) = rest.split_once(" (base_url ")?;
                        let (base_url, announced_log) = rest.split_once(") reqlog ")?;
                        if Path::new(announced_log) != reqlog {
                            return None;
                        }
                        Some((addr.parse::<SocketAddr>().ok()?, base_url.to_string()))
                    });
                ready.is_some()
            }),
            "provider emitted no valid readiness record:\n{}",
            fs::read_to_string(stderr_path).unwrap_or_default()
        );
        let (addr, base_url) = ready.expect("readiness was observed");
        assert!(addr.ip().is_loopback());
        assert_ne!(addr.port(), 0);
        assert_eq!(base_url, format!("http://{addr}/v1"));
        owner.addr = addr;
        owner.base_url = base_url;
        owner
    }

    fn stop(&mut self) -> io::Result<()> {
        if let Some(child) = self.child.as_mut() {
            if child.try_wait()?.is_none() {
                let _ = child.kill();
            }
            child.wait()?;
            self.child.take();
        }
        Ok(())
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        let _ = self.stop();
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            if child.wait().is_ok() {
                self.child.take();
            }
        }
    }
}

/// Own the bounded run and every observed process until cleanup is proved. Scratch is deliberately
/// retained when a witness fails, because its path is the remaining process-discovery authority.
struct SmokeOwner {
    scratch: Option<Scratch>,
    needle: String,
    run: Option<JoinHandle<Result<CommandOutput, SpawnError>>>,
    processes: Vec<i32>,
    process_groups: Vec<i32>,
    clean: bool,
}

impl SmokeOwner {
    fn new(scratch: Scratch) -> Self {
        Self {
            needle: scratch.to_string_lossy().into_owned(),
            scratch: Some(scratch),
            run: None,
            processes: Vec::new(),
            process_groups: Vec::new(),
            clean: false,
        }
    }

    fn own_run(&mut self, run: JoinHandle<Result<CommandOutput, SpawnError>>) {
        assert!(self.run.is_none(), "the Marion run is owned once");
        self.run = Some(run);
    }

    fn join_run(&mut self) -> Option<Result<CommandOutput, String>> {
        self.run.take().map(|run| match run.join() {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(_) => Err("bounded Marion owner panicked".into()),
        })
    }

    fn capture_process(&mut self, pid: i32, owns_group: bool) {
        if pid <= 0 {
            return;
        }
        if !self.processes.contains(&pid) {
            self.processes.push(pid);
        }
        if owns_group && !self.process_groups.contains(&pid) {
            self.process_groups.push(pid);
        }
    }

    fn witness(&self) -> Result<(), String> {
        let live = self
            .processes
            .iter()
            .map(|pid| (*pid, liveness(*pid)))
            .filter(|(_, state)| *state != Liveness::Gone)
            .collect::<Vec<_>>();
        let groups = process_group_members(&self.process_groups)?;
        let leaked = catch_unwind(AssertUnwindSafe(|| survivors(&self.needle)))
            .map_err(|_| "scratch-path process witness panicked".to_string())?;
        if live.is_empty() && groups.is_empty() && leaked.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "live={live:?} groups={groups:?} scratch={leaked:?}"
            ))
        }
    }

    fn finish(&mut self) -> Result<(), String> {
        let initial = self.witness();
        if initial.is_err() {
            let own_group = unsafe { getpgrp() };
            for pgid in &self.process_groups {
                if *pgid > 1 && *pgid != own_group {
                    kill_hard(-*pgid);
                }
            }
            for pid in &self.processes {
                if *pid > 1 {
                    kill_hard(*pid);
                }
            }
            let _ = catch_unwind(AssertUnwindSafe(|| sweep(&self.needle)));
        }
        let _ = self.join_run();
        if initial.is_err() {
            let _ = wait_until(CLEAN_BOUND, || self.witness().is_ok());
        }
        let final_witness = self.witness();
        self.clean = final_witness.is_ok();
        final_witness
    }
}

impl Drop for SmokeOwner {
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
            std::mem::forget(scratch);
        }
    }
}

fn supervisor_exited(path: &Path) -> Result<bool, String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        if line.last() != Some(&b'\n') {
            break;
        }
        let record = decode(&line[..line.len() - 1])
            .ok_or_else(|| "invalid complete journal record".to_string())?;
        if matches!(record.kind, RecordKind::SupervisorExited(_)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_requests(path: &Path) -> Result<Vec<Value>, String> {
    fs::read_to_string(path)
        .map_err(|error| error.to_string())?
        .lines()
        .map(|line| serde_json::from_str(line).map_err(|error| error.to_string()))
        .collect()
}

fn returned_contract(requests: &[Value]) -> TaskContract {
    returned_responses_contract(requests, CODEX_ROOT_MARKER, ROOT_CALL_ID)
}

fn returned_responses_contract(requests: &[Value], marker: &str, call_id: &str) -> TaskContract {
    let output = requests
        .iter()
        .rev()
        .filter(|request| request["body"].to_string().contains(marker))
        .filter_map(|request| request["body"]["input"].as_array())
        .flatten()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == call_id)
        .and_then(|item| item["output"].as_str())
        .expect("Responses request carries its spawn result");
    let blocks: Value = serde_json::from_str(
        output
            .split_once("\nOutput:\n")
            .expect("Codex MCP result frame")
            .1,
    )
    .expect("Codex MCP blocks are JSON");
    let json = blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<String>();
    serde_json::from_str(&json).expect("spawn result is a TaskContract")
}

fn returned_openai_contract(requests: &[Value], marker: &str, call_id: &str) -> TaskContract {
    let content = requests
        .iter()
        .rev()
        .filter(|request| {
            request["wire"] == "openai" && request["body"].to_string().contains(marker)
        })
        .filter_map(|request| request["body"]["messages"].as_array())
        .flatten()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == call_id)
        .and_then(|message| message["content"].as_str())
        .expect("OpenCode request carries its spawn result");
    serde_json::from_str(content).expect("OpenCode spawn result is a TaskContract")
}

fn process_group_members(pgids: &[i32]) -> Result<Vec<String>, String> {
    let out = Command::new("ps")
        .args(["-axo", "pgid=,command="])
        .output()
        .map_err(|error| error.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let pgid = line.split_whitespace().next()?.parse::<i32>().ok()?;
            pgids.contains(&pgid).then(|| line.to_string())
        })
        .collect())
}

struct SmokeEvidence {
    _cleanup: SmokeOwner,
    repo: PathBuf,
    project: ProjectDir,
    requests: Vec<Value>,
    contracts: Vec<Value>,
    replay: Replay,
    node_pids: Vec<i32>,
}

fn run_smoke(label: &str, scenario: &str, prompt: &str, timeout: &str) -> SmokeEvidence {
    let scratch = scratch(label);
    let dir = scratch.to_path_buf();
    let provider_binary = build_packaged_provider(&dir.join("packaged-target"));
    let repo = fixture_repo(&dir);
    let state = dir.join("state");
    fs::create_dir_all(&state).expect("fresh state directory");
    let canonical_repo = project_root(&repo);
    let project = ProjectDir::new(&state, &canonical_repo);
    let paths = socket_paths(&state, &canonical_repo, unsafe { getuid() });
    let mut cleanup = SmokeOwner::new(scratch);
    let reqlog = dir.join("provider-requests.jsonl");
    let mut provider = Provider::start(
        &provider_binary,
        &reqlog,
        &dir.join("provider.stderr"),
        scenario,
    );
    let provider_pid = provider.pid;
    let provider_addr = provider.addr;
    cleanup.capture_process(provider_pid, false);

    let mut command = Command::new(env!("CARGO_BIN_EXE_marion"));
    command
        .args([
            "run",
            "codex-impl",
            "--prompt",
            prompt,
            "--repo",
            &repo.to_string_lossy(),
            "--state-dir",
            &state.to_string_lossy(),
            "--canned",
            "--base-url",
            &provider.base_url,
            "--timeout",
            timeout,
        ])
        .current_dir(&*dir)
        .stdin(Stdio::null())
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost");
    for key in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "CODEX_API_KEY",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env_remove(key);
    }

    cleanup.own_run(std::thread::spawn(move || {
        run_bounded(&mut command, RUN_BOUND)
    }));
    let mut supervisor_pid = None;
    let saw_live_supervisor = wait_until(WAIT_BOUND, || {
        supervisor_pid = read_identity(&paths).map(|identity| identity.pid);
        if let Some(pid) = supervisor_pid {
            cleanup.capture_process(pid, false);
        }
        supervisor_pid.is_some()
    });
    let run = cleanup.join_run();
    let provider_stop = provider.stop().map_err(|error| error.to_string());
    let terminal_supervisor = wait_until(CLEAN_BOUND, || {
        !paths.socket().exists()
            && !paths.identity().exists()
            && supervisor_exited(&project.journal()).is_ok_and(|exited| exited)
    });
    let requests = read_requests(&reqlog);
    let contracts = persisted_contracts(&state).map_err(|error| error.to_string());
    let replay = read_path(&project.journal()).map_err(|error| error.to_string());
    let node_pids = replay
        .as_ref()
        .map(|tree| {
            tree.nodes()
                .iter()
                .filter_map(|node| node.pid)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for pid in &node_pids {
        cleanup.capture_process(*pid, true);
    }
    let cleanup_before = cleanup.witness();
    let cleanup_after = cleanup.finish();

    let out = run
        .unwrap_or_else(|| Err("the Marion run was not owned".into()))
        .unwrap_or_else(|error| panic!("{label}: shipped Marion: {error}"));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(saw_live_supervisor, "{label}: no live detached identity");
    assert!(!out.timed_out, "{label}: Marion timed out:\n{stderr}");
    assert!(
        !out.capture_truncated,
        "{label}: output pipes did not reach EOF"
    );
    assert_eq!(
        out.code,
        Some(0),
        "{label}: stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        terminal_supervisor,
        "{label}: supervisor did not exit durably"
    );
    assert!(paths.log().is_file(), "{label}: supervisor log is missing");
    assert!(
        provider_stop.is_ok(),
        "{label}: provider reap: {provider_stop:?}"
    );
    assert_eq!(liveness(provider_pid), Liveness::Gone);
    assert!(TcpStream::connect_timeout(&provider_addr, Duration::from_millis(100)).is_err());
    assert!(cleanup_after.is_ok(), "{label}: cleanup: {cleanup_after:?}");
    assert!(
        cleanup_before.is_ok(),
        "{label}: product cleanup: {cleanup_before:?}"
    );

    let mut expected_processes = vec![
        provider_pid,
        supervisor_pid.expect("the detached supervisor pid was observed"),
    ];
    expected_processes.extend(&node_pids);
    expected_processes.sort_unstable();
    expected_processes.dedup();
    let mut owned_processes = cleanup.processes.clone();
    owned_processes.sort_unstable();
    assert_eq!(owned_processes, expected_processes);
    let mut expected_groups = node_pids.clone();
    expected_groups.sort_unstable();
    expected_groups.dedup();
    let mut owned_groups = cleanup.process_groups.clone();
    owned_groups.sort_unstable();
    assert_eq!(owned_groups, expected_groups);

    let requests = requests.unwrap_or_else(|error| panic!("{label}: request log: {error}"));
    let walked = contracts.unwrap_or_else(|error| panic!("{label}: contract walk: {error}"));
    let contracts = judge(&walked)
        .into_iter()
        .map(|(_, contract)| contract.clone())
        .collect();
    let replay = replay.unwrap_or_else(|error| panic!("{label}: journal replay: {error}"));
    SmokeEvidence {
        _cleanup: cleanup,
        repo,
        project,
        requests,
        contracts,
        replay,
        node_pids,
    }
}

#[test]
fn the_packaged_provider_drives_a_complete_shipped_codex_hop() {
    let installed_codex = admitted_version_line("codex");
    let prompt = format!("{CODEX_ROOT_MARKER}: delegate the canned M1 task.");
    let evidence = run_smoke(
        "packaged-canned-smoke",
        CODEX_ROOT_CODEX_CHILD_SCENARIO,
        &prompt,
        "120",
    );
    let requests = &evidence.requests;
    assert!(
        requests
            .iter()
            .all(|request| request["wire"] == "responses")
    );
    let expected = Script::default();
    let child_prompt = expected.root_tool_input["prompt"]
        .as_str()
        .expect("default child prompt");
    let spawn_args = requests
        .iter()
        .filter(|request| request["body"].to_string().contains(CODEX_ROOT_MARKER))
        .filter_map(|request| request["body"]["input"].as_array())
        .flatten()
        .find(|item| {
            item["type"] == "function_call"
                && item["name"] == "spawn"
                && item["namespace"] == "mcp__marion"
                && item["call_id"] == ROOT_CALL_ID
        })
        .and_then(|item| item["arguments"].as_str())
        .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
        .expect("root request replays its exact spawn call");
    assert_eq!(spawn_args, expected.root_tool_input);
    let child_requests = requests
        .iter()
        .filter(|request| {
            let body = request["body"].to_string();
            body.contains(child_prompt) && !body.contains(CODEX_ROOT_MARKER)
        })
        .collect::<Vec<_>>();
    let child_items = child_requests
        .iter()
        .filter_map(|request| request["body"]["input"].as_array())
        .flatten()
        .collect::<Vec<_>>();
    assert!(child_items.iter().any(|item| {
        item["type"] == "custom_tool_call"
            && item["name"] == "exec"
            && item["input"]
                .as_str()
                .is_some_and(|input| input.contains("tools.apply_patch("))
    }));
    assert!(child_items.iter().any(|item| {
        (item["type"] == "function_call"
            && item["name"] == "report"
            && item["namespace"] == "mcp__marion")
            || (item["type"] == "mcp_tool_call"
                && item["server"] == "marion"
                && item["tool"] == "report")
    }));
    assert!(
        requests
            .iter()
            .any(|request| request["headers"]["authorization"] == "<redacted>")
    );

    assert_eq!(evidence.contracts.len(), 1);
    let persisted: TaskContract = serde_json::from_value(evidence.contracts[0].clone()).unwrap();
    assert_eq!(returned_contract(requests), persisted);
    assert_eq!(persisted.child.harness, Harness::Codex);
    assert_eq!(persisted.child.version, installed_codex);
    let completion = persisted.completion.as_ref().expect("child completion");
    assert_eq!(completion.status, ExitStatus::Ok);
    assert_eq!(completion.changed_paths, vec![PathBuf::from(CHILD_FILE)]);
    let diff = completion.diff.as_ref().expect("child diff");
    assert!(diff.value.contains(CHILD_FILE) && diff.value.contains(&format!("+{CHILD_LINE}")));
    let worktree = match &persisted.workspace {
        Workspace::Worktree { path, .. } => path,
        Workspace::SharedCwd { path } => panic!("child used shared cwd: {}", path.display()),
    };
    assert!(!worktree.exists(), "child worktree survived");
    assert_eq!(
        git(&evidence.repo, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1
    );
    assert!(
        git(&evidence.repo, &["branch", "--list", "marion/*"])
            .trim()
            .is_empty(),
        "successful child cleanup left a marion task branch"
    );

    let tree = &evidence.replay;
    assert_eq!(tree.nodes().len(), 2);
    assert!(tree.unresolved().is_empty());
    let root = tree.roots()[0];
    let child = tree.children(&root.agent_id)[0];
    assert_eq!(persisted.requester, root.agent_id);
    for node in [root, child] {
        assert_eq!(node.agent_type(), Some("codex-impl"));
        assert_eq!(node.harness(), Some(Harness::Codex));
        assert_eq!(node.state, NodeState::Exited(ExitStatus::Ok));
    }
    assert_eq!(child.parent_id(), Some(&root.agent_id));
    let root_events = EventReader::open_path(&evidence.project.agent(&root.agent_id).events())
        .expect("root events")
        .1;
    let child_events = EventReader::open_path(&evidence.project.agent(&child.agent_id).events())
        .expect("child events")
        .1;
    for (label, events) in [("root", root_events), ("child", child_events)] {
        assert!(matches!(
            events.first().map(|event| &event.payload),
            Some(Payload::Lifecycle(Lifecycle::Opened))
        ));
        assert!(matches!(
            events.last().map(|event| &event.payload),
            Some(Payload::Lifecycle(Lifecycle::Exited {
                status: ExitStatus::Ok,
                ..
            }))
        ));
        assert!(
            events.iter().any(|event| matches!(
                event.payload,
                Payload::Vendor {
                    harness: Harness::Codex,
                    ..
                }
            )),
            "{label} has no real Codex event"
        );
    }
}

#[test]
fn the_packaged_provider_drives_recursive_delegation_through_three_real_harnesses() {
    let _installed_codex = admitted_version_line("codex");
    let installed_opencode = admitted_version_line("opencode");
    let installed_gemini = admitted_version_line("gemini");

    let prompt = format!("{CODEX_OPENCODE_GEMINI_ROOT_MARKER}: run the recursive canned task.");
    let evidence = run_smoke(
        "packaged-canned-recursive-smoke",
        CODEX_ROOT_OPENCODE_CHILD_GEMINI_GRANDCHILD_SCENARIO,
        &prompt,
        "150",
    );
    let requests = &evidence.requests;
    let mut wires = requests
        .iter()
        .filter_map(|request| request["wire"].as_str())
        .collect::<Vec<_>>();
    wires.sort_unstable();
    wires.dedup();
    assert_eq!(wires, vec!["gemini", "openai", "responses"]);
    for wire in ["responses", "openai", "gemini"] {
        let partition = requests
            .iter()
            .filter(|request| request["wire"] == wire)
            .collect::<Vec<_>>();
        assert!(
            !partition.is_empty(),
            "missing real {wire} provider traffic"
        );
        assert!(
            partition.iter().any(|request| {
                ["x-api-key", "authorization", "x-goog-api-key"]
                    .iter()
                    .any(|header| request["headers"][header] == "<redacted>")
            }),
            "{wire} traffic did not carry a recorded, redacted credential"
        );
        assert!(!partition.iter().any(|request| {
            ["x-api-key", "authorization", "x-goog-api-key"]
                .iter()
                .any(|header| {
                    request["headers"][header].is_string()
                        && request["headers"][header] != "<redacted>"
                })
        }));
    }

    let root_spawn_args = requests
        .iter()
        .filter(|request| request["wire"] == "responses")
        .filter_map(|request| request["body"]["input"].as_array())
        .flatten()
        .find(|item| {
            item["type"] == "function_call"
                && item["namespace"] == "mcp__marion"
                && item["name"] == "spawn"
                && item["call_id"] == "call_recursive_root_00"
        })
        .and_then(|item| item["arguments"].as_str())
        .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
        .expect("Codex replays the exact OpenCode spawn");
    assert_eq!(
        root_spawn_args,
        serde_json::json!({
            "agent_type": "opencode",
            "prompt": format!(
                "{CODEX_OPENCODE_GEMINI_CHILD_MARKER}: write the recursive child marker, delegate {CODEX_OPENCODE_GEMINI_GRANDCHILD_MARKER}, then report back."
            ),
            "acceptance_criteria": [
                "src/marion_recursive_child.txt contains the recursive child marker",
                "the Gemini grandchild reports its own marker file",
            ],
            "writable_scope": ["src/**"],
            "timeout_secs": 120,
        })
    );
    let grandchild_spawn_args = requests
        .iter()
        .filter(|request| request["wire"] == "openai")
        .filter_map(|request| request["body"]["messages"].as_array())
        .flatten()
        .filter_map(|message| message["tool_calls"].as_array())
        .flatten()
        .find(|call| {
            call["id"] == "call_recursive_opencode_01" && call["function"]["name"] == "marion_spawn"
        })
        .and_then(|call| call["function"]["arguments"].as_str())
        .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
        .expect("OpenCode replays the exact Gemini spawn");
    assert_eq!(
        grandchild_spawn_args,
        serde_json::json!({
            "agent_type": "gemini-impl",
            "prompt": format!(
                "{CODEX_OPENCODE_GEMINI_GRANDCHILD_MARKER}: write the recursive grandchild marker and report back."
            ),
            "acceptance_criteria": [
                "src/marion_recursive_grandchild.txt contains the recursive grandchild marker",
            ],
            "writable_scope": ["src/**"],
            "timeout_secs": 90,
        })
    );

    assert_eq!(evidence.contracts.len(), 2);
    let persisted = evidence
        .contracts
        .iter()
        .map(|contract| serde_json::from_value::<TaskContract>(contract.clone()).unwrap())
        .collect::<Vec<_>>();

    let tree = &evidence.replay;
    assert_eq!(tree.nodes().len(), 3);
    assert!(tree.unresolved().is_empty());
    let root = tree.roots()[0];
    let child = tree.children(&root.agent_id)[0];
    let grandchild = tree.children(&child.agent_id)[0];
    assert_eq!(evidence.node_pids.len(), 3);
    assert_eq!(root.depth(), Some(0));
    assert_eq!(child.depth(), Some(1));
    assert_eq!(grandchild.depth(), Some(2));
    assert_eq!(child.parent_id(), Some(&root.agent_id));
    assert_eq!(grandchild.parent_id(), Some(&child.agent_id));
    assert_eq!(root.agent_type(), Some("codex-impl"));
    assert_eq!(root.harness(), Some(Harness::Codex));
    assert_eq!(root.harness_version.as_deref(), Some("unknown"));
    assert_eq!(root.state, NodeState::Exited(ExitStatus::Ok));
    for (node, agent_type, harness, version) in [
        (child, "opencode", Harness::OpenCode, &installed_opencode),
        (
            grandchild,
            "gemini-impl",
            Harness::Gemini,
            &installed_gemini,
        ),
    ] {
        assert_eq!(node.agent_type(), Some(agent_type));
        assert_eq!(node.harness(), Some(harness));
        assert_eq!(node.harness_version.as_ref(), Some(version));
        assert_eq!(node.state, NodeState::Exited(ExitStatus::Ok));
    }

    let child_contract = persisted
        .iter()
        .find(|contract| contract.child.harness == Harness::OpenCode)
        .expect("the OpenCode child contract is persisted");
    let grandchild_contract = persisted
        .iter()
        .find(|contract| contract.child.harness == Harness::Gemini)
        .expect("the Gemini grandchild contract is persisted");
    assert_ne!(child_contract.task_id, grandchild_contract.task_id);
    assert_eq!(child.task_id(), Some(&child_contract.task_id));
    assert_eq!(grandchild.task_id(), Some(&grandchild_contract.task_id));
    assert_eq!(child_contract.requester, root.agent_id);
    assert_eq!(grandchild_contract.requester, child.agent_id);
    assert_eq!(child_contract.child.version, installed_opencode);
    assert_eq!(grandchild_contract.child.version, installed_gemini);
    assert_eq!(
        returned_responses_contract(
            requests,
            CODEX_OPENCODE_GEMINI_ROOT_MARKER,
            "call_recursive_root_00",
        ),
        *child_contract
    );
    assert_eq!(
        returned_openai_contract(
            requests,
            CODEX_OPENCODE_GEMINI_CHILD_MARKER,
            "call_recursive_opencode_01",
        ),
        *grandchild_contract
    );

    for (contract, path, line, expected_narrative) in [
        (
            child_contract,
            RECURSIVE_CHILD_FILE,
            RECURSIVE_CHILD_LINE,
            RECURSIVE_CHILD_NARRATIVE,
        ),
        (
            grandchild_contract,
            RECURSIVE_GRANDCHILD_FILE,
            RECURSIVE_GRANDCHILD_LINE,
            RECURSIVE_GRANDCHILD_NARRATIVE,
        ),
    ] {
        let completion = contract.completion.as_ref().expect("terminal contract");
        assert_eq!(completion.status, ExitStatus::Ok);
        let narrative = completion.narrative.as_ref().expect("scripted narrative");
        assert_eq!(narrative.value, expected_narrative);
        assert!(!narrative.truncated);
        assert!(!completion.narrative_synthesized);
        assert_eq!(completion.changed_paths, vec![PathBuf::from(path)]);
        assert!(completion.scope_enforced);
        assert!(completion.scope_violations.is_empty());
        assert_eq!(
            contract
                .scope_ceiling
                .iter()
                .map(|glob| glob.0.as_str())
                .collect::<Vec<_>>(),
            vec!["**"]
        );
        assert_eq!(
            contract
                .scope_requested
                .iter()
                .map(|glob| glob.0.as_str())
                .collect::<Vec<_>>(),
            vec!["src/**"]
        );
        let diff = completion.diff.as_ref().expect("semantic worktree diff");
        assert!(diff.value.contains(path) && diff.value.contains(&format!("+{line}")));
    }

    let child_worktree = match &child_contract.workspace {
        Workspace::Worktree { path, .. } => path,
        Workspace::SharedCwd { path } => panic!("child used shared cwd: {}", path.display()),
    };
    let grandchild_worktree = match &grandchild_contract.workspace {
        Workspace::Worktree { path, .. } => path,
        Workspace::SharedCwd { path } => {
            panic!("grandchild used shared cwd: {}", path.display())
        }
    };
    assert_ne!(child_worktree, grandchild_worktree);
    assert!(!child_worktree.exists(), "child worktree survived");
    assert!(
        !grandchild_worktree.exists(),
        "grandchild worktree survived"
    );
    let base = git(&evidence.repo, &["rev-parse", "HEAD"]);
    for contract in [child_contract, grandchild_contract] {
        assert_eq!(
            contract.base_commit.as_ref().map(|oid| oid.0.as_str()),
            Some(base.trim())
        );
    }
    assert!(!evidence.repo.join(RECURSIVE_CHILD_FILE).exists());
    assert!(!evidence.repo.join(RECURSIVE_GRANDCHILD_FILE).exists());
    assert!(
        git(&evidence.repo, &["status", "--short"])
            .trim()
            .is_empty()
    );
    assert_eq!(
        git(&evidence.repo, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1
    );
    assert!(
        git(&evidence.repo, &["branch", "--list", "marion/*"])
            .trim()
            .is_empty(),
        "successful recursive cleanup left a marion task branch"
    );
}

#[test]
fn unwind_joins_the_run_and_reaps_an_exact_group_not_named_by_scratch() {
    let scratch = scratch("packaged-cleanup-owner");
    let path = scratch.to_path_buf();
    let needle = path.to_string_lossy().into_owned();
    let pidfile = path.join("group.pid");
    let finished = Arc::new(AtomicBool::new(false));
    let mut owner = SmokeOwner::new(scratch);
    let mut command = Command::new("sh");
    command
        .args([
            "-c",
            "printf '%s\\n' \"$$\" > \"$MARION_PIDFILE\"; while :; do sleep 1; done",
        ])
        .env("MARION_PIDFILE", &pidfile)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let thread_finished = Arc::clone(&finished);
    owner.own_run(std::thread::spawn(move || {
        let result = run_bounded(&mut command, RUN_BOUND);
        thread_finished.store(true, Ordering::SeqCst);
        result
    }));
    let mut pid = None;
    assert!(wait_until(WAIT_BOUND, || {
        pid = fs::read_to_string(&pidfile)
            .ok()
            .and_then(|value| value.trim().parse::<i32>().ok());
        pid.is_some()
    }));
    let pid = pid.expect("the group leader identified itself");
    owner.capture_process(pid, true);
    assert!(
        survivors(&needle).is_empty(),
        "the exact PID/group, not the scratch argv fallback, must own this process"
    );

    let unwound = catch_unwind(AssertUnwindSafe(|| {
        let _owner = owner;
        panic!("injected oracle panic");
    }));

    assert!(unwound.is_err());
    assert!(finished.load(Ordering::SeqCst), "run thread was detached");
    assert_eq!(liveness(pid), Liveness::Gone);
    assert!(process_group_members(&[pid]).is_ok_and(|members| members.is_empty()));
    assert!(!path.exists(), "clean ownership did not release Scratch");
}

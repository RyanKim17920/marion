//! One user-runnable process boundary: packaged provider → shipped Marion → real Codex root/child.
//!
//! Cargo exposes `CARGO_BIN_EXE_*` only for the package under test, so this supervisor integration
//! builds `marion-canned` from its owning package into a fresh, scratch-owned target.

use std::fs::{self, File};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use marion_core::contract::{ExitStatus, TaskContract, Workspace};
use marion_core::event::{Lifecycle, Payload};
use marion_core::harness::Harness;
use marion_core::journal::{RecordKind, decode};
use marion_core::node::NodeState;
use marion_core::paths::ProjectDir;
use marion_provider::script::ROOT_CALL_ID;
use marion_provider::{CODEX_ROOT_CODEX_CHILD_SCENARIO, CODEX_ROOT_MARKER, Script};
use marion_supervisor::events::EventReader;
use marion_supervisor::journal::read_path;
use marion_supervisor::run::run_bounded;
use marion_supervisor::socket::{project_root, read_identity, socket_paths};
use marion_testsupport::{
    Liveness, PINNED_HARNESSES, fixture_repo, git, judge, liveness, on_path, persisted_contracts,
    pinned_version, scratch, survivors, sweep,
};
use serde_json::Value;

unsafe extern "C" {
    fn getuid() -> u32;
}

const BUILD_BOUND: Duration = Duration::from_secs(300);
const RUN_BOUND: Duration = Duration::from_secs(180);
const WAIT_BOUND: Duration = Duration::from_secs(15);
const CLEAN_BOUND: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);
const CHILD_FILE: &str = "src/marion_m1.txt";
const CHILD_LINE: &str = "marion M1: written by the canned codex child";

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
    fn start(binary: &Path, reqlog: &Path, stderr_path: &Path) -> Self {
        let stderr = File::create(stderr_path).expect("provider stderr is owned");
        let child = Command::new(binary)
            .env("MARION_CANNED_PORT", "0")
            .env("MARION_CANNED_REQLOG", reqlog)
            .env("MARION_CANNED_SCENARIO", CODEX_ROOT_CODEX_CHILD_SCENARIO)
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

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if child.try_wait().expect("provider can be polled").is_none() {
                let _ = child.kill();
            }
            child.wait().expect("provider is reaped");
        }
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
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
    let output = requests
        .iter()
        .rev()
        .filter(|request| request["body"].to_string().contains(CODEX_ROOT_MARKER))
        .filter_map(|request| request["body"]["input"].as_array())
        .flatten()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == ROOT_CALL_ID)
        .and_then(|item| item["output"].as_str())
        .expect("root request carries its spawn result");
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

#[test]
fn the_packaged_provider_drives_a_complete_shipped_codex_hop() {
    let installed_codex = admitted_version_line("codex");
    let dir = scratch("packaged-canned-smoke");
    let provider_binary = build_packaged_provider(&dir.join("packaged-target"));
    let repo = fixture_repo(&dir);
    let state = dir.join("state");
    fs::create_dir_all(&state).expect("fresh state directory");
    let canonical_repo = project_root(&repo);
    let project = ProjectDir::new(&state, &canonical_repo);
    let paths = socket_paths(&state, &canonical_repo, unsafe { getuid() });
    let reqlog = dir.join("provider-requests.jsonl");
    let mut provider = Provider::start(&provider_binary, &reqlog, &dir.join("provider.stderr"));
    let provider_pid = provider.pid;
    let provider_addr = provider.addr;

    let prompt = format!("{CODEX_ROOT_MARKER}: delegate the canned M1 task.");
    let mut command = Command::new(env!("CARGO_BIN_EXE_marion"));
    command
        .args([
            "run",
            "codex-impl",
            "--prompt",
            &prompt,
            "--repo",
            &repo.to_string_lossy(),
            "--state-dir",
            &state.to_string_lossy(),
            "--canned",
            "--base-url",
            &provider.base_url,
            "--timeout",
            "120",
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

    let run = std::thread::spawn(move || run_bounded(&mut command, RUN_BOUND));
    let mut supervisor_pid = None;
    let saw_live_supervisor = wait_until(WAIT_BOUND, || {
        supervisor_pid = read_identity(&paths).map(|identity| identity.pid);
        supervisor_pid.is_some()
    });
    let out = run
        .join()
        .expect("bounded Marion owner did not panic")
        .expect("shipped Marion starts");
    provider.stop();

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
        .ok()
        .map(|tree| {
            tree.nodes()
                .iter()
                .filter_map(|node| node.pid)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let node_groups_before = process_group_members(&node_pids);
    let mut watched_pids = node_pids.clone();
    watched_pids.extend(supervisor_pid);
    watched_pids.push(provider_pid);
    let liveness_before = watched_pids
        .iter()
        .map(|pid| (*pid, liveness(*pid)))
        .collect::<Vec<_>>();
    let leaked_before = survivors(&dir.to_string_lossy());

    // Preserve the verdict, then perform the one safe fallback: kill only processes whose command
    // line carries this test's unique scratch path. `run_bounded` already owns Marion's process
    // tree, and Provider owns its direct child; no guessed process-group signal is needed here.
    if !leaked_before.is_empty()
        || liveness_before
            .iter()
            .any(|(_, state)| *state != Liveness::Gone)
        || !node_groups_before.as_ref().is_ok_and(Vec::is_empty)
    {
        sweep(&dir.to_string_lossy());
    }
    let cleanup_complete = wait_until(CLEAN_BOUND, || {
        watched_pids
            .iter()
            .all(|pid| liveness(*pid) == Liveness::Gone)
            && process_group_members(&node_pids).is_ok_and(|members| members.is_empty())
            && survivors(&dir.to_string_lossy()).is_empty()
    });
    let leaked_after = survivors(&dir.to_string_lossy());

    // All verdicts follow cleanup, so a failing oracle cannot strand the process tree it audits.
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        saw_live_supervisor,
        "no live detached identity was observed"
    );
    assert!(!out.timed_out, "Marion timed out:\n{stderr}");
    assert!(
        !out.capture_truncated,
        "Marion output pipes never reached EOF"
    );
    assert_eq!(out.code, Some(0), "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert!(
        terminal_supervisor,
        "supervisor did not journal and remove its authority"
    );
    assert!(paths.log().is_file(), "detached supervisor log is missing");
    assert_eq!(liveness(provider_pid), Liveness::Gone);
    assert!(TcpStream::connect_timeout(&provider_addr, Duration::from_millis(100)).is_err());
    assert!(cleanup_complete, "bounded cleanup failed");
    assert!(
        liveness_before
            .iter()
            .all(|(_, state)| *state == Liveness::Gone),
        "product left recorded processes alive: {liveness_before:?}"
    );
    assert!(
        node_groups_before.as_ref().is_ok_and(Vec::is_empty),
        "product left node process groups: {node_groups_before:?}"
    );
    assert!(
        leaked_before.is_empty(),
        "product survivors: {leaked_before:?}"
    );
    assert!(
        leaked_after.is_empty(),
        "cleanup survivors: {leaked_after:?}"
    );

    let requests = requests.unwrap_or_else(|error| panic!("request log: {error}"));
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

    let walked = contracts.unwrap_or_else(|error| panic!("contract walk: {error}"));
    let judged = judge(&walked);
    assert_eq!(judged.len(), 1);
    let persisted: TaskContract = serde_json::from_value(judged[0].1.clone()).unwrap();
    assert_eq!(returned_contract(&requests), persisted);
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
        git(&repo, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1
    );

    let tree = replay.unwrap_or_else(|error| panic!("journal replay: {error}"));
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
    let root_events = EventReader::open_path(&project.agent(&root.agent_id).events())
        .expect("root events")
        .1;
    let child_events = EventReader::open_path(&project.agent(&child.agent_id).events())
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

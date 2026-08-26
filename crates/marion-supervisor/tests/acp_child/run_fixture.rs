use std::net::{SocketAddr, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use marion_core::contract::{TaskContract, Workspace};
use marion_core::event::Event;
use marion_core::journal::{RecordKind, decode};
use marion_core::paths::ProjectDir;
use marion_provider::{CannedServer, Config, Script, TurnGate};
use marion_supervisor::events::EventReader;
use marion_supervisor::journal::read_path;
use marion_supervisor::run::{CommandOutput, run_bounded};
use marion_supervisor::socket::{SocketPaths, project_root, read_identity, socket_paths};
use marion_testsupport::{
    Liveness, Scratch, fixture_repo, git, kill_hard, liveness, on_path, persisted_contracts,
    scratch, survivors, sweep,
};
use serde_json::Value;

use super::{ROOT_DISPLAY_NAME, ROOT_MARKER, ROOT_TIMEOUT_SECS, RUN_BOUND};

unsafe extern "C" {
    fn getuid() -> u32;
}

fn loopback_addr(base_url: &str) -> SocketAddr {
    base_url
        .strip_prefix("http://")
        .and_then(|s| s.split('/').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("the canned endpoint is a loopback socket: {base_url}"))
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

pub(super) fn wait_until(bound: Duration, mut done: impl FnMut() -> bool) -> bool {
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

pub(super) fn supervisor_exited_in_journal(path: &Path) -> Result<bool, String> {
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

#[derive(Debug)]
pub(super) struct CleanupSnapshot {
    pub(super) recorded_liveness: Vec<(String, i32, Liveness)>,
    pub(super) process_group_members: Result<Vec<(i32, String)>, String>,
    pub(super) leaked: Result<Vec<(i32, String)>, String>,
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

pub(super) struct ShippedEvidence {
    pub(super) timed_out: bool,
    pub(super) code: Option<i32>,
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) requests: Vec<Value>,
    pub(super) persisted: Result<Vec<Value>, String>,
    pub(super) persisted_bytes: Result<Vec<Vec<u8>>, String>,
    pub(super) journal: Result<marion_core::registry::Replay, String>,
    pub(super) child_events: Result<Vec<Event>, String>,
    pub(super) supervisor_log: bool,
    pub(super) supervisor_exited: Result<bool, String>,
    pub(super) socket_left: bool,
    pub(super) identity_left: bool,
    pub(super) worktree_left: Option<PathBuf>,
    pub(super) agent_worktree_link_left: bool,
    pub(super) worktree_registered: Option<bool>,
    pub(super) task_ref_left: Option<bool>,
    pub(super) recorded_liveness: Vec<(String, i32, Liveness)>,
    pub(super) process_group_members: Result<Vec<String>, String>,
    pub(super) leaked: Result<Vec<(i32, String)>, String>,
    pub(super) cleanup_postflight: CleanupSnapshot,
    pub(super) provider_closed: bool,
    pub(super) repo_common_dir: PathBuf,
    pub(super) base_commit: String,
    pub(super) base_repo_head_after: String,
    pub(super) base_repo_status: String,
    pub(super) expected_worktree: Result<PathBuf, String>,
}

/// The shipped run stays inside production's bounded process owner while this test inspects it.
/// The gate is released before joining on both the ordinary path and unwind, so a failed screen
/// assertion cannot strand CannedServer's connection thread on its condvar.
pub(super) struct HeldShippedRun {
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

    pub(super) fn parked(&self) -> u64 {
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
pub(super) struct LiveShippedPath<'a> {
    pub(super) dir: &'a Path,
    pub(super) repo: &'a Path,
    pub(super) state: &'a Path,
    pub(super) project: &'a ProjectDir,
    pub(super) paths: &'a SocketPaths,
    pub(super) gate: &'a HeldShippedRun,
}

pub(super) fn drive_shipped_path_configured(
    root_agent_type: &str,
    script: Script,
    configure_command: impl FnOnce(&mut Command),
    release_before_join: impl FnOnce() + 'static,
    inspect: impl FnOnce(&LiveShippedPath<'_>),
) -> ShippedEvidence {
    assert!(
        on_path(root_agent_type),
        "this acceptance drives real pinned {root_agent_type}"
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
            root_agent_type,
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

    let persisted_bytes = walked.as_ref().map_err(Clone::clone).and_then(|contracts| {
        contracts
            .iter()
            .map(|contract| {
                std::fs::read(&contract.path).map_err(|e| {
                    format!("{} cannot be read as bytes: {e}", contract.path.display())
                })
            })
            .collect()
    });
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
    let base_repo_status = git(
        &repo,
        &["status", "--porcelain=v1", "--untracked-files=all"],
    );
    let base_repo_head_after = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    drop(cleanup);
    assert!(!paths.socket().exists(), "postflight socket survived");
    assert!(!paths.identity().exists(), "postflight identity survived");

    ShippedEvidence {
        timed_out: out.timed_out,
        code: out.code,
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        requests,
        persisted,
        persisted_bytes,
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
        base_repo_head_after,
        base_repo_status,
        expected_worktree,
    }
}

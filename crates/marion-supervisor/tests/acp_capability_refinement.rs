//! A full ACP run preserves its validated refinement in the journal snapshot.

#![cfg(unix)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use marion_core::contract::{Isolation, TaskId};
use marion_core::journal::{JournalRecord, RecordKind, decode};
use marion_core::paths::ProjectDir;
use marion_supervisor::run::{Caller, Env, SpawnRequest, run_spawn};
use marion_testsupport::{fixture_repo, scratch, sweep};
use serde_json::Value;

const CLAUDE_HELLO: &str = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/claude-agent-acp","version":"0.66.0"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}"#;
const OPENCODE_HELLO: &str = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"1.17.3"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}"#;
const OPENED: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_refinement"}}"#;
const FINISHED: &str = r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}"#;

struct Case {
    repo: PathBuf,
    env: Env,
    session: PathBuf,
    snapshot: PathBuf,
}

fn case(root: &Path, name: &str) -> Case {
    let root = root.join(name);
    std::fs::create_dir_all(&root).unwrap();
    let repo = fixture_repo(&root);
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let project_dir = ProjectDir::new(&state, &repo);
    Case {
        session: root.join("session-new.json"),
        snapshot: root.join("journal-at-session-new.jsonl"),
        env: Env {
            project_dir,
            state,
            bridge: PathBuf::from("/bin/true"),
            base_url: Some("http://127.0.0.1:9/v1".into()),
            auth: marion_harness::Auth::Canned,
        },
        repo,
    }
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\"'\"'"))
}

fn fake_agent(bin: &Path, valid: &Case, program: &str, version: &str, hello: &str) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::create_dir_all(bin).unwrap();
    let program = bin.join(program);
    let script = format!(
        r#"#!/bin/sh
if [ "${{1-}}" = "--version" ]; then
  printf '%s\n' '{version}'
  exit 0
fi
IFS= read -r init || exit 23
printf '%s\n' '{pinned_hello}'
IFS= read -r new || exit 24
cp {valid_journal} {valid_snapshot} || exit 25
printf '%s\n' "$new" > {valid_session}
printf '%s\n' '{opened}'
IFS= read -r prompt || exit 26
printf '%s\n' '{finished}'
sleep 15
"#,
        valid_journal = quoted(&valid.env.project_dir.journal()),
        valid_snapshot = quoted(&valid.snapshot),
        valid_session = quoted(&valid.session),
        pinned_hello = hello,
        opened = OPENED,
        finished = FINISHED,
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct PathGuard(Option<OsString>);

impl PathGuard {
    fn prepend(dir: &Path) -> Self {
        let old = std::env::var_os("PATH");
        let mut paths = vec![dir.to_path_buf()];
        paths.extend(std::env::split_paths(old.as_deref().unwrap_or_default()));
        let path = std::env::join_paths(paths).unwrap();
        // SAFETY: this integration target contains exactly one test, so no peer in this process
        // can read PATH while the scoped override is installed.
        unsafe { std::env::set_var("PATH", path) };
        Self(old)
    }
}

impl Drop for PathGuard {
    fn drop(&mut self) {
        // SAFETY: see `prepend`; this single-test process still has no concurrent environment user.
        unsafe {
            match self.0.take() {
                Some(path) => std::env::set_var("PATH", path),
                None => std::env::remove_var("PATH"),
            }
        }
    }
}

fn spawn(case: &Case, agent_type: &str, task_id: &str) {
    run_spawn(
        &case.env,
        &SpawnRequest {
            agent_type: agent_type.into(),
            name: None,
            prompt: "finish without calling a tool".into(),
            repo: case.repo.clone(),
            acceptance_criteria: Vec::new(),
            writable_scope: Vec::new(),
            timeout_secs: 10,
            model: None,
            isolation: Isolation::SharedCwd,
            allow_concurrent_writes: false,
        },
        &TaskId(task_id.into()),
        &Caller::root("root", marion_core::agent_type::builtin("claude").unwrap()),
    )
    .expect("the exact pinned fake completes its turn");
}

fn records(path: &Path) -> Vec<JournalRecord> {
    std::fs::read(path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            decode(line).unwrap_or_else(|| {
                panic!("invalid journal line: {}", String::from_utf8_lossy(line))
            })
        })
        .collect()
}

fn assert_refinement_at_session_new(case: &Case, expected_steer: bool) {
    let sent: Value = serde_json::from_slice(&std::fs::read(&case.session).unwrap()).unwrap();
    assert_eq!(
        sent["method"], "session/new",
        "the fake observed the real request"
    );

    let snapshot = records(&case.snapshot);
    let spawned = snapshot
        .iter()
        .enumerate()
        .filter_map(|(index, record)| match &record.kind {
            RecordKind::Spawned(spawned) => Some((index, spawned)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(spawned.len(), 1, "one full run has one Spawned record");
    let refined = snapshot
        .iter()
        .enumerate()
        .filter_map(|(index, record)| match &record.kind {
            RecordKind::CapabilitiesRefined(refined) => Some((index, refined)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [(refined_index, refined)] = refined.as_slice() else {
        panic!(
            "the validated initialize reached session/new without exactly one durable refinement: {refined:?}"
        );
    };
    assert!(spawned[0].0 < *refined_index);
    assert_eq!(refined.agent_id, spawned[0].1.agent_id);
    assert_eq!(
        refined.retracted,
        marion_core::CapabilityRetractions {
            fork: false,
            resume: true,
            view: false,
            steer: expected_steer,
        }
    );
}

#[test]
fn validated_initialize_is_durable_when_session_new_arrives() {
    let owner = scratch("acp-capability-refinement");
    let owner_path = owner.to_path_buf();
    let bin = owner.join("bin");
    let claude = case(&owner, "claude");
    fake_agent(&bin, &claude, "claude-agent-acp", "0.66.0", CLAUDE_HELLO);
    let opencode = case(&owner, "opencode");
    fake_agent(&bin, &opencode, "opencode", "1.17.3", OPENCODE_HELLO);
    let path = PathGuard::prepend(&bin);

    spawn(&claude, "acp-claude", "capabilities-claude");
    assert_refinement_at_session_new(&claude, true);
    spawn(&opencode, "acp-opencode", "capabilities-opencode");
    assert_refinement_at_session_new(&opencode, false);
    let drift = case(&owner, "opencode-version-drift");
    fake_agent(&bin, &drift, "opencode", "1.17.4", OPENCODE_HELLO);
    spawn(&drift, "acp-opencode", "capabilities-opencode-drift");
    assert_refinement_at_session_new(&drift, true);
    assert!(
        sweep(&owner.to_string_lossy()).is_empty(),
        "the successful ACP process was not reaped"
    );

    drop(path);
    drop(owner);
    assert!(
        !owner_path.exists(),
        "the scratch owner removes the fixture"
    );
}

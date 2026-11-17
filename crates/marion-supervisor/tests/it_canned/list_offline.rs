//! **`marion list` and `marion ls <id>` answer from the journal once nobody is serving.**
//!
//! A run that is over leaves no supervisor behind — every node exited, and the supervisor with
//! them — and the operator's next question is what happened. Both verbs used to refuse then with
//! "no supervisor is serving", which answered a question nobody asked. These run the real binary
//! against a finished project written straight to disk ([`marion_testsupport::finished_project`])
//! and prove the two properties that matter: the finished nodes are printed in the live path's
//! own lines, and the look is strictly a read — no supervisor started, no lock, no socket, and not
//! one byte under the state dir changed.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use marion_testsupport::{FinishedProject, Scratch, finished_project, scratch, survivors};

/// A finished project and its repo (no git, so the project key is the directory itself).
fn bed(tag: &str) -> (Scratch, PathBuf, PathBuf, FinishedProject) {
    let dir = scratch(tag);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let state = dir.join("state");
    let project = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    );
    let fx = finished_project(&project);
    (dir, repo, state, fx)
}

/// The binary with this bed's project flags. The state-dir variable is removed so the flag is the
/// only thing choosing the state dir, whatever the shell running the suite exports.
fn marion(args: &[&str], repo: &Path, state: &Path) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_marion"));
    cmd.args(args)
        .arg("--repo")
        .arg(repo)
        .arg("--state-dir")
        .arg(state)
        .stdin(std::process::Stdio::null());
    Command::env_remove(&mut cmd, "MARION_STATE_DIR");
    cmd.output().expect("the marion binary runs")
}

/// Every path under `root` with its bytes.
fn contents(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.push((path.clone(), Vec::new()));
                todo.push(path);
            } else {
                out.push((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// The strict-read half, asserted after each verb: nothing under the state dir moved, no lock or
/// socket appeared, and no process is running against this state dir.
fn assert_untouched(state: &Path, before: &[(PathBuf, Vec<u8>)]) {
    let after = contents(state);
    assert_eq!(after, before, "a listing changed the state dir");
    assert!(
        !after.iter().any(|(p, _)| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name == "supervisor.lock" || name.ends_with(".sock")
        }),
        "a listing left a supervisor's lock or socket: {:?}",
        after.iter().map(|(p, _)| p).collect::<Vec<_>>()
    );
    let running = survivors(&state.display().to_string());
    assert!(
        running.is_empty(),
        "a listing started a process: {running:?}"
    );
}

#[test]
fn list_prints_the_finished_nodes_from_the_journal_without_a_supervisor() {
    let (_dir, repo, state, fx) = bed("list-offline-list");
    let before = contents(&state);

    let out = marion(&["list"], &repo, &state);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(
        !stderr.contains("start a session here first"),
        "the refusal came back: {stderr}"
    );
    assert!(
        stderr.contains("journal"),
        "the note that this is the journal's record is missing: {stderr}"
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "one line per node: {stdout}");
    assert!(
        lines[0].contains(&fx.root.0) && lines[0].contains(" exited:ok "),
        "{stdout}"
    );
    // The root has a child, so its line adds up its subtree; the child's is only itself.
    assert!(
        lines[0].contains(" · Σ") && lines[0].ends_with("2 nodes (0 running)"),
        "{stdout}"
    );
    assert!(!lines[1].contains(" · Σ"), "{stdout}");
    assert!(
        lines[1].contains(&fx.child.0) && lines[1].contains(" parent "),
        "{stdout}"
    );
    assert_untouched(&state, &before);

    // `ls` with no node and no terminal prints the same lines, by the same path.
    let ls = marion(&["ls"], &repo, &state);
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&ls.stdout), stdout);
    assert_untouched(&state, &before);
}

/// **`marion ls --attention` is `marion list --attention`**, the verb the home screen's `!` names:
/// the same lines by the same path, and a node id beside it is a usage error.
#[test]
fn ls_attention_prints_list_attentions_lines() {
    let (_dir, repo, state, _fx) = bed("list-offline-attention");
    let before = contents(&state);
    let list = marion(&["list", "--attention"], &repo, &state);
    let ls = marion(&["ls", "--attention"], &repo, &state);
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    assert_eq!(ls.stdout, list.stdout);
    assert!(
        !marion(&["ls", "--attention", "x"], &repo, &state)
            .status
            .success()
    );
    assert_untouched(&state, &before);
}

#[test]
fn ls_of_a_finished_node_prints_its_contract_from_the_journal_without_a_supervisor() {
    let (_dir, repo, state, fx) = bed("list-offline-ls");
    let before = contents(&state);

    let out = marion(&["ls", &fx.child.0], &repo, &state);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    let first = stdout.lines().next().unwrap_or("");
    assert!(
        first.contains(&fx.child.0) && first.contains(" exited:ok "),
        "the node's own list line heads it: {stdout}"
    );
    for (key, want) in [
        ("task", "--top N".to_string()),
        ("tokens", "1200 in · 340 out · 5000 cached".to_string()),
        // The fixture's usage names no model, so its price rests on the fallback rate.
        ("cost", "(estimate)".to_string()),
        ("branch", fx.branch.clone()),
        ("result", "done".to_string()),
        ("merge", format!("git merge --no-ff -- {}", fx.branch)),
    ] {
        assert!(
            stdout
                .lines()
                .any(|l| l.trim_start().starts_with(key) && l.contains(&want)),
            "no `{key}` line carrying `{want}`: {stdout}"
        );
    }
    assert_untouched(&state, &before);

    let root = marion(&["ls", &fx.root.0], &repo, &state);
    let root = String::from_utf8_lossy(&root.stdout);
    assert!(
        root.lines()
            .any(|l| l.trim_start().starts_with("subtree") && l.contains("2 nodes")),
        "a parent's detail adds up its subtree: {root}"
    );
    assert!(
        !stdout
            .lines()
            .any(|l| l.trim_start().starts_with("subtree")),
        "a leaf's does not: {stdout}"
    );

    let unknown = marion(&["ls", "nobody"], &repo, &state);
    assert!(!unknown.status.success());
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("`nobody`"),
        "{}",
        String::from_utf8_lossy(&unknown.stderr)
    );
    assert_untouched(&state, &before);
}

/// **A task id names its node**: it is the handle a backgrounded spawn gives its parent, so the
/// id a parent's operator is shown, and `marion ls <task id>` prints that node as its agent id does,
/// saying once that nobody serves the project, though it read the journal twice (as a node, then
/// as a task; live run s4, 2026-11-17, said it twice).
#[test]
fn ls_of_a_task_id_prints_the_node_it_names() {
    let (_dir, repo, state, fx) = bed("list-offline-task");
    let task = fx
        .branch
        .strip_prefix("marion/")
        .expect("the fixture's branch is its task id");
    let by_agent = marion(&["ls", &fx.child.0], &repo, &state);
    let by_task = marion(&["ls", task], &repo, &state);
    let said = String::from_utf8_lossy(&by_task.stderr);
    assert!(by_task.status.success(), "{said}");
    assert_eq!(by_task.stdout, by_agent.stdout);
    assert_eq!(
        said.matches("no supervisor is serving").count(),
        1,
        "{said}"
    );
}

const WF: &str = "01a0e64e-5000-7000-8000-00000000000b";
const STEP: &str = "01a0e64e-5001-7000-8000-00000000000c";

/// The finished project with a closed one-step workflow run appended to its journal: the run's
/// open, its step node's spawn to exit with priced usage, and its close.
fn workflow_bed(tag: &str) -> (Scratch, PathBuf, PathBuf) {
    use marion_core::contract::{AgentId, ExitStatus, ProcessExit, TokenUsage};
    use marion_core::journal::{
        Exited, RecordKind, SpawnIntent, UsageExtent, UsageRecorded, WorkflowClosed,
        WorkflowOpened, WorkflowStepDecided,
    };
    use marion_core::workflow::{
        Outcome, StepRow, StepVerdict, WorkflowId, WorkflowResult, WorkflowSeat,
    };
    let (dir, repo, state, _fx) = bed(tag);
    let project = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    );
    let (wf, step) = (WorkflowId(WF.into()), AgentId(STEP.into()));
    let kinds = vec![
        RecordKind::WorkflowOpened(WorkflowOpened {
            wf_id: wf.clone(),
            name: "ship".into(),
            digest: "ab".into(),
            requester: AgentId(marion_core::workflow::OPERATOR.into()),
            base: None,
            deadline: None,
            budget_usd: Some(marion_core::price::Usd::from_micros(5_000_000)),
            step_ids: vec!["plan".into(), "ship".into()],
        }),
        RecordKind::SpawnIntent(SpawnIntent {
            agent_id: step.clone(),
            parent_id: None,
            agent_type: "fixture-worker".into(),
            harness: marion_core::harness::Harness::ALL[0],
            depth: 0,
            task_id: None,
            timeout_secs: Some(300),
            verification: vec![],
            review_of: None,
            race: None,
            budget: None,
            workflow: Some(WorkflowSeat {
                wf_id: wf.clone(),
                step: 0,
                round: 0,
                part: 0,
            }),
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        }),
        RecordKind::UsageRecorded(UsageRecorded {
            model: None,
            agent_id: step.clone(),
            usage: TokenUsage {
                input: 1000,
                output: 100,
                cache_read: 0,
                cache_write: 0,
                reasoning: None,
            },
            turns: vec![],
            extent: UsageExtent::Whole,
        }),
        RecordKind::Exited(Exited {
            agent_id: step.clone(),
            status: ExitStatus::Ok,
            exit: ProcessExit {
                code: Some(0),
                signal: None,
                description: "child exited with code 0".into(),
            },
        }),
        RecordKind::WorkflowStepDecided(WorkflowStepDecided {
            wf_id: wf.clone(),
            step: 0,
            round: 0,
            verdict: StepVerdict::Succeeded,
            nodes: vec![step.clone()],
            note: None,
        }),
        RecordKind::WorkflowStepDecided(WorkflowStepDecided {
            wf_id: wf.clone(),
            step: 1,
            round: 0,
            verdict: StepVerdict::Skipped,
            nodes: vec![],
            note: None,
        }),
        RecordKind::WorkflowClosed(WorkflowClosed {
            wf_id: wf.clone(),
            outcome: Outcome::Succeeded,
        }),
    ];
    append(&project, kinds);
    // The scoreboard the run wrote as it closed, which `workflow status` reads its steps from.
    let row = |id: &str, kind: &str, verdict, nodes: Vec<AgentId>| StepRow {
        id: id.into(),
        kind: kind.into(),
        verdict: Some(verdict),
        nodes,
        branch: None,
        note: None,
        work: None,
    };
    let result = WorkflowResult {
        wf_id: wf.clone(),
        name: "ship".into(),
        outcome: Outcome::Succeeded,
        steps: vec![
            row("plan", "agent", StepVerdict::Succeeded, vec![step]),
            row("ship", "land", StepVerdict::Skipped, vec![]),
        ],
    };
    let written = project.workflow(&wf);
    std::fs::create_dir_all(written.path()).unwrap();
    std::fs::write(written.result(), serde_json::to_vec(&result).unwrap()).unwrap();
    (dir, repo, state)
}

/// `kinds` appended to `project`'s journal under a fixture writer of their own.
fn append(project: &marion_core::paths::ProjectDir, kinds: Vec<marion_core::journal::RecordKind>) {
    use marion_core::journal::{JournalRecord, WriterId, encode};
    let mut journal = std::fs::read(project.journal()).unwrap();
    for (seq, kind) in kinds.into_iter().enumerate() {
        journal.extend(
            encode(&JournalRecord {
                writer: WriterId("fixture-workflow".into()),
                seq: seq as u64,
                ts: marion_core::encoding::SystemTime::from_unix_millis(
                    1_790_000_100_000 + seq as u64,
                ),
                mono_ns: seq as u64,
                provenance: marion_core::ir::Provenance::marion(),
                src_seq: None,
                kind,
            })
            .unwrap(),
        );
    }
    std::fs::write(project.journal(), journal).unwrap();
}

/// **A run whose first step failed before it launched anything is still found**: no step node
/// names it, so `marion workflow status` reads the journal's own workflow records and prints the
/// run, its failed step and why. Was: "no workflow run in this project".
#[test]
fn a_workflow_run_that_made_no_node_prints_its_state_and_why_it_failed() {
    use marion_core::contract::AgentId;
    use marion_core::journal::{RecordKind, WorkflowClosed, WorkflowOpened, WorkflowStepDecided};
    use marion_core::workflow::{Outcome, StepVerdict, WorkflowId};
    let (_dir, repo, state, _fx) = bed("list-offline-wf-nodeless");
    let project = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    );
    let wf = WorkflowId("01a1e7cb-2249-784c-a3d6-64e17a3b2077".into());
    let why = "ghost: no profile named `no-such-profile`";
    append(
        &project,
        vec![
            RecordKind::WorkflowOpened(WorkflowOpened {
                wf_id: wf.clone(),
                name: "lf".into(),
                digest: "ab".into(),
                requester: AgentId(marion_core::workflow::OPERATOR.into()),
                base: None,
                deadline: None,
                budget_usd: None,
                step_ids: vec!["only".into()],
            }),
            RecordKind::WorkflowStepDecided(WorkflowStepDecided {
                wf_id: wf.clone(),
                step: 0,
                round: 0,
                verdict: StepVerdict::Failed,
                nodes: vec![],
                note: Some(why.into()),
            }),
            RecordKind::WorkflowClosed(WorkflowClosed {
                wf_id: wf.clone(),
                outcome: Outcome::Failed { step: 0 },
            }),
        ],
    );
    let before = contents(&state);
    let head = format!("workflow lf {} — failed", wf.0);
    // `marion ls <id>` reads the run as `workflow status` does (one function): it said "no node
    // in this project's forest", and said nobody serves the project twice.
    for args in [["workflow", "status"].as_slice(), ["ls"].as_slice()] {
        for target in [&wf.0[..13], wf.0.as_str()] {
            let argv: Vec<&str> = args.iter().copied().chain([target]).collect();
            let status = marion(&argv, &repo, &state);
            let shown = String::from_utf8_lossy(&status.stdout);
            let said = String::from_utf8_lossy(&status.stderr);
            assert!(status.status.success(), "{argv:?}: {said}");
            let shown: Vec<&str> = shown.lines().collect();
            // The scoreboard's own row; its kind is `?` because this journal-only fixture wrote
            // no spec beside the run.
            assert_eq!(
                shown,
                [
                    head.as_str(),
                    " 1 only         ?        failed",
                    &format!("   {why}"),
                ],
                "{argv:?}"
            );
            assert!(
                said.matches("no supervisor is serving").count() <= 1,
                "{argv:?}: {said}"
            );
        }
    }
    // And `ls --plain` lists it, though no step node heads it.
    let list = marion(&["ls", "--plain"], &repo, &state);
    let listed = String::from_utf8_lossy(&list.stdout);
    assert!(listed.lines().any(|l| l == head), "{listed}");
    assert_untouched(&state, &before);
}

/// **A workflow run's status and spend are reachable from the CLI**, with nobody serving:
/// `ls --plain` heads the run's steps with its own line, and `marion workflow status <id>` and
/// `marion ls <id>` print the run, its spend against its budget, and its steps.
#[test]
fn a_workflow_runs_status_and_spend_print_from_the_journal_without_a_supervisor() {
    let (_dir, repo, state) = workflow_bed("list-offline-wf");
    let before = contents(&state);

    let list = marion(&["ls", "--plain"], &repo, &state);
    let listed = String::from_utf8_lossy(&list.stdout);
    let lines: Vec<&str> = listed.lines().collect();
    let head = lines
        .iter()
        .position(|l| l.ends_with(WF))
        .unwrap_or_else(|| panic!("no header line for the run: {listed}"));
    assert!(
        lines[head].starts_with("✓ succeeded workflow ship · succeeded · Σ$"),
        "{listed}"
    );
    assert!(lines[head + 1].contains(STEP), "the step follows: {listed}");
    assert_untouched(&state, &before);

    let status = marion(&["workflow", "status", &WF[..13]], &repo, &state);
    let shown = String::from_utf8_lossy(&status.stdout);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let shown: Vec<&str> = shown.lines().collect();
    assert_eq!(shown[0], lines[head], "{shown:?}");
    assert!(
        shown[1].starts_with("  budget $") && shown[1].ends_with(" (estimate) of $5.00"),
        "{shown:?}"
    );
    // Every step of the recipe, in `workflow run`'s words — the skipped one too — each step
    // that ran followed by its node.
    assert_eq!(shown[2], " 1 plan         agent    succeeded", "{shown:?}");
    assert!(
        shown[3].starts_with("   ✓ exited:ok ") && shown[3].contains(STEP),
        "{shown:?}"
    );
    assert_eq!(shown[4], " 2 ship         land     skipped", "{shown:?}");
    assert_eq!(shown.len(), 5, "{shown:?}");
    let ls = marion(&["ls", WF], &repo, &state);
    assert!(ls.status.success());
    assert_eq!(ls.stdout, status.stdout, "ls <wf id> is the same status");
    assert_untouched(&state, &before);

    let unknown = marion(&["workflow", "status", "nope"], &repo, &state);
    assert!(!unknown.status.success());
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("no workflow run `nope`"),
        "{}",
        String::from_utf8_lossy(&unknown.stderr)
    );
}

/// **A node resumed after its supervisor was lost does not claim an exact spend**: its first
/// lifetime has no exit on record, so whatever it spent after its last recorded usage (on an ACP
/// lane, the whole turn in flight) is unknown, and `marion ls <id>` says its figures are a floor.
#[test]
fn a_node_resumed_after_a_lost_supervisor_shows_its_spend_as_a_floor() {
    use marion_core::contract::{AgentId, ExitStatus, ProcessExit, TokenUsage};
    use marion_core::journal::{
        Exited, RecordKind, SpawnIntent, Spawned, UsageExtent, UsageRecorded,
    };
    let (_dir, repo, state, _fx) = bed("list-offline-lost-run");
    let project = marion_core::paths::ProjectDir::new(
        &state,
        &marion_supervisor::socket::project_root(&repo),
    );
    let node = AgentId("01a0e64e-6000-7000-8000-00000000000d".into());
    let spawned = |pid| {
        RecordKind::Spawned(Spawned {
            agent_id: node.clone(),
            harness_version: "2.3.0".into(),
            model: None,
            pid: Some(pid),
            start_id: None,
            provider: None,
            route: None,
            credential: None,
            repo_config_held: Default::default(),
        })
    };
    append(
        &project,
        vec![
            RecordKind::SpawnIntent(SpawnIntent {
                agent_id: node.clone(),
                parent_id: None,
                agent_type: "fixture-worker".into(),
                harness: marion_core::harness::Harness::ALL[0],
                depth: 0,
                task_id: None,
                timeout_secs: Some(300),
                verification: vec![],
                review_of: None,
                race: None,
                budget: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            }),
            // Lost mid-turn: no usage, no exit, then the resume's lifetime.
            spawned(98_392),
            spawned(98_685),
            RecordKind::UsageRecorded(UsageRecorded {
                model: None,
                agent_id: node.clone(),
                usage: TokenUsage {
                    input: 834,
                    output: 474,
                    cache_read: 91_136,
                    cache_write: 0,
                    reasoning: None,
                },
                turns: vec![],
                extent: UsageExtent::Whole,
            }),
            RecordKind::Exited(Exited {
                agent_id: node.clone(),
                status: ExitStatus::Ok,
                exit: ProcessExit {
                    code: Some(0),
                    signal: None,
                    description: "root exited with code 0".into(),
                },
            }),
        ],
    );
    let shown = marion(&["ls", &node.0], &repo, &state);
    let text = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        text.contains("  tokens     834 in · 474 out · 91136 cached, or more\n"),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("  cost       $") && l.ends_with(", or more")),
        "{text}"
    );
    assert!(text.contains("  uncounted  "), "{text}");
}

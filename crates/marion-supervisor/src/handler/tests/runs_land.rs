//! **Runs, spawn bases and `node/land`, served** — over the owning fixture's real repository and
//! journal, with no node launched and no model used: a run's members are journaled intents, their
//! spend is the budget book's figure, and a node's work is a branch and a contract written here.

use super::owns_nodes::{Owning, call_on, hello_operator, owning, params};
use super::*;
use marion_core::budget::{BudgetLevel, BudgetScope};
use marion_core::contract::{Isolation, Oid, TaskId, TokenUsage};
use marion_core::journal::{RunCancelRequested, RunOpened, UsageRecorded};
use marion_core::proto::params::{
    AgentSpawnParams, NodeLandParams, RunCancelParams, RunGetParams, RunOpenParams,
};
use marion_core::runs::{RunId, RunState};
use marion_core::workflow::LandMode;

const OPERATOR: ConnId = ConnId(501);

/// `n` millionths of a dollar: every figure in these tests.
fn usd(n: u64) -> marion_core::price::Usd {
    marion_core::price::Usd::from_micros(n)
}

/// A live spend of `n` millionths, at a listed price.
fn cost(n: u64) -> marion_core::price::Cost {
    marion_core::price::Cost {
        usd: usd(n),
        basis: Some(marion_core::price::Basis::Listed),
    }
}

fn operator(fx: &Owning) {
    hello_operator(fx, OPERATOR).expect("the operator's hello");
}

fn open(fx: &Owning, budget: Option<u64>, timeout: Option<u64>) -> RunId {
    match call_on(
        fx,
        OPERATOR,
        Call::RunOpen(RunOpenParams {
            budget_usd: budget.map(usd),
            timeout_secs: timeout,
            label: Some("fan-out".into()),
        }),
    ) {
        Ok(MethodResult::RunOpen(r)) => r.run_id,
        other => panic!("{other:?}"),
    }
}

fn get(fx: &Owning, run: &RunId) -> marion_core::proto::result::RunGetResult {
    match call_on(
        fx,
        OPERATOR,
        Call::RunGet(RunGetParams {
            run_id: run.clone(),
        }),
    ) {
        Ok(MethodResult::RunGet(r)) => r,
        other => panic!("{other:?}"),
    }
}

fn cancel(fx: &Owning, run: &RunId) -> Result<MethodResult, RpcError> {
    call_on(
        fx,
        OPERATOR,
        Call::RunCancel(RunCancelParams {
            run_id: run.clone(),
            force: false,
        }),
    )
}

/// A top-level contracted member of `run`, as the operator's spawn journals one.
fn member(agent: &str, parent: Option<&str>, run: &RunId) -> RecordKind {
    let RecordKind::SpawnIntent(mut i) =
        intent(agent, parent, "codex", u32::from(parent.is_some()))
    else {
        unreachable!()
    };
    i.task_id = Some(TaskId(format!("task-{agent}")));
    i.run = Some(run.clone());
    RecordKind::SpawnIntent(i)
}

fn ended(agent: &str) -> RecordKind {
    RecordKind::Exited(Exited {
        agent_id: id(agent),
        status: ExitStatus::Ok,
        exit: ProcessExit {
            code: Some(0),
            signal: None,
            description: "done".into(),
        },
    })
}

/// A run of `agent` that cost `micros` millionths of a dollar: as many input tokens on Haiku 4.5,
/// a dollar a million.
fn spent(agent: &str, micros: u64) -> RecordKind {
    RecordKind::UsageRecorded(UsageRecorded {
        extent: Default::default(),
        model: Some("claude-haiku-4-5".into()),
        agent_id: id(agent),
        usage: TokenUsage {
            input: micros,
            output: 0,
            cache_read: 0,
            cache_write: 0,
            reasoning: None,
        },
        turns: vec![],
    })
}

fn journal(fx: &Owning, kind: RecordKind) {
    fx.handle.journal_now(kind).expect("journaled");
    fx.handle.live.refresh();
}

/// **Two members share one budget, and spending it ends the run**: each is given what the run
/// has left, their spend counts against the run as a descendant's counts against an ancestor's
/// tree budget, and the crossing that reaches the limit names the run, closes it, and leaves it
/// taking no member.
#[test]
fn two_members_share_a_runs_budget_and_its_limit_ends_the_run() {
    let fx = owning("runs-shared-budget", vec![]);
    operator(&fx);
    let run = open(&fx, Some(1_000), None);
    let key = run.budget_key();
    assert_eq!(
        fx.handle
            .child_budget(&fx.repo, "codex", Some(usd(5_000)), None, Some(&run))
            .and_then(|b| b.tree_usd),
        Some(usd(1_000)),
        "a member is given no more than the run has"
    );
    journal(&fx, member("a", None, &run));
    journal(&fx, member("b", None, &run));
    journal(&fx, member("a-child", Some("a"), &run));
    for m in ["a", "b", "a-child"] {
        fx.handle.register_budget(&id(m));
    }
    assert!(fx.handle.budgets.observe(&id("a"), cost(300)).is_empty());
    assert!(
        fx.handle
            .budgets
            .observe(&id("a-child"), cost(300))
            .is_empty()
    );
    assert_eq!(fx.handle.budgets.remaining_tree(&key), Some(usd(400)));
    assert_eq!(
        fx.handle
            .child_budget(&fx.repo, "codex", Some(usd(5_000)), None, Some(&run))
            .and_then(|b| b.tree_usd),
        Some(usd(400)),
        "the next member is given what the first one's tree left"
    );
    assert_eq!(
        fx.handle.budgets.remaining_tree(&id("b")),
        Some(usd(400)),
        "a member's child is clamped to the run's remainder through its parent"
    );
    // Both members ended, so the run's end cancels nobody.
    journal(&fx, ended("a-child"));
    journal(&fx, ended("a"));
    let crossed = fx.handle.budgets.observe(&id("b"), cost(450));
    let stop = crossed
        .iter()
        .find(|c| c.level == BudgetLevel::Stop)
        .expect("the run's limit was crossed");
    assert_eq!((stop.owner.clone(), stop.scope), (key, BudgetScope::Tree));
    journal(&fx, ended("b"));
    fx.handle.budget_crossed(stop.clone());
    fx.handle.live.refresh();
    let got = get(&fx, &run);
    assert_eq!(
        got.state,
        RunState::Closed,
        "the spent budget ended the run"
    );
    let names: Vec<&str> = got.nodes.iter().map(|n| n.agent_id.0.as_str()).collect();
    assert_eq!(names, ["a", "b", "a-child"], "its members, in spawn order");
    let refused = fx
        .handle
        .run_to_join(Some(&run), None)
        .expect_err("a closed run takes no member");
    assert!(refused.message.contains("closed"), "{}", refused.message);
    let noted = fx.handle.live.read(|r| {
        r.tree()
            .runs()
            .iter()
            .any(|x| x.run_id == run && x.state == RunState::Closed)
    });
    assert!(noted);
}

/// **`run/cancel` ends a run once**: it closes, admits no member, a second cancel is refused as
/// closed, and an unknown run is `NotFound`.
#[test]
fn a_run_cancel_closes_the_run_and_admits_no_member() {
    let fx = owning("runs-cancel", vec![]);
    operator(&fx);
    let run = open(&fx, None, None);
    assert_eq!(get(&fx, &run).state, RunState::Open);
    assert_eq!(
        fx.handle.run_to_join(Some(&run), None).unwrap(),
        Some(run.clone())
    );
    match cancel(&fx, &run) {
        Ok(MethodResult::RunCancel(r)) => assert!(r.nodes.is_empty(), "{r:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(get(&fx, &run).state, RunState::Closed);
    assert!(fx.handle.run_to_join(Some(&run), None).is_err());
    let again = cancel(&fx, &run).expect_err("closed");
    assert!(again.message.contains("closed"), "{}", again.message);
    let unknown = cancel(&fx, &RunId("nope".into())).expect_err("unknown");
    assert_eq!(
        unknown.kind(),
        Some(marion_core::proto::FailureKind::NotFound)
    );
}

/// **`run/list` lists every opened run, oldest first**, each as `run/get` reads it with its
/// members counted, and a member's row names its run (its child's too, inherited).
#[test]
fn run_list_lists_every_run_with_its_state_and_spend() {
    let fx = owning("runs-list", vec![]);
    operator(&fx);
    let list = |fx: &Owning| match call_on(
        fx,
        OPERATOR,
        Call::RunList(marion_core::proto::params::RunListParams {}),
    ) {
        Ok(MethodResult::RunList(r)) => r.runs,
        other => panic!("{other:?}"),
    };
    assert!(list(&fx).is_empty(), "no run opened, none listed");
    let first = open(&fx, Some(1_000), None);
    let second = open(&fx, None, None);
    journal(&fx, member("a", None, &first));
    journal(&fx, member("a-child", Some("a"), &first));
    journal(&fx, spent("a", 300));
    cancel(&fx, &second).expect("closed");
    let runs = list(&fx);
    assert_eq!(
        runs.iter().map(|r| &r.run_id).collect::<Vec<_>>(),
        [&first, &second],
        "oldest first"
    );
    let got = get(&fx, &first);
    assert_eq!(
        (
            runs[0].state,
            runs[0].label.as_deref(),
            runs[0].budget_usd,
            runs[0].spent_usd,
            runs[0].nodes
        ),
        (
            RunState::Open,
            Some("fan-out"),
            Some(usd(1_000)),
            got.spent_usd,
            2
        )
    );
    assert_eq!(runs[1].state, RunState::Closed);
    assert!(
        got.nodes.iter().all(|n| n.run.as_ref() == Some(&first)),
        "each member's row names its run: {:?}",
        got.nodes
    );
}

/// **A restart keeps the run and what it has left**: an open run's budget goes back in the book
/// with its members' recorded spend under it, and a run left stopping is ended.
#[test]
fn a_restart_keeps_an_open_run_and_its_remaining_budget() {
    let open_run = RunId("019f0000-0000-7000-8000-0000000000a1".into());
    let stopping = RunId("019f0000-0000-7000-8000-0000000000a2".into());
    let opened = |run: &RunId| {
        RecordKind::RunOpened(RunOpened {
            run_id: run.clone(),
            label: None,
            budget_usd: Some(usd(1_000)),
            deadline: None,
        })
    };
    let fx = owning(
        "runs-restart",
        vec![
            opened(&open_run),
            member("a", None, &open_run),
            spent("a", 300),
            ended("a"),
            member("a-child", Some("a"), &open_run),
            spent("a-child", 250),
            ended("a-child"),
            opened(&stopping),
            RecordKind::RunCancelRequested(RunCancelRequested {
                run_id: stopping.clone(),
                note: None,
            }),
        ],
    );
    operator(&fx);
    assert_eq!(
        fx.handle.budgets.remaining_tree(&open_run.budget_key()),
        Some(usd(450)),
        "1,000 less the 550 its members recorded"
    );
    let got = get(&fx, &open_run);
    assert_eq!((got.state, got.spent_usd), (RunState::Open, usd(550)));
    assert_eq!(got.budget_usd, Some(usd(1_000)));
    assert_eq!(
        get(&fx, &stopping).state,
        RunState::Closed,
        "a run left stopping is ended"
    );
    // A member resumed after the restart counts on from what was recorded, never twice.
    fx.handle.register_budget(&id("a"));
    assert_eq!(
        fx.handle.budgets.remaining_tree(&open_run.budget_key()),
        Some(usd(450))
    );
}

/// **A member's clock is clamped under its run's**, and a run whose clock is spent admits no one.
#[test]
fn a_members_wall_clock_is_clamped_to_what_is_left_of_its_runs() {
    let past = RunId("019f0000-0000-7000-8000-0000000000b1".into());
    let fx = owning(
        "runs-wall",
        vec![RecordKind::RunOpened(RunOpened {
            run_id: past.clone(),
            label: None,
            budget_usd: None,
            deadline: Some(SystemTime::from_unix_millis(1_000)),
        })],
    );
    operator(&fx);
    let run = open(&fx, None, Some(100));
    let clamped = fx.handle.run_wall_secs(900, Some(&run)).unwrap();
    assert!((98..=100).contains(&clamped), "{clamped}");
    assert_eq!(fx.handle.run_wall_secs(30, Some(&run)).unwrap(), 30);
    assert_eq!(fx.handle.run_wall_secs(900, None).unwrap(), 900);
    let spent = fx.handle.run_wall_secs(900, Some(&past)).unwrap_err();
    assert!(
        spent.message.contains("wall clock is spent"),
        "{}",
        spent.message
    );
}

/// **A node's children are in its own run, and only the operator puts a node into one**: a
/// parent in a run passes it on and may name only it; a parent in no run may name none.
#[test]
fn a_node_may_spawn_only_into_its_own_run() {
    let fx = owning("runs-join", vec![]);
    operator(&fx);
    let mine = open(&fx, None, None);
    let other = open(&fx, None, None);
    journal(&fx, member("in-run", None, &mine));
    journal(&fx, intent("outside", None, "codex", 0));
    let join =
        |asked: Option<&RunId>, parent: &str| fx.handle.run_to_join(asked, Some(&id(parent)));
    assert_eq!(
        join(None, "in-run").unwrap(),
        Some(mine.clone()),
        "inherited"
    );
    assert_eq!(join(Some(&mine), "in-run").unwrap(), Some(mine.clone()));
    let elsewhere = join(Some(&other), "in-run").expect_err("another run");
    assert!(
        elsewhere.message.contains("own run"),
        "{}",
        elsewhere.message
    );
    let widened = join(Some(&mine), "outside").expect_err("not the node's to grant");
    assert!(
        widened.message.contains("only the operator"),
        "{}",
        widened.message
    );
    assert_eq!(join(None, "outside").unwrap(), None);
}

/// **Opening a run refuses what could run nothing**, and a label that is not plain text.
#[test]
fn a_run_that_could_run_nothing_is_refused() {
    let fx = owning("runs-open-refused", vec![]);
    operator(&fx);
    for (p, field) in [
        (
            RunOpenParams {
                budget_usd: Some(usd(0)),
                ..Default::default()
            },
            "budget_usd",
        ),
        (
            RunOpenParams {
                timeout_secs: Some(0),
                ..Default::default()
            },
            "timeout_secs",
        ),
        (
            RunOpenParams {
                label: Some("x\u{1b}[2J".into()),
                ..Default::default()
            },
            "label",
        ),
    ] {
        let e = call_on(&fx, OPERATOR, Call::RunOpen(p)).expect_err(field);
        assert_eq!(
            e.data.as_ref().and_then(|d| d.subject.as_deref()),
            Some(field)
        );
    }
}

/// **A race joins a run**: its `run` is decided once before the race is written, so a race naming
/// a run that takes no member, or one that does not exist, is refused by `run` with no race
/// journaled, and a race in an open run goes past it (here to its unknown seat types, so nothing
/// launches).
#[test]
fn a_race_joins_a_run_and_a_closed_run_refuses_the_whole_race() {
    let fx = owning("runs-race", vec![]);
    operator(&fx);
    let race_in = |run: &RunId| {
        let mut p = params(None, 60);
        p.repo = Some(fx.repo.clone());
        p.isolation = Some(Isolation::Worktree);
        p.agent_type = String::new();
        p.candidates = vec!["no-such-a".into(), "no-such-b".into()];
        p.verification = vec!["true".into()];
        p.run = Some(run.clone());
        call_on(&fx, OPERATOR, Call::AgentSpawn(p)).expect_err("no seat type exists")
    };
    let subject = |e: &RpcError| e.data.as_ref().and_then(|d| d.subject.clone());

    let open_run = open(&fx, None, Some(100));
    let past_run = race_in(&open_run);
    assert_eq!(
        subject(&past_run).as_deref(),
        Some("candidates"),
        "an open run takes the race: {}",
        past_run.message
    );

    cancel(&fx, &open_run).unwrap();
    let closed = race_in(&open_run);
    assert_eq!(
        subject(&closed).as_deref(),
        Some("run"),
        "{}",
        closed.message
    );
    assert!(
        closed.message.contains("takes no new member"),
        "{}",
        closed.message
    );
    let unknown = race_in(&RunId("nope".into()));
    assert!(
        unknown.message.contains("no run `nope`"),
        "{}",
        unknown.message
    );
    let races = super::journal_records(&fx.project.journal())
        .into_iter()
        .filter(|r| matches!(r.kind, RecordKind::RaceOpened(_)))
        .count();
    assert_eq!(races, 0, "nothing refused was written as a race");
}

/// The operator's contracted spawn into `repo`, naming `base`.
fn based(fx: &Owning, base: &str) -> AgentSpawnParams {
    let mut p = params(None, 60);
    p.repo = Some(fx.repo.clone());
    p.isolation = Some(Isolation::Worktree);
    p.base = Some(base.into());
    p
}

/// **A `base` that is not a commit-ish of this repository is refused before anything starts**: an
/// option, a revision expression, a name with no commit, and a base where none applies (a review,
/// a `shared-cwd` root, a race), and a `run` on a root.
#[test]
fn a_base_that_is_not_a_commit_of_this_repository_is_refused() {
    let fx = owning("runs-base-refused", vec![]);
    operator(&fx);
    let refused = |p: AgentSpawnParams| {
        call_on(&fx, OPERATOR, Call::AgentSpawn(p)).expect_err("refused before any launch")
    };
    for (base, says) in [
        ("-x", "starts or ends"),
        ("main~1", "character"),
        ("main..x", "not a ref name"),
        ("@{u}", "character"),
        ("no-such-branch", "names no commit"),
        ("", "is empty"),
    ] {
        let e = refused(based(&fx, base));
        assert_eq!(
            e.data.as_ref().and_then(|d| d.subject.as_deref()),
            Some("base"),
            "{base:?}: {}",
            e.message
        );
        assert!(e.message.contains(says), "{base:?}: {}", e.message);
    }
    let mut review = based(&fx, "main");
    review.review_of = Some(id("someone"));
    assert!(refused(review).message.contains("reviewer"));
    let mut race = based(&fx, "main");
    race.candidates = vec!["codex".into(), "claude".into()];
    assert!(refused(race).message.contains("race"));
    // A root: the operator's own session, stating nothing a contract would.
    let root = || {
        let mut p = params(None, 60);
        p.repo = Some(fx.repo.clone());
        p.writable_scope = vec![];
        p.acceptance_criteria = vec![];
        p.verification = vec![];
        p
    };
    let mut base_root = root();
    base_root.base = Some("main".into());
    let mut run_root = root();
    run_root.run = Some(RunId("r".into()));
    for (p, field) in [(base_root, "base"), (run_root, "run")] {
        let e = refused(p);
        assert_eq!(
            e.data.as_ref().and_then(|d| d.subject.as_deref()),
            Some(field),
            "{}",
            e.message
        );
        assert!(e.message.contains("a root"), "{}", e.message);
    }
}

// --- node/land ----------------------------------------------------------------------------------

fn git(repo: &std::path::Path, args: &[&str]) -> String {
    let out = marion_harness::env_filter::git_command()
        .current_dir(repo)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A commit on top of `parent` that adds `file`, made without touching the checkout.
fn commit_on(repo: &std::path::Path, parent: &str, file: &str) -> String {
    let blob = {
        let mut c = marion_harness::env_filter::git_command();
        c.current_dir(repo)
            .args(["hash-object", "-w", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = c.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(file.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let base_tree = git(repo, &["rev-parse", &format!("{parent}^{{tree}}")]);
    let index = repo.join(".git").join(format!("land-index-{file}"));
    let with_index = |args: &[&str]| {
        let out = marion_harness::env_filter::git_command()
            .current_dir(repo)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    with_index(&["read-tree", &base_tree]);
    with_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},{file}"),
    ]);
    let tree = with_index(&["write-tree"]);
    git(repo, &["commit-tree", &tree, "-p", parent, "-m", file])
}

/// Node `child`'s contract: ended `status`, its work on `branch` at `commit`.
fn landed_contract(fx: &Owning, status: ExitStatus, branch: &str, commit: &str) {
    let mut contract = crate::bridge::contract_that_ran(crate::spawn::ChildOutcome {
        exit_code: Some(0),
        ..Default::default()
    });
    contract.task_id = TaskId("task-child".into());
    let done = contract.completion.as_mut().expect("a completion");
    done.status = status;
    done.branch = Some(branch.into());
    done.commit = Some(Oid(commit.into()));
    let path = fx.project.agent(&id("child")).contract(&contract.task_id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&contract).unwrap()).unwrap();
}

fn land(fx: &Owning, onto: &str, mode: LandMode) -> Result<MethodResult, RpcError> {
    call_on(
        fx,
        OPERATOR,
        Call::NodeLand(NodeLandParams {
            agent_id: id("child"),
            onto: onto.into(),
            mode,
        }),
    )
}

/// **The operator lands a finished node's branch, as a workflow's land step would**: `ff` moves
/// a branch only forward, and only while it is not checked out elsewhere or dirty here; `branch`
/// names the command that merges; a node that did not pass, or whose branch moved off its
/// contract's commit, is refused, as is a landing that would need a merge.
#[test]
fn the_operator_lands_a_passed_nodes_branch_and_every_refusal_holds() {
    let fx = owning("runs-land", vec![]);
    operator(&fx);
    let mut child = intent("child", None, "codex", 0);
    if let RecordKind::SpawnIntent(i) = &mut child {
        i.task_id = Some(TaskId("task-child".into()));
    }
    journal(&fx, child);
    let repo = &fx.repo;
    let main = git(repo, &["rev-parse", "main"]);
    let work = commit_on(repo, &main, "work.txt");
    git(repo, &["branch", "marion/child-work", &work]);
    git(repo, &["branch", "integration", &main]);
    let diverged = commit_on(repo, &main, "other.txt");
    git(repo, &["branch", "elsewhere", &diverged]);

    landed_contract(&fx, ExitStatus::Failed, "marion/child-work", &work);
    let unverified = land(&fx, "integration", LandMode::Ff).expect_err("did not pass");
    assert!(
        unverified.message.contains("did not pass"),
        "{}",
        unverified.message
    );

    landed_contract(&fx, ExitStatus::Ok, "marion/child-work", &main);
    let moved = land(&fx, "integration", LandMode::Ff).expect_err("tip differs");
    assert!(moved.message.contains("moved"), "{}", moved.message);

    landed_contract(&fx, ExitStatus::Ok, "main", &main);
    let foreign = land(&fx, "integration", LandMode::Ff).expect_err("not marion's");
    assert!(
        foreign.message.contains("not a branch marion made"),
        "{}",
        foreign.message
    );

    landed_contract(&fx, ExitStatus::Ok, "marion/child-work", &work);
    let merge = land(&fx, "elsewhere", LandMode::Ff).expect_err("would need a merge");
    assert!(merge.message.contains("never makes"), "{}", merge.message);
    assert_eq!(
        git(repo, &["rev-parse", "elsewhere"]),
        diverged,
        "untouched"
    );

    match land(&fx, "integration", LandMode::Branch) {
        Ok(MethodResult::NodeLand(r)) => {
            assert!(!r.landed && r.note.contains("merge with"), "{r:?}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        git(repo, &["rev-parse", "integration"]),
        main,
        "branch mode moves nothing"
    );

    match land(&fx, "integration", LandMode::Ff) {
        Ok(MethodResult::NodeLand(r)) => {
            assert!(r.landed, "{r:?}");
            assert_eq!(r.commit.0, work);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(git(repo, &["rev-parse", "integration"]), work);
    match land(&fx, "integration", LandMode::Ff) {
        Ok(MethodResult::NodeLand(r)) => assert!(r.note.contains("already"), "{r:?}"),
        other => panic!("{other:?}"),
    }

    // `main` is checked out in the repository itself: moved there only while it is clean.
    std::fs::write(repo.join("src/keep.txt"), "dirty\n").unwrap();
    let dirty = land(&fx, "main", LandMode::Ff).expect_err("uncommitted change");
    assert!(dirty.message.contains("uncommitted"), "{}", dirty.message);
    git(repo, &["checkout", "--", "src/keep.txt"]);
    assert!(matches!(
        land(&fx, "main", LandMode::Ff),
        Ok(MethodResult::NodeLand(_))
    ));
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), work);
    assert!(
        repo.join("work.txt").is_file(),
        "the checkout moved with it"
    );

    let gone = call_on(
        &fx,
        OPERATOR,
        Call::NodeLand(NodeLandParams {
            agent_id: id("nobody"),
            onto: "integration".into(),
            mode: LandMode::Ff,
        }),
    )
    .expect_err("unknown");
    assert_eq!(gone.kind(), Some(marion_core::proto::FailureKind::NotFound));
}

/// Node `agent`'s ended contract: cut at `base`, its work at `commit`, its own delta `own`.
fn chained_contract(fx: &Owning, agent: &str, base: &str, commit: &str, own: &str) {
    let mut contract = crate::bridge::contract_that_ran(crate::spawn::ChildOutcome {
        exit_code: Some(0),
        ..Default::default()
    });
    contract.task_id = TaskId(format!("task-{agent}"));
    contract.base_commit = Some(Oid(base.into()));
    let done = contract.completion.as_mut().expect("a completion");
    done.commit = Some(Oid(commit.into()));
    done.changed_paths = vec![own.into()];
    done.diff = Some(marion_core::contract::Capped::whole(format!(
        "+++ b/{own}\n+{own}\n"
    )));
    let path = fx.project.agent(&id(agent)).contract(&contract.task_id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&contract).unwrap()).unwrap();
}

/// **A review judges the whole change, not the reviewed node's own increment.** A workflow's
/// fixer is cut at its build's commit, so its own diff holds only the CHANGELOG it added; the
/// review is shown the patch from the build's base, which holds the build's test as well, and is
/// told which part is the fixer's. A node cut at `HEAD` is shown its own change, whatever commit
/// that was.
#[test]
fn a_review_of_a_fixer_sees_the_whole_change_from_the_builds_base() {
    let fx = owning("review-whole-change", vec![]);
    let repo = &fx.repo;
    let main = git(repo, &["rev-parse", "main"]);
    let build = commit_on(repo, &main, "reject_test.rs");
    let fixer = commit_on(repo, &build, "CHANGELOG.md");
    let seat = |wf: &str| marion_core::workflow::WorkflowSeat {
        wf_id: marion_core::workflow::WorkflowId(wf.into()),
        step: 1,
        round: 1,
        part: 0,
    };
    for (agent, wf) in [
        ("build", Some("wf-a")),
        ("fixer", Some("wf-a")),
        ("lone", None),
    ] {
        let mut i = intent(agent, None, "codex", 0);
        if let RecordKind::SpawnIntent(i) = &mut i {
            i.task_id = Some(TaskId(format!("task-{agent}")));
            i.workflow = wf.map(seat);
        }
        journal(&fx, i);
        journal(
            &fx,
            RecordKind::Exited(marion_core::journal::Exited {
                agent_id: id(agent),
                status: ExitStatus::Ok,
                exit: marion_core::contract::ProcessExit {
                    code: Some(0),
                    signal: None,
                    description: "exited 0".into(),
                },
            }),
        );
    }
    chained_contract(&fx, "build", &main, &build, "reject_test.rs");
    chained_contract(&fx, "fixer", &build, &fixer, "CHANGELOG.md");
    // Cut at `HEAD`, which here was the build's commit: never a link.
    chained_contract(&fx, "lone", &build, &fixer, "CHANGELOG.md");
    let env = fx.handle.spawn_env.clone().expect("an owning handle's env");
    let reviewed = |agent: &str| {
        let r = fx
            .handle
            .reviewed(&env, repo, &id(agent), &super::super::ReadScope::Everything)
            .unwrap_or_else(|e| panic!("{agent}: {e:?}"));
        (
            r.review.clone(),
            crate::review::prompt(&r.review, &r.contract),
        )
    };

    let (target, prompt) = reviewed("fixer");
    assert_eq!(target.built_on, vec![id("build")]);
    assert_eq!(target.base, Some(Oid(main.clone())));
    let mut paths = target.changed_paths.clone();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            std::path::PathBuf::from("CHANGELOG.md"),
            "reject_test.rs".into()
        ]
    );
    assert_eq!(
        target.increment,
        vec![std::path::PathBuf::from("CHANGELOG.md")]
    );
    let diff = &target.diff.as_ref().expect("a diff").value;
    assert!(
        diff.contains("+++ b/reject_test.rs") && diff.contains("+++ b/CHANGELOG.md"),
        "both parts are in the diff: {diff}"
    );
    for says in [
        "## The change under review",
        "marion node build",
        &format!("from commit {main}"),
        "This node's own increment changed:\n- CHANGELOG.md",
        "- reject_test.rs",
    ] {
        assert!(prompt.contains(says), "{says:?} in:\n{prompt}");
    }

    let (own, prompt) = reviewed("lone");
    assert!(own.built_on.is_empty(), "{own:?}");
    assert_eq!(
        own.changed_paths,
        vec![std::path::PathBuf::from("CHANGELOG.md")]
    );
    assert!(!prompt.contains("The change under review"), "{prompt}");
    assert!(!prompt.contains("reject_test.rs"), "{prompt}");
}

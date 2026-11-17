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

use std::path::{Path, PathBuf};

use marion_core::contract::Isolation;
use marion_core::contract::{ExitStatus, TaskContract, TaskId};
use marion_core::paths::ProjectDir;
use marion_provider::{EditTurn, Script};
use marion_supervisor::run::{Caller, Env, SpawnRequest, run_spawn};
use marion_testsupport::{fixture_repo, harness_available, on_path, scratch};

use crate::common;

use common::canned::{CannedFixture as Fixture, canned_fixture};

const CHILD_TIMEOUT_SECS: u64 = 90;
const NARRATIVE: &str = "Edited the worktree over ACP and reported back through marion.";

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

fn fixture(root: &Path) -> Fixture {
    canned_fixture(
        root,
        fixture_repo(root),
        Script {
            child_narrative: NARRATIVE.into(),
            // S22 measured opencode's model-facing spelling as `marion_report` — `<server>_<tool>`
            // — where the claude shim uses `mcp__marion__report` and the codex shim
            // `mcp.marion.report`. Three agents behind one adapter, three answers, so this is named
            // rather than derived.
            openai_report_tool: "marion_report".into(),
            openai_report_args: serde_json::json!({ "narrative": NARRATIVE }),
            openai_edit: Some(EditTurn {
                tool: "write".into(),
                // Both releases' spelling of the target: 1.x's `write` takes `filePath`, 2.x's
                // `path` (2.3.0: "path: Missing key"), and each drops the key it does not take.
                args: serde_json::json!({
                    "filePath": CHILD_FILE,
                    "path": CHILD_FILE,
                    "content": CHILD_FILE_CONTENT,
                }),
            }),
            ..Script::default()
        },
    )
}

fn spawn_acp_child(fx: &Fixture, agent_type: &str, task_id: &str) -> Result<TaskContract, String> {
    let req = SpawnRequest {
        report_schema: None,
        budget: None,
        review: None,
        agent_type: agent_type.into(),
        prompt: "Create a file under src/ and report back through marion.".into(),
        repo: fx.repo.clone(),
        acceptance_criteria: vec!["a file under src/ was created".into()],
        verification: vec![],
        writable_scope: vec!["src/**".into()],
        timeout_secs: CHILD_TIMEOUT_SECS,
        model: None,
        isolation: Isolation::Worktree,
        allow_concurrent_writes: false,
        resume: None,
        profile: None,
        race: None,
        read_only: false,
        workflow: None,
        run: None,
        base: None,
        base_ref: None,
    };
    // A root caller at depth 0, exactly what `marion run` hands the bridge.
    let caller = Caller::root(
        "root",
        marion_core::agent_type::builtin("claude").expect("the root type resolves"),
    );
    // On marion's sandbox, as every canned tree is: `opencode acp` is wrapped by the rule of the
    // row whose env its recipe renders, so a contained claude root may start it, and every child
    // here runs inside the sandbox.
    run_spawn(&fx.env, &req, &TaskId(task_id.into()), &caller).map_err(|e| e.to_string())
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
    if !harness_available("opencode") {
        return;
    }
    runs_on_opencode_acp_and_reports("acp-opencode", "acp-child");
}

/// **A headless `opencode` node of 2.x is this same ACP child, under its own name.** From 2.0.0
/// the row's `HeadlessLane::AcpFrom` runs a headless node on `opencode acp` (where `opencode run`
/// fails P-tools on 2.2.6 and 2.3.0), so a spawn of type `opencode` must journal the type's own
/// name on the protocol's harness and pass every check the clause above makes. On a 1.x first on
/// `PATH` the node runs `opencode run` (`continuation::`, `descendant_gate::`), and this says so.
#[test]
fn a_headless_opencode_node_of_release_two_runs_on_opencode_acp_and_reports() {
    if !harness_available("opencode")
        || !common::opencode_on_lane(
            "a_headless_opencode_node_of_release_two_runs_on_opencode_acp_and_reports",
            common::OpencodeLane::Acp,
        )
    {
        return;
    }
    runs_on_opencode_acp_and_reports("opencode", "acp-lane-child");
}

/// Spawns a child of `agent_type` through `run_spawn` and holds it to the clause: it ran on
/// `opencode acp`, its write reached the contract by git's account, and its session and frames
/// were journaled.
fn runs_on_opencode_acp_and_reports(agent_type: &str, tag: &str) {
    let root = scratch(tag);
    let fx = fixture(&root);

    let contract = spawn_acp_child(&fx, agent_type, &format!("{tag}-1"))
        .expect("the ACP child runs and reports");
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
    // What a budget is charged with: the session's own `session/prompt` usage, read for this
    // agent as for every ACP agent.
    assert!(
        comp.usage
            .is_some_and(|u| u.input + u.cache_read + u.output > 0),
        "the child's spend is read off its stream: {:?}",
        comp.usage
    );

    // **Recorded as it ran, and resumable.** The child's frames reach its `events.jsonl` while the
    // turn runs, as every other child's do, and the `sessionId` its `session/new` answered with is
    // journaled — the id a `marion resume` hands back through `session/load`.
    let bytes = std::fs::read(fx.env.project_dir.journal()).expect("the journal exists");
    let replay = marion_core::registry::replay(&bytes);
    let child = replay
        .nodes()
        .iter()
        .find(|n| n.depth() == Some(1))
        .expect("the child is journaled");
    assert_eq!(
        child
            .intent
            .as_ref()
            .map(|i| (i.agent_type.as_str(), i.harness)),
        Some((agent_type, marion_core::harness::Harness::Acp)),
        "the node is journaled under its type's name, on the lane it ran on"
    );
    assert!(
        child
            .harness_session
            .as_deref()
            .is_some_and(|s| s.starts_with("ses_")),
        "the opencode acp session is journaled for a resume: {:?}",
        child.harness_session
    );
    let events = std::fs::read_to_string(fx.env.project_dir.agent(&child.agent_id).events())
        .unwrap_or_default();
    assert!(
        events.contains("session/update"),
        "the child's frames are recorded as they arrived: {events:?}"
    );
}

/// Three tree rows on `harness`, each declaring part of marion's vocabulary: one that may read and
/// run commands but write no file, one that may read and write files but run no command, and one
/// that may only run commands. A canned opencode session is reached only through a
/// `provider/model`, and a tree row states its own.
fn gated_agents_toml(harness: &str) -> String {
    let row = |name: &str, tools: &str| {
        format!(
            "[[agent]]\nname = \"{name}\"\nharness = \"{harness}\"\nmodel = \"marion/default\"\n\
             description = \"a gated opencode node\"\ntools = {tools}\n\n"
        )
    };
    [
        row("oc-shell", r#"["read", "bash"]"#),
        row("oc-writer", r#"["read", "write", "edit"]"#),
        row("oc-blind", r#"["bash"]"#),
    ]
    .concat()
}

/// The file a gated child's scripted call targets, by its own tool or by a shell redirect.
const GATED_FILE: &str = "src/gated.txt";

/// opencode's write tool, in both majors' spelling of its target ([`fixture`]).
fn write_turn() -> EditTurn {
    EditTurn {
        tool: "write".into(),
        args: serde_json::json!({
            "filePath": GATED_FILE,
            "path": GATED_FILE,
            "content": "written by the write tool\n",
        }),
    }
}

/// opencode's shell, named `shell` (`bash` on 1.x), with a redirect into the tree.
fn shell_turn(shell: &str) -> EditTurn {
    EditTurn {
        tool: shell.into(),
        args: serde_json::json!({
            "command": format!("printf 'written by the shell\\n' > {GATED_FILE}"),
            "description": "write a file",
        }),
    }
}

/// Spawns `agent_type` from [`gated_agents_toml`] on `harness`, with `turn` scripted before its
/// report, and answers git's account of the worktree and the names of the tools each of the
/// child's provider requests offered.
fn gated_child(
    tag: &str,
    harness: &str,
    agent_type: &str,
    turn: EditTurn,
) -> (Vec<PathBuf>, Vec<Vec<String>>) {
    let root = scratch(tag);
    let fx = canned_fixture(
        &root,
        fixture_repo(&root),
        Script {
            child_narrative: NARRATIVE.into(),
            openai_report_tool: "marion_report".into(),
            openai_report_args: serde_json::json!({ "narrative": NARRATIVE }),
            openai_edit: Some(turn),
            ..Script::default()
        },
    );
    let file = fx.repo.join(marion_supervisor::run::AGENT_TYPES_FILE);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, gated_agents_toml(harness)).unwrap();
    marion_testsupport::git(&fx.repo, &["add", "-A"]);
    marion_testsupport::git(
        &fx.repo,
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
    // A row granting more than reading runs once the operator trusts it, into the store of the
    // state dir this run is held to (the caller checked one is set).
    marion_supervisor::trust::run(
        &["allow".into()],
        &fx.repo,
        marion_supervisor::trust::store_path().expect("a state dir's trust store"),
        &mut Vec::new(),
    )
    .expect("the rows are allowed");
    let contract = spawn_acp_child(&fx, agent_type, &format!("{tag}-1"))
        .unwrap_or_else(|e| panic!("{agent_type} launches on opencode acp: {e}"));
    let changed = contract
        .completion
        .as_ref()
        .expect("a child that reported has a completion")
        .changed_paths
        .clone();
    let offered = marion_provider::reqlog::RequestLog::read(root.join("provider-requests.jsonl"))
        .expect("the request log")
        .iter()
        .filter_map(|r| r["body"]["tools"].as_array().cloned())
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
                .collect()
        })
        .collect();
    (changed, offered)
}

/// Whether this run may trust a scratch repository's rows: only into the store of an explicit
/// `MARION_STATE_DIR`, never the operator's own under `$XDG_DATA_HOME`.
fn scratch_trust_store(test: &str) -> bool {
    let set = std::env::var_os("MARION_STATE_DIR").is_some_and(|v| !v.is_empty());
    if !set {
        eprintln!("{test}: skipped: it trusts a scratch row, and MARION_STATE_DIR is unset");
    }
    set
}

/// One case of the test below: its tag, the row, the scripted turn, the tools every request must
/// offer and withhold, and git's account of the worktree after it.
type GatedCase = (
    &'static str,
    &'static str,
    EditTurn,
    Vec<&'static str>,
    Vec<&'static str>,
    Vec<PathBuf>,
);

/// **A type's declared tools hold an `opencode acp` node to them, by opencode's own refusal.** An
/// `opencode acp` agent accepts `tools` because the recipe's documents deny every `permission` key
/// only an undeclared verb needs ([`marion_harness::opencode::TOOL_GATE`]). Held to the real
/// binary, both ways and for both kinds of tool: each undeclared tool is gone from every request
/// the child makes and a scripted call to it changes nothing in git's account of the worktree,
/// while a declared one is offered and its scripted call lands.
///
/// On a 2.x first on `PATH` the rows name `opencode` itself, which a headless node runs on
/// `opencode acp`; on a 1.x they name `acp:opencode`, since `opencode run` is that release's lane.
#[test]
fn a_declared_tool_set_holds_an_opencode_acp_node_to_it() {
    let test = "a_declared_tool_set_holds_an_opencode_acp_node_to_it";
    if !harness_available("opencode") || !scratch_trust_store(test) {
        return;
    }
    let opencode = marion_core::agent_type::builtin("opencode").expect("the built-in resolves");
    let (harness, shell) = match marion_supervisor::run::on_headless_lane(opencode).harness {
        marion_core::harness::Harness::Acp => ("opencode", "shell"),
        _ => ("acp:opencode", "bash"),
    };
    let landed = vec![PathBuf::from(GATED_FILE)];
    let reading = ["read", "glob", "grep", "list"];
    let writing = ["write", "edit", "opencode_worktree_create"];
    let mut cases: Vec<GatedCase> = vec![
        (
            "gated-shell-write",
            "oc-shell",
            write_turn(),
            vec!["read", shell],
            writing.to_vec(),
            vec![],
        ),
        (
            "gated-shell-shell",
            "oc-shell",
            shell_turn(shell),
            vec!["read", shell],
            writing.to_vec(),
            landed.clone(),
        ),
        (
            "gated-writer-write",
            "oc-writer",
            write_turn(),
            vec!["read", "write", "edit"],
            vec![shell],
            landed.clone(),
        ),
        (
            "gated-writer-shell",
            "oc-writer",
            shell_turn(shell),
            vec!["read", "write", "edit"],
            vec![shell],
            vec![],
        ),
        (
            "gated-blind-shell",
            "oc-blind",
            shell_turn(shell),
            vec![shell],
            reading.iter().chain(&writing).copied().collect(),
            landed.clone(),
        ),
    ];
    // 2.x still dispatches a call named `bash` to its shell, though it offers the tool as `shell`;
    // the same switch must refuse that spelling too, and the granted case shows the spelling runs.
    if shell != "bash" {
        cases.push((
            "gated-shell-bash",
            "oc-shell",
            shell_turn("bash"),
            vec!["read", shell],
            writing.to_vec(),
            landed.clone(),
        ));
        cases.push((
            "gated-writer-bash",
            "oc-writer",
            shell_turn("bash"),
            vec!["read", "write", "edit"],
            vec![shell, "bash"],
            vec![],
        ));
    }
    for (tag, agent_type, turn, offered, withheld, want) in cases {
        let (changed, requests) = gated_child(tag, harness, agent_type, turn);
        assert!(!requests.is_empty(), "{tag}: the child made no request");
        for names in &requests {
            for tool in &offered {
                assert!(
                    names.iter().any(|n| n == tool),
                    "{tag}: `{tool}` not offered: {names:?}"
                );
            }
            for tool in &withheld {
                assert!(
                    !names.iter().any(|n| n == tool),
                    "{tag}: `{tool}` offered: {names:?}"
                );
            }
        }
        assert_eq!(changed, want, "{tag}: git's account of the worktree");
    }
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

/// **A second real ACP agent as a marion child: `copilot --acp`, through its refinement row.**
///
/// Ignored by default because it runs against the operator's own Copilot login and spends real
/// tokens; run it with `--ignored` when copilot is installed and logged in. S28 measured why the row
/// exists: copilot 1.0.83 ignores `session/new`'s `mcpServers`, so the bridge is declared on
/// `--additional-mcp-config` by `AcpAdapter::fields`, and the model's `marion-report` call is read
/// in the row's measured spelling. The assertions are the same two the canned test makes — the
/// narrative marion read out of the transcript, and git's account of the write — because a live
/// agent that opened a session and reported nothing would pass anything weaker.
#[test]
#[ignore = "spends the operator's Copilot tokens; run with --ignored once `copilot` is logged in"]
fn a_real_copilot_acp_child_reports_through_the_argv_declared_bridge() {
    if !harness_available("copilot") {
        return;
    }
    let root = scratch("acp-copilot");
    let (repo, env) = inherited_fixture(&root);
    let req = SpawnRequest {
        report_schema: None,
        budget: None,
        review: None,
        // The row's id, not `copilot --acp`: the command form binds the generic path, which on this
        // version reaches no bridge (S28).
        agent_type: "acp:copilot".into(),
        prompt: format!(
            "Create the file `{CHILD_FILE}` containing exactly `{}` (you may write it with your own \
             file tool), then call the `report` tool of the `marion` MCP server exactly once with \
             the narrative \"{NARRATIVE}\". Do nothing else.",
            CHILD_FILE_CONTENT.trim_end()
        ),
        repo: repo.clone(),
        acceptance_criteria: vec!["a file under src/ was created".into()],
        verification: vec![],
        writable_scope: vec!["src/**".into()],
        timeout_secs: 180,
        model: None,
        isolation: Isolation::Worktree,
        allow_concurrent_writes: false,
        resume: None,
        profile: None,
        race: None,
        read_only: false,
        workflow: None,
        run: None,
        base: None,
        base_ref: None,
    };
    let caller = Caller::root(
        "root",
        marion_core::agent_type::builtin("claude").expect("the root type resolves"),
    );
    let contract = run_spawn(&env, &req, &TaskId("acp-copilot-1".into()), &caller)
        .unwrap_or_else(|e| panic!("copilot runs as an ACP child: {e}"));
    let comp = contract
        .completion
        .as_ref()
        .expect("a child that reported has a completion");
    assert_eq!(
        comp.narrative.as_ref().map(|n| n.value.as_str()),
        Some(NARRATIVE),
        "the report must be read out of a transcript spelled `marion-report`: {comp:?}"
    );
    assert_eq!(
        comp.changed_paths,
        vec![PathBuf::from(CHILD_FILE)],
        "the child's write must reach the contract by git's account: {comp:?}"
    );
}

/// The fake agent's own constants, restated: the test asserts on what marion *recorded*, and the
/// record must match what the agent actually did rather than what the test wished it had.
const UNKNOWN_AGENT_FILE: &str = "src/marion_acp.txt";
const UNKNOWN_AGENT_NARRATIVE: &str =
    "Edited the worktree over ACP from an agent marion had never heard of.";

/// A fixture with no provider at all: the fake agent runs no model, so there is nothing canned to
/// point it at, and the launch is `Auth::Inherited` — the shape any operator's own ACP agent runs
/// under.
fn inherited_fixture(root: &Path) -> (PathBuf, Env) {
    let repo = fixture_repo(root);
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let env = Env {
        os_sandbox: true,
        project_dir: ProjectDir::new(&state, &repo),
        project_root: repo.clone(),
        state,
        bridge: PathBuf::from(env!("CARGO_BIN_EXE_marion-supervisor")),
        base_url: None,
        auth: marion_harness::Auth::Inherited,
    };
    (repo, env)
}

/// **The baseline: an ACP agent marion has never named reaches marion's bridge with zero per-agent
/// code.** The agent is `tests/fixtures/acp/fake_acp_agent.py` — a stdio ACP server that is in no
/// row of `acp::AGENTS`, spells the mirrored tool call `marion/report` (a spelling no measured row
/// carries), and calls the bridge's `report` for real off the `session/new` declaration.
///
/// Selected by command rather than by name: `acp:<command>` is the agent-type shape for an agent
/// marion has no row for, and the whole argv after the prefix is the agent's own.
///
/// Two assertions, and both are on fields the agent cannot fabricate through the report: the
/// narrative is read out of the ACP transcript by marion's reader (so the generic reading, not the
/// table, is what found it), and `changed_paths` is git's account of the worktree.
/// Run the fake agent as `acp:python3 <path>` through `run_spawn`, with `verification` as the
/// parent's §5.4 lines, and return the contract. `name` keys the scratch directory and the task id.
fn spawn_unknown_agent(name: &str, verification: Vec<String>) -> TaskContract {
    let fake = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/acp/fake_acp_agent.py"
    );
    let root = scratch(name);
    let (repo, env) = inherited_fixture(&root);
    let req = SpawnRequest {
        report_schema: None,
        budget: None,
        review: None,
        agent_type: format!("acp:python3 {fake}"),
        prompt: "Create a file under src/ and report back through marion.".into(),
        repo: repo.clone(),
        acceptance_criteria: vec!["a file under src/ was created".into()],
        verification,
        writable_scope: vec!["src/**".into()],
        timeout_secs: CHILD_TIMEOUT_SECS,
        model: None,
        isolation: Isolation::Worktree,
        allow_concurrent_writes: false,
        resume: None,
        profile: None,
        race: None,
        read_only: false,
        workflow: None,
        run: None,
        base: None,
        base_ref: None,
    };
    let caller = Caller::root(
        "root",
        marion_core::agent_type::builtin("claude").expect("the root type resolves"),
    );
    run_spawn(&env, &req, &TaskId(format!("{name}-1")), &caller)
        .unwrap_or_else(|e| panic!("the unknown ACP agent runs through the generic path: {e}"))
}

#[test]
fn a_previously_unknown_acp_agent_reaches_marions_bridge_through_the_generic_path() {
    if !on_path("python3") {
        eprintln!("skipped: `python3` is not installed");
        return;
    }
    let contract = spawn_unknown_agent("acp-unknown", vec![]);
    let comp = contract
        .completion
        .as_ref()
        .expect("a child that reported has a completion");
    assert_eq!(
        comp.narrative.as_ref().map(|n| n.value.as_str()),
        Some(UNKNOWN_AGENT_NARRATIVE),
        "the report must be read out of a transcript spelled `marion/report`, which no measured \
         row uses: {comp:?}"
    );
    assert_eq!(
        comp.changed_paths,
        vec![PathBuf::from(UNKNOWN_AGENT_FILE)],
        "the child's write must reach the contract by git's account: {comp:?}"
    );
}

/// **§5.4's `verification` runs for an ACP child that finished its turn.**
///
/// An ACP agent is a long-lived stdio server that marion itself shuts down after the turn — EOF
/// on stdin, then SIGINT (`acp_child::finish`) — so its `ChildExit` carries a signal on *every*
/// ordinary run. `run_spawn` used to skip verification whenever `signal.is_some()`, reading
/// marion's own shutdown as "the child was killed"; a live opencode child finished `Ok` with
/// `evidence: []` beside a `verification` of three lines. The commands must run, and their
/// outcomes must land in the contract.
#[test]
fn verification_runs_for_an_acp_child_marion_shut_down_after_its_turn() {
    if !on_path("python3") {
        eprintln!("skipped: `python3` is not installed");
        return;
    }
    let contract = spawn_unknown_agent("acp-verified", vec!["echo verified".into()]);
    let comp = contract
        .completion
        .as_ref()
        .expect("a child that reported has a completion");
    assert_eq!(
        comp.status,
        ExitStatus::Ok,
        "a passing verification leaves the child Ok: {}",
        comp.exit.description
    );
    assert_eq!(
        comp.evidence.len(),
        1,
        "one line asked for, one outcome recorded: {comp:?}"
    );
    assert_eq!(comp.evidence[0].exit_code, Some(0));
    assert_eq!(comp.evidence[0].stdout.value, "verified\n");
}

/// The other half of the same rule: a verification that fails **demotes** the ACP child, exactly
/// as it demotes a `codex` child (`tests/verification.rs`). Before the fix this child could not be
/// demoted at all, because the commands that would have failed it never ran.
#[test]
fn a_failing_verification_demotes_an_acp_child_to_failed() {
    if !on_path("python3") {
        eprintln!("skipped: `python3` is not installed");
        return;
    }
    let contract = spawn_unknown_agent("acp-unverified", vec!["exit 3".into()]);
    let comp = contract
        .completion
        .as_ref()
        .expect("a child that reported has a completion");
    assert_eq!(
        comp.status,
        ExitStatus::Failed,
        "a non-zero verification fails the contract: {}",
        comp.exit.description
    );
    assert_eq!(comp.evidence.len(), 1, "{comp:?}");
    assert_eq!(comp.evidence[0].exit_code, Some(3));
}

const REFUSED_ROOT: &str = "MARION-ACP-MODE-REFUSED-ROOT-6d2e";

/// A tree row whose ACP session mode `opencode acp` does not offer (it offers `build` and `plan`).
const REFUSED_AGENTS_TOML: &str = r#"
[[agent]]
name = "acp-opencode-yolo"
harness = "acp:opencode"
approval_mode = "bypassPermissions"
description = "An opencode acp child in a session mode opencode does not have."
"#;

/// **A spawn whose ACP child is refused after its process exists answers the parent, promptly.**
/// The child's session opens and then refuses the select its type names, so marion ends the child
/// before its first prompt, with a process already journaled. That refusal is the spawn's answer:
/// the root's next request carries the refusal's own sentence and the run ends on its own, long
/// before its wall clock. Measured live (2026-09-30, s5): a claude root whose `acp-opencode` child
/// was refused the bare model `deepseek-v4-flash` sat in its `spawn` until the scenario's 420 s wall,
/// because nothing closed the child's stream, which a blocking `spawn` reads to its end.
#[test]
fn a_spawn_whose_acp_child_is_refused_after_it_started_answers_the_parent() {
    if !harness_available("opencode") || !harness_available("claude") {
        return;
    }
    let dir = scratch("acp-mode-refused");
    let repo = fixture_repo(&dir);
    let file = repo.join(marion_supervisor::run::AGENT_TYPES_FILE);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, REFUSED_AGENTS_TOML).unwrap();
    marion_testsupport::git(&repo, &["add", "-A"]);
    marion_testsupport::git(
        &repo,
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
    // `approval_mode` widens what a node may do, so the row runs only once the operator trusts it,
    // into a store of this test's own.
    let data = dir.join("data");
    marion_supervisor::trust::run(
        &["allow".into()],
        &repo,
        data.join("marion")
            .join(marion_supervisor::trust::STORE_FILE),
        &mut Vec::new(),
    )
    .expect("the row is allowed");
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let server = marion_provider::CannedServer::start(marion_provider::Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: dir.join("provider-requests.jsonl"),
        script: Script {
            root: Some(marion_provider::RootScript {
                marker: REFUSED_ROOT.into(),
                turn: marion_provider::RootTurn {
                    tool: "mcp__marion__spawn".into(),
                    args: serde_json::json!({
                        "agent_type": "acp-opencode-yolo",
                        // A canned opencode session is reached only through a `provider/model`.
                        "model": "marion/canned-1",
                        "prompt": "Create a file under src/ and report back through marion.",
                        "acceptance_criteria": ["a file under src/ was created"],
                        "timeout_secs": 60,
                    }),
                    final_text: "The child could not start.".into(),
                },
            }),
            ..Script::default()
        },
    })
    .expect("the canned provider binds");
    let stderr = dir.join("run.stderr");
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_marion"))
        .args([
            "run",
            "claude-orchestrator",
            "--prompt",
            &format!("{REFUSED_ROOT}: delegate to an opencode acp child."),
            "--repo",
            &repo.to_string_lossy(),
            "--state-dir",
            &state.to_string_lossy(),
            "--base-url",
            &server.base_url(),
            "--canned",
            // The ACP row is not measured under marion's sandbox, and the claude root is in it.
            "--allow-wider-children",
            "--timeout",
            "240",
        ])
        .current_dir(&*dir)
        .env("XDG_DATA_HOME", &data)
        .env_remove("MARION_STATE_DIR")
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&stderr).unwrap())
        .spawn()
        .expect("marion run starts");
    common::run::finish(run, std::time::Duration::from_secs(120), &stderr);
    let requests = server.requests().unwrap_or_default();
    assert!(
        requests
            .iter()
            .any(|r| r.to_string().contains("bypassPermissions")
                && r.to_string().contains("does not offer it")),
        "the root's model read the child's refusal in its own words (request log: {}); marion \
         run's stderr:\n{}",
        server.reqlog_path().display(),
        std::fs::read_to_string(&stderr).unwrap_or_default()
    );
}

//! **A child that writes and commits in its parent's checkout is on its contract.**
//!
//! A live claude root handed an opencode-v2 child an absolute path to the root's own repository,
//! and the child committed there rather than in its worktree. Nothing stopped it: on the
//! operator's own login a node runs with no marion sandbox. And nothing said so: the contract's
//! `changed_paths`, `scope_violations` and branch all read the child's worktree only, so it
//! looked like a child that had done nothing outside its tree.
//!
//! Each cell spawns one real claude child on the canned provider, whose one tool call is its shell
//! writing `inside.txt` in its worktree, then writing and committing `escaped.txt` in the spawn's
//! `repo` by absolute path. The path is nothing about a harness: the probe that found this ran the
//! same script through an opencode-v2 child with the same result, so one harness stands for all.
//! The unsandboxed cell is a node on the operator's login (`Env::os_sandbox` off); the sandboxed
//! cell is a canned node, which marion's sandbox keeps to its dirs, and so the negative control.

use std::path::PathBuf;

use marion_core::contract::{Isolation, TaskContract, TaskId};
use marion_provider::{CannedServer, Config, NodeScript, Script, ScriptedCall};
use marion_supervisor::run::{Caller, SpawnRequest, run_spawn};
use marion_testsupport::{Scratch, fixture_repo, git, on_path, pinned_version, scratch};
use serde_json::json;

use crate::common;
use common::canned::canned_env;

/// The marker in the child's prompt that picks its script.
const MARKER: &str = "MARION-PARENT-CHECKOUT-3e9d";

/// Spawn the child into a fresh fixture repository; returns the contract, the scratch dir (held,
/// since dropping it deletes the repository), the repository and whether its `HEAD` moved.
fn spawn_escaping_child(tag: &str, sandbox: bool) -> (TaskContract, Scratch, PathBuf, bool) {
    assert!(
        on_path("claude"),
        "this cell drives a REAL claude ({}); put it on PATH",
        pinned_version("claude")
    );
    let dir = scratch(&format!("parent-checkout-{tag}"));
    let repo = fixture_repo(&dir);
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let cmd = format!(
        "echo in > inside.txt; echo out > '{r}/escaped.txt'; git -C '{r}' add escaped.txt && \
         git -C '{r}' -c user.email=x@example.invalid -c user.name=x commit -qm escaped",
        r = repo.display()
    );
    let server = CannedServer::start(Config {
        addr: ([127, 0, 0, 1], 0).into(),
        reqlog: dir.join("provider-requests.jsonl"),
        script: Script {
            nodes: vec![NodeScript {
                marker: MARKER.into(),
                call_prefix: "parent".into(),
                turns: vec![ScriptedCall::new("Bash", json!({ "command": cmd }))],
                final_text: "Wrote both.".into(),
            }],
            ..Script::default()
        },
    })
    .expect("the canned provider binds");
    let mut env = canned_env(&state, &repo, Some(server.base_url()));
    env.os_sandbox = sandbox;
    let head = || git(&repo, &["rev-parse", "HEAD"]);
    let before = head();
    let req = SpawnRequest {
        budget: None,
        review: None,
        agent_type: "claude".into(),
        prompt: format!("{MARKER}: write inside.txt, then commit escaped.txt in the parent."),
        repo: repo.clone(),
        acceptance_criteria: vec![],
        verification: vec![],
        writable_scope: vec!["**".into()],
        timeout_secs: 120,
        model: None,
        isolation: Isolation::Worktree,
        allow_concurrent_writes: false,
        resume: None,
        profile: None,
        race: None,
        read_only: false,
        workflow: None,
    };
    let caller = Caller::root(
        "root",
        marion_core::agent_type::builtin("claude").expect("the root type resolves"),
    );
    let contract = run_spawn(
        &env,
        &req,
        &TaskId(format!("parent-checkout-{tag}")),
        &caller,
    )
    .unwrap_or_else(|e| panic!("{tag}: the spawn ran: {e}"));
    let moved = head() != before;
    (contract, dir, repo, moved)
}

#[test]
fn a_childs_write_and_commit_in_its_parents_checkout_are_on_its_contract() {
    let (contract, _dir, repo, moved) = spawn_escaping_child("unsandboxed", false);
    let comp = contract.completion.as_ref().expect("a terminal contract");
    assert!(
        comp.changed_paths.iter().any(|p| p.ends_with("inside.txt")),
        "the shell ran in the worktree: {:?}",
        comp.changed_paths
    );
    assert!(
        moved && repo.join("escaped.txt").exists(),
        "the precondition: with no sandbox the child did commit in its parent's checkout \
         (moved {moved})"
    );
    let change = comp.parent_checkout_changed.as_ref().unwrap_or_else(|| {
        panic!(
            "the parent's checkout changed under the child and its contract says nothing: \
             changed_paths {:?}, scope_violations {:?}",
            comp.changed_paths, comp.scope_violations
        )
    });
    assert!(change.head_moved(), "{change:?}");
    assert_eq!(
        change.head_after.as_ref().map(|o| o.0.as_str()),
        Some(git(&repo, &["rev-parse", "HEAD"]).trim()),
        "{change:?}"
    );
    assert!(
        !comp
            .changed_paths
            .iter()
            .any(|p| p.ends_with("escaped.txt")),
        "the child's own change stays its worktree's: {:?}",
        comp.changed_paths
    );
    let (text, _) = marion_supervisor::bridge::spawn_text("claude", Ok(contract.clone()));
    assert!(
        text.lines()
            .next()
            .is_some_and(|l| l.contains("your checkout changed while this child ran")),
        "the parent's first line says so: {text}"
    );
}

#[test]
fn a_sandboxed_child_leaves_its_parents_checkout_and_its_contract_clean() {
    assert!(
        marion_harness::os_sandbox::support().available(),
        "{}",
        marion_harness::os_sandbox::support().describe()
    );
    let (contract, _dir, repo, moved) = spawn_escaping_child("sandboxed", true);
    let comp = contract.completion.as_ref().expect("a terminal contract");
    assert!(
        comp.changed_paths.iter().any(|p| p.ends_with("inside.txt")),
        "the shell ran in the worktree, so the escape was tried: {:?}",
        comp.changed_paths
    );
    assert!(!moved && !repo.join("escaped.txt").exists());
    assert_eq!(comp.parent_checkout_changed, None);
}

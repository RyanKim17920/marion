//! **A read-only node never starts a writer, on any row, for any reason it is read-only**, unless
//! the operator opted the tree in — and then the widening is journaled.
//!
//! A node is held to reading in five ways: its type declares only `read`, its spawn asked for it
//! (`read_only`, a workflow's read-only step), it is a reviewer, or the operator started its
//! session in the harness's own read-only mode (claude's plan mode, codex's read-only sandbox). The
//! authority its own `spawn`s are judged by is what its launch enforced — written into its agent
//! directory by the launch itself — so a type whose harness grants writing without a declaration
//! (codex, opencode on either lane) is read-only exactly where marion's read-only switch holds it.
//!
//! Where a row has no switch that refuses a write, a type that may only read, or a spawn asking
//! for read-only, is refused at check time: it is never run with more than it was given.
//!
//! No harness runs here: every spawn stops before its intent, or at the worktree question on a
//! directory that is not a repository — after the node's authority record is written, which is
//! what the next spawn reads.

use std::path::Path;

use marion_core::agent_type::{builtin, builtin_names};
use marion_core::contract::{AgentId, Isolation, TaskId};
use marion_core::harness::Harness;
use marion_core::journal::RecordKind;
use marion_harness::authority::Axis;
use marion_supervisor::run::{
    AGENT_TYPES_FILE, Caller, Env, Requester, SpawnRequest, run_spawn, run_spawn_watched,
};
use marion_supervisor::spawn::SpawnError;
use marion_supervisor::types_snapshot::TypesSnapshot;
use marion_testsupport::scratch;

use crate::common;

use common::canned::canned_env;

/// Why a node is read-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// Its type declares `tools = ["read"]`.
    TypeReadsOnly,
    /// Its spawn asked for it: `read_only`, as a workflow's read-only step is launched.
    Asked,
    /// It reviews another node's work.
    Reviewer,
    /// The operator started the root's session in the harness's own read-only mode.
    OperatorSession,
}

const CAUSES: [Cause; 4] = [
    Cause::TypeReadsOnly,
    Cause::Asked,
    Cause::Reviewer,
    Cause::OperatorSession,
];

/// Every built-in implementer — a type that writes — one per row and ACP agent.
fn writers() -> Vec<&'static str> {
    builtin_names()
        .iter()
        .copied()
        .filter(|n| marion_harness::adapter::writes_files(&builtin(n).unwrap()))
        .collect()
}

/// The `harness =` spelling of a built-in's row.
fn harness_key(name: &str) -> String {
    let t = builtin(name).unwrap();
    match (t.harness, t.acp_agent) {
        (Harness::Acp, Some(agent)) => format!("acp:{agent}"),
        (h, _) => h.as_str().to_string(),
    }
}

/// `ro-<writer>`: a type on the writer's row declaring only `read`.
fn reader_row(writer: &str) -> String {
    format!(
        "[[agent]]\nname = \"ro-{writer}\"\nharness = \"{}\"\ndescription = \"reads\"\n\
         tools = [\"read\"]\n\n",
        harness_key(writer)
    )
}

/// **Whether the agents file admits `ro-<writer>`**: a row whose harness provides no `read` for
/// a read-only launch (an ACP agent with no measured recipe) is refused when the file is read,
/// before any node of it exists — the earliest check-time refusal there is.
fn admits_reader(writer: &str) -> bool {
    marion_supervisor::run::agent_types_text(
        std::path::PathBuf::from(AGENT_TYPES_FILE),
        &reader_row(writer),
    )
    .is_ok()
}

/// A `ro-<writer>` type per writer the file admits.
fn agents_file(tree: &Path) {
    let rows: String = writers()
        .iter()
        .filter(|w| admits_reader(w))
        .map(|w| reader_row(w))
        .collect();
    let file = tree.join(AGENT_TYPES_FILE);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, rows).unwrap();
}

fn request(repo: &Path, agent_type: &str) -> SpawnRequest {
    SpawnRequest {
        report_schema: None,
        race: None,
        review: None,
        agent_type: agent_type.into(),
        prompt: "go".into(),
        repo: repo.to_path_buf(),
        acceptance_criteria: vec![],
        writable_scope: vec![],
        timeout_secs: 30,
        model: None,
        isolation: Isolation::Worktree,
        allow_concurrent_writes: false,
        resume: None,
        verification: vec![],
        profile: None,
        budget: None,
        read_only: false,
        workflow: None,
        run: None,
        base: None,
        base_ref: None,
    }
}

fn review_target() -> marion_supervisor::review::Target {
    marion_supervisor::review::Target {
        agent_id: AgentId("reviewed".into()),
        commit: None,
        changed_paths: vec![],
        base: None,
        built_on: vec![],
        diff: None,
        increment: vec![],
    }
}

/// One tree: the agents file, a state directory, and an env with no OS sandbox (so containment
/// never refuses first) under the operator's opt-in or not.
struct Tree {
    tree: std::path::PathBuf,
    env: Env,
    /// Held so the directory outlives every spawn the test makes.
    _dir: marion_testsupport::Scratch,
}

impl Tree {
    fn new(label: &str) -> Tree {
        let dir = scratch(&format!("ro-delegation-{label}"));
        let tree = dir.join("tree");
        std::fs::create_dir_all(&tree).unwrap();
        agents_file(&tree);
        let env = Env {
            os_sandbox: false,
            ..canned_env(&dir.join("state"), &tree, None)
        };
        Tree {
            tree,
            env,
            _dir: dir,
        }
    }

    fn records(&self) -> Vec<RecordKind> {
        common::journal::records(&self.env.project_dir.journal())
    }

    /// **The read-only node, launched as marion launches it**: a root whose session the operator
    /// started read-only, or the operator's own spawn of a node held read-only for `cause`, carried
    /// to the worktree question (its authority record is written by then). `Err` is a refusal at
    /// check time.
    fn read_only_node(
        &self,
        cause: Cause,
        writer: &str,
        opt_in: bool,
    ) -> Result<Caller, SpawnError> {
        let (type_name, read_only, review) = match cause {
            Cause::TypeReadsOnly => (format!("ro-{writer}"), false, None),
            Cause::Asked => (writer.to_string(), true, None),
            Cause::Reviewer => (writer.to_string(), false, Some(review_target())),
            Cause::OperatorSession => {
                let root = AgentId(format!("root-{writer}"));
                TypesSnapshot::take(&self.tree, Some(writer))
                    .unwrap()
                    .allowing_wider_children(opt_in)
                    .with_read_only_session(true)
                    .write(&self.env.project_dir, &root)
                    .unwrap();
                return Ok(Caller::root(root.0, builtin(writer).unwrap()));
            }
        };
        let req = SpawnRequest {
            read_only,
            review,
            ..request(&self.tree, &type_name)
        };
        let before = self.spawn_intents().len();
        let err = run_spawn_watched(
            &self.env,
            &req,
            &TaskId(format!("t-{type_name}")),
            &Requester::Operator {
                allow_wider_children: opt_in,
            },
            &marion_supervisor::run::Unwatched,
        )
        .map(|_| ())
        .expect_err("no repository, so no worktree");
        if !matches!(err, SpawnError::NotAGitRepo { .. }) {
            return Err(err);
        }
        let intents = self.spawn_intents();
        assert_eq!(intents.len(), before + 1, "{intents:?}");
        let agent = intents.last().unwrap().clone();
        let ty = TypesSnapshot::read(&self.env.project_dir, &agent)
            .unwrap()
            .expect("the launch records the node's authority")
            .resolve(&type_name)
            .unwrap()
            .unwrap();
        Ok(Caller {
            depth: 1,
            ..Caller::root(agent.0, ty)
        })
    }

    fn spawn_intents(&self) -> Vec<AgentId> {
        self.records()
            .into_iter()
            .filter_map(|k| match k {
                RecordKind::SpawnIntent(i) => Some(i.agent_id),
                _ => None,
            })
            .collect()
    }

    /// `caller` spawning `child`, in `isolation`.
    fn spawn(&self, caller: &Caller, child: &str, isolation: Isolation) -> Result<(), SpawnError> {
        run_spawn(
            &self.env,
            &SpawnRequest {
                isolation,
                ..request(&self.tree, child)
            },
            &TaskId(format!("t-{}-{child}", caller.agent_id)),
            caller,
        )
        .map(|_| ())
    }
}

/// Whether `writer`'s row has a read-only switch that refuses a write.
fn row_blocks_writes(writer: &str) -> bool {
    let t = builtin(writer).unwrap();
    marion_harness::adapter::read_only_rule(t.harness, t.acp_agent.as_deref()).blocks_writes()
}

/// Whether `cause` applies to `writer`'s row at all: the operator's read-only session is a mode
/// only some rows have.
fn applies(cause: Cause, writer: &str) -> bool {
    cause != Cause::OperatorSession
        || !marion_harness::adapter::harness_spec(builtin(writer).unwrap().harness)
            .read_only_modes
            .is_empty()
}

/// **The table: every row, every cause.** A read-only node spawning its row's implementer is
/// refused on the read-only axis before anything exists — in its own worktree or sharing its
/// cwd — and a read-only launch on a row that cannot refuse a write is refused at check time.
#[test]
fn a_read_only_node_cannot_start_a_writer_on_any_row_for_any_cause() {
    let writers = writers();
    assert!(
        writers.contains(&"codex") && writers.contains(&"opencode"),
        "{writers:?}"
    );
    assert!(writers.contains(&"acp-opencode"), "{writers:?}");
    let mut failures = Vec::new();
    for cause in CAUSES {
        let t = Tree::new(&format!("{cause:?}"));
        for writer in &writers {
            if !applies(cause, writer) {
                continue;
            }
            if cause == Cause::TypeReadsOnly && !admits_reader(writer) {
                // Refused when the file is read (goose has no `read` of its own; an ACP agent with
                // no recipe, none at all): no such node ever exists.
                continue;
            }
            let node = t.read_only_node(cause, writer, false);
            // A reviewer is the one read-only launch a row without a switch still runs, recorded
            // as unguarded; there it can write, and its authority says so.
            let guarded = row_blocks_writes(writer);
            match (node, cause) {
                (Err(SpawnError::Harness(e)), _) if !guarded && cause != Cause::Reviewer => {
                    assert!(e.to_string().contains("must only read"), "{writer}: {e}");
                }
                (Err(e), _) => failures.push(format!("{cause:?} {writer}: launch refused: {e}")),
                (Ok(_), _) if !guarded && cause != Cause::Reviewer => failures.push(format!(
                    "{cause:?} {writer}: a read-only launch ran on a row that cannot refuse a write"
                )),
                (Ok(caller), _) if !guarded => {
                    // An unguarded reviewer writes; its children are held to its empty scope.
                    let mut named = request(&t.tree, writer);
                    named.writable_scope = vec!["src/**".into()];
                    let r = run_spawn(&t.env, &named, &TaskId("t-scope".into()), &caller);
                    if !matches!(&r, Err(SpawnError::WiderThanParent(r)) if r.axes.contains(&Axis::WritableScope))
                    {
                        failures.push(format!(
                            "{cause:?} {writer}: an unguarded reviewer named a scope: {:?}",
                            r.map(|_| ())
                        ));
                    }
                }
                (Ok(caller), _) => {
                    for isolation in [Isolation::Worktree, Isolation::SharedCwd] {
                        match t.spawn(&caller, writer, isolation) {
                            Err(SpawnError::WiderThanParent(r)) if r.axes[0] == Axis::ReadOnly => {}
                            other => failures.push(format!(
                                "{cause:?} {writer} {isolation:?}: {:?}",
                                other.map_err(|e| e.to_string())
                            )),
                        }
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **The operator's opt-in lets a read-only node start a writer, and journals the widening**:
/// codex and opencode on both lanes, from a node whose type declares only `read`.
#[test]
fn the_operators_opt_in_lets_a_read_only_node_start_a_writer_and_journals_it() {
    for writer in ["codex", "opencode", "acp-opencode"] {
        let t = Tree::new(&format!("opt-in-{writer}"));
        let caller = t
            .read_only_node(Cause::TypeReadsOnly, writer, true)
            .unwrap();
        let err = t
            .spawn(&caller, writer, Isolation::Worktree)
            .expect_err("no repository, so no worktree");
        assert!(matches!(err, SpawnError::NotAGitRepo { .. }), "{err}");
        let widened: Vec<_> = t
            .records()
            .into_iter()
            .filter_map(|k| match k {
                RecordKind::WiderDelegation(d) => Some(d),
                _ => None,
            })
            .collect();
        assert_eq!(widened.len(), 1, "{writer}: {widened:?}");
        assert_eq!(widened[0].caller_type, format!("ro-{writer}"));
        assert_eq!(widened[0].child_type, writer);
        assert_eq!(widened[0].axes, ["read-only"], "{writer}");
    }
}

/// **A read-only node still starts read-only children** with no opt-in: another reader of its
/// own row, and an asked-read-only spawn of the implementer.
#[test]
fn a_read_only_node_starts_read_only_children() {
    for writer in ["codex", "opencode", "acp-opencode", "claude"] {
        let t = Tree::new(&format!("readers-{writer}"));
        let caller = t
            .read_only_node(Cause::TypeReadsOnly, writer, false)
            .unwrap();
        let err = t
            .spawn(&caller, &format!("ro-{writer}"), Isolation::Worktree)
            .expect_err("no repository");
        assert!(
            matches!(err, SpawnError::NotAGitRepo { .. }),
            "{writer}: {err}"
        );
        let err = run_spawn(
            &t.env,
            &SpawnRequest {
                read_only: true,
                ..request(&t.tree, writer)
            },
            &TaskId("t-asked".into()),
            &caller,
        )
        .expect_err("no repository");
        assert!(
            matches!(err, SpawnError::NotAGitRepo { .. }),
            "{writer}: {err}"
        );
    }
}

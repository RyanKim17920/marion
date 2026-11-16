//! **A node reads and acts on itself and its subtree; the operator, on everything** — every verb
//! that names a node, for three callers, through the one dispatch a socket call takes
//! ([`super::super::ReadScope`]).
//!
//! The tree: `a → a1 → a11` and `b`, all four in one run, plus `c` in none. The callers are the
//! operator, `a` (an ancestor of what it reads) and `b` (beside it, in the same run).

use super::owns_nodes::{Owning, call_on, hello_operator, owning, params};
use super::*;
use marion_core::journal::RunOpened;
use marion_core::proto::SpawnCaller;
use marion_core::proto::params::{
    NodeAttachParams, NodeCancelParams, NodeCollectedParams, NodeDetachParams, NodeGetParams,
    NodeKillParams, NodeLandParams, NodePromptParams, NodeRenameParams, NodeResumeParams,
    NodeSteerParams, RunGetParams, SessionHelloParams, TreeSubscribeParams,
};
use marion_core::proto::{FailureKind, Notification};
use marion_core::runs::RunId;

const OPERATOR: ConnId = ConnId(601);
const A: ConnId = ConnId(602);
const B: ConnId = ConnId(603);
const A1: ConnId = ConnId(604);

fn run() -> RunId {
    RunId("run-shared".into())
}

fn member(agent: &str, parent: Option<&str>, run: Option<RunId>) -> RecordKind {
    let RecordKind::SpawnIntent(mut i) =
        intent(agent, parent, "codex", u32::from(parent.is_some()))
    else {
        unreachable!()
    };
    i.run = run;
    RecordKind::SpawnIntent(i)
}

fn fixture(tag: &str) -> Owning {
    let fx = owning(
        tag,
        vec![
            RecordKind::RunOpened(RunOpened {
                run_id: run(),
                label: None,
                budget_usd: Some(marion_core::price::Usd::from_micros(9_000)),
                deadline: None,
            }),
            member("a", None, Some(run())),
            member("a1", Some("a"), Some(run())),
            member("a11", Some("a1"), Some(run())),
            member("b", None, Some(run())),
            member("c", None, None),
        ],
    );
    hello_operator(&fx, OPERATOR).expect("the operator's hello");
    for (conn, agent) in [(A, "a"), (B, "b"), (A1, "a1")] {
        let token = fx.handle.claim(&id(agent), None, fx.repo.clone());
        let said = call_on(
            &fx,
            conn,
            Call::SessionHello(SessionHelloParams {
                operator: None,
                node: Some(SpawnCaller {
                    agent_id: id(agent),
                    node_token: token,
                }),
                protocol: None,
            }),
        );
        assert!(said.is_ok(), "{agent}: {said:?}");
    }
    fx
}

/// `agent`'s token, as its connection's hello presented it — claimed again, which replaces it.
fn caller(fx: &Owning, agent: &str) -> SpawnCaller {
    SpawnCaller {
        agent_id: id(agent),
        node_token: fx.handle.claim(&id(agent), None, fx.repo.clone()),
    }
}

/// The error with `named` swapped for `ghost`, as JSON: what must match an unknown id's error.
fn shape(e: &RpcError, named: &str) -> String {
    serde_json::to_string(e).unwrap().replace(named, "ghost")
}

/// `conn`'s answer to `call` on `target`, as JSON, beside its answer on `ghost` with `target`
/// written where `ghost` was — the other way round from [`shape`], so a one-letter id such as `a`
/// is never replaced inside a word.
fn against_ghost(
    fx: &Owning,
    conn: ConnId,
    call: &dyn Fn(&str) -> Call,
    target: &str,
) -> (String, String) {
    let answer = |t: &str| match call_on(fx, conn, call(t)) {
        Ok(_) => "ok".to_string(),
        Err(e) => serde_json::to_string(&e).unwrap(),
    };
    (answer(target), answer("ghost").replace("ghost", target))
}

/// The ids in a list of rows, sorted.
fn ids(nodes: &[marion_core::proto::model::NodeSummary]) -> Vec<String> {
    let mut v: Vec<String> = nodes.iter().map(|n| n.agent_id.0.clone()).collect();
    v.sort();
    v
}

/// **Each read verb, for each caller, on a target in `a`'s subtree.** The operator and `a` read
/// it; `b` is answered exactly as for an id that does not exist — the same JSON, id aside — so
/// the refusal cannot be used to learn that the node is there.
#[test]
fn reads_are_confined_to_the_callers_subtree() {
    let fx = fixture("subtree-reads-verbs");
    let get = |id_: &str| {
        Call::NodeGet(NodeGetParams {
            agent_id: id(id_),
            activity: None,
            contract: None,
        })
    };
    let get_contract = |id_: &str| {
        Call::NodeGet(NodeGetParams {
            agent_id: id(id_),
            activity: None,
            contract: Some(marion_core::contract::TaskId("t-none".into())),
        })
    };
    let attach = |id_: &str| {
        Call::NodeAttach(NodeAttachParams {
            agent_id: id(id_),
            pane_stream: None,
        })
    };
    type Verb<'a> = (&'a str, &'a dyn Fn(&str) -> Call);
    let verbs: [Verb; 3] = [
        ("node/get", &get),
        ("node/get contract", &get_contract),
        ("node/attach", &attach),
    ];
    for (verb, call) in verbs {
        for target in ["a1", "a11"] {
            for (who, conn, reads) in [
                ("operator", OPERATOR, true),
                ("a", A, true),
                ("b", B, false),
            ] {
                let got = call_on(&fx, conn, call(target));
                let unknown = call_on(&fx, conn, call("ghost"));
                if reads {
                    // A contract that was never written is the task's `NotFound`, not the node's.
                    match &got {
                        Ok(_) => {}
                        Err(e) => assert!(
                            verb == "node/get contract" && e.message.contains("t-none"),
                            "{verb} {target} by {who}: {e:?}"
                        ),
                    }
                } else {
                    let e = got.expect_err(&format!("{verb} {target} by {who}"));
                    assert_eq!(e.kind(), Some(FailureKind::NotFound), "{verb}: {e:?}");
                    let unknown = unknown.expect_err("ghost is unknown");
                    assert_eq!(
                        shape(&e, target),
                        shape(&unknown, "ghost"),
                        "{verb} {target} by {who}: answered as an unknown id"
                    );
                }
            }
        }
    }
    // Upward is outside too: a child does not read its parent, nor its parent's sibling.
    for target in ["a", "b", "c"] {
        let e = call_on(&fx, A1, get(target)).expect_err(target);
        assert_eq!(e.kind(), Some(FailureKind::NotFound), "{target}: {e:?}");
    }
    // Itself, always.
    for (conn, me) in [(A, "a"), (B, "b"), (A1, "a1")] {
        assert!(call_on(&fx, conn, get(me)).is_ok(), "{me} reads itself");
    }

    // `tree/subscribe`'s snapshot: the caller's subtree.
    let snapshot = |conn| match call_on(&fx, conn, Call::TreeSubscribe(TreeSubscribeParams {})) {
        Ok(MethodResult::TreeSubscribe(r)) => ids(&r.nodes),
        other => panic!("{other:?}"),
    };
    assert_eq!(snapshot(OPERATOR), ["a", "a1", "a11", "b", "c"]);
    assert_eq!(snapshot(A), ["a", "a1", "a11"]);
    assert_eq!(snapshot(B), ["b"]);
    assert_eq!(snapshot(A1), ["a1", "a11"]);

    // `run/get`: a node reads its own run — its state and limits, which bind it — and only the
    // members it may read. A run it is not in is an unknown run.
    let run_get = |conn, run_id: RunId| call_on(&fx, conn, Call::RunGet(RunGetParams { run_id }));
    let read = |conn| match run_get(conn, run()) {
        Ok(MethodResult::RunGet(r)) => r,
        other => panic!("{other:?}"),
    };
    let whole = read(OPERATOR);
    assert_eq!(ids(&whole.nodes), ["a", "a1", "a11", "b"]);
    for (conn, seen) in [(A, vec!["a", "a1", "a11"]), (B, vec!["b"])] {
        let r = read(conn);
        assert_eq!(ids(&r.nodes), seen);
        assert_eq!(
            (r.state, r.budget_usd, r.spent_usd, r.deadline),
            (
                whole.state,
                whole.budget_usd,
                whole.spent_usd,
                whole.deadline
            ),
            "the run's limits and spend are the ones that bind the node"
        );
    }
    let c_token = fx.handle.claim(&id("c"), None, fx.repo.clone());
    let c_conn = ConnId(605);
    call_on(
        &fx,
        c_conn,
        Call::SessionHello(SessionHelloParams {
            operator: None,
            node: Some(SpawnCaller {
                agent_id: id("c"),
                node_token: c_token,
            }),
            protocol: None,
        }),
    )
    .expect("c's hello");
    let e = run_get(c_conn, run()).expect_err("c is in no run");
    let unknown = run_get(c_conn, RunId("ghost".into())).expect_err("no such run");
    assert_eq!(shape(&e, &run().0), shape(&unknown, "ghost"));
    // `run/list` stays the operator's.
    let e = call_on(
        &fx,
        A,
        Call::RunList(marion_core::proto::params::RunListParams {}),
    )
    .expect_err("a node lists no runs");
    assert!(e.message.contains("operator"), "{}", e.message);
}

/// **Each write verb that names a node, for each caller, on a target in `a`'s subtree.** The
/// operator and `a` reach the node — whatever the verb then says about it, it is not what an
/// unknown id gets — where the verb is theirs; `b`'s answer is an unknown id's, the same JSON
/// apart from the id, so a write cannot be used to learn that a node exists either. A verb that
/// is the operator's alone answers a node the same whatever it names.
#[test]
fn writes_resolve_their_target_through_the_callers_scope() {
    let fx = fixture("subtree-scope-writes");
    // Whose token a node-caller field carries: the connection's own, as a node's bridge sends it.
    let as_ = |who: &str| (who != "operator").then(|| caller(&fx, who));
    type Build<'f> = Box<dyn Fn(&str, &str) -> Call + 'f>;
    let verbs: Vec<(&str, Build, bool, bool)> = vec![
        // (verb, call by `who` on a target, the operator reaches it, `a` reaches it)
        (
            "node/kill",
            Box::new(|t, _| Call::NodeKill(NodeKillParams { agent_id: id(t) })),
            true,
            true,
        ),
        (
            "node/cancel",
            Box::new(|t, who| {
                Call::NodeCancel(NodeCancelParams {
                    agent_id: id(t),
                    caller: as_(who),
                })
            }),
            true,
            true,
        ),
        (
            "node/steer",
            Box::new(|t, who| {
                Call::NodeSteer(NodeSteerParams {
                    agent_id: id(t),
                    text: "stop".into(),
                    caller: as_(who),
                })
            }),
            true,
            true,
        ),
        (
            // The operator's connection says it as the target's parent.
            "node/collected",
            Box::new(|t, who| {
                Call::NodeCollected(NodeCollectedParams {
                    agent_id: id(t),
                    caller: as_(who)
                        .unwrap_or_else(|| caller(&fx, if t == "a11" { "a1" } else { "a" })),
                })
            }),
            true,
            true,
        ),
        (
            "node/detach",
            Box::new(|t, _| Call::NodeDetach(NodeDetachParams { agent_id: id(t) })),
            false,
            false,
        ),
        (
            "node/prompt",
            Box::new(|t, _| {
                Call::NodePrompt(NodePromptParams {
                    agent_id: id(t),
                    text: "go on".into(),
                })
            }),
            false,
            false,
        ),
        (
            "node/rename",
            Box::new(|t, _| {
                Call::NodeRename(NodeRenameParams {
                    agent_id: id(t),
                    name: "renamed".into(),
                })
            }),
            false,
            false,
        ),
        (
            "node/resume",
            Box::new(|t, _| {
                Call::NodeResume(NodeResumeParams {
                    agent_id: id(t),
                    prompt: "go on".into(),
                })
            }),
            true,
            false,
        ),
        (
            "node/land",
            Box::new(|t, _| {
                Call::NodeLand(NodeLandParams {
                    agent_id: id(t),
                    onto: "main".into(),
                    mode: marion_core::workflow::LandMode::Branch,
                })
            }),
            true,
            false,
        ),
    ];
    for (verb, build, operator_reaches, a_reaches) in &verbs {
        for target in ["a1", "a11"] {
            for (who, conn, reaches) in [
                ("operator", OPERATOR, *operator_reaches),
                ("a", A, *a_reaches),
                ("b", B, false),
            ] {
                let (got, unknown) = against_ghost(&fx, conn, &|t| build(t, who), target);
                if reaches {
                    assert_ne!(got, unknown, "{verb} {target} by {who} reaches the node");
                } else {
                    assert_eq!(got, unknown, "{verb} {target} by {who}: as an unknown id");
                }
                if who == "b"
                    && ["node/kill", "node/cancel", "node/steer", "node/collected"].contains(verb)
                {
                    assert!(unknown.contains("NotFound"), "{verb} by b: {unknown}");
                }
            }
        }
        // Upward and beside are outside too: `a1` acting on its parent, its parent's sibling or
        // a node in no run is answered as for an id that does not exist.
        for target in ["a", "b", "c"] {
            let (got, unknown) = against_ghost(&fx, A1, &|t| build(t, "a1"), target);
            assert_eq!(got, unknown, "{verb} {target} by a1: as an unknown id");
        }
    }
    // A node may name itself — it can see itself — and is told why it may not.
    for (verb, build, _, a_reaches) in &verbs {
        if !a_reaches || *verb == "node/collected" {
            continue;
        }
        let e = call_on(&fx, A, build("a", "a")).expect_err(verb);
        assert_eq!(e.kind(), Some(FailureKind::Refused), "{verb}: {e:?}");
        assert!(
            e.message.contains("only the nodes below it"),
            "{verb}: {e:?}"
        );
    }
    // Nothing above was carried out: no node was signalled, cancelled or sent a message.
    let journal = std::fs::read_to_string(fx.project.journal()).unwrap();
    for kind in ["KillIntent", "CancelRequested", "MessageQueued"] {
        assert!(!journal.contains(kind), "{kind} on the journal");
    }
}

/// **A snapshot's `read_point` tells a node nothing about the rest of the journal.** The
/// operator's is the journal's own and grows with every record; a node's is the zero point,
/// before and after the tree outside its subtree moves, so it cannot be used to count activity
/// beside or above it.
#[test]
fn a_nodes_snapshot_carries_no_journal_position() {
    let fx = fixture("subtree-scope-read-point");
    let point = |conn| match call_on(&fx, conn, Call::TreeSubscribe(TreeSubscribeParams {})) {
        Ok(MethodResult::TreeSubscribe(r)) => r.read_point,
        other => panic!("{other:?}"),
    };
    let zero = marion_core::proto::ReplayPoint {
        records: 0,
        src_seq: None,
    };
    let before = point(OPERATOR);
    assert_eq!(
        before,
        fx.handle.live.read(|r| r.read_point()),
        "the operator's is the journal's"
    );
    assert!(before.records > 0);
    for conn in [A, B, A1] {
        assert_eq!(point(conn), zero);
    }
    fx.handle
        .journal_now(member("a12", Some("a1"), Some(run())))
        .expect("journaled");
    assert!(point(OPERATOR).records > before.records);
    assert_eq!(point(B), zero, "a move beside b is not counted for b");
    // On the wire it is the same object, its one required field zero.
    assert_eq!(
        serde_json::to_value(point(B)).unwrap(),
        serde_json::json!({"records": 0})
    );
}

/// **A node reviews only work it may read.** A review hands the reviewer the reviewed node's task,
/// report and diff, so `review_of` outside the caller's subtree is answered as an unknown node;
/// inside it, the review goes on to its own checks (here: the node has not ended).
#[test]
fn a_node_reviews_only_its_own_subtree() {
    let fx = fixture("subtree-reads-review");
    let review = |conn, by: &str, target: &str| {
        let mut p = params(Some(caller(&fx, by)), 60);
        p.review_of = Some(id(target));
        call_on(&fx, conn, Call::AgentSpawn(p))
    };
    let own = review(A, "a", "a1").expect_err("a1 has not ended");
    assert!(own.message.contains("not ended"), "{}", own.message);
    let beside = review(B, "b", "a1").expect_err("a1 is not b's to review");
    let unknown = review(B, "b", "ghost").expect_err("no such node");
    assert_eq!(shape(&beside, "a1"), shape(&unknown, "ghost"));
}

/// **`tree/subscribe`'s stream is filtered as its snapshot is**: each subscriber is told of the
/// nodes it may read and of nothing else, and the supervisor's own exit reaches everyone.
#[test]
fn a_subscription_hears_only_its_subtree() {
    let fx = fixture("subtree-reads-stream");
    let subscribe = |conn| {
        let (out, captured) = crate::serve::capture(conn);
        fx.handle
            .call(conn, &Call::TreeSubscribe(TreeSubscribeParams {}), &out)
            .expect("subscribed");
        // Whatever the subscription itself flushed is not under test.
        while captured.try_recv().is_ok() {}
        captured
    };
    let operator = subscribe(OPERATOR);
    let a = subscribe(A);
    let b = subscribe(B);

    for kind in [
        member("a12", Some("a1"), Some(run())),
        member("b1", Some("b"), Some(run())),
        member("d", None, None),
        RecordKind::StateChanged(marion_core::journal::StateChanged {
            agent_id: id("a11"),
            state: marion_core::node::NodeState::Running,
            reason: None,
        }),
    ] {
        fx.handle.journal_now(kind).expect("journaled");
    }
    fx.handle.flush();

    let heard = |captured: &crate::serve::Captured| {
        let mut about: Vec<String> = Vec::new();
        while let Ok(bytes) = captured.try_recv() {
            let line = String::from_utf8(bytes).unwrap();
            let Ok(Frame::Notification(Notification { event, .. })) = Frame::from_line(&line)
            else {
                continue;
            };
            about.push(match event {
                Event::NodeAdded { node, .. } => format!("added {}", node.agent_id.0),
                Event::NodeState { agent_id, .. } => format!("state {}", agent_id.0),
                other => other.method().to_string(),
            });
        }
        about.sort();
        about.dedup();
        about
    };
    let all = heard(&operator);
    for expected in ["added a12", "added b1", "added d", "state a11"] {
        assert!(all.iter().any(|h| h == expected), "{expected}: {all:?}");
    }
    let only = |heard: Vec<String>, mine: &[&str]| {
        for h in &heard {
            let node = h.split(' ').nth(1).unwrap_or_default();
            assert!(mine.contains(&node), "told of `{h}`, outside {mine:?}");
        }
        heard
    };
    let a_heard = only(heard(&a), &["a", "a1", "a11", "a12"]);
    assert!(a_heard.contains(&"added a12".to_string()), "{a_heard:?}");
    assert!(a_heard.contains(&"state a11".to_string()), "{a_heard:?}");
    let b_heard = only(heard(&b), &["b", "b1"]);
    assert_eq!(b_heard, ["added b1"]);

    // The supervisor's exit is everyone's news; a desktop notice, which may name any node, is the
    // operator's alone.
    let scope = ReadScope::Subtree(id("b"));
    fx.handle.live.read(|r| {
        assert!(scope.sees_event(
            r.tree(),
            &Event::SupervisorExiting {
                ts: SystemTime::from_unix_millis(0),
                held_by: None,
            }
        ));
        let notice = Event::NotifyNotice {
            title: "a finished".into(),
            body: String::new(),
            ring: "bell".into(),
        };
        assert!(!scope.sees_event(r.tree(), &notice));
        assert!(ReadScope::Everything.sees_event(r.tree(), &notice));
    });
}

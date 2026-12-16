//! **The published description of the wire, kept equal to these types by test.**
//!
//! `sdk/protocol.json` describes the frozen surface for SDKs in other languages: the protocol
//! number, every method with its params' and result's fields, every notification, the contract's
//! types, and the error kinds with their codes. `sdk/fixtures/frames.json` holds golden frames,
//! each one written by these types and read back by them, that an SDK's own tests replay.
//!
//! Neither file is hand-maintained. The field lists come from serde's own derives (a probe
//! deserializer below records the field and variant names a derive asks for), the frames from
//! [`Frame::to_line`], so a renamed or added field, method, variant or event changes the output and
//! the test fails until the files are written again:
//!
//! ```sh
//! MARION_UPDATE_SDK=1 cargo test -p marion-core --lib sdk_schema
//! ```
//!
//! What the probe cannot see is a notification's own fields, since a notification enum is tagged
//! by its method; those are listed in [`EVENT_FIELDS`], and [`event_fields_are_listed`]
//! destructures every variant without `..`, so a field added to one fails to compile until it is
//! listed. Every key and token in the frames is an obvious fake.

use std::path::PathBuf;

use serde::de::{self, DeserializeOwned, Deserializer, Visitor};
use serde_json::{Value, json};

use crate::contract::{
    AgentId, Capped, ChildRef, Command, CommandOutcome, Completion, CredentialFailover, ExitStatus,
    FailureCause, Isolation, Oid, ProcessExit, RepoIdentity, TaskContract, TaskId, TaskTimestamps,
    TokenUsage, VerificationContainment, Workspace,
};
use crate::encoding::{Duration, Millis, SystemTime};
use crate::event::{Lifecycle, Payload};
use crate::harness::{Harness, RecordedHarness};
use crate::ir::Provenance;
use crate::node::{BlockReason, NodeState, ReapState};
use crate::proto::model::{AttachMode, Delivery, NodeSummary, ReplayPoint};
use crate::proto::params::*;
use crate::proto::result::*;
use crate::proto::{
    Call, ErrorData, Event, FailureKind, Frame, Input, Method, MethodResult, Notification,
    PROTOCOL_VERSION, Request, RequestId, Response, RpcError, SpawnCaller,
};
use crate::secret::Secret;

/// What a derive asked the probe for: a struct's field names or an enum's variant names.
#[derive(Debug, Clone, Copy)]
enum Shape {
    Struct(&'static [&'static str]),
    Enum(&'static [&'static str]),
}

/// A deserializer that answers nothing and records the names a derive passes it.
struct Probe<'a>(&'a mut Option<Shape>);

fn stop<E: de::Error>() -> E {
    E::custom("probed")
}

impl<'de> Deserializer<'de> for Probe<'_> {
    type Error = de::value::Error;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
        Err(stop())
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        *self.0 = Some(Shape::Struct(fields));
        Err(stop())
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        variants: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        *self.0 = Some(Shape::Enum(variants));
        Err(stop())
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option
        unit unit_struct newtype_struct seq tuple tuple_struct map identifier ignored_any
    }
}

fn shape<T: DeserializeOwned>() -> Value {
    let mut seen = None;
    let _ = T::deserialize(Probe(&mut seen));
    match seen.expect("only structs and enums are described") {
        Shape::Struct(fields) => json!({ "fields": sorted(fields) }),
        Shape::Enum(variants) => json!({ "variants": variants }),
    }
}

fn sorted(names: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

/// Each method's params and result. Exhaustive, so a new method does not compile until it is here.
fn method_shapes(m: Method) -> (Value, Value) {
    match m {
        Method::TreeSubscribe => (
            shape::<TreeSubscribeParams>(),
            shape::<TreeSubscribeResult>(),
        ),
        Method::NodeGet => (shape::<NodeGetParams>(), shape::<NodeGetResult>()),
        Method::NodeAttach => (shape::<NodeAttachParams>(), shape::<NodeAttachResult>()),
        Method::NodeDetach => (shape::<NodeDetachParams>(), shape::<NodeDetachResult>()),
        Method::NodePrompt => (shape::<NodePromptParams>(), shape::<DeliveryResult>()),
        Method::NodeSteer => (shape::<NodeSteerParams>(), shape::<DeliveryResult>()),
        Method::NodeCollected => (
            shape::<NodeCollectedParams>(),
            shape::<NodeCollectedResult>(),
        ),
        Method::NodeCancel => (shape::<NodeCancelParams>(), shape::<NodeCancelResult>()),
        Method::NodeKill => (shape::<NodeKillParams>(), shape::<NodeKillResult>()),
        Method::NodeRename => (shape::<NodeRenameParams>(), shape::<NodeRenameResult>()),
        Method::NodeResume => (shape::<NodeResumeParams>(), shape::<NodeResumeResult>()),
        Method::PermissionReply => (shape::<PermissionReplyParams>(), shape::<ReplyResult>()),
        Method::ElicitationReply => (shape::<ElicitationReplyParams>(), shape::<ReplyResult>()),
        // Uninhabited on purpose (`UnspecifiedPolicy`): a name with no call and no answer.
        Method::PolicySet => (Value::Null, Value::Null),
        Method::AgentSpawn => (shape::<AgentSpawnParams>(), shape::<AgentSpawnResult>()),
        Method::DoctorRun => (shape::<DoctorRunParams>(), shape::<DoctorRunResult>()),
        Method::SessionQuit => (shape::<SessionQuitParams>(), shape::<SessionQuitResult>()),
        Method::NotifyClaim => (shape::<NotifyClaimParams>(), shape::<NotifyClaimResult>()),
        Method::SessionHello => (shape::<SessionHelloParams>(), shape::<SessionHelloResult>()),
        Method::NotifyConfigure => (
            shape::<NotifyConfigureParams>(),
            shape::<NotifyConfigureResult>(),
        ),
        Method::WorkflowRun => (shape::<WorkflowRunParams>(), shape::<WorkflowRunResult>()),
        Method::WorkflowCancel => (
            shape::<WorkflowCancelParams>(),
            shape::<WorkflowCancelResult>(),
        ),
        Method::RunOpen => (shape::<RunOpenParams>(), shape::<RunOpenResult>()),
        Method::RunGet => (shape::<RunGetParams>(), shape::<RunGetResult>()),
        Method::RunList => (shape::<RunListParams>(), shape::<RunListResult>()),
        Method::RunCancel => (shape::<RunCancelParams>(), shape::<RunCancelResult>()),
        Method::NodeLand => (shape::<NodeLandParams>(), shape::<NodeLandResult>()),
    }
}

/// Every notification's fields, by method. [`event_fields_are_listed`] keeps it honest.
const EVENT_FIELDS: [(&str, &[&str]); 8] = [
    ("tree/node-added", &["node", "ts"]),
    ("node/state", &["agent_id", "reap_state", "state", "ts"]),
    (
        "node/event",
        &[
            "agent_id",
            "agent_seq",
            "payload",
            "provenance",
            "src_seq",
            "ts",
        ],
    ),
    ("node/pane-frame", &["(PaneFrameV1)"]),
    (
        "permission/request",
        &["agent_id", "input", "request_id", "tool_name", "ts"],
    ),
    (
        "elicitation/request",
        &["agent_id", "request", "request_id", "ts"],
    ),
    ("supervisor/exiting", &["held_by", "ts"]),
    ("notify/notice", &["body", "ring", "title"]),
];

/// Never called: it compiles only while every variant's fields are the ones named in
/// [`EVENT_FIELDS`] (no `..`), so adding a field to a notification fails here first.
#[allow(dead_code)]
fn event_fields_are_listed(e: Event) {
    match e {
        Event::NodeAdded { node: _, ts: _ } => {}
        Event::NodeState {
            agent_id: _,
            reap_state: _,
            state: _,
            ts: _,
        } => {}
        Event::NodeEvent {
            agent_id: _,
            agent_seq: _,
            payload: _,
            provenance: _,
            src_seq: _,
            ts: _,
        } => {}
        Event::NodePaneFrame(_) => {}
        Event::PermissionRequest {
            agent_id: _,
            input: _,
            request_id: _,
            tool_name: _,
            ts: _,
        } => {}
        Event::ElicitationRequest {
            agent_id: _,
            request: _,
            request_id: _,
            ts: _,
        } => {}
        Event::SupervisorExiting { held_by: _, ts: _ } => {}
        Event::NotifyNotice {
            body: _,
            ring: _,
            title: _,
        } => {}
    }
}

/// The types a client reads beyond the method envelopes: the contract and what it is built of,
/// the node row, the states, the attach modes, the stream's bookends and the error object.
fn types() -> Value {
    json!({
        "AttachMode": shape::<AttachMode>(),
        "BlockReason": shape::<BlockReason>(),
        "CancelledNode": shape::<CancelledNode>(),
        "Capped": shape::<Capped<String>>(),
        "ChildRef": shape::<ChildRef>(),
        "Command": shape::<Command>(),
        "CommandOutcome": shape::<CommandOutcome>(),
        "Completion": shape::<Completion>(),
        "CompletionSummary": shape::<CompletionSummary>(),
        "CredentialFailover": shape::<CredentialFailover>(),
        "Delivery": shape::<Delivery>(),
        "ErrorData": shape::<ErrorData>(),
        "ExitStatus": shape::<ExitStatus>(),
        "FailureCause": shape::<FailureCause>(),
        "FailureKind": shape::<FailureKind>(),
        "Isolation": shape::<Isolation>(),
        "LandMode": shape::<crate::workflow::LandMode>(),
        "Lifecycle": shape::<Lifecycle>(),
        "NodeDetail": shape::<NodeDetail>(),
        "NodeState": shape::<NodeState>(),
        "NodeSummary": shape::<NodeSummary>(),
        "PaneFrameV1": shape::<crate::proto::PaneFrameV1>(),
        "Payload": shape::<Payload>(),
        "ProcessExit": shape::<ProcessExit>(),
        "Provenance": shape::<Provenance>(),
        "ReapState": shape::<ReapState>(),
        "ReplayPoint": shape::<ReplayPoint>(),
        "RepoIdentity": shape::<RepoIdentity>(),
        "RpcError": shape::<RpcError>(),
        "RunState": shape::<crate::runs::RunState>(),
        "SessionPrincipal": shape::<SessionPrincipal>(),
        "SpawnCaller": shape::<SpawnCaller>(),
        "TaskContract": shape::<TaskContract>(),
        "TaskSent": shape::<TaskSent>(),
        "TaskTimestamps": shape::<TaskTimestamps>(),
        "TokenUsage": shape::<TokenUsage>(),
        "VerificationContainment": shape::<VerificationContainment>(),
        "Workspace": shape::<Workspace>(),
    })
}

fn protocol() -> Value {
    let methods: serde_json::Map<String, Value> = Method::ALL
        .iter()
        .map(|m| {
            let (params, result) = method_shapes(*m);
            (
                m.as_str().to_string(),
                json!({ "params": params, "result": result }),
            )
        })
        .collect();
    let events: serde_json::Map<String, Value> = EVENT_FIELDS
        .iter()
        .map(|(name, fields)| (name.to_string(), json!({ "fields": fields })))
        .collect();
    let errors: Vec<Value> = FailureKind::ALL
        .iter()
        .map(|k| json!({ "kind": k, "code": k.code() }))
        .collect();
    json!({
        "protocol": PROTOCOL_VERSION,
        "transport": "JSON-RPC 2.0, one frame per newline-terminated line (NDJSON), over the \
                      supervisor's unix socket. The first call on a connection is session/hello.",
        "rules": [
            "params reject unknown fields; results and notifications tolerate them",
            "a change that keeps the protocol number is additive: new methods, new optional \
             params, new result fields, new events, new error data",
            "a client states the protocol it speaks in session/hello; any other number is refused \
             as Unsupported with subject \"protocol\"",
        ],
        "methods": methods,
        "events": events,
        "client_notifications": Input::METHODS,
        "contract": "TaskContract",
        "types": types(),
        "errors": {
            "kinds": errors,
            "framing": {
                "parse_error": crate::proto::error::PARSE_ERROR,
                "invalid_request": crate::proto::error::INVALID_REQUEST,
                "method_not_found": crate::proto::error::METHOD_NOT_FOUND,
                "invalid_params": crate::proto::error::INVALID_PARAMS,
            },
        },
    })
}

// ------------------------------------------------------------------------------------------------
// Golden frames. Fake ids, fake keys, fake paths.
// ------------------------------------------------------------------------------------------------

const OPERATOR_KEY: &str = "fake-operator-key-for-tests-only";
const NODE_TOKEN: &str = "fake-node-token-for-tests-only";
const ROOT: &str = "00000000-0000-7000-8000-00000000000a";
const CHILD: &str = "00000000-0000-7000-8000-00000000000b";
const OTHER: &str = "00000000-0000-7000-8000-00000000000c";
const TASK: &str = "00000000-0000-7000-8000-0000000000f1";
const OTHER_TASK: &str = "00000000-0000-7000-8000-0000000000f2";
const COMMIT: &str = "1111111111111111111111111111111111111111";
const BASE: &str = "2222222222222222222222222222222222222222";
const RUN: &str = "00000000-0000-7000-8000-0000000000e1";

fn agent(s: &str) -> AgentId {
    AgentId(s.into())
}

fn ts() -> SystemTime {
    SystemTime::from_unix_millis(1_790_000_000_000)
}

fn caller() -> SpawnCaller {
    SpawnCaller {
        agent_id: agent(ROOT),
        node_token: Secret::new(NODE_TOKEN),
    }
}

fn summary(id: &str, parent: Option<&str>, state: NodeState) -> NodeSummary {
    NodeSummary {
        spent_usd: None,
        spent_basis: None,
        run: None,
        widened: vec![],
        budget: None,
        changed: None,
        review_of: None,
        review: None,
        agent_id: agent(id),
        parent_id: parent.map(agent),
        name: None,
        agent_type: "impl".into(),
        harness: Harness::Codex,
        harness_version: Some("0.0.0-fake".into()),
        depth: u8::from(parent.is_some()),
        state,
        reap_state: ReapState::Live,
        timeout: Duration::from_secs(900),
        pane: false,
        started_at: Some(ts()),
        ended_at: None,
        tokens: None,
        attention: None,
        endpoint: None,
        race: None,
        cancel: None,
        workflow: None,
    }
}

fn spawn_params(agent_type: &str, prompt: &str) -> AgentSpawnParams {
    AgentSpawnParams {
        report_schema: None,
        wider_children: None,
        budget_usd: Some(crate::price::Usd::from_micros(200_000)),
        review_of: None,
        run: None,
        base: None,
        notify_parent: false,
        no_change_record: None,
        pane: None,
        isolation: None,
        allow_concurrent_writes: None,
        agent_type: agent_type.into(),
        prompt: prompt.into(),
        native_launch: None,
        caller: Some(caller()),
        repo: None,
        acceptance_criteria: vec!["the tests pass".into()],
        verification: vec!["make test".into()],
        writable_scope: vec!["src/**".into()],
        timeout_secs: Some(900),
        model: Some("fake-model".into()),
        profile: None,
        candidates: vec![],
        race: None,
    }
}

/// A typed report's schema: tasks with ids and the ids they come after.
fn plan_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "tasks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "after": {"type": "array", "items": {"type": "string"}}
                    },
                    "required": ["id", "after"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["tasks"]
    })
}

fn exited(status: ExitStatus) -> ProcessExit {
    ProcessExit {
        code: Some(if status == ExitStatus::Ok { 0 } else { 1 }),
        signal: None,
        description: "child exited".into(),
    }
}

/// A finished child's contract with every part a client reads filled in.
fn contract() -> TaskContract {
    let cmd = Command {
        program: "sh".into(),
        args: vec!["-c".into(), "make test".into()],
        cwd: PathBuf::from("/fake/worktree"),
        timeout: Duration::from_secs(300),
    };
    TaskContract {
        task_id: TaskId(TASK.into()),
        requester: agent(ROOT),
        child: ChildRef {
            harness: RecordedHarness::Known(Harness::Codex),
            version: "0.0.0-fake".into(),
            model: Some("fake-model".into()),
            provider: None,
            route: None,
            credential: None,
            credential_failover: vec![],
        },
        repo: RepoIdentity {
            git_common_dir: Some(PathBuf::from("/fake/repo/.git")),
            head_branch: Some("main".into()),
        },
        base_commit: Some(Oid(BASE.into())),
        base_ref: None,
        workspace: Workspace::Worktree {
            path: PathBuf::from("/fake/worktree"),
            branch: format!("marion/{TASK}"),
        },
        instructions: Capped::whole("add a flag"),
        acceptance_criteria: vec![Capped::whole("the tests pass")],
        allowed_tools: vec!["report".into()],
        scope_ceiling: vec![crate::contract::Glob("**".into())],
        scope_requested: vec![crate::contract::Glob("src/**".into())],
        timeout: Duration::from_secs(900),
        verification: vec![cmd.clone()],
        timestamps: TaskTimestamps {
            spawned: ts(),
            first_output: Some(ts()),
            reported: Some(ts()),
            exited: Some(ts()),
        },
        completion: Some(Completion {
            data: None,
            status: ExitStatus::Ok,
            died_before_gate: false,
            reported_early: false,
            held_to_timeout: false,
            live_descendants_at_report: vec![],
            narrative: Some(Capped::whole("added the flag and a test")),
            narrative_synthesized: false,
            result_commits: vec![Oid(COMMIT.into())],
            changed_paths: vec![PathBuf::from("src/flag.rs"), PathBuf::from("README.md")],
            acceptance_criteria_omitted: 0,
            changed_paths_omitted: 0,
            result_commits_omitted: 0,
            scope_violations_omitted: 0,
            scope_enforced: true,
            scope_violations: vec![PathBuf::from("README.md")],
            diff: Some(Capped::whole("+fn flag() {}\n")),
            evidence: vec![CommandOutcome {
                command: cmd,
                exit_code: Some(0),
                stdout: Capped::whole("ok\n"),
                stderr: Capped::whole(""),
                duration: Millis(std::time::Duration::from_millis(412)),
                timed_out: false,
            }],
            evidence_omitted: 0,
            exit: exited(ExitStatus::Ok),
            branch: Some(format!("marion/{TASK}")),
            commit: Some(Oid(COMMIT.into())),
            review: None,
            findings: None,
            failure_cause: None,
            usage: Some(TokenUsage {
                input: 1200,
                output: 340,
                cache_read: 0,
                cache_write: 0,
                reasoning: None,
            }),
            verification_containment: Some(VerificationContainment::Sandboxed),
        }),
        repo_config_held: vec![],
        repo_config_unverified: false,
    }
}

fn request(id: i64, call: Call) -> Frame {
    Frame::Request(Request::new(RequestId::Number(id), call))
}

fn ok(id: i64, result: MethodResult) -> Frame {
    Frame::Response(Response::ok(RequestId::Number(id), &result))
}

fn err(id: i64, e: RpcError) -> Frame {
    Frame::Response(Response::err(RequestId::Number(id), e))
}

fn event(e: Event) -> Frame {
    Frame::Notification(Notification::new(e))
}

fn lifecycle(id: &str, seq: u64, l: Lifecycle) -> Frame {
    event(Event::NodeEvent {
        agent_id: agent(id),
        agent_seq: seq,
        ts: ts(),
        provenance: Provenance::marion(),
        src_seq: None,
        payload: serde_json::to_value(Payload::Lifecycle(l)).unwrap(),
    })
}

fn node_get(id: i64, who: &str, task: Option<&str>) -> Frame {
    request(
        id,
        Call::NodeGet(NodeGetParams {
            agent_id: agent(who),
            activity: None,
            contract: task.map(|t| TaskId(t.into())),
        }),
    )
}

/// Every golden frame, by name. Requests are what an SDK sends; the rest is what a supervisor
/// answers with. The ids are the ones a fresh connection would use after a hello.
fn frames() -> Vec<(&'static str, Frame)> {
    let hello = |params: SessionHelloParams| {
        Frame::Request(Request::new(
            RequestId::Text("hello".into()),
            Call::SessionHello(params),
        ))
    };
    let hello_ok = |principal| {
        Frame::Response(Response::ok(
            RequestId::Text("hello".into()),
            &MethodResult::SessionHello(SessionHelloResult {
                principal,
                protocol: Some(PROTOCOL_VERSION),
            }),
        ))
    };
    let hello_err = |e| Frame::Response(Response::err(RequestId::Text("hello".into()), e));
    let mut review = spawn_params("reviewer", "");
    review.review_of = Some(agent(CHILD));
    review.writable_scope = vec![];
    review.verification = vec![];
    review.acceptance_criteria = vec![];
    review.budget_usd = None;
    // The operator spawning a writable member into a run, cut from an integration branch.
    let mut run_spawn = spawn_params("impl", "add a flag to the CLI");
    run_spawn.caller = None;
    run_spawn.repo = Some(PathBuf::from("/fake/repo"));
    run_spawn.isolation = Some(Isolation::Worktree);
    run_spawn.run = Some(crate::runs::RunId(RUN.into()));
    run_spawn.base = Some("integration".into());
    // A child asked for its result as data, and the contract that carries it.
    let mut typed_spawn = spawn_params("impl", "plan the change as tasks");
    typed_spawn.report_schema = Some(plan_schema());
    let mut typed = contract();
    if let Some(done) = typed.completion.as_mut() {
        done.data = Some(json!({"tasks": [{"id": "a", "after": []}, {"id": "b", "after": ["a"]}]}));
    }
    vec![
        (
            "hello_request_operator",
            hello(SessionHelloParams {
                operator: Some(Secret::new(OPERATOR_KEY)),
                node: None,
                protocol: Some(PROTOCOL_VERSION),
            }),
        ),
        (
            "hello_request_node",
            hello(SessionHelloParams {
                operator: None,
                node: Some(caller()),
                protocol: Some(PROTOCOL_VERSION),
            }),
        ),
        ("hello_ok_operator", hello_ok(SessionPrincipal::Operator)),
        (
            "hello_ok_node",
            hello_ok(SessionPrincipal::Node(agent(ROOT))),
        ),
        (
            "hello_refused_protocol",
            hello_err(RpcError::protocol_mismatch(PROTOCOL_VERSION + 1)),
        ),
        (
            "hello_refused_key",
            hello_err(RpcError::refused(
                "operator",
                "this is not the operator key in this supervisor's state root, so the connection \
                 speaks for nobody.",
                "§2",
            )),
        ),
        (
            "spawn_request",
            request(
                1,
                Call::AgentSpawn(spawn_params("impl", "add a flag to the CLI")),
            ),
        ),
        (
            "spawn_ok",
            ok(
                1,
                MethodResult::AgentSpawn(AgentSpawnResult {
                    agent_id: agent(CHILD),
                    state: NodeState::Running,
                    task_id: Some(TaskId(TASK.into())),
                    note: None,
                    race: None,
                }),
            ),
        ),
        ("review_request", request(1, Call::AgentSpawn(review))),
        (
            "attach_request",
            request(
                2,
                Call::NodeAttach(NodeAttachParams {
                    agent_id: agent(CHILD),
                    pane_stream: None,
                }),
            ),
        ),
        (
            "attach_ok_live",
            ok(
                2,
                MethodResult::NodeAttach(NodeAttachResult {
                    node: summary(CHILD, Some(ROOT), NodeState::Running),
                    mode: AttachMode::ResubscribeFrom(ReplayPoint {
                        records: 1,
                        src_seq: None,
                    }),
                    pane: None,
                }),
            ),
        ),
        ("event_opened", lifecycle(CHILD, 0, Lifecycle::Opened)),
        (
            "event_exited_ok",
            lifecycle(
                CHILD,
                1,
                Lifecycle::Exited {
                    status: ExitStatus::Ok,
                    exit: exited(ExitStatus::Ok),
                },
            ),
        ),
        (
            "event_exited_other",
            lifecycle(
                OTHER,
                1,
                Lifecycle::Exited {
                    status: ExitStatus::Failed,
                    exit: exited(ExitStatus::Failed),
                },
            ),
        ),
        (
            "event_aborted",
            lifecycle(
                CHILD,
                1,
                Lifecycle::Aborted {
                    reason: "the worktree could not be made".into(),
                },
            ),
        ),
        (
            "event_state_exited",
            event(Event::NodeState {
                agent_id: agent(CHILD),
                state: NodeState::Exited(ExitStatus::Ok),
                reap_state: ReapState::Live,
                ts: ts(),
            }),
        ),
        (
            "event_node_added",
            event(Event::NodeAdded {
                node: Box::new(summary(CHILD, Some(ROOT), NodeState::Spawning)),
                ts: ts(),
            }),
        ),
        ("contract_request", node_get(3, CHILD, Some(TASK))),
        (
            "contract_ok",
            ok(
                3,
                MethodResult::NodeGet(NodeGetResult {
                    node: summary(CHILD, Some(ROOT), NodeState::Exited(ExitStatus::Ok)),
                    detail: Default::default(),
                    contract: Some(Box::new(contract())),
                }),
            ),
        ),
        (
            "typed_spawn_request",
            request(1, Call::AgentSpawn(typed_spawn)),
        ),
        (
            "typed_contract_ok",
            ok(
                3,
                MethodResult::NodeGet(NodeGetResult {
                    node: summary(CHILD, Some(ROOT), NodeState::Exited(ExitStatus::Ok)),
                    detail: Default::default(),
                    contract: Some(Box::new(typed)),
                }),
            ),
        ),
        (
            "contract_not_found",
            err(
                3,
                RpcError::not_found(
                    OTHER_TASK,
                    format!(
                        "node `{CHILD}` has no contract for task `{OTHER_TASK}` that marion can \
                         return."
                    ),
                    "§6.7",
                ),
            ),
        ),
        ("status_request", node_get(4, CHILD, None)),
        (
            "status_ok",
            ok(
                4,
                MethodResult::NodeGet(NodeGetResult {
                    node: summary(CHILD, Some(ROOT), NodeState::Running),
                    detail: Default::default(),
                    contract: None,
                }),
            ),
        ),
        (
            "steer_request",
            request(
                5,
                Call::NodeSteer(NodeSteerParams {
                    agent_id: agent(CHILD),
                    text: "also update the docs".into(),
                    caller: Some(caller()),
                }),
            ),
        ),
        (
            "steer_ok",
            ok(
                5,
                MethodResult::NodeSteer(DeliveryResult {
                    delivered_as: Delivery::Steer,
                    state: NodeState::Running,
                    resumed: false,
                    message_id: Some("m-1".into()),
                    queued: true,
                    arrives: Some("at its next turn boundary".into()),
                }),
            ),
        ),
        (
            "cancel_request",
            request(
                6,
                Call::NodeCancel(NodeCancelParams {
                    agent_id: agent(CHILD),
                    caller: Some(caller()),
                }),
            ),
        ),
        (
            "cancel_ok",
            ok(
                6,
                MethodResult::NodeCancel(NodeCancelResult {
                    state: NodeState::Exited(ExitStatus::Cancelled),
                    nodes: vec![CancelledNode {
                        agent_id: agent(CHILD),
                        forced: false,
                    }],
                }),
            ),
        ),
        (
            "subscribe_request",
            request(7, Call::TreeSubscribe(TreeSubscribeParams {})),
        ),
        (
            "subscribe_ok",
            ok(
                7,
                MethodResult::TreeSubscribe(TreeSubscribeResult {
                    nodes: vec![
                        summary(ROOT, None, NodeState::Running),
                        summary(
                            CHILD,
                            Some(ROOT),
                            NodeState::Blocked(BlockReason::Descendants),
                        ),
                    ],
                    read_point: ReplayPoint {
                        records: 4,
                        src_seq: None,
                    },
                }),
            ),
        ),
        (
            "refused_not_below",
            err(
                8,
                RpcError::refused(
                    "agent_id",
                    "a node may cancel only a node below it in the tree, and this one is not \
                     below the node this connection speaks for.",
                    "§5.4",
                ),
            ),
        ),
        (
            "run_open_request",
            request(
                9,
                Call::RunOpen(RunOpenParams {
                    budget_usd: Some(crate::price::Usd::from_micros(2_000_000)),
                    timeout_secs: Some(3_600),
                    label: Some("fan-out".into()),
                }),
            ),
        ),
        (
            "run_open_ok",
            ok(
                9,
                MethodResult::RunOpen(RunOpenResult {
                    run_id: crate::runs::RunId(RUN.into()),
                    deadline: Some(ts()),
                }),
            ),
        ),
        (
            "run_spawn_request",
            request(10, Call::AgentSpawn(run_spawn)),
        ),
        (
            "run_get_request",
            request(
                11,
                Call::RunGet(RunGetParams {
                    run_id: crate::runs::RunId(RUN.into()),
                }),
            ),
        ),
        (
            "run_get_ok",
            ok(
                11,
                MethodResult::RunGet(RunGetResult {
                    run_id: crate::runs::RunId(RUN.into()),
                    state: crate::runs::RunState::Open,
                    label: Some("fan-out".into()),
                    budget_usd: Some(crate::price::Usd::from_micros(2_000_000)),
                    spent_usd: crate::price::Usd::from_micros(1_540),
                    deadline: Some(ts()),
                    nodes: vec![NodeSummary {
                        run: Some(crate::runs::RunId(RUN.into())),
                        ..summary(CHILD, None, NodeState::Exited(ExitStatus::Ok))
                    }],
                }),
            ),
        ),
        (
            "run_list_request",
            request(14, Call::RunList(RunListParams {})),
        ),
        (
            "run_list_ok",
            ok(
                14,
                MethodResult::RunList(RunListResult {
                    runs: vec![RunSummary {
                        run_id: crate::runs::RunId(RUN.into()),
                        state: crate::runs::RunState::Open,
                        label: Some("fan-out".into()),
                        budget_usd: Some(crate::price::Usd::from_micros(2_000_000)),
                        spent_usd: crate::price::Usd::from_micros(1_540),
                        deadline: Some(ts()),
                        nodes: 1,
                    }],
                }),
            ),
        ),
        (
            "run_cancel_request",
            request(
                12,
                Call::RunCancel(RunCancelParams {
                    run_id: crate::runs::RunId(RUN.into()),
                    force: false,
                }),
            ),
        ),
        (
            "run_cancel_ok",
            ok(
                12,
                MethodResult::RunCancel(RunCancelResult {
                    run_id: crate::runs::RunId(RUN.into()),
                    nodes: vec![CancelledNode {
                        agent_id: agent(OTHER),
                        forced: false,
                    }],
                }),
            ),
        ),
        (
            "land_request",
            request(
                13,
                Call::NodeLand(NodeLandParams {
                    agent_id: agent(CHILD),
                    onto: "integration".into(),
                    mode: crate::workflow::LandMode::Ff,
                }),
            ),
        ),
        (
            "land_ok",
            ok(
                13,
                MethodResult::NodeLand(NodeLandResult {
                    agent_id: agent(CHILD),
                    branch: format!("marion/{TASK}"),
                    commit: Oid(COMMIT.into()),
                    onto: "integration".into(),
                    mode: crate::workflow::LandMode::Ff,
                    landed: true,
                    note: "fast-forwarded integration to 111111111111".into(),
                }),
            ),
        ),
        (
            "land_refused_unverified",
            err(
                13,
                RpcError::refused(
                    "agent_id",
                    "the node did not pass its verification, so marion will not land it.",
                    "land",
                ),
            ),
        ),
        // What a supervisor older than a method or a param answers, read from these types' own
        // refusals: the SDK turns each into a "supervisor too old" error naming what it lacks.
        (
            "old_supervisor_unknown_method",
            err(14, too_old(UNKNOWN_METHOD)),
        ),
        (
            "old_supervisor_unknown_param",
            err(15, too_old(UNKNOWN_PARAM)),
        ),
    ]
}

/// A call naming a method these types do not have.
const UNKNOWN_METHOD: &str = r#"{"jsonrpc":"2.0","id":14,"method":"run/frobnicate","params":{}}"#;
/// A call naming a param these types do not have.
const UNKNOWN_PARAM: &str = r#"{"jsonrpc":"2.0","id":15,"method":"agent/spawn","params":{"agent_type":"impl","prompt":"p","future_param":1}}"#;

/// The refusal these types make of `line`, as a supervisor answers it.
fn too_old(line: &str) -> RpcError {
    Frame::from_line(line).expect_err("refused")
}

fn sdk_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sdk")
}

fn frames_json() -> Value {
    let map: serde_json::Map<String, Value> = frames()
        .into_iter()
        .map(|(name, f)| (name.to_string(), Value::String(f.to_line())))
        .collect();
    Value::Object(map)
}

/// Write `value` to `rel` under `sdk/` when asked to, else fail unless the file already holds it.
fn check(rel: &str, value: &Value) {
    let path = sdk_dir().join(rel);
    let text = serde_json::to_string_pretty(value).unwrap() + "\n";
    if std::env::var_os("MARION_UPDATE_SDK").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        on_disk == text,
        "sdk/{rel} does not match the wire types. If the change is meant, write it again with \
         `MARION_UPDATE_SDK=1 cargo test -p marion-core --lib sdk_schema` and review the diff: a \
         removed or renamed name is a breaking change and needs PROTOCOL_VERSION moved."
    );
}

#[test]
fn the_published_protocol_matches_the_types() {
    check("protocol.json", &protocol());
}

#[test]
fn the_golden_frames_match_the_types() {
    check("fixtures/frames.json", &frames_json());
}

/// **Every golden frame is a frame these types read back as itself**, and every result in one is
/// the method's own result type: the fixtures cannot hold a shape the supervisor would not send.
#[test]
fn every_golden_frame_round_trips() {
    let methods = [
        ("spawn_ok", Method::AgentSpawn),
        ("attach_ok_live", Method::NodeAttach),
        ("contract_ok", Method::NodeGet),
        ("typed_contract_ok", Method::NodeGet),
        ("status_ok", Method::NodeGet),
        ("steer_ok", Method::NodeSteer),
        ("cancel_ok", Method::NodeCancel),
        ("subscribe_ok", Method::TreeSubscribe),
        ("hello_ok_operator", Method::SessionHello),
        ("hello_ok_node", Method::SessionHello),
        ("run_open_ok", Method::RunOpen),
        ("run_get_ok", Method::RunGet),
        ("run_list_ok", Method::RunList),
        ("run_cancel_ok", Method::RunCancel),
        ("land_ok", Method::NodeLand),
    ];
    for (name, frame) in frames() {
        let line = frame.to_line();
        let back = Frame::from_line(&line).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(back, frame, "{name} did not read back as itself");
        if let Some((_, m)) = methods.iter().find(|(n, _)| *n == name) {
            let Frame::Response(r) = &back else {
                panic!("{name} is not a response")
            };
            let crate::proto::Outcome::Result(body) = &r.outcome else {
                panic!("{name} is not a result")
            };
            m.decode_result(body)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}

/// **The fixtures hold no real secret**: every key and token in them is one of the two fakes.
#[test]
fn the_golden_frames_carry_only_fake_secrets() {
    let text = frames_json().to_string();
    for (name, frame) in frames() {
        let line = frame.to_line();
        for needle in ["\"operator\":\"", "\"node_token\":\""] {
            if let Some(at) = line.find(needle) {
                let rest = &line[at + needle.len()..];
                assert!(
                    rest.starts_with(OPERATOR_KEY) || rest.starts_with(NODE_TOKEN),
                    "{name} carries a secret that is not an obvious fake"
                );
            }
        }
    }
    assert!(text.contains(OPERATOR_KEY) && text.contains(NODE_TOKEN));
}

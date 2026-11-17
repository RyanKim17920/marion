//! The methods, and the two enums that keep a method's name, its params and its result from
//! drifting apart.
//!
//! [`Call`] is the request side: a method **and** its parameters, in one value. There is no way to
//! hold `Method::NodePrompt` next to a `NodeSteerParams`, which is the mistake a `(String, Value)`
//! pair invites and a dispatcher then has to re-check by hand.
//!
//! [`MethodResult`] is the response side, and it is deliberately *not* part of the wire envelope.
//! JSON-RPC does not put the method on a response — correlation is by `id` — so a response type
//! that carried one would be inventing a field marion does not control. The envelope therefore
//! carries the result as JSON (see [`crate::proto::Outcome`]) and the typing happens at the seam where the
//! pending-request map already knows which method the `id` belongs to:
//! [`Method::decode_result`].

use serde::{Deserialize, Serialize};

use crate::proto::error::RpcError;
use crate::proto::params::{
    AgentSpawnParams, DoctorRunParams, ElicitationReplyParams, NodeAttachParams, NodeCancelParams,
    NodeCollectedParams, NodeDetachParams, NodeGetParams, NodeKillParams, NodeLandParams,
    NodePromptParams, NodeRenameParams, NodeResumeParams, NodeSteerParams, NotifyClaimParams,
    NotifyConfigureParams, POLICY_SET_UNSPECIFIED, PermissionReplyParams, RunCancelParams,
    RunGetParams, RunListParams, RunOpenParams, SessionHelloParams, SessionQuitParams,
    TreeSubscribeParams, UnspecifiedPolicy, WorkflowCancelParams, WorkflowRunParams,
};
use crate::proto::result::{
    AgentSpawnResult, DeliveryResult, DoctorRunResult, NodeAttachResult, NodeCancelResult,
    NodeCollectedResult, NodeDetachResult, NodeGetResult, NodeKillResult, NodeLandResult,
    NodeRenameResult, NodeResumeResult, NotifyClaimResult, NotifyConfigureResult, ReplyResult,
    RunCancelResult, RunGetResult, RunListResult, RunOpenResult, SessionHelloResult,
    SessionQuitResult, TreeSubscribeResult, WorkflowCancelResult, WorkflowRunResult,
};

/// §2's client↔supervisor method list.
///
/// **Twenty-six**: §2's fifteen (lines 87–89, with `session/quit` documented below the list) and
/// the eleven added since. [`Method::ALL`] is pinned to the count by test, so a method cannot be
/// added or dropped without the change saying so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Method {
    TreeSubscribe,
    NodeGet,
    NodeAttach,
    NodeDetach,
    NodePrompt,
    NodeSteer,
    /// A node read one of its children's end for itself (its `wait` returned it, or its `status`
    /// said it finished), so marion need not spend a turn announcing it.
    NodeCollected,
    NodeCancel,
    NodeKill,
    NodeRename,
    /// M2+. Relaunch a lost node under its own agent id, resuming its harness session
    /// (`plan-restart-resume.md` step 6).
    NodeResume,
    PermissionReply,
    ElicitationReply,
    /// Declared by §2, specified nowhere. See [`UnspecifiedPolicy`]: the name exists, no call to it
    /// can be constructed or parsed, and the refusal is a sentence.
    PolicySet,
    AgentSpawn,
    DoctorRun,
    /// M2+. §2: *"the only method on this list that can end the supervisor"*.
    SessionQuit,
    /// A client's terminal will show desktop notices where no notifier exists.
    NotifyClaim,
    /// Who a connection speaks for — the operator or one node — stated before any other call.
    SessionHello,
    /// The operator turned desktop notices on or off (`marion notify on|off`).
    NotifyConfigure,
    /// Start a workflow run (`marion workflow run`).
    WorkflowRun,
    /// Stop a workflow run (`marion workflow cancel`).
    WorkflowCancel,
    /// Open a run: nodes sharing one dollar budget and wall clock.
    RunOpen,
    /// A run's state, members and spend.
    RunGet,
    /// Every run, its state and spend.
    RunList,
    /// End a run, cancelling its live members.
    RunCancel,
    /// Land a finished node's branch onto a branch of the operator's.
    NodeLand,
}

impl Method {
    /// The wire spelling. The one place the strings live — `Call`'s serde renames below must match,
    /// and a test walks [`Method::ALL`] against them so a rename in one place fails in the other.
    pub const fn as_str(self) -> &'static str {
        match self {
            Method::TreeSubscribe => "tree/subscribe",
            Method::NodeGet => "node/get",
            Method::NodeAttach => "node/attach",
            Method::NodeDetach => "node/detach",
            Method::NodePrompt => "node/prompt",
            Method::NodeSteer => "node/steer",
            Method::NodeCollected => "node/collected",
            Method::NodeCancel => "node/cancel",
            Method::NodeKill => "node/kill",
            Method::NodeRename => "node/rename",
            Method::NodeResume => "node/resume",
            Method::PermissionReply => "permission/reply",
            Method::ElicitationReply => "elicitation/reply",
            Method::PolicySet => "policy/set",
            Method::AgentSpawn => "agent/spawn",
            Method::DoctorRun => "doctor/run",
            Method::SessionQuit => "session/quit",
            Method::NotifyClaim => "notify/claim",
            Method::SessionHello => "session/hello",
            Method::NotifyConfigure => "notify/configure",
            Method::WorkflowRun => "workflow/run",
            Method::WorkflowCancel => "workflow/cancel",
            Method::RunOpen => "run/open",
            Method::RunGet => "run/get",
            Method::RunList => "run/list",
            Method::RunCancel => "run/cancel",
            Method::NodeLand => "node/land",
        }
    }

    pub const ALL: [Method; 27] = [
        Method::TreeSubscribe,
        Method::NodeGet,
        Method::NodeAttach,
        Method::NodeDetach,
        Method::NodePrompt,
        Method::NodeSteer,
        Method::NodeCollected,
        Method::NodeCancel,
        Method::NodeKill,
        Method::NodeRename,
        Method::NodeResume,
        Method::PermissionReply,
        Method::ElicitationReply,
        Method::PolicySet,
        Method::AgentSpawn,
        Method::DoctorRun,
        Method::SessionQuit,
        Method::NotifyClaim,
        Method::SessionHello,
        Method::NotifyConfigure,
        Method::WorkflowRun,
        Method::WorkflowCancel,
        Method::RunOpen,
        Method::RunGet,
        Method::RunList,
        Method::RunCancel,
        Method::NodeLand,
    ];

    pub fn from_wire(s: &str) -> Option<Method> {
        Method::ALL.into_iter().find(|m| m.as_str() == s)
    }

    /// Type the JSON body of a response, given the method its `id` was pending on.
    ///
    /// The `Err` cases are the two honest ones: a `policy/set` result that cannot exist, and a body
    /// that did not parse — reported as a sentence naming the method, because "invalid type:
    /// string" with no context is unactionable in a client that has twenty-two of these.
    pub fn decode_result(self, body: &serde_json::Value) -> Result<MethodResult, RpcError> {
        fn take<T: serde::de::DeserializeOwned>(
            m: Method,
            v: &serde_json::Value,
        ) -> Result<T, RpcError> {
            serde_json::from_value(v.clone()).map_err(|e| {
                RpcError::invalid_request(format!("{} result did not parse: {e}", m.as_str()))
            })
        }
        Ok(match self {
            Method::TreeSubscribe => MethodResult::TreeSubscribe(take(self, body)?),
            Method::NodeGet => MethodResult::NodeGet(take(self, body)?),
            Method::NodeAttach => MethodResult::NodeAttach(take(self, body)?),
            Method::NodeDetach => MethodResult::NodeDetach(take(self, body)?),
            Method::NodePrompt => MethodResult::NodePrompt(take(self, body)?),
            Method::NodeSteer => MethodResult::NodeSteer(take(self, body)?),
            Method::NodeCollected => MethodResult::NodeCollected(take(self, body)?),
            Method::NodeCancel => MethodResult::NodeCancel(take(self, body)?),
            Method::NodeKill => MethodResult::NodeKill(take(self, body)?),
            Method::NodeRename => MethodResult::NodeRename(take(self, body)?),
            Method::NodeResume => MethodResult::NodeResume(take(self, body)?),
            Method::PermissionReply => MethodResult::PermissionReply(take(self, body)?),
            Method::ElicitationReply => MethodResult::ElicitationReply(take(self, body)?),
            Method::PolicySet => {
                return Err(RpcError::unimplemented(
                    "policy/set",
                    POLICY_SET_UNSPECIFIED,
                    "§2",
                ));
            }
            Method::AgentSpawn => MethodResult::AgentSpawn(take(self, body)?),
            Method::DoctorRun => MethodResult::DoctorRun(take(self, body)?),
            Method::SessionQuit => MethodResult::SessionQuit(take(self, body)?),
            Method::NotifyClaim => MethodResult::NotifyClaim(take(self, body)?),
            Method::SessionHello => MethodResult::SessionHello(take(self, body)?),
            Method::NotifyConfigure => MethodResult::NotifyConfigure(take(self, body)?),
            Method::WorkflowRun => MethodResult::WorkflowRun(take(self, body)?),
            Method::WorkflowCancel => MethodResult::WorkflowCancel(take(self, body)?),
            Method::RunOpen => MethodResult::RunOpen(take(self, body)?),
            Method::RunGet => MethodResult::RunGet(take(self, body)?),
            Method::RunList => MethodResult::RunList(take(self, body)?),
            Method::RunCancel => MethodResult::RunCancel(take(self, body)?),
            Method::NodeLand => MethodResult::NodeLand(take(self, body)?),
        })
    }
}

/// A method **with** its parameters.
///
/// Adjacently tagged, which is what makes the wire `{"method":…,"params":…}` — JSON-RPC's shape —
/// rather than serde's default externally-tagged `{"tree/subscribe":…}`. `params` is present on
/// every variant, including the empty one, because an optional `params` key would give a
/// dispatcher two spellings of "no arguments" to handle.
///
/// `agent/spawn`'s parameters are the large variant. Left unboxed for [`MethodResult`]'s reason:
/// one of these exists per call in flight and is never stored in bulk.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    #[serde(rename = "tree/subscribe")]
    TreeSubscribe(TreeSubscribeParams),
    #[serde(rename = "node/get")]
    NodeGet(NodeGetParams),
    #[serde(rename = "node/attach")]
    NodeAttach(NodeAttachParams),
    #[serde(rename = "node/detach")]
    NodeDetach(NodeDetachParams),
    #[serde(rename = "node/prompt")]
    NodePrompt(NodePromptParams),
    #[serde(rename = "node/steer")]
    NodeSteer(NodeSteerParams),
    #[serde(rename = "node/collected")]
    NodeCollected(NodeCollectedParams),
    #[serde(rename = "node/cancel")]
    NodeCancel(NodeCancelParams),
    #[serde(rename = "node/kill")]
    NodeKill(NodeKillParams),
    #[serde(rename = "node/rename")]
    NodeRename(NodeRenameParams),
    #[serde(rename = "node/resume")]
    NodeResume(NodeResumeParams),
    #[serde(rename = "permission/reply")]
    PermissionReply(PermissionReplyParams),
    #[serde(rename = "elicitation/reply")]
    ElicitationReply(ElicitationReplyParams),
    /// Uninhabited: the variant exists so `policy/set` is a name the protocol knows, and no value
    /// of it can be built or parsed.
    #[serde(rename = "policy/set")]
    PolicySet(UnspecifiedPolicy),
    #[serde(rename = "agent/spawn")]
    AgentSpawn(AgentSpawnParams),
    #[serde(rename = "doctor/run")]
    DoctorRun(DoctorRunParams),
    #[serde(rename = "session/quit")]
    SessionQuit(SessionQuitParams),
    #[serde(rename = "notify/claim")]
    NotifyClaim(NotifyClaimParams),
    #[serde(rename = "session/hello")]
    SessionHello(SessionHelloParams),
    #[serde(rename = "notify/configure")]
    NotifyConfigure(NotifyConfigureParams),
    #[serde(rename = "workflow/run")]
    WorkflowRun(WorkflowRunParams),
    #[serde(rename = "workflow/cancel")]
    WorkflowCancel(WorkflowCancelParams),
    #[serde(rename = "run/open")]
    RunOpen(RunOpenParams),
    #[serde(rename = "run/get")]
    RunGet(RunGetParams),
    #[serde(rename = "run/list")]
    RunList(RunListParams),
    #[serde(rename = "run/cancel")]
    RunCancel(RunCancelParams),
    #[serde(rename = "node/land")]
    NodeLand(NodeLandParams),
}

impl Call {
    pub fn method(&self) -> Method {
        match self {
            Call::TreeSubscribe(_) => Method::TreeSubscribe,
            Call::NodeGet(_) => Method::NodeGet,
            Call::NodeAttach(_) => Method::NodeAttach,
            Call::NodeDetach(_) => Method::NodeDetach,
            Call::NodePrompt(_) => Method::NodePrompt,
            Call::NodeSteer(_) => Method::NodeSteer,
            Call::NodeCollected(_) => Method::NodeCollected,
            Call::NodeCancel(_) => Method::NodeCancel,
            Call::NodeKill(_) => Method::NodeKill,
            Call::NodeRename(_) => Method::NodeRename,
            Call::NodeResume(_) => Method::NodeResume,
            Call::PermissionReply(_) => Method::PermissionReply,
            Call::ElicitationReply(_) => Method::ElicitationReply,
            Call::PolicySet(p) => match *p {},
            Call::AgentSpawn(_) => Method::AgentSpawn,
            Call::DoctorRun(_) => Method::DoctorRun,
            Call::SessionQuit(_) => Method::SessionQuit,
            Call::NotifyClaim(_) => Method::NotifyClaim,
            Call::SessionHello(_) => Method::SessionHello,
            Call::NotifyConfigure(_) => Method::NotifyConfigure,
            Call::WorkflowRun(_) => Method::WorkflowRun,
            Call::WorkflowCancel(_) => Method::WorkflowCancel,
            Call::RunOpen(_) => Method::RunOpen,
            Call::RunGet(_) => Method::RunGet,
            Call::RunList(_) => Method::RunList,
            Call::RunCancel(_) => Method::RunCancel,
            Call::NodeLand(_) => Method::NodeLand,
        }
    }
}

/// A typed response body. Never appears on the wire in this shape — see the module doc.
///
/// `node/get`'s answer is the large variant since it carries the node's detail. Left unboxed: one
/// of these exists per call in flight and is never stored in bulk, so the size costs nothing a
/// `Box` would buy back.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum MethodResult {
    TreeSubscribe(TreeSubscribeResult),
    NodeGet(NodeGetResult),
    NodeAttach(NodeAttachResult),
    NodeDetach(NodeDetachResult),
    NodePrompt(DeliveryResult),
    NodeSteer(DeliveryResult),
    NodeCollected(NodeCollectedResult),
    NodeCancel(NodeCancelResult),
    NodeKill(NodeKillResult),
    NodeRename(NodeRenameResult),
    NodeResume(NodeResumeResult),
    PermissionReply(ReplyResult),
    ElicitationReply(ReplyResult),
    PolicySet(UnspecifiedPolicy),
    AgentSpawn(AgentSpawnResult),
    DoctorRun(DoctorRunResult),
    SessionQuit(SessionQuitResult),
    NotifyClaim(NotifyClaimResult),
    SessionHello(SessionHelloResult),
    NotifyConfigure(NotifyConfigureResult),
    WorkflowRun(WorkflowRunResult),
    WorkflowCancel(WorkflowCancelResult),
    RunOpen(RunOpenResult),
    RunGet(RunGetResult),
    RunList(RunListResult),
    RunCancel(RunCancelResult),
    NodeLand(NodeLandResult),
}

impl MethodResult {
    pub fn method(&self) -> Method {
        match self {
            MethodResult::TreeSubscribe(_) => Method::TreeSubscribe,
            MethodResult::NodeGet(_) => Method::NodeGet,
            MethodResult::NodeAttach(_) => Method::NodeAttach,
            MethodResult::NodeDetach(_) => Method::NodeDetach,
            MethodResult::NodePrompt(_) => Method::NodePrompt,
            MethodResult::NodeSteer(_) => Method::NodeSteer,
            MethodResult::NodeCollected(_) => Method::NodeCollected,
            MethodResult::NodeCancel(_) => Method::NodeCancel,
            MethodResult::NodeKill(_) => Method::NodeKill,
            MethodResult::NodeRename(_) => Method::NodeRename,
            MethodResult::NodeResume(_) => Method::NodeResume,
            MethodResult::PermissionReply(_) => Method::PermissionReply,
            MethodResult::ElicitationReply(_) => Method::ElicitationReply,
            MethodResult::PolicySet(p) => match *p {},
            MethodResult::AgentSpawn(_) => Method::AgentSpawn,
            MethodResult::DoctorRun(_) => Method::DoctorRun,
            MethodResult::SessionQuit(_) => Method::SessionQuit,
            MethodResult::NotifyClaim(_) => Method::NotifyClaim,
            MethodResult::SessionHello(_) => Method::SessionHello,
            MethodResult::NotifyConfigure(_) => Method::NotifyConfigure,
            MethodResult::WorkflowRun(_) => Method::WorkflowRun,
            MethodResult::WorkflowCancel(_) => Method::WorkflowCancel,
            MethodResult::RunOpen(_) => Method::RunOpen,
            MethodResult::RunGet(_) => Method::RunGet,
            MethodResult::RunList(_) => Method::RunList,
            MethodResult::RunCancel(_) => Method::RunCancel,
            MethodResult::NodeLand(_) => Method::NodeLand,
        }
    }

    /// The JSON body a [`crate::proto::Outcome::Result`] carries. Infallible: every inner type is plain
    /// data, and serialization of plain data into `Value` cannot fail.
    pub fn to_body(&self) -> serde_json::Value {
        fn v<T: Serialize>(t: &T) -> serde_json::Value {
            serde_json::to_value(t).expect("a result type is plain data and cannot fail to encode")
        }
        match self {
            MethodResult::TreeSubscribe(r) => v(r),
            MethodResult::NodeGet(r) => v(r),
            MethodResult::NodeAttach(r) => v(r),
            MethodResult::NodeDetach(r) => v(r),
            MethodResult::NodePrompt(r) | MethodResult::NodeSteer(r) => v(r),
            MethodResult::NodeCollected(r) => v(r),
            MethodResult::NodeCancel(r) => v(r),
            MethodResult::NodeKill(r) => v(r),
            MethodResult::NodeRename(r) => v(r),
            MethodResult::NodeResume(r) => v(r),
            MethodResult::PermissionReply(r) | MethodResult::ElicitationReply(r) => v(r),
            MethodResult::PolicySet(p) => match *p {},
            MethodResult::AgentSpawn(r) => v(r),
            MethodResult::DoctorRun(r) => v(r),
            MethodResult::SessionQuit(r) => v(r),
            MethodResult::NotifyClaim(r) => v(r),
            MethodResult::SessionHello(r) => v(r),
            MethodResult::NotifyConfigure(r) => v(r),
            MethodResult::WorkflowRun(r) => v(r),
            MethodResult::WorkflowCancel(r) => v(r),
            MethodResult::RunOpen(r) => v(r),
            MethodResult::RunGet(r) => v(r),
            MethodResult::RunList(r) => v(r),
            MethodResult::RunCancel(r) => v(r),
            MethodResult::NodeLand(r) => v(r),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{AgentId, ExitStatus};
    use crate::encoding::{Duration, Millis};
    use crate::harness::Harness;
    use crate::node::{BlockReason, NodeState, ReapState};
    use crate::proto::model::*;
    use crate::proto::params::*;
    use crate::proto::result::*;

    fn agent(s: &str) -> AgentId {
        AgentId(s.to_string())
    }

    fn node() -> NodeSummary {
        NodeSummary {
            spent_usd: None,
            spent_basis: None,
            run: None,
            widened: vec![],
            budget: None,
            changed: None,
            review_of: None,
            review: None,
            agent_id: agent("a"),
            parent_id: Some(agent("root")),
            name: None,
            agent_type: "codex-impl".into(),
            harness: Harness::Codex,
            harness_version: None,
            depth: 1,
            state: NodeState::Idle,
            reap_state: ReapState::Live,
            timeout: Duration::from_secs(900),
            pane: false,
            started_at: None,
            ended_at: None,
            tokens: None,
            attention: None,
            endpoint: None,
            race: None,
            cancel: None,
            workflow: None,
        }
    }

    /// Every method with a representative call and result. The single place a new method has to be
    /// added, which is what makes the count test below meaningful.
    fn every_method() -> Vec<(Call, MethodResult)> {
        vec![
            (
                Call::TreeSubscribe(TreeSubscribeParams {}),
                MethodResult::TreeSubscribe(TreeSubscribeResult {
                    nodes: vec![node()],
                    read_point: ReplayPoint {
                        records: 4,
                        src_seq: None,
                    },
                }),
            ),
            (
                Call::NodeGet(NodeGetParams::of(agent("a"))),
                MethodResult::NodeGet(NodeGetResult {
                    node: node(),
                    detail: Default::default(),
                    contract: None,
                }),
            ),
            (
                Call::NodeAttach(NodeAttachParams {
                    agent_id: agent("a"),
                    pane_stream: None,
                }),
                MethodResult::NodeAttach(NodeAttachResult {
                    node: node(),
                    mode: AttachMode::ResubscribeFrom(ReplayPoint {
                        records: 9,
                        src_seq: Some(crate::ir::SrcSeq::Ordinal(3)),
                    }),
                    // The representative attach is to a node **with** a pane and one this client
                    // did not get the write half of, because that is the answer with the most
                    // structure in it — the `None` case is a shorter string of the same shape.
                    pane: Some(crate::proto::result::PaneAttach {
                        cols: 140,
                        rows: 40,
                        writable: false,
                        held_by: Some(3),
                        ended: false,
                        pane_ready: None,
                    }),
                }),
            ),
            (
                Call::NodeDetach(NodeDetachParams {
                    agent_id: agent("a"),
                }),
                MethodResult::NodeDetach(NodeDetachResult {
                    state: NodeState::Running,
                    reap_state: ReapState::Live,
                }),
            ),
            (
                Call::NodePrompt(NodePromptParams {
                    agent_id: agent("a"),
                    text: "go".into(),
                }),
                MethodResult::NodePrompt(DeliveryResult {
                    delivered_as: Delivery::Prompt,
                    state: NodeState::Running,
                    resumed: false,
                    message_id: None,
                    queued: false,
                    arrives: None,
                }),
            ),
            (
                Call::NodeSteer(NodeSteerParams {
                    agent_id: agent("a"),
                    text: "stop".into(),
                    caller: None,
                }),
                MethodResult::NodeSteer(DeliveryResult {
                    delivered_as: Delivery::Steer,
                    state: NodeState::Running,
                    resumed: false,
                    message_id: None,
                    queued: false,
                    arrives: None,
                }),
            ),
            (
                Call::NodeCollected(NodeCollectedParams {
                    agent_id: agent("a"),
                    caller: SpawnCaller {
                        agent_id: agent("p"),
                        node_token: "tok".into(),
                    },
                }),
                MethodResult::NodeCollected(NodeCollectedResult { withdrawn: true }),
            ),
            (
                Call::NodeCancel(NodeCancelParams {
                    agent_id: agent("a"),
                    caller: None,
                }),
                MethodResult::NodeCancel(NodeCancelResult {
                    state: NodeState::Exited(ExitStatus::Cancelled),
                    nodes: vec![],
                }),
            ),
            (
                Call::NodeKill(NodeKillParams {
                    agent_id: agent("a"),
                }),
                MethodResult::NodeKill(NodeKillResult {
                    state: NodeState::Exited(ExitStatus::Cancelled),
                }),
            ),
            (
                Call::NodeRename(NodeRenameParams {
                    agent_id: agent("a"),
                    name: "impl".into(),
                }),
                MethodResult::NodeRename(NodeRenameResult {
                    previous_name: Some("old".into()),
                    name: "impl".into(),
                }),
            ),
            (
                Call::NodeResume(NodeResumeParams {
                    agent_id: agent("a"),
                    prompt: "carry on".into(),
                }),
                MethodResult::NodeResume(NodeResumeResult {
                    agent_id: agent("a"),
                    state: NodeState::Spawning,
                    spawn_generation: 2,
                }),
            ),
            (
                Call::PermissionReply(PermissionReplyParams {
                    request_id: PermissionRequestId("r-1".into()),
                    decision: PermissionDecision::Allow,
                }),
                MethodResult::PermissionReply(ReplyResult {
                    outcome: ReplyOutcome::Delivered {
                        state: NodeState::Running,
                    },
                }),
            ),
            (
                Call::ElicitationReply(ElicitationReplyParams {
                    request_id: ElicitationRequestId("e-1".into()),
                    response: ElicitationResponse::Provided(serde_json::json!({"b": "main"})),
                }),
                MethodResult::ElicitationReply(ReplyResult {
                    outcome: ReplyOutcome::Stale {
                        reason: "the node exited before the answer arrived".into(),
                    },
                }),
            ),
            (
                // The **child** shape, deliberately, and not the root's. This is the only place a
                // `Call` travels through a whole `Frame` and back, so the case worth spending it on
                // is the one carrying the most structure — a `SpawnCaller` nested inside an
                // `Option` inside the params.
                Call::AgentSpawn(AgentSpawnParams {
                    report_schema: None,
                    wider_children: None,
                    budget_usd: None,
                    review_of: None,
                    run: None,
                    base: None,
                    notify_parent: false,
                    no_change_record: None,
                    pane: None,
                    isolation: None,
                    allow_concurrent_writes: None,
                    agent_type: "codex-impl".into(),
                    prompt: "implement §6.3".into(),
                    native_launch: None,
                    caller: Some(crate::proto::params::SpawnCaller {
                        agent_id: agent("parent"),
                        node_token: "tok-9f2c".into(),
                    }),
                    // Absent, and that is the shape: a caller does not state its repository, the
                    // supervisor knows it. See `AgentSpawnParams::repo`.
                    repo: None,
                    acceptance_criteria: vec!["the suite is green".into()],
                    verification: vec!["cargo test".into()],
                    writable_scope: vec!["src/**".into()],
                    timeout_secs: Some(900),
                    model: Some("sonnet".into()),
                    profile: None,
                    candidates: vec![],
                    race: None,
                }),
                MethodResult::AgentSpawn(AgentSpawnResult {
                    agent_id: agent("a"),
                    state: NodeState::Spawning,
                    task_id: Some(crate::contract::TaskId("task-9f2c".into())),
                    note: None,
                    race: None,
                }),
            ),
            (
                Call::DoctorRun(DoctorRunParams {
                    mode: ProbeMode::Adapter,
                    harness: Some(Harness::ClaudeCode),
                }),
                MethodResult::DoctorRun(DoctorRunResult {
                    reports: vec![HarnessReport {
                        harness: Harness::ClaudeCode,
                        harness_version: Some("2.1.220".into()),
                        adapter_check: Some(true),
                        notes: vec![],
                        elapsed: Millis(std::time::Duration::from_millis(412)),
                    }],
                }),
            ),
            (
                Call::SessionQuit(SessionQuitParams {
                    disposition: QuitDisposition::DEFAULT,
                }),
                MethodResult::SessionQuit(SessionQuitResult {
                    outcome: QuitOutcome::ReapedAndDetached {
                        reaped: vec![agent("a")],
                        detached: vec![agent("b")],
                        gate_exposed: vec![agent("b")],
                        guidance: DetachGuidance {
                            reattach: "run `marion` in this project root".into(),
                            stop_fleet: "run `marion kill --all`".into(),
                        },
                        supervisor: SupervisorDisposition::Resident(ResidentReason::BlockedNode),
                    },
                }),
            ),
            (
                Call::NotifyClaim(crate::proto::params::NotifyClaimParams {}),
                MethodResult::NotifyClaim(crate::proto::result::NotifyClaimResult {
                    terminal: true,
                    head: true,
                }),
            ),
            (
                Call::SessionHello(SessionHelloParams {
                    operator: None,
                    node: Some(SpawnCaller {
                        agent_id: agent("a"),
                        node_token: "tok".into(),
                    }),
                    protocol: Some(crate::proto::PROTOCOL_VERSION),
                }),
                MethodResult::SessionHello(SessionHelloResult {
                    principal: SessionPrincipal::Node(agent("a")),
                    protocol: Some(crate::proto::PROTOCOL_VERSION),
                }),
            ),
            (
                Call::NotifyConfigure(crate::proto::params::NotifyConfigureParams {
                    enabled: true,
                }),
                MethodResult::NotifyConfigure(crate::proto::result::NotifyConfigureResult {
                    enabled: true,
                }),
            ),
            (
                Call::WorkflowRun(crate::proto::params::WorkflowRunParams {
                    name: "ship".into(),
                    inputs: [("task".to_string(), "fix it".to_string())].into(),
                    repo: "/repo".into(),
                    budget_usd: Some(crate::price::Usd::from_micros(5_000_000)),
                    wall_secs: Some(1800),
                }),
                MethodResult::WorkflowRun(crate::proto::result::WorkflowRunResult {
                    wf_id: crate::workflow::WorkflowId("w-1".into()),
                    name: "ship".into(),
                    steps: 3,
                }),
            ),
            (
                Call::WorkflowCancel(crate::proto::params::WorkflowCancelParams {
                    wf_id: crate::workflow::WorkflowId("w-1".into()),
                    force: true,
                }),
                MethodResult::WorkflowCancel(crate::proto::result::WorkflowCancelResult {
                    wf_id: crate::workflow::WorkflowId("w-1".into()),
                    nodes: vec![],
                }),
            ),
            (
                Call::RunOpen(RunOpenParams {
                    budget_usd: Some(crate::price::Usd::from_micros(1_000_000)),
                    timeout_secs: Some(3_600),
                    label: Some("fan-out".into()),
                }),
                MethodResult::RunOpen(RunOpenResult {
                    run_id: crate::runs::RunId("r-1".into()),
                    deadline: None,
                }),
            ),
            (
                Call::RunGet(RunGetParams {
                    run_id: crate::runs::RunId("r-1".into()),
                }),
                MethodResult::RunGet(RunGetResult {
                    run_id: crate::runs::RunId("r-1".into()),
                    state: crate::runs::RunState::Open,
                    label: None,
                    budget_usd: Some(crate::price::Usd::from_micros(1_000_000)),
                    spent_usd: crate::price::Usd::from_micros(1_234),
                    deadline: None,
                    nodes: vec![node()],
                }),
            ),
            (
                Call::RunList(RunListParams {}),
                MethodResult::RunList(RunListResult {
                    runs: vec![crate::proto::result::RunSummary {
                        run_id: crate::runs::RunId("r-1".into()),
                        state: crate::runs::RunState::Open,
                        label: Some("fan-out".into()),
                        budget_usd: Some(crate::price::Usd::from_micros(1_000_000)),
                        spent_usd: crate::price::Usd::from_micros(1_234),
                        deadline: None,
                        nodes: 1,
                    }],
                }),
            ),
            (
                Call::RunCancel(RunCancelParams {
                    run_id: crate::runs::RunId("r-1".into()),
                    force: false,
                }),
                MethodResult::RunCancel(RunCancelResult {
                    run_id: crate::runs::RunId("r-1".into()),
                    nodes: vec![],
                }),
            ),
            (
                Call::NodeLand(NodeLandParams {
                    agent_id: agent("a"),
                    onto: "integration".into(),
                    mode: crate::workflow::LandMode::Ff,
                }),
                MethodResult::NodeLand(NodeLandResult {
                    agent_id: agent("a"),
                    branch: "marion/a-x".into(),
                    commit: crate::contract::Oid("1".repeat(40)),
                    onto: "integration".into(),
                    mode: crate::workflow::LandMode::Ff,
                    landed: true,
                    note: "fast-forwarded integration".into(),
                }),
            ),
        ]
    }

    #[test]
    fn the_method_list_is_pinned() {
        assert_eq!(
            Method::ALL.len(),
            27,
            "§2's fifteen plus node/resume (plan step 6), node/collected, notify/claim, \
             session/hello, notify/configure, workflow/run, workflow/cancel, run/open, run/get, \
             run/list, run/cancel and node/land"
        );
        let mut names: Vec<&str> = Method::ALL.iter().map(|m| m.as_str()).collect();
        assert_eq!(
            names,
            [
                "tree/subscribe",
                "node/get",
                "node/attach",
                "node/detach",
                "node/prompt",
                "node/steer",
                "node/collected",
                "node/cancel",
                "node/kill",
                "node/rename",
                "node/resume",
                "permission/reply",
                "elicitation/reply",
                "policy/set",
                "agent/spawn",
                "doctor/run",
                "session/quit",
                "notify/claim",
                "session/hello",
                "notify/configure",
                "workflow/run",
                "workflow/cancel",
                "run/open",
                "run/get",
                "run/list",
                "run/cancel",
                "node/land",
            ],
            "the list, in §2's order"
        );
        names.sort_unstable();
        let n = names.len();
        names.dedup();
        assert_eq!(names.len(), n, "two methods share a wire name");
    }

    #[test]
    fn every_method_has_a_representative_call_and_result() {
        // `policy/set` is the one method with no constructible call — that is its specification,
        // not a gap in this fixture.
        assert_eq!(
            every_method().len(),
            Method::ALL.len() - 1,
            "a method was added without a call/result fixture"
        );
    }

    #[test]
    fn a_call_agrees_with_its_method_name_in_both_directions() {
        for (call, _) in every_method() {
            let m = call.method();
            let wire = serde_json::to_value(&call).unwrap();
            assert_eq!(
                wire["method"].as_str().unwrap(),
                m.as_str(),
                "Call's serde rename and Method::as_str disagree for {m:?}"
            );
            assert_eq!(Method::from_wire(m.as_str()), Some(m));
        }
        assert_eq!(Method::from_wire("node/frobnicate"), None);
    }

    #[test]
    fn calls_round_trip() {
        for (call, _) in every_method() {
            let s = serde_json::to_string(&call).unwrap();
            let back: Call = serde_json::from_str(&s).unwrap();
            assert_eq!(back, call, "round trip failed: {s}");
        }
    }

    #[test]
    fn results_round_trip_through_the_untyped_body() {
        // This is the `as_wire`/`from_wire` shape that found a real defect in `6803b5b`: the body
        // leaves the type system and must come back identical.
        for (_, res) in every_method() {
            let m = res.method();
            let body = res.to_body();
            let back = m.decode_result(&body).unwrap();
            assert_eq!(back, res, "{} did not round trip", m.as_str());
            assert_eq!(back.method(), m);
        }
    }

    #[test]
    fn a_call_pins_its_wire_shape() {
        // JSON-RPC's `{"method":…,"params":…}`, not serde's default external tagging. A stray
        // `#[serde(untagged)]` or a missing rename would change this line and nothing else.
        assert_eq!(
            serde_json::to_string(&Call::NodeSteer(NodeSteerParams {
                agent_id: agent("a"),
                text: "stop".into(),
                caller: None,
            }))
            .unwrap(),
            r#"{"method":"node/steer","params":{"agent_id":"a","text":"stop"}}"#
        );
        assert_eq!(
            serde_json::to_string(&Call::TreeSubscribe(TreeSubscribeParams {})).unwrap(),
            r#"{"method":"tree/subscribe","params":{}}"#
        );
    }

    #[test]
    fn policy_set_is_a_name_the_protocol_knows_and_a_call_it_cannot_make() {
        assert!(Method::ALL.contains(&Method::PolicySet));
        assert_eq!(Method::from_wire("policy/set"), Some(Method::PolicySet));

        let e = serde_json::from_str::<Call>(r#"{"method":"policy/set","params":{"deny":"all"}}"#)
            .unwrap_err();
        assert!(
            e.to_string().contains("policy/set names no policy"),
            "the refusal must reach the caller as a sentence: {e}"
        );

        let e = Method::PolicySet
            .decode_result(&serde_json::json!({}))
            .unwrap_err();
        assert_eq!(e.kind(), Some(crate::proto::FailureKind::Unimplemented));
        assert!(e.message.contains("accepted and ignored"), "{}", e.message);
    }

    #[test]
    fn a_result_body_for_the_wrong_method_is_refused_with_the_method_named() {
        // The client's pending-request map is what supplies the method; if it supplies the wrong
        // one, the error has to say which one failed or a client with many in flight cannot act
        // on it.
        let body = MethodResult::NodeGet(NodeGetResult {
            node: node(),
            detail: Default::default(),
            contract: None,
        })
        .to_body();
        let e = Method::DoctorRun.decode_result(&body).unwrap_err();
        assert!(
            e.message.starts_with("doctor/run result did not parse"),
            "{e}"
        );
    }

    #[test]
    fn a_steer_result_is_not_silently_accepted_as_a_prompt_result() {
        // Both carry `DeliveryResult`, so only the enum variant distinguishes them. This asserts
        // the variant survives the round trip rather than collapsing.
        let steer = MethodResult::NodeSteer(DeliveryResult {
            delivered_as: Delivery::Steer,
            state: NodeState::Blocked(BlockReason::Permission),
            resumed: false,
            message_id: None,
            queued: false,
            arrives: None,
        });
        let back = Method::NodePrompt.decode_result(&steer.to_body()).unwrap();
        assert_ne!(back, steer, "the method, not the payload, is the identity");
        assert_eq!(back.method(), Method::NodePrompt);
    }
}

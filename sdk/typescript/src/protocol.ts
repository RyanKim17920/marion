/**
 * The wire: every method's params and result, every notification, and the types they carry, as
 * the supervisor's serde types (crates/marion-core/src/proto/params.rs, result.rs, model.rs and
 * contract.rs) write them. Field names are snake_case because the wire's are.
 *
 * `sdk/protocol.json` lists the names, and only the names, that are frozen within a protocol
 * number. The tables at the bottom of this file list the same names as values, and a type-level
 * check below them fails to compile when a table and the interfaces above disagree. A test
 * (test/protocol.test.ts) compares the tables with protocol.json, so a name added to or removed
 * from either side is caught.
 *
 * Inner types the SDK does not read are `unknown`: the names around them are still checked.
 */

import type { ReportSchema } from "./output.ts";

/** The protocol number this SDK speaks. It names breaking revisions only. */
export const PROTOCOL_VERSION = 1;

export type AgentId = string;
export type TaskId = string;
export type RunId = string;
export type Oid = string;
/** An RFC 3339 time, as the supervisor writes one. */
export type Timestamp = string;

export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };

// -------------------------------------------------------------------------------------------------
// Types the methods carry.
// -------------------------------------------------------------------------------------------------

export interface ReplayPoint {
  records: number;
  src_seq?: number;
}

export type AttachMode =
  | { ResubscribeFrom: ReplayPoint }
  | { ReplayOnly: ReplayPoint }
  | { ReplayResumable: ReplayPoint }
  | { PaneOnly: ReplayPoint };

export type BlockReason = "Descendants" | "Permission" | "Elicitation" | "BootDialog";
export type ExitStatus = "Ok" | "Failed" | "Cancelled" | "Unreported" | "TimedOut" | "Killed";
export type NodeState =
  | "Spawning"
  | "Ready"
  | "Running"
  | "Idle"
  | { Blocked: BlockReason }
  | { Exited: ExitStatus }
  | "LaunchFailed";
export type ReapState = "Live" | "ReapedIdle" | "Orphaned";
export type Delivery = "Prompt" | "Steer";
export type Isolation = "worktree" | "shared-cwd";
/** What `node/land` sends and returns. */
export type LandMode = "ff" | "branch";
/** Spellings the supervisor also reads for a {@link LandMode} (serde aliases); it never writes them. */
export type LandModeAlias = "Ff" | "Branch";
export type RunState = "open" | "cancelling" | "closed";
export type VerificationContainment = "sandboxed" | "uncontained";
export type FailureKind = "Refused" | "Unsupported" | "NotFound" | "Conflict" | "Unimplemented" | "Internal";

export type FailureCause =
  | { UsageLimit: { line: string; resets_at?: number } }
  | { RateLimit: { line: string } }
  | { Auth: { line: string } }
  | { Outage: { line: string } }
  | { Budget: { owner: AgentId; scope: unknown; spent: number; limit: number; basis: "listed" | "fallback" } };

export type Workspace = { Worktree: { path: string; branch: string } } | { SharedCwd: { path: string } };

export type SessionPrincipal = "operator" | { node: AgentId };

export interface CancelledNode {
  agent_id: AgentId;
  forced: boolean;
}

export interface Capped<T = string> {
  value: T;
  truncated: boolean;
  original_bytes: number;
}

export interface CredentialFailover {
  from: string;
  to: string;
  cause: FailureCause;
}

export interface ChildRef {
  harness: string;
  version: string;
  model: string | null;
  provider?: string;
  route?: string;
  credential?: string;
  credential_failover?: CredentialFailover[];
}

export interface Command {
  program: string;
  args: string[];
  cwd: string;
  /** Seconds. */
  timeout: number;
}

export interface CommandOutcome {
  command: Command;
  exit_code: number | null;
  stdout: Capped;
  stderr: Capped;
  /** Milliseconds. */
  duration: number;
  timed_out: boolean;
}

export interface ProcessExit {
  code: number | null;
  signal: number | null;
  description: string;
}

export interface TokenUsage {
  input: number;
  output: number;
  cache_read: number;
  cache_write: number;
  reasoning?: number;
}

export interface Completion {
  status: ExitStatus;
  died_before_gate: boolean;
  reported_early: boolean;
  held_to_timeout: boolean;
  live_descendants_at_report: AgentId[];
  narrative: Capped | null;
  narrative_synthesized: boolean;
  result_commits: Oid[];
  changed_paths: string[];
  acceptance_criteria_omitted: number;
  changed_paths_omitted: number;
  result_commits_omitted: number;
  scope_violations_omitted: number;
  scope_enforced: boolean;
  scope_violations: string[];
  diff: Capped | null;
  evidence: CommandOutcome[];
  evidence_omitted: number;
  exit: ProcessExit;
  branch?: string;
  commit?: Oid;
  review?: unknown;
  findings?: unknown;
  failure_cause?: FailureCause;
  usage?: TokenUsage;
  verification_containment?: VerificationContainment;
  data?: JsonValue;
}

export interface RepoIdentity {
  git_common_dir: string | null;
  head_branch: string | null;
}

export interface TaskTimestamps {
  spawned: Timestamp;
  first_output: Timestamp | null;
  reported: Timestamp | null;
  exited: Timestamp | null;
}

export interface TaskContract {
  task_id: TaskId;
  requester: AgentId;
  child: ChildRef;
  repo: RepoIdentity;
  base_commit: Oid | null;
  base_ref?: string;
  workspace: Workspace;
  instructions: Capped;
  acceptance_criteria: Capped[];
  allowed_tools: string[];
  scope_ceiling: string[];
  scope_requested: string[];
  /** Seconds. */
  timeout: number;
  verification: Command[];
  timestamps: TaskTimestamps;
  completion: Completion | null;
  repo_config_held?: string[];
  repo_config_unverified?: boolean;
}

export interface NodeSummary {
  agent_id: AgentId;
  parent_id: AgentId | null;
  name: string | null;
  agent_type: string;
  harness: string;
  harness_version?: string;
  depth: number;
  state: NodeState;
  reap_state: ReapState;
  /** Seconds. */
  timeout: number;
  pane: boolean;
  started_at?: Timestamp;
  ended_at?: Timestamp;
  tokens?: number;
  /** US dollars those tokens cost at the model's rates; an API-equivalent estimate on a subscription login. */
  spent_usd?: number;
  /** `"fallback"` where a model with no price row was counted at the dearest listed rate: `spent_usd` is then an estimate. */
  spent_basis?: "listed" | "fallback";
  attention?: string;
  widened?: string[];
  review_of?: AgentId;
  review?: unknown;
  /** The run this node is a member of; a child inherits its parent's. */
  run?: RunId;
  endpoint?: unknown;
  race?: unknown;
  cancel?: unknown;
  changed?: number;
  budget?: unknown;
  workflow?: unknown;
}

export interface TaskSent {
  prompt: string;
  appended?: string;
  acceptance?: string[];
  verification?: string[];
}

export interface CompletionSummary {
  status: ExitStatus;
  narrative?: string;
  branch?: string;
  commit?: Oid;
  changed_paths: number;
  diff?: { added: number; removed: number; files: number };
  exit: string;
}

export interface NodeDetail {
  task?: TaskSent;
  messages?: unknown[];
  stream?: unknown;
  usage?: TokenUsage;
  workspace?: Workspace;
  completion?: CompletionSummary;
  failure?: string;
  turns?: number[];
  repo_config_held?: string[];
  repo_config_unverified?: boolean;
}

export interface Provenance {
  source: "Protocol" | "Transcript" | "Pty" | "Marion";
  source_id: string | null;
  observed_live: boolean;
  authoritative: boolean;
  completeness: "Complete" | "Partial" | "Unknown";
  transformation: "Native" | "Normalized" | "Inferred";
}

export type Lifecycle =
  | "Opened"
  | { Exited: { status: ExitStatus; exit: ProcessExit } }
  | { Aborted: { reason: string } };

export type Payload =
  | { Lifecycle: Lifecycle }
  | { Vendor: { harness: string; key: string; json: JsonValue } }
  | { Raw: string }
  | { Normalized: unknown }
  | { Oversized: { was: unknown; bytes: number } }
  | { Withheld: { key: string; bytes: number; reason: string } };

export interface PaneFrameV1 {
  version: number;
  agent_id: AgentId;
  seq: number;
  frame: unknown;
}

export interface SpawnCaller {
  agent_id: AgentId;
  node_token: string;
}

export interface ErrorData {
  kind: FailureKind;
  subject?: string;
  spec: string;
}

export interface RpcError {
  code: number;
  message: string;
  data?: ErrorData;
}

// -------------------------------------------------------------------------------------------------
// Params and results, method by method.
// -------------------------------------------------------------------------------------------------

export interface AgentSpawnParams {
  agent_type?: string;
  prompt: string;
  native_launch?: unknown;
  caller?: SpawnCaller | null;
  notify_parent?: boolean;
  repo?: string | null;
  acceptance_criteria?: string[];
  verification?: string[];
  candidates?: string[];
  race?: unknown;
  wider_children?: boolean;
  writable_scope?: string[];
  timeout_secs?: number | null;
  model?: string | null;
  no_change_record?: boolean | null;
  pane?: boolean | null;
  isolation?: Isolation | null;
  allow_concurrent_writes?: boolean | null;
  profile?: string;
  budget_usd?: number;
  review_of?: AgentId;
  run?: RunId;
  base?: string;
  report_schema?: ReportSchema;
}

export interface AgentSpawnResult {
  agent_id: AgentId;
  state: NodeState;
  task_id: TaskId | null;
  note?: string;
  race?: unknown;
}

export interface DoctorRunParams {
  mode: "Capabilities" | "Adapter";
  harness?: string | null;
}
export interface DoctorRunResult {
  reports: unknown[];
}

export interface ElicitationReplyParams {
  request_id: string;
  response: { Provided: JsonValue } | { Declined: { reason: string } };
}
export interface ReplyResult {
  outcome: { Delivered: { state: NodeState } } | { Stale: { reason: string } };
}

export interface NodeAttachParams {
  agent_id: AgentId;
  pane_stream?: unknown;
}
export interface NodeAttachResult {
  node: NodeSummary;
  mode: AttachMode;
  pane?: unknown;
}

export interface NodeCancelParams {
  agent_id: AgentId;
  caller?: SpawnCaller;
}
export interface NodeCancelResult {
  state: NodeState;
  nodes?: CancelledNode[];
}

export interface NodeCollectedParams {
  agent_id: AgentId;
  caller: SpawnCaller;
}
export interface NodeCollectedResult {
  withdrawn: boolean;
}

export interface NodeDetachParams {
  agent_id: AgentId;
}
export interface NodeDetachResult {
  state: NodeState;
  reap_state: ReapState;
}

export interface NodeGetParams {
  agent_id: AgentId;
  activity?: "tail" | { from: number };
  contract?: TaskId;
}
export interface NodeGetResult {
  node: NodeSummary;
  detail?: NodeDetail;
  contract?: TaskContract;
}

export interface NodeKillParams {
  agent_id: AgentId;
}
export interface NodeKillResult {
  state: NodeState;
}

export interface NodeLandParams {
  agent_id: AgentId;
  onto: string;
  mode: LandMode;
}
export interface NodeLandResult {
  agent_id: AgentId;
  branch: string;
  commit: Oid;
  onto: string;
  mode: LandMode;
  landed: boolean;
  note: string;
}

export interface NodePromptParams {
  agent_id: AgentId;
  text: string;
}
export interface DeliveryResult {
  delivered_as: Delivery;
  state: NodeState;
  resumed: boolean;
  message_id?: string;
  queued?: boolean;
  arrives?: string;
}

export interface NodeRenameParams {
  agent_id: AgentId;
  name: string;
}
export interface NodeRenameResult {
  previous_name: string | null;
  name: string;
}

export interface NodeResumeParams {
  agent_id: AgentId;
  prompt: string;
}
export interface NodeResumeResult {
  agent_id: AgentId;
  state: NodeState;
  spawn_generation: number;
}

export interface NodeSteerParams {
  agent_id: AgentId;
  text: string;
  caller?: SpawnCaller;
}

export type NotifyClaimParams = Record<never, never>;
export interface NotifyClaimResult {
  terminal: boolean;
  head: boolean;
}

export interface NotifyConfigureParams {
  enabled: boolean;
}
export interface NotifyConfigureResult {
  enabled: boolean;
}

export interface PermissionReplyParams {
  request_id: string;
  decision: "Allow" | { Deny: { reason: string } };
}

export interface RunCancelParams {
  run_id: RunId;
  force?: boolean;
}
export interface RunCancelResult {
  run_id: RunId;
  nodes: CancelledNode[];
}

export interface RunGetParams {
  run_id: RunId;
}
export interface RunGetResult {
  run_id: RunId;
  state: RunState;
  label?: string;
  budget_usd?: number;
  spent_usd: number;
  deadline?: Timestamp;
  nodes: NodeSummary[];
}

export type RunListParams = Record<never, never>;
export interface RunListResult {
  runs: RunSummary[];
}
/** One run as `run/list` reports it: `run/get`'s fields, with `nodes` its member count. */
export interface RunSummary {
  run_id: RunId;
  state: RunState;
  label?: string;
  budget_usd?: number;
  spent_usd: number;
  deadline?: Timestamp;
  nodes: number;
}

export interface RunOpenParams {
  budget_usd?: number;
  timeout_secs?: number;
  label?: string;
}
export interface RunOpenResult {
  run_id: RunId;
  deadline?: Timestamp;
}

export interface SessionHelloParams {
  operator?: string;
  node?: SpawnCaller;
  protocol?: number;
}
export interface SessionHelloResult {
  principal: SessionPrincipal;
  protocol?: number;
}

export interface SessionQuitParams {
  disposition: { KillTree: { confirmed: AgentId[] } } | "DetachAll" | "ReapIdleDetachBusy";
}
export interface SessionQuitResult {
  outcome: unknown;
}

export type TreeSubscribeParams = Record<never, never>;
export interface TreeSubscribeResult {
  nodes: NodeSummary[];
  /** The journal's position for the operator; `{ records: 0 }` on a node's connection, which may
   * not learn how much happened outside its subtree. Nothing resumes from it. */
  read_point: ReplayPoint;
}

export interface WorkflowCancelParams {
  wf_id: string;
  force?: boolean;
}
export interface WorkflowCancelResult {
  wf_id: string;
  nodes: CancelledNode[];
}

export interface WorkflowRunParams {
  name: string;
  inputs?: Record<string, string>;
  repo: string;
  budget_usd?: number;
  wall_secs?: number;
}
export interface WorkflowRunResult {
  wf_id: string;
  name: string;
  steps: number;
}

/** Every method, by name: what it takes and what it answers. `null` where the protocol leaves
 * the shape unspecified. */
export interface Methods {
  "agent/spawn": { params: AgentSpawnParams; result: AgentSpawnResult };
  "doctor/run": { params: DoctorRunParams; result: DoctorRunResult };
  "elicitation/reply": { params: ElicitationReplyParams; result: ReplyResult };
  "node/attach": { params: NodeAttachParams; result: NodeAttachResult };
  "node/cancel": { params: NodeCancelParams; result: NodeCancelResult };
  "node/collected": { params: NodeCollectedParams; result: NodeCollectedResult };
  "node/detach": { params: NodeDetachParams; result: NodeDetachResult };
  "node/get": { params: NodeGetParams; result: NodeGetResult };
  "node/kill": { params: NodeKillParams; result: NodeKillResult };
  "node/land": { params: NodeLandParams; result: NodeLandResult };
  "node/prompt": { params: NodePromptParams; result: DeliveryResult };
  "node/rename": { params: NodeRenameParams; result: NodeRenameResult };
  "node/resume": { params: NodeResumeParams; result: NodeResumeResult };
  "node/steer": { params: NodeSteerParams; result: DeliveryResult };
  "notify/claim": { params: NotifyClaimParams; result: NotifyClaimResult };
  "notify/configure": { params: NotifyConfigureParams; result: NotifyConfigureResult };
  "permission/reply": { params: PermissionReplyParams; result: ReplyResult };
  "policy/set": { params: null; result: null };
  "run/cancel": { params: RunCancelParams; result: RunCancelResult };
  "run/get": { params: RunGetParams; result: RunGetResult };
  "run/list": { params: RunListParams; result: RunListResult };
  "run/open": { params: RunOpenParams; result: RunOpenResult };
  "session/hello": { params: SessionHelloParams; result: SessionHelloResult };
  "session/quit": { params: SessionQuitParams; result: SessionQuitResult };
  "tree/subscribe": { params: TreeSubscribeParams; result: TreeSubscribeResult };
  "workflow/cancel": { params: WorkflowCancelParams; result: WorkflowCancelResult };
  "workflow/run": { params: WorkflowRunParams; result: WorkflowRunResult };
}

export type MethodName = keyof Methods;

// -------------------------------------------------------------------------------------------------
// Notifications the supervisor sends.
// -------------------------------------------------------------------------------------------------

export interface Events {
  "elicitation/request": { agent_id: AgentId; request: unknown; request_id: string; ts: Timestamp };
  "node/event": {
    agent_id: AgentId;
    agent_seq: number;
    ts: Timestamp;
    provenance: Provenance;
    src_seq?: number;
    payload: Payload;
  };
  "node/pane-frame": PaneFrameV1;
  "node/state": { agent_id: AgentId; state: NodeState; reap_state: ReapState; ts: Timestamp };
  "notify/notice": { title: string; body: string; ring: boolean };
  "permission/request": {
    agent_id: AgentId;
    request_id: string;
    tool_name: string;
    input: unknown;
    ts: Timestamp;
  };
  "supervisor/exiting": { held_by: unknown; ts: Timestamp };
  "tree/node-added": { node: NodeSummary; ts: Timestamp };
}

export type EventName = keyof Events;

// -------------------------------------------------------------------------------------------------
// The names, as values, and the check that they are the interfaces' names.
// -------------------------------------------------------------------------------------------------

/** Every method's param and result field names, as `sdk/protocol.json` lists them. */
export const METHOD_FIELDS = {
  "agent/spawn": {
    params: [
      "acceptance_criteria", "agent_type", "allow_concurrent_writes", "base", "budget_usd",
      "caller", "candidates", "isolation", "model", "native_launch", "no_change_record",
      "notify_parent", "pane", "profile", "prompt", "race", "repo", "report_schema", "review_of",
      "run", "timeout_secs", "verification", "wider_children", "writable_scope",
    ],
    result: ["agent_id", "note", "race", "state", "task_id"],
  },
  "doctor/run": { params: ["harness", "mode"], result: ["reports"] },
  "elicitation/reply": { params: ["request_id", "response"], result: ["outcome"] },
  "node/attach": { params: ["agent_id", "pane_stream"], result: ["mode", "node", "pane"] },
  "node/cancel": { params: ["agent_id", "caller"], result: ["nodes", "state"] },
  "node/collected": { params: ["agent_id", "caller"], result: ["withdrawn"] },
  "node/detach": { params: ["agent_id"], result: ["reap_state", "state"] },
  "node/get": { params: ["activity", "agent_id", "contract"], result: ["contract", "detail", "node"] },
  "node/kill": { params: ["agent_id"], result: ["state"] },
  "node/land": {
    params: ["agent_id", "mode", "onto"],
    result: ["agent_id", "branch", "commit", "landed", "mode", "note", "onto"],
  },
  "node/prompt": {
    params: ["agent_id", "text"],
    result: ["arrives", "delivered_as", "message_id", "queued", "resumed", "state"],
  },
  "node/rename": { params: ["agent_id", "name"], result: ["name", "previous_name"] },
  "node/resume": { params: ["agent_id", "prompt"], result: ["agent_id", "spawn_generation", "state"] },
  "node/steer": {
    params: ["agent_id", "caller", "text"],
    result: ["arrives", "delivered_as", "message_id", "queued", "resumed", "state"],
  },
  "notify/claim": { params: [], result: ["head", "terminal"] },
  "notify/configure": { params: ["enabled"], result: ["enabled"] },
  "permission/reply": { params: ["decision", "request_id"], result: ["outcome"] },
  "policy/set": { params: null, result: null },
  "run/cancel": { params: ["force", "run_id"], result: ["nodes", "run_id"] },
  "run/get": {
    params: ["run_id"],
    result: ["budget_usd", "deadline", "label", "nodes", "run_id", "spent_usd", "state"],
  },
  "run/list": { params: [], result: ["runs"] },
  "run/open": { params: ["budget_usd", "label", "timeout_secs"], result: ["deadline", "run_id"] },
  "session/hello": { params: ["node", "operator", "protocol"], result: ["principal", "protocol"] },
  "session/quit": { params: ["disposition"], result: ["outcome"] },
  "tree/subscribe": { params: [], result: ["nodes", "read_point"] },
  "workflow/cancel": { params: ["force", "wf_id"], result: ["nodes", "wf_id"] },
  "workflow/run": {
    params: ["budget_usd", "inputs", "name", "repo", "wall_secs"],
    result: ["name", "steps", "wf_id"],
  },
} as const;

/** Every notification's field names. A params object that is a named type is listed as that
 * type's name in parentheses, as protocol.json does. */
export const EVENT_FIELDS = {
  "elicitation/request": ["agent_id", "request", "request_id", "ts"],
  "node/event": ["agent_id", "agent_seq", "payload", "provenance", "src_seq", "ts"],
  "node/pane-frame": ["(PaneFrameV1)"],
  "node/state": ["agent_id", "reap_state", "state", "ts"],
  "notify/notice": ["body", "ring", "title"],
  "permission/request": ["agent_id", "input", "request_id", "tool_name", "ts"],
  "supervisor/exiting": ["held_by", "ts"],
  "tree/node-added": ["node", "ts"],
} as const;

/** Notifications a client may send the supervisor. This SDK sends none of them. */
export const CLIENT_NOTIFICATIONS = ["node/pane-write", "node/resize", "node/pane-ready"] as const;

/** marion's error kinds and their JSON-RPC codes. */
export const ERROR_KINDS = [
  { code: -32001, kind: "Refused" },
  { code: -32002, kind: "Unsupported" },
  { code: -32003, kind: "NotFound" },
  { code: -32004, kind: "Conflict" },
  { code: -32005, kind: "Unimplemented" },
  { code: -32603, kind: "Internal" },
] as const;

/** JSON-RPC's own framing codes. */
export const FRAMING_CODES = {
  invalid_params: -32602,
  invalid_request: -32600,
  method_not_found: -32601,
  parse_error: -32700,
} as const;

/** The name the contract's type has in protocol.json's `types`. */
export const CONTRACT_TYPE = "TaskContract";

/** The types protocol.json names, by name, as this file spells them. */
export interface Types {
  AttachMode: AttachMode;
  BlockReason: BlockReason;
  CancelledNode: CancelledNode;
  Capped: Capped;
  ChildRef: ChildRef;
  Command: Command;
  CommandOutcome: CommandOutcome;
  Completion: Completion;
  CompletionSummary: CompletionSummary;
  CredentialFailover: CredentialFailover;
  Delivery: Delivery;
  ErrorData: ErrorData;
  ExitStatus: ExitStatus;
  FailureCause: FailureCause;
  FailureKind: FailureKind;
  Isolation: Isolation;
  LandMode: LandMode | LandModeAlias;
  Lifecycle: Lifecycle;
  NodeDetail: NodeDetail;
  NodeState: NodeState;
  NodeSummary: NodeSummary;
  PaneFrameV1: PaneFrameV1;
  Payload: Payload;
  ProcessExit: ProcessExit;
  Provenance: Provenance;
  ReapState: ReapState;
  ReplayPoint: ReplayPoint;
  RepoIdentity: RepoIdentity;
  RpcError: RpcError;
  RunState: RunState;
  SessionPrincipal: SessionPrincipal;
  SpawnCaller: SpawnCaller;
  TaskContract: TaskContract;
  TaskSent: TaskSent;
  TaskTimestamps: TaskTimestamps;
  TokenUsage: TokenUsage;
  VerificationContainment: VerificationContainment;
  Workspace: Workspace;
}

/** Each type's field names (a struct) or variant names (an enum), as protocol.json lists them. */
export const TYPE_NAMES = {
  AttachMode: { variants: ["ResubscribeFrom", "ReplayOnly", "ReplayResumable", "PaneOnly"] },
  BlockReason: { variants: ["Descendants", "Permission", "Elicitation", "BootDialog"] },
  CancelledNode: { fields: ["agent_id", "forced"] },
  Capped: { fields: ["original_bytes", "truncated", "value"] },
  ChildRef: {
    fields: ["credential", "credential_failover", "harness", "model", "provider", "route", "version"],
  },
  Command: { fields: ["args", "cwd", "program", "timeout"] },
  CommandOutcome: { fields: ["command", "duration", "exit_code", "stderr", "stdout", "timed_out"] },
  Completion: {
    fields: [
      "acceptance_criteria_omitted", "branch", "changed_paths", "changed_paths_omitted", "commit",
      "data", "died_before_gate", "diff", "evidence", "evidence_omitted", "exit", "failure_cause",
      "findings", "held_to_timeout", "live_descendants_at_report", "narrative",
      "narrative_synthesized", "reported_early", "result_commits", "result_commits_omitted",
      "review", "scope_enforced", "scope_violations", "scope_violations_omitted", "status", "usage",
      "verification_containment",
    ],
  },
  CompletionSummary: {
    fields: ["branch", "changed_paths", "commit", "diff", "exit", "narrative", "status"],
  },
  CredentialFailover: { fields: ["cause", "from", "to"] },
  Delivery: { variants: ["Prompt", "Steer"] },
  ErrorData: { fields: ["kind", "spec", "subject"] },
  ExitStatus: { variants: ["Ok", "Failed", "Cancelled", "Unreported", "TimedOut", "Killed"] },
  FailureCause: { variants: ["UsageLimit", "RateLimit", "Auth", "Outage", "Budget"] },
  FailureKind: {
    variants: ["Refused", "Unsupported", "NotFound", "Conflict", "Unimplemented", "Internal"],
  },
  Isolation: { variants: ["worktree", "shared-cwd"] },
  LandMode: { variants: ["Branch", "branch", "Ff", "ff"] },
  Lifecycle: { variants: ["Opened", "Exited", "Aborted"] },
  NodeDetail: {
    fields: [
      "completion", "failure", "messages", "repo_config_held", "repo_config_unverified", "stream",
      "task", "turns", "usage", "workspace",
    ],
  },
  NodeState: { variants: ["Spawning", "Ready", "Running", "Idle", "Blocked", "Exited", "LaunchFailed"] },
  NodeSummary: {
    fields: [
      "agent_id", "agent_type", "attention", "budget", "cancel", "changed", "depth", "ended_at",
      "endpoint", "harness", "harness_version", "name", "pane", "parent_id", "race", "reap_state",
      "review", "review_of", "run", "spent_basis", "spent_usd", "started_at", "state", "timeout",
      "tokens", "widened", "workflow",
    ],
  },
  PaneFrameV1: { fields: ["agent_id", "frame", "seq", "version"] },
  Payload: { variants: ["Lifecycle", "Vendor", "Raw", "Normalized", "Oversized", "Withheld"] },
  ProcessExit: { fields: ["code", "description", "signal"] },
  Provenance: {
    fields: ["authoritative", "completeness", "observed_live", "source", "source_id", "transformation"],
  },
  ReapState: { variants: ["Live", "ReapedIdle", "Orphaned"] },
  ReplayPoint: { fields: ["records", "src_seq"] },
  RepoIdentity: { fields: ["git_common_dir", "head_branch"] },
  RpcError: { fields: ["code", "data", "message"] },
  RunState: { variants: ["open", "cancelling", "closed"] },
  SessionPrincipal: { variants: ["operator", "node"] },
  SpawnCaller: { fields: ["agent_id", "node_token"] },
  TaskContract: {
    fields: [
      "acceptance_criteria", "allowed_tools", "base_commit", "base_ref", "child", "completion",
      "instructions", "repo", "repo_config_held", "repo_config_unverified", "requester",
      "scope_ceiling", "scope_requested", "task_id", "timeout", "timestamps", "verification",
      "workspace",
    ],
  },
  TaskSent: { fields: ["acceptance", "appended", "prompt", "verification"] },
  TaskTimestamps: { fields: ["exited", "first_output", "reported", "spawned"] },
  TokenUsage: { fields: ["cache_read", "cache_write", "input", "output", "reasoning"] },
  VerificationContainment: { variants: ["sandboxed", "uncontained"] },
  Workspace: { variants: ["Worktree", "SharedCwd"] },
} as const;

// The check. Each `Agree` below is `true` only where a table's names are exactly an interface's
// keys; `AllTrue` refuses to compile otherwise and names the entry that disagrees.

type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;
type AllTrue<T extends Record<string, true>> = T;
type FieldsOf<T> = T extends null ? null : keyof T;
type Listed<L> = L extends readonly string[] ? L[number] : null;
/** An externally tagged enum's variant names: its string members, and its objects' one key. */
type VariantsOf<T> = (T extends string ? T : never) | (T extends object ? keyof T : never);

type MethodsAgree = {
  [M in keyof Methods]: Same<
    [FieldsOf<Methods[M]["params"]>, FieldsOf<Methods[M]["result"]>],
    [Listed<(typeof METHOD_FIELDS)[M]["params"]>, Listed<(typeof METHOD_FIELDS)[M]["result"]>]
  >;
};
type EventsAgree = {
  [E in keyof Events]: E extends "node/pane-frame"
    ? Same<Events[E], PaneFrameV1>
    : Same<keyof Events[E], (typeof EVENT_FIELDS)[E][number]>;
};
type TypesAgree = {
  [K in keyof Types]: (typeof TYPE_NAMES)[K] extends { fields: infer F }
    ? Same<keyof Types[K], Listed<F>>
    : (typeof TYPE_NAMES)[K] extends { variants: infer V }
      ? Same<VariantsOf<Types[K]>, Listed<V>>
      : false;
};

export type ProtocolAgrees = AllTrue<
  MethodsAgree &
    EventsAgree &
    TypesAgree & {
      methods: Same<keyof Methods, keyof typeof METHOD_FIELDS>;
      events: Same<keyof Events, keyof typeof EVENT_FIELDS>;
      types: Same<keyof Types, keyof typeof TYPE_NAMES>;
      kinds: Same<FailureKind, (typeof ERROR_KINDS)[number]["kind"]>;
    }
>;

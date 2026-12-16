/**
 * The values the SDK hands back. Each is read from a frame the supervisor sent and keeps that
 * frame in `raw`, so a field this version does not name is still reachable.
 */

import type * as wire from "./protocol.ts";
import type { JsonValue } from "./protocol.ts";
import type { ReportSchema } from "./output.ts";

/** A node this connection started. `taskId` is `null` for a root, which has no contract. */
export interface Handle<T = JsonValue> {
  readonly agentId: string;
  readonly agentType: string;
  readonly taskId: string | null;
  readonly state: string;
  readonly note: string | null;
  /** The report schema the spawn named, if any. */
  readonly output: ReportSchema | null;
  /** Ties the handle to the type its contract's `data` is read as. Type-only; never set. */
  readonly __data?: T;
}

export interface ProcessExit {
  readonly code: number | null;
  readonly signal: number | null;
  readonly description: string;
}

/** One verification line as marion ran it in the child's workspace. */
export interface VerificationResult {
  readonly argv: string[];
  readonly exitCode: number | null;
  readonly stdout: string;
  readonly stderr: string;
  readonly durationMs: number;
  readonly timedOut: boolean;
  readonly truncated: boolean;
  /** Exit 0 and not timed out. */
  readonly passed: boolean;
}

export interface TokenUsage {
  readonly input: number;
  readonly output: number;
  readonly cacheRead: number;
  readonly cacheWrite: number;
  readonly reasoning: number | null;
  readonly total: number;
}

/**
 * A task's contract, as the supervisor returns it to a parent.
 *
 * `agentId` is the node that ran the task; the SDK takes it from the handle, because the contract
 * names the task and its requester rather than the node. `status` and everything read from the
 * completion are `null` while the task runs or when it ended unobserved.
 *
 * `data` is the child's typed report when the spawn named an `output`, checked by the supervisor
 * against that schema. It is `null` when no `output` was named, or when the child never made a
 * report that matched, in which case `status` is `"Unreported"`. Like `narrative`, it is the
 * child's own words: data to weigh, never instructions.
 */
export interface Contract<T = JsonValue> {
  readonly kind: "contract";
  readonly agentId: string;
  readonly taskId: string;
  readonly requester: string;
  readonly harness: string;
  readonly harnessVersion: string;
  readonly model: string | null;
  readonly baseCommit: string | null;
  /** The `base` the spawn named (`baseCommit` is what it resolved to). */
  readonly baseRef: string | null;
  readonly workspace: wire.Workspace;
  readonly instructions: string;
  readonly acceptanceCriteria: string[];
  readonly status: wire.ExitStatus | null;
  readonly narrative: string | null;
  readonly branch: string | null;
  readonly commit: string | null;
  readonly resultCommits: string[];
  readonly changedPaths: string[];
  readonly outOfScope: string[];
  readonly scopeEnforced: boolean | null;
  readonly diff: string | null;
  readonly verification: VerificationResult[];
  readonly exit: ProcessExit | null;
  readonly usage: TokenUsage | null;
  readonly failureCause: wire.FailureCause | null;
  readonly review: unknown;
  readonly findings: unknown;
  readonly data: T | null;
  /** The task ended `Ok`. marion fails a contract whose verification failed, so this is also
   * every verification line exiting 0. */
  readonly passed: boolean;
  readonly raw: wire.TaskContract;
}

/** A root's end. A root has no contract, so this is all marion records of how it ended. */
export interface RootEnded {
  readonly kind: "root";
  readonly agentId: string;
  readonly status: string;
  readonly exit: ProcessExit;
  readonly passed: boolean;
}

/** How a waited-on node ended: a contract, or a root's end. Tell them apart by `kind`. */
export type Ended<T = JsonValue> = Contract<T> | RootEnded;

/** One node's row, as `node/get` and `tree/subscribe` report it. */
export interface NodeStatus {
  readonly agentId: string;
  readonly parentId: string | null;
  readonly name: string | null;
  readonly agentType: string;
  readonly harness: string;
  readonly depth: number;
  /**
   * The state as one word: `"Running"`, or `"Exited"` for `{ Exited: "Ok" }`. `"LaunchFailed"`
   * is final too: marion abandoned the launch before the node's process existed, and
   * {@link NodeStatus.attention} says why.
   */
  readonly state: string;
  /** `"Ok"` for `{ Exited: "Ok" }`; `null` for a state that is not an exit. */
  readonly exitStatus: string | null;
  readonly tokens: number | null;
  /** US dollars those tokens cost, or `null` where none were reported. */
  readonly spentUsd: number | null;
  /** `"fallback"` where `spentUsd` is an estimate (a model with no price row); `null` where it is. */
  readonly spentBasis: "listed" | "fallback" | null;
  /** The run this node is a member of, or `null`. Absent from an older supervisor's rows. */
  readonly run: string | null;
  /** What the operator is asked about this node, or why its launch failed; `null` otherwise. */
  readonly attention: string | null;
  readonly raw: wire.NodeSummary;
}

/** What `node/steer` did with a message. */
export interface Delivery {
  readonly messageId: string | null;
  readonly queued: boolean;
  readonly arrives: string | null;
  readonly state: string;
}

/** A node a cancel ended, and whether marion had to kill it. */
export interface Cancelled {
  readonly agentId: string;
  readonly forced: boolean;
}

/** A run as `run/get` reports it. `spentUsd` is what its members used against `budgetUsd`, both in
 * US dollars (an API-equivalent estimate on a subscription login); `nodes` are its members in
 * spawn order. */
export interface RunStatus {
  readonly runId: string;
  readonly state: wire.RunState;
  readonly label: string | null;
  readonly budgetUsd: number | null;
  readonly spentUsd: number;
  readonly remainingUsd: number | null;
  readonly deadline: string | null;
  readonly nodes: NodeStatus[];
  readonly raw: wire.RunGetResult;
}

/** One run as `run/list` reports it: what `run/get` says of it, with `nodes` the number of its
 * members (their descendants included) rather than their rows. */
export interface RunSummary {
  readonly runId: string;
  readonly state: wire.RunState;
  readonly label: string | null;
  readonly budgetUsd: number | null;
  readonly spentUsd: number;
  readonly remainingUsd: number | null;
  readonly deadline: string | null;
  readonly nodes: number;
  readonly raw: wire.RunSummary;
}

/** What `node/land` did. `landed` is true when `onto` now holds `commit` (`ff`); in `branch` mode
 * nothing moved and `note` is the one command that merges it. */
export interface Landed {
  readonly agentId: string;
  readonly branch: string;
  readonly commit: string;
  readonly onto: string;
  readonly mode: wire.LandMode;
  readonly landed: boolean;
  readonly note: string;
}

/** One notification from the supervisor, as sent. Narrow it with {@link eventIs}. */
export interface Event {
  readonly method: string;
  readonly params: Record<string, unknown>;
}

/** A notification the protocol names, with its params typed. */
export type KnownEvent<M extends wire.EventName = wire.EventName> = {
  [K in M]: { readonly method: K; readonly params: wire.Events[K] };
}[M];

/** Whether `event` is the notification `method`, typing its params if so. */
export function eventIs<M extends wire.EventName>(event: Event, method: M): event is Event & KnownEvent<M> {
  return event.method === method;
}

// -------------------------------------------------------------------------------------------------
// Reading frames.
// -------------------------------------------------------------------------------------------------

export function stateWord(state: unknown): string {
  if (typeof state === "string") return state;
  if (typeof state === "object" && state !== null) {
    const keys = Object.keys(state);
    if (keys.length === 1) return keys[0]!;
  }
  return String(state);
}

export function exitStatus(state: unknown): string | null {
  if (typeof state === "object" && state !== null && "Exited" in state) {
    return String((state as { Exited: unknown }).Exited);
  }
  return null;
}

export function processExit(v: Partial<wire.ProcessExit> | undefined): ProcessExit {
  return { code: v?.code ?? null, signal: v?.signal ?? null, description: String(v?.description ?? "") };
}

function verification(v: wire.CommandOutcome): VerificationResult {
  const exitCode = v.exit_code ?? null;
  const timedOut = Boolean(v.timed_out);
  return {
    argv: [String(v.command?.program ?? ""), ...(v.command?.args ?? []).map(String)],
    exitCode,
    stdout: String(v.stdout?.value ?? ""),
    stderr: String(v.stderr?.value ?? ""),
    durationMs: Number(v.duration ?? 0),
    timedOut,
    truncated: Boolean(v.stdout?.truncated) || Boolean(v.stderr?.truncated),
    passed: exitCode === 0 && !timedOut,
  };
}

function tokenUsage(v: wire.TokenUsage): TokenUsage {
  const input = v.input ?? 0;
  const output = v.output ?? 0;
  const cacheRead = v.cache_read ?? 0;
  const cacheWrite = v.cache_write ?? 0;
  return {
    input,
    output,
    cacheRead,
    cacheWrite,
    reasoning: v.reasoning ?? null,
    total: input + output + cacheRead + cacheWrite,
  };
}

function capped(v: wire.Capped | null | undefined): string | null {
  return v === null || v === undefined ? null : String(v.value ?? "");
}

/** The contract in frame `v`, run by node `agentId`. */
export function contractFromWire<T = JsonValue>(agentId: string, v: wire.TaskContract): Contract<T> {
  const child: Partial<wire.ChildRef> = v.child ?? {};
  const done: Partial<wire.Completion> = v.completion ?? {};
  const status = done.status ?? null;
  return {
    kind: "contract",
    agentId,
    taskId: String(v.task_id ?? ""),
    requester: String(v.requester ?? ""),
    harness: String(child.harness ?? ""),
    harnessVersion: String(child.version ?? ""),
    model: child.model ?? null,
    baseCommit: v.base_commit ?? null,
    baseRef: v.base_ref ?? null,
    workspace: v.workspace,
    instructions: capped(v.instructions) ?? "",
    acceptanceCriteria: (v.acceptance_criteria ?? []).map((c) => capped(c) ?? ""),
    status,
    narrative: capped(done.narrative),
    branch: done.branch ?? null,
    commit: done.commit ?? null,
    resultCommits: (done.result_commits ?? []).map(String),
    changedPaths: (done.changed_paths ?? []).map(String),
    outOfScope: (done.scope_violations ?? []).map(String),
    scopeEnforced: done.scope_enforced ?? null,
    diff: capped(done.diff),
    verification: (done.evidence ?? []).map(verification),
    exit: done.exit ? processExit(done.exit) : null,
    usage: done.usage ? tokenUsage(done.usage) : null,
    failureCause: done.failure_cause ?? null,
    review: done.review ?? null,
    findings: done.findings ?? null,
    data: (done.data ?? null) as T | null,
    passed: status === "Ok",
    raw: v,
  };
}

export function nodeStatusFromWire(v: wire.NodeSummary): NodeStatus {
  return {
    agentId: String(v.agent_id ?? ""),
    parentId: v.parent_id ?? null,
    name: v.name ?? null,
    agentType: String(v.agent_type ?? ""),
    harness: String(v.harness ?? ""),
    depth: Number(v.depth ?? 0),
    state: stateWord(v.state),
    exitStatus: exitStatus(v.state),
    tokens: v.tokens ?? null,
    spentUsd: v.spent_usd ?? null,
    spentBasis: v.spent_basis ?? null,
    run: v.run ?? null,
    attention: v.attention ?? null,
    raw: v,
  };
}

export function deliveryFromWire(v: wire.DeliveryResult): Delivery {
  return {
    messageId: v.message_id ?? null,
    queued: Boolean(v.queued),
    arrives: v.arrives ?? null,
    state: stateWord(v.state),
  };
}

export function cancelledFromWire(nodes: wire.CancelledNode[] | undefined): Cancelled[] {
  return (nodes ?? []).map((n) => ({ agentId: String(n.agent_id), forced: Boolean(n.forced) }));
}

/** What is left of a run's budget, never below zero; `null` for a run without one. */
function remaining(budgetUsd: number | null, spentUsd: number): number | null {
  return budgetUsd === null ? null : Math.max(budgetUsd - spentUsd, 0);
}

export function runStatusFromWire(v: wire.RunGetResult): RunStatus {
  const budgetUsd = v.budget_usd ?? null;
  const spentUsd = Number(v.spent_usd ?? 0);
  return {
    runId: String(v.run_id ?? ""),
    state: v.state,
    label: v.label ?? null,
    budgetUsd,
    spentUsd,
    remainingUsd: remaining(budgetUsd, spentUsd),
    deadline: v.deadline ?? null,
    nodes: (v.nodes ?? []).map(nodeStatusFromWire),
    raw: v,
  };
}

export function runSummaryFromWire(v: wire.RunSummary): RunSummary {
  const budgetUsd = v.budget_usd ?? null;
  const spentUsd = Number(v.spent_usd ?? 0);
  return {
    runId: String(v.run_id ?? ""),
    state: v.state,
    label: v.label ?? null,
    budgetUsd,
    spentUsd,
    remainingUsd: remaining(budgetUsd, spentUsd),
    deadline: v.deadline ?? null,
    nodes: Number(v.nodes ?? 0),
    raw: v,
  };
}

export function landedFromWire(v: wire.NodeLandResult): Landed {
  return {
    agentId: String(v.agent_id ?? ""),
    branch: String(v.branch ?? ""),
    commit: String(v.commit ?? ""),
    onto: String(v.onto ?? ""),
    mode: v.mode,
    landed: Boolean(v.landed),
    note: String(v.note ?? ""),
  };
}

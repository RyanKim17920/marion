/**
 * The client: say who this connection speaks for, then spawn, wait, review, steer and cancel.
 *
 * Everything here is a composition of the supervisor's own methods, the same compositions marion's
 * MCP bridge makes: `wait` is `node/attach` until the node's stream ends, then `node/get` for the
 * task's contract. The SDK keeps no state the supervisor does not have; it only remembers which
 * nodes it is attached to on this connection and which of them have ended.
 */

import * as net from "node:net";
import * as path from "node:path";

import { ConnectionLost, InvalidFrame, NodeAborted, NotFound, ProtocolMismatch, Refused } from "./errors.ts";
import type { ReportData, ReportSchema } from "./output.ts";
import * as paths from "./paths.ts";
import { PROTOCOL_VERSION } from "./protocol.ts";
import type * as wire from "./protocol.ts";
import type { Isolation, JsonValue, LandMode, MethodName, Methods } from "./protocol.ts";
import {
  cancelledFromWire,
  contractFromWire,
  deliveryFromWire,
  landedFromWire,
  nodeStatusFromWire,
  processExit,
  runStatusFromWire,
  runSummaryFromWire,
} from "./types.ts";
import type {
  Cancelled,
  Contract,
  Delivery,
  Ended,
  Event,
  Handle,
  Landed,
  NodeStatus,
  RunStatus,
  RunSummary,
} from "./types.ts";
import { Wire } from "./wire.ts";
import type { ClosedListener, NotificationListener } from "./wire.ts";

/** Whom a connection speaks for. */
export type Principal = { readonly kind: "operator" } | { readonly kind: "node"; readonly agentId: string };

/** Where a connection is. It only moves forward: open, then ready once the hello is answered,
 * then closed, after which every call throws {@link ConnectionLost}. */
export type ConnectionState =
  | { readonly state: "open" }
  | { readonly state: "ready"; readonly principal: Principal; readonly protocol: number | null }
  | { readonly state: "closed"; readonly reason: string };

export interface ConnectOptions {
  /** The repository whose supervisor to reach. Default `MARION_REPO`, then the current directory. */
  repo?: string;
  /** marion's state directory. Default `MARION_STATE_DIR`, `XDG_STATE_HOME/marion`, `HOME/.local/state/marion`. */
  stateDir?: string;
  /** The supervisor's socket, instead of the one the repository and state directory name. */
  socketPath?: string;
  /** Speak for this node (with `tokenFile`). Default `MARION_AGENT_ID`. */
  agentId?: string;
  /** The node's token file (with `agentId`). Default `MARION_NODE_TOKEN_FILE`. */
  tokenFile?: string;
}

export interface SpawnOptions<S extends ReportSchema | undefined = undefined> {
  model?: string;
  writableScope?: readonly string[];
  verification?: readonly string[];
  acceptanceCriteria?: readonly string[];
  timeoutSecs?: number;
  budgetUsd?: number;
  /** Default: a worktree. `"shared-cwd"` runs the node in the caller's directory instead; for
   * the operator that is a root in the repository's own checkout, with no contract. */
  isolation?: Isolation;
  /** Cut the node's worktree from this branch, tag or commit instead of `HEAD`. */
  base?: string;
  /** Make the node a member of this run. */
  run?: string | Run;
  /** Ask for a typed report: the contract's `data` will match this schema. */
  output?: S;
}

export interface ReviewOptions<S extends ReportSchema | undefined = undefined> {
  model?: string;
  timeoutSecs?: number;
  run?: string | Run;
  output?: S;
}

export interface RunOptions {
  budgetUsd?: number;
  timeoutSecs?: number;
  label?: string;
}

export interface WaitOptions {
  /** Stops this wait only (with the signal's reason); the node keeps running. */
  signal?: AbortSignal;
}

/** The type a spawn's contract `data` is read as. */
export type DataOf<S> = S extends ReportSchema ? ReportData<S> : JsonValue;

/** A node to act on: its handle, its contract, or its agent id. */
export type Target = Handle<unknown> | Contract<unknown> | string;

const INSPECT = Symbol.for("nodejs.util.inspect.custom");

/** Whom a connection speaks for, and its secret. The secret is in a private field and is never
 * printed, inspected or serialised. */
export class Identity {
  readonly agentId: string | null;
  #secret: string;

  constructor(agentId: string | null, secret: string) {
    this.agentId = agentId;
    this.#secret = secret;
  }

  helloParams(): wire.SessionHelloParams {
    if (this.agentId === null) return { operator: this.#secret, protocol: PROTOCOL_VERSION };
    return { node: { agent_id: this.agentId, node_token: this.#secret }, protocol: PROTOCOL_VERSION };
  }

  caller(): wire.SpawnCaller | undefined {
    return this.agentId === null ? undefined : { agent_id: this.agentId, node_token: this.#secret };
  }

  toString(): string {
    return this.agentId === null ? "Identity(operator)" : `Identity(node ${this.agentId})`;
  }

  toJSON(): string {
    return this.toString();
  }

  [INSPECT](): string {
    return this.toString();
  }
}

export interface Place {
  socket: string;
  repo: string;
  identity: Identity;
  /** The command that starts a supervisor for this place, for the refusal when none is serving. */
  start?: string;
}

function nonEmpty(v: string | undefined): string | undefined {
  return v === undefined || v === "" ? undefined : v;
}

function place(options: ConnectOptions): Place {
  const env = process.env;
  const agentId = nonEmpty(options.agentId) ?? nonEmpty(env["MARION_AGENT_ID"]);
  const tokenFile = nonEmpty(options.tokenFile) ?? nonEmpty(env["MARION_NODE_TOKEN_FILE"]);
  if ((agentId === undefined) !== (tokenFile === undefined)) {
    throw new Refused(
      "a node's identity needs both its agent id and its token file (MARION_AGENT_ID and " +
        "MARION_NODE_TOKEN_FILE); only one was given, so marion will not guess whom this " +
        "connection speaks for.",
    );
  }
  const repo = paths.realpath(path.resolve(nonEmpty(options.repo) ?? nonEmpty(env["MARION_REPO"]) ?? process.cwd()));
  const state = paths.stateDir(options.stateDir);
  const uid = paths.ownUid();
  let socket: string;
  if (options.socketPath === undefined) {
    const found = paths.socketPath(state, paths.projectRoot(repo), uid);
    if (found.fallback) paths.checkFallbackDir(path.dirname(found.path), uid);
    socket = found.path;
  } else {
    socket = options.socketPath;
  }
  const start = paths.startCommand(repo, nonEmpty(options.stateDir) === undefined ? undefined : state);
  const identity =
    agentId !== undefined && tokenFile !== undefined
      ? new Identity(agentId, paths.readSecretFile(tokenFile, "node token file", uid))
      : new Identity(null, operatorKey(path.join(state, "operator.key"), start, uid));
  return { socket, repo, identity, start };
}

/** The operator key at `file`; where there is none, no supervisor ever started with this state
 * directory, and the refusal names the command that starts one. */
function operatorKey(file: string, start: string, uid: number): string {
  try {
    return paths.readSecretFile(file, "operator key", uid);
  } catch (e) {
    if (!(e instanceof NotFound)) throw e;
    throw new NotFound(
      `there is no operator key at ${file}: no supervisor has started with this state directory. ` +
        `Start one with \`${start}\`, then connect again.`,
    );
  }
}

/** What to say when nothing is serving `at`: the SDK does not start a supervisor, and says which
 * command does. */
function absent(at: Place): string {
  return (
    `no supervisor is serving ${at.repo} (nothing is listening at ${at.socket}). The SDK does not ` +
    `start one; \`${at.start ?? "marion runs list"}\` does, then connect again.`
  );
}

function dial(at: Place): Promise<net.Socket> {
  const socket = at.socket;
  return new Promise((resolve, reject) => {
    const s = net.createConnection({ path: socket });
    const onError = (e: NodeJS.ErrnoException): void => {
      if (e.code === "ENOENT" || e.code === "ECONNREFUSED") {
        reject(new ConnectionLost(absent(at)));
        return;
      }
      reject(new ConnectionLost(`marion could not connect to the supervisor at ${socket}: ${e.message}`));
    };
    s.once("error", onError);
    s.once("connect", () => {
      s.off("error", onError);
      resolve(s);
    });
  });
}

/** A connected wire, after checking that this user's own supervisor serves it (see
 * {@link paths.checkSocket}) and before a byte of the key leaves. */
async function openWire(at: Place, onNotification: NotificationListener, onClosed: ClosedListener): Promise<Wire> {
  const uid = paths.ownUid();
  let before: paths.SocketIdentity;
  try {
    before = paths.checkSocket(at.socket, uid);
  } catch (e) {
    if (e instanceof NotFound) throw new NotFound(absent(at));
    throw e;
  }
  const w = new Wire(await dial(at), onNotification, onClosed);
  let after: paths.SocketIdentity;
  try {
    after = paths.checkSocket(at.socket, uid);
  } catch (e) {
    await w.close();
    throw e;
  }
  if (after.dev !== before.dev || after.ino !== before.ino) {
    await w.close();
    throw new Refused(`the socket at ${at.socket} was replaced while connecting; marion sends its key to no one else`);
  }
  return w;
}

async function hello(w: Wire, identity: Identity): Promise<wire.SessionHelloResult> {
  let result: unknown;
  try {
    result = await w.call("session/hello", identity.helloParams());
  } catch (e) {
    await w.close();
    throw e;
  }
  if (typeof result !== "object" || result === null || Array.isArray(result)) {
    await w.close();
    throw new InvalidFrame("the session/hello result is not an object");
  }
  const theirs = (result as { protocol?: unknown }).protocol;
  if (typeof theirs === "number" && Number.isInteger(theirs) && theirs !== PROTOCOL_VERSION) {
    await w.close();
    throw new ProtocolMismatch(
      `the supervisor speaks marion protocol ${theirs} and this SDK speaks ${PROTOCOL_VERSION}`,
      { kind: "Unsupported", subject: "protocol" },
    );
  }
  w.markReady();
  return result as wire.SessionHelloResult;
}

function agentIdOf(target: Target): string {
  return typeof target === "string" ? target : target.agentId;
}

function runIdOf(run: string | Run): string {
  return typeof run === "string" ? run : run.runId;
}

function abortable<T>(promise: Promise<T>, signal: AbortSignal | undefined): Promise<T> {
  if (signal === undefined) return promise;
  if (signal.aborted) return Promise.reject(signal.reason);
  return new Promise<T>((resolve, reject) => {
    const onAbort = (): void => reject(signal.reason);
    signal.addEventListener("abort", onAbort, { once: true });
    promise.then(
      (v) => {
        signal.removeEventListener("abort", onAbort);
        resolve(v);
      },
      (e: unknown) => {
        signal.removeEventListener("abort", onAbort);
        reject(e);
      },
    );
  });
}

/** How a node's stream ended. */
type End =
  | { readonly how: "Exited"; readonly status: string; readonly exit: wire.ProcessExit | undefined }
  | { readonly how: "Aborted"; readonly reason: string };

/** One node's end as this connection learns it: pending, ended (with the order it was read in),
 * or failed with the connection. */
type EndState =
  | { readonly state: "pending" }
  | { readonly state: "ended"; readonly end: End; readonly order: number }
  | { readonly state: "failed"; readonly error: Error };

class EndSlot {
  state: EndState = { state: "pending" };
  readonly promise: Promise<End>;
  #resolve!: (end: End) => void;
  #reject!: (error: Error) => void;

  constructor() {
    this.promise = new Promise<End>((resolve, reject) => {
      this.#resolve = resolve;
      this.#reject = reject;
    });
    // A wait still on it gets the error all the same; this keeps an end nobody waits for from
    // being reported as an unhandled rejection.
    this.promise.catch(() => undefined);
  }

  settle(end: End, order: number): void {
    if (this.state.state !== "pending") return;
    this.state = { state: "ended", end, order };
    this.#resolve(end);
  }

  fail(error: Error): void {
    if (this.state.state !== "pending") return;
    this.state = { state: "failed", error };
    this.#reject(error);
  }
}

/** Events for one `events()` iterator, until the connection closes or the iterator stops. */
class EventQueue {
  #items: Event[] = [];
  #ended = false;
  #wake: (() => void) | undefined;

  push(event: Event): void {
    this.#items.push(event);
    this.#wake?.();
  }

  end(): void {
    this.#ended = true;
    this.#wake?.();
  }

  async next(): Promise<Event | undefined> {
    for (;;) {
      const item = this.#items.shift();
      if (item !== undefined) return item;
      if (this.#ended) return undefined;
      await new Promise<void>((resolve) => (this.#wake = resolve));
      this.#wake = undefined;
    }
  }
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** The end a `node/event` notification carries, if it is a lifecycle end. */
function endOf(params: Record<string, unknown>): End | undefined {
  const payload = params["payload"];
  const lifecycle = isObject(payload) ? payload["Lifecycle"] : undefined;
  if (!isObject(lifecycle)) return undefined;
  const exited = lifecycle["Exited"];
  if (isObject(exited)) {
    return { how: "Exited", status: String(exited["status"]), exit: exited["exit"] as wire.ProcessExit | undefined };
  }
  const aborted = lifecycle["Aborted"];
  if (isObject(aborted)) return { how: "Aborted", reason: String(aborted["reason"] ?? "") };
  return undefined;
}

/** One connection to a supervisor, after its hello. Made by {@link connect}; close it with
 * `close()` or `await using`. */
export class Client implements AsyncDisposable {
  #place: Place;
  #wire: Wire | undefined;
  #principal: Principal = { kind: "operator" };
  #protocol: number | null = null;
  #ends = new Map<string, EndSlot>();
  #endCount = 0;
  #attached = new Set<string>();
  #queues = new Set<EventQueue>();
  #subscribed = false;

  /** @internal Use {@link connect}. */
  constructor(at: Place) {
    this.#place = at;
  }

  /** @internal */
  async open(): Promise<void> {
    this.#wire = await openWire(
      this.#place,
      (m, p) => this.#onNotification(m, p),
      (why) => this.#onClosed(why),
    );
    const result = await hello(this.#wire, this.#place.identity);
    const principal = result.principal;
    this.#principal =
      principal === "operator" ? { kind: "operator" } : { kind: "node", agentId: String(principal?.node ?? "") };
    this.#protocol = typeof result.protocol === "number" ? result.protocol : null;
  }

  /** Where this connection is. */
  get state(): ConnectionState {
    const s = this.#wire?.state ?? { state: "open" };
    if (s.state === "ready") return { state: "ready", principal: this.#principal, protocol: this.#protocol };
    return s;
  }

  /** Close the connection. Every later call throws {@link ConnectionLost}. */
  async close(): Promise<void> {
    await this.#wire?.close();
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await this.close();
  }

  /** Send any method the protocol names and return its result as sent. The supervisor applies
   * the same authority rules as to every other call. */
  async call<M extends MethodName>(method: M, params: Methods[M]["params"]): Promise<Methods[M]["result"]> {
    if (this.#wire === undefined) throw new ConnectionLost("this client is not connected");
    return (await this.#wire.call(method, params ?? {})) as Methods[M]["result"];
  }

  #onNotification(method: string, params: Record<string, unknown>): void {
    for (const queue of this.#queues) queue.push({ method, params });
    if (method !== "node/event") return;
    const end = endOf(params);
    if (end === undefined) return;
    const slot = this.#slot(String(params["agent_id"] ?? ""));
    if (slot.state.state === "pending") slot.settle(end, this.#endCount++);
  }

  #onClosed(why: string): void {
    for (const slot of this.#ends.values()) slot.fail(new ConnectionLost(why));
    for (const queue of this.#queues) queue.end();
  }

  #slot(agentId: string): EndSlot {
    let slot = this.#ends.get(agentId);
    if (slot === undefined) {
      slot = new EndSlot();
      this.#ends.set(agentId, slot);
    }
    return slot;
  }

  #caller(): { caller?: wire.SpawnCaller } {
    const caller = this.#place.identity.caller();
    return caller === undefined ? {} : { caller };
  }

  // -----------------------------------------------------------------------------------------------
  // Spawning.
  // -----------------------------------------------------------------------------------------------

  /**
   * Start a node and return as soon as its process exists.
   *
   * By default the node runs in its own worktree on a `marion/` branch and ends with a contract:
   * as a child when a node calls, and as a contracted node at the top of the tree when the
   * operator does. Whether it may write at all is its agent type's, narrowed by `writableScope`.
   * `base` and `run` throw {@link SupervisorTooOld} against a supervisor that predates them.
   */
  async spawn<const S extends ReportSchema | undefined = undefined>(
    agentType: string,
    task: string,
    options: SpawnOptions<S> = {},
  ): Promise<Handle<DataOf<S>>> {
    let isolation = options.isolation;
    if (this.#place.identity.caller() === undefined) {
      // A spawn with no caller is a root unless it asks for a worktree, and the supervisor
      // refuses `isolation` on a root. So the operator's default is stated, and its "shared-cwd"
      // is said by leaving the field out.
      isolation = isolation === undefined ? "worktree" : isolation === "shared-cwd" ? undefined : isolation;
    }
    const params: wire.AgentSpawnParams = { agent_type: agentType, prompt: task };
    if (options.model !== undefined) params.model = options.model;
    if (options.writableScope !== undefined) params.writable_scope = [...options.writableScope];
    if (options.verification !== undefined) params.verification = [...options.verification];
    if (options.acceptanceCriteria !== undefined) params.acceptance_criteria = [...options.acceptanceCriteria];
    if (options.timeoutSecs !== undefined) params.timeout_secs = options.timeoutSecs;
    if (options.budgetUsd !== undefined) params.budget_usd = options.budgetUsd;
    if (isolation !== undefined) params.isolation = isolation;
    if (options.base !== undefined) params.base = options.base;
    if (options.run !== undefined) params.run = runIdOf(options.run);
    return this.#spawn<DataOf<S>>(agentType, params, options.output);
  }

  async #spawn<T>(agentType: string, params: wire.AgentSpawnParams, output: ReportSchema | undefined): Promise<Handle<T>> {
    if (output !== undefined) params.report_schema = output;
    if (this.#place.identity.caller() === undefined) params.repo = this.#place.repo;
    const result = await this.call("agent/spawn", { ...params, ...this.#caller() });
    return {
      agentId: String(result.agent_id),
      agentType,
      taskId: result.task_id ?? null,
      state: String(result.state),
      note: result.note ?? null,
      output: output ?? null,
    };
  }

  /** {@link spawn}, then {@link wait}. */
  async agent<const S extends ReportSchema | undefined = undefined>(
    agentType: string,
    task: string,
    options: SpawnOptions<S> & WaitOptions = {},
  ): Promise<Ended<DataOf<S>>> {
    return this.wait(await this.spawn(agentType, task, options), options);
  }

  /**
   * Start a read-only reviewer of an ended node's work and wait for its findings.
   *
   * marion places the reviewer under the node it reviews, shows it that node's task, report,
   * verification and diff, and writes its own prompt; the reviewer's `findings` are in its
   * contract. `output` asks the reviewer for typed `data` beside its findings. A node reviews only
   * nodes below it; any other target is refused as unknown.
   */
  async review<const S extends ReportSchema | undefined = undefined>(
    target: Target,
    agentType: string,
    options: ReviewOptions<S> & WaitOptions = {},
  ): Promise<Ended<DataOf<S>>> {
    const params: wire.AgentSpawnParams = { agent_type: agentType, prompt: "", review_of: agentIdOf(target) };
    if (options.model !== undefined) params.model = options.model;
    if (options.timeoutSecs !== undefined) params.timeout_secs = options.timeoutSecs;
    if (options.run !== undefined) params.run = runIdOf(options.run);
    return this.wait(await this.#spawn<DataOf<S>>(agentType, params, options.output), options);
  }

  // -----------------------------------------------------------------------------------------------
  // Runs, and landing.
  // -----------------------------------------------------------------------------------------------

  /**
   * Open a run: one dollar budget and one wall clock that every node spawned into it, and
   * everything below those, shares. The operator's alone.
   *
   * `await using run = await client.run({...})` cancels the run when the block is left, however
   * it is left: any member still running is cancelled (keeping the work it committed) and the run
   * closes. Without `await using`, call `run.cancel()` yourself.
   */
  async run(options: RunOptions = {}): Promise<Run> {
    const params: wire.RunOpenParams = {};
    if (options.budgetUsd !== undefined) params.budget_usd = options.budgetUsd;
    if (options.timeoutSecs !== undefined) params.timeout_secs = options.timeoutSecs;
    if (options.label !== undefined) params.label = options.label;
    const result = await this.call("run/open", params);
    return new Run(this, String(result.run_id), result.deadline ?? null);
  }

  /** A run's state, its spend against its budget, and its members. A node reads only the run it
   * is in, and of its members only itself and the nodes below it. */
  async runStatus(run: string | Run): Promise<RunStatus> {
    return runStatusFromWire(await this.call("run/get", { run_id: runIdOf(run) }));
  }

  /** Every run this project has opened, oldest first, each with its state and spend. The
   * operator's alone. */
  async listRuns(): Promise<RunSummary[]> {
    return ((await this.call("run/list", {})).runs ?? []).map(runSummaryFromWire);
  }

  /** Cancel every live node in the run and close it; `force` kills them instead. */
  async cancelRun(run: string | Run, options: { force?: boolean } = {}): Promise<Cancelled[]> {
    const params: wire.RunCancelParams = { run_id: runIdOf(run) };
    if (options.force === true) params.force = true;
    return cancelledFromWire((await this.call("run/cancel", params)).nodes);
  }

  /**
   * Land an ended node's branch onto branch `onto`. The operator's alone.
   *
   * `mode: "ff"` fast-forwards `onto` to the node's commit and is refused where that would need a
   * merge; `mode: "branch"` moves nothing and names the one command that merges it. Either is
   * refused for a node that did not pass its verification or whose branch moved off the commit its
   * contract records. marion never makes a merge commit and never forces.
   */
  async land(target: Target, onto: string, options: { mode?: LandMode } = {}): Promise<Landed> {
    const result = await this.call("node/land", { agent_id: agentIdOf(target), onto, mode: options.mode ?? "ff" });
    return landedFromWire(result);
  }

  // -----------------------------------------------------------------------------------------------
  // Waiting.
  // -----------------------------------------------------------------------------------------------

  async #attach(agentId: string): Promise<EndSlot> {
    const slot = this.#slot(agentId);
    if (!this.#attached.has(agentId)) {
      this.#attached.add(agentId);
      try {
        await this.call("node/attach", { agent_id: agentId });
      } catch (e) {
        this.#attached.delete(agentId);
        throw e;
      }
    }
    return slot;
  }

  async #settle<T>(handle: Handle<T>, end: End): Promise<Ended<T>> {
    if (end.how === "Aborted") throw new NodeAborted(`node ${handle.agentId} was abandoned: ${end.reason}`);
    if (handle.taskId === null) {
      return {
        kind: "root",
        agentId: handle.agentId,
        status: end.status,
        exit: processExit(end.exit),
        passed: end.status === "Ok",
      };
    }
    const result = await this.call("node/get", { agent_id: handle.agentId, contract: handle.taskId });
    if (result.contract === undefined) {
      throw new InvalidFrame(`node/get answered without the contract of task ${handle.taskId}`);
    }
    return contractFromWire<T>(handle.agentId, result.contract);
  }

  /**
   * Wait for `handle`'s node to end, and return its contract (a root's end for a root).
   *
   * `signal` bounds this wait only (`AbortSignal.timeout(ms)` for a deadline): on abort the wait
   * rejects with the signal's reason and the node keeps running under its own wall clock.
   */
  async wait<T>(handle: Handle<T>, options: WaitOptions = {}): Promise<Ended<T>> {
    const slot = await this.#attach(handle.agentId);
    const end = await abortable(slot.promise, options.signal);
    return this.#settle(handle, end);
  }

  /** Wait for the first of `handles` to end; return it and how it ended. Of several that had
   * already ended, the one whose end this connection read first. */
  async waitAny<T>(
    handles: readonly Handle<T>[],
    options: WaitOptions = {},
  ): Promise<{ handle: Handle<T>; ended: Ended<T> }> {
    if (handles.length === 0) throw new RangeError("waitAny needs at least one handle");
    const slots = await Promise.all(handles.map((h) => this.#attach(h.agentId)));
    if (slots.every((s) => s.state.state === "pending")) {
      await abortable(Promise.race(slots.map((s) => s.promise)), options.signal);
    }
    let first: { index: number; end: End; order: number } | undefined;
    slots.forEach((s, index) => {
      if (s.state.state === "ended" && (first === undefined || s.state.order < first.order)) {
        first = { index, end: s.state.end, order: s.state.order };
      }
    });
    if (first === undefined) {
      const failed = slots.find((s) => s.state.state === "failed")?.state;
      throw failed?.state === "failed" ? failed.error : new ConnectionLost("no node ended");
    }
    const handle = handles[first.index]!;
    return { handle, ended: await this.#settle(handle, first.end) };
  }

  // -----------------------------------------------------------------------------------------------
  // Acting on a running node, and reading the tree.
  // -----------------------------------------------------------------------------------------------

  /** Send `text` to a running node, for its next turn boundary. */
  async steer(target: Target, text: string): Promise<Delivery> {
    return deliveryFromWire(await this.call("node/steer", { agent_id: agentIdOf(target), text, ...this.#caller() }));
  }

  /** Cancel a node and everything below it, keeping the work each committed. */
  async cancel(target: Target): Promise<Cancelled[]> {
    const result = await this.call("node/cancel", { agent_id: agentIdOf(target), ...this.#caller() });
    return cancelledFromWire(result.nodes);
  }

  /** One node's current row. A node reads itself and the nodes below it; any other id is refused
   * as unknown. */
  async status(target: Target): Promise<NodeStatus> {
    return nodeStatusFromWire((await this.call("node/get", { agent_id: agentIdOf(target) })).node);
  }

  /** Every node the supervisor knows, now — for a node, itself and the nodes below it. Asked on a
   * connection of its own, so this one's {@link events} stream is not subscribed twice. */
  async list(): Promise<NodeStatus[]> {
    const w = await openWire(this.#place, () => undefined, () => undefined);
    let result: wire.TreeSubscribeResult;
    try {
      await hello(w, this.#place.identity);
      result = (await w.call("tree/subscribe", {})) as wire.TreeSubscribeResult;
    } finally {
      await w.close();
    }
    return (result.nodes ?? []).map(nodeStatusFromWire);
  }

  /**
   * Every notification this connection receives from now on: the tree's changes
   * (`tree/node-added`, `node/state`) and the streams of the nodes it waits on (`node/event`).
   * A node is told only of itself and the nodes below it. Ends when the connection closes or `signal` aborts. Narrow each with {@link eventIs}.
   */
  async *events(options: { signal?: AbortSignal } = {}): AsyncGenerator<Event, void, undefined> {
    const { signal } = options;
    const queue = new EventQueue();
    const stop = (): void => queue.end();
    this.#queues.add(queue);
    signal?.addEventListener("abort", stop, { once: true });
    try {
      if (signal?.aborted === true || this.state.state === "closed") return;
      if (!this.#subscribed) {
        this.#subscribed = true;
        await this.call("tree/subscribe", {});
      }
      for (;;) {
        const event = await queue.next();
        if (event === undefined) return;
        yield event;
      }
    } finally {
      this.#queues.delete(queue);
      signal?.removeEventListener("abort", stop);
    }
  }
}

/** A run this connection opened: {@link Client.spawn}, {@link Client.agent} and
 * {@link Client.review} with the run filled in, and the client's waits, cancel and land beside
 * them, so a fan-out reads as one object. Leaving an `await using` block cancels it. */
export class Run implements AsyncDisposable {
  readonly client: Client;
  readonly runId: string;
  readonly deadline: string | null;

  constructor(client: Client, runId: string, deadline: string | null) {
    this.client = client;
    this.runId = runId;
    this.deadline = deadline;
  }

  spawn<const S extends ReportSchema | undefined = undefined>(
    agentType: string,
    task: string,
    options: Omit<SpawnOptions<S>, "run"> = {},
  ): Promise<Handle<DataOf<S>>> {
    return this.client.spawn(agentType, task, { ...options, run: this });
  }

  agent<const S extends ReportSchema | undefined = undefined>(
    agentType: string,
    task: string,
    options: Omit<SpawnOptions<S>, "run"> & WaitOptions = {},
  ): Promise<Ended<DataOf<S>>> {
    return this.client.agent(agentType, task, { ...options, run: this });
  }

  wait<T>(handle: Handle<T>, options: WaitOptions = {}): Promise<Ended<T>> {
    return this.client.wait(handle, options);
  }

  waitAny<T>(handles: readonly Handle<T>[], options: WaitOptions = {}): Promise<{ handle: Handle<T>; ended: Ended<T> }> {
    return this.client.waitAny(handles, options);
  }

  review<const S extends ReportSchema | undefined = undefined>(
    target: Target,
    agentType: string,
    options: Omit<ReviewOptions<S>, "run"> & WaitOptions = {},
  ): Promise<Ended<DataOf<S>>> {
    return this.client.review(target, agentType, { ...options, run: this });
  }

  land(target: Target, onto: string, options: { mode?: LandMode } = {}): Promise<Landed> {
    return this.client.land(target, onto, options);
  }

  status(): Promise<RunStatus> {
    return this.client.runStatus(this);
  }

  cancel(options: { force?: boolean } = {}): Promise<Cancelled[]> {
    return this.client.cancelRun(this, options);
  }

  /** Cancel the run, unless the connection is gone or the run already ended (its budget or its
   * clock ran out). */
  async [Symbol.asyncDispose](): Promise<void> {
    if (this.client.state.state === "closed") return;
    try {
      await this.cancel();
    } catch (e) {
      if (!(e instanceof Refused)) throw e;
    }
  }
}

/**
 * Connect to the supervisor serving `repo` and say who this connection speaks for.
 *
 * Inside a marion node (`MARION_AGENT_ID` and `MARION_NODE_TOKEN_FILE` set, or `agentId` and
 * `tokenFile` given) it speaks for that node, and its spawns are that node's children. Otherwise
 * it speaks for the operator, with the key in `<state>/operator.key`. The supervisor must already
 * be running: this does not start one, and with none serving it throws `NotFound` or
 * `ConnectionLost` naming the command that does (`marion runs list --repo <repo>`).
 */
export async function connect(options: ConnectOptions = {}): Promise<Client> {
  const client = new Client(place(options));
  await client.open();
  return client;
}

/**
 * Drive a marion supervisor from TypeScript.
 *
 * `connect()` opens a connection and says who it speaks for; the client it returns spawns agents,
 * waits for their contracts, starts reviewers, steers, cancels and reads the tree. The supervisor
 * enforces depth, budgets, authority and timeouts underneath, whoever calls it.
 */

export { Client, Run, connect } from "./client.ts";
export type {
  ConnectOptions,
  ConnectionState,
  DataOf,
  Principal,
  ReviewOptions,
  RunOptions,
  SpawnOptions,
  Target,
  WaitOptions,
} from "./client.ts";
export {
  Conflict,
  ConnectionLost,
  Internal,
  InvalidFrame,
  MarionError,
  NodeAborted,
  NotFound,
  ProtocolMismatch,
  Refused,
  SupervisorTooOld,
  Unimplemented,
  Unsupported,
  errorFromWire,
} from "./errors.ts";
export { SUPPORTED_KEYWORDS, reportSchema } from "./output.ts";
export type { JsonSchema, JsonSchemaObject, JsonType, ReportData, ReportSchema } from "./output.ts";
export { PROTOCOL_VERSION } from "./protocol.ts";
export type * as wire from "./protocol.ts";
export type { JsonValue } from "./protocol.ts";
export { eventIs } from "./types.ts";
export type {
  Cancelled,
  Contract,
  Delivery,
  Ended,
  Event,
  Handle,
  KnownEvent,
  Landed,
  NodeStatus,
  ProcessExit,
  RootEnded,
  RunStatus,
  RunSummary,
  TokenUsage,
  VerificationResult,
} from "./types.ts";

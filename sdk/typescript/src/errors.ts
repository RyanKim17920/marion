/**
 * The errors the SDK throws: one class per error kind the protocol names, and a few of its own.
 * A message never carries the operator key or a node token.
 */

import type { FailureKind } from "./protocol.ts";

export interface ErrorFields {
  code?: number | undefined;
  kind?: string | undefined;
  subject?: string | undefined;
}

/** Something the supervisor refused or could not do, or a connection that broke. */
export class MarionError extends Error {
  override name = "MarionError";
  /** The JSON-RPC code, when the supervisor answered with one. */
  readonly code: number | undefined;
  /** marion's error kind (`data.kind`), when it classified the error. */
  readonly kind: string | undefined;
  /** What the error is about (`data.subject`): a field name, `"protocol"`, an id. */
  readonly subject: string | undefined;

  constructor(message: string, fields: ErrorFields = {}) {
    super(message);
    this.code = fields.code;
    this.kind = fields.kind;
    this.subject = fields.subject;
  }
}

/** marion decided against it, and could decide otherwise later. */
export class Refused extends MarionError {
  override name = "Refused";
}

/** The capability is absent. Retrying changes nothing. */
export class Unsupported extends MarionError {
  override name = "Unsupported";
}

/** The supervisor speaks another protocol number than this SDK. */
export class ProtocolMismatch extends Unsupported {
  override name = "ProtocolMismatch";
}

/** The supervisor predates a method or field this SDK sent: it answered "no such method" or
 * "unknown field". `feature` names what it lacks; upgrading marion is the fix. */
export class SupervisorTooOld extends Unsupported {
  override name = "SupervisorTooOld";
  readonly feature: string;

  constructor(feature: string, said: string, code?: number) {
    super(`supervisor too old for ${feature}: upgrade marion to use it (the supervisor said: ${said})`, {
      code,
      kind: "Unsupported",
      subject: feature,
    });
    this.feature = feature;
  }
}

/** No such node, task or agent type. */
export class NotFound extends MarionError {
  override name = "NotFound";
}

/** The call was valid and lost a race. */
export class Conflict extends MarionError {
  override name = "Conflict";
}

/** Specified and not built in this supervisor. */
export class Unimplemented extends MarionError {
  override name = "Unimplemented";
}

/** marion itself is broken. */
export class Internal extends MarionError {
  override name = "Internal";
}

/** A JSON-RPC framing error: a frame or its params that did not parse. */
export class InvalidFrame extends MarionError {
  override name = "InvalidFrame";
}

/** The connection to the supervisor closed or failed. */
export class ConnectionLost extends MarionError {
  override name = "ConnectionLost";
}

/** marion abandoned the node's run before it started working (its launch failed). */
export class NodeAborted extends MarionError {
  override name = "NodeAborted";
}

/** The class for each error kind the protocol names. */
export const KIND_CLASSES: Record<FailureKind, typeof MarionError> = {
  Refused,
  Unsupported,
  NotFound,
  Conflict,
  Unimplemented,
  Internal,
};

const NO_SUCH_METHOD = "no such method: ";
const UNKNOWN_FIELD = /unknown field `([^`]+)`/;

/** A supervisor older than this SDK refuses a newer method or param by name. The SDK only sends
 * names it knows, so an unknown name is the supervisor's age, never a typo. */
function tooOld(code: number | undefined, message: string): SupervisorTooOld | undefined {
  if (code === -32601 && message.startsWith(NO_SUCH_METHOD)) {
    return new SupervisorTooOld(message.slice(NO_SUCH_METHOD.length).trim(), message, code);
  }
  const found = code === -32602 ? UNKNOWN_FIELD.exec(message) : null;
  if (found !== null) {
    const method = message.includes(": unknown field") ? message.split(":", 1)[0] : "this call";
    return new SupervisorTooOld(`\`${found[1]}\` on ${method}`, message, code);
  }
  return undefined;
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** The error for a JSON-RPC `error` object: by its `data.kind` where marion classified it, as
 * {@link SupervisorTooOld} where an older supervisor named a method or field it lacks, as
 * {@link InvalidFrame} for JSON-RPC's other codes, else a plain {@link MarionError}. */
export function errorFromWire(error: unknown): MarionError {
  const e = isObject(error) ? error : {};
  const message = typeof e["message"] === "string" ? e["message"] : "the supervisor refused without a message";
  const code = typeof e["code"] === "number" && Number.isInteger(e["code"]) ? e["code"] : undefined;
  const data = isObject(e["data"]) ? e["data"] : {};
  const kind = typeof data["kind"] === "string" ? data["kind"] : undefined;
  const subject = typeof data["subject"] === "string" ? data["subject"] : undefined;
  if (kind === undefined) {
    const old = tooOld(code, message);
    if (old !== undefined) return old;
  }
  let Class: typeof MarionError = MarionError;
  if (kind === "Unsupported" && subject === "protocol") {
    Class = ProtocolMismatch;
  } else if (kind !== undefined && Object.hasOwn(KIND_CLASSES, kind)) {
    Class = KIND_CLASSES[kind as FailureKind];
  } else if (code !== undefined && code >= -32700 && code <= -32600) {
    Class = InvalidFrame;
  }
  return new Class(message, { code, kind, subject });
}

/**
 * The connection: NDJSON framing, request ids, and sorting responses from notifications.
 *
 * One JSON-RPC 2.0 message per newline-terminated line. A frame with an `id` and a `result` or
 * `error` answers the request with that id; a frame with a `method` and no `id` is a notification
 * and goes to the listener. Nothing here knows any method's meaning.
 */

import type { Duplex } from "node:stream";

import { ConnectionLost, errorFromWire } from "./errors.ts";

/** A contract carries its diff and its verification output, so one line can be large. The
 * supervisor bounds a contract at 64 MiB when it reads one back. */
export const LINE_LIMIT = 64 * 1024 * 1024;

/** Where a wire is. It only moves forward: open, then ready once the hello is answered, then
 * closed, after which every call throws {@link ConnectionLost}. */
export type WireState =
  | { readonly state: "open" }
  | { readonly state: "ready" }
  | { readonly state: "closed"; readonly reason: string };

export type NotificationListener = (method: string, params: Record<string, unknown>) => void;
export type ClosedListener = (reason: string) => void;

interface Pending {
  resolve: (result: unknown) => void;
  reject: (error: Error) => void;
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** One connection's frames. Requests may be in flight concurrently; each waits on its own id. */
export class Wire {
  #stream: Duplex;
  #onNotification: NotificationListener;
  #onClosed: ClosedListener;
  #pending = new Map<number, Pending>();
  #nextId = 1;
  #chunks: Buffer[] = [];
  #buffered = 0;
  #state: WireState = { state: "open" };
  #ended: Promise<void>;

  constructor(stream: Duplex, onNotification: NotificationListener, onClosed: ClosedListener) {
    this.#stream = stream;
    this.#onNotification = onNotification;
    this.#onClosed = onClosed;
    this.#ended = new Promise((resolve) => stream.once("close", () => resolve()));
    stream.on("data", (chunk: Buffer) => this.#onData(chunk));
    stream.on("error", (e: Error) => this.#close(`reading from the supervisor failed: ${e.message}`));
    stream.on("end", () => this.#close("the supervisor closed the connection"));
    stream.on("close", () => this.#close("the supervisor closed the connection"));
  }

  get state(): WireState {
    return this.#state;
  }

  markReady(): void {
    if (this.#state.state === "open") this.#state = { state: "ready" };
  }

  /** Send one request and return its `result`, or throw the error it was answered with. */
  call(method: string, params: object): Promise<unknown> {
    if (this.#state.state === "closed") {
      return Promise.reject(new ConnectionLost(this.#state.reason));
    }
    const id = this.#nextId++;
    const answer = new Promise<unknown>((resolve, reject) => this.#pending.set(id, { resolve, reject }));
    const line = JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n";
    this.#stream.write(line, (e) => {
      if (e) this.#close(`writing \`${method}\` to the supervisor failed: ${e.message}`);
    });
    return answer;
  }

  /** Close the connection from this side, and wait for the socket to be gone. */
  async close(): Promise<void> {
    this.#close("the connection was closed by this client");
    this.#stream.destroy();
    await this.#ended;
  }

  #close(reason: string): void {
    if (this.#state.state === "closed") return;
    this.#state = { state: "closed", reason };
    const pending = [...this.#pending.values()];
    this.#pending.clear();
    for (const p of pending) p.reject(new ConnectionLost(reason));
    this.#stream.destroy();
    this.#onClosed(reason);
  }

  #onData(chunk: Buffer): void {
    let start = 0;
    for (;;) {
      if (this.#state.state === "closed") return;
      const newline = chunk.indexOf(10, start);
      if (newline === -1) break;
      const piece = chunk.subarray(start, newline);
      const line = this.#chunks.length === 0 ? piece : Buffer.concat([...this.#chunks, piece]);
      this.#chunks = [];
      this.#buffered = 0;
      start = newline + 1;
      if (line.length > LINE_LIMIT) {
        this.#close(`the supervisor sent a line longer than ${LINE_LIMIT} bytes`);
        return;
      }
      const text = line.toString("utf8");
      if (text.trim() !== "") this.#dispatch(text);
    }
    if (start < chunk.length) {
      this.#chunks.push(chunk.subarray(start));
      this.#buffered += chunk.length - start;
      if (this.#buffered > LINE_LIMIT) {
        this.#close(`the supervisor sent a line longer than ${LINE_LIMIT} bytes`);
      }
    }
  }

  #dispatch(text: string): void {
    let frame: unknown;
    try {
      frame = JSON.parse(text);
    } catch {
      this.#close("the supervisor sent a line that is not JSON");
      return;
    }
    if (!isObject(frame)) {
      this.#close("the supervisor sent a frame that is not a JSON object");
      return;
    }
    if ("id" in frame && ("result" in frame || "error" in frame)) {
      const id = frame["id"];
      const pending = typeof id === "number" ? this.#pending.get(id) : undefined;
      if (pending === undefined) return;
      this.#pending.delete(id as number);
      if ("error" in frame) pending.reject(errorFromWire(frame["error"]));
      else pending.resolve(frame["result"]);
    } else if ("method" in frame && !("id" in frame)) {
      const params = frame["params"];
      this.#onNotification(String(frame["method"]), isObject(params) ? params : {});
    }
    // A request from the supervisor is not part of this protocol; it is ignored.
  }
}

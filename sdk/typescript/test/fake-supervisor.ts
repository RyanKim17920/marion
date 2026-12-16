/**
 * A supervisor that answers from the golden frames in `sdk/fixtures/frames.json`.
 *
 * The Rust types wrote those frames (crates/marion-core/src/proto/sdk_schema.rs), so a reply here
 * is byte for byte one the real supervisor would send, with only its id changed to the request's.
 * Each test scripts which frames answer which method.
 */

import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";

export const FIXTURES = path.resolve(import.meta.dirname, "..", "..", "fixtures");
const GOLDEN = JSON.parse(fs.readFileSync(path.join(FIXTURES, "frames.json"), "utf8")) as Record<string, string>;

export const FAKE_OPERATOR_KEY = "fake-operator-key-for-tests-only";
export const FAKE_NODE_TOKEN = "fake-node-token-for-tests-only";
export const ROOT = "00000000-0000-7000-8000-00000000000a";
export const CHILD = "00000000-0000-7000-8000-00000000000b";
export const OTHER = "00000000-0000-7000-8000-00000000000c";
export const TASK = "00000000-0000-7000-8000-0000000000f1";

// Frames are JSON objects whose shape each test knows; `any` keeps the scripts short.
export type Frame = Record<string, any>;

export function golden(name: string): Frame {
  const text = GOLDEN[name];
  if (text === undefined) throw new Error(`no golden frame ${name}`);
  return JSON.parse(text) as Frame;
}

/** Golden frame `name` as the answer to `request`. */
export function answer(name: string, request: Frame): Frame {
  return { ...golden(name), id: request["id"] };
}

/** Golden notification `name`, about `agentId` instead. */
export function retarget(name: string, agentId: string): Frame {
  const frame = golden(name);
  frame["params"]["agent_id"] = agentId;
  return frame;
}

/** One client connection to the fake. */
export class Session {
  readonly socket: net.Socket;

  constructor(socket: net.Socket) {
    this.socket = socket;
  }

  send(...frames: Frame[]): void {
    this.socket.write(frames.map((f) => JSON.stringify(f) + "\n").join(""));
  }

  drop(): void {
    this.socket.destroy();
  }
}

export type Handler = (session: Session, request: Frame) => void | Promise<void>;

/** A handler that answers every request with golden frame `name`. */
export function replying(name: string): Handler {
  return (session, request) => session.send(answer(name, request));
}

/** A unix socket in a short temporary directory, a state directory holding a fake operator key
 * and a fake node token file, and a script of handlers by method. */
export class FakeSupervisor implements AsyncDisposable {
  readonly handlers: Record<string, Handler>;
  readonly requests: Frame[] = [];
  readonly sessions: Session[] = [];
  // /tmp, not the test's own temporary directory: a unix socket path must fit in 103 bytes.
  readonly dir = fs.mkdtempSync("/tmp/mn-sdk-");
  readonly socket = path.join(this.dir, "s.sock");
  readonly state = path.join(this.dir, "state");
  readonly tokenFile = path.join(this.dir, "node.token");
  #server: net.Server;

  constructor(handlers: Record<string, Handler> = {}) {
    this.handlers = { "session/hello": replying("hello_ok_operator"), ...handlers };
    fs.mkdirSync(this.state, { mode: 0o700 });
    fs.writeFileSync(path.join(this.state, "operator.key"), FAKE_OPERATOR_KEY, { mode: 0o600 });
    fs.writeFileSync(this.tokenFile, FAKE_NODE_TOKEN + "\n", { mode: 0o600 });
    this.#server = net.createServer((socket) => this.#serve(socket));
  }

  static async start(handlers: Record<string, Handler> = {}): Promise<FakeSupervisor> {
    const fake = new FakeSupervisor(handlers);
    await new Promise<void>((resolve) => fake.#server.listen(fake.socket, resolve));
    return fake;
  }

  /** What a client is told to connect with. */
  get connectOptions(): { repo: string; stateDir: string; socketPath: string } {
    return { repo: this.dir, stateDir: this.state, socketPath: this.socket };
  }

  /** The same, speaking for node ROOT. */
  get nodeOptions(): { repo: string; stateDir: string; socketPath: string; agentId: string; tokenFile: string } {
    return { ...this.connectOptions, agentId: ROOT, tokenFile: this.tokenFile };
  }

  of(method: string): Frame[] {
    return this.requests.filter((r) => r["method"] === method);
  }

  async [Symbol.asyncDispose](): Promise<void> {
    for (const s of this.sessions) s.drop();
    await new Promise<void>((resolve) => this.#server.close(() => resolve()));
    fs.rmSync(this.dir, { recursive: true, force: true });
  }

  #serve(socket: net.Socket): void {
    const session = new Session(socket);
    this.sessions.push(session);
    let buffered = "";
    socket.on("error", () => undefined);
    socket.on("data", (chunk) => {
      buffered += chunk.toString("utf8");
      let newline: number;
      while ((newline = buffered.indexOf("\n")) !== -1) {
        const request = JSON.parse(buffered.slice(0, newline)) as Frame;
        buffered = buffered.slice(newline + 1);
        this.requests.push(request);
        const handler = this.handlers[String(request["method"])];
        if (handler === undefined) {
          session.send({
            jsonrpc: "2.0",
            id: request["id"],
            error: { code: -32601, message: `the fake has no ${String(request["method"])}` },
          });
        } else {
          void handler(session, request);
        }
      }
    });
  }
}

/** `frame`'s params without the fields whose value is null (or, with `dropEmpty`, an empty
 * list): what the SDK sends where the golden frame spells out the defaults. */
export function sentFields(frame: Frame, dropEmpty = false): Frame {
  return Object.fromEntries(
    Object.entries(frame["params"] as Frame).filter(
      ([, v]) => v !== null && !(dropEmpty && Array.isArray(v) && v.length === 0),
    ),
  );
}

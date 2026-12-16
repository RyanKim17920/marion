# marion for TypeScript

Drive a running marion supervisor from TypeScript or JavaScript. Your script decides what to spawn
and when; the supervisor still enforces depth, budgets, authority, scopes and timeouts, the same as
for any other caller. It has the same surface as the Python SDK in `sdk/python`.

Node 20 or newer, ESM. No runtime dependencies: only Node's own modules.

## Install

From a checkout of this repository:

```sh
cd sdk/typescript && npm ci && npm run build
npm install /path/to/marion/sdk/typescript     # in your project
```

The package is `@ryankim17920/marion-sdk`. The supervisor must already be running for the
repository: `connect()` does not start one. Any `marion` command that needs a supervisor starts
one, and it stays up while a client is connected; `marion runs list` in the repository is one that
changes nothing. With none serving, `connect()` throws an error naming that command.

## Example

```ts
import { connect } from "@ryankim17920/marion-sdk";

await using m = await connect();
const plan = await m.agent("claude-orchestrator", "Plan a /health endpoint: one server part, one test part.");
if (plan.kind !== "contract") throw new Error("a spawn in a worktree ends with a contract");
const api = await m.spawn("codex", `Build the server part of this plan:\n${plan.narrative}`, {
  writableScope: ["src/**"],
  verification: ["cargo test"],
});
const tests = await m.spawn("claude", `Write the tests in this plan:\n${plan.narrative}`, {
  writableScope: ["tests/**"],
});
const { handle } = await m.waitAny([api, tests], { signal: AbortSignal.timeout(30 * 60_000) });
const review = await m.review(handle, "claude-orchestrator");
console.log("review of", handle.agentType, review.kind === "contract" ? review.findings : null);
for (const h of [api, tests]) {
  const done = await m.wait(h);
  console.log(h.agentType, done.status, done.kind === "contract" ? done.branch : null);
}
```

`examples/dag_fanout.ts` plans with a typed report, then builds in dependency order on an
integration branch inside one run, reviewing and landing each task.

## The surface

`connect({ repo, stateDir, socketPath, agentId, tokenFile })` returns a `Client`. It speaks for the
node named by `MARION_AGENT_ID` and `MARION_NODE_TOKEN_FILE` when they are set (or given), else for
the operator with the key in `<state>/operator.key`. The state directory follows marion's rule:
`MARION_STATE_DIR`, then `XDG_STATE_HOME/marion`, then `HOME/.local/state/marion`.

| Method | What it does |
|---|---|
| `spawn(agentType, task, { ..., output })` | Start a node; returns a `Handle` once its process exists |
| `agent(agentType, task, options)` | `spawn`, then `wait` |
| `wait(handle)` / `waitAny(handles)` | Wait for an end; returns a `Contract`, or a `RootEnded` for a root (`kind` tells which) |
| `review(target, agentType)` | Start a read-only reviewer of an ended node and wait for its findings |
| `steer(target, text)` / `cancel(target)` | Message a running node; cancel a node and its subtree |
| `status(target)` / `list()` | One node's row, or every row in the tree |
| `events({ signal })` | The supervisor's notifications as an async iterator; narrow with `eventIs` |
| `run({ budgetUsd, timeoutSecs, label })` | Open a run (operator only); `await using` cancels it on leaving the block |
| `runStatus(run)` / `cancelRun(run)` | A run's state, spend and members; cancel all of it |
| `listRuns()` | Every run the project has opened, oldest first, with its state, spend and member count (operator only) |
| `land(target, onto, { mode })` | Land an ended node's branch onto a branch (operator only) |
| `call(method, params)` | Any method the protocol names, typed by `wire.Methods` |
| `state` | `{ state: "open" }`, `{ state: "ready", principal, protocol }` or `{ state: "closed", reason }` |

Waits take an `AbortSignal`; aborting stops the wait, not the node. `output` takes a JSON Schema in
the subset the supervisor checks, and the contract's `data` is typed from it (write the schema
inline or through `reportSchema()` to keep its literal types). A keyword outside the subset is a
compile error, and the supervisor refuses it at the spawn. Errors are one class per protocol error
kind (`Refused`, `NotFound`, `Conflict`, `Unsupported`, `Unimplemented`, `Internal`), plus
`ProtocolMismatch`, `SupervisorTooOld` (the supervisor predates a method or field, named in
`feature`), `InvalidFrame`, `ConnectionLost` and `NodeAborted`.

## What is frozen

Within protocol 1: method names, the fields of each method's params and result, event names, the
contract's fields and the error kinds, as `sdk/protocol.json` lists them. Changes are additive.
`src/protocol.ts` holds the wire types and tables of those names; the compiler checks the tables
against the types (`npm run check`) and `test/protocol.test.ts` checks them against protocol.json,
so the two cannot drift apart unnoticed.

## Who serves the socket

Before the key or a node token is sent, the Python SDK asks the kernel for the uid of the process
serving the socket. Node cannot ask that. This SDK checks instead that the socket file is a socket
owned by this user, in a directory owned by this user that neither group nor other can write into,
and checks the file again after connecting. A socket this user bound and then handed to another
user's process would pass this check. Neither the key nor a token is ever put in a message,
printed or serialised.

## Tests

```sh
cd sdk/typescript
npm ci
npm run check     # the type check, including the protocol tables
npm test          # node --test; needs Node 22.18 or newer to run .ts directly
```

The unit tests replay frames the Rust types wrote (`sdk/fixtures/`). `test/integration.test.ts`
starts a real `marion-supervisor` with the Python SDK's stand-in `codex` on its PATH, so no model is
called; it is skipped unless `target/debug/marion-supervisor` exists or `MARION_SUPERVISOR_BIN`
names one (`cargo build -p marion-supervisor`).

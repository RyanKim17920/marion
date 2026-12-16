// The client against a fake supervisor that answers with the golden frames. No model, no
// harness, no real supervisor.

import assert from "node:assert/strict";
import * as fs from "node:fs";
import { PassThrough } from "node:stream";
import { describe, test } from "node:test";
import { inspect } from "node:util";

import * as marion from "../src/index.ts";
import { Identity } from "../src/client.ts";
import { errorFromWire } from "../src/errors.ts";
import * as paths from "../src/paths.ts";
import { nodeStatusFromWire } from "../src/types.ts";
import { Wire } from "../src/wire.ts";
import {
  CHILD,
  FAKE_NODE_TOKEN,
  FAKE_OPERATOR_KEY,
  FakeSupervisor,
  OTHER,
  ROOT,
  TASK,
  answer,
  golden,
  replying,
  retarget,
  sentFields,
} from "./fake-supervisor.ts";
import type { Frame, Handler, Session } from "./fake-supervisor.ts";

function child(agentId = CHILD, taskId: string | null = TASK): marion.Handle {
  return { agentId, agentType: "impl", taskId, state: "Running", note: null, output: null };
}

const contractOk = replying("contract_ok");
const helloNode = replying("hello_ok_node");

/** An attach answered live, then the frames that follow on its stream. */
function attachThen(...after: Frame[]): Handler {
  return (session, request) => session.send(answer("attach_ok_live", request), ...after);
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

describe("hello", () => {
  test("the operator says hello with its key and the protocol", async () => {
    await using fake = await FakeSupervisor.start();
    const client = await marion.connect(fake.connectOptions);
    {
      await using _ = client;
      const state = client.state;
      assert.equal(state.state, "ready");
      assert.ok(state.state === "ready");
      assert.deepEqual(state.principal, { kind: "operator" });
      assert.equal(state.protocol, marion.PROTOCOL_VERSION);
    }
    assert.equal(client.state.state, "closed");
    const [hello, ...rest] = fake.of("session/hello");
    assert.equal(rest.length, 0);
    assert.deepEqual(hello?.["params"], golden("hello_request_operator")["params"]);
  });

  test("a node says hello with its own token", async () => {
    await using fake = await FakeSupervisor.start({ "session/hello": helloNode });
    await using client = await marion.connect(fake.nodeOptions);
    const state = client.state;
    assert.ok(state.state === "ready");
    assert.deepEqual(state.principal, { kind: "node", agentId: ROOT });
    assert.deepEqual(fake.of("session/hello")[0]?.["params"], golden("hello_request_node")["params"]);
  });

  test("a supervisor of another protocol is refused", async () => {
    await using fake = await FakeSupervisor.start({ "session/hello": replying("hello_refused_protocol") });
    const error = await marion.connect(fake.connectOptions).then(
      () => assert.fail("connected"),
      (e: unknown) => e,
    );
    assert.ok(error instanceof marion.ProtocolMismatch);
    assert.ok(error instanceof marion.Unsupported);
    assert.equal(error.subject, "protocol");
    assert.match(error.message, /protocol 2/);
  });

  test("an answer naming another protocol is refused", async () => {
    await using fake = await FakeSupervisor.start({
      "session/hello": (session, request) => {
        const frame = answer("hello_ok_operator", request);
        frame["result"] = { ...frame["result"], protocol: marion.PROTOCOL_VERSION + 1 };
        session.send(frame);
      },
    });
    await assert.rejects(marion.connect(fake.connectOptions), marion.ProtocolMismatch);
  });

  test("a refused key throws Refused and never echoes the key", async () => {
    await using fake = await FakeSupervisor.start({ "session/hello": replying("hello_refused_key") });
    const error = await marion.connect(fake.connectOptions).then(
      () => assert.fail("connected"),
      (e: unknown) => e,
    );
    assert.ok(error instanceof marion.Refused);
    assert.ok(!String(error).includes(FAKE_OPERATOR_KEY));
    assert.ok(!inspect(error).includes(FAKE_OPERATOR_KEY));
  });

  test("half a node identity is refused before dialling", async () => {
    await using fake = await FakeSupervisor.start();
    const { tokenFile: _, ...half } = fake.nodeOptions;
    await assert.rejects(marion.connect(half), marion.Refused);
    assert.deepEqual(fake.requests, []);
  });
});

describe("spawn and wait", () => {
  test("a node spawns a child and waits for its contract", async () => {
    await using fake = await FakeSupervisor.start({
      "session/hello": helloNode,
      "agent/spawn": replying("spawn_ok"),
      // A live attach: the answer, then the stream until its end.
      "node/attach": attachThen(golden("event_opened"), golden("event_exited_ok")),
      "node/get": contractOk,
    });
    await using client = await marion.connect(fake.nodeOptions);
    const handle = await client.spawn("impl", "add a flag to the CLI", {
      model: "fake-model",
      writableScope: ["src/**"],
      verification: ["make test"],
      acceptanceCriteria: ["the tests pass"],
      timeoutSecs: 900,
      budgetUsd: 0.2,
    });
    assert.deepEqual(handle, { agentId: CHILD, agentType: "impl", taskId: TASK, state: "Running", note: null, output: null });
    const contract = await client.wait(handle);

    const [spawned] = fake.of("agent/spawn");
    assert.deepEqual(spawned?.["params"], sentFields(golden("spawn_request")));
    assert.ok(!("repo" in spawned?.["params"]));
    assert.deepEqual(fake.of("node/get")[0]?.["params"], golden("contract_request")["params"]);

    assert.equal(contract.kind, "contract");
    assert.ok(contract.kind === "contract");
    assert.ok(contract.passed);
    assert.equal(contract.agentId, CHILD);
    assert.equal(contract.taskId, TASK);
    assert.equal(contract.branch, `marion/${TASK}`);
    assert.equal(contract.commit, "1".repeat(40));
    assert.deepEqual(contract.outOfScope, ["README.md"]);
    assert.deepEqual(contract.changedPaths, ["src/flag.rs", "README.md"]);
    assert.equal(contract.narrative, "added the flag and a test");
    assert.equal(contract.verification.length, 1);
    const check = contract.verification[0]!;
    assert.deepEqual(check.argv, ["sh", "-c", "make test"]);
    assert.ok(check.passed);
    assert.equal(check.stdout, "ok\n");
    assert.equal(contract.usage?.total, 1540);
    assert.equal(contract.data, null);
  });

  test("the operator's spawn names its repository and no caller", async () => {
    await using fake = await FakeSupervisor.start({ "agent/spawn": replying("spawn_ok") });
    await using client = await marion.connect(fake.connectOptions);
    await client.spawn("impl", "do it");
    await client.spawn("impl", "do it here", { isolation: "shared-cwd" });
    const [contracted, root] = fake.of("agent/spawn");
    for (const spawned of [contracted, root]) {
      assert.equal(spawned?.["params"]["repo"], fs.realpathSync(fake.dir));
      assert.ok(!("caller" in spawned?.["params"]));
    }
    // A worktree and a contract unless asked otherwise; a root is asked for by saying nothing,
    // since the supervisor refuses `isolation` on one.
    assert.equal(contracted?.["params"]["isolation"], "worktree");
    assert.ok(!("isolation" in root?.["params"]));
  });

  test("a node's spawn leaves isolation to the supervisor", async () => {
    await using fake = await FakeSupervisor.start({ "session/hello": helloNode, "agent/spawn": replying("spawn_ok") });
    await using client = await marion.connect(fake.nodeOptions);
    await client.spawn("impl", "do it");
    await client.spawn("impl", "do it here", { isolation: "shared-cwd" });
    const [plain, shared] = fake.of("agent/spawn");
    assert.ok(!("isolation" in plain?.["params"]));
    assert.equal(shared?.["params"]["isolation"], "shared-cwd");
  });

  test("a node that ended before the wait is answered from its replay", async () => {
    await using fake = await FakeSupervisor.start({
      "node/attach": (session, request) => {
        // An ended node: its replayed bookend arrives before the attach's answer.
        const frame = answer("attach_ok_live", request);
        frame["result"] = { ...frame["result"], mode: { ReplayOnly: { records: 2 } } };
        session.send(golden("event_opened"), golden("event_exited_ok"), frame);
      },
      "node/get": contractOk,
    });
    await using client = await marion.connect(fake.connectOptions);
    assert.equal((await client.wait(child())).kind, "contract");
  });

  test("a root ends with its exit and no contract", async () => {
    await using fake = await FakeSupervisor.start({ "node/attach": attachThen(retarget("event_exited_ok", ROOT)) });
    await using client = await marion.connect(fake.connectOptions);
    const ended = await client.wait(child(ROOT, null));
    assert.deepEqual(ended, {
      kind: "root",
      agentId: ROOT,
      status: "Ok",
      exit: { code: 0, signal: null, description: "child exited" },
      passed: true,
    });
    assert.deepEqual(fake.of("node/get"), []);
  });

  test("an aborted node throws NodeAborted", async () => {
    await using fake = await FakeSupervisor.start({ "node/attach": attachThen(golden("event_aborted")) });
    await using client = await marion.connect(fake.connectOptions);
    await assert.rejects(client.wait(child()), marion.NodeAborted);
  });

  test("a wait whose signal fires leaves the node alone", async () => {
    await using fake = await FakeSupervisor.start({ "node/attach": attachThen() });
    await using client = await marion.connect(fake.connectOptions);
    await assert.rejects(client.wait(child(), { signal: AbortSignal.timeout(50) }), { name: "TimeoutError" });
    assert.deepEqual(fake.of("node/cancel"), []);
    assert.equal(client.state.state, "ready");
  });

  test("review spawns with review_of and waits", async () => {
    await using fake = await FakeSupervisor.start({
      "session/hello": helloNode,
      "agent/spawn": replying("spawn_ok"),
      "node/attach": attachThen(golden("event_exited_ok")),
      "node/get": contractOk,
    });
    await using client = await marion.connect(fake.nodeOptions);
    await client.review(CHILD, "reviewer", { model: "fake-model", timeoutSecs: 900 });
    // The SDK leaves out what is empty; the supervisor reads an absent list as an empty one.
    assert.deepEqual(fake.of("agent/spawn")[0]?.["params"], sentFields(golden("review_request"), true));
  });
});

describe("typed reports", () => {
  test("output sends the schema and types the data it reads back", async () => {
    const sent = golden("typed_spawn_request");
    await using fake = await FakeSupervisor.start({
      "session/hello": helloNode,
      "agent/spawn": replying("spawn_ok"),
      "node/attach": attachThen(golden("event_exited_ok")),
      "node/get": replying("typed_contract_ok"),
    });
    await using client = await marion.connect(fake.nodeOptions);
    const ended = await client.agent("impl", "plan the change as tasks", {
      model: "fake-model",
      writableScope: ["src/**"],
      verification: ["make test"],
      acceptanceCriteria: ["the tests pass"],
      timeoutSecs: 900,
      budgetUsd: 0.2,
      output: {
        type: "object",
        properties: {
          tasks: {
            type: "array",
            items: {
              type: "object",
              properties: { id: { type: "string" }, after: { type: "array", items: { type: "string" } } },
              required: ["id", "after"],
              additionalProperties: false,
            },
          },
        },
        required: ["tasks"],
      },
    });
    assert.deepEqual(fake.of("agent/spawn")[0]?.["params"], sentFields(sent));
    assert.ok(ended.kind === "contract");
    // `data` is typed from the schema: these lines compile only if it is.
    const tasks: { id: string; after: string[] }[] = ended.data?.tasks ?? [];
    assert.deepEqual(tasks, [
      { id: "a", after: [] },
      { id: "b", after: ["a"] },
    ]);
  });
});

describe("wait_any", () => {
  test("the first node to end is returned", async () => {
    await using fake = await FakeSupervisor.start({
      "node/attach": (session, request) => {
        session.send(answer("attach_ok_live", request));
        if (request["params"]["agent_id"] === OTHER) {
          // The second-attached node ends first, then the first one.
          session.send(golden("event_exited_other"), golden("event_exited_ok"));
        }
      },
      "node/get": contractOk,
    });
    await using client = await marion.connect(fake.connectOptions);
    const first = await client.waitAny([child(CHILD), child(OTHER)]);
    assert.equal(first.handle.agentId, OTHER);
    // Both have ended now; the one read first is still first.
    const again = await client.waitAny([child(CHILD), child(OTHER)]);
    assert.equal(again.handle.agentId, OTHER);
    // Each node is attached to once, however often it is waited on.
    assert.equal(fake.of("node/attach").length, 2);
  });

  test("waitAny stops at its signal when nothing ends", async () => {
    await using fake = await FakeSupervisor.start({ "node/attach": attachThen() });
    await using client = await marion.connect(fake.connectOptions);
    await assert.rejects(client.waitAny([child(CHILD), child(OTHER)], { signal: AbortSignal.timeout(50) }), {
      name: "TimeoutError",
    });
  });

  test("waitAny needs a handle", async () => {
    await using fake = await FakeSupervisor.start();
    await using client = await marion.connect(fake.connectOptions);
    await assert.rejects(client.waitAny([]), RangeError);
  });
});

describe("acting", () => {
  test("cancel and steer carry the node's caller", async () => {
    await using fake = await FakeSupervisor.start({
      "session/hello": helloNode,
      "node/cancel": replying("cancel_ok"),
      "node/steer": replying("steer_ok"),
    });
    await using client = await marion.connect(fake.nodeOptions);
    const delivery = await client.steer(child(), "also update the docs");
    const cancelled = await client.cancel(child());
    assert.deepEqual(delivery, { messageId: "m-1", queued: true, arrives: "at its next turn boundary", state: "Running" });
    assert.deepEqual(cancelled, [{ agentId: CHILD, forced: false }]);
    assert.deepEqual(fake.of("node/cancel")[0]?.["params"], golden("cancel_request")["params"]);
    assert.deepEqual(fake.of("node/steer")[0]?.["params"], golden("steer_request")["params"]);
  });

  test("error frames throw their kinds and keep the connection", async () => {
    await using fake = await FakeSupervisor.start({
      "node/cancel": replying("refused_not_below"),
      "node/get": replying("contract_not_found"),
    });
    await using client = await marion.connect(fake.connectOptions);
    const refused = await client.cancel(OTHER).then(() => assert.fail("cancelled"), (e: unknown) => e);
    const missing = await client.status(CHILD).then(() => assert.fail("found"), (e: unknown) => e);
    await assert.rejects(client.call("no/such-method" as "node/kill", { agent_id: CHILD }), marion.InvalidFrame);
    assert.equal(client.state.state, "ready");
    assert.ok(refused instanceof marion.Refused);
    assert.equal(refused.code, -32001);
    assert.equal(refused.subject, "agent_id");
    assert.ok(missing instanceof marion.NotFound);
    assert.equal(missing.kind, "NotFound");
  });

  test("a notification between request and answer reaches events, not the caller", async () => {
    await using fake = await FakeSupervisor.start({
      "tree/subscribe": replying("subscribe_ok"),
      "node/get": (session, request) => session.send(golden("event_node_added"), answer("status_ok", request)),
    });
    await using client = await marion.connect(fake.connectOptions);
    const stream = client.events();
    const pending = stream.next();
    await delay(50); // let the subscription be asked for
    const row = await client.status(CHILD);
    const event = await pending;
    await stream.return();
    assert.equal(row.agentId, CHILD);
    assert.equal(row.state, "Running");
    assert.ok(!event.done);
    assert.ok(marion.eventIs(event.value, "tree/node-added"));
    assert.equal(event.value.params.node.agent_id, CHILD);
  });

  test("list reads the tree on a connection of its own", async () => {
    await using fake = await FakeSupervisor.start({ "tree/subscribe": replying("subscribe_ok") });
    await using client = await marion.connect(fake.connectOptions);
    const nodes = await client.list();
    assert.deepEqual(
      nodes.map((n) => [n.agentId, n.state]),
      [
        [ROOT, "Running"],
        [CHILD, "Blocked"],
      ],
    );
    assert.equal(fake.of("session/hello").length, 2);
  });
});

const RUN = String(golden("run_open_ok")["result"]["run_id"]);

describe("runs", () => {
  test("a run block opens, spawns into and cancels the run", async () => {
    await using fake = await FakeSupervisor.start({
      "run/open": replying("run_open_ok"),
      "agent/spawn": replying("spawn_ok"),
      "run/get": replying("run_get_ok"),
      "run/cancel": replying("run_cancel_ok"),
    });
    await using client = await marion.connect(fake.connectOptions);
    let status: marion.RunStatus;
    {
      await using run = await client.run({ budgetUsd: 2, timeoutSecs: 3600, label: "fan-out" });
      assert.equal(run.runId, RUN);
      assert.deepEqual(fake.of("run/cancel"), [], "open while the block runs");
      await run.spawn("impl", "add a flag to the CLI", {
        model: "fake-model",
        writableScope: ["src/**"],
        verification: ["make test"],
        acceptanceCriteria: ["the tests pass"],
        timeoutSecs: 900,
        budgetUsd: 0.2,
        base: "integration",
      });
      status = await run.status();
    }
    assert.deepEqual(fake.of("run/open")[0]?.["params"], golden("run_open_request")["params"]);
    const expected = { ...sentFields(golden("run_spawn_request")), repo: fs.realpathSync(fake.dir) };
    assert.deepEqual(fake.of("agent/spawn")[0]?.["params"], expected);
    assert.deepEqual(fake.of("run/get")[0]?.["params"], golden("run_get_request")["params"]);
    assert.deepEqual(fake.of("run/cancel").map((r) => r["params"]), [golden("run_cancel_request")["params"]]);

    assert.deepEqual([status.runId, status.state, status.label], [RUN, "open", "fan-out"]);
    assert.deepEqual([status.budgetUsd, status.spentUsd], [2, 0.00154]);
    assert.equal(status.remainingUsd, 2 - 0.00154);
    assert.deepEqual(
      status.nodes.map((n) => [n.agentId, n.exitStatus]),
      [[CHILD, "Ok"]],
    );
    assert.deepEqual(
      status.nodes.map((n) => n.run),
      [RUN],
      "a member's row names its run",
    );
  });

  test("listRuns reads every run with its spend", async () => {
    await using fake = await FakeSupervisor.start({ "run/list": replying("run_list_ok") });
    await using client = await marion.connect(fake.connectOptions);
    const runs = await client.listRuns();
    assert.deepEqual(
      fake.of("run/list").map((r) => r["params"]),
      [golden("run_list_request")["params"]],
    );
    assert.deepEqual(
      runs.map((r) => [r.runId, r.state, r.label, r.budgetUsd, r.spentUsd, r.deadline, r.nodes]),
      [[RUN, "open", "fan-out", 2, 0.00154, "2026-09-21T14:13:20.000Z", 1]],
    );
    assert.equal(runs[0]?.remainingUsd, 2 - 0.00154);
  });

  test("listRuns reads a run without a budget, label or deadline", async () => {
    const bare = { run_id: RUN, state: "closed", spent_usd: 7, nodes: 0 };
    await using fake = await FakeSupervisor.start({
      "run/list": (session, request) => session.send({ ...answer("run_list_ok", request), result: { runs: [bare] } }),
    });
    await using client = await marion.connect(fake.connectOptions);
    const runs = await client.listRuns();
    assert.deepEqual(
      runs.map((r) => [r.state, r.label, r.budgetUsd, r.remainingUsd, r.deadline, r.spentUsd]),
      [["closed", null, null, null, null, 7]],
    );
  });

  test("a node row from an older supervisor has no run", async () => {
    await using fake = await FakeSupervisor.start({
      "run/get": (session, request) => {
        const reply = answer("run_get_ok", request);
        delete reply["result"]["nodes"][0]["run"];
        session.send(reply);
      },
    });
    await using client = await marion.connect(fake.connectOptions);
    const status = await client.runStatus(RUN);
    assert.deepEqual(
      status.nodes.map((n) => n.run),
      [null],
    );
  });

  test("a run block cancels its run when the block throws", async () => {
    await using fake = await FakeSupervisor.start({
      "run/open": replying("run_open_ok"),
      "run/cancel": replying("run_cancel_ok"),
    });
    await using client = await marion.connect(fake.connectOptions);
    await assert.rejects(async () => {
      await using _run = await client.run();
      throw new Error("the block failed");
    }, /the block failed/);
    assert.deepEqual(fake.of("run/open")[0]?.["params"], {});
    assert.deepEqual(fake.of("run/cancel").map((r) => r["params"]), [{ run_id: RUN }]);
  });

  test("a run that already ended leaves its block quietly", async () => {
    await using fake = await FakeSupervisor.start({
      "run/open": replying("run_open_ok"),
      "run/cancel": (session, request) => {
        const frame = answer("land_refused_unverified", request);
        frame["error"] = { ...frame["error"], message: "run is closed", data: { ...frame["error"]["data"], subject: "run_id" } };
        session.send(frame);
      },
    });
    await using client = await marion.connect(fake.connectOptions);
    {
      await using _run = await client.run();
    }
    assert.equal(fake.of("run/cancel").length, 1);
  });

  test("a forced run cancel says so", async () => {
    await using fake = await FakeSupervisor.start({ "run/cancel": replying("run_cancel_ok") });
    await using client = await marion.connect(fake.connectOptions);
    assert.deepEqual(await client.cancelRun(RUN, { force: true }), [{ agentId: OTHER, forced: false }]);
    assert.deepEqual(fake.of("run/cancel")[0]?.["params"], { run_id: RUN, force: true });
  });

  test("a review in a run names the run", async () => {
    await using fake = await FakeSupervisor.start({
      "run/open": replying("run_open_ok"),
      "agent/spawn": replying("spawn_ok"),
      "node/attach": attachThen(golden("event_exited_ok")),
      "node/get": contractOk,
      "run/cancel": replying("run_cancel_ok"),
    });
    await using client = await marion.connect(fake.connectOptions);
    {
      await using run = await client.run();
      await run.review(CHILD, "reviewer");
    }
    const params = fake.of("agent/spawn")[0]?.["params"];
    assert.equal(params["review_of"], CHILD);
    assert.equal(params["run"], RUN);
  });
});

describe("landing", () => {
  test("land sends the node, the branch and the mode", async () => {
    await using fake = await FakeSupervisor.start({ "node/land": replying("land_ok") });
    await using client = await marion.connect(fake.connectOptions);
    const landed = await client.land(child(), "integration");
    assert.deepEqual(fake.of("node/land")[0]?.["params"], golden("land_request")["params"]);
    assert.deepEqual(landed, {
      agentId: CHILD,
      branch: `marion/${TASK}`,
      commit: "1".repeat(40),
      onto: "integration",
      mode: "ff",
      landed: true,
      note: "fast-forwarded integration to 111111111111",
    });
  });

  test("a node that did not pass is refused landing", async () => {
    await using fake = await FakeSupervisor.start({ "node/land": replying("land_refused_unverified") });
    await using client = await marion.connect(fake.connectOptions);
    const refused = await client.land(CHILD, "integration", { mode: "branch" }).then(
      () => assert.fail("landed"),
      (e: unknown) => e,
    );
    assert.ok(refused instanceof marion.Refused);
    assert.equal(refused.subject, "agent_id");
    assert.match(refused.message, /did not pass its verification/);
    assert.equal(fake.of("node/land")[0]?.["params"]["mode"], "branch");
  });
});

describe("states", () => {
  test("a launch that failed reads as its own final state with its reason", () => {
    const node = nodeStatusFromWire({
      agent_id: "c",
      agent_type: "coder",
      harness: "codex",
      depth: 1,
      state: "LaunchFailed",
      reap_state: "Live",
      attention: "codex: no mapping for marion tool `read`",
    } as Parameters<typeof nodeStatusFromWire>[0]);
    assert.deepEqual([node.state, node.exitStatus], ["LaunchFailed", null]);
    assert.equal(node.attention, "codex: no mapping for marion tool `read`");
  });
});

describe("a supervisor too old", () => {
  test("one without a method is too old for it", async () => {
    await using fake = await FakeSupervisor.start({ "run/open": replying("old_supervisor_unknown_method") });
    await using client = await marion.connect(fake.connectOptions);
    const error = await client.run().then(() => assert.fail("opened"), (e: unknown) => e);
    assert.equal(client.state.state, "ready");
    assert.ok(error instanceof marion.SupervisorTooOld);
    assert.ok(error instanceof marion.Unsupported);
    assert.equal(error.feature, "run/frobnicate");
    assert.ok(error.message.startsWith("supervisor too old for run/frobnicate"));
  });

  test("one refusing a param by name is too old for it", async () => {
    await using fake = await FakeSupervisor.start({ "agent/spawn": replying("old_supervisor_unknown_param") });
    await using client = await marion.connect(fake.connectOptions);
    const error = await client.spawn("impl", "do it", { base: "main" }).then(
      () => assert.fail("spawned"),
      (e: unknown) => e,
    );
    assert.ok(error instanceof marion.SupervisorTooOld);
    assert.equal(error.feature, "`future_param` on agent/spawn");
    assert.equal(error.code, -32602);
    assert.match(error.message, /supervisor too old for `future_param` on agent\/spawn/);
  });

  test("other framing errors are not mistaken for age", () => {
    for (const error of [
      { code: -32602, message: "agent/spawn: missing field `prompt`" },
      { code: -32601, message: "the fake has no a/b" },
      { code: -32700, message: "not JSON" },
    ]) {
      assert.equal(errorFromWire(error).constructor, marion.InvalidFrame, error.message);
    }
  });
});

describe("a dropped connection", () => {
  test("fails the wait and every later call", async () => {
    await using fake = await FakeSupervisor.start({
      "node/attach": (session, request) => {
        session.send(answer("attach_ok_live", request));
        setTimeout(() => session.drop(), 10);
      },
    });
    await using client = await marion.connect(fake.connectOptions);
    await assert.rejects(client.wait(child(), { signal: AbortSignal.timeout(2000) }), marion.ConnectionLost);
    assert.equal(client.state.state, "closed");
    await assert.rejects(client.status(CHILD), marion.ConnectionLost);
  });

  test("ends an events stream", async () => {
    await using fake = await FakeSupervisor.start({
      "tree/subscribe": (session: Session, request: Frame) => {
        session.send(answer("subscribe_ok", request), golden("event_state_exited"));
        setTimeout(() => session.drop(), 10);
      },
    });
    await using client = await marion.connect(fake.connectOptions);
    const seen: string[] = [];
    for await (const event of client.events()) seen.push(event.method);
    assert.deepEqual(seen, ["node/state"]);
  });
});

describe("framing", () => {
  function pipe(): { wire: Wire; toClient: PassThrough; sent: Frame[]; closed: string[] } {
    const toClient = new PassThrough();
    const sent: Frame[] = [];
    const closed: string[] = [];
    // Writes from the wire land in `sent`; reads come from `toClient`.
    const duplex = Object.assign(toClient, {
      write: (data: string, cb?: (e?: Error | null) => void) => {
        sent.push(JSON.parse(data) as Frame);
        cb?.(null);
        return true;
      },
    });
    return { wire: new Wire(duplex, () => undefined, (why) => closed.push(why)), toClient, sent, closed };
  }

  test("a line that is not JSON closes the connection", async () => {
    const { wire, toClient, closed } = pipe();
    const call = wire.call("node/get", { agent_id: CHILD });
    toClient.push("{not json\n");
    await assert.rejects(call, marion.ConnectionLost);
    assert.equal(wire.state.state, "closed");
    assert.equal(closed.length, 1);
    await wire.close();
  });

  test("responses are matched by id, not by order, across split chunks", async () => {
    const { wire, toClient, sent } = pipe();
    const first = wire.call("a/b", {});
    const second = wire.call("a/b", {});
    const ids = sent.map((f) => f["id"]);
    assert.equal(new Set(ids).size, 2);
    const both = JSON.stringify({ jsonrpc: "2.0", id: ids[1], result: "second" }) + "\n" +
      JSON.stringify({ jsonrpc: "2.0", id: ids[0], result: "first" }) + "\n";
    toClient.push(both.slice(0, 17));
    toClient.push(both.slice(17));
    assert.equal(await first, "first");
    assert.equal(await second, "second");
    await wire.close();
  });
});

describe("secrets", () => {
  test("the key and token never appear when an identity is printed", () => {
    for (const identity of [new Identity(null, FAKE_OPERATOR_KEY), new Identity(ROOT, FAKE_NODE_TOKEN)]) {
      for (const text of [String(identity), inspect(identity), JSON.stringify(identity), JSON.stringify({ identity })]) {
        assert.ok(!text.includes(FAKE_OPERATOR_KEY), text);
        assert.ok(!text.includes(FAKE_NODE_TOKEN), text);
      }
    }
  });

  test("a connected client does not print its key", async () => {
    await using fake = await FakeSupervisor.start();
    await using client = await marion.connect(fake.connectOptions);
    const text = inspect(client, { depth: 10, showHidden: true });
    assert.ok(!text.includes(FAKE_OPERATOR_KEY), text);
  });
});

describe("no supervisor", () => {
  // `connect()` starts no supervisor; with none serving, it names the command that does.
  test("no socket names the command that starts a supervisor", async () => {
    await using fake = new FakeSupervisor(); // Never started: its key is written, nothing listens.
    const repo = fs.realpathSync(fake.dir);
    await assert.rejects(marion.connect(fake.connectOptions), (e: Error) => {
      assert.ok(e instanceof marion.NotFound, String(e));
      assert.match(e.message, /no supervisor is serving/);
      assert.ok(e.message.includes(`\`marion runs list --repo ${repo} --state-dir ${fake.state}\``), e.message);
      return true;
    });
  });

  test("no operator key names the command too", async () => {
    await using fake = new FakeSupervisor();
    fs.rmSync(`${fake.state}/operator.key`);
    await assert.rejects(marion.connect(fake.connectOptions), (e: Error) => {
      assert.ok(e instanceof marion.NotFound, String(e));
      assert.match(e.message, /no supervisor has started/);
      assert.match(e.message, /marion runs list --repo/);
      return true;
    });
  });

  test("a path is quoted as one shell word only where it needs to be", () => {
    assert.equal(paths.shellQuote("/tmp/a-b_c.d"), "/tmp/a-b_c.d");
    assert.equal(paths.shellQuote("/tmp/a b"), "'/tmp/a b'");
    assert.equal(paths.shellQuote("it's"), `'it'"'"'s'`);
    assert.equal(paths.shellQuote(""), "''");
  });
});

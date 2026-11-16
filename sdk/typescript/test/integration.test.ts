// The SDK against a real `marion-supervisor`, with a stand-in `codex` on its PATH.
//
// No model is reached and no real harness runs. The bed is the Python SDK's
// (sdk/python/tests/test_integration.py): the supervisor is started the way the Rust bed starts
// one, and the only `codex` it can find is the same app-server stand-in, whose every turn runs a
// shell hook with the turn's text as `$1`. The root's hook runs a small driver that uses this SDK
// from inside the node, as a node.
//
// Skipped unless a built supervisor is found: MARION_SUPERVISOR_BIN, else
// target/debug/marion-supervisor at the workspace root (`cargo build -p marion-supervisor`).

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { describe, test } from "node:test";

import * as marion from "../src/index.ts";
import * as paths from "../src/paths.ts";

const WORKSPACE = path.resolve(import.meta.dirname, "..", "..", "..");
const SDK_INDEX = path.resolve(import.meta.dirname, "..", "src", "index.ts");
const ROOT_MARK = "SDK-IT-ROOT-41d9";
const CHILD_MARK = "SDK-IT-CHILD-41d9";
// A node whose turn writes the file its task names and then reports to marion.
const FANOUT_MARK = "SDK-IT-FANOUT-REPORT-41d9";

function supervisorBinary(): string | undefined {
  const named = process.env["MARION_SUPERVISOR_BIN"];
  const candidate = named !== undefined && named !== "" ? named : path.join(WORKSPACE, "target", "debug", "marion-supervisor");
  try {
    fs.accessSync(candidate, fs.constants.X_OK);
    return fs.statSync(candidate).isFile() ? candidate : undefined;
  } catch {
    return undefined;
  }
}

function onPath(program: string): boolean {
  try {
    execFileSync("/bin/sh", ["-c", `command -v ${program}`], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

function skipReason(): string | false {
  if (supervisorBinary() === undefined) {
    return "no built marion-supervisor: run `cargo build -p marion-supervisor` or set MARION_SUPERVISOR_BIN";
  }
  if (!onPath("git")) return "git is needed for the fixture repository";
  if (!onPath("python3")) return "python3 is needed for the stand-in codex";
  for (const d of ["/usr/bin", "/bin"]) {
    if (fs.existsSync(path.join(d, "codex"))) return `${d} holds a codex, so this bed could launch a real harness`;
  }
  return false;
}

// The app-server minimum, as sdk/python/tests/test_integration.py writes it.
const SHIM = String.raw`#!/usr/bin/env python3
import json, os, subprocess, sys
hook = os.path.abspath(__file__) + "-hook.sh"
if sys.argv[1:2] != ["app-server"]:
    os.execv("/bin/sh", ["/bin/sh", hook] + sys.argv[1:])
def out(o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
thread = "shim-thread-%d" % os.getpid()
turn = 0

def bridge_reports(text):
    import re
    conf = open(os.path.join(os.environ["CODEX_HOME"], "config.toml")).read()
    section = conf[conf.index("[mcp_servers.marion]"):]
    command = re.search(r'command = "([^"]+)"', section).group(1)
    args = json.loads(re.search(r"args = (\[[^\]]*\])", section).group(1))
    env = dict(os.environ, **dict(re.findall(r'(MARION_[A-Z_]+) = "([^"]*)"', section)))
    calls = [{"narrative": "typed first try", "data": {"tasks": "a"}}]
    if "TYPED-OK" in text:
        calls.append({"narrative": "typed second try", "data": {"tasks": ["a", "b"]}})
    proc = subprocess.Popen([command] + args, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    def rpc(i, method, params):
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}) + "\n")
        proc.stdin.flush()
        while True:
            reply = json.loads(proc.stdout.readline())
            if reply.get("id") == i:
                return reply
    rpc(1, "initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "shim", "version": "0"}})
    proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
    tools = rpc(2, "tools/list", {})["result"]["tools"]
    answers = [rpc(3 + n, "tools/call", {"name": "report", "arguments": c})["result"] for n, c in enumerate(calls)]
    proc.stdin.close()
    proc.wait()
    seen = {"report": next(t for t in tools if t["name"] == "report"), "answers": answers, "text": text}
    open(re.search(r"out=([^\s:]+)", text).group(1), "w").write(json.dumps(seen))
    return calls
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    meth = m.get("method"); i = m.get("id")
    if meth == "initialize":
        out({"id": i, "result": {"userAgent": "codex-shim"}})
    elif meth in ("thread/start", "thread/resume"):
        thread = m.get("params", {}).get("threadId", thread)
        out({"id": i, "result": {"thread": {"id": thread}}})
        out({"method": "mcpServer/startupStatus/updated", "params": {"threadId": thread, "name": "marion", "status": "ready", "error": None}})
    elif meth == "turn/start":
        turn += 1; u = "shim-turn-%d" % turn
        text = "".join(p.get("text", "") for p in m.get("params", {}).get("input", []))
        out({"id": i, "result": {"turn": {"id": u, "status": "inProgress"}}})
        out({"method": "turn/started", "params": {"threadId": thread, "turn": {"id": u}}})
        failed = subprocess.run(["/bin/sh", hook, text], stdout=subprocess.DEVNULL).returncode != 0
        if not failed and "REPORT-41d9" in text:
            out({"method": "item/completed", "params": {"threadId": thread, "turnId": u, "item": {"type": "mcpToolCall", "id": "r-%d" % turn, "server": "marion", "tool": "report", "status": "completed", "arguments": {"narrative": "did the work"}}}})
        if not failed and "TYPED-41d9" in text:
            for n, arguments in enumerate(bridge_reports(text)):
                out({"method": "item/completed", "params": {"threadId": thread, "turnId": u, "item": {"type": "mcpToolCall", "id": "t-%d-%d" % (turn, n), "server": "marion", "tool": "report", "status": "completed", "arguments": arguments}}})
        out({"method": "turn/completed", "params": {"threadId": thread, "turn": {"id": u, "status": "failed" if failed else "completed", "items": [], "error": {"message": "the hook failed"} if failed else None}}})
    elif meth == "turn/interrupt":
        out({"id": i, "result": {}})
    elif i is not None and meth is not None:
        out({"id": i, "error": {"code": -32601, "message": "the shim does not serve " + meth}})
`;

// This SDK, used from inside the root node, as that node.
const DRIVER = `
import * as fs from "node:fs";
import * as path from "node:path";
import { connect } from ${JSON.stringify(SDK_INDEX)};

const [state, repo, out] = process.argv.slice(2);

// The node's id and token file: from the environment when the harness passes them on, else from
// the declaration marion wrote for this node. codex's app-server passes them only to marion's MCP
// bridge, so its shell reads the declaration, as the Rust beds do.
function identity() {
  if (process.env.MARION_AGENT_ID && process.env.MARION_NODE_TOKEN_FILE) return {};
  const text = fs.readFileSync(path.join(process.env.CODEX_HOME, "config.toml"), "utf8");
  const value = (key) => new RegExp(key + ' = "([^"]+)"').exec(text)[1];
  return { agentId: value("MARION_AGENT_ID"), tokenFile: value("MARION_NODE_TOKEN_FILE") };
}

await using m = await connect({ repo, stateDir: state, ...identity() });
const child = await m.spawn("codex-impl", "${CHILD_MARK}: write src/child.txt", {
  writableScope: ["src/**"], verification: ["test -f src/child.txt"], timeoutSecs: 90,
});
const contract = await m.wait(child, { signal: AbortSignal.timeout(120_000) });
fs.writeFileSync(out, JSON.stringify({
  principal: m.state.state === "ready" ? m.state.principal : null,
  agent_id: child.agentId,
  kind: contract.kind,
  contract_agent_id: contract.agentId,
  branch: contract.branch,
  changed_paths: contract.changedPaths,
  passed: contract.passed,
  status: contract.status,
  verification: contract.verification.map((v) => v.passed),
}));
`;

/** A fixture repository, a state directory, the stand-in on PATH, and a supervisor serving them. */
class Bed implements AsyncDisposable {
  readonly dir = fs.realpathSync(fs.mkdtempSync("/tmp/mn-it-"));
  readonly repo = path.join(this.dir, "repo");
  readonly state = path.join(this.dir, "state");
  readonly out = path.join(this.dir, "driver.json");
  #supervisor: ChildProcess | undefined;

  async start(): Promise<this> {
    fs.mkdirSync(path.join(this.repo, "src"), { recursive: true });
    fs.writeFileSync(path.join(this.repo, "src", "lib.txt"), "fixture\n");
    execFileSync("git", ["init", "-q", this.repo]);
    this.git("add", ".");
    this.git("commit", "-qm", "fixture");
    fs.mkdirSync(this.state, { mode: 0o700 });
    const bin = path.join(this.dir, "bin");
    fs.mkdirSync(bin);
    fs.writeFileSync(path.join(bin, "codex"), SHIM, { mode: 0o755 });
    const driver = path.join(this.dir, "driver.mts");
    fs.writeFileSync(driver, DRIVER);
    const q = (s: string): string => `'${s}'`;
    fs.writeFileSync(
      path.join(bin, "codex-hook.sh"),
      [
        `case "$1" in --version) echo "codex-cli 0.146.0-marion-shim"; exit 0 ;; esac`,
        `case "$*" in`,
        `  *${FANOUT_MARK}*) f=$(printf '%s' "$1" | sed -n 's|.*write \\(src/[a-z]*\\.txt\\).*|\\1|p')`,
        `      echo "$f" > "$f" ;;`,
        `  *${CHILD_MARK}*) echo child > src/child.txt ;;`,
        `  *${ROOT_MARK}*) ${q(process.execPath)} ${q(driver)} ${q(this.state)} "$PWD" ${q(this.out)} 2> ${q(path.join(this.dir, "driver.err"))} ;;`,
        `esac`,
        ``,
      ].join("\n"),
    );
    const root = paths.projectRoot(this.repo);
    this.#supervisor = spawn(supervisorBinary()!, [
      "serve", "--state-dir", this.state, "--project-root", root, "--idle-grace-ms", "600000",
      "--auth", "canned",
      // Nothing reaches it: every harness invocation is the stand-in.
      "--base-url", "http://127.0.0.1:8099/v1", "--detached",
    ], {
      env: { PATH: `${bin}:/usr/bin:/bin`, HOME: this.dir, MARION_SANDBOX: "off" },
      stdio: ["ignore", "ignore", "inherit"],
    });
    const socket = paths.socketPath(this.state, root, paths.ownUid()).path;
    const deadline = Date.now() + 60_000;
    // The socket can appear a moment before the operator key does.
    while (!(fs.existsSync(socket) && fs.existsSync(path.join(this.state, "operator.key")))) {
      if (this.#supervisor.exitCode !== null || Date.now() > deadline) {
        throw new Error(`the supervisor never bound ${socket}`);
      }
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    return this;
  }

  git(...args: string[]): string {
    return execFileSync("git", ["-C", this.repo, "-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], {
      encoding: "utf8",
    }).trim();
  }

  connect(): Promise<marion.Client> {
    return marion.connect({ repo: this.repo, stateDir: this.state });
  }

  async [Symbol.asyncDispose](): Promise<void> {
    const s = this.#supervisor;
    if (s !== undefined && s.exitCode === null && s.signalCode === null) {
      const exited = new Promise((resolve) => s.once("exit", resolve));
      s.kill("SIGTERM");
      const timer = setTimeout(() => s.kill("SIGKILL"), 10_000);
      await exited;
      clearTimeout(timer);
    }
    fs.rmSync(this.dir, { recursive: true, force: true });
  }
}

const minutes = (n: number): AbortSignal => AbortSignal.timeout(n * 60_000);

describe("against a real supervisor", { skip: skipReason(), timeout: 10 * 60_000 }, () => {
  test("an operator root drives a contracted child through the sdk, as a node", async () => {
    await using bed = await new Bed().start();
    await using m = await bed.connect();
    assert.equal(m.state.state, "ready");
    const root = await m.spawn("codex", `${ROOT_MARK}: run the driver`, { timeoutSecs: 150, isolation: "shared-cwd" });
    const ended = await m.wait(root, { signal: minutes(3) });
    assert.equal(ended.kind, "root");
    const rows = await m.list();

    const err = path.join(bed.dir, "driver.err");
    const detail = fs.existsSync(err) ? fs.readFileSync(err, "utf8") : "";
    assert.ok(fs.existsSync(bed.out), `the driver wrote nothing; its stderr: ${detail}`);
    const seen = JSON.parse(fs.readFileSync(bed.out, "utf8")) as Record<string, unknown>;
    assert.deepEqual(seen["principal"], { kind: "node", agentId: root.agentId });
    assert.equal(seen["kind"], "contract");
    assert.equal(seen["contract_agent_id"], seen["agent_id"]);
    assert.ok(seen["branch"], "a worktree child's contract names its branch");
    assert.ok((seen["changed_paths"] as string[]).includes("src/child.txt"));
    // The stand-in never calls marion's report tool, so marion records the child as Unreported,
    // and the SDK does not call that a pass; the verification still ran and passed.
    assert.equal(seen["status"], "Unreported", JSON.stringify(seen));
    assert.equal(seen["passed"], false);
    assert.deepEqual(seen["verification"], [true]);
    assert.ok(ended.passed);
    const byId = new Map(rows.map((r) => [r.agentId, r]));
    const childRow = byId.get(String(seen["agent_id"]));
    assert.equal(childRow?.parentId, ended.agentId);
    assert.equal(childRow?.depth, (byId.get(ended.agentId)?.depth ?? -2) + 1);
  });

  test("a typed report is refused until its data matches, and is read back typed", async () => {
    await using bed = await new Bed().start();
    await using m = await bed.connect();
    const seenAt = path.join(bed.dir, "bridge.json");
    const ended = await m.agent("codex", `TYPED-41d9 TYPED-OK out=${seenAt}: plan it`, {
      timeoutSecs: 90,
      signal: minutes(2),
      output: {
        type: "object",
        title: "Plan",
        properties: { tasks: { type: "array", items: { type: "string" } }, note: { type: ["string", "null"] } },
        required: ["tasks"],
        additionalProperties: false,
      },
    });
    assert.ok(ended.kind === "contract");
    const seen = JSON.parse(fs.readFileSync(seenAt, "utf8")) as {
      report: { inputSchema: { required: string[]; properties: { data: { title: string } } } };
      answers: { content: { text: string }[] }[];
      text: string;
    };
    assert.ok(seen.report.inputSchema.required.includes("data"));
    assert.equal(seen.report.inputSchema.properties.data.title, "Plan");
    assert.ok(seen.text.includes('"title":"Plan"'), "the child is shown the schema");
    assert.match(seen.answers[0]?.content[0]?.text ?? "", /report NOT recorded/);
    assert.match(seen.answers[0]?.content[0]?.text ?? "", /\/tasks: expected array, found string/);
    assert.equal(seen.answers[1]?.content[0]?.text, "report recorded");
    assert.equal(ended.status, "Ok", JSON.stringify(ended.raw));
    assert.equal(ended.narrative, "typed second try");
    const tasks: string[] | undefined = ended.data?.tasks;
    assert.deepEqual(tasks, ["a", "b"]);
  });

  test("a schema marion cannot check is refused at the spawn", async () => {
    await using bed = await new Bed().start();
    await using m = await bed.connect();
    const unchecked = { type: "string", pattern: "^a" } as unknown as marion.ReportSchema;
    const error = await m.spawn("codex", "never runs", { output: unchecked }).then(
      () => assert.fail("spawned"),
      (e: unknown) => e,
    );
    assert.ok(error instanceof marion.Refused);
    assert.equal(error.subject, "report_schema");
    assert.match(error.message, /`pattern`/);
  });

  test("a run fans out in dependency order and lands onto an integration branch", async () => {
    // Level one cuts `a` from the integration branch and lands it; level two cuts `b` and `c`
    // from the integration branch as `a` left it, so both see `a`'s work. The first of them to
    // end lands; the second is refused, since landing it now would need a merge.
    await using bed = await new Bed().start();
    bed.git("branch", "integration");
    const start = bed.git("rev-parse", "integration");
    const task = (name: string): string => `${FANOUT_MARK}: write src/${name}.txt`;

    await using m = await bed.connect();
    let runId: string;
    let status: marion.RunStatus;
    let a: marion.Contract;
    let first: marion.Contract;
    let second: marion.Contract;
    let landedA: marion.Landed;
    let refused: unknown;
    {
      await using fan = await m.run({ budgetTokens: 1_000_000, timeoutSecs: 300, label: "sdk-it" });
      runId = fan.runId;
      const ended = await fan.agent("codex", task("a"), {
        base: "integration",
        verification: ["test -f src/a.txt"],
        timeoutSecs: 90,
        signal: minutes(2),
      });
      assert.ok(ended.kind === "contract");
      a = ended;
      assert.ok(a.passed, JSON.stringify({ ...a.raw.completion, diff: null }).slice(0, 3000));
      landedA = await fan.land(a, "integration");
      const levelTwo = [];
      for (const n of ["b", "c"]) {
        levelTwo.push(
          await fan.spawn("codex", task(n), {
            base: "integration",
            verification: ["test -f src/a.txt", `test -f src/${n}.txt`],
            timeoutSecs: 90,
          }),
        );
      }
      const done = await fan.waitAny(levelTwo, { signal: minutes(2) });
      const other = levelTwo.find((h) => h !== done.handle)!;
      const endedSecond = await fan.wait(other, { signal: minutes(2) });
      assert.ok(done.ended.kind === "contract" && endedSecond.kind === "contract");
      first = done.ended;
      second = endedSecond;
      await fan.land(first, "integration");
      refused = await fan.land(second, "integration").then(() => assert.fail("landed"), (e: unknown) => e);
      await assert.rejects(m.land(a, "integration-that-is-not-there"), marion.Refused);
      status = await fan.status();
    }
    const closed = await m.runStatus(runId);
    const listed = (await m.listRuns()).filter((r) => r.runId === runId);

    for (const contract of [a, first, second]) {
      assert.ok(contract.passed, JSON.stringify(contract.raw.completion?.status));
      assert.equal(contract.baseRef, "integration");
    }
    assert.equal(a.baseCommit, start, "level one is cut from the integration branch");
    assert.equal(first.baseCommit, a.commit, "level two is cut from it after the land");
    assert.equal(second.baseCommit, a.commit);
    assert.ok(landedA.landed);
    assert.deepEqual([landedA.onto, landedA.commit], ["integration", a.commit]);
    assert.equal(bed.git("rev-parse", "integration"), first.commit);
    assert.ok(refused instanceof marion.Refused);
    assert.match(refused.message, /never makes/);
    const landedFiles = bed.git("ls-tree", "-r", "--name-only", "integration", "src").split("\n");
    assert.equal(landedFiles.length, 3, landedFiles.join(" ")); // lib, a and one of b or c
    assert.ok(landedFiles.includes("src/a.txt"));
    assert.equal(status.state, "open");
    assert.equal(status.budgetTokens, 1_000_000);
    assert.deepEqual(new Set(status.nodes.map((n) => n.agentId)), new Set([a.agentId, first.agentId, second.agentId]));
    assert.ok(status.nodes.every((n) => n.run === runId), "each member's row names its run");
    assert.equal(closed.state, "closed", "leaving the block closes the run");
    assert.deepEqual(
      listed.map((r) => [r.state, r.label, r.budgetTokens, r.spentTokens, r.nodes]),
      [["closed", "sdk-it", 1_000_000, closed.spentTokens, closed.nodes.length]],
      "run/list reads the run as run/get does",
    );
    assert.equal(bed.git("rev-parse", "HEAD"), start, "the operator's checkout is untouched");
  });
});

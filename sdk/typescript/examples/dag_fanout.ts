/**
 * A dependency-ordered fan-out onto an integration branch, inside one run's budget and clock.
 *
 * A read-only agent plans the work as tasks with dependencies, returned as a typed report. Each
 * task whose dependencies have all landed is spawned as a writable child cut from the integration
 * branch, so it starts from its dependencies' work. As each one ends it is reviewed, then
 * fast-forwarded onto the integration branch. Siblings cut from the same tip diverge, so only the
 * first of them to land can fast-forward; the others are cut again from the new tip (marion never
 * makes a merge commit). The integration branch is all that is left to merge; the script prints
 * it and every node's branch.
 *
 * Run it as the operator (from your terminal) in a repository where marion's supervisor is
 * running: opening a run and landing are the operator's. Leaving the `run` block cancels anything
 * still running in it.
 *
 *     node examples/dag_fanout.ts "Add a /health endpoint with its tests."
 */

import { execFileSync } from "node:child_process";

import { Refused, connect, reportSchema } from "../src/index.ts";
import type { Handle, ReportData } from "../src/index.ts";

const INTEGRATION = "marion-integration";

const plan = reportSchema({
  type: "object",
  title: "Plan",
  properties: {
    tasks: {
      type: "array",
      items: {
        type: "object",
        properties: {
          id: { type: "string" },
          task: { type: "string" },
          after: { type: "array", items: { type: "string" } },
          scope: { type: "array", items: { type: "string" } },
          verify: { type: "array", items: { type: "string" } },
        },
        required: ["id", "task", "after", "scope", "verify"],
        additionalProperties: false,
      },
    },
  },
  required: ["tasks"],
  additionalProperties: false,
});
type Task = ReportData<typeof plan>["tasks"][number];

const prompt = (goal: string): string => `Plan this change as independent tasks: ${goal}
Give each task a short id, what to do, the ids of the tasks it builds on, the globs it may write and
the shell checks that show it is done.`;

/** The planner's tasks by id. The supervisor already checked their shape against the schema; what
 * a schema cannot say is that every dependency names a task of the plan. */
function byId(tasks: Task[]): Map<string, Task> {
  const found = new Map(tasks.map((t) => [t.id, t]));
  for (const t of found.values()) {
    const missing = t.after.filter((d) => !found.has(d));
    if (missing.length > 0) throw new Error(`task ${t.id} depends on unknown tasks ${missing.join(", ")}`);
  }
  return found;
}

async function main(goal: string): Promise<void> {
  await using m = await connect();
  // Cut only once connected, so a failed connect leaves no branch behind.
  const head = execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  execFileSync("git", ["branch", INTEGRATION, head]);
  const landed = new Map<string, string>();
  let spent: number;
  {
    await using run = await m.run({ budgetUsd: 20, timeoutSecs: 3600, label: "dag fan-out" });
    const planned = await run.agent("claude-orchestrator", prompt(goal), { output: plan });
    if (planned.kind !== "contract" || !planned.passed || planned.data === null) {
      throw new Error(`the planner did not pass: ${planned.status}`);
    }
    const tasks = byId(planned.data.tasks);
    const running = new Map<string, Handle>();

    const start = async (id: string): Promise<void> => {
      const t = tasks.get(id)!;
      running.set(
        id,
        await run.spawn("codex", t.task, {
          base: INTEGRATION,
          ...(t.scope.length > 0 ? { writableScope: t.scope } : {}),
          ...(t.verify.length > 0 ? { verification: t.verify } : {}),
        }),
      );
    };

    while (landed.size < tasks.size) {
      for (const [id, t] of tasks) {
        if (!landed.has(id) && !running.has(id) && t.after.every((d) => landed.has(d))) await start(id);
      }
      if (running.size === 0) {
        const stuck = [...tasks.keys()].filter((id) => !landed.has(id));
        throw new Error(`tasks ${stuck.join(", ")} can never start`);
      }
      const { handle, ended } = await run.waitAny([...running.values()]);
      const id = [...running].find(([, h]) => h === handle)![0];
      running.delete(id);
      if (ended.kind !== "contract" || !ended.passed) throw new Error(`task ${id} did not pass: ${ended.status}`);
      const review = await run.review(ended, "claude-orchestrator");
      console.log(`review of ${id}:`, review.kind === "contract" ? review.findings : null);
      try {
        await run.land(ended, INTEGRATION);
        landed.set(id, ended.branch ?? "");
      } catch (e) {
        if (!(e instanceof Refused)) throw e;
        // A sibling landed first: cut this task again from the new tip.
        console.log(`re-cutting ${id}: ${e.message}`);
        await start(id);
      }
    }
    spent = (await run.status()).spentUsd;
  }
  console.log(`${INTEGRATION} holds every task (\$${spent.toFixed(2)} spent); merge it when ready.`);
  for (const [id, branch] of landed) console.log(`  ${id}: ${branch}`);
}

await main(process.argv.slice(2).join(" ") || "Add a /health endpoint with its tests.");

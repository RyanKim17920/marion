"""A dependency-ordered fan-out onto an integration branch, inside one run's budget and clock.

A read-only agent plans the work as tasks with dependencies. Each task whose dependencies have all
landed is spawned as a writable child cut from the integration branch, so it starts from its
dependencies' work. As each one ends it is reviewed, then fast-forwarded onto the integration
branch. Siblings cut from the same tip diverge, so only the first of them to land can
fast-forward; the others are cut again from the new tip (marion never makes a merge commit).
The integration branch is all that is left to merge; the script prints it and every node's branch.

Run it as the operator (from your terminal) in a repository where marion's supervisor is running:
opening a run and landing are the operator's. Leaving the `run` block cancels anything still
running in it.
"""

import asyncio
import json
import subprocess
import sys

import marion

INTEGRATION = "marion-integration"
PLAN = """Plan this change as independent tasks: {goal}
Reply with only a JSON object, no prose: {{"tasks": [{{"id": "short-id", "task": "what to do",
"after": ["ids it builds on"], "scope": ["globs it may write"], "verify": ["shell checks"]}}]}}"""


def parse_plan(narrative: str) -> dict:
    """The planner's tasks. STOPGAP: marion has no schema-validated report yet, so this reads the
    planner's free-text narrative as JSON and checks its shape by hand."""
    text = narrative[narrative.find("{") : narrative.rfind("}") + 1]
    tasks = {t["id"]: t for t in json.loads(text)["tasks"]}
    for t in tasks.values():
        missing = set(t.get("after", [])) - set(tasks)
        if missing:
            raise ValueError(f"task {t['id']} depends on unknown tasks {sorted(missing)}")
    return tasks


async def main(goal: str) -> None:
    head = subprocess.run(["git", "rev-parse", "HEAD"], check=True, capture_output=True, text=True)
    subprocess.run(["git", "branch", INTEGRATION, head.stdout.strip()], check=True)
    async with marion.connect() as m:
        async with m.run(budget_tokens=2_000_000, timeout_secs=3600, label="dag fan-out") as run:
            plan = await run.agent("claude-orchestrator", PLAN.format(goal=goal))
            assert isinstance(plan, marion.Contract) and plan.passed, plan
            tasks = parse_plan(plan.narrative or "")
            landed: dict[str, str] = {}
            running: dict[str, marion.Handle] = {}

            async def start(tid: str) -> None:
                t = tasks[tid]
                running[tid] = await run.spawn(
                    "codex", t["task"], base=INTEGRATION,
                    writable_scope=t.get("scope") or None, verification=t.get("verify") or None,
                )

            while len(landed) < len(tasks):
                for tid, t in tasks.items():
                    if tid not in landed and tid not in running and set(t.get("after", [])) <= set(landed):
                        await start(tid)
                if not running:
                    raise RuntimeError(f"tasks {sorted(set(tasks) - set(landed))} can never start")
                handle, done = await run.wait_any(running.values())
                tid = next(k for k, h in running.items() if h == handle)
                del running[tid]
                if not isinstance(done, marion.Contract) or not done.passed:
                    raise RuntimeError(f"task {tid} did not pass: {getattr(done, 'status', done)}")
                review = await run.review(done, "claude-orchestrator")
                print(f"review of {tid}:", review.findings if isinstance(review, marion.Contract) else None)
                try:
                    await run.land(done, INTEGRATION)
                    landed[tid] = done.branch or ""
                except marion.Refused as refused:
                    # A sibling landed first: cut this task again from the new tip.
                    print(f"re-cutting {tid}: {refused.message}")
                    await start(tid)
            spent = await run.status()
    print(f"{INTEGRATION} holds every task ({spent.spent_tokens} tokens); merge it when ready.")
    for tid, branch in landed.items():
        print(f"  {tid}: {branch}")


if __name__ == "__main__":
    asyncio.run(main(" ".join(sys.argv[1:]) or "Add a /health endpoint with its tests."))

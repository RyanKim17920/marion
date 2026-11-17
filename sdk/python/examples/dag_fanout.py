"""A dependency-ordered fan-out onto an integration branch, inside one run's budget and clock.

A read-only agent plans the work as tasks with dependencies, returned as a typed report. Each task whose dependencies have all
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
import subprocess
import sys
from dataclasses import dataclass, field

import marion

INTEGRATION = "marion-integration"
PLAN = """Plan this change as independent tasks: {goal}
Give each task a short id, what to do, the ids of the tasks it builds on, the globs it may write and
the shell checks that show it is done."""


@dataclass
class Task:
    id: str
    task: str
    after: list[str] = field(default_factory=list)
    scope: list[str] = field(default_factory=list)
    verify: list[str] = field(default_factory=list)


@dataclass
class Plan:
    tasks: list[Task]


def by_id(plan: Plan) -> dict[str, Task]:
    """The planner's tasks by id. The supervisor already checked their shape against `Plan`; what
    a schema cannot say is that every dependency names a task of the plan."""
    tasks = {t.id: t for t in plan.tasks}
    for t in tasks.values():
        missing = set(t.after) - set(tasks)
        if missing:
            raise ValueError(f"task {t.id} depends on unknown tasks {sorted(missing)}")
    return tasks


async def main(goal: str) -> None:
    async with marion.connect() as m:
        # Cut only once connected, so a failed connect leaves no branch behind.
        head = subprocess.run(["git", "rev-parse", "HEAD"], check=True, capture_output=True, text=True)
        subprocess.run(["git", "branch", INTEGRATION, head.stdout.strip()], check=True)
        async with m.run(budget_usd=20, timeout_secs=3600, label="dag fan-out") as run:
            plan = await run.agent("claude-orchestrator", PLAN.format(goal=goal), output=Plan)
            assert isinstance(plan, marion.Contract) and plan.passed and plan.data, plan
            tasks = by_id(plan.data)
            landed: dict[str, str] = {}
            running: dict[str, marion.Handle] = {}

            async def start(tid: str) -> None:
                t = tasks[tid]
                running[tid] = await run.spawn(
                    "codex", t.task, base=INTEGRATION,
                    writable_scope=t.scope or None, verification=t.verify or None,
                )

            while len(landed) < len(tasks):
                for tid, t in tasks.items():
                    if tid not in landed and tid not in running and set(t.after) <= set(landed):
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
    print(f"{INTEGRATION} holds every task (${spent.spent_usd:.2f} spent); merge it when ready.")
    for tid, branch in landed.items():
        print(f"  {tid}: {branch}")


if __name__ == "__main__":
    asyncio.run(main(" ".join(sys.argv[1:]) or "Add a /health endpoint with its tests."))

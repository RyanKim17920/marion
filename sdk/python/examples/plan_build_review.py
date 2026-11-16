"""Plan with a read-only agent, build two parts on two harnesses, review the first to finish.

Run it in a repository where marion's supervisor is running. Each spawn gets its own worktree,
branch and contract, whether the script runs in your terminal or inside a marion node.
"""

import asyncio

import marion


async def main() -> None:
    async with marion.connect() as m:
        plan = await m.agent("claude-orchestrator", "Plan a /health endpoint: one server part, one test part.")
        assert isinstance(plan, marion.Contract), "a spawn in a worktree ends with a contract"
        api = await m.spawn("codex", f"Build the server part of this plan:\n{plan.narrative}",
                            writable_scope=["src/**"], verification=["cargo test"])
        tests = await m.spawn("claude", f"Write the tests in this plan:\n{plan.narrative}",
                              writable_scope=["tests/**"])
        first, _ = await m.wait_any([api, tests])
        review = await m.review(first, "claude-orchestrator")
        print("review of", first.agent_type, review.findings if isinstance(review, marion.Contract) else None)
        for handle in (api, tests):
            done = await m.wait(handle)
            assert isinstance(done, marion.Contract)
            print(handle.agent_type, done.status, done.branch)


asyncio.run(main())

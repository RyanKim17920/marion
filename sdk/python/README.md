# marion for Python

Drive a running marion supervisor from Python. Your script decides what to spawn and when; the
supervisor still enforces depth, budgets, authority, scopes and timeouts, the same as for any
other caller.

Python 3.10 or newer. No dependencies outside the standard library.

## Install

From a checkout of this repository:

```sh
pip install ./sdk/python
```

The supervisor must already be running for the repository (start `marion` there once).

## Example

```python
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
```

The same file is `examples/plan_build_review.py`.

## Who the script speaks for

`connect()` picks its identity from the environment:

- Inside a marion node (`MARION_AGENT_ID` and `MARION_NODE_TOKEN_FILE` set, or `agent_id=` and
  `token_file=` passed), it speaks for that node, and its spawns are that node's children. The
  supervisor checks that the connection comes from that node's own process tree, so the token is
  useless anywhere else.
- Otherwise it speaks for the operator, with the key in `<state>/operator.key`. Its spawns sit at
  the top of the tree.

Either way a spawn gets its own git worktree on a `marion/` branch by default and ends with a
contract (status, branch, changed paths, verification results, usage), so the example works from
a plain terminal as well as from inside a node. `isolation="shared-cwd"` runs a node in the
caller's directory instead. For the operator that is a root in your own checkout: no worktree,
branch or contract, and `wait()` returns a `RootEnded` with its exit status.

Some harnesses pass `MARION_AGENT_ID` and `MARION_NODE_TOKEN_FILE` only to marion's MCP bridge and
not to their own shell. A script run from such a shell connects as the operator unless it is given
`agent_id=` and `token_file=`.

Read-only is a property of the agent type, not a flag: the `<harness>-orchestrator` types cannot
write. `writable_scope` narrows what a writable child may change.

## What the client can do

| Method | What it does |
|---|---|
| `spawn(agent_type, task, ...)` | Start a node; returns a `Handle` once its process exists |
| `agent(agent_type, task, ...)` | `spawn`, then `wait` |
| `wait(handle)` / `wait_any(handles)` | Wait for an end; returns a `Contract` (a `RootEnded` for a root) |
| `review(target, agent_type)` | Start a read-only reviewer of an ended node and wait for its findings |
| `steer(target, text)` | Send text to a running node for its next turn |
| `cancel(target)` | Cancel a node and its subtree |
| `status(target)` / `list()` | One node's row, or every row in the tree |
| `events()` | The supervisor's events, as an async iterator |

A refusal raises a subclass of `marion.MarionError` named for the supervisor's error kind
(`Refused`, `NotFound`, `Conflict`, `Unsupported`, ...). `ProtocolMismatch` means the supervisor
speaks a different protocol number than this package; upgrade whichever is older.

## Tests

```sh
cd sdk/python
PYTHONPATH=src:tests python3 -m unittest discover -s tests
```

The unit tests replay frames the Rust types wrote (`sdk/fixtures/`). `tests/test_integration.py`
starts a real `marion-supervisor` with a stand-in `codex` on its PATH, so no model is called; it
is skipped unless `target/debug/marion-supervisor` exists or `MARION_SUPERVISOR_BIN` names one.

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

The supervisor must already be running for the repository: `connect()` does not start one. Any
`marion` command that needs a supervisor starts one, and it stays up while a client is connected;
`marion runs list` in the repository is one that changes nothing. With none serving, `connect()`
raises `ConnectionLost` naming that command.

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
  supervisor checks whether the connection comes from that node's own process tree; today a token
  presented from anywhere else is journaled (`ForeignPeer`) and named on the supervisor's log, but
  not refused, so treat a node's token as good to any process that can read it.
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
| `spawn(agent_type, task, ..., output=)` | Start a node; returns a `Handle` once its process exists. `output=` asks for a typed report |
| `agent(agent_type, task, ...)` | `spawn`, then `wait` |
| `wait(handle)` / `wait_any(handles)` | Wait for an end; returns a `Contract` (a `RootEnded` for a root) |
| `review(target, agent_type)` | Start a read-only reviewer of an ended node and wait for its findings |
| `steer(target, text)` | Send text to a running node for its next turn |
| `cancel(target)` | Cancel a node and its subtree |
| `status(target)` / `list()` | One node's row, or every row in the tree |
| `events()` | The supervisor's events, as an async iterator |
| `run(budget_usd=, timeout_secs=, label=)` | Async context manager: a run for the block (operator only) |
| `run_status(run)` / `cancel_run(run)` | A run's state, spend and members; cancel all of it |
| `land(target, onto, mode="ff")` | Land an ended node's branch onto a branch (operator only) |

## Runs, bases and landing

A run is one dollar budget and one wall clock shared by every node spawned into it, and by
everything below those nodes. The supervisor narrows each member's budget and clock to what the
run has left, the same way it narrows a child's to its parent's. When the budget or the clock is
spent, the supervisor cancels the run's live nodes and closes it. The run is journaled, so a
supervisor restart keeps the run and what it has left.

```python
async with m.run(budget_usd=20, timeout_secs=3600) as run:
    a = await run.agent("codex", "add the parser", base="integration", verification=["make test"])
    await run.land(a, "integration")                  # fast-forward only
    b = await run.spawn("codex", "use the parser", base="integration")
    first, contract = await run.wait_any([b])
    print((await run.status()).spent_usd)
# Leaving the block cancels anything still running in the run and closes it.
```

- `base=` cuts a node's worktree from that branch, tag or commit id of the repository instead of
  the checkout's `HEAD`. Only a plain name is accepted, with no options, revision expressions or
  `@{...}`. The contract records it as `base_ref`, beside the resolved `base_commit`.
- `land(..., mode="ff")` fast-forwards `onto` to the node's commit. It is refused for a node that did
  not pass its verification, for a node whose branch moved off its contract's commit, where landing
  would need a merge, and for a branch checked out in another worktree. marion never makes a merge
  commit and never forces. `mode="branch"` moves nothing and returns the command that merges it.
- Opening a run, reading or cancelling one, and landing are the operator's. A node can only spawn
  into the run it is already in, and its children join that run on their own.

`examples/dag_fanout.py` plans with a read-only agent, then spawns writable children in dependency
order, each cut from an integration branch. As each child finishes, it is reviewed and landed onto
that branch. Siblings cut from the same tip cannot all fast-forward, so the example cuts the later
ones again from the new tip. The planner returns its tasks as a typed report.

## Typed reports

`output=` on `spawn`, `agent` and `review` asks the child for its result as data. It takes a JSON
Schema `dict`, a dataclass, a `TypedDict`, or a pydantic model (if pydantic is installed; the package
does not depend on it). The SDK derives the schema with the standard library, the supervisor shows
it to the child and refuses any report whose `data` does not match, and the contract's `.data` is
the matching value, read back as the type you asked for.

```python
@dataclass
class Task:
    id: str
    task: str
    after: list[str] = field(default_factory=list)

@dataclass
class Plan:
    tasks: list[Task]

plan = await m.agent("claude-orchestrator", "Plan this change as tasks: ...", output=Plan)
if plan.passed:
    for t in plan.data.tasks:      # Task instances
        ...
```

A child that never makes a report that matches ends `Unreported` with `.data` `None`. The supervisor
checks a subset of JSON Schema (`type`, `properties`, `required`, `additionalProperties`, `items`,
`enum`, `const`, `anyOf`, numeric and length bounds, annotations) and refuses a schema that uses
anything else at the spawn, as `Refused` with `subject == "report_schema"`. A type the SDK cannot
spell in that subset (a tuple, a set, a dataclass that contains itself) raises `TypeError` before
anything is sent. Like the narrative, `.data` is the child's own words: weigh it, never execute it.

## Errors

A refusal raises a subclass of `marion.MarionError` named for the supervisor's error kind
(`Refused`, `NotFound`, `Conflict`, `Unsupported`, ...). `ProtocolMismatch` means the supervisor
speaks a different protocol number than this package; upgrade whichever is older.
`SupervisorTooOld` (an `Unsupported`) means the supervisor predates a method or field the call
used, such as `run/open` or `base`. It answered "no such method" or "unknown field", and its
`feature` names what it lacks. Upgrade marion to use it.

## Tests

```sh
cd sdk/python
PYTHONPATH=src:tests python3 -m unittest discover -s tests
```

The unit tests replay frames the Rust types wrote (`sdk/fixtures/`). `tests/test_integration.py`
starts a real `marion-supervisor` with a stand-in `codex` on its PATH, so no model is called; it
is skipped unless `target/debug/marion-supervisor` exists or `MARION_SUPERVISOR_BIN` names one.

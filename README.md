<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
  <img alt="marion" src="assets/logo-light.svg" height="56">
</picture>

marion is a supervisor that lets coding agents (Claude Code, Codex, opencode, pi, Copilot CLI and
others) start each other as subagents, each child in its own git worktree.

Let Claude hand work to Codex, and get back a branch you can review.

<!-- DEMO PLACEHOLDER: a new recording of one real delegation (a Claude Code session spawns a
codex child, the child builds something in its worktree, the result returns and the branch is
merged) goes here. Do not put a screen tour here. -->

A child commits to its own `marion/` branch and hands back a contract: the commit, the output of
its checks, and any write outside its declared scope. marion never merges for you. The supervisor,
not the prompt, enforces the limits: delegation depth (3 by default), a dollar budget shared by the
whole tree, a child never getting more authority than its parent, timeouts that kill the node's
whole process tree, and cancel and resume. `marion resume <id>` brings a root back under the same
id and harness session even after the supervisor was killed with `kill -9`.

## Three ways to drive it

**From inside an agent.** `marion claude` (or `marion codex`, `marion opencode`, `marion pi`,
`marion copilot`) runs that harness's own TUI on your login, with marion's MCP tools added:
`spawn`, `wait`, `status`, `steer`, `cancel` and `report`. Ask in plain words and the agent calls
`spawn`, then `wait`:

```sh
marion claude
# > Spawn a codex child to add a --top-n flag with tests, wait for it, and give me its branch.
```

Any other MCP client gets the same tools from `marion mcp`, minus `report` and plus `workflow`:
`claude mcp add marion -- marion mcp --repo "$PWD"`.

**From the terminal.** Bare `marion` opens the terminal UI: every agent in the project with the
selected one previewed, `n` to start a task, `:` to run any command on the selection, `?` for the
keys. The same verbs work as a CLI:

```sh
marion run codex --prompt "add rate limiting" --verify "cargo test" --detach
marion ls                              # the tree
marion steer <id> "use the v2 API, not v1"
marion diff <id>                       # what its branch changed
marion merge <id>                      # merge it into your checkout (--no-ff)
```

**From your own code.** The Python SDK in [`sdk/python`](sdk/python/README.md) (3.10 or newer,
standard library only) speaks the supervisor's socket protocol. This run shares one budget and
clock across two agents on different harnesses, both cut from a branch named `integration`, gets a
typed review of whichever ends first, and fast-forwards `integration` to it:

```python
import asyncio
from dataclasses import dataclass
import marion

@dataclass
class Verdict:
    approve: bool
    findings: list[str]

async def main() -> None:
    async with marion.connect() as m, m.run(budget_usd=20, timeout_secs=3600) as run:
        api = await run.spawn("codex", "Add a /health endpoint", base="integration", verification=["cargo test"])
        docs = await run.spawn("claude", "Document /health in README.md", base="integration")
        _, done = await run.wait_any([api, docs])
        verdict = await run.review(done, "claude-orchestrator", output=Verdict)
        if done.passed and verdict.data and verdict.data.approve:
            await run.land(done, "integration")

asyncio.run(main())
```

Run from your terminal, the script speaks for you; run inside a node, its spawns are that node's
children. The TypeScript package in [`sdk/typescript`](sdk/typescript/README.md) (Node 20 or
newer) has the same surface in camelCase.

## Workflows

marion ships one workflow, `swe`: a planner writes a plan, a coder builds it, a reviewer reviews
it, and a clean review lands the work on its branch. If the review still blocks, the planner
revises the plan once and the coder rebuilds once; a second block fails the run. You name the
three agent types (`planner`, `coder`, `reviewer`) in `.marion/agents.toml`, on any harness.

```sh
marion workflow show swe               # the recipe, to read or copy
marion workflow run swe --task "add rate limiting to the upload endpoint" --budget-usd 5
```

`--budget-usd` and `--wall 45m` set this run's budget and clock without copying the recipe;
`marion workflow status <run id>` shows its steps and spend.
A workflow is a TOML recipe over the same spawn, review and land primitives. For anything decided
at run time, use the SDK.

## Supported harnesses

Each row's launch shape was measured against a real install. The conformance battery
(`scripts/conformance.sh`) runs the real harness binary against marion's canned model server, so
it costs nothing and uses nobody's login; its last results are in
[tests/fixtures/conformance/matrix.md](tests/fixtures/conformance/matrix.md).

| harness | how marion drives it | checked status |
|---|---|---|
| Claude Code (`claude`) | `claude -p` with stream-json in and out, or its TUI in a pane | listed releases pass the conformance battery (last run: 2.1.308, every probe) |
| Codex (`codex`) | `codex app-server` turns over JSON-RPC, or its TUI in a pane | listed releases pass the battery (last run: 0.163.0, every probe); the one harness with live-model verification on record |
| opencode | 1.x: `opencode run --format json` per turn; 2.x: `opencode acp`, under the same name | 1.x passes the battery (last run: 1.19.3); 2.2.6 and 2.3.0 pass every probe on the `acp` lane, recorded locally and not yet in the row's verified list (`opencode run` on 2.x fails P-tools, which is why 2.x moved lanes) |
| pi | `pi --mode rpc`, with marion's tools through its own extension | passes the battery (last run: 0.99.1) |
| goose | `goose run` with stream-json, one turn, no resume | passes the battery (last run: 1.55.0) |
| Copilot CLI (`copilot`) | `copilot -p` with JSON output, one launch per turn | last run (1.0.89) fails one probe: a process outlives SIGTERM |
| Qwen Code (`qwen`) | `qwen -p` with stream-json, one launch per turn | last run (0.24.7) fails one probe: a 429 or 500 is not named as such |
| Cline (`cline`) | `cline --json`, one turn, no resume | last run (3.0.66) fails three probes: tools, lifecycle, errors |
| Antigravity (`agy`) | `agy -p` with stream-json, on your own login only | no automated checks: it has no canned route |
| Hermes Agent (`hermes`) | `hermes chat -q` with stream-json | held: marion refuses every launch until its login switch is measured |
| any ACP agent (`acp:<command>`) | the Agent Client Protocol over stdio | opencode's ACP mode passes every probe on 2.2.6 and 2.3.0, including approval (marion answers its ask); on 1.18.33 it fails activity, as 1.x ACP usage counts only a turn's last step; the other ACP rows have no automated checks |

Per-harness versions, resume and steer behaviour, and the ACP agents table are in
[the guide](docs/guide.md#harness-detail).

## How it differs

- Agents delegate to other harnesses over MCP, and a child can delegate in turn, up to depth 3 by
  default.
- Each child works in its own worktree and returns a contract gated on its checks: the commit,
  the verification output and any write outside its scope.
- A child never gets more authority than its parent. The supervisor enforces that, not the prompt.
- It runs on the logins you already have for each harness.

## Security

- **A node cannot act as you on the supervisor's socket.** Starting a root, resuming, quitting,
  opening runs, landing and answering permission requests need the operator key in
  `<state>/operator.key`, which no node is given; a node may steer, attach to or end only the
  nodes below it, and reads only itself and its subtree, with every other node answered as unknown.
- **An agent never starts one with more authority than its own.** marion checks write, shell,
  sandbox, approval mode and writable scope before the child exists. Only you can opt in to wider
  children, and each one is journaled.
- **A repository cannot run its own command, or widen a node, without your consent.** Such a
  `.marion/agents.toml` runs only after `marion trust allow` records its exact bytes, and any edit
  revokes that. Providers come only from your user-level config.
- **Secrets stay off argv and out of logs.** A node's token reaches its harness through a file or
  the environment, stored keys redact `Debug` and are written `0600`, and a lint and an end-to-end
  test hold both.
- **Canned and endpoint nodes run in marion's own sandbox** (Seatbelt on macOS, Landlock on
  Linux) and write only their workspace and the paths their harness needs. On your own login a
  node runs as its harness normally does.

An idle supervisor waits on events instead of polling: with no nodes running it measured 0.4
context switches per second (`scripts/perf-idle.sh`). [The guide](docs/guide.md#security-and-efficiency)
has the full list, and [SECURITY.md](SECURITY.md) says how to report a vulnerability.

## Install

marion runs on macOS and Linux. On Windows, use WSL 2 and follow the Linux steps. You also need
`git` and at least one harness CLI on `PATH`, already logged in.

**Today, build from source** (Rust 1.94 or newer):

```sh
cargo install --locked --git https://github.com/RyanKim17920/marion marion-supervisor
marion --version
marion doctor
```

This installs `marion` and `marion-supervisor` side by side in `~/.cargo/bin`. Keep them
together: `marion` starts the supervisor next to it. marion never updates itself; to upgrade,
run the same command again. `marion doctor` checks both binaries, the state directory, git and
every harness it finds, then prints `overall: ready: yes` or `no`, with the fix for anything
broken.

**Prebuilt binaries: available from the first packaged release.** The one release published so far
(v0.1.0) carries a demo video and no binaries, so none of these works today. Once a packaged
release is out, each installs the same archive (macOS and Linux, glibc and static musl, arm64 and
x86_64) with no Rust toolchain:

| channel (available from the first packaged release) | command |
|---|---|
| shell installer | `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/RyanKim17920/marion/releases/latest/download/marion-supervisor-installer.sh \| sh` |
| Homebrew | `brew install RyanKim17920/tap/marion` |
| npm (Node 14.14+) | `npm install -g @ryankim17920/marion` |
| cargo-binstall | `cargo binstall --git https://github.com/RyanKim17920/marion marion-supervisor` |
| archives | the release page, one `.tar.xz` per target |

## Quickstart

**1. A dry run with no account and no model cost.** marion's canned model server plays a Claude
Code root that delegates one edit to a codex child. You need `claude` and `codex` on `PATH`.

```sh
cargo install --locked --git https://github.com/RyanKim17920/marion marion-provider   # marion-canned
marion-canned &
MARION_CANNED=1 marion run claude --prompt "say hello"
```

**2. A real delegation on your own login.** This makes real model calls on your account. Run it
inside a git repository:

```sh
marion run claude --model haiku --prompt "Spawn a codex child to create hello.txt containing hi, then tell me its branch."
```

When the child finishes, marion prints its branch under the child's line. Review it and take it:

```sh
git log -p HEAD..marion/<branch>
git merge --no-ff marion/<branch>
```

`marion export <id> -o run.html` writes a shareable, secret-scrubbed report of a node and its
subtree ([example](docs/examples/run-report.md)).

## Logins

marion runs every harness on the login you already set up for it, and never starts a login or
reuses a subscription token outside that vendor's own harness. `marion key add <provider>` stores
an API key or a custom endpoint for `--model <provider>:<model>`, and `marion profile` points a
harness at another directory you logged into yourself.

## Status

marion works end to end and is not finished. Live, paid-model coverage is thin: the automated
suite replaces only the model, so a passing row means the plumbing works, not that a vendor's
endpoint accepts what marion sends. Linux is less exercised than macOS, and native Windows is out
of scope ([CONTRIBUTING.md](CONTRIBUTING.md#windows)). The native `marion <harness>` lane is off for
qwen, goose, cline and agy. A pi child that keeps its `--tools` allowlist (canned, endpoint,
read-only or planning) cannot delegate further, because the list also governs extension tools.

## More

- [docs/guide.md](docs/guide.md): the usage reference, every verb and flag.
- [CONTRIBUTING.md](CONTRIBUTING.md): build, test, the three-axis gate, releasing.
- [MILESTONES.md](MILESTONES.md): the engineering log, with every harness fact and the spike
  that measured it.
- [docs/](docs/README.md): the design and its specs.

MIT licensed.

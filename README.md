<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
  <img alt="marion" src="assets/logo-light.svg" height="56">
</picture>

marion lets one coding agent hand work to another. A Claude Code session can start a codex
child, and codex can start any other harness once you allow it. Each child works in its own git
worktree, marion runs its checks, and the parent gets back a structured contract with the commit,
the check output and any write outside its scope.

<!-- DEMO PLACEHOLDER: a new recording of one real delegation (a Claude Code session spawns a
codex child, the child builds something in its worktree, the result returns and the branch is
merged) goes here. Do not put a screen tour here. -->

## What it does

- A running agent gets marion's MCP tools (`spawn`, `wait`, `status`, `steer`, `cancel`,
  `report`; `status` with no id lists its children) and hands work to another harness by calling
  `spawn`. Any MCP client gets the same tools, minus `report`, from `marion mcp`.
- Every node is journaled and has an id. `marion` opens a terminal UI over the whole tree: start
  a task, watch each node's tool calls and tokens, steer it, attach to its terminal, and take the
  branch it landed.
- `marion claude`, `marion codex`, `marion opencode`, `marion pi` and the rest run the harness's
  own TUI with your login, flags and keys, plus marion's tools.
- A child commits to its own branch (`marion/433f-add-a-top-n`) and marion never merges it for
  you. Its contract records the commit, the verification output and any write outside its
  declared scope.
- marion enforces the limits itself: a node cannot exit while a child is running, delegation
  stops at depth 3 by default, a timeout kills the node's whole process tree, a node can steer
  only nodes below it, and it can `wait` on or check `status` of only its direct children.
- If the supervisor dies (even `kill -9`), `marion resume <id>` continues the root under the same
  id and the same harness session.

## How it differs

- Agents delegate to other harnesses over MCP, and a child can delegate in turn, up to depth 3 by
  default.
- Each child works in its own worktree and returns a contract gated on its checks: the commit,
  the verification output and any write outside its scope.
- A child never gets more authority than its parent. The supervisor enforces that, not the prompt.
- It runs on the logins you already have for each harness.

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
run the same command again. (`--no-default-features` would install only `marion-supervisor`:
`marion` needs the crate's default `client` feature.)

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

`marion doctor` checks both binaries, the state directory, git and every harness it finds, then
prints `overall: ready: yes` or `no`, with the fix for anything broken.

## Quickstart

**1. A dry run with no account and no model cost.** marion's canned model server plays a Claude Code
root that delegates one edit to a codex child. You need `claude` and `codex` on `PATH`.

```sh
cargo install --locked --git https://github.com/RyanKim17920/marion marion-provider   # marion-canned
marion-canned &
MARION_CANNED=1 marion run claude --prompt "say hello"
```

**2. A real delegation on your own login.** This makes real model calls on your account. Run it inside a
git repository:

```sh
marion run claude --model haiku --prompt "Spawn a codex child to create hello.txt containing hi, then tell me its branch."
```

When the child finishes, marion prints its branch under the child's line. Review it and take
it:

```sh
git log -p HEAD..marion/<branch>
git merge --no-ff marion/<branch>
```

**3. Work the way you already do.**

```sh
marion claude                 # Claude Code's own TUI, with marion's tools; ^] d detaches
marion                        # the home screen: your agents, previewed; n starts one
marion run codex --prompt "…" --detach
marion ls                     # watch it
marion steer <id> "use the v2 API, not v1"
marion race --prompt "…" --on claude,codex --verify "cargo test"  # keep the seat that passes
marion export <id> -o run.html  # a shareable, secret-scrubbed report of a node and its subtree
```

**4. Or drive marion from any MCP client.**

```sh
claude mcp add marion -- marion mcp --repo "$PWD"
```

[docs/guide.md](docs/guide.md) covers every verb, the home screen's keys, steering, profiles,
endpoints and where work lands.

## Sharing a run

`marion export <id>` writes a report of a node and its subtree (tasks, steers, a condensed
timeline, checks, results, landed branches, tokens) as Markdown, or as one self-contained HTML
page with `-o report.html`. Keys, secret-shaped strings and your home directory are scrubbed, and
the root's prompt is left out unless `--include-prompt`. See
[the guide](docs/guide.md#sharing-a-run) and the [example report](docs/examples/run-report.md).

## Harnesses

| harness | native `marion <harness>` | tested against the canned provider | live runs on record |
|---|---|---|---|
| Claude Code (`claude`) | yes | yes | root, native session, ACP (2026-09-22, 2026-09-27) |
| Codex (`codex`) | yes | yes | root, child, ACP (2026-09-22, 2026-09-27) |
| opencode | yes | yes, in all three shapes | one ACP child on a free model (2026-09-22); a claude root's child and a root delegating to codex (2026-09-30) |
| pi | yes | yes | a root delegating to codex (2026-09-30); as a child, blocked by the provider the same day |
| Copilot CLI (`copilot`) | yes | yes | ACP child (2026-09-05), child (2026-09-22) |
| Qwen Code (`qwen`) | no | yes | none |
| goose | no | yes | none |
| Cline (`cline`) | no | yes | none |
| Antigravity (`agy`) | no | no canned route | one end-to-end run (2026-09-27) |
| Hermes Agent (`hermes`) | no | no canned route | none: read from the 0.22.2 source, no capture yet, so held: every launch is refused |
| any ACP agent (`acp:<command>`) | — | opencode's ACP mode | claude-acp, codex-acp (2026-09-27) |

Every row's launch shape was measured against a real install, and the test suite drives the
real harness binaries with only the model replaced. **Live coverage with paid models is thin.**
The last column lists every live run on record, so a green canned test means the plumbing
works, not that a vendor's endpoint accepts what marion sends. Versions, steer and resume
behaviour per harness, and the ACP agents table are in
[docs/guide.md](docs/guide.md#harness-detail).

Google retired the Gemini CLI in favour of Antigravity, which marion runs as `agy`.

## Logins

marion runs every harness on the login you already set up for it: its OAuth session, its API
key variable, or its config file. It never starts a login, never picks an auth method for you,
and never hides your credentials from the harness.

- **`marion key add <provider>`** stores an API key you give it (macOS Keychain, or a `0600` file)
  and adds custom OpenAI-, Anthropic- or Gemini-compatible endpoints, so any harness can run on
  any model through `--model <provider>:<model>`.
- **`marion profile`** points a harness at a directory you logged into yourself, so one node can
  use your work account and another your personal one.
- marion does not reuse a Claude, ChatGPT/Codex, Copilot or Google subscription token outside
  that vendor's own harness, does not present itself as another client, and does not rotate
  between subscription accounts to get around a usage limit.

## Security and efficiency

- **A node cannot act as you on the supervisor's socket.** Starting a root, resuming, quitting
  and answering permission requests need the operator key in `<state>/operator.key`, which no node
  is given; a node may steer, attach to or end only the nodes below it.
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

[docs/guide.md](docs/guide.md#security-and-efficiency) has the full list, including process
limits, the ACP command listing and the idle-wakeup measurement.

## Status

marion works end to end and is not finished. What is open:

- Live, paid coverage is thin (see above).
- Linux is less exercised than macOS, and native Windows is out of scope; see
  [CONTRIBUTING.md](CONTRIBUTING.md#windows).
- The native lane stays off for qwen, goose and cline until their interactive terminals are
  measured, and for agy, whose tools appear only after its first turn starts.
- A pi child that keeps its `--tools` allowlist (canned, endpoint, read-only or planning) cannot
  delegate further, because the list also governs extension tools.

## More

- [docs/guide.md](docs/guide.md): the usage reference.
- [CONTRIBUTING.md](CONTRIBUTING.md): build, test, the three-axis gate, releasing.
- [MILESTONES.md](MILESTONES.md): the engineering log, with every harness fact and the spike
  that measured it.
- [docs/](docs/README.md): the design and its specs.

MIT licensed.

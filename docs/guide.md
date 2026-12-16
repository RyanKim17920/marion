# marion guide

The reference behind the [README](../README.md): every verb, the home screen, logins and
profiles, where a child's work lands, and the per-harness detail. `marion --help` lists the
commands and `marion <command> --help` explains one; `MILESTONES.md` is the engineering log behind every claim
here.

- [Running and watching nodes](#running-and-watching-nodes)
- [The home screen](#the-home-screen)
- [Steering](#steering)
- [marion as an MCP server](#marion-as-an-mcp-server)
- [Driving marion from your own code](#driving-marion-from-your-own-code)
- [What an agent can start](#what-an-agent-can-start)
- [Where a child's work lands](#where-a-childs-work-lands)
  - [Racing one task on several agents](#racing-one-task-on-several-agents)
  - [Workflows](#workflows-a-sequence-of-steps-each-on-the-agents-it-names)
- [Sharing a run](#sharing-a-run)
- [Searching past runs](#searching-past-runs)
- [Agent types](#agent-types)
- [Logins, API keys and endpoints](#logins-api-keys-and-endpoints)
- [Profiles: more than one login per harness](#profiles-more-than-one-login-per-harness)
- [Security and efficiency](#security-and-efficiency)
- [Harness detail](#harness-detail)

## Running and watching nodes

```sh
marion run <agent-type> --prompt <text>   # watch it to the end in this terminal
marion run codex --prompt "…" --detach    # return once the root has started
marion run claude --prompt "…" --pane     # run in a terminal marion owns; attach to it later
marion run claude --prompt "…" --model haiku --timeout 600
marion run codex --prompt "…" --budget-usd 5        # cancel the tree past $5 of spend
marion run codex --prompt "…" --verify "cargo test"     # in its own worktree, checked at the end
marion race --prompt "…" --on claude,codex --verify "cargo test"  # keep the seat that passes
marion ls                                 # the home screen; in a pipe, list's lines
marion ls <id>                            # one node's detail (its agent id or its task id)
marion ls <id> --follow                   # its output as it comes, until it ends
marion ls --attention                     # only the nodes that need you
marion diff <id>                          # what its branch changed, raw, no pager
marion merge <id>                         # merge its branch into your checkout (--no-ff)
marion merge <id> --onto <branch>         # fast-forward <branch> to its checked work (node/land)
marion shell <id>                         # your $SHELL where it worked
marion attach <id>                        # a pane node's terminal; ^] d comes back
marion resume <id> [--prompt <text>]
marion cancel <id> [--force]              # end it and its subtree gracefully; --force kills
marion steer <id> <text…>                 # `-` reads the message from stdin
```

A pane runs the harness as it runs in your own terminal, its own screen mode included. Codex
0.159 and later draw full-screen, so a codex pane keeps no scrollback of its own: its transcript
scrolls inside codex. Earlier codex releases, and claude, draw inline, and a pane keeps their
scrollback across a resize.

An `<id>` is an agent's whole id, the short id its tree row shows, or a unique start of its id.

A plain `marion run` works in your checkout. With `--worktree` or `--verify <command>` it runs the
agent in a worktree of its own on a `marion/` branch instead, runs each check there when it ends,
and exits with the checks' verdict; the branch it names is the one to merge.
`--base <ref>` cuts that worktree from a branch, tag or commit instead of `HEAD`, and `--run <id>`
makes the agent a member of a run; either implies `--worktree`.

A run is one dollar budget and one wall clock shared by every agent started into it and everything
those agents start (see [runs](#driving-marion-from-your-own-code) for the rules):

```sh
marion runs open --budget-usd 20 --timeout 3600 --label "dag build"   # prints the run id
marion run codex --run <run id> --base integration --prompt "…"   # an agent in the run
marion race --run <run id> --on claude,codex --verify "cargo test" --prompt "…"   # every seat in it
marion runs list                  # every run: id, state, dollars spent of the budget, members, label
marion runs get <run id>          # state, label, dollars spent of the budget, deadline, members
marion runs cancel <run id>       # cancel its agents, keeping their work, and close it; --force kills
marion merge <id> --onto integration     # land a member that passed its checks on a branch
```

On the home screen, `:runs open …`, `:runs list`, `:runs get <id>` and `:runs cancel <id>` run the
same commands (cancel asks first), and the `n` line takes `--run` and `--base` before the task.

`--repo` defaults to the enclosing git repository, else the working directory. State
(journals, transcripts, sockets) lives under `$MARION_STATE_DIR`, else `$XDG_STATE_HOME/marion`,
else `~/.local/state/marion` (`--state-dir <path>` still says it for one command). Every verb
follows that rule, so `marion ls` shows a session only when it sees the same value the session
started with. Keep it outside the repository: on Linux a sandboxed node working in a checkout that
holds the state dir is refused, since the sandbox there cannot keep other nodes' files in it from
the node. `$MARION_STATE_DIR` also holds the trust store (`trust/trusted.toml`); `--state-dir`
does not move it. Your logins, profiles, keys and `notify.toml` stay under `$XDG_CONFIG_HOME` and
`$XDG_DATA_HOME` whatever the state dir, and are written only by the verbs that manage them
(`marion login`, `key`, `profile`, `notify`), apart from a launch on a profile refreshing that
profile's links to your harness settings. `MARION_CANNED=1` (or the provider's URL) runs agents on marion's free test provider
(`marion-canned`) instead of your login, for trying marion out; `--canned` and `--base-url` say the
same for one command. `marion ls --plain` prints the tree as lines even on a terminal (`marion
list` is its old name).

`--timeout` is the root's wall clock on every harness: past it, marion kills the node's process
tree, confirms it is gone and records the run as timed out. A permission the node asks for that
no rule decides is refused at once, since marion has nobody to ask.

A child that has reported is done: once its report lands, its turn has 60 seconds to end on its
own (a harness retrying a failed request after its report runs on otherwise), and then marion ends
its process tree. A child stopped after its report, by that grace or by its wall clock, keeps its
report: its verification runs and its contract says what stopped it.

A child's own clock never runs past what is left of its parent's, or its root's where the root
has a wall clock. `--budget-usd <n>` caps, in US dollars, what a root and everything it spawns
may spend together; at 80% the root is told to wrap up, and at the limit marion cancels the tree
and keeps the work each node committed. A node that had already reported when the limit hit keeps
its result: its contract records its own status and evidence, not a cancel, and notes the overrun.
A child's `spawn` may state a smaller `budget_usd`, never a larger one, and an agent type may
carry its own: `budget = { usd = 2, tree_usd = 10, warn_pct = 80 }` in `.marion/agents.toml`.

A budget is priced, not counted: marion prices the input, output, cache-read and cache-write
tokens the harness reports, each at its model's rate from a price table built into marion, so a
cache read costs a fraction of an input token and cache-heavy harnesses no longer burn a budget on
cheap reads. marion prices tokens itself rather than trusting a harness's own cost figure, so
every harness is measured by one rule. A model with no row in the table is priced at the dearest
listed rate, never as free, and a stop or warning that rests on such a guess says so, as does a
dollar figure in `marion ls` or a preview (`$4.20 (estimate)`); a row of your own prices it
(below). The model priced is the one the harness's stream names, its configured default included, else the one the launch asked for; a
harness whose stream never names it (`opencode run`, `codex exec`) is priced at the launch's
`--model`, and without one at the fallback rate. On a
subscription login the figure is an API-equivalent estimate, not what you are billed. Budgets are
refused on a harness whose stream reports no usage. marion counts spend as soon as the harness
states it: per model request on `claude`, `opencode run`, pi and codex's app-server, but only at
the end of each turn on an ACP lane (opencode 2.x and every `acp` agent) and `codex exec`, and only
at the end of the run on goose, cline, hermes and agy, so on those a budget is checked once the
turn or run in flight ends and can be overrun by it, and a supervisor killed meanwhile never learns
what it spent (see `marion resume` below). A stop says what it counted and the models it
priced, and on a subscription login that its figure is an API-equivalent estimate; an ended
agent's preview and `marion ls <id>` show the tokens and what they cost.

To price a model the built-in table lacks (one newer than your marion, a self-hosted model, a
custom endpoint's `--model <provider>:<model>`), add a row to `prices.toml` in your marion config
directory (`$XDG_CONFIG_HOME/marion/`, else `~/.config/marion/`), in US dollars per million tokens:

```toml
[[model]]
patterns = ["acme/house-*"]   # matched like the built-in rows: case-insensitive, `*` is any run
input = 0.5
output = 1.0
cache_read = 0.05
cache_write = 0.5
```

Your rows are matched before the built-in ones, so one also replaces a built-in price, and a model
your row prices is no longer an estimate. Every rate is required and none may be negative; a
file that breaks a rule is reported on stderr with its line, and the built-in table is used.
marion reads the file once when it starts. A repository's `.marion/` cannot set prices: a
project could otherwise make its own work look free.

**Desktop notifications** are off until you run `marion notify on`. Then the supervisor tells
you when a node needs you, fails, hits a limit or a root finishes, through `osascript` on macOS or
`notify-send` elsewhere, else as a bell (or OSC 9 or OSC 777, `terminal = "osc9"` in
`notify.toml`) in an open `marion` screen. A notice names the node's type, short id, harness and
state, never a prompt or what the model wrote. `marion notify status` says what is set and where
notices go; `marion notify test` shows one. `on` and `off` apply at once to this project's
running supervisor, and to any other when it next starts; Setup's notify row does the
same. `MARION_NOTIFY=on|off` overrides the file.

`marion resume` survives the supervisor's own death: `kill -9` it, and `resume` relaunches the
lost root under the same id against the same harness session, recorded as a second generation.
A child whose harness had written no session yet (pi writes one only once the model has replied)
starts again in its own tree with its task, then the resume message. The spend survives too:
marion journals each run's figure so far whenever a turn or step completes, so the budget, `ls`
and the export still count a killed run's cost, once, and the resumed run adds to it. What the
killed run spent after that figure is lost for good: the turn in flight on a lane that reports
usage only at a turn's end (an ACP lane, `codex exec`), the whole run on goose, cline, hermes and
agy. `marion ls <id>` then shows its tokens and cost as a floor (`, or more`).

**The first `marion claude` in a folder** shows Claude Code's own dialogs: whether you trust the
folder, then a one-time "Loading development channels" warning, because marion loads its channel
so that a background child's result reaches the session without a `wait`. `marion codex` asks its
own trust question. They are the harness's prompts, so you answer them; marion never does.
Inside `marion <harness>`, `^] d` detaches and leaves the session running (`marion attach
<id>` brings it back) and `^] s` toggles marion's status row. Every other key goes to the
harness.

## The home screen

Bare `marion` on a terminal opens it, and so does `marion ls`; in a pipe it prints usage and exits
non-zero. It is one list of the project's agents with the selected one previewed beside it (under
it on a screen narrower than 120 columns), a status line above with what runs, what needs you and
what is ready to land, and one footer line below with the keys the selection takes. It has eight:
`j/k` move, Enter opens, `n` starts a task, `x` cancels, `:` runs any `marion` command, `,` opens
Setup, `?` lists every key with the command it stands for, and `q` or `^c` quits. Esc goes back.
`NO_COLOR` draws it without colour: every status is also a glyph.

- **The list** puts what needs you first, then work to land, then what runs, the newest first
  among equals; a tree is placed by its most urgent agent. Each row is the task's first line, the
  harness, how long it has run and its tokens (never a price). `j/k` move; the order holds while a
  line is open, so a row never moves under a command being typed. `/` searches it as you type, by
  task, agent type or short id, keeping the rows above a match dim; `↑↓` step through the
  matches, Enter goes to one and Esc goes back.
- **The preview** shows the agent's harness and id, what it needs from you, how it ended (status,
  tokens in and out, its own first line, the branch it landed with `+added -removed`), its
  subtree against its budget, and its output, which Page Up/Down scroll and End follows. A harness
  retrying a request its provider refused shows one line for it, `retrying (attempt 4): HTTP 503
  …`, kept at the latest attempt; `marion run` prints a line per attempt, and a parent's `status`
  on the child names the retry until the child shows activity again.
- **Keys on an agent:** Enter attaches to a pane agent (`^] d` comes back) and fills the body with
  a headless one's output (Esc goes back); `x` cancels after asking (again to kill). On a race's
  row, Enter goes to the winner; on a workflow's, Enter goes to the step it is on.
- **`:` runs any command** `marion --help` lists, on the selected agent: `:steer use a deque` is
  `marion steer <id> use a deque`, and `:diff`, `:merge`, `:shell`, `:resume` and `:export -o
  run.html` work the same way. A command that does not act on one agent runs as typed (`:doctor`,
  `:key list`), and words that start with an agent's id act on that agent instead (`:steer 3f2a hi`).
  `tab` completes the command's name, and the line names the agent it acts on. The
  command runs with the terminal, in the project; Enter comes back. `marion mcp` is for an MCP
  client and is not run from here.
- **`n` opens the new-task line** on the footer: `tab` picks the agent type, `↑↓` a model you last
  ran its harness on, and Enter runs `marion run <type> --prompt <text>`. The type's harness
  decides how: in a pane `enter` can attach to when doctor measured one, else detached. A type
  that cannot run says why on the line, and keeps what you typed. Any `marion run` option goes
  before the task, as on the command line, and `--` ends them: `--detach fix the flaky test` runs
  a pane-capable type headless, and `--verify "cargo test -q" add rate limiting` runs it in a
  worktree with a check.
- **Setup** (`,`) is one list: each harness as doctor found it with your logins for it indented
  under it, your API keys, the project's agent types, and notifications. The footer names the keys
  the selected row takes. Enter shows a harness's details and fix, makes a login the default,
  opens `.marion/agents.toml` in `$EDITOR` (validated when you close it), or turns notifications
  on or off. `a` adds a login to a harness, or a key. `del` removes a login or a key after asking.
  `r` re-checks everything.

## Steering

A message for a running node goes into its inbox and reaches its model at the node's next turn
boundary, never mid-sentence. Whether that is a fold into the running turn, a paste, or the next
generation is per harness; see [Harness detail](#harness-detail).

- **A parent** steers with its `steer` tool, addressed by an `id`: the `task_id` its `spawn`
  handle carries, or an agent id from `status` with no id (the only way to name a grandchild). A
  node may steer any node below it; its parent, siblings and itself are refused with one
  sentence. `wait` and `status` reach only its direct children. Before steering, a parent's `status` on a running
  child shows its last few tool calls and the last line it wrote.
- **The operator** types `:steer <text…>` on an agent in the home screen, or runs `marion steer <id>
  <text…>`.
  Exit 0 prints the queued message's id; exit 1 prints the supervisor's refusal (an ended node
  points at `marion resume`).

**A child that ends a turn without reporting** is asked for its report once, by marion, as its
next turn, on every harness whose row can take another turn: in the same session where the child
keeps a typed channel (stream-json, ACP, app-server), and as a relaunch of its session where it
runs once per turn. The order at each turn's end is the same everywhere. A message already
waiting goes first, and the report is asked for only once nothing waits, so a node that reports
after a steer is not asked. A node that backgrounded a child is held until that child's end
arrives (its next turn) and asked only after it. A child that runs once per turn is also held
while any descendant still runs. It is asked once, never twice, never after a cancel or a spent budget, and
never past its own clock: a message that would start a turn after the clock is dropped and the
node ends timed out. A child that still has not reported then, or whose harness cannot take
another turn (one with no resume, or a relaunch whose output named no session), ends `Unreported`.
A turn that ended on the harness's own failure (a usage limit, a refused login) is not asked.

A message for a pane is typed in as a paste, and never while the pane shows a dialog or an
approval prompt its harness's row names (codex's `Would you like to run the following command?`,
claude's `Do you want to proceed?`): typed there, its Enter would answer it. The message waits
until a key dismisses the prompt, however long that is, and the agent shows as needing you in
the home screen while the prompt is up, message or none. marion never answers an approval prompt.

## marion as an MCP server

`marion mcp` serves marion's tools over stdio for any MCP client: `spawn`, `wait`, `status`
(with no id, every child and what it is doing), `steer`, `cancel`, `workflow`, and `report`
(which answers only inside a child marion started, so this client is not offered it). `workflow` runs one of the project's workflows that may
run as it stands (see Workflows below), and only this, the operator's own client, is offered it:
an agent marion started is refused, since a run's steps are top-level agents it could not start
above itself. Its `spawn` goes over the same socket `marion run` uses, so the result shows up in `marion
ls` like any other, at the top of the tree. An agent type that can change files, or a spawn that
states `verification`, gets what a child gets: its own worktree on a `marion/` branch, the checks
run there, and a contract to read back. `isolation: "shared-cwd"` runs it in your checkout
instead, with nothing checked; a read-only type runs there too. A `spawn` with `candidates` races
them, each seat in its own worktree. It is not a command to type at a terminal; configure a client
with it:

```sh
claude mcp add marion -- marion mcp --repo "$PWD"   # Claude Code
codex mcp add marion -- marion mcp --repo "$PWD"    # Codex
```

Any other client takes `command: "marion", args: ["mcp", "--repo", "/path/to/repo"]`.

## Driving marion from your own code

`sdk/python` is a Python package (3.10 or newer, standard library only) that speaks the
supervisor's socket protocol directly, so a script can decide what to spawn, wait for, review,
steer or cancel. The supervisor enforces the same depth, budget, scope and authority rules as for
any other client. Run from your terminal, the script speaks for you and each spawn gets a worktree
and a contract; run inside a node, its spawns are that node's children. `sdk/python/README.md` has
the details and an example.

`sdk/typescript` is the same client for Node 20 or newer (package `@ryankim17920/marion-sdk`, no
runtime dependencies). It has the same methods in camelCase, `await using` for connections and
runs, `AbortSignal` for waits, and contract `data` typed from the `output` schema. Node cannot read
a unix socket peer's uid, so before sending a key it checks that the socket file and its directory
belong to you and that no one else can write into the directory; `sdk/typescript/README.md` says
what that does not cover.

For a fan-out that your code drives, the supervisor has three more primitives:

- **Runs** (`run/open`, `run/get`, `run/cancel`, and `run` on `agent/spawn`). A run is one dollar
  budget and one wall clock shared by every node spawned into it and everything below those nodes.
  Each member gets no more than the run has left, the same narrowing a child gets from its parent.
  When the budget or the clock is spent, the run's live nodes are cancelled and the run closes.
  A run is open, cancelling or closed. It is journaled, so a supervisor restart keeps the run and
  what it has left.
- **`base` on `agent/spawn`** cuts the node's worktree from a branch, tag or commit id of the
  repository instead of `HEAD`. Only a plain name that resolves to a commit here is accepted. git
  runs with hooks off, and the contract records the name as `base_ref`.
- **`node/land` `{agent_id, onto, mode}`** lands an ended node's branch, using the same two modes as
  a workflow's `land` step; `marion merge <id> --onto <branch> [--mode ff|branch]` sends it from a
  shell or the home screen's `:` line. `ff` fast-forwards `onto` and nothing else. `branch` moves
  nothing and names the command that merges. It is refused for a node that did not pass its
  verification, for a node whose branch moved off its contract's commit, where landing would need a
  merge, and for a branch checked out in another worktree. marion never makes a merge commit and
  never forces.

Opening, listing and cancelling runs, and landing, are the operator's alone. A node can spawn only
into the run it is already in, and its children inherit that run. A node may `run/get` that run:
its state, budget, deadline and total spend, with only itself and its subtree among the members. `sdk/python/examples/dag_fanout.py`
uses all three to plan, build in dependency order on an integration branch, review and land.

**Typed reports.** A spawn can name `report_schema`, a JSON Schema the child's result must match.
The child is shown the schema at the end of its task, and its `report` tool takes a `data`
argument described by it. When the child reports, its bridge checks `data` and, if it does not
match, answers "report NOT recorded" with each mismatch and where it is, so the child corrects it in
the same turn. The answer is not marked as a tool error, because some harnesses end the whole run
on an errored `report`. The supervisor holds the reports to the schema again when the node ends: the
contract's `completion.data` is the data of the last report that matched, and a child that never
made one ends `Unreported`, as a child that never reported does. Any agent can ask for one too:
the `spawn` MCP tool takes the same `report_schema`. From the command line,
`marion run <type> --prompt <text> --report-schema schema.json` reads the schema from a file,
refuses one marion cannot check by naming the file and the keyword, runs the agent in a worktree,
and prints the data it reported when it ends.

marion checks a subset of JSON Schema: `type`, `properties`, `required`, `additionalProperties`,
`items`, `enum`, `const`, `anyOf`, `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum`,
`minLength`, `maxLength`, `minItems`, `maxItems`, and the annotations `title`, `description`,
`default`, `examples` (and `$schema`, `$id` at the top). A schema with any other keyword (`pattern`,
`$ref`, `oneOf`, ...) is refused at the spawn rather than half-checked. The schema and the data are
each at most 8 KiB as JSON, the schema nests at most 16 deep, and a root cannot ask for one, since
it has no contract. `data` is the child's own words like its narrative, so it is shown to a parent
inside the same untrusted fence as the rest of the contract.

The protocol has a number, sent both ways in `session/hello`. A supervisor refuses a client that
states a different one, and the SDK refuses a supervisor that answers with one. Within a number,
what is frozen is: method names, the fields of each method's params and result, event names,
the contract's fields, and the error kinds. Changes are additive only (a new optional field, a new
method, a new event); anything else takes a new number. Note that an added param is still refused
by a supervisor older than it, so a client using a new field needs a supervisor that knows it.
Runs, `base`, `node/land` and `report_schema` were added this way, within protocol 1. A supervisor that predates
them answers "no such method" or "unknown field", and both SDKs raise that as
`SupervisorTooOld`, naming what is missing.

`sdk/protocol.json` describes all of this and `sdk/fixtures/frames.json` holds example frames for
each method. The Rust tests generate both from the protocol types and fail when they are stale;
regenerate them with `MARION_UPDATE_SDK=1 cargo test -p marion-core --lib sdk_schema`. The
TypeScript SDK's tests compare its wire types with `sdk/protocol.json` both ways, so a regenerated
file that adds or drops a name fails there until the types follow.

## What an agent can start

An agent can never start another with more authority than its own. marion compares the two on
every axis: a parent that cannot write files cannot start one that can, a parent without a shell
cannot start one with a shell, a read-only agent starts only read-only agents (the built-in
`*-orchestrator` planners excepted: they exist to start implementers), a session you started in a
read-only mode (`marion claude --permission-mode plan`, `marion codex --sandbox read-only`) counts
as read-only whatever its type, a sandboxed parent cannot start a less-contained one, a child cannot run in an approval
mode its parent does not, and a child's writable scope stays inside its parent's (a spawn that
names no scope inherits its parent's). codex is the only harness with a sandbox marion can rely
on: its tools stay inside its workspace, so a codex agent can start codex or a read-only agent but
not `claude` or any other harness whose shell runs as you. A refusal names the axis and the way to
allow it. marion reads a session's mode from the flags it was launched with; a mode switched to
inside the session (claude's shift-tab) or set in the harness's own config is not visible to it.

**Where marion's own sandbox applies.** On a canned or endpoint tree, where marion owns the
environment, a node on claude, codex, opencode, copilot, goose, qwen or pi runs under
marion's OS sandbox and writes only its workspace, its `TMPDIR` and its agent dir; such a node
counts as contained, so a codex agent may start any of them there. On your own login a node runs
exactly as its harness normally does, in its own permission or auto mode, with nothing of marion's
layered on, and the rules above stand as written: only codex counts as sandboxed. `marion doctor`
says both, and `MARION_SANDBOX=off` turns marion's sandbox off everywhere.

The sandbox keeps a node from writing what is not its own; it does not keep nodes apart from
each other. A node cannot read another node's files on macOS, apart from its contracts and event
stream, but on both macOS and Linux it can read the environment of any process running as you,
including another node's marion bridge, which holds that node's token for most harnesses. On Linux
it can also read other nodes' files. Treat every node you run, in any project, as able to act as
any other through marion.

To let agents start wider ones, opt in for one run with `marion run --allow-wider-children`, or
for every run in `~/.config/marion/config.toml`:

```toml
[delegation]
allow_wider_children = true
```

Only you can set this: never a repository file, an agent type or a model's tool call. Every child
it lets through is recorded in the journal with the axes it widened and marked on its row
("uncontained child (operator opt-in)", or "wider than its parent: write, shell (operator
opt-in)"). A child's verification lines run inside codex's sandbox when the child is a codex
agent, and as you otherwise, which its contract states (`verification_containment`); either way
they see none of marion's variables or provider keys. Each line is self-contained: anything it
leaves running, a background server included, is ended when that line ends, so start a server
and test against it in the same line (`./serve & sleep 1; ./test`).

## Where a child's work lands

A child spawned with `isolation: "worktree"` works in its own git worktree on its own branch,
named for the node's short id and the first words of its task (`marion/433f-add-a-top-n-option`;
where that name is taken, `marion/<task_id>`). The task is the one it was given, before its agent
type's `prompt_prefix`; a workflow step's is the run's task, not its role's words. Branches made by earlier versions keep their
`marion/<task_id>` names, and resume finds either kind from the contract. When it finishes, marion commits everything it changed onto that branch
(authored as your configured git user, or `marion <marion@localhost>` if none is set, with hooks
and signing skipped), removes the worktree directory, and keeps the branch. The child's task
says so and tells it not to run `git add` or `git commit` itself: its sandbox never lets it
write the repository's shared objects, refs, hooks or config under `.git/`. The contract records
the branch and commit (`completion.branch`, `completion.commit`), and `marion run` prints them
under the child's line. marion never merges into your branch:

```sh
git log -p HEAD..marion/<branch>      # what the child did
git merge --no-ff marion/<branch>    # take it
git branch -D marion/<branch>         # or drop it
```

Paths outside the child's `writable_scope` are committed too and listed in the contract's
`scope_violations`, so decide before merging. A child that changed nothing leaves its branch at
the commit it started from. If the commit fails, the worktree is kept and the contract says
where. A `shared-cwd` child writes straight into your directory, so there is nothing to merge.

### Racing one task on several agents

A node's `spawn` can name `candidates` instead of `agent_type`: two to eight `agent_type[:model]`
strings, such as `["claude:sonnet", "codex", "opencode:openrouter:qwen/qwen3-coder"]`. marion runs
the task once per candidate, each as an ordinary child in its own worktree under the same
`verification` (which a race requires), and picks the winner itself: a seat that passed
verification, then the fewest tokens, then the shortest time, then the lowest seat. The answer is
the winner's contract with a scoreboard of every seat, and every seat keeps its branch unless
`race: {"losers": "prune"}` asks marion to delete the losers' branches once a seat has won (a
race nobody won keeps them all). `race: {"first": true}` takes the first seat to pass and stops
the rest, recorded as cancelled; so does a race whose requester ends. With
`background: true` the handle is the race's id; `wait` returns the same answer and `status` lists
the seats, and the node is told the decision as its next turn once it is made. The scoreboard is
also kept in the project state as `races/<race_id>.json`. A race costs every seat's tokens.

From a terminal, `marion race` runs the same race with you as the requester: each seat is a
top-level agent in its own worktree, and the scoreboard is printed when it is decided.

```sh
marion race --prompt "make the failing test pass" --on claude:sonnet,codex \
  --verify "cargo test" [--first] [--prune] [--detach]
```

It exits 1 when no seat passes. A `spawn` with `candidates` from `marion mcp` races the same way.

### Workflows: a sequence of steps, each on the agents it names

A workflow is a TOML file of steps, run in order: `.marion/workflows/<name>.toml` in the
repository, or your own in `~/.config/marion/workflows/` (yours wins when both define a name).

```toml
schema = 1
name = "ship"
inputs = ["task"]
budget = { usd = 20, wall = "45m" }

[[step]]
id = "plan"
kind = "agent"
on = "claude"
read_only = true
prompt = "Plan: {input.task}"

[[step]]
id = "build"
kind = "race"
on = ["codex", "opencode", "pi"]
prompt = "{input.task}\n\nThe plan:\n{plan.report}"
verify = ["cargo test"]

[[step]]
id = "gate"
kind = "review"
of = "build"
max_rounds = 3

[[step]]
id = "land"
kind = "land"
of = "gate"
mode = "branch"
```

The step kinds:

- **`agent`** runs one agent (`on = "codex"`, or `"claude:haiku"` for a model). `read_only = true`
  keeps it from changing files; `verify = [...]` are the checks its work must pass. `report = {
  type = "object", required = ["tasks"] }` asks for a typed report, checked when the workflow is
  read and held as a spawn's `report_schema` is: the step fails as `Unreported` unless the agent
  reports data that matches.
- **`parallel`** runs the same read-only task on several agents (`on = ["claude", "codex"]`), and
  its report is all of theirs.
- **`race`** races its candidates like `marion race` (`verify` is required; optionally `first` and
  `prune`), and the step after it builds on the winner's work.
- **`review`** (`of = "<step>"`, optionally `on` for the reviewer, `max_rounds` up to 3) reviews
  that step's work read-only, on another model family than the work's where marion can tell,
  unless you name one.
  Blocking findings go to a fixer on the work's own agent type, cut at its commit, and the fix is
  reviewed again, until a round is clean (`clean`) or the last one still blocks (`blocked`).
  Every round judges the whole change, from the commit the first agent of the chain was cut at to
  the latest commit, and is told which part the latest agent added.
- **`land`** (`of = "<step>"`) lands that step's work: `mode = "branch"` (the default) names its
  branch and the command that merges it; `mode = "ff"` fast-forwards your checkout to it, only while
  the checkout has no uncommitted change and is still on the commit it was on when the run
  started. It never makes a merge commit and never force-updates.

Each step's agents are top-level agents in worktrees of their own, and each step that changes files
is cut at the commit of the last step before it that did. `{input.X}` is an input you pass;
`{plan.report}`, `{build.branch}`, `{build.diffstat}` and `{gate.findings}` are what an earlier step
left, handed to the next agent marked as another agent's output. `when = "build:failed"` runs a step
only if an earlier one ended that way; a step that fails with nothing gated on it ends the run.

`budget` bounds the whole run. Each step's agents get the least of the step's own `usd` cap, its
`share` of the total, and what the run has left, split evenly among the agents it starts at once; an
agent that spends its part is cancelled like any over-budget agent. No step's `timeout` outlives the
run's `wall`.

```sh
marion workflow list                      # every workflow, and whether it may run
marion workflow show ship                 # what it runs (a built-in's text too, to copy)
marion workflow check .marion/workflows/ship.toml   # what it would run
marion workflow run ship --task "add rate limiting"  # watch it, then each step and the spend; exits 1 unless it succeeds
marion workflow run ship --task "…" --detach         # return once it has started
marion workflow run swe --task "…" --budget-usd 5 --wall 45m  # this run's budget and clock
marion workflow status <run id>           # its steps, their state, and its spend against its budget
marion workflow cancel <run id>           # start nothing more, cancel what runs, keep its work
```

In the home screen a run is one header row over its steps, `workflow ship · 3/4 gate r2`, with its
tokens and its clock in the row's columns and its dollar spend against its budget in the preview. Each
step's agent
says its step, a race step's seats sit under the race's own header, and Enter on the run's header
goes to the step running now. Outside the screen, `marion workflow status <run id>` (or `marion ls
<run id>`) prints the same run with every step of its recipe in `workflow run`'s words (its
verdict, skipped ones too, else running or pending) and each step's agents under it, and `marion ls
--plain` heads its steps with the run's line. From an MCP client, `marion mcp` offers a `workflow` tool listing the
workflows that may run; `wait`, `status` and `cancel` take the run's id. An agent marion started is
never offered it.

A supervisor that restarts picks up every run left open and carries it on. A step whose agent was
lost with the old supervisor is not started again: it fails, as a race's lost seat does, and a step
gated on that failure runs.

A repository's workflow runs only after `marion trust allow <file>`, which shows every step, agent
and verification command first; any edit revokes it.

#### The built-in `swe` workflow

marion ships one workflow, `swe`: a planner writes a plan, a coder builds it, a reviewer reviews
it (up to 3 rounds), and a clean review lands the work on its branch. If that review still blocks,
the planner gets the findings and writes one revised plan, the coder rebuilds from the first
attempt's commit, and a second review (up to 2 rounds) decides. A second block fails the run.

It runs on three agent types you define, each on any harness:

```toml
# .marion/agents.toml
[[agent]]
name = "planner"
harness = "claude"
description = "plans a change"
tools = ["read"]

[[agent]]
name = "coder"
harness = "codex"
description = "writes the change"
tools = ["read", "write", "edit", "bash"]

[[agent]]
name = "reviewer"
harness = "opencode"
description = "reviews the change"
tools = ["read"]
```

```sh
marion trust allow .marion/agents.toml
marion workflow run swe --task "add rate limiting to the upload endpoint"
```

It sets no `verify` command, since marion cannot know your project's; the coder is told to run
the project's checks. To add one or change anything else, copy it and edit the copy, which then
wins over the built-in:

```sh
marion workflow show swe > ~/.config/marion/workflows/swe.toml
```

## Sharing a run

`marion export <id>` writes a report of a node and everything under it as Markdown, for a pull
request or issue. With `-o report.html` it writes one self-contained page instead (inline style,
no script, a CSP that fetches nothing). The report includes the tree, each node's task, steers, a
condensed timeline of what it ran, its checks, what it reported, the branch it landed and the
tokens it spent.

Keys behind the tree's endpoint nodes, secret-named environment values, secret-shaped strings
(`sk-…`, `ghp_…`, bearer tokens, PEM keys, long hex) and your home directory are scrubbed from
every string and again from the rendered file. The root's own prompt is left out unless
`--include-prompt`, and `-o` writes the file `0600`. Export reads the journal and contracts
directly and starts no supervisor. [`examples/run-report.md`](examples/run-report.md) is what it
writes for the test fixture, and [`run-report.html`](examples/run-report.html) is the page.

## Searching past runs

`marion search <words>` finds this project's runs, newest first, by the task they were given, what they reported, the checks they ran, their review's findings, the paths they changed and their branch; `marion search --help` lists the filters (`harness:`, `state:`, `since:`, `in:` and more), and `--all` searches every project. It reads an index in marion's private state directory and starts no supervisor; `--reindex` rebuilds that index from the journal. Each run's line is masked when the run ends, with the keys its stream was scrubbed of. A rebuild (`--reindex`, or one search starts after an append failed or the index format changed) re-derives every line from the journal and the saved contracts and never reads the credential store, so rebuilt lines are masked by secret shape and secret-named environment values only, over contracts already scrubbed when they were written.

## Agent types

An agent type is a launch spec, not a persona: harness, model, tools, isolation, prompt,
profile. A plain harness name (`claude`, `codex`, `opencode`, …) is that harness's implementer
with `read` and `write`; `<harness>-impl` is kept as an alias on every row except pi.
`<harness>-orchestrator` is the built-in read-only planner, on claude, copilot, goose, qwen, agy
and pi. `acp-<row>` types reach the ACP agents below. `marion run --help` lists every built-in
type; a repository adds its own in `.marion/agents.toml`.

A type whose `tools` are `read` alone, like a workflow step with `read_only = true`, is launched
read-only on every harness: its row's read-only switch is applied (codex's `read-only` sandbox,
opencode's config `permission` block, the tool list elsewhere) and the node keeps `read` and
nothing else. Where a row has no switch that refuses a write, such a launch (a reviewer you
named explicitly excepted) is refused by name rather than run writable.

A type's `tools` are checked against its harness whenever the file is read, so `marion trust
allow`, `marion workflow check` and `marion workflow list` name a tool the harness cannot launch
before a run starts. On codex and goose, which have no read tool of their own, `read` beside
`write`, `edit` or `bash` is satisfied by that grant (codex's `workspace-write` sandbox, goose's
developer extension), so the coder above runs on either; `read` alone is launched read-only.

Delegation stops at depth 3 (the root is depth 0): `max_depth` is a field of every agent type,
3 by default, and `.marion/agents.toml` does not set it yet. A node cannot exit while one of its
descendants is still running.

A row can name its own command with `harness = "acp:<command>"`, and marion runs it only after
you allow the file. `marion trust allow [<file>]` shows each such type's program and argv, then
records the file's canonical path and sha256 in `$XDG_DATA_HOME/marion/trusted.toml` (0600), or
in `$MARION_STATE_DIR/trust/trusted.toml` when that variable is set, so a scratch state dir
never writes your real store (it starts empty and trusts nothing).
Until then, and again after any edit to the file, a spawn of that type is refused with the exact
`marion trust allow` command; there is never a prompt, since an MCP spawn cannot consent.
`marion trust deny [<file>]` forgets a file and `marion trust list` shows each one as trusted,
edited or missing. A row that names no command but widens what its node may do needs the same
trust, and `allow` lists each such key: an `approval_mode` other than `default`, any tool but
`read`, a `prompt_prefix`, a `provider`, `credentials` or a `profile`. Other types on built-in
harness rows, or on an ACP refinement row by its id (`acp:copilot`), need no trust.

### A repository's own harness config

A cloned repository can carry configuration for the harnesses themselves: `.claude/settings.json`
(an `apiKeyHelper` or hook runs as you), `.mcp.json`, `opencode.json` and `.opencode/` (a JS plugin
runs at startup), `.pi/` extensions, `.codex/config.toml`. A node on your own login loads none of
it until you trust the repository: `marion trust allow --repo [<dir>]` (default: the current
directory) records the repository's git directory, which covers every worktree of it, and
`marion trust deny --repo [<dir>]` declines it; `marion trust list` shows each repository you
decided about. In a child's worktree the config must also be exactly what your history holds (as
of where the child's base meets the commit your checkout was on when you launched the root, so a
commit the root makes later is not yours): a child that edited or added any of it, or carried such
an edit in from its parent, runs as in an untrusted repository. A commit of yours after you
launched the root counts no more than one of the root's: config you commit or merge in then (a
child's edit you merged, say) holds that root's later children to the same rule until you launch a
new root. In your own checkout, which a
root or a `shared-cwd` node can write, the config loads as it stood when you launched the root:
marion fingerprints it then, and a continuation, a resume, or a node below that finds it changed
(or finds a link in it) runs as in an untrusted repository. That includes a harness's own writes
during a run (opencode installing a plugin under `.opencode/`, claude saving an "always allow" to
`.claude/settings.local.json`), since either can carry code that runs; in a trusted repository
`marion ls <id>` names the files a node held back, while it runs as well as after, and `marion
run` says so as the node starts. Where marion could not read the commit to compare with (a root
launched before marion recorded one, or a commit since lost), every config path the tree holds is
held back, and the line says it was not compared rather than that each differs. marion decides this as it compiles each launch,
and the harness reads the files a moment later as it starts: a process already running over the
same tree (another node in your checkout, or something a node left running) that rewrites them in
that window is not caught until the next launch is decided.

When `marion` or `marion run` starts at your terminal, on your own login, in a repository that
holds any of that config and that you have not decided about, it asks once: `this repository has
its own harness config (.mcp.json, .codex/config.toml). … Trust it? [y/N]`. `y` trusts it; anything
else declines it, and either answer is recorded, so it is not asked again. Run without a terminal,
or as `marion mcp`, marion asks nothing and prints one line naming `marion trust allow --repo`.
Which paths count is each harness row's `repo_config`. On the home screen, Setup's (`,`) last row,
under **repository**, shows the answer and the files; Enter runs `marion trust allow --repo`
(after a `y`) or `deny --repo`. While a repository is not yet answered about, the status line says
`repository trust in ,`.

| harness | untrusted repository | trusted repository |
|---|---|---|
| `claude` | `--setting-sources user` (your settings, not the repository's) and `.mcp.json` servers (claude reads the file in the node's directory and in every directory above it, so marion names all of them) neither approved wholesale nor by name (each one it names is rejected, so your `enabledMcpjsonServers` approval of a name cannot run a cloned repository's server of that name), so none of them start | every settings source; headless, the repository's `.mcp.json` servers run just as your own `claude -p` runs them, approved or not, while a pane skips any server the repository's own `.claude/settings*.json` do not approve rather than stall on the approval dialog |
| `codex` | the trust your `config.toml` states for the checkout, else pinned `trust_level="untrusted"`; always pinned `untrusted` in a child tree whose config was edited | pinned `trusted`, unless your `config.toml` states a trust for it |
| `opencode` | `OPENCODE_DISABLE_PROJECT_CONFIG=1` | the project config loads |
| `pi` | no switch, so pi's own `trust.json` (or `defaultProjectTrust`) decides; `--no-approve` in a child tree whose `.pi/` was edited (your own extensions still load) | `--approve` |
| `qwen` | a live launch is refused while the tree holds `.qwen/` (qwen 0.23.0 has no measured switch that drops only the project layer) | `.qwen/` loads |
| `copilot` | a live launch is refused while the checkout holds its MCP, hooks, settings, extensions, agents or LSP config (`.mcp.json`, `.github/mcp.json`, `.github/hooks/`, `.github/copilot/`, …); its own trust gate is pinned shut (`COPILOT_ALLOW_ALL=false` and the three `GITHUB_COPILOT_PROMPT_MODE_*` switches), which leaves marion's own `--allow-tool` grants as they are | copilot's own folder trust decides |
| `agy` | a live launch is refused while `.agents/`, `.agent/`, `_agents/` or `_agent/` up to the checkout root holds MCP servers, hooks or plugins | they load |
| `goose` | **any** launch, canned included, is refused while the tree holds `.agents/plugins/` (its hooks run under `--no-profile`, and goose records the plugin as enabled in its config) | they load |
| `cline` | **any** launch, canned included, is refused while the tree holds `.clinerules/hooks/`, `.cline/hooks/` or `.cline/plugins/` | they load |

marion answers a harness's own folder-trust dialog only in a repository you trusted. Canned and
endpoint nodes load no repository config either way, except goose's and cline's, which no
relocated home keeps out and which are refused instead; a canned codex states the same trust in
its own `config.toml`.

A model's own `spawn`, from a node or from a `marion mcp` client, may name a free-form
`acp:<command>` only when you have listed that exact command line in your user-level
`$XDG_CONFIG_HOME/marion/acp.toml` (0600), as `allow = ["my-agent --acp"]`. Anything else is
refused with the line to add. `marion run acp:<command>` is yours and needs no listing.

## Logins, API keys and endpoints

By default every node runs on the login you already set up for its harness: its OAuth session,
its API key variable, its keychain entry or its config file. marion writes no auth selection,
hides no credential source, and never runs a harness's login command.

A node inherits its harness's own login variables and nothing else credential-shaped from your
shell: each harness row names the variables its login reads (claude's `ANTHROPIC_API_KEY` or its
Bedrock `AWS_*` when `CLAUDE_CODE_USE_BEDROCK` is set, copilot's `GH_TOKEN`, and so on), and every
other key, token or secret (`AWS_*`, `GH_TOKEN`, `NPM_TOKEN`, `SSH_AUTH_SOCK`, `KUBECONFIG`,
another vendor's `*_API_KEY`) is withheld. opencode, goose, cline, pi and ACP agents keep every
provider key. A canned or endpoint node inherits no credential at all. Your own `marion <harness>`
session is not a node: it keeps your whole environment, as running the harness directly would; the
nodes it spawns are filtered. To hand an agent type's nodes a variable anyway, list it in your own
`$XDG_CONFIG_HOME/marion/env.toml`:

```toml
[passthrough]
codex-impl = ["MY_PROVIDER_KEY"]   # say, a codex model_providers env_key
"*" = ["CORP_*"]                  # every agent type
```

The git variables that point git at another repository or inject configuration into it
(`GIT_DIR`, `GIT_INDEX_FILE`, `GIT_CONFIG_COUNT` with its `GIT_CONFIG_KEY_<n>`/`VALUE_<n>` pairs,
`GIT_CONFIG_PARAMETERS` and their kin) are withheld from every node even when a passthrough names
them, so a node's git acts on the tree it runs in; your `GIT_CONFIG_GLOBAL` and identity pass.

A node on your own login also runs on your configuration as you wrote it: your settings, MCP
servers, extensions, skills, instructions and plugins load as they do when you run the harness
yourself, and marion adds only its own server or extension beside them; your hooks run too. A
repository's own config loads only once you trust it (above). A canned or endpoint node keeps all
of it out. What a node on your login still changes, and why each is needed:

| harness | kept on your login | why |
|---|---|---|
| every TUI | marion's MCP declaration, a no-self-update switch | marion's tools; a version that changes under a running suite |
| `claude` | `--tools` / `--allowedTools`, `--permission-mode default` headless, `--strict-mcp-config` in a pane unless the repository is trusted and its own `.claude/settings*.json` approve every `.mcp.json` server | the agent type's grant; a mode that asks, so marion's grant is consulted; an unapproved repository server would boot the pane on its approval dialog, so such a pane goes without your user-scope servers too (an approval held only in your user settings or `~/.claude.json` is not read, and counts as none). Your own hooks run in a trusted and an untrusted repository alike; only canned and endpoint nodes turn hooks off |
| `codex` | `sandbox_mode="workspace-write"`, `features.shell_snapshot=false` (each a `-c` pair, never a write to your `config.toml`) | the write scope the contract records (an untrusted worktree would resolve read-only); a shell snapshot writes the node's whole environment, keys included, to disk every session. `features.plugins` is yours in a trusted and an untrusted repository alike; only a canned config turns it off |
| `copilot` | `--disable-builtin-mcps` | the GitHub MCP server's tools are hidden from the model by the agent type's `--available-tools`; started anyway, it is a server holding your GitHub token in every node |
| `goose` | `--no-profile` | goose has no per-tool grant: your profile's extensions (its `developer` among them) would hand a read-only agent `write` and `shell`. Built-ins come only as the agent type declares them |
| `opencode` | a session store of the node's own (`OPENCODE_DB`), and the models fetch, LSP download, auto-update and sharing switched off (sharing through the config's `share: "disabled"`, which 2.x reads where it no longer reads `OPENCODE_DISABLE_SHARE`) | resume finds the node's session in its own store; work a spawned node has no use for |
| `pi` | `--tools`, on a node not granted writes (a reviewer, a planner) | the agent type's grant; pi's list also decides which of your extensions' tools are offered, so a node granted writes runs on pi's normal tool set, your extensions' tools included |
| every row | the credential filter above | a key a node's login does not read stays out of every command its model runs |

`marion key` is only for API keys and endpoints you give it:

```sh
marion key add openrouter                # read with echo off; or --stdin, or --from-env
marion key add openrouter:work           # several keys per provider, kept apart by label
marion key list                          # providers and which keys are stored, never a key
marion key add custom local --url http://127.0.0.1:11434/v1 --wire openai-chat --auth none
marion key rm openrouter
marion run opencode --prompt "…" --model openrouter:qwen/qwen3-coder
```

`marion login` and `marion logout` are the old spellings of `key add` and `key rm`, and still work.

A key goes into the macOS Keychain (service `marion`) or, elsewhere or with
`MARION_CREDENTIAL_STORE=file`, into a `0600` file in a `0700` directory under
`$XDG_CONFIG_HOME/marion/`. It is never printed. marion writes and reads its Keychain items itself,
so each item trusts marion alone: any other program that asks for the key, `security` included,
gets a Keychain prompt rather than the key. Until marion releases are Developer-ID signed, each
upgrade is a new binary to the Keychain, so the first read after one shows a single "marion wants
to access" prompt; Always Allow ends it. Keys stored by an older marion were created by `security`
and any program of yours can still read them silently; `marion doctor` names each one with the
command that re-stores it as marion's own. `key add custom` adds an OpenAI-, Anthropic-
or Gemini-compatible endpoint (`--wire anthropic|openai-chat|openai-responses|gemini`, comma
separated for several; `--auth none` for a keyless local server) to the user-level
`providers.toml`; a repository's `.marion/` is never read for providers. `providers.toml`'s
`[credentials]` table states the order a launch tries a provider's keys in. A provider prefix on
`--model` (endpoint mode) runs that node on the stored key.

**What marion never does with vendor accounts.** Subscription logins (Claude, ChatGPT/Codex,
Copilot, Google) stay inside their own harness. marion never reads, copies or reuses their OAuth
tokens, never presents itself as another client, and never rotates between subscription accounts
to get around a usage limit.

## Profiles: more than one login per harness

A profile is a directory you logged into with the harness's own login, so one node can run on
your work account and another on your personal one. marion never logs in, never copies, links or
reads a credential; it only points the harness at the directory.

```sh
marion profile add claude work              # makes the directory and prints the login to run yourself
marion profile add claude old --dir ~/.claude-work   # or adopt a directory you already use
marion profile list                         # logged in or out, last used, last limit reading
marion profile use claude work              # the default for claude nodes
marion profile rm claude old [--purge]      # --purge deletes only a directory marion made
marion run claude --prompt "…" --profile work
MARION_PROFILE=work marion claude           # a native session
```

Profiles live in `$XDG_CONFIG_HOME/marion/profiles.toml`, directories under
`$XDG_DATA_HOME/marion/profiles/<harness>/<name>/`. An agent type names one with
`profile = "work"`, or a list, `profile = ["work", "personal"]`. Resolution is the run's own
choice (`--profile`, or `MARION_PROFILE` for a native session), then the agent type, then
`[default]`, then the harness's own default login. An unknown profile, a profile of another
harness, or a directory that is gone is refused before anything starts.

What happens when a run fails depends on why:

- **Usage limit** (a 429, `usage_limit_exceeded`, "You've hit your session limit"): a notice
  leads the contract and the parent's `wait`, and the node needs attention in the tree. Nothing
  is relaunched and no other account is suggested.
- **Expired or refused login** (a 401, "Not logged in") on a child that reported nothing: marion
  relaunches it on the next profile its agent type listed and journals a `ProfileFailover`. A
  profile named at spawn, and a root, take that profile only.
- **Vendor outage** (a 529 or 5xx): recorded as the cause; the profile never changes.

A resume continues on the profile its session was recorded under. Profiles apply to live runs
only; canned runs keep marion's own isolation.

| harness | profile variable | status probe | shared from the default directory |
|---|---|---|---|
| `claude` | `CLAUDE_CONFIG_DIR` (and `CLAUDE_SECURESTORAGE_CONFIG_DIR` removed) | `claude auth status --json` | `settings.json`, `CLAUDE.md`, `skills`, `agents`, `commands`, `keybindings.json` (links) |
| `codex` | `CODEX_HOME` | `codex login status` | `config.toml`, `AGENTS.md` (links; never `auth.json`) |
| `opencode` | `XDG_DATA_HOME` | `opencode/auth.json` exists | — |
| `pi` | `PI_CODING_AGENT_DIR` | `auth.json` exists | `settings.json`, `extensions`, `skills`, `prompts`, `themes`, `AGENTS.md`, `SYSTEM.md`, `APPEND_SYSTEM.md`, `npm`, `git`, `trust.json`, `keybindings.json` (links; never `auth.json` or `models.json`) |
| `copilot` | none: a fresh `COPILOT_HOME` still authenticates (1.0.83), so a directory cannot choose an account | | |
| `hermes` | `HERMES_HOME` | `auth.json` exists | — |
| `goose`, `cline`, `qwen`, `agy`, `acp:` | none yet: unmeasured | | |

## Security and efficiency

- **The node's token never goes on argv.** Each node's bridge token reaches its harness through a
  declaration file or the environment. A lint rejects code that puts a secret on argv, and an
  end-to-end test reads the process table to confirm it.
- **Stored keys are never printed or logged.** A stored key's type redacts `Debug`,
  and credential files are written `0600`. marion creates its state directory `0700`, and the
  supervisor's socket checks each caller's uid.
- **A node cannot act as you on the supervisor's socket.** Every connection first says who it
  speaks for: you, by presenting the key in `<state>/operator.key` (created `0600`, never handed
  to a node), or one node, by presenting that node's token. A node's connection reads only itself
  and the nodes below it (lists, event streams and its own run are filtered to them, and any other
  node reads as unknown), and steers, attaches to or ends only the nodes below it; starting a root,
  resuming, quitting and answering permission requests are yours alone. The key is a file of your own user, so a node
  running with no OS sandbox could still read it; the supervisor therefore also refuses the key
  from any process running inside a live node's process tree. A node's token is checked the other
  way, against the node's own process tree, but that check only records today: a token presented
  from outside its node's tree is journaled (`ForeignPeer`) and named on the supervisor's log,
  and still accepted.
- **Each node has file and process limits.** Every node starts with at most 8192 open files and a
  4096-process cap on your user (`RLIMIT_NPROC`), never raised above what you already have.
  Raise them under `[limits]` (`max_open_files`, `max_processes`) in
  `~/.config/marion/config.toml`.
- **A repository cannot redirect your keys.** Providers come only from your user-level config;
  a repository's `.marion/` is never read for them.
- **A repository cannot run its own command, or widen a node, without your consent.** A
  `.marion/agents.toml` row with `harness = "acp:<command>"`, or one that sets an
  authority-widening key (`approval_mode`, tools past `read`, `prompt_prefix`, `provider`,
  `credentials`, `profile`), runs only after `marion trust allow` has recorded the file's exact
  bytes, and any edit revokes that. There is never a prompt.
- **A model cannot run a program by naming it.** A `spawn` from a node or an MCP client may name
  `acp:<command>` only for a command you listed in `~/.config/marion/acp.toml`; your own
  `marion run acp:<command>` needs no listing.
- **Canned and endpoint nodes run in marion's own sandbox.** A node writes only its workspace,
  its `TMPDIR`, its agent dir and the few paths its harness measured it needs (macOS Seatbelt
  through `sandbox-exec`; Linux Landlock ABI 2 or later). Reads, commands and the network are
  unchanged. This covers claude, codex, opencode, copilot, goose, qwen and pi; cline,
  ACP agents and agy are not yet measured under it. On your own login a node runs exactly as its
  harness normally does, in that harness's own permission or auto mode; marion adds no sandbox
  there, since the home and the login are yours. `marion doctor` says whether this host can
  sandbox nodes, and `MARION_SANDBOX=off` turns it off, which also drops the containment it gives.
- **An agent never starts one with more authority than its own.** marion compares the two on
  every axis before the child exists: a parent that cannot write or run commands cannot start
  one that can, a sandboxed agent cannot start one with no sandbox (codex is always sandboxed,
  and every row above is on a canned or endpoint tree; so a codex may start a claude child
  there, but not on your own login), a child cannot take an approval mode its parent lacks, and its writable scope stays inside its
  parent's. The built-in `*-orchestrator` planners are the one exception on writing: they write
  nothing themselves and exist to start implementers, still bounded by containment, scope and
  approval mode. Any other read-only agent starts only read-only ones. That includes a session
  you started in a read-only mode, such as `marion claude --permission-mode plan` or `marion codex
  --sandbox read-only`. marion sees only the flags you launched with: a mode you switch to inside
  the session (claude's shift-tab) or set in the harness's own config is invisible to it. The
  refusal names the axis and the fix: `marion run --allow-wider-children`, or `[delegation]
  allow_wider_children = true` in `~/.config/marion/config.toml`. Only you can opt in, and every
  child it lets through is journaled and marked on its row.
- **An idle supervisor barely wakes up.** marion waits on events instead of polling. An idle supervisor with no
  running nodes measured 0.4 context switches per second, down from 264. The release binaries
  are 2.7 MB (`marion`) and 4.6 MB (`marion-supervisor`) on arm64 macOS.
  `scripts/perf-idle.sh` reproduces the measurement.

## Harness detail

"Pin" is the oldest version whose evidence is on record, not a ceiling; the test suite admits
newer versions once they pass the conformance battery (`scripts/conformance.sh`; the nightly
canary lists every release that does), and `marion doctor` measures whatever is installed at
runtime, saying whether a newer one passed. `marion doctor --try` also runs one small real task
per harness on your login, which makes a model call.

| harness | admitted | headless shape | resume | a steer reaches it | native lane |
|---|---|---|---|---|---|
| `claude` | 2.1.220 – 2.1.301 | `-p` stream-json, or a pane | `--resume` | folded into the running turn | yes |
| `codex` | 0.146.0 – 0.159.2 | `app-server` turns over JSON-RPC, or a pane | `thread/resume` | folded into the running turn (`turn/steer`) | yes |
| `opencode` | 1.17.3 – 1.18.33; 2.2.6 and 2.3.0 pass locally | 1.x: `run --format json`; from 2.0.0: `acp` (the `acp:opencode` lane) | 1.x: `--session`; 2.x: `session/load` | 1.x: next generation; 2.x: queued, sent as the next prompt (native: pasted) | yes |
| `pi` | 0.80.2, 0.99.1 | `--mode rpc`; marion's tools through its own `-e` extension | `--session` | folded into the running turn | yes |
| `copilot` | 1.0.83, 1.0.89 | `-p` | `--resume=` | next generation (native: pasted) | yes |
| `qwen` | 0.23.0, 0.24.7 | `-p` stream-json | `--resume` | next generation | disabled: interactive surface unmeasured |
| `goose` | 1.49.0 – 1.52.0 | `run -t` | no | no | disabled: interactive surface unmeasured |
| `cline` | 3.0.61, 3.0.66 | prompt + `--json` | no | no | disabled: interactive surface unmeasured |
| `agy` (Antigravity) | 1.2.8 | `-p` stream-json; needs your own `permissions.allow` rule for `mcp(marion/*)`, which marion never writes | `--conversation` | next generation | disabled |
| `hermes` | 0.22.2, read from source; conformance pending | `chat -q` stream-json, on your own login only | `--resume` | no | disabled |
| `acp:<command>` | n/a | the Agent Client Protocol | `session/load` where offered | per agent | — |

A Hermes child is configured not to adopt your Codex CLI or Claude Code login, whose refresh
tokens are single-use (read from the 0.22.2 source; not yet measured): marion points
`HERMES_MANAGED_DIR` at a scope of its own whose `config.yaml` sets
`auth.adopt_external_logins: false` and declares marion's server, and the rest of your Hermes
config stays as it is. That scope would hide an administrator's `/etc/hermes` or your own
`HERMES_MANAGED_DIR`, so marion refuses to launch Hermes while either exists. Until that switch
is measured, Hermes is held: marion refuses every launch of it, whether from an agent type naming
`harness = "hermes"`, an `acp:` command or `marion doctor --try`, and only reads its version.

On your own login a pi child runs on your agent dir as you configured it: your extensions, skills,
prompts and packages load, and marion adds only its own `-e` extension. Canned pi keeps them out
(`--no-extensions`).

Known gaps: a pi child cannot call `spawn`, and is offered no tool your extensions register (pi's
`--tools`, which marion always names, also governs extension tools); agy has
no canned route, so it is tested only live; `opencode run` names its session only once its first
response streams, so a node whose supervisor dies during its first request has nothing to resume.

A headless `opencode` node picks its lane from the installed release: below 2.0.0 it runs
`opencode run`, from 2.0.0 `opencode acp`, with the same type, name, approval, read-only denials
and isolation (conformance 2026-11-16 on 2.2.6 and 2.3.0, where `run` fails P-tools and `acp`
passes every probe). On the 2.x lane a type's `tools` are enforced by opencode itself: each tool
the list leaves out is denied in the node's own opencode config (`permission`), so it is not
offered and a call to it is refused (`write` and `edit` share one switch there, so naming either
keeps both). On 1.x `opencode run` accepts the same lists without narrowing anything. A named
opencode profile works on both lanes, and a canned node runs inside marion's sandbox on both. A
provider endpoint (`provider:model`, from `marion key add`) is refused by name on the 2.x lane,
which has no endpoint recipe yet; a pane is unchanged. `marion doctor`'s opencode node row
describes the lane the installed release runs on, with that lane's surfaces and capabilities.

### opencode against claude and codex

opencode is tested in all three of its shapes; the `run` column is the 1.x headless lane and the
`acp-opencode` column is also what a headless `opencode` node runs from 2.0.0. Each `yes` is a test that drives the real binary
against the canned provider, or for `status` and usage a reader held to a real capture
(`MILESTONES.md`, s36):

| | `claude` | `codex` | `opencode` (`run`) | `acp-opencode` | `marion opencode` |
|---|---|---|---|---|---|
| child: spawn, report, worktree, verification, landed branch | yes (verification and branch untested) | yes | yes | yes (verification on a fake agent) | — (a root) |
| parent: `spawn` reaches marion, contract comes back | yes | yes | yes | yes | yes |
| a steer reaches it | mid-turn fold | mid-turn fold | next generation (`--session`) | queued, sent as the next prompt | pasted |
| a background child's end reaches it | next turn | next turn | next generation | next prompt | pasted |
| resumed after the supervisor is killed | unit-tested only | yes | yes | yes (`session/load`) | — |
| `status` shows its recent calls; usage read | yes | yes | yes (reasoning counted) | yes | — (no stream) |
| an expired child leaves no tool process | — | yes | yes | yes | — |
| marion's tools approved at launch | `--allowedTools` | declaration key | declaration key | answers the ask | declaration key |

### A harness marion does not ship

A CLI marion has no row for can be given one in a TOML file,
`~/.config/marion/harnesses/<name>.toml`: its program and argv, its environment, how marion's tools
are declared to it, how it is kept from updating itself, how a headless node is approved, how a
second turn reaches it. `crates/marion-harness/tests/fixtures/rows/` holds two worked examples,
row files that are the built-in `qwen` and `goose` rows byte for byte. Every marion command loads
the directory; a file is refused, and the command says why on stderr, when it is not yours alone
(owned by you, writable by no one else), when its name is one marion ships or has retired, when it
states no `updates` policy, when an API key or the node token would ride argv, or when it breaks
any invariant a built-in row is held to.

```sh
marion harness list                        # every row file, loaded or why not
marion harness check ./mytool.toml         # check one as it would load, and say what it runs
```

A row file's stream is read by a built-in row's grammar (`stream = "builtin:goose"`); an agent
type names the row's harness as it names any other (`harness = "mytool"`).

A repository can carry rows too, in `.marion/harnesses/<name>.toml`. marion loads one only after
`marion trust allow <file>`, which shows the program, its argv and environment, the approval and the
update policy, and trusts those exact bytes; any edit revokes it, as for agent types and workflows.
Your own row by the same name wins, and the repository's is refused naming both files.

A row marion does not ship has no pinned versions behind it, so its evidence is the conformance
battery, run against marion's canned endpoint ($0, nobody's login):

```sh
scripts/conformance.sh --harness mytool     # loads ~/.config/marion/harnesses/ first
```

It records `<state>/conformance/mytool-<version>.json`. The row is *admitted* when P-version,
P-launch, P-tools and P-approval pass and every other probe passes or is unsupported by the row's
own declaration. A row that runs every tool unasked says so instead of naming a grant
(`[approval] approve-all = "<what was measured>"`, as goose and pi do): P-approval is then
unsupported rather than failed, the row can still be admitted, and doctor warns that only the
node's sandbox and containment bound it. A row that names a grant which does not hold fails.
`marion doctor --harness mytool` shows the file the row came from and whether it has changed since,
each strategy the row declares none of, and that result. Admission is advice: a launch never waits
on it. (The `goose` row's TOML twin runs the battery to the built-in's verdicts, cell for cell.)

### ACP agents

Any ACP agent runs through `acp:<command> [args…]`. These have a refinement row, probed on
2026-09-27 (S33, `tests/fixtures/s33-acp-agents/`) without an account marion made or a login
marion ran. "Opened" means `session/new` answered with a session; *provider* means it opened only
once pointed at a model provider through its own configuration. **Refused** rows got as far as
`initialize` and no further, and have no built-in type.

| row | command | built-in type | session/new | notes |
|---|---|---|---|---|
| `opencode` | `opencode acp` | `acp-opencode` | opened | tool call measured; canned recipe; title agent off so usage counts every request; battery passes on 2.2.6 and 2.3.0 (1.18.33 fails activity) |
| `claude-acp` | `npx -y @agentclientprotocol/claude-agent-acp@0.66.0` | `acp-claude-acp` | opened (your claude login) | tool call measured; live file write 2026-09-27 |
| `codex-acp` | `codex-acp` | `acp-codex-acp` | opened (your codex login) | tool call measured; live file write 2026-09-27 |
| `copilot` | `copilot --acp` | `acp-copilot` | opened (your login) | bridge only through `--additional-mcp-config` |
| `kilo` | `kilo acp` | `acp-kilo` | opened, no account | a prompt needs a Kilo login or provider |
| `qwen` | `qwen --acp` | `acp-qwen` | opened, *provider* | turn run against a local endpoint; MCP tools deferred behind `tool_search` |
| `goose` | `goose acp` | `acp-goose` | opened, *provider* | turn run against a local endpoint |
| `fast-agent` | `fast-agent-acp -x` | `acp-fast-agent` | opened, *provider* | real bridge call against a local endpoint |
| `vibe` | `vibe-acp` | `acp-vibe` | opened, *provider* | no turn run |
| `vtcode` | `vtcode acp` | `acp-vtcode` | opened | needs `VT_ACP_ENABLED=1` or `[acp]` in its config; no turn run |
| `auggie` | `auggie --acp` | — | **refused** | `auggie login` (account); held, so no launch of it runs |
| `qoder` | `qodercli --acp` | — | **refused** | `qodercli login` (account) |
| `cline` | `cline --acp` | — | **refused** | wants an ACP `authenticate` first |
| `pi-acp` | `pi-acp` | — | **refused** | shim/pi version skew |
| `hermes` | `hermes acp` | — | not probed | read from the 0.22.2 source; held, so no launch of it runs |
| `cursor` | `agent acp` | — | not probed | read from the 2026.10.16 source; held, so no launch of it runs |

An ACP agent that runs a built-in harness's binary (`acp:goose`, `goose acp`, or a full path to
goose) reads that harness's repository config, listed above. ACP passes no switch to keep it out,
so in an untrusted repository holding any of it every launch of the agent is refused, whatever
provider it runs on, until you trust the repository. That holds even where the config is your own:
`acp:pi-acp` is refused in an untrusted repository holding `.pi/`, though the built-in `pi` row
would load a copy that is yours, and `acp:claude-acp` is refused for `.claude/settings.json` or
`.mcp.json` the same way, until you run `marion trust allow --repo` there.

Any command that runs Hermes (`hermes`, `hermes-acp` or `hermes-agent`, by any path) is held as
the `hermes` row is, and once the hold lifts carries its switch against adopting your Codex CLI or
Claude Code login. marion cannot see Hermes behind a wrapper such as `npx`, `uvx` or `python -m`,
so a command spelled that way is neither held nor guarded.

Cursor's CLI is held the same way: by id, as `agent acp` or `cursor-agent acp`, or by any path to
either. `agent` is a common name, and before launch the program name and its `acp` argument are
all marion can see, so any `agent acp` is taken for Cursor's: held, refused in an untrusted
repository with Cursor's config, and refused a budget. `agent` without `acp` is not. To
run another tool called `agent` over ACP, start it under another name (a wrapper script or a
link). Once Cursor's hold lifts, `marion-supervisor doctor --acp-command "agent acp"` will also say
when the binary behind the name answers `initialize` as some other agent, which Cursor's does not.
Once the hold lifts it runs on your own login — `agent login`, `CURSOR_API_KEY` or
`CURSOR_AUTH_TOKEN` — and marion never sends the `authenticate` request that would open Cursor's
browser login. Cursor reports no token usage over ACP, so a budget on it is refused. An
untrusted repository holding `.cursor/hooks.json`, `.cursor/mcp.json` or a `.claude/settings`
file refuses its launch, because Cursor runs them without asking.

auggie is held by every route too. Once the hold lifts it runs on your own `auggie login`, with
its auto-update off (`AUGMENT_DISABLE_AUTO_UPDATE=1`), and a budget on it is refused,
since it reports no token usage over ACP. An untrusted repository holding
`.augment/settings.json`, `.augment/settings.local.json` or `.mcp.json` refuses its launch.

marion grants an ACP agent's permission request only for a tool call, and only within the
node's grant: a call the agent announced in a `session/update`, or one the request itself
describes with a tool kind, its input, content or locations. Any other request, such as
auggie's ask to upload the workspace for indexing, gets the agent's own reject option, or is
cancelled when the agent offers none.

`marion doctor --harness acp` probes every row and names the MCP transports each
agent advertises; `marion-supervisor doctor --acp-command "<cmd>"` probes your own agent and says
when it turns out to be one of these rows.

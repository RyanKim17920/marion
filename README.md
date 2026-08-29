# marion

A meta-harness: run any agent harness, on any model, as a first-class subagent of any other
harness — with one UI over the whole tree.

```
Agent(harness, model, tools, prompt, …) -> handle
handle: observe · steer · interrupt · result
```

**Status:** design complete, **spikes S1–S6 all resolved**, **M1, M2, M4 and M5 [done]**, and
**M3 [partial]**. The delegation hop runs end to end: `spawn` creates a git worktree,
launches a real `codex exec` against the canned provider, the child edits a file and calls `report`
through marion's own stdio MCP bridge, and marion returns a task contract derived from git — with
detective scope enforcement demonstrated on an out-of-scope write. Native command execution is not
yet accepted for Claude panes: `0a12733` makes `Read,Write` available while preapproving only
Marion verbs, but exact Claude 2.1.246 runs disagreed about whether `Write` waits for an operator
decision. No manual-mode flag, permission canary, or large permission E2E landed. M3 is paused until
policy, input, and runtime causality are deterministic; its permission proof and recorded 10-minute
session remain outstanding. Start at the milestone ledger for the evidence and remaining work.

---

## Read these, in this order

| file | what it is |
|---|---|
| `MILESTONES.md` | Goals, principles, verified harness facts. The *what* and *why*. |
| `docs/specs/2026-07-31-marion-design.md` | Technical design, **rev 3**. The *how*. §12 lists everything that was retracted or corrected. |
| `tests/fixtures/s1..s5/` | Recorded streams from the five spikes. The seed of the L2 regression suite. |
| `info.md` | Raw research notes that preceded the design. Superseded; background only. |

Where the first two disagree: `MILESTONES.md` wins on *what*, the design doc on *how*.
Operational detail is deliberately **not** duplicated between them — that duplication is what
caused them to drift apart once already.

## Ground rules that are easy to get wrong

Each was learned the hard way. Full detail in `MILESTONES.md`.

1. **Control is config-time, not runtime.** marion controls harnesses by owning their launch
   configuration, never by parsing a pty. The pty is a display device.
2. **Never re-open a session; never stop holding a *running* one.** Every harness's `resume` starts
   a new process against a single-writer transcript. "Opening" a running subagent is a view switch,
   never a connection event. (Reaping an *idle, resume-authorized* node is the one sanctioned
   exception; an idle node without proven resume authority stays live and is detached.)
3. **marion must enforce single-writer ownership.** Neither Codex nor Claude Code locks a session;
   concurrent opens diverge silently. Current ACP replay quarantines conflicts only after durable
   evidence; no shipped resume path prevents a simultaneous second live open yet.
4. **Agent types are launch specs, not personas** — a record that compiles to argv + env + config.
   The harness is just a field.
5. **Direct-MCP spawn is the primary delegation path**, not the Claude Code Agent-tool shim.
6. **Capabilities are resolved and rendered, never assumed.** Degrade visibly.
7. **The supervisor outlives the UI.**
8. **Delegation must be auditable** — every hop produces a task contract, with acceptance criteria
   authored *before* the run.
9. **A node is not done while its children run, and a status update is not a delivery.** A
   non-terminal child never enters the parent's context. This is the bug that makes a subagent
   waiting on *its* children ping its parent with a non-answer.
10. **Never hand back something that needs a monitor to interpret.** A task handle plus "go poll"
    means the supervisor lost ownership — fix it there, don't add a status endpoint.

## Trust the docs, but check the version

Claims are stamped: Claude Code **2.1.220** · opencode **1.17.3** · Gemini CLI **0.53.0** ·
Codex CLI **0.145.0/0.146.0** (stamped per claim; the local install moved mid-research).

These tools auto-update and break things. In one day: Gemini moved thirteen minors, Codex updated
itself when a scripted Enter hit its startup prompt, and Codex had already removed
`wire_api = "chat"` entirely.

**Design doc §12 lists forty claims that were retracted or corrected** (fifteen from the
research itself, twenty-five more from audit rounds 5-19 and spike S6 that read the docs against the fixtures and
against the installed binaries) — several stated
confidently before being disproved, and one area (terminals) that was corrected, over-corrected,
and corrected again. Treat anything marked
**UNVERIFIED**, and everything in design doc §11 (Open questions), as a hypothesis. Re-verify with
`claude --version`, `codex --version`, `gemini --version`, `opencode --version`.

## The spikes — S1–S5 resolved 2026-07-31, S6 resolved 2026-08-01

| spike | answer |
|---|---|
| **S1** Claude Code from raw Rust | Drivable, interrupt included (`control_response` in 0.5 ms). **No TS sidecar.** The channel is bidirectional — that is how permission prompts arrive. *(Proven over pipes; pty re-confirmation and a real `can_use_tool` round-trip both owed in M1.)* |
| **S2** Terminals and scrollback | Claude Code uses the **alt screen** for its whole session (so needs no scrollback). Codex uses the main screen, entering alt only for the `/diff` pager. Real hazard is `CSI 3J` on every Codex resize — marion intercepts it. |
| **S3** Codex app-server lifecycle | Never reaped; the earlier "reaping" was most likely our own tooling. But **unsubscribed threads unload after 30 min.** |
| **S4** Stop-hook re-prompt | Works on both via `{"decision":"block","reason":…}`. **Codex hooks fail silently until trusted.** |
| **S5** Late-join subscription | `thread/resume` **is** subscribe. Mid-turn attach works. Approvals fan out to all subscribers — marion must not race a human. *(The fan-out and first-answer-wins semantics are read from source, **not measured**: no probe exercises an approval. Owed when the codex adapter lands.)* |

**S6 is resolved** (`tests/fixtures/s6/`), and it answered all three questions with a canned
provider and a real stdio MCP server — no model call, no API key. **`codex exec` hosts MCP
servers**, so marion's `report` return path exists and **M1 takes the primary branch**; `exec --json`
emits `file_change` items with absolute paths; and `--output-schema`/`--output-last-message`
delivers the document verbatim, with `strict: true` added by codex.

The finding that changed M1 was incidental: **Codex 0.146.0 runs *code mode*** — no top-level
`tools` field at all, tools reaching the model as JavaScript inside a `custom` `exec` tool, so a
real model writes `await tools.mcp__marion__report({…})`. Both the flat and namespaced spellings
are real, at different layers (design §3.1 item 1). marion's canned scripts can still use a plain
`function_call` with `namespace: "mcp__marion"`, which is proven to execute.

The most consequential finding was incidental: **`CLAUDE_CONFIG_DIR` isolation breaks OAuth**,
because the Keychain entry is keyed to the real config dir. Config isolation and subscription auth
are mutually exclusive for Claude Code children.

## Current milestone status

M1's disposable vertical slice is complete: a real `claude` root calls
`mcp__marion__spawn`, a real `codex` child edits a file in a worktree and reports, and the parent
receives the structured task contract through marion's `report` tool over MCP. M2's supervisor
split, M4's fan-in, and M5's ACP breadth and capability-degradation criteria are also complete.
M3 remains partial; its exact remaining criterion and evidence live in `MILESTONES.md` and are
deliberately not duplicated here. Permission work is paused at the committed pane/headless
preapproval split, before either a deterministic permission acceptance or the manual recording.

In `marion tree`, `i` requests cancellation of the selected live ACP child. The row changes only
after journal-backed `Exited(Cancelled)` truth; non-live and non-ACP rows remain unavailable.
Steer/resume implementation remains deferred while this narrow operator path is exercised on real
work.

Three debts fell due in M1, all of them designed on decompilation rather than measurement, and all
three are now paid: the pty re-confirmation of S1's protocol (**S11**, `tests/fixtures/s11/`), a
live `SubagentStop` check (**S10**, `tests/fixtures/s10/`), and a real `can_use_tool` round-trip
(**S9**, `tests/fixtures/s9/`) — the inbound half of Claude Code's control channel, which the whole
permission path depends on. Each was measured against the canned provider at zero cost. What each
one *changed* is recorded in design §11 items 1, 2 and 14; item 14 is only partially closed, since
hook callbacks and `request_user_dialog` remain unmeasured.

## Stack

Rust. `pty-process` 0.5.3 (`features = ["async"]`) · `alacritty_terminal` 0.26.0 ·
`ratatui` 0.30.2 + `insta` 1.48.0 · `agent-client-protocol` 2.0.0 · `wiremock` 0.6.5.
`vt100` 0.16.2 is a **dev-dependency of `marion-term` alone** — evidence for §11 item 10, never a
component; marion ships one VT and it is alacritty's.
Rationale and rejected alternatives in `MILESTONES.md`.

## Deterministic packaged provider

`marion-canned` binds loopback and prints its selected base URL on stderr. Its original script is
unchanged when `MARION_CANNED_SCENARIO` is absent. Its packaged delegation scenarios are strict
and finite. The Codex-to-Codex scenario runs as follows:

```sh
MARION_CANNED_PORT=0 \
MARION_CANNED_REQLOG=/tmp/marion-requests.jsonl \
MARION_CANNED_SCENARIO=codex-root-codex-child \
target/debug/marion-canned

marion run codex-impl --canned --base-url <printed-base-url> \
  --prompt 'MARION-CANNED-CODEX-ROOT-7ad1: delegate the canned M1 task.'
```

The scenario composes the existing Codex `RootScript` with the existing default Codex child
patch/report/final script. A second scenario drives exactly one real Codex root, one real OpenCode
child, and one real Gemini grandchild:

```sh
MARION_CANNED_PORT=0 \
MARION_CANNED_REQLOG=/tmp/marion-recursive-requests.jsonl \
MARION_CANNED_SCENARIO=codex-root-opencode-child-gemini-grandchild \
target/debug/marion-canned

marion run codex-impl --canned --base-url <printed-base-url> \
  --prompt 'MARION-CANNED-RECURSIVE-ROOT-31de: run the recursive canned task.'
```

The integration preflights the admitted installed Codex version and records exact OpenCode and
Gemini child versions. The root journal currently records its harness version as `unknown`; that
remaining audit limitation is not a claim that the root ran an unverified binary. Empty or unknown
scenario values fail before a listener or request log is created.

A third scenario drives a real Codex root into the isolated Claude ACP child. Put the package's
direct executable on `PATH`; marion does not launch it through `npx`:

```sh
export PATH="/path/to/package/node_modules/.bin:$PATH"
command -v claude-agent-acp
claude-agent-acp --version  # must print exactly: 0.66.0

MARION_CANNED_PORT=0 \
MARION_CANNED_REQLOG=/tmp/marion-acp-claude-requests.jsonl \
MARION_CANNED_SCENARIO=codex-root-acp-claude-child \
target/debug/marion-canned

marion run codex-impl --canned --base-url <printed-base-url> \
  --prompt 'MARION-CANNED-ACP-CLAUDE-ROOT-7f41: run the isolated ACP child task.'
```

The child launch requires the direct `claude-agent-acp` program to report exactly `0.66.0`, then
requires `initialize` to identify `@agentclientprotocol/claude-agent-acp` version `0.66.0` before
opening a session. In the shipped integration test's package environment, that shim resolved
`@anthropic-ai/claude-agent-sdk` 0.3.220 and its nested Claude 2.1.220. Those two versions are
environment-qualified integration provenance only, not runtime pins or guarantees.

## Install the commit gate — one step, do it on clone

```sh
git config core.hooksPath .githooks
```

That is the whole install. `.githooks/pre-commit` runs **L4.5** (design §8) — the self-hosted TUI
driver: `TestBackend` + `insta` + `assert_scrollback_lines` over the committed
`tests/fixtures/s2` captures, keyed on DECSET 2026 brackets. No processes, no network, no model,
about a third of a second.

It runs L4.5 **by name** and nothing else. §8 is explicit that **L7 must never gate a commit**, and
a blanket `cargo test` in a hook is how that happens by accident the day an L7 target exists. The
hook also reads back its own pass count and refuses to succeed if the target went missing or
shrank, because a gate that no-ops when its subject is absent is worse than no gate.

A snapshot diff means the rendered screen changed. Review it with `cargo insta review` and decide;
never accept blind. `*.snap.new` is gitignored so a failed run cannot leave a rival snapshot in the
tree.

## Before writing any test fixture

Recorded fixtures contain system prompts, repo contents, and anything secret that appeared in tool
output. They require a redaction pass and a pre-commit secret scan. Prefer recording against the
canned provider, never a real one. Design doc §7.1.

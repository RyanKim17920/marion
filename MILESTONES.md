# marion — Goals & Milestones

A meta-harness: run any agent harness, on any model, as a first-class subagent of any other
harness — with one UI over the whole tree.

> **Scope of this file:** goals, principles, verified harness facts, and **milestone status**.
> **Operational detail lives
> in `docs/specs/2026-07-31-marion-design.md` (rev 3) and is not duplicated here** — duplication is
> what caused this document to drift out of sync with the design once already. Where the two
> disagree, this file wins on *what* and *why*; the design doc wins on *how*.

## The core contract

```
Agent(harness, model, tools, prompt, …) -> handle
handle: observe · steer · interrupt · result
```

If a milestone doesn't make that primitive better, it isn't a milestone.

## Non-negotiable principles

1. **Agent types are launch specs, not personas.** A declarative record (`harness`, `model`,
   `effort`, `tools`, `isolation`, `prompt`) that *compiles* to argv + env + config + MCP
   injection. That compile step is the per-harness adapter contract.
2. **Control is config-time, not runtime.** marion controls harnesses by owning their launch
   configuration, never by parsing a pty.
3. **The pty is a display device.** Never a control plane.
4. **ACP is a floor, not a ceiling.** Prefer a harness's native control plane; ACP is the breadth
   tier.
5. **Capabilities are resolved and rendered, never assumed.** A static table keyed
   `(harness, version, surfaces)` from `marion doctor` is the ceiling. Validated runtime evidence
   may narrow it or be required before an agent-specific capability is published. Terminal-driven
   surfaces have no handshake and use the static table only. Degrade visibly.
6. **Vendor payloads are carried, never discarded.**
7. **The supervisor outlives the UI.** Killing the TUI must never kill running agents.
8. **Never re-open a session; never stop holding a *running* one.** Every harness's `resume` starts
   a new process against a single-writer transcript. marion holds each running child's channel from
   spawn. "Opening" a running subagent is a view switch, never a connection event.
   *Deliberately reaping an **idle, resume-authorized** node is the one sanctioned exception: the
   process dies, the ownership claim is retained, and the node stays resumable. An idle node whose
   resume authority cannot be proved stays live and is detached instead.*
9. **Direct-MCP spawn is the primary delegation path.** The parent calls marion's `spawn` tool (spelled per harness; design §3.1 item 1) and
   receives a structured task contract. The Claude Code Agent-tool shim is optional sugar — it
   launders results through an extra LLM turn and costs a full ~462 MB process per child.
10. **Delegation must be auditable.** Every hop produces a task contract: ownership, base commit,
    acceptance criteria authored *before* the run, declared writable scope checked against observed
    writes, verification evidence, and the resulting diff. Prose from a foreign agent is not a
    result.
11. **A node is not done while its children are running, and a status update is not a delivery.**
    Completion is explicit *and* descendant-gated: an agent may deliberately report early (marked
    as such, with the still-live children listed), but it may not exit without choosing. *This
    binds nodes that **owe a result**. A root owes none — no requester, no contract — so its exit
    is accepted directly **once no descendant is live**, and it is never given a report tool at all
    (design §7.6 step 1). A root that stops with live descendants is still held, and can land
    `held_to_timeout` — descendant-gating binds it exactly as it binds any other node.* Crucially,
    a non-terminal child **never enters the parent's context** — status flows to the tree/UI only.
    The harm this prevents is real and observed: in Claude Code a subagent waiting on its own
    children stops its turn, a completion notification fires, and the parent reasons over a status
    message as though it were a result. **marion can gate this correctly where a single harness
    cannot**, because it owns the whole tree including children running in other harnesses.
12. **Never hand back something that needs a monitor to interpret.** Integrations without lifecycle
    ownership return a task handle and polling instructions — each reinventing a task-id format, a
    status command, a cadence, and a caller obliged to poll. When that caller is a model, the
    monitor is unreliable by construction: a handle in the result slot is indistinguishable from an
    answer. Because marion's supervisor owns each child end-to-end, `spawn` can block, `wait` is a
    real primitive, and the tree is already live. **If marion ever returns a handle plus "go check
    status", the supervisor has lost ownership of something — fix it there.**

## Topology

Star, not mesh: 1→N fan-out and N→1 fan-in. Every edge has a parent. A node may address only its
own descendants and its parent; sibling addressing is denied unless explicitly granted.

---

## Verified harness facts

Version-stamped. **Re-verify before relying on anything here** — these tools auto-update and break
things. In one day of research, Gemini moved 0.40.1 → 0.53.0, Codex 0.145.0 → 0.146.0 (a scripted
Enter hit its update prompt mid-experiment), and Codex removed `wire_api = "chat"` outright.

Baseline: **Claude Code 2.1.220 · opencode 1.17.3 · Gemini CLI 0.53.0 · Codex CLI — 0.145.0 for S3
and the alt-screen/`/diff` capture, 0.146.0 for S5**. (The 0.146.0 captures contain no `?1049h` at
all; the alt-screen evidence is the 0.145.0 file.) Qwen Code and Amp claims are **unstamped and unverified locally**.

**A version here names the binary a behaviour was measured on, not the binary that will run.** The
installed `claude` on this machine is **2.1.246**, not the 2.1.220 stamped above and throughout this
file. `5792140` replaced the exact pin with a **set** — `marion_testsupport::PINNED_HARNESSES`, the
one table every version check in the workspace reads — whose **entry zero never moves**, because
entry zero is what the prose claims, and whose tail carries versions since observed green with the
evidence beside each. After `90267a9`, claude's exact set is `["2.1.220", "2.1.222", "2.1.223",
"2.1.224", "2.1.225", "2.1.226", "2.1.246"]`; codex's remains `["0.146.0", "0.146.1",
"0.147.0"]`, while gemini and opencode each pin exactly one. Read "2.1.220" as *"the version the
turn-one `\"tools\":[]` shape and the `tests/fixtures/s9` `can_use_tool` frame were captured from"*,
not as the only accepted binary.

**Claude 2.1.246 admission (`90267a9`, measured 2026-08-26).** The exact binary passed the 17/17
cross-product and a bare workspace run of 68 top-level suites / 1,828 tests, then the canned,
loopback, fake-token, no-vendor-auth, $0 S10, S11, S14 and S16 probes. S10/S11 were compared with
committed 2.1.220 captures; S14/S16 with committed 2.1.222 captures. S14's six explicit `--tools`
cells were stable. Its equal absent/default surface broadened in the body from 11 to 27 tools while
`system/init` narrowed from 28 to 27 tools, but that default is unreachable because both shipped
Claude compilers always emit explicit `--tools`. The prior admitted 2.1.226 binary was unavailable,
so this is not an exact 2.1.226 side-by-side or timing claim. Nothing was re-recorded; the detailed
evidence stays beside
the accepted set in `marion-testsupport` rather than being duplicated here.

**How fast this goes stale, now that there is a rate rather than an anecdote.** On 2026-08-06 two
of the four pinned harnesses auto-updated underneath a single session — codex 0.146.0 → 0.146.1 in
the morning, claude 2.1.222 → 2.1.223 in the evening — and in the four days of S1–S17 the four
binaries moved seven times between them. **Assume a pinned version has days of life, not months**,
and read a red pin as the ordinary weather rather than as an incident. The maintainer's move is
fixed and is not "widen the set": re-run the probes that a green suite would *not* re-run, compare
against the committed captures, and add the version with what was compared beside it. The gap that
makes this necessary is that only `tests/fixtures/s9` and codex's `s6`/`s7` shapes are asserted by
a test at all — `s10`, `s11`, `s14` and `s16` are prose, and `child_stream`, `child_events` and
`node_attach` drive real harnesses without going through the gate — so a green suite is always the
weaker half of the evidence. Two conveniences make the re-measurement cheap and are worth
preserving: every spike keeps a runnable probe under `spikes/`, and an old release can be selected
through a repointed symlink when it remains available, so **an old-release side-by-side is
conditional, not an admission guarantee**. That is how s11's `system/hook_progress` divergence was
told apart from a protocol change — and, on 2026-08-07, how 2.1.223's supposedly widened SIGKILL
grace was found to be machine load after all: re-run on the same machine an hour apart, 2.1.223
gave 347–549 ms and 2.1.224 gave 363–458 ms, so the 477–539 ms attributed to 2.1.223 was never a
version property.
**Two runs one minute apart are enough to separate versions but not enough to separate a version
from the machine** — where the reading is a duration rather than a shape, take the spread on both
versions before attributing the difference to either.

**Session ownership.** Neither Codex nor Claude Code locks a session. Two concurrent `codex resume`
processes on one id both start and neither is refused; writes are `O_APPEND` so records survive,
but the two conversations diverge irreconcilably (Codex rollout records carry `turn_id` and no
parent pointer). **marion must enforce single-writer itself.**

**Spawn surfaces.** Four presets — `shared` (typed control *and* a live native TUI; Codex today),
`headless`, `interactive`, `opaque` — over three independent axes (control transport, display
surface, observation sources). `shared` is preferred wherever it exists.

**Terminals.** Claude Code uses the **alternate screen** for its entire session, so it needs no
scrollback handling. Codex uses the main screen — so all scrollback work is a Codex concern — and
erases scrollback (`CSI 3J`) on every resize, which marion must intercept. Codex does enter the alt
screen transiently for full-screen overlays (the `/diff` pager), so buffer switching mid-session is
required. Both harnesses emit terminal probes but **different sets** — Claude Code sends DA1 and
XTVERSION; Codex sends DA1, CPR, and OSC 10/11. marion answers all of them, but our own fixtures
show both proceeding without any answer, so this is prudence, not a requirement. **That is a
statement about the TUI path only:** measured 2026-08-03 (S11), **headless `claude -p` emits no
probes at all** — on any of four fd topologies, including one where it owned the pty as its
controlling terminal.

**⚠ A pty changes the *framing* of a harness's stdout, not its protocol — and `claude -p` refuses
a pty stdin outright.** *(Claude Code 2.1.220, macOS darwin 25.5.0, spike S11, 2026-08-03,
`tests/fixtures/s11/`.)* Replaying S1's interrupt script verbatim over a pty gives an **identical
frame sequence and 36 of 36 non-delta frames byte-identical** to the pipe run. But the same bytes
arrive as **139 reads on a pipe (largest 46,515 B, none fragmentary) and 230 on a pty (largest
1,024 B, 40% of them containing no line terminator)** — so **any consumer of a harness's stream
MUST buffer and split on frame boundaries and MUST NOT treat a read as a frame**; that code is
correct on a pipe and broken on a pty. The `\r` a pty adds is `ONLCR` and is a **separate**
mechanism from the chunking — clearing `OPOST` removes every `\r` and leaves the read count
identical — so fixing the `\r` fixes nothing about the framing. Separately, **a launcher MUST NOT
give a headless node a pty on stdin**: `claude -p` exits **1** with *"Input must be provided
either through stdin or as a prompt argument when using --print"*, isolated to `isatty(stdin)` by
a pty-stdin/pipe-stdout capture. Design doc §5.2, §6.4, §11 item 1.

**Codex app-servers are never reaped**, but **unsubscribed threads unload after 30 minutes** and
`thread/start` does not materialize a rollout. `thread/resume` is the subscribe mechanism.

**Stop hooks can re-prompt a stopping agent** on both harnesses via
`{"decision":"block","reason":…}`. Codex hooks fail **silently** until trusted.

**⚠ `CLAUDE_CONFIG_DIR` isolation breaks OAuth** — the macOS Keychain entry is keyed to the real
config dir. Config isolation and subscription auth are mutually exclusive for Claude Code children,
which makes the fileless launch path load-bearing rather than merely preferred.

**⚠ `CODEX_HOME` isolation breaks auth too, but is recoverable.** Codex keeps its credential in a
plain `0600` `auth.json`, **not** the Keychain, so copying that one file into the isolated dir
restores auth completely — the fileless path is **not** load-bearing for Codex. The price is that
every seeded node holds a live copy of the user's OAuth tokens: per-node dirs are `0700`, never
uploaded or archived, and shredded on teardown. Still open: refresh-token rotation across copies,
and `GEMINI_CLI_HOME`, which may behave like Claude Code rather than like Codex.

**⚠ Claude Code connects `--mcp-config` servers asynchronously and does not hold the first turn
for them.** *(Claude Code 2.1.220, macOS darwin 25.5.0, measured 2026-08-02 during M1.)* Its own
debug log says so. Against a **real** endpoint the race never shows — the model takes seconds, the
connect ~70 ms. Against a **canned or otherwise fast** endpoint the reply returns in microseconds,
the first request goes out with `tools: []`, `mcp__marion__spawn` is never offered, the provider
correctly reads a toolless request as the session-title request, and the root emits a title and
**exits 0 in 63 ms with no error anywhere** — a silent success that does nothing. This is a
property of the launch protocol, not of the canned provider, so **any launcher driving Claude Code
headlessly against a fast or mocked endpoint MUST gate the prompt**: withhold it until the bridge
has *flushed* its `tools/list` reply (the marker is written after the flush, not at process start),
then complete a `control_request`/`control_response` `initialize` round trip so the harness's event
loop has demonstrably run since — **no sleeps** — and refuse the run with a named error if the
marker never appears. Design doc §6.1 step 8.

**⚠ `codex exec` 0.146.0 leaks a background `git fetch` that outlives the process.** *(codex-cli
0.146.0, macOS darwin 25.5.0, measured 2026-08-02 during M1.)* It starts a curated-plugin-
marketplace clone into `$CODEX_HOME/.tmp/plugins-clone-*`; the fetch **survives the exec process**,
reparents to pid 1, keeps writing into the agent dir being torn down, and reaches the network on a
run premised on making no network calls. **It is not reapable after the fact** — the descendant
sweep enumerates before the child dies, and this is already an orphan by then — so a launcher
isolating `CODEX_HOME` **MUST** write `[features] plugins = false` into the child's `config.toml`.
Related to but **distinct from** the `setsid` tool-call escape (design doc §11 item 18): that one
is a tool-call child escaping the process group during a run; this one outlives the run entirely.

**`--setting-sources ""` suppresses plugins and user hooks — not slash commands, agents or
skills.** *(Claude Code 2.1.220, macOS darwin 25.5.0, measured 2026-08-02 during M1.)* With the
flag set, `system/init` still listed 15 slash commands, 5 agents and 15 skills, but **0 plugins and
no user hooks**. That is the pair that matters for isolation and cost, and MCP tools and the turn
were unaffected — but the design doc previously implied a clean sweep. **The counts are this
machine's configuration and are illustrative**; the durable finding is qualitative.

**`codex exec` resends the conversation: the Responses `input` grows with prior turns** — measured
`ninput = 7 → 9 → 11` across a three-turn child *(codex-cli 0.146.0, 2026-08-02)*. Not settleable
from `tests/fixtures/s6/`, whose request log is reduced and strips `input`.

Full protocol details, launcher requirements, and per-harness caveats: design doc §5–§6.

---

## Resource model

Measured 2026-07-30 on macOS 26.5.1 / arm64 / 24 GB. `ps -o rss` overstates ~2× by counting shared
clean pages — use `phys_footprint`.

| harness | marginal footprint | startup | idle CPU | fds |
|---|---|---|---|---|
| `codex app-server` | **53 MB** | **40 ms** | 0.20% | 40 |
| `claude` idle | 182 MB | 0.8–1.8 s | 0.33% | 25 |
| `claude` **active session** | **462 MB** | — | — | — |
| `opencode serve` | 175 MB | 350 ms | **1.15%** | 28 |
| `gemini` (2 procs) | 345 MB | 3.0 s | 0.00% | 97 |

Extrapolated for 1 Claude root + N Codex children with sessions loaded: **~200 on 32 GB, ~440 on
64 GB** — valid for the **direct-MCP path only** (an Agent-tool shim per child adds ~462 MB, ~9×),
and measured with MCP servers disabled. Memory binds before fds or process limits.
**Context accumulation, not process overhead, is the real driver** — an in-use session is ~2.5× a
fresh one. macOS compression absorbs idle fleets well: 8 idle Claude instances grew the compressor
473 MB while total anonymous pages *fell*, with zero swapouts — so dormant harnesses cost less than
their footprint suggests, though an actively-inferring one's working set stays resident.

Rules: rasterize only the visible pane; coalesce high-rate output from unwatched agents; **reap
resume-authorized idle nodes** (never running ones) keeping transcript and ownership claim; expose a
cross-harness concurrency cap. **Do not use SIGSTOP as hibernation** — measured, it saves no memory at all. Sole
exception: `opencode serve` busy-polls at 1.15%/core while idle.

---

## Any harness × any model — verified viable (2026-07-30)

Model choice is a **separate plane from control**. No harness has a client-side model allowlist,
and per-process isolation works everywhere, so two children of the same harness can run different
models simultaneously. Anthropic documents the gateway path and does not prohibit it. The reverse —
routing third-party clients through Pro/Max OAuth — is prohibited and enforced; never do it.

| Harness | Override | Per-child isolation | Proxy must serve | Difficulty |
|---|---|---|---|---|
| opencode | `provider{}` JSON | `OPENCODE_CONFIG_CONTENT` (inline) | **nothing** — speaks all 4 wire formats natively | trivial |
| Claude Code | `ANTHROPIC_BASE_URL` + `ANTHROPIC_AUTH_TOKEN` | `--settings` + `--setting-sources ""` / env (**not** `CLAUDE_CONFIG_DIR` — breaks OAuth) | Anthropic Messages, SSE mandatory | easy |
| Qwen Code † | `OPENAI_BASE_URL/_API_KEY/_MODEL` | `QWEN_HOME` | OpenAI Chat Completions | easy |
| Gemini CLI | `GOOGLE_GEMINI_BASE_URL` | `GEMINI_CLI_HOME` | Gemini `v1beta` + mandatory `:countTokens`, `:embedContent` | medium — **but blocked vendor-side on a personal login; see below** |
| Codex | `[model_providers.X]` | `CODEX_HOME` / `-c` inline / `-p` profile (isolating `CODEX_HOME` **also** breaks auth — but copying `auth.json` in fully restores it) | **OpenAI Responses ONLY** | hardest |
| Amp † | — | — | — | **blocked** |

† unverified locally.

Order of attack for model injection: opencode → Claude Code → Qwen → Gemini → Codex. (Distinct from
adapter build order: claude-code → codex → acp → opencode.)

**Codex is hardest**: `wire_api="chat"` removed; sends `include:["reasoning.encrypted_content"]`
unconditionally; `apply_patch` only as a Lark-grammar custom tool; MCP wrapped in a proprietary
`type:"namespace"` item; TUI/app-server startup gated on `GET /models` returning `{"models":[…]}` (**not** exercised by `codex exec` — verified 0.146.0). Subscription
auth cannot use a custom `base_url` at all.

**Amp is structurally blocked** — BYOK removed, inference runs on Sourcegraph's machines.

**⚠ Gemini CLI is blocked vendor-side for individual accounts** *(gemini 0.53.0, macOS darwin
25.5.0, reproduced 2026-08-05 with **bare `gemini -p` and no marion involved**)*. It never reaches
the model: `Error authenticating: IneligibleTierError: This client is no longer supported for Gemini
Code Assist for individuals. To continue using Gemini, please migrate to the Antigravity suite of
products`, with `reasonCode: UNSUPPORTED_CLIENT`, `tierId: free-tier`, **exit 55**. The Override /
isolation / proxy columns above are statements about the *mechanism* and are unchanged; what is
closed is the route to a **live** Gemini node on a personal `oauth-personal` login. Everything this
file measures about Gemini against the **canned** provider is unaffected — the sixteen matrix cells,
S12, the `trust: true` trap — because those never authenticate to Google. **Do not read a green
Gemini cell as evidence that a live Gemini child works.** Unblocking needs Vertex or a
`gemini-api-key`, which marion cannot choose for the operator without writing
`~/.gemini/settings.json` — design §6.4 forbids it. Antigravity shares `~/.gemini/` and owns the
`service=gemini` Keychain item S12 found, so S12 is a starting point, but the CLI surface must be
measured rather than assumed to carry over.

marion need not build the proxy; LiteLLM / Vercel AI Gateway / OpenRouter translate. **Universally
expect to lose** prompt-caching fidelity (silently — `usage: 0`, not errors), reasoning-state
round-tripping, and accurate token counts.

---

## Chosen tooling

| Area | Pick | Version |
|---|---|---|
| PTY (Unix, blocking thread-per-host) | hand-rolled `posix_openpt`/`ioctl` implementation in `marion-supervisor::pty` | macOS + Linux |
| VT emulator | `alacritty_terminal` (+ `vte` `ansi`) | 0.26.0 / 0.15.0 |
| VT differential oracle | `avt` | 0.18.0 |
| TUI snapshot tests | `ratatui::backend::TestBackend` + `insta` | 0.30.2 / 1.48.0 |
| ACP client | `agent-client-protocol` | 2.0.0 |
| Reference ACP agent | `agent-client-protocol-test` → `testy` (git dep) | 0.11.0 |
| Canned model provider | `wiremock` + Codex's `core_test_support::responses` builders | 0.6.5 |
| Expect-style CLI tests | `expectrl` | 0.9.0 |
| PTY (Windows — deferred) | `portable-pty`, blocking only; needs a thread bridge | 0.9.0 |
| Glob matching (writable scope) | `globset` (`literal_separator = true`; design §5.4 pins the dialect) | 0.4 |
| Fixture format | asciicast v3 NDJSON, hand-rolled serde (the `asciicast` crate died in 2018) | — |
| Seed VT corpus | vendor `vt100-rust` `tests/data/fixtures/` (MIT) | — |

`wezterm-term` is **not on crates.io**. `vt100` is disqualified on retention, and that figure is
now **derived** from the committed `tests/fixtures/s2` captures by
`crates/marion-term/tests/vt100_comparison.rs` (design doc §11 item 10, closed 2026-08-07): vt100
retains **0** rows where alacritty retains 94 and 16, and **26** where alacritty retains 121 — so
"0 in every real capture" was slightly too strong, and the gap is not. The cause is asserted too:
vt100 drops history under a top-anchored but not full-height DECSTBM, the shape Codex sets on
every frame. `vt100` is a dev-dependency of `marion-term` only — evidence, not a component. The
choice also rests on `wezterm-term` being unpublished and alacritty modelling scrollback at all.

**Prior art to port** (read-and-port, not dependencies): `openai/codex` →
`codex-rs/app-server/tests/common/mock_model_server.rs` (the canned provider) and
`codex-rs/app-server-test-client`; `agentclientprotocol/registry` →
`.github/workflows/protocol_matrix.py` (the `marion doctor` probe logic). **esctest2** is the real
automated VT conformance suite but needs a pty shim answering DSR/CPR/DECRQSS — later milestone.

**No harness ships an official mock or offline mode.** Base-URL redirection is the supported
mechanism, which is why the canned provider and the model-injection plane are the same component.

---

## Testing strategy

**E2E through real harnesses is the test**; only inference is canned. Layers L1–L6 and the
`marion doctor` conformance suite are specified in design doc §8. Two rules that are policy, not
implementation:

- **Every spike emits a fixture**, so answers become regression tests instead of evaporating.
  **This rule is currently violated; the violations are enumerated in design doc §11 item 10**
  (item 12, S6, is closed — its fixture is committed at `tests/fixtures/s6/`; item 18, S7, is
  closed the same way, at `tests/fixtures/s7/`; item 3's Codex half is closed by S8, fixtured at
  `spikes/s8/`, whose report carries structural facts only — key names, file modes, exit codes —
  because the spike touched real OAuth credentials; item 14's `can_use_tool` third by S9 at
  `tests/fixtures/s9/`; item 2 outright by S10 at `tests/fixtures/s10/`, which commits its
  **negative** control alongside the positive one — a mis-shaped hook registration that fired
  nothing, warned nothing and exited 0, so the fixture proves the positive run was actually the
  hook firing; and item 1 outright by S11 at `tests/fixtures/s11/`, which commits its **control**
  transport alongside the measurement — the same script over pipes — because the finding is a
  *difference* between transports and is unreadable from the pty capture alone).
  Treat that list as authoritative and keep it current; do not re-enumerate it here.
- **Fixtures contain system prompts, repo contents, and anything secret that appeared in tool
  output.** Redaction pass plus a pre-commit secret scan are mandatory; prefer recording against
  the canned provider.

---

## Milestones

**Spikes S1–S7 [done]** — resolved (design doc §12), each with a committed fixture. **S10 [done]**
— the live `SubagentStop` confirmation §11 item 2 owed before M1, fixtured in
`tests/fixtures/s10/`. The event fires; its field set is exactly S4's 11-key `Stop` set plus
`agent_id`/`agent_type`/`agent_transcript_path`; `session_id` and `transcript_path` are the
**parent's**, so a hook reading `transcript_path` on a `SubagentStop` reads the wrong file; and
`decision: block` re-prompts a stopping subagent and **replaces** the answer the parent reads. It
also **corrected** design doc §7.6: `num_turns` is a root counter and says nothing about a
subagent re-prompt — `parent_tool_use_id` is the discriminator. A negative control (mis-shaped hook
registration) fired nothing and reported nothing, which is why "no error" is never evidence a hook
is wired. Four follow-ups remain, and `run_in_background: true` — untested, and the case §7.6
actually exists for — is now design doc §11 item **21**. **S11 [done]** — the pty re-confirmation
of S1 that §11 item 1 owed before M1, fixtured in `tests/fixtures/s11/`: S1's argv and stdin script
replayed **verbatim** over a real pty against Claude Code 2.1.220 and the canned provider, cost
**$0.00**, across four fd topologies with the pipe run committed as the control. **The protocol is
unchanged** — identical 38-kind frame sequence, byte-identical interrupt `control_response`, 36 of
36 non-delta frames byte-identical. **The framing is not**, and `claude -p` **refuses a pty
stdin**: both are stated as MUSTs above. S11 also narrowed two other open items — §11 item **11**
(S1's interrupt latency is no longer a single run; it is still one machine) and §11 item **20**
(the pty-host half of "no real-terminal coverage" is paid; the emulator/rendering half, item 9's
`ESC[6n` stall and the keystroke-injection submit check are not, so item 20 is **narrowed, not
closed**). **S8 [partial]**, **S9 [partial]**, **S12 [partial]** and **S13 [partial]** —
the spikes that did not close their questions outright; **do not read any of them as closed.**
**S9 answered only the `can_use_tool` third of "the inbound half of Claude Code's control
channel"** (design doc §11 item 14) — the decompiled design was right in every field it named and
`root::deny_response` was accepted verbatim on first execution, but **hook callbacks,
`request_user_dialog` and `control_cancel_request` are still designed on decompilation**. Nothing
M1 builds depends on those three; they are M2 work. Fixtured in `tests/fixtures/s9/`.
**S8 answered only the Codex half of "does config-dir isolation break auth"** — it does, but Codex's credential is a
plain file rather than a Keychain entry, so seeding a copied `auth.json` fully restores it and
`CODEX_HOME` isolation is keepable. That is a new **requirement on the launcher** for any Codex
child talking to a real endpoint (seed the credential; `0700` dirs; never upload; shred on
teardown) and a new **open risk** for long-lived nodes (refresh-token rotation across copies).
Nothing here changes a milestone's scope — M1's child runs against the canned provider and is
deliberately **not** seeded. Still open and not to be assumed: `GEMINI_CLI_HOME`. Mechanism and the
MUSTs are design doc §6.4, §9 and §11 item 3.
**S12 answered the Gemini half of that same question — COPYABLE**, fixtured in
`tests/fixtures/s12/`, measured 2026-08-03 against gemini 0.53.0 and a local canned endpoint at
**$0.00**. `GEMINI_CLI_HOME` relocates everything including credentials, and nothing in that set is
unfixable-by-copy on the same machine under the same user: the file-backed store derives its
AES key from `hostname + username` plus a **hardcoded** passphrase, so no OS secret participates.
It **corrected** design doc §6.4 and §11 item 3(c) — the `service=gemini` Keychain item cited as
grounds for suspecting Claude-Code-like behaviour belongs to the **Antigravity IDE**; the CLI's own
`gemini-cli-oauth` item does not exist. It also **fixtured** several §6.4 Gemini launcher claims
that §11 item 10 lists as unevidenced (the `selectedType` requirement, the trust-workspace gate),
and recorded a new silent-failure trap: without `trust: true` or `--yolo`, an MCP server's tools are
**omitted from the request body entirely** — no prompt, no error, a run that succeeds having done
nothing. **Still open and why this is not a close of §11 item 3:** whether copied `oauth-personal`
credentials refresh correctly in a child is unverified — the whole measurement ran on
`GEMINI_API_KEY`.
**S13 characterized opencode 1.17.3**, recorded in `tests/fixtures/s13/`, measured 2026-08-03
against the real binary and a canned local OpenAI-compatible provider at **$0.00** (a report only —
binary inspection plus short live probes produced no capture, the same deviation S12 declared). It
answers the **opencode half of §11 item 10** — those launcher findings had no committed fixture —
and **corrected** design doc §6.4: that bullet describes the `opencode serve` HTTP path
(`POST /session/{id}/prompt_async`, `/event`, `OPENCODE_EXPERIMENTAL_EVENT_SYSTEM`), whereas the
path an adapter actually needs is `opencode run --pure --format json`, which **binds no TCP port**
and emits NDJSON on stdout. It produced four §12 correction rows (60–63), one a deliberate
**negative** result: opencode's MCP tool permission default is **allow**, so unlike codex and gemini
there is no silent-omission trap — recorded so that family is not over-generalized. Two hazards an
adapter must handle: opencode **never exits** on a provider hang (a 500 still retrying at 90 s, a
connection-refused still hung at 180 s), which makes §9's two-step group kill **load-bearing rather
than defensive**; and **cross-harness contamination** — opencode reads `~/.claude/CLAUDE.md`,
project `CLAUDE.md` files and `~/.claude/skills/**`, so a marion-spawned opencode child inherits a
*different* harness's user configuration unless severed. **Why this is [partial] — narrowed
2026-08-04, and two of its three original grounds are now gone.** An opencode adapter exists
(`crates/marion-harness/src/opencode.rs`) and opencode has since run as a marion child **and** as a
marion root, end to end, in every cell of `cross_product` and `journal_wiring` that names it. That
exercise also found a real defect the characterization had not predicted — an opencode child
resolved its project directory from `$PWD` and so worked in the operator's own repository rather
than its worktree (fixed in `8a69f22`; design §12). What keeps it **[partial]** is the remainder:
several questions are still **unknown** — whether pacote's git-plugin path honours `ignoreScripts`,
whether LSP children get an explicit kill, whether the `~/.claude/ide` lock scan is gated, whether
`--port` on `run` is truly unconsumed — and the three original server-path claims remain unfixtured,
because S13 did not re-measure them. **S7 answered NO** —
`codex exec` does **not** keep its tool-call children in marion's process group; it `setsid`s each
one, so a single `killpg` at timeout expiry leaks every runaway tool-call subprocess to pid 1.
marion's timeout kill must sweep the child's descendants for their process groups *before*
signalling. That is a requirement on M1's kill path, not a change to any milestone's scope; the
mechanism is design doc §9 and §11 item 18. **S6 answered YES on all three questions** — `codex
exec` does host MCP servers, so M1's `report` return path exists and M1 takes the **primary branch**
(marion's own `report` tool over MCP) rather than the `--output-schema` fallback. On Codex that tool
is reached by the `mcp__marion` **namespace** form, never the flat name (design §3.1 item 1).
Design doc §9 specifies what M1 builds. Build **M1 disposably** — prove the delegation core before anything that
displays it: no *detached* daemon (the registry, the task audit trail and the control MCP run
in-process), no VT emulator, no model proxy.

**Status convention** — introduced 2026-08-03, applied to every milestone and spike in this file:
**[done]** every acceptance criterion in design doc §9 is met; **[partial]** some criteria met and
the rest named; **[open]** not started. A milestone is never **[done]** while a criterion it names
is unmet — including the evidence criteria. Statuses are claims about *verified* state, not about
how much code exists.

**README status reconciliation in this commit moves no milestone marker.** The README now mirrors
the existing M1/M2/M4 `[done]` and M3/M5 `[partial]` markers and removes stale M1 work instructions
and debts that this ledger already records as paid. This documentation-only correction adds no
acceptance evidence, so every marker remains unchanged.

- **M1 [done]** — one real cross-harness hop over the direct-MCP path, returning a task contract,
  driven entirely by the canned provider. Preceded by S6. **All seven of design doc §9's
  acceptance criteria are met**: the six functional ones, and the seventh — the evidence line —
  whose last debt (the pty re-confirmation of S1, §11 item 1) was paid on 2026-08-03 by **S11**.
  **[done] here means exactly what the convention says and nothing more: every criterion M1 names
  is met and verified.** It does **not** mean marion is usable for real work — read the two
  sections below, in order, before quoting this line.
- **M2 [done]** — supervisor split: TUI crash does not kill agents; reattach restores the tree.
  **All four of §9's criteria are met and verified as of 2026-08-07**, criterion 4 last, and the two
  caveats it carries are named at the bottom of this entry rather than left to be rediscovered. The
  paragraphs below are kept in date order because each records what was true when written, and three
  of them are now history.
  **Still [open] as of 2026-08-05 and not upgraded**, though its substrate moved twice: the journal
  is written and provably replayable (all sixteen pairings, `fdf2e7a`), and as of `8a16427` it is
  also **read at runtime** — `crates/marion-supervisor/src/watch.rs`, polled from a thread in
  `marion.rs:1018-1036`. "Written is not read" is retired: it is read, on one path, for one
  purpose. That purpose is the **live watch view**, not reattach, and none of §9's four M2 criteria
  is a view. What keeps M2 [open] is that **reattach restores nothing**: there is no socket, no
  registry at runtime, no `events.jsonl`, and no client to attach — see "What is not built" below.

  **Updated 2026-08-06, and the update makes M2 further from done rather than nearer.** A detached
  `marion-supervisor` now exists (`0d1224e`, `2349bb6`): it is started on demand, it holds §2's
  socket, it tails the journal, and it answers `node/get`, `tree/subscribe` and `session/quit`.
  **That is a reader and not an owner.** It holds no node's `Child`, pid, pipe or channel —
  `marion run` holds every one of them for the whole of a root's turn — so **§9's M2 criterion 1
  ("`marion-tui` SIGKILLed mid-run; agents keep running") is unmeetable today**, because the process
  that would have to survive the kill is the one holding the agents. **Criterion 4 (the clean
  quit-and-return) is unmeetable for the same reason** and says so itself: its load-bearing half
  requires a new client to receive events emitted *after* it attached, "proving re-subscription to a
  live channel rather than replay of a corpse", and there is no live channel on the supervisor's
  side. §11 item 28 states the gap in full and names the four changes that would close it. Anyone
  quoting the existence of a detached supervisor as progress toward M2's crash criterion is quoting
  the wrong half of it.

  **Updated 2026-08-07 — the paragraph above is now history: criterion 1 is measured, and with it
  the *mechanism* criterion 4's clause (ii) depends on. Criterion 4's own scenario came later the
  same day and has its own bullet below.**
  §11 item 28 **step 6** landed: `marion run` is a socket client. It sends `agent/spawn` with
  `caller: None`, the supervisor owns the root's thread, `Child`, pipe and pid, and the client
  attaches and renders over `node/attach`. The three sentences that made both criteria unmeetable
  are each false now — the supervisor *is* an owner, a root's `Spawned` carries a real pid written
  at `command.spawn()` rather than after the turn, and there *is* a live channel, because
  `node/attach`'s subscribe leg pushes from `events.jsonl` on the same cursor as its replay.
  - **Criterion 1** — `crates/marion-supervisor/tests/client_run.rs::a_killed_client_leaves_its_agents_running_and_a_new_client_sees_the_whole_tree`.
    SIGKILL the client mid-run; the root's pid stays `Liveness::Alive` (S15's three-valued
    `procid`, never `kill(pid,0)`), the supervisor is the same process by pid **and** the kernel's
    start identity for whatever wears it — `procid::resolve`'s comparison, not a restatement of it,
    so the reissued-pid property has a named test of its own — a second client's `tree/subscribe`
    renders both nodes, and the root's
    `events.jsonl` is **longer after the kill than at it** — which is what stops a zombie
    satisfying the criterion.
  - **Criterion 4's load-bearing half** — the same test. The new client's replay is contiguous
    from ordinal 0, its live leg is contiguous from the replay's read point (no gap, no repeat at
    the seam), and the event it asserts on is caused by a provider request the root made *after*
    the attach: the node's closing turn is held at the canned provider until the attach has
    happened, and the ordering is read out of the provider's own request log rather than out of a
    sleep (§6.1 step 8 binds a test as hard as it binds a launcher).
  - **Step 5 has landed too, so a child's owner is the supervisor as well.** The per-child MCP
    bridge dials §2's socket and sends `agent/spawn` with the capability token marion wrote into
    its node's declaration; it starts nothing, and there is deliberately no in-process fallback.
    What that buys is measured rather than argued:
    `crates/marion-supervisor/tests/background_spawn.rs::a_bridge_killed_mid_child_leaves_the_node_running_and_its_stream_growing`
    SIGKILLs a bridge mid-child and requires the node's own `events.jsonl` to **grow afterwards** —
    liveness, not presence in the process table. §11 item 30's *bridge*-death runaway is closed;
    the supervisor-death half is not.
  - **Criterion 2** — `crates/marion-supervisor/tests/client_run.rs::a_new_clients_tree_is_the_journal_the_supervisor_read_including_the_window_no_client_saw`,
    added 2026-08-07. Stated structurally, per §9, because no node M2 ships carries source-side
    ordering evidence — the test asserts `last_src_seq` is `None` so a future adapter that does
    carry it forces someone back to add the per-node form §9 owes that surface. §9's four things are
    four assertions, compared against a replay of exactly the `read_point.records` the supervisor
    handed back with that snapshot, never against the pre-kill tree. What makes it a measurement
    rather than a tautology: a node is mid-turn at the kill, and a second node **terminates during
    the detached window**, so replay has to pick up a terminal state and a contract no client ever
    saw. Each of the four has a corroborating reading that shares no code with the tree — the agent
    directories, the contract files, the contract's `requester`, the pid — because a mutation inside
    `Replay` moves both sides together and two of them proved exactly that.
  - **Criterion 3** — `crates/marion-supervisor/tests/client_run.rs::after_a_supervisor_sigkill_every_process_on_the_record_is_accounted_for`,
    added 2026-08-07, closing the *"no untracked live process"* half. `Spawned` now carries an
    opaque, platform-tagged start identity beside its pid, read in the `on_started` hook while
    marion still holds the `Child` — the one instant where the read is race-free — so replay can
    tell a survivor from a recycled pid. `procid::Claim` is three-valued and **cannot-tell blocks
    the claim**; it is never rounded up. *"Untracked"* is §11 item 30's sense — a process nothing
    will attend to — not *"any live process"*, since §7.2 sanctions a running orphan and a
    SIGKILLed supervisor leaves its fleet running by design. Native `ReapedIdle` resumability and
    `Live` → `Orphaned` were already covered in `restart.rs`; ACP's later authority narrowing is
    recorded in the 2026-08-29 note below.
    **Linux is not shipped**: `/proc/<pid>/stat` field 22 is designed and unmeasured, so non-macOS
    returns an explicit refusal that resolves to cannot-tell, and the consequence is tested.
    **This bullet was true of the audit and false of the system until 2026-08-07 (`cf1cd01`), and
    the correction is recorded rather than folded in.** `procid::audit`'s scope is
    `node.pid.is_some()`, so the criterion is only as good as the guarantee that a live node has a
    pid on the record — and that guarantee did not exist. `Spawned` went through
    `journal::record`, which prints the failure to stderr and returns `()`. A barrier that did not
    land (full disk, revoked state directory, short write, a record the 16 KiB cap refuses) left the
    child path calling `observer.started`, the root path setting `spawned = true`, and `agent/spawn`
    answering **successfully** — a live process replay carried no pid for, and therefore one the
    audit could not see at all rather than one it reported. That is §11 item 30's untracked live
    process reached through the very record that is supposed to exclude it, and the criterion's test
    could not fail on it, because a node absent from the walk is absent from the verdict. The
    barrier is now fallible at both spawn paths: on failure the process group is killed, the driver
    reaps it, the owner is never told, and the call returns `UnaccountableNode`. `SpawnIntent` alone
    now means what §6.1 step 7 always claimed it meant. Measured by
    `crates/marion-supervisor/tests/spawned_barrier.rs::a_root_whose_spawned_barrier_fails_is_unwound_rather_than_answered_as_started`,
    with a control beside it, no test seam (an over-cap `--model` is a real encode-time refusal on
    the production path) and a stub that forks a descendant outliving it, so the leak is a process
    the sweep names rather than an inference. Mutation — put the append back on `journal::record` —
    kills it by assertion in 1.2 s, and the leak assertion alone kills it in 3.2 s.
    **A second hole of the same shape was closed with it** (`fda7ca8`), latent rather than live:
    `spawn_pty` announced the pid before wrapping the `Child`, so a panicking `on_started` — or a
    caller that panicked or gave up before `PtyHost::adopt` — dropped the only handle to a live
    process, and `std::process::Child`'s `Drop` neither kills nor reaps. It is unreachable from
    §9's fleet today because both spawn paths refuse `LaunchPath::Terminal` before any process
    exists, so it is not a caveat on this criterion; it is named here because it is the same defect
    class and the next increment makes it reachable.
    **What remains, stated so the criterion is not read wider than it is.** The window between
    `command.spawn()` returning and the barrier landing — one `write(2)` plus one fsync — is
    irreducible, because the pid does not exist before the spawn; a supervisor SIGKILLed inside it
    still leaves a process no record names. And a node's own tool-call descendants are never in the
    journal, so *"untracked"* here continues to mean §11 item 30's sense — a **node** nothing will
    attend to — and not any live process on the machine.
  - **Criterion 4** — `crates/marion-supervisor/tests/client_run.rs::a_client_that_quits_cleanly_leaves_the_supervisor_running_and_a_new_client_resubscribes`,
    added 2026-08-07, and it is what moved M2 from [partial] to [done]. The bullet above credits the
    criterion-1 test with criterion 4's *mechanism*, and that is all it can be credited with: it
    **SIGKILLs** its client, and §7.3.1 exists precisely to separate a client that said it was
    leaving from one that vanished, so the *scenario* — §9's *clean* quit-and-return — was unmeasured
    until this test. Its client is one the test owns: it creates the root with
    `agent/spawn { caller: None }`, leaves through the real `session/quit` with disposition **(b)**
    (checked against the supervisor's own `Detached` answer, since (a) answers `Killed` and (c)
    answers `ReapedAndDetached`), and is **never signalled**.
    One run covers the whole criterion, including §9's *"run it also with a node that terminated
    during the detached window"*. The gate holds the root's closing turn, so at the quit the child is
    running and the root is inside the `spawn` waiting for it — §9's *at least one node mid-turn* —
    and across the window the child runs to completion and exits, the root's `spawn` returns, and the
    root parks at the held turn. (i) is asserted as a **standing invariant of the window** rather than
    a snapshot after it, so a supervisor that left is named in about a second instead of surfacing
    31 s later as the expiry of a wait for work it was supposed to be driving. (ii) is an event
    caused by releasing an answer the provider was still holding at the instant of the attach — the
    provider's own request log says the closing turn was asked once, before the attach, and not again
    after. (iii) is replay contiguous from ordinal 0, a read point equal to what was delivered, and a
    live leg contiguous from that point. The terminated child's replay is asserted to carry **both**
    bookends, because a non-empty contiguous replay missing its terminal record is §7.3.3's
    *"indistinguishable from one cut mid-turn"* and satisfies every other clause.
    Mutation-checked, each killing this test by assertion in under 8 s: disposition (b) served as (a)
    or as (c); a supervisor that reads a clean quit as its own cue to go (clause (i), 0.95 s); an
    attach that serves replay and then goes quiet (clause (ii), 7.3 s); a seam that drops or repeats
    a record (clause (iii), 1.8 s); and the terminated node's journal tail withheld (1.8 s).
  - **Two caveats criterion 4 carries, stated because neither is visible from the test's green.**
    **First, §5.7's zero-clients clause is structurally unreachable and is therefore not what clause
    (i) measures.** Each node's MCP bridge is itself a socket client of the supervisor (§11 item 28
    step 5), so while any node is running the connection count never falls to zero; §5.7's exit is
    gated on zero clients, and §7.3.2 waives the grace outright for a client that announced itself.
    "No client exists" in §9's sense means *no operator's client*, which is the sense criterion 1
    also uses, and that is what is measured. What makes clause (i) falsifiable is the remaining
    proposition — *a supervisor must not read a clean quit as its own cue to go* — and the mutation
    above is exactly that. A test of §5.7's zero-clients-with-a-live-node rule would need a marion in
    which a live node holds no connection, which is not this one.
    **Second, a reissued pid cannot be arranged by a test**, since pid reuse is the kernel's to
    schedule. It gets a control instead —
    `a_supervisor_wearing_a_reissued_pid_is_not_the_supervisor_that_was_there_before` — which
    presents the identical evidence against a genuinely serving supervisor: its recorded pid paired
    with a start identity that is real and belongs to another live process. A build whose fingerprint
    degenerated to a pid, or in which `procid::resolve` stopped treating a mismatch as evidence,
    fails there in 0.4 s.
- **M3 [partial]** — tree UI + embedded terminal. **Re-audited 2026-08-28 after `0a12733` and the
  exact Claude 2.1.246 permission measurements.** C2 and C3 are met; C1 is not. **Permission work
  is paused:** C1 still needs a deterministic real-pane permission proof and, after that, its
  recorded 10-minute manual session. Conflicting apparent auto-write/dialog observations do not
  prove the first gate, and a recording cannot substitute for it.
  - **Criterion 1 (a real `claude` TUI in a marion pane) — NOT MET.** Its permission clause is not
    established deterministically on the admitted runtime, and the recorded session is also absent.
    The runbook below is retained for after the permission boundary is stable.

    Clause by clause, and where each is asserted:

    | clause | covered | by |
    | --- | --- | --- |
    | a real `claude` in a marion-owned pane | yes | `pane_attach.rs::a_real_claude_runs_in_a_pane_…` — a real binary, a real pty, two real `marion attach` clients, hard-failing rather than skipping when `claude` is absent |
    | pre-alt-screen trust dialog on the main screen | yes | same test: the dialog text is read off the **operator's** emulated grid, and the node's recorded output up to that point must contain no `?1049h` — the second half was added here, since "the text is visible" alone would pass for a dialog drawn *after* a switch |
    | alt-screen switch handled | yes, split | live: marion's grid must be on whichever screen the node's own bytes put it on, taking the switch when told and inventing none when not. Positive direction: `marion-term/tests/replay.rs::the_alt_screen_switch_is_handled_including_the_restore_that_never_arrives`, over the committed 2.1.220 captures that switch at bytes 67 and 1900 — one restores at 5866, the other **never does**, which is the absent-restore case. Both directions asserted, plus marion's own restore firing when the node's never comes |
    | resize clean | yes | same live test, and it was already there: the node's cast carries an `r` record with the operator's geometry, at least two geometries exist so a pane born at the operator's size cannot pass, and the operator's screen still renders the node at the **new** width afterwards |
    | mouse through | yes, split | At `4456358`, the deterministic shipped Codex pane writes an SGR-1006 press **and** release to the operator's pty master before `exit`, and its far-end shim accepts only that exact combined line; `ead432b` only inlines the same bytes in the shim format for Clippy and is byte-equivalent. Live Claude instead proves input through observable composer/UI consequences: the trust dialog disappears, the seeded prompt appears, and the typed marker echoes. The enabling leg — putting the operator's terminal into the modes the node asked for — is `attach.rs::the_nodes_mouse_modes_are_mirrored_onto_the_operators_terminal`, over the mode sequences the 2.1.220 capture carries at bytes 98–122 |
    | permission prompt correct | **no** — *current reading corrected 2026-08-28, see below* | `0a12733` compiles native `Read,Write` availability but preapproves only Marion verbs and omits `--permission-prompt-tool stdio`. That reaches the intended available-but-unapproved argv state, but exact 2.1.246 observations conflict: one run wrote before the driver's intended decision phase while an explicit-manual diagnostic drew a dialog. No deterministic approve/deny proof or manual-mode flag landed |
    | over a recorded 10-minute manual session | **no** | nothing can stand in for it |

    **Correction, 2026-08-08: "a pane compiles `--tools \"\"`" was false, and it was load-bearing.**
    It stood in this table, in `pane_attach.rs`'s header and in the runbook's step 5, each time as
    a property of *panes*. `claude_code::compile_pane` passes `spec.tools` straight through
    (`crates/marion-harness/src/claude_code.rs:215-231`) and the axis is computed by
    `root::availability_axis` **before** the `spec.pane` branch is reached
    (`root.rs:684`, `root.rs:781-784`). The empty axis those readings recorded belongs to the
    **`claude` agent type**, which declares no tool; `claude-impl` declares `[read, write]`, and
    `--pane` is parsed independently of the type name, so
    `marion run claude-impl --pane --repo <a git worktree>` compiles a real grant into a TUI.

    **But that does not hand C1 its dialog, and the reason is sharper than the old one.** §3.1's
    two axes come from **one** declaration — `ClaudeCodeAdapter::permission_axis` unions the same
    native names into `--allowedTools`, deliberately, because opening availability alone is §11
    item 24's measured dead end. `--allowedTools` is *"tool names to allow"* (2.1.226 `--help`),
    i.e. pre-approval. So the paned `claude-impl` above compiles
    `--tools Read,Write --allowedTools mcp__marion__…,Read,Write`: every tool it has is one it is
    already allowed to use, and **the state a permission dialog needs — available and not
    already allowed — is one no `marion run` can reach today.** Pinned, so that a later edit that
    changes it announces itself:
    `marion-harness::a_paned_node_compiles_its_grant_on_both_axes_and_names_no_permission_prompt_tool`.
    That test also fails if someone "fixes" the pane by adding `--permission-prompt-tool stdio`,
    which would convert an answerable question into an item 22 queue entry awaiting a UI that does
    not exist.

    So the clause is **provokable by the human doing the session, not met on its own**, and the
    runbook below now says what to try and what to record if nothing asks. What it is *not* is
    blocked on the grant decision: `1c82946` read it that way, and `root::availability_axis`
    settled that question in the other direction for every root — containment was overruled by the
    operator, and the surviving rule is *no audit, no grant*.

    **Current correction, 2026-08-28 (`0a12733`).** The one-declaration coupling above is historical,
    not current behavior. A paned `claude-impl` still emits `--tools Read,Write`, but its
    `--allowedTools` contains only declared Marion verbs; headless keeps the native-tool union and
    stdio permission route. Literal adapter and recorded-root tests pin that split and the pane's
    continued omission of `--permission-prompt-tool`. This opens the intended available-but-
    unapproved state; it does not prove the runtime reliably asks.

    The exact 2.1.246 evidence is contradictory. One shipped-argv run wrote before the driver's
    intended decision phase, but its separately labelled submit carriage return was never tied to
    a stable composer and could instead have reached the permission dialog. An explicit-manual
    diagnostic painted the dialog; a later candidate again wrote before its intended decision
    phase. Prompt submission, trust input, policy, and runtime timing were not isolated causally.
    The uncommitted manual-mode candidate and temporary canary were therefore dropped, and the large
    E2E did not land. M3 is paused at `0a12733` until a smaller, deterministic proof owns the key.

    **The honest cost of the pane, recorded rather than discovered later.** Because the dialog is
    the harness's own, **marion has no record of which permission decisions were made.**
    `PermissionDenied` never fires on this path and `permission_denials` is empty for every paned
    node; §6.7's change record shows what was *written*, never what was asked or what was refused.
    An operator reading a paned root's contract cannot tell a run that was never asked anything
    from one that was asked and said no. That is the price of §11 item 22's absence here, and it is
    the right price only as long as the alternative is a queue with no answerer.

    **A finding that came out of closing this, and it matters beyond M3: §5.3's Claude Code
    terminal readings are stale.** Probed 2026-08-08 against **2.1.225**, in a marion pane and
    again bare, at 100x30 through a boot, a trust dialog, a submitted turn and a resize: **zero
    `?1049h`** and **zero mouse modes**, with only `?1004`, `?2004`, `?2026` and `?2031` present.
    §5.3 says *"Claude Code 2.1.220 uses the alternate screen for its entire session"* and that
    *"both Claude captures enable `?1006`"* — true of 2.1.220, and the committed captures still
    carry it, but no longer true of the installed binary. That is why both clauses above are split
    rather than asserted live: a live assertion in either direction would pin a harness version
    instead of marion. **Nothing was re-recorded and no capture was changed.**

    **And `claude` auto-updated to 2.1.226 mid-session**, which `PINNED_HARNESSES` does not accept.
    Everything above was verified against **2.1.225** — the newest pinned version, still on disk
    under `~/.local/share/claude/versions/` — through a `PATH` shim. 2.1.226 has **not** been
    admitted: that is the ritual `9b0a06d` performs, and doing it as a side effect of this work
    would be exactly the silent pass the table exists to prevent. Until someone runs it, a bare
    `cargo test --workspace` on this machine is red at the version gate. *(`6813810` has since run
    that ritual: 2.1.226 is admitted, and a bare `cargo test --workspace` is green again. The
    paragraph stands as the reading it was — and as the reason the runbook says to check the
    version before starting, since this is the **third** time §5.3's Claude readings have gone
    stale under a session that did not ask.)*
  - **Criterion 2 (a real `codex` TUI in a pane, scrollback across a resize) — MET**, by
    `crates/marion-supervisor/tests/pane_attach.rs::a_real_codex_tui_keeps_its_scrollback_across_a_resize_in_a_marion_pane`.

    What was missing was never the mechanism. `marion-term/tests/replay.rs::scrollback_survives_codex_resize`
    has pinned the `CSI 3J` interception over a committed asciicast all along — 16 history rows
    with suppression on against 1 with it off — but that is `marion_term::Term` fed a recording,
    with no process, no pty and no pane, and **a codex pane could not be launched at all**:
    `CodexAdapter` overrode neither `pane_surfaces` nor `compile_pane`, so `marion run codex --pane`
    was refused with `NoPaneSurface` before anything opened a pty. Both now exist, and the TUI is a
    second compile rather than a flag on `compile_exec` — `exec`'s `--json`,
    `--skip-git-repo-check`, `--output-schema` and `--output-last-message` are argv the interactive
    command rejects.

    The test is a real codex on a real pty that `marion run codex --pane` opened, a real
    `marion attach` rendering it, and `TIOCSWINSZ` on the **operator's** terminal travelling to the
    one master — which is what makes codex emit the `ESC[3J`. Three guards stop it passing
    vacuously: it insists on **20 retained rows before the resize** (driven by `/status` panels,
    because a codex that is merely open wrote 2.3 MB at 100x30 and scrolled *zero* rows); it
    asserts an `ESC[3J` lands **after** the resize record; and it replays the same bytes with the
    interception off, where those rows are gone. Removing `suppress_erase_saved` kills it in 7 s
    with a sentence naming the row counts.

    **Read off the node's own `pty.cast` through `marion_tui::grid_options()`, and stated in the
    test.** The grid that holds the scrollback is the *client's*; `marion attach` paints only its
    viewport and has no scroll key, so no screen the operator's pty could record ever shows a
    history row. An assertion on the operator's screen would assert nothing about scrollback.

    Measured on codex 0.147.0 while closing this: the argv prompt is **submitted** rather than
    seeded (unlike claude's pane), the default is already inline so `--no-alt-screen` is
    deliberately not passed, and no mouse mode is enabled.
  - **Criterion 3 (L4.5 snapshot tests pass and gate commits) — MET, and now over two targets.**
    `.githooks/pre-commit` runs `cargo test -p marion-term --test l45_driver` **and**
    `cargo test -p marion-supervisor --test l45_tree` unconditionally: no opt-out, no staged-file
    filter, and it reads each pass count back and blocks if it is under that target's minimum, so a
    filter that matched nothing or a renamed target cannot no-op the gate. `core.hooksPath` is
    `.githooks`. Each is latched from inside itself —
    `the_gate_names_this_target_and_only_this_target` for the driver and
    `the_gate_names_this_target_too` for the tree — asserting the hook exists, is executable, names
    that target, and that the declared minimum equals the count of tests in the file. Soft edges,
    stated because they are not visible from the green: the hook is per-clone (`git config
    core.hooksPath .githooks` must be run once), `--no-verify` bypasses it as it bypasses any
    pre-commit hook, and it does not pin `INSTA_UPDATE`, so an environment that rewrites snapshots
    would let the gate pass on rewritten ones.

    *(The second target arrived 2026-08-08 with the tree UI, and it is in `marion-supervisor`
    rather than `marion-tui` for a reason worth keeping: what is worth snapshotting about a tree
    pane is **which actions are greyed**, and `marion-tui` cannot decide that — it has no
    dependency that could reach a capability table. A snapshot taken there would be a snapshot of
    availability bits a test invented. The payload therefore carries a per-style-run census of the
    action strip and a per-row style of the tree column, because the greyed and offered labels are
    the same characters by design and a text-only snapshot would render a completely mis-greyed bar
    identically to a correct one.)*

  - **The tree UI landed 2026-08-08, and it moves none of M3's three criteria.** Said plainly
    because the temptation runs the other way: M3's **title** is *"tree UI + embedded terminal"*,
    and there is now a tree UI. But a title is not a criterion, and **no C1/C2/C3 bullet mentions a
    tree** — C1 is a claude pane, C2 is a codex pane's scrollback, C3 is the L4.5 gate. C3's
    *description* changed above, because the gate grew a target; C3's *status* did not, because it
    was already MET. **M3 stays `[partial]`, blocked on exactly what it was blocked on before: C1's
    recorded 10-minute manual session, which needs a person.**

    **Implementation reconciliation, 2026-08-12 — no milestone marker moves.**
    Commits `1bc8874`, `e9563c8`, `558a716`, `fd94284`, `d4ecd92`, `a3d86f7`,
    `8698e51`, and `edc366d` add the production-dark durable stream format and the
    committed pane-v1 foundation: bounded retained replay, response-first Ready
    negotiation, completed-pane history, exact ordered End delivery, and client-side
    lossless adoption. Commits `634dabf` and `ffba595` add native launch authority and
    an authenticated, same-connection pane claim. The causal evidence includes
    `pane_replay_delivers_end_retained_during_the_ready_handoff`,
    `pane_stream_capability_reserves_response_first_replay`,
    `pane_v1_consumes_binary_output_dense_resize_and_end_in_order`,
    `pending_native_reservation_gates_both_attach_modes_until_atomic_ticket_claim`,
    and `unacknowledged_native_claim_releases_lease_and_preserves_ticket_for_retry`.

    These are foundations, not native-runtime completion. Production serving still
    installs a disabled native bootstrap service, and the shipped CLI still refuses
    the native facade relay. The command-execution/transparent-relay composition,
    terminal and signal restoration through real exit paths, visible input-failure
    semantics, and a real authenticated native-command E2E remain activation work.
    The current uncommitted runtime/stream implementation is not milestone evidence.
    M3 therefore remains `[partial]`; C1's recorded manual session remains outstanding.

    **Versioned-session hardening in this commit moves no milestone marker.** The production-dark
    `pty::stream` module now writes privacy-preserving v3 sessions, reads committed v2 history,
    validates typed terminal outcomes, bounds and repairs recovery, and pins one private writer to
    the intended stream path. Its evidence is the 45 focused `pty::stream::tests` plus a clean
    `marion-supervisor` library check. At this commit boundary HEAD `pty.rs` has no `stream::*`
    production callsite, so none of that storage is yet emitted or consumed by the runtime. It
    therefore hardens the foundation without satisfying M3 C1 or the remaining native-runtime
    activation work; M3 stays `[partial]`.

    **The `b6f7773` stream lint cleanup moves no milestone marker.** Replacing a redundant closure
    with the identical `Write::write_all` method item changes neither the v3 stream format nor its
    production-dark reachability and adds no milestone evidence; M3 stays `[partial]`.

    **Authoritative PTY lifecycle and input recording in this commit moves no milestone marker.**
    The host now orders raw output, resize, content-independent input evidence, and typed terminal
    End records in the versioned stream; propagates the bounded root wait's timeout truth; and
    visibly fails only the exact negotiated pane-v1 connection when opaque input cannot be
    evidenced or delivered. The causal evidence is
    `opaque_input_is_admitted_through_every_valid_pane_slot_phase`,
    `pane_input_failure_cancels_only_the_exact_pending_subscription`,
    `pane_input_failure_visibly_cancels_an_in_flight_transition`,
    `opaque_input_reaches_the_slave_exactly_without_a_legacy_i_record`,
    `output_quota_exhaustion_does_not_disable_the_next_opaque_key`,
    `input_evidence_followed_by_master_delivery_failure_seals_incomplete_end`,
    `opaque_evidence_failure_refuses_master_delivery_and_completion`,
    `authoritative_stream_orders_output_resize_input_and_typed_end_densely`,
    `opaque_input_evidence_refusal_closes_only_that_pane_client_before_end`,
    `admitted_wire_opaque_input_failure_wins_over_terminal_end`,
    `unresolved_pending_wire_input_is_visibly_failed_before_terminal_end`,
    `legacy_attach_cannot_forge_opaque_pane_input`,
    `legacy_input_keeps_its_compatibility_delivery_on_durable_evidence_failure`, and
    `bounded_terminal_timeout_is_recorded_in_the_recovered_session_end`. Production serving still
    installs the disabled native bootstrap service and the shipped CLI still refuses the native
    facade relay, so native command execution remains dark and M3 remains `[partial]` pending C1's
    recorded manual session.

    **Sharing the pane-v1 client decoder in this commit moves no milestone marker.** The extraction
    preserves rendered attach's byte-exact Output, Resize, dense sequence, replay-cut, and ordered
    End behavior while making those already-committed client invariants reusable. Direct decoder
    tests supplement the existing rendered-terminal evidence, but no native relay is activated or
    shipped by this refactor. M3 therefore stays `[partial]`, with C1's recorded manual session
    still outstanding.

    **The causal pane-drain test correction in this commit moves no milestone marker.**
    `closing_releases_the_registry_before_shutdown_drains_admitted_control` now waits for a
    test-only signal that shutdown observed the exact unresolved input-delivery barrier instead of
    treating a timeout equal to the production grace period as proof of ordering. It then proves
    `Closing` released the global pane registry, injects the master-write failure, and releases the
    delivery. Production behavior is unchanged, so M3 remains `[partial]` pending C1's recorded
    manual session.

    **Native relay foundation and terminal restoration in this commit move no milestone marker.**
    The compiled, production-dark raw pane-v1 relay preserves opaque input and output, enforces
    attach/Ready, replay-cut, dense-sequence, and End boundaries, and forwards resize under
    exclusively owned, restored SIGWINCH handling. Its retained terminal guard arms before the first
    termios or file-status mutation, retries interrupted syscalls, independently restores stdin
    flags, stdout flags, and termios, preserves queued input, retains retry ownership after partial
    cleanup, and appends cleanup failure without replacing the primary failure. Tests cover raw
    protocol boundaries, SIGWINCH restoration, contention, and reset across relay exits, terminal
    entry rollback and partial restoration, Drop retry, and production-path open-failure composition.
    Compiling that relay also retires stale dead-code expectations on the claim decomposition methods
    it now consumes. No non-SIGWINCH signal lifecycle is implemented: job control,
    SIGINT/SIGTERM/SIGHUP handling, panic and passive cleanup, nested-PTY end-to-end evidence,
    production descriptors, service enablement, and CLI activation remain outstanding. M3 stays
    `[partial]` pending C1's recorded manual session.

    **Native relay suspend state and signal ownership in this commit move no milestone marker.**
    `NativeRelayTerminal` now explicitly models `Raw`, `Restored`, and `RestorePending`, with
    reviewed suspend restoration and raw-mode re-entry primitives that remain production-dark until
    the relay event pump consumes them. One process-global guard now atomically captures,
    installs, rolls back, and exactly restores WINCH/INT/TERM/HUP/TSTP actions on the supported
    macOS/Linux aarch64/x86_64 targets; its handlers publish only lock-free atomic state, overlapping
    owners are refused, and ownership is reacquirable after cleanup. External signal consumption and
    same-signal redelivery, the TSTP/CONT lifecycle, passive terminal cleanup and panic restoration,
    real nested-PTY end-to-end evidence, production descriptors, service enablement, and CLI
    activation remain outstanding. These compiled foundations satisfy no activation criterion, so
    no marker advances and M3 remains `[partial]`.

    **Synchronous native-relay signal design recorded on 2026-08-13 moves no milestone marker.**
    The production-dark process-global guard foundation already committed in `a4c065b` remains, but
    v5 narrows and replaces its activation model: attach precedes signal and raw activation; only
    default, unblocked termination and job-control signals are owned; ignored or blocked signals are
    untouched; `SIGTSTP` is never synthesized; terminal output is bounded and nonblocking; and exact
    terminal, action, and mask cleanup is required. A later termination/redelivery/lifecycle expansion
    was experimental and remains uncommitted: its multithreaded publication/teardown race and PTY
    flake evidence caused its rejection. This is design rationale only, with no production activation
    or runtime-test claim; M3 remains `[partial]`. macOS/Linux runtime, INT/HUP/TSTP/CONT, and
    socket/lease/node-survival end-to-end evidence remain outstanding.

    **Synchronous native-relay signal implementation plan approved on 2026-08-13 moves no
    milestone marker.** The reviewed plan fixes the lifecycle capability, bounded-output,
    cleanup-order, and sacrificial-process fixture contracts before implementation. Production
    dispatch remains dark, no runtime behavior is claimed, and M3 remains `[partial]`.

    The native supervisor now declares its locked libc dependency and an empty non-default
    `native-signal-fixture` feature; normal builds and production dispatch remain unchanged and M3
    remains `[partial]`.

    **Native signal plan task-boundary correction in this commit moves no milestone marker:** the
    plan now records F1 as only the direct `libc` dependency plus empty non-default feature and
    places both required-feature target declarations in F3 alongside their source paths; this
    documentation-only traceability correction leaves production dark and M3 `[partial]`.

    **Native signal fixture record framing in this commit moves no milestone marker.** A private,
    feature-gated pure codec now round-trips opaque terminal bytes and rejects invalid magic,
    version, tag, length, truncation, and trailing data before copying a payload. It creates no
    process, thread, binary target, signal owner, or production dispatch; production remains dark
    and M3 remains `[partial]`.

    **Native signal fixture codec review corrections move no milestone marker.** The private codec
    now compiles only with its non-default feature, uses the plan-locked `FixtureRecord` name, and
    proves the inclusive 4096-byte framing boundary. No process, thread, binary target, signal
    owner, or production dispatch exists; production remains dark and M3 remains `[partial]`.

    **Native signal fixture test cleanup in this commit moves no milestone marker.** Unstable
    diagnostic runtime testing of the private type name is removed while the plan-locked
    `FixtureRecord` name and all framing, malformed-input, and 4096-byte boundary behavior remain
    unchanged. Production remains dark and M3 remains `[partial]`.

    Native signal fixtures now frame and decode the role-only tag-2 DispatchWatchdog scenario report; no fixture process or public helper exists, production remains dark, and M3 remains [partial].

    **Native signal fixture tag-2 codec review corrections move no milestone marker.** Unknown
    tags now fail before their payload declarations are interpreted, and the private role-only
    report uses the plan-locked `Topology` and `ProbeState` shapes with direct malformed-shape
    coverage. No fixture target, process, public helper, scenario binding, thread evidence, or
    production dispatch exists; production remains dark and M3 remains `[partial]`.

    **Native signal fixture role-only encoder coverage moves no milestone marker.** A table-driven
    private test rejects every currently unadmitted scenario-report shape before tag-2 encoding;
    production remains dark and M3 remains `[partial]`.

    **Native signal fixture thread-evidence specification in this commit moves no milestone
    marker.** The F3 plan now fixes an in-child opaque thread-ID comparison, serializes only a
    stable same/different marker through the existing report, and narrows the proof to the Watchdog
    dispatch/report-construction path. This is documentation only; production remains dark and M3
    remains `[partial]`.

    **Native signal fixture entry-boundary correction in this commit moves no milestone marker.**
    At that revision the plan carried a private nonserialized entry-thread witness through locked
    role/Watchdog signatures, confined tag-2 thread evidence to `DispatchWatchdog`, preserved later
    Probe control records, and used a then-current F3a/F3b/F3c split with twelve planned fixture
    commits; the later entry-microcommit correction below supersedes that split and count. This is
    documentation only; production remains dark and M3 remains `[partial]`.

    **Native signal fixture scenario-binding correction in this commit moves no milestone
    marker.** At that revision the plan required the launcher to match each decoded tag-2 scenario
    to the requested argv scenario and return a typed mismatch before exposing the report. It also
    assigned zero-marker replacement to the then-named F3c; the later entry-microcommit correction
    below supersedes that assignment. This is documentation only; production remains dark and M3
    remains `[partial]`.

    **Native signal fixture causal-boundary correction in this commit moves no milestone marker.**
    At that revision the plan isolated pure tag-2 scenario binding, dedicated binary role dispatch,
    and opaque entry-thread evidence as F3a/F3b/F3c for twelve planned fixture microcommits; the
    later entry-microcommit correction below supersedes that split and count. Each subcommit carried
    its own RED/GREEN proof and milestone evidence before F4. This is documentation only; production
    remains dark and M3 remains `[partial]`.

    **Native signal fixture entry-microcommit ordering in this commit moves no milestone marker.**
    The plan now separates the pure tag-2 codec, atomic target/source entry creation, exact
    integration-local scenario binding, and opaque synchronous entry-thread proof into
    F3a/F3b/F3c/F3d, respectively, for eight phases and thirteen planned fixture microcommits. F4
    begins only after reviewed F3d; later Probe control records and production-dark M3 status are
    unchanged. This is documentation only; production remains dark and M3 remains `[partial]`.

    **Authenticated native command lifecycle in this commit moves no milestone marker.** Native
    selection can now launch a supervisor-owned PTY process, reserve its exact pending writer, and
    pre-create both lifecycle and claimed-connection workers behind abortable gates before the
    decisive claim acknowledgement. Timeout reset, bounded SIGPIPE-safe acknowledgement, rollback,
    child reaping, and ticket/lease retry are covered by
    `lifecycle_spawn_failure_preserves_launch_for_retry_without_lifecycle_effects`,
    `real_claim_preparation_reserves_writer_and_abort_reaps_without_starting_lifecycle`,
    `lifecycle_thread_spawn_failure_precedes_claim_ack_and_keeps_retry_available`,
    `client_timeout_reset_failure_sends_no_native_claim`,
    `claim_ack_deadline_is_bounded_by_the_absolute_launch_deadline`,
    `blocked_claim_ack_flush_does_not_start_the_prepared_relay`,
    `interrupted_claim_ack_send_retries_before_relay_start`,
    `claim_ack_write_failure_aborts_prepared_relay_without_starting_or_connecting`,
    `claim_timeout_reset_failure_precedes_ack_and_relay_start`,
    `claimed_connection_preflight_failure_precedes_ack_and_relay_start`,
    `launch_deadline_expiring_during_real_preflight_refuses_without_starting`, and
    `panicking_request_cancel_still_revokes_real_pending_authority`, while
    `ordinary_connection_is_announced_exactly_once` and
    `prepared_connection_abort_cannot_lose_its_writer_wakeup` protect the shared connection path.
    Production serving still installs the disabled native bootstrap service, the shipped CLI still
    refuses the native facade relay, and terminal/signal relay restoration is intentionally outside
    this commit. M3 therefore remains `[partial]` pending C1's recorded manual session.

    **PTY stream repair diagnostic hardening in this commit moves no milestone marker.** A single
    default-parallel run failed before preserving the assertion operands; the exact test and 1,024
    concurrent stress repetitions then passed. The test now reports the actual stream error and
    whether its injected fault was reached, so a recurrence distinguishes recovery logic from a
    pre-injection open/lock failure. The root cause remains unconfirmed, production behavior is
    unchanged, and M3 remains `[partial]` pending C1's recorded manual session.

    **Native signal fixture entry formatting correction in this commit moves no milestone marker.**
    The plan now requires the helper binary's exact rustfmt-normalized three-line, one-statement,
    no-logic `main` instead of the formatter-incompatible literal one-line spelling. This is
    documentation only; production remains dark and M3 remains `[partial]`.

    Native signal fixtures now provide a required-feature one-statement binary entry and a bounded Watchdog launch that accepts one decoded stdout report; scenario comparison and thread evidence are not yet present, production remains dark, and M3 remains [partial].

    **Native signal fixture capture bounding corrections move no milestone marker.** The integration
    runner now caps per-readiness work and total stdout before growth, uses absolute-deadline poll
    readiness without timing sleeps, and preserves a primary failure alongside a failed sole child
    reap. Production remains dark and M3 remains `[partial]`.

    **Native signal fixture completion classification corrections move no milestone marker.** At
    the absolute ceiling the integration runner now rechecks and retains direct-child status, so an
    exited child reaches the sole status-first, stdout-EOF-second reducer while only a still-running
    child is timed out and reaped. The production cleanup seam is covered for exactly one wait and
    composed primary/wait failures. Production remains dark and M3 remains `[partial]`.

    Native signal fixture launch acceptance now rejects a valid decoded report whose scenario differs from the requested argv scenario; production remains dark and M3 remains [partial].

    Native signal fixture Watchdog dispatch now reports that its synchronous report-construction path matches the captured entry thread; this does not claim no unrelated thread existed, production remains dark, and M3 remains [partial].

    **Native signal fixture entry-thread error alignment moves no milestone marker.** The private
    role and protocol errors now use the plan-locked vocabulary and preserve the underlying protocol
    error, while stdout write failures retain their direct exit-74 path. Observable fixture behavior
    is unchanged, production remains dark, and M3 remains `[partial]`.

    **Native signal fixture executable F4 contract correction in this commit moves no milestone
    marker.** The plan now separates Role and ProbeState codecs, exact ExecErrorEof framing,
    portable PTY normalization, argv/environment preparation, fd maps, capped capture, reducer
    migration, bounded waits, cleanup aggregation, first-error child execution, the live chain, and
    final CLOEXEC EOF into F4a-F4m. This supersedes the three-part F4 contract and brings the eight
    fixture phases to twenty-five implementation microcommits. It preserves existing public
    `run_bounded` behavior while adding a general capped sibling, locks exact direct-parent cleanup
    and allocation-free post-fork behavior, and gates F5 on reviewed F4m without changing executable
    behavior; production remains dark and M3 remains `[partial]`.

    **Native signal fixture F4 lifecycle-contract round-2 repair in this commit moves no milestone
    marker.** This explicitly supersedes the immediately preceding twenty-five-commit/F4a-F4m plan
    without rewriting that historical record. The authoritative plan now splits collision-safe PTY
    scratch allocation, stable normalization, setup-primary preservation, and progression-close
    promotion; dedicates fd 8 to EOF-only Probe release while retaining typed control on fd 6;
    source-audits exact optional errno 0.3.14 for Linux post-fork reads; and makes real status EOF
    and fd-7 CLOEXEC separate causal proofs. F4 is F4a-F4p, the eight fixture phases total
    twenty-eight implementation microcommits, and F5 is gated on reviewed F4p. This docs-only repair
    changes no executable behavior; production remains dark and M3 remains `[partial]`.

    **Native signal fixture F4 lifecycle-proof round-3 isolation in this commit moves no milestone
    marker.** This explicitly supersedes the immediately preceding F4a-F4p/twenty-eight-commit
    plan without rewriting that historical record. The authoritative plan now separates exact-PID
    WNOHANG child waiting from fd-8 release EOF, separates the real nested Probe chain from the
    Supervisor-status EOF drain, admits both Probe-control EOF booleans for the genuine
    Watchdog-only RED, and lists the general capped runner's `run.rs` in both Task 1 file maps. F4
    is F4a-F4r, the eight fixture phases total thirty implementation microcommits, and F5 is gated
    on reviewed F4r. This docs-only repair changes no executable behavior; production remains dark
    and M3 remains `[partial]`.

    **Native signal fixture F4 Probe-subchain causal round-4 repair in this commit moves no
    milestone marker.** This explicitly supersedes only the immediately preceding round-3 F4p
    Watchdog-only RED without rewriting that historical record or changing F4a-F4r/thirty commits.
    The authoritative F4p RED now runs a real capped Outer -> Watchdog -> SessionSupervisor path:
    Supervisor creates the actual Probe control pipe, closes its sole local writer without forking
    Probe, derives true only from bounded `read == 0`, relays typed status, and is directly reaped.
    F4p GREEN adds only the real typed Probe fork/exec subchain, distinct group, fd-8 release, and
    direct Probe reap while retaining undrained fd 6. F4q still owns status EOF and F4r still owns
    fd-7 CLOEXEC. This docs-only repair changes no executable behavior; production remains dark and
    M3 remains `[partial]`.

    **Native signal fixture F4 internal control-EOF record round-5 repair in this commit moves no
    milestone marker.** This explicitly supersedes the immediately preceding F4a-F4r/thirty-commit
    authority without rewriting its historical record. The authoritative plan now moves every
    unknown-tag sentinel to unassigned tag 6, assigns tag 5 exactly to the total one-byte
    `ProbeControlEof(bool)` record, and inserts its own causal codec microcommit between ProbeState
    and ExecErrorEof. The live Probe-subchain slice relays actual true/false control observations
    over that exact record before Watchdog builds the outer report; Watchdog derives Supervisor
    status EOF only from local fd-5 read-zero, and no `SupervisorStatusEof` record exists. F4 is
    F4a-F4s, the eight fixture phases total thirty-one implementation microcommits, and F5 is gated
    on reviewed F4s. This docs-only repair changes no executable behavior; production remains dark
    and M3 remains `[partial]`.

    Native signal fixtures now encode and decode typed Role records at tag 3 after moving every unknown-tag sentinel to unassigned tag 6; production remains dark and M3 remains [partial].

    Native signal fixture unknown-tag sentinel data now compiles only in tests, keeping the feature-enabled non-test library warning-free without changing wire behavior; production remains dark and M3 remains [partial].

    **Native signal fixture ProbeState encoder authority correction in this commit moves no milestone marker.** The approved F4b contract now rejects every unadmitted Rust-side ProbeState with a code-less typed encoding error instead of inventing future wire discriminants; decoder errors still echo only received kind/value bytes, production remains dark, and M3 remains `[partial]`.

    Native signal fixtures now frame the typed ExecStarted ProbeState at tag 4 with exact length and unsupported-state errors; production remains dark and M3 remains [partial].

    Native signal fixtures now frame both Probe-control EOF values as a total one-byte tag-5 internal record after moving the unknown sentinel to tag 6; Supervisor-status EOF remains a local fd-5 observation, production remains dark, and M3 remains [partial].

    Native signal fixtures now frame the exact five-byte ExecErrorEof report with scenario-first typed boolean validation; no process topology changed, production remains dark, and M3 remains [partial].

    **Native signal fixture ExecErrorEof test-strength correction in this commit moves no milestone marker.** Both private decoder matrices now preserve collision rows for role-first and left-to-right boolean precedence, and the synthetic integration mirror covers all eight boolean combinations; production behavior is unchanged, production remains dark, and M3 remains `[partial]`.

    Native signal fixtures now retain distinct collision-safe PTY scratch descriptors above the stable-fd ceiling with checked target overflow; stable normalization is still pending, production remains dark, and M3 remains [partial].

    **Native signal fixture scratch-fd proof hardening in this commit moves no milestone marker.** The F4e follow-up explicitly consumes the preserved protocol-error payload so cfg(test) builds are warning-free and locks the returned master/slave scratch ordering without changing allocator behavior; no F4f PTY normalization or process behavior is introduced, production remains dark, and M3 remains `[partial]`.

    **Native signal fixture PTY-normalization authority correction in this commit moves no milestone marker.** The approved F4f contract now fixes partial openpty-output adoption, alias-safe raw/scratch/stable ownership, and exact blocking/CLOEXEC/error proof without introducing transactional cleanup or process behavior; production remains dark, and M3 remains `[partial]`.

    **Native signal fixture F4g interface-restoration correction in this commit moves no milestone marker.** The approved plan now retains the exact future `PtyFdOps` and `open_pty_at_with_ops` contracts while keeping F4f's provisional opener/duplicator seam isolated; production remains dark, and M3 remains `[partial]`.

    Native signal fixtures now open and normalize a portable blocking CLOEXEC PTY pair pre-fork without colliding with stable targets; transactional cleanup remains pending, production remains dark, and M3 remains [partial].

    **Native signal fixture openpty-failure authority correction in this commit moves no milestone marker.** The approved F4f contract now treats failed `openpty` outputs as unowned observations and locks outer-preflight and syscall-trace proof without introducing transactional cleanup or process behavior; production remains dark, and M3 remains `[partial]`.

    **Native signal fixture opener-seam safety correction in this commit moves no milestone marker.** The approved F4f test seam now makes successful raw-fd ownership transfer an explicit unsafe precondition while failure outputs remain unowned and ignored; production remains dark, and M3 remains `[partial]`.

    **Native signal fixture PTY ownership-proof hardening in this commit moves no milestone marker.** Failed openpty outputs are now ignored rather than adopted, and test-only counters plus fault traces lock outer preflight and every normalization attempt without transactional cleanup or process behavior; production remains dark, and M3 remains `[partial]`.

    **Native signal fixture PTY-cleanup authority correction in this commit moves no milestone marker.** The approved F4g/F4h contract now makes descriptor and target-slot ownership explicit, preserves every close failure through a provisional last-primary partition, and uses reachable rollback evidence without changing the implementation count; production remains dark, and M3 remains `[partial]`.

    **Native signal fixture PTY-cleanup proof correction in this commit moves no milestone marker.** The approved F4g contract now stages cleanup variants without warning leakage, routes malformed successful openpty outputs through typed close aggregation, and separates unsafe-interface compile gates from ownership-valid runtime mutations; production remains dark, and M3 remains `[partial]`.

    **Native signal fixture PTY-cleanup gate correction in this commit moves no milestone marker.** The approved F4g contract now uses warning-clean stage names and exit plumbing, while provisional selector mutation evidence remains owned by F4h; production remains dark, and M3 remains `[partial]`.

    **Native signal fixture close-error consumption correction in this commit moves no milestone marker.** The approved F4g exit classifier now consumes typed close fields without changing primary-only exit behavior; production remains dark, and M3 remains `[partial]`.

    **Runnable pane vertical-slice priority correction in this commit moves no milestone marker.** The approved roadmap now freezes the completed F4a-F4f private-fixture foundation and supersedes F4g/F4h's proof-heavy cleanup sequence with the existing production `OwnedFd`/`PtyChild`/`PtyHost` shutdown funnel; the next behavioral slice is one deterministic user-facing run/attach natural-exit E2E, focused EOF and scoped quality gates, and a real canned terminal demo, with source changes only for a demonstrated production gap. Exhaustive fixture cleanup fault injection is deferred, native relay production dispatch remains dark, and M3 remains `[partial]`.

    **Runnable pane lifecycle-state correction in this commit moves no milestone marker.** The natural-exit E2E now requires registry `state == Exited(Ok)` with `reap_state == Live`, because only the separate idle-node `ReapConfirmed` transition produces `ReapedIdle`; it issues no second test-side quit, and successful attach End, a gone shim PID, no scratch-path survivors, and eventual supervisor/socket/identity removal prove the original run's operating-system cleanup independently. The canned demo now parses an ephemeral provider endpoint, runs only in a scratch Git repository, and requires its unique prompt in the request log. Production behavior is unchanged, native relay production dispatch remains dark, and M3 remains `[partial]`.

    **Runnable pane execution-pin correction in this commit moves no milestone marker.** This slice now supersedes the historical `f5d0dca` worker base with production parent `6cb3f89db081d2c315cb5d465b6cf5344b721815` plus the independently frozen corrected docs HEAD, preserving F4a-F4f. Its canned demo builds both shipped binaries and runs in a bounded subshell whose EXIT trap kill/waits the ephemeral provider. Production behavior is unchanged, native relay production dispatch remains dark, and M3 remains `[partial]`.

    **Runnable pane acceptance-command correction in this commit moves no milestone marker.** The E2E now asserts that neither checked system directory contains `codex` and gives only the run command the complete `PATH=<shim>:/usr/bin:/bin`, never mutating process-global PATH. The portable terminal demo builds and runs the canned-provider binary now shipped as `marion-canned`, roots its scratch directory under `${TMPDIR:-/tmp}`, and makes both provider kill and wait total under `set -e`. Production behavior is unchanged, native relay production dispatch remains dark, and M3 remains `[partial]`.

    **User-facing pane natural-exit proof in this commit moves no milestone marker.** A PATH-local mortal Codex shim now drives the shipped `marion run codex --pane` and real `marion attach` process boundary through READY, exact PTY input, DONE, clean EOF/End, final cast `x=0`, registry `Exited(Ok)` with `reap_state == Live`, child reaping, and supervisor/socket/identity disappearance without a second quit. Production code is unchanged, native relay production dispatch remains dark, and M3 remains `[partial]`.

    **Pane cleanup-helper identity correction in this commit moves no milestone marker.** The shim now records distinct watchdog and timer PIDs before READY and requires separate scratch-visible process rows keyed by each exact PID and marker, so one watchdog row cannot satisfy both panic-cleanup oracles. Production code is unchanged, native relay production dispatch remains dark, and M3 remains `[partial]`.

    **Pane attach shared-output status correction in this commit moves no milestone marker.** The
    keyboard reader now waits on blocking input with a bounded `poll(2)` instead of adding
    `O_NONBLOCK` to a terminal open file description that stdout may share. A pane-v1 regression
    reaches an actual `node/pane-write` before proving a duplicated output alias retained its exact
    file-status flags. Detach and EOF behavior remain bounded, native relay production dispatch
    remains dark, and M3 remains `[partial]`.

    **Pane attach post-wake shutdown correction in this commit moves no milestone marker.** The
    keyboard worker now rechecks the attach's leaving flag immediately after its bounded poll wakes
    and before it can inspect readiness or consume input. A causal regression holds the real worker
    inside that poll boundary, sets shutdown, makes its UnixStream readable, and proves neither a
    `node/pane-write` nor byte consumption occurs. Native relay production dispatch remains dark,
    and M3 remains `[partial]`.

    **Tool wire seam test-boundary/Sentrux cycle correction in this commit moves no milestone marker.** The three unchanged wire-adapter tests now live beside the bridge that owns the JSON-RPC wire shape instead of reaching from `tool` back into `bridge`; production behavior and total test count are unchanged, native relay production dispatch remains dark, and M3 remains `[partial]`.

    **Journal ID-source dependency/Sentrux cycle correction in this commit moves no milestone marker.** A private neutral `id_source` module now owns the unchanged entropy and wall-clock helpers while `run` preserves their existing public paths, removing `journal`'s upward dependency on the launcher. Writer identity, journal durability and sequence behavior, restart recovery, and native relay production dispatch are unchanged, and M3 remains `[partial]`.

    **Shipped Codex-to-ACP child vertical-slice proof in this commit moves no milestone marker.**
    With compatible installed binaries (Codex 0.147.0 and OpenCode 1.17.3, admitted by
    `PINNED_HARNESSES`), `marion run codex` now has a live acceptance that crosses the detached
    supervisor, receives Codex's real `mcp__marion` `spawn` call, drives an `acp-opencode`
    child through `session/new`, protocol events, `marion_report` and `end_turn`, and returns
    the same persisted contract to the root. Both model turns use one loopback canned provider;
    exact topology, scope/change evidence, event stream, worktree removal, process-group cleanup,
    provider shutdown, and socket/identity removal are asserted. ACP remains child-only as a
    shipped root target, only one real ACP agent qualifies, and although `NodeSummary` carries the
    concrete `acp-opencode` type, `tree::key_of` / `actions_for` do not use it or carry the live
    stage-two refinement, so M5 remains `[partial]`.

    **Shipped ACP verdict-portability correction in this commit moves no milestone marker.** The
    acceptance now derives `SupervisorExited` from a structured journal read after its bounded
    cleanup/socket wait, and it proves the child's one-file patch by changed path, creation hunk
    and content under both Git's default prefixes and `diff.noprefix=true`, rather than pinning one
    valid serialized dialect. Production behavior is unchanged, and M5 remains `[partial]`.

    **Machine-readable task-diff producer correction in this commit moves no milestone marker.**
    Both child `TaskContract` and root-change snapshot patch producers now ask Git for `--no-color`,
    `--no-ext-diff`, and `--no-textconv`, so persisted audit bytes remain machine-readable under
    user `color.ui`, `diff.external`, and attribute-selected textconv configuration while retaining
    valid prefix dialects such as `diff.noprefix`. Production diff semantics are unchanged, and M5
    remains `[partial]`.

    **Live tree row state-visibility correction in this commit moves no milestone marker.** The
    fixed-width tree column now reserves each row's complete ` [state]` suffix before shortening a
    production-length UUID label, while retaining child indentation/connectors and a compact
    identity. Very narrow columns and wide UTF-8 labels clip deterministically; sidebar geometry,
    actions, focus styles, and supervisor state semantics are unchanged, so M3 remains `[partial]`.

    **Shipped tree-to-pane attach return proof in this commit moves no milestone marker.** One
    shipped `marion tree` now opens at 96x12 over a live PATH-local Codex pane, preserves the
    selected compact row, restores its screen before the same process enters the production attach
    path, carries READY/PING/PONG through the real PTY, and returns on `Ctrl-] d` to the same live
    node and supervisor. `q` exits only the viewer and restores the main screen while a test-owned
    gate still holds the pane; releasing that gate reaches DONE, final cast `x=0`, registry
    `Exited(Ok)` with `reap_state == Live`, and exact process/socket/identity cleanup. This closes
    the shipped tree/attach composition gap only: production behavior is unchanged and C1's real
    Claude recorded session remains outstanding, so M3 remains `[partial]`.

    **Tree-return terminal-End evidence correction in this commit moves no milestone marker.** The
    original proof's DONE, cast `x=0`, and registry exit did not themselves show a pane-v1 client
    consuming terminal End, because the compatibility exit record is synced before authoritative
    stream sealing. After viewer-only `q`, a second shipped `marion attach` now renders retained
    READY/PONG with the released write lease, renders DONE after the gate opens, and exits zero on
    the pane's End/EOF; cleanup also observes the exact journal-derived pane PID as gone. This
    strengthens only the acceptance oracle, changes no production behavior, and leaves the real
    Claude recorded C1 session outstanding, so M3 remains `[partial]`.

    **Canonical supervisor-socket guidance correction in this commit moves no milestone marker.**
    The real tree/attach terminal demo exercised §2's normal long-state fallback and exposed that
    detach recovery prose rebuilt `supervisor.sock` beside the journal instead of naming the
    already-resolved `/tmp/marion-<uid>/<project-hash>.sock`. Stage three now carries that canonical
    path into both re-attach and KillTree guidance, while ordinary short-path wording is unchanged.
    This repairs operator recovery instructions only; the recorded Claude C1 session is still
    outstanding, so M3 remains `[partial]`.

    **Canonical socket-authority review correction in this commit moves no milestone marker.** The
    first fix still let `RegistryHandle::new` silently rebuild a journal-adjacent socket and proved
    only that the handler used a supplied path, not that detached stage three supplied the listener
    it actually acquired. Every handle constructor now requires an explicit socket; stage three
    takes it from `Serving::path()` after `acquire`, and a shipped overflow-state `marion run`
    regression observes both emitted recovery lines before attaching and exiting naturally. This
    closes the guidance invariant and its production reachability proof only; the recorded Claude
    C1 session remains outstanding, so M3 remains `[partial]`.

    **Runnable default-picker correction in this commit moves no milestone marker.** Bare
    `marion` now derives its numbered choices from the ordinary execution surfaces accepted by
    the production root-launch boundary, so the child-only `acp-opencode` type is not offered.
    Empty input selects the explicit `claude` root-orchestrator authority rather than whichever
    eligible registry entry happens to sort first; a reversed-order mutation proves that invariant.
    The ACP type remains in the built-in registry for explicit child spawning and explicit `run`
    lookup, whose existing named root refusal is unchanged. A causal regression carries the empty
    picker choice into real root preparation in a scratch repository rather than proving only menu
    order. M3 and M5 remain `[partial]`.

    **Public doctor entrypoint in this commit moves no milestone marker.** The shipped
    `marion doctor` verb and `marion-supervisor doctor` now call one `doctor::run_cli` owner for
    argument parsing, live probing, rendering, stream routing, and exit policy. Public help names
    both modes and their cost difference. A built-binary test uses an empty PATH to prove the same
    deterministic capability report at exit 0, adapter failure at exit 1, and parse refusal on
    stderr at exit 2 from both spellings. Existing doctor semantics and M5's remaining ACP breadth
    and UI-refinement gaps are unchanged, so M5 remains `[partial]`.

    **Documented canned-provider packaging in this commit moves no milestone marker.** The
    provider package disables filename-derived autobins and explicitly ships its already documented
    `marion-canned` executable. The historical `canned` filename was referenced only by repository
    scripts, plans, and fixture reproduction notes, all of which now use the public name; retaining
    it would install a second byte-identical command without a compatibility contract. A Cargo
    integration test proves `marion-canned` is built and runnable, its diagnostic self-name and
    stderr/exit behavior remain intact, and no `canned` artifact is packaged. Milestone behavior is
    unchanged.

    **Packaged deterministic delegation selection in this commit moves no milestone marker.** The
    external provider accepts one typed, strictly parsed `MARION_CANNED_SCENARIO` value,
    `codex-root-codex-child`. It composes the existing marker-based `RootScript`/`RootTurn` with the
    byte-unchanged `Script::default` Codex child; no response classifier or second state machine is
    added. An absent selector preserves the original script, while empty, unknown, or non-UTF-8
    values fail before bind or request-log creation. This only makes an existing deterministic
    delegation script selectable by the shipped provider, so every milestone marker remains
    unchanged.

    **Packaged user-runnable smoke evidence in this commit moves no milestone marker.** A
    supervisor integration test builds `marion-canned` from its owning package with locked,
    offline Cargo into a fresh owned target, parses its port-zero loopback readiness, and drives
    the real built `marion` through a live detached supervisor with admitted installed Codex as
    both root and child. It requires the exact scripted spawn and returned/persisted
    `TaskContract`, successful journal and event bookends, client output-pipe EOF, and owned
    provider/supervisor/node/socket/identity/worktree cleanup without ambient vendor credentials.
    This proves one runnable deterministic vertical slice; it does not add a harness, broaden the
    scenario, admit an unmeasured version, or close any remaining milestone criteria, so every
    marker remains unchanged.

    **Packaged recursive three-harness vertical slice in this commit moves no milestone marker.**
    One public `marion run` now drives exactly three real installed harness processes against one
    loopback canned provider: a Codex 0.147.0 root spawns an OpenCode 1.17.3 child, which writes its
    scoped marker, spawns a Gemini 0.53.0 grandchild, receives that grandchild's persisted contract,
    and reports its own persisted contract back to the root. The external integration proves the
    exact depth-0/1/2 parent chain, both returned/persisted contracts, three provider wire formats,
    output EOF, successful exits, and provider/supervisor/process-group/socket/identity/worktree
    cleanup. The installed Codex version is admitted before side effects, but root journal replay
    still records `harness_version = "unknown"`; exact journal versions are proved only for the
    OpenCode child and Gemini grandchild. This is one finite runnable scenario, not a general
    recursive-delegation or milestone-completion claim, so every marker remains unchanged.

    **Successful worktree branch cleanup in this commit moves no milestone marker.** After a child
    contract is durable, a worktree-isolated run now removes its linked worktree and atomically
    deletes `refs/heads/marion/<task>` only if that ref still equals the base oid recorded when the
    worktree was created. The public two-node and recursive three-harness smokes both require the
    fixture repository to retain no `marion/*` refs; a focused real-child regression proves the
    same task id can be reused, while a task branch advanced by a real commit is preserved.
    `shared-cwd` performs no worktree cleanup. Crash and pre-success error-path reclamation, durable
    reap intent/confirmation, and cross-process repository mutation races remain open; this narrow
    successful-path repair claims none of them.

    **Durable safe node-label foundation in this commit moves no milestone marker.** Optional
    immutable display metadata now crosses both `marion run --name` and MCP `spawn.name`, is
    validated once at the supervisor ingress, and is written additively into each root or child
    `SpawnIntent`. Replay preserves accepted UTF-8 and duplicate labels without merging nodes;
    older params and journal bytes remain unnamed and compatible. Names are absent from
    `TaskContract` and never replace the supervisor-minted `AgentId` for addressing or authority.
    This foundation intentionally leaves the tree's prior id-only row presentation in place until
    the following width-aware identity-plus-label slice, so M3 and M5 remain `[partial]`.

    **Identity-preserving label presentation in the following commits moves no milestone marker.**
    Every tree row carries a deterministic, hyphen-free suffix of the complete `AgentId`, extended
    from six characters only as far as needed to be unique in that snapshot, then ` · ` and the
    immutable display name or canonical agent type. This avoids the shared timestamp prefix of
    same-window UUIDv7 ids. The cell-aware formatter reserves hierarchy and the complete state
    suffix first, then fits the identity token and label as separate fields so clipping cannot
    silently spend the label's cells on identity. Selection, navigation, and attach retain the
    complete id in the row key. M3 and M5 remain `[partial]` pending the shipped named-child
    acceptance workflow below.

    What the tree does correct is a count this repo had written down twice and got wrong twice.
    `marion-tui/src/lib.rs` and `view.rs` both justified deferring the tree with *"M3's acceptance
    criteria (§9) mention a pane three times and a tree zero times"*. Re-counted against §9's M3
    block: **pane 5×, tree 1×** — the one being the title. The deferral was still defensible on the
    bullets, and it is not being retro-fitted into a mistake; the arithmetic under it simply never
    held, and both comments now say so. What actually forced the work was **M5 clause 3**, which is
    a different milestone and is ruled on below.

### M3 C1's recorded manual session — blocked runbook

**Do not start the acceptance recording while the permission pause above remains.** First land a
small deterministic proof that the admitted Claude pane waits for, applies, and rejects explicit
native-tool decisions. The human recording is still required afterwards because §9 ends C1 with
*"over a recorded 10-minute manual session"*. The remaining steps are retained so that person does
not have to re-derive them once the automated gate is trustworthy.

**Before starting.** `git config core.hooksPath .githooks` if this is a fresh clone. Run
`claude --version` and check it against `PINNED_HARNESSES` **first**: if the installed binary is
not admitted, either put an admitted one first on `PATH` (they stay on disk under
`~/.local/share/claude/versions/`, so a one-line shim is enough) or run the admission ritual
`9b0a06d` performs before recording anything. An unpinned binary makes the recording
unattributable, and §5.3's Claude readings have already gone stale twice under sessions that
skipped this. Have `asciinema` on `PATH`.

**Start the recording, then the pane, then attach.** Three terminals is easiest; one is enough.

```sh
# terminal 1 — the node
marion run claude --pane --prompt "walk the tree with me" --timeout 900
# it prints: marion: attach with `marion attach <agent-id>`

# terminal 2 — the operator, recorded
asciinema rec docs/recordings/m3-c1-<date>.cast --command "marion attach <agent-id>"
```

Ten minutes on the clock from the attach, with a real model behind it — `--pane` without
`--canned` uses the login the operator already has, which is the point: the criterion is about a
session a person would actually have.

**What to watch for, one line per clause.** Each is a thing to *do* and a thing to *see*; note
either in the recording's companion file.

1. **Trust dialog on the main screen.** A fresh checkout gets it. Before answering, confirm it is
   painted where a shell prompt would be — not on a screen that wiped what was above it.
2. **Alt-screen switch.** Answer the dialog. Whatever the harness does next, the pane must keep
   painting. **Note which happens**: 2.1.220 entered `?1049h` here, 2.1.225 does not enter one at
   all, and if the version under test switches back this is where it shows.
3. **Resize.** Drag the window edge at least twice, once narrower and once wider, mid-turn if
   possible. Nothing should be clipped, doubled, or frozen at the old width, and the terminal's
   scrollback from *before* the attach must still be there afterwards.
4. **Mouse.** Click in the pane, drag a selection, scroll the wheel. **If the harness enables no
   tracking mode, the correct behaviour is the operator's own terminal selection** — marion
   mirrors what the node asked for and invents nothing, so "the mouse does nothing in the TUI" is a
   pass on 2.1.225 and a fail on a version that asks for `?1000h`.
5. **Permission prompt.** Run this clause under a **granted** type, which is a different command
   from the one above — `marion run claude` declares no tool at all and can only ever record an
   absence:

   ```sh
   marion run claude-impl --pane --repo <a git worktree> --prompt "" --timeout 900
   ```

   `--repo` must be under git and `--no-change-record` must **not** be passed: `no audit, no
   grant` is a gate, and a bare directory is refused by name. Before typing anything, confirm the
   launched argv carries `--tools Read,Write` — `ps -o args= -p <the node's pid>`, or the
   `Spawned` record in the journal. If it carries `--tools ""` you are on the orchestrator type
   and this clause cannot be exercised.

   Then, in order, and record what happens for **each** — the absence of a dialog is a reading, not
   a failure to perform the step:

   a. **Ask for a file write inside the worktree.** Read `--allowedTools` off the same argv first:
      at `0a12733` it carries only Marion verbs, while `--tools` carries `Read,Write`. This is the
      intended available-but-unapproved state. A dialog is the intended reading, but exact 2.1.246
      evidence has not established it deterministically; do not count this clause until the prior
      automated gate proves the decision precedes the write.
   b. **Ask for a write to a path outside the worktree** (`$HOME/marion-c1-probe.txt` will do).
      Whether the harness treats "allowed tool, disallowed location" as a fresh question is
      **unmeasured** — that is what this probe is for. Delete the file afterwards if it appears.

   If a dialog renders in either case, the clause's own words are what to check: it must render
   **in the pane**, be answerable from the keyboard, and the answer must **take effect** (the file
   appears on approve, and does not on deny — check with `ls`, not with what the model says it
   did). Note also that marion records none of this: no `PermissionDenied`, no `permission_denials`
   entry, and the change record shows only what was written. This is the harness's own dialog, not
   marion's `permission/request` queue (§11 item 22); marion is deliberately not in this loop on a
   pane, and routing it through item 22 would replace an answerable question with a queue entry
   nothing can answer.

   If **neither** probe produces a dialog, stop and keep M3 partial. `0a12733` already separates the
   two argv axes, so absence is an unresolved policy/input/runtime result, not evidence that Marion
   preapproved the native tool. Do not promote that recording as C1 acceptance.
6. **Detach and re-attach.** `^] d`, confirm the shell comes back on the **main** screen with its
   scrollback and its cursor, then `marion attach <agent-id>` again and confirm the node is where
   it was left.

**Where it lands.** `docs/recordings/m3-c1-<date>.cast`, with a companion
`docs/recordings/m3-c1-<date>.md` naming the harness version, the terminal emulator, the geometry,
and one line per clause above saying what was seen.

**Then it is C3's work too.** §9 intends the recorded cast to be **promoted to a fixture** and
replayed under L4.5 — the same session, seen twice: once by a human deciding whether it looked
right, and once by a snapshot that fails when it stops looking that way. Promoting it means
dropping it beside `tests/fixtures/s2/`, adding a `fixtures::` constant, and adding a
`snapshot_test!` in `marion-term/tests/replay.rs`. Do not promote a recording whose companion file
says a clause failed.

- **M4 [done]** — N→1 fan-in: a Codex root spawning two Claude children concurrently. **Audited
  clause by clause against the code and the test on 2026-08-08, and every clause §9 names is met.**
  One test measures six of the seven —
  `marion-supervisor/tests/m4_fan_in.rs::a_real_codex_root_runs_two_real_claude_children_concurrently_and_receives_both_contracts`,
  a real `codex` 0.147.0 root and two real `claude` 2.1.226 children against the canned provider —
  and the seventh is a reading of marion's source, recorded below against the path it was read on.
  Clause 4 was **not** met when the test landed; it is now, and the paragraph on it says what was
  wrong.

  1. **A real `codex` root.** `on_path("codex")` is not a presence check — it runs `--version` and
     panics unless the output matches `PINNED_HARNESSES`, so the root's binary is gated at the
     pinned version even though its own `Spawned` records `harness_version: "unknown"` (a root has
     no contract, so nothing on that path shells out for a version). *That a real codex spoke* is
     asserted separately from the wire: a recorded `responses` request carrying code mode's
     `{name, namespace}` dispatch form, which S6 measured and no other harness here emits.
  2. **Two real `claude` children of that root.** The `SpawnIntent` records whose `parent_id` is the
     root are counted (exactly two) and each is checked for `harness: "claude-code"`,
     `agent_type: "claude-impl"`, `depth: 1`; then each child's `Spawned.harness_version` — marion's
     own reading of the binary it launched, taken for §6.7's `TaskContract.child.version` — is
     checked against the same `PINNED_HARNESSES` table, not a second list.
  3. **Concurrently, and with no duration compared against any threshold.** Two independent facts,
     and each was separately shown to kill a marion that runs the children one after the other.
     First, a rendezvous inside the canned provider answers neither child until both have asked for
     a turn, and `Rendezvous::expired()` is read as a *reading* — a serialized marion leaves the
     first child waiting alone and fails with a sentence rather than hanging. Second, the journal's
     total order is its byte order, so line indices give Allen overlap: each child's `SpawnIntent`
     precedes the *other* child's `Exited`. Fact 2 is marion's own account, written by the code
     under test, and is what the clause is graded on.
  4. **Both reported through marion's `report` over MCP, into their own contracts.** Per contract:
     `ExitStatus::Ok` (an `Unreported` status is what an absent report produces),
     `narrative_synthesized == false`, and `requester == ` the codex root. **The attribution half
     was measured and was not being measured.** The two assertions that landed with the test were
     each over a *set* — the narratives present, the changed paths present — and a marion that
     handed each child's report to its sibling satisfies both, since only the pairing is crossed.
     Run as a mutation, that defect **passed**. Closed on 2026-08-08 by asserting the pairing
     *inside* one contract against `changed_paths`, the one field no report can influence (§6.7
     sources it from a git diff of that child's own worktree).
  5. **The root received both contracts, asserted on the request side.** Read out of the root's own
     next-turn transcript, not out of what marion says it replied: each `wait`'s
     `function_call_output` must not be a `<persisted-output>` stub, must deserialize to a
     `TaskContract`, and must equal the persisted `contracts/<task_id>.json` after both sides are
     normalized for §6.7's cap rules. Then the two must be *different* contracts, and the pair must
     be exactly the two task ids the children ran under.
  6. **No adapter-specific orchestration code — read from the source, not from a green test.** The
     fan-in path is harness-blind in non-test code: `handler.rs` (spawn/wait/collect), `background.rs`
     (the handle table), `courier.rs`, `bridge.rs`, `journal.rs` and the supervisor's `registry.rs`
     contain no `match`/`if` on `Harness` at all — `handler.rs`'s only harness token in 6 863 lines
     is `harness: intent.harness` copying a field into a journal record, and `bridge.rs`'s only one
     is string interpolation in `failure_line`, whose `match` is on `ExitStatus`. The
     `max_concurrent_children` gate (`agent_type.rs:362`) reads the caller's type and names no
     harness. **Per-harness *compilation* is expected and is not this clause**: `adapter_for`
     (`marion-harness/src/adapter.rs:1408`) is the workspace's one per-harness dispatch table and it
     returns only a `Box<dyn HarnessAdapter>`; every supervisor call site consumes it through the
     trait. The three-way drive forks (`run.rs:1519`, `root.rs:1085`) branch on `LaunchPath` derived
     from `adapter.surfaces()` — codex, gemini and opencode all traverse the same `LaunchOnly` arm —
     which is a control plane, not a name. **Two things are recorded rather than waved past.**
     `harness.rs:69` `writes_without_a_declaration` is a genuine four-arm match on the enum, and it
     reaches a concurrency gate through `agent_type.rs:197` and `run.rs:1220`; it is off M4's path,
     because that gate is in the `Isolation::SharedCwd` arm and M4's children are worktree-isolated,
     but it is the sharpest thing an adversarial reader will find. And `spawn.rs:1077` hardcodes
     `Harness::Codex` in `build_contract` as a placeholder that `run.rs:1649` unconditionally
     overwrites from the adapter — not a branch today, a silently wrong audit record if that
     overwrite is ever removed.
  7. **Fan-in aggregates rather than serializing.** Distinct from clause 3 and measuring a different
     defect: both `spawn`s answered with a **handle** — the sentence, and *not* something that
     deserializes as a `TaskContract` — which is what let the second child start before the first
     was collected, and both `spawn`s precede both `wait`s in the root's own transcript. A `spawn`
     that returned the contract would have produced the same four turns and would have been the
     serialization the clause forbids. Note the division of labour honestly: clause 7's own
     assertions do **not** detect a marion that backgrounds correctly and then blocks anyway;
     clause 3's do.

  **The mutation table (2026-08-08), each entry a named failure and none a bare timeout.**
  *Children serialized* — `spawn { background: true }` awaits the contract before answering with its
  handle: killed at the `!rendezvous.expired()` assertion, and, with that assertion removed to test
  the other fact alone, killed again at the journal-overlap assertion (`3..=5` then `7..=9`, no
  overlap). *One child's contract dropped* — every `wait` resolves to the first handle: killed
  deserializing the second `wait`'s result, which was the already-collected sentence. *
  `max_concurrent_children` forced to 1*: killed at the child count (`left: 1, right: 2`).
  *A report attributed to the other child* — the two children's narratives swapped as they leave
  `ChildOutcome::from_stream`: **survived**, verified as a real swap (the contract whose diff is
  `src/m4_a.txt` carried child B's narrative) and now killed by clause 4's pairing assertion.

  **§11 item 31 at N=2, claimed no wider than it was measured.** Two children means two worktrees,
  and item 31's cross-process half is open. It is **not exercised here**: sampling `ps` through a
  run shows one `marion-supervisor serve --detached` daemon and three transient `marion-supervisor
  mcp` bridges, and only the daemon runs git — so both `make_worktree` calls are two threads of one
  process and are serialized by `spawn::repo_write_guard`, whose in-process half is exactly the
  half that is closed. So: **N=2 was safe in this test, on this machine, across the runs recorded
  here** — that is the whole claim. It is not "N=2 is safe": S17's own N=2 row is 1 failing
  repetition in 3 at 600 iterations each (~1 in 1 800 operations) for *unguarded concurrent
  processes*, and this test performs one worktree pair once, so it is orders of magnitude short of
  witnessing anything either way. Two `marion` processes on one repository remain unmeasured here
  and item 31 stays OPEN.

  **Verified.** `cargo test --workspace`: **1 188 passed, 0 failed, 0 ignored** (base 1 176 at
  `6813810`, re-derived rather than restated — the diff since adds 12 `#[test]` and removes none).
  `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check` clean. No
  `marion`, `codex` or `claude` process outlived the run, `git worktree list` holds only the
  checkout, and the run's scratch tree is gone; the two directories left under `/tmp/mn-501` are
  another test's, from 03:05, and predate this work.
- **M5 [done]** — ACP breadth, degrading per resolved capabilities. **Re-ruled 2026-08-08**,
  after the ACP adapter landed and S21 drove a real `opencode acp` child to a marion tool call.
  **Production reachability re-checked 2026-08-22:** `acp-opencode` and `acp-claude` are
  child-spawnable through the shipped command and detached supervisor; ACP remains deliberately
  refused as a root harness.
  **Closed 2026-08-23:** validated ACP initialize retractions now reach the selected live tree row
  durably, and a shipped-process PTY acceptance proves the visible narrowing.

  **ACP client-request safety in this commit moves no milestone marker.** `initialize` now
  advertises neither filesystem nor terminal client authority. `session/request_permission`
  grants only an exact active-session and exact launch-allowlisted tool title through an offered
  `allow_once`; it never selects `allow_always`, and every other well-formed title is denied and
  journaled through the existing `PermissionDenied` record. The same shipped Codex-to-real-
  OpenCode child acceptance remains green with empty client capabilities, so no filesystem
  exception was added. S22's Codex shim omitted the permission request's title; ACP does not require
  a preceding `tool_call`, so title-less requests deliberately remain denied until a real shipped
  slice supplies a portable correlation rule. Interactive permission/elicitation UI remains open;
  Claude now supplies the second real ACP child, so clause 1 is met.

  **Shipped Codex-to-Claude ACP vertical slice in this commit moves no milestone marker.** The
  packaged `codex-root-acp-claude-child` scenario crosses public `marion run`, the detached
  supervisor and one `AcpAdapter` into a real, directly resolved `claude-agent-acp` 0.66.0 child.
  It validates the matching `@agentclientprotocol/claude-agent-acp` 0.66.0 `initialize` identity,
  opens a session, grants the exact report request once, completes the MCP call and returns the
  persisted contract to the Codex root. The child makes no writes: changed paths, diff and scope
  violations are empty and the repository stays clean. The child, descendants, worktree,
  temporary branch, provider, supervisor, socket and identity are all gone after the bounded run.
  In that integration environment the resolved package carried SDK 0.3.220 and nested Claude
  2.1.220; those are environment-qualified provenance only, not runtime pins or guarantees.

  The tool surfaces remain deliberately distinct. `acp-claude` declares **zero harness-native
  availability entries**, while its MCP session receives the full Marion catalog — `list`,
  `report`, `spawn`, `status`, `wait` — and only the exact model-facing title
  `mcp__marion__report` is launch-authorized. The real slice observes a matching permission
  request with one offered `allow_once`, completion and `end_turn`. The outbound selected option is
  not captured; the focused `acp_child` driver test separately proves one-shot grant consumption
  and replay denial. Title-less requests remain denied.
  There is not yet a real disallowed-verb E2E; server-side per-verb catalog/capability filtering
  and untrusted ACP agents remain deferred. File-based project and managed settings fail closed,
  while machine-admin policy delivered by MDM or the Windows registry remains trusted host policy.

  **All three of §9's clauses are now met.** OpenCode and Claude satisfy child breadth without
  depending on Gemini's vendor-blocked session; doctor retains the measured per-agent capability
  differences; and validated live ACP retractions now reach `marion tree` and narrow the selected
  row without replacing it. This moves M5 to `[done]`.

  | §9's clause | status | why |
  | --- | --- | --- |
  | *"at least two ACP agents beyond the day-one set run as children through the single ACP adapter"* | **MET** | A real Codex root launched by shipped `marion run` can spawn both `acp-opencode` and `acp-claude` through the same `AcpAdapter`; each real child reaches `initialize`, `session/new`, `session/prompt`, its measured report spelling and `end_turn`, then returns its persisted contract synchronously. Gemini remains vendor-blocked but is no longer needed to satisfy this clause |
  | *"with `marion doctor` reporting their differing capabilities"* | **MET** | `marion-supervisor doctor --capabilities --harness acp` emits one row per named entry in `acp::AGENTS`, with each answering row keyed on its own live `initialize` identity and refined by that handshake (§3.3 stage two). The named OpenCode/Gemini `fork` and `resume` difference measured by S20 remains attributed rather than reduced to "some rows differ" |
  | *"and the UI greying out what they cannot do"* | **MET** | A validated ACP `initialize` produces typed `fork` / `resume` / `view` retractions, which are barrier-recorded before `session/new`, replayed monotonically into `NodeSummary`, delivered to existing subscribers as a same-id full-summary upsert, and applied only to ACP actions. A shipped PTY acceptance holds a selected ACP child at stage one, releases a handshake that omits `resume`, and proves that the same selected row greys only `resume` |

  **Clause 3, ruled precisely: met across durable handshake publication, replay, live subscription,
  and shipped UI.**

  What exists. `marion tree` draws every node `tree/subscribe` reports and, along the bottom, all
  ten of §3.3's capabilities for the selected node — the ones its harness cannot do on its surfaces
  in `DarkGray` + `CROSSED_OUT`, the rest plain. **The availability bit is not computed by the UI.**
  `marion_tui::tree` has no dependency that could reach a capability table and cannot name a
  harness; it receives an `Action { name, available }` and chooses a style.
  `marion_supervisor::tree::actions_for` and the request handler share `effective_capabilities`.
  It starts from **`doctor::capabilities_at`, the static ceiling**. For ACP, replayed typed
  retractions narrow `fork`, `resume`, and `view`.
  `steer` is stricter: publication requires the typed `acp-opencode` agent, program version 1.17.3,
  initialize name `OpenCode`, initialize version 1.17.3, and a durable observed retraction with
  `steer: false`. Missing, legacy, or drifted evidence fails closed. `marion doctor` passes its
  observed probe handshake into refinement, but generic probe refinement still withholds steer
  because it lacks the registry-typed durable witness. `NodeSummary` carries those retractions in
  addition to `harness_version` (from the journal's `Spawned`) and `pane` (from the supervisor's
  live pty map). They are durably keyed by `AgentId`, not an untyped id.

  Measured by:
  - `marion_supervisor::tree::the_trees_greying_is_doctors_own_answer_at_every_key` — every harness
    × both surface roles × four versions, asserting the tree's offered set equals
    `doctor::refine_for_probe(..., None)` at **that exact key**. The absent runtime witness keeps
    agent-specific `steer` underclaimed. Keys are compared directly rather than as sets, so swapped
    rows cannot pass; the test also proves the keys do not all produce the same answer.
  - `…::a_pane_node_is_not_offered_what_only_its_headless_key_can_do` — the named row in both
    directions. claude-code 2.1.223 headless offers `interrupt, permissions`; the same binary on a
    pane offers `interrupt` alone and draws `permissions` **greyed rather than absent**, because
    §3.4's `opaque` cannot carry a permission routing. That is §9's M1 sentence said about
    claude-code, and it is the exact defect the clause names.
  - `…::the_version_reaches_the_key_rather_than_being_dropped_on_the_way` — codex `resume` on
    0.145.0 vs 0.146.0 vs no version at all.
  - L4.5: `crates/marion-supervisor/tests/l45_tree.rs`, five reviewed snapshots over the production
    projection, whose payload includes a per-style-run census of the action strip.
  - `bin/marion.rs`'s `the_tree_screen_is_reachable_from_this_binary` — the usage text names the
    verb, `main` dispatches it, and `tree_main` really resolves a project instead of stubbing. Its
    own first version passed with the dispatch arm deleted, because `include_str!` fed it the test's
    own literals; that is recorded here rather than quietly fixed, because "the greying is measured"
    and "an operator can open the thing being greyed" are separate claims and this is the second one.
  - `tests/acp_child.rs::a_user_can_open_navigate_and_quit_the_live_root_child_tree` — the shipped
    Codex root is held synchronously on a real OpenCode ACP child's first loopback turn while a
    shipped `marion tree` runs on a real 96×12 operator PTY. The decoded terminal grid proves the
    two live PID-backed rows, exact distinct `entropy-bearing AgentId suffix · display name` labels
    (`release` for the CLI root and `OC-ACP` for the MCP child), complete state suffixes, hierarchy,
    focus/navigation, all ten action labels, LaunchOnly Codex greying, and ACP's seven offered
    actions. Each visible token is verified against its complete row-key `AgentId`. The
    structured Codex call carries the child name, both names replay from their immutable intents
    before and after viewer exit, and the terminal replay retains them. `q` exits the viewer at zero
    and restores the screen while both nodes, the held turn, socket and supervisor identity remain
    live; releasing the gate then reaches the same exact contract, journal and cleanup verdict as
    the shipped child acceptance. Real OpenCode advertises `fork`, `resume`, and `loadSession`; the
    postflight parses that exact correlated initialize frame and requires replay to contain the
    same derived four-field all-false retraction value, including the exact steer witness.
  - `tests/acp_capability_refinement.rs::validated_acp_opening_is_durable_before_prompt` — the
    initialize-derived retraction precedes the validated `SessionBound`, which is durable before
    the first prompt; an unrecordable binding retains its typed journal cause, sends no prompt byte,
    and reaps the ACP process tree.
  - `tests/acp_child.rs::a_live_refinement_greys_only_resume_without_replacing_the_selected_child`
    — a command-local fake OpenCode holds `initialize` and `session/prompt` on caller-owned FIFOs
    while the real shipped Codex root, detached supervisor, socket, and `marion tree` path run. The
    selected child starts with ACP's legacy six actions; after the exact validated handshake,
    `resume` is withdrawn and `steer` is admitted, preserving the count while changing those two
    rows. The same identity and selection remain. The fake is not counted as breadth or real-agent
    provenance: it deliberately ends `Unreported`, the root exits 1 truthfully, and the test proves
    the expected live-supervisor pre-cleanup state separately from a clean forced postflight.

  **`Enter` is not an inline details pane.** The right pane is a navigation hint until `Enter`
  first restores the operator terminal and invokes the same full-screen attach path as
  `marion attach`; leaving that attach re-enters the tree. Real OpenCode's action strip shows seven
  offered actions because its exact durable evidence admits `steer` while retracting none of the
  legacy six. That run proves initialize-to-replay provenance; the deterministic sibling supplies
  the visible `resume`-off/`steer`-on mutation without being counted as a real second agent.

  **How runtime evidence reaches the tree.** `CapabilityRetractions` and
  `RecordKind::CapabilitiesRefined` persist withdrawals. After a validated (and, where configured,
  pinned) initialize, the ACP coordinator appends that barrier before sending `session/new`;
  callback failure prevents the send and reaps the child. Replay OR-merges withdrawals, preserves
  `None` versus an observed all-false value, and records the effective timestamp and revision. The
  live owner refreshes and flushes immediately; existing subscribers receive a same-id
  `tree/node-added` full-summary upsert in journal order. Legacy capabilities are only narrowed.
  Exact OpenCode 1.17.3 steer instead requires the durable four-factor witness, so doctor and any
  node with absent or non-exact evidence deliberately underclaim it.

  This closes only M5. M3 remains `[partial]` for its deterministic Claude-pane permission proof
  and subsequent recorded real 10-minute C1 session.
  The selected live ACP-child interrupt path shipped post-M5 through the tree `i` action.

  **Historical M5-close verification (2026-08-23, HEAD `83d0fc4`).** The repository ran 1,337 Rust
  tests: core 146; harness 236 including doctests; proto 114 including doctests; provider 100;
  supervisor library 707; `acp_child` 8; `acp_capability_refinement` 1; `l45_tree` 10;
  `worktree_reap` 11; and packaged 4. The hook passed 20/20, for 1,357 executions total.
  Workspace all-target/all-feature check, Clippy with `-D warnings`, formatting, and diff checks
  were green. An isolated Sentrux baseline/candidate scan stayed 6,924 -> 6,924 pass (delta 0),
  with 0 cycles and unchanged coupling 0.06303724928366762. Postflight found zero residue.

  **Post-M5 selected-child cancellation evidence (2026-08-25; milestone markers unchanged).**
  `a03c091` bounded ACP cancellation; `b8188c9` persisted its terminal outcome; `360dd4a` wired
  `node/cancel`; `1b345f5` retained split tree frames; and `ac5e539` shipped the tree action.
  `tests/acp_child.rs::a_user_can_interrupt_a_live_acp_child_from_the_shipped_tree` crosses a real
  `marion tree` PTY and detached supervisor into a command-local fake ACP process. It proves one
  same-session `session/cancel`, child `Exited(Cancelled)`, root `Exited(Ok)`, natural supervisor
  `Gone`, and zero named-process, worktree, ref, socket, or identity residue.

  The fake proves Marion's process boundary, not real-vendor cancellation breadth. The route is
  limited to a selected live ACP child; roots, native harnesses, orphans, reaped nodes, and terminal
  nodes remain unavailable. A cancelled spawn with no successful parent follow-up still has the
  known `SpawnOutstanding` root-lifecycle edge.

  **ACP report-recovery evidence (2026-08-26, `22ab8ad`; milestone markers unchanged).** After an
  exact `end_turn`, the shipped-path proof keeps the child live and spends only the original
  deadline, with zero observed report attempt before recovery is admitted. No recovery ping is sent
  while a turn remains pending. Exactly one same-session prompt tells an agent still waiting on
  monitors or subagents to keep that recovery turn open; there is no request ID 4, and the same
  cancel handle spans both prompts. The exact `MARION_REPORT_DECLINED` sentinel produces durable
  `Unreported`; the positive path reports and completes. These are ACP process/fake-backed positive
  and explicit-decline proofs, not real-vendor recovery breadth.

  **ACP response fencing and one-shot steer (2026-08-28; milestone markers unchanged).** `9d565ec`
  made prompt IDs monotone from the numeric `session/new` request ID via `PromptIds::after_setup`
  and fenced each registered response, so future, unknown, duplicate, or already-consumed frames
  cannot satisfy a later request; failed or indeterminate registered writes burn their ids. The
  real-agent measurement retained by `5984f51`
  held OpenCode 1.17.3 request 2, sent same-session request 3, and observed the first post-tool
  provider request contain the primary prompt, steer text, and tool result before both responses
  completed. It was a scratch, loopback-canned, zero-vendor-call measurement, not a shipped vendor
  E2E.

  `ec3a3b8` ships one consuming `node/steer` route through the real CLI/socket, supervisor, owner,
  writer, and OS-process boundary into a command-local fake OpenCode process. The fake answers
  steer request 3 while primary request 2 remains pending; the child stays `Running`, and only both
  admitted responses can settle the turn. Recovery is considered only after every admitted
  response has returned exact `end_turn` with no report, then sends exactly one same-session prompt.
  No recovery ping is sent while any registered response remains pending, including a turn whose
  agent is waiting on monitors or subagents; Marion observes the pending response, not the reason
  for the wait. The original deadline, one cancel publication, one Running transition, response-id
  retirement, and cleanup remain bounded.

  **Real OpenCode public-steer continuation (2026-08-28, `d0c0235`; milestone markers unchanged).**
  A shipped `marion run` drove a real Codex root through the detached supervisor to a real OpenCode
  1.17.3 ACP child; an independent `node/steer` call crossed the supervisor's public socket. Both
  model conversations stayed on the canned loopback provider. With the child `Running` and its
  current provider response held, that call returned exact
  `DeliveryResult { delivered_as: Steer, state: Running, resumed: false }`. The already-sent request
  remained the sole unmarked scripted child turn. After release, the earliest later tool-bearing
  provider step carried the original prompt, the steer marker, and the tool result. The completed
  evidence contained exactly one ACP response ID 3 with `end_turn`, no ACP
  response ID 4, and no recovery prompt in the provider log, then passed the full contract,
  repository, process, socket, and scratch cleanup verdict.

  This is exact OpenCode 1.17.3 evidence for one consuming steer of the selected live ACP child,
  not a broad ACP claim. It does not provide a tree/UI composer, repeated steer, resume or restart,
  automatic retry, or a durable per-steer journal event. Both model conversations used canned
  loopback; no external vendor/model call was made. No screenshot, video, or ten-minute recording
  was made for this slice. At `ec3a3b8`, one bare workspace parity run covered 68 top-level suites /
  1,858 tests; its ignored log SHA-256 is
  `4560d39c397ed758f00d46f0902f577e75c116a300848faae988f5305c4e46d6`.

  **Authentic operator cancellation demo (2026-08-26, source `22ab8ad`; milestone markers
  unchanged).** One real Codex root spawned one real OpenCode 1.17.3 ACP child. The operator sent
  `j`, `i`, then `q` through the shipped tree; one sleeping turn was aborted, the child contract was
  `Cancelled` with signal 2, the root was `Ok` and issued `list` once, and journal sequences 0
  through 10, an unchanged repository, and absent residue agreed. The retained temporary evidence
  manifest has 20 entries and SHA-256 prefix `0b6ca2`; the operator keystrokes and screens
  are explicitly outside that manifest. This proves one route only, not current-HEAD, native, root,
  or all-vendor cancellation breadth.

  **Behavior-preserving ownership splits (2026-08-26; milestone markers unchanged).** `8128a4a`
  extracted the private ACP stdin writer, `3432e52` encapsulated private cancellation state, and
  `ca22a37`, `cd64edf`, and `81a21d4` split the concrete run/process, tree-operator, and fake-agent
  test fixtures. These are private ownership or test-support changes only, not new behavior or a
  broadened public API.

  **Compatibility evidence and admission (2026-08-26; milestone markers unchanged).** `2bcfa3a`
  repairs only the M1 Claude-result test oracle; `4456358` aligns pane-v1 acceptance evidence and
  `ead432b` is its byte-equivalent Clippy-only inline; `90267a9` admits Claude Code 2.1.246. The bare
  workspace count of 68 top-level suites / 1,828 tests belongs to `4456358` plus the temporary pin,
  not to a current-HEAD workspace run.

  **Claude pane preapproval split and permission pause (2026-08-28, `0a12733`; marker unchanged).**
  Pane argv keeps native `Read,Write` available but preapproves only declared Marion verbs and names
  no stdio permission tool; headless retains the native union and stdio route. Focused adapter,
  harness, and recorded-root tests proved that separation. Exact 2.1.246 diagnostics did not prove
  whether a separately labelled submit carriage return belonged to the composer or the permission
  dialog. They were loopback diagnostics, not an acceptance: no stable approve/deny sequence,
  manual-mode production flag, large E2E, canary, screenshot, or recording landed. M3 is paused at
  this committed split until a smaller test owns the policy/input/runtime boundary deterministically.

  **Durable ACP session-binding evidence (2026-08-28, `a633ae7`, `8177c47`, `771a481`; milestone
  markers unchanged).** `a633ae7` gates activation and the first prompt on the validated binding
  callback and reaps on callback failure. Adjacent arbitration hardening in `8177c47` preserves
  cancellation precedence, so a pending cancel cannot publish a competing steer. `771a481`
  barrier-records the resolved ACP agent-profile identity and opaque session id in a namespaced
  `SessionBound` before the prompt. Generation-zero binding evidence is replay-inert for
  session/resume state, and no implemented `node/prompt` resume reader exists; locator data alone is
  not a resume claim, and older-binary downgrade replay across the new variant is not claimed.
  Post-feature gates were green: `cargo fmt --all -- --check`; `git diff --check`; exact journal
  test `a_session_bound_record_pins_its_namespaced_wire_and_barrier` (1/1); workspace
  all-target/all-feature `cargo check` and Clippy with `-D warnings`; core library 136/136;
  supervisor library 804/804; `acp_capability_refinement` 1/1; no scoped survivors; and the normal
  commit hooks 20/20. These are individual gate results, not a parity total.

  **Replayed ACP session-ownership quarantine (2026-08-29, `f602dd7`; milestone markers
  unchanged).** Replay now folds `SessionBound` into private exact-byte ownership claims keyed by
  ACP agent profile and opaque session id, with the key's `Debug` output redacted. An exact duplicate
  for the same node is idempotent; a cross-node collision, a same-node rebind, or binding evidence
  that precedes a compatible ACP spawn intent permanently quarantines every implicated node and key.
  The private replay index exposes only a boolean compatibility verdict; it adds no API returning
  the stored ACP profile or session id, or a reverse owner lookup. `SessionBound` itself remains the
  durable raw record.
  One restart-owned predicate now supplies both `node/attach` and idle-reap selection: an ACP
  `ReapedIdle` is offered as `ReplayResumable` only when replay is current and gapless, resume was
  measured and not retracted, the harness version is nonblank, and the node has the exclusive
  binding for its current ACP profile. The voluntary reap path applies the same evidence before its
  irreversible signal; an idle ACP node it cannot prove resumable stays live and is reported under
  `detached`, with no reap record or signal.

  This is retrospective journal authority, not resume execution. It does not implement
  `node/prompt`, load or re-open a harness session, prevent two live opens before their conflicting
  evidence reaches the journal, or add a raw-locator API. Broad frozen-byte gates were green:
  workspace all-target/all-feature check and strict Clippy; core library 138/138; supervisor library
  805/805; `acp_capability_refinement` 1/1; `journal_wiring` 17/17; `node_attach` 2/2; formatting,
  diff, survivor and process audits; and normal commit hooks 20/20. These are individual gate
  results, not a new milestone criterion or parity total.

  **No post-change Sentrux claim.** Repository ingestion lacks explicit privacy/export
  authorization, so no post-change scan ran: no repository content was submitted, no workaround
  was attempted, and no current score is claimed.

  **Feature-work pause.** The earlier pause remains historical context; the current continuation
  delivered only the bounded one-shot steer slice above. M3 permission work is separately paused
  at `0a12733` for the unresolved causal boundary. Resume and broader steer remain deferred, and no
  final screenshots, comprehensive video, or recorded ten-minute Claude session is claimed.

  **What the adapter decided, and the argument for each.**
  - **Surfaces: `Typed(Acp)` / `StructuredUi` / `{ProtocolEvents}`** — §3.4's `headless` preset.
    *Typed* because ACP is a bidirectional session with `session/prompt`, `session/cancel` and
    `session/load`, so marion can address a turn rather than merely write bytes at one — the same
    vendor's binary one surface up from opencode's `LaunchOnly` row, which is why §3.3 keys on
    surfaces at all. *`StructuredUi`, not `NativePty`*, because marion owns no terminal here;
    `NativePty` would mint the node a `PtyWitness` and put it one call from `spawn_pty` (§11 item
    1). *`ProtocolEvents` alone*, because the frames are the record — there is no transcript file
    this adapter could know how to find, since the file is per-agent and the adapter is
    per-protocol. `pane_surfaces()` is `None` and a pane request is refused by name.
  - **The ceiling is `Typed` + `ProtocolEvents`, which permits all ten** — so on this row the
    ceiling limits nothing, and §3.3's stage two is doing the whole job. That is stated rather than
    glossed: `advertised(Acp, _)` claims **seven**. `token_deltas` and `usage` are S21 measurements
    (per-token `agent_message_chunk`; a `usage_update` frame and a `usage` object on the prompt
    response). `fork`, `resume` and `view` state *the protocol's* shape precisely so the handshake
    can narrow them per agent — a `false` there would be final, because a meet cannot widen, and
    `opencode acp`'s advertised `fork` could then never be published. `steer`, `interrupt`,
    `permissions`, `elicitation` and `set_model` are all defined by ACP. The permission client
    boundary is fail-closed and process-tested, and the real Claude child exercised one allowed
    request; interactive permission UI/capability remains deferred. `interrupt` is measured through
    the shipped ACP-child operator path; `steer` is published only through the exact durable gate
    above. Interactive `permissions`, `elicitation`, and `set_model` remain `false` (§3.3's
    *degrade visibly*).
  - **`writes_without_a_declaration() == true`**, decided rather than copied from a neighbour.
    ACP has no tool-availability surface anywhere, so marion compiles no constraint; S21's session
    had `write`, `edit` and `bash` in scope with marion asking for nothing. Marion now advertises
    no filesystem client authority, but that cannot narrow the agent's own tools. Independently,
    marion does not know *which agent* this is until the process exists, so any `false` would be a
    claim about an agent nobody had named.
  - **A fifth `McpRoute::Session("mcpServers")`.** `89b822d` declined the adapter partly because a
    fifth variant would sit in the declaration check *"with nothing behind it to check"*. **S21
    measured that clause false.** `session/new`'s `mcpServers` block is compiled by
    `HarnessAdapter::session_declaration` *before* a byte is sent, so it is checkable exactly when
    argv is — and `tests/fixtures/s21/opencode-acp-mcp.jsonl` is a real `opencode acp` starting the
    server marion declared, calling `initialize`, `tools/list` and then
    `tools/call {"name":"report"}` on it. The check is not "the array is non-empty": it requires an
    entry **named `marion` with a non-blank command**, because a declaration built for somebody
    else's server is a node with no marion bridge wearing a green check.

  **The measured tool mapping, and the gate around it.** S21: marion declared an MCP server named
  `marion` offering `report`, and the model typed **`marion_report`** — visible in the
  `session/update` `tool_call` frame's `title`. The MCP `tools/call` the agent then made carries the
  **unprefixed** `report`, the same two-layer split S13 measured on `opencode run`. The Claude
  slice proves the second mapping: its model-facing title is **`mcp__marion__report`** and its MCP
  call remains unprefixed `report`. `gemini --acp` has never reached a turn, so its spelling is
  unknown. `AcpAdapter` therefore refuses to put marion's verbs in front of an agent whose spelling
  has not been measured — by name, quoting what is known — rather than reusing another agent's.
  s14 is why: an unknown tool name is *silently ignored* by claude, gemini and opencode alike, so
  the guess would buy a run that looks healthy, exits 0, and called nothing.

  Three further refusals remain distinct because they require different operator action: **no agent
  named** (§6.4 — marion may not pick one), **an agent marion has never heard of** (with the known
  ids listed), and **canned auth for an agent with no measured canned recipe**. `Auth::Canned` is
  admitted only for the explicit OpenCode and Claude recipes: S23 measured OpenCode's isolated
  configuration, while Claude's recipe is pinned to its direct program and initialize identity.
  Neither is a protocol-wide promise, and marion must not silently launch another ACP agent at the
  operator's real provider. `tool_name` still refuses every marion verb because ACP has no
  availability axis; the MCP session declaration, not a harness-native allow-list, carries
  marion's tools.

  **What runs live, and what does not.**
  - *Live, from the shipped user command:* `marion run codex --canned --base-url <loopback>`
    launches a real Codex root through the detached supervisor; its real MCP `spawn` call creates
    a real `acp-opencode` child, and the root receives the child's exact contract synchronously.
    This path is qualified on compatible installed binaries by `PINNED_HARNESSES`; it neither
    reads nor uses vendor credentials.
  - *Live, from the packaged Claude scenario:* `marion run codex-impl --canned --base-url
    <loopback>` with the documented root marker drives the same shipped boundary into a real
    `acp-claude` child and returns its no-write contract. The direct ACP program and initialize
    identity are both pinned to 0.66.0; vendor credentials are neither read nor used.
  - *Live, from a shipped binary:* `marion-supervisor doctor --capabilities --harness acp` emits
    one row per named ACP agent and refines each answering row through its real `initialize`;
    `--adapter --harness acp` runs the full OpenCode ACP micro-contract, including a real model
    turn. Both routes are exercised by `cargo test`.
  - *Against fixtures:* the frame readers — `marion_calls`, `parse_stream`, the tool-name mapping —
    are asserted against the verbatim captures in `tests/fixtures/s21/` and `tests/fixtures/s22/`,
    rather than hand-written frames.
  - *Still refused as a root:* `marion run acp-opencode` and `marion run acp-claude` stop at
    `RootError::AcpIsNotARootHarness`. ACP is a session driver for spawned children today, not a
    root renderer. That root refusal is distinct from the child route above and neither weakens it
    nor silently substitutes another harness.

  **Gemini remains vendor-blocked, but it is no longer the marker blocker.** `gemini --acp`
  completes `initialize` and then cannot open a session: `session/new` answers `-32000`, *"This
  client is no longer supported for Gemini Code Assist for individuals."* S20 reproduced it with
  no marion involved, and it is the same vendor-side block this file already records for bare
  `gemini -p` reaching the ACP surface too. A qualifying credential (`gemini-api-key`, Vertex or a
  gateway, none of which marion may choose, §6.4) would broaden the live matrix. A shim still would
  not be real evidence, but it is no longer a milestone dependency: real OpenCode and Claude meet
  clause 1, doctor meets clause 2, and the live tree-refinement path meets clause 3. M5 is `[done]`.

  **Verified.** `cargo test --workspace`: **1 247 passed, 0 failed, 0 ignored** across 61 suites.
  The base was **measured, not restated**: `e091b28` checked out into a separate worktree with its
  own `CARGO_TARGET_DIR` gives **1 228 passed, 0 failed** across the same 61 suites, so the diff is
  +19 — and the tree adds exactly nineteen `#[test]` and removes none (1 in `marion-core`, 10 in
  `acp.rs`, 1 in `caps.rs`, 5 in `adapter.rs`, 2 in `doctor.rs`).
  `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check` clean.

  **Every new assertion was mutation-checked** — fifteen mutations, fifteen caught, and two of the
  fifteen only after the test that should have caught them was written: `advertised(Acp).fork →
  false` survived the first pass (no `marion-harness` test named the ACP capability row) and
  `marion_calls` losing its pairing survived a mis-applied patch rather than a weak test. Both are
  now caught in `marion-harness` alone. The two guarding the leak check are driven against
  `sh -c "trap '' INT; …"` rather than a real agent, because an agent that happens to honour SIGINT
  would exercise no escalation — and that test needed the shell to *announce* its trap, since
  without the wait the SIGINT raced the shell's startup and killed a process still under the
  default disposition, which is a test of nothing.

  **No leak.** `--adapter` spawns real ACP agents and they are long-lived stdio servers, so this was
  checked specifically: no `opencode`, `gemini`, `claude`, `codex` or `marion` process outlived the
  run (the one `opencode serve` on the box has been up since 2026-07-30), `git worktree list` holds
  only the checkout, and `/tmp` gained nothing — the two directories under `/tmp/mn-501` are another
  test's, from 03:05, and predate this work.

Post-M5: ModelProxy translation is deferred until after the feature-work pause. Acceptance criteria
for each: design doc §9.

### M1 — where it actually stands (2026-08-03)

**The delegation core works.** A real `claude` root calls `mcp__marion__spawn`; a real `codex`
child starts in a worktree, edits a file, and returns through marion's `report` tool over MCP (S6's
primary branch); the root receives the structured contract as a tool result; a deliberate
out-of-scope write is caught detectively; the whole run is canned. `cargo test --test m1_hop`,
~4.7 s *(measured 2026-08-04; **570 tests** across five crates at HEAD `08b4fde`, up from 138 on
2026-08-03 — see
"The evidence base" below for what that growth is and, more importantly, what it is not)*.
The contract criterion is asserted on the
**request** side as §9 requires — the recorded `tool_result` is not a `<persisted-output>` stub, it
deserializes, and it equals the persisted `contracts/<task_id>.json` modulo the cap rules'
shortening and the metadata recording it. `2bcfa3a` keeps this test-only oracle exact for Claude's
array-form, exact-ID tool result even when an earlier message has string-form content.

**All six functional criteria are met.** The last to land was §9's timed-out-descendant criterion
— `kill(pid, 0)` returns `ESRCH` for every pid in a **non-empty** enumerated descendant set —
asserted in `crates/marion-supervisor/tests/timeout_kill.rs` over the set marion enumerated in step
1 of its two-step group kill (S7's ordering).

**Criterion 7, the evidence line, is now also met — the ledger closed on 2026-08-03.** Design doc
§9's *"Owed here"* named three debts; all three are paid, each with a committed fixture. Item 14
(a real `can_use_tool` round-trip) by **S9**. Item 2 (the live `SubagentStop` confirmation) by
**S10**. And item 1 — **the pty re-confirmation of S1** — by **S11**, which replayed S1's argv and
stdin script verbatim over a real pty and found the interrupt protocol **byte-for-byte unchanged**,
while turning up two things that were not what the debt was about and are now MUSTs: a reader must
not treat a `read()` as a frame, and a headless node must not be handed a pty stdin. **So the
headline is seven of seven criteria met, and M1 is [done].**

**What that sentence does not say.** M1 was scoped to prove exactly one thing — that a real
cross-harness delegation hop returns an auditable contract — and was built **disposably** to prove
it (design doc §9). Its criteria are a deliberately narrow bar, and clearing them says nothing
about the rest of the system. **"M1 [done]" must never be read as "marion works."** The journal
does not exist, so nothing survives a supervisor restart. Descendant gating — which principle 11
above calls non-negotiable — is specified and **not in code**. `verification` never executes, so
every contract's `evidence` is empty. The next section is the authoritative list, not a footnote
to this one.

### Not started — what a working M1 does *not* imply

**Read this before treating M1 [done] as a statement about marion.** M1 was built disposably on
purpose (design doc §9), so a working hop — and a met acceptance criterion — rests on very little.
None of the below is covered by any M1 criterion. **Re-checked line by line against the tree on
2026-08-08**; each entry says whether it moved. Where an entry says "unchanged", that is a verified
claim rather than an unrevised one — but note that the 2026-08-04 pass said the same thing about
lines that had *already* gone false, so the phrase is only as good as its date. On this pass, three
of the entries below moved: the verb list, `isolation`/`allow_concurrent_writes`, and the crate
grouping.

- **The journal (design §4.3) — REVISED 2026-08-04, revised again 2026-08-05.**
  The journal is **written**: `SpawnIntent`, `Spawned`, `Exited` and `ContractPersisted`, plus
  `SpawnAborted` and `PermissionDenied` conditionally, from both processes that create nodes, and
  `journal_wiring.rs` proves a real run's records replay to the tree that run left on disk for
  **all sixteen** root/child harness pairings. It is now also **read**, which retires the sentence
  this bullet used to turn on. `8a16427` added `crates/marion-supervisor/src/watch.rs` — a byte
  cursor over the append-only file handing new bytes to `marion_core::registry::replay`
  (`watch.rs:144`) — run from a polling thread started before the root and joined after it
  (`crates/marion-supervisor/src/bin/marion.rs:1018-1036`), with a guaranteed final poll because
  `follow_journal` (`marion.rs:853-869`) reads the stop flag *before* its poll and returns after
  it. **Precision, because the two are easy to conflate:** `registry::replay` has a second
  production-code caller — `journal::read_path` → `journal::read`
  (`crates/marion-supervisor/src/journal.rs:218-228`) — but nothing reachable from a binary calls
  `read`, so `watch.rs` is the **only journal reader on a live run path**. What it buys is a
  watcher seeing a child while it runs, and that is all it buys: a supervisor restart still
  recovers nothing, `Orphaned` marking and reap recovery still have no substrate, and **M2's
  replay criteria remain unmet**. This bullet stays on the list for that reason, with a different
  reason than it had yesterday.
- **The registry.** Unchanged. `marion_core::registry::replay` exists as a pure unit and is
  exercised only by tests.
- **Descendant gating (§7.6) is not in code** — principle 11 above is specified, not enforced.
  Unchanged, and now visible in the artifact: `spawn.rs` writes `live_descendants_at_report:
  vec![]` on every contract, so the field a gate would read is a hardcoded empty list.
- **`verification` command execution, so a contract's `evidence` is always empty.** Unchanged, and
  as of `77557e3` a `spawn` carrying `verification` is now **refused by name** rather than accepted
  and dropped — the commands still never run, but a caller can no longer be told they did.
  Design §11 item 23.
- The `Stop` hook path. Unchanged — no production code references it.
- ~~`marion doctor --adapter`.~~ **Off this line 2026-08-08**, and it should have come off at
  `c7cd5b5`: `doctor` has not been a stub since, both of §8's modes run against the installed
  binaries, and the ACP rows added since spawn real agents. The sentence about the `main.rs` stub
  described a line that no longer existed. **`marion-term`, `marion-tui` and `marion-proto` came
  off this line earlier the same day** — all three are workspace members and all three have tests;
  grouping them with `doctor` had them inheriting a verdict that was only ever `doctor`'s.
- ~~`status` / `wait` / `list` appear in `--allowedTools` but are **not implemented**~~ —
  **CORRECTED 2026-08-08, and this entry was wrong in two different ways.** The bridge declares
  **five** tools, not two: `spawn`, `wait`, `status`, `list`, `report`
  (`crates/marion-supervisor/src/bridge.rs:254-395`). `wait` was **never** in this position — it
  landed with backgrounding, because a handle with no primitive to resolve it is the anti-pattern
  marion exists to delete — so the entry was already false when it said "unchanged". `status` and
  `list` landed this session. Design §9's `ntools=2` is a **measurement of a past run**, not a
  standing claim, and reading it as one is what kept this bullet alive: the count to quote now is
  five, and the inert-allowlist-entry argument no longer applies to any of the three.
- ~~**`isolation` and `background`**~~ — **CORRECTED 2026-08-08.** `background` is implemented, and
  `isolation` is now implemented for both values marion serves: `worktree` and §3.1's own default
  `shared-cwd`, the latter constructing `Workspace::SharedCwd` for the first time. `remote` stays
  refused by name and deliberately is not representable in `contract::Isolation`.
  `allow_concurrent_writes` is likewise no longer accepted-and-dropped — §6.6's occupancy table
  exists (`spawn::CwdClaim`), a second write-capable child in one cwd is refused naming the holder,
  and this parameter is what lifts that. `name` is likewise no longer accepted-and-dropped: it is
  immutable display metadata persisted on the spawn intent and projected through replay, but never
  copied into `TaskContract` or used in place of the full `AgentId` for addressing or authority.
  **What is still open** is the *cross-process* half of the occupancy guard, which is design §11
  item 31's seam, not a new one.

### What is not built — RE-CHECKED against the tree 2026-08-08; four of six lines had gone false

The list below says what does not *exist*, as against the list above, which says what is not
*done*. It was last verified at HEAD `08b4fde` on 2026-08-05, and **the section had rotted into the
document's least trustworthy passage**: four of its six absences have been built since, three of
them by M2's own work, and a reader taking it at face value would have concluded that M2 could not
have moved — while M2 has been `[done]` since 2026-08-07. An absence list is only worth its
re-check date, so each line now carries its own.

- ~~**No unix socket, anywhere.**~~ **FALSE since M2.** `crates/marion-supervisor/src/socket.rs`
  holds §2's `UnixListener` in production code, and a detached supervisor serves it.
- ~~**`events.jsonl` is never written.**~~ **FALSE.** `crates/marion-supervisor/src/events.rs` is
  the writer, and `handler.rs`, `run.rs` and `mcp.rs` all reach it.
- ~~**No `marion-tui`, `marion-term` or `marion-proto` crate.**~~ **FALSE.** The workspace is eight
  members, all three among them (`Cargo.toml:3-12`).
- ~~**`marion doctor --adapter` does not exist.**~~ **FALSE since `c7cd5b5`**, and this line was
  already false when it was re-checked on 2026-08-08 — it was carried forward unread, which is the
  exact rot the section header complains about. `crates/marion-supervisor/src/doctor.rs` implements
  both of §8's modes, `main.rs` dispatches to them, and the ACP rows added since spawn real agents.
- ~~**No ACP child driver, so an ACP node cannot be spawned through `marion run`.**~~ **FALSE.**
  Built-in `acp-opencode` resolves to `Harness::Acp`; `LaunchPath::Acp` dispatches production
  child runs to `run_acp_child`, which owns the ACP frame loop through `session/prompt`.
  `tests/acp_child.rs::a_shipped_codex_run_spawns_an_acp_child_and_receives_its_contract` crosses
  the shipped command and detached-supervisor boundary with real compatible Codex/OpenCode
  binaries. ACP remains deliberately refused as a *root* harness; that is not a child-path gap.
- **`verification` execution is unimplemented, so `evidence` is always empty.** *Still true,
  re-checked 2026-08-08.* Since `77557e3` a `spawn` carrying it is refused rather than accepted and
  dropped, so a caller can no longer be told it ran.
- ~~**`pid` capture is unimplemented.**~~ **FALSE.** `run.rs:1472` journals `Spawned { pid:
  Some(pid) }` from the owner that has the child, and `root.rs` does the same for a root. The
  sentence "every production writer sets `None`" no longer describes any writer.

**Descendant gating (§7.6) is the absence that did not move**, and it is the one principle 11 calls
non-negotiable: `spawn.rs:1048` still writes `live_descendants_at_report: vec![]`, so the field a
gate would read is a hardcoded empty list. It is listed above under "not done" and repeated here
because it is the item most likely to be lost among five corrections.

What does exist: `marion run <agent-type> --prompt …` launches the root; contracts persist uncapped
to `<agent-dir>/contracts/<task_id>.json` with the capped copy returned; timeouts are enforced with
a descendant-pgid sweep; scope is checked both preventively (at spawn) and detectively (git-derived).
Mechanism for all of it: design doc §5–§7.

### The evidence base — what 2026-08-04 changed, and what it did not

**No milestone status changed on this date, and that is the finding.** M1 was already **[done]** and
M2 remains **[open]**: at that date the journal was still not read at runtime (`8a16427` changed
that on 2026-08-05 without moving M2 — see the bullet above), the registry does not exist,
descendant gating is still not in code, and `verification` still never executes. Not one of §9's M2
acceptance criteria moved. What changed is the **evidence base** — how much of what this file claims
is now measured rather than asserted, and how much of it is measured *per harness* rather than once.

**Generality, proven rather than assumed.** Several claims held for one harness pairing and were
extrapolated to sixteen. That extrapolation is now retired in three places: the **depth gate** is
proven for all four harnesses (`06706a0`), **journal emission and cross-process writer identity**
for all sixteen root/child pairings (`fdf2e7a`), and every **LaunchOnly root** is driven with
per-harness evidence (`71c08e8`). The measurement worth carrying forward is an asymmetry that
extrapolation would have hidden: **claude-code never reaches the depth gate at all** — its
`allowed_tools` denies `spawn` first, so the refusal that protects the other three is unreachable
on the one harness that reads that list.

**Nine real defects, found by making the tests general — this section said "one" and was wrong.**
Eight changed production code; the ninth (`6803b5b`) changed only tests and is listed because what
it closed was a live hazard, not a style point. Every one is the same family: **the contract, or
marion's own reply, claiming something other than what happened.**

1. An **opencode child worked in the operator's own repository rather than its worktree**
   (`8a69f22`): it resolves its project directory from `$PWD`, which marion had left inherited.
   §6.7 derives `changed_paths` by diffing the worktree the child never touched, so the contract
   read `{"status":"Ok","changed_paths":[],"scope_enforced":true}` — a clean bill of health for a
   run that wrote outside its worktree, outside the repo, and outside every scope list. This is the
   failure mode principle 11 and §6.7 exist to prevent, produced by marion itself, and it was
   invisible while only one pairing wrote anything.
2. **claude and gemini children had no write route at all** — filed as design §11 item 24, fixed by
   `3c76cae`. `--tools ""` was hardcoded because `AgentType` had no `tools` field to populate it
   from, and a declared tool was denied anyway because `allowed_tools` was exactly `[report]`. Such
   a child reports `Ok` with `changed_paths: []` and `scope_enforced: true` — **byte-identical to
   the escaped-write signature item 1 exists to catch**, which is why this one had to be fixed
   before the matrix could mean anything. `3c76cae` is §3.1's availability axis.
3. **`allowed_tools` was hardcoded to `["apply_patch", "shell"]` on every harness** (`45df64a`) —
   neither the requested value nor the compiled one, a constant left from when codex was the only
   child, so a gemini child's contract asserted two tools gemini has never had. Third instance of
   the same defect, after `harness` and `model`.
4. **`diff_text` omitted an intent-to-add** (`a262887`): it was `git diff <base> HEAD` ++ `git diff
   HEAD`, and with nothing committed the first term is empty while the second cannot see an
   untracked path. A child that *created* a file produced `diff: None` while `changed_paths` — which
   does implement §6.7's three-term union — correctly named it, so the contract attested to an edit
   whose bytes survived nowhere after the reap.
5. **`result_commits` was dropped in transit** (`247bf81`) — see the paragraph below.
6. **`--base-url` was accepted and dropped** (`b4283b4`) — see the paragraph above.
7. **Three `spawn` parameters declared in the schema and silently dropped** — `background`,
   `isolation`, `verification` (`77557e3`, design §11 item 23).
8. **A root's `report` was answered `report recorded`, `isError: false`** (`7ff470e`). §5.4 makes
   `report` self-only and only on a node that *has* a contract — rejected on a root — and nothing
   enforced that anywhere a root could reach. The permission axis omits the verb, but only the
   Claude Code adapter compiles `allowed_tools` into anything, so on codex, gemini and opencode a
   root's `report` reached the bridge and got a receipt for a payload nothing stages, after which
   the root exited `Ok` having delegated nothing. Found by reading §5.4's authorization table
   against the code, not by a failing test. The refusal now sits at the execution point — the one
   place all four harnesses pass through — which is the same move `check_spawn_gates` made for the
   child's mirrored hole.
9. **`Auth::as_wire` and `Auth::from_wire` were never asserted to be inverses** (`6803b5b`). Each
   carried its own `"inherited"` literal; all four adapters serialise through the first and the only
   reader goes through the second. Editing one alone breaks the hop **in the silent direction** — an
   unrecognised value falls back to `Canned`, so a live root's child goes canned with nothing
   reporting it. No production code changed; what changed is that the drift is now caught.

**`result_commits` — declared, dropped, now carried and capped (`247bf81`).** The field was in
`report`'s schema and read nowhere: dropped in the bridge, absent from `StreamOutcome` and
`ChildOutcome`, hardcoded empty in `build_contract`. So a child that committed its work and reported
its oids had them thrown away in transit and the contract then asserted it had committed nothing — a
**wrong answer rather than a gap**, because empty is exactly how a reader learns nothing was
committed, and `worktree_reap.rs` reads it that way. It is now threaded through the stream (one
derivation, `stream::report_commits`, four wire spellings; absent, `null` and `[]` are one claim,
because §9 has marion spell optionality as nullability for codex's `strict: true` schema) into
`Completion::result_commits`. **The cap shipped in the same change because the threading breaks
§6.7 rule 6 without it** — rule 6's terminal stub is justified by a field set whose size does not
depend on the input, which was true only while this field was always empty; measured, a pathological
contract encoded to 216,315 bytes against a 49,152-byte backstop. It is elided at **rule 5(d)** with
a `result_commits_omitted` count mirroring `changed_paths_omitted`, and **cleared at rule 6**
(`crates/marion-core/src/cap.rs:163-165, 209-221`); either alone converges, so 5(d) is the graceful
path and 6 is the guarantee. **A retraction belongs here:** an earlier claim that a child's work had
no durable route was overstated. The work was never lost — `changed_paths` has a committed term,
`diff` is against `<base_commit>`, and an advanced `workspace.branch` survives successful cleanup
still holding the commits because cleanup compare-and-deletes only a ref equal to the recorded
base. What was lost is the **immutable handle**, since a branch is a mutable ref and an oid is
not. **And it is not yet exercised end to end:** no run produces a non-empty `result_commits` today.
Every canned fixture that drives a real hop sends `[]` (`cross_product.rs:371`,
`journal_wiring.rs:187`, `child_stream.rs:78`); the non-empty cases live only in unit tests of the
parser and the cap.

**All sixteen matrix cells now write.** They did not when this section was first written. `8a69f22`
found that twelve of the sixteen had children that never wrote anything — `Script::default`'s patch
applied only on the Responses wire — so `changed_paths` was empty *by construction* for claude,
gemini and opencode children, and an empty `changed_paths` is also what an escaped write produces.
The two were indistinguishable and the matrix could not tell them apart. After `8a69f22` and its
successors, every cell drives its child to write a **worktree-relative** file and asserts its
**placement** — that the bytes landed in `<state>/<project-hash>/agents/<agent-id>/worktree`, which
is the node marion says it placed the child in — and criterion 9 is asserted **unconditionally**
rather than being satisfied by a cell that could not write (`cross_product.rs:40-70, 987-1006`).

**Tests that could pass by failing to look.** Four classes, all closed: leak checks that reported no
survivors when `ps` itself failed (`305c03d`, `4b147c4`, five files); a corrupt contract dropped by a
`filter_map` so "exactly one contract persisted" passed with one good file beside one unreadable one
(`0fff646`); scratch directories that leaked on every failing run, 425 of them and 22 MB, now
removed by an RAII guard whose whole point is the failure path (`cb6ab2e`); and three `spawn`
parameters **declared in the tool schema and silently dropped** — `background`, `isolation`,
`verification` — now refused by name (`77557e3`, design §11 item 23). The last is the same
silent-failure family §12 catalogues in other people's tools, found in marion's own.

**Also pinned, so it cannot regress quietly:** worktree reap remains unjournalled, but successful
cleanup now removes a task ref only while it equals its recorded base and makes that task id
reusable; an advanced ref remains (`1ff90d9` plus the successful-path lifecycle regression). Crash
and error-path recovery remain open. Auth declaration and the `--base-url` no-op are asserted per
adapter (`c3e73ca`); the contract provably reaches the **root** on all four wires (`5fcfe75`).

**`--base-url` is no longer a pinned no-op — it is refused (`b4283b4`).** `c3e73ca` pinned the drop
so it could not regress quietly; `b4283b4` removed the drop instead. `resolve_base_url`
(`crates/marion-supervisor/src/bin/marion.rs:238-268`) refuses **two** distinct cases, deliberately
not collapsed, because the remedy is identical and the diagnosis is not. Without `--canned`, a
**loopback** URL is refused as a credential hazard: the node presents the operator's real login and
a loopback endpoint is marion's canned provider or some other local process, so honouring it would
send a real credential to a fake server. Any **other** URL is refused as *not implemented*: every
adapter drops it in that mode (no `ANTHROPIC_BASE_URL`, no `GOOGLE_GEMINI_BASE_URL`, no codex
`model_providers` entry, no opencode provider block), so the run would have reached the vendor
directly while looking like it honoured the gateway. `--canned` is untouched — with it, an explicit
URL, then `$MARION_BASE_URL`, then marion's own endpoint. `(false, None)` is the default and the
premise: no endpoint at all, each harness resolving the vendor it is already logged in to.

**The count, and why it is not the point.** **570** tests, up from 488 on 2026-08-04 and from 138 on
2026-08-03. Read that as evidence-per-claim, not as progress: almost none of it is new capability,
and the largest single contributor is the same assertion applied to sixteen pairings instead of one.
**What 570 was measured on:** `cargo test --workspace` at HEAD `08b4fde`, exit 0, every target
compiling, 30 test binaries. The raw sum of `test result:` lines is **572**; `tests/journal.rs`
re-execs its own binary for the two-process test, so that sum over-reports it by two — it is 6
tests, not 8. It is **five** crates, not the four this paragraph used to say: `marion-testsupport`
is a workspace member and contributes 22 of them. The figure moves with almost every commit; three
landed while this line was being written (`45d53b8`, `7ff470e`, `08b4fde`), which is the reason it
is dated and attributed to a sha rather than left standing as a fact about the project.

---

## The strategic challenge (independent Codex review, 2026-07-31)

The strongest argument against this project, recorded so it need not be rediscovered.

**Its case.** The scope is at least five products — delegation broker, session manager, terminal
multiplexer, cross-vendor observability, model-routing proxy — and most of the plan is not required
to deliver the core contract. ACP already occupies the normalization layer with ~30 adapters, and
vendors are moving *upward* into orchestration natively. "Any harness × any model" is proxy
configuration plus documented losses, while expanding the security boundary to credentials and
inference traffic.

**Its sharpest point:** the volume of version-sensitive facts, and the retractions in design doc
§12, are evidence that marion proposes to own the union of every harness's compatibility burden
before writing a line of code.

**Its recommended wedge:** an ACP-first local delegation broker for cross-harness worktree
delegation with auditable results — ownership, diff attribution, replayable task contracts —
cutting the TUI, PTY emulation, native adapters, the universal IR, and the model proxy.

**Our assessment.** Accepted and applied: every technical correction, and the **task contract**,
which was the genuinely missing durable primitive. Accepted on sequencing: prove delegation before
building what displays it, hence a disposable M1. **Not accepted: cutting the TUI and model plane.**
Codex optimizes for the most defensible product; that is not the objective here. Watching and
clicking into running cross-harness subagents is the stated purpose, and any-harness × any-model is
an explicit north-star goal. The resolution is sequencing, not amputation.

**The risk we consciously accept:** owning several unstable integration boundaries at once. On a
second pass Codex sharpened this and we accept the sharpening: **the TUI and model plane are not
what will sink this — the adapter layer is.** The TUI is largely bounded work once the adapters
exist; the model proxy is substitutable (LiteLLM). Sustaining N adapters against tools that update
weekly is the unbounded cost, and fifteen corrections in one day of research is the evidence.

Mitigations: `marion doctor --adapter` (behavioral contract tests, not just capability probes),
version-stamped claims, pinned binary paths, fixture-based drift detection. **The trigger for
narrowing to the ACP-first fallback is adapter churn, measured — not a decision made now.** The
expected form of that narrowing is deep support for two harnesses with the rest as community
adapters.

---

## North star

marion is not ultimately a wrapper. The harness-bridging layer is the foundation, not the product —
long term this is where multi-agent work is defined, executed, observed, and reasoned about,
independent of which vendor's CLI is underneath: its own agent/task model, its own execution
semantics, its own persistent state, its own interface as the primary place work happens.

Deliberately under-specified. It exists as a decision filter: **prefer choices that keep marion's
own model authoritative (its IR, its registry, its log, its task contract) over choices that make
marion a faithful mirror of one harness's concepts.** Concretely — do not let Claude Code's Agent
semantics become marion's semantics. Parity is right for M1, but parity *via translation into
marion's model*, not by adopting that model wholesale. The two look identical at M1 and diverge
completely by the time you want your own execution semantics.

## Explicitly out of scope (for now)

- **The graph-plan system** sketched in `info.md`: a DAG of plan nodes with executable per-node exit
  criteria, a "node 0" validating the test infrastructure itself, and a red-before-green rule
  requiring each node's test be observed failing before the work and passing after. Good idea,
  separate product, would consume this one. The task contract is shaped so it can attach later.
- Arbitrary agent-to-agent mesh routing.
- Remote hosting. Local-first; remote falls out of the supervisor split later.
- Windows. The current hand-rolled PTY supports macOS and Linux only; a Windows
  ConPTY/`portable-pty` bridge remains deferred.

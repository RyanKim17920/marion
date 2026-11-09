# Fixture review checklist

Required by the design doc §7.1: *"a redaction pass on recording, fixtures in `tests/fixtures/`
with a `REVIEW.md` checklist, and a pre-commit secret scan blocking any fixture that fails.
**Fixtures recorded against a real provider are never committed without a human read.**"*

Fixtures are the largest self-inflicted leak surface in this repo: they are verbatim recordings of
a real harness running on a real machine, and the harness volunteers far more about its host than
the protocol under test needs. This file is the gate. **A fixture is not committable until a human
has read it and filled in a row of the provenance table below.**

---

## 1. Before you record

- Record against the **canned provider** unless the experiment genuinely requires a real one.
  A canned recording needs a scan; a real-provider recording needs a scan *and* a human read.
- Record in a **scratch directory**, not in a real project tree. Point `HOME`/`CLAUDE_CONFIG_DIR`/
  `CODEX_HOME` at the scratch dir too, so the harness enumerates an empty command/skill/plugin set
  instead of the operator's. (S4 did this; **S1 and S2 did not** — which is why S1 needed surgery and why S2 still renders the operator's plugin catalogue.)
- Drive only what the experiment needs. Don't let a real conversation into the transcript.

## 2. Scan for — every file, every time

`scripts/fixture-privacy.py` automates the first pass and runs in `scripts/three-axis.sh` and after
every `scripts/conformance.sh` capture: non-placeholder home paths, non-example emails, the
running machine's `$HOME`, and the names of the skills, plugins and MCP servers installed on it.
Operator-specific needles it cannot derive go in a local, never-committed
`$XDG_CONFIG_HOME/marion/fixture-deny.tsv`. `--fix <tsv>` applies same-length replacements, so
byte offsets hold. It does not replace the human read below.

| Class | Examples seen in this repo |
|---|---|
| Absolute home paths | `/Users/<name>/...`, and **path-encoded** forms like `-Users-<name>-Desktop-...` |
| Usernames **and account display names** | bare `<name>` inside socket paths, rollout paths, project-dir slugs — **and the account's *display* name, which is a different string**: Claude Code's welcome banner renders "Welcome back &lt;Given Name&gt;". `grep "$(id -un)"` cannot catch it, and `grep -I` skips the binaries where it lives |
| Email addresses | rendered in harness status/auth panels |
| Organization / tenant names | product or workspace names baked into built-in agent descriptions |
| API keys and tokens | `sk-ant-`, `Bearer <...>`, `ghp_`, `xox[baprs]-`, `AKIA…`, PEM blocks. Env var **names** (`ANTHROPIC_API_KEY`, `GROQ_API_KEY`) are fine; values are not |
| Session / thread / turn ids | live `session_id`, `threadId`, `turn_id` — replace with a stable fake. **Look inside OSC 777 / terminal-integration notification bodies too**: Claude Code emits a `warp://cli-agent` JSON payload carrying `session_id`, `cwd` and `project`, which no CSI-oriented scan reaches |
| PIDs, ports, hostnames | `pid`, `*.local`, listening ports |
| **The operator's environment** | the `initialize` / `system.init` catalogues: `commands`, `skills`, `agents`, `plugins` (with paths), `mcp_servers`, `tools` (`mcp__*` entries name the operator's MCP servers), `memory_paths`, `models` |
| **Hook configuration and hook output** | `hook_started` / `hook_response` payloads carry the operator's SessionStart hooks verbatim, including third-party tool instructions and unrelated project context |
| Unrelated repo content | any file body, diff, or tool result from a project that is not marion |

Fast pass (run from the repo root):

```sh
grep -rIonE 'sk-ant-[A-Za-z0-9_-]+|Bearer [A-Za-z0-9._-]{8,}|ghp_[A-Za-z0-9]+|xox[baprs]-|AKIA[0-9A-Z]{16}|-----BEGIN' tests/fixtures/
grep -rIonE '[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}' tests/fixtures/   # expect only redacted@*.invalid
grep -rIn  "$HOME" tests/fixtures/
grep -rIn  "$(id -un)" tests/fixtures/
```

Binary `.raw.bin` captures must be scanned too — `grep -I` will skip them, so use `grep -a`
or a Python pass.

## 3. Replacement conventions

| Original | Placeholder |
|---|---|
| `$HOME` | `<HOME>` |
| username | `<USER>` |
| organization / product name | `<ORG>` |
| scratch working dir | `<SCRATCH>` |
| session / thread / prompt id | `<UUID>`, or a stable fake such as `00000000-0000-4000-8000-000000000001` |
| pid | `424242` |
| email | `redacted@example.invalid` |
| model id, where the roster itself is the leak | `<MODEL>` |

**Exception — byte-addressed captures (`tests/fixtures/s2/`).** The design doc cites literal byte
offsets into those files (§5.3: `ESC[?1049h` at 67 and 1900; the 0.145.0 alt-screen pair at 38963
and 43372), and the captured panels are column-aligned. In `s2/` a substitution **must be
byte-for-byte the same length**, so the table above does not apply: emails became an equal-length
placeholder sized per site (`redacted@e.invalid` in the Claude panels,
`redacted@examp.invalid` in the Codex `/status` panel — match on `redacted@`, not on a fixed
domain), and the 7-byte username became `example` (7 bytes). See `s2/NOTES.txt`.

> **⚠ Never run a redaction regex over raw terminal bytes unanchored.** This rule was learned by
> breaking it: the original `s2` pass matched an email *inside* a CSI sequence at 9 sites, eating
> the SGR parameters and terminator and silently converting `ESC[38;2;153;153;153m` / `ESC[22m`
> into a **DECSTBM scroll-region command**. Equal length is necessary but not sufficient — a
> substitution must also begin and end outside any escape sequence. Repaired 2026-08-01; see
> `s2/NOTES.txt` for the correction and the two design-doc figures it changed.

## 4. Preserve — what makes the fixture a fixture

Redaction must not touch the evidence the docs rely on. After redacting, re-derive and diff:

- **s1** — interrupt latencies (`interrupt_response_latency_s`, `interrupt_to_result_s`,
  `first_delta_after_s`, `followup_latency_s`), the `control_response` envelope shape,
  `still_queued`, `terminal_reason`, `num_turns`, `subtype`, `is_error`, per-file frame-type
  counts, and the fact that `stdout.jsonl` contains **zero inbound `control_request` frames**.
- **s2** — file length, `ESC[?1049h`/`ESC[?1049l` offsets, `CSI 3J` / `CSI 2J` counts,
  DECSET 2026 bracket counts, the DECSTBM region histogram, and the `.cast` resize sequence.
  **Derive all of these from `.raw.bin`, which is authoritative** — the `.cast` of three captures
  lost box-drawing glyphs to a chunk-boundary decoding bug **in `extract.py`, during `.rec` →
  `.cast` conversion** (not at capture: `extract.py` builds `.raw.bin` from undecoded bytes and
  only the `.cast` path decodes per record, which is why the `.raw.bin` is intact) — 9 damaged
  regions,
  2/5/2, byte deltas +9/+24/+9 — and is *not* byte-identical to the `.raw.bin` (text only; control
  sequences are identical). See `s2/NOTES.txt`.
- **s3** — timing-log line counts and the observed lifetimes.
- **s4** — hook payload fields (`stop_hook_active`, `hook_event_name`, `decision`,
  `hookSpecificOutput`) and the per-mode stream differences.
- **s5** — probe event counts (probe3 `A` = 93, `B` = 87, `attachAtMs` = 2602; probe2
  `turnCount` = 3) and the method histograms.

If any of these shift, **say so loudly in the commit message** — the doc's numbers are now wrong.

## 5. Record provenance

Add a row to the table below. A fixture with no row is not reviewed and must not ship.

---

## Provenance

**2026-09-27, operator inventory pass.** Skill, plugin, agent and MCP server names from the
operator's own profile were replaced by same-length placeholders (`skillNN…`, `agentNN…`,
`plugin-alpha`, `plugb1`, `mcp-01`, `tool01`) in the qwen 0.23.0 conformance transcripts, S33
`claude-acp.jsonl`, S28, the S2 claude 2.1.220 and codex 0.145.0 captures (both encodings, and the
`l45_claude_boot_exit` snapshot) and S35's debug excerpts. Every capture's byte length is
unchanged. The one exception is S28's `copilot-acp-session-new-mcp-ignored.jsonl`, where the loaded
skill's full text was replaced by a one-line placeholder; its test reads only the model's
message chunks.

**2026-09-28, S38.** The qwen 0.23.0 stdout captures under `s38-read-only/qwen/` listed the
operator's installed skills; each name was replaced by a same-length `skillNN…` placeholder. The
other S38 captures were recorded on relocated homes and carry no inventory.

**2026-09-30, qwen 0.24.7 conformance.** Its transcripts listed the operator's installed skills
in the `system`/`init` frame; each name was replaced by a same-length `skillNN…` placeholder with
`scripts/fixture-privacy.py --fix`, so every byte length is unchanged. Two cline 3.0.66 and copilot
1.0.89 summaries named the scratch npm prefix the releases were installed under; it reads
`<NPM_PREFIX>`.

**2026-10-16, common-word skill names.** Two of the operator's installed skills, `handoff` and
`incident`, are also ordinary words, so the scan skipped them, and the qwen 0.24.7 conformance and
S38 qwen captures still listed them in qwen's command list. Each was replaced by a same-length
`skillNN…` placeholder with `--fix`; every byte length is unchanged. The scan now also matches an
installed common-word name as an exact quoted string, the shape a harness's command list gives it.

**2026-09-30, goose 1.52.0 P-approval refresh.** Only P-approval (and P-version, which every run
reads) was rerun, canned, after goose's row declared approve-all: the cell is now UNSUPPORTED with
the row's note, and the stripped-grant transcript `goose-1.52.0/p-approval-ungranted.jsonl` is gone
because no launch is made; git history keeps it as the measurement behind the note. Read by the
author: a version line and a summary, no host names or catalogue.

**2026-10-16, goose 1.55.0 conformance.** Homebrew replaced 1.52.0 in place; the battery was
rerun canned for `goose` and `acp:goose` and admitted 1.55.0 on its record. No cell changed status.
goose now exits 1 on a 429, a 500 and a cancel (1.52.0 exited 0). Rerun the same day after the
conformance provider was fixed to report one usage per stream (the 200/40/20 against 1.52.0's
747/81/45 was goose keeping the last of two reports where 1.52.0 added both) and P-activity was
held to the provider's counters: P-activity reads 522/41/25, the two tool-offering requests
exactly. `scripts/fixture-privacy.py` was clean; read by the author.

**2026-11-08, codex 0.167.0 conformance.** The standalone installer moved 0.163.0 to 0.167.0; the
battery was rerun canned for `codex` on 4443c331 and admitted 0.167.0 on its record. No cell
changed status. P-tui's first screen is now the restricted-open screen with `2. Back to Agent
Command Center`, which 4443c331 answers; P-untrusted-mcp reads `n/a` (UNSUPPORTED: the row carries
no untrusted-settings overlay) where 0.163.0's row had no cell. `scripts/fixture-privacy.py` was clean on `codex-0.167.0/`; read by the
author.

**2026-11-08, claude 2.1.319 and opencode 1.19.5 conformance.** The battery was rerun canned for
`claude-code`, `opencode` and `acp:opencode` on a549c747, opencode from an npm prefix of
`opencode-ai@1.19.5`. Both CLI rows admitted on their records, matching the nightly canary's
verdicts. Every cell keeps the status 2.1.308 and 1.19.3 recorded. acp:opencode still does not
admit: P-approval is UNSUPPORTED and P-activity FAILs because the ACP row has no activity rule, as on
1.19.3. Its P-untrusted-mcp cell is now recorded, as UNSUPPORTED. `scripts/fixture-privacy.py`
found nothing in these directories. Its 12 findings were all the word `supervisor` in the untouched
pi 0.99.1 transcripts, which matched a skill installed on this machine. Read by the author.

**2026-10-22, claude 2.1.308 conformance.** The native installer moved 2.1.306 to 2.1.308 within
the hour. The battery was rerun canned for `claude-code` on f991e42b and admitted 2.1.308 on its
record. Every cell matches 2.1.306's in status, and in observed text apart from the version, ids
and timings. `scripts/fixture-privacy.py` was clean; read by the author.

**2026-10-22, claude 2.1.306 conformance.** The native installer moved 2.1.302 to 2.1.306; the
battery was rerun canned for `claude-code` on 4cab4ca8 and admitted 2.1.306 on its record. Every
cell 2.1.302 recorded still passes, and every transcript keeps the same frame keys. P-untrusted-mcp
passes too. 2.1.302 has no cell for it, because the probe (27e645aa) came after that recording.
`scripts/fixture-privacy.py` was clean; read by the author.

**2026-10-17, claude 2.1.302 conformance.** The native installer moved 2.1.301 to 2.1.302; the
battery was rerun canned for `claude-code` on b4ee2144 and admitted 2.1.302 on its record. P-tui
went from FAIL to PASS: 2.1.301's recording opened on the theme picker, and 2.1.302's opens on the
folder-trust dialog, which the row answers. The other cells still pass. The first request
no longer lists `mcp__marion__list`, which marion itself dropped (0fd5357c), and the pane argv
gained the flag from d13be59c; neither is a change in claude. `scripts/fixture-privacy.py` was
clean; read by the author.

**2026-10-17, codex 0.163.0 conformance.** The standalone installer moved 0.159.2 to 0.163.0;
the battery was rerun canned for `codex` on f4126a9a and admitted 0.163.0 on its record. No cell
changed status. Every app-server `turn` object now carries a `rootTurnId` key, which is additive:
marion reads none of it. `scripts/fixture-privacy.py` was clean; read by the author.

**2026-10-17, opencode 1.19.3 conformance.** Homebrew moved 1.18.33 to 1.19.3; the battery was
rerun canned for `opencode` and `acp:opencode` on f4126a9a, and `opencode` admitted 1.19.3 on its
record. For both rows P-errors went from FAIL to PASS. These are the first recordings since
81f9f797 made opencode print its error log (`--print-logs --log-level ERROR`): both 1.18.33
recordings came before it, and their argvs do not carry the flag. A 429 and a 500 now classify as
RateLimit and Outage off its `level=ERROR message="stream error"` lines. Whether 1.19.3 itself
changed its logging was not measured. `acp:opencode`'s record
still does not admit, because P-approval is UNSUPPORTED (no ask reaches marion), as it was on 1.18.33.
`scripts/fixture-privacy.py` was clean; read by the author.

**2026-10-17, P-activity refresh under the strict usage probe.** After 56c3e53f, only P-activity
(and P-version) were rerun on 55289ab0, canned, for claude 2.1.302, codex 0.163.0, opencode 1.19.3
and `acp:opencode`. Each figure now has to equal what the provider sent. claude, codex and opencode
pass at 322/27/15. `acp:opencode` fails at 311/24/15: it reports only the turn's last request,
the one-step gap 56c3e53f names. Its 1.18.33 cell, 90/20/10 against the same three requests, was
the same gap under the old bar, so this is not a 1.19.3 change. opencode's other figure moved
(180/40/20 before) because eaff005f changed the canned provider's usage, not because of opencode.
`scripts/fixture-privacy.py` was clean; read by the author.

**2026-10-01, claude 2.1.286 conformance.** Two tool-probe transcripts named one of the operator's
installed plugins; it reads as the same-length `plugin01xxxxxxxxxxx`.

**2026-09-30, full conformance rerun on main 18f454b8.** Every admitted row, canned and one at a
time: codex 0.159.2, opencode 1.18.33 (and `acp:opencode`), copilot 1.0.89,
goose 1.52.0, cline 3.0.66, qwen 0.24.7, pi 0.99.1, and agy 1.2.8 (no canned route, so every cell
unsupported), plus the ACP rows of those programs and `acp:claude-acp`/`acp:codex-acp`.
`acp:goose` is a new row, unsupported throughout (no canned recipe). Releases whose newest
admitted version was not the one first on `PATH` (claude, codex, qwen, pi, cline, and copilot,
whose Homebrew install is 1.0.83 once its self-update is off) were installed into a scratch npm
prefix, which the pi and copilot transcripts named; it reads `<NPM_PREFIX>`. The qwen transcripts
listed the operator's installed skills again; each of the 13 names was replaced by a same-length
placeholder with `scripts/fixture-privacy.py --fix`. Read by the author. No cell changed status. Rebased onto the claude 2.1.286 admission, whose row and transcripts are kept as that run wrote them; goose and pi P-approval were then refreshed to the approve-all cell.

All five spikes were recorded on the same host, macOS 26.5.1 (arm64, Darwin 25.5.0),
`TERM=xterm-256color`. Redaction pass applied 2026-07-31. **Four later passes changed fixture
bytes, all on 2026-08-01:**

1. the `s2` escape-sequence repair (§3 warning);
2. a redaction pass over `s2` and `s5` removing the operator's account display name, plan and
   credit state, and the recording session's UUID;
3. a further pass removing four more live session ids — two of them inside **OSC 777**
   notification bodies — and the account's weekly-limit usage and reset dates;
4. a fourth pass removing what the third one had left *encoding the same facts*: the `/status`
   usage **bar glyphs** (which still drew the real percentage next to the scrubbed text), the
   reset **times** beside the scrubbed dates, and — in `s5` — `usedPercent`, `resetsAt` and the
   host's `serverName`, which carried the identical usage and reset values the `s2` pass had just
   removed.

Every one was found by audit; **none was caught by §2's original fast pass**, which is why §2 now
carries the display-name and OSC-777 rows. The `Redaction applied` column below describes the
2026-07-31 pass **only**; all four later passes are recorded in the **residue list**, not in the
table rows.

| Dir | What was recorded | Provider | Recorded | Human read | Redaction applied |
|---|---|---|---|---|---|
| `s1` | Claude Code 2.1.220 headless — **recorded argv verbatim**: `-p --output-format stream-json --input-format stream-json --include-partial-messages --verbose --model haiku --allowed-tools ""` (`--verbose` is mandatory, §5.2; **`can_use_tool` never fires here because `--permission-prompt-tool stdio` is absent**, not because of `--allowed-tools ""` — with an empty allowlist *every* tool call needs permission, so the flag would make it fire more, not less; without it the CLI auto-denies in-process, §5.2 / §11 item 14) — interrupt protocol: `initialize`, a long turn, `interrupt`, and a follow-up turn. `stdin.jsonl` / `stdout.jsonl` (with `initialize`) / `stdout_noinit.jsonl` (without) / `summary.json`. | **Real** (`total_cost_usd` 0.093935 on the follow-up turn) | 2026-07-31 | 2026-07-31 | `argv` home path → `<HOME>`; session ids → stable fakes; `pid` → `424242`. `initialize` response: the 145-entry `commands` catalogue, 10-entry `agents` catalogue and 5-entry `models` roster replaced with minimal illustrative stubs. `system.init`: `slash_commands`, `skills`, `agents`, `plugins`, `mcp_servers` stubbed, `mcp__*` entries dropped from `tools`, `memory_paths` → `<HOME>`. All 9 `hook_started`/`hook_response` pairs kept (envelope shape is the evidence) with `output`/`stdout`/`stderr` bodies replaced by `<REDACTED_HOOK_OUTPUT>`. Org name → `<ORG>`. `summary.json` 66 KB → 5.7 KB. |
| `s2` | pty captures of Claude Code 2.1.220 and Codex CLI 0.145.0/0.146.0 booting and running local slash commands (`/help`, `/status`, `/diff`, `/exit`) across resizes. Five captures, each as `.raw.bin` + asciicast v3 `.cast`. | **None** — no model calls; only local slash commands were driven | 2026-07-31 | 2026-07-31 | **Equal-length only** (see §3 exception and `s2/NOTES.txt`): emails → per-site placeholder; the username → `example`. Byte offsets, `CSI 3J`/`2J` counts, DECSET 2026 brackets and probe sets verified unchanged. **The DECSTBM histogram was *not* unchanged and the original claim that it was is retracted** — 9 splices landed inside CSI sequences and forged scroll-region commands; repaired 2026-08-01 and re-derived (§3 warning, `s2/NOTES.txt`). |
| `s3` | `codex app-server` (codex-cli 0.145.0) lifecycle probes A–H: idle survival under six invocations, thread survival across restart, and the 1800 s thread-unload timer. Poll logs only. | **None** — lifecycle/timing probes, no turns run | 2026-07-31 | 2026-07-31 | `G-thread-survival-create.log` rollout path `/Users/<name>/.codex/...` → `<HOME>/.codex/...`. **Process pids (5888, 5891, 5894, 6553, 36975, 51590, 51594, 51596) and case D's listening port 45875 are retained** (see the residue bullet for what each is) — ephemeral, and load-bearing for correlating the A–H logs, so the `pid` → `424242` convention was deliberately *not* applied here (see residue below). `README.md` references only `~/`-relative paths and upstream source lines. |
| `s4` | Stop / SubagentStop hook behaviour for Claude Code 2.1.220 and Codex. **Four modes for Codex** (`none`, `block`, `additionalContext`, `exit2`); **three for Claude Code** — `exit2` was not recorded and `claude-code/stop_hook.sh` has no exit-2 branch, so the design doc's exit-2 equivalence claim is unfixtured on Claude Code (design §11 item 13). Hook stdin payloads, resulting stream-json, transcripts, and the hook config that produced them. | **Real** (short scripted turns, "say the word alpha") | 2026-07-31 | 2026-07-31 | Already recorded in an isolated scratch `HOME`, so `<SCRATCH>` / `<UUID>` placeholders were applied at capture time and the enumerated command/skill/agent sets are the built-in defaults, not the operator's. This pass removed the residual username inside path-encoded project slugs (`-Users-<name>-Desktop-...` → `-Users-<USER>-Desktop-...`) and the org name in built-in agent descriptions → `<ORG>`. |
| `s5` | `codex app-server` 0.146.0 (`--listen ws://`) multi-client probes: late join (probe1), per-connection `thread/unsubscribe` isolation (probe2), mid-turn attach with full event capture for both clients (probe3), plus the method-list error dump. | **Real** (probes run turns; probe3 captures live `item/agentMessage/delta`) | 2026-07-31 | 2026-07-31 | Username inside the path-encoded scratch cwd / `runtimeWorkspaceRoots` → `<USER>`. Event counts (93 / 87), `attachAtMs`, and method histograms verified unchanged. Message ids (`msg_…`) and thread ids are per-run server-side identifiers, kept because probe1/2/3 correlate events by them. |
| `app-server-0.155.1` | `codex app-server` 0.155.1 over stdio (S36): both-direction JSON-RPC frames, provider-request summaries and driver notes for probes P2–P10, plus `schema-subset.json` cut from `generate-json-schema`. | **Canned** — marion's `canned` behind a loopback proxy; scratch `CODEX_HOME`, no login | 2026-09-27 | **pending** | Recorded in a scratch dir with a scratch `CODEX_HOME`, so no operator catalogue is present. Paths → `<SCRATCH>` / `<WORKTREE>` / `<HOME>` / `<USER>`; `remoteControl/status/changed` `serverName` → `<HOST>`, `installationId` → `<INSTALLATION_ID>`; strings cut at 320 chars. Thread/turn/item ids and pids kept (per-run, canned, correlated across frames). §2 fast pass clean. |
| `s33-acp-agents` | S33: seventeen ACP agents probed to `session/new` — per agent, its `initialize` answer and its `session/new` answer (frames 0 and 1), no `authenticate` sent and no login run. | **None for most; the operator's own login for `claude-acp`, `codex-acp` and `copilot`**; dummy keys and loopback URLs where an agent needed a provider to open a session | 2026-09-27 | **pending** | Recorded under the operator's own `HOME`, not a scratch one. Per `s33-acp-agents/README.md`: every `session/update` (skill and command catalogues) dropped; each `model` roster → one `<MODEL>` option and goose's and vtcode's `provider` select → `<PROVIDER>`; `sessionId` → `<UUID>`; scratch `cwd` → `<SCRATCH>`; `_meta`, descriptions and `authMethods[].args/env` dropped; droid's pairing code → `<CODE>`. Host, username and credential scan reported clean by the recorder. |
| `s34-pi` | S34: pi 0.80.2 headless (`-p --mode json`) runs as a marion child — stdout frames, provider requests, MCP stub traffic and run summaries per scenario (report, isError, provider 500/401, retry, empty tools, resume, missing bridge) — plus the TUI facts. | **None** — a local canned OpenAI Chat Completions stub (`spikes/s34/canned_provider.py`); no vendor endpoint, no login, no key; $0.00 | 2026-09-27 | **pending** | Per `s34-pi/README.md`: run dirs → `<RUN-DIR>`, `$HOME` → `<HOME>`, interpreter → `<PYTHON>`, UUIDs → `<UUID-N>`, timestamps → `<T>`, the system prompt and built-in tool descriptions → their lengths, key → `<KEY>`; `message_update` frames dropped. |
| `s37-boot-dialogs` | S37: each TUI's first screen in a fresh directory, as raw pty output up to the first key marion's probe sent — claude-code 2.1.283 (folder trust, and in `-channels.raw` the development-channels warning its pane shows next on a claude.ai login), codex 0.155.1 (directory trust) and 0.159.2 (its reworded folder trust, 2026-09-30), copilot 1.0.83 (folder trust), and gemini 0.53.0 (folder trust; its file was removed 2026-09-30 with the retired harness). No turn was taken. | **None**: no request reached a provider (claude and copilot on the operator's own login, reading the first screen only; codex on a dummy loopback provider in a scratch `CODEX_HOME`; gemini on the operator's login) | 2026-09-27 | **pending** | Scratch paths → `<SCRATCH>` and `<DIR>`, `$HOME` → `<HOME>`, username → `<USER>`; gemini's lines naming the operator's skill files dropped and its bytes cut to start at the dialog's frame. Each file ends at the first key the probe sent. |
| `s37-goose-mode` | S37: whether a write-granted goose 1.52.0 child writes without `GOOSE_MODE=auto` — four runs (env unset, env auto, an operator-style config.yaml saying approve, that config plus env auto), recorded as a summary of exit, frame types and whether the file was written. | **None** — the S26 canned OpenAI Chat Completions stub on loopback with a minted dummy key; $0.00 | 2026-09-27 | **pending** | Summary only: no paths, no key, no request bodies; goose's one stderr sentence quoted verbatim. |
| `conformance` | The conformance battery's committed matrix (`matrix.json`, `matrix.md`) and per-probe transcripts for each harness version it ran, written by `crates/marion-supervisor/tests/conformance` (`scripts/conformance.sh`). | **Canned** — marion's canned provider on loopback, scratch homes, no login; $0 | 2026-09-30 | **pending** | Scratch homes throughout, so no operator catalogue is expected; read before a public push, as every vendor capture is. |
| `s36-opencode-parity` | S36: opencode 1.18.32 parity probes over `opencode run`, `opencode acp` and the native TUI — usage with reasoning, MCP readiness and call timeouts, model omitted, when a session is named, an operator's permission `ask` — one transcript and verdict each. | **None** — a local OpenAI-compatible stub; no model, no login; $0 | 2026-09-27 | **pending** | Recorded in a throwaway `HOME`/`XDG_*` sandbox (the canned rows' isolation), per `s36-opencode-parity/README.md`; provider request bodies dropped from the summaries. |
| `live-smoke-2026-09-27` | The first live smoke run (`scripts/live-smoke.sh`): four scenarios plus one infrastructure rerun, each a real root delegating to a real child — per scenario `result.json`, `results.md`'s table and notes, each node's harness frames (`*.transcript.json`, strings cut at 400 chars, 160 frames), each child's contract, marion's rendered console, the suite's verify log and, for s4, the operator steer's reply. | **The operator's own logins, real models**: claude.ai login (haiku roots, a haiku and two default-model claude children), ChatGPT login for codex (default model), opencode on its own auth (two failed first requests); about $0.55 of claude at list price plus ~2.3 M codex tokens, mostly cache reads | 2026-09-27 | **pending** | Recorded under the operator's real `HOME`, so read it all. Redacted by `scripts/live-smoke-collect.py`: scratch root → `<SCRATCH>`, `$HOME` → `<HOME>`, user → `<USER>`, UUIDs → `<UUID>`, opencode `ses_*` → `<SESSION>`, emails and key/bearer shapes; the catalogue keys (claude `system/init` skills/plugins/MCP servers/memory paths, ACP `availableCommands`/`configOptions`/`models`) and claude's `rate_limit_info` (plan windows and utilization) replaced by an entry count; per-run `cwd`/`session_id`/`sessionId`/`uuid` dropped; the outputs of calls that read under `<HOME>/.` dropped (s2's codex root read `~/.codex/memories/MEMORY.md`). Before the pass, an ACP skill description in s3 carried the account holder's name. Known residue: commands naming the operator's own tools (one locally installed tool renamed `tool02` in the s1 and s4 codex transcripts, 2026-09-27; `cymbal`) and the claude children's paraphrases of their instructions; thinking-block signatures are opaque base64. §2 fast pass clean. |
| `live-smoke-2026-09-30` | The second live smoke run (`scripts/live-smoke.sh`, four scenarios, once): per scenario `result.json`, `results.md`'s table and notes, each node's harness frames (`*.transcript.json`, strings cut at 400 chars, 160 frames), each child's contract, marion's rendered console and the suite's verify log. s2 ran with `--allow-wider-children`, recorded in its result. | **The operator's own logins, real models**: claude.ai login (haiku roots, haiku and default-model claude children), ChatGPT login for codex (default model), opencode on its own auth (one failed first request, quota 0); about $0.43 of claude at list price plus ~0.5 M codex tokens, mostly cache reads | 2026-09-30 | **pending** | Recorded under the operator's real `HOME`, so read it all. Redacted by `scripts/live-smoke-collect.py` as for 2026-09-27. Then `scripts/fixture-privacy.py --fix` renamed one locally installed tool (`mcp_tool3`, same length) in the s1, s4 child and s2 root codex transcripts. Known residue: codex's `sessionStart` hook entries name `<HOME>/.codex/hooks.json` (ids only, no command), the children's commands that follow the operator's own global instructions (`cymbal`, `tasks/lessons.md`), and thinking-block signatures (opaque base64). §2 fast pass clean. |
| `s39-workflow` | The s39 live workflow scenario (`scripts/live-smoke.sh s39`), run twice (one infrastructure rerun): `results.md`, the workflow file, `run.out` and the trust log; for the second run, each of the five step nodes' harness frames and contract and the run's `result.json`. | **The operator's own logins, real models**: claude haiku (plan) and the default claude reviewer, codex (default model), opencode and pi on their own auth (both refused by their providers); about $0.28 of claude plus ~0.3 M codex tokens for the second run, a similar first run not measured | 2026-09-30 | **pending** | Same redaction as the suite. By hand: the scratch root's `-`-spelled path in pi's `sessionFile` → `-<SCRATCH>` (the collector now does this itself), and the first run's `trust.out` scratch path → `<SCRATCH>`. `fixture-privacy.py --fix` renamed two locally installed tools (`mcp_tool3`, `tool04`) in the codex transcript and two pi extensions (`ext-01-xxxxxxxxxx`, `ext-02-xx`) in the pi transcript's stderr, all same length. Known residue as for `live-smoke-2026-09-30`. §2 fast pass clean. |
| `live-oc-pi-2026-09-30` | Live opencode and pi delegations (`scripts/live-smoke.sh` s3, s5, s6, s7): opencode as a claude root's child, pi as a claude root's child (blocked by the provider; three kept attempts, two of which exposed marion bugs now fixed), an opencode root and a pi root each delegating to codex — per scenario `result.json`, harness frames (`*.transcript.json`, strings cut at 400 chars), contracts, console and verify log; `results.md` rows for all sixteen runs; `README.md`. | **The operator's own logins, real models**: claude.ai login (haiku roots; six default-model claude children the roots started as a fallback), ChatGPT login for codex (default model), opencode and pi on the operator's Google API key (free tier, `gemini-*`); `opencode-go` and Copilot models were refused upstream. About $1.2 of claude at list price, ~0.6 M codex tokens, $0 Google | 2026-09-30 | **pending** | Recorded under the operator's real `HOME`, so read it all. Redacted by `scripts/live-smoke-collect.py` as for `live-smoke-2026-09-27`, then seven locally installed tool/skill names replaced by same-length `toolNN…` placeholders (`scripts/fixture-privacy.py --fix`); `fixture-privacy.py` passes. Known residue: the operator's own pi extensions announce themselves on stderr by package name (`orchestrator-hook`, `pi-reflex`, `oh-pi`), with the printable tails of their terminal escapes, inside the s5 pi contracts and console; the claude children's paraphrases of their instructions. |

### Known residue, accepted

- Per-event `uuid` fields in `s1` and `s5` are random per-run identifiers with no host meaning;
  they are kept because the stream shape and event correlation depend on them.
- `claude-501` in scratch paths is the default macOS uid, not an identity.
- **`s30` was scrubbed late (2026-09-11), and removed on 2026-09-30** when marion retired the gemini
  CLI harness it measured. It was recorded after the four passes above and kept
  the operator's username inside the path-encoded scratch slug in `env.sh`, `mcp-list*.txt`,
  `system-settings.json` and `user-settings*.json`. A ninth pass applied `s4`'s convention
  (`-Users-<name>-Desktop-...` → `-Users-<USER>-Desktop-...`) to all nine occurrences. No test
  reads `s30`; the directory is evidence for doc comments in `marion-harness/src/gemini.rs` and
  `marion-core/src/native_facade.rs`, so nothing measured moved.
- The env-var **name** `ANTHROPIC_API_KEY` appears in `s4/claude-code/stream-*.jsonl` as an
  `apiKeySource` value; **in `s1` that field is `<REDACTED>`**. No values are present anywhere.
  (`GROQ_API_KEY` / `OPENAI_API_KEY` were listed here in an earlier pass and occur nowhere in the
  corpus — removed 2026-08-01.)
- **`s3` retains process pids and one listening port**: `5888, 5891, 5894, 6553, 36975, 51590,
  51594, 51596` and port `45875`. Note the `ps=[…]` poll lines carry the watched process's **parent** pid — `1` in the
  daemonized and orphaned cases B/C/D/F after reparenting, and `5888`/`51590` in A/E — so it
  differs from the `# <case> pid=` header pid in every case, and is not a second server. Both classes are scan classes under §2 and both
  are deliberately kept: the A–H logs correlate by pid, and substituting `424242` everywhere would
  merge six distinct servers into one. They identify processes that exited in July 2026.
- **`s1` and `s4` retain the resolved model id** `Qwen/Qwen3.6-27B` / `qwen/qwen3.6-27b` in
  `model`, `canonicalModel` and `modelUsage` (43 occurrences), even though `s1` redacts
  `resolvedModel` to `<MODEL>`. Kept: the runs went through a local proxy (design §6.4), the id is
  the evidence that they did, and §3's rule targets a model *roster* — which was stubbed — rather
  than a single resolved id.
- **`s2`'s 0.145.0 capture embeds ~4.4 KB of an unrelated project's file bodies** in the `/diff`
  pager span (38963–43372): a developer tool's generated `.tool01/*` boilerplate (renamed 2026-09-27), no host or identity content.
  Kept because that span is precisely what fixtures the transient alt-screen entry §5.3 cites.
- **`s2` renders the operator's installed plugin/skill catalogue and MCP state** — the `/help` and
  boot panels list plugin-scoped command names and an "N MCP server needs authentication" line.
  **`s2` was not recorded under an isolated `HOME`** (§1), so these are the operator's real entries. Kept: they are variable-length inside
  column-aligned panels this corpus must byte-preserve, and they name public plugins rather than
  identity. **Any re-record of S2 must use a scratch `HOME`.**
- **`s2` account state and the operator's display name were scrubbed on 2026-08-01**, equal-length,
  after an audit found them: the Claude welcome banner's given name (4 B → `User`), the
  Codex `/status` plan tier (8 B → `Plan ABC`) and credit balance (12 B → `0000 credits`),
  the Claude account tier (10 B → `Plan  ABC `), and the recording session's UUID
  (36 B → `00000000-0000-4000-8000-000000000003`, including its ellipsized 34- and 14-byte
  renderings) — the same id, also scrubbed in `s5`, that `s4` had already replaced with `<UUID>`.
  All five file lengths, the `?1049h/l` offsets (67 / 1900 / 5866 / 38963 / 43372), `CSI 3J` counts
  and every DECSTBM figure re-derive unchanged.
- **Third pass, 2026-08-01 (round 13), equal-length**: four further live session ids (36 B each —
  two Codex `/status` values, two inside Claude **OSC 777** `warp://cli-agent` notification bodies,
  a site no CSI-oriented scan reaches) → stable fakes; weekly-limit remaining (8 B) and the two
  reset dates (5 B each) → fixed placeholders. Same re-derivation: nothing cited changed. Lengths
  and replacements only — never the original values (see `s2/NOTES.txt`).
- **Fourth pass, 2026-08-01 (round 14), equal-length**: the `s2` `/status` **usage bar** (20 glyphs → 20
  empty, 60 B — the bar still drew the percentage the text scrub had already replaced) and the **reset times** beside the already-scrubbed dates (5 B each).
  In `s5` the same facts were carried as `usedPercent` and `resetsAt`, both zeroed. Nothing cited
  changed: all five s2 lengths, the `?1049h/l` offsets, `CSI 3J` counts, every DECSTBM figure, and
  probe3 A=93 / B=87 / probe2 `turnCount`=3 all re-derive.
- **`s5`'s host `serverName` was scrubbed** to `host.invalid` in the fourth pass — a `*.local`
  hostname is a §2 scan class and was in none of the earlier records.
- **`s2` and `s5` retain the operator's terminal emulator brand and build** — `s2` in two
  `warp://cli-agent` OSC 777 bodies (one per Claude capture) (which also named the integration's `plugin_version`), `s5` inside six `userAgent` strings
  (`WarpTerminal/v…`), because the app-server echoes the launching terminal's UA and the
  `initialize` response shape is the evidence. Host fingerprinting only; no identity.
- **`s5`'s account state was scrubbed on 2026-08-01, not accepted.** The `remoteControl/status/changed` and
  `account/rateLimits/updated` payloads carried a **stable** `installationId`
  (byte-identical across all three probes, so not per-run like the `msg_…`/thread ids) plus the
  operator's `planType` and credit `balance`. Those are the operator's data, not protocol
  evidence: `installationId` → `00000000-0000-4000-8000-000000000002`, `balance` → `0.0000000000`,
  `planType` → `<PLAN>`. The envelope shape is preserved, and every cited figure re-derives
  unchanged (probe3 A=93 / B=87 / `attachAtMs`=2602; probe2 `turnCount`=3).
- `s2` retains `/Users/example/.codex/app-server-control/app-server-control.sock` — a redacted
  path, load-bearing for the Codex `/status` panel width.
- A generic ">= 40 character token" rule fires 199 times across the tree. Every hit was read and
  is benign: server-side `msg_…` item ids and `rollout-<timestamp>-<uuid>.jsonl` filenames in
  `s3`/`s5` (needed to correlate events across clients), the two `trusted_hash` sha256 values in
  `s4/codex/config.toml.hooks-state.snippet` — Codex hook-trust digests, not credentials, and
  **not reproducible from the committed bytes**: they were recorded before `stop_hook.sh` was
  redacted (`D=<SCRATCH>`), so neither matches the committed file
  (`3cc38359…`), and being two distinct values for two hook entries they could not both hash one
  file in any case — and the Codex tool name `create_source_repository_write_credential`
  rendered in the `s2` 0.146.0 14-row capture's **`/mcp`** panel, which also lists the operator's
  MCP server name, `Auth: Bearer token`, and 36 tool names (28 `sites.*`, 4 `plugin_management.*`,
  3 `codex_document_control.*`, 1 `hotline.*` — the tool spellings are fully qualified, e.g.
  `sites.create_source_repository_write_credential`). None are credentials.

### Verification run, 2026-08-01 (re-run after the **fourth** redaction pass)

**This is the authoritative run**, re-derived against the currently committed bytes after the
fourth pass. The original pass was dated 2026-07-31 and therefore described
the *pre-repair* bytes; the `s2` captures changed on 2026-08-01 (§3 warning), so every scan and
invariant below was re-derived against the currently committed corpus rather than carried forward.
Result: identical to the original run except for the `s2` DECSTBM figures, which the repair
corrected (22/24, 26/26, 0/3 and 0/1, replacing 25/27, 29/29, 1/4 and 2/3 — see `s2/NOTES.txt`), and the `.cast`/`.raw.bin` non-identity
recorded in `s2/NOTES.txt`. All five file lengths and every cited byte offset are unchanged.

**Grep-based scans cannot see everything.** The fourth pass's usage-bar residue survived in the
`.cast` files precisely because the glyph is stored there as a `\uXXXX` escape, invisible to a
byte-level pass and to every scan below. **Any future verification must also render the panels**
from *both* encodings and compare, not only grep. Scans over all 59 files (binaries included): `sk-ant-`, `Bearer <token>`, `ghp_`/`xox*`/`AKIA`/PEM,
non-`@example.invalid` emails, the literal home path, and the username are all **CLEAN**.

Invariants re-derived before and after the pass are byte-identical except for the length of
`s3/G-thread-survival-create.log` (189 → 181 bytes, the home-path substitution; no offset into that
file is cited anywhere). In particular the design-doc §5.3 offsets **still hold exactly**:
`ESC[?1049h` at **67** — and the `ESC[?1049l` at **5866**, which the design doc does not itself
cite — hold exactly in `claude-2.1.220-boot-exit.raw.bin`,
`ESC[?1049h` at **1900** in `claude-2.1.220-boot-help-status-resize.raw.bin`, and the
`38963` / `43372` alt-screen pair in `codex-cli-0.145.0-boot-status-help-diff-resize.raw.bin`.

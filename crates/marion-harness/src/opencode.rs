//! The opencode adapter — the `run` surface (design §6.4, fixture `tests/fixtures/s13/`).
//!
//! Measured against **opencode 1.17.3**. `opencode run --pure --format json` is a full agent turn
//! as NDJSON on stdout, over pipes, binding **no TCP port** — so it is `LaunchOnly` with
//! `ProtocolEvents`, exactly like `codex exec`, and none of §6.4's `opencode serve` paragraph
//! (`prompt_async`, `/event`, `OPENCODE_EXPERIMENTAL_EVENT_SYSTEM`) applies to it.
//!
//! The isolation env below is not hygiene. `OPENCODE_CONFIG` and `OPENCODE_CONFIG_CONTENT` both
//! **merge on top of** the operator's global config rather than replacing it, so `XDG_CONFIG_HOME`
//! is the only true config replacement — and the two `OPENCODE_DISABLE_CLAUDE_CODE` /
//! `OPENCODE_DISABLE_EXTERNAL_SKILLS` vars close a hazard `inherit_user_config: false` never
//! contemplated (see [`SPEC`]).

use marion_core::provider::Wire;
use std::path::{Path, PathBuf};

use marion_core::agent_type;
use marion_core::harness::Harness;
use serde_json::{Value, json};

use crate::adapter::{
    HarnessAdapter, HarnessError, LaunchSpec, McpDeclaration, Row, Serve, SpawnCtx, declared_bridge,
};
use crate::auth::Auth;
use crate::caps::Capabilities;
use crate::env_filter::LoginEnv;
use crate::grammar::{
    ActivityRule, CallShape, Cond, ErrorRule, Failure, Name, OnRefusedReport, Pairing, Reasoning,
    SessionId, StreamGrammar, TextUnit, TitleLookup, ToolUnit, UsageFold, UsageRule, Verdict,
    Where,
};
pub use crate::mcp_bridge::BridgeEnv;
use crate::profile::{ProfileCarrier, Status as ProfileStatus};
use crate::spec;
use crate::spec::{
    AbortVerb, Aborts, Advertised, Approval, Arg, AxesRule, Body, Boot, BootDialogs, BootSignal,
    Constraint, Deliveries, Env, Field, HarnessSpec, LiveDeclaration, McpRoute, McpRoutes,
    ModelForm, Push, ReadOnly, Readiness, Remembers, Resume, Spelling, Surfaces, TokenCarrier,
    TokenCarriers, ToolSpelling, TurnDelivery, UpdatePolicy, Val, When, WireRecipe,
};

/// [`live_config_json`] as the one-line value `OPENCODE_CONFIG_CONTENT` carries: the live
/// declaration's body, and what `OpenCodeAdapter::fields` places in `Fields::inline_config`.
pub fn live_config_document(b: &BridgeEnv) -> String {
    serde_json::to_string(&live_config_json(Some(b), &[])).expect("a Value always serialises")
}

/// [`live_config_document`] for opencode 2.x: the same, with [`CODE_MODE_OFF`] in the grant.
pub fn live_config_document_v2(b: &BridgeEnv) -> String {
    serde_json::to_string(&live_config_json(Some(b), CODE_MODE_OFF))
        .expect("a Value always serialises")
}

/// `$XDG_CONFIG_HOME`'s name under the sandbox — one spelling for [`SPEC`]'s env row and for
/// [`config_path`], so the document is written where the relocated root is read from.
const XDG_CONFIG_DIR: &str = "config";

/// The session store's file under the node's config dir — [`SPEC`]'s `OPENCODE_DB`. A file, because
/// a resume is a second process that must find the first one's session (S31).
const SESSION_DB: &str = "opencode.db";

/// opencode's boot, shared by [`SPEC`] and the `opencode acp` refinement (one binary). The largest
/// of any row: ~3 CPU-seconds of its own JavaScript before marion's MCP server is even connected,
/// which at a load average of 150 on 12 cores was ~45 s of wall clock between opencode's `loop`
/// and its MCP `initialized` log lines, the process runnable throughout.
pub const BOOT: Boot = Boot::Measured {
    cpu: std::time::Duration::from_millis(4200),
    note: "flake-hunt, 2026-09-28, 1.18.32: the most CPU (user + system, `ps` sampled every 0.5 s) \
           a canned `cross_product` node of this harness had spent when its first provider request \
           was logged, over 18 nodes: 4.11 s (mean 3.0 s).",
};

/// opencode's row. Measured against 1.17.3 (`tests/fixtures/s13/`). `LaunchOnly`: `run --pure
/// --format json` is a full agent turn as NDJSON over pipes, binding no port.
///
/// **The env is not hygiene, and the split between `Canned` and `Always` is exactly where S13 puts
/// the credential.** Auth lives in `$XDG_DATA_HOME/opencode/auth.json` and config in
/// `$XDG_CONFIG_HOME/opencode/`, resolved through **different variables**, with `HOME`
/// independently driving the `~/.claude`, `~/.agents` and `~/.opencode` lookups. Relocating any of
/// them hides the login a live node is meant to present, so the five relocations are `Canned` —
/// and so are `OPENCODE_DISABLE_PROJECT_CONFIG` and `--pure`, because a project config and the
/// operator's plugins can each carry the provider and its credential. So are
/// `OPENCODE_DISABLE_CLAUDE_CODE` / `OPENCODE_DISABLE_EXTERNAL_SKILLS`: they sever a route no
/// `XDG_*` var ever closed (`~/.claude/CLAUDE.md` and `~/.claude/skills/**`, found via `HOME`),
/// which a canned node must not take and an own-login node takes as the operator's `opencode`
/// does. The rest of the `OPENCODE_DISABLE_*` set and `OPENCODE_DB` are kept under both modes:
/// they suppress work a spawned node has no business doing — a boot models.dev fetch plus a
/// 60-minute in-process loop, an LSP toolchain download, an auto-updater that pipes an install
/// script into `bash`, and session sharing.
///
/// **`OPENCODE_DB` names a file under the node's own directory, never `:memory:`** (`SESSION_DB`):
/// it keeps the session store off the operator's `~/.local/share/opencode` under both modes, and it
/// outlives the process, which `run --session <id>` needs — S31 measured `:memory:` failing every
/// resume with `Session not found` (`tests/fixtures/s31-turn-delivery/p0b/opencode/`).
///
/// **What this env cannot do is bound the run.** opencode *never exits* on a provider hang: S13
/// measured a 500 still retrying at 90 s and a connection-refused still hung at 180 s. The provider
/// timeouts in [`config_json`] are a first line of defence, not a substitute — marion's own bounded
/// run and §9's two-step group kill are load-bearing for an opencode child.
pub const SPEC: HarnessSpec = HarnessSpec {
    harness: Harness::OpenCode,
    surfaces: Surfaces::LaunchOnly,
    program: Some("opencode"),
    // Runs any vendor's model.
    vendor: None,
    verified: &[
        "1.17.3", "1.18.29", "1.18.30", "1.18.32", "1.18.33", "1.19.5",
    ],
    argv: &[
        Arg::Lit("run"),
        // `-s, --session  session id to continue` (1.17.3 `run --help`).
        Arg::Resume,
        // Skips loading external plugins. It does *not* gate the forkDetach'ed
        // `@opencode-ai/plugin` npm install or the ripgrep auto-download (S13) — those are bounded
        // by the throwaway HOME below, not by a flag. **Canned only**: the plugins it skips are
        // the operator's own list, and an auth plugin is how some of them log in (1.18.32:
        // `Q.pure ? [] : plugin_origins`, the internal plugins loaded either way).
        Arg::CannedLit("--pure"),
        Arg::Lit("--format"),
        Arg::Lit("json"),
        // A 429 or 500 is retried with nothing on stdout; only opencode's log names each retry
        // (`message="stream error" … error.error="AI_APICallError: rate limit exceeded"`, 1.18.33,
        // 2026-09-30). At ERROR, on stderr, it is what the failure classifier reads.
        Arg::Lit("--print-logs"),
        Arg::Lit("--log-level"),
        Arg::Lit("ERROR"),
        // **Required.** Without `--title` opencode issues an extra `You are a title generator`
        // request against `small_model` — S13 measured 3 POSTs instead of 2. The title is the node's
        // own (`grammar::session_title`): stable, and how a node whose stream never named its
        // session is found in `opencode session list` without leaking the prompt.
        Arg::Flag("--title", Field::Title),
        // `provider/model`, the only form `-m` accepts; the adapter parses it once so the config's
        // provider block and argv can never name different providers.
        Arg::Flag("-m", Field::Model),
        // Positional (variadic). stdin works identically, but a LaunchOnly surface gives the child
        // no stdin. After `--`, so a prompt beginning with `-` is the message: yargs ends options
        // there (1.19.3, `opencode run -- --x` takes `--x` as the message; without it, usage).
        Arg::Lit("--"),
        Arg::Pos(Field::Prompt),
    ],
    pane: None,
    env: &[
        Env {
            key: "HOME",
            val: Val::Under(""),
            when: When::Overlay,
        },
        Env {
            key: "XDG_CONFIG_HOME",
            val: Val::Under(XDG_CONFIG_DIR),
            when: When::Overlay,
        },
        Env {
            key: "XDG_DATA_HOME",
            val: Val::Under("data"),
            when: When::Overlay,
        },
        Env {
            key: "XDG_CACHE_HOME",
            val: Val::Under("cache"),
            when: When::Overlay,
        },
        Env {
            key: "XDG_STATE_HOME",
            val: Val::Under("state"),
            when: When::Overlay,
        },
        // `~/.claude/CLAUDE.md` and `~/.claude/skills/**`, found through `HOME`. Canned only: a
        // node on the operator's own login loads them as their `opencode` does.
        Env {
            key: "OPENCODE_DISABLE_CLAUDE_CODE",
            val: Val::Lit("1"),
            when: When::Overlay,
        },
        Env {
            key: "OPENCODE_DISABLE_EXTERNAL_SKILLS",
            val: Val::Lit("1"),
            when: When::Overlay,
        },
        // A project `opencode.json` / `.opencode/` can hold a provider block, a key reference, a
        // JS plugin opencode runs at startup and local MCP commands. A canned node never loads it;
        // a live node loads it once the operator has trusted the repository (owner decision
        // 2026-10-16) — opencode has no trust prompt of its own. The two gates never both apply.
        Env {
            key: "OPENCODE_DISABLE_PROJECT_CONFIG",
            val: Val::Lit("1"),
            when: When::Overlay,
        },
        Env {
            key: "OPENCODE_DISABLE_PROJECT_CONFIG",
            val: Val::Lit("1"),
            when: When::Untrusted,
        },
        Env {
            key: "OPENCODE_DISABLE_MODELS_FETCH",
            val: Val::Lit("1"),
            when: When::Always,
        },
        Env {
            key: "OPENCODE_DISABLE_LSP_DOWNLOAD",
            val: Val::Lit("1"),
            when: When::Always,
        },
        Env {
            key: "OPENCODE_DISABLE_SHARE",
            val: Val::Lit("1"),
            when: When::Always,
        },
        Env {
            key: "OPENCODE_DB",
            val: Val::Under(SESSION_DB),
            when: When::Always,
        },
        // **`cwd` alone does not place an opencode node, and the difference is a containment
        // failure.** Measured against 1.17.3 through marion's own `spawn`: with `Invocation.cwd`
        // set to the child's worktree and `PWD` left inherited, the child's `bash` tool reported
        // `pwd` / `git rev-parse --show-toplevel` as the **operator's own repository** and a
        // `write` of `src/…` landed there. Everything downstream of that is silently wrong rather
        // than loud: §6.7 derives `changed_paths` from a git diff of the worktree, which the child
        // never touched, so the contract records a clean audit of a run that wrote outside every
        // scope it was given. Under both modes, because it is placement and not isolation.
        Env {
            key: "PWD",
            val: Val::Field(Field::Cwd),
            when: When::Always,
        },
        // The live route: marion's MCP declaration inline, merged over the operator's own config
        // ([`CONFIG_CONTENT_ENV`], [`live_config_json`]). Absent where the node has no bridge.
        Env {
            key: CONFIG_CONTENT_ENV,
            val: Val::Field(Field::InlineConfig),
            when: When::Always,
        },
    ],
    stream: Some(&STREAM),
    // `read` → `read`, `write` → `write`: the names opencode already declares. s14 measured
    // 1.17.3's default tool list as `bash, edit, glob, grep, read, skill, task, todowrite, webfetch,
    // write`, so a declaration here is **satisfied rather than newly granted** and argv carries
    // nothing for it. A spelling collision, not a shared vocabulary — the mapping is written out so
    // a future marion verb cannot pass through unmapped. `OPENCODE_PERMISSION` *does* gate (s14:
    // `{"read":"deny"}` took the schema from 10 tools to 9), which is precisely why marion compiles
    // nothing into it: driving it off the declaration would silently narrow every opencode node.
    tool_names: &[
        (agent_type::TOOL_READ, "read"),
        (agent_type::TOOL_WRITE, "write"),
        (agent_type::TOOL_EDIT, "edit"),
        (agent_type::TOOL_BASH, "bash"),
    ],
    // `<serverName>_<toolName>` (S13, verified live). The JSON-RPC `tools/call` opencode then makes
    // carries the **unprefixed** `report`: that is the MCP wire layer, not the model-facing name.
    spelling: Spelling::Fixed(ToolSpelling::ServerUnderscoreTool),
    // A file under an isolated `$XDG_CONFIG_HOME` when marion owns the config surface, and inline
    // `OPENCODE_CONFIG_CONTENT` when the operator does.
    mcp: McpRoutes {
        canned: McpRoute::Document,
        live: McpRoute::Environment(CONFIG_CONTENT_ENV),
    },
    live_declaration: Some(LiveDeclaration::EnvInline {
        key: CONFIG_CONTENT_ENV,
        body: Body::Code(live_config_document),
    }),
    // Canned: inside the 0600 document. Live: the declaration is `OPENCODE_CONFIG_CONTENT`, a
    // variable every shell command the model runs inherits, so it names the token's file instead.
    // Any provider opencode is configured for, by its key.
    files: &[],
    overlay_documents: &[],
    repo_config: &["opencode.json", "opencode.jsonc", ".opencode"],
    login_env: LoginEnv {
        login: &[],
        any_provider: true,
    },
    token: TokenCarriers {
        canned: TokenCarrier::DECLARED,
        live: TokenCarrier::DeclaredFile {
            note: "the live declaration rides OPENCODE_CONFIG_CONTENT, an environment variable the \
                   model's shell commands inherit",
        },
    },
    constraint: Constraint::Fixed {
        prefix: "",
        value: NO_COMPILED_TOOL_CONSTRAINT,
    },
    resume: Some(Resume::Flag("--session")),
    prompt_specials: &[],
    // 1.18.29's check, verbatim from the binary: `if (j.autoupdate === false ||
    // T.OPENCODE_DISABLE_AUTOUPDATE) return;` ahead of any network call, where the variable is
    // read as `toLowerCase() === "true" || === "1"`. Unset, a patch release is installed
    // **silently** — the `Updating to v1.18.29...` a 1.17.3 node printed on launch — and a
    // minor/major one prompts. The config spelling (`"autoupdate": false`) counts only in the
    // *global* `~/.config/opencode/opencode.json`, which a live node does not let marion write, so
    // the variable is the switch on both routes and the native overlay.
    updates: UpdatePolicy::Env {
        key: "OPENCODE_DISABLE_AUTOUPDATE",
        value: "1",
        note: "1.18.29 binary strings: the upgrade check returns on `OPENCODE_DISABLE_AUTOUPDATE` \
               (`\"1\"`/`\"true\"`) before any fetch",
    },
    // Unmeasured: MCP's own logging notification, which this harness may show or drop.
    boot: BOOT,
    push: Push::McpLog,
    // opencode's default permission for an MCP tool is allow (S13), but an operator's `"ask"`
    // auto-rejects a headless call at exit 0 (s36), so marion's declaration grants its own tools —
    // `marion_*` and nothing else, never `OPENCODE_PERMISSION`, which would narrow every tool.
    approval: Approval::DeclarationKey {
        key: APPROVAL_KEY,
        // opencode's own default is `allow`: the grant exists to override an operator's `ask`.
        contest: Some(r#"{"permission":{"marion_*":"ask"}}"#),
        note: "s36 on 1.18.32: config `permission: {\"slow_report\": \"ask\"}` auto-rejects the \
               call headless at exit 0; an inline `permission: {\"slow_*\": \"allow\"}` merged \
               over it lets it run. 2026-09-29 on 1.18.32 and 1.18.33 alike: with no \
               `permission` block the call runs (opencode's default is allow), and \
               `{\"marion_*\": \"ask\"}` with no grant rejects it headless",
    },
    // s38 (1.18.32): `edit` covers the `write` tool and `bash` must be denied too — `edit` alone let
    // `printf > file` land, and `write` is not a permission key at all.
    read_only: ReadOnly::EnvVar {
        key: PERMISSION_ENV,
        value: READ_ONLY_PERMISSION,
        note: "s38 on 1.18.32: `OPENCODE_PERMISSION={\"edit\":\"deny\",\"bash\":\"deny\"}` takes \
               `write`, `edit` and `bash` out of `tools[]` (a subagent's too); a scripted write \
               becomes `invalid`, no file. `{\"write\":\"deny\"}` and `{\"edit\":\"deny\"}` alone \
               both let a file land",
    },
    client_name: None,
    stderr_boilerplate: &[],
    delivery: Deliveries {
        headless: TurnDelivery::Continuation {
            note: "S31 p0b/opencode (1.18.32): `run --session <id>` continues the session with the \
                   store in a file OPENCODE_DB (db1/db2); `:memory:` failed with Session not found",
        },
        interactive: TurnDelivery::bracketed_paste(
            BootSignal::FirstDraw,
            "S31 p0b/tui/opencode (1.18.32): bracketed paste + CR submits at 0 ms; busy repaints \
             ≤ 361 ms; no structured turn-end signal",
        ),
    },
    abort: Aborts {
        headless: AbortVerb::None {
            note: "`opencode run` is launch-only: no channel after launch, and SIGINT mid-turn is \
                   unmeasured",
        },
        interactive: AbortVerb::None {
            note: "Esc or Ctrl-C into this TUI mid-turn is unmeasured (probe P-cancel-2), so a \
                   cancel kills the pane",
        },
    },
    boot_dialogs: BootDialogs {
        dialogs: &[],
        asks: &[],
        remembers: Remembers::Nothing,
        note: "S37 1.18.32, fresh directory, the operator's login: the first screen is the \
               composer, no dialog",
    },
    wires: &[WireRecipe {
        wire: Wire::OpenAiChat,
        env: &[],
        keys: &[
            crate::spec::BEARER_BY_OVERLAY,
            crate::spec::KeyRecipe {
                header: marion_core::provider::KeyHeader::XApiKey,
                env: &[],
                note: "the generated provider block carries the key in `options.headers` and no \
                       `apiKey`; endpoint_matrix's opencode x-api-key cell",
            },
        ],
        note: "Chat Completions: the generated provider block is `@ai-sdk/openai-compatible`. opencode bundles an Anthropic SDK too, but the row renders only this one.",
    }],
    // opencode keeps its provider logins in `$XDG_DATA_HOME/opencode/auth.json`; a profile is a
    // data home of its own. Existence is the whole probe — the file is never opened.
    profile: Some(ProfileCarrier {
        env: "XDG_DATA_HOME",
        clear: &[],
        status: ProfileStatus::FileExists("opencode/auth.json"),
        login_hint: "auth login",
        home_default: ".local/share",
        shared: &[],
        note: "opencode 1.17.3: logins in $XDG_DATA_HOME/opencode/auth.json",
    }),
    note: "S13 on opencode 1.17.3: the run surface, the exhaustive OPENCODE_* scan behind the env, \
           the PWD placement measured through marion's own spawn; harness_matrix's opencode cell \
           runs this row end to end",
    requires: &[],
    held: None,
    axes: AxesRule::Split,
    // `provider/model`, parsed once for argv and the generated provider block and refused where it
    // is not one, qualified under marion's own block on an endpoint, and dropped on a live node
    // given only the canned plumbing default ([`OpenCodeAdapter::model_ref`]) — one parse three
    // consumers share, so it stays the hook's.
    model: ModelForm::Hook,
    readiness: Readiness::Ungated,
    // S31 `p0b/opencode`: `opencode run --session <id>` continues the first run's session on
    // 1.18.32, once `OPENCODE_DB` is a file (`:memory:` failed with `Session not found`) —
    // the same claim codex's row makes of `codex exec resume`, and clipped the same way by
    // the `run` surface's `LaunchOnly` ceiling. Nothing else is measured through this
    // surface: S20's `sessionCapabilities {close, fork, list, resume}` is the *ACP* surface's
    // handshake, not `opencode run`'s, and §3.3 keys on surfaces precisely so one cannot be
    // read as the other (see `crate::acp` for where S20's answer is consumed).
    advertised: Advertised {
        always: Capabilities::NONE,
        from_version: &[(
            Capabilities {
                resume: true,
                ..Capabilities::NONE
            },
            (1, 18, 32),
        )],
    },
    // marion compiles no constraint whatsoever (`NO_COMPILED_TOOL_CONSTRAINT`).
    writes_without_grant: true,
    containment: crate::containment::ContainmentRule::ToolsOnly,
    os_sandbox: crate::os_sandbox::OsSandboxRule::Wrap { writes: &[] },
    read_only_modes: &[],
};

/// **opencode 2.x's row** — the same `opencode` binary name, a rewritten CLI. Measured against
/// 2.2.6 (2026-11-08); everything not restated here is [`SPEC`]'s, re-measured on 2.2.6 by the
/// conformance battery.
///
/// A row of its own, not a version branch inside [`SPEC`]: no single argv serves both majors.
/// 1.19.5's yargs refuses `--standalone` and a lowercase `--log-level error`; 2.2.6 refuses
/// `--pure` and an uppercase `--log-level ERROR`. marion compiles a row's argv before it reads the
/// binary's version, and a version-aware row is future work.
///
/// **`--standalone` is isolation, not tuning.** By default a 2.x `run` attaches to the operator's
/// background service (`opencode serve --service`), found through `service.json` under
/// `$XDG_CONFIG_HOME/opencode/` and `$XDG_STATE_HOME/opencode/`. A live node keeps those roots, so
/// without the flag it would run inside the operator's own server process: measured on 2.2.6 with
/// a scratch service on its own port, a run without `--standalone` and with `OPENCODE_DB` pointing
/// at a node file wrote its session into the *service's* database and left the node file
/// uncreated; the same run with `--standalone` wrote it into the node file, and the service's
/// database gained nothing. `--standalone` starts a private `serve --stdio` child that inherits
/// the node's environment, so every variable below reaches the process that reads it. A canned
/// node finds no `service.json` under its relocated roots, but carries the flag too: one launch
/// shape under both modes.
///
/// **What 2.2.6 no longer reads**, so the row no longer sets it (`strings` of the binary, every
/// `OPENCODE_*` name): `OPENCODE_DISABLE_EXTERNAL_SKILLS`, `OPENCODE_DISABLE_LSP_DOWNLOAD`,
/// `OPENCODE_DISABLE_SHARE`, `OPENCODE_PURE` and `OPENCODE_PERMISSION`. The server's config reads
/// `OPENCODE_DISABLE_PROJECT_CONFIG` (beside a new `OPENCODE_CONFIG_PROJECT_DISABLE`),
/// `OPENCODE_DISABLE_CLAUDE_CODE`, `OPENCODE_CONFIG_CONTENT`, `OPENCODE_DISABLE_MODELS_FETCH` and
/// `OPENCODE_DB` as 1.x did. Without `--pure` a canned node still loads none of the operator's
/// plugins: they are listed in the global config, which the relocated `XDG_CONFIG_HOME` replaces,
/// and the project's config is off.
pub const SPEC_V2: HarnessSpec = HarnessSpec {
    harness: Harness::OpenCodeV2,
    // None yet. 2.2.6 is the release this row was measured on, published 2026-11-06, inside the
    // 7-day release cooldown until 2026-11-13; its conformance record admits it locally until then.
    // 2.2.5 is no baseline: it offered no MCP tool in the first request even with Code Mode off,
    // and reported no 429 or 500 on stdout (conformance, 2026-11-08).
    verified: &[],
    argv: &[
        Arg::Lit("run"),
        // `--session, -s  Session ID to continue, or to create if it does not exist` (2.2.6).
        Arg::Resume,
        Arg::Lit("--standalone"),
        Arg::Lit("--format"),
        Arg::Lit("json"),
        // 2.2.6: `--print-logs  Print logs to stderr (server logs require --standalone)`. The
        // level is `OPENCODE_LOG_LEVEL` below: `--log-level error` set the CLI's own and left the
        // private server printing every INFO line (78 on a one-turn run, none with the variable).
        Arg::Lit("--print-logs"),
        Arg::Flag("--title", Field::Title),
        Arg::Flag("-m", Field::Model),
        Arg::Lit("--"),
        Arg::Pos(Field::Prompt),
    ],
    env: &[
        Env {
            key: "HOME",
            val: Val::Under(""),
            when: When::Overlay,
        },
        Env {
            key: "XDG_CONFIG_HOME",
            val: Val::Under(XDG_CONFIG_DIR),
            when: When::Overlay,
        },
        Env {
            key: "XDG_DATA_HOME",
            val: Val::Under("data"),
            when: When::Overlay,
        },
        Env {
            key: "XDG_CACHE_HOME",
            val: Val::Under("cache"),
            when: When::Overlay,
        },
        Env {
            key: "XDG_STATE_HOME",
            val: Val::Under("state"),
            when: When::Overlay,
        },
        // 2.2.6 reads it as `claude: !(DISABLE_CLAUDE_CODE || DISABLE_CLAUDE_CODE_SKILLS)`: one
        // switch for `~/.claude/CLAUDE.md` and `~/.claude/skills/**`.
        Env {
            key: "OPENCODE_DISABLE_CLAUDE_CODE",
            val: Val::Lit("1"),
            when: When::Overlay,
        },
        Env {
            key: "OPENCODE_DISABLE_PROJECT_CONFIG",
            val: Val::Lit("1"),
            when: When::Overlay,
        },
        Env {
            key: "OPENCODE_DISABLE_PROJECT_CONFIG",
            val: Val::Lit("1"),
            when: When::Untrusted,
        },
        Env {
            key: "OPENCODE_DISABLE_MODELS_FETCH",
            val: Val::Lit("1"),
            when: When::Always,
        },
        // Read upper-cased by the CLI and by the `serve --stdio` child that inherits it, so
        // stderr carries what the failure classifier reads and not the server's INFO stream.
        Env {
            key: "OPENCODE_LOG_LEVEL",
            val: Val::Lit("ERROR"),
            when: When::Always,
        },
        // A file, as on 1.x: 2.2.6 resumed a session across two `--standalone` processes sharing
        // the file. Honoured only by a private server — see the row's note on `--standalone`.
        // **Overlay only, unlike 1.x**: 2.2.6 keeps the operator's provider logins in the
        // database's `credential` table, not in `auth.json`. With a fresh `OPENCODE_DB` it listed
        // only the ten free `opencode/*` models, and a live child on `google/…` failed with "Model
        // unavailable". So a live node uses the operator's own database, as their own
        // `opencode run --standalone` does, and its session is listed in their history.
        Env {
            key: "OPENCODE_DB",
            val: Val::Under(SESSION_DB),
            when: When::Overlay,
        },
        Env {
            key: "PWD",
            val: Val::Field(Field::Cwd),
            when: When::Always,
        },
        Env {
            key: CONFIG_CONTENT_ENV,
            val: Val::Field(Field::InlineConfig),
            when: When::Always,
        },
    ],
    stream: Some(&STREAM_V2),
    live_declaration: Some(LiveDeclaration::EnvInline {
        key: CONFIG_CONTENT_ENV,
        body: Body::Code(live_config_document_v2),
    }),
    updates: UpdatePolicy::Env {
        key: "OPENCODE_DISABLE_AUTOUPDATE",
        value: "1",
        note: "2.2.6 binary strings: the update check returns on `OPENCODE_DISABLE_AUTOUPDATE` \
               (`\"1\"`/`\"true\"`) before any fetch, logging `update check skipped`",
    },
    // `OPENCODE_PERMISSION` is not in the 2.2.6 binary at all, so 1.x's switch would be silently
    // inert; no other read-only switch was measured.
    read_only: ReadOnly::ScopeOnly {
        note: "2.2.6 reads no `OPENCODE_PERMISSION` (absent from the binary's strings), and no \
               other read-only switch was measured",
    },
    delivery: Deliveries {
        headless: TurnDelivery::Continuation {
            note: "2.2.6: `run --standalone --session <id>` continues the session in the file \
                   OPENCODE_DB names",
        },
        interactive: TurnDelivery::None {
            note: "opencode 2.x's TUI was not measured",
        },
    },
    boot_dialogs: BootDialogs {
        dialogs: &[],
        asks: &[],
        remembers: Remembers::Nothing,
        note: "opencode 2.x's TUI was not measured",
    },
    note: "opencode 2.2.6: the run surface under --standalone, the OPENCODE_* scan of the binary \
           behind the env, and the background-service leak --standalone closes, measured \
           2026-11-08; the conformance battery runs this row end to end",
    ..SPEC
};

/// [`STREAM`] on 2.x: the same turn events, measured on 2.2.6 (`step_start`, `tool_use`, `text`,
/// `step_finish`, with `sessionID` on each); a provider error reshaped; and a session listing that
/// must not reach the operator's background service either.
///
/// **A provider error is `{error: {type, message, status}}` on 2.x**, where 1.x wrote
/// `{error: {name, data: {message, statusCode}}}`: the `error` frame that ends a 401 run
/// (`"type": "provider.auth"`, exit 1) and a `retry` frame per attempt at a 429 or 500
/// (`"provider.rate-limit"`, `"provider.internal"`), which 1.x reported only in its log. Measured
/// on 2.2.6 against the canned provider's faults.
pub const STREAM_V2: StreamGrammar = StreamGrammar {
    failures: &[Failure::Frame {
        at: Where {
            frame: &[Cond::Eq("/type", "error")],
            each: None,
            unit: &[],
        },
        words: &["/error/message", "/error/type"],
        fallback: "the child's stream carried an error frame",
    }],
    errors: &[
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "error")],
                each: None,
                unit: &[],
            },
            status: Some("/error/status"),
            kind: Some("/error/type"),
            words: &["/error/message"],
        },
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "retry")],
                each: None,
                unit: &[],
            },
            status: Some("/error/status"),
            kind: Some("/error/type"),
            words: &["/error/message"],
        },
    ],
    session: Some(SessionId {
        at: Where {
            frame: &[Cond::Has("/sessionID")],
            each: None,
            unit: &[],
        },
        path: "/sessionID",
        resumes_in_place: true,
        // 2.2.6 `session list --standalone --format json`: `[{id, title, updated, created,
        // projectId, directory}]`, read from the node's own `OPENCODE_DB`.
        by_title: Some(TitleLookup {
            argv: &["session", "list", "--standalone", "--format", "json"],
            id: "/id",
            title: "/title",
            directory: "/directory",
        }),
    }),
    ..STREAM
};

/// How an `opencode run --pure --format json` stream is read (`tests/fixtures/s13/`).
///
/// The event set is closed and measured: `step_start | step_finish | text | reasoning | tool_use |
/// error`. **There is no terminal frame** — the stream simply ends when the session goes idle — so
/// this is a fold over whatever arrived and nothing here waits for a last event. `tool_use` fires
/// **only on terminal states** (`completed` / `error`) and carries the call's `input` under
/// `part.state.input`, so the verdict is on the call unit itself, and a state that is neither is
/// one this harness has not been measured emitting.
///
/// **opencode is the one harness whose refusal shape is recorded rather than constructed**: S13
/// measured `{"status":"error","error":"The user rejected permission to use this specific tool
/// call."}` on the tool part, with the run continuing and exiting 0 — the silent success §6.1 step
/// 8 exists to refuse, which is why a refused `report` fails the run here and reads no narrative.
/// `error` frames carry `{name, data:{message, …}}`, measured arriving with **exit 1 and an empty
/// stderr**, so the stream is the only place that failure is described.
pub const STREAM: StreamGrammar = StreamGrammar {
    call: Where {
        frame: &[Cond::Eq("/type", "tool_use")],
        each: None,
        unit: &[],
    },
    name: Name::Prefixed("/part/tool"),
    args: "/part/state/input",
    pairing: Pairing::SameUnit {
        id: None,
        verdict: Verdict::Terminal {
            path: "/part/state/status",
            ok: "completed",
            err: "error",
            words: &["/part/state/error"],
            fallback: "the tool part carried no message",
        },
    },
    refused_report: OnRefusedReport::FailWithoutNarrative,
    failures: &[Failure::Frame {
        at: Where {
            frame: &[Cond::Eq("/type", "error")],
            each: None,
            unit: &[],
        },
        words: &["/error/data/message", "/error/name"],
        fallback: "the child's stream carried an error frame",
    }],
    // S37 (`opencode-1.18.32/p-errors-401.jsonl`): the `error` frame carries the provider's
    // status at `error.data.statusCode`. A 429 or 500 is retried with nothing on stdout.
    errors: &[ErrorRule {
        at: Where {
            frame: &[Cond::Eq("/type", "error")],
            each: None,
            unit: &[],
        },
        status: Some("/error/data/statusCode"),
        kind: None,
        words: &["/error/data/message", "/error/name"],
    }],
    file_changes: None,
    // `sessionID` (`ses_` + 26 chars) is on **every** event (`s13/README.md`), so the first frame
    // of any shape names the session `run --session` takes back — once the first response streams:
    // nothing is printed while the first request is in flight (s36 `held-first/`). A resume keeps
    // the id (S31 `p0b/opencode/db1`, `db2`: the same `sessionID` on every frame of both runs).
    // No `run --format json` frame was measured naming the model (`s13`, `s36`).
    model: None,
    session: Some(SessionId {
        at: Where {
            frame: &[Cond::Has("/sessionID")],
            each: None,
            unit: &[],
        },
        path: "/sessionID",
        resumes_in_place: true,
        // `opencode session list --format json` (1.18.32): the node's session is listed under its
        // `--title` while its first request is still in flight, with the directory it was created
        // in (`s36-opencode-parity/held-first/session-list.json`). The listing is per project, so
        // it runs from the project's tree; `--pure` loads none of the operator's plugins.
        by_title: Some(TitleLookup {
            argv: &["session", "list", "--pure", "--format", "json"],
            id: "/id",
            title: "/title",
            directory: "/directory",
        }),
    }),
    // One `step_finish` per model step (`s13/README.md`), each that step's spend. **Measured
    // non-zero on 1.18.32** (`s36-opencode-parity/run-usage.stdout.jsonl`): a provider answer of
    // 1000 prompt tokens (300 cached) and 50 completion tokens (7 reasoning) became `input` 700,
    // `cache.read` 300, `output` 43, `reasoning` 7 — so `input` excludes the cache and `output`
    // excludes the reasoning, which this rule adds back.
    usage: Some(UsageRule {
        at: Where {
            frame: &[Cond::Eq("/type", "step_finish")],
            each: None,
            unit: &[],
        },
        input: "/part/tokens/input",
        output: "/part/tokens/output",
        cache_read: Some("/part/tokens/cache/read"),
        cache_write: Some("/part/tokens/cache/write"),
        reasoning: Some(Reasoning::Beside("/part/tokens/reasoning")),
        input_includes_cache: false,
        fold: UsageFold::Sum,
        in_flight: None,
        uncounted: None,
    }),
    // A `tool_use` frame per finished call, any tool, and a `text` frame per finished text part
    // (`s13/README.md`). No call id is read: opencode emits each call once, terminal only.
    // No frame measured carrying the account's usage window.
    rate_limit: None,
    activity: Some(ActivityRule {
        calls: &[ToolUnit {
            at: Where {
                frame: &[Cond::Eq("/type", "tool_use")],
                each: None,
                unit: &[],
            },
            name: "/part/tool",
            args: "/part/state/input",
            id: None,
            shape: CallShape::Tool,
            end: None,
        }],
        text: &[TextUnit {
            at: Where {
                frame: &[Cond::Eq("/type", "text")],
                each: None,
                unit: &[],
            },
            path: "/part/text",
            joins: false,
        }],
    }),
};

/// The MCP server alias. opencode exposes MCP tools to the model as `<serverName>_<toolName>`, so
/// this alias is literally half of `marion_report`.
pub const MCP_ALIAS: &str = crate::spec::MCP_ALIAS;

/// Inline JSONC config text, a virtual source that is **never written back** to disk.
///
/// It is last in S13's merge order and **merges over** whatever config already resolved — which is
/// exactly wrong for isolation, and exactly right for [`Auth::Inherited`]: a live node keeps the
/// operator's own provider, models and credentials and receives marion's MCP declaration on top.
/// The same property that makes it useless as a sandbox makes it the live route.
pub const CONFIG_CONTENT_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// `provider.<id>.options.timeout`, ms. A **first line of defence only** — see [`SPEC`]'s
/// note on the hang.
pub const PROVIDER_TIMEOUT_MS: u64 = 120_000;
/// `provider.<id>.options.headerTimeout`, ms: how long to wait for the first response header,
/// which is the knob a connection that never answers actually trips.
pub const PROVIDER_HEADER_TIMEOUT_MS: u64 = 30_000;

/// `mcp.<alias>.timeout`, ms: how long opencode waits on marion's server — for its `initialize`
/// before the first model request, and for every `tools/call` after. One day.
///
/// Measured on 1.18.32 (`tests/fixtures/s36-opencode-parity/mcp-*`): unset, a `tools/call` is
/// abandoned at **60 s** with `MCP error -32001: Request timed out`, and a server still starting at
/// ~30 s is dropped — the first request goes out without its tools and nothing says so. marion's
/// `spawn` (foreground) and `wait` block for a child's whole run, bounded by the child's own
/// `timeout_secs` (default 900), so the default would fail every delegation longer than a minute.
/// With the key set, a 45 s `initialize` and a 90 s call both completed, and a one-day value was
/// honoured (JS timers wrap to immediate past `i32::MAX` ms, which this stays far below). The run
/// itself is still bounded — by marion's own wall clock, not by this.
pub const MCP_TIMEOUT_MS: u64 = 86_400_000;

/// A `provider/model` pair, which is the only form `-m` accepts and the form the config `model`
/// key repeats. Split once so the provider block and the argv can never name different providers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRef {
    pub provider: String,
    pub model: String,
}

impl ModelRef {
    /// `None` when the string is not `provider/model`. There is **no `OPENCODE_MODEL` env var**
    /// (exhaustive `OPENCODE_*` scan of the binary in S13), so this string is the only channel.
    pub fn parse(s: &str) -> Option<Self> {
        let (provider, model) = s.split_once('/')?;
        if provider.is_empty() || model.is_empty() || model.contains('/') {
            return None;
        }
        Some(Self {
            provider: provider.to_string(),
            model: model.to_string(),
        })
    }

    /// The `provider/model` spelling, as argv and as the config `model` key.
    pub fn qualified(&self) -> String {
        format!("{}/{}", self.provider, self.model)
    }
}

/// The model a node asks opencode for — `run`'s `-m`, `acp`'s session model — or `None`, where it
/// asks for none and opencode runs on its configured default (s36 `model-omitted/`: `run` with no
/// `-m` sent the config's `model`).
///
/// The request, except that under [`Auth::Inherited`] **marion's own plumbing default names
/// nothing**: [`agent_type::OPENCODE_DEFAULT_MODEL`] is the provider block marion generates for its
/// canned endpoint, and a live node generates none (S13 measured `-m marion/default` there as
/// `Error: {"name":"UnknownError",…}`, exit 1). So a live node given only its type's default runs
/// on the operator's own default model — what a live claude or codex node does with no model.
pub fn requested_model(auth: Auth, model: Option<&str>) -> Option<&str> {
    model.filter(|m| !(auth == Auth::Inherited && *m == agent_type::OPENCODE_DEFAULT_MODEL))
}

/// `$XDG_CONFIG_HOME` — the only true config replacement (S13).
pub fn xdg_config_home(sandbox: &Path) -> PathBuf {
    sandbox.join(XDG_CONFIG_DIR)
}

/// Where [`config_json`] is written: the first entry of opencode's merge order.
pub fn config_path(sandbox: &Path) -> PathBuf {
    xdg_config_home(sandbox)
        .join("opencode")
        .join("opencode.json")
}

/// Everything the generated `opencode.json` needs that is not the MCP block.
#[derive(Debug, Clone)]
pub struct ConfigSpec {
    pub model: ModelRef,
    /// The provider base URL, in marion's canonical `…/v1` form — which is what
    /// `@ai-sdk/openai-compatible` wants **verbatim**: it appends `/chat/completions` (S13,
    /// confirmed on the wire). No `/v1` derivation here, unlike gemini and Claude Code.
    pub base_url: String,
    pub api_key: Option<marion_core::secret::Secret>,
    /// The header the provider reads [`Self::api_key`] from: `apiKey` for a Bearer key, a
    /// `headers` entry for `x-api-key`.
    pub key_header: marion_core::provider::KeyHeader,
    /// What the row's declaration adds to marion's grant in `permission`: nothing on 1.x,
    /// [`CODE_MODE_OFF`] on 2.x.
    pub permission: Permission,
}

/// The opencode config document, written under `$XDG_CONFIG_HOME/opencode/`.
///
/// The schema (`https://opencode.ai/config.json`, `$defs.McpLocalConfig`) sets
/// **`additionalProperties: false`**, so a wrong key name is a hard failure rather than a
/// quietly-ignored field. Three names that are easy to get wrong, all measured in S13:
/// `type` is required and its enum is `["local"]`; `command` is an **argv array**, not a string;
/// and the env block is spelled **`environment`** — `env` is *gemini's* spelling.
///
/// `@ai-sdk/openai-compatible` is **bundled in the binary**, so naming it in `npm` costs no fetch.
pub fn config_json(spec: &ConfigSpec, mcp: Option<&BridgeEnv>) -> Value {
    let qualified = spec.model.qualified();
    let mut options = json!({
        // camelCase, per the schema; `baseUrl` would be silently unused.
        "baseURL": spec.base_url,
        // A hang here is unbounded (see `SPEC`), so these are set even though marion's own
        // bounded run is what actually ends such a child.
        "timeout": PROVIDER_TIMEOUT_MS,
        "headerTimeout": PROVIDER_HEADER_TIMEOUT_MS,
    });
    match (&spec.api_key, spec.key_header) {
        (Some(k), marion_core::provider::KeyHeader::Bearer) => {
            options["apiKey"] = json!(k.expose())
        }
        (Some(k), marion_core::provider::KeyHeader::XApiKey) => {
            options["headers"] = json!({ "x-api-key": k.expose() });
        }
        (None, _) => {}
    }

    // Built through a `Map` rather than `json!` because both keys are values, not literals.
    let mut models = serde_json::Map::new();
    models.insert(
        spec.model.model.clone(),
        json!({ "name": spec.model.model, "tool_call": true }),
    );
    let mut providers = serde_json::Map::new();
    providers.insert(
        spec.model.provider.clone(),
        json!({
            "npm": "@ai-sdk/openai-compatible",
            "name": spec.model.provider,
            "options": options,
            "models": Value::Object(models),
        }),
    );

    let mut config = json!({
        "model": qualified,
        // The title-generation and summary model. Pinned to the same one so a node can never
        // reach a second provider marion did not configure.
        "small_model": qualified,
        "provider": Value::Object(providers),
    });

    if let Some(b) = mcp {
        config["mcp"] = json!({ MCP_ALIAS: mcp_block(b) });
        config[APPROVAL_KEY] = approval_block(spec.permission);
    }
    config
}

/// What §6.7's `allowed_tools` records for an opencode node: **marion compiled no tool constraint
/// at all, and the harness's own defaults were in force.**
///
/// Measured against [`config_json`] directly above, which is the entire document marion writes:
/// it carries `model`, `small_model`, `provider` and `mcp` and **nothing else**. No `tools` block,
/// no `permission` block, no `--agent` in the argv [`SPEC`] renders. That is also why an opencode
/// child declares `write`, `edit` and `bash` without marion asking — they are opencode's defaults,
/// not a grant marion made.
///
/// **Why not an empty list.** `[]` in this field reads as *"no tool was allowed"*, which is the
/// strongest possible understatement of a node that could run `bash` — and understating what a
/// child was permitted is precisely the failure §6.7's audit record exists to prevent. An absence
/// of constraint and an absence of permission are opposite facts, and `Vec<String>` spells them
/// the same way unless one of them is named.
///
/// **Why not an opencode-native spelling.** `agent:build` or `permission:allow` would look like
/// the other three harnesses' records and would assert that marion compiled a constraint it never
/// wrote — the accept-and-ignore shape one layer up, in the field that exists to catch it. This
/// says the true thing instead, and is greppable the day opencode grows a surface marion drives.
///
/// It is a claim about **this axis only**. An opencode child is still bounded by its worktree, its
/// wall clock, and §6.7's scope check; none of those are tool permissions.
pub const NO_COMPILED_TOOL_CONSTRAINT: &str = "harness-default:unconstrained";

/// The `mcp.<alias>` entry, which is identical on both routes: the declaration marion makes does
/// not change because it travelled by environment instead of by file.
///
/// The schema (`https://opencode.ai/config.json`, `$defs.McpLocalConfig`) sets
/// `additionalProperties: false`, so `env` instead of `environment`, or a `command` string instead
/// of an argv array, is a hard failure rather than an ignored field.
fn mcp_block(b: &BridgeEnv) -> Value {
    let mut command: Vec<String> = vec![b.bridge.to_string_lossy().into_owned()];
    command.extend(b.args.iter().cloned());
    json!({
        "type": "local",
        "command": command,
        "environment": b.env_json(),
        "enabled": true,
        "timeout": MCP_TIMEOUT_MS,
    })
}

/// The `permission` key that approves marion's own tools — `marion_*`, opencode's spelling of
/// them ([`SPEC`]'s `ServerUnderscoreTool`) — and nothing else ([`SPEC`]'s `approval`). Beside the
/// `mcp` block on every route that declares it, so a headless node's calls are not auto-rejected
/// by an operator's `"ask"`.
pub const APPROVAL_KEY: &str = "permission";

/// The variable opencode merges a `permission` object from, and the object a **read-only** node
/// carries in it ([`SPEC`]'s `read_only`). Both keys, because s38 measured `edit` alone leaving
/// `bash` able to write, and `write` is no permission key: the `write` tool falls under `edit`.
pub const PERMISSION_ENV: &str = "OPENCODE_PERMISSION";
pub const READ_ONLY_PERMISSION: &str = r#"{"edit":"deny","bash":"deny"}"#;

/// `permission` entries a row's declaration carries beside marion's own grant.
pub type Permission = &'static [(&'static str, &'static str)];

/// opencode 2.x's addition to the grant: **`execute` denied, which turns Code Mode off.**
///
/// 2.2.6 offers the model every MCP tool only inside Code Mode: one `execute` tool runs JavaScript
/// that calls `tools.marion.report(...)`, so the model never calls `marion_report`, and marion's
/// reader would see an `execute` call with code in it. Measured on 2.2.6 (a stub MCP server, the
/// canned provider): by default the request's tools are `edit, glob, grep, question, read, shell,
/// skill, subagent, webfetch, websearch, write, execute` and the stub's tool is not among them;
/// with `permission: {"execute": "deny"}` the stub's tool is offered directly as `stub_ping`,
/// 1.x's `<server>_<tool>` spelling, from the first request on. The binary's tool snapshot reads
/// the same: Code Mode is on exactly while `execute` is not denied. A live node loses Code Mode
/// for its own run; the operator's other sessions keep it.
pub const CODE_MODE_OFF: Permission = &[("execute", "deny")];

fn approval_block(extra: Permission) -> Value {
    let mut grant = serde_json::Map::new();
    grant.insert(
        ToolSpelling::ServerUnderscoreTool.spell("*"),
        json!("allow"),
    );
    for (key, verdict) in extra {
        grant.insert((*key).to_string(), json!(verdict));
    }
    Value::Object(grant)
}

/// The document [`CONFIG_CONTENT_ENV`] carries on a live node: **marion's MCP declaration and
/// the grant for its own tools, nothing else**.
///
/// No `provider` block and no `small_model`, and both omissions are deliberate rather than
/// minimalism. This text is *merged over* the operator's own config (S13), so a `provider` entry
/// would shadow the real provider the node is meant to authenticate against, and `small_model`
/// would repoint their title/summary model at it too — marion overriding the model an operator
/// chose, on a run whose whole premise is that the operator's own setup is in charge. `model` is
/// likewise absent: `-m` already carries it and takes precedence over config.
pub fn live_config_json(mcp: Option<&BridgeEnv>, permission: Permission) -> Value {
    let mut config = json!({});
    if let Some(b) = mcp {
        config["mcp"] = json!({ MCP_ALIAS: mcp_block(b) });
        config[APPROVAL_KEY] = approval_block(permission);
    }
    config
}

/// The document [`CONFIG_CONTENT_ENV`] carries on an **`opencode acp`** node, under both modes:
/// `experimental.mcp_timeout`, and nothing else.
///
/// Under ACP marion's server is declared in `session/new`, not in any `mcp.<name>` entry, so
/// `mcp_block`'s per-server `timeout` cannot reach it; opencode falls back to
/// `experimental.mcp_timeout` for such a server. s36 measured 1.18.32 abandoning a 75 s
/// `tools/call` at 60 s without it and completing it with it (`mcp-acp-call-*`). The ~30 s
/// `initialize` limit on a `session/new` server was **not** lifted by it. This is the one key
/// marion sets over an operator's own config that reaches their other MCP servers too — as the
/// fallback only, where they named no timeout of their own.
pub fn acp_session_document() -> String {
    json!({ "experimental": { "mcp_timeout": MCP_TIMEOUT_MS } }).to_string()
}

/// The provider-block id an opencode endpoint node's generated config uses.
const ENDPOINT_PROVIDER_BLOCK: &str = "marion";

/// opencode's `run` surface (§6.4, fixture `tests/fixtures/s13/`), for either of its rows: the
/// hooks below are the same on 1.x ([`SPEC`]) and 2.x ([`SPEC_V2`]), and which row a node runs is
/// the one thing the adapter carries.
#[derive(Debug, Clone, Copy)]
pub struct OpenCodeAdapter {
    harness: Harness,
    permission: Permission,
}

impl OpenCodeAdapter {
    /// opencode 1.x, [`SPEC`].
    pub const V1: Self = Self {
        harness: Harness::OpenCode,
        permission: &[],
    };
    /// opencode 2.x, [`SPEC_V2`].
    pub const V2: Self = Self {
        harness: Harness::OpenCodeV2,
        permission: CODE_MODE_OFF,
    };

    /// The `provider/model` pair, which both argv and the generated config name — parsed once so
    /// they cannot disagree — or, on a live node that names no model of its own, none: `-m` is
    /// left off and opencode runs on the operator's configured default, as it uses their login
    /// ([`requested_model`]). A canned or endpoint node always needs one, because the
    /// provider block marion generates names it.
    fn model_ref(&self, spec: &LaunchSpec) -> Result<Option<ModelRef>, HarnessError> {
        let Some(m) = requested_model(spec.auth, spec.model.as_deref()) else {
            return match spec.auth {
                Auth::Inherited => Ok(None),
                Auth::Canned | Auth::Endpoint => Err(HarnessError::MissingInput {
                    harness: self.harness,
                    what: "an explicit -m provider/model is mandatory: there is no \
                           OPENCODE_MODEL env var, so argv and the generated provider block are \
                           the only two channels",
                }),
            };
        };
        // A real endpoint is asked for its model verbatim — OpenRouter's ids carry a slash of their
        // own — under a provider block of marion's name, which merges with none of opencode's
        // built-in providers.
        if spec.auth == Auth::Endpoint {
            return Ok(Some(ModelRef {
                provider: ENDPOINT_PROVIDER_BLOCK.to_string(),
                model: m.to_string(),
            }));
        }
        ModelRef::parse(m)
            .map(Some)
            .ok_or(HarnessError::MissingInput {
                harness: self.harness,
                what: "the model must be in `provider/model` form, which is the only spelling `-m` \
                       accepts and the one the generated provider block has to repeat",
            })
    }
}

impl HarnessAdapter for OpenCodeAdapter {
    fn harness(&self) -> Harness {
        self.harness
    }

    /// The `provider/model` pair (refused where it is not one; none on a live node that names no
    /// model of its own — `Self::model_ref`), the session title, and the live route's inline
    /// document.
    ///
    /// **Under `Inherited` the declaration is compiled into the env, not written to a file.** S13:
    /// auth resolves through `$XDG_DATA_HOME` and config through `$XDG_CONFIG_HOME` — two
    /// variables — so marion cannot relocate the config without also having to relocate, and
    /// therefore hide, the login. `OPENCODE_CONFIG_CONTENT` is last in the merge order and merges
    /// *over* the operator's own config, which is exactly the wrong property for isolation and
    /// exactly the right one here.
    fn fields(
        &self,
        spec: &LaunchSpec,
        ctx: &SpawnCtx,
        _shape: spec::Shape,
    ) -> Result<spec::Fields, HarnessError> {
        // The trait's default `axes` runs the refusal owed to a `tools:` declaration; nothing in
        // the row reads the result — see `Self::tool_name` for why a declaration here compiles
        // nothing.
        let mut f = self.launch_fields(spec, ctx)?;
        f.model = self.model_ref(spec)?.map(|m| m.qualified());
        f.inline_config = match spec.auth {
            Auth::Canned | Auth::Endpoint => None,
            Auth::Inherited => (spec.mcp == McpDeclaration::Marion).then(|| {
                let bridge = declared_bridge(self, spec, ctx);
                serde_json::to_string(&live_config_json(Some(&bridge), self.permission))
                    .expect("a Value always serialises")
            }),
        };
        Ok(f)
    }

    /// `marion/<model>` back to `<model>`: `Self::model_ref` put the provider's id under marion's
    /// own block.
    fn endpoint_model(&self, compiled: &str) -> String {
        compiled
            .strip_prefix(ENDPOINT_PROVIDER_BLOCK)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(compiled)
            .to_string()
    }

    /// **No file at all under `Inherited`** — see [`HarnessAdapter::mcp_route`], which is what keeps
    /// that from reading as "this node got no bridge".
    fn config_files(
        &self,
        spec: &LaunchSpec,
        ctx: &SpawnCtx,
    ) -> Result<Vec<(PathBuf, String)>, HarnessError> {
        if spec.auth == Auth::Inherited {
            // And no `base_url` is demanded either: the refusal below exists because a *generated*
            // provider block pointing nowhere is an unbounded hang, and a live node generates none.
            return Ok(Vec::new());
        }
        let base_url = spec.base_url.as_deref().ok_or(HarnessError::MissingInput {
            harness: self.harness,
            what: "the provider block needs a baseURL; without one the child resolves no provider \
                   at all, and a provider that answers nothing is an unbounded hang (S13)",
        })?;
        let bridge = (spec.mcp == McpDeclaration::Marion).then(|| declared_bridge(self, spec, ctx));
        let json = config_json(
            &ConfigSpec {
                // Canned always resolves one: `model_ref` answers `None` only under `Inherited`,
                // which returned above.
                model: self.model_ref(spec)?.ok_or(HarnessError::MissingInput {
                    harness: self.harness,
                    what: "a canned node needs a provider/model for the generated provider block",
                })?,
                base_url: base_url.to_string(),
                api_key: spec.api_key.clone(),
                key_header: spec.extra.key_header.unwrap_or_default(),
                permission: self.permission,
            },
            bridge.as_ref(),
        );
        Ok(vec![(
            config_path(&spec.config_dir),
            serde_json::to_string_pretty(&json).expect("a Value always serialises"),
        )])
    }
}

/// This row's entry in [`crate::adapter::ROWS`].
pub const ROW: Row = Row {
    spec: &SPEC,
    serve: Serve::Code(|_| Ok(Box::new(OpenCodeAdapter::V1))),
};

/// opencode 2.x's entry in [`crate::adapter::ROWS`].
pub const ROW_V2: Row = Row {
    spec: &SPEC_V2,
    serve: Serve::Code(|_| Ok(Box::new(OpenCodeAdapter::V2))),
};

#[cfg(test)]
mod tests {
    use super::*;
    use marion_core::contract::AgentId;

    use crate::auth::Auth;
    use crate::invocation::Invocation;
    use crate::spec::{Fields, Shape, render};

    fn model() -> ModelRef {
        ModelRef::parse("canned/canned-1").unwrap()
    }

    /// A canned node as the adapter's fields hook shapes it: the `provider/model` pair parsed and
    /// re-qualified, the title from the node's id. The hook's refusals are pinned in
    /// `adapter::tests`; these tests pin **the row**.
    fn spec() -> Fields {
        Fields {
            cwd: "/tmp/wt".into(),
            config_dir: "/tmp/sb".into(),
            auth: Auth::Canned,
            prompt: "do the task".into(),
            model: Some(model().qualified()),
            title: Some("marion-019f-child".into()),
            ..Fields::default()
        }
    }

    /// The same node under `--live`: nothing relocated, the operator's own provider, and the MCP
    /// declaration inline.
    fn live_spec() -> Fields {
        Fields {
            auth: Auth::Inherited,
            model: Some("anthropic/claude-sonnet-4-5".into()),
            inline_config: Some(
                serde_json::to_string(&live_config_json(
                    Some(&BridgeEnv {
                        auth: Auth::Inherited,
                        base_url: None,
                        ..bridge()
                    }),
                    &[],
                ))
                .unwrap(),
            ),
            ..spec()
        }
    }

    fn compile_run(f: &Fields) -> Invocation {
        render(&SPEC, Shape::Headless, f).unwrap()
    }

    fn bridge() -> BridgeEnv {
        BridgeEnv {
            node_token_file: None,
            bridge: "/bin/marion-supervisor".into(),
            args: vec!["mcp".into()],
            repo: "/repo".into(),
            state: "/state".into(),
            base_url: Some("http://127.0.0.1:8099/v1".into()),
            auth: Auth::Canned,
            agent_id: AgentId("019f-child".into()),
            agent_type: "opencode".into(),
            depth: 1,
            node_token: None,
            ready_file: None,
        }
    }

    fn cfg() -> ConfigSpec {
        ConfigSpec {
            model: model(),
            base_url: "http://127.0.0.1:8099/v1".into(),
            api_key: Some("sk-fake".into()),
            key_header: Default::default(),
            permission: &[],
        }
    }

    #[test]
    fn run_is_pure_json_and_the_prompt_is_positional() {
        let inv = compile_run(&spec());
        assert_eq!(inv.program, "opencode");
        assert_eq!(inv.args[0], "run");
        assert!(inv.args.iter().any(|a| a == "--pure"));
        let f = inv.args.iter().position(|a| a == "--format").unwrap();
        assert_eq!(inv.args[f + 1], "json");
        assert_eq!(inv.args.last().unwrap(), "do the task");
    }

    /// Measured: 2 POSTs with `--title`, 3 without — the extra one is a title-generation call
    /// against `small_model` (`tests/fixtures/s13/`).
    #[test]
    fn a_title_is_passed_so_no_extra_model_call_is_made() {
        let inv = compile_run(&spec());
        let i = inv
            .args
            .iter()
            .position(|a| a == "--title")
            .expect("without it opencode makes a third POST to generate one");
        assert_eq!(inv.args[i + 1], "marion-019f-child");
    }

    #[test]
    fn the_model_is_the_provider_slash_model_form() {
        let inv = compile_run(&spec());
        let i = inv.args.iter().position(|a| a == "-m").unwrap();
        assert_eq!(inv.args[i + 1], "canned/canned-1");
        assert_eq!(ModelRef::parse("canned/canned-1"), Some(model()));
        for bad in ["canned", "/m", "p/", "a/b/c", ""] {
            assert!(ModelRef::parse(bad).is_none(), "{bad}");
        }
    }

    /// **The node is placed by `PWD` as well as by `cwd`, and one without the other is not
    /// placement at all.** Measured against 1.17.3 through `spawn`: with only `Invocation.cwd` set,
    /// the child's `bash` reported `pwd` and `git rev-parse --show-toplevel` as the directory
    /// *marion* was launched from, and a `write` of `src/…` landed in the operator's own
    /// repository. Everything downstream is then quietly wrong rather than loud — §6.7 derives
    /// `changed_paths` from a diff of the worktree, which such a child never touches, so the
    /// contract records an empty, unviolated, `scope_enforced: true` audit of a run that wrote
    /// outside every scope it was given.
    ///
    /// Asserted under **both** modes: this is where the node works, which is not part of the
    /// canned-mode isolation that live mode drops.
    #[test]
    fn the_node_is_placed_in_its_own_cwd_by_pwd_too_not_only_by_chdir() {
        for (label, inv) in [
            ("canned", compile_run(&spec())),
            ("live", compile_run(&live_spec())),
        ] {
            let pwd = inv
                .env
                .iter()
                .find(|(k, _)| k == "PWD")
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| {
                    panic!(
                        "{label}: PWD is unset, so the child re-enters whatever directory marion \
                         was launched from and edits it instead of its worktree. env: {:?}",
                        inv.env
                    )
                });
            assert_eq!(
                pwd,
                inv.cwd.to_string_lossy(),
                "{label}: PWD and cwd must name one directory; two answers to \"where am I\" is \
                 the same failure as having only the wrong one"
            );
        }
    }

    /// The cross-harness contamination sever, on a canned node. Without these two an opencode
    /// child reads `~/.claude/CLAUDE.md` and `~/.claude/skills/**/SKILL.md` — a *different*
    /// harness's user config — and no `XDG_*` var prevents it (`tests/fixtures/s13/`).
    #[test]
    fn the_claude_code_adoption_is_severed_on_a_canned_node() {
        let inv = compile_run(&spec());
        for k in [
            "OPENCODE_DISABLE_CLAUDE_CODE",
            "OPENCODE_DISABLE_EXTERNAL_SKILLS",
        ] {
            assert_eq!(
                inv.env
                    .iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.as_str()),
                Some("1"),
                "{k}: without it the child inherits another harness's user configuration"
            );
        }
    }

    /// `OPENCODE_CONFIG` and `OPENCODE_CONFIG_CONTENT` merge rather than replace, so isolation is
    /// all five variables or none of it.
    #[test]
    fn home_and_all_four_xdg_roots_are_relocated() {
        let inv = compile_run(&spec());
        let get = |k: &str| {
            inv.env
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| panic!("{k} must be set"))
        };
        assert_eq!(get("HOME"), "/tmp/sb");
        assert_eq!(get("XDG_CONFIG_HOME"), "/tmp/sb/config");
        assert_eq!(get("XDG_DATA_HOME"), "/tmp/sb/data");
        assert_eq!(get("XDG_CACHE_HOME"), "/tmp/sb/cache");
        assert_eq!(get("XDG_STATE_HOME"), "/tmp/sb/state");
        assert_eq!(get("OPENCODE_DB"), "/tmp/sb/opencode.db");
    }

    #[test]
    fn the_generated_config_sits_where_the_isolated_config_root_is_read_from() {
        let inv = compile_run(&spec());
        let (_, xdg) = inv
            .env
            .iter()
            .find(|(k, _)| k == "XDG_CONFIG_HOME")
            .unwrap();
        assert!(config_path(Path::new("/tmp/sb")).starts_with(xdg));
        assert_eq!(
            config_path(Path::new("/tmp/sb")),
            PathBuf::from("/tmp/sb/config/opencode/opencode.json")
        );
    }

    /// `additionalProperties: false`: `env` instead of `environment`, or a `command` string
    /// instead of an argv array, is a hard schema failure rather than an ignored field.
    #[test]
    fn the_mcp_block_uses_the_exact_key_names_the_schema_allows() {
        let v = config_json(&cfg(), Some(&bridge()));
        let m = &v["mcp"]["marion"];
        assert_eq!(m["type"], json!("local"), "required, enum is [\"local\"]");
        assert_eq!(
            m["command"],
            json!(["/bin/marion-supervisor", "mcp"]),
            "an ARGV ARRAY, never a string"
        );
        assert!(
            m["environment"].is_object(),
            "the key is `environment`; `env` is gemini's spelling and fails the schema"
        );
        assert!(m["env"].is_null());
        assert_eq!(m["enabled"], json!(true));
    }

    /// **marion's server is given a timeout that outlasts every blocking call marion makes.**
    /// s36 measured opencode 1.18.32 abandoning a `tools/call` at 60 s (`MCP error -32001: Request
    /// timed out`) — a foreground `spawn` or a `wait` blocks for the child's whole run — and
    /// sending its first request **without** the server's tools once `initialize` had taken ~30 s.
    /// The per-server `timeout` lifted both. Same block on every route: the canned document, the
    /// live inline document, and so the native injection.
    #[test]
    fn marions_server_outlasts_the_sixty_second_call_and_thirty_second_startup_defaults() {
        let live = live_config_json(Some(&bridge()), &[]);
        for (route, v) in [
            ("canned", config_json(&cfg(), Some(&bridge()))),
            ("live", live),
        ] {
            assert_eq!(
                v["mcp"]["marion"]["timeout"],
                json!(MCP_TIMEOUT_MS),
                "{route}: without it a spawn or wait longer than 60 s fails at opencode's side"
            );
        }
        assert!(
            MCP_TIMEOUT_MS >= 3600 * 1000 && MCP_TIMEOUT_MS < i32::MAX as u64,
            "long enough for a child's whole bound, short of the JS timer's wrap to immediate"
        );
    }

    /// **marion's own tools are approved by the declaration that names them**, as codex's
    /// `default_tools_approval_mode` and gemini's `trust` are: an operator whose config says
    /// `"ask"` would otherwise have every marion call of a headless node auto-rejected at exit 0
    /// (s36 `permission-run-ask/`), and s36 measured an inline `permission` allow merged over the
    /// config winning (`permission-run-ask-inline-allow/`). The grant names marion's tools by
    /// opencode's own spelling and nothing else.
    #[test]
    fn the_declaration_approves_marions_own_tools_and_nothing_else() {
        for (route, v) in [
            ("canned", config_json(&cfg(), Some(&bridge()))),
            ("live", live_config_json(Some(&bridge()), &[])),
        ] {
            assert_eq!(
                v["permission"],
                json!({ "marion_*": "allow" }),
                "{route}: without it an operator's `ask` refuses marion's verbs headless"
            );
        }
        assert!(
            config_json(&cfg(), None).get("permission").is_none(),
            "no bridge, nothing to approve"
        );
    }

    #[test]
    fn the_bridge_declaration_carries_the_nodes_identity() {
        let mut b = bridge();
        b.ready_file = Some("/state/x/mcp-ready".into());
        let v = config_json(&cfg(), Some(&b));
        let e = &v["mcp"]["marion"]["environment"];
        assert_eq!(e["MARION_AGENT_ID"], json!("019f-child"));
        assert_eq!(e["MARION_READY_FILE"], json!("/state/x/mcp-ready"));
        assert_eq!(e["MARION_REPO"], json!("/repo"));
        assert_eq!(e["MARION_BASE_URL"], json!("http://127.0.0.1:8099/v1"));
    }

    #[test]
    fn the_provider_block_names_the_bundled_openai_compatible_adapter() {
        let v = config_json(&cfg(), Some(&bridge()));
        let p = &v["provider"]["canned"];
        assert_eq!(
            p["npm"],
            json!("@ai-sdk/openai-compatible"),
            "bundled: no fetch"
        );
        // camelCase, and the `/v1` is kept: the SDK appends `/chat/completions` to it.
        assert_eq!(p["options"]["baseURL"], json!("http://127.0.0.1:8099/v1"));
        assert_eq!(p["options"]["apiKey"], json!("sk-fake"));
        assert_eq!(p["models"]["canned-1"]["tool_call"], json!(true));
        assert_eq!(v["model"], json!("canned/canned-1"));
        assert_eq!(
            v["small_model"], v["model"],
            "the title/summary model must not be a second provider"
        );
    }

    /// A hang the harness never resolves is what these bound *first*; marion's bounded run is what
    /// actually ends the child (S13: 500 retrying at 90 s, connection-refused hung at 180 s).
    #[test]
    fn the_provider_carries_the_timeouts_that_are_the_first_line_of_defence() {
        let v = config_json(&cfg(), Some(&bridge()));
        let o = &v["provider"]["canned"]["options"];
        assert_eq!(o["timeout"], json!(PROVIDER_TIMEOUT_MS));
        assert_eq!(o["headerTimeout"], json!(PROVIDER_HEADER_TIMEOUT_MS));
    }

    #[test]
    fn a_config_without_an_mcp_server_still_configures_the_provider() {
        let v = config_json(&cfg(), None);
        assert!(v["mcp"].is_null());
        assert_eq!(v["model"], json!("canned/canned-1"));
    }

    /// **Live mode stops relocating, and stops there.** The five relocations are exactly what hides
    /// the operator's login — `auth.json` lives under `$XDG_DATA_HOME`, and `HOME` drives the rest
    /// — so all five go, asserted by name.
    #[test]
    fn a_live_opencode_node_relocates_neither_home_nor_any_xdg_root() {
        let inv = compile_run(&live_spec());
        for k in [
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            assert!(
                !inv.env.iter().any(|(n, _)| n == k),
                "{k} must be absent under --live: opencode reads auth.json out of $XDG_DATA_HOME \
                 and the rest out of $HOME, so relocating any of them hides the login. env: {:?}",
                inv.env
            );
        }
        let strip_model_and_pure = |inv: &Invocation| -> Vec<String> {
            let m = inv.args.iter().position(|a| a == "-m").unwrap();
            let mut args = inv.args.clone();
            args.remove(m + 1);
            args.retain(|a| a != "--pure");
            args
        };
        assert_eq!(
            strip_model_and_pure(&inv),
            strip_model_and_pure(&compile_run(&spec())),
            "live differs from canned in env, in `--pure`, and in whose provider the model names"
        );
    }

    /// **A resumed opencode node can find its own session**, because the session store is a file
    /// under the node's own directory rather than `:memory:`. S31 (`tests/fixtures/
    /// s31-turn-delivery/p0b/opencode/`): with `OPENCODE_DB=:memory:` a second `run --session <id>`
    /// exits 1 `Session not found` — the store died with the first process — and with
    /// `OPENCODE_DB=<agent dir>/node.db` the second life carries the first life's history. Under
    /// both modes: the store is the node's, never the operator's `~/.local/share/opencode`, and a
    /// live node resumes exactly as a canned one does.
    #[test]
    fn the_session_store_is_a_file_under_the_nodes_own_dir_so_a_resume_finds_it() {
        for (mode, f) in [("canned", spec()), ("live", live_spec())] {
            let inv = compile_run(&f);
            let db = inv
                .env
                .iter()
                .find(|(k, _)| k == "OPENCODE_DB")
                .map(|(_, v)| v.clone());
            assert_eq!(
                db.as_deref(),
                Some("/tmp/sb/opencode.db"),
                "{mode}: the store must outlive the process that made the session"
            );
        }
        let resumed = compile_run(&Fields {
            resume: Some("ses_prev".into()),
            ..live_spec()
        });
        assert!(
            resumed
                .args
                .windows(2)
                .any(|w| w == ["--session", "ses_prev"])
        );
    }

    /// **A resume continues the same session, so a stream naming another one is a fresh run.** S31
    /// (`p0b/opencode/db1.jsonl`, `db2.jsonl`): the second `run --session <id>` printed the first
    /// run's `sessionID` on every frame. So the row states `resumes_in_place`, and a resumed run
    /// whose stream names a different session is refused as the fresh run it is.
    #[test]
    fn a_resumed_run_names_the_session_it_resumed_and_any_other_is_refused() {
        let resumed = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/s31-turn-delivery/p0b/opencode/db2.jsonl"
        ));
        let first = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/s31-turn-delivery/p0b/opencode/db1.jsonl"
        ));
        let id = crate::json_frames(first)
            .iter()
            .find_map(|f| crate::grammar::session_id(&STREAM, f))
            .expect("the first run named its session");
        assert_eq!(crate::grammar::resume_refusal(&STREAM, resumed, &id), None);
        assert!(
            crate::grammar::resume_refusal(&STREAM, resumed, "ses_someotherid0000000000000")
                .is_some(),
            "a resume that came back under another session is refused"
        );
    }

    /// The hygiene set is **kept** live, and the contamination severs are not: a node on the
    /// operator's own login reads `~/.claude/CLAUDE.md` and `~/.claude/skills/**` as their own
    /// `opencode` does (`tests/fixtures/s13/`).
    #[test]
    fn a_live_node_keeps_the_hygiene_and_the_operators_claude_code_adoption() {
        let inv = compile_run(&live_spec());
        for k in [
            "OPENCODE_DISABLE_CLAUDE_CODE",
            "OPENCODE_DISABLE_EXTERNAL_SKILLS",
        ] {
            assert!(
                !inv.env.iter().any(|(n, _)| n == k),
                "{k}: a live node reads what the operator's opencode reads"
            );
        }
        for (k, v) in [
            ("OPENCODE_DISABLE_MODELS_FETCH", "1"),
            ("OPENCODE_DISABLE_LSP_DOWNLOAD", "1"),
            ("OPENCODE_DISABLE_AUTOUPDATE", "1"),
            ("OPENCODE_DISABLE_SHARE", "1"),
            ("OPENCODE_DB", "/tmp/sb/opencode.db"),
        ] {
            assert_eq!(
                inv.env
                    .iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.as_str()),
                Some(v),
                "{k}: hygiene, never isolation — it survives live mode"
            );
        }
    }

    /// The live route: the declaration is in the environment, whole and parseable, and it is the
    /// same declaration the file route writes.
    #[test]
    fn the_live_mcp_declaration_reaches_the_child_through_the_config_content_env_var() {
        let inv = compile_run(&live_spec());
        let (_, content) = inv
            .env
            .iter()
            .find(|(k, _)| k == CONFIG_CONTENT_ENV)
            .expect("a live node's ONLY bridge route");
        let v: Value = serde_json::from_str(content).expect("inline JSONC must parse as JSON");
        assert_eq!(v["mcp"]["marion"]["type"], json!("local"));
        assert_eq!(
            v["mcp"]["marion"]["command"],
            json!(["/bin/marion-supervisor", "mcp"])
        );
        assert_eq!(
            v["mcp"]["marion"]["environment"]["MARION_AGENT_ID"],
            json!("019f-child")
        );
        // The same block the file route writes for the same node: only the mode and the endpoint
        // differ, because a live node has neither marion's endpoint nor its auth to declare.
        let live_bridge = BridgeEnv {
            auth: Auth::Inherited,
            base_url: None,
            ..bridge()
        };
        assert_eq!(
            v["mcp"]["marion"],
            config_json(&cfg(), Some(&live_bridge))["mcp"]["marion"],
            "the declaration does not change because it travelled by env instead of by file"
        );
    }

    /// **Neither `provider` nor `small_model`, and that is the point of the route.** The inline text
    /// *merges over* the operator's own config (S13), so either key would shadow the real provider
    /// a live node is meant to authenticate against.
    #[test]
    fn the_live_config_shadows_none_of_the_operators_own_provider_settings() {
        let v = live_config_json(Some(&bridge()), &[]);
        for shadowing in ["provider", "small_model", "model"] {
            assert!(
                v.get(shadowing).is_none(),
                "{shadowing} would merge over the operator's own config and override it"
            );
        }
        assert_eq!(
            v.as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["mcp", "permission"],
            "marion's bridge and the grant for its own tools, nothing else"
        );
        assert!(live_config_json(None, &[]).as_object().unwrap().is_empty());
    }

    /// **A provider reading `x-api-key` gets its key there**, in the block's `headers`, and no
    /// `apiKey` — which `@ai-sdk/openai-compatible` would send as a second, Bearer, credential.
    #[test]
    fn an_x_api_key_provider_gets_the_key_in_a_header_and_no_bearer() {
        let mut c = cfg();
        c.key_header = marion_core::provider::KeyHeader::XApiKey;
        let v = config_json(&c, None);
        let o = &v["provider"]["canned"]["options"];
        assert_eq!(o["headers"]["x-api-key"], json!("sk-fake"));
        assert!(o["apiKey"].is_null(), "{o}");
        assert!(config_json(&cfg(), None)["provider"]["canned"]["options"]["headers"].is_null());
    }

    #[test]
    fn an_absent_api_key_omits_the_field_rather_than_writing_an_empty_one() {
        let mut c = cfg();
        c.api_key = None;
        let v = config_json(&c, None);
        assert!(v["provider"]["canned"]["options"]["apiKey"].is_null());
    }

    /// The key is written into `opencode.json` verbatim, and never into a debug print.
    #[test]
    fn the_provider_key_reaches_the_config_but_never_a_debug_print() {
        let mut c = cfg();
        c.api_key = Some("sk-SENTINEL-opencode-0d3c".into());
        let printed = format!("{c:?} {c:#?}");
        assert!(!printed.contains("SENTINEL"), "{printed}");
        assert_eq!(
            config_json(&c, None)["provider"]["canned"]["options"]["apiKey"],
            "sk-SENTINEL-opencode-0d3c"
        );
    }

    /// **A node whose first request was still in flight is found by its title.** s36 `held-first/`:
    /// `opencode run` prints no frame, so no `sessionID`, until its first response streams — but
    /// `opencode session list --format json` already lists the session under the `--title` marion
    /// gave it, with the directory it was created in (`session-list.json`, captured from a child
    /// parked on its first request). Only the node's own title matches, and only once.
    #[test]
    fn a_node_that_named_no_session_is_found_by_its_title_in_the_listing() {
        let listing = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/s36-opencode-parity/held-first/session-list.json"
        ));
        let lookup = STREAM
            .session
            .as_ref()
            .and_then(|s| s.by_title.as_ref())
            .expect("opencode lists its sessions by title");
        let node = marion_core::contract::AgentId("01a0e606-d02c-7137-907c-88b585393b49".into());
        let found = crate::grammar::session_by_title(
            lookup,
            listing,
            &crate::grammar::session_title(&node),
        )
        .expect("the node's session is listed under its title");
        assert_eq!(found.id, "ses_s36fake0000000000000000003");
        assert_eq!(
            found.directory.as_deref(),
            Some(std::path::Path::new(
                "<SCRATCH>/state/4833d4c337dd/agents/01a0e606-d02c-7137-907c-88b585393b49/worktree"
            ))
        );
        let other = marion_core::contract::AgentId("01a0e606-0000-0000-0000-000000000000".into());
        assert_eq!(
            crate::grammar::session_by_title(
                lookup,
                listing,
                &crate::grammar::session_title(&other)
            ),
            None,
            "another node's title names nothing"
        );
        let twice: Vec<serde_json::Value> = [listing, listing]
            .iter()
            .flat_map(|l| serde_json::from_str::<Vec<serde_json::Value>>(l).unwrap())
            .collect();
        assert_eq!(
            crate::grammar::session_by_title(
                lookup,
                &serde_json::to_string(&twice).unwrap(),
                &crate::grammar::session_title(&node)
            ),
            None,
            "two sessions wearing one title are no answer"
        );
        for not_a_listing in ["", "[]", "{}", "not json"] {
            assert_eq!(
                crate::grammar::session_by_title(
                    lookup,
                    not_a_listing,
                    &crate::grammar::session_title(&node)
                ),
                None,
                "{not_a_listing:?}"
            );
        }
    }

    /// **A retried 429 or 500 reaches stderr, where the classifier reads it.** opencode 1.18.33
    /// retries both with nothing on stdout and exit code none, for as long as its backoff runs; only
    /// its log names them, each retry as `level=ERROR message="stream error" … error.error=
    /// "AI_APICallError: rate limit exceeded"` (measured 2026-09-30 in a conformance node's
    /// `$XDG_DATA_HOME/opencode/log`, and on the ACP agent alike). Both headless launches — `run`
    /// and the ACP agent — ask for that log on stderr, at ERROR only.
    #[test]
    fn a_retried_limit_or_outage_reaches_stderr_where_it_is_classified() {
        use crate::auth::Billing;
        use marion_core::contract::FailureCause;
        let run = compile_run(&spec()).args.join(" ");
        assert!(run.contains("--print-logs --log-level ERROR"), "{run}");
        let acp = crate::acp::agent("opencode").unwrap().argv.join(" ");
        assert!(acp.contains("--print-logs --log-level ERROR"), "{acp}");

        let logged = |words: &str| {
            format!(
                "timestamp=2026-09-30T22:38:57.446Z level=ERROR run=69ed76f2 message=\"stream \
                 error\" providerID=marion modelID=default small=false agent=build mode=primary \
                 error.error=\"AI_APICallError: {words}\"\n"
            )
        };
        for adapter in [
            crate::adapter::adapter_for(Harness::OpenCode).unwrap(),
            crate::adapter::adapter_for_type(Harness::Acp, Some("opencode")).unwrap(),
        ] {
            let cause = |words: &str| adapter.failure_cause(&logged(words), "", Billing::ApiKey);
            assert!(
                matches!(
                    cause("rate limit exceeded"),
                    Some(FailureCause::RateLimit { .. })
                ),
                "{:?}",
                cause("rate limit exceeded")
            );
            assert!(
                matches!(
                    cause("internal server error"),
                    Some(FailureCause::Outage { .. })
                ),
                "{:?}",
                cause("internal server error")
            );
        }
    }

    // --- opencode 2.x ([`SPEC_V2`]) --------------------------------------------------------------

    fn compile_v2(f: &Fields) -> Invocation {
        render(&SPEC_V2, Shape::Headless, f).unwrap()
    }

    fn env_of<'a>(inv: &'a Invocation, key: &str) -> Option<&'a str> {
        inv.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// **Every 2.x launch is `--standalone`, canned and live alike**: without it a node whose
    /// config root is the operator's attaches to their background service, which wrote the node's
    /// session into the service's database and ignored the node's `OPENCODE_DB` (2.2.6). And none
    /// carries 1.x's spellings, which 2.2.6 refuses: `--pure`, an uppercase `--log-level`.
    #[test]
    fn a_2x_node_runs_its_own_server_and_carries_no_1x_flag() {
        for (label, inv) in [
            ("canned", compile_v2(&spec())),
            ("live", compile_v2(&live_spec())),
        ] {
            assert_eq!(inv.args[0], "run", "{label}");
            assert!(
                inv.args.iter().any(|a| a == "--standalone"),
                "{label}: {:?}",
                inv.args
            );
            assert!(!inv.args.iter().any(|a| a == "--pure"), "{label}");
            assert!(!inv.args.iter().any(|a| a == "--log-level"), "{label}");
            assert_eq!(env_of(&inv, "OPENCODE_LOG_LEVEL"), Some("ERROR"), "{label}");
            assert_eq!(inv.args.last().unwrap(), "do the task", "{label}");
        }
    }

    /// **A canned 2.x node keeps a session store of its own; a live one uses the operator's**,
    /// because 2.2.6 keeps provider logins in that database: a fresh `OPENCODE_DB` listed only the
    /// free `opencode/*` models and a live `google/…` child failed with "Model unavailable".
    #[test]
    fn a_live_2x_node_reads_the_operators_database_and_a_canned_one_its_own() {
        assert_eq!(
            env_of(&compile_v2(&spec()), "OPENCODE_DB"),
            Some("/tmp/sb/opencode.db")
        );
        assert_eq!(env_of(&compile_v2(&live_spec()), "OPENCODE_DB"), None);
        // 1.x reads its logins from `auth.json`, so its live node keeps its own store.
        let v1 = render(&SPEC, Shape::Headless, &live_spec()).unwrap();
        assert_eq!(env_of(&v1, "OPENCODE_DB"), Some("/tmp/sb/opencode.db"));
    }

    /// **The 2.x row sets no variable 2.2.6 does not read**, and keeps the isolation it does read.
    #[test]
    fn a_2x_node_sets_only_variables_the_binary_reads() {
        let inv = compile_v2(&spec());
        for gone in [
            "OPENCODE_DISABLE_EXTERNAL_SKILLS",
            "OPENCODE_DISABLE_LSP_DOWNLOAD",
            "OPENCODE_DISABLE_SHARE",
            "OPENCODE_PERMISSION",
        ] {
            assert_eq!(
                env_of(&inv, gone),
                None,
                "{gone} is not in the 2.2.6 binary"
            );
        }
        for (key, want) in [
            ("OPENCODE_DISABLE_CLAUDE_CODE", "1"),
            ("OPENCODE_DISABLE_PROJECT_CONFIG", "1"),
            ("OPENCODE_DISABLE_MODELS_FETCH", "1"),
            ("XDG_CONFIG_HOME", "/tmp/sb/config"),
        ] {
            assert_eq!(env_of(&inv, key), Some(want), "{key}");
        }
    }

    /// **marion's tools are offered directly on 2.x**: the grant denies `execute`, which turns
    /// Code Mode off, on the canned document and the live inline one; 1.x's grant is unchanged.
    #[test]
    fn the_2x_declaration_turns_code_mode_off_and_the_1x_one_does_not() {
        let canned = |permission| {
            config_json(
                &ConfigSpec {
                    permission,
                    ..cfg()
                },
                Some(&bridge()),
            )
        };
        assert_eq!(
            canned(CODE_MODE_OFF)[APPROVAL_KEY],
            json!({"marion_*": "allow", "execute": "deny"})
        );
        assert_eq!(canned(&[])[APPROVAL_KEY], json!({"marion_*": "allow"}));
        let live: Value = serde_json::from_str(&live_config_document_v2(&bridge())).unwrap();
        assert_eq!(live[APPROVAL_KEY]["execute"], "deny");
        let live_v1: Value = serde_json::from_str(&live_config_document(&bridge())).unwrap();
        assert!(live_v1[APPROVAL_KEY].get("execute").is_none());
        let unbridged = config_json(
            &ConfigSpec {
                permission: CODE_MODE_OFF,
                ..cfg()
            },
            None,
        );
        assert!(unbridged.get(APPROVAL_KEY).is_none(), "no bridge, no grant");
    }

    /// The listing that finds a node's session by title runs a private server too.
    #[test]
    fn the_2x_session_listing_stays_off_the_background_service() {
        let lookup = STREAM_V2
            .session
            .as_ref()
            .unwrap()
            .by_title
            .as_ref()
            .unwrap();
        assert!(lookup.argv.contains(&"--standalone"), "{:?}", lookup.argv);
        assert!(!lookup.argv.contains(&"--pure"), "{:?}", lookup.argv);
    }

    /// **2.x reports a provider error on stdout**: the 401 `error` frame that ends the run, and a
    /// `retry` frame per attempt at a 429 or 500 — the frames 2.2.6 wrote against the canned
    /// provider's faults.
    #[test]
    fn a_2x_provider_error_is_classified_from_its_frames() {
        use crate::auth::Billing;
        use marion_core::contract::FailureCause;
        let adapter = crate::adapter::adapter_for(Harness::OpenCodeV2).unwrap();
        let frame = |kind: &str, ty: &str, status: u16, words: &str| {
            json!({"type": kind, "sessionID": "ses_x", "error": {"type": ty, "message": words,
                "status": status, "response": {"body": "{}"}}})
            .to_string()
        };
        let cause = |stdout: String| adapter.failure_cause("", &stdout, Billing::ApiKey);
        assert!(matches!(
            cause(frame(
                "error",
                "provider.auth",
                401,
                "Incorrect API key provided."
            )),
            Some(FailureCause::Auth { .. })
        ));
        assert!(matches!(
            cause(frame(
                "retry",
                "provider.rate-limit",
                429,
                "rate limit exceeded"
            )),
            Some(FailureCause::RateLimit { .. })
        ));
        assert!(matches!(
            cause(frame(
                "retry",
                "provider.internal",
                500,
                "internal server error"
            )),
            Some(FailureCause::Outage { .. })
        ));
        assert_eq!(
            adapter
                .stream_failure(&frame("error", "provider.auth", 401, "Incorrect API key."))
                .as_deref(),
            Some("Incorrect API key.")
        );
    }
}

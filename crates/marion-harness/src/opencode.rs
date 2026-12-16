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
    Constraint, Deliveries, Env, Field, HarnessSpec, HeadlessLane, LiveDeclaration, McpRoute,
    McpRoutes, ModelForm, Push, ReadOnly, Readiness, Remembers, Resume, Spelling, Surfaces,
    TokenCarrier, TokenCarriers, ToolSpelling, TurnDelivery, UpdatePolicy, Val, When, WireRecipe,
};

/// [`live_config_json`] as the one-line value `OPENCODE_CONFIG_CONTENT` carries: the live
/// declaration's body, and what `OpenCodeAdapter::fields` places in `Fields::inline_config`.
pub fn live_config_document(b: &BridgeEnv) -> String {
    serde_json::to_string(&live_config_json(Some(b), false)).expect("a Value always serialises")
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

/// **2.x only: a private server, never the operator's background service.** 2.x's `run` attaches
/// to a running `opencode serve --service` wherever its registration
/// (`$XDG_STATE_HOME/opencode/service.json`) names one, and the server, not this process, reads
/// the config, `OPENCODE_CONFIG_CONTENT` and every variable [`SPEC`] sets: on the operator's own
/// state a node ran inside their service with none of marion's tools ("NO MARION TOOLS", e2e
/// 2026-11-16 on 2.2.6). `--standalone` spawns `opencode serve --stdio --port 0` as this process's
/// child, its environment extended from this one (2.2.6 `cli.standalone.endpoint`). 1.x has no
/// service, and its strict parser refuses the flag as an unknown argument (1.19.5), hence the
/// floor. Every opencode command marion runs on a node's behalf carries it: the launch and the
/// session listing.
const STANDALONE: Arg = Arg::FromRelease("--standalone", (2, 0, 0));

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
    verified: &["1.17.3", "1.18.29", "1.18.30", "1.18.32", "1.18.33"],
    argv: &[
        Arg::Lit("run"),
        STANDALONE,
        // `-s, --session  session id to continue` (1.17.3 `run --help`; 2.2.6 alike).
        Arg::Resume,
        Arg::Lit("--format"),
        Arg::Lit("json"),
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
        // node on the operator's own login loads them as their `opencode` does. 2.x reads this
        // one too (2.2.6: `claude: !(b(OPENCODE_DISABLE_CLAUDE_CODE) || …)`).
        Env {
            key: "OPENCODE_DISABLE_CLAUDE_CODE",
            val: Val::Lit("1"),
            when: When::Overlay,
        },
        // `~/.agents/skills/**` and the like on 1.x. **2.x reads no such variable** (absent from
        // 2.2.6's strings); there the skill roots are `$HOME/.claude` (the variable above) and
        // `$HOME/.agents`, which the relocated `HOME` already makes the scratch home's. So a
        // canned 2.x node still loads no operator skill, by the relocation rather than this.
        Env {
            key: "OPENCODE_DISABLE_EXTERNAL_SKILLS",
            val: Val::Lit("1"),
            when: When::Overlay,
        },
        // Skips loading external plugins: what 1.x's `--pure` sets (1.19.5's middleware, verbatim:
        // `if(e.pure)process.env.OPENCODE_PURE="1"`), spelled as the variable because 2.x's parser
        // refuses `--pure` as an unrecognized flag (2.2.6) and reads no such variable: its plugins
        // come from the config this overlay relocates. It does *not* gate the forkDetach'ed
        // `@opencode-ai/plugin` npm install or the ripgrep auto-download (S13); those are bounded
        // by the throwaway HOME above. **Canned only**: the plugins it skips are the operator's
        // own list, and an auth plugin is how some of them log in (1.18.32: `Q.pure ? [] :
        // plugin_origins`, the internal plugins loaded either way).
        Env {
            key: "OPENCODE_PURE",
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
        // A 429 or 500 is retried with nothing on stdout; only opencode's log names each retry
        // (`message="stream error" … error.error="AI_APICallError: rate limit exceeded"`, 1.18.33,
        // 2026-09-30). At ERROR, on stderr, it is what the failure classifier reads. The variables
        // rather than `--print-logs --log-level ERROR`: 1.x's flags only set them (1.19.5
        // middleware), both majors' loggers read them (`OPENCODE_LOG_LEVEL?.toUpperCase()`,
        // `OPENCODE_PRINT_LOGS==="1"`), and 2.x refuses the upper-case flag value 1.x requires
        // (`Invalid value for flag --log-level: "ERROR"`, 2.2.6). On 2.x the variable is also what
        // hands the standalone server's stderr through (`stderr: OPENCODE_PRINT_LOGS==="1" ?
        // "inherit" : "ignore"`), and the server is where a provider retry is logged.
        Env {
            key: "OPENCODE_PRINT_LOGS",
            val: Val::Lit("1"),
            when: When::Always,
        },
        Env {
            key: "OPENCODE_LOG_LEVEL",
            val: Val::Lit("ERROR"),
            when: When::Always,
        },
        Env {
            key: "OPENCODE_DISABLE_MODELS_FETCH",
            val: Val::Lit("1"),
            when: When::Always,
        },
        // 1.x only: **2.x reads neither variable** (absent from 2.2.6's strings). 2.x has nothing
        // for the first to stop: it bundles no language-server installer (no `gopls`, `elixir-ls`
        // recipe in 2.2.6), its servers being ones a config or plugin names. Sharing in 2.x is
        // the config's `share`, which every document marion declares through sets to `disabled`
        // ([`SHARE_KEY`]).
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
    read_granted_by: &[],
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
    // `printf > file` land, and `write` is not a permission key at all. **In the config's
    // `permission` block, not `OPENCODE_PERMISSION`**: 2.x reads no such variable, and a 2.2.6
    // node carrying it wrote its file (s38 `opencode-2.2.6/write-envperm`). The block is read by
    // both majors, on every route marion declares through ([`READ_ONLY_PERMISSION`]).
    read_only: ReadOnly::DeclarationKey {
        key: APPROVAL_KEY,
        value: READ_ONLY_PERMISSION,
        note: "s38 on 1.18.32 and 1.19.5, and 2.2.6: `permission: {\"edit\":\"deny\",\"bash\":\"deny\"\
               ,…}` in the config file or OPENCODE_CONFIG_CONTENT takes `write`, `edit` and the \
               shell out of `tools[]` (a subagent's too); a scripted write or shell redirect is \
               refused, no file, also over an operator's `\"*\":\"allow\"`. \
               `{\"write\":\"deny\"}` and `{\"edit\":\"deny\"}` alone both let a file land (1.18.32)",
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
    // The prompt rides argv, so marion has no first turn to withhold. **1.x waits for marion's
    // server; 2.x waits two seconds at most**: its `MCP.awaitStartup` waits for a pending server
    // only until `attempt.started + 2000` ms, a constant no config key, flag or variable moves
    // (2.2.6 `By=2000`, 2.3.0 `D_=2000`), and the first request then goes out without the
    // server's tools. Conformance P-tools on 2.2.6 and 2.3.0 (2026-11-16): with the bridge 4 s
    // slow the first request came 2.4 s after the spawn with no `marion_report`, where 1.19.3
    // waited. The `acp` subcommand does not share it: `session/new` attaches its servers before it
    // answers (P-tools PASS on both releases).
    readiness: Readiness::Ungated,
    // **So a headless 2.x node is driven through `opencode acp`**, the refinement row running this
    // same binary (its release, update switch, boot and env are this row's): there the bridge is
    // attached before the first prompt can go out, which `run`'s two-second wait cannot promise
    // (above). `marion run opencode` keeps its name; 1.x keeps `run`, which waits.
    headless_lane: HeadlessLane::AcpFrom {
        agent: "opencode",
        floor: (2, 0, 0),
        note: "conformance 2026-11-16 on 2.2.6 and 2.3.0: `opencode run` fails P-tools (a 4 s \
               bridge missed the first request) while `opencode acp` passes every must-pass probe",
    },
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
        // 1.x's `{name, data: {message}}`, then 2.x's `{message, status, type}` (2.2.6).
        words: &["/error/data/message", "/error/name", "/error/message"],
        fallback: "the child's stream carried an error frame",
    }],
    // S37 (`opencode-1.18.32/p-errors-401.jsonl`): the `error` frame carries the provider's
    // status at `error.data.statusCode`. A 429 or 500 is retried with nothing on stdout.
    //
    // 2.x (conformance P-errors on 2.2.6) reshaped it: the `error` frame is `{"error": {"message",
    // "status": 401, "type": "provider.auth"}}`, and **each retry of a 429 or 500 is a `retry`
    // frame on stdout** carrying the same object (`"status": 429, "type":
    // "provider.rate-limit"`), where 1.x logged it only. One rule reads both frame types by the
    // object they share; 1.x's frames carry no `error.status`.
    errors: &[
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "error")],
                each: None,
                unit: &[],
            },
            status: Some("/error/data/statusCode"),
            kind: None,
            attempt: None,
            words: &["/error/data/message", "/error/name"],
        },
        ErrorRule {
            at: Where {
                frame: &[Cond::Has("/error/status")],
                each: None,
                unit: &[],
            },
            status: Some("/error/status"),
            kind: Some("/error/type"),
            // A `retry` frame's own count; an `error` frame has none, and is the run's failure.
            attempt: Some("/attempt"),
            words: &["/error/message"],
        },
    ],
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
        // it runs from the project's tree, under the row's env: a canned listing loads none of the
        // operator's plugins (`OPENCODE_PURE`). On 2.x the listing would attach to the operator's
        // background service like `run` ([`STANDALONE`]): `--standalone` is a global flag there
        // (2.2.6 `session list --help`: `Run with a private server instead of the background
        // service`), so the listing reads the node's own store, not the service's.
        by_title: Some(TitleLookup {
            argv: &[
                STANDALONE,
                Arg::Lit("session"),
                Arg::Lit("list"),
                Arg::Lit("--format"),
                Arg::Lit("json"),
            ],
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
    /// A read-only node's: the document carries [`READ_ONLY_PERMISSION`].
    pub read_only: bool,
    /// The `permission` keys the node's declared `tools` leave out ([`TOOL_GATE`]), denied beside
    /// the read-only switch. Empty on `opencode run`, which compiles no tool constraint.
    pub denied: Vec<&'static str>,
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
        SHARE_KEY: SHARE_OFF,
    });

    if let Some(b) = mcp {
        config["mcp"] = json!({ MCP_ALIAS: mcp_block(b) });
    }
    if let Some(p) = permission_block(mcp.is_some(), spec.read_only, &spec.denied) {
        config[APPROVAL_KEY] = p;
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
/// them ([`SPEC`]'s `ServerUnderscoreTool`) — and no other tool ([`SPEC`]'s `approval`), and
/// denies 2.x's Code Mode tool so marion's reach the model at all ([`CODE_MODE_TOOL`]). Beside the
/// `mcp` block on every route that declares it, so a headless node's calls are not auto-rejected
/// by an operator's `"ask"`.
pub const APPROVAL_KEY: &str = "permission";

/// The object a **read-only** node carries in its config's `permission` block ([`SPEC`]'s
/// `read_only`), on every route: the canned document, the live inline one.
///
/// - `edit` and `bash`, because s38 measured `edit` alone leaving `bash` able to write on 1.x, and
///   `write` is no permission key: the `write` tool falls under `edit` on both majors. 2.x names
///   its shell tool `shell` and reads the `bash` key for it (2.2.6: a scripted `shell` redirect
///   refused, the tool gone from `tools[]`).
/// - `execute`, 2.x's Code Mode ([`CODE_MODE_TOOL`]): model-written code calling tools a read-only
///   node has no use for.
/// - `opencode_*`, 2.x's own tools that Code Mode otherwise hides, offered directly once `execute`
///   is denied, of which `opencode_worktree_create` adds a worktree to the repository and carries
///   no permission of its own (2.2.6 `name:"worktree_create",…,options:{namespace:"opencode",
///   codemode:!0}`).
///
/// A key a major does not know names no tool there, so one object serves both.
pub const READ_ONLY_PERMISSION: &str =
    r#"{"edit":"deny","bash":"deny","execute":"deny","opencode_*":"deny"}"#;

/// **The `permission` keys each of marion's verbs falls under**, which an `opencode acp` node of a
/// type that declares `tools` is held to ([`crate::acp::CannedRecipe::tool_gate`]): a key only
/// undeclared verbs need is denied in the same block [`READ_ONLY_PERMISSION`] rides, so a type
/// declaring `["read"]` is denied exactly what a read-only node is.
///
/// - `read`: the `read` tool, and `glob`, `grep` and `list`, which read the tree too.
/// - `write`: `edit`, which covers the `write` tool on both majors (s38: `write` is no permission
///   key), and `opencode_*`, 2.x's own tools offered directly once Code Mode is denied, of which
///   `opencode_worktree_create` adds a worktree to the repository.
/// - `edit`: `edit`. So a type declaring `write` without `edit`, or `edit` without `write`, keeps
///   both tools: one key serves both, as one native tool answers both verbs on pi and copilot.
/// - `bash`: `bash`, which 2.x reads for its shell tool, `shell`.
///
/// `opencode run` compiles none of this ([`NO_COMPILED_TOOL_CONSTRAINT`]): its declared verbs are
/// satisfied by opencode's defaults there.
pub const TOOL_GATE: spec::ToolGate = spec::ToolGate {
    block: APPROVAL_KEY,
    keys: &[
        (agent_type::TOOL_READ, "read"),
        (agent_type::TOOL_READ, "glob"),
        (agent_type::TOOL_READ, "grep"),
        (agent_type::TOOL_READ, "list"),
        (agent_type::TOOL_WRITE, "edit"),
        (agent_type::TOOL_WRITE, "opencode_*"),
        (agent_type::TOOL_EDIT, "edit"),
        (agent_type::TOOL_BASH, "bash"),
    ],
    note: "it_live acp_child::a_declared_tool_set_holds_an_opencode_acp_node_to_it on 2.3.0, \
           2.2.6 and 1.18.33's `acp` (2026-11-16): with each undeclared verb's keys denied, \
           its tools (`write`, `edit`, `opencode_worktree_create`, `shell` or 1.x's `bash`, \
           `read`, `glob`, `grep`) are gone from every provider request's `tools[]` and a \
           scripted write or shell redirect changes nothing, while a declared one lands. 2.x \
           has no `list` tool; the key names nothing there",
};

/// The `permission` block a document carries, or `None` where it needs none: the grant for
/// marion's tools and the Code Mode denial where marion's server is declared, and a read-only
/// node's denials over both.
fn permission_block(mcp: bool, read_only: bool, denied: &[&str]) -> Option<Value> {
    let mut block = serde_json::Map::new();
    if mcp {
        block.insert(
            ToolSpelling::ServerUnderscoreTool.spell("*"),
            json!("allow"),
        );
        block.insert(CODE_MODE_TOOL.to_string(), json!("deny"));
    }
    if read_only {
        let denials: serde_json::Map<String, Value> =
            serde_json::from_str(READ_ONLY_PERMISSION).expect("a JSON object");
        block.extend(denials);
    }
    deny(&mut block, denied);
    (!block.is_empty()).then_some(Value::Object(block))
}

/// Each of `keys` denied in a `permission` block, over whatever the block held for it.
fn deny(block: &mut serde_json::Map<String, Value>, keys: &[&str]) {
    for key in keys {
        block.insert((*key).to_string(), json!("deny"));
    }
}

/// **2.x's Code Mode tool, denied so that marion's tools reach the model as tools.** 2.x puts
/// every MCP server's tools behind one `execute` tool that runs model-written code against them,
/// unless that server says `codemode: false` or the agent's `execute` permission is denied; 2.2.6
/// (`Tool.snapshot`): `let x=!Fn("execute",A), k = x ? <tools with codemode===false> : <all>`. A
/// node offered only `execute` called `marion_report` and was told `No tool named "marion_report"
/// is currently available` (conformance, 2026-11-16, P-tools and P-activity on 2.2.6, `run` and
/// `acp` alike). The permission rather than the per-server key: an ACP agent's server arrives in
/// `session/new`, where no `codemode` can ride, and a `permission` key names any tool on every
/// listed 1.x release (s13), where there is no Code Mode to turn off.
pub const CODE_MODE_TOOL: &str = "execute";

/// The document [`CONFIG_CONTENT_ENV`] carries on a live node: **marion's MCP declaration and
/// the grant for its own tools, nothing else**.
///
/// No `provider` block and no `small_model`, and both omissions are deliberate rather than
/// minimalism. This text is *merged over* the operator's own config (S13), so a `provider` entry
/// would shadow the real provider the node is meant to authenticate against, and `small_model`
/// would repoint their title/summary model at it too — marion overriding the model an operator
/// chose, on a run whose whole premise is that the operator's own setup is in charge. `model` is
/// likewise absent: `-m` already carries it and takes precedence over config.
///
/// A read-only node carries its denials here too ([`READ_ONLY_PERMISSION`]), merged over the
/// operator's own `permission` block, with or without marion's server.
pub fn live_config_json(mcp: Option<&BridgeEnv>, read_only: bool) -> Value {
    let mut config = json!({ SHARE_KEY: SHARE_OFF });
    if let Some(b) = mcp {
        config["mcp"] = json!({ MCP_ALIAS: mcp_block(b) });
    }
    if let Some(p) = permission_block(mcp.is_some(), read_only, &[]) {
        config[APPROVAL_KEY] = p;
    }
    config
}

/// The document [`CONFIG_CONTENT_ENV`] carries on an **`opencode acp`** node, under both modes:
/// `experimental.mcp_timeout` and the Code Mode denial, nothing else.
///
/// Under ACP marion's server is declared in `session/new`, not in any `mcp.<name>` entry, so
/// `mcp_block`'s per-server `timeout` cannot reach it; opencode falls back to
/// `experimental.mcp_timeout` for such a server. s36 measured 1.18.32 abandoning a 75 s
/// `tools/call` at 60 s without it and completing it with it (`mcp-acp-call-*`). The ~30 s
/// `initialize` limit on a `session/new` server was **not** lifted by it. This is the one key
/// marion sets over an operator's own config that reaches their other MCP servers too — as the
/// fallback only, where they named no timeout of their own. Beside it, the denial of 2.x's Code
/// Mode tool ([`CODE_MODE_TOOL`]), the one route by which a `session/new` server's tools reach the
/// model as tools. And the title agent is switched off ([`TITLE_AGENT_OFF`]). A read-only node
/// carries its denials here too ([`READ_ONLY_PERMISSION`]), as on the `run` routes: the same
/// binary reads the same `permission` block whichever subcommand it serves.
pub fn acp_session_document(read_only: bool, denied: &[&str]) -> String {
    let mut permission = serde_json::Map::new();
    permission.insert(CODE_MODE_TOOL.to_string(), json!("deny"));
    if read_only {
        let denials: serde_json::Map<String, Value> =
            serde_json::from_str(READ_ONLY_PERMISSION).expect("a JSON object");
        permission.extend(denials);
    }
    deny(&mut permission, denied);
    json!({
        "experimental": { "mcp_timeout": MCP_TIMEOUT_MS },
        APPROVAL_KEY: permission,
        "agent": serde_json::from_str::<Value>(TITLE_AGENT_OFF).expect("a JSON object"),
        SHARE_KEY: SHARE_OFF,
    })
    .to_string()
}

/// **The `agent` entry that switches opencode's title agent off on an `opencode acp` node**, so
/// every model request the node makes is one its usage figure counts. `opencode run` titles the
/// session from `--title` and sends no title request; `acp` has no such flag, and titles the
/// session with one or two extra requests (the small model, then the session's own on an empty
/// answer) that the `session/prompt` usage leaves out: conformance P-activity on 2.2.6 counted
/// 622 input tokens of the provider's 1 044. Both majors look the title agent up by name and skip
/// the title when there is none (2.2.6 `selectTitle`: `let P = yield* e.get("title"); if (!P)
/// return`), and a `disable`d agent is none.
pub const TITLE_AGENT_OFF: &str = r#"{"title":{"disable":true}}"#;

/// **Session sharing, off on every route marion declares through** — the canned document, the
/// live inline one and the ACP one. 2.x reads no `OPENCODE_DISABLE_SHARE` ([`SPEC`]'s env, for
/// 1.x); its config's `share` is the switch, 2.2.6's schema verbatim: `share:
/// ["manual","auto","disabled"]`, "Control whether sessions may be shared manually,
/// automatically, or not at all" (the legacy `autoshare: true` reads as `"auto"`). `disabled`
/// merged over an operator's `auto` keeps a node's session to itself, as the variable does on 1.x.
/// Both majors launch with it (conformance P-launch on 1.18.33, 2.2.6 and 2.3.0).
pub const SHARE_KEY: &str = "share";

/// [`SHARE_KEY`]'s value that refuses every share.
pub const SHARE_OFF: &str = "disabled";

/// The provider-block id an opencode endpoint node's generated config uses.
const ENDPOINT_PROVIDER_BLOCK: &str = "marion";

/// opencode 1.17.3, `run` surface (§6.4, fixture `tests/fixtures/s13/`).
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenCodeAdapter;

impl OpenCodeAdapter {
    /// The `provider/model` pair, which both argv and the generated config name — parsed once so
    /// they cannot disagree — or, on a live node that names no model of its own, none: `-m` is
    /// left off and opencode runs on the operator's configured default, as it uses their login
    /// ([`requested_model`]). A canned or endpoint node always needs one, because the
    /// provider block marion generates names it.
    fn model_ref(spec: &LaunchSpec) -> Result<Option<ModelRef>, HarnessError> {
        let Some(m) = requested_model(spec.auth, spec.model.as_deref()) else {
            return match spec.auth {
                Auth::Inherited => Ok(None),
                Auth::Canned | Auth::Endpoint => Err(HarnessError::MissingInput {
                    harness: Harness::OpenCode,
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
                harness: Harness::OpenCode,
                what: "the model must be in `provider/model` form, which is the only spelling `-m` \
                       accepts and the one the generated provider block has to repeat",
            })
    }
}

impl HarnessAdapter for OpenCodeAdapter {
    fn harness(&self) -> Harness {
        Harness::OpenCode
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
        f.model = Self::model_ref(spec)?.map(|m| m.qualified());
        f.inline_config = match spec.auth {
            Auth::Canned | Auth::Endpoint => None,
            Auth::Inherited => {
                let bridge =
                    (spec.mcp == McpDeclaration::Marion).then(|| declared_bridge(self, spec, ctx));
                let doc = live_config_json(bridge.as_ref(), spec.extra.read_only);
                (doc != json!({})).then(|| doc.to_string())
            }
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
            harness: Harness::OpenCode,
            what: "the provider block needs a baseURL; without one the child resolves no provider \
                   at all, and a provider that answers nothing is an unbounded hang (S13)",
        })?;
        let bridge = (spec.mcp == McpDeclaration::Marion).then(|| declared_bridge(self, spec, ctx));
        let json = config_json(
            &ConfigSpec {
                // Canned always resolves one: `model_ref` answers `None` only under `Inherited`,
                // which returned above.
                model: Self::model_ref(spec)?.ok_or(HarnessError::MissingInput {
                    harness: Harness::OpenCode,
                    what: "a canned node needs a provider/model for the generated provider block",
                })?,
                base_url: base_url.to_string(),
                api_key: spec.api_key.clone(),
                key_header: spec.extra.key_header.unwrap_or_default(),
                read_only: spec.extra.read_only,
                denied: Vec::new(),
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
    serve: Serve::Code(|_| Ok(Box::new(OpenCodeAdapter))),
};

#[cfg(test)]
mod tests {
    use super::*;
    use marion_core::contract::AgentId;

    use crate::auth::Auth;
    use crate::invocation::Invocation;
    use crate::spec::{Fields, Release, Shape, render};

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
            // The argv reads the release (`Arg::FromRelease`): the newest listed one.
            release: Release::Known(SPEC.verified.last().unwrap().to_string()),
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
                    false,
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
            read_only: false,
            denied: Vec::new(),
        }
    }

    /// **A canned node loads no operator skill on either major.** 2.x reads no
    /// `OPENCODE_DISABLE_EXTERNAL_SKILLS`; its skill roots are `$HOME/.claude`, closed by the
    /// variable both majors read, and `$HOME/.agents`, which the relocated `HOME` makes the
    /// node's own.
    #[test]
    fn a_canned_node_reaches_no_operator_skill_root_on_2x() {
        let inv = compile_run(&Fields {
            release: Release::Known("2.2.6".into()),
            ..spec()
        });
        let var = |k: &str| inv.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(var("OPENCODE_DISABLE_CLAUDE_CODE").as_deref(), Some("1"));
        assert!(
            var("HOME").is_some_and(|h| Path::new(&h).starts_with("/tmp/sb")),
            "{:?}",
            inv.env
        );
    }

    /// **A read-only node's denials ride the config's `permission` block, never a variable 2.x
    /// does not read.** 2.2.6 reads no `OPENCODE_PERMISSION`: a node carrying it wrote its file
    /// (s38 `opencode-2.2.6/write-envperm`). The block is what both majors read, so it is on every
    /// route a read-only node is declared through, beside marion's grant where its server is
    /// declared and alone where it is not, and never on a writable node.
    #[test]
    fn a_read_only_node_denies_writes_in_the_permission_block_on_every_route() {
        let denials: serde_json::Map<String, Value> =
            serde_json::from_str(READ_ONLY_PERMISSION).unwrap();
        for k in ["edit", "bash", CODE_MODE_TOOL, "opencode_*"] {
            assert_eq!(denials[k], "deny", "{k}");
        }
        let carries = |doc: &Value| denials.iter().all(|(k, v)| doc[APPROVAL_KEY][k] == *v);
        for mcp in [Some(bridge()), None] {
            let canned = |read_only| config_json(&ConfigSpec { read_only, ..cfg() }, mcp.as_ref());
            let live = |read_only| live_config_json(mcp.as_ref(), read_only);
            for (route, ro, rw) in [
                ("canned", canned(true), canned(false)),
                ("live", live(true), live(false)),
            ] {
                assert!(carries(&ro), "{route} {:?}: {ro}", mcp.is_some());
                assert!(!carries(&rw), "{route} {:?}: {rw}", mcp.is_some());
                if mcp.is_some() {
                    assert_eq!(ro[APPROVAL_KEY]["marion_*"], "allow", "{route}");
                }
            }
        }
        let inv = compile_run(&Fields {
            read_only: true,
            ..spec()
        });
        assert!(
            !inv.env.iter().any(|(k, _)| k == "OPENCODE_PERMISSION"),
            "{:?}",
            inv.env
        );
    }

    #[test]
    fn run_is_pure_json_and_the_prompt_is_positional() {
        let inv = compile_run(&spec());
        assert_eq!(inv.program, "opencode");
        assert_eq!(inv.args[0], "run");
        assert!(
            inv.env
                .iter()
                .any(|(k, v)| k == "OPENCODE_PURE" && v == "1"),
            "{:?}",
            inv.env
        );
        let f = inv.args.iter().position(|a| a == "--format").unwrap();
        assert_eq!(inv.args[f + 1], "json");
        assert_eq!(inv.args.last().unwrap(), "do the task");
    }

    /// **Every argv token is one both majors parse.** 1.x's parser is strict and its
    /// `--log-level` takes only upper case; 2.2.6 refuses `--pure` (`Unrecognized flag`) and the
    /// upper-case `ERROR` (`Invalid value for flag --log-level`). So the logging and plugin
    /// switches ride the variables both read, and the one flag only 2.x takes is rendered only
    /// for a 2.x release, never for 1.x. A launch whose release nobody read renders without it
    /// and is refused at the launch gate, never run: on a 2.x install that would attach it to the
    /// operator's service.
    #[test]
    fn a_launch_carries_no_flag_one_major_refuses() {
        let at = |release: Option<&str>, f: Fields| {
            compile_run(&Fields {
                release: release.map_or(Release::Unread, |r| Release::Known(r.into())),
                ..f
            })
        };
        assert_eq!(
            SPEC.launchable_at(&Release::Unread),
            Err(crate::spec::Refusal::UnreadRelease)
        );
        for f in [spec(), live_spec()] {
            for release in [
                None,
                Some("1.18.33"),
                Some("1.19.5"),
                Some("2.2.6"),
                Some("2.3.0"),
            ] {
                let args = at(release, f.clone()).args;
                for refused in ["--pure", "--print-logs", "--log-level", "ERROR"] {
                    assert!(!args.iter().any(|a| a == refused), "{release:?}: {args:?}");
                }
                assert_eq!(
                    args.iter().any(|a| a == "--standalone"),
                    release.is_some_and(|r| r.starts_with('2')),
                    "{release:?}: {args:?}"
                );
            }
        }
        // Never `unknown` either: a release marion could not read is one it has not measured.
        assert!(
            !at(Some("unknown"), live_spec())
                .args
                .contains(&"--standalone".to_string())
        );
    }

    /// **A 2.x node runs its own server, in its own environment, never the operator's service.**
    /// 2.2.6 attaches `run` to a running background service by default, and the service is where
    /// the config and every variable is read, so a node attached to it gets the operator's
    /// config and none of marion's tools. `--standalone` comes before the session and the
    /// prompt, under every auth.
    #[test]
    fn a_2x_node_runs_a_private_server_under_every_auth() {
        for f in [spec(), live_spec()] {
            let args = compile_run(&Fields {
                release: Release::Known("2.2.6".into()),
                resume: Some("ses_abc".into()),
                ..f
            })
            .args;
            assert_eq!(&args[..4], ["run", "--standalone", "--session", "ses_abc"]);
        }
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
        let live = live_config_json(Some(&bridge()), false);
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
            ("live", live_config_json(Some(&bridge()), false)),
        ] {
            assert_eq!(
                v["permission"],
                json!({ "marion_*": "allow", CODE_MODE_TOOL: "deny" }),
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
        let v = live_config_json(Some(&bridge()), false);
        for shadowing in ["provider", "small_model", "model"] {
            assert!(
                v.get(shadowing).is_none(),
                "{shadowing} would merge over the operator's own config and override it"
            );
        }
        assert_eq!(
            v.as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["mcp", "permission", SHARE_KEY],
            "marion's bridge, the grant for its own tools and sharing off, nothing else"
        );
        assert_eq!(
            live_config_json(None, false),
            json!({ SHARE_KEY: SHARE_OFF })
        );
    }

    /// **Sharing is off in every document marion declares through**: 2.x reads no
    /// `OPENCODE_DISABLE_SHARE`, so the config's `share` is the switch on both majors.
    #[test]
    fn every_document_turns_session_sharing_off() {
        let acp: Value = serde_json::from_str(&acp_session_document(false, &[])).unwrap();
        for (route, v) in [
            ("canned", config_json(&cfg(), Some(&bridge()))),
            ("canned without a bridge", config_json(&cfg(), None)),
            ("live", live_config_json(Some(&bridge()), false)),
            ("live without a bridge", live_config_json(None, false)),
            ("acp", acp),
        ] {
            assert_eq!(v[SHARE_KEY], json!(SHARE_OFF), "{route}: {v}");
        }
    }

    /// **Every route that declares marion's server denies 2.x's Code Mode tool**, so marion's tools
    /// reach the model as tools: the canned document, the live inline one, and the ACP agent's,
    /// whose server rides `session/new` where no per-server switch can.
    #[test]
    fn every_declaring_route_turns_code_mode_off() {
        let acp: Value = serde_json::from_str(&acp_session_document(false, &[])).unwrap();
        for (route, v) in [
            ("canned", config_json(&cfg(), Some(&bridge()))),
            ("live", live_config_json(Some(&bridge()), false)),
            ("acp", acp),
        ] {
            assert_eq!(
                v[APPROVAL_KEY][CODE_MODE_TOOL],
                json!("deny"),
                "{route}: {v}"
            );
        }
    }

    /// **The ACP document switches the title agent off on every launch and carries a read-only
    /// node's denials**, so an `opencode acp` node's usage counts every request it makes and a
    /// read-only one is refused a write as one on `opencode run` is.
    #[test]
    fn the_acp_document_turns_titles_off_and_carries_the_read_only_denials() {
        let writable: Value = serde_json::from_str(&acp_session_document(false, &[])).unwrap();
        let read_only: Value = serde_json::from_str(&acp_session_document(true, &[])).unwrap();
        for v in [&writable, &read_only] {
            assert_eq!(v["agent"]["title"]["disable"], json!(true), "{v}");
            assert_eq!(v[APPROVAL_KEY][CODE_MODE_TOOL], json!("deny"), "{v}");
        }
        assert_eq!(writable[APPROVAL_KEY].as_object().unwrap().len(), 1);
        let denials: Value = serde_json::from_str(READ_ONLY_PERMISSION).unwrap();
        for (key, verdict) in denials.as_object().unwrap() {
            assert_eq!(&read_only[APPROVAL_KEY][key], verdict, "{key}");
        }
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
    /// **A 2.x provider error reads with its status, the way 1.x's does**: 2.2.6's `error` frame
    /// carries `{message, status, type}` rather than 1.x's `{name, data: {message, statusCode}}`,
    /// and each retry of a 429 or 500 is a `retry` frame carrying the same object (conformance
    /// P-errors on 2.2.6, verbatim but for the ids). 1.x's frame still reads as it did.
    #[test]
    fn a_2x_error_or_retry_frame_reads_with_its_status() {
        let auth = r#"{"error":{"message":"Incorrect API key provided: dummy.","response":{"body":"{}"},"status":401,"type":"provider.auth"},"sessionID":"ses_x","timestamp":1,"type":"error"}"#;
        let retry = r#"{"attempt":2,"error":{"message":"rate limit exceeded","response":{"body":"{}"},"status":429,"type":"provider.rate-limit"},"messageID":"msg_x","nextRetryAt":2,"sessionID":"ses_x","timestamp":1,"type":"retry"}"#;
        let v1 = r#"{"type":"error","sessionID":"ses_x","error":{"name":"APIError","data":{"message":"Incorrect API key provided: dummy.","statusCode":401}}}"#;
        let lines = |s: &str| crate::grammar::error_lines(&STREAM, s);
        assert_eq!(
            lines(auth),
            ["HTTP 401 provider.auth: Incorrect API key provided: dummy."]
        );
        assert_eq!(
            lines(retry),
            ["HTTP 429 provider.rate-limit: rate limit exceeded"]
        );
        assert_eq!(lines(v1), ["HTTP 401: Incorrect API key provided: dummy."]);
        // A retry says which attempt it is; an error is not a retry.
        let shown = |s: &str| -> Vec<String> {
            crate::grammar::error_reports(&STREAM, s)
                .iter()
                .map(crate::grammar::ErrorReport::shown)
                .collect()
        };
        assert_eq!(
            shown(retry),
            ["retrying (attempt 2): HTTP 429 provider.rate-limit: rate limit exceeded"]
        );
        assert_eq!(
            shown(auth),
            ["HTTP 401 provider.auth: Incorrect API key provided: dummy."]
        );
        let failure = |s: &str| crate::grammar::stream_failure(&STREAM, s);
        assert_eq!(
            failure(auth).as_deref(),
            Some("Incorrect API key provided: dummy.")
        );
    }

    /// **The session listing runs on a private server on 2.x, as the node did**: 2.x attaches
    /// `session list` to the operator's background service otherwise, which lists their sessions,
    /// not the node's store. Never on 1.x, which refuses the flag, and not at all for a release
    /// nobody read.
    #[test]
    fn the_session_listing_runs_standalone_on_2x_like_the_node() {
        let lookup = STREAM.session.as_ref().unwrap().by_title.as_ref().unwrap();
        let listing = |release: &str| {
            crate::spec::render_argv(
                &SPEC,
                lookup.argv,
                &Fields {
                    release: Release::Known(release.into()),
                    ..spec()
                },
            )
        };
        assert_eq!(
            listing("2.2.6"),
            ["--standalone", "session", "list", "--format", "json"]
        );
        assert_eq!(listing("1.19.5"), ["session", "list", "--format", "json"]);
        assert_eq!(
            crate::spec::release_gate(lookup.argv, &Release::Unread),
            Err(crate::spec::Refusal::UnreadRelease)
        );
    }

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
    /// and the ACP agent — ask for that log on stderr, at ERROR only, through the row's env (which
    /// the ACP agent's launches render too), under every auth.
    #[test]
    fn a_retried_limit_or_outage_reaches_stderr_where_it_is_classified() {
        use crate::auth::Billing;
        use marion_core::contract::FailureCause;
        for f in [spec(), live_spec()] {
            let env = compile_run(&f).env;
            for (key, value) in [
                ("OPENCODE_PRINT_LOGS", "1"),
                ("OPENCODE_LOG_LEVEL", "ERROR"),
            ] {
                assert!(
                    env.iter().any(|(k, v)| k == key && v == value),
                    "{:?}: {env:?}",
                    f.auth
                );
            }
        }
        assert_eq!(
            crate::acp::agent("opencode").unwrap().argv,
            ["opencode", "acp"]
        );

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
}

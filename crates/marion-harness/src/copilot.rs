//! The GitHub Copilot CLI adapter — the headless `-p` surface (fixture `tests/fixtures/s24/`).
//!
//! Measured against **copilot 1.0.83** on 2026-09-05, every probe against a canned local OpenAI
//! Chat Completions endpoint at $0.00. The shape is `codex exec`'s and gemini's: marion compiles
//! argv + env, writes one document, starts the process, and reads its JSONL. There is no channel
//! to steer a turn, so control is `LaunchOnly` and the prompt rides argv.
//!
//! What is *not* like the other four, and is the content of this module:
//!
//! - **Both of §3.1's axes exist, as two different flags with two different spellings.**
//!   `--available-tools` decides what the model *sees* (the availability axis; everything it does
//!   not name is withheld, and the CLI says so in a `session.info` frame), and `--allow-tool`
//!   decides what runs *without a prompt* (the permission axis). In `-p` mode there is nobody to
//!   prompt, so a visible tool with no grant is answered `Permission denied and could not request
//!   permission from user` — **and the run exits 0.** Both axes are therefore marion's to set, as
//!   on Claude Code, and opening only the first is the same measured dead end §11 item 24 records
//!   there (`copilot-create-denied-without-grant.stdout.jsonl`).
//! - **The two axes do not spell a tool the same way.** The model-facing name of an MCP tool is
//!   `<server>-<tool>` (`marion-report`, a fifth spelling after four); the permission pattern for
//!   the same tool is `<server>(<tool>)` (`marion(report)`), and the pattern for the built-in
//!   file tools is the kind `write`, not a tool name. [`permission_pattern`] holds the rule.
//! - **BYOK is env, not config.** `COPILOT_PROVIDER_BASE_URL` selects a provider outright, and
//!   with it GitHub authentication is not required. A model is mandatory under BYOK: without one
//!   the CLI exits 1 with `BYOK providers require an explicit model` before any request.
//! - **The API key is redacted from the JSONL.** Every occurrence of the
//!   `COPILOT_PROVIDER_API_KEY` string in the CLI's own output is replaced with `******`, so a
//!   credential whose text appears in a narrative or a model name corrupts what marion reads.
//!   marion's canned placeholder does not appear in anything a child prints; a live key is the
//!   operator's own and is never placed by marion.

use marion_core::provider::{KeyHeader, Wire};
use std::path::{Path, PathBuf};

use marion_core::agent_type;
use marion_core::harness::Harness;
use serde_json::Value;

use crate::adapter::{HarnessAdapter, HarnessError, LaunchSpec, Row, Serve};
use crate::env_filter::{EnvGrant, LoginEnv};
use crate::grammar::{
    ActivityRule, CallShape, Cond, ErrorRule, Failure, ModelName, Name, OnRefusedReport, Pairing,
    SessionId, StreamGrammar, TextUnit, ToolUnit, Verdict, Where,
};
pub use crate::mcp_bridge::BridgeEnv;
use crate::spec;
use crate::spec::{
    AbortVerb, Aborts, Advertised, Approval, Arg, AxesRule, Body, Boot, BootDialog, BootDialogs,
    BootSignal, Constraint, Deliveries, DialogAnswer, Env, Field, HarnessSpec, LiveDeclaration,
    McpRoute, McpRoutes, McpServers, ModelForm, Modes, Need, Push, ReadOnly, Readiness, Remembers,
    Requirement, Resume, Spelling, Surfaces, TokenCarriers, ToolSpelling, TurnDelivery,
    UpdatePolicy, Val, When, WireRecipe,
};

/// [`mcp_config_json`]'s file name under the node's own directory — one spelling for [`SPEC`]'s
/// live declaration and [`mcp_config_path`].
pub const MCP_CONFIG_FILE: &str = "mcp.json";

/// [`mcp_config_json`] as the bytes `--additional-mcp-config @<path>` reads.
pub fn mcp_config_document(b: &BridgeEnv) -> String {
    serde_json::to_string_pretty(&mcp_config_json(b)).expect("a Value always serialises")
}

/// `$COPILOT_HOME`'s name under the node's config dir — one spelling for [`SPEC`]'s env row and
/// [`home`].
const HOME_DIR: &str = "home";

/// Copilot's row. Measured against 1.0.83 on 2026-09-05 (`tests/fixtures/s24/`), every probe
/// against a canned local OpenAI Chat Completions endpoint at $0.00.
///
/// **Live mode is a removal.** The home relocation and the whole provider block go together: they
/// exist to point a node at marion's endpoint without touching `~/.copilot`, and a live node's
/// premise is the opposite — the operator's own login, from the operator's own home. The one
/// survivor is the auto-update switch, which was never isolation.
pub const SPEC: HarnessSpec = HarnessSpec {
    harness: Harness::Copilot,
    surfaces: Surfaces::LaunchOnly,
    program: Some("copilot"),
    // Runs any vendor's model.
    vendor: None,
    verified: &["1.0.83", "1.0.89"],
    argv: &[
        Arg::RefuseUntrusted,
        // The prompt is the **argument to `-p`**: `-p` is what selects non-interactive mode at
        // all, and a bare positional would open the TUI.
        Arg::Flag("-p", Field::Prompt),
        Arg::Lit("--output-format"),
        Arg::Lit("json"),
        // `-C` places the node **and** bounds the built-in file tools: the permission help says
        // file access is restricted to the working directory and its subdirectories by default,
        // so a worktree is the whole of what `create`/`view` can reach.
        Arg::Flag("-C", Field::Cwd),
        // The GitHub MCP server, **under every auth**. `--available-tools` below hides its tools
        // from the model, so starting it buys a node nothing; on the operator's own login it is a
        // server holding their GitHub token, started for every node and a network round trip at
        // each boot. Their repository's instructions (below) are what their login keeps.
        Arg::Lit("--disable-builtin-mcps"),
        // `AGENTS.md`, `.github/copilot-instructions.md` and friends out of a canned node, whose
        // prompt is the whole of its instructions (§3.1). **Canned only**: on the operator's own
        // login their repository's instructions apply, as they do to their `copilot`.
        Arg::CannedLit("--no-custom-instructions"),
        Arg::Flag("--model", Field::Model),
        // `-r, --resume[=value]` (1.0.83 `--help`): the value is optional, so it is `=`-joined or
        // the parser would take the next token as the session.
        Arg::Resume,
        // `=`-joined on both axes: the flags are variadic (`[=tools...]`), and a space-separated
        // value would leave the parser free to swallow whatever came next. An empty availability
        // list compiles **no flag**: `--available-tools=` with nothing after it was measured to
        // disable nothing, so emitting it would claim a constraint that does not exist.
        Arg::FlagEq("--available-tools", Field::Tools),
        Arg::EachEq("--allow-tool", Field::Allowed),
        Arg::Flag("--additional-mcp-config", Field::McpConfig),
    ],
    pane: None,
    env: &[
        // Its own trust gate, held shut in an untrusted repository: 1.0.89's shipped app.js loads
        // repository hooks, workspace MCP and project extensions only for a folder in its
        // `trustedFolders`, or where one of these reads `"true"` — an operator's exported
        // `COPILOT_ALLOW_ALL` opened it (`copilot mcp list` listed a planted `.mcp.json` server).
        // `false` takes away nothing marion grants: marion compiles no `--allow-all*`, and 1.0.89's
        // app.js builds the approved rules from `--allow-tool` alone (`e.allowTool` through
        // `permissionsParseRuleValue`), never from this variable, which only ever adds — read
        // statically from the shipped app.js, not measured live.
        Env {
            key: "COPILOT_ALLOW_ALL",
            val: Val::Lit("false"),
            when: When::Untrusted,
        },
        Env {
            key: "GITHUB_COPILOT_PROMPT_MODE_REPO_HOOKS",
            val: Val::Lit("false"),
            when: When::Untrusted,
        },
        Env {
            key: "GITHUB_COPILOT_PROMPT_MODE_WORKSPACE_MCP",
            val: Val::Lit("false"),
            when: When::Untrusted,
        },
        Env {
            key: "GITHUB_COPILOT_PROMPT_MODE_EXTENSIONS",
            val: Val::Lit("false"),
            when: When::Untrusted,
        },
        Env {
            key: HOME_ENV,
            val: Val::Under(HOME_DIR),
            when: When::Overlay,
        },
        Env {
            key: PROVIDER_BASE_URL_ENV,
            val: Val::Field(Field::BaseUrl),
            when: When::Overlay,
        },
        Env {
            key: PROVIDER_TYPE_ENV,
            val: Val::Lit(PROVIDER_TYPE),
            when: When::Overlay,
        },
        Env {
            key: PROVIDER_WIRE_API_ENV,
            val: Val::Lit(WIRE_API),
            when: When::Overlay,
        },
        Env {
            key: PROVIDER_API_KEY_ENV,
            val: Val::Field(Field::ApiKey),
            when: When::Overlay,
        },
        Env {
            key: OFFLINE_ENV,
            val: Val::Lit("true"),
            when: When::Overlay,
        },
    ],
    stream: Some(&STREAM),
    // `read` → `view`, measured on 1.0.83 (`tests/fixtures/s24/`): `view` ran with no grant at all.
    //
    // `write` → **every file-editing tool copilot may expose, because which one it exposes depends
    // on the model.** 1.0.83 under BYOK offered `create` (`--available-tools=marion-report,create`
    // put exactly those in the request body, and `create` with `--allow-tool=write` landed a file
    // under `-C`); 1.0.87 with `--model auto` (gpt-5.6-luna, 2026-09-22) offered only `view` and
    // `apply_patch` out of `view,create,edit,apply_patch,str_replace,str_replace_editor`, and its
    // `apply_patch` under `--allow-tool=write` added the file. `--available-tools` is a filter —
    // names the model lacks are dropped without error — so listing all three costs nothing and
    // leaves no model without its edit tool. The three are the tools 1.0.87's own `app.js` files
    // under the `edit` category alone (`str_replace_editor` also reads, and is not named). `edit`
    // is the same two tools that change a file in place. `bash` → `bash`, one of the eighteen tools
    // 1.0.83 offers under `--allow-all` (`copilot-allow-all-baseline.stdout.jsonl`), granted by the
    // `shell` kind ([`SHELL_PERMISSION`]).
    tool_names: &[
        (agent_type::TOOL_READ, "view"),
        (agent_type::TOOL_WRITE, "create"),
        (agent_type::TOOL_WRITE, "edit"),
        (agent_type::TOOL_WRITE, "apply_patch"),
        (agent_type::TOOL_EDIT, "edit"),
        (agent_type::TOOL_EDIT, "apply_patch"),
        (agent_type::TOOL_BASH, "bash"),
    ],
    read_granted_by: &[],
    // `<server>-<tool>`, a hyphen — the fifth spelling of one tool (s24, in `tools[]` and
    // `toolName` alike). The permission pattern for the same tool is a *different* string
    // ([`permission_pattern`]).
    spelling: Spelling::Fixed(ToolSpelling::ServerHyphenTool),
    // A document in both modes: `--additional-mcp-config @<file>` *augments* whatever
    // `$COPILOT_HOME/mcp-config.json` holds, so live mode changes nothing about where marion's
    // declaration lives.
    mcp: McpRoutes {
        canned: McpRoute::Document,
        live: McpRoute::Document,
    },
    live_declaration: Some(LiveDeclaration::ArgvDocument {
        flag: "--additional-mcp-config",
        file: MCP_CONFIG_FILE,
        prefix: "@",
        body: Body::McpServers(MCP_SERVERS),
        always: false,
    }),
    // Its GitHub login, in the three variables copilot reads, and a BYOK provider's.
    files: &[],
    overlay_documents: &[],
    // 1.0.89 (shipped app.js and changelog): workspace MCP from `.mcp.json`, `.github/mcp.json`
    // and `.devcontainer/devcontainer.json`, walked from the cwd to the git root; hooks from
    // `.github/hooks/` and the `hooks`, `enabledPlugins` and marketplaces of
    // `.github/copilot/settings*.json`; SDK extensions under `.github/extensions/`. Inferred from
    // its strings: `mcp-servers` in `.github/agents/*.agent.md`, LSP servers in `.github/lsp.json`
    // and `.lsp.json`. No switch drops the layer (`--disable-mcp-server` is one name), and its
    // folder trust is inherited by a worktree of a folder it trusts, so a live launch in an
    // untrusted repository holding any of them is refused ([`Arg::RefuseUntrusted`]).
    repo_config: &[
        ".mcp.json",
        ".github/mcp.json",
        ".devcontainer/devcontainer.json",
        ".github/hooks",
        ".github/copilot",
        ".github/extensions",
        ".github/agents",
        ".github/lsp.json",
        ".lsp.json",
    ],
    login_env: LoginEnv {
        login: &[
            EnvGrant::always("COPILOT_GITHUB_TOKEN"),
            EnvGrant::always("GH_TOKEN"),
            EnvGrant::always("GITHUB_TOKEN"),
            EnvGrant::always("COPILOT_PROVIDER_*"),
        ],
        any_provider: false,
    },
    token: TokenCarriers::DECLARED_FILE,
    // The `--allow-tool` patterns are what `-p` mode checks a call against — not the
    // `--available-tools` list, which only decides what the model sees. The prefix is load-bearing:
    // copilot's grant kind for the file tools is spelled `write`, the same six letters as marion's
    // own verb, and §3.1 forbids a record that reads as marion's vocabulary.
    constraint: Constraint::Allowed {
        prefix: "allow-tool:",
    },
    resume: Some(Resume::FlagEq("--resume")),
    prompt_specials: &[],
    // 1.0.83's check, verbatim from `app.js`: `let e = process.env.COPILOT_AUTO_UPDATE; return
    // !(e && e.toLowerCase() === "false")` — so the value is exactly `false`, and `0` would leave
    // the updater **on**. Gates the start-up check-and-download of a newer build and plugin
    // auto-update; `--no-auto-update` is the argv spelling of the same switch and `COPILOT_OFFLINE`
    // a broader one that also severs GitHub auth, so neither replaces it. The `Run 'copilot update'
    // to check for updates.` line under `--version` is static text and stays.
    updates: UpdatePolicy::Env {
        key: AUTO_UPDATE_ENV,
        value: "false",
        note: "1.0.83 `app.js`: the updater runs unless `COPILOT_AUTO_UPDATE` lower-cases to \
               `false`",
    },
    // Unmeasured: MCP's own logging notification, which this harness may show or drop.
    boot: Boot::Measured {
        cpu: std::time::Duration::from_millis(900),
        note: "flake-hunt, 2026-09-28, at the pinned release: the most CPU (user + system, `ps` sampled every 0.5 s) a canned `cross_product` node of this harness had spent when its first provider request was logged, over 7 nodes: 0.76 s in `copilot -p` plus 0.06 s in its `node` launcher.",
    },
    push: Push::McpLog,
    // `--allow-tool=marion(report)`, the pattern `-p` checks a call against (s24).
    approval: Approval::AllowedToolsArg {
        flag: "--allow-tool",
        note: "s24 on 1.0.83: `--allow-tool=marion(report)` grants the call and \
               `--allow-tool=marion-report` grants nothing",
    },
    // s38 (1.0.83): `--available-tools` is a filter the harness enforces.
    read_only: ReadOnly::ToolsAxis {
        verified: true,
        note: "s38 on 1.0.83: `--available-tools` without `create`/`edit`/`apply_patch` refuses a \
               scripted `create` (`Tool 'create' does not exist.`), no file",
    },
    client_name: None,
    stderr_boilerplate: &[],
    delivery: Deliveries {
        headless: TurnDelivery::Continuation {
            note: "S31 p0b/copilot (1.0.83): `-p … --resume=<sessionId>` continues the session",
        },
        interactive: TurnDelivery::bracketed_paste(
            BootSignal::FirstDraw,
            "S31 p0b/tui/copilot (1.0.83): bracketed paste + CR submits at 0 ms; busy repaints \
             ≤ 336 ms; OSC 9;4;0 also marks the turn end",
        ),
    },
    // Chat first: it is the wire harness_matrix's copilot cell has always proved. Responses
    // (`COPILOT_PROVIDER_WIRE_API=responses`) is documented and unmeasured, so it is not a recipe.
    // S37 first screens (1.0.83, `tests/fixtures/s37-boot-dialogs/copilot-1.0.83.raw`): a fresh
    // directory opens on `Confirm folder trust`, selection on `1. Yes` (this session only). CR
    // selects it and the composer draws; nothing is remembered past the session.
    abort: Aborts {
        headless: AbortVerb::None {
            note: "`copilot -p` is launch-only: no channel after launch, and SIGINT mid-turn is \
                   unmeasured",
        },
        interactive: AbortVerb::None {
            note: "Esc or Ctrl-C into this TUI mid-turn is unmeasured (probe P-cancel-2), so a \
                   cancel kills the pane",
        },
    },
    boot_dialogs: BootDialogs {
        dialogs: &[
            BootDialog {
                needle: "❯ 1. Yes",
                action: "attach to the pane (`marion attach`) and confirm folder trust; copilot keeps it for the session only",
                answer: DialogAnswer::Keys(b"\r"),
                note: "S37 1.0.83 folder trust, default `1. Yes` (this session): CR trusts",
            },
            BootDialog {
                needle: "Do you trust the files in this folder?",
                action: "attach to the pane (`marion attach`) and confirm folder trust; copilot keeps it for the session only",
                answer: DialogAnswer::Hold,
                note: "the same dialog with a selection S37 did not measure",
            },
        ],
        asks: &[],
        remembers: Remembers::Nothing,
        note: "S37 1.0.83, fresh directory, the operator's login under COPILOT_AUTO_UPDATE=false: \
               folder trust is the only dialog before the composer",
    },
    wires: &[
        WireRecipe {
            wire: Wire::OpenAiChat,
            env: &[],
            keys: &[crate::spec::BEARER_BY_OVERLAY],
            note: "the row's own BYOK overlay (openai type, completions wire); endpoint_matrix's \
                   copilot chat cell",
        },
        WireRecipe {
            wire: Wire::AnthropicMessages,
            env: &[(PROVIDER_TYPE_ENV, "anthropic")],
            // copilot 1.0.88 `help environment`: "the API key is sent as Authorization for openai,
            // api-key for azure, and x-api-key for anthropic", and the bearer token "is always
            // sent as Authorization" and "takes precedence over COPILOT_PROVIDER_API_KEY".
            keys: &[
                crate::spec::KeyRecipe {
                    header: KeyHeader::Bearer,
                    env: &[
                        Env {
                            key: PROVIDER_BEARER_TOKEN_ENV,
                            val: Val::Field(Field::ApiKey),
                            when: When::Always,
                        },
                        // Measured on 1.0.88: beside a bearer token the API key is still sent as
                        // `x-api-key`, a second credential; blank, it is sent nowhere.
                        Env {
                            key: PROVIDER_API_KEY_ENV,
                            val: Val::Lit(""),
                            when: When::Always,
                        },
                    ],
                    note: "COPILOT_PROVIDER_BEARER_TOKEN, sent as Authorization (help environment, \
                           1.0.88), with the API key blanked; endpoint_matrix's copilot anthropic \
                           bearer cell",
                },
                crate::spec::KeyRecipe {
                    header: KeyHeader::XApiKey,
                    env: &[],
                    note: "the row's COPILOT_PROVIDER_API_KEY, which the anthropic type sends as \
                           x-api-key; endpoint_matrix's copilot anthropic cell",
                },
            ],
            note: "COPILOT_PROVIDER_TYPE=anthropic over the same base URL; endpoint_matrix's \
                   copilot anthropic cell",
        },
    ],
    // No carrier: measured on 1.0.83 (2026-09-27), a fresh empty `COPILOT_HOME` still reached
    // the authenticated model check (`Model "…" is not available`), so the GitHub login is held
    // outside the home and a directory cannot select an account.
    profile: None,
    note: "s24 on copilot 1.0.83: the -p surface, BYOK by env, both tool axes in their two \
           spellings, the @-file declaration route; harness_matrix's copilot cell runs this row \
           end to end",
    requires: &[
        Requirement {
            modes: Modes::Overlay,
            need: Need::BaseUrl,
            why: "a canned node needs a provider base URL: COPILOT_PROVIDER_BASE_URL is what \
                   selects BYOK at all, and without it the CLI requires a GitHub login",
        },
        Requirement {
            modes: Modes::Overlay,
            need: Need::Model,
            why: "an explicit model is mandatory under BYOK: 1.0.83 exits 1 with `BYOK providers \
                   require an explicit model` before any request, and marion will not guess one",
        },
        Requirement {
            modes: Modes::Inherited,
            need: Need::ModelOtherThan(agent_type::COPILOT_DEFAULT_MODEL),
            why: "that model name belongs to marion's canned test provider, which a run on your own \
                   login does not use. Pass a real Copilot model (-m <model>), or none to use \
                   Copilot's own default",
        },
    ],
    held: None,
    // Its two axes spell one tool two ways (`--available-tools` names, `--allow-tool` patterns)
    // and marion's verbs are re-read out of the model-facing spelling, with a refusal of its own:
    // no rule above states that, so [`CopilotAdapter::axes`] does.
    axes: AxesRule::Hook,
    model: ModelForm::AsGiven,
    readiness: Readiness::Ungated,
    // Nothing measured through the `-p` surface. s24 drove it to a tool call and back and
    // watched `session.error` and a denied call, none of which is one of the ten; `--resume`,
    // `--session-id` and `--acp` exist on 1.0.83's `--help` and none has been driven, so none
    // is claimed. §3.3: a `false` here is "not measured", and it degrades visibly.
    headless_lane: crate::spec::HeadlessLane::Own,
    advertised: Advertised::NONE,
    // Measured on 1.0.83 (`tests/fixtures/s24/`): `--available-tools` withholds every built-in it
    // does not name, and an ungranted `create` is denied at exit 0.
    writes_without_grant: false,
    containment: crate::containment::ContainmentRule::ToolsOnly,
    os_sandbox: crate::os_sandbox::OsSandboxRule::Wrap { writes: &[] },
    read_only_modes: &[],
};

/// How a `copilot -p … --output-format json` stream is read (`tests/fixtures/s24/`).
///
/// A report is read off `tool.execution_start` — the frame that says the harness dispatched the
/// call, whose `arguments` are the parsed object rather than the `inputDelta` fragments — and its
/// verdict off the `tool.execution_complete` with the same `toolCallId`. `success: true` is the
/// only answered shape measured; `success: false` always carried `error.message` and an
/// `error.code` (`"denied"` for a call with no grant, `"failure"` for an `isError` MCP result).
///
/// **The exit code is not the verdict, and that is measured.** A `report` denied for want of a
/// grant, and a `report` the bridge answered `isError: true`, both end the run at `exitCode: 0`
/// with the model's closing text intact — so a refused report fails the run here. `session.error`
/// is the CLI's own failure claim (a provider 500 after five retries, beside `exitCode: 1`), and a
/// non-zero `result.exitCode` is recorded when nothing more specific was.
pub const STREAM: StreamGrammar = StreamGrammar {
    call: Where {
        frame: &[Cond::Eq("/type", "tool.execution_start")],
        each: None,
        unit: &[],
    },
    name: Name::Prefixed("/data/toolName"),
    args: "/data/arguments",
    pairing: Pairing::Separate {
        call_id: "/data/toolCallId",
        result: Where {
            frame: &[Cond::Eq("/type", "tool.execution_complete")],
            each: None,
            unit: &[],
        },
        result_id: "/data/toolCallId",
        verdict: Verdict::Success {
            path: "/data/success",
            words: &["/data/error/message", "/data/error/code"],
            fallback: "the tool call failed without a message",
        },
    },
    refused_report: OnRefusedReport::Fail,
    failures: &[
        Failure::Frame {
            at: Where {
                frame: &[Cond::Eq("/type", "session.error")],
                each: None,
                unit: &[],
            },
            words: &["/data/message", "/data/errorType"],
            fallback: "the child's stream carried a session.error frame",
        },
        Failure::NotOk {
            at: Where {
                frame: &[Cond::Eq("/type", "result")],
                each: None,
                unit: &[],
            },
            path: "/exitCode",
            ok: "0",
            words: &[],
            label: "copilot's result frame reported exitCode ",
        },
    ],
    // S37 (`copilot-1.0.83/p-errors-*.jsonl`): each failed provider call is a
    // `model.call_failure` with `data.statusCode` and the provider's body, and the run's end a
    // `session.error` with `data.statusCode` and copilot's sentence.
    errors: &[
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "model.call_failure")],
                each: None,
                unit: &[],
            },
            status: Some("/data/statusCode"),
            kind: None,
            attempt: None,
            words: &["/data/errorMessage"],
        },
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "session.error")],
                each: None,
                unit: &[],
            },
            status: Some("/data/statusCode"),
            kind: None,
            attempt: None,
            words: &["/data/message", "/data/errorType"],
        },
    ],
    file_changes: None,
    // **Measured late, not early** (`s24/*.stdout.jsonl`): no `session.*` frame names the
    // session; only the terminal `result` frame carries `sessionId`. So a copilot node has an id
    // to resume only once it has finished a run, and one killed mid-run is refused honestly.
    // `session.tools_updated` names the model the session runs (`s24`: `data.model`).
    model: Some(ModelName {
        at: Where {
            frame: &[Cond::Eq("/type", "session.tools_updated")],
            each: None,
            unit: &[],
        },
        path: "/data/model",
    }),
    session: Some(SessionId {
        at: Where {
            frame: &[Cond::Eq("/type", "result")],
            each: None,
            unit: &[],
        },
        path: "/sessionId",
        resumes_in_place: false,
        by_title: None,
    }),
    // **No token count exists to read** (`s24/*.stdout.jsonl`): the terminal `result.usage` carries
    // `premiumRequests`, API and session durations and `codeChanges`, never tokens.
    usage: None,
    // `tool.execution_start` names every tool it runs, built-in or MCP, and the whole
    // `assistant.message` carries the model's words — empty on a turn that only called tools
    // (`s24/copilot-write-then-report.stdout.jsonl`), which the reader skips.
    // No frame measured carrying the account's usage window.
    rate_limit: None,
    activity: Some(ActivityRule {
        calls: &[ToolUnit {
            at: Where {
                frame: &[Cond::Eq("/type", "tool.execution_start")],
                each: None,
                unit: &[],
            },
            name: "/data/toolName",
            args: "/data/arguments",
            id: Some("/data/toolCallId"),
            shape: CallShape::Tool,
            end: None,
        }],
        text: &[TextUnit {
            at: Where {
                frame: &[Cond::Eq("/type", "assistant.message")],
                each: None,
                unit: &[],
            },
            path: "/data/content",
            joins: false,
        }],
    }),
};

/// Relocates configuration and state — `config.json`, `session-state/`, `logs/`,
/// `session-store.db`, `mcp-config.json`, `installed-plugins/`. The CLI's default is
/// `$HOME/.copilot`, and the GitHub login lives there too, which is why this is **dropped under
/// [`Auth::Inherited`](crate::Auth::Inherited)**: relocating it is exactly what hides the operator's own credential from a
/// node meant to present it. `HOME` itself is left alone under both modes — the 1.0.83 launcher
/// resolves its platform package through `~/Library/Caches/copilot/pkg/`, and a relocated `HOME`
/// would send every child looking for a binary that is not there.
pub const HOME_ENV: &str = "COPILOT_HOME";
/// Selects a custom provider (BYOK) outright; with it set, GitHub authentication is not required.
/// Takes marion's canonical `…/v1` form **verbatim**: the CLI appends `/chat/completions` to it
/// (measured: `POST /v1/chat/completions` against a `…/v1` base). **Dropped under
/// [`Auth::Inherited`](crate::Auth::Inherited)**: live mode names no endpoint.
pub const PROVIDER_BASE_URL_ENV: &str = "COPILOT_PROVIDER_BASE_URL";
/// `openai` | `azure` | `anthropic`. marion states [`PROVIDER_TYPE`] explicitly even though it is
/// the CLI's default, because a default is a fact about a version and this is a fact about marion.
pub const PROVIDER_TYPE_ENV: &str = "COPILOT_PROVIDER_TYPE";
/// `completions` | `responses`. Stated for the same reason.
pub const PROVIDER_WIRE_API_ENV: &str = "COPILOT_PROVIDER_WIRE_API";
/// Sent as `Authorization: Bearer …` and **redacted from the CLI's own JSONL wherever the string
/// appears** (see the module docs). **Dropped under [`Auth::Inherited`](crate::Auth::Inherited)**.
pub const PROVIDER_API_KEY_ENV: &str = "COPILOT_PROVIDER_API_KEY";
/// A bearer token for the BYOK provider, always sent as `Authorization` and preferred over
/// [`PROVIDER_API_KEY_ENV`] (1.0.88 `help environment`).
pub const PROVIDER_BEARER_TOKEN_ENV: &str = "COPILOT_PROVIDER_BEARER_TOKEN";
/// `true` skips every network path but the provider: GitHub auth, telemetry, web tools, the GitHub
/// MCP server and auto-update. Requires [`PROVIDER_BASE_URL_ENV`], so it travels with it and is
/// **dropped under [`Auth::Inherited`](crate::Auth::Inherited)**, where GitHub auth is the whole point.
pub const OFFLINE_ENV: &str = "COPILOT_OFFLINE";
/// `false` disables the CLI downloading a newer build of itself on start-up — the §7.7 hazard that
/// moved codex and claude under the suite three times in five days. The row's
/// [`UpdatePolicy`], so it reaches **both** modes, both shapes and the native overlay: it is
/// hygiene, not isolation.
pub const AUTO_UPDATE_ENV: &str = "COPILOT_AUTO_UPDATE";

/// The provider type marion compiles: marion's canned server speaks OpenAI Chat Completions, which
/// is the `openai` type on its default `completions` wire. **Not** `anthropic`, although the
/// canned server speaks that too and the CLI offers it: the opencode row already proves this
/// endpoint's Chat Completions SSE end to end, so this is the wire with the most evidence behind
/// it, and a harness that can choose either should choose the one already measured.
pub const PROVIDER_TYPE: &str = "openai";
/// See [`PROVIDER_TYPE`].
pub const WIRE_API: &str = "completions";

/// The MCP server alias. The model-facing tool name is `<alias>-<tool>` and the permission
/// pattern is `<alias>(<tool>)`, so this string is literally half of both `marion-report` and
/// `marion(report)`.
pub const MCP_ALIAS: &str = crate::spec::MCP_ALIAS;

/// The `--allow-tool` **kind** that grants the built-in file tools — *"tools that create and
/// modify files, except shell tool invocations"* (`copilot help permissions`). A kind, not a tool
/// name: `--allow-tool=create` was measured to grant nothing (the call was still `denied`), and
/// `--allow-tool=write` to grant `create` (`copilot-write-then-report.stdout.jsonl`, where the
/// `session.info` `file_created` frame is the file landing).
pub const WRITE_PERMISSION: &str = "write";

/// Is this copilot-native tool name one [`WRITE_PERMISSION`] is required for?
///
/// The built-ins whose calls the permission help files under `write(path?)`: `create` and `edit`,
/// and `apply_patch`, which the live `auto` model is offered in their place (1.0.87) and which
/// `--allow-tool=write` was measured to grant. `bash` is not here: the help files it under a kind
/// of its own ([`SHELL_PERMISSION`]).
pub fn is_write_tool(native: &str) -> bool {
    matches!(native, "create" | "edit" | "apply_patch")
}

/// The `--allow-tool` kind that grants the shell tool: `shell(command:*?)`, where *"if the command
/// is omitted, all shell commands are allowed"* (1.0.83 `copilot help permissions`, from the
/// installed `app.js`). Compiled only when the declaration reaches [`is_shell_tool`].
pub const SHELL_PERMISSION: &str = "shell";

/// Is this copilot-native tool name one [`SHELL_PERMISSION`] is required for?
pub fn is_shell_tool(native: &str) -> bool {
    native == "bash"
}

/// The model-facing spelling of one of marion's tools: `<alias>-<tool>`. Measured in the request
/// body's `tools[].function.name` and in the stream's `toolName`
/// (`copilot-write-then-report.provider-request-1.json`).
pub fn model_tool_name(alias: &str, tool: &str) -> String {
    format!("{alias}-{tool}")
}

/// The `--allow-tool` pattern for one of marion's tools: `<alias>(<tool>)`, the
/// `<mcp-server-name>(tool-name?)` kind from `copilot help permissions`.
///
/// **The model-facing name is not a pattern.** `--allow-tool=marion-report` was measured to grant
/// nothing — the call was `denied` exactly as with no flag at all — so an adapter that reused the
/// spelling it compiles into `--available-tools` here would open the availability axis and leave
/// the permission axis shut, silently. See the module docs.
pub fn permission_pattern(alias: &str, tool: &str) -> String {
    format!("{alias}({tool})")
}

/// `$COPILOT_HOME` for a node: a directory under marion's own config dir, never `~/.copilot`.
pub fn home(config_dir: &Path) -> PathBuf {
    config_dir.join(HOME_DIR)
}

/// Where [`mcp_config_json`] is written, named by `--additional-mcp-config @<path>`.
pub fn mcp_config_path(config_dir: &Path) -> PathBuf {
    config_dir.join(MCP_CONFIG_FILE)
}

/// The `--additional-mcp-config` document: the same shape as `~/.copilot/mcp-config.json`, which
/// it *augments* for one session rather than replacing.
///
/// `"tools": ["*"]` is load-bearing: it is the server's tool allowlist, and the key is required —
/// without it the server's tools are not exposed to the model. `type: "stdio"` with `command` as a
/// string and `args` as an array is the shape the CLI's own `copilot mcp add` writes.
///
/// `ready_file` is `None` on this surface, **and copilot needs none.** Measured: the CLI holds
/// turn one until every declared MCP server has finished `initialize` + `tools/list`
/// (`session.mcp_servers_loaded` precedes `user.message` in every capture), with a 60 s ceiling
/// after which it proceeds tool-less and says so in that frame (`status: "failed"`). That is the
/// gate §6.1 step 8 makes marion build for Claude Code, built into the harness.
pub fn mcp_config_json(b: &BridgeEnv) -> Value {
    MCP_SERVERS.json(b)
}

/// The `--additional-mcp-config` document's shape: a typed stdio entry offering every tool the
/// server lists, pretty-printed.
pub const MCP_SERVERS: McpServers = McpServers {
    typed: true,
    nested: None,
    tools: &["*"],
    pretty: true,
};

/// GitHub Copilot CLI 1.0.83, headless `-p` (fixture `tests/fixtures/s24/`).
///
/// The second harness after Claude Code where **both** of §3.1's axes are marion's to set
/// (`PromptSpec::available` and `::allow`), and the first where the two axes spell the
/// same tool differently — see the module docs. Everything else is the `LaunchOnly`
/// shape gemini and opencode take: the prompt rides argv, the declaration is a document, and the
/// stream is read after the fact.
#[derive(Debug, Clone, Copy, Default)]
pub struct CopilotAdapter;

impl CopilotAdapter {
    /// Marion's verbs out of [`LaunchSpec::allowed_tools`], which arrive in **this harness's**
    /// model-facing spelling (`marion-report`) because `run_spawn` compiles them through
    /// [`HarnessAdapter::marion_tool_name`].
    ///
    /// **Refused by name when they do not**, rather than passed through: copilot is the one
    /// `LaunchOnly` harness that compiles this list into a flag, and a list in another harness's
    /// spelling would compile to `--available-tools=mcp__marion__spawn`, which names no copilot
    /// tool and leaves the node with none of marion's verbs, at exit 0. That is the shape a root
    /// would take today — `root::ROOT_VERBS` is spelled for Claude Code — and a refusal
    /// here is what keeps it from being a silent one.
    fn marion_verbs(spec: &LaunchSpec) -> Result<Vec<String>, HarnessError> {
        let prefix = model_tool_name(MCP_ALIAS, "");
        spec.allowed_tools
            .iter()
            .map(|t| {
                t.strip_prefix(prefix.as_str())
                    .filter(|verb| !verb.is_empty())
                    .map(str::to_string)
                    .ok_or(HarnessError::MissingInput {
                        harness: Harness::Copilot,
                        what: "allowed_tools must carry marion's verbs in this harness's own \
                               spelling (`marion-<verb>`, from `marion_tool_name`); a list in \
                               another harness's spelling would compile into --available-tools \
                               and grant the node none of marion's tools, silently",
                    })
            })
            .collect()
    }
}

impl HarnessAdapter for CopilotAdapter {
    fn harness(&self) -> Harness {
        Harness::Copilot
    }

    /// Both of §3.1's axes, in copilot's two spellings (the module docs).
    ///
    /// `tools` is `--available-tools`: what the model **sees** — marion's verbs plus the declared
    /// built-ins. `allowed` is `--allow-tool`: what runs **without a prompt** — `<alias>(<verb>)`
    /// for each of marion's verbs, plus the kind `write` when the declaration reaches a
    /// file-writing built-in. §3.1's *"the same list, plus marion's own"*, in the pattern grammar
    /// rather than the tool grammar. **`view` adds nothing here, and that is measured**: with only
    /// `marion(report)` granted, a `view` call ran (`tests/fixtures/s24/README.md`, item 4).
    fn axes(&self, spec: &LaunchSpec) -> Result<spec::Axes, HarnessError> {
        let native = self.native_tools(spec)?;
        let mut tools = spec.allowed_tools.clone();
        tools.extend(native.iter().cloned());
        let mut allowed: Vec<String> = Self::marion_verbs(spec)?
            .iter()
            .map(|verb| permission_pattern(MCP_ALIAS, verb))
            .collect();
        if native.iter().any(|t| is_write_tool(t)) {
            allowed.push(WRITE_PERMISSION.into());
        }
        if native.iter().any(|t| is_shell_tool(t)) {
            allowed.push(SHELL_PERMISSION.into());
        }
        Ok(spec::Axes {
            tools,
            allowed,
            mode: None,
        })
    }
}

/// This row's entry in [`crate::adapter::ROWS`].
pub const ROW: Row = Row {
    spec: &SPEC,
    serve: Serve::Code(|_| Ok(Box::new(CopilotAdapter))),
};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The four s24 captures this module's claims rest on, verbatim (paths and ids redacted).
    const WRITE_THEN_REPORT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s24/copilot-write-then-report.stdout.jsonl"
    ));
    const CREATE_DENIED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s24/copilot-create-denied-without-grant.stdout.jsonl"
    ));
    const REPORT_ISERROR: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s24/copilot-report-iserror.stdout.jsonl"
    ));
    const PROVIDER_500: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s24/copilot-provider-500.stdout.jsonl"
    ));

    use marion_core::contract::AgentId;

    use crate::auth::Auth;
    use crate::invocation::Invocation;
    use crate::spec::{Axes, Fields, Shape, render};
    use crate::stream::{CallOutcome, MarionCall, StreamOutcome};

    /// A canned node as the adapter's axes and fields hooks shape it: marion's verb on both axes
    /// in their two spellings, the declaration document as the `@`-prefixed reference the flag
    /// reads. The hooks' refusals are pinned in `adapter::tests`; these tests pin **the row**.
    fn spec() -> Fields {
        Fields {
            cwd: "/tmp/wt".into(),
            config_dir: "/tmp/cfg".into(),
            auth: Auth::Canned,
            prompt: "do the task".into(),
            model: Some("canned-1".into()),
            base_url: Some("http://127.0.0.1:8099/v1".into()),
            api_key: Some("sk-fake".into()),
            axes: Axes {
                tools: vec!["marion-report".into()],
                allowed: vec!["marion(report)".into()],
                mode: None,
            },
            mcp_config: Some("@/tmp/cfg/mcp.json".into()),
            ..Fields::default()
        }
    }

    fn live_spec() -> Fields {
        Fields {
            base_url: None,
            api_key: None,
            auth: Auth::Inherited,
            ..spec()
        }
    }

    fn compile_prompt(f: &Fields) -> Invocation {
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
            agent_type: "copilot".into(),
            depth: 1,
            node_token: None,
            ready_file: None,
        }
    }

    fn env_of(inv: &Invocation, k: &str) -> Option<String> {
        inv.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    }

    /// The row's grammar, read in copilot's own spelling of marion's tools.
    fn parse_stream(s: &str) -> StreamOutcome {
        crate::grammar::parse_stream(&STREAM, s, &model_tool_name(MCP_ALIAS, ""))
    }

    fn marion_calls(s: &str) -> Vec<MarionCall> {
        crate::grammar::marion_calls(&STREAM, s, &model_tool_name(MCP_ALIAS, ""))
    }

    #[test]
    fn the_prompt_is_the_argument_to_p_and_the_output_is_jsonl() {
        let inv = compile_prompt(&spec());
        assert_eq!(inv.program, "copilot");
        assert_eq!(&inv.args[..2], ["-p", "do the task"]);
        let f = inv
            .args
            .iter()
            .position(|a| a == "--output-format")
            .unwrap();
        assert_eq!(inv.args[f + 1], "json");
        let c = inv.args.iter().position(|a| a == "-C").unwrap();
        assert_eq!(inv.args[c + 1], "/tmp/wt");
        assert_eq!(inv.cwd, PathBuf::from("/tmp/wt"));
    }

    /// Measured: `--allow-tool=marion-report` grants nothing, `--allow-tool=marion(report)` grants
    /// the call. The two axes take two spellings and the argv must carry each in its own.
    #[test]
    fn the_two_axes_are_compiled_as_two_flags_in_two_spellings() {
        // A declared `write` is `create` on the availability axis and the kind `write` on the
        // permission axis; marion's own verb is `marion-report` on one and `marion(report)` on
        // the other.
        let inv = compile_prompt(&Fields {
            axes: Axes {
                tools: vec!["marion-report".into(), "create".into()],
                allowed: vec!["marion(report)".into(), "write".into()],
                mode: None,
            },
            ..spec()
        });
        assert!(
            inv.args
                .contains(&"--available-tools=marion-report,create".to_string()),
            "{:?}",
            inv.args
        );
        assert!(
            inv.args
                .contains(&"--allow-tool=marion(report)".to_string())
        );
        assert!(inv.args.contains(&"--allow-tool=write".to_string()));
        assert!(
            !inv.args.iter().any(|a| a == "--allow-tool=marion-report"),
            "the model-facing spelling is not a permission pattern and grants nothing"
        );
        assert!(
            !inv.args.iter().any(|a| a.starts_with("--allow-all")),
            "marion never compiles the blanket grant"
        );
    }

    /// `--available-tools=` with nothing after it disables nothing (measured), so an empty list
    /// compiles no flag rather than a flag that claims a constraint.
    #[test]
    fn an_empty_availability_list_compiles_no_flag_rather_than_an_empty_one() {
        let inv = compile_prompt(&Fields {
            axes: Axes::default(),
            ..spec()
        });
        assert!(
            !inv.args.iter().any(|a| a.starts_with("--available-tools")),
            "{:?}",
            inv.args
        );
        assert!(!inv.args.iter().any(|a| a.starts_with("--allow-tool")));
    }

    #[test]
    fn the_mcp_document_is_named_with_the_at_prefix_the_flag_reads_a_file_through() {
        let inv = compile_prompt(&spec());
        let i = inv
            .args
            .iter()
            .position(|a| a == "--additional-mcp-config")
            .unwrap();
        assert_eq!(inv.args[i + 1], "@/tmp/cfg/mcp.json");
        let none = compile_prompt(&Fields {
            mcp_config: None,
            ..spec()
        });
        assert!(!none.args.iter().any(|a| a == "--additional-mcp-config"));
    }

    /// The repository's own instructions are kept out of a canned node, whose prompt is the
    /// whole of its instructions, and apply on the operator's own login. The built-in GitHub MCP
    /// server is off under every auth: its tools are hidden from the model either way.
    #[test]
    fn the_repos_own_instructions_are_kept_out_of_a_canned_node_and_the_builtin_mcp_of_every() {
        let canned = compile_prompt(&spec());
        let live = compile_prompt(&Fields {
            auth: Auth::Inherited,
            base_url: None,
            api_key: None,
            ..spec()
        });
        let has = |inv: &Invocation, s: &str| inv.args.iter().any(|a| a == s);
        assert!(has(&canned, "--no-custom-instructions"));
        assert!(!has(&live, "--no-custom-instructions"));
        assert!(has(&canned, "--disable-builtin-mcps"));
        assert!(has(&live, "--disable-builtin-mcps"));
    }

    /// The whole BYOK block, and the relocated home, under canned; the base URL verbatim in its
    /// `…/v1` form because the CLI appends `/chat/completions` itself.
    #[test]
    fn a_canned_node_is_pointed_at_marions_endpoint_by_env_and_relocated() {
        let inv = compile_prompt(&spec());
        assert_eq!(env_of(&inv, HOME_ENV).as_deref(), Some("/tmp/cfg/home"));
        assert_eq!(
            env_of(&inv, PROVIDER_BASE_URL_ENV).as_deref(),
            Some("http://127.0.0.1:8099/v1")
        );
        assert_eq!(env_of(&inv, PROVIDER_TYPE_ENV).as_deref(), Some("openai"));
        assert_eq!(
            env_of(&inv, PROVIDER_WIRE_API_ENV).as_deref(),
            Some("completions")
        );
        assert_eq!(
            env_of(&inv, PROVIDER_API_KEY_ENV).as_deref(),
            Some("sk-fake")
        );
        assert_eq!(env_of(&inv, OFFLINE_ENV).as_deref(), Some("true"));
        assert_eq!(env_of(&inv, AUTO_UPDATE_ENV).as_deref(), Some("false"));
        assert!(
            env_of(&inv, "HOME").is_none(),
            "HOME stays: the launcher resolves its platform package under ~/Library/Caches"
        );
    }

    /// Live mode is a removal: the home stays the operator's, no provider is named, and the one
    /// survivor is the auto-update switch, which was never isolation.
    #[test]
    fn a_live_node_drops_the_home_relocation_and_the_whole_provider_block() {
        let inv = compile_prompt(&live_spec());
        for k in [
            HOME_ENV,
            PROVIDER_BASE_URL_ENV,
            PROVIDER_TYPE_ENV,
            PROVIDER_WIRE_API_ENV,
            PROVIDER_API_KEY_ENV,
            OFFLINE_ENV,
        ] {
            assert!(
                env_of(&inv, k).is_none(),
                "{k} must be dropped under --live"
            );
        }
        assert_eq!(env_of(&inv, AUTO_UPDATE_ENV).as_deref(), Some("false"));
        // And the argv is the same argv but the canned-only switch: the axes and the MCP route do
        // not depend on auth.
        let mut canned = compile_prompt(&spec()).args;
        canned.retain(|a| a != "--no-custom-instructions");
        assert_eq!(inv.args, canned);
    }

    /// Gated on the mode, not only on the value: a live spec handed an endpoint pushes none.
    #[test]
    fn a_live_spec_that_carries_an_endpoint_still_pushes_none() {
        let inv = compile_prompt(&Fields {
            auth: Auth::Inherited,
            ..spec()
        });
        assert!(env_of(&inv, PROVIDER_BASE_URL_ENV).is_none());
        assert!(env_of(&inv, PROVIDER_API_KEY_ENV).is_none());
        assert!(env_of(&inv, HOME_ENV).is_none());
    }

    #[test]
    fn the_model_is_carried_by_the_flag_and_recorded_from_it() {
        let inv = compile_prompt(&spec());
        let i = inv.args.iter().position(|a| a == "--model").unwrap();
        assert_eq!(inv.args[i + 1], "canned-1");
        assert_eq!(inv.model.as_deref(), Some("canned-1"));
        let none = compile_prompt(&Fields {
            model: None,
            ..live_spec()
        });
        assert!(!none.args.iter().any(|a| a == "--model"));
        assert_eq!(none.model, None);
    }

    #[test]
    fn the_two_spellings_of_one_tool() {
        assert_eq!(model_tool_name(MCP_ALIAS, "report"), "marion-report");
        assert_eq!(permission_pattern(MCP_ALIAS, "report"), "marion(report)");
        assert!(is_write_tool("create"));
        assert!(is_write_tool("edit"));
        assert!(is_write_tool("apply_patch"));
        assert!(!is_write_tool("view"));
        assert!(
            !is_write_tool("bash"),
            "shell redirection is not a grant marion makes"
        );
    }

    /// The document `--additional-mcp-config` reads: the CLI's own `mcp-config.json` shape, with
    /// the bridge's identity in `env` and `tools: ["*"]` exposing the server's tools.
    #[test]
    fn the_mcp_document_carries_the_nodes_identity_in_the_clis_own_shape() {
        let mut b = bridge();
        b.node_token = Some("tok".into());
        let v = mcp_config_json(&b);
        let m = &v["mcpServers"]["marion"];
        assert_eq!(m["type"], json!("stdio"));
        assert_eq!(m["command"], json!("/bin/marion-supervisor"));
        assert_eq!(m["args"], json!(["mcp"]));
        assert_eq!(m["tools"], json!(["*"]));
        let e = &m["env"];
        assert_eq!(e["MARION_AGENT_ID"], json!("019f-child"));
        assert_eq!(e["MARION_AGENT_TYPE"], json!("copilot"));
        assert_eq!(e["MARION_DEPTH"], json!("1"));
        assert_eq!(e["MARION_REPO"], json!("/repo"));
        assert_eq!(e["MARION_STATE_DIR"], json!("/state"));
        assert_eq!(e["MARION_BASE_URL"], json!("http://127.0.0.1:8099/v1"));
        assert!(
            e.get("MARION_NODE_TOKEN").is_none(),
            "the token never rides argv's document"
        );
        assert!(
            e.get("MARION_READY_FILE").is_none(),
            "no marker on this surface: the CLI holds turn one for its MCP servers itself"
        );
    }

    #[test]
    fn an_absent_base_url_or_token_is_omitted_not_written_empty() {
        let mut b = bridge();
        b.base_url = None;
        let e = &mcp_config_json(&b)["mcpServers"]["marion"]["env"];
        assert!(e.get("MARION_BASE_URL").is_none());
        assert!(e.get("MARION_NODE_TOKEN").is_none());
    }

    #[test]
    fn the_paths_sit_under_marions_config_dir() {
        assert_eq!(home(Path::new("/cfg")), PathBuf::from("/cfg/home"));
        assert_eq!(
            mcp_config_path(Path::new("/cfg")),
            PathBuf::from("/cfg/mcp.json")
        );
    }

    /// A real run: `create` granted through `write`, then `marion-report` answered `recorded`.
    #[test]
    fn a_report_is_read_off_the_execution_start_frame_in_copilots_own_spelling() {
        let out = parse_stream(WRITE_THEN_REPORT);
        assert_eq!(
            out.narrative.as_deref(),
            Some("Wrote the matrix marker under src/ and reported back.")
        );
        assert_eq!(out.failure, None, "the call succeeded and the run exited 0");
        assert!(out.result_commits.is_empty());
        assert!(out.file_change_paths.is_empty(), "git is the authority");
        // The spelling is load-bearing: no other harness's name for the tool appears.
        assert!(!WRITE_THEN_REPORT.contains("mcp__marion__report"));
        assert!(!WRITE_THEN_REPORT.contains("marion_report"));
    }

    /// **S24's headline hazard**: a `report` the bridge answered `isError: true` — and a `report`
    /// denied for want of a grant — both end the run at `exitCode: 0`. The stream is the only place
    /// either failure is described.
    #[test]
    fn a_report_that_ended_in_error_is_a_failure_even_though_the_run_exited_zero() {
        for (label, stream, expect) in [
            (
                "isError",
                REPORT_ISERROR,
                "MCP server 'marion': refused: not authorized",
            ),
            (
                "denied",
                CREATE_DENIED,
                "Permission denied and could not request permission from user",
            ),
        ] {
            assert!(
                stream.contains(r#""exitCode":0"#),
                "{label}: the hazard's premise"
            );
            let out = parse_stream(stream);
            assert_eq!(
                out.narrative.as_deref(),
                Some("Wrote the matrix marker under src/ and reported back."),
                "{label}: the call was still made, and what it said is still the child's words"
            );
            let failure = out
                .failure
                .unwrap_or_else(|| panic!("{label}: must be a failure"));
            assert!(failure.contains(expect), "{label}: {failure}");
        }
    }

    /// The CLI's own failure claim, and the exit code it comes with.
    #[test]
    fn a_provider_failure_is_read_off_session_error() {
        let out = parse_stream(PROVIDER_500);
        assert_eq!(out.narrative, None, "no call was ever made");
        let failure = out.failure.expect("session.error is a failure");
        assert!(failure.contains("retried 5 times"), "{failure}");
        assert!(failure.contains("500"), "{failure}");
    }

    #[test]
    fn a_nonzero_result_exit_code_is_a_failure_when_nothing_more_specific_was_said() {
        let out = parse_stream(r#"{"type":"result","exitCode":1}"#);
        assert_eq!(
            out.failure.as_deref(),
            Some("copilot's result frame reported exitCode 1")
        );
        assert_eq!(
            parse_stream(r#"{"type":"result","exitCode":0}"#).failure,
            None
        );
    }

    /// The verb comes off `toolName` with the `marion-` prefix stripped, and the verdict off the
    /// completion with the same `toolCallId`. Native tools are not marion calls.
    #[test]
    fn marion_calls_are_paired_to_their_completions_by_tool_call_id() {
        assert_eq!(
            marion_calls(WRITE_THEN_REPORT),
            vec![MarionCall {
                verb: "report".into(),
                outcome: CallOutcome::Answered,
            }],
            "the `create` call is copilot's own and is not counted"
        );
        assert_eq!(
            marion_calls(REPORT_ISERROR),
            vec![MarionCall {
                verb: "report".into(),
                outcome: CallOutcome::Refused(
                    "MCP server 'marion': refused: not authorized".into()
                ),
            }]
        );
        assert_eq!(
            marion_calls(CREATE_DENIED)[0].outcome,
            CallOutcome::Refused(
                "Permission denied and could not request permission from user".into()
            )
        );
    }

    #[test]
    fn a_call_whose_completion_never_arrived_is_unknown() {
        let stream = r#"{"type":"tool.execution_start","data":{"toolCallId":"c1","toolName":"marion-spawn","arguments":{}}}"#;
        assert_eq!(
            marion_calls(stream),
            vec![MarionCall {
                verb: "spawn".into(),
                outcome: CallOutcome::Unknown,
            }]
        );
        assert_eq!(marion_calls(PROVIDER_500), vec![]);
    }
}

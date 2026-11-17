//! The goose adapter — the headless `run -t` surface (fixture `tests/fixtures/s26/`).
//!
//! Measured against **goose 1.49.0** on 2026-09-05, every probe against a canned local OpenAI
//! Chat Completions endpoint at $0.00. The shape is gemini's and copilot's: marion compiles argv +
//! env, starts the process, and reads its JSONL. There is no channel to steer a turn, so control is
//! `LaunchOnly` and the prompt rides `-t`.
//!
//! What is *not* like the other five, and is the content of this module:
//!
//! - **The declaration is one argv token, and goose persists it.** `--with-extension
//!   "<name>:<ENV=v …> <command> <args…>"` declares a stdio MCP server; the string is split on
//!   whitespace, and every `ENV=v` pair before the command is stored **verbatim** in goose's
//!   session store (`goose session list --format json` prints them back; even a `--no-session`
//!   run touches the store's WAL). So [`extension_declaration`] carries the bridge's identity and
//!   nothing secret, and the node token — where marion minted one — rides the process environment
//!   instead, which the extension child **inherits** (`goose-env-inherit.mcp.jsonl`).
//! - **The built-in extension is the availability axis, as one unit.** `--no-profile` is the only
//!   way to load nothing but marion: with an empty config dir and no flag goose still loads five
//!   extensions and offers nineteen tools. `--with-builtin developer` adds `edit`, `shell`,
//!   `write`, `tree` and `read_image` together — there is no per-tool grant — so a `write`
//!   declaration compiles the whole extension, and `read` is refused rather than answered with an
//!   extension that also carries `shell`.
//! - **Headless approval is `auto` or nothing.** `GOOSE_MODE=approve` aborts the run at exit 1
//!   after the `toolRequest` frame; `chat` withholds every call; unset behaves as `auto`. marion
//!   states `auto` rather than leaning on a default, and on 1.52.0 (S37,
//!   `tests/fixtures/s37-goose-mode/`) the statement is what keeps an operator's own config from
//!   deciding: unset, a write-granted child writes; with `GOOSE_MODE: approve` in the config a live
//!   node reads, it aborts at exit 1; the env wins over that config.
//! - **Neither fault is an exit code.** An `isError: true` MCP result arrives as
//!   `toolResult.status: "success"` with `value.isError: true`, the model gets another turn, exit
//!   0. A provider 500 is four retries, then an ordinary assistant `message` beginning `Ran into
//!   this error:` and a zero-token `complete`, exit 0 — the stream has no error frame at all, so
//!   the only honest reading of a provider fault is the report that never came.
//! - **`GOOSE_CONFIG_DIR` does nothing on 1.49.0.** `HOME` is the isolation: it relocates
//!   `~/.config/goose`, the sqlite session store and the request-dump logs together.

use marion_core::agent_type;
use marion_core::harness::Harness;
use marion_core::provider::Wire;

use crate::adapter::{DataAdapter, Row, Serve};
use crate::env_filter::LoginEnv;
use crate::grammar::{
    ActivityRule, CallShape, Cond, ErrorRule, Failure, ModelName, Name, OnRefusedReport, Pairing,
    StreamGrammar, TextUnit, ToolUnit, UsageFold, UsageRule, Verdict, Where,
};
pub use crate::mcp_bridge::BridgeEnv;
use crate::spec::{
    AbortVerb, Aborts, Advertised, Approval, Arg, AxesRule, Body, Boot, BootDialogs, CommandLine,
    Constraint, Deliveries, Env, Field, HarnessSpec, LiveDeclaration, McpRoute, McpRoutes,
    ModelForm, Modes, Need, Push, ReadOnly, Readiness, Remembers, Requirement, Spelling, Surfaces,
    TokenCarrier, TokenCarriers, ToolSpelling, TurnDelivery, UpdatePolicy, Val, When, WireRecipe,
};

/// `$HOME`'s name under the node's config dir — one spelling for [`SPEC`]'s env row and [`home`].
const HOME_DIR: &str = "home";

/// goose's row. Measured against 1.49.0 on 2026-09-05 (`tests/fixtures/s26/`), every probe against
/// a canned local OpenAI Chat Completions endpoint at $0.00.
///
/// **Live mode is a removal.** The home relocation and the whole provider block go together: they
/// exist to point a node at marion's endpoint without touching the operator's `~/.config/goose`,
/// and a live node's premise is the opposite. The survivors — `GOOSE_MODE=auto` and a `GOOSE_MODEL`
/// where the launch names one — are launch requirements, not isolation.
pub const SPEC: HarnessSpec = HarnessSpec {
    harness: Harness::Goose,
    surfaces: Surfaces::LaunchOnly,
    program: Some("goose"),
    // Runs any vendor's model.
    vendor: None,
    verified: &["1.49.0", "1.50.0", "1.51.0", "1.52.0"],
    argv: &[
        Arg::RefuseUntrustedAnyAuth,
        Arg::Lit("run"),
        Arg::Flag("-t", Field::Prompt),
        Arg::Lit("--output-format"),
        Arg::Lit("stream-json"),
        // Without `-q` a three-line banner precedes the JSONL **on stdout**.
        Arg::Lit("-q"),
        // No session row for a node whose id marion cannot read back anyway (see `resume`).
        Arg::Lit("--no-session"),
        // Nothing but marion, measured: the alternative is nineteen tools from five extensions.
        // **Under every auth, the operator's own login included**: goose has no per-tool grant,
        // so the profile's extensions (`developer` among them) would hand a read-only node
        // `write` and `shell`. `--with-builtin` below is the one way a grant adds tools.
        Arg::Lit("--no-profile"),
        // The built-in extension a `write` declaration compiles; nothing under the default mode.
        Arg::Flag("--with-builtin", Field::Mode),
        Arg::Flag("--with-extension", Field::McpConfig),
    ],
    pane: None,
    env: &[
        Env {
            key: HOME_ENV,
            val: Val::Under(HOME_DIR),
            when: When::Overlay,
        },
        // goose reads the XDG base dirs over `HOME`, so an operator's own would pull the node's
        // config, sessions and logs back into their home. Each is pinned under the node's.
        Env {
            key: "XDG_CONFIG_HOME",
            val: Val::Under("home/.config"),
            when: When::Overlay,
        },
        Env {
            key: "XDG_DATA_HOME",
            val: Val::Under("home/.local/share"),
            when: When::Overlay,
        },
        Env {
            key: "XDG_STATE_HOME",
            val: Val::Under("home/.local/state"),
            when: When::Overlay,
        },
        Env {
            key: "XDG_CACHE_HOME",
            val: Val::Under("home/.cache"),
            when: When::Overlay,
        },
        Env {
            key: PROVIDER_ENV,
            val: Val::Lit(PROVIDER),
            when: When::Overlay,
        },
        // Present or absent: a live launch that names no model leaves the operator's own.
        Env {
            key: MODEL_ENV,
            val: Val::Field(Field::Model),
            when: When::Always,
        },
        Env {
            key: HOST_ENV,
            val: Val::Field(Field::BaseUrl),
            when: When::Overlay,
        },
        // Together with the host: marion's `…/v1` base plus this is `/v1/chat/completions`.
        Env {
            key: BASE_PATH_ENV,
            val: Val::Lit(BASE_PATH),
            when: When::Overlay,
        },
        Env {
            key: API_KEY_ENV,
            val: Val::Field(Field::ApiKey),
            when: When::Overlay,
        },
        // `approve` aborts a headless run at exit 1; `chat` withholds every call. Stated, not left
        // to the default: a canned node's fresh home would run tools unset (S37), but a live node
        // reads the operator's config.yaml, and a `GOOSE_MODE` there decides unless this does.
        Env {
            key: MODE_ENV,
            val: Val::Lit(AUTO_MODE),
            when: When::Always,
        },
    ],
    stream: Some(&STREAM),
    // `write` → the developer extension's `write` (`goose-with-builtin-developer.provider-request-1.json`),
    // and `edit` and `bash` → the same extension's `edit` and `shell` (s26 item: `--with-builtin
    // developer` gives exactly `edit read_image shell tree write`). `read` is absent on purpose: the
    // extension has no read-only tool, and the `--with-builtin` it would compile carries `shell`
    // and `write` too. Beside `write`, `edit` or `bash` that same extension is already granted, and
    // its `shell` and `tree` read, so there `read` is satisfied by it (`read_granted_by`).
    tool_names: &[
        (agent_type::TOOL_WRITE, "write"),
        (agent_type::TOOL_EDIT, "edit"),
        (agent_type::TOOL_BASH, "shell"),
    ],
    read_granted_by: &[
        agent_type::TOOL_WRITE,
        agent_type::TOOL_EDIT,
        agent_type::TOOL_BASH,
    ],
    // `<extension>__<tool>`, a double underscore and no `mcp` prefix — measured in `tools[]` and in
    // `toolCall.value.name` (`goose-report.stdout.jsonl`).
    spelling: Spelling::Fixed(ToolSpelling::ServerDoubleUnderscoreTool),
    // One argv token in both modes; the needle is the extension's `<name>:` prefix.
    mcp: McpRoutes {
        canned: McpRoute::Argv(EXTENSION_KEY),
        live: McpRoute::Argv(EXTENSION_KEY),
    },
    live_declaration: Some(LiveDeclaration::ArgvInline {
        flag: "--with-extension",
        key: EXTENSION_KEY,
        body: Body::CommandLine(EXTENSION),
    }),
    // goose persists every `ENV=v` pair of the `--with-extension` token in its session store, so
    // the token rides the process environment in both modes; the extension child inherits it.
    // [`extension_declaration`] says why the declaration cannot carry it.
    // Any provider goose is configured for, by its key.
    files: &[],
    overlay_documents: &[],
    // 1.54.0: every directory under `.agents/plugins/` is a plugin, enabled on discovery and
    // recorded `enabled: true` in the user's `config.yaml`, and its `hooks/hooks.json` command
    // hooks run from the cwd even under `--no-profile` (measured: a planted SessionStart and
    // UserPromptSubmit hook both fired with `GOOSE_PATH_ROOT` in scratch). A relocated home keeps
    // none of it out and goose has no trust gate, so any launch in an untrusted repository
    // holding it is refused ([`Arg::RefuseUntrustedAnyAuth`]).
    repo_config: &[".agents/plugins"],
    login_env: LoginEnv {
        login: &[],
        any_provider: true,
    },
    token: TokenCarriers::both(TokenCarrier::InheritedEnv {
        note: "s26 on 1.49.0: the `--with-extension` child inherits the process environment \
               (`goose-env-inherit.mcp.jsonl`)",
    }),
    // On goose the built-in extension **is** the constraint: recorded in both states, because a
    // node that ran with no builtin ran under a real one.
    constraint: Constraint::Mode {
        prefix: "with-builtin:",
        default: NO_BUILTIN,
        allowed: None,
    },
    // `--resume -n <name>` / `--resume --session-id <id>` exist on 1.49.0, but no frame of the
    // stream carries the id (`goose-session-first.stdout.jsonl` is byte-identical to the
    // no-session run), so marion has nothing to hand back and a resume is refused by name.
    resume: None,
    prompt_specials: &[],
    // goose 1.49.0 does not update itself: `goose update` is an explicit subcommand (`--help`:
    // "Update the goose CLI version"; its strings carry the Sigstore-verified replace path and
    // nothing else), the binary contains no check-for-update, "new version" or "update
    // available" text, and its `GOOSE_*` variable list has no update entry. There is nothing to
    // switch off, and the row says so rather than inventing a variable.
    // 1.55.0 adds `goose plugin install --auto-update`: at most once per interval, a git-sourced
    // plugin so marked is refreshed when goose collects plugin skills (`crates/goose/src/plugins/
    // mod.rs`, `auto_update_plugins_at_root`). That changes plugin files, never the binary.
    updates: UpdatePolicy::Never {
        note: "1.49.0 never updates itself on `run`/`session`: no update check in the binary's \
               strings, no `GOOSE_*` update variable; `goose update` is explicit only. 1.55.0 \
               adds a git refresh of plugins installed with --auto-update; the binary still never \
               updates itself",
    },
    // Unmeasured: MCP's own logging notification, which this harness may show or drop.
    boot: Boot::Measured {
        cpu: std::time::Duration::from_millis(200),
        note: "flake-hunt, 2026-09-28, at the pinned release: the most CPU (user + system, `ps` sampled every 0.5 s) a canned `cross_product` node of this harness had spent when its first provider request was logged, over 5 nodes: 0.12 s.",
    },
    push: Push::McpLog,
    // `approve` aborts a headless run and `chat` withholds every call, so `auto` is stated (S26)
    // in the env — and `auto` approves everything, so the row declares that rather than a grant.
    approval: Approval::ApproveAll {
        note: "auto runs every tool the node is offered, which under --no-profile is marion's \
               and the declared builtins, unasked. S26 on 1.49.0: GOOSE_MODE=approve aborts at exit \
               1 after the toolRequest and chat withholds every call. S37 on 1.52.0 \
               (s37-goose-mode): unset, a fresh config runs marion's tool and a granted write \
               unasked, and conformance's P-approval ran `report` with the variable stripped, so \
               no grant of marion's is load-bearing. The row's env states GOOSE_MODE=auto because \
               `GOOSE_MODE: approve` in the operator's config.yaml aborts a headless run at exit 1 \
               and the env overrides it",
    },
    // s38 (1.52.0): no `write` declared compiles no `--with-builtin developer`, and the developer
    // extension carries every tool that writes. `GOOSE_MODE=chat` would withhold marion's
    // `report` too, so it is not the switch.
    read_only: ReadOnly::ToolsAxis {
        verified: true,
        note: "s38 on 1.52.0: without `--with-builtin developer` a scripted `write` is refused \
               (`Tool 'write' was not advertised for this model turn`), no file",
    },
    client_name: None,
    stderr_boilerplate: &[],
    delivery: Deliveries {
        headless: TurnDelivery::None {
            note: "S31 p0b/goose (1.51.0): `run --resume -n <name>` continues a session by a name \
                   the caller chooses, which needs this row's --no-session dropped; until it is, \
                   there is no second turn",
        },
        interactive: TurnDelivery::None {
            note: "goose's TUI was not measured (S31), and its native lane ships disabled",
        },
    },
    abort: Aborts {
        headless: AbortVerb::None {
            note: "launch-only: no channel after launch, and SIGINT mid-turn is unmeasured",
        },
        interactive: AbortVerb::None {
            note: "no interactive shape marion can type into was measured, so a cancel kills the \
                   node",
        },
    },
    boot_dialogs: BootDialogs {
        dialogs: &[],
        asks: &[],
        remembers: Remembers::Nothing,
        note: "goose's TUI was not measured",
    },
    wires: &[WireRecipe {
        wire: Wire::OpenAiChat,
        env: &[],
        keys: &[crate::spec::BEARER_BY_OVERLAY],
        note: "Chat Completions: `GOOSE_PROVIDER=openai` with `OPENAI_HOST`.",
    }],
    // No carrier: goose's credential location per directory is unmeasured.
    profile: None,
    note: "S26 on goose 1.49.0: the run -t surface, env-only provider selection, --no-profile \
           with --with-builtin developer as the one availability unit, the --with-extension token \
           as the declaration route with the bridge's environment inherited; harness_matrix's \
           goose cell runs this row end to end",
    requires: &[
        Requirement {
            modes: Modes::Overlay,
            need: Need::BaseUrl,
            why: "a canned node needs a provider base URL: without OPENAI_HOST the openai provider \
                   posts to the vendor's own endpoint",
        },
        Requirement {
            modes: Modes::Overlay,
            need: Need::Model,
            why: "an explicit model is mandatory: GOOSE_MODEL is how the openai provider is told what \
                   to name, it has no default, and marion will not guess one",
        },
        Requirement {
            modes: Modes::Inherited,
            need: Need::ModelOtherThan(agent_type::GOOSE_DEFAULT_MODEL),
            why: "that model name belongs to marion's canned test provider, which a run on your own \
                   login does not use. Pass a real model (-m <model>), or none to use the harness's \
                   own default",
        },
    ],
    held: None,
    // §3.1's availability axis, in the only form this harness has one: **a builtin, not a
    // list.** `mode` is `Some(developer)` exactly when the declaration names a developer-extension
    // tool, and `None` — no `--with-builtin`, nothing but marion — otherwise.
    axes: AxesRule::Mode {
        mode: DEVELOPER_BUILTIN,
        when_any: DEVELOPER_TOOLS,
        by_name: &[],
    },
    model: ModelForm::AsGiven,
    readiness: Readiness::Ungated,
    // Nothing measured through the `run -t` surface. S26 drove it to a tool call and back and
    // watched `isError`, a provider 500 and the three approval modes, none of which is one of
    // the ten; `--resume` exists on 1.49.0's `--help` and no frame carries the id it takes, so
    // nothing is claimed. §3.3: a `false` here is "not measured", and it degrades visibly.
    headless_lane: crate::spec::HeadlessLane::Own,
    advertised: Advertised::NONE,
    // Measured on 1.49.0 (`tests/fixtures/s26/`): under `--no-profile` the model is offered
    // marion's tools and nothing else; `write` arrives with `--with-builtin developer`.
    writes_without_grant: false,
    containment: crate::containment::ContainmentRule::ToolsOnly,
    os_sandbox: crate::os_sandbox::OsSandboxRule::Wrap {
        // Its log appender aborts the start when it cannot open `~/.local/state/goose` (measured).
        writes: &[crate::os_sandbox::WritePath::Home(".local/state/goose")],
    },
    read_only_modes: &[],
};

/// How a `goose run --output-format stream-json -q` stream is read (`tests/fixtures/s26/`).
///
/// Two frame types: `{"type":"message","message":{role, content[]}}` and a final
/// `{"type":"complete"}`. A call is a `toolRequest` item of an assistant message's `content[]`,
/// its result a `toolResponse` item of a later `user` message, paired by `id` — the provider's own
/// call id, quoted back. The verdict is `toolResult.value.isError`, **not** `toolResult.status`:
/// an `isError: true` answer was measured arriving under `status: "success"`.
///
/// **A provider fault has two shapes.** Through 1.52.0 a 429 or 500 is an assistant `message` whose
/// text begins `Ran into this error: ` and a `complete` with zero tokens, exit 0. 1.55.0 ends the
/// run with a top-level `type: error` frame instead, no `complete`, exit 1
/// (`tests/fixtures/conformance/goose-1.55.0/p-errors-*.jsonl`). Both are read as failures below:
/// the error frame by its type, the older text by its fixed opening.
pub const STREAM: StreamGrammar = StreamGrammar {
    call: Where {
        frame: &[Cond::Eq("/type", "message")],
        each: Some("/message/content"),
        unit: &[Cond::Eq("/type", "toolRequest")],
    },
    name: Name::Prefixed("/toolCall/value/name"),
    args: "/toolCall/value/arguments",
    pairing: Pairing::Separate {
        call_id: "/id",
        result: Where {
            frame: &[Cond::Eq("/type", "message")],
            each: Some("/message/content"),
            unit: &[Cond::Eq("/type", "toolResponse")],
        },
        result_id: "/id",
        verdict: Verdict::ErrorFlag {
            path: "/toolResult/value/isError",
            words: &["/toolResult/value/content", "/toolResult/error"],
            fallback: "the tool call failed without a message",
        },
    },
    refused_report: OnRefusedReport::Fail,
    failures: &[
        Failure::Frame {
            at: Where {
                frame: &[Cond::Eq("/type", "error")],
                each: None,
                unit: &[],
            },
            words: &["/error"],
            fallback: "the child's stream carried an error frame",
        },
        Failure::Frame {
            at: Where {
                frame: &[Cond::Eq("/type", "message")],
                each: Some("/message/content"),
                unit: &[
                    Cond::Eq("/type", "text"),
                    Cond::Prefix("/text", "Ran into this error: "),
                ],
            },
            words: &["/text"],
            fallback: "goose ran into a provider error",
        },
    ],
    // s26 and conformance P-errors: a refused key is a `type: error` frame. Through 1.52.0 a 429
    // or 500 is an assistant `text` block opening `Ran into this error: `, at exit 0, and nothing
    // else says so; 1.55.0 (`goose-1.55.0/p-errors-*.jsonl`) gives up after ~7 s with a
    // `type: error` frame and exit 1. The text rule stays for the listed releases before it.
    errors: &[
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "error")],
                each: None,
                unit: &[],
            },
            status: None,
            kind: None,
            attempt: None,
            words: &["/error"],
        },
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "message")],
                each: Some("/message/content"),
                unit: &[
                    Cond::Eq("/type", "text"),
                    Cond::Prefix("/text", "Ran into this error: "),
                ],
            },
            status: None,
            kind: None,
            attempt: None,
            words: &["/text"],
        },
    ],
    file_changes: None,
    // Each assistant `message` names the model goose asked its provider for, the configured
    // default included, in `metadata.inference.requestedModel` — the `model` of the request the
    // provider saw (`s26/goose-report.*`: `canned-1` in both; conformance 1.55.0 alike).
    model: Some(ModelName {
        at: Where {
            frame: &[Cond::Eq("/type", "message")],
            each: None,
            unit: &[],
        },
        path: "/message/metadata/inference/requestedModel",
    }),
    session: None,
    // The terminal `complete` frame (`s26/*.stdout.jsonl`) totals the run at the top level, with
    // `total_tokens` = input + output and the cache counters beside them. Its `input_tokens` is the
    // provider's prompt count, cache reads included (goose copies Chat Completions'
    // `prompt_tokens`): conformance P-activity on 1.55.0 read 547 for prompts of 221 and 326 that
    // held 25 cached.
    usage: Some(UsageRule {
        at: Where {
            frame: &[Cond::Eq("/type", "complete")],
            each: None,
            unit: &[],
        },
        input: "/input_tokens",
        output: "/output_tokens",
        cache_read: Some("/cache_read_input_tokens"),
        cache_write: Some("/cache_write_input_tokens"),
        reasoning: None,
        input_includes_cache: true,
        fold: UsageFold::Last,
        in_flight: None,
        // Conformance P-activity on 1.55.0: three requests, and `complete` totals the two that
        // offered tools. The third — no tools, the user's messages under a `BEGIN HINTS` header —
        // is goose naming its session, made under `--no-session` too, and the frame's total does
        // not include it. 1.52.0's figure left it out the same way.
        uncounted: Some(
            "goose's session-naming request (no tools, the user's messages only), one per run",
        ),
    }),
    // An assistant `message`'s content blocks (`s26/goose-report.stdout.jsonl`): `toolRequest` is a
    // call to any extension's tool, `text` the model's words.
    // No frame measured carrying the account's usage window.
    rate_limit: None,
    activity: Some(ActivityRule {
        calls: &[ToolUnit {
            at: Where {
                frame: &[Cond::Eq("/type", "message")],
                each: Some("/message/content"),
                unit: &[Cond::Eq("/type", "toolRequest")],
            },
            name: "/toolCall/value/name",
            args: "/toolCall/value/arguments",
            id: Some("/id"),
            shape: CallShape::Tool,
            end: None,
        }],
        text: &[TextUnit {
            at: Where {
                frame: &[
                    Cond::Eq("/type", "message"),
                    Cond::Eq("/message/role", "assistant"),
                ],
                each: Some("/message/content"),
                unit: &[Cond::Eq("/type", "text")],
            },
            path: "/text",
            joins: false,
        }],
    }),
};

/// Relocates `~/.config/goose` (config, `GOOSE_MODE`), the sqlite session store under
/// `~/.local/share/goose/sessions/` and the request-dump logs under `~/.local/state/goose/logs/`
/// — every one of which a run writes, `--no-session` or not. `GOOSE_CONFIG_DIR` was measured to
/// relocate nothing on 1.49.0 (`goose-info-paths.txt`). **Dropped under [`Auth::Inherited`](crate::Auth::Inherited)**:
/// relocating the home is exactly what hides the operator's own configuration.
pub const HOME_ENV: &str = "HOME";
/// Selects the provider by name; `openai` is the Chat Completions client. **Dropped under
/// [`Auth::Inherited`](crate::Auth::Inherited)**: a live node uses the operator's own.
pub const PROVIDER_ENV: &str = "GOOSE_PROVIDER";
/// The model the provider names in every request. Mandatory under canned: the `openai` provider
/// has no default, and marion will not guess one.
pub const MODEL_ENV: &str = "GOOSE_MODEL";
/// The origin the `openai` provider posts to — taken **verbatim**, with [`BASE_PATH_ENV`]
/// appended after a `/`. marion hands its `…/v1` form and a base path that completes it, rather
/// than deriving a bare origin, so the URL the provider sees is the one every other row proves.
pub const HOST_ENV: &str = "OPENAI_HOST";
/// The path appended to [`HOST_ENV`]; goose's default is `v1/chat/completions`
/// (`goose-provider-paths.txt`), which against marion's `…/v1` host would double the segment.
pub const BASE_PATH_ENV: &str = "OPENAI_BASE_PATH";
/// Sent as `Authorization: Bearer …`; never echoed by the CLI (grepped its logs). **Dropped under
/// [`Auth::Inherited`](crate::Auth::Inherited)**.
pub const API_KEY_ENV: &str = "OPENAI_API_KEY";
/// `auto` | `approve` | `chat` | `smart_approve`. Kept under **both** modes: it is what makes a
/// headless run run at all, not isolation.
pub const MODE_ENV: &str = "GOOSE_MODE";

/// See [`PROVIDER_ENV`].
pub const PROVIDER: &str = "openai";
/// See [`BASE_PATH_ENV`].
pub const BASE_PATH: &str = "chat/completions";
/// See [`MODE_ENV`].
pub const AUTO_MODE: &str = "auto";

/// The built-in extension a `write` declaration compiles: `edit`, `shell`, `write`, `tree`,
/// `read_image`, **unprefixed**, as one unit (`goose-with-builtin-developer.provider-request-1.json`).
pub const DEVELOPER_BUILTIN: &str = "developer";
/// The constraint's default: `--no-profile` and no `--with-builtin` — the model is offered
/// marion's tools and nothing else.
pub const NO_BUILTIN: &str = "none";

/// The MCP server alias, and the extension's name. The model-facing tool name is
/// `<alias>__<tool>`, so this string is literally half of `marion__report`.
pub const MCP_ALIAS: &str = crate::spec::MCP_ALIAS;

/// The prefix of the `--with-extension` token that names marion's server — the needle the argv
/// route is checked for.
pub const EXTENSION_KEY: &str = "marion:";

/// Is this goose-native tool name one the developer extension carries?
pub fn is_developer_tool(native: &str) -> bool {
    DEVELOPER_TOOLS.contains(&native)
}

/// The goose-native tools the developer extension carries ([`is_developer_tool`]).
pub const DEVELOPER_TOOLS: &[&str] = &["write", "edit", "shell", "tree", "read_image"];

/// `$HOME` for a node: a directory under marion's own config dir, never the operator's home.
pub fn home(config_dir: &std::path::Path) -> std::path::PathBuf {
    config_dir.join(HOME_DIR)
}

/// The `--with-extension` token: `marion:<ENV=v …> <bridge> <args…>`, whitespace-separated, which
/// is how goose reads it (`goose-report.meta.json`).
///
/// **The node token is not here.** goose stores every `ENV=v` pair of this string in its session
/// store verbatim (`goose-session-list.json`), and a capability token written to a sqlite file
/// under the node's own home is a token a later reader of that file holds. The row's carrier
/// ([`SPEC`]`.token`) withholds it from `b`, the declared bridge, and sets it on the process
/// environment, which the extension child inherits (`goose-env-inherit.mcp.jsonl`). Every other
/// pair is the node's identity and is stated here, so the declaration names the node the way every
/// other harness's document does.
///
/// Values with whitespace cannot be spelled in this grammar; the adapter refuses such a launch by
/// name before rendering ([`unspellable`]), so this function never has to.
pub fn extension_declaration(b: &BridgeEnv) -> String {
    EXTENSION.render(b)
}

/// The `--with-extension` grammar: the extension's name, then its command line, split on
/// whitespace.
pub const EXTENSION: CommandLine = CommandLine {
    head: EXTENSION_KEY,
    split_on_whitespace: true,
};

/// The first token of the declaration that whitespace would split in two — the bridge program,
/// one of its args, or a pair's value — or `None` when the whole string is spellable.
pub fn unspellable(b: &BridgeEnv) -> Option<String> {
    EXTENSION.unspellable(b)
}

/// goose 1.49.0, headless `run -t` (fixture `tests/fixtures/s26/`), served by its row alone.
///
/// The `LaunchOnly` shape gemini and copilot take, with gemini's kind of availability axis — a
/// mode, not a list: the developer extension is loaded whole or not at all — and a declaration
/// that is one argv token ([`EXTENSION`]) rather than a document. See the module docs for why the
/// bridge's node token rides the process environment and not that token.
pub const ADAPTER: DataAdapter = DataAdapter::of(&SPEC);

/// This row's entry in [`crate::adapter::ROWS`].
pub const ROW: Row = Row {
    spec: &SPEC,
    serve: Serve::Data,
};

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// goose's `complete` copies the provider's prompt count, cache reads included (P-activity on
    /// 1.55.0: 547 for prompts of 221 and 326 holding 25 cached).
    #[test]
    fn complete_s_input_is_read_without_its_cache_reads() {
        let frames = [serde_json::json!({"type": "complete", "input_tokens": 547,
            "output_tokens": 41, "cache_read_input_tokens": 25, "cache_write_input_tokens": 0,
            "total_tokens": 588})];
        let u = crate::grammar::usage(STREAM.usage.as_ref().unwrap(), &frames).unwrap();
        assert_eq!((u.input, u.output, u.cache_read), (522, 41, 25));
    }

    /// The s26 captures this module's claims rest on, verbatim (paths and ids redacted).
    const REPORT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s26/goose-report.stdout.jsonl"
    ));
    const REPORT_ISERROR: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s26/goose-report-iserror.stdout.jsonl"
    ));
    const PROVIDER_500: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s26/goose-provider-500.stdout.jsonl"
    ));
    const CHAT_MODE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s26/goose-chat-mode.stdout.jsonl"
    ));
    const APPROVE_MODE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/s26/goose-approve-mode.stdout.jsonl"
    ));

    use marion_core::contract::AgentId;

    use crate::auth::Auth;
    use crate::invocation::Invocation;
    use crate::mcp_bridge::{NODE_TOKEN_ENV, NODE_TOKEN_FILE_ENV};
    use crate::spec::{Axes, Fields, Shape, render};
    use crate::stream::{CallOutcome, MarionCall, StreamOutcome};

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
            agent_type: "goose".into(),
            depth: 1,
            node_token: Some("tok-secret-7c1f".into()),
            ready_file: None,
        }
    }

    /// A canned node as the adapter's hooks shape it: the declaration token, the token on the
    /// process environment, no builtin. The hooks' refusals are pinned in `adapter::tests`; these
    /// tests pin **the row**.
    fn spec() -> Fields {
        let b = bridge();
        Fields {
            cwd: "/tmp/wt".into(),
            config_dir: "/tmp/cfg".into(),
            auth: Auth::Canned,
            prompt: "do the task".into(),
            model: Some("canned-1".into()),
            base_url: Some("http://127.0.0.1:8099/v1".into()),
            api_key: Some("sk-fake".into()),
            axes: Axes::default(),
            mcp_config: Some(extension_declaration(
                &SPEC
                    .token
                    .canned
                    .declared(&b, std::path::Path::new(TOKEN_FILE)),
            )),
            extra_env: SPEC
                .token
                .canned
                .process_env(&b, std::path::Path::new(TOKEN_FILE)),
            ..Fields::default()
        }
    }

    /// Where these tests say the node token's file is.
    const TOKEN_FILE: &str = "/tmp/cfg/node-token";

    fn live_spec() -> Fields {
        Fields {
            base_url: None,
            api_key: None,
            auth: Auth::Inherited,
            ..spec()
        }
    }

    fn compile(f: &Fields) -> Invocation {
        render(&SPEC, Shape::Headless, f).unwrap()
    }

    fn env_of(inv: &Invocation, k: &str) -> Option<String> {
        inv.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    }

    fn prefix() -> String {
        ToolSpelling::ServerDoubleUnderscoreTool.spell("")
    }

    fn parse_stream(s: &str) -> StreamOutcome {
        crate::grammar::parse_stream(&STREAM, s, &prefix())
    }

    fn marion_calls(s: &str) -> Vec<MarionCall> {
        crate::grammar::marion_calls(&STREAM, s, &prefix())
    }

    #[test]
    fn the_argv_is_the_measured_run_surface() {
        let inv = compile(&spec());
        assert_eq!(inv.program, "goose");
        assert_eq!(&inv.args[..3], ["run", "-t", "do the task"]);
        let f = inv
            .args
            .iter()
            .position(|a| a == "--output-format")
            .unwrap();
        assert_eq!(inv.args[f + 1], "stream-json");
        for flag in ["-q", "--no-session", "--no-profile"] {
            assert!(inv.args.contains(&flag.to_string()), "{flag} missing");
        }
        assert!(
            !inv.args.contains(&"--with-builtin".to_string()),
            "no builtin under the default mode"
        );
        assert_eq!(inv.cwd, PathBuf::from("/tmp/wt"));
    }

    #[test]
    fn a_write_declaration_compiles_the_developer_builtin() {
        let mut f = spec();
        f.axes.mode = Some(DEVELOPER_BUILTIN.into());
        let inv = compile(&f);
        let i = inv.args.iter().position(|a| a == "--with-builtin").unwrap();
        assert_eq!(inv.args[i + 1], "developer");
    }

    #[test]
    fn the_declaration_is_one_token_naming_marion_and_the_bridge() {
        let inv = compile(&spec());
        let i = inv
            .args
            .iter()
            .position(|a| a == "--with-extension")
            .unwrap();
        let token = &inv.args[i + 1];
        assert!(token.starts_with("marion:MARION_REPO=/repo "), "{token}");
        assert!(token.ends_with(" /bin/marion-supervisor mcp"), "{token}");
        assert!(token.contains(" MARION_AGENT_ID=019f-child "), "{token}");
        assert!(
            token.contains(" MARION_BASE_URL=http://127.0.0.1:8099/v1 "),
            "{token}"
        );
        assert!(token.contains(EXTENSION_KEY));
    }

    /// The whole point of splitting the declaration: goose persists the token's pairs. So the
    /// token is on neither argv nor the environment (which the model's shell inherits): the
    /// environment names its 0600 file, and the file is a document written before the launch.
    #[test]
    fn the_node_token_never_reaches_argv_or_the_environment_only_its_file() {
        let inv = compile(&spec());
        for a in &inv.args {
            assert!(!a.contains("tok-secret-7c1f"), "the token is on argv: {a}");
            assert!(
                !a.contains(NODE_TOKEN_ENV),
                "the token's name is on argv: {a}"
            );
        }
        assert!(
            inv.env.iter().all(|(_, v)| !v.contains("tok-secret-7c1f")),
            "the token is in the harness's environment: {:?}",
            inv
        );
        assert_eq!(env_of(&inv, NODE_TOKEN_ENV), None);
        assert_eq!(
            env_of(&inv, NODE_TOKEN_FILE_ENV).as_deref(),
            Some(TOKEN_FILE)
        );
        let path = std::path::Path::new(TOKEN_FILE);
        assert_eq!(
            SPEC.token.canned.document(&bridge(), path),
            Some((path.to_path_buf(), "tok-secret-7c1f".to_string()))
        );
        // And where none was minted, nothing is set and nothing written — never an empty string.
        let mut b = bridge();
        b.node_token = None;
        assert!(SPEC.token.canned.process_env(&b, path).is_empty());
        assert_eq!(SPEC.token.canned.document(&b, path), None);
        assert!(!extension_declaration(&b).contains(NODE_TOKEN_ENV));
    }

    /// **The row's declaration body is data that spells itself and refuses what it cannot**:
    /// the same token the adapter declares, and the split word named, from the row alone — what a
    /// row read from a file needs, having no hook to refuse with.
    #[test]
    fn the_rows_command_line_body_spells_the_declaration_and_refuses_a_split_word() {
        let Some(LiveDeclaration::ArgvInline { body, .. }) = SPEC.live_declaration else {
            panic!("goose declares on one argv token");
        };
        let b = bridge();
        assert_eq!(
            body.spell(&b),
            Ok(format!(
                "marion:{} {}",
                b.pairs()
                    .into_iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(" "),
                std::iter::once(b.bridge.to_string_lossy().into_owned())
                    .chain(b.args.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" ")
            ))
        );
        let mut spaced = bridge();
        spaced.repo = "/my repo".into();
        assert_eq!(body.spell(&spaced), Err("MARION_REPO=/my repo".into()));
    }

    #[test]
    fn whitespace_in_the_declaration_is_named_not_split() {
        let mut b = bridge();
        assert_eq!(unspellable(&b), None);
        b.repo = "/my repo".into();
        assert_eq!(unspellable(&b), Some("MARION_REPO=/my repo".into()));
        let mut b = bridge();
        b.bridge = "/opt/marion bin/supervisor".into();
        assert_eq!(unspellable(&b), Some("/opt/marion bin/supervisor".into()));
    }

    /// **Every XDG base dir stays in the node's home**, not only `HOME`: goose reads
    /// `XDG_CONFIG_HOME` and the rest over `HOME`, so an operator who sets them would otherwise
    /// have a canned node write their own goose config (and, under marion's sandbox, abort at
    /// start: `Failed to create config directory`).
    #[test]
    fn every_xdg_base_dir_stays_in_the_nodes_home() {
        let inv = compile(&spec());
        for (key, under) in [
            ("XDG_CONFIG_HOME", "/tmp/cfg/home/.config"),
            ("XDG_DATA_HOME", "/tmp/cfg/home/.local/share"),
            ("XDG_STATE_HOME", "/tmp/cfg/home/.local/state"),
            ("XDG_CACHE_HOME", "/tmp/cfg/home/.cache"),
        ] {
            assert_eq!(env_of(&inv, key).as_deref(), Some(under), "{key}");
        }
    }

    #[test]
    fn the_canned_provider_block_is_env_and_the_host_keeps_marions_v1() {
        let inv = compile(&spec());
        assert_eq!(env_of(&inv, HOME_ENV).as_deref(), Some("/tmp/cfg/home"));
        assert_eq!(env_of(&inv, PROVIDER_ENV).as_deref(), Some("openai"));
        assert_eq!(env_of(&inv, MODEL_ENV).as_deref(), Some("canned-1"));
        assert_eq!(
            env_of(&inv, HOST_ENV).as_deref(),
            Some("http://127.0.0.1:8099/v1")
        );
        assert_eq!(
            env_of(&inv, BASE_PATH_ENV).as_deref(),
            Some("chat/completions")
        );
        assert_eq!(env_of(&inv, API_KEY_ENV).as_deref(), Some("sk-fake"));
        assert_eq!(env_of(&inv, MODE_ENV).as_deref(), Some("auto"));
    }

    #[test]
    fn live_mode_removes_the_home_and_the_provider_block_and_keeps_the_mode() {
        let inv = compile(&live_spec());
        for k in [HOME_ENV, PROVIDER_ENV, HOST_ENV, BASE_PATH_ENV, API_KEY_ENV] {
            assert_eq!(env_of(&inv, k), None, "{k} survived live mode");
        }
        assert_eq!(env_of(&inv, MODE_ENV).as_deref(), Some("auto"));
        assert_eq!(env_of(&inv, MODEL_ENV).as_deref(), Some("canned-1"));
        assert!(
            inv.args.iter().any(|a| a.starts_with(EXTENSION_KEY)),
            "the declaration survives live mode"
        );
    }

    #[test]
    fn the_report_is_a_tool_request_and_its_verdict_a_tool_response() {
        let out = parse_stream(REPORT);
        assert_eq!(
            out.narrative.as_deref(),
            Some("hello from goose under a canned provider")
        );
        assert_eq!(out.failure, None);
        assert_eq!(
            marion_calls(REPORT),
            vec![MarionCall {
                verb: "report".into(),
                outcome: CallOutcome::Answered,
            }]
        );
    }

    /// `toolResult.status` stays `"success"`; `value.isError` is the verdict, and the run exits 0.
    #[test]
    fn an_is_error_result_is_a_refusal_whatever_status_says() {
        let calls = marion_calls(REPORT_ISERROR);
        assert_eq!(calls.len(), 1);
        match &calls[0].outcome {
            CallOutcome::Refused(words) => {
                assert!(words.contains("refused: not authorized"), "{words}")
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        let out = parse_stream(REPORT_ISERROR);
        assert!(out.failure.is_some(), "a refused report fails the run");
    }

    /// **A provider fault is goose's own sentence, and the run's failure claim**: goose gives up
    /// at exit 0 with an assistant text block opening `Ran into this error: ` (s26, S37), the only
    /// place its stream says the turn failed — and a line the failure classifier reads.
    #[test]
    fn a_provider_fault_is_a_failure_claim_in_goose_s_words() {
        let out = parse_stream(PROVIDER_500);
        assert_eq!(out.narrative, None);
        assert!(marion_calls(PROVIDER_500).is_empty());
        let failure = out.failure.expect("the fault is claimed");
        assert!(
            failure.starts_with("Ran into this error: Server error"),
            "{failure}"
        );
        assert_eq!(
            crate::grammar::error_lines(&STREAM, PROVIDER_500),
            vec![failure]
        );
    }

    /// `chat` mode answers the request from inside goose: a `toolResponse` with no `isError`.
    /// Read as answered by the grammar — which is why marion compiles `auto`, never `chat`.
    #[test]
    fn chat_mode_is_indistinguishable_from_success_on_the_stream() {
        assert_eq!(marion_calls(CHAT_MODE)[0].outcome, CallOutcome::Answered);
    }

    /// `approve` mode aborts after the request: the call's result never arrives.
    #[test]
    fn approve_mode_leaves_the_call_unanswered() {
        assert_eq!(marion_calls(APPROVE_MODE)[0].outcome, CallOutcome::Unknown);
    }

    #[test]
    fn no_frame_carries_a_session_id() {
        for frame in crate::stream::json_frames(REPORT) {
            assert_eq!(crate::grammar::session_id(&STREAM, &frame), None);
        }
    }
}

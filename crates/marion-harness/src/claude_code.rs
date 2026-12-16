//! The Claude Code adapter (design §5.2): its launch row, its stream grammar, and its MCP
//! declaration document.
//!
//! Control is **config-time**: marion owns the launch configuration and never parses a pty. Every
//! flag here was measured against 2.1.220, and several are non-obvious enough that the tests below
//! state *why* rather than merely pinning the string.

use marion_core::agent_type;
use marion_core::harness::Harness;
use marion_core::provider::{KeyHeader, Wire};
use serde_json::Value;

use crate::adapter::{HarnessAdapter, Row, Serve};
use crate::caps::Capabilities;
use crate::env_filter::{EnvGrant, LoginEnv};
use crate::grammar::{
    ActivityRule, CallShape, Cond, ErrorRule, Failure, InFlight, ModelName, Name, OnRefusedReport,
    Pairing, RateLimitRule, SessionId, StreamGrammar, TextUnit, ToolUnit, UsageFold, UsageRule,
    Verdict, Where,
};
pub use crate::mcp_bridge::{
    AGENT_ID_ENV, AGENT_TYPE_ENV, AUTH_ENV, BASE_URL_ENV, BridgeEnv, DEPTH_ENV, NODE_TOKEN_ENV,
    READY_FILE_ENV,
};
use crate::profile::{ProfileCarrier, Status as ProfileStatus};
use crate::spec::{
    AbortVerb, Aborts, Advertised, Approval, Arg, Ask, AxesRule, Body, Boot, BootDialog,
    BootDialogs, ChannelPush, Constraint, Deliveries, DialogAnswer, Env, Field, HarnessSpec,
    LiveDeclaration, McpRoute, McpRoutes, McpServers, MidTurn, ModelForm, Push, ReadOnly,
    Readiness, Remembers, Resume, Spelling, Surfaces, TokenCarriers, ToolSpelling, TurnDelivery,
    UpdatePolicy, Val, When, WireRecipe,
};
use crate::surfaces::TypedKind;

/// The `--mcp-config` document's name under the node's own directory — one spelling for
/// [`SPEC`]'s live declaration and `ClaudeCodeAdapter::config_files`.
pub const MCP_CONFIG_FILE: &str = "mcp.json";

/// The `CLAUDE_CONFIG_DIR` an overlaying launch (canned, endpoint) runs on, under the node's own
/// config dir: claude's `.claude.json`, session history, skills and plugins live here instead of
/// the operator's `~/.claude.json` and `~/.claude`.
pub const CONFIG_SUBDIR: &str = "claude-config";

/// The `.claude.json` a fresh [`CONFIG_SUBDIR`] is seeded with, so a pane opens on its first real
/// screen (folder trust) rather than the theme picker a fresh directory shows. Measured on
/// 2.1.283 (2026-09-27): seeded, the first screen is folder trust; unseeded, the theme picker.
pub const CONFIG_SEED: (&str, &str) = (
    "claude-config/.claude.json",
    r#"{"hasCompletedOnboarding":true}"#,
);

/// The `--settings` overlay a canned or endpoint node carries: no hooks, belt and braces beside
/// `--setting-sources ""`. A node on the operator's own login runs their hooks, as their `claude`
/// does (owner decision 2026-10-16), and so does the native facade.
pub const HOOKS_OFF_SETTINGS: &str = r#"{"disableAllHooks":true}"#;

/// The `--settings` overlay a live node in an **untrusted** repository with no `.mcp.json`
/// carries beside `--setting-sources user` ([`crate::spec::Field::UntrustedSettings`]): none of
/// the repository's `.mcp.json` servers is approved wholesale, whatever the operator's own
/// settings say. `--setting-sources user` already drops the repository's settings, hooks and
/// permissions; the `.mcp.json` approvals are user-layer keys. Where the repository names servers,
/// each is also rejected by name: measured on 2.1.302, `disabledMcpjsonServers` wins over an
/// `enabledMcpjsonServers` naming the same server (`claude mcp get`: "Rejected").
///
/// **Which layer does the work**: `--setting-sources user` is the primary one — measured on
/// 2.1.302 (conformance P-untrusted-mcp), claude reads `.mcp.json` only with the project source
/// on, so under `user` the file never loads. This overlay is the second, proven on its own by the
/// same probe's judged arm that turns the project source back on (`--setting-sources
/// user,project`) and still sees the server stay down, so a later change to the sources cannot
/// drop the protection silently.
pub const UNTRUSTED_REPO_SETTINGS: &str =
    r#"{"enableAllProjectMcpServers":false,"disabledMcpjsonServers":[]}"#;

/// [`mcp_config_json`] as the bytes `--mcp-config` reads: the live declaration's body.
pub fn mcp_config_document(b: &BridgeEnv) -> String {
    serde_json::to_string_pretty(&mcp_config_json(b)).expect("a Value always serialises")
}

/// Claude Code's row. Measured against 2.1.220 (S1, S9, S11) and re-measured on 2.1.222 for the
/// two tool axes (`tests/fixtures/s14/`); every flag below carries its reason in the doc of the
/// hand-written compile it was transcribed from, and those reasons are repeated here only where
/// the *shape* is the surprising part.
/// Claude Code's `notifications/claude/channel`, **measured on 2.1.268**: the harness injects the
/// frame's `content` as a new user turn (`<channel source="marion" k="v">…</channel>`,
/// `isMeta: true`) and the model reacts within ~2 s — *only* in interactive mode, and *only* when
/// started with `--dangerously-load-development-channels server:marion`. A bare `--channels
/// server:marion` is accepted as a flag and refused by the research-preview allowlist, dropping
/// the event silently. A full-screen "Loading development channels" dialog appears once at
/// startup, default option 1 = accept. In `-p` mode the event is never enqueued at all, which is
/// why the headless shape never carries the flag: it is variadic and would only swallow a trailing
/// positional prompt. The server must declare `capabilities.experimental["claude/channel"]`, and
/// every `meta` key must be identifier-shaped, since each becomes a tag attribute. The flag's
/// value names marion's server as every declaration does (the sweep pins it against
/// [`crate::spec::MCP_ALIAS`]).
///
/// **2.1.325 prints `server:marion · no MCP server configured with that name` under its channels
/// notice, and that line is display only.** Read from the 2.1.325 binary (no session started):
/// the notice lists a `server:` entry as unmatched when its name is missing from the servers of
/// the `enterprise`, `managed`, `user`, `project` and `local` scopes, and an `--mcp-config` server
/// is in none of them. The gate that registers the channel handler checks the server's
/// `claude/channel` capability, the protocol era, a first-party login, org policy and that the
/// name is on this session's development-channels list, never those scopes. Silencing the line
/// would mean writing marion's server into the operator's `~/.claude.json` or a repository's
/// `.mcp.json`, which marion does not do. The startup dialog is the flag's own, every launch.
/// Unconfirmed on 2.1.325: that a push still arrives as a turn (`claude --debug` logs `Channel
/// notifications registered` for `marion`).
pub const CHANNEL: ChannelPush = ChannelPush {
    method: "notifications/claude/channel",
    capability: "claude/channel",
    argv: &["--dangerously-load-development-channels", "server:marion"],
};

pub const SPEC: HarnessSpec = HarnessSpec {
    harness: Harness::ClaudeCode,
    surfaces: Surfaces::Headless(TypedKind::StreamJson),
    program: Some("claude"),
    // The vendor CLI for its own models.
    vendor: Some("anthropic"),
    verified: &[
        "2.1.220", "2.1.222", "2.1.223", "2.1.224", "2.1.225", "2.1.226", "2.1.261", "2.1.263",
        "2.1.268", "2.1.269", "2.1.280", "2.1.283", "2.1.285", "2.1.286", "2.1.301",
    ],
    argv: &[
        Arg::Lit("-p"),
        Arg::Lit("--output-format"),
        Arg::Lit("stream-json"),
        Arg::Lit("--input-format"),
        Arg::Lit("stream-json"),
        // MANDATORY with `-p --output-format stream-json`: without it 2.1.220 exits 1 with "When
        // using --print, --output-format=stream-json requires --verbose" before emitting anything.
        Arg::Lit("--verbose"),
        // The availability axis, **emitted even when empty**: `--tools ""` is the documented
        // "disable all tools" spelling, and every node ran with it before the axis existed. It does
        // not gate MCP tools.
        Arg::Joined("--tools", Field::Tools),
        // The permission axis. marion's tools must be listed here or a denied `spawn` is the result.
        Arg::Joined("--allowedTools", Field::Allowed),
        // Without this a non-allowlisted call is auto-denied in-process and no `can_use_tool`
        // frame ever reaches marion. Absent from --help.
        Arg::Lit("--permission-prompt-tool"),
        Arg::Lit("stdio"),
        // The ask above only happens in the mode that asks. 2.1.285 starts `-p` children in
        // `auto`, whose classifier decides in-process, so no `can_use_tool` frame reaches marion
        // and a grant marion holds is never consulted. Stated rather than inherited, so the mode is
        // the row's and not the operator's default. Headless only: a pane keeps the operator's
        // dialog and a native session keeps its own mode.
        Arg::Lit("--permission-mode"),
        Arg::Lit("default"),
        // Only the MCP servers marion declared, **canned only**. On the operator's own login the
        // node keeps their servers beside marion's, as their `claude` does: measured on 2.1.301
        // (conformance pane, a user-scope `opsrv` and a user-scope `marion` beside marion's
        // `--mcp-config`) — `opsrv`'s tool was offered, and the `marion` marion declared won over
        // the operator's, so nothing of marion's depends on the flag. An operator's tool is
        // still not marion's grant: headless, a call to it is asked and answered from the grant.
        Arg::CannedLit("--strict-mcp-config"),
        Arg::Flag("--mcp-config", Field::McpConfig),
        // No user settings, plugins or hooks leak into a canned node. This does NOT suppress the
        // session-title request (§5.5). **Canned only**: a settings file is a credential source
        // (`apiKeyHelper`, `awsAuthRefresh`, an `env` block naming a key, Bedrock or a gateway),
        // and 2.1.280 measured the flag hiding it — a config dir whose `settings.json` alone held
        // the credential answered `Not logged in` with the flag and took the settings' route with
        // `--setting-sources=user`. A live node runs on the operator's settings as they wrote them.
        Arg::CannedLit("--setting-sources"),
        Arg::CannedLit(""),
        // **A repository's own settings load only once the operator has trusted it** (owner
        // decision 2026-10-16). `-p` skips claude's folder-trust dialog, so a cloned repository's
        // `.claude/settings.json` would otherwise supply an `apiKeyHelper` or `env` block that runs
        // as the operator. `user` keeps the operator's own layer, credential route included
        // (measured on 2.1.280: `--setting-sources=user` took a user `settings.json`'s route); a
        // trusted repository gets every source, as the operator's `claude` there would.
        Arg::Untrusted("--setting-sources"),
        Arg::Untrusted("user"),
        Arg::Flag("--settings", Field::UntrustedSettings),
        // None of anyone's hooks in a canned or endpoint node; Hook callbacks marion registers in
        // `initialize` still fire. A live node runs the operator's (owner decision 2026-10-16).
        Arg::CannedLit("--settings"),
        Arg::CannedLit(HOOKS_OFF_SETTINGS),
        Arg::Flag("--model", Field::Model),
        Arg::Resume,
    ],
    // The TUI: the same isolation and the same two axes, none of the protocol flags (a pane has an
    // operator in it, so the permission ask stays the harness's own dialog), and the prompt on
    // argv — seeded into the composer, not sent, so there is no turn-one race to lose.
    pane: Some(&[
        Arg::Joined("--tools", Field::Tools),
        Arg::Joined("--allowedTools", Field::Allowed),
        // **On a pane, wherever a repository's server could ask**: without it a repository's
        // `.mcp.json` loads, and where its servers are not approved the TUI boots on `New MCP
        // server(s) found` — a dialog no row needle has measured, which the operator's first key
        // would answer into `~/.claude.json`. So it is carried under every overlay, in an untrusted
        // repository, and in a trusted one whose own settings leave a server unapproved; a trusted
        // repository whose servers its settings all approve loads them, as the operator's
        // `claude` there would. Where it is carried the operator's user-scope servers go too.
        Arg::UnlessRepoMcpApproved("--strict-mcp-config"),
        Arg::Flag("--mcp-config", Field::McpConfig),
        Arg::CannedLit("--setting-sources"),
        Arg::CannedLit(""),
        Arg::Untrusted("--setting-sources"),
        Arg::Untrusted("user"),
        Arg::Flag("--settings", Field::UntrustedSettings),
        Arg::CannedLit("--settings"),
        Arg::CannedLit(HOOKS_OFF_SETTINGS),
        Arg::Flag("--model", Field::Model),
        Arg::Resume,
        // `--` so a prompt beginning with `-` is the prompt: commander ends options there
        // (2.1.301, `claude -p -- --x` reads `--x` as the prompt; without it, `unknown option`).
        Arg::Lit("--"),
        Arg::PosIfNonEmpty(Field::Prompt),
    ]),
    // NOT `CLAUDE_CONFIG_DIR`: isolating it breaks OAuth, because the Keychain entry is keyed to
    // the real config dir. The fileless path above is what keeps auth working, and live mode is
    // therefore *only* the removal of these three — which the neutral fields' live rule does.
    // `CLAUDE_CONFIG_DIR` under an overlay only. Live mode must not set it: the login's keychain
    // entry is keyed on it, so a live node on another directory is logged out. A canned or
    // endpoint node needs no login (its credential is marion's), and on the operator's directory
    // it wrote session history into `~/.claude/projects` and folder trust into `~/.claude.json`,
    // and read `~/.claude`'s plugins (2.1.283, 2026-09-28: a canned `-p` run in a scratch dir
    // created `~/.claude/projects/<dir>`; on a relocated dir it created nothing there).
    env: &[
        Env {
            key: "CLAUDE_CONFIG_DIR",
            val: Val::Under(CONFIG_SUBDIR),
            when: When::Overlay,
        },
        Env {
            key: "ANTHROPIC_BASE_URL",
            val: Val::Field(Field::BaseUrlRoot),
            when: When::Always,
        },
        Env {
            key: "ANTHROPIC_AUTH_TOKEN",
            val: Val::Field(Field::ApiKey),
            when: When::Always,
        },
        // A non-empty key silently wins over the token (§6.4), so it is blanked beside one rather
        // than left inherited — otherwise a node would present the operator's real key to marion's
        // endpoint.
        Env {
            key: "ANTHROPIC_API_KEY",
            val: Val::Lit(""),
            when: When::Present(Field::ApiKey),
        },
        // Claude Code's background calls (titles, summaries) name a Haiku id by default. On a
        // third-party endpoint that is a Claude model sent to someone else, so both are the node's
        // own model there. Canned mode needs neither: marion's endpoint ignores the name.
        Env {
            key: "ANTHROPIC_SMALL_FAST_MODEL",
            val: Val::Field(Field::Model),
            when: When::Endpoint,
        },
        Env {
            key: "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            val: Val::Field(Field::Model),
            when: When::Endpoint,
        },
    ],
    stream: Some(&STREAM),
    // `read` → `Read`, `write` → `Write`, measured on 2.1.222 (`tests/fixtures/s14/`): `--tools
    // Write` puts a tool of that name with schema `{file_path, content}` into the request body, and
    // `--tools Read` puts `Read` there where the default `--tools ""` has none. **This is the one
    // harness where the grant buys something.** The negative half is why the mapping exists rather
    // than a pass-through: `--tools read`, marion's own word unmapped, yields `body.tools []`,
    // exit 0, empty stderr — indistinguishable from a healthy run. `edit` → `Edit` and `bash` →
    // `Bash`: 2.1.222 declared `Bash` beside `Read` under `--tools "Read,Bash"` (s14 `readbash`),
    // and both names are in its default tool list (s14 `default`). Each rides `--allowedTools`
    // too, which is what lets a headless call run rather than ask (S9).
    tool_names: &[
        (agent_type::TOOL_READ, "Read"),
        (agent_type::TOOL_WRITE, "Write"),
        (agent_type::TOOL_EDIT, "Edit"),
        (agent_type::TOOL_BASH, "Bash"),
    ],
    read_granted_by: &[],
    spelling: Spelling::Fixed(ToolSpelling::McpDoubleUnderscore),
    // `--mcp-config` names a document in both auth modes: live mode drops three env vars and
    // changes nothing about where the declaration lives.
    mcp: McpRoutes {
        canned: McpRoute::Document,
        live: McpRoute::Document,
    },
    // The same document the headless launch names, and the same flag, alone: `--strict-mcp-config`
    // is deliberately **not** beside it here, because on a node whose settings are the operator's
    // own it would drop every server they configured (§6.4).
    live_declaration: Some(LiveDeclaration::ArgvDocument {
        flag: "--mcp-config",
        file: MCP_CONFIG_FILE,
        prefix: "",
        body: Body::McpServers(MCP_SERVERS),
        always: true,
    }),
    // Its own key and token, and the Bedrock or Vertex login its switches select.
    // Its own `CLAUDE_CONFIG_DIR` under an overlay (the `env` row above), past onboarding.
    files: &[],
    overlay_documents: &[CONFIG_SEED],
    repo_config: &[
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".mcp.json",
    ],
    login_env: LoginEnv {
        login: &[
            EnvGrant::always("ANTHROPIC_API_KEY"),
            EnvGrant::always("ANTHROPIC_AUTH_TOKEN"),
            EnvGrant::always("ANTHROPIC_BASE_URL"),
            EnvGrant::always("CLAUDE_CODE_OAUTH_TOKEN"),
            EnvGrant::always("CLAUDE_CODE_USE_BEDROCK"),
            EnvGrant::always("CLAUDE_CODE_USE_VERTEX"),
            EnvGrant::always("ANTHROPIC_BEDROCK_BASE_URL"),
            EnvGrant::always("ANTHROPIC_VERTEX_PROJECT_ID"),
            EnvGrant::always("CLOUD_ML_REGION"),
            EnvGrant::when("AWS_*", "CLAUDE_CODE_USE_BEDROCK"),
            EnvGrant::when("GOOGLE_APPLICATION_CREDENTIALS", "CLAUDE_CODE_USE_VERTEX"),
        ],
        any_provider: false,
    },
    token: TokenCarriers::DECLARED_FILE,
    // The one harness with a real per-tool allowlist: the record is the literal contents of
    // `--allowedTools`, which is the flag the CLI checks a call against.
    constraint: Constraint::Allowed { prefix: "" },
    // `-r, --resume [value]  Resume a conversation by session ID` (2.1.224 `--help`); the same flag
    // on the TUI.
    resume: Some(Resume::Flag("--resume")),
    prompt_specials: &[],
    // 2.1.263's own read, from the binary: `if (Ie(process.env.DISABLE_AUTOUPDATER)) return {type:
    // "env", envVar: "DISABLE_AUTOUPDATER"}` — a truthy parse (`1`/`true`/`yes`/`on`), and `"1"`
    // is the value claude sets for the children it launches itself. It gates the background
    // updater **and** the `Update available!` banner. `DISABLE_UPDATES` and
    // `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` disable it too and more besides; the settings
    // boolean `autoUpdates: false` survives only as a migration into this very variable.
    updates: UpdatePolicy::Env {
        key: "DISABLE_AUTOUPDATER",
        value: "1",
        note: "2.1.263 binary strings: the updater's disabled-reason check reads \
               `DISABLE_AUTOUPDATER` first among the switches; claude sets `\"1\"` for its own \
               children",
    },
    // 2.1.268 (probed 2026-09-11): a server's `notifications/claude/channel` becomes a new user
    // turn in the interactive session when claude is started with the development-channels flag
    // (one full-screen warning dialog at startup; default accepts). `-p` never enqueues it, so
    // the headless row above carries no flag. The name is what 2.1.268 sends in `initialize`'s
    // `clientInfo.name`. See [`CHANNEL`].
    boot: Boot::Measured {
        cpu: std::time::Duration::from_millis(900),
        note: "flake-hunt, 2026-09-28, at the pinned release: the most CPU (user + system, `ps` sampled every 0.5 s) a canned `cross_product` node of this harness had spent when its first provider request was logged, over 13 nodes: 0.82 s.",
    },
    push: Push::Channel(&CHANNEL),
    // `--allowedTools` is the list 2.1.220 checks a call against; marion's verbs are on it, and a
    // call to anything off it asks over `--permission-prompt-tool stdio` (S9).
    approval: Approval::AllowedToolsArg {
        flag: "--allowedTools",
        note: "S9 on 2.1.220: an allowlisted marion verb runs, an unlisted tool asks over \
               can_use_tool; s14 for --allowedTools as the permission axis",
    },
    // s38 (2.1.283): `--tools Read` without `Write`, the write scripted anyway, is refused by the
    // harness: `No such tool available: Write`, and no file lands.
    read_only: ReadOnly::ToolsAxis {
        verified: true,
        note: "s38 on 2.1.283: under `--tools Read` a scripted `Write` is refused (`No such tool \
               available: Write. Write is disabled for this session`), exit 0, no file",
    },
    client_name: Some("claude-code"),
    stderr_boilerplate: &[],
    delivery: Deliveries {
        // S31 `p0a/b3`, `p0a/b`, `p0a/b2` (2.1.280, repeated on 2.1.276).
        headless: TurnDelivery::TypedTurn {
            mid_turn: MidTurn::Fold,
            note: "S31 p0a/b3,b,b2 (2.1.280/2.1.276): a stream-json user frame after `result` \
                   starts turn 2 in the same process and session; a frame written mid-turn is \
                   folded into the running turn at the next tool-result boundary with no \
                   `result` of its own, or queued as the next turn (its own `result`) when the \
                   in-flight request is the turn's last. Never dropped",
        },
        // S31 `p0a/ch2`. The fallback a later phase may take is measured (`p0b/tui/claude`).
        interactive: TurnDelivery::McpChannel {
            note: "S31 p0a/ch2 (2.1.280/2.1.276): notifications/claude/channel folds or queues \
                   like a typed frame. Channels need a claude.ai login: under API-key or token \
                   auth claude refuses them (\"Channels are not currently available\") and the \
                   message is not delivered; bracketed paste into the TUI is measured to work \
                   (p0b/tui/claude) and is the fallback a later phase may add",
        },
    },
    abort: Aborts {
        headless: AbortVerb::None {
            note: "stream-json has an `interrupt` control request, unmeasured on the pinned build \
                   (probe P-cancel-1); until it is, a cancel kills the node",
        },
        interactive: AbortVerb::None {
            note: "Esc or Ctrl-C into this TUI mid-turn is unmeasured (probe P-cancel-2), so a \
                   cancel kills the pane",
        },
    },
    // S37 first screens (2.1.283, `tests/fixtures/s37-boot-dialogs/claude-code-2.1.283.raw`): a
    // fresh directory opens on folder trust, selection on `No, exit`. A bare CR quits the session
    // (measured: the process exited); down-arrow + CR in one write trusts and opens the composer.
    // The pane then shows the development-channels warning on a claude.ai login, which is held.
    // In a git worktree the trust is looked up and written under the **main repository** (2.1.283,
    // 2026-09-27: answering in `repo-wt` wrote `projects["<repo>"]` and no worktree key; with the
    // repo trusted the worktree showed no dialog and gained no key), so a worktree leaves nothing
    // behind, and marion never answers it: the answer would trust the operator's repository.
    boot_dialogs: BootDialogs {
        dialogs: &[
            // 2.1.285, measured 2026-09-30 in a scratch `CLAUDE_CONFIG_DIR` (canned token, dead
            // base URL): an unseeded config opens on the text-style picker, CR keeps its default
            // (`Dark mode`) and shows the security notes, CR again reaches folder trust. A canned
            // or endpoint launch seeds past both (`CONFIG_SEED`), so these are the fallback where
            // the seed stops working; a live login with a fresh config shows them, and there the
            // answer is the operator's. Recorded again on 2.1.301, 2026-10-16, the same way
            // (`tests/fixtures/s37-boot-dialogs/claude-code-2.1.301-{text-style,security-notes}.raw`).
            BootDialog {
                needle: "Choose the text style that looks best with your terminal",
                action: "run `claude` once in a terminal and finish its first-run setup (text style, security notes); claude keeps it in its config",
                answer: DialogAnswer::Setup(b"\r"),
                note: "2.1.285 first-run text-style picker, default `Dark mode`: CR keeps it and \
                       shows the security notes",
            },
            BootDialog {
                needle: "Security notes: 1. Claude can make mistakes.",
                action: "run `claude` once in a terminal and finish its first-run setup (text style, security notes); claude keeps it in its config",
                answer: DialogAnswer::Setup(b"\r"),
                note: "2.1.285 first-run security notes, `Press Enter to continue`: CR goes on to \
                       folder trust",
            },
            BootDialog {
                needle: "❯ No, exit Yes, I trust this folder",
                action: "trust {repo} in claude once (run `claude` there and choose `Yes, I trust this folder`); worktrees inherit it",
                answer: DialogAnswer::Keys(b"\x1b[B\r"),
                note: "S37 2.1.283 folder trust, default `No, exit`: `ESC[B` + CR as one write \
                       selects `Yes, I trust this folder` and the composer draws; CR alone exits",
            },
            BootDialog {
                needle: "Is this a project you created or one you trust?",
                action: "trust {repo} in claude once (run `claude` there and choose `Yes, I trust this folder`); worktrees inherit it",
                answer: DialogAnswer::Hold,
                note: "the same dialog with a selection S37 did not measure",
            },
            BootDialog {
                needle: "WARNING: Loading development channels",
                action: "attach to the pane (`marion attach`) and choose `I am using this for local development`",
                answer: DialogAnswer::Hold,
                note: "S37 2.1.283 (`claude-code-2.1.283-channels.raw`): after folder trust, a \
                       claude.ai login shows this for the pane's `--dangerously-load-development-\
                       channels`, selection on `1. I am using this for local development`; an \
                       acknowledgement the operator gives, never marion. It appears wherever \
                       the operator's claude.ai login is present, a canned token beside it \
                       included (S37 P-tui; under a token it is the config's cached feature \
                       flags that decide, see `remembers`); without that login channels are \
                       refused and it does not",
            },
        ],
        // 2.1.283, measured 2026-09-27: folder trust is written to `<config>/.claude.json`'s
        // `projects` map (`~/.claude.json` with no `CLAUDE_CONFIG_DIR`) under the directory's
        // path, and a canned launch leaves that file the operator's. A fresh `CLAUDE_CONFIG_DIR`
        // answers `auth status --json` `loggedIn: false`; beside `CLAUDE_SECURESTORAGE_CONFIG_DIR=`
        // (empty) it answers `true`, `claude.ai`, the operator's own subscription — the binary
        // names the default keychain entry when that variable is defined and empty. A fresh dir
        // opens on the theme picker; seeded with `hasCompletedOnboarding` it opens on folder
        // trust, and trusting writes the seeded file while `~/.claude.json`'s projects stay
        // byte-identical. Under a canned token the development-channels warning shows only where
        // the file caches the feature flags (`cachedGrowthBookFeatures`): seeded alone, or with the
        // cached `oauthAccount` alone, the pane opens with no warning; with the flags, with or
        // without the account, the warning shows as it does on the operator's own file.
        // An overlaying launch runs on its own `CLAUDE_CONFIG_DIR` (`CONFIG_SUBDIR`, seeded past
        // onboarding), so there the answer lands in marion's scratch; a live node's is the
        // operator's `~/.claude.json`, which marion never answers into.
        // Conformance P-tui with a scripted `Bash` call in `--permission-mode default`, 2.1.301
        // (`tests/fixtures/pane-asks/claude-code-2.1.301-permission.raw`): the permission
        // dialog `Do you want to proceed?` over `❯ 1. Yes` / `2. Yes, and always allow …` /
        // `4. No`, then `Esc to cancel · Tab to amend`. Enter takes the selection, `1. Yes`, so a
        // paste's submit would run the command. Its footer holds it, or its header with an option
        // line: a reply of claude's own can end on the header (`spec::Ask`).
        asks: &[Ask {
            header: "Do you want to proceed?",
            footer: "Esc to cancel · Tab to amend",
            option: "2. Yes, and",
            action: "answer claude's permission prompt in its pane",
            note: "2.1.301 permission dialog for a Bash call, default `❯ 1. Yes`",
        }],
        remembers: Remembers::CannedHome,
        note: "S37 2.1.283, fresh directory, the operator's login and an isolated config with \
               onboarding done: folder trust, then (pane shape, claude.ai login) the development \
               channels warning",
    },
    wires: &[WireRecipe {
        wire: Wire::AnthropicMessages,
        env: &[],
        // `ANTHROPIC_AUTH_TOKEN` is sent as `Authorization: Bearer` and `ANTHROPIC_API_KEY` as
        // `X-Api-Key` (Claude Code's environment-variable docs); a non-empty key wins over a token,
        // so each recipe sets its own and blanks the other.
        keys: &[
            crate::spec::KeyRecipe {
                header: KeyHeader::Bearer,
                env: &[],
                note: "the row's `ANTHROPIC_AUTH_TOKEN`, beside a blanked `ANTHROPIC_API_KEY`",
            },
            crate::spec::KeyRecipe {
                header: KeyHeader::XApiKey,
                env: &[
                    Env {
                        key: "ANTHROPIC_API_KEY",
                        val: Val::Field(Field::ApiKey),
                        when: When::Always,
                    },
                    Env {
                        key: "ANTHROPIC_AUTH_TOKEN",
                        val: Val::Lit(""),
                        when: When::Always,
                    },
                ],
                note: "`ANTHROPIC_API_KEY` is sent as `X-Api-Key` (Claude Code docs, env vars); \
                       not run here: the installed claude is outside the version gate",
            },
        ],
        note: "Anthropic Messages alone: `ANTHROPIC_BASE_URL` + `ANTHROPIC_AUTH_TOKEN` is the one provider channel the row renders.",
    }],
    // Measured on 2.1.283 (2026-09-27): a fresh `CLAUDE_CONFIG_DIR` answers `auth status --json`
    // with `"loggedIn": false` while the default directory answers `true`, so the login is per
    // directory. The binary reads `CLAUDE_SECURESTORAGE_CONFIG_DIR` first when it is defined,
    // which is why a profiled launch removes it.
    profile: Some(ProfileCarrier {
        env: "CLAUDE_CONFIG_DIR",
        clear: &["CLAUDE_SECURESTORAGE_CONFIG_DIR"],
        status: ProfileStatus::JsonBool {
            argv: &["auth", "status", "--json"],
            key: "loggedIn",
        },
        login_hint: "auth login",
        home_default: ".claude",
        shared: &[
            "settings.json",
            "CLAUDE.md",
            "skills",
            "agents",
            "commands",
            "keybindings.json",
        ],
        note: "claude 2.1.283 `auth status --json` on a fresh CLAUDE_CONFIG_DIR: loggedIn false",
    }),
    note: "S1/S9/S11 on 2.1.220; s14 on 2.1.222 for --tools/--allowedTools. The pane shape was \
           measured on 2.1.220 for M3 C1 (MILESTONES: the recorded manual session)",
    requires: &[],
    held: None,
    axes: AxesRule::Split,
    model: ModelForm::AsGiven,
    // **One headless shape, and a non-empty prompt is a refusal on it.** A child launched with a
    // positional `-p <prompt>` was measured on 2.1.220 reporting `"tools":[],"mcp_servers":
    // [{"name":"marion","status":"pending"}]` in its own `system/init`, taking turn one without
    // marion's tools, and exiting **0 having called nothing**; no flag makes the CLI wait and
    // `MCP_TIMEOUT` does not change it. §6.1 step 8's remedy — a typed stdin, the prompt written as a
    // frame once the bridge's marker exists — is the only one. The pane shape is not refused: a TUI
    // takes no turn until the operator presses return, so the text is seeded and there is no race.
    readiness: Readiness::Marker {
        prompt: "this harness's prompt is written after launch as a user frame, never compiled \
                 into argv: 2.1.220 does not hold turn one for an --mcp-config server, so an argv \
                 prompt takes that turn with tools: [] and the run exits 0 having called nothing. \
                 Leave LaunchSpec.prompt empty and write the frame after the bridge readiness \
                 gate",
        marker: "a headless node's prompt is written after launch, so the bridge readiness marker \
                 is required: without it the first turn goes out with tools: [] and nothing \
                 anywhere reports an error",
    },
    // S9 measured a real `can_use_tool` round-trip: a permission request from a headless
    // `claude -p` reaches marion and is answered (§9's M1 criterion-7 ledger, item 14).
    // S1 and S11 measured the interrupt protocol, S11 byte-for-byte over a real pty.
    headless_lane: crate::spec::HeadlessLane::Own,
    advertised: Advertised {
        always: Capabilities {
            interrupt: true,
            permissions: true,
            ..Capabilities::NONE
        },
        from_version: &[],
    },
    writes_without_grant: false,
    containment: crate::containment::ContainmentRule::ToolsOnly,
    os_sandbox: crate::os_sandbox::OsSandboxRule::Wrap {
        // Its canned launch keeps `~/.claude`: the session transcript a resume reads is written
        // under the project's own directory there (measured: without it a resume starts over).
        // Its Bash tool keeps each project's working state in `/tmp/claude-<uid>/<cwd key>`, and
        // fails every command when it cannot create it (measured by the escape cell).
        writes: &[
            crate::os_sandbox::WritePath::HomeProject(".claude/projects"),
            crate::os_sandbox::WritePath::TmpUserProject("claude"),
        ],
    },
    // claude's own `--permission-mode plan`: plans and reads, edits nothing.
    read_only_modes: &[crate::authority::ReadOnlyMode {
        flags: &["--permission-mode"],
        values: &["plan"],
    }],
};

/// Each turn's `result` frame (`s4/claude-code/stream-*.jsonl`, `s9`, `s10`) totals that turn:
/// S31 `p0a/out/a` measured two stream-json turns reporting 10/5 each in `usage` while
/// `modelUsage` ran cumulative, so a node that took several turns sums them. `input_tokens`
/// excludes both cache counters (Anthropic's convention). qwen emits the same shape without the
/// cache-write key (`s25`), but its `input_tokens` holds its cache reads (`qwen::USAGE`).
pub const USAGE: UsageRule = UsageRule {
    at: Where {
        frame: &[Cond::Eq("/type", "result")],
        each: None,
        unit: &[],
    },
    input: "/usage/input_tokens",
    output: "/usage/output_tokens",
    cache_read: Some("/usage/cache_read_input_tokens"),
    cache_write: Some("/usage/cache_creation_input_tokens"),
    reasoning: None,
    input_includes_cache: false,
    fold: UsageFold::Sum,
    in_flight: None,
    uncounted: None,
};

/// A turn's requests before its `result`: each `assistant` frame's `message.usage`, repeated per
/// content block under one `message.id` (live smoke `s2` on 2.1.283, 2026-09-27, where a child killed
/// at its timeout had written fourteen such messages and no `result`). Claude's only: qwen writes
/// zeros there (`s25`), which would claim a spend of nothing.
pub const IN_FLIGHT: InFlight = InFlight {
    counters: UsageRule {
        at: Where {
            frame: &[Cond::Eq("/type", "assistant"), Cond::Has("/message/usage")],
            each: None,
            unit: &[],
        },
        input: "/message/usage/input_tokens",
        output: "/message/usage/output_tokens",
        cache_read: Some("/message/usage/cache_read_input_tokens"),
        cache_write: Some("/message/usage/cache_creation_input_tokens"),
        reasoning: None,
        input_includes_cache: false,
        fold: UsageFold::Last,
        in_flight: None,
        uncounted: None,
    },
    id: "/message/id",
};

/// How a `--output-format stream-json` stream is read (`tests/fixtures/s1/`, `s9/`).
///
/// A call to marion is a `tool_use` block inside an `assistant` frame's `message.content[]`, and
/// its result a `tool_result` block inside a later `user` frame, paired by `tool_use_id`. On the
/// recording the success case has **no `is_error` key at all**, which is why the verdict is an
/// error *flag*: an absent key is this harness saying the call was fine. The run's own verdict is
/// its `result` frame — `is_error` or a `subtype` other than `success` — read on this surface
/// rather than the exit code, because 2.1.220 reports its own errors in-band.
///
/// `file_changes` is `None`: Claude Code's edits arrive as `tool_use` blocks for its own built-in
/// tools, whose argument shapes are per-tool and unmeasured here, and git is the authority anyway.
pub const STREAM: StreamGrammar = StreamGrammar {
    call: Where {
        frame: &[Cond::Eq("/type", "assistant")],
        each: Some("/message/content"),
        unit: &[Cond::Eq("/type", "tool_use")],
    },
    name: Name::Prefixed("/name"),
    args: "/input",
    pairing: Pairing::Separate {
        call_id: "/id",
        result: Where {
            frame: &[Cond::Eq("/type", "user")],
            each: Some("/message/content"),
            unit: &[Cond::Eq("/type", "tool_result")],
        },
        result_id: "/tool_use_id",
        verdict: Verdict::ErrorFlag {
            path: "/is_error",
            words: &["/content"],
            fallback: "the result frame carried no message",
        },
    },
    refused_report: OnRefusedReport::Record,
    failures: &[
        Failure::NotOk {
            at: Where {
                frame: &[Cond::Eq("/type", "result")],
                each: None,
                unit: &[],
            },
            path: "/subtype",
            ok: "success",
            words: &["/result", "/subtype"],
            label: "the run's result frame reported an error",
        },
        Failure::Frame {
            at: Where {
                frame: &[Cond::Eq("/type", "result"), Cond::Eq("/is_error", "true")],
                each: None,
                unit: &[],
            },
            words: &["/result", "/subtype"],
            fallback: "the run's result frame reported an error",
        },
        // qwen 0.23.0 (S37): a provider error as a `success` result, `is_error: false`, exit 0 —
        // the one place its stream says the turn failed.
        Failure::Frame {
            at: Where {
                frame: &[
                    Cond::Eq("/type", "result"),
                    Cond::Prefix("/result", "[API Error: "),
                ],
                each: None,
                unit: &[],
            },
            words: &["/result"],
            fallback: "the run's result frame carried an API error",
        },
    ],
    // S37 (`tests/fixtures/conformance/claude-code-2.1.283/p-errors-*.jsonl`): claude 2.1.283
    // retries a provider fault as `system/api_retry` with `error` and `error_status` (401
    // `authentication_failed`, 429 `rate_limit`, 500 `server_error`), ten times, before any
    // result. qwen 0.23.0 shares this grammar and writes a provider error as a `success` result
    // whose text opens `[API Error: ` (`qwen-0.23.0/p-errors-401.jsonl`), at exit 0.
    errors: &[
        ErrorRule {
            at: Where {
                frame: &[
                    Cond::Eq("/type", "system"),
                    Cond::Eq("/subtype", "api_retry"),
                ],
                each: None,
                unit: &[],
            },
            status: Some("/error_status"),
            kind: Some("/error"),
            attempt: None,
            words: &[],
        },
        // qwen 0.24.7 (`qwen-0.24.7/p-errors-401.jsonl`) moved the provider error to an
        // `error_during_execution` result, `is_error: true`, its words at `error.message` and no
        // `result` at all, at exit 1.
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "result"), Cond::Eq("/is_error", "true")],
                each: None,
                unit: &[],
            },
            status: None,
            kind: None,
            attempt: None,
            words: &["/result", "/error/message"],
        },
        ErrorRule {
            at: Where {
                frame: &[
                    Cond::Eq("/type", "result"),
                    Cond::Prefix("/result", "[API Error: "),
                ],
                each: None,
                unit: &[],
            },
            status: None,
            kind: None,
            attempt: None,
            words: &["/result"],
        },
        // A usage window that refused the request (`status: rejected`, its `resetsAt` beside it),
        // and the assistant frame it rode with, tagged `error: "rate_limit"` and saying it in
        // words (`You've hit your session limit · resets …`) — from the installed 2.1.283's
        // strings, the account-limit shapes the profiles work read.
        ErrorRule {
            at: Where {
                frame: &[
                    Cond::Eq("/type", "rate_limit_event"),
                    Cond::Eq("/rate_limit_info/status", "rejected"),
                ],
                each: None,
                unit: &[],
            },
            status: None,
            kind: Some("/rate_limit_info/rateLimitType"),
            attempt: None,
            words: &["/rate_limit_info/status"],
        },
        ErrorRule {
            at: Where {
                frame: &[Cond::Eq("/type", "assistant"), Cond::Has("/error")],
                each: None,
                unit: &[],
            },
            status: None,
            kind: Some("/error"),
            attempt: None,
            words: &["/message/content"],
        },
    ],
    file_changes: None,
    // The first frame of every run (`s10/stream-*.jsonl`): `system`/`init` carries `session_id`,
    // the value `--resume` takes back.
    // `system`/`init` names the model the run is on, the harness's own default included
    // (`s9`: `claude-opus-5[1m]`; live smoke `s2`: `claude-haiku-4-5-20251001` for `--model haiku`).
    model: Some(ModelName {
        at: Where {
            frame: &[Cond::Eq("/type", "system"), Cond::Eq("/subtype", "init")],
            each: None,
            unit: &[],
        },
        path: "/model",
    }),
    session: Some(SessionId {
        at: Where {
            frame: &[Cond::Eq("/type", "system"), Cond::Eq("/subtype", "init")],
            each: None,
            unit: &[],
        },
        path: "/session_id",
        resumes_in_place: false,
        by_title: None,
    }),
    // Each turn's `result` frame totals it (see [`USAGE`]), and until it arrives each `assistant`
    // frame's `message.usage` states its request's spend (see [`IN_FLIGHT`]).
    usage: Some(UsageRule {
        in_flight: Some(&IN_FLIGHT),
        uncounted: None,
        ..USAGE
    }),
    // `assistant` frames' content blocks (`s9/can-use-tool-*.stdout.jsonl`): a `tool_use` block is
    // a call to any tool, a `text` block the model's words. qwen shares this row.
    // Measured on 2.1.268 (`tests/fixtures/s1/stdout.jsonl`: `{"type":"rate_limit_event",
    // "rate_limit_info":{"status":"allowed",…}}`); `resetsAt` and `rateLimitType` are the fields
    // 2.1.283's bundle writes beside `status` when it knows them.
    rate_limit: Some(RateLimitRule {
        at: Where {
            frame: &[Cond::Eq("/type", "rate_limit_event")],
            each: None,
            unit: &[],
        },
        status: "/rate_limit_info/status",
        resets_at: Some("/rate_limit_info/resetsAt"),
        window: Some("/rate_limit_info/rateLimitType"),
    }),
    activity: Some(ActivityRule {
        calls: &[ToolUnit {
            at: Where {
                frame: &[Cond::Eq("/type", "assistant")],
                each: Some("/message/content"),
                unit: &[Cond::Eq("/type", "tool_use")],
            },
            name: "/name",
            args: "/input",
            id: Some("/id"),
            shape: CallShape::Tool,
            end: None,
        }],
        text: &[TextUnit {
            at: Where {
                frame: &[Cond::Eq("/type", "assistant")],
                each: Some("/message/content"),
                unit: &[Cond::Eq("/type", "text")],
            },
            path: "/text",
            joins: false,
        }],
    }),
};

/// The `--mcp-config` document declaring marion's control MCP.
///
/// The bridge is a *short-lived process the harness starts*, not one marion spawns (§5.4), so
/// everything it needs rides this declaration: which repo, which state dir, which provider, and
/// **which node it is serving**. `MARION_AGENT_ID` is what makes `TaskContract.requester` the
/// root's own `AgentId` rather than a placeholder.
///
/// This is the Claude Code adapter's config emission, so it lives here rather than in the
/// supervisor: §3.1 makes config generation part of the adapter contract, and the Codex adapter's
/// counterpart ([`crate::codex::config_toml`]) has always lived beside its own compile step. The
/// `env` block is [`BridgeEnv::env_json`], the same derivation every harness's document writes.
pub fn mcp_config_json(b: &BridgeEnv) -> Value {
    MCP_SERVERS.json(b)
}

/// The `--mcp-config` document's shape: a typed stdio entry, pretty-printed.
pub const MCP_SERVERS: McpServers = McpServers {
    typed: true,
    nested: None,
    tools: &[],
    pretty: true,
};

/// Claude Code 2.1.220, headless (§5.2, §9). marion's root.
///
/// **Live is pure removal, and this harness is the case where that is literally true.**
/// `CLAUDE_CONFIG_DIR` is already never set (isolating it breaks OAuth — the Keychain entry is
/// keyed to the real config dir), `--mcp-config` already keeps the MCP declaration fileless
/// inside marion's own agent dir, and the operator's settings, servers, plugins and hooks are
/// excluded only by two canned-only switches (`--setting-sources ""`, `--strict-mcp-config`; a
/// pane keeps the second under every auth, so no repository's `.mcp.json` loads there). So
/// the only thing standing between a logged-in `claude` and marion is the three env vars marion
/// overlays and those switches, and dropping them is the whole of live mode — which the neutral
/// fields does for every harness at once.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClaudeCodeAdapter;

impl HarnessAdapter for ClaudeCodeAdapter {
    fn harness(&self) -> Harness {
        Harness::ClaudeCode
    }
}

/// This row's entry in [`crate::adapter::ROWS`].
pub const ROW: Row = Row {
    spec: &SPEC,
    serve: Serve::Code(|_| Ok(Box::new(ClaudeCodeAdapter))),
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Auth;
    use crate::invocation::Invocation;
    use crate::spec::{Axes, Fields, Shape, render};

    /// A **root**, as the adapter's fields hook shapes it: no credential of its own (`marion run`
    /// mints a per-run token after `compile`, so a request log attributes traffic to one run), the
    /// `/v1`-less base URL the hook derives, and the declaration document under the node's config
    /// dir. The hook's own decisions — the argv-prompt refusal, the derivation — are pinned in
    /// `adapter::tests`; these tests pin **the row**.
    fn root() -> Fields {
        Fields {
            cwd: "/tmp/wt".into(),
            config_dir: "/tmp".into(),
            auth: Auth::Canned,
            prompt: String::new(),
            model: Some("haiku".into()),
            base_url: Some("http://127.0.0.1:8099".into()),
            api_key: None,
            axes: Axes {
                tools: vec![],
                allowed: vec!["mcp__marion__spawn".into(), "mcp__marion__status".into()],
                mode: None,
            },
            mcp_config: Some("/tmp/mcp.json".into()),
            ..Fields::default()
        }
    }

    /// A **child** differs from a root in exactly two compiled values — the permission axis it is
    /// given and the credential it presents — and in nothing else. Every flag is the root's,
    /// because a Claude Code node has one launch shape ([`SPEC`]).
    fn child() -> Fields {
        Fields {
            model: None,
            axes: Axes {
                allowed: vec!["mcp__marion__report".into()],
                ..Axes::default()
            },
            api_key: Some("dummy".into()),
            ..root()
        }
    }

    fn compile(f: &Fields) -> Invocation {
        render(&SPEC, Shape::Headless, f).unwrap()
    }

    #[test]
    fn verbose_is_present_because_the_cli_exits_1_without_it() {
        let inv = compile(&root());
        assert!(
            inv.args.iter().any(|a| a == "--verbose"),
            "2.1.220 refuses -p --output-format stream-json without --verbose"
        );
    }

    #[test]
    fn the_two_tool_axes_are_distinct() {
        let inv = compile(&root());
        // --tools is availability and does NOT gate MCP tools; --allowedTools is permission and
        // is what a denied mcp__marion__spawn call turns on. An empty availability axis is still
        // emitted, as the documented `""`.
        let i = inv.args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(inv.args[i + 1], "");
        let i = inv.args.iter().position(|a| a == "--allowedTools").unwrap();
        assert_eq!(inv.args[i + 1], "mcp__marion__spawn,mcp__marion__status");
    }

    #[test]
    fn permission_prompt_tool_is_set_or_can_use_tool_never_fires() {
        let inv = compile(&root());
        let i = inv
            .args
            .iter()
            .position(|a| a == "--permission-prompt-tool")
            .expect("without this the CLI auto-denies in-process and marion sees nothing");
        assert_eq!(inv.args[i + 1], "stdio");
    }

    /// 2.1.285 starts an unflagged `-p` child in `auto` (measured 2026-09-30: the `init` frame's
    /// `permissionMode` reads `auto`, and `default` with this flag), whose classifier answers
    /// in-process — so the prompt tool above is never asked. The mode is stated on every headless
    /// launch, the operator's own login included, and never on the pane, which keeps its dialog.
    #[test]
    fn a_headless_node_states_the_mode_that_asks_and_a_pane_does_not() {
        let live = Fields {
            auth: Auth::Inherited,
            ..root()
        };
        for f in [root(), child(), live] {
            let inv = compile(&f);
            let i = inv
                .args
                .iter()
                .position(|a| a == "--permission-mode")
                .expect("an unstated mode is auto on 2.1.285, and auto never asks marion");
            assert_eq!(inv.args[i + 1], "default");
        }
        let pane = render(&SPEC, Shape::Pane, &root()).unwrap();
        assert!(
            !pane.args.iter().any(|a| a == "--permission-mode"),
            "{:?}",
            pane.args
        );
    }

    #[test]
    fn mcp_config_is_strict_so_the_users_servers_stay_out() {
        let inv = compile(&root());
        assert!(inv.args.iter().any(|a| a == "--strict-mcp-config"));
        let i = inv.args.iter().position(|a| a == "--mcp-config").unwrap();
        assert_eq!(
            inv.args[i + 1],
            "/tmp/mcp.json",
            "under the node's own config dir"
        );
    }

    /// **Live mode never moves `CLAUDE_CONFIG_DIR`** — the login's keychain entry is keyed on it —
    /// **and an overlaying launch always does**, onto its own seeded directory, so a canned or
    /// endpoint node writes no history into `~/.claude` and no trust into `~/.claude.json`.
    ///
    /// Mutation: make the row's `CLAUDE_CONFIG_DIR` `When::Always`, or drop it. Each fails.
    #[test]
    fn claude_config_dir_moves_under_an_overlay_and_never_under_live_auth() {
        let live = crate::spec::Fields {
            auth: Auth::Inherited,
            ..root()
        };
        assert!(
            !compile(&live)
                .env
                .iter()
                .any(|(k, _)| k == "CLAUDE_CONFIG_DIR"),
            "isolating it logs a live node out: the Keychain entry is keyed to the config dir"
        );
        let canned = compile(&root());
        assert!(
            canned
                .env
                .iter()
                .any(|(k, v)| k == "CLAUDE_CONFIG_DIR" && v == "/tmp/claude-config"),
            "{:?}",
            canned.env
        );
        assert!(
            Auth::Endpoint.overlays(),
            "an endpoint launch takes the same row"
        );
    }

    /// The hooks-off overlay is the one token with a `"` in it, and its quotes are JSON syntax
    /// that claude parses, not shell quoting around a value.
    #[test]
    fn nothing_is_shell_quoted_because_nothing_reaches_a_shell() {
        let inv = compile(&root());
        assert_eq!(inv.program, "claude");
        assert!(
            inv.args
                .iter()
                .filter(|a| *a != HOOKS_OFF_SETTINGS && *a != UNTRUSTED_REPO_SETTINGS)
                .all(|a| !a.contains('\'') && !a.contains('"'))
        );
    }

    /// **The defect this shape exists to end.** A child's prompt is a frame written after the
    /// readiness gate, never argv: 2.1.220 does not hold turn one for an `--mcp-config` server, so
    /// an argv prompt takes that turn with `"tools":[]`, gets the session-title stub back, and the
    /// run exits 0 having called nothing (§6.1 step 8, §12).
    #[test]
    fn a_childs_prompt_is_never_compiled_into_argv_and_stdin_stays_typed() {
        let inv = compile(&child());
        assert!(
            inv.args.iter().any(|a| a == "--input-format"),
            "without a typed stdin there is no frame to withhold, and the gate cannot exist"
        );
        let i = inv.args.iter().position(|a| a == "-p").unwrap();
        assert_eq!(
            inv.args.get(i + 1).map(String::as_str),
            Some("--output-format"),
            "`-p` takes no value here; a positional prompt is the toolless-turn bug"
        );
        // And a prompt that does arrive is refused before this row is rendered:
        // `adapter::tests::a_claude_child_is_refused_if_its_prompt_was_compiled_into_argv`.
    }

    /// The permission axis is the one that decides whether the child's single load-bearing call
    /// happens at all, and its failure is silent: an unlisted tool is auto-denied in process.
    #[test]
    fn a_childs_marion_tools_are_allowlisted() {
        let inv = compile(&child());
        let i = inv.args.iter().position(|a| a == "--allowedTools").unwrap();
        assert_eq!(inv.args[i + 1], "mcp__marion__report");
    }

    #[test]
    fn a_childs_credential_is_the_token_and_the_key_beside_it_is_blanked() {
        let inv = compile(&child());
        assert_eq!(
            inv.env,
            vec![
                (
                    "CLAUDE_CONFIG_DIR".to_string(),
                    "/tmp/claude-config".to_string()
                ),
                (
                    "ANTHROPIC_BASE_URL".to_string(),
                    "http://127.0.0.1:8099".to_string()
                ),
                ("ANTHROPIC_AUTH_TOKEN".to_string(), "dummy".to_string()),
                // Non-empty, it would silently win — and would be the operator's own key.
                ("ANTHROPIC_API_KEY".to_string(), String::new()),
                // The row's update policy: no background updater under a running node.
                ("DISABLE_AUTOUPDATER".to_string(), "1".to_string()),
            ]
        );
    }

    /// And a caller that mints its own per-run token after `compile` — which is what `marion run`
    /// does, so that a request log attributes traffic to one run — gets no pair pushed under it.
    #[test]
    fn a_node_with_no_credential_in_its_spec_carries_no_anthropic_pair() {
        let inv = compile(&root());
        let names: Vec<&str> = inv.env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "CLAUDE_CONFIG_DIR",
                "ANTHROPIC_BASE_URL",
                "DISABLE_AUTOUPDATER"
            ]
        );
    }

    #[test]
    fn a_node_records_the_model_it_was_given_and_nothing_when_it_was_given_none() {
        assert_eq!(compile(&child()).model, None);
        let inv = compile(&Fields {
            model: Some("haiku".into()),
            ..child()
        });
        assert_eq!(inv.model.as_deref(), Some("haiku"));
        let i = inv.args.iter().position(|a| a == "--model").unwrap();
        assert_eq!(inv.args[i + 1], "haiku");
    }
}

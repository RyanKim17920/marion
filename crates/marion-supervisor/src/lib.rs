//! marion-supervisor as a library, so the two binaries share one implementation.
//!
//! There are two binaries in this crate and they are deliberately not two crates:
//!
//! - `marion-supervisor`, whose `mcp` subcommand is the stdio MCP bridge a harness starts (§10);
//! - `marion`, the user-facing command, whose `run` subcommand launches the root node (§9).
//!
//! §10's table says the socket moves from the `marion` process to a detached `marion-supervisor`
//! at M2. M1 deliberately has **no socket at all** — "no daemon" means no *detached* supervisor,
//! and the split is M2's job — so the registry and the spawn path are simply linked into whichever
//! binary needs them. Keeping them in one crate is what makes that true today: `marion run` and
//! `marion-supervisor mcp` call the *same* `run::run_spawn`, not two copies that could drift while
//! the socket is not yet there to force agreement.
//!
//! The viewer's half — [`home`], [`attach`], [`tree`], the native facade's keyboard relay, and the
//! setup form that edits `.marion/agents.toml` — is behind the default `client` feature, with the
//! terminal emulator and TUI stack it draws with. `marion` requires it; `marion-supervisor` never
//! uses it, so `--no-default-features` builds the daemon without them. What both halves name a
//! node by is [`node_label`], not `tree`.

/// §5.4's `background`, honoured: the handles this bridge has handed out, and which node each one
/// is about. Since §11 item 28 step 5 it owns no child and runs no thread.
/// `marion attach <agent-id>`: the client process that holds `marion-tui`'s pieces together and
/// gives that crate its first reverse dependency.
pub mod acp_child;
/// A bounded peek at what a running node has done — its last tool calls and words — read from its
/// `events.jsonl` through its row's stream grammar.
pub mod activity;
/// The one way the supervisor writes under a node's agent dir, following no link the node left.
pub(crate) mod agent_fs;
pub mod app_server;
#[cfg(feature = "client")]
pub mod attach;
pub mod background;
pub mod bridge;
pub mod budget;
/// The operator's `env_passthrough`: variables they hand one agent type's nodes past the inherit
/// filter, from their own user-level config.
pub mod child_env;
pub mod client_auth;
/// Wall-clock and entropy for minting ids: a leaf both `run` and `journal` stand on.
pub(crate) mod clock;
/// Turn delivery's continuation lane: a `LaunchOnly` node's next turn is a relaunch of the same
/// node under its observed session, decided at each stop of its process.
pub(crate) mod continuation;
/// §11 item 28 step 5: the per-child MCP bridge as a **socket client**. It dials §2's socket,
/// sends `agent/spawn`, and reads the node's own stream back — carrying a request and an answer
/// rather than owning a process.
pub mod courier;
pub mod credentials;
pub(crate) mod depth;
/// §7.6's descendant-gated completion: a child's `Exited` is held while a descendant is live,
/// unless it reported early or its own bound expires.
pub mod descendant_gate;
/// §5.7's start and S15's detach: how a `marion-supervisor` comes to exist detached, and how a
/// client that finds nothing listening asks for one without becoming a second start race.
pub mod detach;
pub mod doctor;
/// §6.1 step 8's readiness gate and the `stream-json` conversation behind it — **shared by the
/// root and by a child**, for the same reason the two binaries above share `run_spawn`.
pub mod duplex;
/// Endpoint mode's one decision: which provider, wire, route, key and model a node runs on.
pub mod endpoint;
/// `events.jsonl`, writer and reader side: one node's stream on disk, and §7.3.3's one cursor.
pub mod events;
/// `marion export`: a shareable, secret-scrubbed report of a delegation tree, read offline.
pub mod export;
/// First-token native-facade routing, kept ahead of the legacy UTF-8 command parser.
pub mod facade_cli;
/// The translating gateway endpoint mode routes through where a harness and its provider share no
/// wire: one per node, on 127.0.0.1, behind a per-run bearer.
pub mod gateway;
pub mod gitcmd;
/// The seam between the registry and the socket: §2's `node/get` and `tree/subscribe`, and the
/// projection of a replayed node into something a client can be told.
pub mod handler;
/// The home screen bare `marion` opens: Start, Watch, Setup and help.
#[cfg(feature = "client")]
pub mod home;
/// Turn delivery's queue: one inbox per node, the renderer every message arrives through, and the
/// journal records that audit it.
pub mod inbox;
/// §4.3's append-only registry journal, writer side. The records and the replay are
/// `marion-core`'s — this crate is where I/O is allowed.
pub mod journal;
/// The kill a bound sends at expiry: the `ps` walk that finds every descendant group first, and
/// the observed-dead confirmation §6.7 asks for after it.
pub mod kill;
/// An agent's landed branch and the operator's checkout: `marion diff` and `marion merge`.
pub mod landing;
pub mod login;
/// **marion's MCP surface**, shared by `marion-supervisor mcp` (the per-child bridge) and
/// `marion mcp` (the top-level entry point). One dispatch, so there is one spawn path, and it
/// goes over the socket.
pub mod mcp;
/// Pure binding of byte-exact V2 launch state to one ready native facade descriptor.
pub mod native_binding;
/// Native-only fd bootstrap authentication and direct-CLI capability issuance.
pub mod native_bootstrap;
/// Supervisor-owned execution of an authenticated, assembled native command.
pub(crate) mod native_exec;
/// Closed native-versus-structured launch provenance and descriptor-owned lane selection.
pub mod native_intent;
/// Composition of authenticated selection, reservation, PTY launch, and claim, installed by the
/// detached supervisor through `serve::Server::start_with_native_launch`.
pub(crate) mod native_launch;
/// Transparent pane-v1 relay for an authenticated native facade claim.
#[cfg(all(
    feature = "client",
    target_has_atomic = "32",
    any(
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64")
        ),
        all(
            target_os = "linux",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )
))]
pub(crate) mod native_relay;
mod native_tty;
/// `node/get`'s detail: task, activity, usage, workspace and completion, read beside the journal.
pub mod node_detail;
/// What a node is called — label, short id, state word — and which agent a typed id means.
pub mod node_label;
/// The open-file and process ceilings every node starts under.
pub mod node_limits;
/// A node's own `TMPDIR`, removed when its process is reaped.
pub(crate) mod node_tmp;
pub mod notify;
pub mod operator_key;
#[cfg(feature = "client")]
mod pane_client;
/// Turn delivery into an interactive node: a bracketed paste into its pty.
pub mod paste;
/// Which node's process tree a connection comes from: the node token's ancestry check.
pub(crate) mod peer_tree;
/// `doctor`'s checks of the machine itself: the two binaries, the OS, the state dir, git, the node
/// sandbox and Yama.
pub mod preflight;
/// Text a node wrote, with the control characters a terminal would act on removed.
pub mod printable;
/// Owner-only directories and files under the state root: one place decides the modes.
pub mod private_fs;
/// §4.3's registry, running: `marion_core::registry::replay` as a boot path plus a tail, rather
/// than a pure function only tests call.
pub mod procid;
/// `marion profile add|list|use|remove`.
pub mod profile_cli;
/// Profiles: which of the operator's own logins a node runs on, read from `profiles.toml`.
pub mod profiles;
pub mod provider_check;
/// §5.3's display plane: the pty master, its recording, and the thread that reads it. The master
/// lives here and not in a client, because a client that held it would SIGHUP the agent by dying.
pub mod pty;
/// The projects and models the home screen remembers between runs.
/// Races: the supervisor half of `marion_core::race`, driven from seat ends.
pub mod race;
pub mod recent;
pub mod registry;
/// §7.2's supervisor-restart marking: the `Live` → `Orphaned` judgement applied to a replayed
/// tree, and what it refuses to decide without a process to look at.
pub mod restart;
pub mod review;
/// What a subtree adds up to — tokens, changed files, nodes, wall time — as pure arithmetic.
pub mod rollup;
pub mod root;
pub mod rpc;
pub mod run;
/// Search across runs: the per-project digest of every run that ended, and the scan over it.
pub mod search;
/// The serve loop over §2's socket: NDJSON framing, dispatch, and §7.3.1's rule that a dropped
/// socket is not a quit.
pub mod serve;
/// The one producer of `SessionObserved`: a node's harness session id, read from its live stream
/// through its row's grammar and journaled on first sighting.
pub(crate) mod session_watch;
/// §2's unix socket: where it lives, and §5.7's start race that decides who binds it. The path is
/// the same one M2's detached supervisor will bind, which is what makes the split invisible (§10).
pub mod socket;
pub mod spawn;
pub(crate) mod spawn_receive_gate;
/// What each running node has spent so far, as its event sink meters it frame by frame.
pub mod spending;
/// The SDK-neutral dispatch seam: tool name and arguments in, content blocks and an explicit
/// `isError` out, with everything marion means by a tool call on the far side of it.
pub mod tool;
/// Consent for the commands a repository's `.marion/agents.toml` names: `marion trust`.
pub mod trust;
pub mod types_snapshot;
pub mod user_config;
/// marion's commands as a table the library reads: `marion --help`'s lines and the home screen's
/// `:` line both come from it.
pub mod verbs;
/// Event-driven waiting: self-pipes, change signals and file watches that long-lived loops block
/// on instead of sleeping.
pub mod wake;

/// `marion tree` — §5.6's tree pane, and the half of §9's M5 clause 3 that decides what to grey.
/// The drawing is `marion_tui::tree`; the deciding is here, through `doctor::capabilities_at`.
#[cfg(feature = "client")]
pub mod tree;
/// The journal's first production reader: what a person watching a run learns about its
/// children while it is still running.
pub mod watch;
pub mod workflow;
pub mod workflow_file;

/// **Load the harness rows this process can use** (`marion_harness::row_file`): the operator's
/// own, then the repository's this process works in ([`current_repo`]) — and say on stderr which
/// files were refused and why, never on stdout, which `marion mcp` speaks its protocol on.
pub fn install_harness_rows() {
    for e in &marion_harness::row_file::install_user_rows().refused {
        eprintln!("marion: harness row not loaded: {e}");
    }
    if let Some(repo) = current_repo() {
        for e in install_repo_rows(&repo).refused {
            eprintln!("marion: harness row not loaded: {e}");
        }
    }
}

/// **Load the operator's own price rows** ([`user_config::install_prices`]) — and say on stderr,
/// naming the file and line, why a `prices.toml` that cannot be used was not, so pricing never
/// silently ignores it.
pub fn install_operator_prices() {
    if let Err(e) = user_config::install_prices() {
        eprintln!("marion: prices not loaded, the built-in table is used: {e}");
    }
}

/// The repository this process works in: `$MARION_REPO` where it is a node's bridge, else the
/// nearest directory at or above the current one holding a `.git`.
pub fn current_repo() -> Option<std::path::PathBuf> {
    std::env::var_os(marion_harness::mcp_bridge::REPO_ENV)
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_dir().ok().and_then(|d| {
                d.ancestors()
                    .find(|a| a.join(".git").exists())
                    .map(std::path::Path::to_path_buf)
            })
        })
}

/// What loading one repository's rows did: the harnesses loaded, and each refusal in words.
#[derive(Debug, Clone, Default)]
pub struct RepoRows {
    pub loaded: Vec<(marion_core::Harness, std::path::PathBuf)>,
    pub refused: Vec<String>,
}

/// **Load `repo`'s harness rows** — each only if its bytes are trusted ([`trust::require_row`])
/// and no row of the operator's already has its name — once per repository per process, after the
/// operator's own; the same answer on every later call.
pub fn install_repo_rows(repo: &std::path::Path) -> RepoRows {
    use marion_harness::row_file;
    type Done = Vec<(std::path::PathBuf, RepoRows)>;
    static DONE: std::sync::Mutex<Done> = std::sync::Mutex::new(Vec::new());
    let key = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, rows)) = done.iter().find(|(k, _)| *k == key) {
        return rows.clone();
    }
    let mut loaded = row_file::install_user_rows().loaded.clone();
    let mut out = RepoRows::default();
    for path in row_file::row_files(&row_file::repo_dir(repo)) {
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                out.refused.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        if let Err(e) = trust::require_row(&path, &text) {
            out.refused.push(e.to_string());
            continue;
        }
        match row_file::install_one(&path, &text, &loaded, row_file::Layer::Repo) {
            Ok(h) => {
                loaded.push((h, path.clone()));
                out.loaded.push((h, path));
            }
            Err(e) => out.refused.push(e.to_string()),
        }
    }
    done.push((key, out.clone()));
    out
}

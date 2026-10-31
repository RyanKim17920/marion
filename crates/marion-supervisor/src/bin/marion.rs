//! `marion` — the user-facing command (§10).
//!
//! M1 ships exactly one subcommand, `run`, because §9 requires that the root **not** be
//! hand-started: it is marion that gives the root an `AgentId`, an agent-dir and a per-run token,
//! and without those `TaskContract.requester` has no value to carry.
//!
//! It lives in `marion-supervisor` rather than in a `marion-tui` crate of its own because M1 has
//! no TUI and, more to the point, no socket: §9's "no daemon" means no *detached* supervisor, so
//! `marion run` and `marion-supervisor mcp` must reach the *same* `run_spawn`. §10's table moves
//! the socket at M2; splitting the binary out belongs with that move, not before it, when the
//! split would only buy a second copy of the spawn path with nothing to keep the copies honest.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration as StdDuration;

use marion_core::agent_type::AgentTypes;
use marion_core::paths::state_dir_from_env;
use marion_core::production_native_facades;
use marion_supervisor::detach;
use marion_supervisor::facade_cli::dispatch_native_facade_or_legacy;
use marion_supervisor::socket;
use serde_json::Value;

use cli::{Backend, Exit, Place, Word, Words};
use home::home_main;

#[path = "marion/cli.rs"]
mod cli;
#[path = "marion/doctor.rs"]
mod doctor;
#[path = "marion/harness.rs"]
mod harness;
#[path = "marion/home.rs"]
mod home;
#[path = "marion/login.rs"]
mod login;
#[path = "marion/race.rs"]
mod race;
#[path = "marion/run.rs"]
mod run;
#[path = "marion/workflow.rs"]
mod workflow;

/// The tool names `marion mcp` declares in `tools/list`, read off the answer it gives so `--help`
/// cannot drift from it.
fn mcp_tool_names() -> Vec<String> {
    let listed = marion_supervisor::bridge::tools_list_result(
        &Value::Null,
        Ok(&AgentTypes::builtins_only()),
        false,
        // The operator's client is offered `workflow`; which names it lists is not help's news.
        Some(""),
    );
    listed["result"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect()
}

/// Bare `marion` with no terminal, or a first word that is an option marion does not have:
/// `marion --help`'s text on stderr, and exit 2.
fn usage() -> ! {
    eprintln!("{}", cli::top_help());
    std::process::exit(2)
}

/// `marion attach|cancel <id> [--repo <path>] [--state-dir <path>]`: one agent, and which project.
///
/// Its own small parser, as every command has: the only flags it shares with another are the two
/// that answer "which supervisor", and those come from [`Place`], so an attach resolves the same
/// project the run did rather than asking a different supervisor about a node it never heard of.
struct AttachArgs {
    agent_id: String,
    place: Place,
}

fn parse_attach(argv: &[String]) -> Result<AttachArgs, Exit> {
    let mut words = Words::after_verb(argv);
    let (mut target, mut place) = (None, Place::default());
    while let Some(word) = words.next()? {
        match word {
            Word::Flag(f, v) if place.take(f, v, &mut words)? => {}
            Word::Flag(f, _) => return Err(cli::unknown(f)),
            Word::Plain(id) if target.is_none() => target = Some(id),
            Word::Plain(extra) => return Err(Exit::Usage(format!("unexpected `{extra}`"))),
        }
    }
    Ok(AttachArgs {
        agent_id: cli::required(target, "an agent <id>")?,
        place,
    })
}

/// The whole of `marion attach`, from argv to exit code.
fn attach_main(argv: &[String]) -> Result<ExitCode, Exit> {
    let args = parse_attach(argv)?;
    let Some((repo, state)) = resolve_project(&args.place) else {
        return Ok(ExitCode::FAILURE);
    };
    // With nobody serving there is no tree to resolve against, and the id goes on as typed so
    // attach's own refusal — which says why it will not start a supervisor — is what is printed.
    let agent_id = match marion_supervisor::tree::snapshot(&repo, &state) {
        Ok(nodes) => match marion_supervisor::tree::resolve_target(&args.agent_id, &nodes) {
            Ok(id) => id.0,
            Err(e) => {
                eprintln!("marion: {e}");
                return Ok(ExitCode::FAILURE);
            }
        },
        Err(_) => args.agent_id.clone(),
    };
    Ok(
        match marion_supervisor::attach::run(&agent_id, &repo, &state) {
            Ok(marion_supervisor::attach::Leave::Ended) => ExitCode::SUCCESS,
            // After the `Screen` guard has restored the terminal, as the refusal below is.
            Ok(marion_supervisor::attach::Leave::Detached) => {
                eprintln!("{}", marion_supervisor::attach::reattach_hint(&agent_id));
                ExitCode::SUCCESS
            }
            Err(e) => {
                // After the `Screen` guard has restored the terminal — `Session::drop` runs before
                // this returns — so the sentence lands on the operator's real screen rather than on
                // an alternate one that is about to disappear.
                eprintln!("marion: {e}");
                ExitCode::FAILURE
            }
        },
    )
}

/// **The agent `target` names in this project's live tree** ([`marion_supervisor::tree::resolve_target`]):
/// a whole id, a short id or a unique start of one, read off one `tree/subscribe` snapshot. Fails
/// with the snapshot's own sentence when nobody is serving, which is the answer every command that
/// uses this would have given anyway.
fn find_node(
    target: &str,
    repo: &Path,
    state: &Path,
) -> Result<marion_core::contract::AgentId, String> {
    marion_supervisor::tree::snapshot(repo, state)
        .and_then(|nodes| marion_supervisor::tree::resolve_target(target, &nodes))
}

/// The endpoint a `run` or `resume` points at, by [`resolve_reachable_base_url`]'s rule; a refusal
/// is its sentence and the code.
fn endpoint(backend: &Backend) -> Result<Option<String>, ExitCode> {
    resolve_reachable_base_url(
        backend.canned,
        backend.base_url.clone(),
        std::env::var("MARION_BASE_URL").ok(),
    )
    .map_err(|e| {
        eprintln!("marion: {e}");
        ExitCode::FAILURE
    })
}

/// `marion steer <id> [--repo <path>] [--state-dir <path>] [--] <text…>`.
struct SteerArgs {
    /// A whole agent id, a short id or a unique start of one ([`find_node`]).
    target: String,
    text: SteerText,
    place: Place,
}

/// Where the message comes from.
#[derive(Debug, PartialEq, Eq)]
enum SteerText {
    /// The words after the flags, joined with single spaces.
    Words(String),
    /// A lone `-`: stdin, read to its end.
    Stdin,
}

/// The project flags come only **before** the message and `--` ends them, so a message may say
/// anything — including `--repo` or `--help` — without being read as a flag; an unknown flag before
/// the message is a refusal rather than the start of it, because a mistyped `--state-dir` taken as
/// text would steer the right node with the wrong words.
fn parse_steer(argv: &[String]) -> Result<SteerArgs, Exit> {
    let mut words = Words::after_verb(argv);
    let (mut target, mut place, mut first) = (None, Place::default(), None);
    while let Some(word) = words.next()? {
        match word {
            Word::Flag(f, v) if place.take(f, v, &mut words)? => {}
            Word::Flag(f, _) => return Err(cli::unknown(f)),
            Word::Plain(id) if target.is_none() => target = Some(id),
            Word::Plain(w) => {
                first = Some(w);
                break;
            }
        }
    }
    let target = cli::required(target, "an agent <id> and a message")?;
    let mut message: Vec<&str> = first.into_iter().collect();
    message.extend(words.rest());
    let text = match message.as_slice() {
        [] => return Err(Exit::Usage("needs a message after the <id>".into())),
        ["-"] => SteerText::Stdin,
        ["-", ..] => {
            return Err(Exit::Usage(
                "`-` reads the message from stdin and takes nothing after it".into(),
            ));
        }
        _ => SteerText::Words(message.join(" ")),
    };
    Ok(SteerArgs {
        target,
        text,
        place,
    })
}

/// A piped message without the one line ending the pipe added: `echo x | marion steer id -` means
/// `x`, not `x` and a newline. Only one, and nothing else is trimmed — the rest is the message.
fn piped_message(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    text
}

/// **The whole of `marion steer`**: resolve the target against one `tree/subscribe` snapshot, send
/// `node/steer` as the operator (`caller: None`), and print what the supervisor said.
///
/// Exit 0 when the message was queued, printing where it goes; exit 1 with the supervisor's own
/// sentence when it was refused. Like `ls` it starts no supervisor: a supervisor started here
/// would have no node to steer, and "unknown node" would be a lie about the operator's agents.
fn steer_main(argv: &[String]) -> Result<ExitCode, Exit> {
    let args = parse_steer(argv)?;
    let text = match args.text {
        SteerText::Words(w) => w,
        SteerText::Stdin => {
            let mut buf = String::new();
            if let Err(e) = io::Read::read_to_string(&mut io::stdin(), &mut buf) {
                eprintln!("marion: reading the message from stdin: {e}");
                return Ok(ExitCode::FAILURE);
            }
            piped_message(buf)
        }
    };
    if text.trim().is_empty() {
        eprintln!("marion: the message is empty, so there is nothing to steer with");
        return Ok(ExitCode::FAILURE);
    }
    let Some((repo, state)) = resolve_project(&args.place) else {
        return Ok(ExitCode::FAILURE);
    };
    let steered = find_node(&args.target, &repo, &state).and_then(|agent_id| {
        let sock = socket::socket_paths(&state, &socket::project_root(&repo), socket::own_uid());
        marion_supervisor::courier::steer(&sock, &agent_id, &text, None).map_err(|e| e.to_string())
    });
    Ok(match steered {
        Ok(s) => {
            println!("marion: {}", s.sentence());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("marion: {e}");
            ExitCode::FAILURE
        }
    })
}

/// **The whole of `marion cancel`**: resolve the target against one snapshot, send `node/cancel`
/// as the operator — or `node/kill` with `--force` — and print what happened.
///
/// Exit 0 with the node's new state and how many nodes ended; exit 1 with the supervisor's own
/// sentence when it refused — a node already ended, one still spawning with nothing to signal.
/// Like `steer` it starts no supervisor, for `steer`'s reason. It does not ask for confirmation: a
/// command typed at a shell is the confirmation, and the home screen asks before it runs this.
fn cancel_main(argv: &[String]) -> Result<ExitCode, Exit> {
    let force = argv.iter().skip(1).any(|a| a == "--force");
    let argv: Vec<String> = argv.iter().filter(|a| *a != "--force").cloned().collect();
    let args = parse_attach(&argv)?;
    let Some((repo, state)) = resolve_project(&args.place) else {
        return Ok(ExitCode::FAILURE);
    };
    let ended = find_node(&args.agent_id, &repo, &state).and_then(|agent_id| {
        let sock = socket::socket_paths(&state, &socket::project_root(&repo), socket::own_uid());
        let answered = if force {
            marion_supervisor::courier::kill(&sock, &agent_id).map(|r| (r.state, Vec::new()))
        } else {
            marion_supervisor::courier::cancel(&sock, &agent_id).map(|r| (r.state, r.nodes))
        };
        answered
            .map(|(state, nodes)| (agent_id, state, nodes))
            .map_err(|e| e.to_string())
    });
    Ok(match ended {
        Ok((id, state, nodes)) => {
            let state = match state {
                marion_core::node::NodeState::Exited(s) => s.word().to_string(),
                other => format!("{other:?}").to_lowercase(),
            };
            let forced = nodes.iter().filter(|n| n.forced).count();
            let below = nodes.len().saturating_sub(1);
            let mut line = format!(
                "marion: {} ended: {state}",
                marion_supervisor::tree::short_id(&id.0)
            );
            if below > 0 {
                line.push_str(&format!(
                    ", with {below} node{} below it",
                    if below == 1 { "" } else { "s" }
                ));
            }
            if forced > 0 {
                line.push_str(&format!(
                    "; {forced} ignored the abort or had none and were killed"
                ));
            }
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("marion: {e}");
            ExitCode::FAILURE
        }
    })
}

/// **Which project a command means**: [`Place`]'s two flags, resolved once for every command.
///
/// The pair is a *repo* and a *state dir* resolved together because §2 keys the socket on both,
/// and two copies of that resolution is exactly how one command ends up dialling a different
/// supervisor than another.
fn resolve_project(place: &Place) -> Option<(PathBuf, PathBuf)> {
    let repo = place.repo.clone().unwrap_or_else(|| {
        default_repo(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    });
    let repo = match repo.canonicalize() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("marion: cannot resolve repo {}: {e}", repo.display());
            return None;
        }
    };
    let state = state_dir_or_report(place.state_dir.as_deref())?;
    Some((repo, state))
}

/// **The one place the CLI resolves a state directory**, for every verb: `--state-dir`, else
/// [`state_dir_from_env`]'s rule, which the native facade (`socket::resolve_state_dir`) reads too,
/// so `marion claude` and `marion ls` in one shell find the same supervisor.
fn state_dir_or_report(explicit: Option<&str>) -> Option<std::path::PathBuf> {
    let state = state_dir_from_env(explicit);
    if state.is_none() {
        eprintln!(
            "marion: cannot resolve a state directory (set --state-dir, $MARION_STATE_DIR or $HOME)"
        );
    }
    state
}

/// marion's own canned provider, where a run points under `--canned`.
const CANNED_BASE_URL: &str = "http://127.0.0.1:8099/v1";

/// Whether a base URL names a host on this machine's loopback interface.
///
/// Hand-rolled rather than parsed, because marion has no URL dependency and the question is
/// narrower than parsing: *is the authority a loopback name*. It takes the authority — after the
/// scheme, before the first `/`, `?` or `#` — drops any `user:pass@`, unwraps an IPv6 literal's
/// brackets, drops the port, and compares. `127.0.0.0/8` is matched as a range, because
/// `http://127.0.0.2:8099` is quite as loopback as `127.0.0.1` and a string equality would miss it.
///
/// It errs toward *saying yes*: a false positive refuses a live run that would have worked and
/// costs the operator a flag, while a false negative sends a real credential to a fake server.
fn is_loopback_url(url: &str) -> bool {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host_port.strip_prefix('[') {
        // An IPv6 literal: everything up to the closing bracket, port and all left outside.
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host_port.rsplit_once(':').map_or(host_port, |(h, _)| h),
    };
    let host = host.trim().to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host == "0:0:0:0:0:0:0:1"
        || host
            .strip_prefix("127.")
            .is_some_and(|_| host.split('.').count() == 4)
}

/// The endpoint a run points at, and the safety gate on the one combination that must not exist.
///
/// By default the answer is **no endpoint at all**: each harness resolves the vendor it is already
/// logged in to, which is the whole premise — marion overlays nothing rather than pointing the node
/// somewhere. `$MARION_BASE_URL` is ignored there for that reason; it names marion's canned server,
/// and inheriting it silently is precisely the accident below. Under `--canned` it is the flag,
/// then the environment, then marion's own provider.
///
/// **`--base-url` without `--canned` is refused, in two flavours.** Both are errors rather than
/// precedence rules, and they are kept apart because the operator's diagnosis differs even though
/// the remedy does not:
///
/// 1. **A loopback endpoint** is the one combination that aims a real credential at a fake server:
///    the operator's own key or OAuth token, sent in the clear to whatever is listening on that
///    port. Every other flag conflict here costs a run; this one can cost a credential.
/// 2. **Any other endpoint** — a proxy or a gateway — is refused because *marion does not implement
///    it*. This is the §12 accept-and-ignore shape, and until this refusal landed marion was the
///    one producing it: `root::compile` copied the URL into `LaunchSpec.base_url` and **every
///    adapter then dropped it** under [`Auth::Inherited`] (claude's `(None, None)` arm, gemini's
///    `GOOGLE_GEMINI_BASE_URL` push gated on `Canned`, codex's and opencode's `config_files` early
///    returns). So an operator pointed marion at a corporate gateway, got no error, and the node
///    reached the vendor directly with a real credential — traffic leaving the perimeter the
///    gateway existed to hold, logged nowhere they could see. `tests/it_canned/auth_mode.rs` pins
///    each adapter's drop, which is now defence in depth behind this gate.
///
/// **Refusing rather than implementing is the deliberate, reversible direction**, exactly as with
/// `isolation: "remote"` in `spawn::SpawnError`. Honouring a gateway is a real feature —
/// LiteLLM and corporate proxies are ordinary — and it can land later against this refusal. What
/// cannot be undone is teaching an operator that marion silently reaches the vendor: the missing
/// capability is merely absent, while advertising one that does not exist is the bug. The usage
/// text is part of that promise and is corrected alongside this.
///
/// **`--canned` is untouched.** Endpoint, environment, then marion's own provider — that is the
/// whole test suite's launch path, and it is the half a careless refusal breaks.
///
/// By default the answer is **no endpoint at all**: each harness resolves the vendor it is already
/// logged in to, which is the whole premise — marion overlays nothing rather than pointing the node
/// somewhere. `$MARION_BASE_URL` is ignored there for that reason; it names marion's canned server,
/// and inheriting it silently is precisely the accident case 1 refuses loudly.
///
/// [`Auth::Inherited`]: marion_harness::Auth::Inherited
fn resolve_base_url(
    canned: bool,
    explicit: Option<String>,
    from_env: Option<String>,
) -> Result<Option<String>, String> {
    match (canned, explicit) {
        (false, Some(u)) if is_loopback_url(&u) => Err(format!(
            "a loopback --base-url ({u}) without --canned is refused: marion runs the node \
             against the vendor the operator is logged in to, so it presents a real credential, \
             and a loopback endpoint is marion's canned provider or some other local process — \
             the combination sends a real credential to a fake server. Drop --base-url to let the \
             harness reach its own vendor, or pass --canned to run against the canned endpoint."
        )),
        (false, Some(u)) => Err(format!(
            "--base-url ({u}) without --canned is not implemented — marion accepts no endpoint for \
             a node that presents the operator's own login. Every adapter drops it in that mode \
             (claude emits no ANTHROPIC_BASE_URL, gemini no GOOGLE_GEMINI_BASE_URL, codex no \
             model_providers entry, opencode no provider block), so the run would have reached the \
             vendor directly while looking like it honoured the gateway. Drop --base-url to let \
             the harness reach its own vendor, or pass --canned to run against marion's canned \
             endpoint. Pointing a real credential through a proxy is a reasonable thing to want; \
             marion will not pretend to do it until it does."
        )),
        (false, None) => Ok(None),
        (true, explicit) => Ok(Some(
            explicit
                .or(from_env)
                .unwrap_or_else(|| CANNED_BASE_URL.into()),
        )),
    }
}

/// How long `--canned` waits for its provider to accept a connection before refusing the run.
const CANNED_PROBE: StdDuration = StdDuration::from_secs(1);

/// **Is anything listening at the canned endpoint?** A bounded TCP connect, nothing more.
///
/// Measured: `marion run codex --prompt "say hello" --canned` with no provider on :8099 hung
/// forever — the harness retries a refused connection without end (opencode never exits on one at
/// all, S13) — and left the root and its supervisor running after the client was killed. A connect
/// probe turns that into one sentence naming the command that starts the provider. It proves only
/// that a port is open, not that the listener is marion's provider; that is the operator's to say.
fn canned_endpoint_listening(url: &str) -> Result<(), String> {
    use std::net::{TcpStream, ToSocketAddrs};
    let not_listening = |why: &str| {
        format!(
            "--canned points at {url}, and {why}. Start marion's canned provider first, from a \
             marion checkout: `cargo install --path crates/marion-provider` and then \
             `marion-canned &` (MARION_CANNED_PORT picks the port, default 8099), or pass \
             --base-url for one that is already running. Drop --canned to run on your own login."
        )
    };
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| not_listening("that is not an http:// URL"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let has_port = match authority.strip_prefix('[') {
        Some(v6) => v6.contains("]:"),
        None => authority.contains(':'),
    };
    let target = match (has_port, scheme) {
        (true, _) => authority.to_string(),
        (false, "https") => format!("{authority}:443"),
        (false, _) => format!("{authority}:80"),
    };
    let addrs: Vec<_> = target
        .to_socket_addrs()
        .map_err(|e| not_listening(&format!("its address does not resolve ({e})")))?
        .collect();
    if addrs
        .iter()
        .any(|a| TcpStream::connect_timeout(a, CANNED_PROBE).is_ok())
    {
        return Ok(());
    }
    Err(not_listening("nothing is listening there"))
}

/// [`resolve_base_url`], then [`canned_endpoint_listening`] on the endpoint it chose: one refusal
/// path for `run`, `resume` and `mcp`, so none of them can hang on a provider that is not there.
fn resolve_reachable_base_url(
    canned: bool,
    explicit: Option<String>,
    from_env: Option<String>,
) -> Result<Option<String>, String> {
    let url = resolve_base_url(canned, explicit, from_env)?;
    if let Some(u) = &url {
        canned_endpoint_listening(u)?;
    }
    Ok(url)
}

/// `--repo`'s default: the enclosing git repository, else the working directory itself.
///
/// A `.git` **entry**, not a `.git` directory: a linked worktree and a submodule both carry a
/// `.git` *file*, and treating those as "not a repository" would silently scope a node to a
/// subdirectory of the checkout the operator is standing in.
fn git_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

fn default_repo(cwd: &Path) -> PathBuf {
    git_root(cwd).unwrap_or_else(|| cwd.to_path_buf())
}

/// `marion mcp`'s flags — the two groups of `marion run`'s that say *which project and which
/// provider*, and none of the ones that describe a run.
///
/// There is no `--prompt`, no `--model`, no `--timeout` and no `--no-change-record`, because this
/// command does not perform a run: it serves a tool the client's model calls, and every one of
/// those is a field of the `spawn` call rather than of the server. Accepting them here would be a
/// second place a run's shape is decided, silently losing to the tool call whenever the two
/// disagreed.
#[derive(Debug, PartialEq, Eq, Default)]
struct McpArgs {
    place: Place,
    backend: Backend,
}

/// **An unknown flag is a refusal, never a silent ignore** — and it matters more here than
/// anywhere, because these flags arrive out of an MCP client's config file where nobody is watching
/// a terminal: a mistyped `--state-dir` that fell through would serve a different project's fleet
/// than the one the operator wrote down, and answer every call successfully.
fn parse_mcp_args(argv: &[String]) -> Result<McpArgs, Exit> {
    let mut words = Words::after_verb(argv);
    let mut args = McpArgs::default();
    while let Some(word) = words.next()? {
        match word {
            Word::Flag(f, v) if args.place.take(f, v, &mut words)? => {}
            Word::Flag(f, v) if args.backend.take(f, v, &mut words)? => {}
            Word::Flag(f, _) => return Err(cli::unknown(f)),
            Word::Plain(extra) => return Err(Exit::Usage(format!("unexpected `{extra}`"))),
        }
    }
    Ok(args)
}

/// `marion mcp`. **It never falls through to another parser**: it speaks JSON-RPC on stdout from
/// its first line, and a refusal goes to stderr as [`cli::dispatch`] prints every refusal.
fn mcp_main(argv: &[String]) -> Result<ExitCode, Exit> {
    Ok(run_mcp(parse_mcp_args(argv)?))
}

/// **`marion mcp` — marion as an MCP server, for a client marion did not start.**
///
/// §10's `marion` is the user-facing command and §5.4's control MCP is how an agent addresses
/// marion; until now the second was only ever reachable *from inside* a node marion had spawned.
/// This is the same surface pointed the other way: an external MCP client — Claude Code's
/// `.mcp.json`, another agent, an editor — gets `spawn`, `wait`, `status` and `list`, and its
/// `spawn` creates a **root**.
///
/// **It is a socket client and it is not privileged**, which is the whole of why it may exist at
/// all. Every frame it answers is composed out of §2's fifteen methods over the same socket
/// `marion run` dials; it starts no process; and `mcp::Principal` is where the one difference
/// between it and a per-child bridge is written down. See
/// `mcp::tests::the_mcp_entry_point_has_no_spawn_path_of_its_own` for the rule and
/// `mcp::Principal::ensure_supervisor` for the one thing the two surfaces genuinely decide
/// differently.
///
/// **Everything it resolves, it resolves exactly as `marion run` does**, and from the same
/// functions rather than from copies: `default_repo`, `state_dir`, `socket::project_root`,
/// `socket::socket_paths`, `resolve_base_url`. A `marion mcp` and a `marion run` given the same
/// `--repo` must reach the same supervisor over the same journal, and two derivations that agree
/// today are two derivations that can stop agreeing.
///
/// **Nothing but JSON-RPC reaches stdout.** stdout is the protocol here — an MCP client parses
/// every line of it — so each refusal below goes to stderr and ends the process, rather than
/// printing something the client would try to read as a frame.
fn run_mcp(args: McpArgs) -> ExitCode {
    let Some((repo, state)) = resolve_project(&args.place) else {
        return ExitCode::FAILURE;
    };
    // Not probed for a listener, unlike `run`'s: this server may outlive a canned provider that
    // starts after it, and each spawn is refused on its own if nothing answers.
    let base_url = match resolve_base_url(
        args.backend.canned,
        args.backend.base_url.clone(),
        std::env::var("MARION_BASE_URL").ok(),
    ) {
        Ok(u) => u,
        Err(e) => {
            eprintln!("marion: {e}");
            return ExitCode::FAILURE;
        }
    };
    let program = supervisor_binary();
    // §2's key — the git common dir — for the socket and for §4.3's tree both, which is the pairing
    // the run path documents at length. One `project_root`, spent twice.
    let project_key = socket::project_root(&repo);
    let sock = socket::socket_paths(&state, &project_key, socket::own_uid());
    let project = marion_core::paths::ProjectDir::new(&state, &project_key);
    let auth = args.backend.auth();
    marion_supervisor::mcp::serve_stdio(marion_supervisor::mcp::Principal::TopLevel(Box::new(
        marion_supervisor::mcp::TopLevel::new(
            sock,
            project,
            repo,
            detach::Launch {
                program,
                state_dir: state,
                project_root: project_key,
                // §5.7's own default, for the reason the run path gives: whichever client starts a
                // supervisor fixes the grace for every later one, so this is not a number a
                // resident MCP server gets to choose on everybody else's behalf.
                idle_grace: RUN_IDLE_GRACE,
                auth,
                base_url,
            },
        ),
    )));
    ExitCode::SUCCESS
}

/// **The refusal a run dies with when its supervisor is not there.**
///
/// One sentence, in marion's own voice, naming what failed — and no fallback. Until step 6 a
/// missing supervisor cost this run the socket and not the work, because the root was driven in
/// this process; it is not any more, so there is nothing to fall back *to*, and inventing one would
/// be the silent-degradation shape this codebase keeps deleting: a run that looked identical while
/// leaving a live root nothing could reach, kill or re-attach to.
fn supervisor_unreachable(socket: &Path, why: &str) -> String {
    format!(
        "marion: this project's supervisor is what runs the root, and marion could not use it: \
         {why} ({}). Nothing was started. There is no in-process fallback: a root marion drove \
         itself would be one no supervisor could watch, stop or hand to `marion attach`.",
        socket.display()
    )
}

/// The §5.7 idle grace `marion run` asks a supervisor it starts to use.
///
/// **The supervisor's own default, deliberately not a number this client chose.** See the call
/// site: whichever client starts a supervisor fixes its grace for every later client, so a value
/// justified by *this* command's lifetime would be imposed on a TUI that had no say in it.
const RUN_IDLE_GRACE: StdDuration = marion_supervisor::serve::DEFAULT_IDLE_GRACE;

fn main() -> ExitCode {
    // Before anything holds a secret: `marion login` reads a key, and every child inherits this.
    let _ = marion_supervisor::private_fs::forbid_core_dumps();
    // Before anything parses an agent type or names a harness: the operator's own rows.
    marion_supervisor::install_harness_rows();
    let native_facades = production_native_facades();
    dispatch_native_facade_or_legacy(
        std::env::args_os().skip(1),
        &native_facades,
        // §5.7's start, the same one `run_main` and `resume_main` take: dial this project's
        // supervisor and start one only if nothing answers. A facade has no marion flags, so what
        // stage 3 is told is the zero-configuration pair — the operator's own login and no
        // endpoint — and the grace every other client leaves to the supervisor.
        || {
            marion_supervisor::facade_cli::ensure_supervisor_then_connect(|state, project_root| {
                detach::Launch {
                    program: supervisor_binary(),
                    state_dir: state.to_path_buf(),
                    project_root: project_root.to_path_buf(),
                    idle_grace: RUN_IDLE_GRACE,
                    auth: marion_harness::Auth::Inherited,
                    base_url: None,
                }
            })
        },
        marion_supervisor::facade_cli::relay_native_facade,
        io::stderr(),
        legacy_main,
    )
}

/// The `marion-supervisor` beside this binary, or its bare name for `$PATH` when there is none —
/// what `marion run`, `marion resume` and the facade all start.
fn supervisor_binary() -> PathBuf {
    match std::env::current_exe().map(|p| p.with_file_name("marion-supervisor")) {
        Ok(p) if p.exists() => p,
        _ => PathBuf::from("marion-supervisor"),
    }
}

fn legacy_main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(first) = argv.first().map(String::as_str) else {
        // Bare `marion`: the home screen, on a terminal. Anywhere else there is nobody to press a
        // key, so it prints the help and fails rather than drawing into a pipe.
        return home_main();
    };
    match first {
        "--help" | "-h" | "help" => match argv.get(1).map(|w| (w, cli::verb(w))) {
            None => println!("{}", cli::top_help()),
            Some((_, Some(verb))) => println!("{}", (verb.help)()),
            Some((word, None)) => return unknown_command(word),
        },
        "--version" | "-V" => println!("marion {}", env!("CARGO_PKG_VERSION")),
        word => match cli::verb(word) {
            Some(verb) => return cli::dispatch(verb, &argv),
            // `marion <anything> --help` still answers with the help, as it always has.
            None if cli::asks_for_help(&argv[1..]) => println!("{}", cli::top_help()),
            None => return unknown_command(word),
        },
    }
    ExitCode::SUCCESS
}

/// A first word that is no command: one line naming it, not a screen of help that would bury what
/// went wrong.
fn unknown_command(word: &str) -> ExitCode {
    eprintln!(
        "marion: unknown command `{word}`; `marion run <agent-type> --prompt <text>` runs an \
         agent, and `marion --help` lists every command"
    );
    ExitCode::from(2)
}

/// `marion export`, parsed by its own module over the same project resolution as every verb.
fn export_main(argv: &[String]) -> Result<ExitCode, Exit> {
    if cli::asks_for_help(&argv[1..]) {
        return Err(Exit::Help);
    }
    Ok(marion_supervisor::export::cli::main(
        &argv[1..],
        |repo, state_dir| {
            resolve_project(&Place {
                repo,
                state_dir: state_dir.map(str::to_string),
            })
        },
    ))
}

/// `marion trust`, parsed by its own module.
fn trust_main(argv: &[String]) -> Result<ExitCode, Exit> {
    if cli::asks_for_help(&argv[1..]) {
        return Err(Exit::Help);
    }
    Ok(marion_supervisor::trust::cli_main(&argv[1..]))
}

/// `marion notify`, parsed by its own module.
fn notify_main(argv: &[String]) -> Result<ExitCode, Exit> {
    let mut words = Words::after_verb(argv);
    let mut place = Place::default();
    let mut verb: Vec<String> = Vec::new();
    while let Some(word) = words.next()? {
        match word {
            Word::Flag(f, v) if place.take(f, v, &mut words)? => {}
            Word::Flag(f, _) => return Err(cli::unknown(f)),
            Word::Plain(w) => verb.push(w.to_string()),
        }
    }
    let code = marion_supervisor::notify::main(&verb);
    let turned = match verb.first().map(String::as_str) {
        Some("on") => Some(true),
        Some("off") => Some(false),
        _ => None,
    };
    if let (Some(enabled), true) = (turned, code == ExitCode::SUCCESS) {
        tell_running_supervisor(&place, enabled);
    }
    Ok(code)
}

/// **The running supervisor of this project turns its notices on or off now**, rather than when it
/// next starts. Nothing is started where none is running, and a supervisor that cannot be reached
/// is left to read the file when it next starts; either way the file already says it.
fn tell_running_supervisor(place: &Place, enabled: bool) {
    let Some((repo, state)) = resolve_project(place) else {
        return;
    };
    let sock = socket::socket_paths(&state, &socket::project_root(&repo), socket::own_uid());
    if std::os::unix::net::UnixStream::connect(sock.socket()).is_err() {
        return;
    }
    match marion_supervisor::courier::notify_configure(&sock, enabled) {
        Ok(now) => println!(
            "marion: this project's running supervisor has them {} now",
            if now { "on" } else { "off" }
        ),
        Err(e) => eprintln!("marion: this project's running supervisor was not told: {e}"),
    }
}

#[cfg(test)]
mod tests {

    /// **`--canned` against a port nobody listens on is refused at once, naming how to start the
    /// provider**, instead of the run hanging forever on a provider that will never answer (the
    /// README's first command did exactly that). A listening port passes.
    #[test]
    fn a_canned_endpoint_that_is_not_listening_is_refused_fast_with_the_command_to_start_one() {
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = dead.local_addr().unwrap().port();
        drop(dead);
        let url = format!("http://127.0.0.1:{port}/v1");
        let started = std::time::Instant::now();
        let e = canned_endpoint_listening(&url).expect_err("nothing listens there");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "bounded"
        );
        assert!(e.contains(&url), "{e}");
        assert!(
            e.contains("marion-canned"),
            "it names the provider binary: {e}"
        );
        assert!(e.contains("MARION_CANNED_PORT"), "and how to aim it: {e}");

        let live = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/v1", live.local_addr().unwrap().port());
        assert_eq!(canned_endpoint_listening(&url), Ok(()));
        assert!(
            canned_endpoint_listening("not a url").is_err(),
            "an unreadable endpoint is refused, not probed as a guess"
        );
    }

    pub(super) fn words(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    /// **Every command is one row of the table, and every row is reachable by its word** — the
    /// dispatch's whole contract. An old spelling reaches its command and is listed nowhere; a
    /// word that is no command is not guessed at.
    #[test]
    fn every_command_is_a_row_and_its_old_spellings_reach_it() {
        for v in cli::VERBS {
            assert_eq!(cli::verb(v.name).map(|found| found.name), Some(v.name));
        }
        assert_eq!(cli::VERBS.len(), 18, "a command was added or dropped");
        assert_eq!(cli::verb("list").map(|v| v.name), Some("ls"));
        assert_eq!(cli::verb("tree").map(|v| v.name), Some("ls"));
        assert!(cli::verb("bogus").is_none());
        let top = cli::top_help();
        for v in cli::VERBS {
            match v.summary {
                Some(_) => assert!(top.contains(&format!("  {:<9}", v.name)), "{}", v.name),
                None => assert!(!top.contains(&format!("  {} ", v.name)), "{}", v.name),
            }
        }
        assert!(!top.contains("  tree"), "an old spelling is listed:\n{top}");
    }

    /// **Each command's `--help` is its own**, short enough to read, and names the command it
    /// belongs to — not one screen of every command's details.
    #[test]
    fn each_command_has_its_own_short_help() {
        for v in cli::VERBS {
            let help = (v.help)();
            assert!(help.starts_with("usage: marion "), "{}:\n{help}", v.name);
            let widest = help.lines().map(|l| l.chars().count()).max().unwrap_or(0);
            assert!(
                widest <= 92,
                "{} help runs {widest} columns wide:\n{help}",
                v.name
            );
            assert!(
                help.lines().count() <= 40,
                "{} help is a wall:\n{help}",
                v.name
            );
            assert!(
                !help.contains('§'),
                "{} help cites the spec:\n{help}",
                v.name
            );
        }
        assert!(!cli::top_help().contains('§'));
        assert!(cli::top_help().lines().count() <= 30);
    }

    /// The two flags an attach shares with a run are the two that answer *which supervisor* — §2
    /// keys one on the git common dir, so an attach that resolved a different project would ask a
    /// supervisor that has never heard of the node.
    #[test]
    fn attach_takes_an_id_and_the_two_flags_that_choose_a_supervisor() {
        let got = parse_attach(&words(&["attach", "a-1"])).expect("`marion attach a-1` parses");
        assert_eq!(got.agent_id, "a-1");
        assert_eq!(got.place, Place::default());
        let got = parse_attach(&words(&[
            "attach",
            "a-1",
            "--repo",
            "/r",
            "--state-dir",
            "/s",
        ]))
        .expect("both flags parse");
        assert_eq!(got.place.repo.as_deref(), Some(Path::new("/r")));
        assert_eq!(got.place.state_dir.as_deref(), Some("/s"));
    }

    /// An unknown flag is a refusal, never a silent ignore: a mistyped `--state-dir` that fell
    /// through would dial a supervisor under `$HOME` and report the operator's live node as missing.
    #[test]
    fn an_attach_flag_marion_does_not_know_is_refused_rather_than_ignored() {
        for bad in [
            vec!["attach"],
            vec!["attach", "--repo", "/r"],
            vec!["attach", "a-1", "--prompt", "go"],
            vec!["attach", "a-1", "--repo"],
            vec!["attach", "a-1", "--canned"],
            vec!["attach", "a-1", "b-2"],
        ] {
            assert!(parse_attach(&words(&bad)).is_err(), "{bad:?} was accepted");
        }
    }

    /// **`marion steer <id> [--repo p] [--state-dir p] [--] <text…>`**: the project flags only
    /// before the text, the words after them joined with single spaces, and a lone `-` meaning
    /// stdin. `--` ends the flags, so a message that begins with a dash can still be sent. Every
    /// other shape is a refusal — above all a missing message, which would queue an empty turn.
    #[test]
    fn steer_takes_a_target_the_project_flags_and_a_message() {
        let plain = parse_steer(&words(&["steer", "8ea3", "use", "the", "v2", "API"]))
            .expect("`marion steer <id> <text…>` parses");
        assert_eq!(plain.target, "8ea3");
        assert_eq!(plain.text, SteerText::Words("use the v2 API".into()));
        assert_eq!(plain.place, Place::default());

        let flagged = parse_steer(&words(&[
            "steer",
            "8ea3",
            "--repo",
            "/r",
            "--state-dir",
            "/s",
            "--",
            "--repo",
            "is",
            "text",
        ]))
        .expect("flags, then `--`, then text");
        assert_eq!(flagged.place.repo.as_deref(), Some(Path::new("/r")));
        assert_eq!(flagged.place.state_dir.as_deref(), Some("/s"));
        assert_eq!(flagged.text, SteerText::Words("--repo is text".into()));

        let piped = parse_steer(&words(&["steer", "8ea3", "-"])).expect("`-` reads stdin");
        assert_eq!(piped.text, SteerText::Stdin);
        let quoted = parse_steer(&words(&["steer", "8ea3", "text", "-"])).expect("a dash in text");
        assert_eq!(quoted.text, SteerText::Words("text -".into()));

        for bad in [
            vec!["steer"],
            vec!["steer", "8ea3"],
            vec!["steer", "8ea3", "--"],
            vec!["steer", "--repo", "/r"],
            vec!["steer", "8ea3", "--repo"],
            vec!["steer", "8ea3", "--canned", "hi"],
            vec!["steer", "8ea3", "-", "more"],
        ] {
            assert!(parse_steer(&words(&bad)).is_err(), "{bad:?} was accepted");
        }
    }

    /// A message read from stdin loses the one newline a pipe adds, and nothing else.
    #[test]
    fn a_piped_message_loses_only_its_trailing_newline() {
        assert_eq!(piped_message("use v2\n".into()), "use v2");
        assert_eq!(piped_message("use v2\r\n".into()), "use v2");
        assert_eq!(piped_message("a\nb\n\n".into()), "a\nb\n");
        assert_eq!(piped_message("  keep  ".into()), "  keep  ");
    }

    /// Endpoint mode starts with `marion key add`, so its help names every form a user reaches
    /// for: a label, stdin, the provider's env var, the listing, a custom provider, removal. The
    /// old `login`/`logout` still run and are listed nowhere.
    #[test]
    fn the_key_help_names_add_list_and_rm() {
        let text = (cli::verb("key").unwrap().help)();
        for needle in [
            "marion key add <provider>[:<label>]",
            "--stdin",
            "--from-env",
            "marion key list",
            "marion key add custom <id> --url <url> --wire <wire>",
            "marion key rm <provider>[:<label>]",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        // Its two old spellings: rows of their own that share its help, listed nowhere.
        let hidden: Vec<&str> = cli::VERBS
            .iter()
            .filter(|v| v.summary.is_none() && (v.help)() == text)
            .map(|v| v.name)
            .collect();
        assert_eq!(hidden.len(), 2, "{hidden:?}");
        for old in hidden {
            assert!(
                !cli::top_help().contains(&format!("  {old} ")),
                "{old} is not listed"
            );
        }
    }

    /// **§9's M5 clause 3 needs a UI an operator can actually open**, and a tree screen reachable
    /// from no binary is the "fully tested in isolation, wired to nothing" failure this repo has
    /// shipped more than once. Discoverable (bare `marion` and `ls` are both in the help), and
    /// wired: `ls` resolves a project, so an unresolvable repo fails there.
    #[test]
    fn the_watch_screen_is_reachable_from_this_binary() {
        let text = cli::top_help();
        assert!(text.contains("home screen"), "{text}");
        assert!(text.contains("  ls "), "{text}");
        assert_eq!(
            ls_main(&words(&["ls", "--repo", "/nonexistent-marion-ls-smoke"])),
            Ok(ExitCode::FAILURE)
        );
    }
    use super::home::ls_main;
    use super::*;

    // The shared self-removing scratch dir, rather than the tenth hand-rolled copy of one.
    //
    // **The local copy's stated reason was true when written and quietly stopped being true**, so
    // it is corrected here rather than merely deleted. It read: *"`marion` ships no dev-dependency
    // for this and one flag's default does not justify adding one."* `marion-testsupport` has
    // since become a dev-dependency of this package, and a bin target gets dev-dependencies in its
    // test build — so the helper this file hand-rolled was already reachable, and had been for a
    // while. The next person to want a temp dir here should find out it is free rather than
    // inherit a justification for writing an eleventh copy. Cargo.toml says the same thing from
    // the other end: a dev-dependency was chosen precisely so that `#[cfg(test)]` code *inside*
    // this crate could reach the guard, which is exactly this call site.
    //
    // **The `AtomicU32` went with it, deliberately.** It disambiguated a tag reused within one
    // test; the two call sites left use distinct tags once each, and `scratch` already appends the
    // pid and a thread tag. A counter kept "just in case" would be a second uniqueness scheme
    // competing with the one in the shared helper.
    //
    // **Bind the guard for the whole test.** `scratch("x").join("y")` drops it at the end of that
    // statement — see the `nogit` test below, which was written in exactly that shape back when it
    // was harmless.
    use marion_testsupport::scratch;

    /// **The safety gate.** Without `--canned` the node presents the operator's own credential; a
    /// loopback endpoint is marion's canned provider or some other local process. The combination
    /// sends a real credential to a fake server, and it is the one flag conflict whose cost is the
    /// operator's account rather than the run — so it is an error, not a precedence rule. Inverting
    /// the default moved this gate onto the *common* path, so it matters more than it used to.
    #[test]
    fn a_loopback_base_url_without_canned_is_refused_and_the_refusal_says_why() {
        for u in [
            "http://127.0.0.1:8099/v1",
            "http://localhost:8099/v1",
            "http://[::1]:8099/v1",
            "https://127.0.0.2/v1",
            "http://127.0.0.1",
        ] {
            let e = resolve_base_url(false, Some(u.into()), None)
                .expect_err("{u} is loopback and real auth must refuse it");
            assert!(e.contains(u), "the refusal must quote the URL: {e}");
            assert!(
                e.contains("real credential") && e.contains("fake server"),
                "it must name why, not merely refuse: {e}"
            );
            assert!(
                e.contains("--canned"),
                "it must name the flag that makes the run legal: {e}"
            );
            // …and it is precisely a *conflict*: the same URL under --canned is the normal case.
            assert_eq!(
                resolve_base_url(true, Some(u.into()), None),
                Ok(Some(u.into()))
            );
        }
    }

    /// **A gateway under real auth is refused because marion does not implement it.**
    ///
    /// This assertion used to be its own inverse: the endpoint was returned, on the reasoning that
    /// a proxy is a legitimate thing to point a real credential at. That reasoning is still sound
    /// as a *feature* and wrong as a *description* — no adapter ever passed the endpoint on. Under
    /// `Auth::Inherited` claude compiles `(None, None)`, gemini gates its `GOOGLE_GEMINI_BASE_URL`
    /// push on `Canned`, and codex and opencode return from `config_files` before reading it. So
    /// the operator got a run that reached the vendor directly and looked like it had honoured the
    /// gateway, which is the §12 accept-and-ignore shape with marion on the wrong side of it.
    ///
    /// The refusal is the reversible direction (`spawn::SpawnError`'s `isolation: "remote"` is
    /// the precedent): honouring can land later, but an operator taught that
    /// marion silently reaches the vendor cannot be un-taught.
    #[test]
    fn a_gateway_base_url_under_real_auth_is_refused_as_unimplemented_not_silently_dropped() {
        let u = "https://gateway.example.com/v1";
        let e = resolve_base_url(false, Some(u.into()), None)
            .expect_err("marion drops this endpoint, so accepting it would be a promise it breaks");
        assert!(e.contains(u), "the refusal must quote the URL: {e}");
        assert!(
            e.contains("not implemented"),
            "it must say marion *will not*, not merely that the flag is wrong here — the operator \
             needs to tell an unimplemented capability from a mistyped one: {e}"
        );
        assert!(
            e.contains("--canned"),
            "it must name the flag that makes the run legal: {e}"
        );
        assert!(
            e.contains("reached the vendor directly"),
            "it must say what would otherwise have happened, which is the part the operator cannot \
             observe: {e}"
        );
    }

    /// **The refusal must not swallow the loopback diagnosis.** Both arms now refuse and both name
    /// `--canned`, so the only thing keeping them apart is the reason — and the reasons are not
    /// interchangeable: one is "marion cannot do this yet", the other is "this would send your
    /// credential to a fake server". An operator who reads the wrong one draws the wrong lesson.
    #[test]
    fn the_two_refusals_stay_distinguishable_by_the_reason_they_give() {
        let loopback = resolve_base_url(false, Some("http://127.0.0.1:8099/v1".into()), None)
            .expect_err("loopback is refused");
        let gateway = resolve_base_url(false, Some("https://gateway.example.com/v1".into()), None)
            .expect_err("a gateway is refused");
        assert!(
            loopback.contains("fake server") && !loopback.contains("not implemented"),
            "the loopback refusal is a safety diagnosis, not a capability one: {loopback}"
        );
        assert!(
            gateway.contains("not implemented") && !gateway.contains("fake server"),
            "the gateway refusal is a capability diagnosis, not a safety one: {gateway}"
        );
    }

    /// **The half a careless refusal breaks.** `--canned` plus `--base-url` is how every integration
    /// test in this workspace launches — `cross_product`, `journal_wiring` and
    /// `launch_only_root` all pass the pair — so widening the gate to "any `--base-url` is refused"
    /// would take the whole suite down with it. Both a loopback fixture endpoint and a non-loopback
    /// one stay accepted, since `--canned` says where the run is pointed and marion obeys it there.
    #[test]
    fn canned_still_accepts_an_explicit_endpoint_which_is_how_the_suite_launches() {
        assert_eq!(
            resolve_base_url(true, Some(CANNED_BASE_URL.into()), None),
            Ok(Some(CANNED_BASE_URL.into())),
            "the exact pair every integration test passes"
        );
        assert_eq!(
            resolve_base_url(true, Some("http://192.0.2.7:8099/v1".into()), None),
            Ok(Some("http://192.0.2.7:8099/v1".into())),
            "a canned provider on another host is still a canned provider"
        );
    }

    /// The default means *marion names no endpoint*, so each harness resolves the vendor it is
    /// already logged in to. `$MARION_BASE_URL` is ignored rather than inherited — it names marion's
    /// canned server, and inheriting it silently is exactly the accident the gate above refuses
    /// loudly.
    #[test]
    fn the_default_is_no_base_url_at_all_and_ignores_the_canned_one_in_the_environment() {
        assert_eq!(resolve_base_url(false, None, None), Ok(None));
        assert_eq!(
            resolve_base_url(false, None, Some(CANNED_BASE_URL.into())),
            Ok(None),
            "an inherited canned endpoint under real auth is the very mistake being prevented"
        );
    }

    /// And canned mode's precedence is untouched: the flag, then the environment, then the default.
    #[test]
    fn under_canned_the_base_url_falls_back_from_the_flag_to_the_environment_to_the_loopback_default()
     {
        assert_eq!(
            resolve_base_url(true, Some("http://x/v1".into()), Some("http://y/v1".into())),
            Ok(Some("http://x/v1".into()))
        );
        assert_eq!(
            resolve_base_url(true, None, Some("http://y/v1".into())),
            Ok(Some("http://y/v1".into()))
        );
        assert_eq!(
            resolve_base_url(true, None, None),
            Ok(Some(CANNED_BASE_URL.into())),
            "--canned means the loopback endpoint without having to also say where"
        );
    }

    #[test]
    fn loopback_detection_reads_the_host_and_not_the_rest_of_the_url() {
        for u in [
            "http://127.0.0.1:8099/v1",
            "http://127.1.2.3/v1",
            "http://LOCALHOST:1/v1",
            "http://user:pw@localhost:8099/v1",
            "http://[::1]:8099/v1",
            "localhost:8099",
        ] {
            assert!(is_loopback_url(u), "{u} is loopback");
        }
        for u in [
            "https://api.anthropic.com",
            "https://gateway.example.com/v1",
            // The host is what decides, not a path or a query that merely mentions it.
            "https://example.com/127.0.0.1",
            "https://example.com/v1?to=localhost",
            // Not in 127/8, and not a name that resolves there by convention.
            "http://12.7.0.1/v1",
            "http://notlocalhost.example.com",
        ] {
            assert!(!is_loopback_url(u), "{u} is not loopback");
        }
    }

    /// `--repo`'s default. Running marion from `crates/marion-supervisor/src` must scope the node
    /// to the checkout, not to `src`, which is what the previous plain-cwd default did.
    #[test]
    fn the_repo_default_walks_up_to_the_enclosing_git_root() {
        let root = scratch("cli-gitroot");
        let deep = root.join("crates/x/src");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(git_root(&deep), Some(root.to_path_buf()));
        assert_eq!(
            default_repo(&deep),
            root.to_path_buf(),
            "from any depth, the same root"
        );
        assert_eq!(
            git_root(&root),
            Some(root.to_path_buf()),
            "the root finds itself"
        );

        // The nearest `.git` wins, so a nested checkout is not swallowed by its container.
        let inner = root.join("crates/x");
        std::fs::write(inner.join(".git"), "gitdir: /elsewhere\n").unwrap();
        assert_eq!(
            git_root(&deep),
            Some(inner),
            "a `.git` *file* is a linked worktree or a submodule, and is quite as much a root"
        );
    }

    #[test]
    fn with_no_git_anywhere_above_the_repo_default_is_the_working_directory_itself() {
        // Two bindings, not `scratch("cli-nogit").join("a/b")`. That one-liner is what this test
        // used to read, and it was safe only because the old local helper returned a bare
        // `PathBuf`: against a guard it drops at the end of the statement and deletes the
        // directory out from under the assertions below.
        let root = scratch("cli-nogit");
        let dir = root.join("a/b");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(git_root(&dir), None);
        assert_eq!(default_repo(&dir), dir, "a fallback, never a failure");
    }

    /// **`--help` names the headline commands and the real tool list.** The native `marion
    /// <harness>` lanes come from the facade registry, so a lane switched on is listed the same
    /// day; the MCP tools are read off the list `marion mcp` actually declares — without `report`,
    /// which only a child marion started can use.
    #[test]
    fn the_help_lists_the_native_commands_and_the_declared_tools() {
        let top = cli::top_help();
        for command in production_native_facades().enabled_native_commands() {
            assert!(
                top.contains(command),
                "`marion {command}` is missing:\n{top}"
            );
        }
        let declared = mcp_tool_names();
        assert_eq!(
            declared,
            [
                "spawn", "wait", "status", "list", "steer", "cancel", "workflow"
            ]
        );
        let mcp = (cli::verb("mcp").unwrap().help)();
        assert!(mcp.contains(&declared.join(", ")), "{mcp}");
    }

    /// `run --help` is the only place its flags are stated to a person, so it has to track them. A
    /// stale line here is the same bug as a stale default.
    #[test]
    fn the_run_help_describes_the_flags_that_exist() {
        let u = (cli::verb("run").unwrap().help)();
        for flag in [
            "--prompt",
            "--model",
            "--timeout",
            "--profile",
            "--pane",
            "--detach",
            "--no-change-record",
            "--allow-wider-children",
            "--repo",
        ] {
            assert!(u.contains(flag), "{flag} is not documented:\n{u}");
        }
        // Test plumbing and environment, still read and not advertised: `--live` is inert,
        // `--canned`/`--base-url` are `$MARION_CANNED`'s, `--state-dir` is `$MARION_STATE_DIR`'s.
        for hidden in ["--live", "--canned", "--base-url", "--state-dir"] {
            assert!(!u.contains(hidden), "{hidden}: {u}");
        }
        for name in marion_core::agent_type::builtin_names() {
            assert!(u.contains(name), "{name} must be listed");
        }
        // The escape hatch on the grant gate, and what it costs, since it is a trade and not a
        // bypass: the refusal names it, and so must `--help`.
        assert!(u.contains("no file tools"), "{u}");
    }

    /// **`$MARION_CANNED` says `--canned` for a whole shell**: unset, empty or `0` is the
    /// operator's login, `1` the canned provider at its default address, a URL the provider there.
    #[test]
    fn marion_canned_in_the_environment_selects_the_canned_provider() {
        use cli::Backend;
        assert!(!Backend::from_value(None).canned);
        assert!(!Backend::from_value(Some("0")).canned);
        assert!(!Backend::from_value(Some(" ")).canned);
        let one = Backend::from_value(Some("1"));
        assert!(one.canned && one.base_url.is_none());
        let at = Backend::from_value(Some("http://127.0.0.1:9/v1"));
        assert!(at.canned);
        assert_eq!(at.base_url.as_deref(), Some("http://127.0.0.1:9/v1"));
    }

    /// **NC — the idle grace `marion run` asks for is §5.7's, not one this client invented.**
    ///
    /// It used to pass zero, reasoning that a finished run knows no successor is coming *from it*.
    /// The grace is not that client's property: whichever client happens to **start** a supervisor
    /// fixes it for every later one, so a TUI attaching to a run's supervisor inherited a zero it
    /// never chose and identical behaviour depended on a startup race. §5.7 picked 300 s for
    /// exactly the case that produced — *"an operator closing one window to open another"*.
    ///
    /// A zero is also no longer merely a policy choice here: `handler.rs`'s exit predicate is now
    /// §5.7's two clauses alone, so a supervisor launched with no grace could satisfy them and
    /// leave before the client that started it had finished connecting.
    #[test]
    fn marion_run_asks_for_section_5_7s_own_grace_rather_than_choosing_one() {
        assert_eq!(
            RUN_IDLE_GRACE,
            marion_supervisor::serve::DEFAULT_IDLE_GRACE,
            "the supervisor's default is the only number a client may ask for"
        );
        assert_eq!(
            RUN_IDLE_GRACE,
            StdDuration::from_secs(300),
            "§5.7's proposed, explicitly unmeasured grace"
        );
    }
}

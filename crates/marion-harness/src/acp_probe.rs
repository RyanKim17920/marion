//! **An ACP agent checked with no model at all**: its handshake, run the one way marion runs it to
//! learn what a release offers.
//!
//! An agent marion cannot point at its canned provider still has a protocol that needs no model:
//! `initialize` states its protocol version, its identity and release (`agentInfo`) and its
//! capabilities; `session/new` carrying marion's MCP declaration says whether it takes that
//! declaration and which session selects it offers; closing its stdin says whether it exits. No
//! prompt is ever sent. [`run`] does exactly that under a bound, [`capabilities`] reads the answer
//! as a set, and [`judge`] holds the set to the one a verified release answered with: a capability
//! dropped is a regression, one added is not.
//!
//! **No credential and no home of the operator's.** [`command`] (and a caller patching a compiled
//! launch with [`scratch_homes`] and [`credential_removals`]) runs the agent with every login
//! variable the ACP row knows removed, `HOME` and the XDG directories under a scratch directory,
//! and the agent's own no-self-update switch, the one its launches carry.
//!
//! **Every wait is on an event**: a frame, the end of stdout, or the leader's exit, each delivered
//! over one channel and waited on until a deadline; nothing re-asks on a timer.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::acp::{self, Agent, AgentHandshake, MODE_CATEGORY, MODEL_CATEGORY};
use crate::spec::UpdatePolicy;

/// The id of the `initialize` request: not [`crate::adapter::SESSION_NEW_ID`], which `session/new`
/// takes.
pub const INITIALIZE_ID: u64 = 0;

/// How long an agent is given to exit once its stdin is closed, and again after each signal.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Which way a frame went, for a caller's transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Sent,
    Received,
}

/// How the agent ended once its stdin was closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shutdown {
    /// It exited on its own at stdin EOF, with this code (or signal).
    AtEof(String),
    /// It needed this signal (`SIGTERM`, then `SIGKILL`) to go.
    Signalled(&'static str),
}

/// Everything one handshake said.
#[derive(Debug, Clone)]
pub struct Handshake {
    /// The `initialize` answer's `result`, or why there is none (silence, an error, an exit).
    pub initialize: Result<Value, String>,
    /// The `session/new` answer's `result`, or the agent's refusal or silence; `None` when no
    /// `session/new` was asked (the initialize failed, or the caller asked none).
    pub session: Option<Result<Value, String>>,
    pub shutdown: Shutdown,
    /// Whether anything was still in the agent's process group once it had gone (a declared MCP
    /// server it left running); swept either way.
    pub left_behind: bool,
    pub stderr: String,
}

impl Handshake {
    /// The `initialize` answer read the way marion's driver reads it.
    pub fn parsed(&self, anonymous_as: Option<&str>) -> Result<AgentHandshake, String> {
        let result = self.initialize.as_ref().map_err(Clone::clone)?;
        let frame = serde_json::json!({"jsonrpc": "2.0", "id": INITIALIZE_ID, "result": result});
        AgentHandshake::parse_as(&frame.to_string(), anonymous_as).map_err(|e| e.to_string())
    }
}

enum Event {
    Line(String),
    OutEof,
    Exited,
}

/// **The handshake, run once**: `initialize`, then `session_new` where given and the initialize
/// was answered, then stdin closed and the agent waited on to exit, each step bounded by `budget`
/// (shutdown by [`SHUTDOWN_GRACE`] per step). `seen` gets every frame either way. The agent leads
/// its own process group, which is swept at the end. `Err` only where it could not be started.
pub fn run(
    mut command: Command,
    session_new: Option<&Value>,
    budget: Duration,
    mut seen: impl FnMut(Dir, &Value),
) -> std::io::Result<Handshake> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = crate::probe::spawn_past_busy_text(|| command.spawn())?;
    let pid = child.id();
    let mut stdin = child.stdin.take();
    let (tx, rx) = channel();
    let out = child.stdout.take().expect("piped above");
    let lines = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if lines.send(Event::Line(line)).is_err() {
                return;
            }
        }
        let _ = lines.send(Event::OutEof);
    });
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let mut err = child.stderr.take().expect("piped above");
    let into = Arc::clone(&stderr);
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = err.read(&mut chunk) {
            if n == 0 {
                break;
            }
            into.lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(&chunk[..n]);
        }
    });
    let exited = tx;
    std::thread::spawn(move || {
        exited_unreaped(pid);
        let _ = exited.send(Event::Exited);
    });

    let mut ended = Ended::default();
    let mut ask = |request: &Value, ended: &mut Ended| -> Result<Value, String> {
        seen(Dir::Sent, request);
        let sent = stdin
            .as_mut()
            .is_some_and(|s| writeln!(s, "{request}").and_then(|()| s.flush()).is_ok());
        if !sent {
            return Err("the agent's stdin refused the request".into());
        }
        answer(
            &rx,
            request["id"].clone(),
            Instant::now() + budget,
            ended,
            &mut seen,
        )
    };
    let initialize = ask(&acp::initialize_request(INITIALIZE_ID), &mut ended);
    let session = match (&initialize, session_new) {
        (Ok(_), Some(request)) => Some(ask(request, &mut ended)),
        _ => None,
    };

    drop(stdin.take());
    let shutdown = shut_down(&mut child, &rx, ended.exited);
    // The group outlives its leader only through what the leader started; sweep it. A group with
    // no member answers ESRCH, and its id cannot be reused while any member is alive.
    let group = -(pid as i32);
    // SAFETY: plain libc calls on a process group this process created.
    let left_behind = unsafe { libc::kill(group, 0) } == 0;
    let _ = unsafe { libc::kill(group, libc::SIGKILL) };
    let stderr =
        String::from_utf8_lossy(&stderr.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
    Ok(Handshake {
        initialize,
        session,
        shutdown,
        left_behind,
        stderr,
    })
}

/// What has ended so far: the agent's stdout (no frame can follow) and its leader.
#[derive(Default)]
struct Ended {
    out: bool,
    exited: bool,
}

/// The `result` of the response to `id`, waited on until `deadline`; the error's message, or why
/// none came. Notifications and the agent's own requests pass by into `seen`. An exit is noted
/// and the frames already written are still read, up to the end of stdout.
fn answer(
    rx: &Receiver<Event>,
    id: Value,
    deadline: Instant,
    ended: &mut Ended,
    seen: &mut impl FnMut(Dir, &Value),
) -> Result<Value, String> {
    loop {
        if ended.out {
            return Err("the agent's output ended before it answered".into());
        }
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::Line(line)) => {
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                seen(Dir::Received, &frame);
                if frame.get("method").is_some() || frame["id"] != id {
                    continue;
                }
                if let Some(e) = frame.get("error") {
                    return Err(format!(
                        "refused: {} (code {})",
                        e["message"].as_str().unwrap_or("<no message>"),
                        e["code"]
                    ));
                }
                return frame
                    .get("result")
                    .cloned()
                    .ok_or_else(|| "an answer with neither result nor error".into());
            }
            Ok(Event::Exited) => ended.exited = true,
            Ok(Event::OutEof) | Err(RecvTimeoutError::Disconnected) => ended.out = true,
            Err(RecvTimeoutError::Timeout) => return Err("no answer within the bound".into()),
        }
    }
}

/// stdin is already closed: the agent's own exit within [`SHUTDOWN_GRACE`], else `SIGTERM` to its
/// group, else `SIGKILL`; reaped either way.
fn shut_down(child: &mut Child, rx: &Receiver<Event>, exited_already: bool) -> Shutdown {
    let group = -(child.id() as i32);
    let exited = |rx: &Receiver<Event>| {
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Event::Exited) | Err(RecvTimeoutError::Disconnected) => return true,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return false,
            }
        }
    };
    let how = if exited_already || exited(rx) {
        None
    } else {
        // SAFETY: the leader is unreaped, so its pid is still this group's id.
        let _ = unsafe { libc::kill(group, libc::SIGTERM) };
        if exited(rx) {
            Some("SIGTERM")
        } else {
            let _ = unsafe { libc::kill(group, libc::SIGKILL) };
            Some("SIGKILL")
        }
    };
    let status = child.wait();
    match how {
        Some(sig) => Shutdown::Signalled(sig),
        None => Shutdown::AtEof(status.map_or_else(|e| e.to_string(), |s| exit_word(&s))),
    }
}

fn exit_word(s: &ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (s.code(), s.signal()) {
        (Some(c), _) => format!("exit {c}"),
        (_, Some(sig)) => format!("signal {sig}"),
        _ => "exit ?".into(),
    }
}

/// Blocks until child `pid` has exited, leaving it unreaped (`waitid` with `WNOWAIT`), so its pid
/// still names its group when the caller signals it.
fn exited_unreaped(pid: u32) {
    loop {
        // SAFETY: an all-zero `siginfo_t` is a valid out-parameter for `waitid`.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if rc == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return;
        }
    }
}

/// **What a handshake offers, as one set** — the cell a release is held to:
///
/// | element           | from                                                            |
/// |-------------------|-----------------------------------------------------------------|
/// | `protocol:<n>`    | `initialize`'s `protocolVersion`                                |
/// | `loadSession`     | `agentCapabilities.loadSession` true (resume over `session/load`) |
/// | `session.<key>`   | each `agentCapabilities.sessionCapabilities` key                |
/// | `prompt.<key>`    | each `agentCapabilities.promptCapabilities` key that is true    |
/// | `mcp.<key>`       | each `agentCapabilities.mcpCapabilities` key that is true       |
/// | `session/new`     | `session/new` with marion's declaration opened a session        |
/// | `select.<cat>`    | its answer offers a `mode` or `model` select (approval modes, models) |
/// | `exits-at-eof`    | the agent exited on its own once its stdin closed               |
pub fn capabilities(h: &Handshake) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(init) = &h.initialize else {
        return out;
    };
    if let Some(v) = init["protocolVersion"].as_u64() {
        out.insert(format!("protocol:{v}"));
    }
    let caps = &init["agentCapabilities"];
    if caps["loadSession"] == Value::Bool(true) {
        out.insert("loadSession".into());
    }
    let keys = |field: &str, prefix: &str, only_true: bool, out: &mut BTreeSet<String>| {
        for (k, v) in caps[field].as_object().into_iter().flatten() {
            if !only_true || v == &Value::Bool(true) {
                out.insert(format!("{prefix}.{k}"));
            }
        }
    };
    keys("sessionCapabilities", "session", false, &mut out);
    keys("promptCapabilities", "prompt", true, &mut out);
    keys("mcpCapabilities", "mcp", true, &mut out);
    if let Some(Ok(result)) = &h.session
        && result["sessionId"].as_str().is_some_and(|s| !s.is_empty())
    {
        out.insert("session/new".into());
        let frame = serde_json::json!({"result": result}).to_string();
        for cat in [MODE_CATEGORY, MODEL_CATEGORY] {
            if acp::session_select(&frame, cat).is_some() {
                out.insert(format!("select.{cat}"));
            }
        }
    }
    if matches!(h.shutdown, Shutdown::AtEof(_)) {
        out.insert("exits-at-eof".into());
    }
    out
}

/// **A capability set held to a verified release's**: `Err` naming every capability `bar` had and
/// `now` lacks; `Ok` otherwise, naming any added. No bar is nothing to drop.
pub fn judge(now: &BTreeSet<String>, bar: Option<&BTreeSet<String>>) -> Result<String, String> {
    let Some(bar) = bar else {
        return Ok("no verified release's set to hold it to".into());
    };
    let dropped: Vec<&str> = bar.difference(now).map(String::as_str).collect();
    let added: Vec<&str> = now.difference(bar).map(String::as_str).collect();
    let added = if added.is_empty() {
        String::new()
    } else {
        format!("; added {}", added.join(", "))
    };
    if dropped.is_empty() {
        Ok(format!("every capability of the verified release{added}"))
    } else {
        Err(format!(
            "dropped what the verified release had: {}{added}",
            dropped.join(", ")
        ))
    }
}

/// The directories a scratch run's homes go under `home`, created: `HOME` and the four XDG base
/// directories, so nothing the agent reads or writes is the operator's.
pub fn scratch_homes(home: &Path) -> std::io::Result<Vec<(String, String)>> {
    let mut out = vec![("HOME".to_string(), home.display().to_string())];
    for (key, dir) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
    ] {
        let path = home.join(dir);
        std::fs::create_dir_all(&path)?;
        out.push((key.to_string(), path.display().to_string()));
    }
    Ok(out)
}

/// Every variable of this process's environment that carries a login the ACP row knows of, or
/// any provider's key: what a usage-free run withholds.
pub fn credential_removals() -> Vec<String> {
    let filter = crate::env_filter::InheritFilter {
        login: acp::SPEC.login_env,
        auth: crate::auth::Auth::Canned,
        passthrough: Vec::new(),
    };
    crate::invocation::removals_for(Some(&filter), &[])
        .into_iter()
        .map(|k| k.to_string_lossy().into_owned())
        .collect()
}

/// The agent's own no-self-update switch as variables: what every launch of it carries
/// ([`Agent::updates`]). `Err` for a switch an ACP launch has no channel for.
pub fn update_env(agent: &Agent) -> Result<Vec<(String, String)>, String> {
    match agent.updates.policy() {
        UpdatePolicy::Env { key, value, .. } => Ok(vec![(key.into(), value.into())]),
        UpdatePolicy::Never { .. } | UpdatePolicy::None { .. } => Ok(Vec::new()),
        other => Err(format!(
            "`{}`'s update switch ({other:?}) has no channel on an ACP launch",
            agent.id
        )),
    }
}

/// **`agent`'s own argv as a usage-free run starts it**: in `home`, under [`scratch_homes`], with
/// [`credential_removals`] withheld and its [`update_env`] set. `program` replaces the argv's
/// first word where given (the exact file a gate resolved on `PATH`).
pub fn command(agent: &Agent, program: Option<&Path>, home: &Path) -> Result<Command, String> {
    let (first, args) = agent.argv.split_first().expect("a row names a program");
    let mut c = match program {
        Some(p) => Command::new(p),
        None => Command::new(first),
    };
    c.args(args).current_dir(home);
    for k in credential_removals() {
        c.env_remove(k);
    }
    c.envs(scratch_homes(home).map_err(|e| format!("{}: {e}", home.display()))?);
    c.envs(update_env(agent)?);
    Ok(c)
}

/// **The release an agent states in its handshake**, read under [`command`] in `home`: its
/// `agentInfo.version`'s release token. `Err` says why there is none.
pub fn release(
    agent: &Agent,
    program: &Path,
    home: &Path,
    budget: Duration,
) -> Result<String, String> {
    let h = run(
        command(agent, Some(program), home)?,
        None,
        budget,
        |_, _| {},
    )
    .map_err(|e| format!("`{}` did not start: {e}", program.display()))?;
    let hs = h.parsed(acp::Binding::refined(*agent).anonymous_as())?;
    hs.version
        .as_deref()
        .and_then(crate::probe::version_in)
        .map(str::to_string)
        .ok_or_else(|| format!("`{}`'s initialize states no release", program.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in ACP agent: answers `initialize` with `$VERSION` and `$CAPS`, `session/new` with
    /// a session offering a mode select (or refuses it where `$REFUSE` is set), and exits at
    /// stdin EOF (or never, where `$HANG` is set).
    pub(crate) const STAND_IN: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case $line in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"stand-in","version":"%s"},"agentCapabilities":%s}}\n' "$id" "$VERSION" "$CAPS" ;;
    *'"method":"session/new"'*)
      if [ -n "${REFUSE:-}" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"Authentication required"}}\n' "$id"
      else
        printf '{"jsonrpc":"2.0","method":"session/update","params":{}}\n'
        printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"s1","modes":{"currentModeId":"a","availableModes":[{"id":"a","name":"A"}]}}}\n' "$id"
      fi ;;
  esac
done
if [ -n "${HANG:-}" ]; then trap '' TERM; while :; do sleep 1; done; fi
exit 0
"#;

    const CAPS: &str = r#"{"loadSession":true,"sessionCapabilities":{"resume":{},"list":{}},"promptCapabilities":{"image":true,"audio":false},"mcpCapabilities":{"http":true,"sse":false}}"#;

    fn stand_in(dir: &Path, env: &[(&str, &str)]) -> Command {
        let program = dir.join("agent");
        marion_testsupport::write_executable(&program, STAND_IN);
        let mut c = Command::new(program);
        c.env("VERSION", "1.2.3").env("CAPS", CAPS);
        c.envs(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        c
    }

    fn session_new(dir: &Path) -> Value {
        acp::session_new_request(crate::adapter::SESSION_NEW_ID, dir, &[])
    }

    #[test]
    fn a_handshake_reads_identity_capabilities_session_and_a_clean_exit() {
        let dir = marion_testsupport::scratch("acp-probe-full");
        let mut frames = Vec::new();
        let h = run(
            stand_in(&dir, &[]),
            Some(&session_new(&dir)),
            Duration::from_secs(10),
            |d, f| frames.push((d, f.clone())),
        )
        .unwrap();
        let hs = h.parsed(None).unwrap();
        assert_eq!(
            (hs.name.as_str(), hs.version.as_deref()),
            ("stand-in", Some("1.2.3"))
        );
        let caps: Vec<String> = capabilities(&h).into_iter().collect();
        assert_eq!(
            caps,
            [
                "exits-at-eof",
                "loadSession",
                "mcp.http",
                "prompt.image",
                "protocol:1",
                "select.mode",
                "session.list",
                "session.resume",
                "session/new",
            ]
        );
        assert_eq!(h.shutdown, Shutdown::AtEof("exit 0".into()));
        assert!(!h.left_behind);
        assert_eq!(frames.iter().filter(|(d, _)| *d == Dir::Sent).count(), 2);
        assert!(
            frames.iter().any(|(_, f)| f["method"] == "session/update"),
            "a notification before the answer is seen and passed by"
        );
    }

    #[test]
    fn a_refused_session_and_a_hung_agent_are_read_not_waited_out() {
        let dir = marion_testsupport::scratch("acp-probe-refused");
        let h = run(
            stand_in(&dir, &[("REFUSE", "1"), ("HANG", "1")]),
            Some(&session_new(&dir)),
            Duration::from_secs(10),
            |_, _| {},
        )
        .unwrap();
        let why = h.session.clone().unwrap().unwrap_err();
        assert!(why.contains("Authentication required"), "{why}");
        assert_eq!(h.shutdown, Shutdown::Signalled("SIGKILL"));
        let caps = capabilities(&h);
        assert!(!caps.contains("session/new") && !caps.contains("exits-at-eof"));
    }

    #[test]
    fn a_silent_agent_is_bounded() {
        let dir = marion_testsupport::scratch("acp-probe-silent");
        let program = dir.join("silent");
        marion_testsupport::write_executable(&program, "#!/bin/sh\nwhile read -r l; do :; done\n");
        let started = Instant::now();
        let h = run(
            Command::new(program),
            None,
            Duration::from_millis(300),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(h.initialize.unwrap_err(), "no answer within the bound");
        assert!(h.session.is_none());
        assert_eq!(
            h.shutdown,
            Shutdown::AtEof("exit 0".into()),
            "it exits at EOF"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// A release that drops a capability the verified one had fails; one that only adds passes.
    #[test]
    fn a_dropped_capability_fails_and_an_added_one_passes() {
        let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        let bar = set(&["loadSession", "session.resume", "session/new"]);
        assert!(judge(&set(&["session/new"]), None).is_ok(), "no bar");
        assert!(judge(&bar, Some(&bar)).is_ok());
        let more = judge(
            &set(&["loadSession", "session.resume", "session/new", "mcp.http"]),
            Some(&bar),
        );
        assert!(
            more.as_ref().is_ok_and(|o| o.contains("added mcp.http")),
            "{more:?}"
        );
        let less = judge(
            &set(&["loadSession", "session/new", "mcp.http"]),
            Some(&bar),
        )
        .unwrap_err();
        assert!(
            less.contains("session.resume") && less.contains("added mcp.http"),
            "{less}"
        );
    }

    /// The usage-free command carries the agent's update switch and scratch homes, and no
    /// credential.
    #[test]
    fn the_command_runs_under_scratch_homes_with_the_update_switch() {
        let dir = marion_testsupport::scratch("acp-probe-command");
        let c = command(&acp::COPILOT, None, &dir).unwrap();
        let envs: Vec<(String, Option<String>)> = c
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        let get = |k: &str| {
            envs.iter()
                .find(|(n, _)| n == k)
                .and_then(|(_, v)| v.clone())
        };
        assert_eq!(get("HOME").as_deref(), Some(dir.to_str().unwrap()));
        assert!(get("XDG_CONFIG_HOME").is_some_and(|p| p.starts_with(dir.to_str().unwrap())));
        let UpdatePolicy::Env { key, value, .. } = acp::COPILOT.updates.policy() else {
            panic!("copilot's switch is a variable");
        };
        assert_eq!(get(key).as_deref(), Some(value));
        assert_eq!(c.get_program(), "copilot");
        assert_eq!(c.get_args().collect::<Vec<_>>(), ["--acp"]);
    }
}

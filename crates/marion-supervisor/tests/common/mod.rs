//! **A real detached supervisor, and the declarations it writes** — the bed §11 item 28 step 5
//! made every child spawn need.
//!
//! Since step 5 a `spawn` is a socket call carrying `SpawnCaller { agent_id, node_token }`, checked
//! against the supervisor's own table. There is exactly one honest way for a test to hold those: be
//! — or drive — a node the supervisor really started. That takes a supervisor process and a node,
//! and this module is the two of them, shared by the files that need them rather than written twice.
//!
//! It is deliberately *not* in `marion-testsupport`: everything here is specific to this crate's
//! socket and its declaration formats, and a helper crate that reached back into the crate under
//! test would invert the dependency it exists to serve.

#![allow(dead_code)] // Each test binary uses the part of this bed it needs.

pub mod app_server;
pub mod boot;
pub mod canned;
pub mod cap_rules;
// `cast` replays through the terminal emulator and `run` drives the `marion` binary: both are the
// `client` feature's, and a test binary built without it has neither.
#[cfg(feature = "client")]
pub mod cast;
pub mod client;
pub mod journal;
pub mod mcp_result;
pub mod native;
#[cfg(feature = "client")]
pub mod run;
pub mod script;
pub mod socket_spawn;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use marion_core::contract::AgentId;
use marion_core::proto::{Call, Frame, Outcome, Request, RequestId};
use marion_supervisor::socket::{SocketPaths, own_uid, socket_paths};
use serde_json::Value;

/// The lane a headless `opencode` node runs on, by the release first on `PATH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpencodeLane {
    /// Below 2.0.0: `opencode run --format json`, one launch per turn.
    Run,
    /// From 2.0.0: `opencode acp` (`HeadlessLane::AcpFrom` on the row).
    Acp,
}

/// **Whether a headless `opencode` node of the release first on `PATH` runs on `lane`**, the lane
/// the calling test covers. A test asked on the other lane says so on stderr, naming the release,
/// and is skipped: there is no node of its lane to drive. Read through the supervisor's own lane
/// choice, so a test and a launch cannot disagree on which lane a release takes.
pub fn opencode_on_lane(test: &str, lane: OpencodeLane) -> bool {
    let ty = marion_core::agent_type::builtin("opencode").expect("the built-in resolves");
    let found = match marion_supervisor::run::on_headless_lane(ty).harness {
        marion_core::harness::Harness::OpenCode => OpencodeLane::Run,
        _ => OpencodeLane::Acp,
    };
    if found == lane {
        return true;
    }
    eprintln!(
        "{test}: skipped: it covers opencode's {lane:?} lane, and the opencode first on PATH \
         ({:?}) runs a headless node on its {found:?} lane",
        marion_testsupport::gate("opencode")
    );
    false
}

/// A bound that exists only to fail: nothing here waits on work a test has not already caused.
const BOUND: Duration = Duration::from_secs(60);

/// A detached supervisor, started exactly as `detach.rs` stage 3 starts one.
///
/// **Spawned directly rather than through `detach::ensure_supervisor`**, for one reason: the
/// supervisor is the process that `exec`s a harness now, so a shim has to be on *its* `PATH`, and
/// `ensure_supervisor` spawns from the calling process's environment. That is `tasks/todo.md`'s
/// finding (d) — a node's environment is its supervisor's — met as a fixture constraint rather than
/// argued about. Stage 3's own entry check still passes: a `Command` child leads neither its session
/// nor its process group.
pub struct Supervisor {
    pub child: Child,
    pub paths: SocketPaths,
}

impl Supervisor {
    /// `state` and `key` are §2's pair — the state directory and the **canonical project root**
    /// (`socket::project_root`), which is what the socket path and the journal are both keyed on.
    pub fn start(
        state: &Path,
        key: &Path,
        path_env: &str,
        base_url: &str,
        idle_grace: Duration,
    ) -> Self {
        Self::launch(state, key, path_env, base_url, idle_grace, &[], true)
    }

    /// [`Self::start`] with more environment for the supervisor: a bed's own
    /// `XDG_CONFIG_HOME` / `XDG_DATA_HOME`, so what the supervisor reads of the operator's
    /// configuration and trust store is the bed's.
    pub fn start_with(
        state: &Path,
        key: &Path,
        path_env: &str,
        base_url: &str,
        idle_grace: Duration,
        extra: &[(&str, &Path)],
    ) -> Self {
        Self::launch(state, key, path_env, base_url, idle_grace, extra, true)
    }

    /// [`Self::start`] with marion's own sandbox off (`MARION_SANDBOX=off`), for a bed whose shim
    /// harness writes its witnesses outside the node's workspace — which the sandbox refuses, as
    /// it should for any real harness.
    pub fn start_unsandboxed(
        state: &Path,
        key: &Path,
        path_env: &str,
        base_url: &str,
        idle_grace: Duration,
    ) -> Self {
        Self::launch(state, key, path_env, base_url, idle_grace, &[], false)
    }

    fn launch(
        state: &Path,
        key: &Path,
        path_env: &str,
        base_url: &str,
        idle_grace: Duration,
        extra: &[(&str, &Path)],
        sandbox: bool,
    ) -> Self {
        let paths = socket_paths(state, key, own_uid());
        assert!(
            paths.overflow().is_none(),
            "this bed's socket must live under <state> beside its journal, and {:?} pushed it to \
             the /tmp fallback — a shared directory no fixture cleans",
            paths.socket()
        );
        let child = Command::new(env!("CARGO_BIN_EXE_marion-supervisor"))
            .args([
                "serve",
                "--state-dir",
                &state.to_string_lossy(),
                "--project-root",
                &key.to_string_lossy(),
                "--idle-grace-ms",
                &idle_grace.as_millis().to_string(),
                // Stated because `--auth canned` without an endpoint is refused by name
                // (`detached_spawn.rs`), and because a supervisor that guessed would point a real
                // credential somewhere marion did not choose.
                "--auth",
                "canned",
                "--base-url",
                base_url,
                "--detached",
            ])
            .env("PATH", path_env)
            // The bed names its state with the flag and its trust store with `XDG_DATA_HOME`; an
            // exported `MARION_STATE_DIR` would move the store away from the bed's.
            .env_remove("MARION_STATE_DIR")
            .envs(extra.iter().map(|(k, v)| (*k, *v)))
            .env(
                marion_harness::os_sandbox::SANDBOX_ENV,
                if sandbox { "on" } else { "off" },
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("the supervisor binary starts");
        let deadline = Instant::now() + BOUND;
        while std::os::unix::net::UnixStream::connect(paths.socket()).is_err() {
            assert!(
                Instant::now() < deadline,
                "the supervisor never bound {}; its stderr is inherited",
                paths.socket().display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        Self { child, paths }
    }

    /// One request, one answer, on a connection of its own — the shape `courier.rs` uses.
    ///
    /// Notifications are skipped rather than read as answers: a connection can legitimately carry
    /// them, and a helper that took the next line would report one as the response.
    pub fn call(&self, call: Call) -> Result<Value, String> {
        let mut c = marion_supervisor::client_auth::dial(&self.paths).expect("dial the supervisor");
        c.set_read_timeout(Some(BOUND)).unwrap();
        let frame = Frame::Request(Request::new(RequestId::Number(1), call));
        c.write_all(frame.to_line().as_bytes()).unwrap();
        c.flush().unwrap();
        let mut r = BufReader::new(c.try_clone().unwrap());
        loop {
            let mut line = String::new();
            assert!(
                r.read_line(&mut line).expect("a frame arrives") > 0,
                "the supervisor closed the connection without answering"
            );
            if let Frame::Response(resp) = Frame::from_line(&line).expect("well-formed") {
                return match resp.outcome {
                    Outcome::Result(v) => Ok(v),
                    Outcome::Error(e) => Err(e.message),
                };
            }
        }
    }

    /// End it, whatever it is doing. Callers release their nodes first: the supervisor does not
    /// signal a node's process group when it dies, so killing it first strands every blocked child.
    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// **The `env` block marion wrote into a node's own declaration**, read back off disk.
///
/// This is a fixture reading marion's homework, and it is deliberate: a hand-written environment
/// block would pass whatever marion stopped writing. A bridge started from *this* fails every test
/// that uses it if the declaration ever stops naming the token's file (`MARION_NODE_TOKEN_FILE`);
/// and the read fails here if it ever carries the token itself (`MARION_NODE_TOKEN`).
///
/// The declaration is whichever document that node's adapter generated — codex's `config.toml`, a
/// claude `.mcp.json`, opencode's JSON — so the scan below accepts both spellings a
/// key/value pair takes across them (`K = "v"` and `"K": "v"`) and nothing else. Parsed by hand
/// rather than with a TOML *and* a JSON dependency, and narrowly: only keys marion itself defines,
/// only double-quoted values.
/// `path` as one POSIX shell word, for the shims these beds write.
pub fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

pub fn declaration_of(state: &Path, agent_id: &AgentId) -> BTreeMap<String, String> {
    let mut candidates = Vec::new();
    walk(state, &mut |p| {
        if p.to_string_lossy().contains(&agent_id.0) {
            candidates.push(p.to_path_buf());
        }
    });
    let mut out = BTreeMap::new();
    let mut read_any = false;
    for path in &candidates {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if !text.contains(marion_harness::mcp_bridge::NODE_TOKEN_FILE_ENV) {
            continue;
        }
        read_any = true;
        for (at, _) in text.match_indices("MARION_") {
            let rest = &text[at..];
            let key_len = rest
                .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(rest.len());
            let (key, rest) = rest.split_at(key_len);
            // `"KEY": "v"` and `KEY = "v"`, and nothing else: a mention in prose has neither.
            let rest = rest.trim_start().trim_start_matches('"').trim_start();
            let Some(rest) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('=')) else {
                continue;
            };
            let Some(rest) = rest.trim_start().strip_prefix('"') else {
                continue;
            };
            let Some(end) = rest.find('"') else { continue };
            out.insert(key.to_string(), rest[..end].to_string());
        }
    }
    assert!(
        read_any,
        "marion wrote no declaration carrying a capability token for node {} under {}; without one \
         no bridge could ever spawn (§5.4)",
        agent_id.0,
        state.display()
    );
    assert!(
        out.contains_key(marion_harness::mcp_bridge::NODE_TOKEN_FILE_ENV),
        "the declaration marion wrote for {} names a token file and this could not read it back",
        agent_id.0
    );
    assert!(
        !out.contains_key(marion_harness::mcp_bridge::NODE_TOKEN_ENV),
        "the declaration marion wrote for {} carries the node token itself",
        agent_id.0
    );
    let token = node_token_of(&out);
    assert!(
        out.values().all(|v| !v.contains(&token)),
        "the declaration marion wrote for {} carries the node token's value",
        agent_id.0
    );
    out
}

/// The node token a declaration's bridge presents: the contents of the 0600 file the declaration
/// names, which is the only place marion writes it.
pub fn node_token_of(declaration: &BTreeMap<String, String>) -> String {
    let file = &declaration[marion_harness::mcp_bridge::NODE_TOKEN_FILE_ENV];
    let token = std::fs::read_to_string(file)
        .unwrap_or_else(|e| panic!("the node token's file {file} is unreadable: {e}"));
    assert!(
        !token.trim().is_empty(),
        "the node token's file {file} is empty"
    );
    token.trim().to_string()
}

/// Every file under `dir`, depth first. A walk rather than a computed path: the project hash that
/// names the directory is derived inside marion, and a test that recomputed it would be asserting
/// against its own copy of the derivation.
pub fn walk(dir: &Path, f: &mut impl FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, f);
        } else {
            f(&p);
        }
    }
}

/// **Whether a root of type `root` needs the operator's opt-in to start a child of type `child`**:
/// a child holding more than its root on some axis (`marion_harness::authority`). The matrices pass
/// `marion run --allow-wider-children` exactly then, and a cell of their own asserts the refusal
/// without it.
#[allow(dead_code)]
pub fn needs_wider_opt_in(root: &str, child: &str) -> bool {
    let ty = |n: &str| {
        marion_core::agent_type::builtin(n).unwrap_or_else(|| panic!("{n} is a built-in type"))
    };
    let typed =
        |t: &marion_core::agent_type::AgentType| marion_harness::authority::Hold::of(t, false);
    // Judged as the supervisor judges a canned tree on this host: marion's own sandbox contains
    // the nodes it will run under it.
    let host = marion_harness::containment::Host::here(marion_harness::Auth::Canned, true);
    let (root, child) = (ty(root), ty(child));
    marion_harness::authority::permits_between(
        &marion_harness::authority::Authority::launched(&root, host, typed(&root)),
        &root.name,
        &marion_harness::authority::Authority::launched(&child, host, typed(&child)),
        &child.name,
    )
    .is_err()
}

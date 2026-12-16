//! The on-disk layout of §4.3, as pure path arithmetic.
//!
//! Nothing here touches the filesystem or the environment: `marion-core` is the no-I/O layer, so
//! the supervisor reads `$MARION_STATE_DIR`, `$XDG_STATE_HOME` and `$HOME` itself and hands the
//! values in. That keeps §8's L1 tests pure *and* makes the precedence rule testable without
//! mutating process-global environment state, which is a data race in a threaded test binary.
//!
//! The layout mirrored here is normative (§4.3), and three of its leaves are **declared and not
//! produced** — marked below, because a diagram that does not distinguish them tells a reader every
//! path here resolves to something:
//!
//! ```text
//! <state>/<project-hash>/
//!   supervisor.sock
//!   journal.jsonl
//!   snapshot.json                    # declared; no build writes it (opportunistic compaction)
//!   authority/<agent_id>.json        # the agent types and scope a node's tree runs under
//!   agents/<agent_id>/
//!     meta.json                      # declared; no build writes it — and no accessor, see below
//!     contracts/<task_id>.json
//!     events.jsonl
//!     pty.cast
//!     hook-token                     # declared; no build writes it (§5.4's Stop-hook token)
//!     config/
//!     tmp/                           # the node's TMPDIR, only while one of its processes lives
//!     worktree
//! ```
//!
//! # `meta.json` has no accessor, and that is the point
//!
//! §4.3 gives it *"compiled spec, caps, harness ref, binary path + version"*, and §7.7 names the one
//! thing that would ever read it: a node **resumed** under a harness version that moved underneath
//! it, flagged, with its cached caps invalidated. Neither the writer nor the resume exists.
//!
//! An `AgentDir::meta()` did exist, and it was worse than nothing. It returned a perfectly
//! well-formed `PathBuf` whose only possible answer is `ENOENT` — which a caller reads as *"this
//! node has no meta"*, a fact about the node, rather than *"marion has never written one"*, a fact
//! about marion. Three shipped doc comments already lean on this file to justify **omitting** data
//! (`journal::SpawnIntent` drops `isolation`/`caps`/`surfaces`; `event::Payload::Opened` carries
//! nothing; `root::spawned_record` writes `harness_version: "unknown"`), so the dead end was one
//! `.meta()` call from being taken for a real one. It comes back as one line with the milestone
//! that writes the file. `snapshot()` and `hook_token()` are in the same state and keep theirs;
//! nothing reasons from *their* existence, which is the whole difference.

use std::path::{Path, PathBuf};

use crate::contract::{AgentId, TaskId};

/// Length of the `<project-hash>` component: "first 12 hex of BLAKE3" (§4.3).
pub const PROJECT_HASH_LEN: usize = 12;

/// `<project-hash>` = the first 12 hex characters of BLAKE3 over the canonical project root.
///
/// The hash input is the **bytes of the path itself**, not the directory's contents — §4.3 says
/// "BLAKE3 over the canonical project root" in the same breath as calling the result a stable
/// per-project directory name, and a content hash would change on every commit, orphaning the
/// project's whole state directory. Canonicalization is the caller's job (it is I/O); this
/// function hashes exactly what it is given.
pub fn project_hash(canonical_root: &Path) -> String {
    let bytes = canonical_root.as_os_str().as_encoded_bytes();
    let digest = blake3::hash(bytes);
    // 12 hex characters = the first 6 bytes.
    let mut s = String::with_capacity(PROJECT_HASH_LEN);
    for b in &digest.as_bytes()[..PROJECT_HASH_LEN / 2] {
        s.push(char::from_digit((b >> 4) as u32, 16).expect("nibble is < 16"));
        s.push(char::from_digit((b & 0x0f) as u32, 16).expect("nibble is < 16"));
    }
    s
}

/// `<state>` = `$MARION_STATE_DIR`, else `$XDG_STATE_HOME/marion`, else `$HOME/.local/state/marion`
/// (§4.3).
///
/// Every input is supplied, never read. An **empty** value counts as unset: a shell exports
/// `FOO=` for a variable it means to leave blank, and resolving `<state>` to a relative path
/// rooted at the process cwd would put an agent's state somewhere different on every invocation.
///
/// `None` when even `$HOME` is absent — a real condition in a bare service manager, and one the
/// supervisor must report rather than paper over with a guess.
pub fn state_dir(
    marion_state_dir: Option<&str>,
    xdg_state_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    fn set(v: Option<&str>) -> Option<&str> {
        v.filter(|s| !s.is_empty())
    }
    if let Some(explicit) = set(marion_state_dir) {
        return Some(PathBuf::from(explicit));
    }
    if let Some(xdg) = set(xdg_state_home) {
        return Some(Path::new(xdg).join("marion"));
    }
    set(home).map(|h| Path::new(h).join(".local").join("state").join("marion"))
}

/// **The one state-directory lookup every marion process makes**: `explicit` (a `--state-dir`)
/// wins, then [`state_dir`]'s precedence over the variables `var` answers. `marion`'s verbs, the
/// native facade, a node's bridge and the profile store all resolve through here, so one shell
/// finds one supervisor whichever of them it runs.
pub fn state_dir_from(
    explicit: Option<&str>,
    var: impl Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    let explicit = explicit
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| var("MARION_STATE_DIR"));
    state_dir(
        explicit.as_deref(),
        var("XDG_STATE_HOME").as_deref(),
        var("HOME").as_deref(),
    )
}

/// [`state_dir_from`] over this process's environment.
pub fn state_dir_from_env(explicit: Option<&str>) -> Option<PathBuf> {
    state_dir_from(explicit, |k| std::env::var(k).ok())
}

/// `<state>/<project-hash>` and everything under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDir(PathBuf);

impl ProjectDir {
    /// Build from an already-resolved `<state>` and a canonical project root.
    pub fn new(state: &Path, canonical_root: &Path) -> Self {
        Self(state.join(project_hash(canonical_root)))
    }

    /// Build from a `<project-hash>` computed elsewhere (a journal replay names the directory it
    /// was read from; recomputing the hash would need the project root to still exist).
    pub fn from_hash(state: &Path, project_hash: &str) -> Self {
        Self(state.join(project_hash))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// §2/§4.3: the unix socket. The 104-byte `sun_path` check and the `/tmp` fallback are the
    /// supervisor's, since both depend on the platform's real limit.
    pub fn supervisor_sock(&self) -> PathBuf {
        self.0.join("supervisor.sock")
    }

    pub fn journal(&self) -> PathBuf {
        self.0.join("journal.jsonl")
    }

    /// `spawn-path` — the `PATH` this project's supervisor launches nodes on, written by the
    /// supervisor when it starts, so a bridge lists only the agent types a spawn could launch.
    pub fn spawn_path(&self) -> PathBuf {
        self.0.join("spawn-path")
    }

    pub fn snapshot(&self) -> PathBuf {
        self.0.join("snapshot.json")
    }

    pub fn agents_dir(&self) -> PathBuf {
        self.0.join("agents")
    }

    /// `authority/<agent_id>.json` — what a node may do and hand down: the agent-types table its
    /// tree started with, the scope it was granted, the operator's opt-ins. **Outside the node's
    /// agent directory on purpose**: a sandboxed node may write its own agent directory, and a
    /// record it could rewrite would let it widen itself. The id is a UUIDv7, so it is safe as a
    /// path component.
    pub fn authority(&self, id: &AgentId) -> PathBuf {
        self.0.join("authority").join(format!("{}.json", id.0))
    }

    /// `prompts/<agent_id>.txt` — the task a node was launched with, as its caller asked it, 0600:
    /// a root's, so a watcher can show it (§9 gives a root no contract), and any node's, so one
    /// whose harness never wrote a session can start again with it. Written once, at a fresh
    /// launch; a resume's message is not the task and leaves it alone. **Outside the node's agent
    /// directory on purpose**, as [`Self::authority`] is: a sandboxed node may write its own agent
    /// directory, and a task it could rewrite would be the task it is started again with.
    pub fn prompt(&self, id: &AgentId) -> PathBuf {
        self.0.join("prompts").join(format!("{}.txt", id.0))
    }

    pub fn races_dir(&self) -> PathBuf {
        self.0.join("races")
    }

    /// `races/<race_id>.json` — a decided race's scoreboard, authoritative the way a contract file
    /// is: `RaceDecided` says the race was decided, this file says how. The id is a UUIDv7, so it is
    /// safe as a path component.
    pub fn race(&self, id: &crate::race::RaceId) -> PathBuf {
        self.races_dir().join(format!("{}.json", id.0))
    }

    pub fn workflows_dir(&self) -> PathBuf {
        self.0.join("workflows")
    }

    /// `workflows/<wf_id>/` — one run's own files: `spec.json` (the checked workflow and its
    /// inputs, private to the operator, since the inputs are the operator's words) and, once it
    /// closes, `result.json`. The id is a UUIDv7, so it is safe as a path component.
    pub fn workflow(&self, id: &crate::workflow::WorkflowId) -> WorkflowDir {
        WorkflowDir(self.workflows_dir().join(&id.0))
    }

    /// `<agent-dir>`. `AgentId` is used **verbatim** as the path component (§6.7), which is safe
    /// precisely because it is a lowercase hyphenated UUIDv7 — see `crate::ids`.
    pub fn agent(&self, id: &AgentId) -> AgentDir {
        AgentDir(self.agents_dir().join(&id.0))
    }
}

/// `<state>/<project-hash>/workflows/<wf_id>` and its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowDir(PathBuf);

impl WorkflowDir {
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The checked workflow, its inputs and what it was read from, as the run opened.
    pub fn spec(&self) -> PathBuf {
        self.0.join("spec.json")
    }

    /// The closed run's scoreboard: each step, its nodes, its verdict.
    pub fn result(&self) -> PathBuf {
        self.0.join("result.json")
    }
}

/// `<state>/<project-hash>/agents/<agent_id>` and its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDir(PathBuf);

/// **The entries of an agent dir that marion alone writes and others read as the node's record**:
/// its `contracts/` (a parent's bridge reads them), its `events.jsonl` and that file's rotated
/// copy (the operator's view, and a parent's peek). The node's OS sandbox lets it write the rest
/// of its agent dir but refuses these ([`AgentDir::contracts_dir`], [`AgentDir::events`]).
pub const MARION_WRITTEN: [&str; 3] = ["contracts", "events.jsonl", "events.jsonl.1"];

impl AgentDir {
    pub fn path(&self) -> &Path {
        &self.0
    }

    // No `meta()`. §4.3 declares `meta.json` and nothing writes it; see the module doc.

    /// `<project>/scratch/<agent_id>` — **marion's git scratch for this node**: a root's snapshot
    /// object store and copied index, a child's diff index. **Outside the agent dir on purpose**,
    /// as [`ProjectDir::authority`] is: a sandboxed node may write its own agent dir, and so could
    /// swap a directory git writes into by path for a link, or rewrite the objects a root's
    /// `pre_tree` is evidence in.
    pub fn git_scratch(&self) -> PathBuf {
        let project = self
            .0
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        project
            .join("scratch")
            .join(self.0.file_name().unwrap_or_default())
    }

    pub fn contracts_dir(&self) -> PathBuf {
        self.0.join("contracts")
    }

    /// `contracts/<task_id>.json` — child nodes only; a root has none (§9). One per run, so a
    /// resume opens another file rather than overwriting the first (§6.7).
    pub fn contract(&self, task: &TaskId) -> PathBuf {
        self.contracts_dir().join(format!("{}.json", task.0))
    }

    /// `root-change.json` — what a **root** did to the operator's repository (§9).
    ///
    /// A constant leaf, not a recorded path, and that is the point: `RecordKind::RootChanged`
    /// carries no path to this file, so nothing has to keep the journal and the layout in step.
    /// `AgentDir` already knows the directory, and the `AgentId` already selects it. Same
    /// relationship [`Self::contract`] has to `ContractPersisted`.
    ///
    /// A root only, by construction: a child's equivalent is its `TaskContract`, and §9 gives a
    /// root none.
    pub fn root_change(&self) -> PathBuf {
        self.0.join("root-change.json")
    }

    /// IR, append-only.
    pub fn events(&self) -> PathBuf {
        self.0.join("events.jsonl")
    }

    /// asciicast v3; exists only for a surface with a pty.
    pub fn pty_cast(&self) -> PathBuf {
        self.0.join("pty.cast")
    }

    /// 0600, per-node Stop-hook token (§5.4). The mode is the supervisor's to set.
    pub fn hook_token(&self) -> PathBuf {
        self.0.join("hook-token")
    }

    /// `report-schema.json` — the spawn's `report_schema`, for the node's MCP bridge to state in
    /// `report`'s schema and to refuse a report whose `data` does not match. **A copy for the
    /// bridge, not the authority**: the node may write its agent dir, so the supervisor holds its
    /// reports to the schema it was given, never to this file.
    pub fn report_schema(&self) -> PathBuf {
        self.0.join("report-schema.json")
    }

    /// Isolated harness config dir, if any (§6.4).
    pub fn config_dir(&self) -> PathBuf {
        self.0.join("config")
    }

    /// The node's own `TMPDIR`, which exists only while a process of the node is alive.
    ///
    /// Bun-built harnesses unpack their native libraries into `$TMPDIR` on every launch and never
    /// delete them (opencode 1.18: ~4.8 MB of `libfff_c` per run, ~3.8 MB more of `libopentui` in a
    /// pane), so a node pointed at the operator's temp dir leaks there once per process. Pointed
    /// here, whatever a harness leaves goes when the supervisor removes this directory at reap.
    pub fn tmp_dir(&self) -> PathBuf {
        self.0.join("tmp")
    }

    /// Symlink to the worktree, when `isolation: worktree`.
    pub fn worktree(&self) -> PathBuf {
        self.0.join("worktree")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// **`--state-dir` wins over `$MARION_STATE_DIR`, and an empty value of either is unset.**
    /// `marion claude` once read the variable while `run`, `tree` and `attach` passed `None`, so a
    /// session started natively under a custom state dir was invisible to `marion tree` in the same
    /// shell; every reader now resolves here.
    #[test]
    fn the_state_dir_is_the_flag_then_marion_state_dir_then_xdg_then_home() {
        let vars = |m: &'static str| {
            move |k: &str| {
                match k {
                    "MARION_STATE_DIR" => Some(m),
                    "XDG_STATE_HOME" => Some("/x"),
                    "HOME" => Some("/h"),
                    _ => None,
                }
                .map(str::to_string)
            }
        };
        assert_eq!(state_dir_from(Some("/f"), vars("/m")), Some(p("/f")));
        assert_eq!(state_dir_from(None, vars("/m")), Some(p("/m")));
        assert_eq!(
            state_dir_from(Some(""), vars("/m")),
            Some(p("/m")),
            "an empty flag is no flag"
        );
        assert_eq!(
            state_dir_from(None, vars("")),
            Some(p("/x/marion")),
            "an empty variable is unset"
        );
        assert_eq!(
            state_dir_from(None, |k| (k == "HOME").then(|| "/h".to_string())),
            Some(p("/h/.local/state/marion"))
        );
    }

    #[test]
    fn precedence_is_marion_then_xdg_then_home() {
        assert_eq!(
            state_dir(Some("/explicit"), Some("/xdg"), Some("/home/u")),
            Some(p("/explicit")),
            "MARION_STATE_DIR wins outright"
        );
        assert_eq!(
            state_dir(None, Some("/xdg"), Some("/home/u")),
            Some(p("/xdg/marion")),
            "XDG_STATE_HOME is joined with `marion`, not used bare"
        );
        assert_eq!(
            state_dir(None, None, Some("/home/u")),
            Some(p("/home/u/.local/state/marion")),
            "the HOME fallback is the full XDG-default path"
        );
        assert_eq!(
            state_dir(None, None, None),
            None,
            "no HOME is reportable, not guessable"
        );
    }

    #[test]
    fn an_empty_env_value_counts_as_unset() {
        // A shell exports `XDG_STATE_HOME=` for a variable it means to leave blank. Treating it as
        // set would resolve `<state>` to the relative path `marion`, rooted at whatever cwd the
        // supervisor happened to start in — a different state directory per invocation.
        assert_eq!(
            state_dir(Some(""), Some(""), Some("/home/u")),
            Some(p("/home/u/.local/state/marion"))
        );
    }

    #[test]
    fn project_hash_is_twelve_lowercase_hex_of_the_path_bytes() {
        let h = project_hash(Path::new("/Users/u/code/marion"));
        assert_eq!(h.len(), PROJECT_HASH_LEN);
        assert!(
            h.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "got {h}"
        );
        // Pinned against the blake3 of the path *bytes*: if the input ever silently changed to,
        // say, the directory's contents, this value would move and every existing project's state
        // directory would be orphaned.
        let full = blake3::hash(b"/Users/u/code/marion").to_hex();
        assert_eq!(h, full[..PROJECT_HASH_LEN]);
        // And that the algorithm really is BLAKE3, checked against RFC-style published vector for
        // the empty input — a swapped hash crate would silently rename every project directory.
        assert_eq!(project_hash(Path::new("")), "af1349b9f5f9");
    }

    #[test]
    fn project_hash_is_stable_and_distinguishes_roots() {
        assert_eq!(project_hash(Path::new("/a")), project_hash(Path::new("/a")));
        assert_ne!(
            project_hash(Path::new("/a/proj")),
            project_hash(Path::new("/b/proj")),
            "two projects with the same basename must not share a state directory"
        );
    }

    #[test]
    fn the_tree_matches_the_normative_layout() {
        let state = p("/s");
        let dir = ProjectDir::from_hash(&state, "0123456789ab");
        assert_eq!(dir.path(), p("/s/0123456789ab"));
        assert_eq!(dir.supervisor_sock(), p("/s/0123456789ab/supervisor.sock"));
        assert_eq!(dir.journal(), p("/s/0123456789ab/journal.jsonl"));
        assert_eq!(dir.snapshot(), p("/s/0123456789ab/snapshot.json"));
        assert_eq!(dir.agents_dir(), p("/s/0123456789ab/agents"));

        let a = dir.agent(&AgentId("0197f3aa-1c2d-7e00-8000-0102030405f0".into()));
        let base = p("/s/0123456789ab/agents/0197f3aa-1c2d-7e00-8000-0102030405f0");
        assert_eq!(a.path(), base);
        assert_eq!(a.contracts_dir(), base.join("contracts"));
        assert_eq!(a.events(), base.join("events.jsonl"));
        assert_eq!(a.pty_cast(), base.join("pty.cast"));
        assert_eq!(a.hook_token(), base.join("hook-token"));
        assert_eq!(a.config_dir(), base.join("config"));
        assert_eq!(a.tmp_dir(), base.join("tmp"));
        assert_eq!(a.worktree(), base.join("worktree"));
        assert_eq!(
            a.git_scratch(),
            p("/s/0123456789ab/scratch/0197f3aa-1c2d-7e00-8000-0102030405f0")
        );
        assert!(
            !a.git_scratch().starts_with(a.path()),
            "outside the agent dir"
        );
        assert_eq!(
            a.contract(&TaskId("0197f3aa-1c2d-7e01-8000-0102030405f1".into())),
            base.join("contracts/0197f3aa-1c2d-7e01-8000-0102030405f1.json")
        );
    }

    #[test]
    fn new_and_from_hash_agree() {
        let root = Path::new("/Users/u/code/marion");
        assert_eq!(
            ProjectDir::new(Path::new("/s"), root),
            ProjectDir::from_hash(Path::new("/s"), &project_hash(root)),
            "replay names a directory by its hash; it must land on the same path as a fresh resolve"
        );
    }

    #[test]
    fn an_agent_id_is_one_path_component() {
        // Cap rule 6 and §6.7 both lean on `contracts/<task_id>.json` being a fixed-length leaf.
        let a = ProjectDir::from_hash(Path::new("/s"), "0123456789ab")
            .agent(&AgentId("0197f3aa-1c2d-7e00-8000-0102030405f0".into()));
        let rel = a.path().strip_prefix("/s/0123456789ab/agents").unwrap();
        assert_eq!(
            rel.components().count(),
            1,
            "a UUIDv7 must never introduce a nested path"
        );
    }
}

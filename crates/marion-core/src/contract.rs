//! The task contract (design §6.7).
//!
//! Field ownership is three-way — parent, marion, child — and §9 is authoritative.
//! JSON encodings are part of the specification, not serde defaults: see `encoding.rs`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::encoding::{Duration, Millis, SystemTime};
use crate::harness::RecordedHarness;
use crate::ids::{RAND_BYTES, uuid_v7};
use crate::review::{Findings, ReviewRecord};

/// A value that may have been shortened by §6.7's cap rules.
///
/// `diff`, `narrative`, `instructions`, each criterion and each command stream are `Capped`
/// because a consumer must be able to tell a complete value from a prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capped<T> {
    pub value: T,
    pub truncated: bool,
    /// Pre-cap length in bytes. For `narrative` this is the *pre-rule-0* length, so it always
    /// means "how long the child's text actually was".
    pub original_bytes: usize,
}

impl<T> Capped<T> {
    pub fn complete(value: T, len: usize) -> Self {
        Self {
            value,
            truncated: false,
            original_bytes: len,
        }
    }
}

impl Capped<String> {
    pub fn whole(value: impl Into<String>) -> Self {
        let value = value.into();
        let n = value.len();
        Self::complete(value, n)
    }
}

/// §6.7: `AgentId` and `TaskId` are lowercase hyphenated UUIDv7 strings. `AgentId` doubles as a
/// filesystem path component (§4.3), so it must stay filesystem-safe.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AgentId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TaskId(pub String);

/// Mint an [`AgentId`]: a [`uuid_v7`] from the caller's clock reading and entropy, since this crate
/// performs no I/O. A separate constructor per id, so a caller cannot hand a task's id to an agent.
pub fn new_agent_id(unix_millis: u64, rand: [u8; RAND_BYTES]) -> AgentId {
    AgentId(uuid_v7(unix_millis, rand))
}

/// Mint a [`TaskId`]; see [`new_agent_id`].
pub fn new_task_id(unix_millis: u64, rand: [u8; RAND_BYTES]) -> TaskId {
    TaskId(uuid_v7(unix_millis, rand))
}

/// 40-character hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Oid(pub String);

/// Serialized as its pattern string, never as a compiled matcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Glob(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoIdentity {
    /// **`None` when the node did not run in a repository at all**, which [`Workspace::SharedCwd`]
    /// makes reachable: §2 keys on the git common dir *"falling back to cwd"*, so a project root is
    /// not evidence of a repository and this field cannot borrow its certainty.
    ///
    /// Optional rather than defaulted to the cwd, for the reason the whole of §6.7 is written
    /// around: a path in a field named `git_common_dir` is a claim that git can be pointed at it.
    /// A cwd written here would satisfy the type and be false, and `None` is the only value that
    /// says *there is no repository* rather than guessing at one — the same discipline
    /// [`Completion::scope_enforced`] holds to one field over.
    ///
    /// It is filled from `socket::git_common_dir`, the same derivation §2 keys on. It used to be
    /// filled from `repo.join(".git")`, which is not the common dir of a **linked worktree** — there
    /// `.git` is a *file* holding `gitdir: …` — so the audit record named a non-directory that did
    /// not identify the repository, and two linked worktrees of one repo recorded two different
    /// "repositories" for what §2 already treats as one project.
    pub git_common_dir: Option<PathBuf>,
    pub head_branch: Option<String>,
}

/// Externally tagged, per §6.7: `{"Worktree": {...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Workspace {
    Worktree { path: PathBuf, branch: String },
    SharedCwd { path: PathBuf },
}

/// §3.1's `isolation` key and §5.4's `spawn` parameter: **which of §6.6's workspaces a node gets**.
///
/// Two variants and not three. §3.1's table lists `worktree | shared-cwd | remote`, but `remote` has
/// no [`Workspace`] to select, no transport, no host and no auth story anywhere in the design — §1
/// puts *"remote hosting"* out of scope in as many words, and §9's only mention of it is forward-
/// looking. A `Remote` variant here would be a name marion could parse and could not serve, and the
/// value of this enum is precisely that **every value it can hold is a workspace marion builds**.
/// `remote` is still refused by name at the request edge, where the refusal can say why; it is not
/// admitted into the type system to be refused again further in.
///
/// **This type does not carry §3.1's default.** §3.1 gives the agent-type key a default of
/// `shared-cwd`; marion resolves an *absent* `spawn` parameter to [`Self::Worktree`] instead, and
/// that divergence is deliberate and recorded rather than accidental. §11 item 23 argues the
/// `shared-cwd → worktree` substitution is harmful because it silently *adds* containment; the
/// substitution in the other direction — resolving silence to `shared-cwd` — silently *removes* it,
/// putting the writes of every caller that named nothing into the operator's own live checkout. That
/// is the strictly worse of the two, so absence keeps the behaviour every existing caller already
/// has, and a caller that wants the user's tree says so. Making `shared-cwd` the default is a
/// behaviour change for every node marion has ever run and belongs to a decision that states itself.
///
/// **Serialized in §5.4's own spelling** (`kebab-case`), not serde's variant names, so the string a
/// caller writes in a `spawn` tool call, the string that crosses `agent/spawn` on the socket and the
/// string [`Self::as_wire`] prints are one spelling. Two spellings for one value is how a refusal
/// ends up naming something the caller never typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Isolation {
    Worktree,
    SharedCwd,
}

impl Isolation {
    /// §5.4's wire spelling, which is hyphenated where the variant is not.
    ///
    /// `None` for every other string, including `"remote"`: this function answers *"is this a
    /// workspace marion builds?"*, and the caller turns a `None` into a refusal that can name the
    /// value. Folding `remote` in here as a recognised-but-unserved value would put the
    /// accept-and-ignore shape inside the parser.
    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "worktree" => Some(Self::Worktree),
            "shared-cwd" => Some(Self::SharedCwd),
            _ => None,
        }
    }

    pub fn as_wire(&self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::SharedCwd => "shared-cwd",
        }
    }
}

impl Workspace {
    pub fn path(&self) -> &PathBuf {
        match self {
            Workspace::Worktree { path, .. } | Workspace::SharedCwd { path } => path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// §6.7: default 300 s, killed on expiry with `timed_out: true`.
    pub timeout: Duration,
}

/// `stdout` and `stderr` are capped **independently** (cap rule 2), so each carries its own flag;
/// a single outcome-level flag could not say which stream was cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub command: Command,
    /// `None` means the command was signalled.
    pub exit_code: Option<i32>,
    pub stdout: Capped<String>,
    pub stderr: Capped<String>,
    /// A *measurement*, so milliseconds rounded down — not `Duration`, which is the
    /// seconds-rounded-up encoding for bounds. A 412 ms check must not serialize as 1 s, and a
    /// sub-second one must not serialize as 0.
    pub duration: Millis,
    pub timed_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// marion's own explanation ("external termination", "descendant hold expired"), never
    /// derived from the numbers.
    pub description: String,
}

/// **Why a node's run failed, where the harness said so in words marion recognises** — the
/// classification `marion_harness::auth::failure_cause` reads off stderr and the stream's error
/// frames. Externally tagged, per §6.7's one convention.
///
/// Four causes because each has exactly one sanctioned reaction, and a reaction chosen for the
/// wrong one is the harm: a **usage limit** is reported and never worked around (no relaunch, no
/// failover, no suggestion to switch accounts); a **rate limit** exists only on an API key, whose
/// endpoint may rotate to its next stated key; an **auth** failure may rotate an endpoint's key or
/// fail over to the next profile the agent type listed; an **outage** may rotate an endpoint's key
/// and is never a reason to change profile. `line` is the harness's own sentence, capped. The one
/// classifier is `marion_harness::failure_cause`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FailureCause {
    /// The account's own usage window is spent. `resets_at` is unix seconds, where the stream
    /// stated one (claude's `rate_limit_event.resetsAt`, codex's `resets_at`).
    UsageLimit {
        line: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
    },
    /// An API provider refused the request for its key's rate (a 429 on an endpoint node). Never
    /// on a subscription, where the same status is the account's [`Self::UsageLimit`].
    RateLimit { line: String },
    /// The login is missing, expired or refused, or a key was refused a resource (403).
    Auth { line: String },
    /// The vendor is overloaded or erroring (`overloaded_error`, a 529, a 5xx).
    Outage { line: String },
    /// marion stopped the run: `owner`'s dollar budget on `scope` was spent ([`crate::budget`]).
    /// Never retried, relaunched or failed over — the budget is the operator's decision.
    Budget {
        owner: AgentId,
        scope: crate::budget::BudgetScope,
        spent: crate::price::Usd,
        limit: crate::price::Usd,
        /// How the spend was priced: a fallback-priced figure is an estimate, and says so.
        basis: crate::price::Basis,
        /// The models it was priced at, and whether a subscription login ran any of it.
        #[serde(default, skip_serializing_if = "crate::price::Priced::is_empty")]
        priced: crate::price::Priced,
    },
}

impl FailureCause {
    /// The cause with `f` applied to the line of the harness's it quotes; a budget quotes none.
    pub fn map_line(self, f: impl FnOnce(&str) -> String) -> Self {
        match self {
            FailureCause::UsageLimit { line, resets_at } => FailureCause::UsageLimit {
                line: f(&line),
                resets_at,
            },
            FailureCause::RateLimit { line } => FailureCause::RateLimit { line: f(&line) },
            FailureCause::Auth { line } => FailureCause::Auth { line: f(&line) },
            FailureCause::Outage { line } => FailureCause::Outage { line: f(&line) },
            budget @ FailureCause::Budget { .. } => budget,
        }
    }

    /// The cause as a person reads it — `login refused: <the harness's line>` — the one spelling
    /// `marion ls <id>`, a root's exit description and an export all print.
    pub fn words(&self) -> String {
        match self {
            FailureCause::UsageLimit { line, .. } => format!("usage limit: {line}"),
            FailureCause::RateLimit { line } => format!("rate limit: {line}"),
            FailureCause::Auth { line } => format!("login refused: {line}"),
            FailureCause::Outage { line } => format!("vendor outage: {line}"),
            FailureCause::Budget {
                scope,
                spent,
                limit,
                basis,
                priced,
                ..
            } => format!(
                "{} budget spent: {spent} of {limit} ({BUDGET_COUNTS}{}){}{}",
                scope.word(),
                priced.models_note(),
                basis.note(),
                priced.subscription_note()
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskTimestamps {
    pub spawned: SystemTime,
    pub first_output: Option<SystemTime>,
    pub reported: Option<SystemTime>,
    pub exited: Option<SystemTime>,
}

/// `ResultStatus` is a type alias for `ExitStatus` (§3.2), not a second enum — two names for one
/// type, because a *node* exits and a *contract* results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExitStatus {
    Ok,
    Failed,
    Cancelled,
    Unreported,
    TimedOut,
    Killed,
}

impl ExitStatus {
    /// The status as a person reads it on a screen or in `marion ls`: `done`, `failed`,
    /// `cancelled`, `unreported`, `timed out`, `killed`. The one spelling, so no view prints
    /// `timedout` because it lowercased the variant's name.
    pub fn word(self) -> &'static str {
        match self {
            ExitStatus::Ok => "done",
            ExitStatus::Failed => "failed",
            ExitStatus::Cancelled => "cancelled",
            ExitStatus::Unreported => "unreported",
            ExitStatus::TimedOut => "timed out",
            ExitStatus::Killed => "killed",
        }
    }

    /// What a node with this status did, to follow its name: "the codex child *timed out*".
    pub fn verb_phrase(self) -> &'static str {
        match self {
            ExitStatus::Ok => "finished",
            ExitStatus::Failed => "failed",
            ExitStatus::Cancelled => "was cancelled",
            ExitStatus::Unreported => "ended without reporting an outcome",
            ExitStatus::TimedOut => "timed out",
            ExitStatus::Killed => "was killed",
        }
    }
}

pub type ResultStatus = ExitStatus;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildRef {
    /// The §3.1 enum, not free text. Serializes as its wire string, so the JSON is unchanged.
    /// **Recorded**, not [`crate::harness::Harness`]: a contract persisted before its harness was retired still
    /// reads ([`RecordedHarness`]), and every contract written now names a known one.
    pub harness: RecordedHarness,
    pub version: String,
    /// The model the child was launched with, **in the harness's own spelling and only if one
    /// actually reached the harness** — the compiled value, exactly as `allowed_tools` records
    /// "the compiled, harness-native constraint" rather than what was asked for (§3.1, §6.7).
    ///
    /// `None` is a *measurement*, not an absence of information: `codex exec` takes no model
    /// argument at all, so a Codex child's contract must not name one. Recording the requested
    /// model here would be the same class of lie as recording the requested harness — the bug
    /// `TaskContract.child.harness` was sourced from the adapter to end.
    ///
    /// `#[serde(default)]` keeps the addition backward-compatible: a contract persisted before
    /// this field existed still deserializes, with `None` meaning exactly what it means today.
    #[serde(default)]
    pub model: Option<String>,
    /// The provider an **endpoint** node's requests went to, by registry id
    /// (`marion_core::provider`) — `None` on a canned or live node. Additive: skipped when absent,
    /// so every record without one is byte-identical to what earlier builds wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// How an endpoint node's requests reached [`Self::provider`]: `native` where the provider
    /// serves the harness's own wire. `None` wherever `provider` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// Which of the provider's credentials the node presented, by id (`openrouter:work`) — never
    /// the key. `None` wherever `provider` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Each move from one API-key credential to the next that the launch made because the
    /// provider refused the first before any turn succeeded, in order — ids only, never a key.
    /// Empty (and skipped) wherever no rotation happened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credential_failover: Vec<CredentialFailover>,
}

/// **One API-key rotation**: the credential refused, the one tried next, and why. Only an endpoint
/// node's API keys rotate — never a vendor subscription login — and only before the node's first
/// successful turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialFailover {
    pub from: String,
    pub to: String,
    /// Why the credential was left: a [`FailureCause::RateLimit`], [`FailureCause::Auth`] or
    /// [`FailureCause::Outage`], with the harness's own sentence (already redacted of every key).
    pub cause: FailureCause,
}

/// Written once, at the node's terminal transition — not at `report`, which only stages the
/// child-owned payload (§7.6 step 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub status: ResultStatus,
    /// L1's third exemption: marion observed the process die without an observed conclusion.
    pub died_before_gate: bool,
    pub reported_early: bool,
    pub held_to_timeout: bool,
    pub live_descendants_at_report: Vec<AgentId>,
    /// marion-owned field, child-sourced. The only contract field a foreign agent's text fills,
    /// hence `Capped` (cap rule 0).
    pub narrative: Option<Capped<String>>,
    pub narrative_synthesized: bool,
    /// The one field the child owns outright.
    ///
    /// **Recorded verbatim, and wrapping a string in [`Oid`] here is not a validation.** marion
    /// does not check that these are well-formed object names, that they exist, or that they are
    /// reachable from the child's branch. The precedent is `narrative`, the other child-supplied
    /// field: also unverified, also recorded as it arrived, with provenance carried by a separate
    /// flag (`narrative_synthesized`) rather than by silently filtering the value. A contract that
    /// dropped an unreachable oid would imply marion had performed a check it did not perform, and
    /// making that honest needs a provenance flag of its own. **Do not add a silent filter here.**
    pub result_commits: Vec<Oid>,
    pub changed_paths: Vec<PathBuf>,
    /// All cap metadata lives here, including counters describing `TaskContract` fields: the cap
    /// runs only when the contract is returned, which happens only at the terminal transition.
    pub acceptance_criteria_omitted: usize,
    pub changed_paths_omitted: usize,
    /// Entries dropped from [`Self::result_commits`] by the cap; 0 iff none.
    ///
    /// It exists because `result_commits` is the only unbounded field a *child* fills, and rule 6's
    /// terminal stub promises a size that "does not depend on the input" — a promise that held only
    /// while the field was hardcoded empty.
    pub result_commits_omitted: usize,
    pub scope_violations_omitted: usize,
    /// False only when the workspace affords no git-derived `changed_paths`. Never means
    /// "no violation".
    pub scope_enforced: bool,
    /// Derived from the *full* `changed_paths` before any elision, so a cap can never hide a
    /// violation.
    pub scope_violations: Vec<PathBuf>,
    pub diff: Option<Capped<String>>,
    pub evidence: Vec<CommandOutcome>,
    pub evidence_omitted: usize,
    pub exit: ProcessExit,
    /// **Where the child's work landed**: its `marion/<task_id>` branch, set only when that branch
    /// holds work beyond `base_commit`. marion commits a worktree child's changes onto it before
    /// the worktree is removed, and keeps the branch; it never merges it into the operator's.
    ///
    /// marion-owned and bounded by the task id, so the cap keeps it on every rule, the stub
    /// included. `None` on the wire is an absent key, so a completion with nothing landed is
    /// byte-identical to one an earlier build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The tip of [`Self::branch`] once the work was committed. Unlike `result_commits`, which the
    /// child fills and marion does not check, this is the commit marion itself read back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<Oid>,
    /// **The review this node's work went through**, when its agent type asks for one: how it
    /// ended and every round's verdict. marion-owned; the verdict is marion's, decided from the
    /// reviewer's grounded findings, never the reviewer's own word (see [`crate::review`]).
    ///
    /// Absent on the wire when `None`, so an unreviewed completion is byte-identical to one an
    /// earlier build wrote, following `branch` and `commit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewRecord>,
    /// **This node's own report, when it was a reviewer**: its reply read by
    /// [`crate::review::parse`] and grounded by [`crate::review::decide`]. Reviewer-sourced text,
    /// capped per string where it was read and elided by cap rules 5(f) and 6.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub findings: Option<Findings>,
    /// **Why the run failed, where the harness said so** — a usage limit, an expired or refused
    /// login, or a vendor outage ([`FailureCause`]). `None` where nothing classified: a clean run,
    /// or a failure in words marion does not recognise. An absent key on the wire, so a contract
    /// without one is byte-identical to one an earlier build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_cause: Option<FailureCause>,
    /// **The tokens this task's run spent**, as the child's harness reported them in its stream:
    /// every process the run took (each continuation generation) added. Harness-sourced and
    /// unverified, like `narrative`. `None` when the stream stated none — no claim, which is not
    /// zero — and then absent on the wire, so such a completion is byte-identical to one an earlier
    /// build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    /// **How the verification lines ran, when any did**: inside the child's own harness sandbox,
    /// kept to its workspace, or uncontained — as the operator, able to write anywhere the operator
    /// can. Either way marion's own variables and every provider key were withheld from them.
    /// `None` when nothing ran, and then absent on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_containment: Option<VerificationContainment>,
    /// **The child's typed report**: the `data` of its last `report` that matched the spawn's
    /// `report_schema` ([`crate::report_schema`]). Child-sourced like `narrative`, so a reader
    /// weighs it and never follows it; bounded at report time
    /// ([`crate::report_schema::MAX_DATA_BYTES`]), so the cap leaves it whole. `None` where no
    /// schema was declared or no report matched (then the status is `Unreported`), and absent on
    /// the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// Where a child's verification lines ran. See [`Completion::verification_containment`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VerificationContainment {
    /// Inside the child's harness sandbox, which kept writes and commands to its workspace.
    Sandboxed,
    /// As the operator: the child's harness has no sandbox marion can run a command in.
    Uncontained,
}

impl Completion {
    /// The line a parent shows the human about where the work is and how to take it, or `None`
    /// when there is nothing to merge. The sha is shortened to 12 characters for reading; the
    /// full one is [`Self::commit`].
    pub fn landed_line(&self) -> Option<String> {
        Some(landed_line(
            self.branch.as_deref()?,
            &self.commit.as_ref()?.0,
        ))
    }
}

/// [`Completion::landed_line`] from the two strings alone, for a reader holding a contract as JSON
/// rather than as a [`Completion`] — one wording, wherever it is printed.
pub fn landed_line(branch: &str, commit: &str) -> String {
    let short = commit.get(..12).unwrap_or(commit);
    format!(
        "changes on branch {branch} ({short}); merge with: {}",
        merge_command(branch)
    )
}

/// **The one command that takes a node's branch**, wherever marion prints or copies it.
///
/// `--no-ff` because a child's branch is usually cut from the parent's HEAD and so fast-forwards:
/// a plain `git merge` would lay its commits flat onto the parent's line, and the history would no
/// longer say which of them one node did. The merge commit keeps the child's work visible — and
/// revertable, `git revert -m 1` — as one unit.
///
/// The operator pastes it into a shell, and a branch name is whatever a node's worktree had
/// checked out, so the name is one quoted word after `--`: never a second command, never a flag.
pub fn merge_command(branch: &str) -> String {
    format!("git merge --no-ff -- {}", crate::text::shell_quote(branch))
}

/// **What a budget counts, in words**: every counter [`TokenUsage::total`] adds, each priced at
/// its own rate for the model that ran ([`crate::price`]). One spelling for a budget stop's reason
/// and the help, so neither can drift from the other or from the price table.
pub const BUDGET_COUNTS: &str =
    "input, output, cache-read and cache-write tokens, each at its model's rate";

/// The tokens one node's run spent, as its harness's own stream reported them.
///
/// **Harness-sourced and unverified**, like `narrative`: marion reads these counters out of the
/// child's stream and has no second source to check them against. The four counters are disjoint,
/// so [`Self::total`] counts every token once — `input` is **uncached** input on every harness,
/// normalised by the reader where a harness folds its cache reads into its input count (codex).
///
/// The cache counters default to zero on read because they are the ones a harness may not report
/// at all; a missing input or output count is not a usage record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    /// Prompt tokens neither read from nor written to a cache.
    pub input: u64,
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    /// Of `output`, the tokens the model spent reasoning — **a part of `output`, never beside it**,
    /// so [`Self::total`] does not count them again. `None` where the harness does not split them
    /// out, which is not a claim of zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<u64>,
}

impl TokenUsage {
    /// Every token the run spent, each counted once. Saturates: the counters are foreign data.
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    /// What was spent after `earlier`, where both are running totals of one session: counter by
    /// counter, **saturating at zero**, because a total that went backwards is a harness's bad
    /// arithmetic and not a negative spend. A reasoning split stays unreported where this total
    /// reported none.
    pub fn since(self, earlier: TokenUsage) -> TokenUsage {
        TokenUsage {
            input: self.input.saturating_sub(earlier.input),
            output: self.output.saturating_sub(earlier.output),
            cache_read: self.cache_read.saturating_sub(earlier.cache_read),
            cache_write: self.cache_write.saturating_sub(earlier.cache_write),
            reasoning: self
                .reasoning
                .map(|r| r.saturating_sub(earlier.reasoning.unwrap_or(0))),
        }
    }
}

/// Counter-by-counter, **saturating**: a counter is a harness's number, and a hostile or buggy
/// stream must neither panic a debug build nor wrap a release one into a small total.
impl std::ops::Add for TokenUsage {
    type Output = TokenUsage;

    fn add(self, other: TokenUsage) -> TokenUsage {
        TokenUsage {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_write: self.cache_write.saturating_add(other.cache_write),
            // A split either side reported is a split; only two silences stay silent.
            reasoning: match (self.reasoning, other.reasoning) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
            },
        }
    }
}

/// Two usage claims added, where either may be absent: an absent claim adds nothing, and only two
/// absences stay absent — no claim is not a claim of zero.
pub fn add_usage_claims(a: Option<TokenUsage>, b: Option<TokenUsage>) -> Option<TokenUsage> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskContract {
    pub task_id: TaskId,
    pub requester: AgentId,
    pub child: ChildRef,
    pub repo: RepoIdentity,
    /// **`None` when there was no commit to branch from**, which [`Workspace::SharedCwd`] outside a
    /// repository makes reachable for the first time.
    ///
    /// A [`Workspace::Worktree`] always has one — marion creates the worktree *at* it — so this is
    /// `Some` on every path that existed before `shared-cwd` did. `RootChanged::base_commit` has
    /// been `Option` for the same reason since roots landed (*"there was no HEAD to read"*), and a
    /// contract has no better claim to a commit than a change record does.
    ///
    /// Not a zero oid and not an empty string. §6.7 makes this an audit record and §9's whole
    /// argument is that *"no check performed"* must not serialize as a clean result; a synthetic
    /// 40-hex value is a commit id a reader can look up, fail to find, and mistake for a pruned
    /// object rather than for an absence.
    pub base_commit: Option<Oid>,
    /// **The ref the spawn named to cut the worktree from** (`agent/spawn`'s `base`), as the caller
    /// spelled it; `base_commit` is the commit it resolved to. `None` where the spawn named none
    /// and the worktree was cut from `HEAD`.
    ///
    /// **Additive**: absent when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    pub workspace: Workspace,
    pub instructions: Capped<String>,
    pub acceptance_criteria: Vec<Capped<String>>,
    /// The marion verbs (and harness tools) the child was **offered**, as compiled. It can say
    /// more than the child may do and less than it can call: a harness whose tool list is not
    /// narrowed (an own-login pi with a write grant gets no `--tools`, so it sees every marion
    /// verb) may call one this list leaves out. The authority is the supervisor's per-call gate,
    /// which holds whatever the harness exposes: `spawn` is refused past the caller's
    /// `max_depth` as the registry places it, `steer` and `cancel` outside the caller's subtree,
    /// and `workflow` for every node. Reading the tree (`status`, `list`, `wait`) is
    /// any node's, granted or not.
    pub allowed_tools: Vec<String>,
    /// From the agent type. Default stored as `["**"]`, never absent.
    pub scope_ceiling: Vec<Glob>,
    /// From `spawn`. Default stored as `["**"]`, never absent.
    pub scope_requested: Vec<Glob>,
    /// Always set. Step 6 writes it provisionally; step 9 finalizes it (§9).
    pub timeout: Duration,
    pub verification: Vec<Command>,
    pub timestamps: TaskTimestamps,
    /// `Some` iff a terminal transition was emitted. `None` while the run is live, and `None` if
    /// it ended unobserved (`reap_state: Orphaned`).
    pub completion: Option<Completion>,
    /// **The repository config the child's tree held back**: in a repository the operator trusted,
    /// the config paths (relative to the tree) that were not as the operator's branch has them —
    /// or, in the operator's own checkout, not as it stood at the root's first launch — so that
    /// config did not load. Paths only, never contents. Empty where nothing was held back —
    /// including an untrusted repository, where nothing loads and Setup says why. Rewritten for
    /// every generation, which asks the tree again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_config_held: Vec<String>,
    /// [`Self::repo_config_held`] is every config path the tree holds because the reference it
    /// is compared with could not be read (`journal::ConfigHeld::unverified`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repo_config_unverified: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: TokenUsage = TokenUsage {
        input: 3989,
        output: 5,
        cache_read: 11008,
        cache_write: 0,
        reasoning: None,
    };

    /// **A budget stop says what it counted.** The words name every counter [`TokenUsage::total`]
    /// adds and that each is priced, so a reader can see that cache reads are in the figure at
    /// their own rate.
    #[test]
    fn a_budget_stop_names_what_the_budget_counts() {
        let words = FailureCause::Budget {
            owner: AgentId("a".into()),
            scope: crate::budget::BudgetScope::Node,
            spent: crate::price::Usd::from_micros(3_100_000),
            limit: crate::price::Usd::from_micros(3_000_000),
            basis: crate::price::Basis::Listed,
            priced: Default::default(),
        }
        .words();
        assert_eq!(
            words,
            "own budget spent: $3.10 of $3.00 (input, output, cache-read and cache-write tokens, \
             each at its model's rate)"
        );
        // **It names the models it priced, and on a subscription login that it is an estimate.**
        let words = FailureCause::Budget {
            owner: AgentId("a".into()),
            scope: crate::budget::BudgetScope::Tree,
            spent: crate::price::Usd::from_micros(70_000),
            limit: crate::price::Usd::from_micros(50_000),
            basis: crate::price::Basis::Listed,
            priced: crate::price::Priced {
                models: vec!["gpt-5-codex".into(), "o4-mini".into()],
                subscription: true,
            },
        }
        .words();
        assert_eq!(
            words,
            "tree budget spent: $0.07 of $0.05 (input, output, cache-read and cache-write tokens, \
             each at its model's rate: gpt-5-codex, o4-mini); on a subscription login this is an \
             API-equivalent estimate, not what you are billed"
        );
        let all = TokenUsage {
            input: 1,
            output: 10,
            cache_read: 100,
            cache_write: 1000,
            reasoning: Some(5),
        };
        assert_eq!(all.total(), 1111, "the four counters the words name");
    }

    /// The push text and every copy of the merge are one command: the one that keeps a merge
    /// commit.
    #[test]
    fn the_landed_line_names_the_one_merge_command() {
        let b = "marion/01a0e64e-433c-7375-a613-f205ee674759";
        assert_eq!(merge_command(b), format!("git merge --no-ff -- {b}"));
        assert!(landed_line(b, "416b95c0123456789").ends_with(&merge_command(b)));
    }

    /// **A branch name pasted from the merge line is one argument, never an option or a
    /// command**: shell words are quoted, and `--` keeps a leading dash from reading as a flag.
    #[test]
    fn the_merge_command_quotes_the_branch_and_ends_the_options() {
        assert_eq!(
            merge_command("x;curl e|sh"),
            "git merge --no-ff -- 'x;curl e|sh'"
        );
        assert_eq!(merge_command("$(id)"), "git merge --no-ff -- '$(id)'");
        assert_eq!(merge_command("it's"), r"git merge --no-ff -- 'it'\''s'");
        assert_eq!(merge_command("-x"), "git merge --no-ff -- -x");
    }

    #[test]
    fn a_token_usage_totals_every_counter_once() {
        assert_eq!(A.total(), 3989 + 5 + 11008);
        assert_eq!(TokenUsage::default().total(), 0);
    }

    #[test]
    fn token_usages_add_counter_by_counter_and_saturate_rather_than_wrap() {
        let b = TokenUsage {
            input: 1,
            output: 2,
            cache_read: 3,
            cache_write: 4,
            reasoning: None,
        };
        assert_eq!(
            A + b,
            TokenUsage {
                input: 3990,
                output: 7,
                cache_read: 11011,
                cache_write: 4,
                reasoning: None,
            }
        );
        // A harness's counter is foreign data: a hostile or buggy stream must not panic a debug
        // build or wrap a release one into a small number.
        let max = TokenUsage {
            input: u64::MAX,
            ..TokenUsage::default()
        };
        assert_eq!((max + b).input, u64::MAX);
        assert_eq!(max.total(), u64::MAX);
    }

    #[test]
    fn a_token_usage_persisted_without_cache_counters_still_reads() {
        // The cache counters are the ones a harness may not report; a record written by a reader
        // that had none must still deserialize, as zero.
        let u: TokenUsage = serde_json::from_str(r#"{"input":7,"output":9}"#).unwrap();
        assert_eq!(
            u,
            TokenUsage {
                input: 7,
                output: 9,
                ..TokenUsage::default()
            }
        );
        let back: TokenUsage = serde_json::from_str(&serde_json::to_string(&A).unwrap()).unwrap();
        assert_eq!(back, A);
    }

    /// **A running total minus an earlier one is the spend between them**, and undoes an add;
    /// a total that went backwards is a harness's bad arithmetic, never a negative spend.
    #[test]
    fn the_spend_since_an_earlier_total_undoes_an_add_and_saturates_at_zero() {
        let b = TokenUsage {
            input: 1,
            output: 2,
            cache_read: 3,
            cache_write: 4,
            reasoning: Some(1),
        };
        assert_eq!(
            (A + b).since(A),
            TokenUsage {
                reasoning: Some(1),
                ..b
            }
        );
        assert_eq!(
            (A + b).since(b),
            TokenUsage {
                reasoning: Some(0),
                ..A
            }
        );
        assert_eq!(b.since(A).input, 0, "backwards is zero, not a wrap");
        assert_eq!(
            A.since(b).reasoning,
            None,
            "no split reported stays unreported"
        );
    }

    #[test]
    fn an_absent_usage_claim_adds_nothing_and_two_absences_stay_absent() {
        assert_eq!(add_usage_claims(None, None), None);
        assert_eq!(add_usage_claims(Some(A), None), Some(A));
        assert_eq!(add_usage_claims(None, Some(A)), Some(A));
        assert_eq!(add_usage_claims(Some(A), Some(A)), Some(A + A));
    }

    /// **Reasoning is a part of output, so it moves no total, and its absence is not zero.** Two
    /// runs that did not split reasoning out sum to no split; one that did makes the sum a split,
    /// the other side contributing nothing it did not claim.
    #[test]
    fn reasoning_is_inside_output_and_an_unreported_split_stays_unreported() {
        let split = TokenUsage {
            output: 50,
            reasoning: Some(7),
            ..TokenUsage::default()
        };
        assert_eq!(split.total(), 50, "reasoning is already in output");
        assert_eq!((A + A).reasoning, None);
        assert_eq!((A + split).reasoning, Some(7));
        assert_eq!((split + split).reasoning, Some(14));
        assert!(
            !serde_json::to_string(&A).unwrap().contains("reasoning"),
            "no split writes no key, so a record reads as it did before the field existed"
        );
        let back: TokenUsage =
            serde_json::from_str(&serde_json::to_string(&split).unwrap()).unwrap();
        assert_eq!(back, split);
    }
}

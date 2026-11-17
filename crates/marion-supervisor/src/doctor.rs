//! `marion doctor` — §8's probe, and §3.3's static capability table (*"the same code as runtime
//! resolution"*).
//!
//! > §8: *"**`marion doctor`** probes each installed harness and produces the static capability
//! > table (§3.3) […] It has **two modes**, and the second matters more: `--capabilities` asks what
//! > a harness *advertises*; **`--try` runs a micro-contract test** (spawn → prompt → assert
//! > response shape → interrupt → assert clean termination → kill *if it is still alive* […])
//! > against the installed binary. Feature flags drift less than behavior does, and every
//! > retraction in §12 was a behavioral surprise, not a missing capability."*
//!
//! Until this module existed `marion-supervisor doctor` printed `"no adapters registered yet (M1 in
//! progress)"` — four milestones after M1 — and `MILESTONES.md` listed it under what does not
//! exist.
//!
//! # The key, and why it is not `(harness, version)`
//!
//! §3.3 keys the static table `(harness, harness_version, surfaces)` and §9's M1 note is emphatic
//! about the third component: doctor *"never publishes 'codex cannot resume'; it publishes 'codex
//! **on this surface** cannot'"*. Every row printed here therefore names its surfaces, and the
//! capability column is [`marion_harness::static_caps`] on exactly that key — the same function the
//! runtime resolution calls, not a parallel table that agrees with it today.
//!
//! A key with three components that only ever varies two of them is a key in name only, so **a
//! harness with a pane surface produces two rows**, one per [`SurfaceRole`], and not one row with a
//! footnote about the other. The difference is measured, not decorative: claude-code advertises
//! `interrupt` and `permissions`, and on its node surface — `Typed(StreamJson)` — both publish,
//! while on its pane surface — §3.4's `opaque`, where §3.4 says marion *"can write, but cannot
//! address a turn"* — `permissions` is clipped and `interrupt` survives. Collapsing those two into
//! one row is exactly the sentence §9's M1 forbids, said about claude-code instead of codex.
//!
//! # What `--try` actually runs, and what it refuses by name
//!
//! Each step below reports itself, including the ones that do not run. §8's whole argument for this
//! mode is that a probe says *why* a harness is unusable — *"a version too old and a binary that
//! hangs on interrupt are the same boolean and different problems"* — so a step that is skipped
//! must say so in the same place a step that failed would, and never by being absent.
//!
//! Two steps deliberately never run, and both are refusals rather than omissions:
//!
//! * **Keystroke-injection submit.** §8 says the probe *"**must** include"* it and calls it *"the
//!   most version-fragile mechanism"*. It is not implemented and is not implementable here: §8's
//!   own L7 row assigns it to a real terminal (*"A pty host can send bytes; only a real terminal
//!   settles whether a harness's submit handling agrees"*), and this probe has a pipe. Every
//!   `--try` report says so on its own line.
//! * **The live turn on a typed control plane.** claude-code's surfaces are `Typed(StreamJson)`, so
//!   §6.1 step 8 writes its prompt as a frame *after* a readiness gate rather than into argv. That
//!   is `duplex`'s protocol, not a probe's, and driving half of it here would test marion's idea of
//!   the handshake rather than the handshake. Reported, not attempted.
//!
//! # A live turn costs a model call, and marion may not choose a model
//!
//! `--try`'s spawn step runs the real binary against the operator's real credential, which is
//! what §8 asks for (*"Run `--adapter` in CI"*). Several adapters — opencode and a canned copilot
//! among them — make an explicit model a MUST at `compile`, and marion has no basis for picking one
//! (S12 measured a harness rewriting even an explicit `-m`). So those report the spawn step as **not run for want of a
//! model** unless `--model` names one, rather than being handed a guess.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use marion_core::encoding::Millis;
use marion_core::harness::Harness;
use marion_core::proto::{HarnessReport, ProbeMode};
use marion_harness::spec::Approval;
use marion_harness::{
    AgentHandshake, Auth, Capabilities, ExecutionSurfaces, Extras, HarnessAdapter, Invocation,
    LaunchSpec, McpDeclaration, SpawnCtx, acp, adapter_for, adapter_for_type, static_caps,
};

use crate::node_tmp::NodeTmp;

/// The micro-contract's prompt. Short, deterministic to check, and cheap: the assertion §8 asks for
/// is a *response shape*, so the content only has to be something a model will answer at all.
const MICRO_PROMPT: &str = "Reply with exactly the word: marion. Do not use any tools.";

/// How long the spawn step waits for the run to finish before it interrupts it. A bound, not an
/// expectation — §8's step is *"kill if it is still alive"*.
const TURN_BUDGET: Duration = Duration::from_secs(90);
/// How long the interrupt is given to produce a clean termination before the leak check escalates.
/// S16 measured the supervisor's own ladder at SIGINT → SIGTERM 100 ms → SIGKILL ~450 ms; this is
/// deliberately far looser, because a slow-but-clean shutdown is a *finding*, not a failure.
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);
/// How long stderr is waited on once the child has terminated. Only a descendant that inherited the
/// pipe can hold it open past the child, and the probe does not wait on one.
const STDERR_GRACE: Duration = Duration::from_secs(1);
/// `<program> --version` is a local read; anything slower than this is itself the finding.
const VERSION_BUDGET: Duration = Duration::from_secs(20);

unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

const SIGINT: i32 = 2;
const SIGKILL: i32 = 9;

/// What the operator asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub mode: ProbeMode,
    /// `None` probes every harness in [`Harness::ALL`]. §8's filter *is* performed: `--try`
    /// spawns a real process per harness, so probing one instead of four is a difference the
    /// operator can observe on their bill.
    pub harness: Option<Harness>,
    /// The model `--try`'s live turn runs against, where the adapter requires one. Never
    /// defaulted (§6.4).
    pub model: Option<String>,
    /// One more ACP row, for an agent marion has no refinement row for: the agent's own command,
    /// bound the generic way (`acp::Binding::resolve`). The table's rows are probed regardless;
    /// this is how an operator asks doctor about the fifth agent, the way `acp:<command>` asks
    /// `spawn` to run it.
    pub acp_command: Option<acp::Binding>,
    /// The `PATH` a row's binary is looked up on — `None` is this process's own. A test that
    /// probes every row states one, so no harness runs only because it happens to be installed.
    pub path: Option<std::ffi::OsString>,
}

/// Which of a harness's surfaces a row is keyed on.
///
/// Not a cosmetic label: it is the third component of §3.3's key made enumerable, so that "two
/// rows for one harness" is a structure rather than a coincidence of two adapters happening to
/// answer [`HarnessAdapter::pane_surfaces`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceRole {
    /// What [`HarnessAdapter::surfaces`] returns — the shape every run gets unless it asks for a
    /// pane.
    Node,
    /// What [`HarnessAdapter::pane_surfaces`] returns, where it returns anything.
    Pane,
}

impl SurfaceRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Pane => "pane",
        }
    }

    /// The role a node summary describes. One bit on the wire, one enum here, and this is the
    /// conversion between them — so a caller cannot get it backwards in a `match` of its own.
    pub fn of(pane: bool) -> Self {
        if pane { Self::Pane } else { Self::Node }
    }
}

/// The surfaces one harness runs on in one role, straight off the adapter.
///
/// `None` for [`SurfaceRole::Pane`] on a harness with no interactive shape marion can drive —
/// which is a fact about the harness, not a failure, and the caller must decide what to do rather
/// than be handed the node row's surfaces under the pane row's name.
pub fn surfaces_at(harness: Harness, role: SurfaceRole) -> Option<ExecutionSurfaces> {
    let adapter = adapter_for(harness).ok()?;
    match role {
        SurfaceRole::Node => Some(adapter.surfaces()),
        SurfaceRole::Pane => adapter.pane_surfaces(),
    }
}

/// **§3.3 stage one at doctor's own key — the single place a capability is resolved for display.**
///
/// Both callers go through here on purpose. `probe_one` builds the capability column of every
/// `marion doctor` row from it, and `crate::tree`'s greying reads the same function on the same
/// key. The alternative — each computing `static_caps` with its own idea of how to spell a missing
/// version — is the "second table" failure in its subtler form: not a different table, a different
/// *key* into the same one, which agrees on every row until it does not.
///
/// `version` is `Option` because that is the shape both callers actually have: a probe that could
/// not run the binary has none, and a node still `Spawning` has none. `keyed_version` is the one
/// decision about what that means, and it lives here rather than at either call site.
///
/// Stage **two** is deliberately not here. Refinement needs an `initialize` answer from a specific
/// ACP agent, `NodeSummary` names a harness rather than an agent, and a client cannot narrow what
/// it cannot identify. So the tree publishes the unrefined static set and doctor publishes the
/// refined one where it has a handshake — which is a *narrower* answer in doctor, never a wider
/// one, and therefore never a capability offered in the UI that doctor would have greyed.
pub fn capabilities_at(
    harness: Harness,
    version: Option<&str>,
    surfaces: &ExecutionSurfaces,
) -> Capabilities {
    static_caps(harness, keyed_version(version), surfaces)
}

/// One `(harness, version, surfaces)` row.
///
/// [`HarnessReport`] carries the parts that are already the wire vocabulary; `surfaces` and
/// `capabilities` sit beside it rather than inside it because `marion_core::proto` *deliberately*
/// does not depend on `marion-harness` — see `marion-core`'s manifest, which refuses the
/// dependency by name so the wire vocabulary does not pull in four adapters to name a boolean.
#[derive(Debug, Clone)]
pub struct Row {
    pub report: HarnessReport,
    pub role: SurfaceRole,
    pub surfaces: ExecutionSurfaces,
    pub capabilities: Capabilities,
}

/// The doctor's flags, as a person types them through `marion doctor`. `--capabilities` is still
/// accepted and not shown: it names the default.
/// `--adapter`, the old name of `--try`, is still read and not shown.
pub const USAGE: &str = "usage: marion doctor [--harness <name>] [--try [--model <id>]] \
                         [--acp-command <cmd>]\n\
                         \x20      marion doctor --providers [--model <id>]";

/// Parse `doctor`'s argv (everything after the subcommand).
///
/// Unknown flags are an error rather than an ignore. §8's neighbours in the design doc make the
/// same point about configuration — *"Unknown keys are a load error surfaced by `marion doctor`,
/// not silently ignored"* — and a doctor that silently ignored its own is not in a position to say
/// it.
pub fn parse_args(argv: &[String]) -> Result<Options, String> {
    let mut mode = None;
    let mut harness = None;
    let mut model = None;
    let mut acp_command = None;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--capabilities" => mode = Some(ProbeMode::Capabilities),
            "--try" | "--adapter" => mode = Some(ProbeMode::Adapter),
            "--harness" => {
                let v = it.next().ok_or("--harness needs a harness name")?;
                harness = Some(v.parse::<Harness>().map_err(|e| e.to_string())?);
            }
            "--model" => {
                model = Some(it.next().ok_or("--model needs a model id")?.clone());
            }
            // Bound here rather than in `probe`, so a selector with no program is refused where
            // the operator typed it instead of printing as a row about an agent that was never run.
            "--acp-command" => {
                let v = it
                    .next()
                    .ok_or("--acp-command needs the agent's command, e.g. \"copilot --acp\"")?;
                acp_command = Some(acp::Binding::resolve(v).map_err(|e| e.to_string())?);
            }
            other => return Err(format!("unknown doctor flag `{other}`")),
        }
    }
    Ok(Options {
        // The two cost differently by orders of magnitude — one reads a version string, the
        // other spawns an agent and spends a model call — so the default is the one that costs
        // nothing, and a model call is only ever made when `--try` asks for it.
        mode: mode.unwrap_or(ProbeMode::Capabilities),
        harness,
        model,
        acp_command,
        path: None,
    })
}

/// Probe, in the order [`marion_harness::adapter::every`] gives — the built-ins, then the loaded
/// rows — one row per `(harness, version, surfaces)` key, so a harness with a pane surface
/// contributes two.
pub fn run(opts: &Options) -> Vec<Row> {
    sweep_stale_probe_dirs(&std::env::temp_dir());
    marion_harness::adapter::every()
        .into_iter()
        .filter(|h| opts.harness.is_none_or(|only| only == *h))
        .flat_map(|h| probe(h, opts))
        .collect()
}

/// One harness, one call — except `acp`, which is **one adapter over many agents** (§5.2) and so
/// contributes one row set per agent it knows, plus one for the agent the operator named.
///
/// This is where M5's second clause becomes reachable. `Harness::ALL` gaining an `Acp` member would
/// otherwise have produced a *single* ACP row, and *"`marion doctor` reporting their differing
/// capabilities"* needs one row per agent to have anything to differ between. The agents are not
/// marion choosing anything (§6.4): the list is `acp::AGENTS`, a table of what marion has
/// measured, plus `--acp-command`, which is the operator naming one — and a probe enumerating what
/// is installed is the opposite of a probe picking one.
fn probe(h: Harness, opts: &Options) -> Vec<Row> {
    match h {
        Harness::Acp => acp::AGENTS
            .iter()
            .map(|a| acp::Binding::refined(*a))
            .chain(opts.acp_command.clone())
            .flat_map(|b| probe_one(h, opts, Some(&b)))
            .collect(),
        _ => probe_one(h, opts, None),
    }
}

fn probe_one(h: Harness, opts: &Options, agent: Option<&acp::Binding>) -> Vec<Row> {
    let started = Instant::now();
    let mut notes = Vec::new();
    if let Some(b) = agent {
        notes.push(format!("acp agent: {}", b.describe()));
    }

    // Bound to the row's agent, not to the harness name. `adapter_for` answers `acp` with the
    // protocol row, which is unlaunchable by construction, so every ACP row would have reported
    // marion's own omission — "this adapter refused to compile an invocation at all" — in the
    // column an operator reads as a finding about their installed binary.
    let adapter = match adapter_for_type(h, agent.map(acp::Binding::selector)) {
        Ok(a) => a,
        Err(e) => return vec![adapter_refused_row(h, opts, &e, started)],
    };
    let surfaces = adapter.surfaces();
    notes.push(approval_note(
        h.as_str(),
        adapter.spec().approval,
        std::env::var_os("HOME").map(PathBuf::from).as_deref(),
    ));
    notes.push(abort_note(adapter.spec()));
    notes.extend(usage_note(adapter.spec()));
    notes.extend(
        agent
            .and_then(acp::Binding::refinement)
            .map_or_else(Vec::new, agent_notes),
    );

    // A row read from source with nothing on the wire behind it is held: no probe launches its
    // binary before its capture lands. An operator's own command for the same binary still runs,
    // unless the binary itself is held ([`acp::Binding::held`]), which every launch refuses.
    let hold = agent.and_then(|b| match b.refinement().map(|a| a.reach) {
        Some(acp::Reach::Unprobed { why }) => Some(why),
        _ => b.held(),
    });
    let resolved = match hold {
        Some(why) => {
            notes.push(format!("binary: not probed, held: {why}"));
            None
        }
        None => locate_binary(adapter.as_ref(), opts, agent, &mut notes),
    };
    let identity = identify(
        adapter.as_ref(),
        opts,
        agent,
        resolved.as_deref(),
        &mut notes,
    );
    // The conformance records' state: the battery writes them there, whatever `$HOME` says.
    let state = marion_harness::row_file::conformance_state();
    if let Some(source) = marion_harness::row_file::source(h) {
        notes.extend(row_file_notes(
            h,
            &source,
            adapter.spec(),
            identity.version.as_deref(),
            state.as_deref(),
        ));
    } else if agent.is_none() {
        notes.extend(newer_release_note(
            h,
            identity.version.as_deref(),
            resolved.as_deref(),
            state.as_deref(),
        ));
    }
    if let Some(lane) = agent
        .is_none()
        .then(|| headless_lane(h, identity.version.as_deref()))
        .flatten()
    {
        return on_headless_lane_rows(h, opts, &lane, adapter.as_ref(), &identity, notes, started);
    }
    let adapter_check = match opts.mode {
        ProbeMode::Capabilities => None,
        ProbeMode::Adapter => Some(micro_contract(
            &*adapter,
            resolved.as_deref(),
            opts,
            agent,
            &mut notes,
        )),
    };

    // One row per surface key. Everything above is a fact about the *binary* — its path, its
    // version, whether the micro-contract passed — and so is shared; everything below is a fact
    // about the binary *at a key*, and is not.
    let mut keys = vec![(SurfaceRole::Node, surfaces)];
    if let Some(pane) = adapter.pane_surfaces() {
        keys.push((SurfaceRole::Pane, pane));
    }
    let elapsed = Millis(started.elapsed());
    keys.into_iter()
        .map(|(role, s)| {
            surface_row(
                h,
                (role, s),
                agent.is_some(),
                &identity,
                adapter_check,
                notes.clone(),
                elapsed,
            )
        })
        .collect()
}

/// **The ACP agent a headless node of `h` runs through at the release doctor read**, or `None`
/// where it runs on `h`'s own lane. Asked through [`crate::run::on_headless_lane_at`], the one
/// function every launch picks its lane with, at the release of the binary doctor located, so the
/// row describes the surface a node of this binary would actually run on (opencode 2.x runs on
/// `opencode acp`, not on `opencode run`).
fn headless_lane(h: Harness, version: Option<&str>) -> Option<acp::Binding> {
    use crate::run::{LaneRelease, on_headless_lane_at, release_in};
    let release = LaneRelease::Stated(release_in(version.unwrap_or_default()));
    let ty = marion_core::agent_type::AgentType::defaults(h.as_str(), "", h);
    let ran = on_headless_lane_at(ty, &release);
    if ran.harness == h {
        return None;
    }
    acp::Binding::resolve(ran.acp_agent.as_deref()?).ok()
}

/// The rows of a harness whose headless node runs on an ACP agent ([`headless_lane`]): the node
/// row is that agent's own, probed (and under `--try` exercised) as the `acp` row probes it,
/// under this harness's name and saying so; the pane row stays on the harness's own surfaces,
/// because an interactive pane does not change lane.
fn on_headless_lane_rows(
    h: Harness,
    opts: &Options,
    lane: &acp::Binding,
    adapter: &dyn HarnessAdapter,
    identity: &Identity,
    notes: Vec<String>,
    started: Instant,
) -> Vec<Row> {
    let said = format!(
        "headless lane: {} {} runs a node through the ACP agent `{}`, so this row is that \
         agent's",
        h.as_str(),
        identity.version.as_deref().unwrap_or("(version unread)"),
        lane.argv().join(" ")
    );
    let mut rows: Vec<Row> = probe_one(Harness::Acp, opts, Some(lane))
        .into_iter()
        .filter(|r| r.role == SurfaceRole::Node)
        .map(|mut r| {
            // The row names the binary, at the release its own `--version` gave; the agent's
            // `initialize` answer, which keyed the capabilities, stays in the notes. The lane's
            // note names the agent in place of the `acp` row's, so the row's label stays the
            // harness's own.
            r.report.harness = h;
            r.report.harness_version.clone_from(&identity.version);
            r.report.notes.retain(|n| !n.starts_with("acp agent: "));
            r.report.notes.insert(0, said.clone());
            r
        })
        .collect();
    if let Some(pane) = adapter.pane_surfaces() {
        rows.push(surface_row(
            h,
            (SurfaceRole::Pane, pane),
            false,
            identity,
            None,
            notes,
            Millis(started.elapsed()),
        ));
    }
    rows
}

/// **What doctor says of a built-in row's release newer than the last one marion verified**: the
/// basic conformance battery's verdict on this exact binary, which is what the test gate admits
/// such a release on (`row_file::admission_for`), or the command that would take one. `None` for a
/// verified release, or with no version or binary to judge.
fn newer_release_note(
    h: Harness,
    version: Option<&str>,
    binary: Option<&Path>,
    state: Option<&Path>,
) -> Option<String> {
    use marion_harness::row_file::{Admission, admission_for};
    let version = version?;
    let newest = last_verified(h)?;
    if !marion_harness::cmp_versions(version, newest).is_gt() {
        return None;
    }
    let admission = match (state, binary) {
        (Some(state), Some(binary)) => admission_for(state, h.as_str(), version, binary),
        _ => Admission::NeverRun,
    };
    Some(format!(
        "conformance: {version} is newer than the last verified ({newest}); {}",
        admission.describe(h.as_str(), version)
    ))
}

/// **What doctor says of a row loaded from a file**, read fresh: the file and whose it is, the digest
/// it was built from and whether the file still has it (and, for a repository's, whether it is still
/// trusted), each strategy the row declares none of, and the row's last conformance result on
/// `version` — the evidence a row marion does not ship has in place of the version gate's pins.
fn row_file_notes(
    h: Harness,
    source: &marion_harness::row_file::Source,
    spec: &marion_harness::spec::HarnessSpec,
    version: Option<&str>,
    state: Option<&Path>,
) -> Vec<String> {
    use marion_harness::row_file::{self, Layer};
    let path = source.path.display();
    let short = &source.sha256[..12];
    let whose = match source.layer {
        Layer::User => "yours",
        Layer::Repo => "the repository's, trusted by its digest",
    };
    let mut notes = vec![format!("row: from {path} ({whose}), sha256 {short}")];
    match std::fs::read(&source.path) {
        Ok(now) if marion_harness::sha256_hex(&now) == source.sha256 => {
            if source.layer == Layer::Repo
                && let Err(e) =
                    crate::trust::require_row(&source.path, &String::from_utf8_lossy(&now))
            {
                notes.push(format!("row: WARNING — {e}"));
            }
        }
        Ok(_) => notes.push(format!(
            "row: WARNING — {path} has changed since this process loaded it; `marion harness \
             check {path}` checks the new text, and the next marion process loads it"
        )),
        Err(e) => notes.push(format!("row: WARNING — {path}: {e}")),
    }
    for (strategy, note) in row_file::declared_none(spec) {
        notes.push(format!("declared none: {strategy}: {note}"));
    }
    let name = h.as_str();
    let run = format!("scripts/conformance.sh --harness {name}");
    let Some(version) = version else {
        notes.push(format!(
            "conformance: no version read, so no result can be matched to it; {run}"
        ));
        return notes;
    };
    let record = state.map(|s| row_file::admission_path(s, name, version));
    let read = record
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    notes.push(match read {
        None => {
            format!("conformance: never run against {version}; {run} (a launch never waits on it)")
        }
        Some(r) => {
            let stale = r["sha256"].as_str() != Some(source.sha256.as_str());
            let edited = if stale {
                ", against an earlier text of the row"
            } else {
                ""
            };
            if r["admitted"] == serde_json::Value::Bool(true) {
                format!("conformance: admitted on {version}{edited}")
            } else {
                let why: Vec<&str> = r["why"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|w| w.as_str()).collect())
                    .unwrap_or_default();
                format!(
                    "conformance: NOT admitted on {version}{edited}: {}",
                    why.join("; ")
                )
            }
        }
    });
    notes
}

/// **How a cancel ends this row's running turn**, per shape: the verb's kind and its grace — a
/// `none` is a cancel that kills at once, which is what an operator needs to know before pressing
/// `x` on a node mid-write.
fn abort_note(row: &marion_harness::spec::HarnessSpec) -> String {
    use marion_harness::spec::AbortVerb;
    let one = |verb: AbortVerb| match verb {
        AbortVerb::None { .. } => "none (killed at once)".to_string(),
        v => format!("{} ({} ms grace)", v.kind(), v.grace_ms()),
    };
    format!(
        "abort: headless {}, interactive {}",
        one(row.abort.headless),
        one(row.abort.interactive)
    )
}

/// What an ACP refinement row states for its operator beyond its note: that its usage is not
/// reported (and so a budget on it is refused), and the risks marion leaves to them.
fn agent_notes(agent: &acp::Agent) -> Vec<String> {
    agent
        .unreported_usage
        .map(|why| format!("usage: none over ACP — {why}; a budget on it is refused"))
        .into_iter()
        .chain(
            agent
                .residuals
                .iter()
                .map(|r| format!("residual risk: {r}")),
        )
        .collect()
}

/// The requests the row's usage figure leaves out (`UsageRule::uncounted`), for an operator
/// setting a budget on it: a budget prices that figure alone. `None` where it counts them all.
fn usage_note(row: &marion_harness::spec::HarnessSpec) -> Option<String> {
    let rule = row.stream?.usage.as_ref()?;
    rule.uncounted.map(|n| format!("usage leaves out: {n}"))
}

/// **The row's approval grant, as doctor reports it** — one line per row, whatever the shape.
///
/// Where marion compiles the grant into the launch the line says so and names it. Where only the
/// operator can grant it ([`Approval::OperatorAllowlist`]) the line is a read of the operator's
/// own settings under `home` — never a write: marion does not edit an operator's profile, so a
/// missing grant is reported with the exact line to add. A file that is absent, or holds no such
/// entry, is `MISSING`; one doctor cannot read or parse, or no `HOME` at all, is "cannot tell",
/// because guessing either way would be a finding about a file nobody read.
fn approval_note(row: &str, approval: Approval, home: Option<&Path>) -> String {
    let kind = approval.kind();
    match approval {
        Approval::AllowedToolsArg { flag, .. } => {
            format!("approval: {kind} — marion lists its tools on `{flag}` at every launch")
        }
        Approval::DeclarationKey { key, .. } => {
            format!("approval: {kind} — marion's own server declaration carries `{key}`")
        }
        Approval::CliFlag { flag, scope, .. } => {
            format!("approval: {kind} — marion passes `{flag}`, which approves {scope}")
        }
        Approval::EnvVar {
            key, value, scope, ..
        } => format!("approval: {kind} — marion sets `{key}={value}`, which approves {scope}"),
        Approval::SessionMode { category, .. } => format!(
            "approval: {kind} — marion's client answers the protocol's permission requests; an \
             agent type's `approval_mode` sets the session's `{category}` select"
        ),
        Approval::ApproveAll { .. } => format!(
            "approval: {kind} — WARNING: {row} runs every tool without asking (approval: \
             approve-all); only its sandbox/containment bounds it"
        ),
        Approval::OperatorAllowlist {
            file,
            pointer,
            rule,
            ..
        } => operator_grant(kind, home, file, pointer, rule),
    }
}

/// [`Approval::OperatorAllowlist`]'s line: whether `rule` is in the array at `pointer` of
/// `<home>/<file>`, read and never written.
fn operator_grant(
    kind: &str,
    home: Option<&Path>,
    file: &str,
    pointer: &str,
    rule: &str,
) -> String {
    let (parent, leaf) = pointer.rsplit_once('/').unwrap_or(("", pointer));
    let key = parent.trim_start_matches('/');
    let line = format!(r#""{key}": {{"{leaf}": ["{rule}"]}}"#);
    let missing = || {
        format!(
            "approval: {kind} — MISSING: headless runs are denied marion's tools until the \
             operator adds {line} to ~/{file} (marion never edits it)"
        )
    };
    let Some(home) = home else {
        return format!("approval: {kind} — cannot tell: no HOME to find ~/{file} under");
    };
    let path = home.join(file);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return missing(),
        Err(e) => return format!("approval: {kind} — cannot tell: {}: {e}", path.display()),
    };
    let doc: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            return format!(
                "approval: {kind} — cannot tell: {} is not JSON: {e}",
                path.display()
            );
        }
    };
    let granted = doc
        .pointer(pointer)
        .and_then(serde_json::Value::as_array)
        .is_some_and(|rules| rules.iter().any(|r| r.as_str() == Some(rule)));
    if granted {
        format!("approval: {kind} — granted: `{rule}` is in ~/{file}")
    } else {
        missing()
    }
}

/// The one row a harness gets when no adapter could be bound to it at all.
fn adapter_refused_row(
    h: Harness,
    opts: &Options,
    e: &impl std::fmt::Display,
    started: Instant,
) -> Row {
    Row {
        report: HarnessReport {
            harness: h,
            harness_version: None,
            adapter_check: matches!(opts.mode, ProbeMode::Adapter).then_some(false),
            notes: vec![format!("adapter: {e}")],
            elapsed: Millis(started.elapsed()),
        },
        role: SurfaceRole::Node,
        surfaces: ExecutionSurfaces::opaque(),
        capabilities: Capabilities::NONE,
    }
}

/// The binary the adapter would actually launch, read off a compiled `Invocation` rather than from
/// a table of names here. A second list of program names is a second thing to keep true.
fn locate_binary(
    adapter: &dyn HarnessAdapter,
    opts: &Options,
    agent: Option<&acp::Binding>,
    notes: &mut Vec<String>,
) -> Option<PathBuf> {
    if opts.model.is_none() {
        notes.push(format!(
            "model: none given; the steps that launch nothing use the placeholder \
             `{PLACEHOLDER_MODEL}`"
        ));
    }
    let program = probe_spec(opts.model.clone(), McpDeclaration::None, agent)
        .map(|spec| child_shaped(adapter, spec))
        .and_then(|spec| adapter.compile(&spec, &probe_ctx()).ok())
        .map(|inv| inv.program);
    let found = |p: &str| match &opts.path {
        Some(path) => which_in(p, path),
        None => which(p),
    };
    match &program {
        Some(p) => match found(p) {
            Some(path) => {
                notes.push(format!("binary: {} ({})", p, path.display()));
                Some(path)
            }
            None => {
                notes.push(format!("binary: `{p}` not found on $PATH"));
                None
            }
        },
        None => {
            notes.push("binary: unknown; the adapter refused to build a launch command".into());
            None
        }
    }
}

/// The row's version, and for ACP the handshake it came from.
struct Identity {
    handshake: Option<AgentHandshake>,
    version: Option<String>,
}

/// Read the row's [`Identity`] off the resolved binary.
///
/// **For ACP the handshake *is* the version read**, and there is no second source for it. §3.3
/// keys `(harness, harness_version, surfaces)`, and this is the row where the middle component
/// arrives from the agent rather than from a table: `opencode --version` answers `1.17.3` about
/// a *binary*, while `initialize` answers `OpenCode 1.17.3` about the **agent behind the
/// protocol**, which is what the capability column is keyed on. Running both would put two
/// versions on one row with nothing saying which the capabilities came from.
fn identify(
    adapter: &dyn HarnessAdapter,
    opts: &Options,
    agent: Option<&acp::Binding>,
    resolved: Option<&Path>,
    notes: &mut Vec<String>,
) -> Identity {
    // No binary resolved (absent, or held) is no launch to compile: compiling one anyway would
    // report the hold a second time as a failed `initialize`.
    let handshake = match (agent, resolved) {
        (Some(_), Some(p)) => probe_spec(opts.model.clone(), McpDeclaration::None, agent)
            .map(|spec| child_shaped(adapter, spec))
            .and_then(|spec| match probe_launch(adapter, spec) {
                Ok(launch) => Some(launch),
                Err(e) => {
                    notes.push(format!("initialize: FAILED — {e}"));
                    None
                }
            })
            .and_then(|(inv, tmp)| acp_handshake(p, &inv, tmp, agent, notes)),
        _ => None,
    };
    let version = match agent {
        Some(_) => handshake.as_ref().map(AgentHandshake::key),
        None => resolved.and_then(|p| read_version(p, adapter.harness(), notes)),
    };
    Identity { handshake, version }
}

/// One row: the binary's shared facts at one surface key.
fn surface_row(
    h: Harness,
    (role, s): (SurfaceRole, ExecutionSurfaces),
    agent_probed: bool,
    identity: &Identity,
    adapter_check: Option<bool>,
    mut notes: Vec<String>,
    elapsed: Millis,
) -> Row {
    let version = identity.version.as_deref();
    let handshake = identity.handshake.as_ref();
    notes.push(format!(
        "surfaces ({}): control={:?} display={:?} observations={:?}",
        role.as_str(),
        s.control,
        s.display,
        s.observations
    ));
    // §3.3's two stages. For four harnesses stage one is the whole answer; for ACP the
    // static set is *refined* by the handshake, which is the only reason two agents behind
    // one adapter can publish different rows. A handshake that did not happen refines
    // nothing and narrows nothing — the row then publishes the protocol's own unnarrowed
    // set, which the note below says in as many words.
    let stage_one = capabilities_at(h, version, &s);
    let capabilities = match handshake {
        Some(hs) => hs.refine(stage_one),
        None => stage_one,
    };
    capability_notes(agent_probed, handshake, &capabilities, &mut notes);
    if role == SurfaceRole::Pane && adapter_check.is_some() {
        notes.push(
            "adapter check: NOT RUN on this surface; the check ran against the node launch, and \
             the pane launch uses different argv"
                .into(),
        );
    }
    Row {
        report: HarnessReport {
            harness: h,
            harness_version: version.map(str::to_string),
            // §8's micro-contract exercises the invocation the *node* row names, so only
            // that row carries its verdict. Copying it onto the pane row would report a
            // check as having run against argv it never saw — `compile_pane` produces
            // different argv, and on claude-code a different control plane entirely.
            adapter_check: match role {
                SurfaceRole::Node => adapter_check,
                SurfaceRole::Pane => None,
            },
            notes,
            elapsed,
        },
        role,
        surfaces: s,
        capabilities,
    }
}

/// The three capability lines every row carries: how the set was refined (ACP only), what is
/// published, and what is not — with the meaning of a `false` said in as many words.
fn capability_notes(
    agent_probed: bool,
    handshake: Option<&AgentHandshake>,
    capabilities: &Capabilities,
    notes: &mut Vec<String>,
) {
    if agent_probed {
        notes.push(match handshake {
            Some(hs) => format!(
                "capabilities: refined by this agent's own `initialize`: loadSession={}, sessionCapabilities={:?}",
                hs.load_session, hs.session_capabilities
            ),
            None => "capabilities: NOT refined — the agent did not answer `initialize`, so this is the protocol's default set"
                .to_string(),
        });
    }
    notes.push(format!(
        "capabilities on these surfaces: {}",
        match capabilities.granted().as_slice() {
            [] => "none".to_string(),
            g => g.join(", "),
        }
    ));
    let unmeasured: Vec<&str> = Capabilities::FIELDS
        .iter()
        .copied()
        .filter(|f| !capabilities.granted().contains(f))
        .collect();
    notes.push(format!(
        "not measured on this surface: {} (unmeasured, not known to be missing)",
        unmeasured.join(", ")
    ));
}

/// §8's micro-contract. Returns whether every step that **ran** passed; each step that did not run
/// says so in `notes` and does not decide the boolean either way.
fn micro_contract(
    adapter: &dyn HarnessAdapter,
    program: Option<&Path>,
    opts: &Options,
    agent: Option<&acp::Binding>,
    notes: &mut Vec<String>,
) -> bool {
    let mut ok = true;

    // §8 requires it and this probe cannot do it. Named on every report, in the same place a
    // failure would be named, so it can never read as "checked and fine".
    notes.push(
        "keystroke-injection submit: NOT RUN — this check needs a real terminal and doctor runs \
         the harness on a pipe, so it is not checked here"
            .into(),
    );

    let Some(program) = program else {
        notes.push(
            "micro-contract: NOT RUN — no binary to run it against (see `binary:` above)".into(),
        );
        return false;
    };

    // A held row launches nothing, by any route: the contract is refused in the row's words.
    if let Some(why) = probe_spec(opts.model.clone(), McpDeclaration::Marion, agent)
        .and_then(|spec| adapter.held(&child_shaped(adapter, spec)))
    {
        notes.push(format!("micro-contract: REFUSED — {why}"));
        return false;
    }

    match declaration_step(adapter, opts, agent, notes) {
        Declaration::NotRun => {}
        Declaration::Checked(passed) => ok &= passed,
        Declaration::Refused => return false,
    }

    let live = match agent {
        Some(a) => acp_live_turn_step(adapter, a, program, opts, agent, notes),
        None => argv_live_turn_step(adapter, program, opts, notes),
    };
    if let Some(passed) = live {
        ok &= passed;
    }
    ok
}

/// What the declaration step decided, and whether the micro-contract continues past it.
enum Declaration {
    /// No spec could be built; nothing was decided either way.
    NotRun,
    /// The route was verified, and this is whether it held; the live turn follows.
    Checked(bool),
    /// The adapter refused to declare marion's bridge to this agent; the live turn does not run.
    Refused,
}

/// Step: the declaration route the adapter promises is actually taken. No process, no model call,
/// and it catches §6.1 step 8's failure class — an adapter that forgets its declaration and
/// launches a node with no bridge at all.
fn declaration_step(
    adapter: &dyn HarnessAdapter,
    opts: &Options,
    agent: Option<&acp::Binding>,
    notes: &mut Vec<String>,
) -> Declaration {
    let Some(spec) = probe_spec(opts.model.clone(), McpDeclaration::Marion, agent)
        .map(|spec| child_shaped(adapter, spec))
    else {
        notes.push("declaration: NOT RUN — no spec could be built".into());
        return Declaration::NotRun;
    };
    let ctx = probe_ctx();
    let compiled = adapter
        .launch_documents(&spec, &ctx)
        .and_then(|files| Ok((files, adapter.compile(&spec, &ctx)?)));
    let (files, inv) = match compiled {
        Ok(v) => v,
        Err(e) => {
            notes.push(format!("declaration: FAILED — compile: {e}"));
            return Declaration::Checked(false);
        }
    };
    let written: Vec<PathBuf> = files.into_iter().map(|(p, _)| p).collect();
    // **Reported under its own name, not folded into the route check.** An adapter that *refuses*
    // to declare marion's bridge to this agent has said something specific — today, that it has
    // never measured what the agent calls a tool — and collapsing that into "the route was not
    // taken" would print a fact about the agent as a fact about marion's plumbing. §8: the probe
    // says *why*.
    let session = match adapter.session_declaration(&spec, &ctx) {
        Ok(v) => v,
        Err(e) => {
            notes.push(format!(
                "declaration: REFUSED — this adapter will not offer marion's tools to this agent: \
                 {e}"
            ));
            return Declaration::Refused;
        }
    };
    match adapter
        .mcp_route(&spec)
        .verify(&written, &inv, session.as_ref())
    {
        Ok(_) => {
            notes.push(format!(
                "declaration: ok — the launch command carries marion's MCP server ({:?})",
                adapter.mcp_route(&spec)
            ));
            Declaration::Checked(true)
        }
        Err(route) => {
            notes.push(format!(
                "declaration: FAILED — the launch command is missing marion's MCP server ({route}), \
                 so a node started this way would have no marion tools"
            ));
            Declaration::Checked(false)
        }
    }
}

/// Step: the live turn, over a real ACP session. Returns `None` when the step could not run and
/// so decides nothing; `Some` is whether every part of the turn passed.
///
/// **ACP is the one typed plane a probe can drive**, and the reason is that its post-launch
/// protocol is a published one rather than marion's own: `initialize`, `session/new`,
/// `session/prompt` are the agent's contract, so driving them here tests the agent and not
/// marion's idea of a handshake. That is exactly the objection that keeps claude-code's
/// `stream-json` turn out of this probe, and it does not apply.
fn acp_live_turn_step(
    adapter: &dyn HarnessAdapter,
    a: &acp::Binding,
    program: &Path,
    opts: &Options,
    agent: Option<&acp::Binding>,
    notes: &mut Vec<String>,
) -> Option<bool> {
    let Some(spec) = probe_spec(opts.model.clone(), McpDeclaration::None, agent)
        .map(|spec| child_shaped(adapter, spec))
    else {
        notes.push("live turn: NOT RUN — no spec could be built".into());
        return None;
    };
    let (inv, tmp) = match probe_launch(adapter, spec) {
        Ok(l) => l,
        Err(e) => {
            notes.push(format!("live turn: FAILED — {e}"));
            return Some(false);
        }
    };
    Some(record_turn(
        acp_live_turn(a, program, &inv, tmp, notes),
        notes,
    ))
}

/// Step: the live turn, where the prompt rides argv. Returns `None` when the step could not run
/// and so decides nothing; `Some` is whether every part of the turn passed.
///
/// Only where the prompt rides argv — see this module's header for why a typed plane's
/// post-launch prompt frame is `duplex`'s protocol and not a probe's.
fn argv_live_turn_step(
    adapter: &dyn HarnessAdapter,
    program: &Path,
    opts: &Options,
    notes: &mut Vec<String>,
) -> Option<bool> {
    if adapter.surfaces().has_typed_control_plane() {
        notes.push(format!(
            "live turn: NOT RUN — {} takes its prompt over a protocol after startup, not on the \
             command line, and doctor does not drive that protocol",
            adapter.harness()
        ));
        return None;
    }
    let Some(spec) = probe_spec_with_prompt(opts.model.clone()) else {
        notes.push(
            "live turn: NOT RUN — this harness needs an explicit model and marion will not pick \
             one for you. Pass --model to run it."
                .into(),
        );
        return None;
    };
    let (inv, tmp) = match probe_launch(adapter, spec) {
        Ok(l) => l,
        Err(e) => {
            notes.push(format!("live turn: FAILED — {e}"));
            return Some(false);
        }
    };
    Some(record_turn(
        live_turn(adapter, program, &inv, tmp, notes),
        notes,
    ))
}

/// Write a turn's findings into `notes` in §8's order and answer whether every one of them passed.
/// The shape line is absent when the child never started, and then decides nothing.
fn record_turn(turn: TurnOutcome, notes: &mut Vec<String>) -> bool {
    let mut ok = turn.spawned;
    notes.push(turn.spawn_line);
    if let Some(line) = turn.auth_line {
        ok = false;
        notes.push(format!("authentication: FAILED — {line}"));
    }
    if let Some(l) = turn.shape_line {
        ok &= turn.shape_ok;
        notes.push(l);
    }
    notes.extend(turn.trailing);
    ok &= turn.no_leak;
    notes.push(turn.leak_line);
    ok
}

struct TurnOutcome {
    spawned: bool,
    spawn_line: String,
    /// The harness's own stderr line saying it could not authenticate, when it printed one. The
    /// cause of everything after it, so [`record_turn`] reports it ahead of the shape finding.
    auth_line: Option<String>,
    shape_ok: bool,
    shape_line: Option<String>,
    trailing: Vec<String>,
    no_leak: bool,
    leak_line: String,
}

/// spawn → prompt → response shape → interrupt → clean termination → leak check, in §8's order and
/// with §8's caveat: the interrupt is *conditional on the child still being there*, because a
/// clean run usually is not.
fn live_turn(
    adapter: &dyn HarnessAdapter,
    program: &Path,
    inv: &Invocation,
    tmp: NodeTmp,
    notes: &mut Vec<String>,
) -> TurnOutcome {
    notes.push(format!(
        "live turn: {} {}",
        program.display(),
        inv.args.join(" ")
    ));
    // `tmp` is held to the end of the function, past `terminate` and the leak check.
    let mut cmd = Command::new(program);
    cmd.args(&inv.args)
        .current_dir(&inv.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &inv.env {
        cmd.env(k, v);
    }
    for k in inv
        .env_remove
        .iter()
        .map(Into::into)
        .chain(inv.inherited_removals())
    {
        cmd.env_remove::<std::ffi::OsString>(k);
    }
    cmd.env(marion_harness::TMPDIR_ENV, tmp.path());
    // A session of its own, so everything the probe starts is ended with it (`kill::end_node`, in
    // `terminate` or the leak check) before `tmp` goes.
    crate::kill::lead_own_session(&mut cmd);
    let mut child = match crate::spawn_receive_gate::SPAWN_RECEIVE_GATE.spawn(&mut cmd) {
        Ok(c) => c,
        Err(e) => return not_spawned(&e),
    };
    let pid = child.id() as i32;
    // Drained from the start: a pipe nobody reads blocks the child once it fills, and stderr is
    // where a harness that could not authenticate puts its whole diagnosis.
    let stderr = drain(child.stderr.take());

    let (out, timed_out) = read_bounded(&mut child, TURN_BUDGET);
    let mut trailing = Vec::new();
    let interrupted = interrupt_if_alive(&mut child, pid, timed_out, &mut trailing);
    let (exit, left_behind) = terminate(&mut child, interrupted, &mut trailing);
    let (no_leak, leak_line) = leak_check(&mut child, pid, exit.is_some(), left_behind);
    // The child is gone by now; a descendant still holding the pipe is not waited on past the bound.
    let stderr = stderr.recv_timeout(STDERR_GRACE).unwrap_or_default();

    let shape = shape_finding(adapter, &out, exit, interrupted, timed_out);
    TurnOutcome {
        spawned: true,
        spawn_line: format!("spawn: ok — pid {pid}"),
        auth_line: marion_harness::auth_failure_line(&stderr),
        shape_ok: shape.0,
        shape_line: Some(shape.1),
        trailing,
        no_leak,
        leak_line,
    }
}

/// The turn that never began. Nothing was started, so nothing can have leaked: reporting a leak
/// here would be a second failure invented from the first.
fn not_spawned(e: &std::io::Error) -> TurnOutcome {
    TurnOutcome {
        spawned: false,
        spawn_line: format!("spawn: FAILED — {e}"),
        auth_line: None,
        shape_ok: false,
        shape_line: None,
        trailing: vec![],
        no_leak: true,
        leak_line: "leak check: nothing was started".into(),
    }
}

/// §8: "kill *if it is still alive*, since a clean termination means it usually is not — the step
/// is a leak check, not a sequenced expectation". Answers whether SIGINT was sent.
fn interrupt_if_alive(
    child: &mut std::process::Child,
    pid: i32,
    timed_out: bool,
    trailing: &mut Vec<String>,
) -> bool {
    match child.try_wait() {
        Ok(Some(_)) => {
            trailing.push(
                "interrupt: not needed — the run terminated on its own before the budget".into(),
            );
            false
        }
        _ => {
            unsafe { kill(pid, SIGINT) };
            trailing.push(format!(
                "interrupt: SIGINT sent{}",
                if timed_out {
                    " after the turn budget elapsed"
                } else {
                    ""
                }
            ));
            true
        }
    }
}

/// Wait out [`INTERRUPT_GRACE`] and say how the child ended, or that it did not; and how many
/// processes it left in its session that the sweep had to kill.
fn terminate(
    child: &mut std::process::Child,
    interrupted: bool,
    trailing: &mut Vec<String>,
) -> (Option<std::process::ExitStatus>, usize) {
    // Waited on unreaped, then the session swept and the child reaped: a node's own end.
    let ended = crate::wake::wait_exit(child, INTERRUPT_GRACE)
        .then(|| crate::kill::end_node_counting(child).ok())
        .flatten();
    let (exit, left_behind) = match ended {
        Some((status, left_behind)) => (Some(status), left_behind),
        None => (None, 0),
    };
    match &exit {
        Some(s) => trailing.push(format!(
            "termination: exit {}{}",
            s.code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signalled".into()),
            if interrupted {
                " after SIGINT"
            } else {
                " clean"
            }
        )),
        None => trailing.push(format!(
            "termination: FAILED — still running {INTERRUPT_GRACE:?} after SIGINT"
        )),
    }
    (exit, left_behind)
}

/// The leak check, and it is unconditional: an ACP-style long-lived stdio agent that ignores
/// SIGINT is exactly the shape this exists to catch, and a probe that leaves one behind has done
/// more harm than the check was worth.
///
/// A probe that exited but left processes in its session had them ended by the sweep
/// ([`terminate`]), so nothing leaked; the line says how many, rather than that there were none.
fn leak_check(
    child: &mut std::process::Child,
    pid: i32,
    exited: bool,
    left_behind: usize,
) -> (bool, String) {
    if exited {
        (true, exited_leak_line(left_behind))
    } else {
        unsafe { kill(pid, SIGKILL) };
        let _ = crate::kill::end_node(child);
        (false, leak_failed(pid))
    }
}

/// The leak check's failure line, shared by the argv and ACP probes.
/// The leak line for a probe that exited, `left_behind` processes ended after it.
fn exited_leak_line(left_behind: usize) -> String {
    match left_behind {
        0 => "leak check: no process outlived the probe".into(),
        n => format!("leak check: the probe left {n} process(es) behind; marion ended them"),
    }
}

fn leak_failed(pid: i32) -> String {
    format!("leak check: FAILED — pid {pid} ignored SIGINT and had to be killed with SIGKILL")
}

/// The response-shape failure for output with no JSON frame in it, shared by the argv and ACP
/// probes. This is the format drift the check exists to catch.
fn no_json_frame(bytes: usize) -> String {
    format!(
        "response shape: FAILED — {bytes} bytes of stdout and no JSON frame in it. The harness's \
         output format has probably changed."
    )
}

/// §8's *"assert response shape"*, through the adapter's **own** reader.
///
/// Not a substring match on the model's words: §8's L5 rule is *"structural assertions only, never
/// on text"*, and the thing under test is whether `parse_stream` — the function the supervisor uses
/// to read every child of this harness — can still read what this binary emits. A stream that
/// parses to a shaped outcome passes; one that yields nothing at all is the format drift §8 names
/// as the whole reason this mode exists.
fn shape_finding(
    adapter: &dyn HarnessAdapter,
    stdout: &str,
    exit: Option<std::process::ExitStatus>,
    interrupted: bool,
    timed_out: bool,
) -> (bool, String) {
    if stdout.trim().is_empty() {
        return (
            false,
            "response shape: FAILED — the binary wrote nothing to stdout".into(),
        );
    }
    let frames = marion_harness::json_frames(stdout).len();
    if frames == 0 {
        return (false, no_json_frame(stdout.len()));
    }
    // Through the adapter's own reader, which is the function the supervisor uses to read every
    // child of this harness. A stream this cannot read is one whose contract has drifted, however
    // well-formed its JSON is.
    let outcome = adapter.parse_stream(
        stdout,
        marion_harness::ChildExit {
            code: exit.and_then(|s| s.code()),
            signal: None,
            timed_out,
        },
    );
    let read_something = outcome.narrative.is_some()
        || outcome.failure.is_some()
        || !outcome.file_change_paths.is_empty()
        || !outcome.result_commits.is_empty();
    if !read_something && !interrupted {
        return (
            false,
            format!(
                "response shape: FAILED — {frames} JSON frames, and \
                 `{}`'s own `parse_stream` found neither a narrative nor a failure in them",
                adapter.harness()
            ),
        );
    }
    (
        true,
        format!(
            "response shape: ok — {frames} JSON frames, read by {}'s own `parse_stream`{}",
            adapter.harness(),
            match &outcome.failure {
                Some(f) => format!(" (the harness reported a failure: {f})"),
                None => String::new(),
            }
        ),
    )
}

/// A spawned ACP agent on the shared JSON-RPC driver ([`crate::rpc::Driver`]): its stdout read
/// line by line, its stderr drained, a response matched on its id.
///
/// **Every exit from this struct kills the child.** An ACP agent is a long-lived stdio server that
/// never closes stdout on its own — it is precisely the shape §8's leak check names — so a probe
/// that returned early on a parse error would leave one running for the life of the machine. The
/// driver's `Drop` is what makes that true on the error paths as well as the happy one; `finish`
/// is the happy one, and reports what the kill took.
struct AcpChild {
    driver: crate::rpc::Driver<'static, ProbeClient>,
    /// What the driver's shutdown left: the agent's stderr, and whether SIGINT alone ended it.
    /// Taken once, by whichever of [`Self::silence`] and [`Self::finish`] needs it first.
    ended: Option<(String, bool)>,
    /// The probe's own `TMPDIR`, removed after the driver (fields drop in order), whose end takes
    /// the agent's whole session with it ([`crate::kill::end_node`]): an ACP agent's descendant
    /// (an npx/tsx cache writer) never writes into the dir after its removal.
    _tmp: NodeTmp,
}

/// The probe's ACP client, which serves nothing: §8's probe is a contract test of the agent, and a
/// `session/new` with no MCP servers asks it for no tool. What it asks anyway is **answered, not
/// dropped** — a permission with ACP's own "no option taken" outcome, anything else with a JSON-RPC
/// `-32601` — so the turn reports rather than stalls until its budget.
struct ProbeClient;

impl crate::rpc::Peer for ProbeClient {
    fn answer(&mut self, request: &serde_json::Value) -> serde_json::Value {
        let id = request
            .get("id")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        match request.get("method").and_then(serde_json::Value::as_str) {
            Some("session/request_permission") => serde_json::json!({
                "jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}
            }),
            method => serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!(
                        "marion doctor's probe client serves no {}",
                        method.unwrap_or("method")
                    ),
                },
            }),
        }
    }
}

/// **A launched probe's invocation, compiled inside its own directory**: a fresh [`probe_tmp`]
/// that becomes the process's `TMPDIR`, and inside it the agent dir the spec names as its config
/// dir, created — as a real node's agent dir exists before its launch. A row whose environment
/// points under that dir (opencode's `OPENCODE_DB`) otherwise meets a directory that was never
/// made: measured 2026-09-30, `opencode acp` on 1.18.33 exited `unable to open database file`
/// before answering `initialize`, on a fresh HOME and in the canary alike. The launch's own
/// documents are written there too, as a spawn writes them: a row's switch can live in one
/// (Hermes' borrowed-login guard), and a probe that ran without it would run a launch no node
/// ever does. Both go when the returned [`NodeTmp`] drops, after the probe's process.
fn probe_launch(
    adapter: &dyn HarnessAdapter,
    mut spec: LaunchSpec,
) -> Result<(Invocation, NodeTmp), String> {
    let tmp = probe_tmp().map_err(|e| format!("no private temp dir for the probe: {e}"))?;
    let agent = tmp.path().join("agent");
    std::fs::create_dir_all(&agent)
        .map_err(|e| format!("could not create the probe's agent dir: {e}"))?;
    // **Its own empty working directory, never the system temp dir**: a harness reads its
    // project's config off its cwd (`.mcp.json`, `.codex/`, `opencode.json`, `AGENTS.md`), and on
    // Linux `temp_dir()` is `/tmp`, where any local user can leave one for the probe to run.
    let work = tmp.path().join("work");
    std::fs::create_dir(&work)
        .map_err(|e| format!("could not create the probe's working dir: {e}"))?;
    spec.config_dir = agent;
    spec.cwd = work.clone();
    // Compiled against the installed release, and held to its gate, as a node's launch is.
    spec.extra.release = crate::run::launch_release(adapter);
    marion_harness::adapter::launchable_at(adapter.spec(), &spec.extra.release)
        .map_err(|e| e.to_string())?;
    let ctx = SpawnCtx {
        repo: work,
        ..probe_ctx()
    };
    let inv = adapter
        .compile(&spec, &ctx)
        .map_err(|e| format!("compile: {e}"))?;
    let documents = adapter
        .launch_documents(&spec, &ctx)
        .map_err(|e| format!("compile: {e}"))?;
    crate::run::write_config_documents(&spec.config_dir, documents)
        .map_err(|e| format!("could not write the probe's launch documents: {e}"))?;
    Ok((inv, tmp))
}

/// The prefix of every probe's private temp dir; the rest is `<doctor pid>-<n>` ([`probe_tmp`]).
const PROBE_TMP_PREFIX: &str = "marion-doctor-tmp-";

/// **Remove the probe temp dirs under `root` whose doctor is gone**: named for a pid that no longer
/// runs, so no probe of it can still be using one. Before a probe's session was ended with it
/// ([`crate::kill::end_node`]), an agent's descendant could recreate a dir after its removal, and
/// those stayed behind. A dir of this process, or of a doctor still running, is left alone; a pid
/// now worn by an unrelated process keeps its dir, which errs toward leaving one. Answers how many
/// were removed.
fn sweep_stale_probe_dirs(root: &Path) -> usize {
    let own = std::process::id();
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix(PROBE_TMP_PREFIX))
            .and_then(|rest| rest.split('-').next())
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        let gone = pid != own
            && i32::try_from(pid)
                .is_ok_and(|p| crate::procid::run_state(p) == crate::procid::RunState::Gone);
        // Only a real directory this user owns: under `/tmp` a name of the prefix can be anyone's.
        let ours = std::fs::symlink_metadata(e.path()).is_ok_and(|md| {
            use std::os::unix::fs::MetadataExt;
            md.is_dir() && md.uid() == crate::socket::own_uid()
        });
        if gone && ours && std::fs::remove_dir_all(e.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// A fresh private temp dir for one probe's process, for [`crate::node_tmp`]'s reason: a probe of
/// a Bun-built harness unpacks its native libraries into `$TMPDIR` exactly as a node does. Unique
/// per probe, since one `doctor` run may probe several harnesses.
fn probe_tmp() -> std::io::Result<NodeTmp> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    NodeTmp::fresh_at(
        std::env::temp_dir().join(format!("{PROBE_TMP_PREFIX}{}-{n}", std::process::id())),
    )
}

impl AcpChild {
    fn spawn(program: &Path, inv: &Invocation, tmp: NodeTmp) -> std::io::Result<Self> {
        // The binary doctor resolved, not the row's bare name looked up again on `$PATH`.
        let program = program.to_str().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} is not a UTF-8 path", program.display()),
            )
        })?;
        let inv = Invocation {
            program: program.to_string(),
            ..inv.clone()
        };
        let driver = crate::rpc::Driver::spawn(&inv, tmp.path(), None, ProbeClient)?;
        Ok(Self {
            driver,
            ended: None,
            _tmp: tmp,
        })
    }

    fn pid(&self) -> i32 {
        self.driver.pid
    }

    fn send(&mut self, frame: &serde_json::Value) -> bool {
        self.driver.write(frame).is_ok()
    }

    /// The response frame carrying `id`, or `None` if the budget elapsed first.
    ///
    /// It matches on the **id**, not on arrival order: S21 measured `session/update` notifications
    /// interleaved with, and arriving before, the response they belong to, so "the next line" is
    /// not the answer to anything.
    ///
    /// Also `None` once the agent's stdout has closed with no such frame on it: nothing more can
    /// arrive, and [`Self::silence`] then says so in the agent's own words.
    fn response(&mut self, id: u64, budget: Duration) -> Option<String> {
        self.driver.settle(id, Instant::now() + budget)
    }

    /// Why [`Self::response`] came back empty: the agent exited first — quoting the last thing it
    /// wrote to stderr, which is where an agent that refuses to start says why — or the budget ran
    /// out on a live one.
    fn silence(&mut self, budget: Duration) -> String {
        if !self.driver.stdout_ended() {
            return format!("no answer within {budget:?}");
        }
        // The shutdown drains stderr to its end, so the last line is the agent's last word.
        let (stderr, _) = self.end();
        match stderr.lines().rev().find(|l| !l.trim().is_empty()) {
            Some(last) => format!(
                "the agent exited before answering; its stderr ends: {}",
                last.trim()
            ),
            None => "the agent exited before answering, and wrote nothing to stderr".to_string(),
        }
    }

    fn stdout(&self) -> String {
        self.driver.frames_since(0)
    }

    /// SIGINT, then SIGKILL. Returns whether the agent went away on the interrupt alone — §8's
    /// *"assert clean termination"*, which for a stdio server means it honoured the signal.
    fn finish(&mut self) -> bool {
        self.end().1
    }

    /// Shut the agent down once: stdin closed, SIGINT, its group killed after the grace. A
    /// `SIGKILL` exit is the driver's escalation, so anything else went on the interrupt.
    fn end(&mut self) -> &(String, bool) {
        self.ended.get_or_insert_with(|| {
            let (run, _) = self.driver.finish(false);
            (run.stderr, run.exit.signal != Some(crate::rpc::SIGKILL))
        })
    }
}

/// How long an ACP agent is given to answer `initialize`. It is a process start plus one frame.
const HANDSHAKE_BUDGET: Duration = Duration::from_secs(30);
/// How long an agent whose stdin refused the first write is given to be seen exiting.
const WRITE_REFUSED_GRACE: Duration = Duration::from_secs(2);
/// How long `session/new` is given. Longer than the handshake because S20 measured it reaching a
/// vendor over the network before answering — including to say no.
const SESSION_BUDGET: Duration = Duration::from_secs(60);

/// §3.3's stage two, live: spawn the agent, ask `initialize`, take its answer, kill it.
///
/// This is the ACP row's **version read** as well as its capability read, which is why it runs in
/// `--capabilities` mode too. §8 calls that mode *"what a harness advertises"*, and for an agent
/// that supplies its own identity in a handshake, advertising is what this is. It costs a process
/// start and one frame; no session, no model call.
fn acp_handshake(
    program: &Path,
    inv: &Invocation,
    tmp: NodeTmp,
    binding: Option<&acp::Binding>,
    notes: &mut Vec<String>,
) -> Option<AgentHandshake> {
    let started = Instant::now();
    let mut agent = match AcpChild::spawn(program, inv, tmp) {
        Ok(c) => c,
        Err(e) => {
            notes.push(format!("initialize: FAILED — spawn: {e}"));
            return None;
        }
    };
    if !agent.send(&acp::initialize_request(0)) {
        // A write the agent's stdin refused is, almost always, an agent that already exited — on
        // Linux it can be gone before the first byte. Its stdout closing says so within a moment,
        // and its stderr says why, exactly as for an agent that exits after the write.
        let _ = agent.response(0, WRITE_REFUSED_GRACE);
        notes.push(format!(
            "initialize: FAILED — could not write to the agent's stdin: {}",
            agent.silence(WRITE_REFUSED_GRACE)
        ));
        agent.finish();
        return None;
    }
    let frame = agent.response(0, HANDSHAKE_BUDGET);
    let Some(frame) = frame else {
        notes.push(format!(
            "initialize: FAILED — {}",
            agent.silence(HANDSHAKE_BUDGET)
        ));
        agent.finish();
        return None;
    };
    let clean = agent.finish();
    match AgentHandshake::parse_as(&frame, binding.and_then(acp::Binding::anonymous_as)) {
        Ok(h) => {
            notes.push(format!(
                "initialize: {}{} in {} ms{}",
                h.key(),
                if h.anonymous {
                    " (names no agent: read as the row it was selected by)"
                } else {
                    ""
                },
                started.elapsed().as_millis(),
                if clean {
                    ""
                } else {
                    " (and had to be SIGKILLed after SIGINT)"
                }
            ));
            if !h.auth_methods.is_empty() {
                // §6.4: marion may name these and may never choose one. S20's `gemini --acp`
                // blocker is unblocked by one of them, so a probe that dropped them would report
                // an impasse with no exit.
                notes.push(format!(
                    "auth methods offered: {}",
                    h.auth_methods.join(", ")
                ));
            }
            // Advertised, so read here rather than tabled on a refinement row: stdio is the one
            // transport ACP requires of every agent, and `mcpCapabilities` names the rest.
            notes.push(format!(
                "mcp transports advertised: stdio{}",
                h.mcp_transports
                    .iter()
                    .map(|t| format!(", {t}"))
                    .collect::<String>()
            ));
            // Who the agent says it is, against the row the command was bound to (or none).
            notes.extend(binding.and_then(|b| acp::identity_note(b, &h)));
            Some(h)
        }
        Err(e) => {
            notes.push(format!("initialize: FAILED — {e}"));
            None
        }
    }
}

/// §8's micro-contract over a real ACP session: spawn → `initialize` → `session/new` → prompt →
/// response shape → interrupt → clean termination → leak check.
///
/// The declaration is deliberately **not** marion's bridge here: `probe_spec` asks for
/// [`McpDeclaration::None`], so `session/new` carries an empty `mcpServers` and no
/// `marion-supervisor mcp` process is started. §8's mode is a contract test against the installed
/// binary, and starting marion's own bridge would put marion on both ends of the assertion. That
/// the declaration *route* is real is checked separately and without a process, by the declaration
/// step above.
fn acp_live_turn(
    agent_spec: &acp::Binding,
    program: &Path,
    inv: &Invocation,
    tmp: NodeTmp,
    notes: &mut Vec<String>,
) -> TurnOutcome {
    notes.push(format!(
        "live turn: {} {} (acp agent `{}`)",
        program.display(),
        inv.args.join(" "),
        agent_spec.selector()
    ));
    let mut agent = match AcpChild::spawn(program, inv, tmp) {
        Ok(c) => c,
        Err(e) => return not_spawned(&e),
    };
    let pid = agent.pid();
    let mut trailing = Vec::new();

    // `initialize`, then `session/new`, then the prompt. Each step reports itself and stops the
    // sequence, because a step that could not run is not a step that failed a *later* one.
    let steps = acp_turn_steps(&mut agent, agent_spec, &inv.cwd, &mut trailing);
    let (timed_out, failed) = match steps {
        Ok(timed_out) => (timed_out, None),
        Err(finding) => (false, Some(finding)),
    };

    let stdout = agent.stdout();
    let shape =
        failed.unwrap_or_else(|| acp_shape_finding(agent_spec.reading(), &stdout, timed_out));
    let clean = agent.finish();
    trailing.push(if clean {
        "termination: the agent exited on SIGINT".into()
    } else {
        format!("termination: FAILED — pid {pid} did not exit within {INTERRUPT_GRACE:?} of SIGINT")
    });
    TurnOutcome {
        spawned: true,
        spawn_line: format!("spawn: ok — pid {pid}"),
        // The ACP agent's stderr is not captured: an ACP agent reports a failed login in-protocol.
        auth_line: None,
        shape_ok: shape.0,
        shape_line: Some(shape.1),
        trailing,
        // An ACP agent is a stdio server that never exits on its own, so `finish` is the only thing
        // standing between this probe and a process that outlives the machine's next reboot.
        no_leak: clean,
        leak_line: if clean {
            "leak check: no process outlived the probe".into()
        } else {
            leak_failed(pid)
        },
    }
}

/// The three protocol steps of an ACP turn, each stopping the sequence with its own finding. `Ok`
/// is whether the prompt ran out its budget, which the shape finding needs to know.
fn acp_turn_steps(
    agent: &mut AcpChild,
    binding: &acp::Binding,
    cwd: &Path,
    trailing: &mut Vec<String>,
) -> Result<bool, (bool, String)> {
    acp_initialize_step(agent, binding, trailing)?;
    let sid = acp_session_step(agent, binding, cwd, trailing)?;
    Ok(acp_prompt_step(agent, &sid, trailing))
}

/// `initialize`: the agent answers within [`HANDSHAKE_BUDGET`] with a handshake marion can read.
fn acp_initialize_step(
    agent: &mut AcpChild,
    binding: &acp::Binding,
    trailing: &mut Vec<String>,
) -> Result<(), (bool, String)> {
    agent.send(&acp::initialize_request(0));
    let handshake = agent
        .response(0, HANDSHAKE_BUDGET)
        .map(|f| AgentHandshake::parse_as(&f, binding.anonymous_as()));
    match &handshake {
        Some(Ok(h)) => {
            trailing.push(format!("initialize: ok — {}", h.key()));
            Ok(())
        }
        Some(Err(e)) => Err((false, format!("initialize: FAILED — {e}"))),
        None => Err((
            false,
            format!("initialize: FAILED — {}", agent.silence(HANDSHAKE_BUDGET)),
        )),
    }
}

/// `session/new`: the agent opens a session within [`SESSION_BUDGET`] and names it.
fn acp_session_step(
    agent: &mut AcpChild,
    binding: &acp::Binding,
    cwd: &Path,
    trailing: &mut Vec<String>,
) -> Result<String, (bool, String)> {
    agent.send(&acp::session_new_request(
        marion_harness::adapter::SESSION_NEW_ID,
        cwd,
        &[],
    ));
    match agent.response(marion_harness::adapter::SESSION_NEW_ID, SESSION_BUDGET) {
        None => Err((
            false,
            format!("session/new: FAILED — {}", agent.silence(SESSION_BUDGET)),
        )),
        Some(f) => match acp::session_id(&f) {
            Ok(id) => {
                trailing.push("session/new: ok — the agent opened a session".into());
                Ok(id)
            }
            // **The S20 blocker, reported as the vendor's own sentence.** It is not an adapter
            // fault and no adapter can route around it, so it must not read as marion failing
            // to understand the answer.
            Err(e) => Err((
                false,
                format!(
                    "session/new: REFUSED by the agent — {e}{}",
                    login_hint(binding, &e)
                        .map(|hint| format!("; login: {hint}"))
                        .unwrap_or_default()
                ),
            )),
        },
    }
}

/// The bound row's hint for a refusal carrying its login-refusal code ([`acp::LoginRefusal`]),
/// where it states one.
fn login_hint(binding: &acp::Binding, e: &acp::AcpError) -> Option<&'static str> {
    let refusal = binding.refinement()?.login_refusal?;
    matches!(e, acp::AcpError::Refused { code, .. } if *code == refusal.code)
        .then_some(refusal.hint)
}

/// `session/prompt`: the turn itself, cancelled if it runs out [`TURN_BUDGET`]. Answers whether it
/// did.
fn acp_prompt_step(agent: &mut AcpChild, sid: &str, trailing: &mut Vec<String>) -> bool {
    agent.send(&acp::prompt_request(2, sid, MICRO_PROMPT));
    match agent.response(2, TURN_BUDGET) {
        Some(f) => {
            trailing.push(format!(
                "session/prompt: answered — stopReason {}",
                serde_json::from_str::<serde_json::Value>(&f)
                    .ok()
                    .and_then(|v| v
                        .pointer("/result/stopReason")?
                        .as_str()
                        .map(str::to_string))
                    .unwrap_or_else(|| "absent".into())
            ));
            false
        }
        None => {
            // §8's interrupt step, in ACP's own vocabulary. `session/cancel` is a
            // notification: the pending `session/prompt` answers it with
            // `stopReason: "cancelled"`, which is a cleaner interrupt than a signal and is the
            // one this protocol documents.
            agent.send(&acp::cancel_notification(sid));
            trailing.push(format!(
                "interrupt: session/cancel sent after the {TURN_BUDGET:?} turn budget"
            ));
            true
        }
    }
}

/// §8's *"assert response shape"* for an ACP transcript — **structural, never on text** (§8's L5).
///
/// Three things, and the third is the one that would catch drift: the agent wrote frames, one of
/// them is the `session/prompt` response carrying a `stopReason`, and marion's own ACP reader does
/// not find a failure in the transcript.
fn acp_shape_finding(reading: acp::Reading, stdout: &str, timed_out: bool) -> (bool, String) {
    let frames = marion_harness::json_frames(stdout);
    if frames.is_empty() {
        return (false, no_json_frame(stdout.len()));
    }
    let stop = frames
        .iter()
        .find_map(|f| f.pointer("/result/stopReason")?.as_str());
    // **This agent's reading, not the one agent marion measured first.** The doctor probes every
    // row in `acp::AGENTS` and whatever `--acp-command` named, and the four measured rows spell
    // marion's verbs four different ways (S21, S22, S25). Reading them all in opencode's is the s14
    // trap with marion on the reading end: a transcript in which the model called
    // `mcp.marion.report` and a reader that reports no call. A measured row is read in its own
    // spelling; everything else in the generic reading, exactly as `AcpAdapter` reads a launch.
    let outcome = acp::parse_stream(stdout, marion_harness::ChildExit::default(), reading);
    match (stop, &outcome.failure) {
        (_, Some(f)) => (
            false,
            format!("response shape: FAILED — the agent's own transcript reports a failure: {f}"),
        ),
        (Some(r), None) => (
            true,
            format!(
                "response shape: ok — {} frames, stopReason `{r}`",
                frames.len()
            ),
        ),
        (None, None) if timed_out => (
            true,
            format!(
                "response shape: ok — {} frames, and the turn was cancelled before it answered, \
                 so no stopReason is owed",
                frames.len()
            ),
        ),
        (None, None) => (
            false,
            format!(
                "response shape: FAILED — {} frames and no `session/prompt` response among them",
                frames.len()
            ),
        ),
    }
}

/// Read a child's stdout to EOF, or until `budget`. `true` means the budget elapsed first.
/// Read a pipe to its end on a detached thread, so the child never blocks on it; the answer arrives
/// on the receiver. An absent pipe answers empty at once.
fn drain(pipe: Option<impl std::io::Read + Send + 'static>) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_string(&mut s);
        }
        let _ = tx.send(s);
    });
    rx
}

fn read_bounded(child: &mut std::process::Child, budget: Duration) -> (String, bool) {
    use std::io::Read;
    let Some(mut out) = child.stdout.take() else {
        return (String::new(), false);
    };
    let (tx, rx) = std::sync::mpsc::channel();
    // Detached deliberately: if the read blocks past the budget the caller is about to SIGINT and
    // then SIGKILL the child, which closes the pipe and lets this thread finish on its own.
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    match rx.recv_timeout(budget) {
        Ok(s) => (s, false),
        Err(_) => (String::new(), true),
    }
}

/// [`crate::run::version_probe`], piped for reading.
fn version_command(
    program: &Path,
    harness: Harness,
) -> Result<marion_harness::probe::VersionProbe, marion_harness::probe::ProbeError> {
    let mut probe = crate::run::version_probe(program, harness)?;
    probe
        .command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    Ok(probe)
}

fn read_version(program: &Path, harness: Harness, notes: &mut Vec<String>) -> Option<String> {
    read_version_within(program, harness, notes, VERSION_BUDGET)
}

/// [`read_version`] under `budget` rather than [`VERSION_BUDGET`], so a test of what the probe
/// carries is not also a test of how fast a loaded machine schedules a shell.
fn read_version_within(
    program: &Path,
    harness: Harness,
    notes: &mut Vec<String>,
    budget: Duration,
) -> Option<String> {
    let started = Instant::now();
    // Held to the end of this function: a document switch's settings file lives as long as it.
    let mut probe = version_command(program, harness)
        .map_err(|e| notes.push(format!("version: not read — {e}")))
        .ok()?;
    let mut child = crate::spawn_receive_gate::SPAWN_RECEIVE_GATE
        .spawn(&mut probe.command)
        .map_err(|e| notes.push(format!("version: FAILED — {e}")))
        .ok()?;
    let (out, timed_out) = read_bounded(&mut child, budget);
    if timed_out {
        unsafe { kill(child.id() as i32, SIGKILL) };
        let _ = child.wait();
        notes.push(format!(
            "version: FAILED — `--version` did not answer within {budget:?}"
        ));
        return None;
    }
    let _ = child.wait();
    match version_token(&out) {
        Some(v) => {
            notes.push(format!(
                "version: {v} (read in {} ms)",
                started.elapsed().as_millis()
            ));
            Some(v)
        }
        None => {
            notes.push(format!(
                "version: FAILED — no `major.minor.patch` in {:?}",
                out.lines().next().unwrap_or("").trim()
            ));
            None
        }
    }
}

/// What §3.3's middle key component carries when `--version` could not be read.
///
/// A named function rather than an inline `unwrap_or`, because the *direction* of the fallback is
/// the decision and it deserves somewhere a test can point at. An unread version keys as the empty
/// string, which [`marion_harness::advertised`] cannot parse and therefore treats as **below every
/// measured floor**. Keying it as latest — or as the newest version marion happens to know about —
/// would publish capabilities off a version nobody read, which is precisely the guess §3.3's
/// *degrade visibly* rule forbids.
fn keyed_version(read: Option<&str>) -> &str {
    read.unwrap_or("")
}

/// The release a `--version` output names, owned: [`marion_harness::probe::version_in`], the one
/// reading every version gate makes, so the doctor and the gates cannot disagree on a shape.
pub fn version_token(out: &str) -> Option<String> {
    marion_harness::probe::version_in(out).map(str::to_string)
}

/// First executable match on `$PATH`, with §7.7's symlink resolution applied.
pub fn which(program: &str) -> Option<PathBuf> {
    which_in(program, &std::env::var_os("PATH")?)
}

/// [`which`] on a `PATH` stated rather than this process's own.
pub fn which_in(program: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    if program.contains('/') {
        let p = Path::new(program);
        return is_executable(p).then(|| std::fs::canonicalize(p).unwrap_or_else(|_| p.into()));
    }
    path.to_str()?
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(program))
        .find(|p| is_executable(p))
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The model a spec that **launches nothing** is compiled with, where the operator named none.
///
/// opencode and a canned copilot refuse to compile without one, and marion may not choose a real
/// model for the operator (§6.4; S12 measured a harness rewriting even an explicit `-m`). But the two things
/// this spec is used for — reading the program name off the compiled argv, and checking the MCP
/// declaration route was taken — do not depend on the model at all, and a probe that reported
/// "opencode: unknown, pass --model" for a *version string* would be refusing a question it can
/// answer.
///
/// It is a placeholder in the strict sense: no process is ever started from a spec carrying it.
/// The one step that does start a process, the live turn, does **not** accept it — see
/// [`probe_spec_with_prompt`].
const PLACEHOLDER_MODEL: &str = "marion-doctor/no-model-chosen";

/// A spec that compiles but launches nothing — for reading a program name and checking a
/// declaration route.
fn probe_spec(
    model: Option<String>,
    mcp: McpDeclaration,
    agent: Option<&acp::Binding>,
) -> Option<LaunchSpec> {
    Some(LaunchSpec {
        cwd: std::env::temp_dir(),
        model: Some(model.unwrap_or_else(|| PLACEHOLDER_MODEL.to_string())),
        prompt: String::new(),
        tools: vec![],
        allowed_tools: vec![],
        mcp,
        base_url: None,
        api_key: None,
        // §6.4: the operator's own credential, never a canned endpoint. §8's point is a contract
        // test against *the installed binary as installed*.
        auth: Auth::Inherited,
        config_dir: std::env::temp_dir().join("marion-doctor"),
        resume: None,
        wire: None,
        provider: None,
        extra: Extras {
            // `None` for the other four, and `Some` only for the row that is *about* this agent.
            // The adapter refuses an unnamed agent by name (§6.4), so a probe that left this empty
            // would print marion's own omission as a finding about the operator's binary — the
            // failure `the_probes_own_spec_is_complete_enough_for_every_adapter_to_compile` exists
            // to catch, one harness later.
            acp_agent: agent.map(|b| b.selector().to_string()),
            ..Extras::default()
        },
    })
}

/// A probe shaped like a child: marion's `report` verb in **this harness's** spelling on the
/// permission axis, as `run_spawn` gives a child at its type's `max_depth` — the narrowest grant a
/// real spawn builds (`agent_type::child_verbs`). A launch with no marion verb at all is one no
/// real spawn builds — and one qwen refuses by name, because an empty `--core-tools` is silently no
/// allowlist at all (s25 item 16), so a probe that carried none would print marion's own omission
/// as a finding about the operator's binary.
///
/// Compiled at an unread release: the steps that launch nothing read only the program and the
/// declaration route off it and need no binary, and a launch the probe runs is compiled against
/// the installed release and held to its gate instead ([`probe_launch`]).
fn child_shaped(adapter: &dyn HarnessAdapter, mut spec: LaunchSpec) -> LaunchSpec {
    spec.allowed_tools = vec![adapter.marion_tool_name("report")];
    spec
}

/// The same spec carrying the micro-prompt in argv. `None` where the harness needs a model marion
/// has not been given — checked here rather than at `compile`, so the refusal reads as a *reason*
/// instead of as a `HarnessError` an operator has to interpret.
fn probe_spec_with_prompt(model: Option<String>) -> Option<LaunchSpec> {
    // Deliberately **not** `PLACEHOLDER_MODEL`: this is the one spec a process is started from.
    let mut spec = probe_spec(Some(model?), McpDeclaration::None, None)?;
    spec.prompt = MICRO_PROMPT.into();
    Some(spec)
}

fn probe_ctx() -> SpawnCtx {
    SpawnCtx {
        agent_id: marion_core::contract::AgentId("marion-doctor".into()),
        agent_type: "doctor-probe".into(),
        depth: 0,
        node_token: None,
        // A path, and required rather than optional for the same reason `bridge` is: §6.1 step 8
        // gives every typed-plane spawn a readiness marker, so a ctx without one is a ctx no real
        // spawn ever builds. Leaving it `None` made claude-code's declaration step report
        // `MissingInput` — the probe's own omission, printed in the column an operator reads as a
        // finding about their installed binary. §8's whole argument for this mode is that a probe
        // says *why*, and "marion forgot to fill in its own spec" is not a fact about `claude`.
        //
        // Nothing touches it: the two steps that use this ctx compile argv and check a declaration
        // route, and the marker is written by a bridge that is never started here.
        ready_file: Some(std::env::temp_dir().join("marion-doctor/mcp-ready")),
        repo: std::env::temp_dir(),
        state_dir: std::env::temp_dir().join("marion-doctor"),
        // A path, not a process: nothing here launches a bridge. `current_exe` is the honest value
        // because it is what a real spawn would use — `mcp` is a subcommand of this binary (§10).
        bridge: std::env::current_exe().unwrap_or_else(|_| "marion-supervisor".into()),
        bridge_args: vec!["mcp".into()],
    }
}

/// The newest version marion verified `h` against — the newest of its row's
/// [`marion_harness::spec::HarnessSpec::verified`], the list the test gate admits — if it keeps
/// one (an ACP agent's version is the agent's, and has none). Read only to *note* a newer
/// installed version; it never blocks a run.
fn last_verified(h: Harness) -> Option<&'static str> {
    marion_harness::adapter::harness_spec(h)
        .verified
        .iter()
        .copied()
        .max_by(|a, b| marion_harness::cmp_versions(a, b))
}

/// The closing verdict: one `ready:` line per harness (its node row; a pane row is the same
/// binary) and one overall. A harness is ready when its binary answered with a version and, under
/// `--try`, its micro-contract passed. A version newer than the row's verified versions is noted
/// and stays ready: harnesses update themselves, and marion keeps running on them.
///
/// It opens with the machine's own checks (`crate::preflight`); any failed check makes the overall
/// verdict no.
pub fn verdict(rows: &[Row], environment: &[crate::preflight::Check]) -> String {
    let node_rows: Vec<&Row> = rows
        .iter()
        .filter(|r| r.role == SurfaceRole::Node)
        .collect();
    let mut s = String::from("summary\n");
    for c in environment {
        s.push_str(&c.line());
    }
    let failed = environment
        .iter()
        .filter(|c| c.level == crate::preflight::Level::Fail)
        .count();
    let mut ready = 0;
    for r in &node_rows {
        let label = row_label(r);
        let version = r.report.harness_version.as_deref();
        let head = match version {
            Some(v) => format!("{label} {v}"),
            None => label,
        };
        match why_not_ready(r) {
            Some(why) => s.push_str(&format!("  {head}: ready: no — {why}\n")),
            None => {
                ready += 1;
                s.push_str(&format!("  {head}: ready: yes"));
                let newer = version
                    .zip(last_verified(r.report.harness))
                    .filter(|(v, known)| marion_harness::cmp_versions(v, known).is_gt());
                if let Some((_, known)) = newer {
                    s.push_str(&format!(
                        " — unmeasured: newer than the last version marion verified ({known}); \
                         please report anything that breaks"
                    ));
                }
                s.push('\n');
            }
        }
    }
    if node_rows.iter().all(|r| r.report.adapter_check.is_none()) {
        // `--capabilities` ran no turn: "ready" here is "installed and answering".
        s.push_str(
            "  (ready means installed and answering; --try also runs one live turn per harness)\n",
        );
    }
    let failed_note = match failed {
        0 => String::new(),
        1 => ", 1 check failed".to_string(),
        n => format!(", {n} checks failed"),
    };
    s.push_str(&format!(
        "overall: ready: {} ({ready} of {} ready{failed_note})\n",
        if ready > 0 && failed == 0 {
            "yes"
        } else {
            "no"
        },
        node_rows.len()
    ));
    s
}

/// **Why a row's harness is not ready**, or `None` when it is — the one rule [`verdict`] prints
/// and the home screen's readiness list reads, so the two cannot disagree. Ready is "its binary
/// answered with a version and, under `--try`, its micro-contract passed".
pub fn why_not_ready(r: &Row) -> Option<String> {
    match (&r.report.harness_version, r.report.adapter_check) {
        (_, Some(false)) => Some("adapter check failed".to_string()),
        (None, _) => Some(
            r.report
                .notes
                .iter()
                .find(|n| {
                    n.contains("not found")
                        || n.contains("FAILED")
                        || n.starts_with("adapter:")
                        || n.contains("refused")
                })
                .cloned()
                .unwrap_or_else(|| "its version could not be read".into()),
        ),
        (Some(_), _) => None,
    }
}

/// Whether a row's binary is missing from `$PATH` altogether — not installed, as opposed to
/// installed and failing. Read off the same note [`why_not_ready`] reports.
pub fn not_installed(r: &Row) -> bool {
    r.report.harness_version.is_none()
        && r.report
            .notes
            .iter()
            .any(|n| n.starts_with("binary:") && n.contains("not found"))
}

/// The label a row is shown under: its harness, and for an ACP row the agent it probed.
pub fn label(r: &Row) -> String {
    row_label(r)
}

/// A row's harness, and for an ACP row the agent it probed (`acp agent: \`<id>\` …`).
fn row_label(r: &Row) -> String {
    let agent = r
        .report
        .notes
        .iter()
        .find_map(|n| n.strip_prefix("acp agent: `"))
        .and_then(|rest| rest.split('`').next());
    match agent {
        Some(a) => format!("{} {a}", r.report.harness.cli_name()),
        None => r.report.harness.cli_name().to_string(),
    }
}

/// The whole report: every row, then [`verdict`] with the machine's checks at its head.
pub fn render(rows: &[Row], environment: &[crate::preflight::Check]) -> String {
    let mut s = String::new();
    for r in rows {
        // The whole key on the header line, `role` included. A reader who takes one line out of
        // this report and quotes it must not be able to turn it into "codex cannot resume".
        s.push_str(&format!(
            "{} {} [{}]\n",
            r.report.harness.cli_name(),
            r.report
                .harness_version
                .as_deref()
                .unwrap_or("version undetermined"),
            r.role.as_str()
        ));
        for n in &r.report.notes {
            s.push_str(&format!("  {n}\n"));
        }
        if let Some(ok) = r.report.adapter_check {
            s.push_str(&format!(
                "  adapter check: {}\n",
                if ok { "PASS" } else { "FAIL" }
            ));
        }
        s.push_str(&format!(
            "  elapsed: {} ms\n\n",
            r.report.elapsed.0.as_millis()
        ));
    }
    s.push_str(&verdict(rows, environment));
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// A row whose usage figure leaves requests out says so, in its own words; one that counts
    /// every request prints nothing about it.
    #[test]
    fn a_row_s_uncounted_requests_are_named_and_a_complete_figure_says_nothing() {
        for h in Harness::ALL {
            let row = marion_harness::adapter::harness_spec(h);
            let uncounted = row
                .stream
                .and_then(|g| g.usage.as_ref())
                .and_then(|u| u.uncounted);
            assert_eq!(
                usage_note(row),
                uncounted.map(|n| format!("usage leaves out: {n}")),
                "{h}"
            );
        }
        let goose = usage_note(marion_harness::adapter::harness_spec(Harness::Goose));
        assert!(
            goose.is_some_and(|n| n.contains("session-naming")),
            "goose's figure leaves out its session-naming request"
        );
        assert_eq!(
            usage_note(marion_harness::adapter::harness_spec(Harness::Codex)),
            None
        );
    }

    /// **Every row's approval grant is reported, and a grant only the operator can give is read
    /// from their own settings and never written.** The file is a scratch one handed in as
    /// `home`: nothing here reads the real operator profile, and no harness runs.
    #[test]
    fn every_row_reports_its_approval_grant_and_a_missing_operator_grant_names_the_line() {
        for h in Harness::ALL {
            let row = marion_harness::adapter::harness_spec(h);
            let note = approval_note(h.as_str(), row.approval, None);
            assert!(
                note.starts_with(&format!("approval: {}", row.approval.kind())),
                "{h}: {note}"
            );
        }
        // A row that approves everything is warned of plainly, by name.
        for h in [Harness::Goose, Harness::Pi] {
            let note = approval_note(
                h.as_str(),
                marion_harness::adapter::harness_spec(h).approval,
                None,
            );
            assert!(
                note.contains(&format!(
                    "WARNING: {h} runs every tool without asking (approval: approve-all); only its \
                     sandbox/containment bounds it"
                )),
                "{note}"
            );
        }

        let grant = Approval::OperatorAllowlist {
            file: ".tool/settings.json",
            pointer: "/permissions/allow",
            rule: "mcp(marion/*)",
            note: "a scratch row",
        };
        let home = marion_testsupport::scratch("doctor-approval");
        let line = r#""permissions": {"allow": ["mcp(marion/*)"]}"#;
        let settings = home.join(".tool/settings.json");

        let absent = approval_note("agy", grant, Some(&*home));
        assert!(
            absent.contains("MISSING") && absent.contains(line) && absent.contains("~/.tool"),
            "no file is a missing grant, and the note names the line: {absent}"
        );
        assert!(
            !settings.exists(),
            "doctor writes nothing into the operator's profile"
        );

        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(
            &settings,
            r#"{"trustedWorkspaces":["/w"],"permissions":{"allow":["command(ls)"]}}"#,
        )
        .unwrap();
        let other = approval_note("agy", grant, Some(&*home));
        assert!(other.contains("MISSING") && other.contains(line), "{other}");

        std::fs::write(
            &settings,
            r#"{"permissions":{"allow":["command(ls)","mcp(marion/*)"]}}"#,
        )
        .unwrap();
        let granted = approval_note("agy", grant, Some(&*home));
        assert!(
            granted.contains("granted") && !granted.contains("MISSING"),
            "{granted}"
        );

        std::fs::write(&settings, "not json").unwrap();
        let unreadable = approval_note("agy", grant, Some(&*home));
        assert!(unreadable.contains("cannot tell"), "{unreadable}");

        let no_home = approval_note("agy", grant, None);
        assert!(no_home.contains("cannot tell"), "{no_home}");
    }

    /// **A live turn that could not authenticate says so, in the harness's own words.** Measured
    /// on the since-retired gemini CLI, whose SDK qwen shares: on a personal login it wrote nothing
    /// to stdout, exited 55, and put the whole diagnosis on stderr — which this probe piped and
    /// never read, so the report said only "the binary wrote
    /// nothing to stdout". The stand-in is `sh`, so this spends nothing and needs no harness.
    #[test]
    fn a_live_turn_that_could_not_authenticate_reports_the_auth_line_plainly() {
        let line = "Error authenticating: IneligibleTierError: This client is no longer supported \
                    for Gemini Code Assist for individuals.";
        let inv = Invocation {
            sandbox: None,
            inherit: None,
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("echo 'Loaded cached credentials.' >&2; echo '{line}' >&2; exit 55"),
            ],
            env: vec![],
            env_remove: vec![],
            cwd: std::env::temp_dir(),
            model: None,
            session_mode: None,
        };
        let mut notes = Vec::new();
        let turn = live_turn(
            &marion_harness::qwen::ADAPTER,
            Path::new("/bin/sh"),
            &inv,
            probe_tmp().unwrap(),
            &mut notes,
        );
        assert!(
            !record_turn(turn, &mut notes),
            "the turn failed: {notes:#?}"
        );
        let auth = notes
            .iter()
            .position(|n| n == &format!("authentication: FAILED — {line}"))
            .unwrap_or_else(|| panic!("the auth line, plainly: {notes:#?}"));
        let shape = notes
            .iter()
            .position(|n| n.starts_with("response shape:"))
            .expect("the shape line is still reported");
        assert!(auth < shape, "the cause comes first: {notes:#?}");
    }

    /// The ACP opencode row, bound as doctor binds a table row.
    fn opencode_acp() -> (Box<dyn HarnessAdapter>, acp::Binding) {
        let binding = acp::Binding::refined(acp::OPENCODE);
        let adapter = adapter_for_type(Harness::Acp, Some(binding.selector())).unwrap();
        (adapter, binding)
    }

    /// **A probe's temp dir stays gone once the probe has ended**, even where the agent left a
    /// process of its session running that writes into `$TMPDIR` — as an npx/tsx descendant of an
    /// ACP agent did, recreating `tsx-501` in some forty removed probe dirs. The probe ends its
    /// whole session and waits for it before the dir is removed.
    #[test]
    fn a_probes_temp_dir_stays_gone_after_its_session_is_ended() {
        let tmp = probe_tmp().unwrap();
        let dir = tmp.path().to_path_buf();
        let inv = Invocation {
            sandbox: None,
            inherit: None,
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                // A writer that keeps forking into groups of their own, left behind in the
                // agent's session when its leader exits: a child forked after one `ps` snapshot
                // is in no group that snapshot named.
                "set -m; (while :; do (mkdir -p \"$TMPDIR/tsx-501\"; sleep 0.3) & sleep 0.005; \
                 done) & sleep 0.2; exit 0"
                    .into(),
            ],
            env: vec![],
            env_remove: vec![],
            cwd: std::env::temp_dir(),
            model: None,
            session_mode: None,
        };
        let child = AcpChild::spawn(Path::new("/bin/sh"), &inv, tmp).expect("sh");
        std::thread::sleep(Duration::from_millis(300));
        assert!(dir.join("tsx-501").is_dir(), "the writer ran");
        drop(child);
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !dir.exists(),
            "{} was recreated after the probe ended: its session outlived it",
            dir.display()
        );
    }

    /// **A probe that exits and leaves a process in its session is reported as having done so**:
    /// the sweep ends the leftover, and the leak line counts it instead of saying none outlived
    /// the probe. One that leaves nothing says so.
    #[test]
    fn a_probe_that_left_processes_behind_is_reported_with_their_count() {
        let run = |line: &str| {
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", line]);
            crate::kill::lead_own_session(&mut cmd);
            let mut child = cmd.spawn().expect("sh");
            let pid = child.id() as i32;
            let mut trailing = Vec::new();
            let (exit, left_behind) = terminate(&mut child, false, &mut trailing);
            leak_check(&mut child, pid, exit.is_some(), left_behind)
        };
        let (no_leak, line) = run("sleep 900 </dev/null >/dev/null 2>&1 & exit 0");
        assert!(no_leak, "marion ended it: {line}");
        assert_eq!(
            line,
            "leak check: the probe left 1 process(es) behind; marion ended them"
        );
        let (no_leak, line) = run("exit 0");
        assert!(no_leak);
        assert_eq!(line, "leak check: no process outlived the probe");
    }

    /// **Only a probe dir whose doctor is gone is swept**: one named for an exited pid goes, one of
    /// this process stays, and nothing else under the root is touched.
    #[test]
    fn stale_probe_dirs_are_swept_only_where_their_doctor_is_gone() {
        let root = marion_testsupport::scratch("doctor-stale-sweep");
        let mut exited = std::process::Command::new("true").spawn().unwrap();
        let dead = exited.id();
        exited.wait().unwrap();
        let stale = root.join(format!("{PROBE_TMP_PREFIX}{dead}-7"));
        let ours = root.join(format!("{PROBE_TMP_PREFIX}{}-7", std::process::id()));
        let other = root.join("marion-doctor");
        for d in [&stale, &ours, &other] {
            std::fs::create_dir_all(d.join("tsx-501")).unwrap();
        }
        assert_eq!(sweep_stale_probe_dirs(&root), 1);
        assert!(!stale.exists(), "the exited doctor's dir is swept");
        assert!(ours.exists(), "a running doctor's dir is kept");
        assert!(other.exists(), "a dir of another name is not the sweep's");
    }

    /// **A launched probe's agent dir exists, inside its own temp dir, and goes with it** — so
    /// `opencode acp`'s `OPENCODE_DB`, which the row puts under the config dir, can be opened.
    /// Before, the dir was `$TMPDIR/marion-doctor`, which nothing made: on a fresh HOME opencode
    /// 1.18.33 exited `unable to open database file` before answering `initialize`.
    #[test]
    fn a_launched_probes_agent_dir_exists_inside_its_own_temp_dir() {
        let (adapter, binding) = opencode_acp();
        let spec = probe_spec(None, McpDeclaration::None, Some(&binding)).unwrap();
        let (inv, tmp) = probe_launch(&*adapter, child_shaped(&*adapter, spec)).unwrap();
        let db = inv
            .env
            .iter()
            .find(|(k, _)| k == "OPENCODE_DB")
            .map(|(_, v)| PathBuf::from(v))
            .expect("the row names opencode's session store");
        let dir = db.parent().unwrap().to_path_buf();
        assert!(dir.is_dir(), "{} was never made", dir.display());
        assert!(dir.starts_with(tmp.path()), "{}", dir.display());
        assert!(
            inv.cwd.starts_with(tmp.path()) && inv.cwd.is_dir(),
            "the probe runs in its own empty dir, never the shared temp dir: {}",
            inv.cwd.display()
        );
        drop(tmp);
        assert!(!dir.exists(), "the probe's dir goes with it");
    }

    /// A probe's process gets a private `TMPDIR`, which is gone once the probe returns — a probe
    /// of a Bun-built harness unpacks its native libraries there exactly as a node does.
    #[test]
    fn a_live_turn_runs_in_a_private_temp_dir_that_goes_with_it() {
        let dir = marion_testsupport::scratch("doctor-probe-tmp");
        let seen = dir.join("tmpdir");
        let inv = Invocation {
            sandbox: None,
            inherit: None,
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!(
                    "printf %s \"$TMPDIR\" > '{}'; : > \"$TMPDIR/.unpacked.dylib\"",
                    seen.display()
                ),
            ],
            env: vec![],
            env_remove: vec![],
            cwd: dir.to_path_buf(),
            model: None,
            session_mode: None,
        };
        let turn = live_turn(
            &marion_harness::qwen::ADAPTER,
            Path::new("/bin/sh"),
            &inv,
            probe_tmp().unwrap(),
            &mut Vec::new(),
        );

        assert!(turn.spawned);
        let tmp = PathBuf::from(std::fs::read_to_string(&seen).unwrap());
        assert!(
            tmp.starts_with(std::env::temp_dir())
                && tmp
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("marion-doctor-tmp-"),
            "{}",
            tmp.display()
        );
        assert!(!tmp.exists(), "the probe's temp dir goes with the probe");
    }

    /// Both modes parse, and with neither `doctor` runs the free one: `--capabilities` reads
    /// version strings and spends nothing, while `--try` spends a model call and is only ever
    /// asked for.
    #[test]
    fn both_modes_parse_and_the_free_one_is_the_default() {
        assert_eq!(
            parse_args(&["--capabilities".into()]).unwrap().mode,
            ProbeMode::Capabilities
        );
        assert_eq!(
            parse_args(&["--try".into()]).unwrap().mode,
            ProbeMode::Adapter
        );
        assert_eq!(
            parse_args(&["--adapter".into()]).unwrap().mode,
            ProbeMode::Adapter,
            "the old spelling"
        );
        assert_eq!(parse_args(&[]).unwrap().mode, ProbeMode::Capabilities);
        assert_eq!(
            parse_args(&["--harness".into(), "codex".into()])
                .unwrap()
                .mode,
            ProbeMode::Capabilities
        );
    }

    #[test]
    fn the_harness_filter_is_parsed_and_an_unknown_one_is_refused_by_name() {
        let o = parse_args(&["--try".into(), "--harness".into(), "codex".into()]).unwrap();
        assert_eq!(o.harness, Some(Harness::Codex));
        let e =
            parse_args(&["--try".into(), "--harness".into(), "claude_code".into()]).unwrap_err();
        assert!(
            e.contains("claude-code"),
            "the refusal lists the spellings: {e}"
        );
        assert!(
            parse_args(&["--try".into(), "--harness".into()])
                .unwrap_err()
                .contains("needs a harness name")
        );
    }

    /// A doctor that silently ignored an unknown flag of its own would be in no position to report
    /// unknown configuration keys as load errors, which is the job §3.1 gives it.
    #[test]
    fn an_unknown_flag_is_an_error_rather_than_an_ignore() {
        let e = parse_args(&["--try".into(), "--caps".into()]).unwrap_err();
        assert!(e.contains("--caps"), "the refusal names the flag: {e}");
    }

    #[test]
    fn a_model_is_carried_and_never_invented() {
        assert_eq!(parse_args(&["--try".into()]).unwrap().model, None);
        assert_eq!(
            parse_args(&["--try".into(), "--model".into(), "gpt-5".into()])
                .unwrap()
                .model,
            Some("gpt-5".into())
        );
    }

    #[test]
    fn a_version_token_is_found_in_each_shape_a_harness_prints() {
        assert_eq!(version_token("0.147.0\n").as_deref(), Some("0.147.0"));
        assert_eq!(
            version_token("codex-cli 0.147.0\n").as_deref(),
            Some("0.147.0")
        );
        assert_eq!(
            version_token("2.1.223 (Claude Code)\n").as_deref(),
            Some("2.1.223")
        );
        assert_eq!(version_token("v1.17.3").as_deref(), Some("1.17.3"));
        // copilot 1.0.83 ends its sentence with a full stop and adds a second line: the token is
        // `1.0.83.` before the strip, and the doctor said `version undetermined` for it.
        assert_eq!(
            version_token(
                "GitHub Copilot CLI 1.0.83.\nRun 'copilot update' to check for updates.\n"
            )
            .as_deref(),
            Some("1.0.83")
        );
        // Cursor's CLI names its build after the release: the release is what is keyed.
        assert_eq!(
            version_token("2026.10.16-e3cb207\n").as_deref(),
            Some("2026.10.16")
        );
        // And nothing that is not one, because `advertised` compares it numerically and a token it
        // cannot parse must never reach it as though it could.
        for none in [
            "",
            "unknown",
            "0.146",
            "1.2.3.4",
            "abc.def.ghi",
            "1.2.x",
            "1.2.3-beta.1",
            // A date-stamped nightly is not its release.
            "0.0.0-20261016",
        ] {
            assert_eq!(version_token(none), None, "{none:?}");
        }
    }

    fn row(h: Harness, version: Option<&str>, notes: &[&str], check: Option<bool>) -> Row {
        Row {
            report: HarnessReport {
                harness: h,
                harness_version: version.map(str::to_string),
                adapter_check: check,
                notes: notes.iter().map(|n| n.to_string()).collect(),
                elapsed: Millis(Duration::ZERO),
            },
            role: SurfaceRole::Node,
            surfaces: ExecutionSurfaces::opaque(),
            capabilities: Capabilities::NONE,
        }
    }

    /// **Doctor ends with a verdict**: one `ready:` line per harness and one overall, so an
    /// operator does not have to read 150 lines to learn whether anything will run.
    #[test]
    fn the_report_ends_with_a_ready_line_per_harness_and_an_overall_verdict() {
        let rows = [
            row(
                Harness::Codex,
                Some("0.147.0"),
                &["binary: codex (/bin/codex)"],
                None,
            ),
            row(
                Harness::Goose,
                None,
                &["binary: `goose` not found on $PATH"],
                None,
            ),
        ];
        let v = verdict(&rows, &[]);
        assert!(v.contains("codex 0.147.0: ready: yes"), "{v}");
        assert!(
            v.contains("goose: ready: no — binary: `goose` not found on $PATH"),
            "{v}"
        );
        assert!(
            v.trim_end().ends_with("overall: ready: yes (1 of 2 ready)"),
            "{v}"
        );
        assert!(
            render(&rows, &[]).ends_with(&v),
            "render ends with the verdict"
        );

        let none = verdict(&rows[1..], &[]);
        assert!(
            none.trim_end()
                .ends_with("overall: ready: no (0 of 1 ready)"),
            "{none}"
        );
        // Under --try a failed micro-contract is not ready, whatever the version.
        let failed = verdict(
            &[row(Harness::Codex, Some("0.147.0"), &[], Some(false))],
            &[],
        );
        assert!(
            failed.contains("ready: no — adapter check failed"),
            "{failed}"
        );
    }

    /// **A version newer than the last one marion verified is noted, never blocking**: the user's
    /// harness updates on its own, and marion must keep working on it.
    #[test]
    fn a_harness_newer_than_the_last_verified_version_is_ready_with_a_note() {
        let newest = last_verified(Harness::Codex).expect("codex has a verified version");
        let v = verdict(&[row(Harness::Codex, Some("99.0.0"), &[], None)], &[]);
        assert!(v.contains("codex 99.0.0: ready: yes"), "{v}");
        assert!(
            v.contains(&format!(
                "newer than the last version marion verified ({newest})"
            )),
            "{v}"
        );
        assert!(
            v.contains("unmeasured"),
            "a newer version is named unmeasured: {v}"
        );
        let same = verdict(&[row(Harness::Codex, Some(newest), &[], None)], &[]);
        assert!(!same.contains("newer than"), "{same}");
    }

    /// **Operator text cites no design-doc section.** The operator has no §8 to look up, so the
    /// shared failure lines and the verdict footer say what happened in plain words.
    #[test]
    fn the_shared_failure_lines_and_the_footer_cite_no_spec_section() {
        let footer = verdict(&[row(Harness::Codex, Some("0.147.0"), &[], None)], &[]);
        assert!(footer.contains("--try also runs one live turn"), "{footer}");
        for line in [leak_failed(4242), no_json_frame(12), footer] {
            assert!(!line.contains('§'), "{line}");
        }
        assert!(leak_failed(4242).starts_with("leak check: FAILED"));
        assert!(no_json_frame(12).contains("FAILED"));
    }

    /// **A built-in row's newer release carries the conformance verdict on its exact binary**: never
    /// run (with the command), admitted, and nothing for a verified release.
    #[test]
    fn a_newer_built_in_release_notes_its_conformance_verdict() {
        let state = marion_testsupport::scratch("doctor-newer-release");
        let binary = state.join("codex");
        std::fs::write(&binary, b"#!/bin/sh\n").unwrap();
        let newest = last_verified(Harness::Codex).expect("codex has a verified version");
        assert_eq!(
            newer_release_note(Harness::Codex, Some(newest), Some(&binary), Some(&state)),
            None
        );
        let never = newer_release_note(Harness::Codex, Some("99.0.0"), Some(&binary), Some(&state))
            .expect("a newer release is noted");
        assert!(
            never.contains(&format!("last verified ({newest})")),
            "{never}"
        );
        assert!(
            never.contains("scripts/conformance.sh --harness codex"),
            "{never}"
        );

        let record = marion_harness::row_file::admission_path(&state, "codex", "99.0.0");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        let body = serde_json::json!({
            "admitted": true,
            "why": [],
            "binary_sha256": marion_harness::file_sha256(&binary).unwrap(),
        });
        std::fs::write(&record, body.to_string()).unwrap();
        let admitted =
            newer_release_note(Harness::Codex, Some("99.0.0"), Some(&binary), Some(&state))
                .unwrap();
        assert!(
            admitted.contains("conformance admitted codex 99.0.0"),
            "{admitted}"
        );
    }

    /// **The version probe runs the build marion's nodes run.** Each row's no-self-update
    /// variable rides the `--version` call too: copilot answers a bare `--version` by fetching and
    /// running a newer build, so doctor both reported a version no node uses and triggered the
    /// download.
    #[test]
    fn the_version_probe_carries_each_rows_no_self_update_variable() {
        for h in Harness::ALL {
            let want: Vec<(String, String)> = marion_harness::adapter::harness_spec(h)
                .updates
                .env()
                .into_iter()
                .collect();
            if want.is_empty() {
                continue; // Another shape of switch, or a refusal: `marion_harness::probe`'s sweep.
            }
            let probe = version_command(Path::new("/bin/x"), h).unwrap();
            let got: Vec<(String, String)> = probe
                .command
                .get_envs()
                .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
                .collect();
            assert_eq!(got, want, "{h}");
        }
        let copilot = version_command(Path::new("/bin/copilot"), Harness::Copilot).unwrap();
        assert!(
            copilot
                .command
                .get_envs()
                .any(|(k, v)| k == "COPILOT_AUTO_UPDATE" && v == Some("false".as_ref())),
            "the case that was measured"
        );
    }

    /// **Doctor's probe past its budget is a named failure, and the next probe reads again.** The
    /// fake answers only once `answer` exists (a separate file): under a short budget it hangs, so
    /// the probe fails however loaded the machine is; with the flag it answers.
    #[test]
    fn the_doctor_probe_past_its_budget_fails_by_name_and_reads_again() {
        let dir = marion_testsupport::scratch("doctor-vprobe-budget");
        let fake = dir.join("claude");
        std::fs::write(
            &fake,
            "#!/bin/sh\n[ -f \"$(dirname \"$0\")/answer\" ] && { echo 1.0.0; exit 0; }\nexec sleep 60\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut notes = Vec::new();
        let started = Instant::now();
        assert_eq!(
            read_version_within(
                &fake,
                Harness::ClaudeCode,
                &mut notes,
                Duration::from_millis(200)
            ),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(30), "{notes:?}");
        assert!(
            notes
                .iter()
                .any(|n| n.contains("did not answer within 200ms")),
            "{notes:?}"
        );
        std::fs::write(dir.join("answer"), "").unwrap();
        let mut notes = Vec::new();
        assert_eq!(
            read_version_within(
                &fake,
                Harness::ClaudeCode,
                &mut notes,
                Duration::from_secs(300)
            )
            .as_deref(),
            Some("1.0.0"),
            "{notes:?}"
        );
    }

    /// **Doctor's probe carries every shape of switch too** — the same fake the spawn probe's
    /// test uses, read through `read_version`: an Env row and a Pair row on the row's own flag. (No
    /// shipped row takes a Document switch since the gemini CLI row was retired; `probe`'s own
    /// test holds that shape on a synthetic row.)
    #[test]
    fn the_doctor_probe_carries_every_shape_of_switch() {
        use crate::run::version_fake;
        for h in [Harness::ClaudeCode, Harness::Codex] {
            let dir = marion_testsupport::scratch(&format!("doctor-vprobe-{h}"));
            let (watch, want) = version_fake::switch_evidence(h);
            let watch: Vec<&str> = watch.iter().map(String::as_str).collect();
            let fake = version_fake::write(&dir, "harness", "9.9.9", &watch);
            let mut notes = Vec::new();
            assert_eq!(
                read_version_within(&fake, h, &mut notes, Duration::from_secs(300)).as_deref(),
                Some("9.9.9"),
                "{h}: {notes:?}"
            );
            let probes = version_fake::probes(&dir);
            assert_eq!(probes.len(), 1, "{h}: {probes:?}");
            for line in &want {
                assert!(
                    probes[0].contains(line),
                    "{h}: no {line:?} in {:?}",
                    probes[0]
                );
            }
        }
    }

    /// **The summary opens with the machine's own checks**, and one failing check makes the
    /// overall verdict no, however many harnesses answered.
    #[test]
    fn the_summary_opens_with_the_environment_checks_and_a_failure_fails_it() {
        use crate::preflight::{Check, Level};
        let rows = [row(Harness::Codex, Some("0.147.0"), &[], None)];
        let ok = [Check {
            level: Level::Ok,
            text: "macOS".into(),
        }];
        let v = verdict(&rows, &ok);
        assert!(v.starts_with("summary\n  ok: macOS\n  codex"), "{v}");
        assert!(v.contains("overall: ready: yes"), "{v}");
        let failed = [Check {
            level: Level::Fail,
            text: "state dir /s is not writable".into(),
        }];
        let v = verdict(&rows, &failed);
        assert!(v.contains("  FAIL: state dir /s is not writable\n"), "{v}");
        assert!(
            v.trim_end()
                .ends_with("overall: ready: no (1 of 1 ready, 1 check failed)"),
            "{v}"
        );
    }

    /// A sweep runs nothing installed on this machine: a harness must not run only because a
    /// sweep reached its row. Every row (`None`) finds no binary at all, and it asserts what marion
    /// publishes. The protocol row is a sweep too, of every agent in `acp::AGENTS` (`probe`), and
    /// finds [`acp_stub_path`]'s stand-ins. A test about one other harness names it, and probes
    /// this process's own `PATH`.
    fn caps_rows(harness: Option<Harness>) -> Vec<Row> {
        let stubs = (harness == Some(Harness::Acp))
            .then(|| marion_testsupport::scratch("doctor-acp-stub-path"));
        run(&Options {
            mode: ProbeMode::Capabilities,
            harness,
            model: None,
            acp_command: None,
            path: match (harness, &stubs) {
                (None, _) => Some(std::ffi::OsString::new()),
                (_, Some(dir)) => Some(acp_stub_path(dir)),
                (Some(_), None) => None,
            },
        })
    }

    /// A `PATH` of one scratch directory holding, under every program an `acp::AGENTS` row runs, a
    /// stand-in that answers `initialize` as `stub-<program> 0.0.0` and nothing else. Alternate
    /// programs advertise `loadSession`, so the rows differ only by what each agent said.
    fn acp_stub_path(dir: &Path) -> std::ffi::OsString {
        let mut programs: Vec<&str> = acp::AGENTS.iter().map(|a| a.argv[0]).collect();
        programs.sort_unstable();
        programs.dedup();
        for (i, program) in programs.iter().enumerate() {
            let body = format!(
                "#!/bin/sh\n\
                 IFS= read -r line\n\
                 id=$(printf '%s\\n' \"$line\" | grep -o '\"id\":[0-9]*' | head -n 1 | cut -d: -f2)\n\
                 printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"protocolVersion\":{version},\
                 \"agentInfo\":{{\"name\":\"stub-{program}\",\"version\":\"0.0.0\"}},\
                 \"agentCapabilities\":{{\"loadSession\":{load}}}}}}}\\n' \"$id\"\n\
                 cat >/dev/null\n",
                version = acp::PROTOCOL_VERSION,
                load = i % 2 == 0,
            );
            marion_testsupport::write_executable(&dir.join(program), body);
        }
        dir.as_os_str().to_owned()
    }

    /// `marion doctor --harness opencode` against a stub `opencode` that answers `--version` as
    /// `opencode v{version}` and anything else as an ACP agent answering `initialize`, so the rows
    /// depend on the release stated here, never on the one installed.
    fn opencode_rows(scratch: &str, version: &str) -> Vec<Row> {
        let dir = marion_testsupport::scratch(scratch);
        let path = acp_stub_path(&dir);
        let acp = std::fs::read_to_string(dir.join("opencode")).unwrap();
        let answer = format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'opencode v{version}'; exit 0; }}\n"
        );
        let body = acp.replacen("#!/bin/sh\n", &answer, 1);
        marion_testsupport::write_executable(&dir.join("opencode"), body);
        run(&Options {
            mode: ProbeMode::Capabilities,
            harness: Some(Harness::OpenCode),
            model: None,
            acp_command: None,
            path: Some(path),
        })
    }

    /// **A row describes the lane its release launches on.** opencode 2.x runs a headless node
    /// through `opencode acp` (`run::on_headless_lane`), so doctor's node row for a 2.x binary is
    /// that agent's, refined by its `initialize`, and says so; a 1.x binary's is `opencode run`'s
    /// launch-only one. The pane row stays opencode's own either way.
    #[test]
    fn a_node_row_shows_the_lane_its_installed_release_launches_on() {
        let own = surfaces_at(Harness::OpenCode, SurfaceRole::Node).unwrap();
        let acp_node = surfaces_at(Harness::Acp, SurfaceRole::Node).unwrap();
        for (version, laned) in [("2.3.0", true), ("1.18.33", false)] {
            let rows = opencode_rows(&format!("doctor-lane-{version}"), version);
            let node = rows.iter().find(|r| r.role == SurfaceRole::Node).unwrap();
            let notes = &node.report.notes;
            assert_eq!(node.report.harness, Harness::OpenCode, "{version}");
            assert_eq!(label(node), "opencode", "{version}");
            assert_eq!(node.report.harness_version.as_deref(), Some(version));
            let said = notes.iter().any(|n| n.starts_with("headless lane:"));
            assert_eq!(said, laned, "{version}: {notes:?}");
            let expected = if laned { &acp_node } else { &own };
            assert_eq!(&node.surfaces, expected, "{version}");
            if laned {
                assert!(!node.capabilities.granted().is_empty(), "{notes:?}");
                assert!(
                    notes
                        .iter()
                        .any(|n| n.contains("refined by this agent's own")),
                    "{notes:?}"
                );
            }
            let pane = rows.iter().find(|r| r.role == SurfaceRole::Pane);
            assert_eq!(
                pane.map(|r| r.surfaces.clone()),
                surfaces_at(Harness::OpenCode, SurfaceRole::Pane),
                "{version}"
            );
        }
    }

    /// A `PATH` of one scratch directory holding a stub that exits 1 under every program a row
    /// launches, built-in and ACP agent alike: a sweep reaches every step a found binary unlocks
    /// and runs nothing real.
    fn stub_path(dir: &Path) -> std::ffi::OsString {
        use std::os::unix::fs::PermissionsExt;
        let programs = marion_harness::adapter::every()
            .into_iter()
            .filter_map(|h| marion_harness::adapter::harness_spec(h).program)
            .chain(acp::AGENTS.iter().map(|a| a.argv[0]));
        for program in programs {
            let stub = dir.join(program);
            std::fs::write(&stub, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        dir.as_os_str().to_owned()
    }

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    /// **The fifth agent, from the operator's own command.** `--acp-command` adds one ACP row to
    /// the table's, bound the generic way, and its capability column comes from that agent's own
    /// `initialize` — here the fake agent `tests/it_live/acp_child.rs` runs, so this spends nothing
    /// and proves the row is keyed on what the agent said (`fake-acp-agent 0.1.0`) rather than on
    /// any row marion carries. A selector with no program is refused at the flag.
    #[test]
    fn an_acp_command_gets_its_own_doctor_row_keyed_on_its_own_handshake() {
        if !marion_testsupport::on_path("python3") {
            eprintln!("skipped: `python3` is not installed");
            return;
        }
        let fake = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/acp/fake_acp_agent.py"
        );
        let command = format!("python3 {fake}");
        let opts = parse_args(&argv(&[
            "--capabilities",
            "--harness",
            "acp",
            "--acp-command",
            &command,
        ]))
        .unwrap();
        assert_eq!(
            opts.acp_command.as_ref().map(|b| b.argv().to_vec()),
            Some(vec!["python3".to_string(), fake.to_string()])
        );
        // The table's agents are probed too, so the `PATH` holds `python3` and nothing they run.
        let dir = marion_testsupport::scratch("doctor-acp-command-path");
        std::os::unix::fs::symlink(which("python3").unwrap(), dir.join("python3")).unwrap();
        let opts = Options {
            path: Some(dir.as_os_str().to_owned()),
            ..opts
        };
        let rows = run(&opts);
        assert_eq!(
            rows.len(),
            acp::AGENTS.len() + 1,
            "the table's rows, plus the one the operator named"
        );
        let generic = rows.last().unwrap();
        assert!(
            generic
                .report
                .notes
                .iter()
                .any(|n| n.contains("no refinement row")),
            "{:?}",
            generic.report.notes
        );
        assert_eq!(
            generic.report.harness_version.as_deref(),
            Some("fake-acp-agent 0.1.0"),
            "the row is keyed on the agent's own `initialize`: {}",
            render(&rows, &[])
        );
        assert_eq!(generic.surfaces, acp::surfaces());
        // Read off the same handshake, never off a table: the fake advertises no
        // `mcpCapabilities`, so it takes the one transport ACP requires of every agent.
        assert!(
            generic
                .report
                .notes
                .iter()
                .any(|n| n == "mcp transports advertised: stdio"),
            "{:?}",
            generic.report.notes
        );
        // An agent no row knows is the generic path, with nothing to say about identity; and
        // every table row that answered still answers as the agent it was measured as.
        for row in &rows {
            assert!(
                !row.report.notes.iter().any(|n| n.starts_with("identity")),
                "{:?}",
                row.report.notes
            );
        }

        for bad in ["", "   "] {
            let e = parse_args(&argv(&["--capabilities", "--acp-command", bad])).unwrap_err();
            assert!(e.contains("no program"), "{bad:?}: {e}");
        }
        assert!(
            parse_args(&argv(&["--capabilities", "--acp-command"]))
                .unwrap_err()
                .contains("--acp-command needs")
        );
    }

    /// **An agent that exits before answering is reported at once, in its own words.** S33 met
    /// two installed agents that print one line to stderr and exit at startup (`vtcode acp` with
    /// its ACP integration off, `fast-agent-acp` with no model configured); the probe used to wait
    /// out the whole 30 s handshake budget on each and then say "no answer", which names neither
    /// the cause nor the fix. The agent here is a two-line script doing exactly that.
    #[test]
    fn an_acp_agent_that_exits_before_answering_is_reported_at_once_with_its_stderr() {
        let dir = marion_testsupport::scratch("doctor-exit");
        let script = dir.join("exits-at-startup");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'integration is disabled; set X=1' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let opts = Options {
            mode: ProbeMode::Capabilities,
            harness: Some(Harness::Acp),
            model: None,
            acp_command: Some(acp::Binding::resolve(script.to_str().unwrap()).unwrap()),
            path: None,
        };
        let started = Instant::now();
        let rows = probe_one(Harness::Acp, &opts, opts.acp_command.as_ref());
        assert!(
            started.elapsed() < HANDSHAKE_BUDGET / 2,
            "waited {:?} on an agent that had already exited",
            started.elapsed()
        );
        let notes = &rows[0].report.notes;
        assert!(
            notes.iter().any(|n| n.starts_with("initialize: FAILED")
                && n.contains("exited before answering")
                && n.contains("integration is disabled; set X=1")),
            "{notes:?}"
        );
    }

    /// **A row measured answering `initialize` anonymously is probed under its own id**, by both
    /// steps that read a handshake: the capability read and the live turn's first step. The agent
    /// names no agent; selected as such a row it is read and marked, and bound any other way (a
    /// row that names itself, a bare command) the same answer is refused.
    #[test]
    fn an_anonymous_handshake_is_probed_as_the_row_selected_by_id() {
        let inv = Invocation {
            sandbox: None,
            inherit: None,
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                r#"read init; printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'; exec cat >/dev/null"#
                    .into(),
            ],
            env: vec![],
            env_remove: vec![],
            cwd: std::env::temp_dir(),
            model: None,
            session_mode: None,
        };
        let silent = acp::Agent {
            agent_info: "",
            ..acp::KILO
        };
        for (binding, read) in [
            (acp::Binding::refined(silent), true),
            (acp::Binding::refined(acp::KILO), false),
            (acp::Binding::resolve("/bin/sh").unwrap(), false),
        ] {
            let mut notes = Vec::new();
            let h = acp_handshake(
                Path::new("/bin/sh"),
                &inv,
                probe_tmp().unwrap(),
                Some(&binding),
                &mut notes,
            );
            assert_eq!(h.is_some(), read, "{notes:?}");
            let marked = "(names no agent: read as the row it was selected by)";
            assert_eq!(
                notes
                    .iter()
                    .any(|n| n.starts_with("initialize: kilo ") && n.contains(marked)),
                read,
                "{notes:?}"
            );

            let mut child =
                AcpChild::spawn(Path::new("/bin/sh"), &inv, probe_tmp().unwrap()).expect("sh");
            let mut trailing = Vec::new();
            let step = acp_initialize_step(&mut child, &binding, &mut trailing);
            child.finish();
            assert_eq!(step.is_ok(), read, "{step:?}");
            if read {
                assert_eq!(trailing, ["initialize: ok — kilo"]);
            } else {
                assert!(step.unwrap_err().1.contains("no `agentInfo.name`"));
            }
        }
    }

    /// **Cursor's row states its operator's risks, and its login refusal names the fix.** Its
    /// usage line says a budget is refused and each residual is a note; a row stating neither
    /// adds nothing. A `session/new` refused with Cursor's login code carries the hint beside the
    /// agent's own words, and only on that code and that row.
    #[test]
    fn cursors_notes_name_its_risks_and_its_login_refusal_names_the_fix() {
        let notes = agent_notes(&acp::CURSOR);
        assert!(
            notes[0].starts_with("usage: none over ACP")
                && notes[0].ends_with("a budget on it is refused"),
            "{notes:?}"
        );
        assert_eq!(notes.len(), 1 + acp::CURSOR.residuals.len(), "{notes:?}");
        assert!(notes[1..].iter().all(|n| n.starts_with("residual risk: ")));
        assert!(notes.iter().any(|n| n.contains("no cross-process lock")));
        assert!(notes.iter().any(|n| n.contains("CURSOR_AUTH_TOKEN")));
        assert!(agent_notes(&acp::KILO).is_empty());

        let inv = Invocation {
            sandbox: None,
            inherit: None,
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                r#"read init; read new; printf '%s\n' '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"Authentication required. Please run agent login first"}}'; exec cat >/dev/null"#
                    .into(),
            ],
            env: vec![],
            env_remove: vec![],
            cwd: std::env::temp_dir(),
            model: None,
            session_mode: None,
        };
        for (binding, hinted) in [
            (acp::Binding::refined(acp::CURSOR), true),
            (acp::Binding::refined(acp::KILO), false),
            (acp::Binding::resolve("agent acp").unwrap(), false),
        ] {
            let mut child =
                AcpChild::spawn(Path::new("/bin/sh"), &inv, probe_tmp().unwrap()).expect("sh");
            child.send(&acp::initialize_request(0));
            let (_, refused) =
                acp_session_step(&mut child, &binding, &std::env::temp_dir(), &mut Vec::new())
                    .expect_err("refused");
            child.finish();
            assert!(
                refused.contains("Please run agent login first"),
                "{refused}"
            );
            assert_eq!(
                refused.contains("; login: log in to Cursor yourself (`agent login`)"),
                hinted,
                "{}: {refused}",
                binding.selector()
            );
        }
        let other = acp::AcpError::Refused {
            code: -32603,
            message: "internal".into(),
        };
        assert_eq!(
            login_hint(&acp::Binding::refined(acp::CURSOR), &other),
            None
        );
    }

    /// **A probe runs the launch a node runs, documents included**: Hermes' borrowed-login switch
    /// lives in the managed document its variable names, so a probe that compiled the variable and
    /// wrote no document would run Hermes unguarded on the operator's login. The row is held, so
    /// its hold is lifted here to see the launch the measurement will unlock.
    #[test]
    fn a_probe_launch_writes_the_documents_its_launch_reads() {
        let adapter = marion_harness::adapter::DataAdapter::of(Box::leak(Box::new(
            marion_harness::spec::HarnessSpec {
                held: None,
                ..marion_harness::hermes::SPEC
            },
        )));
        let spec = probe_spec(None, McpDeclaration::None, None)
            .map(|spec| child_shaped(&adapter, spec))
            .unwrap();
        assert!(
            probe_launch(
                adapter_for_type(Harness::Hermes, None).unwrap().as_ref(),
                spec.clone()
            )
            .is_err()
        );
        let (inv, tmp) = probe_launch(&adapter, spec).unwrap();
        let dir = tmp.path().join("agent").join("managed");
        assert!(
            inv.env
                .contains(&("HERMES_MANAGED_DIR".into(), dir.display().to_string())),
            "{:?}",
            inv.env
        );
        let doc: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("config.yaml")).unwrap())
                .unwrap();
        assert_eq!(
            doc["auth"]["adopt_external_logins"],
            serde_json::json!(false)
        );
    }

    /// §8's filter *is* performed — it is the difference between spawning one real agent and four.
    #[test]
    fn the_harness_filter_narrows_what_is_probed() {
        let one = caps_rows(Some(Harness::Codex));
        assert!(one.iter().all(|r| r.report.harness == Harness::Codex));
        let all = caps_rows(None);
        let probed: BTreeSet<Harness> = all.iter().map(|r| r.report.harness).collect();
        assert_eq!(probed.len(), Harness::ALL.len(), "every harness is probed");
        assert!(
            all.len() > one.len(),
            "filtering to one harness must probe strictly fewer keys than probing all four"
        );
    }

    /// **The probe's client answers what an agent asks, and grants nothing.** A permission gets
    /// ACP's "no option taken" outcome and anything else a `-32601`, each on the request's own id,
    /// so an agent that asks mid-turn reports instead of stalling out the turn budget.
    #[test]
    fn the_probe_client_answers_every_request_and_grants_none() {
        use crate::rpc::Peer;
        let permission = ProbeClient.answer(&serde_json::json!({
            "jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": {}
        }));
        assert_eq!(permission["id"], 7);
        assert_eq!(permission["result"]["outcome"]["outcome"], "cancelled");
        let read = ProbeClient.answer(&serde_json::json!({
            "jsonrpc": "2.0", "id": "r", "method": "fs/read_text_file", "params": {"path": "/etc/hosts"}
        }));
        assert_eq!(read["id"], "r");
        assert_eq!(read["error"]["code"], -32601);
        assert!(read.get("result").is_none(), "{read}");
    }

    /// **The leak guard, against a process that ignores SIGINT.**
    ///
    /// §8 names this shape exactly — *"a binary that hangs on interrupt and a version too old are
    /// the same boolean and different problems"* — and an ACP agent is the shape: a stdio server
    /// that never closes stdout and never exits on its own. So there are **two** exits from
    /// `AcpChild` and both are checked: `finish`, which is the happy path, and `Drop`, which is
    /// every early return the handshake's error paths take. A probe that leaked one of these would
    /// leave it running for the life of the machine.
    ///
    /// Driven against `sh -c "trap '' INT; sleep 60"` rather than a real agent: the subject is
    /// marion's kill ladder, and a real agent that happened to honour SIGINT would make this pass
    /// without exercising the escalation at all.
    #[test]
    fn an_agent_that_ignores_the_interrupt_is_killed_by_both_exits() {
        fn alive(pid: i32) -> bool {
            unsafe { kill(pid, 0) == 0 }
        }
        let inv = Invocation {
            sandbox: None,
            inherit: None,
            program: "/bin/sh".into(),
            // It prints once the trap is installed, and the test waits for that line — without
            // it the SIGINT races the shell's own startup and lands on a process still running
            // under the default disposition, which is a test of nothing.
            args: vec!["-c".into(), "trap '' INT; echo ready; sleep 60".into()],
            env: vec![],
            env_remove: vec![],
            cwd: std::env::temp_dir(),
            model: None,
            session_mode: None,
        };
        // `finish` reports the escalation rather than swallowing it, and the process is gone.
        fn ready(c: &mut AcpChild) {
            let deadline = Instant::now() + Duration::from_secs(10);
            let announced = c
                .driver
                .settle_until(deadline, |d| (d.frame_count() > 0).then_some(()));
            assert!(announced.is_some(), "the shell never announced its trap");
        }

        let mut child =
            AcpChild::spawn(Path::new("/bin/sh"), &inv, probe_tmp().unwrap()).expect("sh");
        let pid = child.pid();
        ready(&mut child);
        assert!(alive(pid), "the premise: it started");
        assert!(
            !child.finish(),
            "a process that ignored SIGINT must not be reported as a clean termination"
        );
        assert!(!alive(pid), "pid {pid} outlived `finish`");

        // And the path that never reaches `finish` at all.
        let mut dropped =
            AcpChild::spawn(Path::new("/bin/sh"), &inv, probe_tmp().unwrap()).expect("sh");
        let pid = dropped.pid();
        ready(&mut dropped);
        assert!(alive(pid));
        drop(dropped);
        assert!(!alive(pid), "pid {pid} outlived the early return");
    }

    /// **§9's M5 second clause, in the thing an operator reads:** *"`marion doctor` reporting their
    /// differing capabilities"*.
    ///
    /// `Harness::ALL` gaining one `Acp` member would have produced one ACP row, and one row has
    /// nothing to differ from. So the ACP probe enumerates `acp::AGENTS`, and each row's capability
    /// column comes from **that agent's own live `initialize`** rather than from a table keyed on a
    /// harness name — which is the whole of §3.3's stage two.
    ///
    /// No installed agent runs: each finds [`acp_stub_path`]'s stand-in, which answers `initialize`
    /// in its own words, so every row is asserted to answer and the capability half always runs.
    /// **A held agent's binary is never started by a probe**, by id or as the operator's own
    /// command: the note says it is held and why, and no `initialize` was attempted.
    /// Mutation: probe a held, probed row as before.
    #[test]
    fn a_held_agent_is_not_probed_by_id_or_as_a_command() {
        for binding in [
            acp::Binding::refined(acp::AUGGIE),
            acp::Binding::resolve("/opt/homebrew/bin/auggie --acp").unwrap(),
        ] {
            let opts = Options {
                mode: ProbeMode::Capabilities,
                harness: Some(Harness::Acp),
                model: None,
                acp_command: Some(binding.clone()),
                path: None,
            };
            let rows = probe_one(Harness::Acp, &opts, Some(&binding));
            let notes = &rows[0].report.notes;
            let why = acp::AUGGIE.held.unwrap();
            assert!(
                notes.contains(&format!("binary: not probed, held: {why}")),
                "{}: {notes:?}",
                binding.selector()
            );
            assert!(
                !notes.iter().any(|n| n.starts_with("initialize")),
                "{notes:?}"
            );
        }
    }

    #[test]
    fn the_acp_agents_get_a_row_each_and_their_capabilities_differ() {
        let rows = caps_rows(Some(Harness::Acp));
        assert_eq!(
            rows.len(),
            acp::AGENTS.len(),
            "one row per agent — a single `acp` row cannot report *differing* capabilities"
        );
        for (row, agent) in rows.iter().zip(acp::AGENTS) {
            assert!(
                row.report
                    .notes
                    .iter()
                    .any(|n| n.starts_with(&format!("acp agent: `{}`", agent.id))),
                "an ACP row must name which agent it is about: {:?}",
                row.report.notes
            );
            assert_eq!(row.surfaces, marion_harness::acp::surfaces());
        }

        let answered: Vec<&Row> = rows
            .iter()
            .filter(|r| r.report.harness_version.is_some())
            .collect();
        let probed = acp::AGENTS
            .iter()
            .filter(|a| !matches!(a.reach, acp::Reach::Unprobed { .. }) && a.held.is_none())
            .count();
        assert_eq!(
            answered.len(),
            probed,
            "every stand-in answers `initialize`, and no held row is launched: {}",
            render(&rows, &[])
        );
        // The version on an ACP row is the **agent's** identity, not a binary's `--version`: that
        // is the middle third of §3.3's key arriving from the handshake.
        for r in &answered {
            let v = r.report.harness_version.as_deref().unwrap();
            assert!(
                v.contains(' '),
                "an ACP row keys on `<agentInfo.name> <version>`, not on a bare token: {v:?}"
            );
        }
        // **The rows differ, not merely exist.** S20 measured `opencode acp` advertising
        // `sessionCapabilities {close, fork, list, resume}` where another agent advertised none, so
        // a full set of answers whose capability columns were all equal would be a table keyed on
        // a name after all.
        assert!(
            answered
                .iter()
                .any(|r| r.capabilities != answered[0].capabilities),
            "every ACP row reports the same capabilities: {}",
            render(&rows, &[])
        );
    }

    /// **§3.3's key is three components, and this is the assertion that it is not two.**
    ///
    /// claude-code advertises `interrupt` and `permissions`. On its node surface —
    /// `Typed(StreamJson)` — both publish. On its pane surface — §3.4's `opaque`, which cannot
    /// address a turn — `permissions` is clipped and `interrupt` survives. So the two rows differ
    /// in exactly one component of the key and must not collapse into one another: a `run` that
    /// emitted one row per harness, or that keyed capabilities on `(harness, version)` and
    /// attached surfaces as a label, fails here.
    #[test]
    fn two_rows_differing_only_in_surface_do_not_collapse() {
        let rows = caps_rows(Some(Harness::ClaudeCode));
        let node = rows
            .iter()
            .find(|r| r.role == SurfaceRole::Node)
            .expect("a node row");
        let pane = rows
            .iter()
            .find(|r| r.role == SurfaceRole::Pane)
            .expect("claude-code declares a pane surface, so it has a second key");

        assert_eq!(node.report.harness, pane.report.harness, "same harness");
        assert_eq!(
            node.report.harness_version, pane.report.harness_version,
            "same version — the surface is the only component of the key that differs"
        );
        assert_ne!(node.surfaces, pane.surfaces, "and it does differ");
        assert_ne!(
            node.capabilities, pane.capabilities,
            "two keys that differ must be allowed to answer differently; collapsing them is the \
             sentence §9's M1 forbids"
        );

        // Named, so that a change which flips *which* capability differs cannot pass by still
        // being merely unequal.
        assert!(node.capabilities.permissions, "S9 measured the round-trip");
        assert!(
            !pane.capabilities.permissions,
            "a pane cannot address a turn, so a permission request has no channel back to marion"
        );
        assert!(
            node.capabilities.interrupt && pane.capabilities.interrupt,
            "S11 measured interrupt over a real pty; the clip must be specific, not a blanket"
        );

        // And the operator reads the difference rather than inferring it.
        let out = render(&rows, &[]);
        assert!(out.contains("[node]") && out.contains("[pane]"), "{out}");
    }

    /// **No row's lines contradict each other on interrupt and steer**: a row whose abort line
    /// names a verb for its shape (not "killed at once") does not list `interrupt` as unmeasured,
    /// on every row doctor prints — the ACP agents' rows (opencode 2.x's headless lane among them)
    /// were the ones that did, beside a `session/cancel` abort and a measured `session/prompt`
    /// delivery, which now publish `interrupt` and `steer`.
    #[test]
    fn no_rows_abort_line_contradicts_its_capability_lines() {
        let rows: Vec<Row> = caps_rows(None)
            .into_iter()
            .chain(caps_rows(Some(Harness::Acp)))
            .collect();
        let mut channelled = 0;
        for r in &rows {
            let line = |prefix: &str| {
                r.report
                    .notes
                    .iter()
                    .find(|n| n.starts_with(prefix))
                    .cloned()
                    .unwrap_or_default()
            };
            let abort = line("abort: ");
            let (headless, interactive) = abort
                .trim_start_matches("abort: headless ")
                .split_once(", interactive ")
                .unwrap_or_default();
            let verb = match r.role {
                SurfaceRole::Node => headless,
                SurfaceRole::Pane => interactive,
            };
            let unmeasured = line("not measured on this surface: ");
            if !verb.is_empty()
                && !verb.starts_with("none")
                && Capabilities::ceiling(&r.surfaces).interrupt
            {
                channelled += 1;
                assert!(
                    r.capabilities.interrupt && !unmeasured.contains("interrupt"),
                    "{} [{}]: {abort} beside {unmeasured}",
                    r.report.harness.cli_name(),
                    r.role.as_str()
                );
            }
        }
        assert!(
            channelled > 0,
            "no row has a channel abort, so this checked nothing"
        );
        let acp: Vec<&Row> = rows
            .iter()
            .filter(|r| r.report.harness == Harness::Acp && r.role == SurfaceRole::Node)
            .collect();
        assert!(!acp.is_empty());
        for r in acp {
            assert!(
                r.capabilities.steer && r.capabilities.interrupt,
                "an ACP node is steered with session/prompt and cancelled with session/cancel: \
                 {:?}",
                r.capabilities.granted()
            );
        }
    }

    /// The pane row is the *same binary at a different key*, not a second contract test — so it
    /// must not inherit a verdict for an invocation it never named.
    #[test]
    fn a_pane_row_does_not_inherit_the_node_rows_adapter_verdict() {
        let rows = run(&Options {
            mode: ProbeMode::Adapter,
            harness: Some(Harness::ClaudeCode),
            model: None,
            acp_command: None,
            path: None,
        });
        let pane = rows
            .iter()
            .find(|r| r.role == SurfaceRole::Pane)
            .expect("a pane row");
        assert!(
            pane.report.adapter_check.is_none(),
            "`compile_pane` produces different argv; a verdict copied onto this row would report \
             a check against a launch it never saw"
        );
        assert!(
            pane.report
                .notes
                .iter()
                .any(|n| n.contains("adapter check: NOT RUN on this surface")),
            "and it says so, rather than being silently absent"
        );
    }

    /// §3.3's ceiling rule, asserted on what `doctor` actually publishes rather than on
    /// `static_caps` in isolation. A row that claimed a capability its surface cannot carry would
    /// grey in an action that then fails — §3.3's *degrade visibly* run backwards.
    #[test]
    fn no_row_publishes_a_capability_above_its_surfaces_ceiling() {
        for r in caps_rows(None) {
            let ceiling = Capabilities::ceiling(&r.surfaces);
            assert!(
                r.capabilities.is_at_or_below(&ceiling),
                "{} [{}] published {:?}, above its surface ceiling {:?}",
                r.report.harness,
                r.role.as_str(),
                r.capabilities.granted(),
                ceiling.granted()
            );
        }

        // The general assertion above passes vacuously if nothing ever over-claims, so pin a row
        // where `advertised` genuinely sits above the ceiling and the meet is what clips it. S31:
        // `opencode run --session` continues a session on 1.18.32, and `opencode run` is
        // `LaunchOnly`. (codex was this row until its node moved to app-server, which carries it.)
        let v = "1.18.32";
        assert!(
            marion_harness::advertised(Harness::OpenCode, v).resume,
            "the software can; this is the half that must stay true for the clip to mean anything"
        );
        let node = opencode_rows("doctor-ceiling-opencode", v)
            .into_iter()
            .find(|r| r.role == SurfaceRole::Node)
            .expect("a node row");
        assert!(
            !node.capabilities.resume,
            "and the surface is what says it cannot — doctor publishes \"opencode on this \
             surface cannot\", never \"opencode cannot\""
        );
    }

    /// A version marion could not read must be *reported as undetermined*, never omitted and never
    /// guessed. `advertised` compares numerically, so a guess here would publish a capability
    /// marion has not measured — and an omission would let a reader supply their own guess.
    #[test]
    fn an_undetermined_version_is_reported_as_such_and_never_stands_in_for_a_measurement() {
        // `advertised`'s side: nothing marion cannot parse may clear a measured floor.
        for unreadable in ["", "unknown", "0.146", "latest"] {
            assert!(
                !marion_harness::advertised(Harness::Codex, unreadable).resume,
                "{unreadable:?} is not a version marion has measured"
            );
        }

        // The key's side, on the surface where a clip would otherwise hide the guess. `codex exec
        // --json` is `LaunchOnly`, so `resume` is false there whatever the version says; an
        // app-server surface is where the version alone decides, and it is where a fallback that
        // keyed "unread" as latest would publish a capability nobody measured.
        let addressable = ExecutionSurfaces::headless(marion_harness::TypedKind::AppServer);
        assert!(
            static_caps(Harness::Codex, "0.147.0", &addressable).resume,
            "the surface carries it and the software has it — so this row can tell the two \
             fallback directions apart"
        );
        assert!(
            !static_caps(Harness::Codex, keyed_version(None), &addressable).resume,
            "an unread version must key below every measured floor, never at or above one"
        );

        // And the report's side: the row prints the words rather than an empty column.
        let mut row = caps_rows(Some(Harness::Codex)).remove(0);
        row.report.harness_version = None;
        let out = render(&[row], &[]);
        assert!(
            out.contains("version undetermined"),
            "an unread version must be named in the header, not left blank: {out}"
        );
        assert!(
            !out.contains("codex  ["),
            "and not rendered as an empty slot a reader fills in themselves: {out}"
        );
    }

    /// The load-bearing half of the version-without-a-model answer: opencode and a canned copilot
    /// make an explicit model a MUST at `compile`, and marion may not choose one (§6.4). The
    /// placeholder exists so those can still be *named and version-read*, and it is only honest as long as
    /// no process is ever started from a spec carrying it.
    #[test]
    fn the_placeholder_model_never_reaches_a_spec_anything_is_launched_from() {
        // The one spec a process is started from refuses to exist without a real model...
        assert!(
            probe_spec_with_prompt(None).is_none(),
            "no model, no live turn — a version probe may not be paid for with an invented model"
        );
        // ...and when it does exist it carries the operator's model, not the placeholder.
        let spec = probe_spec_with_prompt(Some("gpt-5".into())).expect("a real model was given");
        assert_eq!(spec.model.as_deref(), Some("gpt-5"));
        assert_ne!(spec.model.as_deref(), Some(PLACEHOLDER_MODEL));
        assert_eq!(spec.prompt, MICRO_PROMPT, "and it is the prompt that runs");

        // The placeholder is confined to the specs that launch nothing, and it is not mistakable
        // for a model id any provider would route.
        assert_eq!(
            probe_spec(None, McpDeclaration::None, None)
                .unwrap()
                .model
                .as_deref(),
            Some(PLACEHOLDER_MODEL)
        );
        assert!(
            PLACEHOLDER_MODEL.starts_with("marion-doctor/"),
            "it must read as marion's own placeholder, never as a vendor model"
        );
    }

    /// The whole point of the placeholder, measured end to end: the two adapters that require a
    /// model still report a version, and they report a *read* one rather than a claimed one.
    #[test]
    fn a_harness_that_requires_a_model_still_reports_a_version_without_one() {
        for h in [
            Harness::OpenCode,
            Harness::Copilot,
            Harness::Goose,
            Harness::Cline,
            Harness::Qwen,
            Harness::Pi,
        ] {
            let rows = caps_rows(Some(h));
            let notes = rows[0].report.notes.join("\n");
            assert!(
                notes.contains("binary:"),
                "{h}: the program name must be readable off a compiled argv without a model:\n\
                 {notes}"
            );
            // Either it was read, or it says why not. What is forbidden is silence.
            let named = rows[0].report.harness_version.is_some()
                || notes.contains("version: FAILED")
                || notes.contains("not found on $PATH");
            assert!(named, "{h}: neither a version nor a reason:\n{notes}");
            if let Some(v) = &rows[0].report.harness_version {
                assert_eq!(
                    version_token(v).as_deref(),
                    Some(v.as_str()),
                    "{h}: a published version must be one `advertised` can parse"
                );
            }
        }
    }

    /// §9's M1 sentence, in the thing an operator actually reads. Every row names its surfaces, and
    /// no row says "cannot resume" without saying on what.
    #[test]
    fn every_row_names_the_surfaces_its_capability_answer_is_keyed_on() {
        let rows = caps_rows(None);
        let out = render(&rows, &[]);
        for r in &rows {
            let stage_one = static_caps(
                r.report.harness,
                r.report.harness_version.as_deref().unwrap_or(""),
                &r.surfaces,
            );
            match r.report.harness {
                // §3.3 has two stages, and ACP is the row where the second one runs: a live
                // `initialize` narrows the protocol's static set to the agent that answered. So
                // what doctor publishes is *at or below* stage one, never beside it — a parallel
                // table would be the thing that could sit above it.
                Harness::Acp => assert!(
                    r.capabilities.is_at_or_below(&stage_one),
                    "acp published {:?}, which is not a narrowing of stage one {:?}",
                    r.capabilities.granted(),
                    stage_one.granted()
                ),
                _ => assert_eq!(
                    r.capabilities, stage_one,
                    "doctor must publish `static_caps` on its own key, not a parallel table"
                ),
            }
            assert!(
                r.report
                    .notes
                    .iter()
                    .any(|n| n.starts_with(&format!("surfaces ({}):", r.role.as_str()))),
                "{} [{}] published a capability answer without naming the surfaces it is keyed on",
                r.report.harness,
                r.role.as_str()
            );
            assert!(
                r.report.adapter_check.is_none(),
                "--capabilities runs no micro-contract, and \"did not run\" must not decay to false"
            );
        }
        for h in Harness::ALL {
            assert!(
                out.contains(&format!("\n{} ", h.cli_name())) || out.starts_with(h.cli_name()),
                "{h} is missing from the report"
            );
        }
        assert!(
            !out.lines().any(|l| l.starts_with("claude-code ")),
            "a row names Claude Code as a person types it: {out}"
        );
    }

    /// **A probe's own omissions must never be printed in the column that reports the operator's
    /// binary.**
    ///
    /// This caught a real one. `probe_ctx` left `ready_file` as `None`, so claude-code's
    /// `compile` — which requires the §6.1 step 8 readiness marker every real spawn supplies —
    /// returned `MissingInput`, and `--try` printed `declaration: FAILED` and exited non-zero
    /// against a perfectly good `claude`. §8's argument for this mode is that a probe says *why* a
    /// harness is unusable; "marion did not fill in its own spec" is not a fact about the harness,
    /// and as a CI gate it is a false red.
    #[test]
    fn the_probes_own_spec_is_complete_enough_for_every_adapter_to_compile() {
        let ctx = probe_ctx();
        for h in Harness::ALL {
            // `acp` is the one harness whose spec needs a *row-specific* field: which agent. The
            // probe fills it per row (`probe`), so the sweep does too — a shared spec here would
            // assert about a launch the probe never builds.
            for agent in match h {
                Harness::Acp => acp::AGENTS
                    .iter()
                    .map(|a| Some(acp::Binding::refined(*a)))
                    .collect(),
                _ => vec![None],
            } {
                let agent = agent.as_ref();
                // Bound the way `probe_one` binds it: the spec names an agent, so the adapter must
                // too, or this sweep asserts about a pairing no probe ever builds.
                let a = adapter_for_type(h, agent.map(acp::Binding::selector)).unwrap();
                let spec = child_shaped(
                    &*a,
                    probe_spec(None, McpDeclaration::Marion, agent).expect("a spec"),
                );
                let inv = a.compile(&spec, &ctx).unwrap_or_else(|e| {
                    panic!(
                        "{h}: the probe handed the adapter a spec no real spawn would build — this \
                     would print as a finding about the installed binary: {e}"
                    )
                });
                let files = a
                    .config_files(&spec, &ctx)
                    .unwrap_or_else(|e| panic!("{h}: {e}"));
                let written: Vec<PathBuf> = files.into_iter().map(|(p, _)| p).collect();
                // A refusal that names the **agent** is not the probe's spec being incomplete — it
                // is the answer, and `marion doctor` prints it as one. Only that shape is
                // tolerated here; anything else still fails the sweep.
                let session = match a.session_declaration(&spec, &ctx) {
                    Ok(v) => v,
                    Err(e) => {
                        assert!(
                            matches!(e, marion_harness::HarnessError::AcpAgent(_))
                                && agent.is_some_and(|ag| e.to_string().contains(ag.selector())),
                            "{h}: {e}"
                        );
                        continue;
                    }
                };
                assert!(
                    a.mcp_route(&spec)
                        .verify(&written, &inv, session.as_ref())
                        .is_ok(),
                    "{h}: the declaration route the adapter promises must be taken by what the probe \
                 compiles, or the probe reports its own gap as a missing bridge"
                );
            }
        }
    }

    /// `--try` is §8's CI gate, so a PASS must mean the binary passed and not that no step
    /// ran. Every row reaches a verdict against a stub of its binary, and no verdict is reached
    /// by way of a step that failed for want of something marion should have supplied.
    #[test]
    fn no_adapter_verdict_is_decided_by_the_probes_own_missing_input() {
        let dir = marion_testsupport::scratch("doctor-stub-path");
        for r in run(&Options {
            mode: ProbeMode::Adapter,
            harness: None,
            model: None,
            acp_command: None,
            path: Some(stub_path(&dir)),
        }) {
            let notes = r.report.notes.join("\n");
            assert!(
                !notes.contains("declaration: FAILED — compile:"),
                "{} [{}] failed to compile the probe's spec; that is marion's gap, not the \
                 binary's:\n{notes}",
                r.report.harness,
                r.role.as_str()
            );
        }
    }

    /// **`--try` on a held row launches nothing**: the contract is refused in the row's words, and
    /// the binary is run for its version alone. A stub that logs its arguments stands in for it.
    #[test]
    fn try_refuses_a_held_row_and_only_reads_its_version() {
        let dir = marion_testsupport::scratch("doctor-held-try");
        let log = dir.join("ran.log");
        let mut held = Vec::new();
        for h in Harness::ALL {
            let row = marion_harness::adapter::harness_spec(h);
            let (Some(why), Some(program)) = (row.held, row.program) else {
                continue;
            };
            held.push(h.as_str());
            let _ = std::fs::remove_file(&log);
            marion_testsupport::write_executable(
                &dir.join(program),
                format!("#!/bin/sh\necho \"$*\" >> '{}'\nexit 1\n", log.display()),
            );
            let rows = run(&Options {
                mode: ProbeMode::Adapter,
                harness: Some(h),
                model: None,
                acp_command: None,
                path: Some(dir.as_os_str().to_owned()),
            });
            let notes = rows[0].report.notes.join("\n");
            assert!(
                notes.contains(&format!("micro-contract: REFUSED — {why}")),
                "{h}:\n{notes}"
            );
            assert_eq!(rows[0].report.adapter_check, Some(false), "{h}");
            let ran = std::fs::read_to_string(&log).unwrap_or_default();
            assert!(
                ran.lines().all(|l| l == "--version"),
                "{h}: ran more than its version: {ran}"
            );
        }
        assert_eq!(held, ["hermes"], "the held rows, by name");
    }

    /// The two names §8 requires and this probe cannot honour must appear as refusals, on every
    /// `--try` report, in the same place a failure would appear.
    #[test]
    fn the_checks_this_probe_cannot_run_are_named_rather_than_omitted() {
        if !marion_testsupport::harness_available("claude") {
            return;
        }
        let rows = run(&Options {
            mode: ProbeMode::Adapter,
            harness: Some(Harness::ClaudeCode),
            model: None,
            acp_command: None,
            path: None,
        });
        let notes = rows[0].report.notes.join("\n");
        assert!(
            notes.contains("keystroke-injection submit: NOT RUN"),
            "§8 requires it; a probe that omits it reads as having passed it:\n{notes}"
        );
        assert!(
            !notes.contains('§'),
            "the operator has no design doc to look a section up in:\n{notes}"
        );
        assert!(
            notes.contains("live turn: NOT RUN"),
            "claude-code's typed plane writes its prompt after launch; that is `duplex`'s \
             protocol, not a probe's:\n{notes}"
        );
        assert!(
            rows[0].report.adapter_check.is_some(),
            "--try always reaches a verdict, even when steps were skipped"
        );
    }

    /// **A row from a file is described by its source, its digest, what it declares none of and its
    /// last conformance result** — and an edit since load, a stale result, or a failed admission is
    /// said in so many words.
    #[test]
    fn a_row_files_notes_say_where_it_came_from_and_what_conformance_found() {
        use marion_harness::row_file::{Layer, Source, admission_path};
        let dir = marion_testsupport::scratch("doctor-row-notes");
        let path = dir.join("tb8-doc.toml");
        std::fs::write(&path, "row text").unwrap();
        let sha256 = marion_harness::sha256_hex(b"row text");
        let source = Source {
            path: path.clone(),
            layer: Layer::User,
            sha256: sha256.clone(),
        };
        let h = Harness::load("tb8-doc").unwrap();
        let mut spec = *marion_harness::adapter::harness_spec(Harness::Qwen);
        spec.updates = marion_harness::spec::UpdatePolicy::None {
            note: "searched `--help`",
        };
        let state = dir.join("state");
        let notes = |v: Option<&str>| row_file_notes(h, &source, &spec, v, Some(&state)).join("\n");

        let first = notes(Some("1.0.0"));
        assert!(
            first.contains(&format!(
                "row: from {} (yours), sha256 {}",
                path.display(),
                &sha256[..12]
            )),
            "{first}"
        );
        assert!(
            first.contains("declared none: updates: searched `--help`"),
            "{first}"
        );
        assert!(
            first.contains("conformance: never run against 1.0.0"),
            "{first}"
        );
        assert!(!first.contains("WARNING"), "{first}");

        let record = admission_path(&state, "tb8-doc", "1.0.0");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        std::fs::write(
            &record,
            serde_json::json!({"admitted": false, "sha256": sha256, "why": ["P-tools FAIL (must PASS)"]})
                .to_string(),
        )
        .unwrap();
        assert!(
            notes(Some("1.0.0"))
                .contains("conformance: NOT admitted on 1.0.0: P-tools FAIL (must PASS)"),
            "{}",
            notes(Some("1.0.0"))
        );
        std::fs::write(
            &record,
            serde_json::json!({"admitted": true, "sha256": "an older text"}).to_string(),
        )
        .unwrap();
        assert!(
            notes(Some("1.0.0")).contains("admitted on 1.0.0, against an earlier text of the row"),
            "{}",
            notes(Some("1.0.0"))
        );

        std::fs::write(&path, "edited").unwrap();
        assert!(
            notes(None).contains("has changed since this process loaded it"),
            "{}",
            notes(None)
        );
    }
}

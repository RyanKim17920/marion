//! **§9's M2 criterion 3, second half: *"and no untracked live process."***
//!
//! `restart.rs` answers what the *journal* shows marion decided, and refuses to look at a process
//! at all — read its module doc, the refusal is the design. This module is the other half: given a
//! tree that `restart` has already judged, it asks the world whether any node marion is **not**
//! attached to still has a process running.
//!
//! # Why the answer has three values and not two
//!
//! The obvious shape is a predicate: *are there untracked live processes, yes or no?* Marion cannot
//! honestly compute that today, and a boolean would have to lie in one direction or the other.
//!
//! A pid alone answers *"is something wearing this number"*, which is not the question. The
//! question is *"is the process this journal is about still running"*, and after a supervisor crash
//! of unknown duration those differ: the kernel recycles pids. A boolean forces every ambiguous
//! node into `gone` (a false clean bill of health, which is the silent-degradation shape §12 exists
//! to refuse) or into `alive` (a false alarm that would have an operator hunting a process that
//! died last week).
//!
//! So the reading is [`Resolution`]: **alive-and-ours**, **gone**, or **cannot-tell** — and
//! cannot-tell is *named*, carries *why*, and **blocks the claim** rather than being quietly
//! counted as either neighbour. [`Audit::claim`] is correspondingly three-valued.
//!
//! # What makes a definite answer possible at all
//!
//! [`StartId`] — an opaque, platform-tagged process start identity, compared only for equality.
//! With one recorded beside the pid, three of the four cases become definite:
//!
//! | recorded | the kernel now says | resolution |
//! |---|---|---|
//! | any | no process wears that pid | **gone** |
//! | `Some(r)` | a process wears it, start id `r` | **alive and ours** |
//! | `Some(r)` | a process wears it, start id **not** `r` | **gone** — the pid was recycled |
//! | `None` | a process wears it | **cannot tell** |
//!
//! The last row is the whole of marion's remaining gap, and it is the row every node in a journal
//! written before `Spawned` carried a start id falls into.
//!
//! # The read is cheap, and that matters for where it can be called
//!
//! Measured on darwin: `sysctl(KERN_PROC_PID)` costs **15.2 µs**; `ps -o lstart=` costs
//! **4.35 ms and a fork** — about 285× more. A `ps` fork also sits badly with the boundary
//! `Cargo.toml` draws around `marion-testsupport` shelling out to `git` and `ps`: that is sanctioned
//! for a test helper and not for the spawn path. So this reads the kernel directly, through the
//! same `unsafe extern "C"` device `serve.rs` already uses for `getuid`/`getpeereid`. Linux reads
//! one line of `/proc/<pid>/stat`, which is the same order of cost and no fork.
//!
//! # Which platforms can answer at all
//!
//! macOS and Linux, and nowhere else. Both arms are measured — see `read_impl` — and every other
//! platform refuses by name, so a `cannot-tell` there blocks the claim rather than pretending to
//! satisfy it. The Linux arm was a refusal until it was measured, and the table above was
//! unreachable on that platform for as long as it was: every node resolved to `cannot tell`
//! whatever the journal recorded.
//!
//! # `marion_testsupport::liveness` is a different question
//!
//! It reads `ps -o stat=` and answers alive/gone/zombie. That is *liveness*, and this module needs
//! *identity*; a zombie is alive to `kill(pid, 0)` and gone to anyone waiting for work to happen.
//! Neither answers "is this the same process". They are not interchangeable and neither replaces
//! the other.
//!
//! [`Resolution`]: crate::procid::Resolution
//! [`Audit::claim`]: crate::procid::Audit::claim
//! [`StartId`]: marion_core::node::StartId

use marion_core::contract::AgentId;
use marion_core::node::StartId;
use marion_core::registry::Replay;

/// What the kernel could tell marion about one pid.
///
/// Three values for the reason the module doc gives, and the third is not an error type: *"marion
/// could not ask"* is a fact about marion, and folding it into "no such process" is precisely the
/// false clean bill of health this module exists to refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// A process wears this pid and started with this identity.
    Id(StartId),
    /// The kernel says no process wears this pid. On macOS this is a **successful** `sysctl` that
    /// returned zero bytes, not an error — measured; a reader that only checked the return code
    /// would call a dead pid unreadable and lose the one definite answer available without a
    /// recorded identity.
    NoSuchProcess,
    /// marion could not ask, and says why in its own voice.
    Unavailable(String),
}

/// Why marion cannot say whether a node's process is still running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unprovable {
    /// A process wears the pid, but the journal recorded no [`StartId`] beside it, so marion cannot
    /// tell it from an unrelated process handed a recycled number. Every node journaled before
    /// `Spawned` carried a start id is this.
    NoRecordedIdentity,
    /// marion could not read a start identity at all — an unsupported platform, or a kernel that
    /// answered in a shape this build does not know.
    Unreadable(String),
}

/// Whether the process a node's journal names is still running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// A process wears the pid and carries the identity the journal recorded. This is an untracked
    /// live process: marion is not attached to it and it is still running.
    AliveAndOurs,
    /// Either nothing wears the pid, or what wears it is provably a different process.
    Gone,
    /// Named, and it blocks the claim. See [`Unprovable`].
    CannotTell(Unprovable),
}

/// **What marion's own record says about this node's process** — the half that decides whether a
/// live process is a leak or an expected survivor.
///
/// §9's *"no untracked live process"* is not *"no live process"*, and conflating them would make
/// the criterion unsatisfiable by design. §7.2 is explicit that `Orphaned` covers a process that
/// *"may be gone **or still running with marion no longer attached**"*, and a supervisor SIGKILL
/// leaves its children running on purpose — that is criterion 1. A running orphan is **on the
/// record**, enumerable, and offered to the operator to resolve.
///
/// What §11 item 30 actually calls an untracked live process is one *"reparented to pid 1, its
/// wall clock unenforced"* — a process nothing will ever attend to. §7.4 gives the same shape from
/// the other side (*"recoverable rather than producing an untracked live process"*), and §4.3's
/// note that *"losing a lifecycle record costs an untracked live process"* names the mechanism:
/// the record and the world disagree, so nobody is coming.
///
/// So the two standings are judged differently, and [`Audit::claim`] says how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// marion's record says this node is over — an observed exit, or a confirmed reap. If its
    /// process is nevertheless alive, **nothing in marion will ever attend to it**: no timeout is
    /// being enforced, no reaper is watching, and no restart will offer it for resolution, because
    /// as far as every reader of the journal is concerned it is finished. That is the leak.
    MarionSaysFinished,
    /// Marion is not attached, and **says so** — orphaned, an unresolved reap intent, an abort
    /// over a live spawn. A live process here is expected and tracked; §7.2 hands it to the
    /// operator.
    NotAttached,
}

/// One node with a process on the record, and what could be established about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub agent_id: AgentId,
    pub pid: i32,
    pub standing: Standing,
    pub resolution: Resolution,
}

impl Resolved {
    /// A live process that marion's record does not account for as live — §9's leak.
    pub fn is_untracked_and_live(&self) -> bool {
        self.resolution == Resolution::AliveAndOurs && self.standing == Standing::MarionSaysFinished
    }
}

/// §9's *"no untracked live process"*, as the three answers marion can actually give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// Every process on the record was resolved definitely, and none of them is a process marion
    /// believes finished. The criterion holds.
    Holds,
    /// At least one process is running that marion's record says is finished. Nothing will attend
    /// to it — no timeout, no reaper, and no restart will offer it for resolution. The criterion
    /// **fails**, and these are the processes.
    Fails(Vec<Resolved>),
    /// No node was shown alive, but at least one could not be decided — so *"no untracked live
    /// process"* is unproven rather than true. **Never rounded up to [`Claim::Holds`]**: that
    /// rounding is the entire failure mode this type exists to prevent.
    CannotBeMade(Vec<Resolved>),
}

/// Every node marion is not attached to, resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audit {
    pub resolved: Vec<Resolved>,
}

impl Audit {
    /// The nodes whose process is still running and is provably the one the journal names —
    /// **whatever their standing**. An expected survivor and a leak are both here; use
    /// [`Audit::untracked_and_live`] for the ones that are §9's failure.
    pub fn alive(&self) -> Vec<&Resolved> {
        self.filter(|r| matches!(r.resolution, Resolution::AliveAndOurs))
    }

    /// The leaks: alive, and marion's record says finished.
    pub fn untracked_and_live(&self) -> Vec<&Resolved> {
        self.filter(Resolved::is_untracked_and_live)
    }

    /// The nodes marion cannot decide, which are what stands between this and a claim.
    pub fn cannot_tell(&self) -> Vec<&Resolved> {
        self.filter(|r| matches!(r.resolution, Resolution::CannotTell(_)))
    }

    pub fn gone(&self) -> Vec<&Resolved> {
        self.filter(|r| matches!(r.resolution, Resolution::Gone))
    }

    fn filter(&self, f: impl Fn(&Resolved) -> bool) -> Vec<&Resolved> {
        self.resolved.iter().filter(|r| f(r)).collect()
    }

    /// **Leaks first, then undecided, then holds** — and the order is the correctness argument.
    ///
    /// A proven leak must be reported as one even if other nodes are undecided; answering
    /// `CannotBeMade` over it would downgrade a fact to an open question. Only a run with no leak
    /// *and* nothing undecided is a pass.
    ///
    /// Note what is **not** a failure: a node marion says it is *not attached to* whose process is
    /// alive. That is `Orphaned` working — see [`Standing`] — and counting it would mean the
    /// criterion could never hold after the very SIGKILL it is stated about.
    pub fn claim(&self) -> Claim {
        let leaked = self.untracked_and_live();
        if !leaked.is_empty() {
            return Claim::Fails(leaked.into_iter().cloned().collect());
        }
        let undecided = self.cannot_tell();
        if !undecided.is_empty() {
            return Claim::CannotBeMade(undecided.into_iter().cloned().collect());
        }
        Claim::Holds
    }
}

/// **The decision, as a pure function of what was recorded and what the kernel says.**
///
/// Separated from both the tree walk and the syscall so the whole truth table in the module doc is
/// unit-testable without a journal and without arranging for a real process to be in a particular
/// state. Every arm below is reachable from a test that passes values directly.
pub fn resolve(recorded: Option<&StartId>, now: Read) -> Resolution {
    match (recorded, now) {
        // Definite regardless of what was recorded: nothing is wearing the number, so whatever the
        // journal was about is not running.
        (_, Read::NoSuchProcess) => Resolution::Gone,
        // Definite in both directions, and this is what a recorded identity buys.
        (Some(was), Read::Id(is)) => {
            if *was == is {
                Resolution::AliveAndOurs
            } else {
                // A different process wears the number now, so marion's is gone. Reported as `Gone`
                // and not as a doubt: a mismatch is evidence, not absence of it.
                Resolution::Gone
            }
        }
        (None, Read::Id(_)) => Resolution::CannotTell(Unprovable::NoRecordedIdentity),
        (_, Read::Unavailable(why)) => Resolution::CannotTell(Unprovable::Unreadable(why)),
    }
}

/// Resolve **every node in a replayed tree that ever had a process**, and say where each stands.
///
/// In scope is exactly *"the journal records a pid for it"*. A node with no pid never reached
/// `command.spawn()`, so there is no process to account for; every other node has one that either
/// is or is not still running, and §9 wants both answered.
///
/// **Finished nodes are audited too, and that is the point rather than an oversight.** It would be
/// natural to look only at the nodes `restart` flags, since those are the ones marion is not
/// attached to — and it would miss the actual leak. A node marion recorded as exited or reaped is
/// one that *nothing will ever look at again*: its timeout is not being enforced and no restart
/// will offer it for resolution. If its process is somehow still alive, that is §11 item 30's
/// untracked live process exactly, and the only place it can be caught is here.
///
/// [`Standing`] comes from [`marion_core::registry::ReplayedNode::fate_decided`] rather than being
/// restated here, because a second copy of that clause is how the two drift apart — `restart` reads
/// the same predicate for its own `classify`.
pub fn audit(tree: &Replay) -> Audit {
    audit_with(tree, read)
}

/// [`audit`], with the kernel read injected — the seam the tests drive.
///
/// Present so a test can pin the tree-walking half (which nodes are in scope, which standing each
/// gets, how a mixture is reported) against every resolution, including ones that cannot be
/// arranged on demand from a test process. The real syscall is still measured directly, by
/// [`read`]'s own tests.
pub fn audit_with(tree: &Replay, probe: impl Fn(i32) -> Read) -> Audit {
    let mut resolved = Vec::new();
    for node in tree.nodes() {
        let Some(pid) = node.pid else {
            continue;
        };
        resolved.push(Resolved {
            // **Asked of the node, not derived from `restart::mark`'s output.** See
            // `ReplayedNode::fate_decided`: reading "no marking" as "decided" is true before
            // `restart::apply` and false after it, because `apply` moves a node to `Orphaned` and
            // the unresolved clause then stops firing — so an audit run after the standard restart
            // pass, which is the only order §9's criterion is ever evaluated in, reported every
            // healthy orphan as a leak. Measured, not reasoned about: `restart`'s tests pin the
            // standing of an audited node across the pass.
            standing: if node.fate_decided() {
                Standing::MarionSaysFinished
            } else {
                Standing::NotAttached
            },
            resolution: resolve(recorded_start_id(node), probe(pid)),
            agent_id: node.agent_id.clone(),
            pid,
        });
    }
    Audit { resolved }
}

/// What the journal recorded as this node's start identity.
///
/// This used to be a hard-coded `None` with a doc explaining that it was the whole of marion's
/// remaining gap. `Spawned` carries one now, read inside `run.rs`'s `on_started` hook while marion
/// still holds the `Child` — the only instant at which the read is race-free by construction. It
/// stays a named function because `None` is still a real and correct answer: a journal written
/// before the field existed, a platform whose start-time read is unmeasured, or a root, whose
/// record is written after the reap and so has no pid to identify. All three mean the same thing to
/// a reader, which is that a live pid proves nothing about this node.
fn recorded_start_id(node: &marion_core::registry::ReplayedNode) -> Option<&StartId> {
    node.start_id.as_ref()
}

/// **The process start identity the kernel reports for `pid`, right now.**
///
/// See `read_impl` for the platform arm and what it was measured against.
pub fn read(pid: i32) -> Read {
    if pid <= 0 {
        // Not a process. `kill(0, …)` addresses the caller's whole process group and negative pids
        // address a group, so passing either to a per-process query would be asking a different
        // question than the caller thinks they asked.
        return Read::Unavailable(format!(
            "{pid} is not a process id — 0 names the caller's own process group and a negative \
             value names a group, and neither is a node's process"
        ));
    }
    read_impl(pid)
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn sysctl(
        name: *mut i32,
        namelen: u32,
        oldp: *mut core::ffi::c_void,
        oldlenp: *mut usize,
        newp: *mut core::ffi::c_void,
        newlen: usize,
    ) -> i32;
}

/// **macOS: `sysctl(CTL_KERN, KERN_PROC, KERN_PROC_PID, pid)`, and the first 16 bytes of what comes
/// back.**
///
/// Every constant here was measured on this platform rather than read off a header by eye:
///
/// * `offsetof(struct kinfo_proc, kp_proc.p_un.__p_starttime)` is **0** — the start time is a
///   union member at the very front of `struct extern_proc`, which is itself the first member of
///   `struct kinfo_proc` — and `sizeof(struct timeval)` is **16**. So the identity is the first 16
///   bytes and no struct definition has to be mirrored into Rust.
/// * `sizeof(struct kinfo_proc)` is **648**, and a buffer smaller than that fails with `ENOMEM`
///   rather than returning a truncated answer. The buffer here is deliberately larger, so a future
///   OS that grows the struct still answers; if one grows it past this, the call fails and that
///   becomes an honest [`Read::Unavailable`] rather than a wrong number.
/// * A pid with no process returns **success with `len == 0`**, not an error. Checked before the
///   length check, because it is the one definite answer available with no recorded identity.
/// * A **zombie** still answers. That matters for where the value is captured: it must be read
///   while marion still holds the `Child`, because after the reap the pid stops resolving.
///
/// The bytes are hex-encoded and tagged. Tagged because [`StartId`] is compared only for equality
/// and a journal carried to another platform must never produce a match; hex because the value is
/// opaque and a byte string with no interpretation is exactly what that means.
#[cfg(target_os = "macos")]
fn read_impl(pid: i32) -> Read {
    /// `sizeof(struct timeval)`, measured.
    const START: usize = 16;

    let described = match kinfo_proc(pid) {
        Ok(KinfoProc::Described(bytes)) => bytes,
        Ok(KinfoProc::NoSuchProcess) => return Read::NoSuchProcess,
        Err(why) => return Read::Unavailable(why),
    };
    if described.len() < START {
        return Read::Unavailable(format!(
            "the kernel described process {pid} in {} bytes, which is too few to hold the start \
             time this build reads — marion will not guess at an identity it cannot read",
            described.len()
        ));
    }
    let hex: String = described[..START]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Read::Id(StartId(format!("darwin-p_starttime:{hex}")))
}

/// One `sysctl(KERN_PROC_PID)` answer, as the kernel gave it.
#[cfg(target_os = "macos")]
enum KinfoProc {
    /// The process table's `struct kinfo_proc` for the pid, exactly as many bytes as the kernel
    /// wrote. Each reader checks the length against the offset it needs, so a shorter struct is a
    /// named refusal and never a read past the end.
    Described(Vec<u8>),
    /// A successful call that wrote nothing: no process wears the pid (measured).
    NoSuchProcess,
}

/// **The one `sysctl(CTL_KERN, KERN_PROC, KERN_PROC_PID, pid)` in this crate.**
///
/// Two readers share it — the start identity above and the controlling terminal below — because
/// two copies of a raw `sysctl` call with two sets of measured constants is how one gets fixed and
/// the other does not. The buffer is comfortably over the measured **648** bytes, so the struct can
/// grow without this refusing; if a future OS grows it past `CAP`, the call fails with `ENOMEM`
/// and that is an honest error rather than a truncated answer.
#[cfg(target_os = "macos")]
fn kinfo_proc(pid: i32) -> Result<KinfoProc, String> {
    const CTL_KERN: i32 = 1;
    const KERN_PROC: i32 = 14;
    const KERN_PROC_PID: i32 = 1;
    const CAP: usize = 4096;

    let mut mib = [CTL_KERN, KERN_PROC, KERN_PROC_PID, pid];
    let mut buf = vec![0u8; CAP];
    let mut len = CAP;
    // SAFETY: `mib` is four `i32`s and `namelen` says four; `buf` is `CAP` bytes and `len` says
    // `CAP`; `newp`/`newlen` are the documented "reading, not writing" pair. The call writes at
    // most `len` bytes and updates `len` to what it wrote.
    let rc = unsafe {
        sysctl(
            mib.as_mut_ptr(),
            4,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(format!(
            "the kernel refused to describe process {pid}: {}",
            std::io::Error::last_os_error()
        ));
    }
    if len == 0 {
        return Ok(KinfoProc::NoSuchProcess);
    }
    buf.truncate(len);
    Ok(KinfoProc::Described(buf))
}

/// **Whether a pid has stopped running**, as the kill path's "observed dead" needs it.
///
/// Liveness, not identity (see the module doc): a zombie has stopped running — it can run no code
/// and only its parent's wait remains — while `kill(pid, 0)` would still call it alive. So this
/// reads the process table's state, with no fork: `sysctl(KERN_PROC_PID)`'s `p_stat` on macOS,
/// `/proc/<pid>/stat`'s state on Linux. `Unknown` is marion failing to ask, and is never treated
/// as death.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunState {
    /// No process wears the pid.
    Gone,
    /// The process has exited and awaits its parent's wait.
    Zombie,
    /// The process is in the table in any state other than zombie.
    Running,
    /// marion could not read the state, and says why.
    Unknown(String),
}

/// **macOS: `p_stat` of `struct extern_proc`, byte 36 of `struct kinfo_proc`.**
///
/// `kp_proc` is the first member of `kinfo_proc`; in `extern_proc` a 16-byte union is followed by
/// two pointers (`p_vmspace`, `p_sigacts`) and the `int p_flag`, so `char p_stat` sits at
/// 16 + 8 + 8 + 4 = 36, and `SZOMB` is 5 (`<sys/proc.h>`). Both are pinned by
/// `run_state_tells_running_from_zombie_from_gone`, against a real child.
#[cfg(target_os = "macos")]
pub(crate) fn run_state(pid: i32) -> RunState {
    const P_STAT: usize = 36;
    const SZOMB: u8 = 5;
    if pid <= 0 {
        return RunState::Unknown(format!("{pid} is not a process id"));
    }
    match kinfo_proc(pid) {
        Ok(KinfoProc::NoSuchProcess) => RunState::Gone,
        Ok(KinfoProc::Described(bytes)) => match bytes.get(P_STAT) {
            Some(&SZOMB) => RunState::Zombie,
            Some(_) => RunState::Running,
            None => RunState::Unknown(format!(
                "the kernel described process {pid} in {} bytes, too few to hold its state",
                bytes.len()
            )),
        },
        Err(why) => RunState::Unknown(why),
    }
}

/// **Linux: field 3 of `/proc/<pid>/stat`**, the first after the `)` that closes the comm field.
/// `Z` is a zombie and `X` a process already being torn down; a missing file is no process.
#[cfg(target_os = "linux")]
pub(crate) fn run_state(pid: i32) -> RunState {
    if pid <= 0 {
        return RunState::Unknown(format!("{pid} is not a process id"));
    }
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return RunState::Gone,
        Err(error) => return RunState::Unknown(format!("/proc/{pid}/stat: {error}")),
    };
    match stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.split_ascii_whitespace().next())
    {
        Some("Z") => RunState::Zombie,
        Some("X") => RunState::Gone,
        Some(_) => RunState::Running,
        None => RunState::Unknown(format!("/proc/{pid}/stat has no state field")),
    }
}

/// Every other platform: nothing measured, so nothing observed.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn run_state(pid: i32) -> RunState {
    RunState::Unknown(format!(
        "marion cannot read the state of process {pid} on this platform"
    ))
}

/// A terminal device number as `(major, minor)`, so the process table's spelling and `fstat`'s
/// spelling of the same device compare equal on every platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TerminalDevice {
    pub(crate) major: u32,
    pub(crate) minor: u32,
}

impl TerminalDevice {
    pub(crate) fn from_rdev(rdev: u64) -> Self {
        let dev = rdev as rustix::fs::Dev;
        Self {
            major: rustix::fs::major(dev),
            minor: rustix::fs::minor(dev),
        }
    }
}

/// What the kernel's process table says about a process's controlling terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ControllingTerminal {
    /// `None` when the process has no controlling terminal at all.
    pub(crate) device: Option<TerminalDevice>,
    /// The terminal's foreground process group, as the process table records it for the process.
    pub(crate) foreground_pgid: Option<i32>,
}

/// **macOS: `kinfo_proc.kp_eproc.{e_tdev, e_tpgid}`.**
///
/// Offsets measured on this platform with `offsetof` rather than mirrored from a header: `e_tdev`
/// at **572** (a 4-byte `dev_t`, `-1` for no terminal) and `e_tpgid` at **576** (a 4-byte
/// `pid_t`), inside the measured **648**-byte struct. A shorter answer is refused rather than read
/// past, and a pid nobody wears is an error here — unlike [`read`], a terminal question has no
/// definite answer about a process that does not exist.
#[cfg(target_os = "macos")]
pub(crate) fn controlling_terminal(pid: i32) -> Result<ControllingTerminal, String> {
    const E_TDEV: usize = 572;
    const E_TPGID: usize = 576;
    const NEEDED: usize = E_TPGID + 4;

    let described = match kinfo_proc(pid)? {
        KinfoProc::Described(bytes) => bytes,
        KinfoProc::NoSuchProcess => return Err(format!("no process wears pid {pid}")),
    };
    if described.len() < NEEDED {
        return Err(format!(
            "the kernel described process {pid} in {} bytes, too few to hold its terminal",
            described.len()
        ));
    }
    let field = |at: usize| {
        i32::from_ne_bytes([
            described[at],
            described[at + 1],
            described[at + 2],
            described[at + 3],
        ])
    };
    let tdev = field(E_TDEV);
    let tpgid = field(E_TPGID);
    Ok(ControllingTerminal {
        device: (tdev != -1).then(|| TerminalDevice::from_rdev(i64::from(tdev) as u64)),
        foreground_pgid: (tpgid > 0).then_some(tpgid),
    })
}

/// **Linux: `/proc/<pid>/stat` fields `tty_nr` (7) and `tpgid` (8).**
///
/// Fields are counted after the last `)` so a `comm` containing spaces or parentheses cannot
/// shift them; every missing or non-numeric field is an error. `tty_nr` uses the kernel's
/// `new_encode_dev` layout, decoded into the same `(major, minor)` pair `fstat` yields.
#[cfg(target_os = "linux")]
pub(crate) fn controlling_terminal(pid: i32) -> Result<ControllingTerminal, String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map_err(|error| format!("/proc/{pid}/stat could not be read: {error}"))?;
    let after_comm = stat
        .rsplit_once(')')
        .map(|(_, rest)| rest)
        .ok_or_else(|| format!("/proc/{pid}/stat is not in the documented shape"))?;
    let mut fields = after_comm.split_ascii_whitespace();
    // state ppid pgrp session tty_nr tpgid
    let tty_nr = fields
        .nth(4)
        .ok_or_else(|| format!("/proc/{pid}/stat has no tty_nr field"))?;
    let tpgid = fields
        .next()
        .ok_or_else(|| format!("/proc/{pid}/stat has no tpgid field"))?;
    let tty_nr: u64 = tty_nr
        .parse()
        .map_err(|_| format!("/proc/{pid}/stat tty_nr is not a number"))?;
    let tpgid: i32 = tpgid
        .parse()
        .map_err(|_| format!("/proc/{pid}/stat tpgid is not a number"))?;
    Ok(ControllingTerminal {
        device: (tty_nr != 0).then_some(TerminalDevice {
            major: ((tty_nr >> 8) & 0xfff) as u32,
            minor: ((tty_nr & 0xff) | ((tty_nr >> 12) & 0xfff00)) as u32,
        }),
        foreground_pgid: (tpgid > 0).then_some(tpgid),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn controlling_terminal(_pid: i32) -> Result<ControllingTerminal, String> {
    Err("this platform has no supported process-table terminal read".into())
}

/// **Linux: field 22 of `/proc/<pid>/stat`, the start time in clock ticks since boot.**
///
/// This arm was a refusal until it was measured, and the refusal was right to stand: everything
/// this module does with a [`StartId`] is decide whether a process is marion's, and a start-time
/// read that is subtly wrong turns *"cannot tell"* into a confident wrong answer in both
/// directions — marion reporting a stranger as its own node, or a survivor as gone. The trap is
/// the file's own shape: the second field is a `comm` in parentheses that may itself contain
/// spaces **and** parentheses, so field 22 is not where a naive `split_whitespace().nth(21)` puts
/// it. Counting begins after the **last** `)`, which is the same rule [`controlling_terminal`]'s
/// Linux arm already uses, and the field is then the 20th token because that slice starts at
/// field 3.
///
/// # What was measured, and against what
///
/// On `rust:1.94` (glibc, `CLK_TCK` 100), with a helper copied to a path containing both a space
/// and a `)` so its `comm` is the hostile case:
///
/// * **It is the start time.** `btime` from `/proc/stat` plus `starttime / CLK_TCK` reproduced
///   `stat -c %Y /proc/<pid>` — an independent source — to the second, for pid 1 and for two
///   helpers. Two helpers started a second apart read `32126196` and `32126297`: 101 ticks, which
///   is that second at 100 Hz. A field that were anything else would not move with the start.
/// * **It is stable.** The same live pid read twice gave the same value.
/// * **A reaped pid stops resolving.** `/proc/<pid>/stat` is `ENOENT` once the child is waited
///   on — which is [`Read::NoSuchProcess`], the one definite answer available with no recorded
///   identity, and not an `Unavailable`.
///
/// A **zombie still answers**, and that is why the value must be captured while marion still holds
/// the `Child` — the same constraint the macOS arm records, and `run.rs`'s `on_started` hook is
/// where both are satisfied.
///
/// The value is tagged `linux-starttime` because [`StartId`] is compared only for equality and a
/// journal carried between platforms must never produce a match. It is kept as the decimal string
/// the kernel printed rather than parsed into a number: parsing would invite ordering, and nothing
/// here may order two start ids.
#[cfg(target_os = "linux")]
fn read_impl(pid: i32) -> Read {
    /// `starttime` is field 22, and the slice after the last `)` begins at field 3.
    const STARTTIME_AFTER_COMM: usize = 22 - 3;

    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        // The pid is not in the process table. Distinguished from every other error because it is
        // the one definite answer, and folding it into `Unavailable` would lose it.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Read::NoSuchProcess,
        Err(error) => {
            return Read::Unavailable(format!(
                "/proc/{pid}/stat could not be read, so marion cannot tell whether process {pid} \
                 is still the one its journal names: {error}"
            ));
        }
    };
    let Some((_, after_comm)) = stat.rsplit_once(')') else {
        return Read::Unavailable(format!(
            "/proc/{pid}/stat is not in the documented shape — it has no `)` closing the comm \
             field, so marion cannot count to the start time and will not guess at an identity it \
             cannot read"
        ));
    };
    let Some(starttime) = after_comm
        .split_ascii_whitespace()
        .nth(STARTTIME_AFTER_COMM)
    else {
        return Read::Unavailable(format!(
            "/proc/{pid}/stat has no field 22, so marion cannot read a start identity for \
             process {pid}"
        ));
    };
    // Checked rather than parsed: what goes into the id is the kernel's own spelling, and a
    // non-numeric field means this is not the file this build knows how to read.
    if starttime.is_empty() || !starttime.bytes().all(|b| b.is_ascii_digit()) {
        return Read::Unavailable(format!(
            "/proc/{pid}/stat field 22 is {starttime:?}, which is not a start time in clock ticks \
             — marion will not guess at an identity it cannot read"
        ));
    }
    Read::Id(StartId(format!("linux-starttime:{starttime}")))
}

/// **A process's parent and process group**, read from the process table with no fork.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lineage {
    pub(crate) ppid: i32,
    pub(crate) pgid: i32,
}

/// **macOS: `kinfo_proc.kp_eproc.{e_ppid, e_pgid}`**, at **560** and **564** of the measured
/// **648**-byte struct — found by reading a child started in its own process group, whose parent
/// and group are both known. `None` for a pid nobody wears or a short answer.
#[cfg(target_os = "macos")]
pub(crate) fn lineage(pid: i32) -> Option<Lineage> {
    const E_PPID: usize = 560;
    const E_PGID: usize = 564;
    let Ok(KinfoProc::Described(bytes)) = kinfo_proc(pid) else {
        return None;
    };
    let int = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|b| i32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
    };
    Some(Lineage {
        ppid: int(E_PPID)?,
        pgid: int(E_PGID)?,
    })
}

/// **Linux: `/proc/<pid>/stat` fields `ppid` (4) and `pgrp` (5)**, counted after the last `)`.
#[cfg(target_os = "linux")]
pub(crate) fn lineage(pid: i32) -> Option<Lineage> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after_comm) = stat.rsplit_once(')')?;
    let mut fields = after_comm.split_ascii_whitespace().skip(1);
    Some(Lineage {
        ppid: fields.next()?.parse().ok()?,
        pgid: fields.next()?.parse().ok()?,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn lineage(_pid: i32) -> Option<Lineage> {
    None
}

/// **One step of a walk up the process table**: a process's parent, when it started, and whether
/// it is a zombie. `start` is comparable between processes of one boot, and only that:
/// [`crate::peer_tree`] orders a parent before its child with it. It is not a [`StartId`], which
/// is compared for equality alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hop {
    pub(crate) ppid: i32,
    /// Linux: clock ticks since boot (`/proc/<pid>/stat` field 22). macOS: microseconds since the
    /// epoch (`p_starttime`).
    pub(crate) start: u64,
    pub(crate) zombie: bool,
}

/// **Linux: `/proc/<pid>/stat` fields 3 (state), 4 (ppid) and 22 (starttime)**, counted after the
/// last `)`. `None` for a pid nobody wears, an unreadable file or a shape this build does not know.
#[cfg(target_os = "linux")]
pub(crate) fn hop(pid: i32) -> Option<Hop> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after_comm) = stat.rsplit_once(')')?;
    let fields: Vec<&str> = after_comm.split_ascii_whitespace().collect();
    Some(Hop {
        zombie: matches!(*fields.first()?, "Z" | "X" | "x"),
        ppid: fields.get(1)?.parse().ok()?,
        start: fields.get(22 - 3)?.parse().ok()?,
    })
}

/// **macOS: `p_starttime` (the first 16 bytes, a `timeval`), `p_stat` and `e_ppid`** of the
/// `kinfo_proc` [`read_impl`], [`run_state`] and [`lineage`] read.
#[cfg(target_os = "macos")]
pub(crate) fn hop(pid: i32) -> Option<Hop> {
    const P_STAT: usize = 36;
    const SZOMB: u8 = 5;
    let Ok(KinfoProc::Described(bytes)) = kinfo_proc(pid) else {
        return None;
    };
    let sec = i64::from_ne_bytes(bytes.get(0..8)?.try_into().ok()?);
    let usec = i32::from_ne_bytes(bytes.get(8..12)?.try_into().ok()?);
    Some(Hop {
        ppid: lineage(pid)?.ppid,
        start: u64::try_from(sec).ok()? * 1_000_000 + u64::try_from(usec).ok()?,
        zombie: *bytes.get(P_STAT)? == SZOMB,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn hop(_pid: i32) -> Option<Hop> {
    None
}

/// **How far a process's start may sit past [`start_clock_now`]** and still count as begun before
/// it. Linux reads both from the boot clock, so none. macOS reads `p_starttime` and the time of day,
/// which a clock step can set back: a second, so a step cannot make a real bridge look younger
/// than its own connection.
#[cfg(target_os = "macos")]
pub(crate) const START_CLOCK_SLACK: u64 = 1_000_000;
#[cfg(not(target_os = "macos"))]
pub(crate) const START_CLOCK_SLACK: u64 = 0;

/// **Now, in [`Hop::start`]'s units**: a process whose start is later than this began after it.
#[cfg(target_os = "linux")]
pub(crate) fn start_clock_now() -> Option<u64> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    let ticks = rustix::param::clock_ticks_per_second();
    let ns = u64::try_from(now.tv_sec).ok()? * 1_000_000_000 + u64::try_from(now.tv_nsec).ok()?;
    Some(ns / (1_000_000_000 / ticks.max(1)))
}

#[cfg(target_os = "macos")]
pub(crate) fn start_clock_now() -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    u64::try_from(now.as_micros()).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn start_clock_now() -> Option<u64> {
    None
}

/// **Whether `pid` is one of `pids`, sits in one of `groups`, or descends from either** — the walk
/// up `ppid` to pid 1, reading each step with `read`. Bounded, so a table that changes under the
/// walk cannot loop it; an unreadable step ends the walk with what it found so far.
pub(crate) fn descends_from(
    pid: i32,
    pids: &[i32],
    groups: &[i32],
    read: impl Fn(i32) -> Option<Lineage>,
) -> bool {
    let mut cur = pid;
    for _ in 0..256 {
        if cur <= 1 {
            return false;
        }
        if pids.contains(&cur) {
            return true;
        }
        let Some(step) = read(cur) else {
            return false;
        };
        if groups.contains(&step.pgid) {
            return true;
        }
        cur = step.ppid;
    }
    false
}

/// **Every other platform: an explicit refusal, not a guess.**
///
/// macOS and Linux are read above. Anywhere else marion has measured nothing, and a start-time
/// read that is subtly wrong is worse than none: it would answer confidently and sometimes
/// wrongly, which is exactly what `restart.rs` refuses to fabricate. So this refuses, the refusal
/// is tested, and `cannot-tell` correctly blocks §9's *"no untracked live process"* rather than
/// pretending to satisfy it. Adding a platform is a measurement task, not a typing task — the
/// Linux arm above records the shape one takes.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_impl(pid: i32) -> Read {
    Read::Unavailable(format!(
        "marion cannot read a process start identity on this platform, so it cannot tell whether \
         process {pid} is still the one its journal names; it reports `cannot tell`."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The offsets [`lineage`] reads, pinned against this process: its parent and its group.
    #[test]
    fn lineage_reads_this_processs_parent_and_group() {
        let own = std::process::id() as i32;
        let ppid = std::os::unix::process::parent_id() as i32;
        // SAFETY: reads the calling process's own group and cannot fail.
        let pgid = unsafe { getpgrp() };
        assert_eq!(lineage(own), Some(Lineage { ppid, pgid }));
    }

    unsafe extern "C" {
        fn getpgrp() -> i32;
    }

    /// **The walk finds a node above the peer by pid or by group, and nothing else.**
    #[test]
    fn descends_from_walks_parents_and_groups_to_pid_one() {
        // 40 -> 30 -> 20 -> 1, each in its own group except 30, which is in group 20.
        let table = |pid: i32| match pid {
            40 => Some(Lineage { ppid: 30, pgid: 40 }),
            30 => Some(Lineage { ppid: 20, pgid: 20 }),
            20 => Some(Lineage { ppid: 1, pgid: 20 }),
            _ => None,
        };
        assert!(descends_from(40, &[20], &[], table), "an ancestor's pid");
        assert!(descends_from(40, &[], &[20], table), "an ancestor's group");
        assert!(descends_from(20, &[20], &[], table), "the node itself");
        assert!(!descends_from(40, &[99], &[99], table), "an unrelated node");
        assert!(
            !descends_from(1, &[1], &[1], table),
            "pid 1 is nobody's descendant here"
        );
        let cycle = |pid: i32| Some(Lineage { ppid: pid, pgid: 7 });
        assert!(
            !descends_from(5, &[9], &[9], cycle),
            "a cycle ends, and finds nothing"
        );
    }

    /// The offsets [`run_state`] reads, pinned against a real child in each state: running while it
    /// sleeps, a zombie once killed and not yet waited for, and gone once reaped.
    #[test]
    fn run_state_tells_running_from_zombie_from_gone() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn sleep");
        let pid = child.id() as i32;
        assert_eq!(run_state(pid), RunState::Running);
        child.kill().expect("kill the child");
        assert!(
            marion_testsupport::until(|| run_state(pid) == RunState::Zombie),
            "a killed, unwaited child reads as a zombie: {:?}",
            run_state(pid)
        );
        child.wait().expect("reap the child");
        assert_eq!(run_state(pid), RunState::Gone);
    }
    use marion_core::contract::AgentId;
    use marion_core::harness::Harness;
    use marion_core::ir::Provenance;
    use marion_core::journal::{JournalRecord, RecordKind, SpawnIntent, Spawned, WriterId};

    fn sid(s: &str) -> StartId {
        StartId(s.into())
    }

    /// The tag this build's [`read_impl`] is documented to produce, so the one kernel-read test
    /// asserts each platform's own spelling rather than being duplicated per platform.
    #[cfg(target_os = "macos")]
    const EXPECTED_TAG: &str = "darwin-p_starttime:";
    #[cfg(target_os = "linux")]
    const EXPECTED_TAG: &str = "linux-starttime:";

    /// **The whole truth table, as a table** — every row of the module doc, checked.
    ///
    /// Pure, so each row is a statement about the decision rather than about a process that had to
    /// be manoeuvred into a state. The two rows worth staring at are the last two: a *mismatch* is
    /// `Gone` because it is evidence (something else wears the number, so marion's is not running),
    /// while a *missing record* is `CannotTell` because it is the absence of evidence. Collapsing
    /// those two is the mistake this type exists to prevent.
    #[test]
    fn the_resolution_table_is_exactly_the_four_rows_and_a_mismatch_is_evidence() {
        let was = sid("darwin-p_starttime:aa");
        let other = sid("darwin-p_starttime:bb");

        assert_eq!(
            resolve(Some(&was), Read::NoSuchProcess),
            Resolution::Gone,
            "nothing wears the pid, so whatever the journal was about is not running"
        );
        assert_eq!(
            resolve(None, Read::NoSuchProcess),
            Resolution::Gone,
            "and that is definite even with nothing recorded — it is the one definite answer a \
             bare pid can still give, which is why the length check comes after it"
        );
        assert_eq!(
            resolve(Some(&was), Read::Id(was.clone())),
            Resolution::AliveAndOurs,
            "same pid, same start identity: this is an untracked live process"
        );
        assert_eq!(
            resolve(Some(&was), Read::Id(other)),
            Resolution::Gone,
            "a different process wears the number, so marion's is gone — a mismatch is evidence, \
             not doubt, and reporting `CannotTell` here would throw away the answer the recorded \
             identity was added to provide"
        );
        assert_eq!(
            resolve(None, Read::Id(was.clone())),
            Resolution::CannotTell(Unprovable::NoRecordedIdentity),
            "**marion's remaining gap.** Something is running under that pid and nothing on record \
             says whether it is this node"
        );
        assert!(
            matches!(
                resolve(Some(&was), Read::Unavailable("no".into())),
                Resolution::CannotTell(Unprovable::Unreadable(_))
            ),
            "and a read marion could not make is never silently a death"
        );
    }

    /// **A platform that cannot read a start identity blocks the claim rather than passing it.**
    ///
    /// This is the behaviour a non-macOS build has, tested on a platform where the arm itself
    /// cannot run: the arm's own sentence is unexercised here, but the thing that matters about it
    /// — that its `Unavailable` becomes `CannotTell` and stops `claim()` short of `Holds` — is
    /// exactly what this pins.
    #[test]
    fn a_platform_that_cannot_read_an_identity_cannot_claim_there_is_no_live_process() {
        let tree = tree_with_a_live_looking_node();
        let audit = audit_with(&tree, |_| Read::Unavailable("unmeasured platform".into()));
        assert!(
            matches!(audit.claim(), Claim::CannotBeMade(ref v) if v.len() == 1),
            "an unreadable identity is not a clean bill of health: {:?}",
            audit.claim()
        );
        assert!(audit.alive().is_empty() && audit.gone().is_empty());
    }

    /// One orphaned node with a pid, which is what a supervisor SIGKILL leaves behind.
    fn tree_with_a_live_looking_node() -> Replay {
        let mut r = Replay::default();
        for (seq, kind) in [
            RecordKind::SpawnIntent(SpawnIntent {
                budget: None,
                review_of: None,
                agent_id: AgentId("019f0000-0000-7000-8000-00000000000a".into()),
                parent_id: None,
                agent_type: "claude".into(),
                harness: Harness::ClaudeCode,
                depth: 0,
                task_id: None,
                timeout_secs: None,
                verification: vec![],
                race: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            }),
            RecordKind::Spawned(Spawned {
                repo_config_held: Default::default(),
                agent_id: AgentId("019f0000-0000-7000-8000-00000000000a".into()),
                harness_version: "x".into(),
                model: None,
                pid: Some(4242),
                start_id: None,
                provider: None,
                route: None,
                credential: None,
            }),
        ]
        .into_iter()
        .enumerate()
        {
            let rec = JournalRecord {
                writer: WriterId("w".into()),
                seq: seq as u64,
                ts: marion_core::encoding::SystemTime::from_unix_millis(
                    1_700_000_000_000 + seq as u64,
                ),
                mono_ns: seq as u64,
                provenance: Provenance::marion(),
                src_seq: None,
                kind,
            };
            r.extend(format!("{}\n", serde_json::to_string(&rec).unwrap()).as_bytes());
        }
        r
    }

    /// **A node marion says is finished, whose process is alive, is the leak — and an orphan whose
    /// process is alive is not.**
    ///
    /// This is the distinction §9 turns on, and getting it backwards breaks the criterion in both
    /// directions at once. §7.2 says an `Orphaned` node's process *"may be gone or still running
    /// with marion no longer attached"*, and a supervisor SIGKILL leaves children running by
    /// design — so counting a live orphan as a failure would make the criterion unsatisfiable by
    /// the very scenario it is stated about. Meanwhile a node marion recorded as *exited* is one
    /// nothing will ever look at again: no timeout enforced, no reaper, no restart offering it for
    /// resolution. §11 item 30 calls that a process *"reparented to pid 1, its wall clock
    /// unenforced"*, and this is the only place it can be caught.
    #[test]
    fn a_live_process_marion_believes_finished_is_the_leak_and_a_live_orphan_is_not() {
        let tree = tree_with_an_orphan_and_a_finished_node();
        let audit = audit_with(&tree, |_| Read::Id(sid("darwin-p_starttime:aa")));
        // Both nodes are recorded as having had a process, so both are in scope.
        assert_eq!(
            audit.resolved.iter().map(|r| r.pid).collect::<Vec<_>>(),
            vec![4242, 4243],
            "a finished node is audited too — skipping it is exactly how the leak goes unseen"
        );

        assert_eq!(
            audit
                .resolved
                .iter()
                .map(|r| r.standing.clone())
                .collect::<Vec<_>>(),
            vec![Standing::NotAttached, Standing::MarionSaysFinished],
            "and the two get different standings, which is what the claim turns on"
        );

        // The judgement itself, over the two standings once both are alive. Built directly rather
        // than through a tree, because what is under test is the rule and not the walk — and
        // because no journal can produce `AliveAndOurs` until `Spawned` carries an identity.
        let alive = |standing| Resolved {
            agent_id: AgentId("019f0000-0000-7000-8000-00000000000a".into()),
            pid: 4242,
            standing,
            resolution: Resolution::AliveAndOurs,
        };
        let orphan = alive(Standing::NotAttached);
        let finished = alive(Standing::MarionSaysFinished);
        assert!(
            !orphan.is_untracked_and_live(),
            "a running orphan is on the record and offered to the operator — §7.2 sanctions it, \
             and counting it would make the criterion unsatisfiable by its own scenario"
        );
        assert!(
            finished.is_untracked_and_live(),
            "a running process marion recorded as exited is the untracked runaway"
        );
        let mixed = Audit {
            resolved: vec![orphan, finished],
        };
        assert!(
            matches!(mixed.claim(), Claim::Fails(ref v) if v.len() == 1 && v[0].standing == Standing::MarionSaysFinished),
            "the claim names the leak and not the orphan: {:?}",
            mixed.claim()
        );
        assert_eq!(
            Audit {
                resolved: vec![alive(Standing::NotAttached)]
            }
            .claim(),
            Claim::Holds,
            "a fleet of running orphans and nothing else is a pass — marion accounts for all of them"
        );
    }

    /// An orphan with a pid and a node marion watched exit, also with a pid.
    fn tree_with_an_orphan_and_a_finished_node() -> Replay {
        let mut tree = tree_with_a_live_looking_node();
        let decided = AgentId("019f0000-0000-7000-8000-00000000000c".into());
        for (seq, kind) in [
            RecordKind::SpawnIntent(SpawnIntent {
                budget: None,
                review_of: None,
                agent_id: decided.clone(),
                parent_id: None,
                agent_type: "claude".into(),
                harness: Harness::ClaudeCode,
                depth: 0,
                task_id: None,
                timeout_secs: None,
                verification: vec![],
                race: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            }),
            RecordKind::Spawned(Spawned {
                repo_config_held: Default::default(),
                agent_id: decided.clone(),
                harness_version: "x".into(),
                model: None,
                pid: Some(4243),
                start_id: None,
                provider: None,
                route: None,
                credential: None,
            }),
            RecordKind::Exited(marion_core::journal::Exited {
                agent_id: decided.clone(),
                status: marion_core::contract::ExitStatus::Ok,
                exit: marion_core::contract::ProcessExit {
                    code: Some(0),
                    signal: None,
                    description: "child exited with code 0".into(),
                },
            }),
        ]
        .into_iter()
        .enumerate()
        {
            let rec = JournalRecord {
                writer: WriterId("w".into()),
                seq: 10 + seq as u64,
                ts: marion_core::encoding::SystemTime::from_unix_millis(
                    1_700_000_000_010 + seq as u64,
                ),
                mono_ns: 10 + seq as u64,
                provenance: Provenance::marion(),
                src_seq: None,
                kind,
            };
            tree.extend(format!("{}\n", serde_json::to_string(&rec).unwrap()).as_bytes());
        }
        tree
    }

    /// The same tree with **no** leak: both processes gone. This is what a pass looks like, and it
    /// is asserted so `Claim::Holds` is known to be reachable rather than merely declared.
    #[test]
    fn a_tree_whose_processes_are_all_gone_claims_no_untracked_live_process() {
        let tree = tree_with_an_orphan_and_a_finished_node();
        let audit = audit_with(&tree, |_| Read::NoSuchProcess);
        assert_eq!(audit.gone().len(), 2);
        assert_eq!(
            audit.claim(),
            Claim::Holds,
            "nothing wears either pid, so every process on the record is accounted for — and this \
             is definite with no recorded identity, which is why a dead pid is the one answer a \
             bare pid can still give"
        );
    }

    /// **A node that never reached a process has nothing to audit.**
    #[test]
    fn a_node_that_never_started_a_process_is_not_audited() {
        let mut tree = tree_with_a_live_looking_node();
        let rec = JournalRecord {
            writer: WriterId("w".into()),
            seq: 2,
            ts: marion_core::encoding::SystemTime::from_unix_millis(1_700_000_000_002),
            mono_ns: 2,
            provenance: Provenance::marion(),
            src_seq: None,
            kind: RecordKind::SpawnIntent(SpawnIntent {
                budget: None,
                review_of: None,
                agent_id: AgentId("019f0000-0000-7000-8000-00000000000b".into()),
                parent_id: None,
                agent_type: "claude".into(),
                harness: Harness::ClaudeCode,
                depth: 0,
                task_id: None,
                timeout_secs: None,
                verification: vec![],
                race: None,
                workflow: None,
                trust: Default::default(),
                run: None,
                base: None,
                report_schema: None,
            }),
        };
        tree.extend(format!("{}\n", serde_json::to_string(&rec).unwrap()).as_bytes());
        let audit = audit_with(&tree, |_| Read::Id(sid("darwin-p_starttime:aa")));
        assert_eq!(
            audit.resolved.iter().map(|r| r.pid).collect::<Vec<_>>(),
            vec![4242],
            "the node that never reached `command.spawn()` has no process to account for: {:?}",
            audit.resolved
        );
    }

    // ---- the real syscall ------------------------------------------------------------------

    /// **The kernel read, against processes this test owns.**
    ///
    /// Real rather than mocked, because the value of this function is entirely in whether it agrees
    /// with the kernel — a mock would be a test of the test. Three facts, each measured before it
    /// was relied on: a live process answers, the answer is stable, and two different processes do
    /// not share an identity.
    /// Both read platforms, against the tag each one is documented to produce. It used to be
    /// darwin-only, when darwin was the only measured arm; keeping it that way once Linux was
    /// measured would have left the Linux read asserted nowhere, which is how a `cfg` body reaches
    /// CI unproven. The refusal on every *other* platform stays pinned by
    /// `a_platform_that_cannot_read_an_identity_cannot_claim_there_is_no_live_process`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn the_kernel_read_identifies_a_live_process_and_is_stable() {
        let me = std::process::id() as i32;
        let Read::Id(first) = read(me) else {
            panic!(
                "this process is running, so the kernel must describe it: {:?}",
                read(me)
            )
        };
        assert_eq!(
            read(me),
            Read::Id(first.clone()),
            "a start identity does not change while the process runs — if it did, every \
             comparison this module makes would be worthless"
        );
        assert!(
            first.0.starts_with(EXPECTED_TAG),
            "tagged, so a journal carried to another platform cannot produce a false match: {first}"
        );

        let child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("a child to identify");
        let child_pid = child.id() as i32;
        let Read::Id(theirs) = read(child_pid) else {
            panic!("the child is running")
        };
        assert_ne!(
            theirs, first,
            "two processes started at different instants must not share an identity, or a \
             recycled pid would read as a survivor"
        );
        let mut child = child;
        let _ = child.kill();
        let _ = child.wait();
    }

    /// **A pid with no process is `NoSuchProcess`, and it is reached through success rather than
    /// through an error.**
    ///
    /// Measured: `sysctl` answers a dead pid with return code 0 and zero bytes. A reader that
    /// treated only a non-zero return as meaningful would report `Unavailable` here and lose the
    /// one definite answer available with no recorded identity — which would make §9's criterion
    /// unprovable for *every* node rather than only for live ones.
    /// On Linux the same fact arrives by a different route — `/proc/<pid>/stat` becomes `ENOENT`
    /// once the child is waited on — and it is asserted here rather than in a second copy, because
    /// what matters to every caller is that the answer is `NoSuchProcess` and not `Unavailable`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_reaped_pid_reads_as_no_such_process() {
        let mut child = std::process::Command::new("/usr/bin/true")
            .spawn()
            .expect("a child to reap");
        let pid = child.id() as i32;
        child.wait().expect("reaped, so the pid stops resolving");
        assert_eq!(
            read(pid),
            Read::NoSuchProcess,
            "the process is gone and reaped, so nothing wears the pid"
        );
    }

    /// **The one way the Linux read can be wrong without looking wrong: a `comm` that shifts the
    /// fields.**
    ///
    /// `/proc/<pid>/stat`'s second field is the executable's name in parentheses, and the kernel
    /// does not escape it — a program called `sl ee) p` prints as `(sl ee) p)`, so
    /// `split_whitespace().nth(21)` lands three fields early and returns a plausible number.
    /// That is the failure this whole arm was held back for, so it is measured against a helper
    /// deliberately named with both a space and a `)`.
    ///
    /// **Checked against an independent source**, because "it returned a number" is not the claim.
    /// `btime` from `/proc/stat` plus `starttime / 100` must land on the `/proc/<pid>` directory's
    /// own mtime, which the kernel sets to the process start and which this parser does not touch.
    /// The window is seconds rather than exact: `USER_HZ` is 100 on every Linux this runs on, and
    /// integer division plus a one-second-granularity mtime can differ by one either way. A field
    /// that were not the start time would miss by a great deal more than that.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_comm_containing_spaces_and_parentheses_does_not_shift_the_start_time() {
        use std::os::unix::fs::MetadataExt;

        let dir = std::env::temp_dir().join(format!("marion-procid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory for the hostile helper");
        // The name is the point: a space and a `)` inside `comm`.
        let helper = dir.join("sl ee) p");
        std::fs::copy("/bin/sleep", &helper).expect("a helper to name badly");

        let mut child = std::process::Command::new(&helper)
            .arg("30")
            .spawn()
            .expect("the hostile helper runs");
        let pid = child.id() as i32;

        let read = read(pid);
        let Read::Id(StartId(id)) = &read else {
            panic!("the helper is running, so the kernel must describe it: {read:?}")
        };
        let ticks: u64 = id
            .strip_prefix("linux-starttime:")
            .expect("tagged")
            .parse()
            .expect("clock ticks");

        let btime: u64 = std::fs::read_to_string("/proc/stat")
            .expect("/proc/stat")
            .lines()
            .find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok())
            .expect("/proc/stat carries btime");
        let started = btime + ticks / 100;
        let independent = std::fs::metadata(format!("/proc/{pid}"))
            .expect("/proc/<pid> exists while the helper runs")
            .mtime() as u64;

        assert!(
            started.abs_diff(independent) <= 2,
            "field 22 read as {ticks} ticks puts the helper's start at {started}, but the kernel's \
             own /proc/{pid} mtime says {independent} — the comm shifted the fields, which is the \
             confident wrong answer this arm exists to avoid"
        );

        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pid that is not a process id at all is refused rather than asked about.
    ///
    /// `0` and negatives name process *groups* to `kill(2)`, so passing them to a per-process query
    /// asks a different question than the caller thinks they asked.
    #[test]
    fn a_non_positive_pid_is_refused_rather_than_asked_about() {
        for pid in [0, -1, -4242] {
            assert!(
                matches!(read(pid), Read::Unavailable(_)),
                "{pid} is not a process id"
            );
        }
    }
}

//! The registry, **running** (design §4.3, §5.1, §9's M2 substrate; plan item 3.3).
//!
//! `marion_core::registry::replay` is a pure fold from bytes to a tree. This is the thing that
//! *has* one: it boots by replaying a project's `journal.jsonl`, and then stays current by
//! following the same file as it grows. Everything about the tree is still `marion-core`'s — this
//! module owns a cursor, a clock-free poll, and the honest answer to *"is what I am serving still
//! what the journal says?"*
//!
//! # Why it tails the journal instead of being updated where marion emits
//!
//! The alternative is real and was rejected on a structural ground, not a taste one. `marion run`
//! and each `marion-supervisor mcp` bridge are **separate processes** (`journal.rs` opens its
//! concurrency argument with exactly this), and a child's whole lifecycle — `SpawnIntent`,
//! `Spawned`, `Exited`, `ContractPersisted` — is written by the *bridge's* process, which is where
//! a child is actually driven. A registry updated at the emission sites inside one process would
//! therefore not be *at risk* of drifting from the journal about the other process's nodes; it
//! would be **unable to see them at all**. Tailing is not the slower correct option, it is the only
//! one, and it also happens to be the one with a single derivation — the drift `run.rs` names as
//! "one derivation, two names" is precisely what a second update path would create.
//!
//! **The latency cost is smaller than it reads.** §4.3's ~50 ms group commit delays the *fsync*,
//! not the `write(2)`: the bytes are in the page cache and visible to another process the moment
//! the writer returns, which `journal.rs`'s own barrier test asserts in as many words ("still
//! readable immediately, because the bytes are in the file either way"). What a follower pays is
//! its poll interval, and re-parsing only the bytes that are new.
//!
//! # Its relationship to `watch.rs`
//!
//! They are not merged, and the reason is that their cursors start at **opposite ends by design**:
//! `JournalWatch::at_end` deliberately begins past everything already written, because one run's
//! view must not narrate the project's history; a registry begins at byte 0, because §9's criterion
//! is the whole forest the journal records. One cursor cannot serve both, and folding a view's
//! ignore-the-root rule and event vocabulary into the authority would put rendering policy inside
//! the registry.
//!
//! What they genuinely shared was one rule — *advance only to the intact prefix* — written twice.
//! That now lives once, in [`marion_core::registry::Replay::extend`], which both call. Promoting it
//! there also fixed a hole a viewer could not see: the per-writer ordinal map used to be a local of
//! `replay`, so a reader polling a growing file reset it every chunk and could never detect a lost
//! record **at a chunk boundary**. A tailing registry is exactly a reader that only ever sees
//! chunks.
//!
//! # Locking
//!
//! Three layers, and only the middle one is a lock.
//!
//! * **The file: none.** Append-only means bytes already read never change, so a reader needs no
//!   coordination at all; the writers' story is `O_APPEND` atomicity under `MAX_RECORD_BYTES` and
//!   is unchanged (`journal.rs`).
//! * **In-process: one `Mutex`**, and every acquisition takes a **poisoned** lock rather than
//!   panicking — see [`LiveRegistry::read`].
//! * **Across processes: none, and none is owed here.** Two supervisors over one project is
//!   prevented by §5.7's start race (bind-then-publish or a lockfile, *"which one marion uses is
//!   not settled here"*), which is the socket's problem and not this module's.
//!
//! # What it deliberately does not answer yet
//!
//! * **`marion_core::proto::NodeSummary`.** One of its fields still has no source in the journal:
//!   `name` (there is no `node/rename`). Building one here means fabricating it, which is the thing
//!   `marion-core`'s `ReplayedNode` refuses by making `intent` an `Option`. `timeout` used to be
//!   the second of those and is not any more: `SpawnIntent` records the bound the launch resolved,
//!   so the projection reports the clock a node is under and falls back to its agent type only
//!   where an older journal is silent.
//! * **`marion_core::proto::AttachMode`.** Its `ResubscribeFrom` arm asserts that *the supervisor still
//!   holds the channel* (§6.2, §7.3.3) — live supervisor state, which no journal can report.
//!   Deriving it from replay would hand a re-attaching client a live-node verdict for a node whose
//!   channel nobody holds, which is the one answer §7.3.3 cannot survive being wrong about. The
//!   handler's `attach_mode` is where the two meet, and it answers `ReplayResumable` for every
//!   non-`Live` reap state — an `Orphaned` node included — for exactly this reason.
//! # §7.2's restart marking, and where it happens
//!
//! `marion-core`'s replay is explicit that `Live` → `Orphaned` is not replay's job. It is
//! [`crate::restart`]'s, and [`Registry::boot_path`] runs it **once, on the boot tree, before the
//! first poll** — see the comment there for why that instant and no other. What this module owns is
//! the timing; the judgement, and everything it refuses to decide, is argued in `restart.rs`.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use marion_core::paths::ProjectDir;
use marion_core::proto::ReplayPoint;
use marion_core::registry::{Replay, SeqGap, Truncation};

use crate::journal::JournalError;

/// Whether the tree being served is still the journal's, **and whether the registry can still tell**.
///
/// Four readings, not two, because the collapses are the failure. Fold `Unreadable` into "nothing
/// new" and a journal that vanished is indistinguishable from one with nothing to say; fold
/// `Stopped` into it as well and a registry that has stopped following is indistinguishable from a
/// tree that stopped changing. Both collapses serve a stale tree as a current one, which is exactly
/// what a registry exists not to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Reading the file, current with its intact prefix. This is also what "nothing new" looks
    /// like, which is correct: a quiet journal is not a fault, and [`Registry::read_point`] is what
    /// distinguishes quiet from advancing.
    Following,
    /// The last poll could not read the file. **Transient by construction** — the next poll retries
    /// and a journal that comes back is followed again — but it is never silent, because the
    /// registry is stale for as long as it holds.
    Unreadable { reason: String },
    /// The registry stopped following, for good, and why. Reached by corruption (a complete line
    /// that is not a record) or by the file getting shorter. A registry that goes quiet on its own
    /// is the failure `watch.rs` was written to remove, one layer up: here the stale tree would be
    /// served as an authority rather than merely displayed.
    Stopped { reason: String },
}

/// A project's journal, replayed and then followed.
///
/// Poll-driven and clock-free, so it is testable with no thread and no timer; [`LiveRegistry`] is
/// the thing that drives it.
#[derive(Debug, Clone)]
pub struct Registry {
    path: PathBuf,
    tree: Replay,
    /// Bytes folded in. Always a record boundary — the intact prefix and no further.
    offset: u64,
    boot: ReplayPoint,
    /// Gaps the boot read found, as a count into [`Replay::gaps`]. A count rather than a copy
    /// because the list only grows and the boot's share of it is its prefix.
    boot_gaps: usize,
    booted_complete: bool,
    status: Status,
    polls: u64,
    /// Whether the file has ever been opened. What separates *"this project has not run yet"* —
    /// a journal that does not exist, which is an empty tree — from *"the journal I was reading is
    /// gone"*, which is [`Status::Unreadable`].
    seen_file: bool,
    /// §7.2's restart verdicts for the boot tree. See [`Self::restart_marks`].
    restart_marks: Vec<crate::restart::Marked>,
}

impl Registry {
    /// Boot by replaying the project's journal.
    pub fn boot(project: &ProjectDir) -> Result<Self, JournalError> {
        Self::boot_path(&project.journal())
    }

    /// The same, naming the file directly.
    ///
    /// **A missing journal is an empty tree; an unreadable one is an error.** The same split
    /// `journal::read` already makes, and for the sharper reason here: a project that has never run
    /// has no file and no nodes, but answering "no nodes" to a permission or hardware fault would
    /// be a registry claiming marion has nothing running — the one claim it least may make wrongly.
    ///
    /// **A corrupt line is neither.** It boots, serving the intact prefix, with
    /// [`Status::Stopped`] and [`Self::booted_complete`] false: refusing to boot would take a
    /// supervisor down over a file it can mostly read while real agent processes are running, and
    /// booting silently would present a prefix as the tree.
    pub fn boot_path(path: &Path) -> Result<Self, JournalError> {
        let bytes = match std::fs::read(path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let seen_file = bytes.is_some();
        let bytes = bytes.unwrap_or_default();
        let mut tree = Replay::default();
        let consumed = tree.extend(&bytes);
        // **§7.2's restart marking, here and nowhere else.**
        //
        // Everything in `tree` at this instant is what the journal recorded *before this supervisor
        // existed*, so a node still `Live` is one whose fate this supervisor has no record of
        // deciding. What that does **not** establish — and an earlier reading of this comment
        // implied it did — is that the node's writer is gone. A bridge or a `marion run` that
        // predates the boot can still be driving it and can still write a truthful terminal record
        // afterwards, which is why the verdict is derived and why `Replay::apply` retracts it when
        // that record lands. §7.2 covers both worlds deliberately: *"the process may be gone or
        // still running with marion no longer attached"*.
        //
        // So the boot restriction is not a claim about liveness. It is that boot is the only
        // instant where the record-only verdict is **useful without being false in practice**:
        // re-running it on every poll would mark every healthy child, because a child writes
        // nothing that decides its fate between `Spawned` and `Exited` and is `is_unresolved` for
        // its whole working life (`re_marking_on_every_poll_would_orphan_a_child_that_is_merely_
        // still_working` is that proof). At boot the tree holds only work no caller is waiting on
        // *this* supervisor for, so the same verdict costs nothing it should not cost.
        //
        // **The honest gap this leaves**, rather than a silence: a node that arrives after boot and
        // whose writer then dies — a bridge killed on its harness's timer (s16) — is never marked,
        // and this supervisor cannot tell. It never owned that bridge, its channel, or its child,
        // and *"this supervisor watched the record arrive"* is not *"this supervisor still controls
        // the writer"*. The sound trigger is the loss of an attachment marion held, which marion
        // has to hold first: §11 item 28's step (c). No timer is invented here in its place, because
        // a timer would be the false-positive case above with a delay on it.
        let restart_marks = crate::restart::apply(&mut tree);
        let status = match &tree.truncation {
            Some(Truncation::Unparsable { .. }) => Status::Stopped {
                reason: unparsable_reason(path, consumed as u64),
            },
            // A torn final line is the expected state after a crash (§7.4) and the expected state
            // of a file another process is appending to. Nothing to report; it is re-read.
            Some(Truncation::UnterminatedTail { .. }) | None => Status::Following,
        };
        Ok(Self {
            path: path.to_path_buf(),
            boot: point(&tree),
            boot_gaps: tree.gaps.len(),
            booted_complete: tree.gaps.is_empty() && !matches!(status, Status::Stopped { .. }),
            offset: consumed as u64,
            tree,
            status,
            polls: 0,
            seen_file,
            restart_marks,
        })
    }

    /// **What §7.2's restart pass concluded about this boot's tree**, including the classes it
    /// refused to decide.
    ///
    /// Carried rather than re-derivable, and for the same reason as [`Self::boot_gaps`]: once the
    /// tree has been marked, an `Orphaned` node is no longer `is_unresolved`, so asking the tree
    /// again would answer "nothing was marked". More importantly the *refusals* —
    /// [`crate::restart::Marking::ReapIntentUnresolved`] above all — leave the tree byte-identical
    /// to what replay produced, so they exist in this list or nowhere.
    pub fn restart_marks(&self) -> &[crate::restart::Marked] {
        &self.restart_marks
    }

    /// The tree, as the journal records it.
    pub fn tree(&self) -> &Replay {
        &self.tree
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// **The project directory this registry is a reading of** — derived from the journal's own
    /// path, never remembered separately.
    ///
    /// [`Self::boot_path`] exists so a registry can be built over a file rather than over a
    /// [`ProjectDir`], which is what every test here does and what keeps this module free of the
    /// path layout. That leaves a caller which needs a *sibling* of the journal — a node's
    /// `events.jsonl`, one directory down — with nowhere to ask. Storing a second copy of the
    /// project dir would make it possible for the two to disagree about which project this
    /// registry is reading, so it is computed instead: the journal is `<state>/<hash>/journal.jsonl`
    /// by [`ProjectDir::journal`], and [`ProjectDir::from_hash`] is documented for exactly this
    /// direction — *"a journal replay names the directory it was read from; recomputing the hash
    /// would need the project root to still exist"*.
    ///
    /// `None` where the path has no such shape, which is the fixture that named a journal in a
    /// filesystem root. A caller gets a refusal it can print rather than a fabricated directory.
    pub fn project(&self) -> Option<ProjectDir> {
        let dir = self.path.parent()?;
        let state = dir.parent()?;
        let hash = dir.file_name()?.to_str()?;
        Some(ProjectDir::from_hash(state, hash))
    }

    /// **What this registry's own boot read** — §7.3.3's seam, as a value rather than an
    /// implication. *"Replay to the journal's own read point, then subscribe from there"* is only a
    /// procedure if the read point is something the registry can hand over; a supervisor that had
    /// to say "wherever I got to" could not be re-attached to correctly.
    pub fn boot_point(&self) -> &ReplayPoint {
        &self.boot
    }

    /// The read point **now**, which moves as the tail is folded in. Distinct from
    /// [`Self::boot_point`] on purpose: a client attaching mid-life needs where the registry is,
    /// and an audit of a restart needs where it started.
    pub fn read_point(&self) -> ReplayPoint {
        point(&self.tree)
    }

    /// **A number that changes whenever the tree can have**: the bytes folded in. Cheaper than
    /// [`Self::read_point`] (no copy) for a caller that only needs "anything since I last looked?"
    pub fn generation(&self) -> u64 {
        self.offset
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Polls attempted since boot. With [`Self::read_point`], this is what separates *"the journal
    /// has nothing new"* from *"nobody is reading the journal"* — two states with an identical tree.
    pub fn polls(&self) -> u64 {
        self.polls
    }

    /// The records that were written and are not in the file, as of the boot read (§4.2's
    /// `Ordinal` loss). **Reported rather than repaired**: a tree replayed over a hole can be
    /// structurally identical to one replayed clean — a lost `Spawned` for a node that also has an
    /// `Exited` moves nothing visible — so if this were not carried separately, a partial tree
    /// would present as a complete one, which is this repo's documented failure class.
    pub fn boot_gaps(&self) -> &[SeqGap] {
        &self.tree.gaps[..self.boot_gaps]
    }

    /// Whether the boot read can vouch for the tree it produced: no lost ordinals, and no line it
    /// refused to read. `true` for a project that has never run — nothing read, nothing missing.
    pub fn booted_complete(&self) -> bool {
        self.booted_complete
    }

    /// Fold in whatever has been appended since the last poll, and answer how many **records** that
    /// was. Zero is the overwhelmingly common answer and costs one `open` and one `stat`.
    ///
    /// Never fails and never panics: every way this can go wrong is a [`Status`], because a
    /// registry that returned an error would hand its caller a decision §5.7 has already made —
    /// a supervisor with live nodes keeps running.
    pub fn poll(&mut self) -> usize {
        self.polls += 1;
        if matches!(self.status, Status::Stopped { .. }) {
            return 0;
        }
        let fresh = match self.read_new() {
            Ok(None) => {
                // A read that succeeded and found nothing **clears** a previous `Unreadable`. It
                // has to: `Unreadable` is a claim that the tree may be stale, and leaving it set
                // after marion has looked and found the file complete would keep asserting a
                // staleness that is over — the mirror of the collapse this enum exists to prevent.
                self.status = Status::Following;
                return 0;
            }
            Ok(Some(bytes)) => bytes,
            Err(status) => {
                self.status = status;
                return 0;
            }
        };
        let before = self.tree.records;
        self.offset += self.tree.extend(&fresh) as u64;
        self.status = match &self.tree.truncation {
            Some(Truncation::Unparsable { .. }) => Status::Stopped {
                reason: unparsable_reason(&self.path, self.offset),
            },
            Some(Truncation::UnterminatedTail { .. }) | None => Status::Following,
        };
        self.tree.records - before
    }

    /// The bytes past the cursor. `Ok(None)` is "nothing new"; `Err` carries the status that
    /// explains why there was no reading at all.
    fn read_new(&mut self) -> Result<Option<Vec<u8>>, Status> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            // A journal that does not exist *yet* is a project that has not run, not a fault. One
            // that stops existing after the registry read it is the opposite, and the two are the
            // same `NotFound`, so `seen_file` is what tells them apart.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !self.seen_file => {
                return Ok(None);
            }
            Err(e) => return Err(unreadable(&self.path, &e)),
        };
        self.seen_file = true;
        let len = f.metadata().map_err(|e| unreadable(&self.path, &e))?.len();
        if len == self.offset {
            return Ok(None);
        }
        if len < self.offset {
            // An append-only file never gets shorter. This one is not the file the registry booted
            // against, and an authority may not keep serving a tree from a file it no longer
            // recognises — where `watch.rs` may show less, this must stop and say so.
            return Err(Status::Stopped {
                reason: format!(
                    "{} is {} bytes, shorter than the {} marion had already read; an append-only \
                     journal never shrinks, so this is not the file the registry booted against \
                     and it has stopped following it",
                    self.path.display(),
                    len,
                    self.offset
                ),
            });
        }
        f.seek(SeekFrom::Start(self.offset))
            .map_err(|e| unreadable(&self.path, &e))?;
        let mut buf = Vec::with_capacity((len - self.offset) as usize);
        f.take(len - self.offset)
            .read_to_end(&mut buf)
            .map_err(|e| unreadable(&self.path, &e))?;
        Ok(Some(buf))
    }
}

/// §7.3.3's point, built from the reading rather than remembered alongside it.
fn point(tree: &Replay) -> ReplayPoint {
    ReplayPoint {
        records: tree.records as u64,
        src_seq: tree.last_src_seq.clone(),
    }
}

fn unreadable(path: &Path, e: &std::io::Error) -> Status {
    Status::Unreadable {
        reason: format!(
            "marion could not read {} this poll ({e}); the tree it is serving is as of its last \
             successful read and will be current again when the file is readable",
            path.display()
        ),
    }
}

fn unparsable_reason(path: &Path, offset: u64) -> String {
    format!(
        "{} carries a complete line at byte {offset} that is not a journal record; on an \
         append-only file that is corruption rather than a torn write, so marion stopped \
         following it there rather than narrating a tree from bytes it does not understand. The \
         nodes read before that point are still what the journal says.",
        path.display()
    )
}

/// A [`Registry`] kept current by a thread of its own, shared with whoever reads it.
///
/// This is the *running* half of plan item 3.3: a registry nobody has to remember to poll.
///
/// **Woken, not ticking.** The follower blocks until the journal can have changed: this process's
/// own appends wake it through [`crate::journal::append_at`], another process's through the file's
/// change notification ([`crate::wake::Watch`]) — which sees every writer, and a replaced or
/// removed journal re-arms it — and `Self::halt` through its stop flag's own descriptor. With
/// every descriptor it waits with no timeout at all; only when one could not be had does it
/// re-check at [`crate::wake::DEGRADED_RECHECK`]. It used to poll every 10 ms, which on an idle supervisor was
/// a hundred `open`s and a hundred wakeups a second of pure cost. Every decision point
/// (`session/quit`, the idle-exit predicate) still calls [`Self::refresh`] synchronously, so no
/// correctness claim rests on the follower's timing.
pub struct LiveRegistry {
    inner: Arc<Mutex<Registry>>,
    /// Raised by [`Self::halt`]. A [`crate::wake::Flag`], whose descriptor stays readable once
    /// raised and is never drained, so the halt reaches the follower whatever the append pipe's
    /// drain is doing at that moment.
    stop: Arc<crate::wake::Flag>,
    /// Wakes the follower on this process's appends. Held here, never read: the journal keeps
    /// only a weak reference to its listeners, so this is what keeps the pipe registered for as
    /// long as the follower runs. `None` only when no descriptor could be had, in which case the
    /// follower re-checks at the degraded bound.
    _append_wake: Option<Arc<crate::wake::Pipe>>,
    changes: Arc<crate::wake::Signal>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LiveRegistry {
    /// Start following: fold whenever the journal is written.
    ///
    /// **The loop reads the stop flag *before* its poll and returns *after* it**, which is the same
    /// rule `bin/marion.rs`'s `follow_journal` is written to and for the same reason: records
    /// written in the last moments before a shutdown are exactly the ones a run cares about, and a
    /// loop that returned on the flag before polling would drop them and end the reading on a lie.
    ///
    /// **Drain, then look, re-arm, then read**, every pass: a write that lands after the read
    /// leaves a wake pending for the next wait, so no append can fall between a poll and the wait
    /// after it. The stop flag is waited on through its own descriptor, never through the append
    /// pipe, so a halt cannot be lost to a drain.
    pub fn follow(registry: Registry) -> Self {
        Self::follow_with(registry, None)
    }

    /// [`Self::follow`], with `before_drain` run on the follower thread at the top of every pass,
    /// just before the append pipe is drained — the instant a halt is easiest to lose. `None`
    /// everywhere but a test that has to land a halt exactly there.
    fn follow_with(registry: Registry, before_drain: Option<BeforeDrain>) -> Self {
        let path = registry.path().to_path_buf();
        let inner = Arc::new(Mutex::new(registry));
        let stop = Arc::new(crate::wake::Flag::new());
        let changes = crate::wake::Signal::new();
        register_changes(&path, &changes);
        let wake = crate::wake::Pipe::new().ok().map(Arc::new);
        if let Some(wake) = &wake {
            crate::journal::listen(&path, wake);
        }
        let thread = {
            let inner = Arc::clone(&inner);
            let stop = Arc::clone(&stop);
            let changes = Arc::clone(&changes);
            let wake = wake.clone();
            std::thread::spawn(move || {
                let mut watch = crate::wake::Watch::new(&path);
                loop {
                    if let Some(hook) = &before_drain {
                        hook(&stop);
                    }
                    // Drain, then look. The stop flag has a descriptor of its own in the wait
                    // below, so a halt is never a wake this drain could swallow.
                    if let Some(wake) = &wake {
                        wake.drain();
                    }
                    let done = stop.load(Ordering::SeqCst);
                    watch.rearm();
                    fold(&inner, &changes);
                    if done {
                        return;
                    }
                    crate::wake::wait_until(
                        &[wake.as_ref().map(|w| w.fd()), watch.fd(), stop.fd()],
                        None,
                    );
                }
            })
        };
        Self {
            inner,
            stop,
            _append_wake: wake,
            changes,
            thread: Some(thread),
        }
    }

    /// **"The registry changed"**, for anyone who would otherwise poll it: notified whenever a
    /// fold took in records or moved [`Registry::status`], and by the supervisor's handler when its
    /// own state that the accept loop reads changes. Wait with [`crate::wake::Signal::wait_past`]
    /// or attach a pipe to include it in a `poll`.
    pub fn changes(&self) -> Arc<crate::wake::Signal> {
        Arc::clone(&self.changes)
    }

    /// Read the registry under the lock.
    ///
    /// **A poisoned lock is taken, not unwrapped.** A panic in one reader must not become the
    /// supervisor's death: §5.7 requires a supervisor with at least one non-terminal node to keep
    /// running, and it cannot do that from inside a `PoisonError` unwrap — the processes it is
    /// holding would outlive it, untracked, which is the exact outcome §7.2 spends a page
    /// preventing. This is `watch.rs`'s rule (*the observer must never end the thing it observes*)
    /// one layer up, and the same idiom `journal.rs` and `bin/marion.rs` already use.
    ///
    /// The state behind the lock survives it because the only thing done under it is
    /// [`Registry::poll`], and `Replay::extend` is total and infallible by construction — there is
    /// no half-applied record for a panic to leave behind.
    pub fn read<T>(&self, f: impl FnOnce(&Registry) -> T) -> T {
        f(&lock(&self.inner))
    }

    /// Fold bytes that are already on disk now, without waiting for the follower's next tick.
    ///
    /// A lifecycle handler cannot append an intent or confirmation and then answer from a stale
    /// tree: that would let a second quit race the poll interval and repeat an irreversible act.
    /// The background follower remains the ordinary path; decision points use this synchronous
    /// path because ordering, not elapsed time, is their contract.
    pub fn refresh(&self) -> usize {
        fold(&self.inner, &self.changes)
    }

    /// Stop following and hand back the final reading, after one last poll.
    pub fn stop(mut self) -> Registry {
        self.halt();
        self.read(|r| r.clone())
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// [`LiveRegistry::follow_with`]'s test hook: handed the follower's stop flag.
type BeforeDrain = Box<dyn Fn(&crate::wake::Flag) + Send>;

impl Drop for LiveRegistry {
    /// A dropped handle must not leave a thread polling a file forever. `halt` is idempotent, so
    /// this is a no-op after [`LiveRegistry::stop`].
    fn drop(&mut self) {
        self.halt();
    }
}

/// Every live follower's change signal in this process, by journal path — for a waiter that holds
/// the project but not the registry (`descendant_gate`'s hold). Weak: a stopped follower is not
/// kept alive by being findable.
static CHANGES: Mutex<Vec<(PathBuf, std::sync::Weak<crate::wake::Signal>)>> =
    Mutex::new(Vec::new());

fn register_changes(path: &Path, changes: &Arc<crate::wake::Signal>) {
    let mut all = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(_, c)| c.strong_count() > 0);
    all.push((path.to_path_buf(), Arc::downgrade(changes)));
}

/// [`LiveRegistry::changes`] for whichever follower in this process is reading `journal`, if one
/// is. `None` means nothing will report a change and the caller keeps its own cadence.
pub(crate) fn changes_for(journal: &Path) -> Option<Arc<crate::wake::Signal>> {
    let all = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    all.iter()
        .rev()
        .filter(|(p, _)| p == journal)
        .find_map(|(_, c)| c.upgrade())
}

/// One poll, and a [`LiveRegistry::changes`] notification if it changed anything a reader can see.
/// The notification is sent after the lock is released, so a woken reader never queues on it.
fn fold(inner: &Mutex<Registry>, changes: &crate::wake::Signal) -> usize {
    let mut registry = lock(inner);
    let before = registry.status.clone();
    let folded = registry.poll();
    let changed = folded > 0 || registry.status != before;
    drop(registry);
    if changed {
        changes.notify();
    }
    folded
}

fn lock(inner: &Mutex<Registry>) -> std::sync::MutexGuard<'_, Registry> {
    inner.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use marion_core::contract::{AgentId, ExitStatus, ProcessExit};
    use marion_core::harness::Harness;
    use marion_core::journal::{
        Exited, JournalRecord, RecordKind, SpawnIntent, Spawned, WriterId, encode,
    };
    use marion_testsupport::{append, scratch, until};
    use std::path::Path;

    fn line(writer: &str, seq: u64, kind: RecordKind) -> Vec<u8> {
        encode(&JournalRecord {
            writer: WriterId(writer.into()),
            seq,
            ts: marion_core::encoding::SystemTime::from_unix_millis(1_785_625_628_619),
            mono_ns: seq,
            provenance: marion_core::ir::Provenance::marion(),
            src_seq: None,
            kind,
        })
        .expect("a record encodes")
    }

    fn id(s: &str) -> AgentId {
        AgentId(s.into())
    }

    fn intent(agent: &str, parent: Option<&str>) -> RecordKind {
        RecordKind::SpawnIntent(SpawnIntent {
            budget: None,
            review_of: None,
            agent_id: id(agent),
            parent_id: parent.map(id),
            agent_type: "codex-impl".into(),
            harness: Harness::Codex,
            depth: u32::from(parent.is_some()),
            task_id: None,
            timeout_secs: None,
            verification: vec![],
            race: None,
            workflow: None,
            trust: Default::default(),
            run: None,
            base: None,
            report_schema: None,
        })
    }

    fn spawned(agent: &str) -> RecordKind {
        RecordKind::Spawned(Spawned {
            repo_config_held: Default::default(),
            agent_id: id(agent),
            harness_version: "0.9.0".into(),
            model: None,
            pid: Some(7),
            start_id: None,
            provider: None,
            route: None,
            credential: None,
        })
    }

    fn exited(agent: &str) -> RecordKind {
        RecordKind::Exited(Exited {
            agent_id: id(agent),
            status: ExitStatus::Ok,
            exit: ProcessExit {
                code: Some(0),
                signal: None,
                description: "clean exit".into(),
            },
        })
    }

    /// A journal with a root, a child and both terminals — written with the ordinals a real writer
    /// would produce, unless `skip` names one to leave out.
    fn journal(path: &Path, skip: Option<u64>) {
        let kinds = [
            intent("root", None),
            spawned("root"),
            intent("child", Some("root")),
            spawned("child"),
            exited("child"),
            exited("root"),
        ];
        for (seq, kind) in kinds.into_iter().enumerate() {
            let seq = seq as u64;
            if skip == Some(seq) {
                continue;
            }
            append(path, &line("w", seq, kind));
        }
    }

    /// **§7.2's marking is the boot's, not the poll's** — the one wiring claim this module makes.
    ///
    /// A node the journal already held when the supervisor started is a node whose fate this
    /// supervisor has no record of deciding, so it is `Orphaned`. A node that *appears while this
    /// supervisor is following* is left alone — not because this supervisor knows the node's writer
    /// is still alive (it does not; see [`Registry::boot_path`]), but because the verdict is only
    /// *useful* where everything in the tree predates this process, and re-running it later marks
    /// healthy work. The sibling test below is the proof of that second half.
    #[test]
    fn boot_marks_a_live_node_orphaned_and_a_node_that_arrives_afterwards_is_left_alone() {
        let dir = scratch("registry-restart-marking");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("before", None)));
        append(&path, &line("w", 1, spawned("before")));

        let mut r = Registry::boot_path(&path).expect("a readable journal boots");
        assert_eq!(
            r.restart_marks(),
            [crate::restart::Marked {
                agent_id: id("before"),
                marking: crate::restart::Marking::Orphaned,
            }],
        );
        assert_eq!(
            r.tree().get(&id("before")).unwrap().reap_state,
            marion_core::node::ReapState::Orphaned,
        );

        append(&path, &line("w", 2, intent("after", None)));
        append(&path, &line("w", 3, spawned("after")));
        assert_eq!(r.poll(), 2, "the two new records were folded in");
        assert_eq!(
            r.tree().get(&id("after")).unwrap().reap_state,
            marion_core::node::ReapState::Live,
            "a node this supervisor watched arrive is not one it lost",
        );
        assert_eq!(
            r.restart_marks().len(),
            1,
            "the boot's verdict list does not grow as the journal does",
        );
        assert_eq!(
            r.tree().get(&id("before")).unwrap().reap_state,
            marion_core::node::ReapState::Orphaned,
            "and polling does not undo the marking",
        );
    }

    /// **Why the pass may not simply be re-run on every poll**, stated as the thing that would go
    /// wrong rather than as a preference.
    ///
    /// `is_unresolved()` is true for a healthy child for the *entire time it is working*: between
    /// its `Spawned` and its `Exited` a child writes nothing that decides its fate, so it sits
    /// `Running` with no reap intent and no abort — indistinguishable, on the record alone, from a
    /// node marion lost. A pass re-run on every poll would therefore mark **every** running child
    /// `Orphaned` on the poll after its `Spawned` lands, flip §7.6's descendant gating for it, and
    /// drop it out of §5.7's residency. Not a corner case; the common one.
    ///
    /// This test drives exactly that: the pass is re-run over the tree mid-run and *does* return a
    /// verdict, then the child's own exit arrives and proves the verdict was false. What makes the
    /// boot instant different is not knowledge about writers — a bridge that predates the boot can
    /// be just as alive, which is what the supersession test below is about — it is that at boot
    /// the tree contains only work no live caller is waiting on this supervisor for.
    #[test]
    fn re_marking_on_every_poll_would_orphan_a_child_that_is_merely_still_working() {
        let dir = scratch("registry-restart-not-per-poll");
        let path = dir.join("journal.jsonl");
        let mut r = Registry::boot_path(&path).expect("a missing journal boots empty");
        assert!(r.restart_marks().is_empty());

        append(&path, &line("w", 0, intent("working", None)));
        append(&path, &line("w", 1, spawned("working")));
        assert_eq!(r.poll(), 2);
        assert_eq!(
            r.tree().get(&id("working")).unwrap().reap_state,
            marion_core::node::ReapState::Live,
            "the poll does not mark, which is the behaviour this test defends",
        );

        // What a per-poll pass would have concluded about this perfectly healthy child.
        let mut hypothetical = r.tree().clone();
        assert_eq!(
            crate::restart::mark(&hypothetical)
                .iter()
                .map(|m| m.agent_id.0.as_str())
                .collect::<Vec<_>>(),
            ["working"],
            "a child between Spawned and Exited is `is_unresolved` and would be marked",
        );
        crate::restart::apply(&mut hypothetical);

        // And the child was working the whole time, which is what makes that verdict false.
        append(&path, &line("w", 2, exited("working")));
        assert_eq!(r.poll(), 1);
        assert_eq!(
            r.tree().get(&id("working")).unwrap().state,
            marion_core::node::NodeState::Exited(ExitStatus::Ok),
        );
        assert_eq!(
            r.restart_marks(),
            [],
            "and this supervisor never claimed to have lost it",
        );
    }

    /// **A later truthful `Exited` supersedes the marking in the registry that made it** — the
    /// production path, not a re-derivation.
    ///
    /// The marking is derived rather than journaled precisely because a node marion lost may still
    /// be driven by a live process that writes a truthful terminal record afterwards (§11 items 28
    /// and 30). That argument is about **this** registry: the supervisor that marked the node is
    /// the one following the journal when the record lands, and it is the one whose subscribers
    /// read the tree. A test that replays the whole journal afresh proves only that a *reboot*
    /// re-derives correctly, which was never in doubt.
    #[test]
    fn an_exit_appended_after_the_marking_supersedes_it_in_the_registry_that_marked_it() {
        let dir = scratch("registry-restart-superseded");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("lost", None)));
        append(&path, &line("w", 1, spawned("lost")));

        let mut r = Registry::boot_path(&path).expect("a readable journal boots");
        assert_eq!(
            r.tree().get(&id("lost")).unwrap().reap_state,
            marion_core::node::ReapState::Orphaned,
            "the boot marked it, which is the premise of the rest of this test",
        );

        // The bridge that was in fact still driving it finished and wrote its exit.
        append(&path, &line("w", 2, exited("lost")));
        assert_eq!(r.poll(), 1, "the exit was folded in");

        let n = r.tree().get(&id("lost")).unwrap();
        assert_eq!(
            n.state,
            marion_core::node::NodeState::Exited(ExitStatus::Ok),
            "the journal now records the fate",
        );
        assert_eq!(
            n.reap_state,
            marion_core::node::ReapState::Live,
            "§7.2: a derived marking is superseded by the record that decides the fate; a tree \
             reading Exited and Orphaned at once contradicts itself",
        );
        assert_eq!(
            n.reap_state,
            marion_core::registry::replay(&std::fs::read(&path).unwrap())
                .get(&id("lost"))
                .unwrap()
                .reap_state,
            "and it agrees with what a fresh boot over the same bytes would read",
        );
    }

    /// A journal whose nodes all reached a recorded fate leaves the restart pass with nothing to
    /// say — the negative control for the test above, so "everything is orphaned" cannot pass it.
    #[test]
    fn booting_over_a_fully_resolved_journal_marks_nothing() {
        let dir = scratch("registry-restart-clean");
        let path = dir.join("journal.jsonl");
        journal(&path, None);
        let r = Registry::boot_path(&path).expect("a readable journal boots");
        assert!(
            r.restart_marks().is_empty(),
            "both nodes exited on the record"
        );
        for n in r.tree().nodes() {
            assert_eq!(
                n.reap_state,
                marion_core::node::ReapState::Live,
                "{} exited; it was never lost",
                n.agent_id.0
            );
        }
    }

    /// **Boot from replay is the registry's start**, and it can say what it read.
    #[test]
    fn a_registry_boots_from_an_existing_journal_and_states_its_own_read_point() {
        let dir = scratch("registry-boot");
        let path = dir.join("journal.jsonl");
        journal(&path, None);

        let r = Registry::boot_path(&path).expect("a readable journal boots");
        assert_eq!(
            r.tree()
                .nodes()
                .iter()
                .map(|n| n.agent_id.0.as_str())
                .collect::<Vec<_>>(),
            ["root", "child"],
        );
        assert_eq!(
            r.tree().get(&id("child")).unwrap().parent_id(),
            Some(&id("root"))
        );
        assert_eq!(r.boot_point().records, 6);
        assert_eq!(r.boot_point().src_seq, None);
        assert!(r.booted_complete());
        assert_eq!(r.status(), &Status::Following);
        // §7.3.3's seam is a *value*, not an implication: it is the same before any poll…
        assert_eq!(r.read_point(), r.boot_point().clone());
    }

    /// **NC — a gap at boot is visible, and the tree alone cannot show it.**
    ///
    /// The two journals differ by one lost record and produce the **same tree**: `Spawned` for a
    /// node that also has an `Exited` moves nothing replay reports structurally. So if the gap were
    /// not carried separately, a registry booted over a hole would be indistinguishable from one
    /// booted clean — which is this repo's documented failure class, a partial tree presented as
    /// complete. The assertion is therefore stated *both* ways: the trees are equal, and the
    /// registries are not.
    #[test]
    fn a_registry_booted_over_a_lost_record_is_distinguishable_from_one_booted_clean() {
        let dir = scratch("registry-gap");
        let clean_path = dir.join("clean.jsonl");
        let holed_path = dir.join("holed.jsonl");
        journal(&clean_path, None);
        journal(&holed_path, Some(3));

        let clean = Registry::boot_path(&clean_path).unwrap();
        let holed = Registry::boot_path(&holed_path).unwrap();

        assert_eq!(
            clean
                .tree()
                .nodes()
                .iter()
                .map(|n| n.agent_id.clone())
                .collect::<Vec<_>>(),
            holed
                .tree()
                .nodes()
                .iter()
                .map(|n| n.agent_id.clone())
                .collect::<Vec<_>>(),
            "same nodes and same edges: the tree is exactly where the loss does not show"
        );

        assert!(clean.booted_complete());
        assert!(clean.boot_gaps().is_empty());
        assert!(
            !holed.booted_complete(),
            "a registry over a hole must not claim a complete reading"
        );
        assert_eq!(
            holed.boot_gaps(),
            [SeqGap {
                writer: WriterId("w".into()),
                expected: 3,
                found: 4,
            }],
            "§4.2's Ordinal loss, named: which writer, what was expected, what arrived"
        );
    }

    /// A complete line that is not a record is corruption on an append-only file. The registry
    /// serves the intact prefix, **says it stopped**, and never advances past it — including over
    /// records appended afterwards, which is the half that would otherwise look like recovery.
    #[test]
    fn a_registry_booted_over_a_corrupt_line_serves_the_prefix_and_says_it_stopped() {
        let dir = scratch("registry-corrupt");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        append(&path, b"this is not a journal record at all\n");
        append(&path, &line("w", 1, intent("child", Some("root"))));

        let mut r = Registry::boot_path(&path).expect("a partially readable journal still boots");
        assert_eq!(r.tree().nodes().len(), 1, "the intact prefix, and no more");
        assert!(!r.booted_complete());
        let Status::Stopped { reason } = r.status() else {
            panic!("{:?}", r.status())
        };
        assert!(reason.contains("not a journal record"), "{reason}");

        append(&path, &line("w", 2, exited("root")));
        assert_eq!(r.poll(), 0, "a stopped registry reads nothing further");
        assert_eq!(r.tree().nodes().len(), 1);
    }

    /// A project that has never run has no journal, and that is an empty tree rather than a fault.
    /// An **unreadable** one is the opposite: reporting an empty tree for a permission or hardware
    /// fault would claim marion has no nodes, which is the claim it least may make.
    #[test]
    fn a_missing_journal_boots_empty_and_an_unreadable_one_refuses_to_boot() {
        let dir = scratch("registry-missing");
        let r =
            Registry::boot_path(&dir.join("never-ran.jsonl")).expect("never run is not a fault");
        assert!(r.tree().nodes().is_empty());
        assert_eq!(r.boot_point().records, 0);
        assert!(r.booted_complete(), "nothing read, nothing missing");

        let as_dir = dir.join("journal-is-a-directory");
        std::fs::create_dir_all(&as_dir).unwrap();
        assert!(
            Registry::boot_path(&as_dir).is_err(),
            "a journal marion cannot read is not a journal with no records"
        );
    }

    /// **Staying current.** Records appended after boot — by a *second* writer, which is the whole
    /// reason the registry tails the file rather than being updated where marion emits (the bridge
    /// that writes a child's records is a different process) — reach the tree.
    #[test]
    fn a_booted_registry_picks_up_records_a_second_writer_appends_afterwards() {
        let dir = scratch("registry-follow");
        let path = dir.join("journal.jsonl");
        append(&path, &line("run", 0, intent("root", None)));
        let mut r = Registry::boot_path(&path).unwrap();
        assert_eq!(r.tree().nodes().len(), 1);
        assert_eq!(r.poll(), 0, "nothing new is not news");

        // The bridge process, with its own writer identity and its own ordinal from 0.
        append(&path, &line("bridge", 0, intent("child", Some("root"))));
        append(&path, &line("bridge", 1, spawned("child")));
        assert_eq!(r.poll(), 2);
        let child = r
            .tree()
            .get(&id("child"))
            .expect("the child is in the tree");
        assert_eq!(child.parent_id(), Some(&id("root")));
        assert!(child.spawn_confirmed);
        assert!(r.tree().gaps.is_empty(), "sequences are per-writer");

        append(&path, &line("bridge", 2, exited("child")));
        assert_eq!(r.poll(), 1);
        assert_eq!(
            r.tree().get(&id("child")).unwrap().state,
            marion_core::node::NodeState::Exited(ExitStatus::Ok)
        );
        // …and the read point moved with it, while the boot point did not.
        assert_eq!(r.boot_point().records, 1);
        assert_eq!(r.read_point().records, 4);
    }

    /// A half-written record is the normal case — the writer is another process appending — and it
    /// must be read **once**, when it is finished, never as garbage and never twice.
    #[test]
    fn a_record_being_written_while_the_registry_polls_is_folded_in_once_when_complete() {
        let dir = scratch("registry-torn");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        let mut r = Registry::boot_path(&path).unwrap();

        let whole = line("w", 1, intent("child", Some("root")));
        let (head, tail) = whole.split_at(whole.len() / 2);
        append(&path, head);
        assert_eq!(r.poll(), 0, "half a record is not a node");
        assert_eq!(r.tree().nodes().len(), 1);
        assert_eq!(
            r.status(),
            &Status::Following,
            "a torn tail is expected, not a fault"
        );

        append(&path, tail);
        assert_eq!(r.poll(), 1);
        assert_eq!(r.tree().nodes().len(), 2);
        assert_eq!(r.poll(), 0, "and not a second time");
    }

    /// **NC — the four readings a follower must keep apart.**
    ///
    /// *nothing new*, *something new*, *this poll could not read*, and *stopped for good*. Collapse
    /// the third into the first and a journal that vanished looks exactly like a journal with
    /// nothing to say; collapse the fourth and a registry that has stopped following looks like a
    /// tree that stopped changing. Both collapses present a stale tree as a current one, which is
    /// the thing a registry exists not to do.
    #[test]
    fn a_registry_that_stopped_updating_is_distinguishable_from_a_journal_that_went_quiet() {
        let dir = scratch("registry-liveness");

        // (1) quiet: following, polling, nothing new.
        let quiet_path = dir.join("quiet.jsonl");
        journal(&quiet_path, None);
        let mut quiet = Registry::boot_path(&quiet_path).unwrap();
        let before = quiet.read_point();
        for _ in 0..3 {
            assert_eq!(quiet.poll(), 0);
        }
        assert_eq!(quiet.status(), &Status::Following);
        assert_eq!(quiet.polls(), 3);
        assert_eq!(quiet.read_point(), before, "quiet is not stale");

        // (2) advancing: the same status, a different reading.
        append(&quiet_path, &line("w", 6, intent("second-root", None)));
        assert_eq!(quiet.poll(), 1);
        assert_eq!(quiet.status(), &Status::Following);
        assert_ne!(quiet.read_point(), before);

        // (3) unreadable: the journal it was following is gone. **Not** the same as quiet.
        let gone_path = dir.join("gone.jsonl");
        journal(&gone_path, None);
        let mut gone = Registry::boot_path(&gone_path).unwrap();
        std::fs::remove_file(&gone_path).unwrap();
        assert_eq!(gone.poll(), 0);
        let Status::Unreadable { reason } = gone.status() else {
            panic!(
                "a journal that vanished must not read as one with nothing new: {:?}",
                gone.status()
            )
        };
        assert!(!reason.is_empty());
        // Transient by construction: the next poll retries, and a journal that comes back is
        // followed again rather than being written off. **The status must clear on the read that
        // succeeds, not on the read that finds something** — otherwise a registry that is provably
        // current keeps announcing it might be stale.
        journal(&gone_path, None);
        assert_eq!(gone.poll(), 0, "the same bytes are not new bytes");
        assert_eq!(gone.status(), &Status::Following);
        append(&gone_path, &line("w", 6, intent("second-root", None)));
        assert_eq!(gone.poll(), 1);
        assert!(gone.tree().get(&id("second-root")).is_some());

        // (4) stopped: corruption. Distinguishable from all three above, and permanent.
        let dead_path = dir.join("dead.jsonl");
        journal(&dead_path, None);
        let mut dead = Registry::boot_path(&dead_path).unwrap();
        append(&dead_path, b"not a record\n");
        append(&dead_path, &line("w", 6, intent("second-root", None)));
        assert_eq!(dead.poll(), 0);
        assert!(matches!(dead.status(), Status::Stopped { .. }));
        assert_eq!(dead.poll(), 0);
        assert!(
            dead.tree().get(&id("second-root")).is_none(),
            "a stopped registry must not silently resume"
        );

        // And no two of the four statuses are the same value, so nothing downstream can conflate
        // them by accident.
        let all = [
            quiet.status().clone(),
            gone_status(),
            dead.status().clone(),
            Status::Following,
        ];
        for i in 0..all.len() {
            for k in i + 1..all.len() {
                if i == 0 && k == 3 {
                    continue; // quiet *is* Following; that is the point of (1).
                }
                assert_ne!(all[i], all[k], "statuses {i} and {k} are indistinguishable");
            }
        }
    }

    fn gone_status() -> Status {
        Status::Unreadable {
            reason: "the journal is gone".into(),
        }
    }

    /// An append-only file never gets shorter. If one does it is not the file the registry booted
    /// against, and an **authority** may not keep serving a tree from a file it no longer
    /// recognises — where a viewer (`watch.rs`) may simply show less, this must stop and say so.
    #[test]
    fn a_journal_that_shrank_stops_the_registry_rather_than_being_served_as_a_tree() {
        let dir = scratch("registry-shrink");
        let path = dir.join("journal.jsonl");
        journal(&path, None);
        let mut r = Registry::boot_path(&path).unwrap();
        std::fs::write(&path, b"").unwrap();
        assert_eq!(r.poll(), 0);
        let Status::Stopped { reason } = r.status() else {
            panic!("{:?}", r.status())
        };
        assert!(reason.contains("shorter"), "{reason}");
    }

    /// The follower keeps the registry current **without its reader polling** — which is what makes
    /// it a running registry rather than a function someone must remember to call.
    #[test]
    fn a_followed_registry_becomes_current_without_its_reader_asking() {
        let dir = scratch("registry-live");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());
        assert_eq!(live.read(|r| r.tree().nodes().len()), 1);

        append(&path, &line("w", 1, intent("child", Some("root"))));
        assert!(
            until(|| live.read(|r| r.tree().get(&id("child")).is_some())),
            "the follower never picked the child up"
        );
        let polls = live.read(|r| r.polls());
        assert!(polls > 0, "the follower polled");

        // Stopping joins, and the final poll happens **after** the stop is decided — the same rule
        // `bin/marion.rs`'s `follow_journal` is written to, so the last records written before a
        // shutdown are not lost.
        append(&path, &line("w", 2, exited("root")));
        let final_tree = live.stop();
        assert!(
            final_tree
                .tree()
                .get(&id("root"))
                .unwrap()
                .state
                .is_terminal(),
            "a follower that returns before its last poll ends the reading on a lie"
        );
    }

    /// How long a woken follower may take: far above a scheduler hiccup, and far below
    /// [`crate::wake::LOST_WAKE_BACKSTOP`], so only a wake explains a pickup within it.
    const WAKE_BOUND: std::time::Duration = std::time::Duration::from_secs(5);

    /// Wait for `cond` on a follower. On failure the follower is leaked rather than dropped, so a
    /// follower that only sleeps reports a failure instead of hanging the suite in its `Drop`.
    fn woken_within(
        live: LiveRegistry,
        cond: impl Fn(&Registry) -> bool,
        why: &str,
    ) -> LiveRegistry {
        let ok = marion_testsupport::until_within(
            WAKE_BOUND,
            std::time::Duration::from_millis(5),
            || live.read(&cond),
        );
        if !ok {
            std::mem::forget(live);
            panic!("{why}");
        }
        live
    }

    /// **Another process's append wakes the follower** — the supervisor of a different generation,
    /// a bridge, a `marion run` — without waiting out the safety poll. The file's own change
    /// notification is the only thing that can say so, since nothing in this process wrote it.
    #[test]
    fn a_foreign_append_wakes_the_follower_long_before_its_safety_poll() {
        let dir = scratch("registry-wake-foreign");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());
        // Let the follower reach its wait: the pickup below must be a wake, not its first poll.
        std::thread::sleep(std::time::Duration::from_millis(50));
        append(&path, &line("other", 0, intent("child", Some("root"))));
        let live = woken_within(
            live,
            |r| r.tree().get(&id("child")).is_some(),
            "a foreign append waited for the safety poll",
        );
        live.stop();
    }

    /// **This process's own append wakes the follower directly**, through the journal's append path
    /// rather than through the filesystem.
    #[test]
    fn an_in_process_append_wakes_the_follower_long_before_its_safety_poll() {
        let dir = scratch("registry-wake-local");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(50));
        crate::journal::append_at(&path, intent("child", Some("root"))).unwrap();
        let live = woken_within(
            live,
            |r| r.tree().get(&id("child")).is_some(),
            "an in-process append waited for the safety poll",
        );
        live.stop();
    }

    /// **Stress: an append racing the follower's drain is never lost.** Each round appends from
    /// another thread while a fresh follower drains and folds, and waits for every record within
    /// a bound far below [`crate::wake::LOST_WAKE_BACKSTOP`], so only a wake explains a pass.
    #[test]
    fn a_follower_loses_no_append_to_a_racing_drain() {
        const ROUNDS: usize = 100;
        const PER_ROUND: usize = 3;
        let dir = scratch("registry-wake-stress-append");
        // One journal for every round: this process keeps one append handle per path for its life.
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        for round in 0..ROUNDS {
            let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());
            let names: Vec<String> = (0..PER_ROUND).map(|i| format!("r{round}c{i}")).collect();
            let appender = {
                let (path, names) = (path.clone(), names.clone());
                std::thread::spawn(move || {
                    for name in &names {
                        crate::journal::append_at(&path, intent(name, Some("root"))).unwrap();
                    }
                })
            };
            appender.join().unwrap();
            let live = woken_within(
                live,
                |r| names.iter().all(|n| r.tree().get(&id(n)).is_some()),
                &format!("round {round}: an in-process append was not picked up"),
            );
            live.stop();
        }
    }

    /// **A halt that lands just before the follower drains its append pipe still ends it.** The
    /// hook raises the stop flag exactly there on the first pass, the way [`LiveRegistry::stop`]
    /// does; the follower must see it on that pass or be woken by the flag's own descriptor.
    ///
    /// Mutation: read the stop flag before the drain and leave its descriptor out of the wait (the
    /// shape before the halt fix): the flag is read `false`, the halt lands after, nothing else
    /// rings, and the join bound fails.
    #[test]
    fn a_halt_landing_just_before_the_drain_is_not_lost() {
        let dir = scratch("registry-halt-before-drain");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        let first = std::sync::atomic::AtomicBool::new(true);
        let live = LiveRegistry::follow_with(
            Registry::boot_path(&path).unwrap(),
            Some(Box::new(move |stop: &crate::wake::Flag| {
                if first.swap(false, Ordering::SeqCst) {
                    stop.store(true, Ordering::SeqCst);
                }
            })),
        );
        let (stopped, joined) = std::sync::mpsc::channel();
        let follower = live;
        std::thread::spawn(move || {
            // Only the flag raised inside the hook can end the follower here: join without
            // raising it again, so a halt lost at the drain is a timeout below.
            let mut follower = follower;
            if let Some(t) = follower.thread.take() {
                let _ = t.join();
            }
            let _ = stopped.send(());
        });
        assert!(
            joined.recv_timeout(WAKE_BOUND).is_ok(),
            "a halt raised just before the drain was lost; the follower still waits"
        );
    }

    /// **Stress: a halt racing the follower's first drain, and an append ringing the same pipe, is
    /// never lost.** Each round halts a follower the moment it is started, while another thread
    /// appends. A lost halt fails the join bound; the follower is then leaked rather than joined,
    /// so a regression reports instead of hanging the suite — and in production the backstop turns
    /// the same loss into latency. The race's window is nanoseconds wide, so this is a net under
    /// timing changes, not the proof: [`a_halt_landing_just_before_the_drain_is_not_lost`] lands
    /// the halt in the window on purpose.
    #[test]
    fn a_follower_loses_no_halt_to_a_racing_drain() {
        const ROUNDS: usize = 500;
        let dir = scratch("registry-wake-stress-halt");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        for round in 0..ROUNDS {
            let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());
            let racer = {
                let path = path.clone();
                std::thread::spawn(move || {
                    crate::journal::append_at(&path, intent(&format!("h{round}"), Some("root")))
                        .unwrap();
                })
            };
            let (stopped, joined) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = stopped.send(live.stop());
            });
            if joined.recv_timeout(WAKE_BOUND).is_err() {
                panic!("round {round}: a halt racing an append was lost; the follower still waits");
            }
            racer.join().unwrap();
        }
    }

    /// A project that has never run has no journal. The first record creates it, and that creation
    /// is noticed as promptly as an append to an existing file.
    #[test]
    fn a_journal_created_after_the_follow_began_is_noticed_without_the_safety_poll() {
        let dir = scratch("registry-wake-create");
        let path = dir.join("journal.jsonl");
        let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(50));
        append(&path, &line("other", 0, intent("root", None)));
        let live = woken_within(
            live,
            |r| r.tree().get(&id("root")).is_some(),
            "a journal's creation waited for the safety poll",
        );
        live.stop();
    }

    /// **The "registry changed" wait others block on** advances when records are folded, and
    /// wakes a waiter that was already blocked.
    #[test]
    fn the_changes_signal_wakes_a_waiter_when_records_are_folded() {
        let dir = scratch("registry-wake-signal");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());
        let changes = live.changes();
        let seen = changes.generation();
        let waiter = std::thread::spawn(move || changes.wait_past(seen, WAKE_BOUND));
        std::thread::sleep(std::time::Duration::from_millis(50));
        append(&path, &line("other", 0, intent("child", Some("root"))));
        assert_ne!(
            waiter.join().unwrap(),
            seen,
            "the waiter timed out instead of being woken"
        );
        assert!(live.read(|r| r.tree().get(&id("child")).is_some()));
        live.stop();
    }

    /// Stopping a follower that waits with no timeout returns at once, with the last poll still
    /// taken after the stop was decided.
    #[test]
    fn stopping_a_follower_does_not_wait_out_its_safety_poll() {
        let dir = scratch("registry-wake-stop");
        let path = dir.join("journal.jsonl");
        append(&path, &line("w", 0, intent("root", None)));
        let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(50));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(live.stop());
        });
        let last = rx
            .recv_timeout(WAKE_BOUND)
            .expect("stop waited out the safety poll");
        assert!(last.tree().get(&id("root")).is_some());
    }

    /// **NC — a panicking reader must not end the registry.**
    ///
    /// `watch.rs`'s rule one level up: the observer may never end the thing it observes. A poisoned
    /// lock is taken anyway, because refusing it would turn one thread's panic into the
    /// supervisor's death — and §5.7 says a supervisor with live nodes MUST keep running, which it
    /// cannot do from inside a `PoisonError` unwrap.
    #[test]
    fn a_poisoned_registry_is_still_readable_rather_than_taking_the_supervisor_down_with_it() {
        let dir = scratch("registry-poison");
        let path = dir.join("journal.jsonl");
        journal(&path, None);
        let live = LiveRegistry::follow(Registry::boot_path(&path).unwrap());

        let hushed = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            live.read(|_| panic!("a reader blew up while holding the lock"));
        }));
        std::panic::set_hook(hushed);
        assert!(panicked.is_err(), "the panic really happened");

        assert_eq!(
            live.read(|r| r.tree().nodes().len()),
            2,
            "the tree is still served after the lock was poisoned"
        );
        // …and the follower thread, which takes the same lock, is still following.
        append(&path, &line("w", 6, intent("second-root", None)));
        assert!(until(
            || live.read(|r| r.tree().get(&id("second-root")).is_some())
        ));
    }
}

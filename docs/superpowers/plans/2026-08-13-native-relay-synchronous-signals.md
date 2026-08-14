# Native Relay Synchronous Signals Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the compiled-but-production-dark native relay preserve exact terminal, signal, socket, and reconnect semantics across default termination and job-control signals.

**Architecture:** A source-controlled, single-use lifecycle token proves that Marion has not created another client thread before activation; no operating-system thread enumeration is claimed. `native_signal` owns direct-`libc` policy and transactional process-global state, `native_tty` owns passive/raw/exact-restoration state, and `native_relay` owns attach/activate ordering, bounded output, geometry polling, and transition cleanup. Sacrificial processes contain every default action and real stop, while four native CI runners execute the admitted target matrix.

**Tech Stack:** Rust 1.94 / edition 2024, direct `libc` 0.2, `rustix`, Unix-domain sockets, controlling PTYs, macOS/Linux on native `x86_64` and `aarch64`.

## Global Constraints

- Start at `f5d0dca` on `codex/native-relay-sync-signals`; do not import or use the dirty-main signal experiment as authority.
- Keep the existing gate exactly: `target_has_atomic = "32"` and macOS/Linux on `x86_64`/`aarch64`.
- Use direct `libc` types, constants, and functions. Delete the handwritten signal ABI in `native_relay.rs`; do not add a portable signal abstraction.
- Own only originally-unblocked `SIG_DFL` `SIGINT`, `SIGTERM`, and `SIGHUP`. Keep eligible default `SIGTSTP` blocked and pending. Leave old-blocked and `SIG_IGN` members untouched. Refuse any custom configured disposition before terminal/OFD/worker mutation.
- Install no handler for `SIGWINCH`, `SIGTSTP`, or `SIGCONT`. Add no signal worker, channel, mailbox, `sigwait`, helper daemon, `signalfd`, or `kqueue` path.
- Treat the exactly-one-client-thread rule as a Marion lifecycle proof, not an OS process census. Both lifecycle capability types are `!Send + !Sync`, are single-use, and contain `PhantomData<Rc<()>>`.
- Activate after attach `Ready` and immediately before the first raw/OFD mutation or keyboard spawn. Every client thread created afterward inherits owned termination signals blocked.
- Preserve exact termios plus separate input/output open-file-description flags. Do not flush queued terminal input.
- Use no timing-only sleeps. Every wait has an absolute deadline; every direct process owner retains its `Child`, kills at the ceiling, and waits exactly once.
- Build the sacrificial signal fixture only behind the non-default `native-signal-fixture` feature. Its dedicated binary passes argv selectors to one doc-hidden library entry before any thread or stdout activity; no libtest process or ambient environment variable may serve as a role dispatcher.
- Keep production dispatch dark, keep M3 `[partial]`, and make runtime activation a separate explicit plan.
- Every implementation microcommit updates `MILESTONES.md` with an evidence-only, marker-unchanged sentence and uses `type: description` without attribution trailers.
- Every independent behavior receives its own compile-qualified, assertion-failing RED, minimal GREEN, exact one-test rerun, reviewer gates, and microcommit. Test/config-only wiring may use a before/after GREEN only when it adds no behavior.

## Locked File and Interface Map

- Create `crates/marion-supervisor/src/native_signal.rs`: direct-`libc` wrappers, acquisition transaction, owner publication, atomic handler bits, pending inspection, selective masks, default delivery, and exact restoration.
- Modify `crates/marion-supervisor/src/facade_cli.rs`: define and privately mint the source-controlled lifecycle token at the concrete direct-native dispatch point.
- Modify `crates/marion-supervisor/src/lib.rs` and `src/bin/marion.rs`: the binary calls the sole `#[doc(hidden)] pub fn run_client_main() -> ExitCode`; that library wrapper constructs `ClientThreadLifecycle` as its first operation and owns all native/legacy dispatch. No lifecycle type, token, active handle, mutation method, or unsafe signal/TTY API becomes public.
- Modify `crates/marion-supervisor/src/native_bootstrap.rs`: carry the move-only token through request/session/handoff/claim without inspecting or minting it.
- Modify `crates/marion-supervisor/src/native_tty.rs`: construct passive ownership, then activate/restore exact dual-OFD and termios state.
- Modify `crates/marion-supervisor/src/native_relay.rs`: replace the committed signal guard, split attach from activate, bound output/intake/work, poll geometry, and coordinate cleanup/termination/stop.
- Modify `crates/marion-supervisor/src/lib.rs` and `crates/marion-supervisor/Cargo.toml`: gate `native_signal` exactly with `native_relay`, add locked `libc`, and add test-only `static_assertions`.
- Create `crates/marion-supervisor/src/client_thread.rs`: trusted Marion client-thread reservation, tracked spawn gate, and thread lifecycle counters.
- Create private `crates/marion-supervisor/src/native_signal_fixture.rs` behind the feature/native gate: role/scenario parsing, PTY topology, versioned binary protocol, watchdogs, and direct-parent reap support.
- Modify `lib.rs` to expose exactly one feature-gated safe symbol, `#[doc(hidden)] pub fn __native_signal_fixture_main() -> !`, which immediately delegates to the private module. No fixture enum/type/helper or production relay capability is public.
- Create `crates/marion-supervisor/src/bin/marion-native-signal-fixture.rs`: a dedicated single-thread-at-entry helper whose `main` parses role/scenario before any thread or stdout activity and invokes only the fixture API.
- Create `crates/marion-supervisor/tests/native_signal_e2e.rs`: required-feature black-box E2E target `native-signal-e2e` using Cargo's `CARGO_BIN_EXE_marion-native-signal-fixture`; every helper-dependent test lives here. Private pure reducers remain in `src/native_relay/tests.rs`.
- Modify Cargo: non-default `native-signal-fixture = []`; helper `[[bin]]` with `required-features`, `test = false`, `bench = false`, `doc = false`; fixture `[[test]]` with the same required feature; locked `libc`; test-only `static_assertions`. Normal builds and `cargo build --release --bins` without the feature produce no helper artifact.
- Create `.github/workflows/native-signals.yml`: four native runtime jobs; no emulation, translation, or cross-runtime claim.
- Modify `MILESTONES.md` in every commit; never change the M3 marker from `[partial]`.

## Fixed Types, Constants, and Error Vocabulary

The following names and signatures are authoritative for all tasks. Do not rename them while executing a later task.

```rust
// client_thread.rs; private fields are propagated by native_bootstrap.rs
#[derive(Clone, Debug)]
pub(crate) struct ClientThreadLifecycle {
    inner: Arc<Mutex<ClientThreadState>>,
}

#[derive(Debug)]
struct ClientThreadState {
    phase: ClientThreadPhase,
    workers: BTreeMap<u64, &'static str>,
    next_generation: u64,
    next_worker: u64,
    spawn_count: usize,
    events: Vec<ClientThreadEvent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientThreadPhase { Idle, Reserved(u64), Active(u64), Poisoned }

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClientThreadEvent {
    Reserved { generation: u64 },
    Activated { generation: u64 },
    SpawnRejected { name: &'static str, phase: ClientThreadPhaseSnapshot },
    WorkerStarted { id: u64, name: &'static str },
    WorkerExited { id: u64, name: &'static str },
    Released { generation: u64 },
    Poisoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientThreadPhaseSnapshot { Idle, Reserved, Active, Poisoned }

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClientThreadSnapshot {
    pub phase: ClientThreadPhaseSnapshot,
    pub worker_count: usize,
    pub spawn_count: usize,
    pub events: Vec<ClientThreadEvent>,
}

#[derive(Debug)]
pub(crate) struct SoleClientThread {
    lifecycle: ClientThreadLifecycle,
    origin: std::thread::ThreadId,
    generation: u64,
    armed: bool,
    _not_send_sync: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[derive(Debug)]
pub(crate) struct SignalActivationPermit {
    lifecycle: ClientThreadLifecycle,
    generation: u64,
    armed: bool,
    _not_send_sync: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[derive(Debug)]
pub(crate) struct ActiveClientThreads {
    lifecycle: ClientThreadLifecycle,
    generation: u64,
    signal_permit: Option<SignalActivationPermit>,
    armed: bool,
    _not_send_sync: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum SignalActivationError {
    #[error("a Marion client thread already exists")]
    ClientThreadAlreadyRunning,
    #[error("native signal activation moved off the sole Marion client thread")]
    WrongClientThread,
    #[error("a Marion client thread was spawned while native activation was reserved")]
    ClientThreadSpawned,
    #[error("native client-thread lifecycle state is poisoned")]
    Poisoned,
}

impl ClientThreadLifecycle {
    pub(crate) fn new() -> Self;
    pub(crate) fn reserve_native(&self) -> Result<SoleClientThread, SignalActivationError>;
    pub(crate) fn spawn_legacy<T: Send + 'static>(
        &self,
        name: &'static str,
        task: impl FnOnce() -> T + Send + 'static,
    ) -> Result<std::thread::JoinHandle<T>, ClientThreadSpawnError>;
    pub(crate) fn snapshot(&self) -> Result<ClientThreadSnapshot, ClientThreadSpawnError>;
}

impl SoleClientThread {
    pub(crate) fn activate_on_current_thread(
        self,
    ) -> Result<ActiveClientThreads, SignalActivationError>;
}

impl ActiveClientThreads {
    pub(crate) fn take_signal_permit(&mut self) -> SignalActivationPermit;
    pub(crate) fn spawn<T: Send + 'static>(
        &self,
        name: &'static str,
        task: impl FnOnce() -> T + Send + 'static,
    ) -> Result<std::thread::JoinHandle<T>, ClientThreadSpawnError>;
    pub(crate) fn finish(
        self,
        restored: SignalActivationPermit,
    ) -> Result<(), SignalActivationError>;
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ClientThreadSpawnError {
    #[error("native signal activation has reserved the sole Marion client thread")]
    ClientThreadReserved,
    #[error("native client-thread lifecycle is poisoned")]
    Poisoned,
    #[error("spawning Marion client thread `{name}` failed: {source}")]
    Spawn { name: &'static str, source: std::io::Error },
}

struct WorkerLease {
    lifecycle: ClientThreadLifecycle,
    id: u64,
    name: &'static str,
}
```

`src/bin/marion.rs` is the separate binary crate and contains only argument-independent process exit wrapping around `marion_supervisor::run_client_main()`. `run_client_main` is the sole doc-hidden public wrapper; its first operation is `let client_threads = ClientThreadLifecycle::new()`, and it passes that same private object through native dispatch and legacy attach. A compile test builds the real `marion` binary and proves it needs no public lifecycle constructor. `reserve_native` locks once, requires Idle/empty workers, changes to Reserved, and returns the private move-only reservation before TTY capture/connect/bootstrap. All tokens/mutations remain crate-private.

The permit is taken exactly once and remains owned by `SignalOwner`; `SignalOwner::restore(self)` returns it only after exact signal restoration. Active cleanup first joins the keyboard (dropping its worker lease), then restores signals, then calls `ActiveClientThreads::finish`. Dropping an armed reservation safely releases its matching `Reserved` generation; Drop of active/permit capabilities is failure-only poisoning, never a success path. This proves only source-controlled Marion-owned client threads. Supervisor/server/bootstrap-service/native-exec/PTY workers run in other processes or are explicitly non-client roles and are excluded. Foreign raw pthread or direct `std::thread` calls outside this module are unsupported; no OS enumeration or arbitrary-process synchronization claim is made.

The propagation signatures are fixed as follows; each struct stores `sole_client_thread` privately and simply moves it onward. The existing public facade function keeps its committed signature exactly: it does not expose `ClientThreadLifecycle` or any other private capability. Its body constructs a lifecycle and delegates to the crate-private form. The real binary instead calls the doc-hidden public `run_client_main`, whose first operation constructs one lifecycle and whose private binary-body implementation passes that same value to journal, legacy, and native paths:

```rust
pub fn dispatch_native_facade_or_legacy<'a>(
    argv: impl IntoIterator<Item = OsString>,
    registry: &'a NativeFacadeRegistry<'a>,
    connect_native: impl FnOnce() -> Result<NativeBootstrapClient, BootstrapError>,
    authorized_native: impl FnOnce(NativeFacadeHandoff) -> ExitCode,
    stderr: impl Write,
    legacy: impl FnOnce() -> ExitCode,
) -> ExitCode;

pub(crate) fn dispatch_native_facade_or_legacy_with_lifecycle<'a>(
    argv: impl IntoIterator<Item = OsString>,
    registry: &'a NativeFacadeRegistry<'a>,
    client_threads: &ClientThreadLifecycle,
    connect_native: impl FnOnce() -> Result<NativeBootstrapClient, BootstrapError>,
    authorized_native: impl FnOnce(NativeFacadeHandoff) -> ExitCode,
    stderr: impl Write,
    legacy: impl FnOnce() -> ExitCode,
) -> ExitCode;

#[doc(hidden)]
pub fn run_client_main() -> ExitCode {
    let client_threads = ClientThreadLifecycle::new();
    run_client_main_with_lifecycle(&client_threads)
}

fn run_client_main_with_lifecycle(client_threads: &ClientThreadLifecycle) -> ExitCode;

NativeBootstrapClient::request(
    self,
    tty: ClientTtyWitness,
    context: DirectNativeRequestContext,
    sole_client_thread: SoleClientThread,
) -> Result<NativeBootstrapClientSession, BootstrapError>;

ClientTtyWitness::bootstrap(
    self,
    connection: NativeBootstrapClient,
    context: DirectNativeRequestContext,
    sole_client_thread: SoleClientThread,
) -> Result<NativeBootstrapClientSession, BootstrapError>;

NativeBootstrapClientSession::consume(self)
    -> Result<NativeFacadeHandoff, BootstrapError>;
NativeFacadeHandoff::claim(self) -> Result<ClaimedNativeFacade, BootstrapError>;
ClaimedNativeFacade::into_parts(self)
    -> (AgentId, ClientTtyWitness, UnixStream, SoleClientThread);
```

There is no test constructor for `NativeFacadeHandoff`. Production-path tests inside the crate call `dispatch_native_facade_or_legacy_with_lifecycle` with a real test bootstrap connection and invoke `native_relay::run` from its `authorized_native` closure; this exercises the sole production mint and propagation seam without opening private fields. External callers retain the unchanged `dispatch_native_facade_or_legacy` signature, and neither public function mentions a private type.

```rust
// native_relay.rs
const OUTPUT_CAPACITY_BYTES: usize = crate::serve::MAX_FRAME_BYTES;
const MAX_SOCKET_INTAKE_BYTES_PER_TICK: usize = 128 * 1024;
const MAX_TERMINAL_WRITES_PER_TICK: usize = 8;
const MAX_TERMINAL_WRITE_BYTES_PER_TICK: usize = 64 * 1024;
const PASSIVE_FLUSH_DEADLINE: Duration = Duration::from_millis(250);
const OUTPUT_NO_PROGRESS_DEADLINE: Duration = Duration::from_secs(1);

enum EnqueueOutcome { Enqueued, Backpressured }
enum FlushProgress { Drained, Progress { bytes: usize, writes: usize }, WouldBlock }
enum PumpTick { Active, End, Transition(TransitionReason) }

struct PendingOutput {
    bytes: marion_proto::OpaquePaneBytesV1,
    offset: usize,
    first_pending_at: Instant,
}

struct BoundedOutput {
    current: Option<PendingOutput>,
    last_progress: Option<Instant>,
}

impl BoundedOutput {
    fn new() -> Self {
        Self { current: None, last_progress: None }
    }
    fn pending(&self) -> usize;
    fn pending_bytes_for_test(&self) -> Vec<u8>;
    fn can_accept_frame(&self, incoming: usize) -> Result<bool, OutputError>;
}

#[derive(Debug, thiserror::Error)]
enum OutputError {
    #[error("one pane frame contains {bytes} output bytes; capacity is {capacity}")]
    FrameExceedsCapacity { bytes: usize, capacity: usize },
    #[error("writing native terminal output failed: {source}")]
    WriteFailed { source: std::io::Error },
    #[error("native terminal output returned zero with {pending} bytes pending")]
    WriteZero { pending: usize },
    #[error("native terminal output made no progress for {stalled_for:?} with {pending} bytes pending")]
    NoProgress { pending: usize, stalled_for: Duration },
    #[error("passive output flush exceeded {limit:?} with {pending} bytes pending")]
    PassiveDeadline { pending: usize, limit: Duration },
    #[error("waiting for writable terminal output failed: {source}")]
    ReadinessFailed { source: std::io::Error },
}

impl BoundedOutput {
    fn accept_frame(&mut self, bytes: marion_proto::OpaquePaneBytesV1, now: Instant)
        -> Result<EnqueueOutcome, OutputError>;
    fn flush_tick<W: Write>(&mut self, writer: &mut W, now: Instant)
        -> Result<FlushProgress, OutputError>;
    fn flush_passive_until<W: Write, R: WaitWritable>(
        &mut self,
        writer: &mut W,
        readiness: &R,
        deadline: Instant,
    ) -> Result<(), OutputError>;
}
```

`BoundedOutput` owns exactly one `Option<PendingOutput>` and moves one decoded `OpaquePaneBytesV1` into it; `offset` identifies the unwritten suffix. There is no deque, external deferred frame, or second output allocation. The pump cannot consume or decode another Output frame until `current` drains. A declared frame above one MiB fails before allocation. `TickBudget { intake_bytes: 128 KiB, write_attempts: 8, offered_write_bytes: 64 KiB }` is created per tick; every `EINTR` consumes a write attempt. `WouldBlock`/`EINTR` retain offset. Positive writes update progress; drained resets it.

```rust
// native_relay.rs
#[derive(Debug)]
struct RelayFailure {
    primary: Option<RelayPrimaryError>,
    cleanup: CleanupFailures,
}

#[derive(Debug, thiserror::Error)]
enum RelayPrimaryError {
    #[error("native pane protocol failed: {0}")] Protocol(String),
    #[error("native pane socket failed: {0}")] Socket(#[source] std::io::Error),
    #[error("native keyboard failed: {0}")] Keyboard(String),
    #[error(transparent)] Output(#[from] OutputError),
    #[error(transparent)] Signal(#[from] crate::native_signal::SignalError),
}

#[derive(Debug, Default)]
struct CleanupFailures(Vec<CleanupFailure>);

#[derive(Debug)]
struct CleanupFailure { stage: CleanupStage, source: CleanupError }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CleanupStage {
    SocketShutdown,
    KeyboardJoin,
    PassiveOutputFlush,
    TerminalRestore,
    SignalFinalDrain,
    SignalActionRestore,
    DefaultDelivery,
}

impl CleanupStage {
    const fn label(self) -> &'static str {
        match self {
            Self::SocketShutdown => "socket shutdown",
            Self::KeyboardJoin => "keyboard join",
            Self::PassiveOutputFlush => "passive output flush",
            Self::TerminalRestore => "terminal restoration",
            Self::SignalFinalDrain => "signal final drain",
            Self::SignalActionRestore => "signal action restoration",
            Self::DefaultDelivery => "default delivery",
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum CleanupError {
    #[error(transparent)] Io(#[from] std::io::Error),
    #[error("native keyboard worker panicked")] KeyboardPanicked,
    #[error(transparent)] Output(#[from] OutputError),
    #[error(transparent)] Terminal(#[from] crate::native_tty::NativeTtyRestoreError),
    #[error(transparent)] Signal(#[from] crate::native_signal::SignalError),
    #[error(transparent)] SignalRestore(#[from] crate::native_signal::SignalRestoreError),
}


impl std::fmt::Display for RelayFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(primary) = &self.primary { write!(formatter, "{primary}")?; }
        for failure in &self.cleanup.0 {
            if self.primary.is_some() || formatter.alternate() {
                write!(formatter, "; ")?;
            }
            write!(formatter, "native relay cleanup stage `{}` failed: {}",
                failure.stage.label(), failure.source)?;
        }
        Ok(())
    }
}

impl std::error::Error for RelayFailure {}

struct CleanupCoordinator<W: Write> {
    session: Option<RawPaneSession<W, Active>>,
    failure: RelayFailure,
}

impl<W: Write> CleanupCoordinator<W> {
    fn finish(mut self, transition: TransitionReason) -> Result<CleanupOutcome, RelayFailure>;
    fn push(&mut self, stage: CleanupStage, result: Result<(), CleanupError>);
}

enum CleanupOutcome { Detached, Resume }
```

Cleanup append order is the enum order above; do not sort strings. `CleanupCoordinator::finish` consumes the active session and takes each socket/writer/keyboard/terminal/signal resource exactly once. The active session's `Drop` is only a last-resort fallback: it sets forwarding false, cancels and joins any remaining keyboard, closes remaining sockets, attempts passive terminal restoration, then calls `SignalOwner` Drop. It never delivers a default signal, never records success, and never duplicates completed cleanup. `Display` writes the primary first and then every cleanup failure in stable order.

---

## Mandatory Execution Order

The component dossiers below are not permission to execute in file order. The implementation ledger must dispatch and commit exactly this dependency chain, with one fresh RED/GREEN microcommit per independent behavior:

1. Dedicated fixture F1-F8, with F3 split into F3a/F3b/F3c/F3d, F4 split into F4a/F4b/F4c, and F5 retaining its three required causal commits.
2. Passive terminal ownership (current terminal dossier).
3. `open_attached` typestate only: Ready at baseline, no lifecycle/signal/keyboard activation.
4. Client-thread lifecycle reservation and production spawn routing.
5. Signal policy, acquisition rollback/permit recovery, and poison.
6. Pollable keyboard cancellation and bounded join.
7. Attached-to-Active transaction and rollback.
8. Single-frame bounded output and tick budgets.
9. Geometry polling without WINCH.
10. Consuming default termination.
11. Retaining TSTP quiesce/resume.
12. Evidence-only production E2E.
13. CI, dark-state, Sentrux, and quality gates.

The attach dossier is therefore two commits: step 3 lands `Attached/open_attached` before lifecycle; step 7 lands activation only after lifecycle, signals, and keyboard are GREEN. No worker may combine or reorder these dependencies.

### Task 1: Build the dedicated single-thread signal fixture in eight phases and fifteen causal microcommits

**Files:**
- Modify `crates/marion-supervisor/Cargo.toml`
- Modify `Cargo.lock`
- Create `crates/marion-supervisor/src/native_signal_fixture.rs`
- Create `crates/marion-supervisor/src/bin/marion-native-signal-fixture.rs`
- Create `crates/marion-supervisor/tests/native_signal_e2e.rs`
- Create `crates/marion-supervisor/src/native_relay/tests.rs` by moving the existing inline unit tests without behavior change
- Modify `crates/marion-supervisor/src/lib.rs` with the feature/native-target-gated doc-hidden fixture module
- Modify `crates/marion-supervisor/src/native_relay.rs` only to point at its moved unit-test module
- Modify `MILESTONES.md` under the current M3 evidence block

**Interfaces:**
- F1 adds the locked direct `libc` dependency and `native-signal-fixture = []` outside `default`, but declares no absent target path. F3a remains helper-free and adds no target or process source. F3b adds the required-feature helper `[[bin]]` and integration `[[test]]` declarations in the same working change that creates both source paths. Normal `cargo build/test` never compiles or launches the helper.
- Keeps `mod native_signal_fixture` private and exposes only `#[cfg(feature = "native-signal-fixture")] #[doc(hidden)] pub fn __native_signal_fixture_main() -> !`. That entry parses `std::env::args_os()` as `marion-native-signal-fixture protocol-v1 <watchdog|session-supervisor|probe> <scenario>` and delegates; every other arity/value exits 64 before output/thread creation. It exports no fixture type, production facade, relay `run`, token, or signal owner.
- The binary contains only the exact rustfmt-normalized three-line, one-statement, no-logic `main`
  shown below.
- Black-box E2E is exactly the required-feature integration target locked in F3b; Cargo sets `CARGO_BIN_EXE_marion-native-signal-fixture` at compile time. Unit tests never assume that variable exists.
- Produces every process-fixture API used later; later tasks may add scenario enum variants and binary record payloads but may not create another subprocess runner or libtest reexec path.
- Changes test infrastructure only; it does not introduce signal ownership or activate production.
- This task is deliberately eight numbered phases and fifteen commits: F1 dependency/feature manifest, F2 pure record codec, F3a tag-2 ScenarioReport codec, F3b binary entry/targets/stdout role dispatch plus the capture-reducer baseline, F3c integration-local scenario binding, F3d entry-thread evidence, F4a exec-error report codec, F4b pure prepared-exec maps/storage contract, F4c child syscall body plus live exec-error EOF topology and bounded-runner migration, F5a sole-writer EOF, F5b control/PTY separation, F5c session/foreground-group topology, F6 job-control containment, F7 migrate old probes, and F8 private pure adapters. The dependency edge is exactly `F2 -> F3a -> F3b -> F3c -> F3d -> F4a -> F4b -> F4c -> F5a -> F5b -> F5c -> F6`; no commit may be folded into an adjacent phase or subphase, and F5 cannot begin before reviewed F4c.

```rust
pub(crate) const PTY_MASTER_FD: libc::c_int = 3;          // Watchdog only
pub(crate) const PTY_SLAVE_FD: libc::c_int = 4;           // SessionSupervisor only
pub(crate) const SUPERVISOR_STATUS_FD: libc::c_int = 5;   // SessionSupervisor writer
pub(crate) const PROBE_CONTROL_FD: libc::c_int = 6;       // Probe writer
pub(crate) const EXEC_ERROR_FD: libc::c_int = 7;          // raw-fork child writer
pub(crate) const STABLE_FD_CEILING: libc::c_int = EXEC_ERROR_FD;
pub(crate) const PHASE_BOUND: Duration = Duration::from_secs(2);
pub(crate) const PROBE_BOUND: Duration = Duration::from_secs(4);
pub(crate) const SUPERVISOR_BOUND: Duration = Duration::from_secs(7);
pub(crate) const WATCHDOG_BOUND: Duration = Duration::from_secs(10);
pub(crate) const OUTER_BOUND: Duration = Duration::from_secs(13);
const PROTOCOL_SELECTOR: &str = "protocol-v1";
const PROTOCOL_MAGIC: [u8; 4] = *b"MSF1";
const PROTOCOL_VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureScenario {
    DispatchWatchdog,
    ExecErrorEof,
    FdTopology,
    FixtureSuccess,
    FixtureHang,
    CustomDisposition,
    DefaultTerminate(libc::c_int),
    DefaultStopResume,
    StopCancelled,
    LateTerminate(libc::c_int),
    ProductionReconnect(libc::c_int),
    ParkedProcessTree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureRole { Watchdog, SessionSupervisor, Probe }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeState {
    Phase(Phase),
    Stopped(libc::c_int),
    Continued,
    Exited(libc::c_int),
    Signaled(libc::c_int),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    ExecStarted,
    TopologyReady,
    AttachedReady,
    Active,
    SocketShutdown,
    KeyboardJoined,
    TerminalRestored,
    ActionsRestored,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Topology {
    supervisor_pid: libc::pid_t,
    probe_pid: libc::pid_t,
    sid: libc::pid_t,
    supervisor_pgid: libc::pid_t,
    probe_pgid: libc::pid_t,
    foreground_pgid: libc::pid_t,
}

#[derive(Debug, PartialEq, Eq)]
struct ScenarioReport {
    role: FixtureRole,
    topology: Option<Topology>,
    states: Vec<ProbeState>,
    terminal_bytes: Vec<u8>,
    control_records: Vec<String>,
    probe_control_eof: bool,
    supervisor_status_eof: bool,
}

enum FixtureRecord {
    Role(FixtureRole),
    Topology(Topology),
    ProbeState(ProbeState),
    TerminalBytes(Vec<u8>),
    ScenarioReport {
        scenario: FixtureScenario,
        report: ScenarioReport,
    },
    ProbeControlEof,
    SupervisorStatusEof,
    Error { role: FixtureRole, code: u32 },
}

/// Private process-local proof captured only after exact argv validation.
/// Its opaque ID is compared in-process and is never serialized.
struct EntryThreadWitness {
    id: std::thread::ThreadId,
}

impl EntryThreadWitness {
    fn capture_after_argv_parse() -> Self {
        Self {
            id: std::thread::current().id(),
        }
    }

    fn evidence_on_current_thread(&self) -> &'static str {
        if self.id == std::thread::current().id() {
            "entry-thread=same"
        } else {
            "entry-thread=different"
        }
    }
}

struct SupervisorProcess {
    pid: libc::pid_t,
    status_read: std::os::fd::OwnedFd,
    exec_error_read: std::os::fd::OwnedFd,
    topology: Option<Topology>,
    reaped: bool,
}

struct WatchdogChildren {
    terminal_master: std::os::fd::OwnedFd,
    supervisor: SupervisorProcess,
}

impl Drop for SupervisorProcess {
    fn drop(&mut self) {
        if !self.reaped {
            let deadline = Instant::now() + PHASE_BOUND;
            let _ = kill_and_reap_supervisor(self.pid, deadline);
            self.reaped = true;
        }
    }
}

struct ProbeProcess {
    pid: libc::pid_t,
    pgid: libc::pid_t,
    control_read: std::os::fd::OwnedFd,
    exec_error_read: std::os::fd::OwnedFd,
    terminal_state: Option<ProbeState>,
    reaped: bool,
}

impl Drop for ProbeProcess {
    fn drop(&mut self) {
        if !self.reaped {
            let deadline = Instant::now() + PHASE_BOUND;
            let _ = kill_and_reap_probe(self.pid, self.pgid, deadline);
            self.reaped = true;
        }
    }
}

struct PreparedExec {
    executable: CString,
    argv: Vec<CString>,
    argv_ptrs: Vec<*const libc::c_char>, // trailing null included
    env: Vec<CString>,
    env_ptrs: Vec<*const libc::c_char>,  // trailing null included
    setup: ChildSetup,
    mappings: Vec<FdMapping>,
    close_after_map: Vec<libc::c_int>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FdMapping { source: libc::c_int, target: libc::c_int }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SessionSupervisorFds {
    slave_source: libc::c_int,
    status_write_source: libc::c_int,
    exec_error_write_source: libc::c_int,
    status_read: libc::c_int,
    exec_error_read: libc::c_int,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProbeFds {
    slave_source: libc::c_int,
    control_write_source: libc::c_int,
    exec_error_write_source: libc::c_int,
    control_read: libc::c_int,
    exec_error_read: libc::c_int,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildSetup {
    SessionSupervisor(SessionSupervisorFds),
    Probe(ProbeFds),
}

fn duplicate_source_above_stable(
    source: BorrowedFd<'_>,
) -> Result<OwnedFd, FixtureError>;

impl PreparedExec {
    fn for_role(
        executable: &Path,
        role: FixtureRole,
        scenario: FixtureScenario,
        setup: ChildSetup,
    ) -> Result<Self, FixtureError>;

    /// # Safety
    /// Called only in the raw-fork child. All storage and pointer arrays were
    /// completed before fork; it never returns or unwinds.
    unsafe fn exec_in_child(&self) -> !;
}

const MAX_RECORD_BYTES: usize = 4096;

fn run_role(
    role: FixtureRole,
    scenario: FixtureScenario,
    entry_thread: &EntryThreadWitness,
) -> Result<(), FixtureError>;
fn write_record(fd: BorrowedFd<'_>, record: &FixtureRecord) -> Result<(), FixtureError>;
fn read_record(fd: BorrowedFd<'_>, deadline: Instant)
    -> Result<Option<FixtureRecord>, FixtureError>;
fn watchdog_main(
    scenario: FixtureScenario,
    entry_thread: &EntryThreadWitness,
) -> Result<(), FixtureError>;
fn spawn_session_supervisor(
    executable: &Path,
    scenario: FixtureScenario,
) -> Result<WatchdogChildren, FixtureError>;
fn session_supervisor_main(scenario: FixtureScenario) -> Result<(), FixtureError>;
fn spawn_probe(
    executable: &Path,
    scenario: FixtureScenario,
    slave: BorrowedFd<'_>,
) -> Result<ProbeProcess, FixtureError>;
fn probe_main(scenario: FixtureScenario) -> Result<(), FixtureError>;
fn wait_probe_state(
    probe_pid: libc::pid_t,
    wanted: fn(ProbeState) -> bool,
    deadline: Instant,
    control: BorrowedFd<'_>,
) -> Result<ProbeState, FixtureError>;
fn kill_and_reap_probe(
    probe_pid: libc::pid_t,
    probe_pgid: libc::pid_t,
    deadline: Instant,
) -> Result<ProbeState, FixtureError>;
fn kill_and_reap_supervisor(
    supervisor_pid: libc::pid_t,
    deadline: Instant,
) -> Result<(), FixtureError>;
fn wait_pid_gone(pid: libc::pid_t, deadline: Instant) -> Result<(), FixtureError>;

// Private pure adapters remain under native_relay::tests; process E2E launches the binary.
fn open_current_signal_owning_session(
    fixture: CurrentRelayFixture,
) -> Result<CurrentRelayObservation, String>;

pub(crate) enum SignalDispositionFixture {
    Default,
    Ignore,
    Handler(libc::sighandler_t),
}

pub(crate) struct SignalActionFixture {
    pub entries: Vec<(libc::c_int, SignalDispositionFixture)>,
}

pub(crate) struct SignalMaskFixture {
    pub blocked: Vec<libc::c_int>,
}

pub(crate) struct TerminalFixture {
    pub termios: libc::termios,
    pub stdin_flags: libc::c_int,
    pub stdout_flags: libc::c_int,
}

pub(crate) struct ProcessSnapshot {
    pub action_bytes: Vec<(libc::c_int, Vec<u8>)>,
    pub mask_bytes: Vec<u8>,
    pub termios_bytes: Vec<u8>,
    pub stdin_flags: libc::c_int,
    pub stdout_flags: libc::c_int,
}

pub(crate) struct CurrentRelayFixture {
    pub action: SignalActionFixture,
    pub mask: SignalMaskFixture,
    pub terminal: TerminalFixture,
    pub keyboard_reads: Arc<AtomicUsize>,
}

pub(crate) struct CurrentRelayObservation {
    pub result: Result<(), String>,
    pub before: ProcessSnapshot,
    pub after: ProcessSnapshot,
    pub keyboard_reads: usize,
}

```

`FixtureError` has exact variants `InvalidArgv`, `InvalidRole`, `InvalidScenario`, `Spawn(io::Error)`, `Protocol(ProtocolError)`, `RecordTooLarge { bytes: usize, limit: usize }`, `PhaseDeadline { phase: &'static str, topology: Option<Topology> }`, `SupervisorTimeout { topology: Option<Topology> }`, `Waitpid(io::Error)`, `CatastrophicSupervisorLoss { primary: Box<FixtureError>, topology: Option<Topology> }`, and `UnexpectedState { expected: &'static str, actual: ProbeState, topology: Topology }`. The catastrophic variant preserves the primary failure while classifying incomplete Supervisor cleanup. Role/scenario selectors are total ASCII argv mappings. F3c adds the integration-local launch error `ScenarioMismatch { expected: FixtureScenario, actual: FixtureScenario }`; F4a adds mirrored `InvalidBoolean { field: &'static str, value: u8 }` protocol/launch errors. No phase makes a fixture decoder, binder, record, report, role, or scenario type public.

The dedicated binary is locked to this compile-valid entry:

```rust
fn main() {
    marion_supervisor::__native_signal_fixture_main()
}
```

The doc-hidden entry added in F3b parses exact argv `protocol-v1 ROLE SCENARIO` before output/thread/runtime work and directly dispatches the requested role; F3b creates no entry-thread witness. F3d constructs the private process-local `EntryThreadWitness { id: std::thread::current().id() }` immediately after the complete argv tuple is validated and before role dispatch, then passes `&EntryThreadWitness` through the locked `run_role` and `watchdog_main` signatures. In F3d, `DispatchWatchdog` report construction calls `evidence_on_current_thread`, which compares the opaque ID inside the child and returns exactly `entry-thread=same` or `entry-thread=different` for the existing `ScenarioReport.control_records`. The helper-free F3a codec commit creates no entry, target, process source, acceptance reducer, scenario binder, or witness. The witness and raw ID never enter `FixtureRecord`: raw thread IDs are never formatted, hashed, cast, or serialized, the witness implements no formatting/serialization trait, and no report field is added. The private fixture module exposes only the doc-hidden safe `__native_signal_fixture_main() -> !`; no decoder, binder, fixture type, or helper becomes public. The integration test obtains the executable with `env!("CARGO_BIN_EXE_marion-native-signal-fixture")`; each nested role execs it with one exact argv tuple. Recursion is fixed: integration-test Outer -> Watchdog -> SessionSupervisor -> Probe. Probe never invokes a parent. Invalid argv exits 64 silently. Default-delivery Probe branches die naturally and never return through `main`.

All fixture communication uses a binary record stream, never PTY parsing. The stream starts `MSF1`, version 1; each record is `[u8 tag][u32 BE len][payload]`, len <=4096 before allocation. F2's `TerminalBytes` tag remains `1`. F3a adds `FixtureRecord::ScenarioReport { scenario, report }` as tag `2`, initially only for `FixtureScenario::DispatchWatchdog`; its role-only payload is `[u8 scenario = 1][u8 role][u16 BE marker_len = 0]`, with role bytes `Watchdog = 1`, `SessionSupervisor = 2`, and `Probe = 3`, and decoding constructs the existing otherwise-empty report. F3b uses that codec unchanged for dedicated-entry role dispatch and mirrors only the tag-2 decoding needed by its private integration target. F3c changes no wire byte: it adds scenario comparison to the integration-local capture reducer after exact decode. F3d extends only the `DispatchWatchdog` payload to `[u8 scenario = 1][u8 role][u16 BE marker_len][marker ASCII bytes]`, where `marker` is exactly `entry-thread=same` or `entry-thread=different`; decoding stores exactly that one value in `control_records` while `topology = None`, `states` and `terminal_bytes` are empty, and both EOF booleans are false. Encoding rejects any other `DispatchWatchdog` report shape as `ProtocolError::UnsupportedScenarioReport`; decoding rejects an unassigned scenario byte or a scenario payload not yet admitted by the current phase as `ProtocolError::UnsupportedScenarioReport`, an unknown role as `ProtocolError::UnknownRole(u8)`, a non-ASCII or unrecognized marker as `ProtocolError::InvalidThreadEvidence`, a short declared marker as `ProtocolError::Truncated`, and bytes beyond the declared marker as `ProtocolError::TrailingBytes`. The outer 4096-byte bound remains authoritative before allocation or copying.

The tag-2 `DispatchWatchdog` shape and `entry-thread=*` control record are strictly F3a-F3d evidence, not a global restriction on `ScenarioReport`. F4 and later causal commits extend tag 2 with their own `FixtureScenario` discriminator and exact payload fields. Those scenarios preserve relayed Probe control records verbatim, including F5's required `control_records == ["PROBE visible"]`; they neither rewrite those records as thread evidence nor apply `InvalidThreadEvidence` outside `DispatchWatchdog`. Probe writes control; Supervisor relays status; Watchdog alone reads PTY master. Only Watchdog stdout carries the final framed ScenarioReport to Outer; stderr is diagnostics, and descendant stdout is closed.

F4a assigns `ExecErrorEof` selector `exec-error-eof` and scenario byte `0x02`; `DispatchWatchdog` remains `0x01`, and `0x03` is reserved for `FdTopology`. Its tag-2 payload is exactly `[02][role=Watchdog=01][all_exec_error_eof bool][probe_control_eof bool][supervisor_status_eof bool]`. Boolean bytes are only `0` or `1`. The exact GREEN frame is `MSF1 01 02 00000005 02 01 01 00 01`; its causal RED differs only at the exec byte: `MSF1 01 02 00000005 02 01 00 00 01`.

Tag-2 decoding reads the scenario byte first and then applies only that scenario's layout. For `0x02`, fewer than five payload bytes are `ProtocolError::Truncated`, more than five are `ProtocolError::TrailingBytes`, an unknown role is the existing `UnknownRole(u8)`, and every boolean outside `0..=1` is `ProtocolError::InvalidBoolean { field: &'static str, value: u8 }` with field exactly `all_exec_error_eof`, `probe_control_eof`, or `supervisor_status_eof`. The integration decoder mirrors that typed boolean error while retaining its existing unknown-scenario/unknown-role variants. Exec `1` decodes to `states = vec![ProbeState::Phase(Phase::ExecStarted)]`; exec `0` decodes to an empty state vector. Both EOF bytes map to their existing fields; topology is `None`, terminal/control vectors are empty, and role is Watchdog. Encoding admits exactly those two state shapes with `probe_control_eof == false` and `supervisor_status_eof == true`; every other F4 shape is `UnsupportedScenarioReport`.

F4a also reserves the internal records used by the live reducer. `FixtureRecord::Role` is tag `3` with payload `[role]`, so `Role(Probe)` is `MSF1 01 03 00000001 03`. `FixtureRecord::ProbeState` is tag `4`; F4 admits only `[kind=Phase=01][phase=ExecStarted=01]`, so the exact record is `MSF1 01 04 00000002 01 01`. Zero-length payloads are `Truncated`, extra bytes are `TrailingBytes`, unknown roles retain `UnknownRole`, and unassigned state bytes use `ProtocolError::UnsupportedProbeState { kind: u8, value: u8 }`. Exec-error pipes are not framed: zero bytes followed by EOF means exec success, while child failure writes exactly `(errno as i32).to_be_bytes()` and the parent decodes exactly four bytes with `i32::from_be_bytes`.

Before fork, every transient pipe end and every mapping source is duplicated with `fcntl(F_DUPFD_CLOEXEC, STABLE_FD_CEILING + 1)`, so every retained transient raw fd is strictly above `7`. Original transient pipe ends are closed after normalization; the stable PTY slave remains owned by its parent while one duplicate above `7` is the child mapping source. Parent read ends are normalized too, preventing an opposite end from colliding with a later `dup2` target. Probe stdin/stdout share one duplicated slave source. SessionSupervisor mappings are exactly slave -> `4`, status writer -> `5`, and exec-error writer -> `7`; its close list is stdin `0`, stdout `1`, master `3`, the three duplicated sources, status read, and exec-error read. Probe mappings are exactly slave -> `0`, the same slave -> `1`, control writer -> `6`, and exec-error writer -> `7`; its close list is slave `4`, inherited Supervisor status writer `5`, the three duplicated sources, control read, and exec-error read. Stderr `2` remains available for diagnostics; no stable target appears in its own close list.

`PreparedExec::for_role` prebuilds all C strings, the complete environment as `key=value`, exact mapping/close vectors, and null-terminated argv/env pointer vectors. SessionSupervisor child order is exact: `dup2` mappings; `fcntl(EXEC_ERROR_FD, F_SETFD, FD_CLOEXEC)`; close the exact list; `setsid`; `ioctl(TIOCSCTTY, PTY_SLAVE_FD)`; `execve`. Mapping the error pipe before the fallible session/TTY calls is intentional. Probe order is `setpgid(0,0)`; mappings; exec-error CLOEXEC; exact closes; `execve`. On the first failing libc call, the child captures errno, performs one fixed four-byte libc write of its signed big-endian value to fd `7`, and calls `_exit(127)` regardless of the write result. After raw fork there is no allocation, formatting, locking, environment iteration, Vec mutation, Drop, panic, unwind, or Rust I/O; immutable traversal of the prebuilt storage and the listed libc calls are the complete program.

| Role | Retains after spawn/exec | Closes immediately | Never inherits |
| --- | --- | --- | --- |
| Outer | only the direct Watchdog `Child` and its stdout/stderr capture owned by `run_bounded` | no fixture pipe end | PTY, Supervisor status, Probe control |
| Watchdog | `PTY_MASTER_FD` as the sole master reader; Supervisor PID/`Child` equivalent; supervisor-status read; Supervisor exec-error read | PTY slave source, supervisor-status write source, Supervisor exec-error write source after raw fork | `SUPERVISOR_STATUS_FD`, `PROBE_CONTROL_FD`, `EXEC_ERROR_FD` stable writers |
| SessionSupervisor | `PTY_SLAVE_FD`; `SUPERVISOR_STATUS_FD` as sole status writer; Probe PID; `ProbeProcess.control_read`; Probe exec-error read | Probe control write source and Probe exec-error write source after raw fork | PTY master and any Watchdog status read/write source |
| Probe | stdin/stdout duplicated from the slave; `PROBE_CONTROL_FD` as sole control writer; `EXEC_ERROR_FD` only until successful exec | original slave source and control/exec-error sources after mapping | PTY master, `PTY_SLAVE_FD`, `SUPERVISOR_STATUS_FD`, all read ends |

Watchdog opens the PTY and supervisor-status/exec-error CLOEXEC pipes. It retains the master as the sole reader (normalizing it to `PTY_MASTER_FD` if needed), while `PreparedExec` maps only slave/status-writer/exec-error-writer for SessionSupervisor. SessionSupervisor creates fresh CLOEXEC Probe control and exec-error pipes, retains each read end, and maps the Probe's control writer, exec-error writer, and slave stdin/stdout. Probe explicitly closes inherited `SUPERVISOR_STATUS_FD`; SessionSupervisor never inherits the PTY master. Consequently Probe control EOF is observable as soon as the sole Probe writer exits, Supervisor status EOF is observable as soon as the sole Supervisor writer exits, and no unintended writer can hold either pipe open.

F4c's minimum chain does not claim F5's EOF/topology result. Probe verifies `getpid() == getpgrp()`, writes the typed `Role(Probe)` record, retains its control writer, and emits no PTY or string marker. SessionSupervisor always drains Probe exec-error before Probe control in a readiness tick; only zero-byte EOF followed by the typed Role produces internal `ProbeState::Phase(ExecStarted)`. It snapshots `probe_control_eof = false` at that Role, then cleans up its child. Watchdog always drains Supervisor exec-error before status; it maps ExecStarted to the external state only when Supervisor exec-error EOF preceded that first status record. EOF caused later by child exit cannot retroactively satisfy either proof. Watchdog then consumes status EOF, directly reaps Supervisor, and alone writes the final frame. This ordering makes omitted CLOEXEC a deterministic false exec byte rather than a timeout.

Every role captures one start instant and derives non-resetting `2/4/7/10/13` second phase, Probe, Supervisor, Watchdog, and Outer ceilings; progress never creates a new deadline. SessionSupervisor calls `killpg(probe_pgid, SIGKILL)` only after verifying `getpgid(probe_pid) == probe_pid`, otherwise it calls `kill(probe_pid, SIGKILL)`, and it alone performs the EINTR-aware bounded direct wait. On abnormal Watchdog cleanup, call the existing `crate::run::kill_process_tree` while Supervisor ancestry exists, then directly wait only Supervisor. Do not copy the ancestry sweep or wait the grandchild. Incomplete cleanup returns `CatastrophicSupervisorLoss` with the boxed primary preserved. F5 owns `tcsetpgrp`, temporary `SIGTTOU` masking, foreground-group proof, and control/PTY separation; F6 owns the parked-tree containment proof.

Outer uses the already-public `marion_supervisor::run::run_bounded` and its public `CommandOutput { stdout, stderr, code, signal, timed_out, capture_truncated }`. The sole integration-local `accept_fixture_capture` rejects, before decode and in order, `timed_out`, any signal, `code != Some(0)`, then `capture_truncated`; those variants retain lossy stderr diagnostics. Complete capture is the EOF proof. Remove the manual `Command::spawn`/direct-child capture traits and loops; add no wrapper, copied tree sweep, or second acceptance helper. Synthetic regressions prove nonzero outcome wins over truncated capture and truncation wins over malformed bytes, preserving F3b's status-first/EOF-second/decode-last contract.

- [ ] **F1: Add direct `libc` and the empty non-default helper feature, then commit.**

Add only `libc = "0.2"` and `native-signal-fixture = []` outside the default feature list. Do not declare either helper target and do not create the binary or integration source yet: Cargo must never observe a manifest target whose path is absent. This is dependency/feature wiring, not production behavior, so it has no artificial RED. Run:

```bash
cargo check -p marion-supervisor --locked --lib
cargo tree -p marion-supervisor --locked -i libc
cargo metadata --no-deps --format-version 1
cargo fmt --all --check
```

Expected GREEN: the library and workspace formatting checks pass without either absent helper path, `libc` is direct with no lockfile package-version change, and metadata shows the empty `native-signal-fixture` feature outside `default` but no helper bin or integration-test target. Append exactly:

> The native supervisor now declares its locked libc dependency and an empty non-default
> `native-signal-fixture` feature; normal builds and production dispatch remain unchanged and M3
> remains `[partial]`.

```bash
git add crates/marion-supervisor/Cargo.toml Cargo.lock MILESTONES.md
git commit -m "build: prepare native signal fixture"
```

- [ ] **F2: Add the pure length-delimited record codec before launching any process, then commit.**

Create only the private feature module and its helper-free codec unit test. First encode `TerminalBytes([0, 255])` with the wrong declared payload length. `binary_protocol_round_trips_opaque_terminal_bytes` asserts the exact `MSF1`/version/tag/u32-BE framing round trip plus a malformed-length decode returning `ProtocolError::Truncated`; it performs no spawn, fork, PTY, role dispatch, or binary lookup.

`cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_round_trips_opaque_terminal_bytes -- --exact --nocapture`

Qualified RED: compilation succeeds, exactly one unit test fails on the declared-length assertion, and no process starts; compile error, panic before the assertion, or zero tests is invalid. GREEN implements every tag/order/size rule above, rejects lengths greater than 4096 before allocation, and reruns the unchanged command for `1 passed; 0 failed`. Append the marker-unchanged milestone sentence and commit the module, `lib.rs`, and `MILESTONES.md` as `test: frame native signal fixture records`.

- [ ] **F3a: Add only the pure tag-2 ScenarioReport codec, then commit.**

Remain entirely inside the existing private `native_signal_fixture` module: create no target, binary source, integration source, entry point, acceptance reducer, binder, process, thread, witness, or argv parser. Extend the F2 codec with tag 2 and the F3a role-only `DispatchWatchdog` payload `[scenario = 1][role][marker_len = 0]`. Add the helper-free unit test `scenario_report_codec_round_trips_dispatch_watchdog`; it asserts the exact tag-2 bytes, all three locked role bytes, the zero marker length, and exact decode into the otherwise-empty report. It neither supplies an expected scenario nor tests comparison behavior.

For RED, add the tag-2 record variant and complete test first while the encoder still returns `ProtocolError::UnsupportedScenarioReport` for that variant. Run:

`cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::scenario_report_codec_round_trips_dispatch_watchdog -- --exact --nocapture`

Qualified RED: compilation succeeds, exactly one helper-free unit test reaches its tag-2 encode and fails because the codec rejects the new record; a byte assertion on an ad hoc helper, compile error, process/thread creation, binary lookup, scenario comparison, or zero tests is invalid. GREEN adds only the minimal tag-2 encoder/decoder for the locked role-only shape. Rerun the unchanged command for exactly `1 passed; 0 failed`, rerun the three F2 exact codec tests unchanged for one pass each, and run `cargo fmt --all --check`. Append exactly: `Native signal fixtures now frame and decode the role-only tag-2 DispatchWatchdog scenario report; no fixture process or public helper exists, production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: frame native fixture scenario reports"
```

Freeze and review F3a before beginning F3b.

- [ ] **F3b: Prove the dedicated Watchdog entry and role/report framing, then commit.**

Create the sole doc-hidden entry, dedicated binary, and integration source. The binary source contains exactly the rustfmt-normalized three-line, one-statement, no-logic `main` shown above. In this same F3b working change—never in F3a and never while either path is absent—add these exact Cargo targets:

```toml
[[bin]]
name = "marion-native-signal-fixture"
path = "src/bin/marion-native-signal-fixture.rs"
required-features = ["native-signal-fixture"]
test = false
bench = false
doc = false

[[test]]
name = "native-signal-e2e"
path = "tests/native_signal_e2e.rs"
required-features = ["native-signal-fixture"]
```

The integration target defines exactly one capture-acceptance reducer, `accept_fixture_capture(requested: FixtureScenario, capture: FixtureCapture) -> Result<ScenarioReport, FixtureLaunchError>`, and every `launch_fixture` call delegates to that exact function. `FixtureCapture` is integration-local and contains the bounded runner's typed exit status, stdout bytes, and observed stdout EOF. At F3b, the reducer uses `let _ = requested;`, validates successful process status, required stdout EOF, exact `MSF1`/version framing, exactly one record, exact tag-2 decode, and no truncated or trailing bytes, then accepts the decoded report without comparing its scenario. No second reducer, decoder exposure, or library binder is permitted. `launch_fixture` invokes only argv `protocol-v1 watchdog <scenario>` through the bounded runner and then passes the resulting capture plus typed requested scenario to the reducer. Supervisor and Probe roles are not launched yet.

Add `binary_entry_dispatches_watchdog_without_libtest`. F3b uses F3a's tag-2 codec unchanged, directly constructs the Watchdog report on the entry path, and reconstructs the other report fields as empty/false. Its integration test asserts role, one record, framing, EOF/status, topology, states, terminal bytes, and EOF booleans, but deliberately does not claim scenario binding and leaves `control_records` to F3d's independent test so the F3b regression remains GREEN after later causal extensions. For RED, the Watchdog stub deliberately emits `ScenarioReport { role: FixtureRole::Probe, topology: None, control_records: vec![], ..empty }`; assert `FixtureRole::Watchdog`.

`cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e binary_entry_dispatches_watchdog_without_libtest -- --exact --nocapture --test-threads=1`

Qualified RED: compilation succeeds, both newly declared source paths and both Cargo declarations exist in the same working change, exactly one integration test passes status/EOF/one-record/decode validation and reaches the role assertion, then fails on `Probe != Watchdog`; timeout, stderr parsing, direct Probe launch, missing `CARGO_BIN_EXE`, absent-target discovery failure, scenario comparison, or zero tests is invalid. F3b creates no `EntryThreadWitness`, thread marker, worker, or scenario comparison. GREEN changes only the direct report role to Watchdog, keeps `control_records` empty, writes exactly one correct tag-2 frame from the entry path, closes stdout, and exits zero. Rerun the unchanged command for exactly `1 passed; 0 failed`, rerun F3a's exact helper-free codec test for `1 passed; 0 failed`, then run `cargo fmt --all --check`. Append exactly: `Native signal fixtures now provide a required-feature one-statement binary entry and a bounded Watchdog launch that accepts one decoded stdout report; scenario comparison and thread evidence are not yet present, production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/Cargo.toml crates/marion-supervisor/src/native_signal_fixture.rs crates/marion-supervisor/src/bin/marion-native-signal-fixture.rs crates/marion-supervisor/tests/native_signal_e2e.rs crates/marion-supervisor/src/lib.rs MILESTONES.md
git commit -m "test: isolate native signal fixture entry"
```

Freeze and review F3b before beginning F3c.

- [ ] **F3c: Bind the accepted report to the requested scenario in the existing reducer, then commit.**

Add the integration-local unit test `launcher_acceptance_rejects_mismatched_scenario` against the exact `accept_fixture_capture` function introduced in F3b. It constructs a synthetic valid capture with successful status, observed EOF, and exactly one well-formed F3a tag-2 `DispatchWatchdog` report, while passing a different already-locked `FixtureScenario` only as the requested-side falsifying value. It neither launches, encodes a new scenario payload, adds an argv mapping, nor implements later behavior.

Run:

`cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_rejects_mismatched_scenario -- --exact --nocapture --test-threads=1`

Qualified RED: compilation succeeds, exactly one integration-local test feeds the synthetic valid capture through the unchanged F3b reducer, passes status/EOF/one-record/decode validation, and fails only because the baseline returns `Ok(ScenarioReport)` instead of `FixtureLaunchError::ScenarioMismatch { expected: requested, actual: DispatchWatchdog }`. A second reducer, process launch, malformed capture, decode failure, compile failure, or zero tests is invalid. GREEN adds only the discriminator comparison inside that same reducer after exact decode and before report return. Rerun the unchanged command for exactly `1 passed; 0 failed`, rerun F3b's exact process test unchanged for `1 passed; 0 failed`, and run `cargo fmt --all --check`. Append exactly: `Native signal fixture launch acceptance now rejects a valid decoded report whose scenario differs from the requested argv scenario; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: bind native fixture report scenarios"
```

Freeze and review F3c before beginning F3d.

- [ ] **F3d: Prove Watchdog report construction remains on the captured entry thread, then commit.**

Add the private opaque `EntryThreadWitness` only now. Capture it after exact argv validation, pass `&EntryThreadWitness` through the locked `run_role` and `watchdog_main` signatures, and compare it only while constructing the `DispatchWatchdog` report. Extend only that tag-2 payload from the pre-F3d zero-length marker to the exact `entry-thread=same|different` encoding; no raw ID or new report field crosses the wire. In this same F3d microcommit, replace/update `scenario_report_codec_round_trips_dispatch_watchdog`'s temporary `marker_len = 0` assertion so it asserts `[scenario = 1][role][marker_len = 17:u16 BE][entry-thread=same]` and `[scenario = 1][role][marker_len = 22:u16 BE][entry-thread=different]` plus both decode results. Update F3c's synthetic valid capture to use the admitted same-thread marker without changing its mismatch assertion. The obsolete zero-length assertion must not coexist at F3d HEAD. F3b's unchanged `binary_entry_dispatches_watchdog_without_libtest` regression remains GREEN because it deliberately does not assert `control_records`.

Add `binary_entry_marks_watchdog_dispatch_on_entry_thread`, which invokes the existing `launch_fixture`, requires valid scenario binding plus Watchdog role/frame/EOF/zero status, and then asserts `control_records == ["entry-thread=same"]`. For its causal RED implementation, construct the otherwise-normal Watchdog report on a joined scoped worker created by `std::thread::scope(|scope| scope.spawn(...).join()...)`. The worker borrows `&EntryThreadWitness`, calls `evidence_on_current_thread`, and returns `control_records = vec!["entry-thread=different"]`; the original entry thread remains the sole frame writer and emits the valid tag-2 report, closes stdout, and exits zero. Run:

`cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e binary_entry_marks_watchdog_dispatch_on_entry_thread -- --exact --nocapture --test-threads=1`

Qualified RED: exactly one compiled integration test passes scenario binding plus role/framing/EOF/status assertions and fails specifically on `entry-thread=different != entry-thread=same`. A timeout, malformed report, worker-written stdout, raw serialized ID, ordinary unscoped lifetime workaround, or earlier assertion is invalid evidence. GREEN removes the falsifying scoped spawn, constructs the report synchronously on the entry thread, and keeps the rustfmt-normalized three-line, one-statement, no-logic binary entry unchanged. Rerun the exact command unchanged for `1 passed; 0 failed`; rerun F3b's unchanged exact process test for `1 passed; 0 failed`; rerun F3c's exact reducer test for `1 passed; 0 failed`; rerun the updated F3a helper-free codec test for `1 passed; 0 failed`; then run `cargo fmt --all --check`. Append exactly: `Native signal fixture Watchdog dispatch now reports that its synchronous report-construction path matches the captured entry thread; this does not claim no unrelated thread existed, production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: prove native fixture entry-thread dispatch"
```

- [ ] **F4a: Lock the exec-error report and internal typed records.**

Begin only after reviewed F3d. Add `ExecErrorEof`, selector `exec-error-eof`, scenario `0x02`, reserved `FdTopology = 0x03`, tag `3` Role, tag `4` ProbeState, scenario-first tag-2 decoding, the typed invalid-boolean errors, and exact encoder predicates defined above. Change no role dispatcher, process, PTY, fork, launcher, or public surface.

For RED, add the complete pure tuple test and a compiling minimal F4 encoder branch that deliberately writes exec byte `0` for the otherwise exact GREEN report. The single final tuple assertion compares literal Role, ExecStarted, and tag-2 frames and differs only at the report's exec byte; compile errors, an earlier error, or a different byte are invalid.

Run RED and GREEN unchanged:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::exec_error_eof_protocol_uses_locked_external_and_internal_frames -- --exact --nocapture
```

GREEN derives the exec byte from exactly empty states versus `[Phase(ExecStarted)]`, adds exact decode/malformed matrices, and removes the falsifying constant. Add the integration-local mirror test with the current synthetic successful `FixtureCapture` and observed stdout EOF; it calls the sole acceptance reducer, launches no process, and asserts exact report mapping plus all three `InvalidBoolean` fields. F4c converts this same synthetic evidence to `CommandOutput` when it removes the manual capture type.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_decodes_exec_error_eof_report -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests -- --test-threads=1
```

Append exactly: `Native signal fixtures now frame the exact exec-error EOF report plus typed Role and ExecStarted records with scenario-first boolean validation; no process topology changed, production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: frame native fixture exec-error reports"
```

Freeze and obtain both reviews before F4b.

- [ ] **F4b: Prebuild exact argv/env, mapping/close, and errno storage without forking.**

Add the fixed constants, `FdMapping`, `SessionSupervisorFds`, `ProbeFds`, `ChildSetup`, `PreparedExec`, `duplicate_source_above_stable`, `PreparedExec::for_role`, and pure signed-errno byte helper. `for_role` constructs the literal mappings/close lists, complete `key=value` environment, and null-terminated retained pointer arrays. It rejects every setup fd at or below `7`; all transient source and opposite ends must be normalized first. F4b locks the unsafe `exec_in_child(&self) -> !` signature and exact syscall sequence in this plan but does not add its body or any raw-fork call site; F4c adds both under its live causal RED.

For RED, add the complete helper-free unit test and a compiling builder skeleton whose Probe mapping omits only `FdMapping { source: exec_error_write_source, target: EXEC_ERROR_FD }`. The test makes one final tuple comparison over both mapping/close lists, argv/env pointer termination, and signed errno bytes; it fails only at that Probe mapping. It does not fork, open a PTY, invoke the binary, or read `CARGO_BIN_EXE_*`.

Run RED and GREEN unchanged:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::prepared_exec_prebuilds_exact_argv_env_mappings_closes_and_errno -- --exact --nocapture
```

GREEN installs the exact four-entry Probe map plus exact lists/order above and removes the skeleton omission. Confirm source duplicates are strictly above `7`, pointer tails are null, and the prepared storage requires no child-time construction. Unsafe child-call review belongs to F4c because F4b executes no post-fork code.

Append exactly: `Native signal fixtures now prebuild null-terminated exec storage, exact stable-fd mappings and close sets, and signed big-endian errno bytes for the locked child order; no child body or live fork path exists yet, production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: prebuild native fixture exec mappings"
```

Freeze and obtain both reviews before F4c.

- [ ] **F4c: Prove live exec-error EOF and migrate Outer to the existing bounded runner.**

Add the exact `ExecErrorEof` role dispatch and minimum Outer -> Watchdog -> SessionSupervisor -> Probe chain described above. Probe provides liveness only with typed `Role(Probe)` while retaining its control writer. SessionSupervisor and Watchdog use exec-error-first reducer order, internal ExecStarted status, the non-resetting bounds, verified Probe group cleanup, direct-child waits, and boxed-primary catastrophic cleanup. External topology remains `None`; terminal/control vectors remain empty. Add the matching negative `compile_error!` gate to the required-feature integration source so unsupported hosts cannot report zero passing tests. Keep the helper binary's exact three-line no-logic body; on an unsupported host it cannot resolve the cfg-hidden doc-hidden entry, so that target also fails compilation rather than passing. Do not add F5 foreground/PTY separation or F6 parked-tree evidence.

```rust
#[cfg(not(all(
    feature = "native-signal-fixture",
    target_has_atomic = "32",
    any(
        all(target_os = "macos", any(target_arch = "aarch64", target_arch = "x86_64")),
        all(target_os = "linux", any(target_arch = "aarch64", target_arch = "x86_64")),
    ),
))]
compile_error!(
    "native-signal-fixture requires atomic32 on macOS/Linux aarch64/x86_64"
);
```

Replace the integration target's manual command/capture/cleanup implementation with the public `run_bounded(&mut command, OUTER_BOUND)` call. The existing `accept_fixture_capture` consumes `CommandOutput` directly, remains the only acceptance reducer, preserves status-before-completeness-before-decode ordering, and retains stderr diagnostics for timeout/signal/nonzero/truncation. Delete the superseded manual capture traits/tests and replace their reviewed ordering coverage with synthetic `CommandOutput` reducer cases.

```rust
fn accept_fixture_capture(
    requested: FixtureScenario,
    output: marion_supervisor::run::CommandOutput,
) -> Result<ScenarioReport, FixtureLaunchError>;

let output = marion_supervisor::run::run_bounded(&mut command, OUTER_BOUND)
    .map_err(FixtureLaunchError::Run)?;
accept_fixture_capture(requested, output)
```

Replace the obsolete spawn/capture/wait variants with these outcome variants while retaining the
existing frame/scenario/role variants:

```rust
Run(marion_supervisor::spawn::SpawnError),
TimedOut { stderr: String },
Signaled { signal: i32, stderr: String },
NonSuccess { code: Option<i32>, stderr: String },
CaptureTruncated { stderr: String },
InvalidBoolean { field: &'static str, value: u8 },
```

For RED, add the unsafe `exec_in_child` body and connect the live chain while deliberately omitting only `fcntl(EXEC_ERROR_FD, F_SETFD, FD_CLOEXEC)` in both prepared child branches. The exact test must receive the valid causal frame `MSF1 01 02 00000005 02 01 00 00 01`, pass typed Role, status EOF, report framing, process outcome, and direct-reap checks, and fail solely at its final expected ExecStarted assertion. Timeout, malformed output, early child failure, direct Probe output, a missing Role, or zero tests is invalid.

Run RED and GREEN unchanged:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e successful_exec_closes_only_the_exec_error_writer -- --exact --nocapture --test-threads=1
```

GREEN adds only the locked CLOEXEC call after mappings and before closes in each branch; the exact output becomes `MSF1 01 02 00000005 02 01 01 00 01` and exactly one test passes. Then run every F3 regression, full codec/F4 pure suite, checks, formatting, and diff gates:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e binary_entry_marks_watchdog_dispatch_on_entry_thread -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_rejects_mismatched_scenario -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e binary_entry_dispatches_watchdog_without_libtest -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::scenario_report_codec_round_trips_dispatch_watchdog -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests -- --test-threads=1
cargo check -p marion-supervisor --locked --features native-signal-fixture --lib
cargo check -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e
cargo fmt --all -- --check
git diff --check
```

Append exactly: `Native signal fixtures now prove successful Supervisor and Probe exec through immediate exec-error EOF, typed Probe liveness, direct-parent reap ownership, and the existing public bounded tree runner; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: prove native fixture exec-error eof"
```

Freeze F4c, obtain both clean reviews, rerun its focused command at reviewed HEAD, and only then begin F5a.

- [ ] **F5: Implement the exact four-role parent/session/PTY topology in three causal microcommits.**

The integration-test Outer launches the dedicated Watchdog binary through the existing bounded command runner. Watchdog stdout is the sole length-framed semantic result stream; stderr is diagnostics. Supervisor and Probe close stdout before exec and cannot write it. Outer rejects timeout, truncated capture, signal, nonzero status, malformed/trailing result, or missing EOF before accepting a report. It never waits Supervisor or Probe. Watchdog becomes a process-group leader but never calls `setsid`.

Before either raw fork, the parent prebuilds all storage/mappings/close lists. Watchdog retains the sole PTY master, maps only slave/status/exec-error for Supervisor, then raw-forks. The child uses exactly the locked SessionSupervisor order above, reporting setsid/ioctl errno through the already-mapped exec-error fd. Watchdog drops child-side sources, polls master/status/exec-error/waitpid, directly reaps Supervisor, observes status EOF, then writes exactly one framed ScenarioReport to stdout and closes it.

SessionSupervisor begins as session leader with only `PTY_SLAVE_FD` and `SUPERVISOR_STATUS_FD`, verifies its SID/PGID, and creates the separate Probe control/exec-error pipes before raw fork. Probe inherits no changed SIGTTOU mask. Only after Probe exec succeeds, the Supervisor parent snapshots its mask, blocks SIGTTOU around the single `tcsetpgrp(PTY_SLAVE_FD, probe_pid)`, and restores the exact snapshot immediately, before releasing the barrier or reading records. Every failure attempts exact mask restoration and records both primary and cleanup errors.

The supervisor race-tolerantly calls `setpgid(probe_pid, probe_pid)` (accept only success, `EACCES` after child exec, or `ESRCH` paired with an already-observed terminal state), then `tcsetpgrp(PTY_SLAVE_FD, probe_pid)` before releasing the scenario barrier. Because the Probe's parent remains alive in the same session but a different process group, the Probe group is non-orphaned. SessionSupervisor owns only the slave, status writer, Probe control reader, Probe exec-error reader, and Probe PID; Watchdog alone owns/reads the master. SessionSupervisor alone performs every Probe `waitpid`, scenario signal, CONT, timeout kill, and final reap, relaying validated control/wait records through `SUPERVISOR_STATUS_FD`.

All supervisor reads use `poll` and absolute deadlines. On ordinary timeout it kills the verified Probe group, continues it if stopped, and directly waits it. Successful non-default roles flush their record channel and exit normally; default-delivery Probe dies naturally. Linux PTY-master `EIO` becomes EOF only after an observed terminal wait state.

On Watchdog timeout, it first writes the fixed terminate request and grants a bounded grace for SessionSupervisor to continue/kill/directly-reap Probe. If Supervisor is irrecoverably stuck, Watchdog kills the verified Probe group and Supervisor, directly reaps only its owned Supervisor, and returns `CatastrophicSupervisorLoss`; it cannot directly reap its grandchild and must not claim otherwise. No Supervisor operation after Probe spawn is unbounded.

Use two independent causal cycles before the topology commit. F5a deliberately retains the Supervisor's Probe-control writer; `probe_control_eof_follows_the_sole_probe_writer` requires the Role record and bounded EOF. F5b deliberately routes a control record to PTY output; `control_records_never_cross_into_terminal_bytes` asserts exact Role plus exact terminal bytes. Each command is exactly `cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e <name> -- --exact --nocapture --test-threads=1`, with one RED and one GREEN. F5a then appends `Native signal fixtures now expose Probe-control EOF when the sole Probe writer exits; production remains dark and M3 remains [partial].`, stages `crates/marion-supervisor/src/native_signal_fixture.rs`, `crates/marion-supervisor/tests/native_signal_e2e.rs`, and `MILESTONES.md`, and commits `test: close native fixture control writers`. F5b appends `Native signal fixtures now keep Probe control records separate from PTY terminal bytes; production remains dark and M3 remains [partial].`, stages those same three exact paths, and commits `test: isolate native fixture control from pty`. Freeze and review each commit before advancing.

```rust
let report = launch_fixture(&["protocol-v1", "watchdog", "fd-topology"]).unwrap();
assert!(report.probe_control_eof, "sole Probe writer did not close");
assert!(report.supervisor_status_eof, "sole Supervisor writer did not close");
assert_eq!(report.control_records, ["PROBE visible"]);
assert_eq!(report.terminal_bytes, b"TTY visible\r\n");
assert!(!report.terminal_bytes.windows(5).any(|bytes| bytes == b"PROBE"));
```

Run: `cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e fixture_fd_topology_observes_eof_and_separates_control_from_pty -- --exact --nocapture --test-threads=1`. Expected qualified RED: compilation succeeds, exactly one integration test invokes only Watchdog and reaches its report assertion; Probe exits normally and its relayed control marker is visible, but the report says immediate EOF is false and/or terminal bytes contain `PROBE`. The failure guard closes the deliberately retained writer before returning. Timeout, missing marker, direct Probe result parsing, leaked fd, or zero tests is invalid. GREEN closes every opposite/unintended writer immediately according to the ownership table and sends control only through `PROBE_CONTROL_FD`; rerun unchanged and require `1 passed; 0 failed`.

Next make `FixtureSuccess` temporarily report `probe_pgid == supervisor_pgid`. Add `fixture_builds_a_non_orphaned_foreground_probe_group`, asserting same SID, distinct nonzero PGIDs, and `foreground_pgid == probe_pgid`. Run `cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e fixture_builds_a_non_orphaned_foreground_probe_group -- --exact --nocapture --test-threads=1`; require exactly one assertion-failing RED at distinct PGID, then implement the real topology and require `1 passed; 0 failed`. Neither temporary test-only mutation survives the commit.

Append exactly: `Native signal fixtures now create a session supervisor and a distinct non-orphaned foreground probe group on a controlling PTY with control bytes isolated from terminal bytes; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: create controlled native signal pty topology"
```

- [ ] **F6: Add real stop/continue, direct-parent reap, and outer containment, then commit.**

Implement `FixtureSuccess`, `FixtureHang`, `DefaultStopResume`, `ParkedProcessTree`, state decoding, and every deadline/reap guard. First route the test-only `DefaultStopResume` scenario to report `Exited(0)` without stopping; add `fixture_observes_and_reaps_a_real_stopped_probe` to the integration target. Run: `cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e fixture_observes_and_reaps_a_real_stopped_probe -- --exact --nocapture --test-threads=1`. Expected qualified RED: exactly one integration test invokes only Watchdog, reaches the stdout-report assertion, and reports `Exited(0)` where `Stopped(SIGTSTP)` was required; timeout or zero tests is invalid RED evidence.

GREEN requirements: SessionSupervisor alone waits Probe with `WNOHANG | WUNTRACED | WCONTINUED`, validates stop, sends CONT, validates continued, and directly reaps; every timeout path continues a stopped child before kill/reap. Watchdog directly reaps SessionSupervisor. `fixture_outer_timeout_kills_parked_setsid_tree` streams validated IDs before parking, rejects timeout as semantic success, and uses failure guards for every PID/PGID. Outer `run_bounded` remains the catastrophic tree fuse described above. Linux PTY `EIO` is EOF only after an observed terminal wait state. Rerun the unchanged stop command and expect `1 passed; 0 failed`; then run `cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e fixture_outer_timeout_kills_parked_setsid_tree -- --exact --nocapture --test-threads=1` and `cargo test -p marion-supervisor --locked --lib run::tests::a_tool_call_child_that_setsid_escaped_the_group_is_dead_after_the_bound_expires -- --exact --nocapture`, requiring exactly one passed test per command.

Append exactly: `Native signal fixtures now observe real stop/continue states, retain direct-parent reaping, and bound a parked setsid tree with layered containment; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: contain native signal process trees"
```

- [ ] **F7: Migrate old process probes to the dedicated binary without behavior change, then commit.**

Replace every existing signal-test `Command::output`, `run_isolated_signal_probe`, or current-test-exe reexec with the feature helper and bounded integration harness. Move the process-dependent exact-action restoration/reacquisition behavior out of `native_relay::tests::relay_signal_guard_restores_every_prior_action_and_reacquires` and into the required-feature integration test `native_signal_e2e_exact_actions_restore_and_reacquire`; Outer launches only Watchdog, and SessionSupervisor owns every real Probe wait. Any helper-free action-byte decoder/reducer assertion may remain under a separately named `native_relay::tests::exact_action_snapshot_round_trips` unit test, but it must not spawn or call `current_exe`. Run the integration behavior before and after the refactor; results must match and no libtest reexec env/test name remains.

`cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e native_signal_e2e_exact_actions_restore_and_reacquire -- --exact --nocapture --test-threads=1`

Expected both times: `test result: ok. 1 passed; 0 failed; ...`; this is a no-behavior fixture refactor, not claimed as a RED/GREEN production cycle. Then run `cargo test -p marion-supervisor --locked --lib --no-run` and every process fixture individually through `--features native-signal-fixture --test native-signal-e2e <exact-name> -- --exact --nocapture --test-threads=1`; every invocation must select exactly one test. If the helper-free reducer remains, run `cargo test -p marion-supervisor --locked --lib native_relay::tests::exact_action_snapshot_round_trips -- --exact --nocapture` separately. Append exactly: `Native signal process fixtures now own bounded subprocess, control-pipe, PTY, stop/continue, and reap mechanics; production relay dispatch remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs crates/marion-supervisor/tests/native_signal_e2e.rs crates/marion-supervisor/src/native_relay/tests.rs MILESTONES.md
git commit -m "test: migrate native signal probes to bounded fixtures"
```

- [ ] **F8: Add private pure adapters without process behavior and commit.**

Add `ScriptedOutput`, `ScriptedReadiness`, snapshots, and `open_current_signal_owning_session` only under `native_relay::tests`; it calls the real private session seam and contains no policy surrogate. Run each existing affected unit test before and after with `--lib ... -- --exact`; each command selects one test and remains GREEN. Commit moved unit-test file plus milestone as `test: centralize native relay signal adapters`.

### Task 2: Thread the source-controlled activation capability

**Files:**
- Create `crates/marion-supervisor/src/client_thread.rs`
- Modify `crates/marion-supervisor/src/lib.rs` at the native-target module gates
- Modify `crates/marion-supervisor/src/bin/marion.rs` at every production client-thread spawn
- Modify `crates/marion-supervisor/src/attach.rs` at its production client-thread spawn
- Modify `crates/marion-supervisor/src/facade_cli.rs` at `dispatch_native_facade_or_legacy`
- Modify `crates/marion-supervisor/src/native_bootstrap.rs` at `NativeBootstrapClient::request`, `NativeBootstrapClientSession`, `NativeFacadeHandoff`, and `ClaimedNativeFacade`
- Modify `crates/marion-supervisor/src/native_relay.rs` at its client-thread spawn, `run`, and private tests
- Modify `crates/marion-supervisor/Cargo.toml` dev-dependencies
- Modify `MILESTONES.md`

**Interfaces:**
- Produces the fixed `ClientThreadLifecycle`, `SoleClientThread`, `SignalActivationPermit`, `ActiveClientThreads`, snapshot/error types, and worker-lease spawn APIs above. The lifecycle owns `Arc<Mutex<ClientThreadState { phase: Idle | Reserved(generation) | Active(generation) | Poisoned, workers, counters, events }>>`; every decision and worker reservation is made under that one lock.
- `ClaimedNativeFacade::into_parts` becomes `(AgentId, ClientTtyWitness, UnixStream, SoleClientThread)`.
- `native_relay::run` carries `SoleClientThread` through bootstrap/claim/attach Ready and calls `activate_on_current_thread`, which requires the origin and empty worker map and returns `ActiveClientThreads`. Signal acquisition takes its one `SignalActivationPermit`; only after acquisition may `ActiveClientThreads::spawn` create keyboard.
- The guarantee covers every Marion-owned client thread because main's journal poller and legacy attach keyboard use `spawn_legacy`, while native keyboard uses `ActiveClientThreads::spawn`. Foreign raw pthreads or direct `std::thread` calls outside this lifecycle are unsupported; this is a trusted source-controlled process invariant, never an OS enumeration claim.

- [ ] **Step 1: Record a production-observable behavioral RED before adding any lifecycle type.**

Add only a `cfg(test)` barrier/observer to the existing real facade/bootstrap/legacy-attach fixture: enter the existing legacy attach path far enough to create its real keyboard thread and hold that worker at a bounded barrier, then attempt a matched direct-native dispatch and record whether bootstrap is called. Release and join the legacy worker before asserting. The test calls only existing production entry points and contains no lifecycle implementation, permissive production stub, source-text assertion, or surrogate spawn policy:

```rust
#[test]
fn matched_native_dispatch_refuses_existing_legacy_client_thread_start() {
    let observation = run_real_native_dispatch_with_concurrent_legacy_attach();
    assert!(observation.native_selector_matched);
    assert_eq!(observation.legacy_client_threads_started, 1);
    assert_eq!(observation.native_bootstrap_calls, 0);
}
```

Run:

```bash
cargo test -p marion-supervisor --locked --lib facade_cli::tests::matched_native_dispatch_refuses_existing_legacy_client_thread_start -- --exact --nocapture
```

Expected qualified RED: compilation succeeds, exactly one test runs, and `native_bootstrap_calls` is `1`, not `0`, because existing dispatch has no source-controlled worker gate. Its direct owner cancels and joins the thread before the assertion returns. A missing symbol, pre-assert panic, timeout, or zero selected tests is invalid evidence.

- [ ] **Step 2: Implement the atomic reservation gate and route every Marion-owned client spawn.**

Add `static_assertions = "1"` under dev-dependencies. Implement the locked state machine above. `reserve_native`, `spawn_legacy`, activation, active spawn, worker exit, and final release each validate and mutate under the same mutex; mutex poison maps to lifecycle `Poisoned`. `WorkerLease` is inserted before `Builder::spawn`, moved into the closure on success, and removed on spawn failure or thread exit. Spawn count advances only on successful creation. Dropping armed active/permit values poisons; normal cleanup explicitly finishes after worker join and exact signal restoration.

After routing the production sites, rerun the unchanged exact Step 1 command. Expected GREEN: `test result: ok. 1 passed; 0 failed; ...`; the already-live legacy worker remains owned/joined, direct-native returns `ClientThreadAlreadyRunning`, and bootstrap is never called. Only now add direct unit tests against the new fixed APIs.

```rust
pub(crate) fn activate_on_current_thread(
    self,
) -> Result<ActiveClientThreads, SignalActivationError> {
    if self.origin != std::thread::current().id() {
        return Err(SignalActivationError::WrongClientThread);
    }
    let mut state = self.lifecycle.inner.lock().map_err(|_| SignalActivationError::Poisoned)?;
    if state.phase != ClientThreadPhase::Reserved(self.generation)
        || !state.workers.is_empty()
    {
        return Err(SignalActivationError::ClientThreadSpawned);
    }
    state.phase = ClientThreadPhase::Active(self.generation);
    state.events.push(ClientThreadEvent::Activated { generation: self.generation });
    drop(state);
    let mut this = ManuallyDrop::new(self);
    this.armed = false;
    let permit = SignalActivationPermit {
        lifecycle: this.lifecycle.clone(),
        generation: this.generation,
        armed: true,
        _not_send_sync: std::marker::PhantomData,
    };
    Ok(ActiveClientThreads {
        lifecycle: this.lifecycle.clone(),
        generation: this.generation,
        signal_permit: Some(permit),
        armed: true,
        _not_send_sync: std::marker::PhantomData,
    })
}
```

Make `let client_threads = ClientThreadLifecycle::new();` the first executable statement of library-owned `run_client_main`; the separate binary calls only that doc-hidden public wrapper and never names a lifecycle type. Pass `&client_threads` through the private binary body to native dispatch and legacy client paths. Route the main journal poller (near current `bin/marion.rs:1839`) and legacy attach keyboard (near `attach.rs:740`) through `spawn_legacy`; route native relay keyboard (near `native_relay.rs:556`) only through `ActiveClientThreads::spawn`. Other-process supervisor serve/handler/bootstrap service/native-exec/PTY workers are explicitly outside the client lifecycle. In `dispatch_native_facade_or_legacy_with_lifecycle`, immediately after matching `Some(native_request)`, call `client_threads.reserve_native()` before TTY capture/connect/bootstrap. The unchanged public `dispatch_native_facade_or_legacy` creates a private lifecycle and delegates to this crate-private function; it keeps its existing public signature. Pass the reservation through the fixed bootstrap/handoff signatures. There is no independent mint and no stale `inspect_plan`/`acquire` split. Tests drive real dispatch; no sibling constructs private handoff fields.

Run the RED again. Expected GREEN: `ClientThreadReserved`, unchanged spawn count, and clean reservation release. Also run `rg -n 'thread::spawn|Builder::new\(\).*spawn|\.spawn\(' crates/marion-supervisor/src/{bin/marion.rs,attach.rs,native_relay.rs}` and inspect every match: the three production client sites use the correct lifecycle method; test-only and other-process workers are explicitly classified.

- [ ] **Step 3: Prove wrong-thread, one-shot, and real production-path barriers.**

```rust
static_assertions::assert_not_impl_any!(SoleClientThread: Send, Sync);
static_assertions::assert_not_impl_any!(SignalActivationPermit: Send, Sync);

#[test]
fn wrong_thread_is_rejected_and_a_token_is_one_shot() {
    #[derive(Debug, PartialEq, Eq)]
    enum Verdict { Rejected(SignalActivationError), UnexpectedlyAccepted }

    let main = std::thread::current().id();
    let verdict = std::thread::spawn(move || {
        // The !Send reservation is created and consumed entirely here.
        let lifecycle = ClientThreadLifecycle::new();
        let sole = lifecycle.reserve_native_for_origin(main).expect("test reserve");
        match sole.activate_on_current_thread() {
            Err(error) => Verdict::Rejected(error),
            Ok(active) => {
                drop(active);
                Verdict::UnexpectedlyAccepted
            }
        }
    }).join().unwrap();
    assert_eq!(
        verdict,
        Verdict::Rejected(SignalActivationError::WrongClientThread),
    );

    let lifecycle = ClientThreadLifecycle::new();
    let mut token = Some(lifecycle.reserve_native().unwrap());
    let mut active = token.take().unwrap().activate_on_current_thread().unwrap();
    assert!(token.take().is_none());
    let permit = active.take_signal_permit();
    active.finish(permit).unwrap();
}
```

`reserve_native_for_origin` is `#[cfg(test)]`, uses the same state transition, and is called inside the spawned closure. The closure consumes any accidentally accepted active capability locally and returns only the `Send` verdict; neither `SoleClientThread` nor `SignalActivationPermit` crosses `thread::spawn` or `join`.

Add `production_native_dispatch_holds_thread_barrier_through_ready`: use the real dispatch registry/bootstrap seam, pause immediately after pane-v1 `Ready` but before `activate_on_current_thread`, call `client_threads.spawn_legacy("barrier-probe", || ())`, and assert `ClientThreadReserved`, empty workers, unchanged spawn count, and `Reserved` phase. Release the barrier, assert activation, signal-permit acquisition, and exactly one keyboard spawn through `ActiveClientThreads`. Add the race case with a live legacy `WorkerLease` before reserve; `reserve_native` returns `ClientThreadAlreadyRunning` and no native bootstrap syscall occurs.

Run:

```bash
cargo test -p marion-supervisor --locked client_thread::tests --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_relay::tests::production_native_dispatch_holds_thread_barrier_through_ready --lib -- --exact --nocapture
cargo test -p marion-supervisor --locked facade_cli::tests --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_bootstrap::tests --lib -- --test-threads=1
cargo check -p marion-supervisor --locked --lib
cargo check -p marion-supervisor --locked --bin marion
```

Expected GREEN: wrong-thread returns the typed verdict, one-shot has no second value, reserved spawn is refused without changing counts, the real dispatch stays reserved through Ready, keyboard is the first permitted post-activation spawn, all tokens remain crate-private `Debug + !Send + !Sync`, and the separate `marion` binary compiles through only `run_client_main`. Source review finds no OS thread enumeration or newly public unsafe internals.

- [ ] **Step 4: Record and commit the lifecycle proof.**

Append exactly: `The direct-native client now reserves Marion-owned client-thread creation before bootstrap, carries a same-thread single-use proof through Ready, and permits keyboard creation only after activation; this trusted source-controlled invariant does not enumerate foreign threads and production remains dark.`

```bash
git add crates/marion-supervisor/src/client_thread.rs crates/marion-supervisor/src/lib.rs crates/marion-supervisor/src/bin/marion.rs crates/marion-supervisor/src/attach.rs crates/marion-supervisor/src/facade_cli.rs crates/marion-supervisor/src/native_bootstrap.rs crates/marion-supervisor/src/native_relay.rs crates/marion-supervisor/Cargo.toml MILESTONES.md
git commit -m "feat: reserve native client thread lifecycle"
```

### Task 3: Make terminal ownership passive before activation

**Files:**
- Modify `crates/marion-supervisor/src/native_tty.rs` at `ClientTtyWitness::enter_native_relay` and `NativeRelayTerminal::enter`
- Modify `crates/marion-supervisor/src/native_relay.rs` at `run` and `relay_claimed`
- Modify `MILESTONES.md`

**Interfaces:**
- Produces `ClientTtyWitness::into_passive_relay(self) -> NativeRelayTerminal`.
- Produces `NativeRelayTerminal::activate_raw_nonblocking(&mut self) -> Result<(), NativeTtyError>` and `restore_passive(&mut self) -> Result<(), NativeTtyRestoreError>`.
- Both stdin and stdout receive `baseline_flags | OFlags::NONBLOCK` during activation; restoration order stays stdin flags, stdout flags, termios.

- [ ] **Step 1: Write a behavior RED using the existing constructor.**

Adapt the existing PTY oracle at `native_tty.rs:771` so it snapshots both OFDs, calls the current `enter_native_relay`, and asserts the terminal is still baseline immediately after construction:

```rust
let terminal = witness.enter_native_relay().expect("retain passive terminal");
assert_termios_eq(tcgetattr(terminal.stdin()).unwrap(), baseline_termios.clone());
assert_eq!(fcntl_getfl(terminal.stdin()).unwrap(), baseline_stdin_flags);
assert_eq!(fcntl_getfl(terminal.stdout()).unwrap(), baseline_stdout_flags);
drop(terminal);
```

Run:

```bash
cargo test -p marion-supervisor --locked native_tty::tests::native_relay_terminal_restores_the_retained_termios_and_flags_after_failure --lib -- --exact
```

Expected RED: the termios or stdin-flag assertion fails because construction currently enters raw/nonblocking mode. The test must reach the assertion.

- [ ] **Step 2: Split construction from mutation and make both OFDs nonblocking transactionally.**

Rename construction to `into_passive_relay`; initialize `state = Restored, armed = false` and perform no syscall mutation. Rename `enter_raw` to `activate_raw_nonblocking`; after setting raw termios, set stdin and stdout flags separately. Arm restoration before the first mutation. On any failure, call `restore_passive`, preserving `EntryCleanup { entry, cleanup }` if rollback also fails.

```rust
let entry = retry_interrupted(|| set_terminal_attr(self.stdin.as_fd(), &raw))
    .and_then(|()| retry_interrupted(|| set_status_flags(
        self.stdin.as_fd(), self.baseline.stdin_flags | OFlags::NONBLOCK)))
    .and_then(|()| retry_interrupted(|| set_status_flags(
        self.stdout.as_fd(), self.baseline.stdout_flags | OFlags::NONBLOCK)));
```

Keep the macOS `PENDIN` exception in termios assertions. Do not call `tcflush`.

- [ ] **Step 3: Add causal activation and rollback assertions.**

After the passive assertions, call `activate_raw_nonblocking` and assert raw termios plus `NONBLOCK` on both observed OFDs. Extend `F_SETFL_RESULTS` so the stdout `F_SETFL` fails after stdin succeeds; assert both flags and termios return to baseline and a second activation succeeds.

Run:

```bash
cargo test -p marion-supervisor --locked native_tty::tests --lib
cargo test -p marion-supervisor --locked native_relay::tests::raw_pane_v1_writes_invalid_utf8_tail_verbatim_without_a_screen_preamble --lib -- --exact
```

Expected: GREEN; queued input remains preserved and all existing exit-class restoration tests still pass after their call sites explicitly activate.

- [ ] **Step 4: Record and commit passive ownership.**

Append exactly: `Native terminal ownership is now passive until explicit activation and transactionally restores exact termios plus both input/output OFD flags; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_tty.rs crates/marion-supervisor/src/native_relay.rs MILESTONES.md
git commit -m "refactor: separate passive native terminal ownership"
```

### Task 4: Replace the handwritten guard with transactional default-only ownership

**Files:**
- Create `crates/marion-supervisor/src/native_signal.rs`
- Modify `crates/marion-supervisor/src/lib.rs` beside the `native_relay` gate
- Modify `crates/marion-supervisor/src/native_relay.rs` lines 17-238 and signal tests
- Modify `MILESTONES.md`

**Interfaces:**
- Produces `SignalOwner::acquire(permit: SignalActivationPermit) -> Result<Self, AcquireError>`; there is no separate public inspection/acquisition split. Recoverable refusal/full rollback returns the permit, while incomplete rollback consumes it and poisons global ownership.
- Produces `TerminationSet`, `ManagedTermination`, `StopReveal`, and exact methods listed below.

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TerminationSet(u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManagedTermination { Hangup, Interrupt, Terminate }

impl ManagedTermination {
    const fn bit(self) -> u8 {
        match self { Self::Hangup => 1, Self::Interrupt => 2, Self::Terminate => 4 }
    }
    pub(crate) const fn signo(self) -> libc::c_int {
        match self {
            Self::Hangup => libc::SIGHUP,
            Self::Interrupt => libc::SIGINT,
            Self::Terminate => libc::SIGTERM,
        }
    }
    fn from_signo(signo: libc::c_int) -> Option<Self>;
}

impl TerminationSet {
    pub(crate) fn insert(&mut self, signal: ManagedTermination) { self.0 |= signal.bit(); }
    pub(crate) const fn contains(self, signal: ManagedTermination) -> bool {
        self.0 & signal.bit() != 0
    }
    pub(crate) fn selected(self) -> Option<ManagedTermination> {
        if self.contains(ManagedTermination::Terminate) { Some(ManagedTermination::Terminate) }
        else if self.contains(ManagedTermination::Interrupt) { Some(ManagedTermination::Interrupt) }
        else if self.contains(ManagedTermination::Hangup) { Some(ManagedTermination::Hangup) }
        else { None }
    }
}

impl<const N: usize> From<[ManagedTermination; N]> for TerminationSet {
    fn from(signals: [ManagedTermination; N]) -> Self {
        let mut set = Self::default();
        for signal in signals { set.insert(signal); }
        set
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopReveal { Cancelled, Resumed }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TerminationCutoff { captured: TerminationSet }

impl TerminationCutoff {
    pub(crate) const fn captured(self) -> TerminationSet { self.captured }
    pub(crate) fn selected(self) -> Option<ManagedTermination> {
        self.captured.selected()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignalOwnerPhase { Acquiring, Blocked, Active, Cutoff, ActionsRestored, Released, Poisoned }

const OWNER_FREE: u8 = 0;
const OWNER_OWNED: u8 = 1;
const OWNER_POISONED: u8 = 2;
static OWNER_STATE: AtomicU8 = AtomicU8::new(OWNER_FREE);
static TERMINATION_BITS: AtomicU32 = AtomicU32::new(0);

struct PriorAction {
    signal: libc::c_int,
    action: libc::sigaction,
    installed: bool,
    restored: bool,
}

pub(crate) struct SignalOwner {
    activation: SignalActivationPermit,
    old_mask: libc::sigset_t,
    configured_set: libc::sigset_t,
    active_term_set: libc::sigset_t,
    owned_set: libc::sigset_t,
    tstp_eligible: bool,
    actions: Vec<PriorAction>,
    phase: SignalOwnerPhase,
    _not_send_sync: PhantomData<Rc<()>>,
}

#[derive(Debug)]
pub(crate) struct ActionRestoreFailure {
    pub signal: libc::c_int,
    pub source: std::io::Error,
}

#[derive(Debug)]
pub(crate) struct SignalMaskFailure {
    pub operation: &'static str,
    pub code: libc::c_int,
}

#[derive(Debug, thiserror::Error)]
#[error("restoring native signal ownership failed")]
pub(crate) struct SignalRestoreError {
    pub actions: Vec<ActionRestoreFailure>,
    pub mask: Option<SignalMaskFailure>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum SignalError {
    #[error("signal-set operation `{operation}` failed for {signal}: {source}")]
    SetOperation { operation: &'static str, signal: libc::c_int, source: std::io::Error },
    #[error("signal-mask operation `{operation}` failed with code {code}")]
    Mask { operation: &'static str, code: libc::c_int },
    #[error("querying action for signal {signal} failed: {source}")]
    ActionQuery { signal: libc::c_int, source: std::io::Error },
    #[error("custom disposition for signal {signal} refuses native relay activation")]
    CustomDisposition { signal: libc::c_int },
    #[error("another native relay owns process signals")] OwnerBusy,
    #[error("native process signal ownership is poisoned")] PoisonedOwner,
    #[error("installing action for signal {signal} failed: {source}")]
    ActionInstall { signal: libc::c_int, source: std::io::Error },
    #[error("querying pending signals failed: {0}")] Pending(std::io::Error),
    #[error("raising selected signal {signal} failed: {source}")]
    Raise { signal: libc::c_int, source: std::io::Error },
    #[error("default delivery unexpectedly returned for signal {signal}")]
    DeliveryReturned { signal: libc::c_int },
    #[error(transparent)] Restore(#[from] SignalRestoreError),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum AcquireError {
    #[error("native signal acquisition failed and rolled back: {cause}")]
    RolledBack {
        #[source] cause: SignalError,
        permit: SignalActivationPermit,
    },
    #[error("native signal acquisition poisoned process ownership: {cause}; rollback: {rollback}")]
    Poisoned {
        #[source] cause: SignalError,
        rollback: SignalRestoreError,
    },
}

impl SignalOwner {
    pub(crate) fn acquire(permit: SignalActivationPermit) -> Result<Self, AcquireError>;
    pub(crate) fn install_active_mask(&mut self) -> Result<(), SignalError>;
    pub(crate) fn observe_active(&self) -> Result<(TerminationSet, bool), SignalError>;
    pub(crate) fn block_active_terms(&mut self) -> Result<(), SignalError>;
    pub(crate) fn final_termination_cutoff(
        &mut self,
        initial: TerminationSet,
    ) -> Result<TerminationCutoff, SignalError>;
    pub(crate) fn tstp_pending(&self) -> Result<bool, SignalError>;
    pub(crate) fn reveal_pending_tstp(&mut self) -> Result<StopReveal, SignalError>;
    pub(crate) fn reblock_after_continue(&mut self) -> Result<(), SignalError>;
    pub(crate) fn restore_actions_blocked(&mut self) -> Result<(), SignalRestoreError>;
    pub(crate) fn deliver_selected_default(
        &mut self,
        cutoff: TerminationCutoff,
    ) -> Result<std::convert::Infallible, SignalError>;
    pub(crate) fn restore_exact(self) -> Result<SignalActivationPermit, SignalRestoreError>;
}
```

`AcquireError::RolledBack { cause, permit }` is mandatory for policy/owner refusal and every failure with complete reverse rollback; the transaction passes the permit to `ActiveClientThreads::finish`. `AcquireError::Poisoned { cause, rollback }` is reserved for incomplete action/mask rollback: no permit escapes, global/lifecycle ownership is poisoned, uncertain signals stay blocked, and reacquisition refuses. `restore_exact(self) -> Result<SignalActivationPermit, SignalRestoreError>` remains the only successful owner-to-lifecycle recovery. Tests inject every slot and distinguish the two variants.

`observe_active` atomically swaps handler bits to zero, calls `sigpending`, unions pending HUP/INT/TERM into the returned `TerminationSet`, and separately reports eligible pending TSTP. `final_termination_cutoff` is the single typed cutoff operation: it requires `phase == Blocked`, atomically drains bits, unions pending active terms with `initial`, changes phase to `Cutoff` only when the captured set is nonempty (otherwise it remains `Blocked`), and returns the opaque `TerminationCutoff`. Default delivery accepts only a nonempty selected member obtained from that token. `reblock_after_continue` installs `old_mask union eligible TSTP union active_term_set`, changes phase back to `Blocked`, then the caller invokes `final_termination_cutoff(TerminationSet::default())` before any raw re-entry.

- [ ] **Step 1: Write a behavior RED through the existing session seam.**

In the bounded isolated unit child, install a custom `SIGINT` action, snapshot all four configured actions and current mask member-by-member, open a current `RawPaneSession`, and assert activation refuses before keyboard reads, raw mode, or either OFD flag changes. The existing guard compiles this test and currently overwrites the custom action, so this assertion must fail:

```rust
let result = open_current_signal_owning_session(fixture);
assert!(result.unwrap_err().contains("custom SIGINT disposition"));
assert_eq!(keyboard_reads.load(Ordering::SeqCst), 0);
assert_signal_actions_eq(snapshot_actions(), before_actions);
assert_mask_members_eq(snapshot_mask(), before_mask);
assert_terminal_baseline(&terminal_probe, &before_terminal);
```

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests::custom_disposition_refuses_before_terminal_or_keyboard_mutation --lib -- --exact --nocapture
```

Expected RED: `unwrap_err` receives `Ok` (or the custom-disposition assertion fails). The child must exit within the existing five-second outer bound.

- [ ] **Step 2: Add checked wrappers using the direct `libc` dependency from Task 1 F1.**

Gate `native_signal` with the exact `lib.rs:74-86` expression used for `native_relay`. Use `libc::sigset_t`, `libc::sigaction`, `libc::sigemptyset`, `libc::sigaddset`, `libc::sigismember`, `libc::pthread_sigmask`, `libc::sigpending`, and `libc::raise` only. `pthread_sigmask` errors come from its returned integer; the other `-1` calls use `last_os_error`.

Implement the fixed `SignalError`, `ActionRestoreFailure`, `SignalMaskFailure`, and `SignalRestoreError` definitions above. `SignalRestoreError.actions` stays in reverse installation order and `mask` is rendered last.

- [ ] **Step 3: Implement one blocked acquisition transaction.**

Inside `acquire`, consume the permit; build `{INT,TERM,HUP,TSTP}`; block it and retain exact `old_mask`; query all actions; reject a handler that is neither `SIG_DFL` nor `SIG_IGN`; derive active terms and TSTP eligibility from prior mask membership; transition `OWNER_STATE` from `FREE` to `OWNED` with compare-exchange; zero one lock-free `AtomicU32`; and install the one atomic-OR handler only for active terms. An observed `OWNED` returns `OwnerBusy`; `POISONED` returns `PoisonedOwner`. Keep configured signals blocked until `install_active_mask` after terminal/worker activation.

`SignalOwner` has exactly the fields in the fixed definition above. `phase` must follow `Acquiring -> Blocked -> Active -> Cutoff -> ActionsRestored -> Released`, with `Poisoned` reachable on incomplete rollback/restoration. The existing `target_has_atomic = "32"` compile gate is the portability proof for the handler atomic; do not call an unavailable runtime `is_lock_free` API. `SignalOwner` is statically `!Send + !Sync`.

On any acquisition failure, restore installed actions in reverse order, release publication only after every restore succeeds, and restore exact old mask. A partial rollback leaves owner publication armed and poisoned.

- [ ] **Step 4: Implement exact restoration and same-thread Drop retry.**

`restore_actions_blocked` attempts every unrestored action in reverse install order and records each failure. `restore_exact` first blocks owned signals, restores actions, then and only then clears bits/publication and releases ownership, then installs `old_mask`. If action restoration is incomplete it does not expose a mask or release ownership. `Drop` retries the same sequence; on a second failure it leaves uncertain signals blocked and the global owner poisoned.

- [ ] **Step 5: Add complete policy/transaction tests and run GREEN.**

Add isolated cases for each configured signal under default/unblocked, default/old-blocked, explicit ignore, and custom action; multi-term priority; active/delivery/reveal/old masks member-by-member; install failure at each active action; restore failure at each reverse slot; owner contention; Drop retry; and no action mutation for WINCH/TSTP/CONT. Compare relevant handler/flags/mask fields, never raw `sigaction` bytes.

```rust
static_assertions::assert_not_impl_any!(SignalOwner: Send, Sync);
assert_eq!(TerminationSet::from([Hangup, Interrupt, Terminate]).selected(), Some(Terminate));
```

Run:

```bash
cargo test -p marion-supervisor --locked native_signal::tests --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_relay::tests --lib -- --test-threads=1
cargo check -p marion-supervisor --locked --lib
```

Expected: GREEN. An independent review must enumerate every unsafe call and verify its result convention, publication ordering, and failure rollback.

- [ ] **Step 6: Record and commit ownership.**

Append exactly: `Default-only native signal acquisition now uses direct libc under one blocked transaction, with atomic-only termination handlers, exact reverse restoration, and fail-closed poison; no production activation exists.`

```bash
git add crates/marion-supervisor/src/lib.rs crates/marion-supervisor/src/native_signal.rs crates/marion-supervisor/src/native_relay.rs MILESTONES.md
git commit -m "feat: make native signal ownership transactional"
```

### Task 5: Split attach-ready from activation and prove the barrier

**Files:**
- Modify `crates/marion-supervisor/src/native_relay.rs` at `run`, `relay_claimed`, `RawPaneSession`, and `open_with_io`
- Modify `crates/marion-supervisor/src/native_tty.rs` call sites
- Modify `MILESTONES.md`

**Interfaces:**
- Produces typestates `RawPaneSession<W, Attached>` and `RawPaneSession<W, Active>`; the active state owns every resource needed for ordered cleanup.
- `open_attached(stream, id, output, geometry) -> Result<RawPaneSession<W, Attached>, RelayFailure>` sends attach/initial Resize/Ready only and retains the sole live socket plus output sink.
- `activate(self, terminal, input, client_threads) -> Result<RawPaneSession<W, Active>, RelayFailure>` consumes the passive terminal, input reader, and `ActiveClientThreads`; it takes the signal permit, acquires signals, activates terminal, starts keyboard through the active lifecycle under the blocked set, installs the active coordinator mask, and forces geometry reconciliation.
- Only `RawPaneSession<W, Active>` implements `pump`.

- [ ] **Step 1: Write a compiling Ready-barrier RED against current `open_with_io`.**

Use the existing UnixStream pair and `complete_attach`. The input is a `BarrierInput` whose first `read` increments `keyboard_reads` and blocks on a bounded channel. After the server acknowledges Ready and before releasing that channel, assert:

```rust
assert_eq!(keyboard_reads.load(Ordering::SeqCst), 0, "keyboard started at Ready");
assert_termios_eq(observed_termios(), baseline_termios);
assert_eq!(observed_input_flags(), baseline_input_flags);
assert_eq!(observed_output_flags(), baseline_output_flags);
```

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests::attach_ready_precedes_signal_terminal_and_keyboard_activation --lib -- --exact
```

Expected RED: `keyboard_reads` is one, because current `open_with_io` starts the keyboard before returning. The test reaches the assertion without a timeout.

- [ ] **Step 2a (mandatory-order step 3): Land `Attached/open_attached` only.**

Implement the Attached typestate and Ready-at-baseline behavior without lifecycle, signals, terminal activation, or keyboard. Rerun the exact Ready barrier test and require one GREEN. Commit `refactor: separate native relay attach readiness` with `native_relay.rs`, its test, and `MILESTONES.md` only. Do not continue this dossier until mandatory-order steps 4-6 are committed.

- [ ] **Prerequisite (mandatory-order step 6): Land pollable keyboard cancellation independently.**

Write `stuck_keyboard_cannot_block_cleanup_or_allow_early_restore` first against the current blocking reader: the scripted input never completes, cancel is requested, an absolute deadline elapses, and the assertion requires `Pending` plus zero terminal/action restore markers. Current join blocks or restores early, producing the qualified RED. Run exactly one test with `cargo test -p marion-supervisor --locked --lib native_relay::tests::stuck_keyboard_cannot_block_cleanup_or_allow_early_restore -- --exact --nocapture`. Implement nonblocking duplicated input, UnixStream wake pair, done channel, poll(input,wake)/poll(writer,wake), `request_cancel`, and `poll_join_until`; no blocking read/write_all/sleep/join. GREEN first returns Pending without restoration, then after wake/completion joins and permits restoration. Commit `feat: bound native keyboard cancellation` with tests and milestone.

- [ ] **Step 2b (mandatory-order step 7): Introduce the exact Active typestate and activation order.**

```rust
struct Attached;

struct Active {
    terminal: crate::native_tty::NativeRelayTerminal,
    signals: SignalOwner,
    client_threads: ActiveClientThreads,
    keyboard: Option<KeyboardWorker>,
    lifecycle: ActiveLifecycle,
}

struct StopQuiesced {
    terminal: crate::native_tty::NativeRelayTerminal,
    signals: SignalOwner,
    client_threads: ActiveClientThreads,
    socket_healthy: bool,
}

struct TerminationReady { cutoff: TerminationCutoff }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveLifecycle { Forwarding, Quiescing, Passive, Restored, Poisoned }

struct KeyboardWorker {
    cancel_write: UnixStream,
    done_read: std::sync::mpsc::Receiver<KeyboardResult>,
    failure: Arc<Mutex<Option<String>>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl KeyboardWorker {
    fn spawn<R: Read + Send + 'static>(
        client_threads: &ActiveClientThreads,
        input: R,
        writer: Arc<Mutex<UnixStream>>,
        id: AgentId,
    ) -> Result<Self, ClientThreadSpawnError>;
    fn request_cancel(&mut self) -> Result<(), CleanupError>;
    fn poll_join_until(&mut self, deadline: Instant)
        -> Result<KeyboardJoinProgress, CleanupError>;
}

enum KeyboardJoinProgress { Joined, Pending }

struct RawPaneSession<W: Write, State> {
    stream: UnixStream,
    writer: Option<Arc<Mutex<UnixStream>>>,
    inbound: Vec<u8>,
    id: AgentId,
    output: W,
    output_buffer: BoundedOutput,
    next_seq: u64,
    cut: u64,
    input_fd: Option<RawFd>,
    last_geometry: Option<(u16, u16)>,
    forced_geometry: bool,
    forwarding: bool,
    state: State,
}

impl<W: Write> RawPaneSession<W, Attached> {
    fn open_attached(
        stream: UnixStream,
        id: AgentId,
        output: W,
        geometry: (u16, u16),
    ) -> Result<Self, RelayFailure>;

    fn activate<R: Read + Send + 'static>(
        self,
        terminal: crate::native_tty::NativeRelayTerminal,
        input: R,
        client_threads: ActiveClientThreads,
    ) -> Result<RawPaneSession<W, Active>, RelayFailure>;
}

impl<W: Write> RawPaneSession<W, Active> {
    fn pump(&mut self) -> Result<(), RelayFailure>;
    fn quiesce_for_stop(
        self,
        deadline: Instant,
    ) -> Result<StopQuiesceOutcome<W>, RelayFailure>;
    fn terminate(
        self,
        initial: TerminationSet,
        deadline: Instant,
    ) -> Result<std::convert::Infallible, RelayFailure>;
}

enum StopQuiesceOutcome<W: Write> {
    Resume(RawPaneSession<W, StopQuiesced>),
    Terminate { session: RawPaneSession<W, TerminationReady>, cutoff: TerminationCutoff },
}

enum ResumeOutcome<W: Write> {
    Active(RawPaneSession<W, Active>),
    Terminate { session: RawPaneSession<W, TerminationReady>, cutoff: TerminationCutoff },
    Detached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransitionReason { Termination(TerminationSet), Stop }
```

`open_attached` is implemented and committed before lifecycle integration: it reaches Ready at terminal baseline and has no `pump`. Later activation consumes Attached, lifecycle, signal permit, passive terminal, and keyboard. `KeyboardWorker::spawn` duplicates terminal input, sets that duplicate nonblocking, creates a UnixStream cancel pair plus done channel, and polls input/cancel and writer/cancel with absolute bounds. It uses no blocking `Read`, `write_all`, sleep, or unbounded join. `request_cancel` writes the wake byte. `poll_join_until` joins only after done readiness; `Pending` retains the complete worker/session. Terminal restoration, action restoration, signal reveal, or default delivery is forbidden while join is pending. A causal stuck-worker test withholds completion, proves no restore/reveal marker, then releases wake/progress and proves bounded join.

Stop and termination never share a consuming cleanup path. `quiesce_for_stop(self)` consumes Active but returns a socket/terminal/signals/lifecycle/output-retaining StopQuiesced session or a TerminationReady session plus cutoff. Resume returns Active, Terminate, or Detached. `terminate(self, ...)` alone consumes and closes relay ownership. This prevents stop cleanup from dropping the resumable socket or lifecycle state.

On healthy resume, recreate `writer` with `stream.try_clone`, duplicate `state.terminal.stdin()` into a new `OwnedFdReader`, call `KeyboardWorker::spawn` while owned terms are blocked, then install the active mask. If fd duplication, writer clone, or keyboard spawn fails, return to consuming cleanup without raw re-entry. The non-generic worker owns its reader inside the join handle and is replaced after each resume; no joined reader is reused.

- [ ] **Step 3: Add one-shot and rollback assertions.**

Assert a second activation is impossible by type/ownership, wrong-thread permit construction refuses before `SignalOwner`, and injected signal/terminal/keyboard/mask failures leave keyboard count zero, terminal baseline exact, socket closed, and actions/mask exact. Keep a barrier immediately after Ready; do not replace it with elapsed-time inference.

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_tty::tests --lib
cargo test -p marion-supervisor --locked native_bootstrap::tests --lib
```

Expected: GREEN; invalid UTF-8 pane and keyboard byte fidelity remain unchanged.

- [ ] **Step 4: Record and commit attach-first activation.**

Append exactly: `Native relay attach now reaches Ready at the retained terminal baseline, then consumes the same-thread permit before signal, dual-OFD/raw, keyboard, mask, and forced-geometry activation; dispatch remains dark.`

```bash
git add crates/marion-supervisor/src/native_relay.rs crates/marion-supervisor/src/native_tty.rs MILESTONES.md
git commit -m "refactor: activate native relay after attach ready"
```

### Task 6: Bound decoded output, socket intake, and terminal work

**Files:**
- Modify `crates/marion-supervisor/src/native_relay.rs` at `RawPaneSession::next_frame` and `pump`
- Modify `MILESTONES.md`

**Interfaces:**
- Produces the locked `BoundedOutput`, constants, outcomes, errors, and `WaitWritable` APIs above.
- One active tick accepts at most 128 KiB of socket bytes, performs at most eight terminal writes, and offers at most 64 KiB total to terminal writes.
- Produces `RawPaneSession<W, Active>::pump_tick(&mut self, now: Instant) -> Result<PumpTick, RelayFailure>`; `pump` is a loop over this method with the existing 50 ms socket bound.

- [ ] **Step 1: Write a behavior RED through the current pane loop.**

Use a writer scripted as `Ok(2), WouldBlock, Ok(4)` and send one six-byte Output frame followed by End. Call one explicit pump tick twice. Assert the first tick returns success with pending suffix `cdef`, and the second writes exactly `abcdef`. Current `write_all` returns a primary error on `WouldBlock`, so the first assertion fails.

```rust
assert_eq!(session.pump_tick(now).unwrap(), PumpTick::Active);
assert_eq!(writer.bytes(), b"ab");
assert_eq!(session.pending_output_for_test(), b"cdef");
assert_eq!(session.pump_tick(now + Duration::from_millis(50)).unwrap(), PumpTick::End);
assert_eq!(writer.bytes(), b"abcdef");
```

Before recording RED, add a compiling test-only `pump_tick_current` adapter that executes the existing loop body once and maps its result to the already-defined `PumpTick`; the test calls that adapter until Step 2 replaces it with the production `pump_tick`. This scaffolding returns the current write error rather than inventing bounded behavior.

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests::would_block_preserves_the_exact_terminal_suffix --lib -- --exact
```

Expected RED: unwrapping the result of `pump_tick(now)` receives the existing terminal write error. A missing method after the test edit is not accepted; compile it before recording RED.

- [ ] **Step 2: Implement the exact bounded buffer contract.**

Use exactly `Option<PendingOutput { bytes: OpaquePaneBytesV1, offset, first_pending_at }>` and move one decoded frame into it. While present, do not parse/decode another Output frame. `flush_tick` consumes the shared `TickBudget`, counts `Interrupted` as an attempt, retains offset on retry, errors on zero, updates progress, and enforces eight attempts/64 KiB offered. Socket intake uses the same tick's 128 KiB allowance. No deque or deferred frame exists; no output allocation can coexist with a second accepted frame.

- [ ] **Step 3: Cover every numeric boundary.**

Add tests for capacity minus one/exact/plus one, refusal to decode a second frame until drain, 128 KiB intake edge, 8 attempts, 64 KiB offered, `Interrupted`, `WouldBlock`, zero write, one-second no-progress edge, 250 ms passive deadline, readiness failure, and exact suffix fidelity. Use an injected `Instant`; no wall-clock waits.

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests::bounded_output --lib
cargo test -p marion-supervisor --locked native_relay::tests::would_block_preserves_the_exact_terminal_suffix --lib -- --exact
cargo test -p marion-supervisor --locked raw_pane_v1 --lib
```

Expected: GREEN with no unbounded `write_all` to terminal output and no aggregate buffer above one MiB.

- [ ] **Step 4: Record and commit bounded output.**

Append exactly: `Native pane output now has a one-frame capacity, 128 KiB intake ticks, eight/64 KiB write ticks, one-second stall detection, and 250 ms passive cleanup while preserving exact unwritten bytes; production remains dark.`

```bash
git add crates/marion-supervisor/src/native_relay.rs MILESTONES.md
git commit -m "feat: bound native relay output work"
```

### Task 7: Replace resize signals with periodic geometry reconciliation

**Files:**
- Modify `crates/marion-supervisor/src/native_relay.rs` at signal globals, `pump`, and `forward_resize`
- Modify `MILESTONES.md`

**Interfaces:**
- Produces `reconcile_geometry(&mut self, force: bool) -> Result<(), RelayPrimaryError>`.
- Reads geometry every existing 50 ms wake, sends on change or force, and updates `last_geometry` only after the resize frame is written successfully.

- [ ] **Step 1: Write a no-SIGWINCH behavior RED.**

After Ready, change the PTY master from `80x24` to `132x47`, send no signal, release one bounded socket poll tick, and assert the server receives `NodeResize { cols: 132, rows: 47 }`. Synchronize with channels around the size mutation and socket read; use no sleep.

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests::geometry_tick_forwards_change_without_sigwinch --lib -- --exact
```

Expected RED: the bounded server receive expires without a resize because current code requires `RESIZED`. The harness must identify that missing frame, not hang.

- [ ] **Step 2: Delete resize ownership and add unconditional reconciliation.**

Delete `RESIZED`, `SIGWINCH`, the resize handler, and every WINCH action test. Each active tick calls `reconcile_geometry(false)` before socket intake. Activation and successful resume call `reconcile_geometry(true)`. A geometry read failure is ignored only when the existing terminal API reports no valid size; a frame write failure remains typed relay failure.

- [ ] **Step 3: Verify changed, unchanged, forced, and fast-change cases.**

Assert unchanged size emits nothing, force emits once, a failed send does not update the remembered size, and rapid `80x24 -> 132x47 -> 100x40` converges to the observed current size without entering cleanup.

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests::geometry --lib
cargo test -p marion-supervisor --locked native_relay::tests --lib -- --test-threads=1
rg -n "SIGWINCH|RESIZED|on_relay_signal" crates/marion-supervisor/src/native_relay.rs crates/marion-supervisor/src/native_signal.rs
```

Expected: tests GREEN and `rg` returns no WINCH ownership/handler match; a test name may mention the historical absence only if it asserts no handler.

- [ ] **Step 4: Record and commit geometry polling.**

Append exactly: `Native geometry now reconciles on each bounded 50 ms coordinator tick and is forced after activation/resume; Marion owns no WINCH action and fast resize never triggers teardown.`

```bash
git add crates/marion-supervisor/src/native_relay.rs MILESTONES.md
git commit -m "feat: reconcile native geometry on relay ticks"
```

### Task 8: Implement typed cleanup and selected default termination

**Files:**
- Modify `crates/marion-supervisor/src/native_relay.rs` at `finish_terminal_relay`, `pump`, and `Drop`
- Modify `crates/marion-supervisor/src/native_signal.rs` at cutoff/restoration/delivery methods
- Modify `MILESTONES.md`

**Interfaces:**
- Produces the locked `RelayFailure`, `CleanupFailures`, `CleanupFailure`, `CleanupStage`, and `CleanupError` types above.
- Produces `RelayPrimaryError::{Protocol(String), Socket(std::io::Error), Keyboard(String), Output(OutputError), Signal(SignalError)}`.
- Termination returns only through natural default signal death; a returned delivery-mask call is `DeliveryReturned` and poisons/keeps passive.

- [ ] **Step 1: Write a qualified production-path sacrificial SIGINT RED.**

Use the bounded four-role fixture so Probe enters through the real facade/bootstrap/claim/Ready seam and executes the actual `RawPaneSession<W, Active>::pump`. After Probe reports `Active`, SessionSupervisor sends SIGINT to its directly owned Probe PID. SessionSupervisor expects natural `WIFSIGNALED && WTERMSIG == SIGINT` and reports it through Watchdog; Outer only asserts the report. The control transcript must place `SocketShutdown`, `KeyboardJoined`, `TerminalRestored`, and `ActionsRestored` before process death.

Run:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e production_sigint_default_arrives_after_ordered_cleanup -- --exact --nocapture --test-threads=1
```

Expected qualified RED: compilation succeeds, exactly one test runs, Probe reached `Active`, and the assertion reports that the current pump did not naturally terminate by SIGINT before the deadline. Bootstrap/topology failure, timeout before Active, or zero selected tests is invalid evidence. After Steps 2-3, rerun this unchanged exact command and require `test result: ok. 1 passed; 0 failed; ...` before adding other identities.

- [ ] **Step 2: Implement stable aggregation and the transition cutoff.**

Each active tick calls `SignalOwner::observe_active`, which combines handler bits with pending HUP/INT/TERM and separately reports pending eligible TSTP. At a term candidate: set `forwarding = false`; block active terms; cancel keyboard; call `shutdown(Both)`; join keyboard; drop every cloned/socket writer handle; passive-flush accepted output; restore terminal; call the single `final_termination_cutoff(initial)` operation; select `TERM > INT > HUP` from its token; restore all actions blocked. Attempt every cleanup stage even after an earlier failure and append failures in enum order.

Do not signal the supervisor, node, PTY host, or process group. Socket shutdown requests lease release but does not claim it was observed.

- [ ] **Step 3: Implement selected default exposure exactly.**

After every action restore succeeds, `deliver_selected_default(cutoff)` obtains the selected member only from the cutoff token, queries whether it is pending, and calls `raise(selected.signo())` if absent while blocked. It installs `delivery_mask = old_mask union (owned_set minus selected)`. If that call returns, immediately reblock owned signals, keep terminal passive/socket closed, retry exact restoration, leave owner poisoned if incomplete, and append `DefaultDelivery` failure. Never replay unselected signals.

- [ ] **Step 4: Prove failure order and all three identities.**

Add unit reducers that inject primary protocol failure plus failures at every cleanup stage and assert the exact stage vector. Add bounded child cases for HUP/INT/TERM, handler-consumed selected (requires raise), already-pending selected (no duplicate raise), multiple distinct signals (priority only), same-number coalescing, partial action restore (no raise/mask/release), and returned delivery mask.

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests::selected_ --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_relay::tests::cleanup_ --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_signal::tests --lib -- --test-threads=1
```

Expected: GREEN; exact wait status matches each selected signal and failure text begins with primary then stable cleanup order.

- [ ] **Step 5: Record and commit termination.**

Append exactly: `Owned HUP/INT/TERM now cut forwarding, restore socket/keyboard/output/terminal/actions in stable typed order, and expose exactly one restored default by TERM-INT-HUP priority; the supervisor node is never signaled.`

```bash
git add crates/marion-supervisor/src/native_signal.rs crates/marion-supervisor/src/native_relay.rs crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "feat: deliver native termination after ordered cleanup"
```

### Task 9: Reveal the original pending TSTP and resume safely

**Files:**
- Modify `crates/marion-supervisor/src/native_signal.rs` at TSTP pending/reveal methods
- Modify `crates/marion-supervisor/src/native_relay.rs` at active/stop/resume transitions
- Modify `crates/marion-supervisor/src/native_relay/tests.rs` at the private production-dark OS/PTY cases
- Modify `MILESTONES.md`

**Interfaces:**
- Uses `StopReveal::{Cancelled, Resumed}` defined in Task 4.
- `RawPaneSession<Active>::quiesce_for_stop(self)` returns `StopQuiesceOutcome::{Resume(RawPaneSession<StopQuiesced>), Terminate { session: RawPaneSession<TerminationReady>, cutoff }}` and retains socket/terminal/signals/lifecycle/output in the resume state.
- `RawPaneSession<StopQuiesced>::resume_after_stop(self)` returns `ResumeOutcome::{Active, Terminate, Detached}` after reblock, late-term drain, health, terminal, keyboard, mask, and forced-geometry checks.
- Default termination uses the separate consuming `terminate(self, cutoff)` path; stop never calls generic consuming cleanup.

- [ ] **Step 1: Write a real stopped-state RED.**

Run Probe as the non-orphaned foreground process group on the controlling PTY. After `Active`, SessionSupervisor injects `SIGTSTP` to the verified foreground Probe group with `kill(-probe_pgid, SIGTSTP)`; call this foreground-group injection, not terminal-driver `^Z`, because active raw mode has `ISIG` disabled. SessionSupervisor alone calls bounded `waitpid(probe_pid, WUNTRACED | WCONTINUED | WNOHANG)`, requires `WIFSTOPPED && WSTOPSIG == SIGTSTP`, sends SIGCONT, requires `WIFCONTINUED`, and reports both states through Watchdog. Outer never waits Probe. Current handler consumes TSTP and never stops, so the stopped-state assertion fails at its deadline.

Run:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e production_dark_signal_e2e_default_tstp_stops_and_external_cont_resumes -- --exact --nocapture --test-threads=1
```

Expected RED: topology is valid and ACTIVE was observed, but no `WIFSTOPPED` state arrives. Linux PTY `EIO` is normalized only after the wait-state observation.

- [ ] **Step 2: Implement the bounded dominance/reveal protocol.**

On pending eligible TSTP, consume Active into `quiesce_for_stop`; block terms, close forwarding, request keyboard cancellation, and poll bounded join. Pending retains the full state and forbids flush/restore/reveal. Once joined, passive-flush and restore terminal/OFDs while retaining socket/signals/lifecycle/output. Final term drain either returns TerminationReady or rechecks TSTP. Cancellation returns the retained StopQuiesced state; pending TSTP exposes the original default via selective mask. Never call `raise(SIGTSTP)`, `killpg`, or install TSTP/CONT handlers.

After the mask call resumes, call `reblock_after_continue`, then `final_termination_cutoff(TerminationSet::default())` before any terminal mutation, and terminate if its token contains a member. If absent, test socket health. Healthy: reactivate terminal, recreate writer, duplicate terminal input, spawn keyboard with terms blocked, install active mask, force geometry, reopen forwarding. Unhealthy: close/detach with terminal passive and restore signals exactly.

- [ ] **Step 3: Cover cancellation, peer delivery, late terms, and failures.**

Add cases for TSTP canceled by CONT before reveal; actual stop/resume; a foreground peer receiving only the original group signal; termination before final cutoff winning; termination while stopped handled before raw re-entry; reblock failure leaving zero raw reentries; healthy resume; expired/backpressured socket detach; old-blocked and ignored TSTP untouched; custom TSTP pre-mutation refusal. Assert no standalone CONT receipt and make no long-stop lease guarantee.

Run:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e production_dark_signal_e2e_tstp_matrix -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked native_relay::tests::stop_ --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_signal::tests::tstp_ --lib -- --test-threads=1
```

Expected: GREEN; every stopped child is continued or killed by its direct owner before reap.

- [ ] **Step 4: Record and commit job control.**

Append exactly: `Eligible default TSTP now remains the original pending group signal, is revealed only after passive cleanup, and resumes through a bounded late-termination check without TSTP/CONT handlers or synthetic group delivery.`

```bash
git add crates/marion-supervisor/src/native_signal.rs crates/marion-supervisor/src/native_relay.rs crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "feat: preserve native stop and resume semantics"
```

### Task 10: Prove production-relay socket, node survival, and reconnect outcomes

**Files:**
- Modify `crates/marion-supervisor/src/native_relay/tests.rs` private production-dark OS/PTY assertions only
- Modify `MILESTONES.md`

**Interfaces:**
- Calls `dispatch_native_facade_or_legacy` in a current-unit-test Probe and invokes the exact crate-private `native_relay::run(handoff)` from that function's `authorized_native` closure; it does not construct private handoff fields or create a public runtime switch.
- Reuses real bootstrap/claim/attach socket and supervisor-owned node/PTY fixtures from `native_bootstrap::tests` and pane-v1 peer helpers from `native_relay::tests`.
- This is an evidence-only integration task. It may add scenarios, barriers, reports, and assertions under the private test module, but it must not change any non-test production body, signature, gate, error, constant, or visibility. A failure exposes a defect in Tasks 2-9 and is fixed there with a fresh qualified RED/commit before this task resumes.

- [ ] **Step 1: Add an evidence-only production-path reconnect proof.**

Probe enters through `dispatch_native_facade_or_legacy` with a real test registry/bootstrap connection, reaches bootstrap/claim/attach Ready, then receives default SIGINT from its SessionSupervisor parent. SessionSupervisor observes client signal death; the test-owned supervisor fixture separately waits for registry lease release, reconnects a second real client, and asserts the same node/PTY remains live. This composes behavior already made GREEN in Tasks 2-9 and adds no new production behavior.

Run:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e production_sigint_leaves_node_alive_and_reconnectable -- --exact --nocapture --test-threads=1
```

Expected evidence GREEN: compilation succeeds, exactly one test runs and passes, `Active`/Ready precedes natural SIGINT death, lease release is observed, and a second client reaches the same live node/PTY. Any failure sends work back to the owning earlier task for a fresh exact RED; do not patch production in Task 10.

- [ ] **Step 2: Complete the evidence-only production-path matrix without enabling CLI dispatch.**

Add private production-run cases for: signal during bootstrap and attach retaining original behavior; Ready at baseline; custom refusal; ignored/blocked members; HUP/INT/TERM identity; blocked terminal output and passive deadline; geometry without WINCH; canceled and actual stop; late termination; healthy resume; backpressure expiry and detach; lease observation; node/PTY survival; ordinary reconnect; no leaked client descriptors. Use real facade handoff, bootstrap claim, pane-v1 Ready, terminal witness, and supervisor registry. Test-only barriers may observe phases but must not replace any production call.

Sacrificial production-dark E2E runs inside the private feature module selected only by the dedicated argv helper; the external integration test observes records but imports no private API. Pure reducers remain in `native_relay::tests`. Do not expose `native_relay::run`, add a production activation switch, or alter the disabled closure in `src/bin/marion.rs`.

- [ ] **Step 3: Run focused production-path evidence repeatedly.**

```bash
cargo test -p marion-supervisor --locked native_relay::tests::production_ --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_bootstrap::tests --lib -- --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e production_dark_signal_e2e -- --exact --nocapture --test-threads=1
```

Expected: GREEN. Each failure report includes PID/SID/PGID/foreground PGID, terminal baseline/final state, socket health, lease observation, and reap state.

- [ ] **Step 4: Record and commit production-path evidence.**

Append exactly: `Private production-entry tests now prove signal cleanup, lease observation, node/PTY survival, and reconnect through real bootstrap/claim/Ready seams; the shipped marion closure still refuses native relay activation and M3 remains [partial].`

```bash
git add crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: prove native signal reconnect outcomes"
```

### Task 11: Add four native runtime CI jobs and lock the dark-state gates

**Files:**
- Create `.github/workflows/native-signals.yml`
- Modify `crates/marion-supervisor/src/native_relay/tests.rs` dark-dispatch source assertion
- Modify `MILESTONES.md`

**Interfaces:**
- Produces four native jobs: Ubuntu 24.04 x86_64, Ubuntu 24.04 ARM64, macOS 15 Intel, and macOS 15 ARM64.
- Does not claim QEMU, Rosetta, cross-compiled execution, or generic full-workspace runtime coverage that requires pinned provider binaries.

- [ ] **Step 1: Write a compiling dark-state RED without creating the workflow.**

Add a unit assertion that reads `src/bin/marion.rs` at runtime and requires the exact disabled closure text plus zero `native_relay::run` calls in that file. Read the workflow at runtime with `std::fs::read_to_string(workspace_root.join(".github/workflows/native-signals.yml"))`; convert `NotFound` into `String::new()` solely inside the test, and panic on every other I/O error. Assert the string contains all four exact runner/target pairs. Do not create the workflow, an empty file, or any production/config stub before RED.

Run:

```bash
cargo test -p marion-supervisor --locked native_relay::tests::production_dispatch_remains_dark_with_required_native_matrix --lib -- --exact
```

Expected qualified RED: compilation succeeds, exactly one test runs, the production-dark assertion passes, and the workflow-content assertion fails because the runtime read produced an empty string. Missing-file compilation failure, a source fixture, or zero selected tests is invalid evidence.

- [ ] **Step 2: Replace the empty fixture with this complete workflow.**

```yaml
name: native-signals

on:
  pull_request:
  push:
    branches: [main]

jobs:
  native-runtime:
    strategy:
      fail-fast: false
      matrix:
        include:
          - runner: ubuntu-24.04
            target: x86_64-unknown-linux-gnu
            quality: true
          - runner: ubuntu-24.04-arm
            target: aarch64-unknown-linux-gnu
            quality: false
          - runner: macos-15-intel
            target: x86_64-apple-darwin
            quality: false
          - runner: macos-15
            target: aarch64-apple-darwin
            quality: false
    runs-on: ${{ matrix.runner }}
    env:
      TARGET: ${{ matrix.target }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@1.94.0
        with:
          components: rustfmt, clippy
          targets: ${{ matrix.target }}
      - name: Assert native admitted host
        shell: bash
        run: |
          set -euo pipefail
          host="$(rustc -vV | sed -n 's/^host: //p')"
          test "$host" = "$TARGET"
          rustc --print cfg --target "$TARGET" | grep -qx 'target_has_atomic="32"'
      - name: Formatting
        if: matrix.quality
        run: cargo fmt --all -- --check
      - name: Strict Clippy
        if: matrix.quality
        run: cargo clippy --locked --workspace --all-targets --all-features --target "$TARGET" -- -D warnings
      - name: Compile every workspace target
        run: cargo test --locked --workspace --all-targets --target "$TARGET" --no-run
      - name: Build dedicated fixture
        run: cargo test -p marion-supervisor --locked --target "$TARGET" --features native-signal-fixture --test native-signal-e2e --no-run
      - name: Serialized native units
        shell: bash
        run: |
          set -euo pipefail
          cargo test -p marion-supervisor --locked --target "$TARGET" native_signal::tests --lib -- --test-threads=1
          cargo test -p marion-supervisor --locked --target "$TARGET" native_tty::tests --lib -- --test-threads=1
          cargo test -p marion-supervisor --locked --target "$TARGET" native_relay::tests --lib -- --test-threads=1
          cargo test -p marion-supervisor --locked --target "$TARGET" native_bootstrap::tests --lib -- --test-threads=1
      - name: Stress native signal E2E five times
        shell: bash
        run: |
          set -euo pipefail
          for attempt in 1 2 3 4 5; do
            cargo test -p marion-supervisor --locked --target "$TARGET" --features native-signal-fixture --test native-signal-e2e production_dark_signal_e2e -- --exact --nocapture --test-threads=1
          done
```

The four runner labels above are required exactly. If any label is unavailable, that job/evidence is absent and the supported-matrix gate fails. Any runner substitution is a separate reviewed change; this plan authorizes no fallback, QEMU, Rosetta, or self-hosted substitution.

- [ ] **Step 3: Run local strict gates and dark-source checks.**

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-targets --no-run
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e production_dark_signal_e2e -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked native_signal::tests --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_tty::tests --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_relay::tests --lib -- --test-threads=1
cargo test -p marion-supervisor --locked native_bootstrap::tests --lib -- --test-threads=1
cargo build -p marion-supervisor --locked --release --bins
```

Assert the normal release `target/release` contains no `marion-native-signal-fixture`; then build/run it only with the feature. Run the exact integration E2E five times. The self-contained workspace compile/unit/integration set above is the local quality gate. Real-provider `harness_matrix`/`pane_attach` runtime execution is a later explicitly provisioned gate with pinned provider binaries; until provisioned it is compiled but not claimed GREEN. CI must pass all four native targets before a supported-matrix claim.

- [ ] **Step 3b: Enforce Sentrux structural health at 9000.**

At the feature baseline call Sentrux `session_start` for the worktree. After implementation call `session_end`, then `scan`/`rescan` and `check_rules`. Archive the returned report. Acceptance requires numeric overall score `>= 9000`, no new cycle, no forbidden dependency edge, and no dimension regression hidden by the aggregate. A score below 9000 is a hard failure: fix through a new causal RED/green microcommit and rescan; never round, normalize, or claim an unavailable score. Add the report identifier and exact score to the milestone evidence-only sentence.

- [ ] **Step 4: Audit forbidden mechanisms and exact dirty scope.**

Run source searches for `sigwait`, `signalfd`, `kqueue`, TSTP/CONT/WINCH handler installation, `raise(SIGTSTP)`, `killpg`, thread enumeration, runtime relay environment gates, and timing sleeps in new signal tests. Expected: no forbidden production match. Verify `git diff --check`, inspect every unsafe block, and confirm `src/bin/marion.rs` still prints `native facade relay is not enabled in this build`.

- [ ] **Step 5: Record and commit the required native matrix without claiming unrun jobs.**

Append exactly: `Native signal readiness now requires four native macOS/Linux x86_64/aarch64 jobs with serialized five-run PTY stress; cross-target runtime evidence is not earned until all four jobs are actually green, shipped dispatch remains dark, and M3 remains [partial].`

```bash
git add .github/workflows/native-signals.yml crates/marion-supervisor/src/native_relay/tests.rs MILESTONES.md
git commit -m "ci: require four native signal runtimes"
```

Only after archived logs show all four exact jobs green may a separate evidence-only microcommit update the wording to “passed on four native runtimes”; that commit must link/identify the four run/job IDs and use `docs: record native signal runtime evidence`. Without those logs, leave the requirement wording unchanged and make no supported-runtime completion claim.

## Specification Coverage and Reviewer Gates

| v5 requirement | Task | Required causal evidence |
| --- | ---: | --- |
| Exact fixture framing and typed report binding | 1 F4a | literal tag-2/tag-3/tag-4 bytes, scenario-first lengths, typed booleans, exact admitted shapes |
| Allocation-free raw-child preparation | 1 F4b | null-terminated retained argv/env, exact mapping/close arrays, signed i32 big-endian errno |
| Bounded live exec/ownership proof | 1 F4c | exec EOF before typed records, public `run_bounded`, direct-parent reaps, exact RED/GREEN frame |
| Source-controlled sole coordinator; no OS enumeration | 2 | one mint before bootstrap, wrong-thread rejection, one-shot move, both types `!Send + !Sync` |
| Baseline through Ready; raw/worker only after permit | 3, 5 | dual-OFD PTY snapshot and post-Ready barrier |
| Direct libc, default-only policy, custom refusal | 4 | full policy table in bounded children, exact masks/actions |
| Atomic handler, exclusive owner, rollback/poison | 4 | install/restore failure matrix and Drop retry |
| Bounded memory/intake/write/passive deadlines | 6 | every numeric edge and suffix preservation |
| No resize handler; tick/forced geometry | 7 | geometry changes without WINCH and forced resume |
| Cutoff, stable cleanup, selected default identity | 8 | natural WIFSIGNALED HUP/INT/TERM after ordered markers |
| Original pending TSTP and external CONT | 9 | real WIFSTOPPED/WIFCONTINUED, cancellation, late term before raw |
| Node/PTY survival, lease observation, reconnect | 10 | real private production entry and second client |
| Four native targets and production-dark state | 11 | native host assertion, compile matrix, serialized five-run E2E, disabled shipped closure |

After every task, dispatch two fresh reviewers: first checks spec conformance and forbidden behavior, second checks code quality, test causality, bounded ownership, and diff scope. A task does not advance until both reviewers return clean and its focused commands are rerun at the resulting HEAD.

## Final Verification Record

- [ ] Confirm each behavioral RED compiled, reached its intended assertion, and was captured before production changes for that behavior.
- [ ] Confirm F4a/F4b/F4c are three frozen commits with exact subjects, milestone evidence, literal RED/GREEN bytes, reviewed dependency edges, and no F5 behavior before reviewed F4c.
- [ ] Confirm F4 uses only public `run_bounded`, one integration acceptance reducer, exact feature/atomic/OS/arch gates with unsupported-host compile failure, and no manual/copy containment path.
- [ ] Confirm every raw-fork source is above fd 7, argv/env pointer arrays are retained/null-terminated, child calls follow the locked order, and no forbidden post-fork Rust operation exists.
- [ ] Confirm every commit contains exactly one logical slice plus `MILESTONES.md`, with M3 still `[partial]`.
- [ ] Confirm all process owners reap their direct children and every real-stop path has an absolute watchdog.
- [ ] Confirm exact terminal and OFD restoration on success, primary failure, flush failure, action failure, reblock failure, detach, termination, and stop/resume.
- [ ] Confirm no production dispatcher reaches `native_relay::run` and no public/test feature enables it.
- [ ] Confirm four native CI jobs pass; absence of a native ARM runner blocks the matrix claim rather than becoming a skip.
- [ ] Run forbidden-term scan, `git diff --check`, file-scope audit, and a full plan-to-spec type/signature consistency pass.

Plan execution is subagent-driven task by task. Runtime enablement, user-facing claims, screenshots, and TUI video belong to the later explicit activation plan after these four-native-runtime gates are green.

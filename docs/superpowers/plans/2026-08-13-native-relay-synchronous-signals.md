# Native Relay Synchronous Signals Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the compiled-but-production-dark native relay preserve exact terminal, signal, socket, and reconnect semantics across default termination and job-control signals.

**Architecture:** A source-controlled, single-use lifecycle token proves that Marion has not created another client thread before activation; no operating-system thread enumeration is claimed. `native_signal` owns direct-`libc` policy and transactional process-global state, `native_tty` owns passive/raw/exact-restoration state, and `native_relay` owns attach/activate ordering, bounded output, geometry polling, and transition cleanup. Sacrificial processes contain every default action and real stop, while four native CI runners execute the admitted target matrix.

**Tech Stack:** Rust 1.94 / edition 2024, direct `libc` 0.2, optional exact `errno` 0.3.14 only
for the Linux feature fixture's post-fork errno read, `rustix`, Unix-domain sockets, controlling
PTYs, macOS/Linux on native `x86_64` and `aarch64`.

## Global Constraints

- Start at `f5d0dca` on `codex/native-relay-sync-signals`; do not import or use the dirty-main signal experiment as authority.
- Keep the existing gate exactly: `target_has_atomic = "32"` and macOS/Linux on `x86_64`/`aarch64`.
- Use direct `libc` types, constants, and functions for production signal ownership. Delete the
  handwritten signal ABI in `native_relay.rs`; do not add another ABI declaration or a portable
  signal abstraction. The sole exception is the exact optional `errno` 0.3.14 Linux fixture call
  locked below; macOS still calls `libc::__error()` directly.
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

## 2026-08-16 Runnable Pane Priority Correction (Authoritative)

This section supersedes the execution authority for F4g and F4h without deleting their historical
design record below. Freeze the implemented F4a-F4f private-fixture source and tests as foundation;
do not add their planned `PtyFdOps`, six-slot cleanup ledger, failure carrier, selector mutation
matrix, or exact-count gates. Downstream fixture phases that depend on F4g/F4h remain paused until
a separate plan explicitly reauthorizes them. Exhaustive cleanup fault injection is deferred.
The global `f5d0dca` worker-base pin above is historical and explicitly superseded for this slice:
its production/source parent is exactly `6cb3f89db081d2c315cb5d465b6cf5344b721815`, and behavioral
work starts only from the corrected docs HEAD recorded in the immutable review report for this
section. Verify both identities before editing; never reset or reconstruct from `f5d0dca`, which
would discard the frozen F4a-F4f foundation.

The combined minimum PTY cleanup is the production path that already runs for a user:
`PtyMaster` arms the master in `OwnedFd`, slave copies stay RAII-owned through `Stdio`, `PtyChild`
owns the spawned process before callbacks and kill/reaps idempotently, and `PtyHost` plus the normal
`launch_terminal` shutdown funnel kill/reap before joining the reader and retain End only after
kernel EOF. Do not build a parallel private-fixture ownership system unless the user-facing slice
below demonstrates a concrete defect in that path.

The next behavioral microcommit changes only
`crates/marion-supervisor/tests/pane_attach.rs` and `MILESTONES.md` when the unchanged production
path is already green. Before spawning any child in that test, assert that neither
`/usr/bin/codex` nor `/bin/codex` exists. Give the real run command exactly the complete,
command-local `PATH=<shim>:/usr/bin:/bin` so the detached supervisor inherits it; never mutate the
test process's global PATH.

Add one deterministic test named
`a_user_can_run_codex_in_a_pane_attach_and_reach_natural_exit`: put a PATH-local executable
`codex` shim ahead of system paths, answer `--version`, print a unique READY marker, wait for the
attached operator to type `exit\n`, print a unique DONE marker, and exit zero. A redirected
background timer must terminate the shim on a failed test without retaining the PTY slave. Drive
the real `marion run codex --pane` and real `marion attach <id>` binaries; assert the run returned
success and named the attach command, both markers crossed the real PTY, attach returned success
on pane End, and the registry reported `state == Exited(Ok)` with `reap_state == Live`. Natural
completion writes `Exited`, not the separate idle-node `ReapConfirmed`. Prove operating-system
reaping independently. Never call `Client::quit` or send a second `session/quit`: the real
`marion run --pane` already issued the user-facing DetachAll that waived idle grace, and another
quit would mask a regression in that path. After observing the terminal registry state, drop the
observer `Client` and exited `Operator`; then require the captured shim PID, every scratch-path
process survivor, the supervisor process, socket, and identity gone before `Leftovers::drop` can
sweep them. A unique repository and state root must ensure the detached supervisor inherits the
shim PATH.

Run the new test first against unchanged production. If it passes, this is an evidence-only test
slice and no source file changes. If it fails, preserve that exact E2E and make one later minimal
production fix only at the observed seam; do not edit the native-signal fixture to satisfy it.
The behavioral slice's automated gates are exactly:

```bash
cargo test -p marion-supervisor --locked --test pane_attach a_user_can_run_codex_in_a_pane_attach_and_reach_natural_exit -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --lib pty::tests::the_master_reaches_eof_once_the_child_exits -- --exact --nocapture
cargo clippy -p marion-supervisor --locked --test pane_attach -- -D warnings
cargo check -p marion-supervisor --locked --test pane_attach
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

After those gates, run a real terminal acceptance with the built `canned` provider, `marion`, and
installed pinned `codex`. Bind the canned provider to an ephemeral port, wait for its readiness
line, parse that exact base URL, and run Codex only inside a fresh scratch Git repository:

```bash
cargo build -p marion-provider --locked --bin marion-canned
cargo build -p marion-supervisor --locked --bin marion --bin marion-supervisor
(
set -eu
MARION_PANE_DEMO_DIR="$(mktemp -d "${TMPDIR:-/tmp}/marion-pane-demo.XXXXXX")"
mkdir "$MARION_PANE_DEMO_DIR/repo"
git -C "$MARION_PANE_DEMO_DIR/repo" init -q
git -C "$MARION_PANE_DEMO_DIR/repo" -c user.name='Marion Demo' -c user.email='demo@invalid' commit --allow-empty -qm base
MARION_CANNED_PORT=0 MARION_CANNED_REQLOG="$MARION_PANE_DEMO_DIR/requests.jsonl" target/debug/marion-canned >"$MARION_PANE_DEMO_DIR/provider.log" 2>&1 &
MARION_PANE_CANNED_PID=$!
trap 'kill "$MARION_PANE_CANNED_PID" 2>/dev/null || :; wait "$MARION_PANE_CANNED_PID" 2>/dev/null || :' EXIT
MARION_PANE_READY_TRIES=0
MARION_PANE_BASE_URL=
while [ "$MARION_PANE_READY_TRIES" -lt 100 ] && [ -z "$MARION_PANE_BASE_URL" ]; do
  MARION_PANE_BASE_URL="$(sed -n 's/.*(base_url \(http[^)]*\)) reqlog .*/\1/p' "$MARION_PANE_DEMO_DIR/provider.log")"
  [ -n "$MARION_PANE_BASE_URL" ] && break
  kill -0 "$MARION_PANE_CANNED_PID" || { sed -n '1,120p' "$MARION_PANE_DEMO_DIR/provider.log"; exit 1; }
  MARION_PANE_READY_TRIES=$((MARION_PANE_READY_TRIES + 1))
  sleep 0.05
done
test -n "$MARION_PANE_BASE_URL"
target/debug/marion run codex --pane --canned --base-url "$MARION_PANE_BASE_URL" --prompt "Print PANE-DEMO-READY, then wait." --repo "$MARION_PANE_DEMO_DIR/repo" --state-dir "$MARION_PANE_DEMO_DIR/state" --timeout 60 2>"$MARION_PANE_DEMO_DIR/run.log"
MARION_PANE_AGENT_ID="$(sed -n 's/.*`marion attach \([^`]*\)`.*/\1/p' "$MARION_PANE_DEMO_DIR/run.log")"
target/debug/marion attach "$MARION_PANE_AGENT_ID" --repo "$MARION_PANE_DEMO_DIR/repo" --state-dir "$MARION_PANE_DEMO_DIR/state"
grep -F 'PANE-DEMO-READY' "$MARION_PANE_DEMO_DIR/requests.jsonl"
)
```

After the marker appears, enter Codex's `/quit`. Require attach to restore the terminal and exit
zero before the node timeout, and require the unique marker in the canned request log. The closing
subshell then runs the EXIT trap and waits for the provider; pasting the complete block cannot
leave cleanup armed in the operator's parent shell. This is the real canned terminal demo, not a
substitute for the deterministic shim E2E.

This docs-only authority correction modifies only this plan and `MILESTONES.md` and uses commit
subject `docs: prioritize runnable pane vertical slice`. Native relay production dispatch remains
dark and M3 remains `[partial]`.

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
- Modify `crates/marion-supervisor/src/run.rs`: add the general public capped-capture sibling while
  preserving `run_bounded` behavior, callers, process-group setup, ancestry sweep, reaping, and
  drain deadlines.
- Modify `lib.rs` to expose exactly one feature-gated safe symbol, `#[doc(hidden)] pub fn __native_signal_fixture_main() -> !`, which immediately delegates to the private module. No fixture enum/type/helper or production relay capability is public.
- Create `crates/marion-supervisor/src/bin/marion-native-signal-fixture.rs`: a dedicated single-thread-at-entry helper whose `main` parses role/scenario before any thread or stdout activity and invokes only the fixture API.
- Create `crates/marion-supervisor/tests/native_signal_e2e.rs`: required-feature black-box E2E target `native-signal-e2e` using Cargo's `CARGO_BIN_EXE_marion-native-signal-fixture`; every helper-dependent test lives here. Private pure reducers remain in `src/native_relay/tests.rs`.
- Modify Cargo: non-default `native-signal-fixture = ["dep:errno"]`; exact optional
  `errno = { version = "=0.3.14", default-features = false, optional = true }`; helper `[[bin]]`
  with `required-features`, `test = false`, `bench = false`, `doc = false`; fixture `[[test]]` with
  the same required feature; locked `libc`; test-only `static_assertions`. Normal builds and
  `cargo build --release --bins` without the feature activate neither Marion's optional direct
  `dep:errno` edge nor its fixture errno helper/artifact; unrelated transitive errno use through
  `rustix` is outside that direct-edge claim.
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

1. Dedicated fixture F1-F8, with F3 split into F3a/F3b/F3c/F3d, F4 split into F4a-F4s, and F5 retaining its three required causal commits.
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

### Task 1: Build the dedicated single-thread signal fixture in eight phases and thirty-one causal implementation microcommits

**Files:**
- Modify `crates/marion-supervisor/Cargo.toml`
- Modify `Cargo.lock`
- Create `crates/marion-supervisor/src/native_signal_fixture.rs`
- Modify `crates/marion-supervisor/src/run.rs` for the general capped command-capture API; retain
  every existing `run_bounded` caller and lifecycle behavior
- Create `crates/marion-supervisor/src/bin/marion-native-signal-fixture.rs`
- Create `crates/marion-supervisor/tests/native_signal_e2e.rs`
- Create `crates/marion-supervisor/src/native_relay/tests.rs` by moving the existing inline unit tests without behavior change
- Modify `crates/marion-supervisor/src/lib.rs` with the feature/native-target-gated doc-hidden fixture module
- Modify `crates/marion-supervisor/src/native_relay.rs` only to point at its moved unit-test module
- Modify `MILESTONES.md` under the current M3 evidence block

**Interfaces:**
- F1 adds the locked direct `libc` dependency and empty `native-signal-fixture = []` outside
  `default`, but declares no absent target path. F4p alone adds the exact optional errno 0.3.14
  dependency and changes that feature to `["dep:errno"]` in the same commit as the first post-fork
  errno helper. F3a remains helper-free and adds no target or process source. F3b adds the
  required-feature helper `[[bin]]` and integration `[[test]]` declarations in the same working
  change that creates both source paths. Normal `cargo build/test` never compiles or launches the
  helper and never includes the optional errno dependency.
- Keeps `mod native_signal_fixture` private and exposes only `#[cfg(feature = "native-signal-fixture")] #[doc(hidden)] pub fn __native_signal_fixture_main() -> !`. That entry parses `std::env::args_os()` as `marion-native-signal-fixture protocol-v1 <watchdog|session-supervisor|probe> <scenario>` and delegates; every other arity/value exits 64 before output/thread creation. It exports no fixture type, production facade, relay `run`, token, or signal owner.
- The binary contains only the exact rustfmt-normalized three-line, one-statement, no-logic `main`
  shown below.
- Black-box E2E is exactly the required-feature integration target locked in F3b; Cargo sets `CARGO_BIN_EXE_marion-native-signal-fixture` at compile time. Unit tests never assume that variable exists.
- Produces every process-fixture API used later; later tasks may add scenario enum variants and binary record payloads but may not create another subprocess runner or libtest reexec path.
- Changes test infrastructure only; it does not introduce signal ownership or activate production.
- This task is deliberately eight numbered phases and thirty-one implementation microcommits: F1 dependency/feature
  manifest; F2 pure record codec; F3a tag-2 ScenarioReport codec; F3b binary
  entry/targets/stdout role dispatch plus the capture-reducer baseline; F3c integration-local
  scenario binding; F3d entry-thread evidence; F4a Role codec and explicit unknown-sentinel
  migration; F4b ProbeState codec; F4c ProbeControlEof record codec; F4d ExecErrorEof report codec;
  F4e collision-safe PTY scratch
  allocation; F4f PTY normalization; F4g preservation of an existing PTY setup primary; F4h
  promotion of the first progression-close primary; F4i argv/environment preparation; F4j exact
  fd maps, close sets, error-source order, and dedicated release pipe; F4k general capped
  bounded-runner API; F4l integration runner/reducer migration; F4m nonblocking direct-child wait;
  F4n dedicated Probe release readiness; F4o child-cleanup aggregation, owner wrappers, and
  fail-closed Drop; F4p post-fork first-error reporting plus the feature-only errno dependency;
  F4q the typed Probe subchain on the already-live Watchdog-Supervisor scaffold; F4r real
  Supervisor-status EOF; F4s the final CLOEXEC EOF
  proof; F5a sole-writer EOF; F5b
  control/PTY separation; F5c foreground handoff; F6 job-control containment; F7 old-probe
  migration; and F8 private pure adapters. The dependency edge is exactly
  `F2 -> F3a -> F3b -> F3c -> F3d -> F4a -> F4b -> F4c -> F4d -> F4e -> F4f -> F4g -> F4h -> F4i -> F4j -> F4k -> F4l -> F4m -> F4n -> F4o -> F4p -> F4q -> F4r -> F4s -> F5a -> F5b -> F5c -> F6`;
  no implementation commit may be folded into an adjacent subphase, and F5 cannot begin before
  reviewed F4s. Documentation-only authority corrections are outside that implementation-
  microcommit count.

```rust
pub(crate) const PTY_MASTER_FD: libc::c_int = 3;          // Watchdog only
pub(crate) const PTY_SLAVE_FD: libc::c_int = 4;           // SessionSupervisor only
pub(crate) const SUPERVISOR_STATUS_FD: libc::c_int = 5;   // SessionSupervisor writer
pub(crate) const PROBE_CONTROL_FD: libc::c_int = 6;       // Probe typed-record writer only
pub(crate) const EXEC_ERROR_FD: libc::c_int = 7;          // raw-fork child writer
pub(crate) const PROBE_RELEASE_FD: libc::c_int = 8;        // Probe EOF-only release reader
pub(crate) const STABLE_FD_CEILING: libc::c_int = PROBE_RELEASE_FD;
pub(crate) const PHASE_BOUND: Duration = Duration::from_secs(2);
pub(crate) const PROBE_BOUND: Duration = Duration::from_secs(4);
pub(crate) const SUPERVISOR_BOUND: Duration = Duration::from_secs(7);
pub(crate) const WATCHDOG_BOUND: Duration = Duration::from_secs(10);
pub(crate) const OUTER_BOUND: Duration = Duration::from_secs(13);
const PROTOCOL_SELECTOR: &str = "protocol-v1";
const PROTOCOL_MAGIC: [u8; 4] = *b"MSF1";
const PROTOCOL_VERSION: u8 = 1;
const TERMINAL_BYTES_TAG: u8 = 1;
const SCENARIO_REPORT_TAG: u8 = 2;
const ROLE_TAG: u8 = 3;
const PROBE_STATE_TAG: u8 = 4;
const PROBE_CONTROL_EOF_TAG: u8 = 5;
const UNKNOWN_TAG_SENTINEL: u8 = 6;
const HEADER_BYTES: usize = 10;
const MAX_RECORD_BYTES: usize = 4096;
const MAX_STDERR_DIAGNOSTIC_BYTES: usize = 4096;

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
    TerminalBytes(Vec<u8>),
    ScenarioReport { scenario: FixtureScenario, report: ScenarioReport },
    Role(FixtureRole),
    ProbeState(ProbeState),
    ProbeControlEof(bool),
    Topology(Topology),
    Error { role: FixtureRole, code: u32 },
}

/// Private process-local proof captured only after exact argv validation.
/// Its opaque ID is compared in-process and is never serialized.
struct EntryThreadWitness { id: std::thread::ThreadId }

impl EntryThreadWitness {
    fn capture_after_argv_parse() -> Self {
        Self { id: std::thread::current().id() }
    }

    fn evidence_on_current_thread(&self) -> &'static str {
        if self.id == std::thread::current().id() {
            "entry-thread=same"
        } else {
            "entry-thread=different"
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
struct StablePty {
    master: OwnedFd,
    slave: OwnedFd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenPtyOutcome { Success, Failure }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PtyTargets {
    master: libc::c_int,
    slave: libc::c_int,
    scratch_min: libc::c_int,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FdIdentity {
    device: u64,
    inode: u64,
    rdevice: u64,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
enum ObservedPtyCall {
    Dup2 {
        operation: &'static str,
        source: libc::c_int,
        target: libc::c_int,
    },
    FcntlGet {
        operation: &'static str,
        fd: libc::c_int,
        command: libc::c_int,
    },
    FcntlSet {
        operation: &'static str,
        fd: libc::c_int,
        command: libc::c_int,
        value: libc::c_int,
    },
    Isatty {
        operation: &'static str,
        fd: libc::c_int,
    },
}

#[cfg(test)]
struct PtyCallProbe {
    calls: Vec<ObservedPtyCall>,
    fail_at: Option<usize>,
}

#[cfg(test)]
struct PtyCallProbeGuard;

#[cfg(test)]
std::thread_local! {
    static PTY_CALL_PROBE: std::cell::RefCell<Option<PtyCallProbe>> =
        const { std::cell::RefCell::new(None) };
}

struct PreparedArgvEnv {
    executable: CString,
    argv: Vec<CString>,
    argv_ptrs: Vec<*const libc::c_char>,
    env: Vec<CString>,
    env_ptrs: Vec<*const libc::c_char>,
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
    release_read_source: libc::c_int,
    control_read: libc::c_int,
    exec_error_read: libc::c_int,
    release_write: libc::c_int,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildSetup {
    SessionSupervisor(SessionSupervisorFds),
    Probe(ProbeFds),
}

struct PreparedExec {
    command: PreparedArgvEnv,
    setup: ChildSetup,
    mappings: Vec<FdMapping>,
    close_after_map: Vec<libc::c_int>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectChildKind { Supervisor, Probe }

struct DirectChild {
    kind: DirectChildKind,
    pid: libc::pid_t,
    verified_pgid: Option<libc::pid_t>,
    absolute_deadline: Instant,
    reaped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectChildWait {
    Running,
    Reaped(libc::c_int),
}

trait DirectChildOps {
    fn waitpid(
        &mut self,
        pid: libc::pid_t,
        status: &mut libc::c_int,
        options: libc::c_int,
    ) -> Result<libc::pid_t, std::io::Error>;
    fn poll(
        &mut self,
        fds: &mut [libc::pollfd],
        timeout_ms: libc::c_int,
    ) -> Result<libc::c_int, std::io::Error>;
    fn read(
        &mut self,
        fd: libc::c_int,
        buffer: &mut [u8],
    ) -> Result<usize, std::io::Error>;
}

fn wait_direct_child_tick<O, N>(
    child: &mut DirectChild,
    owner_fds: &mut [libc::pollfd],
    ops: &mut O,
    now: &mut N,
) -> Result<DirectChildWait, FixtureError>
where
    O: DirectChildOps,
    N: FnMut() -> Instant;

fn await_probe_release_eof_with_ops<O, N>(
    release_fd: libc::c_int,
    absolute_deadline: Instant,
    ops: &mut O,
    now: &mut N,
) -> Result<(), FixtureError>
where
    O: DirectChildOps,
    N: FnMut() -> Instant;

fn await_probe_release_eof(
    release: BorrowedFd<'_>,
    absolute_deadline: Instant,
) -> Result<(), FixtureError>;

struct SupervisorProcess {
    child: DirectChild,
    status_read: OwnedFd,
    exec_error_read: OwnedFd,
    topology: Option<Topology>,
}

struct ProbeProcess {
    child: DirectChild,
    control_read: OwnedFd,
    exec_error_read: OwnedFd,
    release_write: OwnedFd,
    terminal_state: Option<ProbeState>,
}

struct WatchdogChildren {
    terminal_master: OwnedFd,
    supervisor: SupervisorProcess,
}

// Future F4g-only fixed carrier; absent from F4f source.
#[derive(Debug)]
struct FixtureFailure {
    primary: FixtureError,
    cleanup: Vec<FixtureCleanupFailure>,
}

// Exact F4g/F4h vocabulary. These six names have no common prefix or suffix. F4o extends this
// enum in place with its five process stages; neither the six-name nor eleven-name enum may use
// an allow/expect for clippy::enum_variant_names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureCleanupStage {
    RawMaster,
    RawSlave,
    MasterScratch,
    SlaveScratch,
    StableMaster,
    StableSlave,
}

#[derive(Debug)]
struct FixtureCleanupFailure {
    stage: FixtureCleanupStage,
    source: FixtureCleanupError,
}

// Exact F4g/F4h vocabulary. F4o extends this enum in place with its three process errors.
#[derive(Debug)]
enum FixtureCleanupError {
    Close { fd: libc::c_int, source: std::io::Error },
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug)]
enum FixtureError {
    InvalidArgv,
    InvalidRole,
    InvalidScenario,
    Spawn(std::io::Error),
    InvalidPtyTargets { master: libc::c_int, slave: libc::c_int },
    StableFdOverflow {
        ceiling: libc::c_int,
        master: libc::c_int,
        slave: libc::c_int,
    },
    InvalidScratchFd { fd: libc::c_int, minimum: libc::c_int },
    InvalidPtyOutput { master: libc::c_int, slave: libc::c_int },
    PtyOperation {
        operation: &'static str,
        fd: Option<libc::c_int>,
        source: std::io::Error,
    },
    Close { fd: libc::c_int, source: std::io::Error },
    Protocol(ProtocolError),
    RecordTooLarge { bytes: usize, limit: usize },
    ChildExec { role: FixtureRole, errno: i32 },
    MissingExecError { role: FixtureRole },
    InvalidExecErrorLength { role: FixtureRole, bytes: usize },
    PhaseDeadline { phase: &'static str, topology: Option<Topology> },
    SupervisorTimeout { topology: Option<Topology> },
    Waitpid(std::io::Error),
    Poll(std::io::Error),
    UnexpectedReleaseData { bytes: usize },
    CatastrophicSupervisorLoss {
        primary: Box<FixtureError>,
        topology: Option<Topology>,
    },
    UnexpectedState {
        expected: &'static str,
        actual: ProbeState,
        topology: Topology,
    },
}

fn fixture_error_exit_code(error: FixtureError) -> i32;
fn fixture_failure_exit_code(failure: FixtureFailure) -> i32;

fn pty_targets(
    master_target: libc::c_int,
    slave_target: libc::c_int,
) -> Result<PtyTargets, FixtureError>;

// SAFETY: on Success, the caller transfers each distinct nonnegative descriptor represented by
// master/slave; on Failure, neither integer conveys ownership.
unsafe fn adopt_openpty_outputs(
    outcome: OpenPtyOutcome,
    master: libc::c_int,
    slave: libc::c_int,
) -> Result<Option<[OwnedFd; 2]>, FixtureError>;

// SAFETY: if `open` returns `Ok(())`, it uniquely transfers every distinct nonnegative output for
// adoption; if `open` returns `Err(_)`, its outputs transfer no ownership and are ignored.
unsafe fn open_raw_pty_with<O>(open: O) -> Result<[OwnedFd; 2], FixtureError>
where
    O: FnOnce(
        &mut libc::c_int,
        &mut libc::c_int,
    ) -> Result<(), std::io::Error>;

fn open_raw_pty() -> Result<[OwnedFd; 2], FixtureError>;

#[cfg(test)]
fn record_pty_call(call: ObservedPtyCall) -> Result<(), std::io::Error>;

#[cfg(test)]
fn with_pty_call_probe<T>(
    fail_at: Option<usize>,
    run: impl FnOnce() -> T,
) -> (T, Vec<ObservedPtyCall>);

fn dup2_to_owned(
    source: libc::c_int,
    target: libc::c_int,
    operation: &'static str,
) -> Result<OwnedFd, FixtureError>;

fn fcntl_get(
    fd: libc::c_int,
    command: libc::c_int,
    operation: &'static str,
) -> Result<libc::c_int, FixtureError>;

fn fcntl_set(
    fd: libc::c_int,
    command: libc::c_int,
    value: libc::c_int,
    operation: &'static str,
) -> Result<(), FixtureError>;

fn checked_isatty(
    fd: libc::c_int,
    operation: &'static str,
) -> Result<libc::c_int, FixtureError>;

fn normalize_pty_pair_with<D>(
    raw: [OwnedFd; 2],
    targets: PtyTargets,
    duplicate: D,
) -> Result<StablePty, FixtureError>
where
    D: FnMut(libc::c_int, libc::c_int) -> Result<OwnedFd, FixtureError>;

fn open_pty_at_with<O, D>(
    master_target: libc::c_int,
    slave_target: libc::c_int,
    open: O,
    duplicate: D,
) -> Result<StablePty, FixtureError>
where
    O: FnOnce() -> Result<[OwnedFd; 2], FixtureError>,
    D: FnMut(libc::c_int, libc::c_int) -> Result<OwnedFd, FixtureError>,
{
    let targets = pty_targets(master_target, slave_target)?;
    let raw = open()?;
    normalize_pty_pair_with(raw, targets, duplicate)
}

#[cfg_attr(not(test), allow(dead_code))]
fn open_pty_at(
    master_target: libc::c_int,
    slave_target: libc::c_int,
) -> Result<StablePty, FixtureError> {
    open_pty_at_with(master_target, slave_target, open_raw_pty, duplicate_cloexec)
}

fn duplicate_source_above_stable(
    source: BorrowedFd<'_>,
) -> Result<OwnedFd, FixtureError>;

impl PreparedArgvEnv {
    fn for_role(
        executable: &Path,
        role: FixtureRole,
        scenario: FixtureScenario,
    ) -> Result<Self, FixtureError>;
}

impl PreparedExec {
    fn for_role(command: PreparedArgvEnv, setup: ChildSetup) -> Result<Self, FixtureError>;
}

fn run_role(
    role: FixtureRole,
    scenario: FixtureScenario,
    entry_thread: &EntryThreadWitness,
) -> Result<(), FixtureFailure>;
fn write_record(fd: BorrowedFd<'_>, record: &FixtureRecord) -> Result<(), FixtureFailure>;
fn read_record(
    fd: BorrowedFd<'_>,
    deadline: Instant,
) -> Result<Option<FixtureRecord>, FixtureFailure>;
fn watchdog_main(
    scenario: FixtureScenario,
    entry_thread: &EntryThreadWitness,
) -> Result<(), FixtureFailure>;
fn spawn_session_supervisor(
    executable: &Path,
    scenario: FixtureScenario,
    deadline: Instant,
) -> Result<WatchdogChildren, FixtureFailure>;
fn session_supervisor_main(scenario: FixtureScenario) -> Result<(), FixtureFailure>;
fn spawn_probe(
    executable: &Path,
    scenario: FixtureScenario,
    slave: BorrowedFd<'_>,
    deadline: Instant,
) -> Result<ProbeProcess, FixtureFailure>;
fn probe_main(scenario: FixtureScenario) -> Result<(), FixtureFailure>;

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

### Future F4g-only PTY replacement interface

The following exact declarations are retained authority for F4g only. They do not coexist with the
provisional F4f PTY surface in the fixed-interface block above. F4f implements only
`normalize_pty_pair_with`, the opener-plus-duplicator `open_pty_at_with`, and its exact
`FixtureError`-returning one-expression `open_pty_at`. F4g removes those provisional seams and
replaces them with the already-fixed `FixtureFailure` type plus the exact unsafe `PtyFdOps`, exact
six-slot `PtyFdLedger`, unsafe `open_pty_at_with_ops`, and unsafe `FixtureFailure`-returning
`open_pty_at` declarations below. The shared `open_pty_at` name is a staged replacement, never a
Rust overload; no declaration or implementation from this future block enters F4f source.

```rust
// SAFETY: implementations must obey every raw-fd transfer rule below. `openpty` transfers each
// actual distinct nonnegative descriptor in its returned pair exactly once on Ok and transfers
// nothing on Err. `duplicate_cloexec` transfers one fresh unique owned fd on Ok and none on Err.
// `dup2` transfers ownership of the target slot on Ok and none on Err. `close` consumes the
// ledger's ownership on its first attempt, including Err/EINTR. Flag operations never transfer
// ownership.
unsafe trait PtyFdOps {
    fn openpty(
        &mut self,
    ) -> Result<(libc::c_int, libc::c_int), std::io::Error>;
    fn duplicate_cloexec(
        &mut self,
        source: libc::c_int,
        minimum: libc::c_int,
    ) -> Result<libc::c_int, std::io::Error>;
    fn dup2(&mut self, source: libc::c_int, target: libc::c_int)
        -> Result<(), std::io::Error>;
    fn get_status_flags(&mut self, fd: libc::c_int) -> Result<libc::c_int, std::io::Error>;
    fn set_status_flags(
        &mut self,
        fd: libc::c_int,
        flags: libc::c_int,
    ) -> Result<(), std::io::Error>;
    fn get_descriptor_flags(&mut self, fd: libc::c_int)
        -> Result<libc::c_int, std::io::Error>;
    fn set_descriptor_flags(
        &mut self,
        fd: libc::c_int,
        flags: libc::c_int,
    ) -> Result<(), std::io::Error>;
    fn close(&mut self, fd: libc::c_int) -> Result<(), std::io::Error>;
}

struct LibcPtyFdOps;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PtyLedgerSlot(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ArmedPtyFd {
    stage: FixtureCleanupStage,
    fd: libc::c_int,
}

struct PtyFdLedger<'ops, O: PtyFdOps> {
    ops: &'ops mut O,
    entries: [Option<ArmedPtyFd>; 6],
    len: usize,
}

impl<'ops, O: PtyFdOps> PtyFdLedger<'ops, O> {
    fn new(ops: &'ops mut O) -> Self {
        Self {
            ops,
            entries: [None; 6],
            len: 0,
        }
    }

    // SAFETY: `fd` is one valid, open, uniquely transferred descriptor owner for this stage. No
    // other live owner or alias may later close it. A reused integer is a new generation and may
    // be armed only after the earlier generation's slot was disarmed.
    unsafe fn arm(
        &mut self,
        stage: FixtureCleanupStage,
        fd: libc::c_int,
    ) -> PtyLedgerSlot {
        assert!(self.len < self.entries.len(), "PTY fd ledger capacity exceeded");
        let slot = PtyLedgerSlot(self.len);
        assert!(self.entries[slot.0].is_none(), "PTY fd ledger append slot is occupied");
        self.entries[self.len] = Some(ArmedPtyFd { stage, fd });
        self.len += 1;
        slot
    }

    fn close_slot(&mut self, slot: PtyLedgerSlot) -> Option<FixtureCleanupFailure> {
        let armed = self.entries[slot.0].take()?;
        self.ops
            .close(armed.fd)
            .err()
            .map(|source| FixtureCleanupFailure {
                stage: armed.stage,
                source: FixtureCleanupError::Close {
                    fd: armed.fd,
                    source,
                },
            })
    }

    fn close_all_armed(&mut self, cleanup: &mut Vec<FixtureCleanupFailure>) {
        for index in 0..self.len {
            if let Some(failure) = self.close_slot(PtyLedgerSlot(index)) {
                cleanup.push(failure);
            }
        }
    }

    // SAFETY: the selected slot is still armed and its descriptor remains a valid, open, unique
    // owner. This call disarms the slot and transfers that one owner into the returned OwnedFd.
    unsafe fn take_owned(&mut self, slot: PtyLedgerSlot) -> OwnedFd {
        let armed = self.entries[slot.0]
            .take()
            .expect("taken PTY ledger slot remains armed");
        // SAFETY: the caller proves this armed descriptor remains one valid unique owner.
        unsafe { OwnedFd::from_raw_fd(armed.fd) }
    }

    // This internal delegation exists only so setup can execute the next ordered fd operation
    // while the ledger retains the sole mutable operations adapter.
    fn ops_mut(&mut self) -> &mut O {
        &mut *self.ops
    }
}

impl<O: PtyFdOps> Drop for PtyFdLedger<'_, O> {
    fn drop(&mut self) {
        for entry in &mut self.entries[..self.len] {
            if let Some(armed) = entry.take() {
                let _ = self.ops.close(armed.fd);
            }
        }
    }
}

fn aggregate_pty_failure(
    primary: Option<FixtureError>,
    cleanup: Vec<FixtureCleanupFailure>,
) -> Option<FixtureFailure>;

fn fixture_error_exit_code(error: FixtureError) -> i32 {
    match error {
        FixtureError::InvalidRole => 64,
        FixtureError::Protocol(_error) => {
            let _read_protocol_payload = _error;
            70
        }
        FixtureError::InvalidPtyTargets { .. }
        | FixtureError::StableFdOverflow { .. }
        | FixtureError::InvalidScratchFd { .. }
        | FixtureError::InvalidPtyOutput { .. }
        | FixtureError::PtyOperation { .. } => 70,
        FixtureError::Close { fd: _fd, source: _source } => 70,
    }
}

fn fixture_failure_exit_code(failure: FixtureFailure) -> i32 {
    let FixtureFailure { primary, cleanup } = failure;
    for FixtureCleanupFailure { stage: _stage, source } in cleanup {
        let FixtureCleanupError::Close {
            fd: _fd,
            source: _source,
        } = source;
    }
    fixture_error_exit_code(primary)
}

// SAFETY: for inputs accepted by `pty_targets`, the caller exclusively relinquishes both target
// slots before this call. No live owner or alias may later close either target descriptor.
unsafe fn open_pty_at_with_ops<O: PtyFdOps>(
    master_target: libc::c_int,
    slave_target: libc::c_int,
    ops: &mut O,
) -> Result<StablePty, FixtureFailure>;

// SAFETY: for inputs accepted by `pty_targets`, the caller exclusively relinquishes both target
// slots before this call. No live owner or alias may later close either target descriptor.
#[cfg_attr(not(test), allow(dead_code))]
unsafe fn open_pty_at(
    master_target: libc::c_int,
    slave_target: libc::c_int,
) -> Result<StablePty, FixtureFailure> {
    let mut ops = LibcPtyFdOps;
    // SAFETY: the caller's exclusive target-slot relinquishment is forwarded unchanged.
    unsafe { open_pty_at_with_ops(master_target, slave_target, &mut ops) }
}
```

The primary classifier and companion failure-helper bodies above are exact F4g source, not
pseudocode. In `fixture_error_exit_code`, the grouped PTY arm ends at `PtyOperation`; the exact
separate `Close { fd: _fd, source: _source } => 70` arm consumes both typed primary fields and is
the sole new primary variant added to the current inline entry mapping. `InvalidRole` remains exit
`64`, while `Protocol`, PTY preflight/setup/operation, and promoted PTY close primaries remain exit
`70`. The companion `fixture_failure_exit_code` helper separately consumes every typed cleanup
field before delegating only `primary` to the sole classifier. At F4g, move the inline primary match
out of `main` into `fixture_error_exit_code` exactly as shown. Change the private `run_role` and
`watchdog_main` result types to `Result<(), FixtureFailure>` and wrap their existing primary-only
error paths with an empty cleanup vector; do not add a second carrier or classifier. Source and
exact-diff review must reject any active primary-`Close` arm whose fields are hidden by a rest
wildcard; the exact two-field arm above is the only admitted primary-`Close` shape. After the
unchanged malformed-argv early exit, the dispatch tail is exactly:

```rust
match run_role(role, scenario, &entry_thread) {
    Ok(()) => std::process::exit(0),
    Err(failure) => std::process::exit(fixture_failure_exit_code(failure)),
}
```

Malformed argv still exits `64` silently before entry-thread/runtime/output work, successful role
dispatch still exits `0`, and the existing Watchdog stdout write-or-flush failure still exits `74`
at its current site. The doc-hidden wrapper and three-line helper binary remain byte-for-byte
unchanged. `fixture_failure_exit_code` consumes every cleanup field only to keep the private
cfg(test) and non-test builds warning-clean, then classifies only `primary`; cleanup changes no
output, logging, diagnostics, or exit status and is never suppressed with `allow` or `expect`.
Later tasks extend `fixture_error_exit_code` exhaustively only when they introduce their already-
fixed `FixtureError` variants, without changing these existing classifications.

`PtyFdLedger::new` starts with `[None; 6]` and `len == 0`. `arm` appends each actual acquisition at
`entries[len]`, returns that dense slot, and rejects only capacity or an occupied append slot; it
does not impose a positional `ORDER`. The entry itself carries the cleanup stage. A fully valid
setup therefore appends raw master, raw slave, master scratch, slave scratch, stable master, then
stable slave, while a malformed successful open may append zero or one raw entry and stop. In
particular, a slave-only observation occupies slot zero and equal nonnegative observations create
one raw-master entry, not two entries or a hole. `close_slot` takes the entry before exactly one
`ops.close(fd)` call, so success, `EINTR`, and every other error leave the slot disarmed. An error becomes the exact
`FixtureCleanupFailure { stage, source: FixtureCleanupError::Close { fd, source } }`.
`close_all_armed` visits slots from zero through `len - 1`, appends every returned failure, and
continues after every error. Numeric fd reuse across disarmed generations is valid; assertions and
failure identity key by the retained stage, not by assuming integers are globally unique.

Normal success and error paths explicitly close or take every armed slot before the ledger leaves
scope. `Drop` is only a fail-closed panic/unwind fallback: it takes every remaining entry before a
best-effort single `ops.close(fd)`, retains no report, and never retries `EINTR`. It must not replace
normal explicit draining, fabricate success, or double-close an entry. `take_owned` is used only
after every fallible setup operation and every earlier close result have been resolved; it disarms
the stable slot before constructing the one `OwnedFd` owner.

`open_pty_at_with_ops` matches `ops.openpty()` before it has any returned descriptor pair to
inspect. `Err(source)` supplies only the exact `openpty` primary and transfers no descriptor.
`Ok((master, slave))` transfers each actual distinct nonnegative observation, so setup immediately
arms nonnegative master first and then a distinct nonnegative slave. Only after those transfers are
represented in the ledger does it validate the pair. Two distinct nonnegative values are the one
valid shape. A negative member or equal pair sets exact
`FixtureError::InvalidPtyOutput { master, slave }` as the setup primary, drains every armed entry
through `ops.close`, and passes every typed close failure to `aggregate_pty_failure`; both-negative
arms nothing, master-only and slave-only arm their one actual owner, and equal nonnegative arms the
one owner once. No successful-output adopter exists in F4g.

The beginning of `open_pty_at_with_ops` is implementation-exactly equivalent to:

```rust
let (raw_master, raw_slave) = match ledger.ops_mut().openpty() {
    Ok(outputs) => outputs,
    Err(source) => {
        return Err(FixtureFailure {
            primary: FixtureError::PtyOperation {
                operation: "openpty",
                fd: None,
                source,
            },
            cleanup: Vec::new(),
        });
    }
};

let raw_master_slot = if raw_master >= 0 {
    // SAFETY: successful openpty transferred this actual unique master owner.
    Some(unsafe {
        ledger.arm(FixtureCleanupStage::RawMaster, raw_master)
    })
} else {
    None
};
let raw_slave_slot = if raw_slave >= 0 && raw_slave != raw_master {
    // SAFETY: successful openpty transferred this distinct actual slave owner.
    Some(unsafe {
        ledger.arm(FixtureCleanupStage::RawSlave, raw_slave)
    })
} else {
    None
};

if raw_master < 0 || raw_slave < 0 || raw_master == raw_slave {
    let primary = FixtureError::InvalidPtyOutput {
        master: raw_master,
        slave: raw_slave,
    };
    let mut cleanup = Vec::new();
    ledger.close_all_armed(&mut cleanup);
    return Err(
        aggregate_pty_failure(Some(primary), cleanup)
            .expect("invalid successful outputs supply a primary"),
    );
}
```

On the valid branch, `raw_master_slot` and `raw_slave_slot` are both `Some`; later explicit raw
close attempts consume those exact slots. Do not replace this with numeric close or infer stage
identity from the dense slot number.

For a valid pair, arm each descriptor returned by successful `duplicate_cloexec` immediately as
master scratch then slave scratch. After successful `dup2`, arm that transferred target
immediately as stable master or stable slave before any later fallible operation. These plus the
two actual successful-open observations are the only raw-to-ledger transfer sites. A test adapter
may convert a retained real `OwnedFd` with `into_raw_fd` only inside the branch that returns `Ok`;
after that conversion the adapter retains no owner or alias for the integer. An `Err` branch never
calls `into_raw_fd` and retains or drops its still-owned setup normally.

`LibcPtyFdOps::openpty` initializes local output storage and invokes the admitted real
`libc::openpty` call. On failure it snapshots errno immediately and returns `Err` before reading,
comparing, or returning either local output. On success it returns the pair directly under the
unsafe trait's transfer contract; there is no intermediate adopter. `duplicate_cloexec` uses the existing checked
`F_DUPFD_CLOEXEC` behavior and transfers only a fresh successful descriptor. `dup2` transfers the
target slot only after success. The flag methods preserve the exact F4f labels, fd meanings, order,
readbacks, and immediate errno capture. `close` calls `libc::close` once and consumes ownership
regardless of its return; it never retries `EINTR`. `checked_isatty` remains the existing direct
real-descriptor validation rather than expanding the ownership trait. Every scripted close first
physically consumes its real transferred descriptor exactly once, even when it then returns an
injected `EIO` or `EINTR`.

The private cfg(test) `ObservedPtyCall`/probe remains the F4f attempt authority. Instrument each
literal outer dup2/flag call site immediately before invoking its `PtyFdOps` method; the outer site
owns the exact operation label and fd meaning that the raw trait deliberately does not duplicate.
An injected `EIO` records the attempt, maps to the same `FixtureError::PtyOperation`, and returns
before invoking the adapter. The direct `checked_isatty` instrumentation remains attempt 14. Close
events use the F4g adapter's separate stage-aware trace and never enter the 15-call F4f vector.

`LibcPtyFdOps::openpty` is the sole raw-open syscall path after F4g. Delete F4f's
`open_raw_pty_with`, `open_raw_pty`, `OpenPtyOutcome`, and outcome-taking adopter entirely; do not
retain any of them under `cfg(test)` and do not suppress their warnings. Do not add a success-only
adopter or real-pair helper: real and scripted rows both enter through the sole
`PtyFdOps::openpty(&mut self) -> Result<(libc::c_int, libc::c_int), std::io::Error>` contract and
then the same end-to-end ledger/validation path. Both cfg(test) and non-test warning gates must stay
clean with no `allow`/`expect`.

Compile authority includes an `unsafe impl PtyFdOps` real adapter and an `unsafe impl PtyFdOps`
test adapter. Its compile-fail inventory is exactly two diagnostic classes: changing the trait to
safe while leaving either `unsafe impl` is rejected, and retaining the unsafe trait while changing
either implementation to a safe `impl` is rejected. Do not classify any other mutation as a
compile-fail proof. The two raw-target entry qualifiers and these exact interface types are instead
checked by source review:

```rust
let _open_pty_at_with_ops: unsafe fn(
    libc::c_int,
    libc::c_int,
    &mut LibcPtyFdOps,
) -> Result<StablePty, FixtureFailure> = open_pty_at_with_ops::<LibcPtyFdOps>;
let _open_pty_at: unsafe fn(
    libc::c_int,
    libc::c_int,
) -> Result<StablePty, FixtureFailure> = open_pty_at;
fn require_pty_fd_ops<O: PtyFdOps>() {}
require_pty_fd_ops::<LibcPtyFdOps>();
```

A safe function may coerce to an unsafe function pointer, so those pointer bindings do not prove
the entry qualifiers. Source review must require literal `unsafe fn` on both
`open_pty_at_with_ops` and `open_pty_at`, the conditional target-slot precondition, the literal
`unsafe fn arm`, the `openpty` Err branch before any returned-pair read, and every `into_raw_fd`
inside an ownership-producing Ok branch with no retained owner.

Every test call is an explicit unsafe block with a local target-slot relinquishment and adapter-
transfer justification. Later production calls exactly `open_pty_at(PTY_MASTER_FD, PTY_SLAVE_FD)`
inside an explicit unsafe block whose local comment proves the new fixture process has relinquished
slots 3 and 4 and retains no live owner or alias that may later close them. The precondition applies
only when `pty_targets(master_target, slave_target)` admits the pair. Rejected negative, equal, or
overflow inputs perform zero fd operations and require no ownership claim, but remain under the
same unsafe API so its function type is exact.

There is deliberately no declaration-only `PreparedExec::exec_in_child` in the fixed interface or
in F4i/F4j. F4p adds the complete compile-valid
`unsafe fn PreparedExec::exec_in_child(&self) -> !` body in the same microcommit that executes and
tests its child-failure path. No prior commit contains an empty, extern-like, `unimplemented!`,
`todo!`, or panic body for it.

F4g activates the fixed `FixtureFailure` type as the one private primary-plus-cleanup carrier for
transactional PTY setup. F4h reuses it for progression-close promotion; F4o extends its stage/error
vocabulary for child ownership instead of declaring a second carrier. Until F4o the vocabulary is
exactly six PTY stages and solely Close; F4o appends exactly five process stages and three process
errors. It retains the corrected exact field-consuming primary-`Close` classifier arm and changes
only the two then-refutable cleanup-source `FixtureCleanupError::Close` destructures: PTY
aggregation uses an explicit no-wildcard match whose non-PTY arms are unreachable, while the
companion failure helper consumes all four cleanup-error shapes without panicking and still sends
only `primary` to the sole classifier. Its `primary` is never replaced by a cleanup failure, and
cleanup failures append in execution order. If Watchdog cannot confirm its
direct Supervisor was reaped, it replaces only the classification of the primary with
`FixtureError::CatastrophicSupervisorLoss { primary: Box<FixtureError>, topology }` and retains the
cleanup vector. No report field claims a direct reap. Role/scenario selectors remain total ASCII
argv mappings, and no decoder, binder, record, report, role, scenario, child helper, or relay
capability becomes public.

The dedicated binary is locked to this compile-valid entry:

```rust
fn main() {
    marion_supervisor::__native_signal_fixture_main()
}
```

The doc-hidden entry added in F3b parses exact argv `protocol-v1 ROLE SCENARIO` before output/thread/runtime work and directly dispatches the requested role; F3b creates no entry-thread witness. F3d constructs the private process-local `EntryThreadWitness { id: std::thread::current().id() }` immediately after the complete argv tuple is validated and before role dispatch, then passes `&EntryThreadWitness` through the locked `run_role` and `watchdog_main` signatures. In F3d, `DispatchWatchdog` report construction calls `evidence_on_current_thread`, which compares the opaque ID inside the child and returns exactly `entry-thread=same` or `entry-thread=different` for the existing `ScenarioReport.control_records`. The helper-free F3a codec commit creates no entry, target, process source, acceptance reducer, scenario binder, or witness. The witness and raw ID never enter `FixtureRecord`: raw thread IDs are never formatted, hashed, cast, or serialized, the witness implements no formatting/serialization trait, and no report field is added. The private fixture module exposes only the doc-hidden safe `__native_signal_fixture_main() -> !`; no decoder, binder, fixture type, or helper becomes public. The integration test obtains the executable with `env!("CARGO_BIN_EXE_marion-native-signal-fixture")`; each nested role execs it with one exact argv tuple. Recursion is fixed: integration-test Outer -> Watchdog -> SessionSupervisor -> Probe. Probe never invokes a parent. Invalid argv exits 64 silently. Default-delivery Probe branches die naturally and never return through `main`.

All fixture communication uses a binary record stream, never PTY parsing. The stream starts `MSF1`,
version 1; each record is `[u8 tag][u32 BE len][payload]`, with `len <= 4096` checked before
allocation. F2's `TerminalBytes` tag remains `1`; F3a-F3d's scenario-discriminated
`ScenarioReport` remains tag `2`. Before assigning a meaning to tag `3`, F4a changes every
existing `UnknownTag(3)` input and expectation—including the three precedence rows and the broad
malformed-frame row—to the literal unassigned tag `6`, reruns those exact tests GREEN, and only then
adds Role tag `3`. F4b adds ProbeState tag `4`; F4c assigns tag `5` to
`FixtureRecord::ProbeControlEof(bool)`. Tag `6` remains unassigned throughout F4. The decoder
continues to return the existing `ProtocolError::UnknownTag(6)` before interpreting that record's
declared outer payload length,
preserving F2/F4a error precedence; known tag `5` remains subject to the unchanged outer magic,
version, declared-length, and 4096-byte maximum checks before its payload decoder runs.
The complete assigned map through F4 is exactly tag `1` `TerminalBytes`, tag `2`
`ScenarioReport`, tag `3` `Role`, tag `4` `ProbeState`, and tag `5`
`ProbeControlEof(bool)`; tag `6` is unassigned.

The tag-2 `DispatchWatchdog` shape and `entry-thread=*` control record are strictly F3a-F3d evidence, not a global restriction on `ScenarioReport`. F4 and later causal commits extend tag 2 with their own `FixtureScenario` discriminator and exact payload fields. Those scenarios preserve relayed Probe control records verbatim, including F5's required `control_records == ["PROBE visible"]`; they neither rewrite those records as thread evidence nor apply `InvalidThreadEvidence` outside `DispatchWatchdog`. Probe writes control; Supervisor relays its actual Probe-control EOF observation as tag 5 on fd 5; Watchdog derives fd-5 EOF locally and alone reads the PTY master. Only Watchdog stdout carries the final framed ScenarioReport to Outer; stderr is diagnostics, and descendant stdout is closed.

F4d assigns `ExecErrorEof` selector `exec-error-eof` and scenario byte `0x02`;
`DispatchWatchdog` remains `0x01`, and `0x03` stays reserved for `FdTopology`. Its tag-2 payload is
exactly `[02][role=Watchdog=01][all_exec_error_eof bool][probe_control_eof bool][supervisor_status_eof bool]`.
Boolean bytes are only `0` or `1`. The exact GREEN frame is
`MSF1 01 02 00000005 02 01 01 00 01`; the final F4s causal RED differs only at the exec byte:
`MSF1 01 02 00000005 02 01 00 00 01`.

Tag-2 decoding reads the scenario byte first and then applies only that scenario's layout. For `0x02`, fewer than five payload bytes are `ProtocolError::Truncated`, more than five are `ProtocolError::TrailingBytes`, an unknown role is the existing `UnknownRole(u8)`, and every boolean outside `0..=1` is `ProtocolError::InvalidBoolean { field: &'static str, value: u8 }` with field exactly `all_exec_error_eof`, `probe_control_eof`, or `supervisor_status_eof`. The integration decoder mirrors that typed boolean error while retaining its existing unknown-scenario/unknown-role variants. Exec `1` decodes to `states = vec![ProbeState::Phase(Phase::ExecStarted)]`; exec `0` decodes to an empty state vector. Both EOF bytes map to their existing fields; topology is `None`, terminal/control vectors are empty, and role is Watchdog. Encoding admits exactly the Cartesian product of those two state shapes and both EOF booleans: payloads `02 01 00 00 00`, `02 01 00 00 01`, `02 01 00 01 00`, `02 01 00 01 01`, `02 01 01 00 00`, `02 01 01 00 01`, `02 01 01 01 00`, and `02 01 01 01 01`. Every other F4 shape is `UnsupportedScenarioReport`. F4d's codec and integration tables test both values of `probe_control_eof`; shifted F4q may populate that outer field only after Watchdog decodes the genuine tag-5 value sent by SessionSupervisor, while shifted F4r derives a missing status-EOF observation locally without mutating serialized bytes.

`FixtureRecord::Role` is tag `3` with payload `[role]`, so `Role(Probe)` is
`MSF1 01 03 00000001 03`. Length zero is `Truncated`, length greater than one is `TrailingBytes`,
and an unknown role remains `UnknownRole(u8)`. `FixtureRecord::ProbeState` is tag `4`; F4 admits
only `[kind=Phase=01][phase=ExecStarted=01]`, so the exact record is
`MSF1 01 04 00000002 01 01`. A payload shorter than two bytes is
`ProtocolError::Truncated`; a payload longer than two bytes is
`ProtocolError::TrailingBytes { bytes: payload_len - 2 }`. Decoding an unassigned kind or phase
returns `ProtocolError::UnsupportedProbeState { kind: u8, value: u8 }`, echoing only the two
received payload bytes. Encoding any already-declared `ProbeState` other than
`ProbeState::Phase(Phase::ExecStarted)` returns the code-less
`ProtocolError::UnsupportedProbeStateEncoding`; encoder rejection assigns no wire kind or value
to any later state or phase.

`FixtureRecord::ProbeControlEof(bool)` is tag `5` with exactly one boolean payload byte. False is
`MSF1 01 05 00000001 00`; true is `MSF1 01 05 00000001 01`. Both values encode and decode. A
zero-length payload is the existing `ProtocolError::Truncated`; a payload length `len > 1` is
`ProtocolError::TrailingBytes { bytes: len - 1 }`; and a sole byte other than `0` or `1` is the
existing `ProtocolError::InvalidBoolean { field: "probe_control_eof", value }`. The outer 4096-byte
maximum and F2 framing/error precedence remain unchanged. There is no
`FixtureRecord::SupervisorStatusEof`: no role emits or accepts such a record. Watchdog derives
`ScenarioReport.supervisor_status_eof` locally only from an actual `read == 0` on its retained fd-5
Supervisor-status reader.

Exec-error pipes are not framed:
zero bytes followed by EOF means exec success; child failure is exactly four bytes decoded with
`i32::from_be_bytes`.

F4e locks collision-safe PTY scratch allocation before stable-fd normalization. Preflight rejects a
negative target or equal targets without invoking an fd operation. It computes
`scratch_min = max(STABLE_FD_CEILING, master_target, slave_target).checked_add(1)` and returns typed
`StableFdOverflow` on failure. With the ceiling fixed at `8`, targets `64/65` therefore pass
minimum `66` to both `fcntl(F_DUPFD_CLOEXEC)` calls; the first returned scratch fd remains owned
while the second call runs, so the real kernel returns distinct fds and the injected oracle locks
`minimums == [66, 66]`, `scratch == [66, 67]`. Every returned scratch fd must be at least
`scratch_min`, strictly greater than both targets, distinct from the retained first scratch, and
not equal to its source or either target; reject an injected out-of-range result before any
`dup2`. A `libc::c_int::MAX` target produces overflow with zero open/dup/close calls. Raw `openpty`
fds are never accepted as stable sources: successful raw master/slave are always copied with
`F_DUPFD_CLOEXEC` at that minimum before later normalization. F4e uses the real serialized fcntl
path on explicitly relinquished disposable fds and a pure scratch-result validator; `PtyFdOps` does
not enter source until F4g, when the retained future replacement interface becomes active.

F4f alone opens and normalizes one portable PTY pair. Unsafe `open_raw_pty_with` initializes raw
master and slave integers to `-1` before invoking its injected opener. Its exact conditional SAFETY
contract is: if the opener returns `Ok(())`, it uniquely transfers every distinct nonnegative
output for adoption; if it returns `Err(_)`, its outputs transfer no ownership and are ignored.
Every production, test, and injected-shim call is an explicit unsafe block with a local
justification for that conditional contract. A failed foreign call therefore leaves both integers
as opaque, unowned, untrusted observations even when nonnegative, equal, or distinct. The
`OpenPtyOutcome::Failure` branch must be literally first and return before inspecting either
integer:

```rust
if outcome == OpenPtyOutcome::Failure {
    return Ok(None);
}
```

On `Err(source)`, unsafe `open_raw_pty_with` invokes only that no-op Failure branch so it stays
reachable in production, ignores its infallible `Ok(None)`, and immediately returns
`FixtureError::PtyOperation { operation: "openpty", fd: None, source }`. It never branches on,
validates, reports, adopts, closes, or probes either output integer. On `Ok(())`, Success alone
transfers ownership: adoption returns ordered owners only for two distinct nonnegative outputs. A
negative or equal successful output first adopts and drops each distinct nonnegative successfully
transferred output exactly once and then returns exact
`FixtureError::InvalidPtyOutput { master, slave }` without inventing an errno. This variant remains
in the existing fixture-main exit-70 group so the match stays total.

`open_raw_pty` forwards through unsafe `open_raw_pty_with` in the explicit justified unsafe block
below. Its real closure calls admitted-target
`libc::openpty(master, slave, null_mut(), null_mut(), null_mut())` before any raw fork. If the
result is negative, its first post-call action snapshots `std::io::Error::last_os_error()` and
returns `Err(source)` before any other libc or library call; otherwise it returns `Ok(())`. Both
output integers remain unowned and uninspected before and after that snapshot; there is no cleanup
operation on them.

The compile-exact unsafe forwarding shape is:

```rust
// SAFETY: if `open` returns `Ok(())`, it uniquely transfers every distinct nonnegative output for
// adoption; if `open` returns `Err(_)`, its outputs transfer no ownership and are ignored.
unsafe fn open_raw_pty_with<O>(open: O) -> Result<[OwnedFd; 2], FixtureError>
where
    O: FnOnce(
        &mut libc::c_int,
        &mut libc::c_int,
    ) -> Result<(), std::io::Error>,
{
    let mut master = -1;
    let mut slave = -1;
    match open(&mut master, &mut slave) {
        Ok(()) => {
            // SAFETY: Success transfers both outputs to this call site.
            let adopted = unsafe {
                adopt_openpty_outputs(OpenPtyOutcome::Success, master, slave)
            }?;
            Ok(adopted.expect("successful openpty adoption returns an owned pair"))
        }
        Err(source) => {
            // SAFETY: Failure conveys no ownership; the callee ignores both integers.
            let _ = unsafe {
                adopt_openpty_outputs(OpenPtyOutcome::Failure, master, slave)
            };
            Err(FixtureError::PtyOperation {
                operation: "openpty",
                fd: None,
                source,
            })
        }
    }
}

fn open_raw_pty() -> Result<[OwnedFd; 2], FixtureError> {
    let open = |master: &mut libc::c_int, slave: &mut libc::c_int| {
        // SAFETY: openpty receives valid writable output pointers and null optional parameters.
        let result = unsafe {
            libc::openpty(
                master,
                slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if result < 0 {
            let source = std::io::Error::last_os_error();
            return Err(source);
        }
        Ok(())
    };
    // SAFETY: a successful libc::openpty call transfers every distinct nonnegative output to this
    // closure; on failure the closure returns Err and both outputs transfer no ownership.
    unsafe { open_raw_pty_with(open) }
}
```

`open_pty_at_with` performs target preflight before invoking its opener; the fixed body above then
passes the opener's owned raw pair to `normalize_pty_pair_with`. `open_pty_at` remains exactly the
one forwarding expression shown in the fixed interface, with no branch, read, alternate opener or
duplicator, or other logic. Normalization obtains and retains the ordered F4e master/slave
scratches, then explicitly drops raw master followed by raw slave before the first stable map. It
maps master scratch to the master target with `dup2_to_owned` and immediately adopts only the
successful target, then does the same for slave scratch and slave target. The F4e preflight and
scratch checks prove distinct targets and `source != target`. Only after both stable target owners
exist does normalization drop master scratch followed by slave scratch. It then normalizes and
reads back the master, normalizes and reads back the slave, validates the slave with `isatty`, and
moves both stable owners into `StablePty`. Every failure unwinds the owners already acquired by
RAII; F4f has no numeric close, stale or duplicate owner, `ManuallyDrop`, `mem::forget`, close-error
report, ledger, `PtyFdOps`, `FixtureFailure`, raw fork, helper process, or process behavior.
The separately retained F4g-only declarations remain documentary future authority here: F4f does
not implement or compile them alongside its provisional opener-plus-duplicator seam.

The exact F4f error precedence is invalid/equal/overflow target preflight with zero opener or
duplicate calls, the immediate `openpty` OS primary with both opaque failure outputs ignored,
successful-call `InvalidPtyOutput`, existing scratch duplication/validation, `dup2-master`,
`dup2-slave`, the explicit master flag/readback sequence, the explicit slave sequence, and finally
`isatty-slave`. The exact new operation labels and `fd` meanings are:

- `openpty` with `fd: None`;
- `dup2-master` and `dup2-slave` with the corresponding source scratch fd;
- `fcntl(F_GETFL)-master`, `fcntl(F_SETFL)-master`, `fcntl(F_GETFD)-master`,
  `fcntl(F_SETFD)-master`, `fcntl(F_GETFL)-master-readback`, and
  `fcntl(F_GETFD)-master-readback`, each with the stable master fd;
- `fcntl(F_GETFL)-slave`, `fcntl(F_SETFL)-slave`, `fcntl(F_GETFD)-slave`,
  `fcntl(F_SETFD)-slave`, `fcntl(F_GETFL)-slave-readback`, and
  `fcntl(F_GETFD)-slave-readback`, each with the stable slave fd; and
- `isatty-slave` with the stable slave fd.

The existing `fcntl(F_DUPFD_CLOEXEC)` label and source-fd meaning remain unchanged. Every wrapper
snapshots errno on a negative libc return before another libc or cleanup call. The source spells
all six master operations and then all six slave operations literally—there is no end-label table,
loop, or `normalize_stable_end` helper. Per end the order is `F_GETFL`,
`F_SETFL(old & !O_NONBLOCK)`, `F_GETFD`, `F_SETFD(old | FD_CLOEXEC)`, `F_GETFL` readback, then
`F_GETFD` readback. Runtime readback returns the actual values and fabricates no mismatch errno;
the persistent test compares their semantics. `checked_isatty(fd, "isatty-slave")` freezes slave
validation.

Only under `cfg(test)`, instrument the entry of `dup2_to_owned`, `fcntl_get`, `fcntl_set`, and
`checked_isatty` with the fixed `ObservedPtyCall` vocabulary above. `record_pty_call` returns
`Ok(())` while disabled. While enabled it computes the zero-based ordinal from `calls.len()`, pushes
the attempted call, and returns `EIO` before libc when `fail_at == Some(ordinal)`; otherwise the
wrapper continues normally. Each wrapper maps an injected error to its existing exact
`FixtureError::PtyOperation` label and `fd` meaning. There is no production ops trait, label helper,
loop, state, or branch after cfg removal.

The test-only runner is exactly non-nesting and panic-clearing:

```rust
#[cfg(test)]
impl Drop for PtyCallProbeGuard {
    fn drop(&mut self) {
        PTY_CALL_PROBE.with(|slot| {
            let _ = slot.borrow_mut().take();
        });
    }
}

#[cfg(test)]
fn record_pty_call(call: ObservedPtyCall) -> Result<(), std::io::Error> {
    PTY_CALL_PROBE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(probe) = slot.as_mut() else {
            return Ok(());
        };
        let ordinal = probe.calls.len();
        probe.calls.push(call);
        if probe.fail_at == Some(ordinal) {
            Err(std::io::Error::from_raw_os_error(libc::EIO))
        } else {
            Ok(())
        }
    })
}

#[cfg(test)]
fn with_pty_call_probe<T>(
    fail_at: Option<usize>,
    run: impl FnOnce() -> T,
) -> (T, Vec<ObservedPtyCall>) {
    PTY_CALL_PROBE.with(|slot| {
        let mut slot = slot.borrow_mut();
        assert!(slot.is_none(), "PTY call probes may not nest");
        *slot = Some(PtyCallProbe {
            calls: Vec::new(),
            fail_at,
        });
    });
    let guard = PtyCallProbeGuard;
    let result = run();
    let calls = PTY_CALL_PROBE.with(|slot| {
        slot.borrow_mut()
            .take()
            .expect("PTY call probe remains installed")
            .calls
    });
    drop(guard);
    (result, calls)
}
```

Nesting is rejected before replacement. If `run` panics, the guard clears the installed probe and
the panic propagates unchanged. Add no `catch_unwind`, `UnwindSafe` bound, suppression, mutex,
global cross-thread state, or public helper. The Watchdog is a non-session-leader process-group leader created by
`run_bounded_capped`, so open cannot grant it a controlling terminal; only the later
SessionSupervisor `setsid`/`TIOCSCTTY` sequence may do that. The F4f real tests use controlled
targets `64/65`, never libtest's unrelated fd `3/4`; the production wrapper passes exactly `3/4`.

F4g replaces—not coexists with—the provisional F4f opener-plus-duplicator seam and
`FixtureError`-returning `open_pty_at` with the retained exact unsafe `PtyFdOps`, six-slot
`PtyFdLedger`, unsafe `open_pty_at_with_ops`, and unsafe `FixtureFailure`-returning `open_pty_at`
interface. Both raw-target entry functions require exclusive caller relinquishment, and every real
or test adapter is an `unsafe impl` of the per-method transfer contract. F4g activates
`FixtureFailure`, exactly six PTY cleanup stages named `RawMaster`, `RawSlave`, `MasterScratch`,
`SlaveScratch`, `StableMaster`, and `StableSlave`, and the armed ledger. The six names share no
common prefix or suffix, and neither this enum nor F4o's eleven-stage extension may use an
`allow`/`expect` for `clippy::enum_variant_names`. The ledger densely appends
actual owners: returned nonnegative master, distinct nonnegative slave, master scratch, slave
scratch, stable master, then stable slave, omitting any nonexistent observation before malformed-
Ok validation stops setup. Each entry carries its stage, so slave-only may be slot zero and equal
outputs arm once as raw master. Each close takes and disarms its entry before one call, including
`EINTR`; cleanup continues in slot order, and Drop is only an unreported fail-closed fallback after
normal paths explicitly drain.

After both scratch descriptors are armed, F4g explicitly attempts raw-master then raw-slave close
before the first stable map. Those close results are latched while setup continues because the
unsafe operations contract consumes each owner even on error. Stable master is armed only after
successful `dup2-master`; stable slave is armed only after successful `dup2-slave`. After both maps,
master scratch then slave scratch are explicitly closed, their failures are likewise latched, and
the unchanged explicit master flags/readbacks, slave flags/readbacks, and direct `isatty-slave`
validation run. A setup failure drains every still-armed slot. If any prior close failed but setup
otherwise completes, both stable slots are also drained before aggregation; only a completely clean
path may unsafely take the stable owners from the ledger into `StablePty`.

`aggregate_pty_failure(primary, cleanup)` is the only partition point. In F4g GREEN, a supplied
setup primary always becomes `FixtureFailure.primary` and the complete ordered close-failure vector
remains `cleanup`. With no setup primary and no cleanup it returns `None`. With no setup primary and
one or more close failures, F4g deliberately uses a provisional selector: remove the **last**
failed close, convert it to `FixtureError::Close { fd, source }`, and retain every preceding failure
as ordered cleanup. This no-primary partition is implementation authority but intentionally has no
passing F4g regression; F4h alone owns its causal correction.

The F4g GREEN body is compile-exactly:

```rust
fn aggregate_pty_failure(
    primary: Option<FixtureError>,
    mut cleanup: Vec<FixtureCleanupFailure>,
) -> Option<FixtureFailure> {
    if let Some(primary) = primary {
        return Some(FixtureFailure { primary, cleanup });
    }
    let promoted = cleanup.pop()?;
    let FixtureCleanupError::Close { fd, source } = promoted.source;
    Some(FixtureFailure {
        primary: FixtureError::Close { fd, source },
        cleanup,
    })
}
```

F4h adds one all-six, no-setup-primary test. At frozen F4g HEAD, its exact aggregate is stable-slave
close as primary plus the earlier five failures as cleanup. The test expects raw-master close as
primary plus the later five failures as cleanup, so the RED compares both the wrong primary and the
wrong cleanup partition. GREEN changes only the selector from last to first; it does not change
ledger acquisition, close attempts, continuation, or setup-primary precedence. F4g runtime proof
is limited to its enumerated setup-primary, stage-label, operation-order, continuation, trace, and
cleanup-vector mutations; its two setup-primary rows cannot kill a no-primary selector. F4h alone
owns causal runtime proof of the no-primary selector, promoted-entry removal, and changed primary
plus cleanup partition. Together the two slices prove those enumerated behaviors; neither retries
close or silently discards a cleanup failure.

Before fork, every transient pipe end and every mapping source is duplicated with
`fcntl(F_DUPFD_CLOEXEC, STABLE_FD_CEILING + 1)`, so every retained transient raw fd is strictly
above `8`. Original transient ends are closed once after normalization. Parent read ends are
normalized too, preventing an opposite end from colliding with a later stable `dup2` target. The
stable PTY slave remains owned by its parent; each child gets a distinct high duplicate, and Probe
stdin/stdout share that one high slave source.

The exact SessionSupervisor mapping and close arrays are:

```rust
[
    FdMapping { source: exec_error_write_source, target: EXEC_ERROR_FD },
    FdMapping { source: slave_source, target: PTY_SLAVE_FD },
    FdMapping { source: status_write_source, target: SUPERVISOR_STATUS_FD },
]

[
    libc::STDIN_FILENO,
    libc::STDOUT_FILENO,
    PTY_MASTER_FD,
    exec_error_write_source,
    slave_source,
    status_write_source,
    status_read,
    exec_error_read,
]
```

The exact Probe mapping and close arrays are:

```rust
[
    FdMapping { source: exec_error_write_source, target: EXEC_ERROR_FD },
    FdMapping { source: slave_source, target: libc::STDIN_FILENO },
    FdMapping { source: slave_source, target: libc::STDOUT_FILENO },
    FdMapping { source: control_write_source, target: PROBE_CONTROL_FD },
    FdMapping { source: release_read_source, target: PROBE_RELEASE_FD },
]

[
    PTY_SLAVE_FD,
    SUPERVISOR_STATUS_FD,
    exec_error_write_source,
    slave_source,
    control_write_source,
    release_read_source,
    control_read,
    exec_error_read,
    release_write,
]
```

Stderr fd `2` alone remains available for descendant diagnostics. No stable mapping target appears
in its own close list. Every source/opposite end occurs exactly once, and every source is greater
than `8`.

`PreparedArgvEnv::for_role` prebuilds `[executable, "protocol-v1", role selector, scenario
selector]`, the complete current environment as `key=value` C strings, and retained pointer arrays.
Interior NUL in any path/argv/environment component is a pre-fork `FixtureError::Spawn` with
`InvalidInput`. `argv_ptrs.len() == argv.len() + 1` and `env_ptrs.len() == env.len() + 1`; their
last entries are null, and every earlier pointer equals the corresponding retained `CString`'s
pointer. F4i adds no fd setup and no child method. F4j consumes `PreparedArgvEnv` plus a
`ChildSetup` to build the exact arrays above and rejects every supplied source/opposite fd at or
below `8`. The dedicated release pipe is part of that exact Probe setup, not a later topology
shortcut.

At the final F4s tree, the raw child orders are exactly:

```text
SessionSupervisor:
dup2(exec_error_source, 7)
-> fcntl(7, F_SETFD, FD_CLOEXEC)
-> dup2(slave_source, 4)
-> dup2(status_write_source, 5)
-> close exact list
-> setsid
-> ioctl(4, TIOCSCTTY, 0)
-> execve

Probe:
dup2(exec_error_source, 7)
-> fcntl(7, F_SETFD, FD_CLOEXEC)
-> setpgid(0, 0)
-> dup2(slave_source, 0)
-> dup2(slave_source, 1)
-> dup2(control_write_source, 6)
-> dup2(release_read_source, 8)
-> close exact list
-> execve
```

If the first `dup2` fails, capture errno immediately and report through the still-owned original
high `exec_error_source`. After that `dup2` succeeds, every failure—including `fcntl`, later
`dup2`, `setpgid`, `close`, `setsid`, `ioctl`, and `execve`—reports through stable fd `7`. F4j's
injected syscall-order seam asserts this otherwise hard-to-force first-`dup2` branch; F4p executes
the real later-failure branch against `ENOENT`. `FD_CLOEXEC` is set before any subsequent fallible
operation; F4s's qualified RED is the deliberate temporary omission of only that call in both
branches.

The child captures errno before any other operation and passes the signed `i32` into one
allocation-free writer. F4p adds only the exact optional dependency
`errno = { version = "=0.3.14", default-features = false, optional = true }` and changes the feature
to `native-signal-fixture = ["dep:errno"]`. On macOS `current_errno()` reads
`*libc::__error()` directly. On Linux it reads `errno::errno().0`; the locked 0.3.14 Unix source is
audited to `unsafe { Errno(*errno_location()) }`, with no allocation or lock. Marion declares no
errno ABI symbol. Any errno version change requires a new source audit of the exact post-fork body
before the version may change. Each failing libc call captures this signed value immediately,
before a branch, cleanup call, or any other libc operation.
The writer holds `(errno as i32).to_be_bytes()` in a four-byte stack array, loops on partial
`libc::write`, retries only `EINTR`, stops on zero/other error, and always calls `libc::_exit(127)`.
After raw fork there is no allocation, formatting, lock, environment iteration, Vec mutation,
Drop, panic, unwind, or Rust I/O. Immutable reads of prebuilt arrays/C strings and the listed libc
calls are the complete child program.

| Role | Retains after spawn/exec | Closes immediately | Never inherits |
| --- | --- | --- | --- |
| Outer | only the direct Watchdog `Child` and its stdout/stderr capture owned by `run_bounded_capped` | no fixture pipe end | PTY, Supervisor status, Probe control/release/exec-error |
| Watchdog | `PTY_MASTER_FD` as the sole master reader; Supervisor PID/`Child` equivalent; supervisor-status read; Supervisor exec-error read | PTY slave source, supervisor-status write source, Supervisor exec-error write source after raw fork | `SUPERVISOR_STATUS_FD`, `PROBE_CONTROL_FD`, `EXEC_ERROR_FD`, `PROBE_RELEASE_FD` stable ends |
| SessionSupervisor | `PTY_SLAVE_FD`; `SUPERVISOR_STATUS_FD` as sole status writer; Probe PID; Probe control read, release write, and exec-error read | Probe control writer, release reader, and exec-error writer sources after raw fork | PTY master and any Watchdog status read/write source |
| Probe | stdin/stdout from the slave; fd `6` sole typed control writer; fd `8` EOF-only release reader; fd `7` only until successful exec | original slave/control/release/exec-error sources after mapping | PTY master, `PTY_SLAVE_FD`, `SUPERVISOR_STATUS_FD`, all parent read/write opposites |

Watchdog opens the PTY and supervisor-status/exec-error CLOEXEC pipes. It retains the master as the
sole reader, while `PreparedExec` maps only slave/status-writer/exec-error-writer for
SessionSupervisor. SessionSupervisor creates fresh CLOEXEC Probe control, release, and exec-error
pipes. It retains `control_read`, `release_write`, and `exec_error_read`, closes every child-side
source after fork, and maps the Probe's control writer, release reader, exec-error writer, and slave
stdin/stdout. Probe explicitly closes inherited `SUPERVISOR_STATUS_FD`; SessionSupervisor never
inherits the PTY master. Thus fd `6` has exactly one typed-record writer, fd `8` has exactly one
release writer outside Probe, and neither pipe is repurposed.

F4q's Probe subchain does not claim F5's control EOF, foreground, or PTY-byte result. After the raw
child's error-first mapping and `setpgid(0, 0)`, the exec'd Probe verifies
`getpid() == getpgrp()`, writes typed `Role(Probe)` only to fd `6`, retains that writer, and calls
`await_probe_release_eof` only on fd `8` with the unchanged Probe deadline. That helper polls
`POLLIN | POLLHUP`, retries poll/read `EINTR` against the same absolute deadline, rejects
`POLLNVAL` as `FixtureError::Poll`, succeeds only on `read == 0`, and reports any byte as
`FixtureError::UnexpectedReleaseData`. F4n's causal real-pipe test closes only the release writer,
observes release EOF, then proves the separate typed control pair still carries `Role(Probe)`.

SessionSupervisor drains Probe exec-error before Probe control on every readiness tick. Only
zero-byte exec-error EOF followed by typed Role produces internal
`ProbeState::Phase(Phase::ExecStarted)`; Role while the writer remains open produces no state. It
verifies `getpgid(probe_pid) == probe_pid`, closes only `release_write`, and directly reaps Probe
while retaining `control_read`. On failure it first kills the verified Probe group (or Probe PID if
group verification never succeeded), then closes `release_write`, then reaps; it never closes fd
`6` to release Probe. F4 snapshots `probe_control_eof == false` without draining that retained
reader. F5a alone drains fd `6` after the exact Probe reap and changes the report to true; F5c moves
the same release close after `tcsetpgrp`. F4s sets CLOEXEC only on fd `7`; fd `6` and fd `8`
intentionally survive exec.

Watchdog drains Supervisor exec-error before status. It promotes ExecStarted only when Supervisor
exec-error EOF preceded the first status record; EOF caused by later child exit never
retroactively satisfies either proof. F4q's RED runs the real capped
Outer -> Watchdog -> SessionSupervisor scaffold. SessionSupervisor creates the actual Probe control
pipe and retains its read end, deliberately forks no Probe, disarms and closes the sole local writer
source, and drains that retained reader under the existing absolute deadline. Only the actual
`read == 0` arm may derive `probe_control_eof == true` and write exact
`FixtureRecord::ProbeControlEof(true)` bytes `MSF1 01 05 00000001 01` on fd `5`;
there is no direct `ScenarioReport` boolean assignment or fabricated frame. SessionSupervisor then
closes status and exits, and Watchdog decodes that tag-5 record before constructing the outer
`ScenarioReport`, then directly reaps that exact Supervisor without performing the final
status-reader EOF drain. The resulting admitted empty exec
state and observed booleans produce the valid frame
`MSF1 01 02 00000005 02 01 00 01 00`; after capped outcome, framing, scenario, Watchdog role,
actual control `read == 0`, typed status, exact Supervisor reap, and admitted-state checks, only
`assert!(!report.probe_control_eof)` fails.

F4q GREEN adds only the real Probe fork/exec subchain to that already-running scaffold. Probe owns
fd `6` and fd `8`, writes typed `Role(Probe)`, and remains blocked on the independent release EOF;
SessionSupervisor admits no success status until it has decoded that Role, verified the distinct
Probe group, closed only `release_write`, and directly reaped the exact Probe while retaining the
control reader. Its observation state therefore remains false because no fd-6 `read == 0` occurred;
it writes that actual state as exact `FixtureRecord::ProbeControlEof(false)` bytes
`MSF1 01 05 00000001 00` on fd `5`. Watchdog must decode that record before report construction;
it may not synthesize the report field from scenario, process status, missing bytes, or a default.
The resulting outer value is `probe_control_eof == false`, and the actual frame at that revision is
`MSF1 01 02 00000005 02 01 00 00 00`. The frozen Probe-subchain test accepts either admitted exec
state and does not freeze a `supervisor_status_eof` value or full frame that F4r/F4s intentionally
change.

F4r starts from that real chain. Its RED receives the typed tag-5 Probe-control EOF record and exact
Supervisor reap but deliberately does not drain the retained status reader to `read == 0`, so the
genuine frame remains `MSF1 01 02 00000005 02 01 00 00 00` and only the final
`assert!(report.supervisor_status_eof)` fails. GREEN adds only the bounded status-reader drain and
derives `supervisor_status_eof == true` locally from actual fd-5 `read == 0`, then emits
`MSF1 01 02 00000005 02 01 00 00 01`. It never receives, emits, or decodes a
`SupervisorStatusEof` record. The frozen status test asserts chain/control/status
invariants but explicitly accepts either empty states or exactly one ExecStarted state, so F4s can
rerun it unchanged. F4s then adds only fd `7` CLOEXEC and emits the final
`MSF1 01 02 00000005 02 01 01 00 01`. Watchdog alone writes every frame; no serialization is
mutated. The live milestones source-review and internally verify the distinct Probe group and
direct owner reaps but report `topology: None`; no F4 report field claims a PID, PGID, foreground
group, or reap.

Every role captures one start instant and derives the non-resetting `2/4/7/10/13` second phase,
Probe, Supervisor, Watchdog, and Outer ceilings; progress and EINTR never create a new deadline.
F4m introduces the compile-valid `DirectChildKind`, `DirectChild` (including its absolute
deadline), `DirectChildWait`, the wait/poll portion of `DirectChildOps`, and
`wait_direct_child_tick` before any owner wrapper.
Every fixture-owned child wait is exactly `waitpid(owned_pid, &mut status, WNOHANG)`: retry EINTR,
accept success only when the return equals the owned PID, and otherwise poll only that owner's
already-owned pipe fds for the remaining time. SessionSupervisor polls only Probe control and
Probe exec-error; Watchdog polls only PTY master, Supervisor status, and Supervisor exec-error.
The owner-fd slice must be nonempty; a zero-fd poll may not act as sleep. Probe itself never waits a
child.
Before each poll, compare `Instant::now()` to the unchanged absolute deadline; expiry is immediate.
Otherwise convert the remaining duration to milliseconds by ceiling, clamp it to
`1..=libc::c_int::MAX`, and check the absolute deadline again after poll returns. Poll EINTR retries
against that same deadline. An impossible positive waitpid result other than the requested PID is
an `InvalidData` `FixtureError::Waitpid` and never marks the child reaped.
There is no blocking `waitpid`, blocking `Child::wait`, zero-fd poll used as sleep, or timing sleep
inside the raw fixture roles. The existing public bounded runner's independently reviewed outer
wait implementation is not copied or refactored by F4.

F4n extends `DirectChildOps` with the fixed `read` method and adds only
`await_probe_release_eof_with_ops` plus `await_probe_release_eof`. Probe polls its dedicated fd `8`
for `POLLIN | POLLHUP`, rejects `POLLNVAL`, retries poll/read `EINTR` against the unchanged absolute
deadline, succeeds only on `read == 0`, and returns `UnexpectedReleaseData` for any byte. Its real
pipe proof closes only the release writer and then demonstrates that the independent typed fd-6
control pair still carries `Role(Probe)`; it never closes control, sends a release byte, or uses a
zero-fd poll as sleep.

F4o adds the `SupervisorProcess`, `ProbeProcess`, and `WatchdogChildren` owner wrappers and extends
F4g's existing `FixtureFailure` carrier in place with exactly `ProbeKill`, `ProbeReleaseClose`,
`ProbeWait`, `SupervisorSweep`, and `SupervisorWait`, plus exactly `Kill`, `Waitpid`, and
`ReapDeadline` beside Close. It retains the exact field-consuming primary-`Close` arm in the sole
classifier and changes only the two formerly irrefutable cleanup-source `FixtureCleanupError::Close`
destructures. The PTY aggregate receives the fixed exhaustive no-wildcard match so every new error
is warning-visible, and the companion failure helper receives the separate non-panicking cleanup
consumer. SessionSupervisor signals the
Probe group only after verifying `getpgid(probe_pid) == probe_pid`;
otherwise it signals the Probe PID. It alone waits Probe. On abnormal Watchdog cleanup, call the
existing `crate::run::kill_process_tree` while Supervisor ancestry still exists, then wait only the
direct Supervisor. Explicit cleanup sets `reaped = true` only after `waitpid` returns the exact PID.
Drop uses no fresh deadline and never pretends success: if still armed, it performs the locked kill,
makes an EINTR-only `waitpid(..., WNOHANG)` check, and calls `libc::abort()` if the exact child is
not reaped. Injectable child/wait operations prove the exact target, flags, counts, state change,
primary-plus-cleanup aggregation, and fail-closed Drop decision. F5 owns `tcsetpgrp`, temporary
`SIGTTOU` masking, foreground proof, and control/PTY separation; F6 owns adversarial parked-tree
containment.

F4k adds the smallest general public capture-limited sibling without changing existing callers:

```rust
pub fn run_bounded_capped(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<CommandOutput, crate::spawn::SpawnError>;
```

`run_bounded` keeps its exact signature and uncapped behavior. Both functions use the existing
spawn gate, process-group setup, timeout, ancestry sweep, reaping, and shared drain deadline.
For a capped stream, its drain allocates exactly `Vec::with_capacity(limit)`, appends no more than
`limit`, continues reading and discarding through EOF so a full pipe cannot block the child, and
sets a per-drain overflow bit on the first discarded byte. Limit zero stores zero bytes and marks
truncation only if a byte is observed. `CommandOutput.capture_truncated` is true if either stream
overflowed its configured limit or either drain missed natural EOF by the existing drain deadline.
The uncapped path retains the current full-capture semantics and existing tests.

F4l removes the integration target's manual `Command::spawn`, local `ChildOps`, direct-child
capture/wait loop, timing/readiness helpers, and `FixtureCapture`. It adds no public fixture wrapper,
no copied ancestry sweep, and no second acceptance helper. `launch_fixture` calls exactly:

```rust
let output = marion_supervisor::run::run_bounded_capped(
    &mut command,
    OUTER_BOUND,
    HEADER_BYTES + MAX_RECORD_BYTES + 1,
    MAX_STDERR_DIAGNOSTIC_BYTES,
)
.map_err(FixtureLaunchError::Run)?;
accept_fixture_capture(requested, output)
```

The sole integration-local `accept_fixture_capture` consumes public
`CommandOutput { stdout, stderr, code, signal, timed_out, capture_truncated }`. Before touching
stdout bytes it rejects, in exact order, `timed_out`, any signal, `code != Some(0)`, then
`capture_truncated`. The migrated outcome variants are exactly
`Timeout { stderr: Vec<u8> }`, `Signaled { signal: i32, stderr: Vec<u8> }`,
`NonSuccess { code: Option<i32>, stderr: Vec<u8> }`, and
`CaptureTruncated { stderr: Vec<u8> }`; `Run(crate::spawn::SpawnError)` preserves runner failure,
and protocol errors add the exact `InvalidBoolean { field: &'static str, value: u8 }` mirror.
Each outcome retains at most the locked 4096 stderr bytes; diagnostic rendering may be lossy, but
the stored bytes are not rewritten. Only a complete capture reaches one-record/scenario/protocol
decoding. Separate synthetic tests execute every precedence edge, and the migrated synthetic F4
mirror plus F3a-F3d process/reducer regressions all run—not merely compile.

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

- [ ] **F4a: Assign Role tag 3 only after migrating the unknown-tag sentinel.**

Begin only after reviewed F3d. First change every existing unknown-tag fixture and expectation from
literal tag `3` to literal tag `6`; update both `unknown_tag_precedes_outer_payload_validation` and
`binary_protocol_rejects_malformed_frames`, including every superseded tag-5 expectation to exact
`UnknownTag(6)`, then run each exact command and require one GREEN. This
is explicit test-data migration, not a behavioral RED and not a production change:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::unknown_tag_precedes_outer_payload_validation -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_rejects_malformed_frames -- --exact --nocapture
```

Next add `FixtureRecord::Role` and `role_record_codec_uses_tag_three`. The compiling RED encoder
deliberately maps `Role(Probe)` to role byte `2`; the one test reaches its literal frame assertion
and fails only because `MSF1 01 03 00000001 02` differs from the required final byte `03`. GREEN
uses the existing role-byte mapping, adds exact zero/extra/unknown-role decoder rows, and preserves
tag-6-before-length precedence.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::role_record_codec_uses_tag_three -- --exact --nocapture
```

Append exactly: `Native signal fixtures now encode and decode typed Role records at tag 3 after
moving every unknown-tag sentinel to unassigned tag 6; production remains dark and M3 remains
[partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: frame native fixture role records"
```

Freeze and obtain both required reviews before F4b.

- [ ] **F4b: Add only the typed ExecStarted ProbeState record.**

Add tag `4` and `probe_state_record_codec_uses_tag_four`; do not add ExecErrorEof, PTY, argv, fd,
or process behavior. The compiling RED branch encodes phase byte `0`; the test reaches its literal
frame assertion and fails only on `MSF1 01 04 00000002 01 00` versus final byte `01`. GREEN admits
only `ProbeState::Phase(Phase::ExecStarted)`, adds exact short/extra/unsupported-kind/unsupported-
phase decoder rows, exhaustively rejects the eight other declared `Phase` values plus `Stopped`,
`Continued`, `Exited`, and `Signaled` on encode with
`ProtocolError::UnsupportedProbeStateEncoding`, and removes the falsifying byte without assigning
any future wire discriminant.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::probe_state_record_codec_uses_tag_four -- --exact --nocapture
```

Append exactly: `Native signal fixtures now frame the typed ExecStarted ProbeState at tag 4 with
exact length and unsupported-state errors; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: frame native fixture exec-started states"
```

Freeze and obtain both reviews before F4c.

- [ ] **F4c: Frame the internal Probe-control EOF boolean at tag 5.**

Start from reviewed F4b and add only
`internal_probe_control_eof_records_use_tag_five_and_one_boolean_byte` plus the private
`FixtureRecord::ProbeControlEof(bool)` codec. The test hand-builds the exact false frame
`MSF1 01 05 00000001 00` and true frame `MSF1 01 05 00000001 01`; it encodes and decodes both
booleans, then asserts the pair of complete encoded frames with one final literal assertion. Its
compile-qualified RED temporarily emits tag `6` and permits that temporary tag only inside this
new variant's decoder, so both real encode/decode round trips and every earlier validation row in
the same test succeed before the final tuple assertion reports tag `6` rather than tag `5`. That
temporary alias is uncommitted RED scaffolding: do not claim the F4a unknown-tag regression while
it exists.

In the same test, use a literal table to cover the total one-byte payload domain: length zero is
the existing `ProtocolError::Truncated`; every length `2..=MAX_RECORD_BYTES` is
`ProtocolError::TrailingBytes { bytes: len - 1 }`; each sole value `2..=u8::MAX` is
`ProtocolError::InvalidBoolean { field: "probe_control_eof", value }`; and a declared outer length
above `MAX_RECORD_BYTES` retains F2's existing size error before allocation. These are the total
validation rows of one one-byte record codec, not independently shippable behaviors: no transport
consumer may land with only a partial length or value domain. The mutation table must demonstrate
that tag `6`, accepting length zero, reporting the wrong trailing count, or accepting any value
above `1` independently fails a named row before review.

Run the sole causal RED/GREEN command:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::internal_probe_control_eof_records_use_tag_five_and_one_boolean_byte -- --exact --nocapture
```

Qualified RED: compilation succeeds, exactly one helper-free unit test round-trips both boolean
variants, reaches its final exact-frame assertion, and fails only because both encoded tag bytes are
`6`, not `5`. A compile error, failure in a length/value row, ad hoc byte helper, process/thread,
timeout, earlier assertion, or zero selected tests is invalid evidence. GREEN changes only this
record's encoder/decoder to tag `5`, removes the temporary tag-6 alias so tag `6` is again
unassigned, and keeps all total length/value errors above. Remove the unused
`FixtureRecord::SupervisorStatusEof` variant in this same internal-transport commit: no consumer
exists, and Watchdog will derive status EOF only from local fd-5 `read == 0` in F4r.

Rerun the unchanged command for exactly one pass, then rerun the unchanged F4a sentinel/Role and
F4b ProbeState regressions plus the full codec:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::unknown_tag_precedes_outer_payload_validation -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_rejects_malformed_frames -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::role_record_codec_uses_tag_three -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::probe_state_record_codec_uses_tag_four -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests -- --test-threads=1
```

Append exactly: `Native signal fixtures now frame both Probe-control EOF values as a total
one-byte tag-5 internal record after moving the unknown sentinel to tag 6; Supervisor-status EOF
remains a local fd-5 observation, production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: frame native fixture control-eof records"
```

Freeze and obtain both reviews before F4d.

- [ ] **F4d: Add only the five-byte ExecErrorEof report codec and integration mirror.**

Add selector `exec-error-eof`, scenario `0x02`, reserved `FdTopology = 0x03`, scenario-first tag-2
decoding, exact encoder predicates, and the mirrored integration errors. The compiling RED branch
encodes `all_exec_error_eof = 0` for an otherwise exact report whose states contain only
`Phase(ExecStarted)`; `exec_error_eof_report_codec_uses_exact_five_byte_payload` reaches its sole
literal assertion and differs only on the exec byte. GREEN derives that byte from exactly empty
states versus exactly one ExecStarted state and adds the short/extra/unknown-role/unknown-scenario/
three-invalid-boolean/admitted-shape matrices. The admitted-shape table rejects every other report
field and locks the full Cartesian product of the two exact state shapes with both
`probe_control_eof` and `supervisor_status_eof` values: literal payloads `02 01 00 00 00`,
`02 01 00 00 01`, `02 01 00 01 00`, `02 01 00 01 01`, `02 01 01 00 00`,
`02 01 01 00 01`, `02 01 01 01 00`, and `02 01 01 01 01`.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::exec_error_eof_report_codec_uses_exact_five_byte_payload -- --exact --nocapture
```

Add `launcher_acceptance_decodes_exec_error_eof_report` against the current synthetic successful
`FixtureCapture`; it launches no process and asserts the exact report mapping for both values of
`probe_control_eof` plus all three mirrored `InvalidBoolean` fields. Run it plus the full codec
suite:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_decodes_exec_error_eof_report -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests -- --test-threads=1
```

Append exactly: `Native signal fixtures now frame the exact five-byte ExecErrorEof report with
scenario-first typed boolean validation; no process topology changed, production remains dark, and
M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs \
  crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: frame native fixture exec-error reports"
```

Freeze and obtain both reviews before F4e.

- [ ] **F4e: Allocate collision-safe PTY scratch descriptors without normalizing stable fds.**

Add `PtyTargets`, the checked scratch-minimum planner, the pure returned-fd validator, and only the
real duplicate success path above. The serialized table-valued causal test relinquishes disposable
fds `64..=67`, duplicates two real sources with targets `64/65`, and records both minimums. The
compiling RED closes the first scratch before the second `fcntl`, so both calls receive minimum `66`
and both return `66`; the test reaches its final observation and differs only at
`scratch == [66, 66]` versus `[66, 67]`. GREEN retains the first scratch through the second call.
The same final table locks minima `[66, 66]`, feeds injected returned value `65` only through the
pure validator and rejects it before `dup2`, rejects negative/equal targets, and records
`c_int::MAX` as typed overflow before any fd operation. The retained future `PtyFdOps` and
`FixtureFailure` authority does not enter source until F4g; this slice does not set stable flags or
run a raw child.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_scratch_allocation_avoids_targets_and_stable_ceiling -- --exact --nocapture --test-threads=1
```

Append exactly: `Native signal fixtures now retain distinct collision-safe PTY scratch descriptors
above the stable-fd ceiling with checked target overflow; stable normalization is still pending,
production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: allocate native fixture pty scratch fds"
```

Freeze and obtain both reviews before F4f.

- [ ] **F4f: Normalize the portable PTY pair as blocking and CLOEXEC.**

The original F4f implementation remains the one counted Task 1 slice with exact subject
`test: normalize native fixture pty fds`; Task 1 remains thirty-one implementation microcommits.
Commit `c900b3f` is not READY because its failed-`openpty` ownership assumption and call-site proof
need this reviewed safety repair. Begin the repair only from the frozen docs-authority correction
based on that exact commit. Both docs corrections and the source-fix follow-up are corrections
outside the already-frozen implementation count; none creates another F4 phase.
The first docs-only correction uses exact subject
`docs: correct native fixture openpty failure ownership`; it changes only this plan and
`MILESTONES.md` and moves no marker. Its opener-seam safety correction uses exact subject
`docs: mark native fixture PTY opener seam unsafe`, again changes only this plan and
`MILESTONES.md`, and moves no marker. Both must be frozen and independently reviewed before source
work.

The separately fixed future F4g-only replacement block is not F4f implementation scope. At F4f
HEAD only the provisional opener-plus-duplicator seams below and the `FixtureError`-returning
`open_pty_at` exist in source; no `PtyFdOps`, `open_pty_at_with_ops`, `FixtureFailure`-returning
`open_pty_at`, cleanup ledger, or F4g behavior enters early.

Repair only the fixed private F4f surface above: keep `StablePty`, `OpenPtyOutcome`,
`InvalidPtyOutput`, successful `adopt_openpty_outputs`, direct `dup2`/`fcntl`/`isatty` wrappers,
`normalize_pty_pair_with`, `open_pty_at_with`, and the exact one-expression `open_pty_at`; add only
the failure-no-op adopter branch, unsafe `open_raw_pty_with`, and private cfg(test) call probe.
Retain the existing `#[cfg_attr(not(test), allow(dead_code))]` only where already authorized. `FdIdentity`,
`ObservedPtyCall`, probe state/guard/injector/runner, and reservation helpers are `#[cfg(test)]`.
Add no module-wide
`allow`/`expect`, test suppression, Cargo or `lib.rs` cfg change, design-spec edit, or public item;
the fixture stays private under its existing admitted macOS/Linux, architecture,
`target_has_atomic`, and feature gate.

Keep the single persistent test
`portable_pty_pair_is_blocking_cloexec_and_normalized`; the source-module test count remains 19.
Its causal safety rows call `adopt_openpty_outputs(OpenPtyOutcome::Failure, ...)` with exactly
`(-1,-1)`, `(master_fd,-1)`, `(-1,slave_fd)`, two distinct nonnegative fds, and one equal
nonnegative fd. Create each nonnegative sentinel as a real `/dev/null` `File` and transfer only its
integer with `IntoRawFd`. Require `Ok(None)`, then immediately prove every distinct sentinel remains
open with `F_GETFD`. Only after that proof reconstruct exactly one owner per distinct fd with
`File::from_raw_fd` and drop it; never reconstruct `-1`, and reconstruct the equal row once.

Preserve every existing Success row. A valid success returns ordered, still-open owners and those
fds become `EBADF` only after the returned owners drop. A successful call with either negative
output or equal outputs returns exact `InvalidPtyOutput { master, slave }` after adopting and
closing each distinct nonnegative successfully transferred output once. Directly call
`dup2_to_owned(-1, 64, operation)` for `dup2-master` and `dup2-slave`, `fcntl_get`/`fcntl_set` on
fd `-1` for all twelve initial/readback labels, and
`checked_isatty(-1, "isatty-slave")`; every row must preserve the exact label, `fd: Some(-1)`, and
`source.raw_os_error() == Some(libc::EBADF)`.

The safety repair's causal order is fixed. First land and review this docs-only authority
correction. In the later source fix, change only the five Failure expectations above and run the
ordinary focused command against unchanged `c900b3f` production. A credible RED selects exactly one
test and reports `0 passed; 1 failed` because at least the master-only sentinel is `EBADF`/closed
where the corrected contract requires it open. Do not add unsafe `open_raw_pty_with` injection, outer-
preflight counters, the call probe, or trace rows before capturing that RED.

Minimal GREEN changes the adopter's Failure path to the immediate `Ok(None)` branch and adds only
the unsafe `open_raw_pty_with` forwarding required to keep the real error route compile-readable
and the Failure branch production-reachable. Run both focused commands and require
`1 passed; 0 failed`:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::portable_pty_pair_is_blocking_cloexec_and_normalized -- --exact --nocapture --test-threads=1
env RUSTFLAGS="-D warnings" cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::portable_pty_pair_is_blocking_cloexec_and_normalized -- --exact --nocapture --test-threads=1
```

After GREEN, exercise the real error route through an explicit
`unsafe { open_raw_pty_with(...) }` call. Its local SAFETY justification states that this injected
opener returns `Err`, so neither written sentinel transfers ownership and both outputs are ignored.
The opener writes two distinct real `/dev/null` sentinel raw fds into the mutable outputs, then
returns `Err(std::io::Error::from_raw_os_error(libc::EIO))`. Require exact
`PtyOperation { operation: "openpty", fd: None, source }` with
`source.raw_os_error() == Some(libc::EIO)`, prove both sentinels remain open, then reconstruct/drop
each exactly once. Together with the five direct rows this proves the production error route ignores
empty, one-sided, distinct, and equal failure shapes while preserving the `openpty` primary.

Also mirror the F4e target table through outer `open_pty_at_with`, not only the scratch allocator.
Invalid rows `(-1,65)`, `(64,-1)`, `(64,64)`, `(-1,c_int::MAX)`, and
`(c_int::MAX,c_int::MAX)` must return exact `InvalidPtyTargets`; overflow rows
`(c_int::MAX,65)` and `(64,c_int::MAX)` must return exact `StableFdOverflow` with ceiling
`STABLE_FD_CEILING`. In all seven rows the opener count and duplicator count remain zero; each
closure increments its counter and then panics if reached. This locks `pty_targets` before either
side effect.

Use this test-only identity shape and obtain it only from a successful `libc::fstat`; cast the
observed `st_dev`, `st_ino`, and `st_rdev` into the fields rather than hard-coding platform values:

```rust
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FdIdentity {
    device: u64,
    inode: u64,
    rdevice: u64,
}
```

The test-only `reserve_64_through_67` owns one `/dev/null` source whose fd is asserted below `64`,
calls the existing real `F_DUPFD_CLOEXEC` wrapper with exact minima `64`, `65`, `66`, and `67`,
requires those exact returned fds, and retains all four `OwnedFd`s. It performs no numeric close or
`dup2`. Holding all four reservations across `open_raw_pty` and dropping them immediately before
the alias duplicates is a mandatory source-order review gate; do not claim that early reservation
release is mutation-killed.

The causal forced-alias row comes first. Keep reservations `64..=67` live across one real
`open_raw_pty` and prove the returned raw descriptors are distinct and outside that range. Drop the
reservations, perform no intervening fd allocation, duplicate real raw master with minimum `64`
into owned fd `64` and real raw slave with minimum `65` into owned fd `65`, capture their ordered
identities, and drop the original raw owners. Pass aliases `64/65` directly to
`normalize_pty_pair_with`. Its recording duplicator records exact sources `[64, 65]` and minima
`[66, 66]`; for each source it first obtains the current status flags, sets
`old | O_NONBLOCK`, records the forced flags and identity, and then calls real
`duplicate_cloexec`, producing ordered scratch owners `66/67`. After normalization returns, prove
both scratch fds are `EBADF`. The causal assertion's exact type-correct final tuple, with slave
CLOEXEC last, is:

```rust
(
    master_fd,
    slave_fd,
    master_identity,
    slave_identity,
    master_getfl,
    slave_getfl,
    isatty_slave,
    master_cloexec,
    slave_cloexec,
) == (
    64,
    65,
    raw_master_identity,
    raw_slave_identity,
    forced_master & !libc::O_NONBLOCK,
    forced_slave & !libc::O_NONBLOCK,
    1,
    true,
    true,
)
```

Drop the returned `StablePty` and prove fds `64/65` are `EBADF`. Preserve the original F4f causal
slave-CLOEXEC RED/GREEN evidence and its complete final tuple; this safety follow-up does not replay
or replace that already-counted implementation slice.

After the safety GREEN, install `with_pty_call_probe(None, ...)` around the existing fresh-real-PTY
forced-alias normalization row. Preserve its identity/blocking/CLOEXEC/isatty and raw/scratch/stable
close assertions, and additionally require exactly this 15-attempt vector with no extra call:

```rust
[
    ObservedPtyCall::Dup2 {
        operation: "dup2-master",
        source: 66,
        target: 64,
    },
    ObservedPtyCall::Dup2 {
        operation: "dup2-slave",
        source: 67,
        target: 65,
    },
    ObservedPtyCall::FcntlGet {
        operation: "fcntl(F_GETFL)-master",
        fd: 64,
        command: libc::F_GETFL,
    },
    ObservedPtyCall::FcntlSet {
        operation: "fcntl(F_SETFL)-master",
        fd: 64,
        command: libc::F_SETFL,
        value: forced_flags[0] & !libc::O_NONBLOCK,
    },
    ObservedPtyCall::FcntlGet {
        operation: "fcntl(F_GETFD)-master",
        fd: 64,
        command: libc::F_GETFD,
    },
    ObservedPtyCall::FcntlSet {
        operation: "fcntl(F_SETFD)-master",
        fd: 64,
        command: libc::F_SETFD,
        value: libc::FD_CLOEXEC,
    },
    ObservedPtyCall::FcntlGet {
        operation: "fcntl(F_GETFL)-master-readback",
        fd: 64,
        command: libc::F_GETFL,
    },
    ObservedPtyCall::FcntlGet {
        operation: "fcntl(F_GETFD)-master-readback",
        fd: 64,
        command: libc::F_GETFD,
    },
    ObservedPtyCall::FcntlGet {
        operation: "fcntl(F_GETFL)-slave",
        fd: 65,
        command: libc::F_GETFL,
    },
    ObservedPtyCall::FcntlSet {
        operation: "fcntl(F_SETFL)-slave",
        fd: 65,
        command: libc::F_SETFL,
        value: forced_flags[1] & !libc::O_NONBLOCK,
    },
    ObservedPtyCall::FcntlGet {
        operation: "fcntl(F_GETFD)-slave",
        fd: 65,
        command: libc::F_GETFD,
    },
    ObservedPtyCall::FcntlSet {
        operation: "fcntl(F_SETFD)-slave",
        fd: 65,
        command: libc::F_SETFD,
        value: libc::FD_CLOEXEC,
    },
    ObservedPtyCall::FcntlGet {
        operation: "fcntl(F_GETFL)-slave-readback",
        fd: 65,
        command: libc::F_GETFL,
    },
    ObservedPtyCall::FcntlGet {
        operation: "fcntl(F_GETFD)-slave-readback",
        fd: 65,
        command: libc::F_GETFD,
    },
    ObservedPtyCall::Isatty {
        operation: "isatty-slave",
        fd: 65,
    },
]
```

The two `dup2` targets are distinct, so their pre-`F_SETFD` descriptor flags are zero and both
exact set values are `libc::FD_CLOEXEC`. Rerun the ordinary and warning-focused commands after this
success-trace block and require `1 passed; 0 failed` each.

Then run 15 fresh real-PTY forced-alias rows, one per `fail_at` ordinal `0..=14`. Before each real
open, reserve `64..=67` so raw outputs cannot occupy the deterministic range; release reservations,
create exact `64/65` aliases and exact `66/67` scratches as in the causal row, and normalize under
the probe. Every row must return the existing `PtyOperation` with `EIO`, record exactly the literal
success-trace prefix through and including the failing attempt (`ordinal + 1` calls), execute no
later attempt, and leave fds `64`, `65`, `66`, and `67` as `EBADF` after RAII unwind. Any separately
retained raw source or scratch integer is also closed exactly once. The exact ordinal map is:

| Ordinal | Exact operation | Exact `fd` |
| ---: | --- | --- |
| 0 | `dup2-master` | `Some(66)` |
| 1 | `dup2-slave` | `Some(67)` |
| 2 | `fcntl(F_GETFL)-master` | `Some(64)` |
| 3 | `fcntl(F_SETFL)-master` | `Some(64)` |
| 4 | `fcntl(F_GETFD)-master` | `Some(64)` |
| 5 | `fcntl(F_SETFD)-master` | `Some(64)` |
| 6 | `fcntl(F_GETFL)-master-readback` | `Some(64)` |
| 7 | `fcntl(F_GETFD)-master-readback` | `Some(64)` |
| 8 | `fcntl(F_GETFL)-slave` | `Some(65)` |
| 9 | `fcntl(F_SETFL)-slave` | `Some(65)` |
| 10 | `fcntl(F_GETFD)-slave` | `Some(65)` |
| 11 | `fcntl(F_SETFD)-slave` | `Some(65)` |
| 12 | `fcntl(F_GETFL)-slave-readback` | `Some(65)` |
| 13 | `fcntl(F_GETFD)-slave-readback` | `Some(65)` |
| 14 | `isatty-slave` | `Some(65)` |

For every ordinal require `source.raw_os_error() == Some(libc::EIO)`. Preserve the direct invalid-
fd `EBADF` table: it proves wrapper errno mapping independently, while the success/fault traces
prove every actual normalization call site and first-error stop.

After GREEN, add the separate composition proof. Again hold reservations `64..=67` across one real
`open_raw_pty`, capture the ordered raw fds and identities, and only then drop the reservations.
Move that exact pair once through
`open_pty_at_with(64, 65, move || Ok(raw), recording_duplicate)`. The duplicator calls real
`duplicate_cloexec` while recording ordered source fds, source identities, minima, and returned
scratches. Assert sources `[raw_master_fd, raw_slave_fd]`, identities
`[raw_master_identity, raw_slave_identity]`, minima `[66, 66]`, returned scratches `[66, 67]` and
closed after return, stable fds `[64, 65]`, and same-order stable identities. Its complete
type-correct tuple is:

```rust
(
    master_fd,
    slave_fd,
    master_identity != slave_identity,
    master_getfl & libc::O_NONBLOCK,
    slave_getfl & libc::O_NONBLOCK,
    isatty_slave,
    master_cloexec,
    slave_cloexec,
) == (64, 65, true, 0, 0, 1, true, true)
```

Drop the stable pair and prove `64/65` are `EBADF`. Source review separately confirms
`open_pty_at` remains the exact forwarding expression and the reservations remain live across each
real open; those two source-order facts are not replaced by a false mutation claim.

Run every mutation below under the unchanged cfg(test) warning command. Each mutation must compile,
fail at its intended assertion, be restored immediately, and return the focused test to
`1 passed; 0 failed`:

1. Re-add master failure-output adoption/close.
2. Independently re-add slave failure-output adoption/close.
3. Move `open()` before `pty_targets`.
4. Mutate the `dup2-master` label, source, or target.
5. Mutate the `dup2-slave` label, source, or target.
6. Mutate each master initial `F_GETFL`/`F_SETFL`/`F_GETFD`/`F_SETFD` label, fd, command, or value.
7. Delete the master `F_GETFL` readback.
8. Delete the master `F_GETFD` readback.
9. Mutate each corresponding slave initial call.
10. Delete the slave `F_GETFL` readback.
11. Delete the slave `F_GETFD` readback.
12. Swap adjacent normalization attempts, including master/slave ordering and each readback pair.
13. Swallow or continue after one injected wrapper `EIO`.
14. Mutate the `isatty-slave` label or fd.
15. Bypass any one wrapper with direct libc.
16. Swap raw master/slave or bypass scratch normalization.

The five sentinel rows kill mutations 1/2; seven zero-call rows kill 3; the literal trace kills
4-12 and 14-16; ordinal `EIO` rows kill swallowed-error/error-fd/precedence changes. Reservation
lifetime remains source-reviewed supporting evidence, not a required mutation. Preserve the
existing success/composition tuple that kills raw-order and scratch-bypass changes. Successful-call
`InvalidPtyOutput`, errno capture, owner-drop order, blocking/CLOEXEC, stable-field order, and
scratch-release evidence from the original F4f authority remain required. F4f adds no cleanup
aggregation or process behavior; F4g alone activates the retained unsafe `PtyFdOps`/
`FixtureFailure` replacement interface, unsafe target-slot entry functions, fixed six-slot ledger,
setup-primary preservation, and provisional last-close no-primary partition. F4h alone changes
that selector to the first close. F4g removes the provisional F4f seams when it activates that
interface; the two versions never coexist.

From the final milestone-edited tree, run the ordinary focused command as well as the warning form,
the unchanged F4e scratch proof, all exact F4a-F4d/protocol regressions, the full source and
integration targets, and scoped quality gates:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::portable_pty_pair_is_blocking_cloexec_and_normalized -- --exact --nocapture --test-threads=1
env RUSTFLAGS="-D warnings" cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::portable_pty_pair_is_blocking_cloexec_and_normalized -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_scratch_allocation_avoids_targets_and_stable_ceiling -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::exec_error_eof_report_codec_uses_exact_five_byte_payload -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::internal_probe_control_eof_records_use_tag_five_and_one_boolean_byte -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::probe_state_record_codec_uses_tag_four -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::role_record_codec_uses_tag_three -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::unknown_tag_precedes_outer_payload_validation -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_round_trips_the_exact_record_size_boundary -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_rejects_malformed_frames -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests -- --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e -- --test-threads=1
cargo clippy -p marion-supervisor --locked --features native-signal-fixture --lib -- -D warnings
cargo check -p marion-supervisor --locked --features native-signal-fixture --lib
cargo check -p marion-supervisor --locked --lib
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

Expected final counts are exactly `19 passed; 0 failed; 681 filtered out` for the private source
module and `13 passed; 0 failed` for `native-signal-e2e`. Do not claim all-target Clippy or check
cleanliness; the known unrelated base failures remain outside F4f. Inspect the final diff for exact
source-plus-milestone scope; opaque/unowned failure outputs; success-only transfer and exact
`InvalidPtyOutput` cleanup; immediate real errno snapshot; seven-row outer preflight; private
cfg(test)-only probe/guard/injector; exact 15-call success trace and 15 `EIO` prefixes; every prior
owner/identity/blocking/CLOEXEC/isatty assertion; and absence of F4g/F4h behavior.

The counted F4f commit retains its exact historical milestone sentence and subject
`test: normalize native fixture pty fds`; do not rewrite either. For this safety repair append
exactly:

```text
**Native signal fixture PTY ownership-proof hardening in this commit moves no milestone marker.** Failed openpty outputs are now ignored rather than adopted, and test-only counters plus fault traces lock outer preflight and every normalization attempt without transactional cleanup or process behavior; production remains dark, and M3 remains `[partial]`.
```

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "fix: harden native fixture pty ownership proof"
```

Freeze and obtain both reviews before F4g.

- [ ] **F4g: Preserve an existing PTY setup primary while appending every close failure.**

Only now replace the provisional F4f `normalize_pty_pair_with` duplicator seam,
`open_pty_at_with` opener-plus-duplicator seam, and
`open_pty_at -> Result<StablePty, FixtureError>` with the retained exact future F4g-only unsafe
`PtyFdOps`, six-slot `PtyFdLedger`, unsafe `open_pty_at_with_ops`, and unsafe
`open_pty_at -> Result<StablePty, FixtureFailure>` interface. Activate the fixed
`FixtureFailure` carrier, PTY cleanup stages/errors, `aggregate_pty_failure`, real unsafe adapter,
and armed acquisition ledger in this same phase; do not retain a provisional F4f seam as an
overload, adapter, or suppression. Preserve `#[cfg_attr(not(test), allow(dead_code))]` immediately
on the unused-until-later unsafe `open_pty_at`, keep every other item private, and add no Cargo/lib
cfg or public surface. Through both F4g and F4h, `FixtureCleanupStage` has exactly the six PTY
variants `RawMaster`, `RawSlave`, `MasterScratch`, `SlaveScratch`, `StableMaster`, and
`StableSlave`, and `FixtureCleanupError` has solely `Close { fd, source }`; F4o alone adds process
vocabulary. Those six stage names have no common prefix or suffix. Source and exact-diff review
plus the feature-library Clippy `-D warnings` gate must reject any
`clippy::enum_variant_names` diagnostic; do not add an `allow` or `expect` for that lint.

In this same F4g slice, move the current inline `FixtureError` exit match into the retained exact
`fixture_error_exit_code(error: FixtureError) -> i32` body, including the consumed Protocol
payload and the exit-70 grouped PTY arm ending at `PtyOperation`. Add the exact separate
`FixtureError::Close { fd: _fd, source: _source } => 70,` arm so both typed primary-close fields are
consumed. Add the exact companion `fixture_failure_exit_code(failure: FixtureFailure) -> i32` body
from the future-interface block; it separately consumes typed cleanup fields and delegates only the
primary to `fixture_error_exit_code`, so no second classifier is introduced. Change `run_role` and
`watchdog_main` to `Result<(), FixtureFailure>`, and wrap each pre-existing primary-only role error
with an empty cleanup vector. The post-validation `main` match calls
`fixture_failure_exit_code(failure)` on `Err`; invalid argv remains a silent pre-dispatch exit 64,
`Ok(())` remains exit 0, and Watchdog write/flush failure remains its immediate exit 74. The helper
binary and doc-hidden wrapper do not change. Cleanup is exhaustively consumed only for private
field-use/warning cleanliness and has no output, log, diagnostic, or exit-code influence; add no
suppression. Source and exact-diff review reject every active primary-`Close` arm that replaces the
two explicit field bindings with a rest wildcard.

Migrate every assertion in the existing
`portable_pty_pair_is_blocking_cloexec_and_normalized` test explicitly through the replacement
interface. Replace the deleted Failure-adopter table with the sole `openpty` Err path plus four
end-to-end malformed-Ok rows; no F4g test calls an adopter or helper. The Err adapter returns only
`Err(EIO)`, the exact `openpty` primary wins, and no later PTY operation occurs. Source review—not
a behavioral output-reading mutation—proves that neither the libc nor test adapter reads failed
local outputs and that no `into_raw_fd` occurs on Err.

Each malformed-Ok row calls the real `open_pty_at_with_ops` state machine with ownership-valid
inputs: both-negative has no owner; master-only moves one real owner into `(master, -1)`; slave-only
moves one real owner into `(-1, slave)`; and equal moves one real owner once into `(fd, fd)`. The
adapter performs `into_raw_fd` only in the branch returning `Ok` and retains no owner afterward.
Setup immediately arms every actual distinct nonnegative observation in master-then-distinct-slave
order before validating. Require exact `InvalidPtyOutput { master, slave }` as primary, slot zero
for the sole slave in the slave-only row, one raw-master entry for the equal row, and no entry for
both-negative. Script a physical one-shot close followed by typed `EIO`/`EINTR` returns in the
one-owner rows; require the corresponding one-entry `FixtureCleanupError::Close` vector and
`EBADF` for the consumed integer. No close runs for both-negative. A distinct nonnegative real PTY
pair is valid—not another invalid shape—and must continue through the complete blocking/CLOEXEC/
identity normalization assertions.

All real PTY pair rows call `LibcPtyFdOps::openpty` directly through the same replacement
interface; do not add `open_real_pty_pair` or any success adopter.
Migrate the direct invalid-fd rows to the real `LibcPtyFdOps` methods and retain their `EBADF`
results; the outer literal call-site probe retains the exact operation-label/fd/error mapping.
The seven target-preflight rows use an unsafe-impl counting adapter and prove rejected inputs invoke
neither `openpty` nor duplication; their unsafe call comments state that rejected inputs acquire no
target ownership. The existing real forced-alias identity/blocking/CLOEXEC/isatty tuple, exact
15-attempt trace, 15 ordinal `EIO` prefixes, scratch/raw/stable closure assertions, and master/slave
order all remain executable. Any adapter method that reports an ownership-producing success must
perform the corresponding real descriptor operation and transfer that real owner. Injected
`openpty`, duplicate, or `dup2` errors transfer nothing; an injected close error first consumes the
real descriptor with exactly one real close and then returns the scripted error. Do not use fake
integers on an ownership-success path.

Add the single persistent test
`pty_cleanup_preserves_setup_primary_and_appends_every_close_failure`. Its causal row A reserves
`64..=67` across one real PTY open, then releases those reservations before an explicit unsafe
`open_pty_at_with_ops(64, 65, &mut ops)` call whose comment proves both target slots are empty and
no retained owner or alias can later close them. The unsafe-impl adapter temporarily owns that exact
preopened real pair and its `openpty` success takes both owners, calls `into_raw_fd` only while
constructing `Ok((master, slave))`, and retains neither owner; it does not allocate another PTY.
The adapter performs real success transfers and records every stage.
Scratch creation yields real owners `66/67`; raw-master and raw-slave close
both succeed before the first map; `dup2-master` succeeds and arms stable-master `64`; injected
`dup2-slave` returns `EIO` before libc, so stable-slave is never armed. Rollback close failures are
exactly these three ordered entries, with one attempted real close each:

```text
MasterScratch fd 66 EIO
SlaveScratch  fd 67 EINTR
StableMaster  fd 64 EIO
```

The compiling RED deliberately routes nonempty cleanup through the first-close promotion even when
a setup primary exists. It therefore reaches the final aggregate assertion with reachable
`FixtureError::Close { fd: 66, source: EIO }` as primary and the later two failures as cleanup,
instead of the required exact `FixtureError::PtyOperation { operation: "dup2-slave", fd: Some(67),
source: EIO }` primary plus all three cleanup failures. Raw-master is not a valid RED primary: both
raw slots were successfully closed and disarmed before `dup2-slave` failed. GREEN changes only
`aggregate_pty_failure` precedence so `Some(primary)` returns that original setup error plus the
complete cleanup vector. The unchanged command must become `1 passed; 0 failed`.

After GREEN, add row B to the same test. Again reserve `64..=67` across a real open and use explicit
unsafe target relinquishment. Both real scratch descriptors and both stable maps succeed; raw
close, then scratch close, each consume their entries once while returning the scripted failures.
Inject the later setup primary at exact `fcntl(F_GETFL)-master`/fd `64` with `EIO`; rollback then
closes both armed stable slots. Require this exact six-stage failure order, with actual raw fd
values captured from the row and deterministic scratch/stable values:

```text
RawMaster      raw_master EIO
RawSlave       raw_slave  EINTR
MasterScratch  66         EIO
SlaveScratch   67         EINTR
StableMaster   64         EIO
StableSlave    65         EINTR
```

Row B expects the exact master-GETFL setup primary plus all six cleanup failures. It proves raw
close failures are latched while both maps still execute, scratch close failures are latched while
flag setup begins, stable slots are armed only after their successful maps, and every descriptor is
`EBADF` after unwind. Across both rows assert the literal operation trace, exact stage/fd/errno
vectors, one close call per stage, no retry after `EINTR`, continuation after every close error,
raw close attempts before the first map, stable-slave absence in row A, stable-slave presence in
row B, and no owner left in the ledger. `Drop` is source-reviewed as panic-only fallback and is not
used to produce normal-path evidence.

Keep the implementation count fixed by adding classifier assertions inside that same persistent
test, not another `#[test]`. Table-test the exact F4g `FixtureError` set: `InvalidRole` maps to
`64`; `Protocol`, `InvalidPtyTargets`, `StableFdOverflow`, `InvalidScratchFd`, `InvalidPtyOutput`,
`PtyOperation`, and `Close` each map to `70`. The sole classifier uses the exact separate
`FixtureError::Close { fd: _fd, source: _source } => 70,` arm; both primary fields must remain
explicitly consumed. For separate consumed `FixtureFailure` values, prove that empty versus
nonempty typed PTY cleanup leaves the primary's exit code unchanged, including an `InvalidRole`
primary with cleanup still returning `64` and a PTY setup primary with cleanup still returning
`70`. Source/diff review confirms the companion cleanup loop has no output, logging, diagnostic,
exit-code branch, wildcard, or lint suppression and that no second classifier exists.

The F4g GREEN must also install the deliberately provisional no-setup-primary partition in the
fixed authority: no failures returns `None`; otherwise exact lines
`let promoted = cleanup.pop()?;` and
`let FixtureCleanupError::Close { fd, source } = promoted.source;` select the last close as
`FixtureError::Close` and leave every preceding failure as cleanup. The destructure is irrefutable
because Close is the sole F4g/F4h cleanup-error variant; it is a cleanup-source destructure and is
independent of the primary classifier's exact field-consuming `Close` arm. Do not add a passing
F4g test for this selector. F4h owns its failure and correction.

Run the causal command first, unchanged for RED and GREEN:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_preserves_setup_primary_and_appends_every_close_failure -- --exact --nocapture --test-threads=1
```

The proof inventory is split exhaustively by evidence class:

- **Compile diagnostics only:** change `unsafe trait PtyFdOps` to a safe trait while leaving either
  implementation `unsafe impl`, then restore; separately retain the unsafe trait and change either
  real or test implementation to safe `impl`, then restore. Record the compiler diagnostic for
  each class and rerun the focused command to `1 passed; 0 failed` after every restoration. Do not
  claim compile-fail evidence for either raw-target entry qualifier.
- **Source review only:** require literal `unsafe fn` on both raw-target entries, their conditional
  target-slot relinquishment comments, literal `unsafe fn arm`, the exact six-entry capacity with
  dense append and stage identity stored in each entry, the Err branch before any failed local-
  output observation, actual outputs armed before validation with equal values deduplicated, every
  `into_raw_fd` only inside an Ok-returning branch with no retained owner, stable targets armed only
  after successful `dup2`, disarm-before-one-close with no retry, Drop as fallback only, and the
  exact provisional `let promoted = cleanup.pop()?;` plus irrefutable cleanup-source Close
  destructure. Require the sole classifier's exact separate field-consuming primary-`Close` arm,
  the companion helper's separate typed-cleanup consumption, and no active primary-`Close` rest
  wildcard or second classifier. Rows A/B both supply setup primaries, so neither is runtime
  evidence for the no-primary selector.
  Function-pointer coercion, an Err-output read, arm safety, and retained-owner checks are not
  runtime behavioral mutations.
- **Runtime mutations:** this exhaustive F4g-owned list uses only ownership-valid real descriptors:
  mislabel a stage while still closing its owner once; move raw closes after the first map while
  still consuming each owner once; stop explicit draining or aggregation after a close failure;
  alter an outer operation label/fd/order/readback or swallow its injected error; replace the
  supplied setup primary; or drop/reorder cleanup entries in Rows A/B. Each
  mutation must compile under the warning-qualified focused command, use the real-owner row, reach
  and fail its named ownership/stage/trace/aggregate assertion, restore immediately, and return the
  same exact command to `1 passed; 0 failed`. F4g claims no selector, promoted-entry, or no-primary
  partition runtime mutation; F4h alone owns those causal kills.

Do not add fake-fd successes, retained aliases, unsafe-function-pointer-coercion claims, or
read-only-Err behavioral mutations. Do not execute contract-invalid double-arm-equal,
arm-before-successful-`dup2`, double-close/`EINTR`-retry, direct raw adoption, or bypass-ledger
mutations. Preserve compatible migrated F4f mutation evidence and the direct real
`checked_isatty` call; do not add isatty to `PtyFdOps`.

From the final milestone-edited F4g tree, run this exact matrix:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_preserves_setup_primary_and_appends_every_close_failure -- --exact --nocapture --test-threads=1
env RUSTFLAGS="-D warnings" cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_preserves_setup_primary_and_appends_every_close_failure -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::portable_pty_pair_is_blocking_cloexec_and_normalized -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_scratch_allocation_avoids_targets_and_stable_ceiling -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::exec_error_eof_report_codec_uses_exact_five_byte_payload -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::internal_probe_control_eof_records_use_tag_five_and_one_boolean_byte -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::probe_state_record_codec_uses_tag_four -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::role_record_codec_uses_tag_three -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::unknown_tag_precedes_outer_payload_validation -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_round_trips_the_exact_record_size_boundary -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_rejects_malformed_frames -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests -- --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e -- --test-threads=1
cargo clippy -p marion-supervisor --locked --features native-signal-fixture --lib -- -D warnings
cargo check -p marion-supervisor --locked --features native-signal-fixture --lib
cargo check -p marion-supervisor --locked --lib
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

The focused `env RUSTFLAGS="-D warnings" cargo test ... --lib` command is the exact cfg(test)
warning gate. The feature-library Clippy command is the non-test
`clippy::enum_variant_names` gate, and the following feature/default library checks are separate
non-test compile gates. Source review and the exact source-plus-milestone diff must show the six
fixed stage names with no common prefix or suffix and no `allow`/`expect` for that lint; a warning
or suppression fails F4g.

Expected final counts are exactly `20 passed; 0 failed; 681 filtered out` for the private source
module and unchanged `13 passed; 0 failed` for `native-signal-e2e`. Do not claim all-target Clippy
or check cleanliness. Review the exact source-plus-milestone diff, unsafe contracts/call sites,
real-descriptor transfer paths, dense six-slot acquisition ledger and per-entry stages, all four
malformed successful-open ownership rows, both reachable setup-primary rows, provisional last
selector without a passing no-primary test, exact classifier signatures/body/table, the separate
field-consuming primary-`Close` arm, companion-helper cleanup-field consumption, absence of a
primary-`Close` rest wildcard or second classifier, `run_role` and `watchdog_main`
`FixtureFailure` returns, the `main` Err call, unchanged argv/Ok/write-flush exits, migrated F4f
evidence, privacy/cfg, and absence of F4h+ behavior before commit. Confirm the compile/source/runtime
proof classes above separately and review both warning-qualified and ordinary command output for
unused variants, unread primary or cleanup fields, or dead helper leakage.

Append exactly: `Native signal fixture PTY rollback now preserves an existing setup primary and
appends every exact-once close failure in acquisition order; production remains dark and M3
remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: preserve native fixture pty setup failures"
```

Freeze and obtain both reviews before F4h.

- [ ] **F4h: Promote the first progression-close failure and retain later failures.**

Add only `pty_cleanup_promotes_first_progression_close_and_continues` and the selector change in
F4g's frozen `aggregate_pty_failure`; do not change the unsafe trait, ledger, operation order,
close behavior, setup-primary branch, adapters, or F4g test. The new test uses the same real-
descriptor adapter and exclusive unsafe targets with no injected setup failure. All raw and scratch
close attempts consume their entries but return the exact six-stage `EIO/EINTR` vector from F4g
row B; because cleanup is already nonempty, setup completes through both end-normalization sequences
and `isatty-slave`, then explicitly drains both stable slots rather than transferring them into a
successful `StablePty`.

At frozen F4g HEAD the provisional `cleanup.pop()` branch makes stable-slave/fd 65/`EINTR` the
primary and retains raw-master through stable-master as the earlier five cleanup failures. The
causal test expects raw-master's captured fd/`EIO` as primary and raw-slave through stable-slave as
the later five cleanup failures. This is a qualified RED in both partitions; do not claim that only
the primary differs. GREEN changes only last selection to first selection, converting
the F4g line `let promoted = cleanup.pop()?;` to
`let promoted = if cleanup.is_empty() { return None; } else { cleanup.remove(0) };` and preserving
the remaining five in order. It leaves the still-irrefutable exact line
`let FixtureCleanupError::Close { fd, source } = promoted.source;` unchanged; through F4h, Close
remains the sole cleanup-error variant. All six close
calls already occurred once before aggregation; the selector performs no close and cannot retry
`EINTR`.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_promotes_first_progression_close_and_continues -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_preserves_setup_primary_and_appends_every_close_failure -- --exact --nocapture --test-threads=1
```

F4h alone owns the causal no-primary runtime mutations: mutate last/first selection, fail to remove
the promoted entry, remove a middle entry, or reverse the five-entry cleanup suffix so the full
primary-plus-cleanup partition differs. It also mutates retry of `EINTR`, stopping before
stable-slave, or allowing the no-primary path to replace a supplied setup primary. Each mutation
must compile under the warning-qualified F4h command, fail the intended full aggregate or unchanged
F4g assertion, restore immediately, and return both focused commands to `1 passed; 0 failed`.

From the final milestone-edited F4h tree, run:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_promotes_first_progression_close_and_continues -- --exact --nocapture --test-threads=1
env RUSTFLAGS="-D warnings" cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_promotes_first_progression_close_and_continues -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_preserves_setup_primary_and_appends_every_close_failure -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::portable_pty_pair_is_blocking_cloexec_and_normalized -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_scratch_allocation_avoids_targets_and_stable_ceiling -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::exec_error_eof_report_codec_uses_exact_five_byte_payload -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::internal_probe_control_eof_records_use_tag_five_and_one_boolean_byte -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::probe_state_record_codec_uses_tag_four -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::role_record_codec_uses_tag_three -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::unknown_tag_precedes_outer_payload_validation -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_round_trips_the_exact_record_size_boundary -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_rejects_malformed_frames -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests -- --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e -- --test-threads=1
cargo clippy -p marion-supervisor --locked --features native-signal-fixture --lib -- -D warnings
cargo check -p marion-supervisor --locked --features native-signal-fixture --lib
cargo check -p marion-supervisor --locked --lib
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

Expected final counts are exactly `21 passed; 0 failed; 681 filtered out` for the private source
module and unchanged `13 passed; 0 failed` for `native-signal-e2e`. Inspect the exact two-path diff
and prove the implementation change is only the last-to-first selector plus its one persistent
test/milestone; F4g's setup-primary rows remain unchanged and GREEN. Task 1 remains thirty-one
implementation microcommits.

Append exactly: `Native signal fixture PTY progression now promotes its first close failure and
retains every later close failure without overwriting a prior setup primary; production remains
dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: promote native fixture pty close failures"
```

Freeze and obtain both reviews before F4i.

- [ ] **F4i: Prebuild argv and environment storage without an exec method.**

Add only `PreparedArgvEnv::for_role`. It retains exact argv/environment `CString` storage plus
corresponding null-terminated pointer vectors and rejects interior NUL before fork. It adds no
`ChildSetup`, fd map, close list, fork, or `exec_in_child` declaration/body. The compiling RED omits
only `env_ptrs`' final null; the exact test reaches the final pointer-tail assertion. GREEN appends
that null and adds literal argv, pointer-identity, complete-environment-count, and interior-NUL rows.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::prepared_exec_prebuilds_null_terminated_argv_and_env -- --exact --nocapture
```

Append exactly: `Native signal fixtures now prebuild retained null-terminated argv and complete
environment storage before fork; no fd setup or child exec body exists, production remains dark,
and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: prebuild native fixture exec arguments"
```

Freeze and obtain both reviews before F4j.

- [ ] **F4j: Lock error-first fd maps, close sets, release pipe, and failure-sink order.**

Add `FdMapping`, both fd structs, `ChildSetup`, `PreparedExec`, source normalization, and the exact
literal arrays above, including the dedicated release pipe. Still add no `exec_in_child`
declaration/body and execute no raw fork. The helper-free test uses only synthetic source/opposite
fds above `8`. Its compiling RED maps `release_read_source` to stable fd `7`; one final literal
layout assertion fails only because that target must be `PROBE_RELEASE_FD == 8`. GREEN changes only
that target. The final table also locks error-first order, both exact close arrays, all sources and
opposites above `8`, fd `6` as the sole typed control channel, fd `8` as EOF-only release, and
rejection of every `<= 8` setup member. The injected ordered-step regression proves a first
error-map failure selects the original high source while every subsequent failure selects fd `7`.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::prepared_exec_uses_error_first_maps_release_fd_and_exact_close_sets -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::first_error_map_failure_uses_the_original_high_source -- --exact --nocapture
```

Append exactly: `Native signal fixtures now prebuild error-first stable-fd maps, exact close sets,
and a dedicated fd-8 release pipe while preserving the original-source first-dup2 fallback; no
child body exists, production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: prebuild native fixture exec mappings"
```

Freeze and obtain both reviews before F4k.

- [ ] **F4k: Add a general capped-capture bounded runner without changing `run_bounded`.**

Add the exact public `run_bounded_capped` sibling in `run.rs`. For compile-qualified RED, add its
real signature but delegate to unchanged uncapped `run_bounded`; the real shell child writes five
stdout bytes and six stderr bytes under limits `3/4`, reaches the literal prefix/length/truncation
assertion, and fails because the returned vectors are uncapped. GREEN shares the existing runner
implementation, stores no more than each exact limit while continuing to drain/discard through EOF,
and folds overflow into `capture_truncated`. Do not change the existing `run_bounded` signature,
callers, full-capture behavior, tree sweep, wait, or drain deadline.

```bash
cargo test -p marion-supervisor --locked --lib run::tests::capture_limits_bound_each_stream_without_stopping_the_drain -- --exact --nocapture
cargo test -p marion-supervisor --locked --lib run::tests::zero_capture_limit_marks_only_observed_output_truncated -- --exact --nocapture
cargo test -p marion-supervisor --locked --lib run::tests::output_larger_than_the_pipe_buffer_is_drained_whole -- --exact --nocapture
cargo test -p marion-supervisor --locked --lib run::tests::the_bound_returns_even_when_an_escapee_survives_the_kill_and_holds_the_pipe -- --exact --nocapture
```

Append exactly: `The general bounded command runner now offers exact per-stream capture limits,
drains discarded overflow to EOF, and records cap or drain shortening in capture_truncated while
existing run_bounded callers remain unchanged; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/run.rs MILESTONES.md
git commit -m "test: cap bounded command capture"
```

Freeze and obtain both reviews before F4l because this commit changes a public API.

- [ ] **F4l: Migrate the sole integration launcher and acceptance reducer to capped output.**

Replace `FixtureCapture` and every manual capture/readiness/kill/wait helper with `CommandOutput` and
the exact `run_bounded_capped` call above. Delete the old capture tests rather than retaining a
second implementation. Add the exact negative compile gate now; unsupported feature builds fail
compilation instead of selecting zero tests.

```rust
#[cfg(all(
    feature = "native-signal-fixture",
    not(all(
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
    ))
))]
compile_error!(
    "native-signal-fixture requires target_has_atomic=32 on macOS/Linux aarch64/x86_64"
);
```

This guard lives in `lib.rs`, beside the identical positive module/entry cfg. Because the helper
binary and integration target require the feature, every unsupported build fails while compiling
the library and cannot report a misleading zero-test success. Do not weaken either cfg with Unix,
pointer-width, or feature-only aliases.

For the one behavioral RED, make the compiling `CommandOutput` reducer check nonzero code before
signal. `launcher_acceptance_prefers_signal_to_nonzero_and_truncation` supplies signal, nonzero,
truncation, malformed stdout, and literal stderr; it reaches the final variant assertion and fails
with `NonSuccess` instead of `Signaled`. GREEN installs the complete timeout/signal/nonzero/
truncation order once in the sole reducer. Each changed branch and cap path has its own exact run:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_timeout_to_signal_status_truncation_and_decode -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_signal_to_nonzero_and_truncation -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_nonzero_to_truncation -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_truncation_to_malformed_stdout -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_capture_enforces_exact_stdout_and_stderr_caps -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_decodes_exec_error_eof_report -- --exact --nocapture --test-threads=1
```

Run every F3a-F3d regression through the migrated path, not only `cargo check`:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e binary_entry_dispatches_watchdog_without_libtest -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_rejects_mismatched_scenario -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e binary_entry_marks_watchdog_dispatch_on_entry_thread -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::scenario_report_codec_round_trips_dispatch_watchdog -- --exact --nocapture
```

Append exactly: `Native signal integration now uses the sole public capped tree runner and one
status-first acceptance reducer with exact stdout/stderr bounds and diagnostics; production remains
dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/lib.rs \
  crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: migrate native fixture bounded capture"
```

Freeze and obtain both reviews before F4m.

- [ ] **F4m: Add compile-valid direct-child waits with one absolute deadline.**

Introduce the complete, compile-valid `DirectChildKind`, `DirectChild` including
`absolute_deadline`, `DirectChildWait`, the wait/poll-only `DirectChildOps`, and
`wait_direct_child_tick` definitions; do not add a read method, release helper, or owner wrapper.
The compiling causal RED calls injected `waitpid` with options `0`; the exact test returns scripted
`EINTR`, running `0`, then the owned PID and reaches its final call-vector assertion, which fails
only because every call lacks `WNOHANG`. GREEN changes only the direct-child tick behavior to use
`WNOHANG`, retry EINTR without reset, poll a nonempty slice containing only supplied owner fds,
apply ceiling/clamped remaining milliseconds to the unchanged absolute deadline, and set `reaped`
only on the exact PID.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::bounded_wait_uses_nohang_eintr_retry_owner_polls_and_one_deadline -- --exact --nocapture
```

The injected test asserts one owned PID, exact `WNOHANG` on every attempt, exact wait/poll counts,
unchanged deadline, and no foreign fd. The unchanged exact command must select one test, fail at
that final options vector during RED, and pass `1 passed; 0 failed` after GREEN.

Append exactly: `Native signal fixtures now wait direct children with exact-PID WNOHANG, EINTR
retry, owner-pipe polling, and one non-resetting absolute deadline; Probe release readiness remains
separate, production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: bound native fixture child waits"
```

Freeze and obtain both reviews before F4n.

- [ ] **F4n: Release Probe only through dedicated fd-8 EOF while fd 6 remains live.**

Extend F4m's frozen `DirectChildOps` with the fixed `read` method and add only
`await_probe_release_eof_with_ops` plus `await_probe_release_eof`. The compile-valid RED body
already polls fd `8` against the supplied absolute deadline but deliberately treats one positive
read as release success. The exact real-pipe test writes one byte and closes `release_write`, keeps
the separate control writer open with a framed `Role(Probe)`, confirms that typed record still
round-trips on fd `6`, and reaches its final release-result assertion. RED fails only because it
observes `Ok(())` instead of
`FixtureError::UnexpectedReleaseData { bytes: 1 }`.

GREEN changes only `await_probe_release_eof`: poll `POLLIN | POLLHUP`, reject `POLLNVAL` as typed
`FixtureError::Poll`, retry poll/read `EINTR` against the same deadline, accept only `read == 0`,
and type every positive read as `UnexpectedReleaseData`. The final table includes real EOF success,
the one-byte error, poll/read EINTR, deadline expiry, and POLLNVAL while proving fd `6` remains
independent; it never closes control, sends a release byte as success, sleeps, or polls zero fds.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::release_eof_leaves_typed_probe_control_pair_functional -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::bounded_wait_uses_nohang_eintr_retry_owner_polls_and_one_deadline -- --exact --nocapture
```

The first command is the sole causal RED/GREEN and must select exactly one compiled test; the
second is the unchanged F4m regression. Append exactly: `Native signal fixture Probe release now
accepts only EOF on dedicated fd 8, types invalid readiness or data, and leaves the independent
typed fd-6 control pair live; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: prove native fixture release eof"
```

Freeze and obtain both reviews before F4o.

- [ ] **F4o: Add direct-child owners, preserve cleanup failures, and make Drop fail closed.**

Extend F4g's existing `FixtureFailure` carrier and cleanup enums; do not introduce a replacement.
This is the first phase with process cleanup vocabulary. Extend the exact six-variant F4g/F4h
stage enum in place by appending exactly five variants, and extend the Close-only error enum in
place by appending exactly three variants, so the declarations become:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureCleanupStage {
    RawMaster,
    RawSlave,
    MasterScratch,
    SlaveScratch,
    StableMaster,
    StableSlave,
    ProbeKill,
    ProbeReleaseClose,
    ProbeWait,
    SupervisorSweep,
    SupervisorWait,
}

#[derive(Debug)]
enum FixtureCleanupError {
    Close { fd: libc::c_int, source: std::io::Error },
    Kill(std::io::Error),
    Waitpid(std::io::Error),
    ReapDeadline { pid: libc::pid_t },
}
```

The process owners must construct the exact matching stage/error pairs on their reachable failure
paths: `ProbeKill`/`Kill`, `ProbeReleaseClose`/`Close`, `ProbeWait`/`Waitpid` or `ReapDeadline`,
`SupervisorSweep`/`Kill`, and `SupervisorWait`/`Waitpid` or `ReapDeadline`. Exercise every new
variant in the F4o unit table; do not predeclare one in F4g/F4h, add a wildcard, or use an
`allow`/`expect` to hide an unused variant. The complete eleven-stage enum remains
`clippy::enum_variant_names`-clean: the six PTY names have no common prefix or suffix, the five
process names stay exactly as shown, and the full set has no common prefix or suffix. Source and
exact-diff review plus feature-library Clippy `-D warnings` are mandatory; do not add an
`allow`/`expect` for `enum_variant_names`.

F4o retains the exact separate `FixtureError::Close { fd: _fd, source: _source } => 70,` primary
arm unchanged and does not add a classifier. It updates only the two cleanup-source
`FixtureCleanupError::Close` destructures made refutable by the new cleanup-error variants. Replace
the aggregator's cleanup-source line with this explicit exhaustive no-wildcard match while
preserving F4h's first selector and all PTY behavior. `aggregate_pty_failure` is PTY-only, so its
three process-error arms remain explicit unreachable contract checks:

```rust
let (fd, source) = match promoted.source {
    FixtureCleanupError::Close { fd, source } => (fd, source),
    FixtureCleanupError::Kill(source) => {
        unreachable!("PTY aggregation received kill cleanup: {source}")
    }
    FixtureCleanupError::Waitpid(source) => {
        unreachable!("PTY aggregation received waitpid cleanup: {source}")
    }
    FixtureCleanupError::ReapDeadline { pid } => {
        unreachable!("PTY aggregation received reap deadline for pid {pid}")
    }
};
```

Replace the companion helper's independent cleanup-source Close destructure in
`fixture_failure_exit_code` with this non-panicking, exhaustive consumption. Every cleanup field
uses an underscore binding, no wildcard or suppression hides a new cleanup variant, and the helper
still calls only the sole `fixture_error_exit_code(primary)` classifier. The primary classifier's
exact field-consuming Close arm remains unchanged:

```rust
fn fixture_failure_exit_code(failure: FixtureFailure) -> i32 {
    let FixtureFailure { primary, cleanup } = failure;
    for FixtureCleanupFailure { stage: _stage, source } in cleanup {
        match source {
            FixtureCleanupError::Close {
                fd: _fd,
                source: _source,
            } => {}
            FixtureCleanupError::Kill(_source) => {}
            FixtureCleanupError::Waitpid(_source) => {}
            FixtureCleanupError::ReapDeadline { pid: _pid } => {}
        }
    }
    fixture_error_exit_code(primary)
}
```

Extend the existing F4o unit table to pass `Close`, `Kill`, `Waitpid`, and `ReapDeadline` cleanup
entries through this helper and assert that each returns the unchanged primary classification
without panic. Retain a primary `Close` row proving that the unchanged exact primary arm still
returns `70`; its fields are consumed by the sole classifier, separately from these cleanup-source
rows. Cleanup still produces no output, log, diagnostic, or exit-code influence. This is coverage
inside the existing F4o slice, not another task or public API.

Add `SupervisorProcess`, `ProbeProcess`, `WatchdogChildren`, explicit Probe/Supervisor cleanup, and
the fail-closed Drop reducer around F4m's already-compiled `DirectChild`. The compiling RED
deliberately returns only the existing primary when the injected direct wait fails;
`cleanup_reaps_one_direct_child_once_and_preserves_primary` reaches its final aggregate assertion
and fails because the cleanup vector is empty. GREEN appends the typed failure and proves exact
direct-parent ownership/counters. Probe failure targets a verified group or else its PID, then
closes the release writer, then waits only Probe; it never closes control to release. Watchdog
calls the existing ancestry sweep while Supervisor ancestry still exists and then waits only
Supervisor. Neither owner waits a grandchild. A second seam scripts kill success plus
`waitpid(WNOHANG) == 0` and requires Drop decision `Abort`; production Drop invokes `libc::abort`
for that decision and never marks `reaped`.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::cleanup_reaps_one_direct_child_once_and_preserves_primary -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::drop_aborts_decision_if_direct_child_remains_unreaped -- --exact --nocapture
env RUSTFLAGS="-D warnings" cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::cleanup_reaps_one_direct_child_once_and_preserves_primary -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_promotes_first_progression_close_and_continues -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_preserves_setup_primary_and_appends_every_close_failure -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e -- --test-threads=1
cargo clippy -p marion-supervisor --locked --features native-signal-fixture --lib -- -D warnings
cargo check -p marion-supervisor --locked --features native-signal-fixture --lib
cargo check -p marion-supervisor --locked --lib
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

The tests assert exact direct PID, `WNOHANG`, one kill, one successful reap at most, `reaped` false
until exact success, primary identity, cleanup order, and catastrophic Supervisor wrapping. No live
report field is added or asserted. Review warning-qualified and ordinary output for exhaustive use
of all five new stages and all three new errors, and source-review both exhaustive matches above.
The focused `env RUSTFLAGS="-D warnings" cargo test ... --lib` is the cfg(test) warning gate; the
feature-library Clippy `-D warnings` command must remain clean of `enum_variant_names`; and the
feature/default library checks are the separate non-test compile gates. Inspect source plus the
exact source/milestone diff for all eleven names, both helper signatures, every explicit field
binding, the retained exact primary-`Close` arm, both updated cleanup-source matches, absence of a
primary-`Close` rest wildcard or second classifier, absence of lint suppression, and unchanged
primary-only exit classification.
The frozen F4g and F4h historical counts remain exactly
`20 passed; 0 failed; 681 filtered out` and `21 passed; 0 failed; 681 filtered out`; the integration
target remains unchanged at `13 passed; 0 failed`.

Append exactly: `Native signal fixture cleanup now preserves primary and ordered cleanup failures,
reaps only the direct owned child, and fails closed rather than discarding an unreaped child in
Drop; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: preserve native fixture cleanup failures"
```

Freeze and obtain both reviews before F4p.

- [ ] **F4p: Add the full child exec body, audited errno dependency, and first-error reporting.**

Only now add a complete compile-valid `unsafe fn PreparedExec::exec_in_child(&self) -> !` and its
real raw-fork call. In the same working change, add only
`errno = { version = "=0.3.14", default-features = false, optional = true }` and change the feature
to `native-signal-fixture = ["dep:errno"]`; the package is already locked, but stage `Cargo.lock`.
The body contains the final arrays/order above except for the single deliberate F4s omission of
`fcntl(7, F_SETFD, FD_CLOEXEC)` in both roles; there is no placeholder, panic, or returning child
path. The exact serialized unit test runs with `--test-threads=1`, prepares a real PTY/pipes and
nonexistent executable, raw-forks once, reads the exec-error pipe, and directly waits the child
with F4m/F4o. The compiling RED body executes `_exit(127)` without the errno writer, so status/reap
succeed and the test fails only at the final expected four-byte `ENOENT` assertion.

GREEN adds `current_errno()` with only the exact cfg bodies above and the allocation-free signed-BE
partial/EINTR writer. Every failed libc call captures errno immediately before any branch or
cleanup. The first error-map failure reports through the original high source; every later failure
uses fd `7`. Source review must quote the locked errno 0.3.14 public `errno() -> Errno`, public tuple
field `.0`, and Unix `unsafe { Errno(*errno_location()) }` body, and must reject a version change
without a fresh audit. Marion declares no errno ABI symbol. Default/no-feature Cargo
checks must show errno absent as a direct depth-one dependency and skip the required-feature helper;
feature checks compile the helper and the current admitted host's Linux or macOS errno cfg.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::child_exec_failure_reports_signed_errno_before_exit -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::errno_report_retries_eintr_and_completes_partial_writes -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::first_dup2_failure_reports_on_original_high_source -- --exact --nocapture
cargo tree -p marion-supervisor --locked --edges normal --no-default-features --depth 1
cargo check -p marion-supervisor --locked --no-default-features --lib --bins
cargo check -p marion-supervisor --locked --features native-signal-fixture --lib --bin marion-native-signal-fixture
```

Append exactly: `Native signal fixture raw children now use the source-audited feature-only errno
path, execute only the prebuilt syscall program, report the first signed errno through the surviving
source with partial/EINTR writes, and exit 127; the final CLOEXEC proof remains pending, production
remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/Cargo.toml Cargo.lock \
  crates/marion-supervisor/src/native_signal_fixture.rs MILESTONES.md
git commit -m "test: report native fixture child exec errors"
```

Freeze and obtain both reviews before F4q; unsafe review enumerates every child call and confirms
the sole intentional missing CLOEXEC call.

- [ ] **F4q: Add the typed Probe subchain to the live Watchdog-Supervisor scaffold.**

Create `exec_error_eof_chain_adds_the_typed_probe_subchain` first against frozen F4p, then add only
enough production path to capture a compile-qualified causal RED: capped Outer launches Watchdog,
Watchdog launches the real current-executable SessionSupervisor, and SessionSupervisor creates the
actual Probe control pipe and retains its read end but deliberately does not fork Probe. It disarms
and closes the sole local control-writer source, then uses the existing absolute deadline to drain
the retained reader through actual `read == 0`. Only that branch emits the typed Supervisor status
record `FixtureRecord::ProbeControlEof(true)` with exact fd-5 bytes
`MSF1 01 05 00000001 01`; it may not construct a report boolean or tag-2 byte directly.
SessionSupervisor closes/exits, and Watchdog decodes that tag-5 record before constructing the
outer report and directly reaps
the exact Supervisor while deliberately omitting only the final status-reader EOF drain. The
resulting real observation has admitted empty exec state, `supervisor_status_eof == false`, exact
frame `MSF1 01 02 00000005 02 01 00 01 00`, and successful capped process status.

The integration test passes outcome, framing, scenario, Watchdog role,
topology/terminal/control emptiness, actual control-pipe EOF/read-zero as relayed by the only
admitted tag-5 status producer, exact direct Supervisor reap, and the admitted empty state. It then
fails only at final `assert!(!report.probe_control_eof)`. Missing Supervisor launch, a synthesized
true value, a status byte not decoded as the typed marker, blocking/timeout, nonzero status, missing
direct reap, or any earlier assertion is invalid RED evidence.

GREEN adds only the real current-executable Probe fork/exec subchain to that already-running
Supervisor path, with exact role argv and frozen PTY/control/release/exec-error ownership. Probe
owns fd `6` and fd `8`, writes typed `Role(Probe)`, and waits for fd-8 EOF. The Supervisor success
path is gated on decoding that Role, verifying `getpid() == getpgrp()` and the distinct Probe group,
closing only `release_write`, and directly reaping the exact Probe while retaining fd `6` without
draining it. The actual observation state remains false because no control `read == 0` occurred;
SessionSupervisor emits exact `FixtureRecord::ProbeControlEof(false)` fd-5 bytes
`MSF1 01 05 00000001 00`, and Watchdog decodes them before report construction. The test's
successful typed-status path therefore proves those live gates and the observed outer value changes
to `probe_control_eof == false`; its actual frame at this revision is
`MSF1 01 02 00000005 02 01 00 00 00`. Do not add a status EOF drain, fd-7 CLOEXEC, foreground
handoff, F5 strings/PTY bytes, or F6 parked tree. The frozen test's admitted-state predicate remains
GREEN when F4s later adds ExecStarted.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e exec_error_eof_chain_adds_the_typed_probe_subchain -- --exact --nocapture --test-threads=1
```

Rerun the unchanged first-error, wait, release, cleanup, and migrated reducer regressions:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::internal_probe_control_eof_records_use_tag_five_and_one_boolean_byte -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::child_exec_failure_reports_signed_errno_before_exit -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::bounded_wait_uses_nohang_eintr_retry_owner_polls_and_one_deadline -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::release_eof_leaves_typed_probe_control_pair_functional -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::cleanup_reaps_one_direct_child_once_and_preserves_primary -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_nonzero_to_truncation -- --exact --nocapture --test-threads=1
```

Append exactly: `Native signal fixtures now extend the already-live Watchdog-Supervisor scaffold
with a real Probe fork/exec subchain gated by typed Probe role, independent release, a verified
distinct Probe group, and direct Probe reap, relaying the actual control-EOF observation only as a
tag-5 boolean record; status EOF, foreground handoff, and exec-error CLOEXEC remain separate,
production remains dark, and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs \
  crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: establish native fixture probe subchain"
```

Freeze and obtain both reviews before F4r.

- [ ] **F4r: Causally observe real Supervisor-status EOF on the frozen live chain.**

Start from F4q GREEN without changing topology, Role/release/group/reap behavior, control
ownership, or exec-error fds. Add `exec_error_eof_chain_reaches_typed_probe_and_status_eof` first.
The compiling RED receives exact `FixtureRecord::ProbeControlEof(false)` from fd `5` and the exact
Supervisor reap but deliberately stops
without reading the retained status reader to `read == 0`. It emits the genuine frame
`MSF1 01 02 00000005 02 01 00 00 00`; the test passes capped outcome, framing, real-chain
invariants, `probe_control_eof == false`, and the admitted-state predicate
`states.is_empty() || states == [ProbeState::Phase(Phase::ExecStarted)]`, then fails only at final
`assert!(report.supervisor_status_eof)`. It does not assert an empty state or an exec-0 literal.

GREEN adds only an absolute-deadline-bounded drain of that same status reader through real
`read == 0`, derives `supervisor_status_eof = true` locally, and produces
`MSF1 01 02 00000005 02 01 00 00 01` at this revision. It adds no internal status-EOF record;
`FixtureRecord::SupervisorStatusEof` does not exist. Rerun the unchanged
test for exactly one pass. Because it permits either admitted exec state and does not compare the
whole frame, F4s reruns it unchanged after fd-7 CLOEXEC changes the exec observation.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e exec_error_eof_chain_reaches_typed_probe_and_status_eof -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e exec_error_eof_chain_adds_the_typed_probe_subchain -- --exact --nocapture --test-threads=1
```

The first command is the sole F4r RED/GREEN; the second is the unchanged F4q regression. Append exactly:
`Native signal fixtures now derive Supervisor-status EOF locally from a real bounded fd-5 read-zero
after the tag-5 Probe-control record and exact direct reap on the frozen nested chain; no
Supervisor-status EOF record exists, exec-error CLOEXEC remains separate, production remains dark,
and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs \
  crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: prove native fixture supervisor status eof"
```

Freeze and obtain both reviews before F4s.

- [ ] **F4s: Prove successful exec closes only the exec-error writer.**

Add `successful_exec_closes_only_the_exec_error_writer` first against frozen F4r. It must receive
the exact valid causal frame `MSF1 01 02 00000005 02 01 00 00 01`, pass capped process outcome,
typed Role, exact tag-5 false control record, locally derived status EOF, and report decoding, and
fail only at its final literal report/
frame assertion expecting `MSF1 01 02 00000005 02 01 01 00 01`. Timeout, malformed output,
missing Role, earlier assertion, or zero tests is invalid RED.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e successful_exec_closes_only_the_exec_error_writer -- --exact --nocapture --test-threads=1
```

GREEN adds only `fcntl(EXEC_ERROR_FD, F_SETFD, FD_CLOEXEC)` immediately after the first successful
error-source `dup2` in both child branches; fd `6` and fd `8` retain no CLOEXEC and survive the
role exec. Rerun unchanged for exactly one pass. Then execute every F4 causal behavior by its exact
name, every migrated integration branch, all F3a-F3d regressions, full codec, and checks:

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::unknown_tag_precedes_outer_payload_validation -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::binary_protocol_rejects_malformed_frames -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::role_record_codec_uses_tag_three -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::probe_state_record_codec_uses_tag_four -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::internal_probe_control_eof_records_use_tag_five_and_one_boolean_byte -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::exec_error_eof_report_codec_uses_exact_five_byte_payload -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_scratch_allocation_avoids_targets_and_stable_ceiling -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::portable_pty_pair_is_blocking_cloexec_and_normalized -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_preserves_setup_primary_and_appends_every_close_failure -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::pty_cleanup_promotes_first_progression_close_and_continues -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::prepared_exec_prebuilds_null_terminated_argv_and_env -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::prepared_exec_uses_error_first_maps_release_fd_and_exact_close_sets -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::first_error_map_failure_uses_the_original_high_source -- --exact --nocapture
cargo test -p marion-supervisor --locked --lib run::tests::capture_limits_bound_each_stream_without_stopping_the_drain -- --exact --nocapture
cargo test -p marion-supervisor --locked --lib run::tests::zero_capture_limit_marks_only_observed_output_truncated -- --exact --nocapture
cargo test -p marion-supervisor --locked --lib run::tests::output_larger_than_the_pipe_buffer_is_drained_whole -- --exact --nocapture
cargo test -p marion-supervisor --locked --lib run::tests::the_bound_returns_even_when_an_escapee_survives_the_kill_and_holds_the_pipe -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::bounded_wait_uses_nohang_eintr_retry_owner_polls_and_one_deadline -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::release_eof_leaves_typed_probe_control_pair_functional -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::cleanup_reaps_one_direct_child_once_and_preserves_primary -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::drop_aborts_decision_if_direct_child_remains_unreaped -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::child_exec_failure_reports_signed_errno_before_exit -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::errno_report_retries_eintr_and_completes_partial_writes -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::first_dup2_failure_reports_on_original_high_source -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e exec_error_eof_chain_adds_the_typed_probe_subchain -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e exec_error_eof_chain_reaches_typed_probe_and_status_eof -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_timeout_to_signal_status_truncation_and_decode -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_signal_to_nonzero_and_truncation -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_nonzero_to_truncation -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_prefers_truncation_to_malformed_stdout -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_capture_enforces_exact_stdout_and_stderr_caps -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_decodes_exec_error_eof_report -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e binary_entry_dispatches_watchdog_without_libtest -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e launcher_acceptance_rejects_mismatched_scenario -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e binary_entry_marks_watchdog_dispatch_on_entry_thread -- --exact --nocapture --test-threads=1
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests::scenario_report_codec_round_trips_dispatch_watchdog -- --exact --nocapture
cargo test -p marion-supervisor --locked --features native-signal-fixture --lib native_signal_fixture::tests -- --test-threads=1
cargo tree -p marion-supervisor --locked --edges normal --no-default-features --depth 1
cargo check -p marion-supervisor --locked --no-default-features --lib --bins
cargo check -p marion-supervisor --locked --features native-signal-fixture --lib --bin marion-native-signal-fixture
cargo check -p marion-supervisor --locked --features native-signal-fixture --lib
cargo check -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e
cargo fmt --all -- --check
git diff --check
```

Append exactly: `Native signal fixtures now prove successful Supervisor and Probe exec through
immediate exec-error EOF, typed Probe liveness, bounded direct-owner cleanup, and exact capped Outer
capture; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs \
  crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: prove native fixture exec-error eof"
```

Freeze F4s, obtain both clean reviews, rerun its focused command at reviewed HEAD, and only then
begin F5a.

- [ ] **F5: Extend the frozen F4 chain with EOF, channel-separation, and foreground proofs in three causal microcommits.**

Retain F4s's real Outer -> Watchdog -> SessionSupervisor -> Probe chain: F4q added only the Probe
subchain to the already-live Watchdog-Supervisor scaffold, and F4r/F4s added only status EOF and
fd-7 CLOEXEC. Preserve the exact capped runner, prebuilt child program, fd ownership, absolute
deadlines, direct-parent cleanup, and already-verified distinct Probe process group. F5 does not
recreate that topology. It adds the `FdTopology` scenario
and only these three independently falsifiable observations: the existing sole Probe control writer
eventually produces EOF, semantic control records never enter PTY bytes, and the already-distinct
Probe group becomes the PTY foreground group. Watchdog remains the sole stdout-frame writer and
PTY-master reader; SessionSupervisor remains the sole Probe owner; Outer still owns only Watchdog.

F5a adds `probe_control_eof_follows_the_sole_probe_writer`. Its compiling RED retains F4's
Role-time snapshot and decoded tag-5 false record in the new `FdTopology` report, so typed Role and
successful direct cleanup are already observed but the final assertion sees
`probe_control_eof == false`. GREEN changes only the owner's reducer after the exact Probe reap to
drain its retained control read fd through `read == 0`, write
`FixtureRecord::ProbeControlEof(true)` on fd `5`, and let Watchdog decode that record before the
outer report; it adds no writer, release close, process, status-EOF record, or topology change.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e probe_control_eof_follows_the_sole_probe_writer -- --exact --nocapture --test-threads=1
```

Append exactly: `Native signal fixtures now expose Probe-control EOF when the sole Probe writer
exits; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs \
  crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: close native fixture control writers"
```

Freeze and obtain both reviews before F5b.

F5b adds `control_records_never_cross_into_terminal_bytes`. Its compiling RED writes the literal
semantic record `PROBE visible` to Probe stdout after the already-valid typed Role, while also
writing `TTY visible\n`; the test reaches its final byte-separation assertion with both semantic
items otherwise present and fails only because PTY bytes contain `PROBE`. GREEN writes the semantic
record only through fd `6`, relays it through fd `5`, and leaves Probe stdout for terminal bytes.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e control_records_never_cross_into_terminal_bytes -- --exact --nocapture --test-threads=1
```

Append exactly: `Native signal fixtures now keep Probe control records separate from PTY terminal
bytes; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs \
  crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: isolate native fixture control from pty"
```

Freeze and obtain both reviews before F5c.

```rust
let report = launch_fixture(&["protocol-v1", "watchdog", "fd-topology"]).unwrap();
assert!(report.probe_control_eof, "sole Probe writer did not close");
assert!(report.supervisor_status_eof, "sole Supervisor writer did not close");
assert_eq!(report.control_records, ["PROBE visible"]);
assert_eq!(report.terminal_bytes, b"TTY visible\r\n");
assert!(!report.terminal_bytes.windows(5).any(|bytes| bytes == b"PROBE"));
```

After F5b GREEN, run the combined regression below and require exactly `1 passed; 0 failed`. It is
not another RED/GREEN cycle and introduces no implementation; it proves the two already-frozen
observations coexist in one report.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e fixture_fd_topology_observes_eof_and_separates_control_from_pty -- --exact --nocapture --test-threads=1
```

F5c adds `fixture_builds_a_non_orphaned_foreground_probe_group` without fabricating an equal-PGID
state. The compiling RED retains F4's real same-session, distinct nonzero Supervisor and Probe
groups and records the actual initial `tcgetpgrp`, which is the Supervisor group because no
foreground handoff exists yet. The test first asserts same SID and distinct PGIDs successfully,
then fails only at its final `foreground_pgid == probe_pgid` assertion. GREEN adds only the parent
SessionSupervisor's `SIGTTOU` mask snapshot, temporary block, one
`tcsetpgrp(PTY_SLAVE_FD, probe_pid)`, exact mask restoration on success and failure, and actual
`tcgetpgrp` observation. The new handoff is inserted after typed Role/group verification and before
the already-frozen close of `release_write`; only after the handoff does Supervisor close that
writer to release Probe and then reap it while retaining control fd `6`. Failure still kills the
group/PID before closing release. It does not call or change `setpgid`; F4q already created and
verified the distinct Probe group in its Probe-only GREEN addition.

```bash
cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e fixture_builds_a_non_orphaned_foreground_probe_group -- --exact --nocapture --test-threads=1
```

Qualified RED: compilation succeeds, exactly one test reaches the final foreground assertion;
`sid`, `supervisor_pgid`, and `probe_pgid` already describe the real distinct topology, while
`foreground_pgid == supervisor_pgid != probe_pgid`. An equal-PGID fixture, missing topology,
timeout, earlier assertion, or zero tests is invalid. GREEN reruns the unchanged command for
exactly `1 passed; 0 failed`.

Append exactly: `Native signal fixtures now hand the controlling PTY foreground to the
already-distinct non-orphaned Probe group with exact SIGTTOU mask restoration; production remains
dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs \
  crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: hand native fixture pty foreground to probe"
```

- [ ] **F6: Add real stop/continue, direct-parent reap, and outer containment, then commit.**

F6 extends F4q's frozen Probe subchain; it does not rebuild the already-live Watchdog-Supervisor
scaffold, bypass the typed Role gate, merge fd-6 control with fd-8 release, replace tag-5
`ProbeControlEof(bool)`, or invent a Supervisor-status EOF record.

Implement `FixtureSuccess`, `FixtureHang`, `DefaultStopResume`, `ParkedProcessTree`, state decoding, and every deadline/reap guard. First route the test-only `DefaultStopResume` scenario to report `Exited(0)` without stopping; add `fixture_observes_and_reaps_a_real_stopped_probe` to the integration target. Run: `cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e fixture_observes_and_reaps_a_real_stopped_probe -- --exact --nocapture --test-threads=1`. Expected qualified RED: exactly one integration test invokes only Watchdog, reaches the stdout-report assertion, and reports `Exited(0)` where `Stopped(SIGTSTP)` was required; timeout or zero tests is invalid RED evidence.

GREEN requirements: SessionSupervisor alone waits Probe with `WNOHANG | WUNTRACED | WCONTINUED`, validates stop, sends CONT, validates continued, and directly reaps; every timeout path continues a stopped child before kill/reap. The frozen fd-8 release remains separate from typed fd-6 control in every new scenario; no F6 branch closes control to release or adds a release byte. Watchdog directly reaps SessionSupervisor. `fixture_outer_timeout_kills_parked_setsid_tree` streams validated IDs before parking, rejects timeout as semantic success, and uses failure guards for every PID/PGID. Outer `run_bounded_capped` remains the catastrophic tree fuse described above. Linux PTY `EIO` is EOF only after an observed terminal wait state. Rerun the unchanged stop command and expect `1 passed; 0 failed`; then run `cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e fixture_outer_timeout_kills_parked_setsid_tree -- --exact --nocapture --test-threads=1` and `cargo test -p marion-supervisor --locked --lib run::tests::a_tool_call_child_that_setsid_escaped_the_group_is_dead_after_the_bound_expires -- --exact --nocapture`, requiring exactly one passed test per command.

Append exactly: `Native signal fixtures now observe real stop/continue states, retain direct-parent reaping, and bound a parked setsid tree with layered containment; production remains dark and M3 remains [partial].`

```bash
git add crates/marion-supervisor/src/native_signal_fixture.rs crates/marion-supervisor/tests/native_signal_e2e.rs MILESTONES.md
git commit -m "test: contain native signal process trees"
```

- [ ] **F7: Migrate old process probes to the dedicated binary without behavior change, then commit.**

Every migrated scenario reuses F4q's real Probe subchain and the F4r/F4s status/exec observations;
none may fall back to the superseded no-Probe path. Each relayed Probe-control EOF observation uses
tag 5, while Watchdog derives Supervisor-status EOF only from its local fd-5 read-zero.

Replace every existing signal-test `Command::output`, `run_isolated_signal_probe`, or current-test-exe reexec with the feature helper and bounded integration harness. Move the process-dependent exact-action restoration/reacquisition behavior out of `native_relay::tests::relay_signal_guard_restores_every_prior_action_and_reacquires` and into the required-feature integration test `native_signal_e2e_exact_actions_restore_and_reacquire`; Outer launches only Watchdog, and SessionSupervisor owns every real Probe wait. Any helper-free action-byte decoder/reducer assertion may remain under a separately named `native_relay::tests::exact_action_snapshot_round_trips` unit test, but it must not spawn or call `current_exe`. Run the integration behavior before and after the refactor; results must match and no libtest reexec env/test name remains.

`cargo test -p marion-supervisor --locked --features native-signal-fixture --test native-signal-e2e native_signal_e2e_exact_actions_restore_and_reacquire -- --exact --nocapture --test-threads=1`

Expected both times: `test result: ok. 1 passed; 0 failed; ...`; this is a no-behavior fixture refactor, not claimed as a RED/GREEN production cycle. Then run `cargo test -p marion-supervisor --locked --lib --no-run` and every process fixture individually through `--features native-signal-fixture --test native-signal-e2e <exact-name> -- --exact --nocapture --test-threads=1`; every invocation must select exactly one test. Migrated fixtures retain fd 6 for typed control and fd 8 for EOF-only release; a legacy probe may not collapse them. If the helper-free reducer remains, run `cargo test -p marion-supervisor --locked --lib native_relay::tests::exact_action_snapshot_round_trips -- --exact --nocapture` separately. Append exactly: `Native signal process fixtures now own bounded subprocess, distinct control/release pipes, PTY, stop/continue, and reap mechanics; production relay dispatch remains dark and M3 remains [partial].`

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
| Unknown-sentinel migration and typed Role record | 1 F4a | every former tag-3 sentinel moves to unassigned tag 6 before literal Role tag-3 RED/GREEN |
| Typed ExecStarted record | 1 F4b | literal tag-4 bytes, exact length/kind/phase decoder rejection matrix, and exhaustive code-less encoder rejection for every unadmitted Rust-side ProbeState |
| Internal Probe-control EOF record | 1 F4c | exact false/true tag-5 frames, total one-byte length/value errors, tag-6 precedence regression, and no status-EOF record |
| ExecErrorEof report framing and mirror | 1 F4d | exact five-byte tag-2 payload, scenario-first decode, typed booleans, both Probe-control EOF values, exact admitted shapes |
| Collision-safe PTY scratch allocation | 1 F4e | targets 64/65, minima 66/66, retained scratch 66/67, out-of-range rejection, zero-op overflow |
| Portable PTY stable normalization | 1 F4f | unsafe conditional raw-opener seam with explicit justified calls, opaque/unowned failed-`openpty` outputs, success-only adoption, seven-row outer zero-op preflight, exact 15-call success trace and 15 ordinal `EIO` prefixes, alias-safe raw-scratch-stable ownership, forced-alias blocking/CLOEXEC/isatty proof, and opener/duplicator composition without cleanup aggregation |
| Existing PTY setup-primary preservation | 1 F4g | exact tuple-returning unsafe `PtyFdOps::openpty`; unsafe target-slot relinquishment; warning-clean exact six-stage, Close-only dense six-slot disarm-before-close ledger; ownership-valid both-negative/master-only/slave-only/equal malformed-Ok rows plus valid distinct pair; reachable pre-map and post-map setup-primary rows retain the exact setup error plus three/all-six ordered failures; sole private primary-only exit classifier consumes both primary-Close fields while its companion failure helper separately consumes cleanup fields without influence; exact compile/source/enumerated-runtime proof split; no-primary `cleanup.pop()` is source-frozen without a passing F4g selector regression |
| First PTY progression-close promotion | 1 F4h | Close remains the sole error; F4h alone owns the all-six no-primary last-vs-first RED, wrong stable-slave primary plus earlier-five cleanup, promoted-entry and partition mutations, and selector-only GREEN that promotes raw-master while retaining the later-five cleanup partition |
| Retained null-terminated argv/environment | 1 F4i | pointer identity/count/null tails and interior-NUL rejection without a child body |
| Error-first maps, close sets, and release pipe | 1 F4j | literal arrays, every source/opposite above fd 8, fd-8 release, original-source failure sink |
| General capped bounded runner | 1 F4k | authoritative `run.rs` API, exact per-stream limits, discard-through-EOF, zero-limit and existing-runner regressions |
| Sole integration runner/reducer migration | 1 F4l | exact 4107/4096 caps and timeout/signal/status/truncation/decode precedence runs |
| Nonblocking direct-child waits | 1 F4m | compile-valid wait types, exact-PID WNOHANG/counters/nonempty-owner polling/one deadline |
| Dedicated Probe release readiness | 1 F4n | positive-read RED, fd-8 EOF/error matrix, fd-6 typed control remains live |
| Cleanup aggregation and fail-closed ownership | 1 F4o | extend F4g carrier in place to a warning-clean eleven-stage enum with exactly five process stages and three process errors; retain the exact field-consuming primary-Close classifier arm and replace only both formerly irrefutable cleanup-source Close destructures with the PTY-only exhaustive no-wildcard unreachable match and the companion failure helper's non-panicking exhaustive consumer; prove cleanup cannot influence classification, one direct child, exact kill/release/wait counts, retained primary, abort decision |
| Allocation-free raw-child failure program | 1 F4p | full body first appears here; audited errno 0.3.14 cfg, signed i32 BE, partial/EINTR writes, original-source fallback |
| Typed Probe subchain on live scaffold | 1 F4q | real read-zero true and retained-reader false travel only as exact tag-5 records before report construction; GREEN adds Probe Role/release/group/direct reap |
| Real Supervisor-status EOF | 1 F4r | frozen live chain decodes tag 5; RED omits only bounded fd-5 read-zero and GREEN derives status EOF locally with no record |
| Successful-exec CLOEXEC proof | 1 F4s | fd-7 exec EOF before typed records; fd 6/8 survive; exact causal frames differ only at exec bool |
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
- [ ] Confirm F4a-F4s are nineteen frozen commits and Task 1 has thirty-one implementation
      commits, with exact subjects, milestone evidence, one compile-qualified final-assertion RED
      per causal slice, reviewed dependency edges, and no F5 behavior before reviewed F4s.
- [ ] Confirm both authoritative Task 1 file maps list `crates/marion-supervisor/src/run.rs`, F4k
      stages that path, and F4 uses only its public `run_bounded_capped` for integration launch while
      preserving every `run_bounded` caller, one integration acceptance reducer, exact
      feature/atomic/OS/arch gates with unsupported-host compile failure, and no manual/copied
      containment path.
- [ ] Confirm every raw-fork source/opposite is above fd 8, argv/env pointer arrays are
      retained/null-terminated, fd 7 alone gains CLOEXEC while fd 6/8 survive, child calls follow
      the locked order, and no forbidden post-fork Rust operation exists.
- [ ] Confirm F4f treats every failed-`openpty` output as opaque, unowned, untrusted, and ignored;
      snapshots the real primary immediately; transfers ownership only on Success; closes each
      distinct nonnegative invalid-success output once; and preserves the exact target/open/scratch/
      map/flag/isatty error order and labels.
- [ ] Confirm at F4f HEAD that `open_raw_pty_with` is unsafe everywhere with the exact conditional
      `Ok`-transfers-distinct-nonnegative/`Err`-transfers-nothing contract and explicit justified
      calls; then confirm F4g deletes both raw-opener helper names, makes `LibcPtyFdOps::openpty` the
      sole syscall path, returns the owned raw pair through the tuple-returning trait method, and
      deletes every adopter/helper rather than retaining success-specific adoption.
- [ ] Confirm at F4f HEAD that the five sentinel rows leave every nonnegative failure observation open, all seven
      rejected targets call neither opener nor duplicator, the success trace is exactly 15 attempts,
      every ordinal `EIO` stops at its exact prefix with exact label/fd and full RAII unwind,
      F4f's `open_pty_at` remains one forwarding expression, and no probe state or F4g/F4h behavior
      enters F4f production; then confirm F4g replaces the removed failure-output table with its
      tuple-Err path and four end-to-end malformed-Ok ownership rows through the replacement
      interface.
- [ ] Confirm the exact future F4g-only unsafe `PtyFdOps`, six-slot `PtyFdLedger`, unsafe
      `open_pty_at_with_ops`, and unsafe `open_pty_at -> Result<StablePty, FixtureFailure>`
      declarations remain fixed; F4f compiles only its provisional opener-plus-duplicator seams,
      and F4g replaces those seams rather than coexisting with or introducing them early.
- [ ] Confirm exact F4g signature
      `PtyFdOps::openpty(&mut self) -> Result<(libc::c_int, libc::c_int), std::io::Error>`; every
      F4g real/test adapter is an `unsafe impl` with success/error transfer laws;
      every accepted raw target call explicitly relinquishes both slots; close disarms before one
      attempt including `EINTR`; normal paths drain every armed stage; and Drop is fallback only.
- [ ] Confirm F4g returns an `openpty` Err before reading failed local outputs; has no adopter;
      arms actual distinct nonnegative Ok observations before validation; treats both-negative,
      master-only, slave-only, and equal as exact `InvalidPtyOutput` primaries with dense typed
      cleanup; treats distinct nonnegative as valid; calls `into_raw_fd` only on Ok with no retained
      owner; and uses only real descriptors for every transfer-success path.
- [ ] Confirm the F4g proof inventory has exactly two compile-diagnostic classes (safe trait with
      unsafe impl; unsafe trait with safe impl), source-reviews both unsafe entry qualifiers/Err
      no-read/arm safety/Ok-only owner transfer plus provisional `cleanup.pop()`, and runs only the
      enumerated F4g-owned stage-label/order/continuation/trace/setup-primary/cleanup-vector
      mutations with valid real owners through a named assertion and a restored
      `1 passed; 0 failed` command. Reject F4g selector runtime claims, fake-fd, retained-alias,
      function-pointer-coercion, and read-only-Err mutation claims.
- [ ] Confirm F4g row A cannot name an already-closed raw stage, retains exact `dup2-slave` plus
      master-scratch/slave-scratch/stable-master failures, while row B retains master GETFL plus all
      six stages; stable slave is absent before failed dup2 and present only after successful map.
- [ ] Confirm source review freezes F4g's last-close `cleanup.pop()` and earlier-cleanup partition
      without a passing F4g selector regression; F4h alone runtime-kills last-vs-first selection,
      promoted-entry removal, and both primary/cleanup partitions, makes raw-master primary with
      the later five cleanup, and keeps the unchanged setup-primary test GREEN.
- [ ] Confirm F4g/F4h declare exactly `RawMaster`, `RawSlave`, `MasterScratch`, `SlaveScratch`,
      `StableMaster`, and `StableSlave` plus solely the Close cleanup error; the six names and F4o's
      full eleven names have no common prefix/suffix and pass feature-library Clippy
      `-D warnings` without an `enum_variant_names` allow/expect; F4g uses exact `cleanup.pop()?`
      plus both irrefutable cleanup-source Close destructures; F4h changes only the selector to
      first; and F4o retains the exact field-consuming primary-`Close` classifier arm, appends the
      exact five process stages and three process errors, then replaces only the aggregator
      cleanup-source destructure with the exhaustive no-wildcard PTY match and the companion
      helper's cleanup-source destructure with exhaustive non-panicking field consumption.
- [ ] Confirm exact private `fixture_error_exit_code(FixtureError) -> i32` and
      `fixture_failure_exit_code(FixtureFailure) -> i32` signatures and F4g bodies; `run_role` and
      `watchdog_main` return `FixtureFailure`; `main` classifies Err through the companion helper;
      the sole classifier consumes exact primary-`Close` fields through its separate arm while the
      companion helper separately consumes cleanup fields; no active primary-`Close` rest wildcard
      or second classifier exists; cleanup has no output/log/diagnostic/exit influence; malformed
      argv/Ok/write-flush and the wrapper/binary remain unchanged; F4o retains that primary arm,
      updates only cleanup-source destructures, and still calls `fixture_error_exit_code(primary)`.
- [ ] Confirm the frozen F4g/F4h private-module counts are respectively exactly
      `20 passed; 0 failed; 681 filtered out` and `21 passed; 0 failed; 681 filtered out`, both keep
      integration at `13 passed; 0 failed`, F4g and F4h remain one implementation slice each, and
      Task 1 remains thirty-one implementation microcommits.
- [ ] Confirm the feature-only exact errno 0.3.14 direct edge is absent from normal/default targets,
      its Unix allocation-free body was re-audited, and Marion declares no errno ABI symbol.
- [ ] Confirm every commit contains exactly one logical slice plus `MILESTONES.md`, with M3 still `[partial]`.
- [ ] Confirm all process owners reap their direct children and every real-stop path has an absolute watchdog.
- [ ] Confirm exact terminal and OFD restoration on success, primary failure, flush failure, action failure, reblock failure, detach, termination, and stop/resume.
- [ ] Confirm no production dispatcher reaches `native_relay::run` and no public/test feature enables it.
- [ ] Confirm four native CI jobs pass; absence of a native ARM runner blocks the matrix claim rather than becoming a skip.
- [ ] Run forbidden-term scan, `git diff --check`, file-scope audit, and a full plan-to-spec type/signature consistency pass.

Plan execution is subagent-driven task by task. Runtime enablement, user-facing claims, screenshots, and TUI video belong to the later explicit activation plan after these four-native-runtime gates are green.

use std::ffi::OsStr;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

const PROTOCOL_SELECTOR: &str = "protocol-v1";
const PROTOCOL_MAGIC: [u8; 4] = *b"MSF1";
const PROTOCOL_VERSION: u8 = 1;
const TERMINAL_BYTES_TAG: u8 = 1;
const SCENARIO_REPORT_TAG: u8 = 2;
const ROLE_TAG: u8 = 3;
const PROBE_STATE_TAG: u8 = 4;
const PROBE_CONTROL_EOF_TAG: u8 = 5;
#[cfg(test)]
const UNKNOWN_TAG_SENTINEL: u8 = 6;
const DISPATCH_WATCHDOG_SCENARIO: u8 = 1;
const EXEC_ERROR_EOF_SCENARIO: u8 = 2;
const HEADER_BYTES: usize = 10;
const MAX_RECORD_BYTES: usize = 4096;
const ENTRY_THREAD_SAME: &str = "entry-thread=same";
const ENTRY_THREAD_DIFFERENT: &str = "entry-thread=different";
pub(crate) const PROBE_RELEASE_FD: libc::c_int = 8;
pub(crate) const STABLE_FD_CEILING: libc::c_int = PROBE_RELEASE_FD;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PtyTargets {
    master: libc::c_int,
    slave: libc::c_int,
    scratch_min: libc::c_int,
}

#[cfg_attr(not(test), allow(dead_code))]
struct StablePty {
    master: OwnedFd,
    slave: OwnedFd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenPtyOutcome {
    Success,
    Failure,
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

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FdIdentity {
    device: u64,
    inode: u64,
    rdevice: u64,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug)]
enum FixtureError {
    InvalidRole,
    InvalidPtyTargets {
        master: libc::c_int,
        slave: libc::c_int,
    },
    StableFdOverflow {
        ceiling: libc::c_int,
        master: libc::c_int,
        slave: libc::c_int,
    },
    InvalidScratchFd {
        fd: libc::c_int,
        minimum: libc::c_int,
    },
    InvalidPtyOutput {
        master: libc::c_int,
        slave: libc::c_int,
    },
    PtyOperation {
        operation: &'static str,
        fd: Option<libc::c_int>,
        source: std::io::Error,
    },
    Protocol(ProtocolError),
}

pub(super) fn main() -> ! {
    let mut args = std::env::args_os();
    let _program = args.next();
    let protocol = args.next();
    let role = args.next().and_then(|arg| parse_role(&arg));
    let scenario = args.next().and_then(|arg| parse_scenario(&arg));

    if protocol.as_deref() != Some(OsStr::new(PROTOCOL_SELECTOR))
        || args.next().is_some()
        || role.is_none()
        || scenario.is_none()
    {
        std::process::exit(64);
    }

    let role = role.expect("validated role");
    let scenario = scenario.expect("validated scenario");
    let entry_thread = EntryThreadWitness::capture_after_argv_parse();
    match run_role(role, scenario, &entry_thread) {
        Ok(()) => std::process::exit(0),
        Err(FixtureError::InvalidRole) => std::process::exit(64),
        Err(FixtureError::Protocol(_error)) => {
            let _read_protocol_payload = _error;
            std::process::exit(70);
        }
        Err(
            FixtureError::InvalidPtyTargets { .. }
            | FixtureError::StableFdOverflow { .. }
            | FixtureError::InvalidScratchFd { .. }
            | FixtureError::InvalidPtyOutput { .. }
            | FixtureError::PtyOperation { .. },
        ) => std::process::exit(70),
    }
}

fn run_role(
    role: FixtureRole,
    scenario: FixtureScenario,
    entry_thread: &EntryThreadWitness,
) -> Result<(), FixtureError> {
    match role {
        FixtureRole::Watchdog => watchdog_main(scenario, entry_thread),
        FixtureRole::SessionSupervisor | FixtureRole::Probe => Err(FixtureError::InvalidRole),
    }
}

fn parse_role(selector: &OsStr) -> Option<FixtureRole> {
    if selector == OsStr::new("watchdog") {
        Some(FixtureRole::Watchdog)
    } else if selector == OsStr::new("session-supervisor") {
        Some(FixtureRole::SessionSupervisor)
    } else if selector == OsStr::new("probe") {
        Some(FixtureRole::Probe)
    } else {
        None
    }
}

fn parse_scenario(selector: &OsStr) -> Option<FixtureScenario> {
    if selector == OsStr::new("dispatch-watchdog") {
        Some(FixtureScenario::DispatchWatchdog)
    } else if selector == OsStr::new("exec-error-eof") {
        Some(FixtureScenario::ExecErrorEof)
    } else {
        None
    }
}

fn pty_targets(
    master_target: libc::c_int,
    slave_target: libc::c_int,
) -> Result<PtyTargets, FixtureError> {
    if master_target < 0 || slave_target < 0 || master_target == slave_target {
        return Err(FixtureError::InvalidPtyTargets {
            master: master_target,
            slave: slave_target,
        });
    }

    let scratch_min = STABLE_FD_CEILING
        .max(master_target)
        .max(slave_target)
        .checked_add(1)
        .ok_or(FixtureError::StableFdOverflow {
            ceiling: STABLE_FD_CEILING,
            master: master_target,
            slave: slave_target,
        })?;

    Ok(PtyTargets {
        master: master_target,
        slave: slave_target,
        scratch_min,
    })
}

fn validate_scratch_fd(
    fd: libc::c_int,
    source: libc::c_int,
    targets: PtyTargets,
    retained: Option<libc::c_int>,
) -> Result<(), FixtureError> {
    if fd < targets.scratch_min
        || fd <= targets.master
        || fd <= targets.slave
        || fd == source
        || retained == Some(fd)
    {
        return Err(FixtureError::InvalidScratchFd {
            fd,
            minimum: targets.scratch_min,
        });
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
fn duplicate_cloexec(source: libc::c_int, minimum: libc::c_int) -> Result<OwnedFd, FixtureError> {
    let fd = unsafe { libc::fcntl(source, libc::F_DUPFD_CLOEXEC, minimum) };
    if fd < 0 {
        return Err(FixtureError::PtyOperation {
            operation: "fcntl(F_DUPFD_CLOEXEC)",
            fd: Some(source),
            source: std::io::Error::last_os_error(),
        });
    }

    // SAFETY: a successful F_DUPFD_CLOEXEC returns a new owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg_attr(not(test), allow(dead_code))]
fn allocate_pty_scratch_with<D>(
    master_source: BorrowedFd<'_>,
    slave_source: BorrowedFd<'_>,
    master_target: libc::c_int,
    slave_target: libc::c_int,
    mut duplicate: D,
) -> Result<[OwnedFd; 2], FixtureError>
where
    D: FnMut(libc::c_int, libc::c_int) -> Result<OwnedFd, FixtureError>,
{
    let targets = pty_targets(master_target, slave_target)?;
    let master_scratch = duplicate(master_source.as_raw_fd(), targets.scratch_min)?;
    let master_fd = master_scratch.as_raw_fd();
    validate_scratch_fd(master_fd, master_source.as_raw_fd(), targets, None)?;

    let slave_scratch = duplicate(slave_source.as_raw_fd(), targets.scratch_min)?;
    validate_scratch_fd(
        slave_scratch.as_raw_fd(),
        slave_source.as_raw_fd(),
        targets,
        Some(master_fd),
    )?;

    Ok([master_scratch, slave_scratch])
}

// SAFETY: on Success, the caller transfers each distinct nonnegative descriptor represented by
// master/slave; on Failure, neither integer conveys ownership.
unsafe fn adopt_openpty_outputs(
    outcome: OpenPtyOutcome,
    master: libc::c_int,
    slave: libc::c_int,
) -> Result<Option<[OwnedFd; 2]>, FixtureError> {
    if outcome == OpenPtyOutcome::Failure {
        return Ok(None);
    }

    if master < 0 || slave < 0 || master == slave {
        if master >= 0 {
            // SAFETY: the caller transfers ownership of every nonnegative output.
            drop(unsafe { OwnedFd::from_raw_fd(master) });
        }
        if slave >= 0 && slave != master {
            // SAFETY: the caller transfers ownership of every distinct nonnegative output.
            drop(unsafe { OwnedFd::from_raw_fd(slave) });
        }
        return Err(FixtureError::InvalidPtyOutput { master, slave });
    }

    // SAFETY: the successful outputs are distinct, nonnegative, and transferred by the caller.
    Ok(Some([unsafe { OwnedFd::from_raw_fd(master) }, unsafe {
        OwnedFd::from_raw_fd(slave)
    }]))
}

// SAFETY: if `open` returns `Ok(())`, it uniquely transfers every distinct nonnegative output for
// adoption; if `open` returns `Err(_)`, its outputs transfer no ownership and are ignored.
unsafe fn open_raw_pty_with<O>(open: O) -> Result<[OwnedFd; 2], FixtureError>
where
    O: FnOnce(&mut libc::c_int, &mut libc::c_int) -> Result<(), std::io::Error>,
{
    let mut master = -1;
    let mut slave = -1;
    match open(&mut master, &mut slave) {
        Ok(()) => {
            // SAFETY: Success transfers both outputs to this call site.
            let adopted = unsafe { adopt_openpty_outputs(OpenPtyOutcome::Success, master, slave) }?;
            Ok(adopted.expect("successful openpty adoption returns an owned pair"))
        }
        Err(source) => {
            // SAFETY: Failure conveys no ownership; the callee ignores both integers.
            let _ = unsafe { adopt_openpty_outputs(OpenPtyOutcome::Failure, master, slave) };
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

fn dup2_to_owned(
    source: libc::c_int,
    target: libc::c_int,
    operation: &'static str,
) -> Result<OwnedFd, FixtureError> {
    #[cfg(test)]
    if let Err(source_error) = record_pty_call(ObservedPtyCall::Dup2 {
        operation,
        source,
        target,
    }) {
        return Err(FixtureError::PtyOperation {
            operation,
            fd: Some(source),
            source: source_error,
        });
    }
    let fd = unsafe { libc::dup2(source, target) };
    if fd < 0 {
        return Err(FixtureError::PtyOperation {
            operation,
            fd: Some(source),
            source: std::io::Error::last_os_error(),
        });
    }

    // SAFETY: successful dup2 returns the newly owned target descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn fcntl_get(
    fd: libc::c_int,
    command: libc::c_int,
    operation: &'static str,
) -> Result<libc::c_int, FixtureError> {
    #[cfg(test)]
    if let Err(source) = record_pty_call(ObservedPtyCall::FcntlGet {
        operation,
        fd,
        command,
    }) {
        return Err(FixtureError::PtyOperation {
            operation,
            fd: Some(fd),
            source,
        });
    }
    let value = unsafe { libc::fcntl(fd, command) };
    if value < 0 {
        return Err(FixtureError::PtyOperation {
            operation,
            fd: Some(fd),
            source: std::io::Error::last_os_error(),
        });
    }
    Ok(value)
}

fn fcntl_set(
    fd: libc::c_int,
    command: libc::c_int,
    value: libc::c_int,
    operation: &'static str,
) -> Result<(), FixtureError> {
    #[cfg(test)]
    if let Err(source) = record_pty_call(ObservedPtyCall::FcntlSet {
        operation,
        fd,
        command,
        value,
    }) {
        return Err(FixtureError::PtyOperation {
            operation,
            fd: Some(fd),
            source,
        });
    }
    let result = unsafe { libc::fcntl(fd, command, value) };
    if result < 0 {
        return Err(FixtureError::PtyOperation {
            operation,
            fd: Some(fd),
            source: std::io::Error::last_os_error(),
        });
    }
    Ok(())
}

fn checked_isatty(fd: libc::c_int, operation: &'static str) -> Result<libc::c_int, FixtureError> {
    #[cfg(test)]
    if let Err(source) = record_pty_call(ObservedPtyCall::Isatty { operation, fd }) {
        return Err(FixtureError::PtyOperation {
            operation,
            fd: Some(fd),
            source,
        });
    }
    let result = unsafe { libc::isatty(fd) };
    if result == 0 {
        return Err(FixtureError::PtyOperation {
            operation,
            fd: Some(fd),
            source: std::io::Error::last_os_error(),
        });
    }
    Ok(result)
}

fn normalize_pty_pair_with<D>(
    raw: [OwnedFd; 2],
    targets: PtyTargets,
    duplicate: D,
) -> Result<StablePty, FixtureError>
where
    D: FnMut(libc::c_int, libc::c_int) -> Result<OwnedFd, FixtureError>,
{
    let [raw_master, raw_slave] = raw;
    let [master_scratch, slave_scratch] = allocate_pty_scratch_with(
        raw_master.as_fd(),
        raw_slave.as_fd(),
        targets.master,
        targets.slave,
        duplicate,
    )?;

    drop(raw_master);
    drop(raw_slave);

    let master = dup2_to_owned(master_scratch.as_raw_fd(), targets.master, "dup2-master")?;
    let slave = dup2_to_owned(slave_scratch.as_raw_fd(), targets.slave, "dup2-slave")?;

    drop(master_scratch);
    drop(slave_scratch);

    let master_fd = master.as_raw_fd();
    let old = fcntl_get(master_fd, libc::F_GETFL, "fcntl(F_GETFL)-master")?;
    fcntl_set(
        master_fd,
        libc::F_SETFL,
        old & !libc::O_NONBLOCK,
        "fcntl(F_SETFL)-master",
    )?;
    let old = fcntl_get(master_fd, libc::F_GETFD, "fcntl(F_GETFD)-master")?;
    fcntl_set(
        master_fd,
        libc::F_SETFD,
        old | libc::FD_CLOEXEC,
        "fcntl(F_SETFD)-master",
    )?;
    fcntl_get(master_fd, libc::F_GETFL, "fcntl(F_GETFL)-master-readback")?;
    fcntl_get(master_fd, libc::F_GETFD, "fcntl(F_GETFD)-master-readback")?;

    let slave_fd = slave.as_raw_fd();
    let old = fcntl_get(slave_fd, libc::F_GETFL, "fcntl(F_GETFL)-slave")?;
    fcntl_set(
        slave_fd,
        libc::F_SETFL,
        old & !libc::O_NONBLOCK,
        "fcntl(F_SETFL)-slave",
    )?;
    let old = fcntl_get(slave_fd, libc::F_GETFD, "fcntl(F_GETFD)-slave")?;
    fcntl_set(
        slave_fd,
        libc::F_SETFD,
        old | libc::FD_CLOEXEC,
        "fcntl(F_SETFD)-slave",
    )?;
    fcntl_get(slave_fd, libc::F_GETFL, "fcntl(F_GETFL)-slave-readback")?;
    fcntl_get(slave_fd, libc::F_GETFD, "fcntl(F_GETFD)-slave-readback")?;

    checked_isatty(slave_fd, "isatty-slave")?;

    Ok(StablePty { master, slave })
}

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

fn watchdog_main(
    scenario: FixtureScenario,
    entry_thread: &EntryThreadWitness,
) -> Result<(), FixtureError> {
    let record = FixtureRecord::ScenarioReport {
        scenario,
        report: ScenarioReport {
            role: FixtureRole::Watchdog,
            topology: None,
            states: vec![],
            terminal_bytes: vec![],
            control_records: vec![entry_thread.evidence_on_current_thread().to_owned()],
            probe_control_eof: false,
            supervisor_status_eof: false,
        },
    };
    let encoded = encode_record(&record).map_err(FixtureError::Protocol)?;
    {
        let stdout = std::io::stdout();
        let mut stdout = stdout.lock();
        if stdout.write_all(&encoded).is_err() || stdout.flush().is_err() {
            std::process::exit(74);
        }
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
enum FixtureRecord {
    TerminalBytes(Vec<u8>),
    ScenarioReport {
        scenario: FixtureScenario,
        report: ScenarioReport,
    },
    Role(FixtureRole),
    ProbeState(ProbeState),
    ProbeControlEof(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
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
enum FixtureRole {
    Watchdog,
    SessionSupervisor,
    Probe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum ProbeState {
    Phase(Phase),
    Stopped(libc::c_int),
    Continued,
    Exited(libc::c_int),
    Signaled(libc::c_int),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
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

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
enum ProtocolError {
    Truncated,
    BadMagic,
    UnsupportedVersion(u8),
    UnknownTag(u8),
    RecordTooLarge { bytes: usize, limit: usize },
    TrailingBytes { bytes: usize },
    UnknownRole(u8),
    InvalidThreadEvidence,
    UnsupportedScenarioReport,
    UnsupportedProbeStateEncoding,
    UnsupportedProbeState { kind: u8, value: u8 },
    InvalidBoolean { field: &'static str, value: u8 },
}

fn encode_record(record: &FixtureRecord) -> Result<Vec<u8>, ProtocolError> {
    match record {
        FixtureRecord::TerminalBytes(payload) => {
            let declared_len = payload.len();
            if declared_len > MAX_RECORD_BYTES {
                return Err(ProtocolError::RecordTooLarge {
                    bytes: declared_len,
                    limit: MAX_RECORD_BYTES,
                });
            }
            let mut encoded = Vec::with_capacity(HEADER_BYTES + payload.len());
            encoded.extend_from_slice(&PROTOCOL_MAGIC);
            encoded.push(PROTOCOL_VERSION);
            encoded.push(TERMINAL_BYTES_TAG);
            encoded.extend_from_slice(&(declared_len as u32).to_be_bytes());
            encoded.extend_from_slice(payload);
            Ok(encoded)
        }
        FixtureRecord::ScenarioReport { scenario, report }
            if *scenario == FixtureScenario::DispatchWatchdog
                && report.topology.is_none()
                && report.states.is_empty()
                && report.terminal_bytes.is_empty()
                && !report.probe_control_eof
                && !report.supervisor_status_eof =>
        {
            let [marker] = report.control_records.as_slice() else {
                return Err(ProtocolError::UnsupportedScenarioReport);
            };
            if !matches!(marker.as_str(), ENTRY_THREAD_SAME | ENTRY_THREAD_DIFFERENT) {
                return Err(ProtocolError::UnsupportedScenarioReport);
            }
            let role = match report.role {
                FixtureRole::Watchdog => 1,
                FixtureRole::SessionSupervisor => 2,
                FixtureRole::Probe => 3,
            };
            let marker_len = u16::try_from(marker.len()).expect("admitted marker length fits u16");
            let payload_len = 4 + marker.len();
            let mut encoded = Vec::with_capacity(HEADER_BYTES + payload_len);
            encoded.extend_from_slice(&PROTOCOL_MAGIC);
            encoded.push(PROTOCOL_VERSION);
            encoded.push(SCENARIO_REPORT_TAG);
            encoded.extend_from_slice(&(payload_len as u32).to_be_bytes());
            encoded.push(DISPATCH_WATCHDOG_SCENARIO);
            encoded.push(role);
            encoded.extend_from_slice(&marker_len.to_be_bytes());
            encoded.extend_from_slice(marker.as_bytes());
            Ok(encoded)
        }
        FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::ExecErrorEof,
            report,
        } => {
            if report.role != FixtureRole::Watchdog
                || report.topology.is_some()
                || !report.terminal_bytes.is_empty()
                || !report.control_records.is_empty()
            {
                return Err(ProtocolError::UnsupportedScenarioReport);
            }
            let all_exec_error_eof = match report.states.as_slice() {
                [] => 0,
                [ProbeState::Phase(Phase::ExecStarted)] => 1,
                _ => return Err(ProtocolError::UnsupportedScenarioReport),
            };
            let payload = [
                EXEC_ERROR_EOF_SCENARIO,
                1,
                all_exec_error_eof,
                u8::from(report.probe_control_eof),
                u8::from(report.supervisor_status_eof),
            ];
            let mut encoded = Vec::with_capacity(HEADER_BYTES + payload.len());
            encoded.extend_from_slice(&PROTOCOL_MAGIC);
            encoded.push(PROTOCOL_VERSION);
            encoded.push(SCENARIO_REPORT_TAG);
            encoded.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            encoded.extend_from_slice(&payload);
            Ok(encoded)
        }
        FixtureRecord::ScenarioReport { .. } => Err(ProtocolError::UnsupportedScenarioReport),
        FixtureRecord::Role(role) => {
            let role = match role {
                FixtureRole::Watchdog => 1,
                FixtureRole::SessionSupervisor => 2,
                FixtureRole::Probe => 3,
            };
            let mut encoded = Vec::with_capacity(HEADER_BYTES + 1);
            encoded.extend_from_slice(&PROTOCOL_MAGIC);
            encoded.push(PROTOCOL_VERSION);
            encoded.push(ROLE_TAG);
            encoded.extend_from_slice(&1_u32.to_be_bytes());
            encoded.push(role);
            Ok(encoded)
        }
        FixtureRecord::ProbeState(ProbeState::Phase(Phase::ExecStarted)) => {
            let mut encoded = Vec::with_capacity(HEADER_BYTES + 2);
            encoded.extend_from_slice(&PROTOCOL_MAGIC);
            encoded.push(PROTOCOL_VERSION);
            encoded.push(PROBE_STATE_TAG);
            encoded.extend_from_slice(&2_u32.to_be_bytes());
            encoded.extend_from_slice(&[1, 1]);
            Ok(encoded)
        }
        FixtureRecord::ProbeState(_) => Err(ProtocolError::UnsupportedProbeStateEncoding),
        FixtureRecord::ProbeControlEof(eof) => {
            let mut encoded = Vec::with_capacity(HEADER_BYTES + 1);
            encoded.extend_from_slice(&PROTOCOL_MAGIC);
            encoded.push(PROTOCOL_VERSION);
            encoded.push(PROBE_CONTROL_EOF_TAG);
            encoded.extend_from_slice(&1_u32.to_be_bytes());
            encoded.push(u8::from(*eof));
            Ok(encoded)
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn decode_record(encoded: &[u8]) -> Result<FixtureRecord, ProtocolError> {
    if encoded.len() < HEADER_BYTES {
        return Err(ProtocolError::Truncated);
    }
    if encoded[..PROTOCOL_MAGIC.len()] != PROTOCOL_MAGIC {
        return Err(ProtocolError::BadMagic);
    }
    if encoded[4] != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(encoded[4]));
    }
    if !matches!(
        encoded[5],
        TERMINAL_BYTES_TAG
            | SCENARIO_REPORT_TAG
            | ROLE_TAG
            | PROBE_STATE_TAG
            | PROBE_CONTROL_EOF_TAG
    ) {
        return Err(ProtocolError::UnknownTag(encoded[5]));
    }
    let payload_len = u32::from_be_bytes(encoded[6..10].try_into().expect("fixed-size header"));
    let payload_len = usize::try_from(payload_len).expect("u32 fits usize on supported targets");
    if payload_len > MAX_RECORD_BYTES {
        return Err(ProtocolError::RecordTooLarge {
            bytes: payload_len,
            limit: MAX_RECORD_BYTES,
        });
    }
    if encoded.len() < HEADER_BYTES + payload_len {
        return Err(ProtocolError::Truncated);
    }
    if encoded.len() > HEADER_BYTES + payload_len {
        return Err(ProtocolError::TrailingBytes {
            bytes: encoded.len() - HEADER_BYTES - payload_len,
        });
    }
    let payload = &encoded[HEADER_BYTES..HEADER_BYTES + payload_len];
    match encoded[5] {
        TERMINAL_BYTES_TAG => Ok(FixtureRecord::TerminalBytes(payload.to_vec())),
        SCENARIO_REPORT_TAG => {
            if payload.is_empty() {
                return Err(ProtocolError::Truncated);
            }
            match payload[0] {
                DISPATCH_WATCHDOG_SCENARIO => {
                    if payload.len() < 4 {
                        return Err(ProtocolError::Truncated);
                    }
                    let role = match payload[1] {
                        1 => FixtureRole::Watchdog,
                        2 => FixtureRole::SessionSupervisor,
                        3 => FixtureRole::Probe,
                        role => return Err(ProtocolError::UnknownRole(role)),
                    };
                    let marker_len = usize::from(u16::from_be_bytes([payload[2], payload[3]]));
                    if payload.len() < 4 + marker_len {
                        return Err(ProtocolError::Truncated);
                    }
                    if payload.len() > 4 + marker_len {
                        return Err(ProtocolError::TrailingBytes {
                            bytes: payload.len() - 4 - marker_len,
                        });
                    }
                    let marker_bytes = &payload[4..];
                    if !marker_bytes.is_ascii() {
                        return Err(ProtocolError::InvalidThreadEvidence);
                    }
                    let marker = std::str::from_utf8(marker_bytes).expect("ASCII is valid UTF-8");
                    if !matches!(marker, ENTRY_THREAD_SAME | ENTRY_THREAD_DIFFERENT) {
                        return Err(ProtocolError::InvalidThreadEvidence);
                    }
                    Ok(FixtureRecord::ScenarioReport {
                        scenario: FixtureScenario::DispatchWatchdog,
                        report: ScenarioReport {
                            role,
                            topology: None,
                            states: vec![],
                            terminal_bytes: vec![],
                            control_records: vec![marker.to_owned()],
                            probe_control_eof: false,
                            supervisor_status_eof: false,
                        },
                    })
                }
                EXEC_ERROR_EOF_SCENARIO => {
                    if payload.len() < 5 {
                        return Err(ProtocolError::Truncated);
                    }
                    if payload.len() > 5 {
                        return Err(ProtocolError::TrailingBytes {
                            bytes: payload.len() - 5,
                        });
                    }
                    let role = match payload[1] {
                        1 => FixtureRole::Watchdog,
                        2 | 3 => return Err(ProtocolError::UnsupportedScenarioReport),
                        role => return Err(ProtocolError::UnknownRole(role)),
                    };
                    let all_exec_error_eof = match payload[2] {
                        0 => false,
                        1 => true,
                        value => {
                            return Err(ProtocolError::InvalidBoolean {
                                field: "all_exec_error_eof",
                                value,
                            });
                        }
                    };
                    let probe_control_eof = match payload[3] {
                        0 => false,
                        1 => true,
                        value => {
                            return Err(ProtocolError::InvalidBoolean {
                                field: "probe_control_eof",
                                value,
                            });
                        }
                    };
                    let supervisor_status_eof = match payload[4] {
                        0 => false,
                        1 => true,
                        value => {
                            return Err(ProtocolError::InvalidBoolean {
                                field: "supervisor_status_eof",
                                value,
                            });
                        }
                    };
                    let states = if all_exec_error_eof {
                        vec![ProbeState::Phase(Phase::ExecStarted)]
                    } else {
                        vec![]
                    };
                    Ok(FixtureRecord::ScenarioReport {
                        scenario: FixtureScenario::ExecErrorEof,
                        report: ScenarioReport {
                            role,
                            topology: None,
                            states,
                            terminal_bytes: vec![],
                            control_records: vec![],
                            probe_control_eof,
                            supervisor_status_eof,
                        },
                    })
                }
                _ => Err(ProtocolError::UnsupportedScenarioReport),
            }
        }
        ROLE_TAG => {
            if payload.is_empty() {
                return Err(ProtocolError::Truncated);
            }
            if payload.len() > 1 {
                return Err(ProtocolError::TrailingBytes {
                    bytes: payload.len() - 1,
                });
            }
            let role = match payload[0] {
                1 => FixtureRole::Watchdog,
                2 => FixtureRole::SessionSupervisor,
                3 => FixtureRole::Probe,
                role => return Err(ProtocolError::UnknownRole(role)),
            };
            Ok(FixtureRecord::Role(role))
        }
        PROBE_STATE_TAG => {
            if payload.len() < 2 {
                return Err(ProtocolError::Truncated);
            }
            if payload.len() > 2 {
                return Err(ProtocolError::TrailingBytes {
                    bytes: payload.len() - 2,
                });
            }
            match (payload[0], payload[1]) {
                (1, 1) => Ok(FixtureRecord::ProbeState(ProbeState::Phase(
                    Phase::ExecStarted,
                ))),
                (kind, value) => Err(ProtocolError::UnsupportedProbeState { kind, value }),
            }
        }
        PROBE_CONTROL_EOF_TAG => {
            if payload.is_empty() {
                return Err(ProtocolError::Truncated);
            }
            if payload.len() > 1 {
                return Err(ProtocolError::TrailingBytes {
                    bytes: payload.len() - 1,
                });
            }
            match payload[0] {
                0 => Ok(FixtureRecord::ProbeControlEof(false)),
                1 => Ok(FixtureRecord::ProbeControlEof(true)),
                value => Err(ProtocolError::InvalidBoolean {
                    field: "probe_control_eof",
                    value,
                }),
            }
        }
        tag => Err(ProtocolError::UnknownTag(tag)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::IntoRawFd as _;

    fn fd_identity(fd: libc::c_int) -> FdIdentity {
        let mut status = std::mem::MaybeUninit::<libc::stat>::uninit();
        let result = unsafe { libc::fstat(fd, status.as_mut_ptr()) };
        assert_eq!(
            result,
            0,
            "fstat({fd}) failed: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: successful fstat initialized the complete stat value.
        let status = unsafe { status.assume_init() };
        FdIdentity {
            device: status.st_dev as u64,
            inode: status.st_ino as u64,
            rdevice: status.st_rdev as u64,
        }
    }

    fn assert_ebadf(fd: libc::c_int) {
        let result = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        let source = std::io::Error::last_os_error();
        assert_eq!(result, -1, "fd {fd} unexpectedly remained open");
        assert_eq!(source.raw_os_error(), Some(libc::EBADF));
    }

    fn reserve_64_through_67() -> (std::fs::File, [OwnedFd; 4]) {
        let source = std::fs::File::open("/dev/null").expect("open reservation source");
        assert!(
            source.as_raw_fd() < 64,
            "reservation source must remain below the deterministic range"
        );
        let fd64 = duplicate_cloexec(source.as_raw_fd(), 64).expect("reserve fd 64");
        let fd65 = duplicate_cloexec(source.as_raw_fd(), 65).expect("reserve fd 65");
        let fd66 = duplicate_cloexec(source.as_raw_fd(), 66).expect("reserve fd 66");
        let fd67 = duplicate_cloexec(source.as_raw_fd(), 67).expect("reserve fd 67");
        assert_eq!(
            [
                fd64.as_raw_fd(),
                fd65.as_raw_fd(),
                fd66.as_raw_fd(),
                fd67.as_raw_fd(),
            ],
            [64, 65, 66, 67]
        );
        (source, [fd64, fd65, fd66, fd67])
    }

    #[test]
    fn portable_pty_pair_is_blocking_cloexec_and_normalized() {
        let _open_pty_at: fn(libc::c_int, libc::c_int) -> Result<StablePty, FixtureError> =
            open_pty_at;

        fn assert_invalid_output(
            error: FixtureError,
            expected_master: libc::c_int,
            expected_slave: libc::c_int,
        ) {
            match error {
                FixtureError::InvalidPtyOutput { master, slave } => {
                    assert_eq!((master, slave), (expected_master, expected_slave));
                }
                other => panic!("expected InvalidPtyOutput, got {other:?}"),
            }
        }

        fn assert_pty_operation(
            error: FixtureError,
            expected_operation: &'static str,
            expected_fd: Option<libc::c_int>,
            expected_errno: libc::c_int,
        ) {
            match error {
                FixtureError::PtyOperation {
                    operation,
                    fd,
                    source,
                } => {
                    assert_eq!(operation, expected_operation);
                    assert_eq!(fd, expected_fd);
                    assert_eq!(source.raw_os_error(), Some(expected_errno));
                }
                other => panic!("expected PtyOperation, got {other:?}"),
            }
        }

        for (master, slave) in [
            (-1, 65),
            (64, -1),
            (64, 64),
            (-1, libc::c_int::MAX),
            (libc::c_int::MAX, libc::c_int::MAX),
        ] {
            let opener_calls = std::cell::Cell::new(0usize);
            let duplicate_calls = std::cell::Cell::new(0usize);
            let error = match open_pty_at_with(
                master,
                slave,
                || {
                    opener_calls.set(opener_calls.get() + 1);
                    panic!("invalid target reached PTY opener")
                },
                |_, _| {
                    duplicate_calls.set(duplicate_calls.get() + 1);
                    panic!("invalid target reached PTY duplicator")
                },
            ) {
                Ok(_) => panic!("invalid target unexpectedly opened a PTY"),
                Err(error) => error,
            };
            match error {
                FixtureError::InvalidPtyTargets {
                    master: actual_master,
                    slave: actual_slave,
                } => assert_eq!((actual_master, actual_slave), (master, slave)),
                other => panic!("expected InvalidPtyTargets, got {other:?}"),
            }
            assert_eq!(opener_calls.get(), 0);
            assert_eq!(duplicate_calls.get(), 0);
        }

        for (master, slave) in [(libc::c_int::MAX, 65), (64, libc::c_int::MAX)] {
            let opener_calls = std::cell::Cell::new(0usize);
            let duplicate_calls = std::cell::Cell::new(0usize);
            let error = match open_pty_at_with(
                master,
                slave,
                || {
                    opener_calls.set(opener_calls.get() + 1);
                    panic!("overflow target reached PTY opener")
                },
                |_, _| {
                    duplicate_calls.set(duplicate_calls.get() + 1);
                    panic!("overflow target reached PTY duplicator")
                },
            ) {
                Ok(_) => panic!("overflow target unexpectedly opened a PTY"),
                Err(error) => error,
            };
            match error {
                FixtureError::StableFdOverflow {
                    ceiling,
                    master: actual_master,
                    slave: actual_slave,
                } => assert_eq!(
                    (ceiling, actual_master, actual_slave),
                    (STABLE_FD_CEILING, master, slave)
                ),
                other => panic!("expected StableFdOverflow, got {other:?}"),
            }
            assert_eq!(opener_calls.get(), 0);
            assert_eq!(duplicate_calls.get(), 0);
        }

        // SAFETY: Failure conveys no ownership, and there are no nonnegative observations.
        let failure = unsafe { adopt_openpty_outputs(OpenPtyOutcome::Failure, -1, -1) }
            .expect("empty failure adoption");
        assert!(failure.is_none());

        let master_only = std::fs::File::open("/dev/null")
            .expect("open master-only transfer")
            .into_raw_fd();
        // SAFETY: Failure conveys no ownership, so master_only remains caller-owned.
        let failure = unsafe { adopt_openpty_outputs(OpenPtyOutcome::Failure, master_only, -1) }
            .expect("master-only failure adoption");
        assert!(failure.is_none());
        assert!(unsafe { libc::fcntl(master_only, libc::F_GETFD) } >= 0);
        // SAFETY: master_only remains the one caller-owned descriptor after Failure.
        drop(unsafe { std::fs::File::from_raw_fd(master_only) });
        assert_ebadf(master_only);

        let slave_only = std::fs::File::open("/dev/null")
            .expect("open slave-only transfer")
            .into_raw_fd();
        // SAFETY: Failure conveys no ownership, so slave_only remains caller-owned.
        let failure = unsafe { adopt_openpty_outputs(OpenPtyOutcome::Failure, -1, slave_only) }
            .expect("slave-only failure adoption");
        assert!(failure.is_none());
        assert!(unsafe { libc::fcntl(slave_only, libc::F_GETFD) } >= 0);
        // SAFETY: slave_only remains the one caller-owned descriptor after Failure.
        drop(unsafe { std::fs::File::from_raw_fd(slave_only) });
        assert_ebadf(slave_only);

        let distinct_master = std::fs::File::open("/dev/null")
            .expect("open distinct master transfer")
            .into_raw_fd();
        let distinct_slave = std::fs::File::open("/dev/null")
            .expect("open distinct slave transfer")
            .into_raw_fd();
        assert_ne!(distinct_master, distinct_slave);
        // SAFETY: Failure conveys no ownership, so both distinct descriptors remain caller-owned.
        let failure = unsafe {
            adopt_openpty_outputs(OpenPtyOutcome::Failure, distinct_master, distinct_slave)
        }
        .expect("distinct failure adoption");
        assert!(failure.is_none());
        assert!(unsafe { libc::fcntl(distinct_master, libc::F_GETFD) } >= 0);
        assert!(unsafe { libc::fcntl(distinct_slave, libc::F_GETFD) } >= 0);
        // SAFETY: both distinct descriptors remain separately caller-owned after Failure.
        drop(unsafe { std::fs::File::from_raw_fd(distinct_master) });
        // SAFETY: both distinct descriptors remain separately caller-owned after Failure.
        drop(unsafe { std::fs::File::from_raw_fd(distinct_slave) });
        assert_ebadf(distinct_master);
        assert_ebadf(distinct_slave);

        let same = std::fs::File::open("/dev/null")
            .expect("open aliased failure transfer")
            .into_raw_fd();
        // SAFETY: Failure conveys no ownership, so the equal observation remains one caller owner.
        let failure = unsafe { adopt_openpty_outputs(OpenPtyOutcome::Failure, same, same) }
            .expect("aliased failure adoption");
        assert!(failure.is_none());
        assert!(unsafe { libc::fcntl(same, libc::F_GETFD) } >= 0);
        // SAFETY: the equal observation remains exactly one caller-owned descriptor after Failure.
        drop(unsafe { std::fs::File::from_raw_fd(same) });
        assert_ebadf(same);

        let injected_master = std::fs::File::open("/dev/null")
            .expect("open injected master observation")
            .into_raw_fd();
        let injected_slave = std::fs::File::open("/dev/null")
            .expect("open injected slave observation")
            .into_raw_fd();
        assert_ne!(injected_master, injected_slave);
        // SAFETY: this opener returns Err, so neither written sentinel transfers ownership.
        let injected_error = unsafe {
            open_raw_pty_with(|master, slave| {
                *master = injected_master;
                *slave = injected_slave;
                Err(std::io::Error::from_raw_os_error(libc::EIO))
            })
        }
        .expect_err("injected openpty failure");
        assert_pty_operation(injected_error, "openpty", None, libc::EIO);
        assert!(unsafe { libc::fcntl(injected_master, libc::F_GETFD) } >= 0);
        assert!(unsafe { libc::fcntl(injected_slave, libc::F_GETFD) } >= 0);
        // SAFETY: the injected Err transferred no ownership; this remains the sole master owner.
        drop(unsafe { std::fs::File::from_raw_fd(injected_master) });
        // SAFETY: the injected Err transferred no ownership; this remains the sole slave owner.
        drop(unsafe { std::fs::File::from_raw_fd(injected_slave) });
        assert_ebadf(injected_master);
        assert_ebadf(injected_slave);

        let success_master = std::fs::File::open("/dev/null")
            .expect("open success master transfer")
            .into_raw_fd();
        let success_slave = std::fs::File::open("/dev/null")
            .expect("open success slave transfer")
            .into_raw_fd();
        assert_ne!(success_master, success_slave);
        // SAFETY: both distinct descriptors are transferred exactly once.
        let [success_master_owner, success_slave_owner] = unsafe {
            adopt_openpty_outputs(OpenPtyOutcome::Success, success_master, success_slave)
        }
        .expect("valid success adoption")
        .expect("success returns ordered owners");
        assert_eq!(
            [
                success_master_owner.as_raw_fd(),
                success_slave_owner.as_raw_fd(),
            ],
            [success_master, success_slave]
        );
        assert!(unsafe { libc::fcntl(success_master, libc::F_GETFD) } >= 0);
        assert!(unsafe { libc::fcntl(success_slave, libc::F_GETFD) } >= 0);
        drop([success_master_owner, success_slave_owner]);
        assert_ebadf(success_master);
        assert_ebadf(success_slave);

        let invalid_master = std::fs::File::open("/dev/null")
            .expect("open invalid master transfer")
            .into_raw_fd();
        // SAFETY: invalid_master is transferred exactly once.
        let error = unsafe { adopt_openpty_outputs(OpenPtyOutcome::Success, invalid_master, -1) }
            .expect_err("negative slave must reject success");
        assert_invalid_output(error, invalid_master, -1);
        assert_ebadf(invalid_master);

        let invalid_slave = std::fs::File::open("/dev/null")
            .expect("open invalid slave transfer")
            .into_raw_fd();
        // SAFETY: invalid_slave is transferred exactly once.
        let error = unsafe { adopt_openpty_outputs(OpenPtyOutcome::Success, -1, invalid_slave) }
            .expect_err("negative master must reject success");
        assert_invalid_output(error, -1, invalid_slave);
        assert_ebadf(invalid_slave);

        let invalid_same = std::fs::File::open("/dev/null")
            .expect("open invalid aliased transfer")
            .into_raw_fd();
        // SAFETY: equal outputs denote one transferred owner.
        let error =
            unsafe { adopt_openpty_outputs(OpenPtyOutcome::Success, invalid_same, invalid_same) }
                .expect_err("equal outputs must reject success");
        assert_invalid_output(error, invalid_same, invalid_same);
        assert_ebadf(invalid_same);

        for operation in ["dup2-master", "dup2-slave"] {
            let error = dup2_to_owned(-1, 64, operation).expect_err("invalid dup2 source");
            assert_pty_operation(error, operation, Some(-1), libc::EBADF);
        }

        for (operation, command, set) in [
            ("fcntl(F_GETFL)-master", libc::F_GETFL, false),
            ("fcntl(F_SETFL)-master", libc::F_SETFL, true),
            ("fcntl(F_GETFD)-master", libc::F_GETFD, false),
            ("fcntl(F_SETFD)-master", libc::F_SETFD, true),
            ("fcntl(F_GETFL)-master-readback", libc::F_GETFL, false),
            ("fcntl(F_GETFD)-master-readback", libc::F_GETFD, false),
            ("fcntl(F_GETFL)-slave", libc::F_GETFL, false),
            ("fcntl(F_SETFL)-slave", libc::F_SETFL, true),
            ("fcntl(F_GETFD)-slave", libc::F_GETFD, false),
            ("fcntl(F_SETFD)-slave", libc::F_SETFD, true),
            ("fcntl(F_GETFL)-slave-readback", libc::F_GETFL, false),
            ("fcntl(F_GETFD)-slave-readback", libc::F_GETFD, false),
        ] {
            let error = if set {
                fcntl_set(-1, command, 0, operation).expect_err("invalid fcntl set fd")
            } else {
                fcntl_get(-1, command, operation).expect_err("invalid fcntl get fd")
            };
            assert_pty_operation(error, operation, Some(-1), libc::EBADF);
        }

        let isatty_error = checked_isatty(-1, "isatty-slave").expect_err("invalid isatty fd");
        assert_pty_operation(isatty_error, "isatty-slave", Some(-1), libc::EBADF);

        let nested_probe = std::panic::catch_unwind(|| {
            let _ = with_pty_call_probe(None, || {
                let _ = with_pty_call_probe(None, || ());
            });
        });
        assert!(nested_probe.is_err(), "nested PTY call probe must panic");
        let (after_nested, after_nested_calls) = with_pty_call_probe(None, || 41usize);
        assert_eq!(after_nested, 41);
        assert!(after_nested_calls.is_empty());

        let propagated_panic = std::panic::catch_unwind(|| {
            let _ = with_pty_call_probe(None, || panic!("propagated PTY probe panic"));
        });
        assert!(
            propagated_panic.is_err(),
            "PTY call probe must not catch closure panics"
        );
        let (after_panic, after_panic_calls) = with_pty_call_probe(None, || 42usize);
        assert_eq!(after_panic, 42);
        assert!(after_panic_calls.is_empty());

        let (_reservation_source, reservations) = reserve_64_through_67();
        let [raw_master, raw_slave] = open_raw_pty().expect("open raw PTY for alias row");
        let raw_master_fd = raw_master.as_raw_fd();
        let raw_slave_fd = raw_slave.as_raw_fd();
        assert_ne!(raw_master_fd, raw_slave_fd);
        assert!(!(64..=67).contains(&raw_master_fd));
        assert!(!(64..=67).contains(&raw_slave_fd));
        let raw_master_identity = fd_identity(raw_master_fd);
        let raw_slave_identity = fd_identity(raw_slave_fd);
        assert_ne!(raw_master_identity, raw_slave_identity);

        drop(reservations);
        let master_alias = duplicate_cloexec(raw_master_fd, 64).expect("alias raw master at fd 64");
        let slave_alias = duplicate_cloexec(raw_slave_fd, 65).expect("alias raw slave at fd 65");
        assert_eq!(
            [master_alias.as_raw_fd(), slave_alias.as_raw_fd()],
            [64, 65]
        );
        assert_eq!(
            [
                fd_identity(master_alias.as_raw_fd()),
                fd_identity(slave_alias.as_raw_fd()),
            ],
            [raw_master_identity, raw_slave_identity]
        );
        drop(raw_master);
        drop(raw_slave);

        let targets = pty_targets(64, 65).expect("valid alias targets");
        let mut sources = Vec::new();
        let mut minima = Vec::new();
        let mut scratches = Vec::new();
        let mut forced_flags = Vec::new();
        let mut forced_identities = Vec::new();
        let (stable_result, observed_calls) = with_pty_call_probe(None, || {
            normalize_pty_pair_with([master_alias, slave_alias], targets, |source, minimum| {
                sources.push(source);
                minima.push(minimum);
                let old = unsafe { libc::fcntl(source, libc::F_GETFL) };
                assert!(old >= 0, "read source status flags");
                let forced = old | libc::O_NONBLOCK;
                let result = unsafe { libc::fcntl(source, libc::F_SETFL, forced) };
                assert_eq!(result, 0, "force source O_NONBLOCK");
                forced_flags.push(forced);
                forced_identities.push(fd_identity(source));
                let scratch = duplicate_cloexec(source, minimum)?;
                scratches.push(scratch.as_raw_fd());
                Ok(scratch)
            })
        });
        let stable = stable_result.expect("normalize forced-alias PTY pair");

        assert_eq!(sources.as_slice(), &[64, 65]);
        assert_eq!(minima.as_slice(), &[66, 66]);
        assert_eq!(scratches.as_slice(), &[66, 67]);
        assert_eq!(
            forced_identities.as_slice(),
            &[raw_master_identity, raw_slave_identity]
        );
        let expected_calls = vec![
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
        ];
        assert_eq!(observed_calls, expected_calls);
        for scratch in &scratches {
            assert_ebadf(*scratch);
        }

        let master_fd = stable.master.as_raw_fd();
        let slave_fd = stable.slave.as_raw_fd();
        let master_identity = fd_identity(master_fd);
        let slave_identity = fd_identity(slave_fd);
        let master_getfl = unsafe { libc::fcntl(master_fd, libc::F_GETFL) };
        let slave_getfl = unsafe { libc::fcntl(slave_fd, libc::F_GETFL) };
        let isatty_slave = unsafe { libc::isatty(slave_fd) };
        let master_getfd = unsafe { libc::fcntl(master_fd, libc::F_GETFD) };
        let slave_getfd = unsafe { libc::fcntl(slave_fd, libc::F_GETFD) };
        let master_cloexec = master_getfd & libc::FD_CLOEXEC != 0;
        let slave_cloexec = slave_getfd & libc::FD_CLOEXEC != 0;
        assert_eq!(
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
            ),
            (
                64,
                65,
                raw_master_identity,
                raw_slave_identity,
                forced_flags[0] & !libc::O_NONBLOCK,
                forced_flags[1] & !libc::O_NONBLOCK,
                1,
                true,
                true,
            )
        );

        drop(stable);
        assert_ebadf(64);
        assert_ebadf(65);

        let expected_faults = [
            ("dup2-master", Some(66)),
            ("dup2-slave", Some(67)),
            ("fcntl(F_GETFL)-master", Some(64)),
            ("fcntl(F_SETFL)-master", Some(64)),
            ("fcntl(F_GETFD)-master", Some(64)),
            ("fcntl(F_SETFD)-master", Some(64)),
            ("fcntl(F_GETFL)-master-readback", Some(64)),
            ("fcntl(F_GETFD)-master-readback", Some(64)),
            ("fcntl(F_GETFL)-slave", Some(65)),
            ("fcntl(F_SETFL)-slave", Some(65)),
            ("fcntl(F_GETFD)-slave", Some(65)),
            ("fcntl(F_SETFD)-slave", Some(65)),
            ("fcntl(F_GETFL)-slave-readback", Some(65)),
            ("fcntl(F_GETFD)-slave-readback", Some(65)),
            ("isatty-slave", Some(65)),
        ];

        for (ordinal, (expected_operation, expected_fd)) in expected_faults.into_iter().enumerate()
        {
            let (_fault_reservation_source, fault_reservations) = reserve_64_through_67();
            let [fault_raw_master, fault_raw_slave] =
                open_raw_pty().expect("open raw PTY for ordinal fault row");
            let fault_raw_master_fd = fault_raw_master.as_raw_fd();
            let fault_raw_slave_fd = fault_raw_slave.as_raw_fd();
            assert_ne!(fault_raw_master_fd, fault_raw_slave_fd);
            assert!(!(64..=67).contains(&fault_raw_master_fd));
            assert!(!(64..=67).contains(&fault_raw_slave_fd));
            let fault_raw_master_identity = fd_identity(fault_raw_master_fd);
            let fault_raw_slave_identity = fd_identity(fault_raw_slave_fd);
            assert_ne!(fault_raw_master_identity, fault_raw_slave_identity);

            drop(fault_reservations);
            let fault_master_alias = duplicate_cloexec(fault_raw_master_fd, 64)
                .expect("alias ordinal raw master at fd 64");
            let fault_slave_alias = duplicate_cloexec(fault_raw_slave_fd, 65)
                .expect("alias ordinal raw slave at fd 65");
            assert_eq!(
                [
                    fault_master_alias.as_raw_fd(),
                    fault_slave_alias.as_raw_fd()
                ],
                [64, 65]
            );
            assert_eq!(
                [
                    fd_identity(fault_master_alias.as_raw_fd()),
                    fd_identity(fault_slave_alias.as_raw_fd()),
                ],
                [fault_raw_master_identity, fault_raw_slave_identity]
            );
            drop(fault_raw_master);
            drop(fault_raw_slave);

            let fault_targets = pty_targets(64, 65).expect("valid ordinal fault targets");
            let mut fault_sources = Vec::new();
            let mut fault_minima = Vec::new();
            let mut fault_scratches = Vec::new();
            let mut fault_forced_flags = Vec::new();
            let mut fault_forced_identities = Vec::new();
            let (fault_result, fault_calls) = with_pty_call_probe(Some(ordinal), || {
                normalize_pty_pair_with(
                    [fault_master_alias, fault_slave_alias],
                    fault_targets,
                    |source, minimum| {
                        fault_sources.push(source);
                        fault_minima.push(minimum);
                        let old = unsafe { libc::fcntl(source, libc::F_GETFL) };
                        assert!(old >= 0, "read ordinal source status flags");
                        let forced = old | libc::O_NONBLOCK;
                        let result = unsafe { libc::fcntl(source, libc::F_SETFL, forced) };
                        assert_eq!(result, 0, "force ordinal source O_NONBLOCK");
                        fault_forced_flags.push(forced);
                        fault_forced_identities.push(fd_identity(source));
                        let scratch = duplicate_cloexec(source, minimum)?;
                        fault_scratches.push(scratch.as_raw_fd());
                        Ok(scratch)
                    },
                )
            });
            let fault_error = match fault_result {
                Ok(stable) => {
                    drop(stable);
                    panic!("ordinal {ordinal} unexpectedly completed normalization")
                }
                Err(error) => error,
            };

            assert_eq!(fault_sources.as_slice(), &[64, 65]);
            assert_eq!(fault_minima.as_slice(), &[66, 66]);
            assert_eq!(fault_scratches.as_slice(), &[66, 67]);
            assert_eq!(
                fault_forced_identities.as_slice(),
                &[fault_raw_master_identity, fault_raw_slave_identity]
            );
            assert_eq!(
                [
                    fault_forced_flags[0] & !libc::O_NONBLOCK,
                    fault_forced_flags[1] & !libc::O_NONBLOCK,
                ],
                [
                    forced_flags[0] & !libc::O_NONBLOCK,
                    forced_flags[1] & !libc::O_NONBLOCK,
                ]
            );
            assert_eq!(fault_calls.len(), ordinal + 1);
            assert_eq!(fault_calls.as_slice(), &expected_calls[..=ordinal]);
            assert_pty_operation(fault_error, expected_operation, expected_fd, libc::EIO);

            assert_ebadf(fault_raw_master_fd);
            assert_ebadf(fault_raw_slave_fd);
            for fd in [64, 65, 66, 67] {
                assert_ebadf(fd);
            }
        }

        let (_composition_reservation_source, composition_reservations) = reserve_64_through_67();
        let composition_raw = open_raw_pty().expect("open raw PTY for composition row");
        let composition_raw_master_fd = composition_raw[0].as_raw_fd();
        let composition_raw_slave_fd = composition_raw[1].as_raw_fd();
        assert_ne!(composition_raw_master_fd, composition_raw_slave_fd);
        assert!(!(64..=67).contains(&composition_raw_master_fd));
        assert!(!(64..=67).contains(&composition_raw_slave_fd));
        let composition_raw_master_identity = fd_identity(composition_raw_master_fd);
        let composition_raw_slave_identity = fd_identity(composition_raw_slave_fd);
        assert_ne!(
            composition_raw_master_identity,
            composition_raw_slave_identity
        );

        drop(composition_reservations);
        let mut composition_sources = Vec::new();
        let mut composition_source_identities = Vec::new();
        let mut composition_minima = Vec::new();
        let mut composition_scratches = Vec::new();
        let composition_stable = open_pty_at_with(
            64,
            65,
            move || Ok(composition_raw),
            |source, minimum| {
                composition_sources.push(source);
                composition_source_identities.push(fd_identity(source));
                composition_minima.push(minimum);
                let scratch = duplicate_cloexec(source, minimum)?;
                composition_scratches.push(scratch.as_raw_fd());
                Ok(scratch)
            },
        )
        .expect("compose real opener and duplicator");

        assert_eq!(
            composition_sources.as_slice(),
            &[composition_raw_master_fd, composition_raw_slave_fd]
        );
        assert_eq!(
            composition_source_identities.as_slice(),
            &[
                composition_raw_master_identity,
                composition_raw_slave_identity,
            ]
        );
        assert_eq!(composition_minima.as_slice(), &[66, 66]);
        assert_eq!(composition_scratches.as_slice(), &[66, 67]);
        for scratch in &composition_scratches {
            assert_ebadf(*scratch);
        }

        let composition_master_fd = composition_stable.master.as_raw_fd();
        let composition_slave_fd = composition_stable.slave.as_raw_fd();
        let composition_master_identity = fd_identity(composition_master_fd);
        let composition_slave_identity = fd_identity(composition_slave_fd);
        assert_eq!(
            [composition_master_identity, composition_slave_identity,],
            [
                composition_raw_master_identity,
                composition_raw_slave_identity,
            ]
        );
        let composition_master_getfl = unsafe { libc::fcntl(composition_master_fd, libc::F_GETFL) };
        let composition_slave_getfl = unsafe { libc::fcntl(composition_slave_fd, libc::F_GETFL) };
        let composition_isatty_slave = unsafe { libc::isatty(composition_slave_fd) };
        let composition_master_getfd = unsafe { libc::fcntl(composition_master_fd, libc::F_GETFD) };
        let composition_slave_getfd = unsafe { libc::fcntl(composition_slave_fd, libc::F_GETFD) };
        assert_eq!(
            (
                composition_master_fd,
                composition_slave_fd,
                composition_master_identity != composition_slave_identity,
                composition_master_getfl & libc::O_NONBLOCK,
                composition_slave_getfl & libc::O_NONBLOCK,
                composition_isatty_slave,
                composition_master_getfd & libc::FD_CLOEXEC != 0,
                composition_slave_getfd & libc::FD_CLOEXEC != 0,
            ),
            (64, 65, true, 0, 0, 1, true, true)
        );

        drop(composition_stable);
        assert_ebadf(64);
        assert_ebadf(65);
    }

    #[test]
    fn pty_scratch_allocation_avoids_targets_and_stable_ceiling() {
        use std::os::fd::AsFd as _;

        fn assert_invalid_targets(
            error: FixtureError,
            expected_master: libc::c_int,
            expected_slave: libc::c_int,
        ) {
            match error {
                FixtureError::InvalidPtyTargets { master, slave } => {
                    assert_eq!((master, slave), (expected_master, expected_slave));
                }
                other => panic!("expected InvalidPtyTargets, got {other:?}"),
            }
        }

        fn assert_overflow(
            error: FixtureError,
            expected_master: libc::c_int,
            expected_slave: libc::c_int,
        ) {
            match error {
                FixtureError::StableFdOverflow {
                    ceiling,
                    master,
                    slave,
                } => {
                    assert_eq!(ceiling, 8);
                    assert_eq!((master, slave), (expected_master, expected_slave));
                }
                other => panic!("expected StableFdOverflow, got {other:?}"),
            }
        }

        fn assert_invalid_scratch(
            error: FixtureError,
            expected_fd: libc::c_int,
            expected_minimum: libc::c_int,
        ) {
            match error {
                FixtureError::InvalidScratchFd { fd, minimum } => {
                    assert_eq!((fd, minimum), (expected_fd, expected_minimum));
                }
                other => panic!("expected InvalidScratchFd, got {other:?}"),
            }
        }

        fn rejected_preflight(
            master_source: BorrowedFd<'_>,
            slave_source: BorrowedFd<'_>,
            master: libc::c_int,
            slave: libc::c_int,
        ) -> (FixtureError, usize) {
            let mut calls = 0;
            let error = allocate_pty_scratch_with(
                master_source,
                slave_source,
                master,
                slave,
                |_, _| -> Result<OwnedFd, FixtureError> {
                    calls += 1;
                    panic!("invalid PTY targets reached fd duplication")
                },
            )
            .expect_err("preflight must reject the targets");
            (error, calls)
        }

        let master_source = std::fs::File::open("/dev/null").expect("open master source");
        let slave_source = std::fs::File::open("/dev/null").expect("open slave source");
        assert_ne!(master_source.as_raw_fd(), slave_source.as_raw_fd());

        let mut disposable = Vec::new();
        for expected in 64..=67 {
            let duplicate = duplicate_cloexec(master_source.as_raw_fd(), expected)
                .expect("reserve disposable scratch descriptor");
            assert_eq!(
                duplicate.as_raw_fd(),
                expected,
                "ambient descriptor occupied the causal 64..=67 range"
            );
            disposable.push(duplicate);
        }
        drop(disposable);

        let mut minimums = Vec::new();
        let mut scratch = Vec::new();
        let result = allocate_pty_scratch_with(
            master_source.as_fd(),
            slave_source.as_fd(),
            64,
            65,
            |source, minimum| {
                minimums.push(minimum);
                let duplicate = duplicate_cloexec(source, minimum)?;
                scratch.push(duplicate.as_raw_fd());
                Ok(duplicate)
            },
        );
        assert_eq!(minimums.as_slice(), &[66, 66]);
        assert_eq!(scratch.as_slice(), &[66, 67]);
        let [master_scratch, slave_scratch] = result.expect("collision-safe scratch pair");
        assert_eq!(
            [master_scratch.as_raw_fd(), slave_scratch.as_raw_fd()],
            [66, 67]
        );

        assert!(master_scratch.as_raw_fd() >= 66);
        assert!(slave_scratch.as_raw_fd() >= 66);
        assert!(master_scratch.as_raw_fd() > 64);
        assert!(master_scratch.as_raw_fd() > 65);
        assert!(slave_scratch.as_raw_fd() > 64);
        assert!(slave_scratch.as_raw_fd() > 65);
        assert_ne!(master_scratch.as_raw_fd(), master_source.as_raw_fd());
        assert_ne!(slave_scratch.as_raw_fd(), slave_source.as_raw_fd());
        assert_ne!(master_scratch.as_raw_fd(), slave_scratch.as_raw_fd());
        for scratch_fd in [&master_scratch, &slave_scratch] {
            let flags = unsafe { libc::fcntl(scratch_fd.as_raw_fd(), libc::F_GETFD) };
            assert!(flags >= 0, "F_GETFD must succeed for retained scratch");
            assert_ne!(flags & libc::FD_CLOEXEC, 0);
        }
        drop([master_scratch, slave_scratch]);

        assert_eq!(
            pty_targets(3, 4).expect("low targets"),
            PtyTargets {
                master: 3,
                slave: 4,
                scratch_min: 9,
            }
        );
        assert_eq!(
            pty_targets(64, 65).expect("high targets"),
            PtyTargets {
                master: 64,
                slave: 65,
                scratch_min: 66,
            }
        );

        for (master, slave) in [
            (-1, 65),
            (64, -1),
            (64, 64),
            (-1, libc::c_int::MAX),
            (libc::c_int::MAX, libc::c_int::MAX),
        ] {
            let (error, calls) =
                rejected_preflight(master_source.as_fd(), slave_source.as_fd(), master, slave);
            assert_eq!(calls, 0);
            assert_invalid_targets(error, master, slave);
        }

        for (master, slave) in [(libc::c_int::MAX, 65), (64, libc::c_int::MAX)] {
            let (error, calls) =
                rejected_preflight(master_source.as_fd(), slave_source.as_fd(), master, slave);
            assert_eq!(calls, 0);
            assert_overflow(error, master, slave);
        }

        let targets = PtyTargets {
            master: 64,
            slave: 65,
            scratch_min: 66,
        };
        for (fd, source, retained) in [
            (65, 10, None),
            (64, 10, None),
            (66, 66, None),
            (66, 10, Some(66)),
        ] {
            let error = validate_scratch_fd(fd, source, targets, retained)
                .expect_err("invalid scratch candidate must be rejected");
            assert_invalid_scratch(error, fd, 66);
        }
        validate_scratch_fd(66, 10, targets, None).expect("minimum candidate is valid");
        validate_scratch_fd(67, 11, targets, Some(66)).expect("distinct second candidate is valid");

        let low_targets = PtyTargets {
            master: 3,
            slave: 4,
            scratch_min: 9,
        };
        let below_ceiling_floor = validate_scratch_fd(8, 10, low_targets, None)
            .expect_err("stable-ceiling floor must reject fd 8");
        assert_invalid_scratch(below_ceiling_floor, 8, 9);
        validate_scratch_fd(9, 10, low_targets, None)
            .expect("candidate below its source remains valid when otherwise admissible");

        let direct_failure =
            duplicate_cloexec(-1, 66).expect_err("invalid source must fail direct fcntl");
        match direct_failure {
            FixtureError::PtyOperation {
                operation,
                fd,
                source,
            } => {
                assert_eq!(operation, "fcntl(F_DUPFD_CLOEXEC)");
                assert_eq!(fd, Some(-1));
                assert_eq!(source.raw_os_error(), Some(libc::EBADF));
            }
            other => panic!("expected direct PtyOperation, got {other:?}"),
        }

        let mut first_failure_calls = 0;
        let first_failure = allocate_pty_scratch_with(
            master_source.as_fd(),
            slave_source.as_fd(),
            64,
            65,
            |source, _| -> Result<OwnedFd, FixtureError> {
                first_failure_calls += 1;
                Err(FixtureError::PtyOperation {
                    operation: "fcntl(F_DUPFD_CLOEXEC)",
                    fd: Some(source),
                    source: std::io::Error::from_raw_os_error(libc::EMFILE),
                })
            },
        )
        .expect_err("first duplicate failure must be returned");
        assert_eq!(first_failure_calls, 1);
        match first_failure {
            FixtureError::PtyOperation {
                operation,
                fd,
                source,
            } => {
                assert_eq!(operation, "fcntl(F_DUPFD_CLOEXEC)");
                assert_eq!(fd, Some(master_source.as_raw_fd()));
                assert_eq!(source.raw_os_error(), Some(libc::EMFILE));
            }
            other => panic!("expected first PtyOperation, got {other:?}"),
        }

        let mut second_failure_calls = 0;
        let mut first_raw = None;
        let second_failure = allocate_pty_scratch_with(
            master_source.as_fd(),
            slave_source.as_fd(),
            64,
            65,
            |source, minimum| {
                second_failure_calls += 1;
                if second_failure_calls == 1 {
                    let duplicate = duplicate_cloexec(source, minimum)?;
                    first_raw = Some(duplicate.as_raw_fd());
                    Ok(duplicate)
                } else {
                    Err(FixtureError::PtyOperation {
                        operation: "fcntl(F_DUPFD_CLOEXEC)",
                        fd: Some(source),
                        source: std::io::Error::from_raw_os_error(libc::EMFILE),
                    })
                }
            },
        )
        .expect_err("second duplicate failure must be returned");
        assert_eq!(second_failure_calls, 2);
        let first_raw = first_raw.expect("first callback returned an owned descriptor");
        assert_eq!(unsafe { libc::fcntl(first_raw, libc::F_GETFD) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EBADF)
        );
        assert!(unsafe { libc::fcntl(master_source.as_raw_fd(), libc::F_GETFD) } >= 0);
        assert!(unsafe { libc::fcntl(slave_source.as_raw_fd(), libc::F_GETFD) } >= 0);
        match second_failure {
            FixtureError::PtyOperation {
                operation,
                fd,
                source,
            } => {
                assert_eq!(operation, "fcntl(F_DUPFD_CLOEXEC)");
                assert_eq!(fd, Some(slave_source.as_raw_fd()));
                assert_eq!(source.raw_os_error(), Some(libc::EMFILE));
            }
            other => panic!("expected second PtyOperation, got {other:?}"),
        }
    }

    #[test]
    fn binary_protocol_round_trips_opaque_terminal_bytes() {
        let record = FixtureRecord::TerminalBytes(vec![0, 255]);
        let encoded = encode_record(&record).expect("bounded record encodes");

        assert_eq!(
            encoded,
            [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 2], &[0, 255]].concat()
        );
        assert_eq!(decode_record(&encoded), Ok(record));

        let truncated = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 2], &[0]].concat();
        assert_eq!(decode_record(&truncated), Err(ProtocolError::Truncated));
    }

    #[test]
    fn scenario_report_codec_round_trips_dispatch_watchdog() {
        let watchdog_same = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::DispatchWatchdog,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: None,
                states: vec![],
                terminal_bytes: vec![],
                control_records: vec!["entry-thread=same".to_owned()],
                probe_control_eof: false,
                supervisor_status_eof: false,
            },
        };
        let watchdog_same_encoded =
            encode_record(&watchdog_same).expect("same-thread report encodes");
        assert_eq!(
            watchdog_same_encoded,
            b"MSF1\x01\x02\x00\x00\x00\x15\x01\x01\x00\x11entry-thread=same"
        );
        assert_eq!(decode_record(&watchdog_same_encoded), Ok(watchdog_same));

        let watchdog_different = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::DispatchWatchdog,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: None,
                states: vec![],
                terminal_bytes: vec![],
                control_records: vec!["entry-thread=different".to_owned()],
                probe_control_eof: false,
                supervisor_status_eof: false,
            },
        };
        let watchdog_different_encoded =
            encode_record(&watchdog_different).expect("different-thread report encodes");
        assert_eq!(
            watchdog_different_encoded,
            b"MSF1\x01\x02\x00\x00\x00\x1a\x01\x01\x00\x16entry-thread=different"
        );
        assert_eq!(
            decode_record(&watchdog_different_encoded),
            Ok(watchdog_different)
        );

        let session_supervisor = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::DispatchWatchdog,
            report: ScenarioReport {
                role: FixtureRole::SessionSupervisor,
                topology: None,
                states: vec![],
                terminal_bytes: vec![],
                control_records: vec!["entry-thread=same".to_owned()],
                probe_control_eof: false,
                supervisor_status_eof: false,
            },
        };
        let session_supervisor_encoded =
            encode_record(&session_supervisor).expect("same-thread report encodes");
        assert_eq!(
            session_supervisor_encoded,
            b"MSF1\x01\x02\x00\x00\x00\x15\x01\x02\x00\x11entry-thread=same"
        );
        assert_eq!(
            decode_record(&session_supervisor_encoded),
            Ok(session_supervisor)
        );

        let probe = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::DispatchWatchdog,
            report: ScenarioReport {
                role: FixtureRole::Probe,
                topology: None,
                states: vec![],
                terminal_bytes: vec![],
                control_records: vec!["entry-thread=same".to_owned()],
                probe_control_eof: false,
                supervisor_status_eof: false,
            },
        };
        let probe_encoded = encode_record(&probe).expect("same-thread report encodes");
        assert_eq!(
            probe_encoded,
            b"MSF1\x01\x02\x00\x00\x00\x15\x01\x03\x00\x11entry-thread=same"
        );
        assert_eq!(decode_record(&probe_encoded), Ok(probe));
    }

    #[test]
    fn exec_error_eof_report_codec_uses_exact_five_byte_payload() {
        let record = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::ExecErrorEof,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: None,
                states: vec![ProbeState::Phase(Phase::ExecStarted)],
                terminal_bytes: vec![],
                control_records: vec![],
                probe_control_eof: false,
                supervisor_status_eof: true,
            },
        };
        let encoded = encode_record(&record).expect("exact ExecErrorEof report encodes");

        assert_eq!(encoded, b"MSF1\x01\x02\x00\x00\x00\x05\x02\x01\x01\x00\x01");

        assert_eq!(
            parse_scenario(OsStr::new("exec-error-eof")),
            Some(FixtureScenario::ExecErrorEof)
        );

        let zero_length = b"MSF1\x01\x02\x00\x00\x00\x00";
        assert_eq!(decode_record(zero_length), Err(ProtocolError::Truncated));

        for payload_len in 1..=4 {
            let mut payload = vec![0; payload_len];
            payload[0] = EXEC_ERROR_EOF_SCENARIO;
            let mut frame = Vec::with_capacity(HEADER_BYTES + payload_len);
            frame.extend_from_slice(b"MSF1");
            frame.push(1);
            frame.push(2);
            frame.extend_from_slice(&(payload_len as u32).to_be_bytes());
            frame.extend_from_slice(&payload);
            assert_eq!(
                decode_record(&frame),
                Err(ProtocolError::Truncated),
                "payload length {payload_len}"
            );
        }

        for payload_len in 6..=MAX_RECORD_BYTES {
            let mut payload = vec![0; payload_len];
            payload[0] = EXEC_ERROR_EOF_SCENARIO;
            let mut frame = Vec::with_capacity(HEADER_BYTES + payload_len);
            frame.extend_from_slice(b"MSF1");
            frame.push(1);
            frame.push(2);
            frame.extend_from_slice(&(payload_len as u32).to_be_bytes());
            frame.extend_from_slice(&payload);
            assert_eq!(
                decode_record(&frame),
                Err(ProtocolError::TrailingBytes {
                    bytes: payload_len - 5,
                }),
                "payload length {payload_len}"
            );
        }

        let oversized = b"MSF1\x01\x02\x00\x00\x10\x01";
        assert_eq!(
            decode_record(oversized),
            Err(ProtocolError::RecordTooLarge {
                bytes: MAX_RECORD_BYTES + 1,
                limit: MAX_RECORD_BYTES,
            })
        );

        for scenario in 0..=u8::MAX {
            if matches!(
                scenario,
                DISPATCH_WATCHDOG_SCENARIO | EXEC_ERROR_EOF_SCENARIO
            ) {
                continue;
            }
            let frame = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 1], &[scenario]].concat();
            assert_eq!(
                decode_record(&frame),
                Err(ProtocolError::UnsupportedScenarioReport),
                "scenario {scenario}"
            );
        }

        for role in 0..=u8::MAX {
            if matches!(role, 1..=3) {
                continue;
            }
            let payload = [EXEC_ERROR_EOF_SCENARIO, role, 0, 0, 0];
            let frame = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], payload.as_slice()].concat();
            assert_eq!(
                decode_record(&frame),
                Err(ProtocolError::UnknownRole(role)),
                "role {role}"
            );
        }

        for role in [2, 3] {
            let payload = [EXEC_ERROR_EOF_SCENARIO, role, 0, 0, 0];
            let frame = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], payload.as_slice()].concat();
            assert_eq!(
                decode_record(&frame),
                Err(ProtocolError::UnsupportedScenarioReport),
                "recognized non-Watchdog role {role}"
            );
        }

        let invalid_role_and_boole = b"MSF1\x01\x02\x00\x00\x00\x05\x02\x04\x02\x03\x04";
        assert_eq!(
            decode_record(invalid_role_and_boole),
            Err(ProtocolError::UnknownRole(4))
        );

        let three_invalid_boole = b"MSF1\x01\x02\x00\x00\x00\x05\x02\x01\x02\x03\x04";
        assert_eq!(
            decode_record(three_invalid_boole),
            Err(ProtocolError::InvalidBoolean {
                field: "all_exec_error_eof",
                value: 2,
            })
        );

        let two_invalid_eof_boole = b"MSF1\x01\x02\x00\x00\x00\x05\x02\x01\x00\x03\x04";
        assert_eq!(
            decode_record(two_invalid_eof_boole),
            Err(ProtocolError::InvalidBoolean {
                field: "probe_control_eof",
                value: 3,
            })
        );

        for (field_index, field) in [
            (2, "all_exec_error_eof"),
            (3, "probe_control_eof"),
            (4, "supervisor_status_eof"),
        ] {
            for value in 2..=u8::MAX {
                let mut payload = [EXEC_ERROR_EOF_SCENARIO, 1, 0, 0, 0];
                payload[field_index] = value;
                let frame = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], payload.as_slice()].concat();
                assert_eq!(
                    decode_record(&frame),
                    Err(ProtocolError::InvalidBoolean { field, value }),
                    "field {field} value {value}"
                );
            }
        }

        let admitted = [
            ([2, 1, 0, 0, 0], false, false, false),
            ([2, 1, 0, 0, 1], false, false, true),
            ([2, 1, 0, 1, 0], false, true, false),
            ([2, 1, 0, 1, 1], false, true, true),
            ([2, 1, 1, 0, 0], true, false, false),
            ([2, 1, 1, 0, 1], true, false, true),
            ([2, 1, 1, 1, 0], true, true, false),
            ([2, 1, 1, 1, 1], true, true, true),
        ];
        for (payload, all_exec_error_eof, probe_control_eof, supervisor_status_eof) in admitted {
            let states = if all_exec_error_eof {
                vec![ProbeState::Phase(Phase::ExecStarted)]
            } else {
                vec![]
            };
            let record = FixtureRecord::ScenarioReport {
                scenario: FixtureScenario::ExecErrorEof,
                report: ScenarioReport {
                    role: FixtureRole::Watchdog,
                    topology: None,
                    states,
                    terminal_bytes: vec![],
                    control_records: vec![],
                    probe_control_eof,
                    supervisor_status_eof,
                },
            };
            let frame = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], payload.as_slice()].concat();
            assert_eq!(
                encode_record(&record),
                Ok(frame.clone()),
                "payload {payload:?}"
            );
            assert_eq!(decode_record(&frame), Ok(record), "payload {payload:?}");
        }

        for role in [FixtureRole::SessionSupervisor, FixtureRole::Probe] {
            let record = FixtureRecord::ScenarioReport {
                scenario: FixtureScenario::ExecErrorEof,
                report: ScenarioReport {
                    role,
                    topology: None,
                    states: vec![ProbeState::Phase(Phase::ExecStarted)],
                    terminal_bytes: vec![],
                    control_records: vec![],
                    probe_control_eof: false,
                    supervisor_status_eof: true,
                },
            };
            assert_eq!(
                encode_record(&record),
                Err(ProtocolError::UnsupportedScenarioReport),
                "role {role:?}"
            );
        }

        let topology = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::ExecErrorEof,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: Some(Topology {
                    supervisor_pid: 1,
                    probe_pid: 2,
                    sid: 3,
                    supervisor_pgid: 4,
                    probe_pgid: 5,
                    foreground_pgid: 6,
                }),
                states: vec![ProbeState::Phase(Phase::ExecStarted)],
                terminal_bytes: vec![],
                control_records: vec![],
                probe_control_eof: false,
                supervisor_status_eof: true,
            },
        };
        assert_eq!(
            encode_record(&topology),
            Err(ProtocolError::UnsupportedScenarioReport)
        );

        let invalid_states = [
            ProbeState::Phase(Phase::TopologyReady),
            ProbeState::Phase(Phase::AttachedReady),
            ProbeState::Phase(Phase::Active),
            ProbeState::Phase(Phase::SocketShutdown),
            ProbeState::Phase(Phase::KeyboardJoined),
            ProbeState::Phase(Phase::TerminalRestored),
            ProbeState::Phase(Phase::ActionsRestored),
            ProbeState::Phase(Phase::Finished),
            ProbeState::Stopped(0),
            ProbeState::Continued,
            ProbeState::Exited(0),
            ProbeState::Signaled(0),
        ];
        for state in invalid_states {
            let record = FixtureRecord::ScenarioReport {
                scenario: FixtureScenario::ExecErrorEof,
                report: ScenarioReport {
                    role: FixtureRole::Watchdog,
                    topology: None,
                    states: vec![state],
                    terminal_bytes: vec![],
                    control_records: vec![],
                    probe_control_eof: false,
                    supervisor_status_eof: true,
                },
            };
            assert_eq!(
                encode_record(&record),
                Err(ProtocolError::UnsupportedScenarioReport),
                "state {state:?}"
            );
        }

        let duplicate_exec = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::ExecErrorEof,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: None,
                states: vec![
                    ProbeState::Phase(Phase::ExecStarted),
                    ProbeState::Phase(Phase::ExecStarted),
                ],
                terminal_bytes: vec![],
                control_records: vec![],
                probe_control_eof: false,
                supervisor_status_eof: true,
            },
        };
        assert_eq!(
            encode_record(&duplicate_exec),
            Err(ProtocolError::UnsupportedScenarioReport)
        );

        let terminal_byte = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::ExecErrorEof,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: None,
                states: vec![ProbeState::Phase(Phase::ExecStarted)],
                terminal_bytes: vec![0xa5],
                control_records: vec![],
                probe_control_eof: false,
                supervisor_status_eof: true,
            },
        };
        assert_eq!(
            encode_record(&terminal_byte),
            Err(ProtocolError::UnsupportedScenarioReport)
        );

        let control_record = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::ExecErrorEof,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: None,
                states: vec![ProbeState::Phase(Phase::ExecStarted)],
                terminal_bytes: vec![],
                control_records: vec!["PROBE visible".to_owned()],
                probe_control_eof: false,
                supervisor_status_eof: true,
            },
        };
        assert_eq!(
            encode_record(&control_record),
            Err(ProtocolError::UnsupportedScenarioReport)
        );

        let unadmitted_scenarios = [
            FixtureScenario::DispatchWatchdog,
            FixtureScenario::FdTopology,
            FixtureScenario::FixtureSuccess,
            FixtureScenario::FixtureHang,
            FixtureScenario::CustomDisposition,
            FixtureScenario::DefaultTerminate(0),
            FixtureScenario::DefaultStopResume,
            FixtureScenario::StopCancelled,
            FixtureScenario::LateTerminate(0),
            FixtureScenario::ProductionReconnect(0),
            FixtureScenario::ParkedProcessTree,
        ];
        for scenario in unadmitted_scenarios {
            let record = FixtureRecord::ScenarioReport {
                scenario,
                report: ScenarioReport {
                    role: FixtureRole::Watchdog,
                    topology: None,
                    states: vec![ProbeState::Phase(Phase::ExecStarted)],
                    terminal_bytes: vec![],
                    control_records: vec![],
                    probe_control_eof: false,
                    supervisor_status_eof: true,
                },
            };
            assert_eq!(
                encode_record(&record),
                Err(ProtocolError::UnsupportedScenarioReport),
                "scenario {scenario:?}"
            );
        }
    }

    #[test]
    fn unknown_tag_precedes_outer_payload_validation() {
        let oversized = [
            b"MSF1".as_slice(),
            &[1, UNKNOWN_TAG_SENTINEL, 0, 0, 0x10, 1],
        ]
        .concat();
        assert_eq!(decode_record(&oversized), Err(ProtocolError::UnknownTag(6)));

        let truncated = [b"MSF1".as_slice(), &[1, UNKNOWN_TAG_SENTINEL, 0, 0, 0, 1]].concat();
        assert_eq!(decode_record(&truncated), Err(ProtocolError::UnknownTag(6)));

        let trailing = [
            b"MSF1".as_slice(),
            &[1, UNKNOWN_TAG_SENTINEL, 0, 0, 0, 0],
            &[42],
        ]
        .concat();
        assert_eq!(decode_record(&trailing), Err(ProtocolError::UnknownTag(6)));
    }

    #[test]
    fn role_record_codec_uses_tag_three() {
        let zero_length = [b"MSF1".as_slice(), &[1, 3, 0, 0, 0, 0]].concat();
        assert_eq!(decode_record(&zero_length), Err(ProtocolError::Truncated));

        let trailing = [b"MSF1".as_slice(), &[1, 3, 0, 0, 0, 2], &[3, 0xa5]].concat();
        assert_eq!(
            decode_record(&trailing),
            Err(ProtocolError::TrailingBytes { bytes: 1 })
        );

        let unknown_role = [b"MSF1".as_slice(), &[1, 3, 0, 0, 0, 1], &[4]].concat();
        assert_eq!(
            decode_record(&unknown_role),
            Err(ProtocolError::UnknownRole(4))
        );

        let watchdog = FixtureRecord::Role(FixtureRole::Watchdog);
        let watchdog_encoded = encode_record(&watchdog).expect("Watchdog role encodes");
        assert_eq!(watchdog_encoded, b"MSF1\x01\x03\x00\x00\x00\x01\x01");
        assert_eq!(decode_record(&watchdog_encoded), Ok(watchdog));

        let session_supervisor = FixtureRecord::Role(FixtureRole::SessionSupervisor);
        let session_supervisor_encoded =
            encode_record(&session_supervisor).expect("SessionSupervisor role encodes");
        assert_eq!(
            session_supervisor_encoded,
            b"MSF1\x01\x03\x00\x00\x00\x01\x02"
        );
        assert_eq!(
            decode_record(&session_supervisor_encoded),
            Ok(session_supervisor)
        );

        let probe = FixtureRecord::Role(FixtureRole::Probe);
        let probe_encoded = encode_record(&probe).expect("Probe role encodes");
        assert_eq!(probe_encoded, b"MSF1\x01\x03\x00\x00\x00\x01\x03");
        assert_eq!(decode_record(&probe_encoded), Ok(probe));
    }

    #[test]
    fn probe_state_record_codec_uses_tag_four() {
        let zero_length = b"MSF1\x01\x04\x00\x00\x00\x00";
        assert_eq!(decode_record(zero_length), Err(ProtocolError::Truncated));

        let one_byte = b"MSF1\x01\x04\x00\x00\x00\x01\x01";
        assert_eq!(decode_record(one_byte), Err(ProtocolError::Truncated));

        let extra_byte = b"MSF1\x01\x04\x00\x00\x00\x03\x01\x01\xa5";
        assert_eq!(
            decode_record(extra_byte),
            Err(ProtocolError::TrailingBytes { bytes: 1 })
        );

        let unknown_kind = b"MSF1\x01\x04\x00\x00\x00\x02\x02\x01";
        assert_eq!(
            decode_record(unknown_kind),
            Err(ProtocolError::UnsupportedProbeState { kind: 2, value: 1 })
        );

        let exec_started_frame = b"MSF1\x01\x04\x00\x00\x00\x02\x01\x01";
        assert_eq!(
            decode_record(exec_started_frame),
            Ok(FixtureRecord::ProbeState(ProbeState::Phase(
                Phase::ExecStarted
            )))
        );

        let unsupported_states = [
            ProbeState::Phase(Phase::TopologyReady),
            ProbeState::Phase(Phase::AttachedReady),
            ProbeState::Phase(Phase::Active),
            ProbeState::Phase(Phase::SocketShutdown),
            ProbeState::Phase(Phase::KeyboardJoined),
            ProbeState::Phase(Phase::TerminalRestored),
            ProbeState::Phase(Phase::ActionsRestored),
            ProbeState::Phase(Phase::Finished),
            ProbeState::Stopped(0),
            ProbeState::Continued,
            ProbeState::Exited(0),
            ProbeState::Signaled(0),
        ];
        for state in unsupported_states {
            assert_eq!(
                encode_record(&FixtureRecord::ProbeState(state)),
                Err(ProtocolError::UnsupportedProbeStateEncoding),
                "unexpectedly encoded {state:?}"
            );
        }

        let exec_started = FixtureRecord::ProbeState(ProbeState::Phase(Phase::ExecStarted));
        let encoded = encode_record(&exec_started).expect("ExecStarted ProbeState encodes");
        assert_eq!(decode_record(&encoded), Ok(exec_started));
        assert_eq!(encoded, exec_started_frame);

        let unsupported_phase = b"MSF1\x01\x04\x00\x00\x00\x02\x01\x00";
        assert_eq!(
            decode_record(unsupported_phase),
            Err(ProtocolError::UnsupportedProbeState { kind: 1, value: 0 })
        );
    }

    #[test]
    fn internal_probe_control_eof_records_use_tag_five_and_one_boolean_byte() {
        let zero_length = b"MSF1\x01\x05\x00\x00\x00\x00";
        assert_eq!(decode_record(zero_length), Err(ProtocolError::Truncated));

        for payload_len in 2..=MAX_RECORD_BYTES {
            let mut frame = Vec::with_capacity(HEADER_BYTES + payload_len);
            frame.extend_from_slice(b"MSF1");
            frame.push(1);
            frame.push(5);
            frame.extend_from_slice(&(payload_len as u32).to_be_bytes());
            frame.resize(HEADER_BYTES + payload_len, 0);
            assert_eq!(
                decode_record(&frame),
                Err(ProtocolError::TrailingBytes {
                    bytes: payload_len - 1,
                }),
                "payload length {payload_len}"
            );
        }

        for value in 2..=u8::MAX {
            let frame = [b"MSF1".as_slice(), &[1, 5, 0, 0, 0, 1], &[value]].concat();
            assert_eq!(
                decode_record(&frame),
                Err(ProtocolError::InvalidBoolean {
                    field: "probe_control_eof",
                    value,
                }),
                "boolean value {value}"
            );
        }

        let oversized = [b"MSF1".as_slice(), &[1, 5, 0, 0, 0x10, 1]].concat();
        assert_eq!(
            decode_record(&oversized),
            Err(ProtocolError::RecordTooLarge {
                bytes: MAX_RECORD_BYTES + 1,
                limit: MAX_RECORD_BYTES,
            })
        );

        let false_frame = b"MSF1\x01\x05\x00\x00\x00\x01\x00";
        let true_frame = b"MSF1\x01\x05\x00\x00\x00\x01\x01";
        assert_eq!(
            decode_record(false_frame),
            Ok(FixtureRecord::ProbeControlEof(false))
        );
        assert_eq!(
            decode_record(true_frame),
            Ok(FixtureRecord::ProbeControlEof(true))
        );

        let false_record = FixtureRecord::ProbeControlEof(false);
        let true_record = FixtureRecord::ProbeControlEof(true);
        let false_encoded = encode_record(&false_record).expect("false Probe-control EOF encodes");
        let true_encoded = encode_record(&true_record).expect("true Probe-control EOF encodes");
        assert_eq!(decode_record(&false_encoded), Ok(false_record));
        assert_eq!(decode_record(&true_encoded), Ok(true_record));
        assert_eq!(
            (false_encoded, true_encoded),
            (false_frame.to_vec(), true_frame.to_vec())
        );
    }

    #[test]
    fn scenario_report_encoding_rejects_an_invalid_shape() {
        let record = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::DispatchWatchdog,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: Some(Topology {
                    supervisor_pid: 1,
                    probe_pid: 2,
                    sid: 3,
                    supervisor_pgid: 4,
                    probe_pgid: 5,
                    foreground_pgid: 6,
                }),
                states: vec![],
                terminal_bytes: vec![],
                control_records: vec![],
                probe_control_eof: false,
                supervisor_status_eof: false,
            },
        };

        assert_eq!(
            encode_record(&record),
            Err(ProtocolError::UnsupportedScenarioReport)
        );
    }

    #[test]
    fn scenario_report_encoding_rejects_every_non_role_only_shape() {
        let cases = [
            (
                "unadmitted scenario",
                FixtureRecord::ScenarioReport {
                    scenario: FixtureScenario::FdTopology,
                    report: ScenarioReport {
                        role: FixtureRole::Watchdog,
                        topology: None,
                        states: vec![],
                        terminal_bytes: vec![],
                        control_records: vec![],
                        probe_control_eof: false,
                        supervisor_status_eof: false,
                    },
                },
            ),
            (
                "topology",
                FixtureRecord::ScenarioReport {
                    scenario: FixtureScenario::DispatchWatchdog,
                    report: ScenarioReport {
                        role: FixtureRole::Watchdog,
                        topology: Some(Topology {
                            supervisor_pid: 11,
                            probe_pid: 12,
                            sid: 13,
                            supervisor_pgid: 14,
                            probe_pgid: 15,
                            foreground_pgid: 16,
                        }),
                        states: vec![],
                        terminal_bytes: vec![],
                        control_records: vec![],
                        probe_control_eof: false,
                        supervisor_status_eof: false,
                    },
                },
            ),
            (
                "probe state",
                FixtureRecord::ScenarioReport {
                    scenario: FixtureScenario::DispatchWatchdog,
                    report: ScenarioReport {
                        role: FixtureRole::Watchdog,
                        topology: None,
                        states: vec![ProbeState::Phase(Phase::ExecStarted)],
                        terminal_bytes: vec![],
                        control_records: vec![],
                        probe_control_eof: false,
                        supervisor_status_eof: false,
                    },
                },
            ),
            (
                "terminal byte",
                FixtureRecord::ScenarioReport {
                    scenario: FixtureScenario::DispatchWatchdog,
                    report: ScenarioReport {
                        role: FixtureRole::Watchdog,
                        topology: None,
                        states: vec![],
                        terminal_bytes: vec![0xa5],
                        control_records: vec![],
                        probe_control_eof: false,
                        supervisor_status_eof: false,
                    },
                },
            ),
            (
                "control record",
                FixtureRecord::ScenarioReport {
                    scenario: FixtureScenario::DispatchWatchdog,
                    report: ScenarioReport {
                        role: FixtureRole::Watchdog,
                        topology: None,
                        states: vec![],
                        terminal_bytes: vec![],
                        control_records: vec!["PROBE visible".to_owned()],
                        probe_control_eof: false,
                        supervisor_status_eof: false,
                    },
                },
            ),
            (
                "probe control eof",
                FixtureRecord::ScenarioReport {
                    scenario: FixtureScenario::DispatchWatchdog,
                    report: ScenarioReport {
                        role: FixtureRole::Watchdog,
                        topology: None,
                        states: vec![],
                        terminal_bytes: vec![],
                        control_records: vec![],
                        probe_control_eof: true,
                        supervisor_status_eof: false,
                    },
                },
            ),
            (
                "supervisor status eof",
                FixtureRecord::ScenarioReport {
                    scenario: FixtureScenario::DispatchWatchdog,
                    report: ScenarioReport {
                        role: FixtureRole::Watchdog,
                        topology: None,
                        states: vec![],
                        terminal_bytes: vec![],
                        control_records: vec![],
                        probe_control_eof: false,
                        supervisor_status_eof: true,
                    },
                },
            ),
        ];

        for (case, record) in cases {
            assert_eq!(
                encode_record(&record),
                Err(ProtocolError::UnsupportedScenarioReport),
                "{case}"
            );
        }
    }

    #[test]
    fn scenario_report_decoding_rejects_a_short_payload() {
        let encoded = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 3], &[1, 1, 0]].concat();

        assert_eq!(decode_record(&encoded), Err(ProtocolError::Truncated));
    }

    #[test]
    fn scenario_report_decoding_rejects_an_unknown_scenario() {
        let encoded = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 4], &[3, 1, 0, 0]].concat();

        assert_eq!(
            decode_record(&encoded),
            Err(ProtocolError::UnsupportedScenarioReport)
        );
    }

    #[test]
    fn scenario_report_decoding_rejects_an_unknown_role() {
        let encoded = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 4], &[1, 4, 0, 0]].concat();

        assert_eq!(decode_record(&encoded), Err(ProtocolError::UnknownRole(4)));
    }

    #[test]
    fn scenario_report_decoding_rejects_a_missing_marker_byte() {
        let encoded = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 4], &[1, 1, 0, 1]].concat();

        assert_eq!(decode_record(&encoded), Err(ProtocolError::Truncated));
    }

    #[test]
    fn scenario_report_decoding_rejects_inner_trailing_bytes() {
        let encoded = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], &[1, 1, 0, 0, 42]].concat();

        assert_eq!(
            decode_record(&encoded),
            Err(ProtocolError::TrailingBytes { bytes: 1 })
        );
    }

    #[test]
    fn scenario_report_decoding_rejects_invalid_thread_evidence() {
        let non_ascii = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], &[1, 1, 0, 1, 0xff]].concat();
        assert_eq!(
            decode_record(&non_ascii),
            Err(ProtocolError::InvalidThreadEvidence)
        );

        let unrecognized = [
            b"MSF1".as_slice(),
            &[1, 2, 0, 0, 0, 8],
            &[1, 1, 0, 4],
            b"nope",
        ]
        .concat();
        assert_eq!(
            decode_record(&unrecognized),
            Err(ProtocolError::InvalidThreadEvidence)
        );
    }

    #[test]
    fn binary_protocol_round_trips_the_exact_record_size_boundary() {
        let record = FixtureRecord::TerminalBytes(vec![0xa5; MAX_RECORD_BYTES]);
        let encoded = encode_record(&record);

        assert_eq!(
            encoded.as_ref().map(Vec::len),
            Ok(HEADER_BYTES + MAX_RECORD_BYTES)
        );
        let encoded = encoded.expect("the inclusive record-size boundary encodes");
        assert_eq!(&encoded[..HEADER_BYTES], b"MSF1\x01\x01\x00\x00\x10\x00");
        assert_eq!(decode_record(&encoded), Ok(record));
    }

    #[test]
    fn binary_protocol_rejects_malformed_frames() {
        let valid = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 1], &[42]].concat();

        assert_eq!(decode_record(&valid[..9]), Err(ProtocolError::Truncated));

        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_record(&bad_magic), Err(ProtocolError::BadMagic));

        let mut unsupported_version = valid.clone();
        unsupported_version[4] = 2;
        assert_eq!(
            decode_record(&unsupported_version),
            Err(ProtocolError::UnsupportedVersion(2))
        );

        let mut unknown_tag = valid.clone();
        unknown_tag[5] = UNKNOWN_TAG_SENTINEL;
        assert_eq!(
            decode_record(&unknown_tag),
            Err(ProtocolError::UnknownTag(6))
        );

        let oversized = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0x10, 1]].concat();
        assert_eq!(
            decode_record(&oversized),
            Err(ProtocolError::RecordTooLarge {
                bytes: MAX_RECORD_BYTES + 1,
                limit: MAX_RECORD_BYTES,
            })
        );
        assert_eq!(
            encode_record(&FixtureRecord::TerminalBytes(vec![0; MAX_RECORD_BYTES + 1])),
            Err(ProtocolError::RecordTooLarge {
                bytes: MAX_RECORD_BYTES + 1,
                limit: MAX_RECORD_BYTES,
            })
        );

        let trailing = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 1], &[42, 43]].concat();
        assert_eq!(
            decode_record(&trailing),
            Err(ProtocolError::TrailingBytes { bytes: 1 })
        );
    }
}

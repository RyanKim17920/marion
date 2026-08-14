use std::io::Read;
use std::os::fd::AsFd;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

const PROTOCOL_MAGIC: [u8; 4] = *b"MSF1";
const PROTOCOL_VERSION: u8 = 1;
const SCENARIO_REPORT_TAG: u8 = 2;
const DISPATCH_WATCHDOG_SCENARIO: u8 = 1;
const EXEC_ERROR_EOF_SCENARIO: u8 = 2;
const HEADER_BYTES: usize = 10;
const MAX_RECORD_BYTES: usize = 4096;
const MAX_CAPTURE_BYTES: usize = HEADER_BYTES + MAX_RECORD_BYTES + 1;
const MAX_DRAIN_READS_PER_TICK: usize = 16;
const OUTER_BOUND: Duration = Duration::from_secs(13);
const ENTRY_THREAD_SAME: &str = "entry-thread=same";
const ENTRY_THREAD_DIFFERENT: &str = "entry-thread=different";

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureScenario {
    DispatchWatchdog,
    ExecErrorEof,
    FdTopology,
}

impl FixtureScenario {
    fn selector(self) -> &'static str {
        match self {
            Self::DispatchWatchdog => "dispatch-watchdog",
            Self::ExecErrorEof => "exec-error-eof",
            Self::FdTopology => "fd-topology",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureRole {
    Watchdog,
    SessionSupervisor,
    Probe,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeState {
    Phase(Phase),
    Stopped(libc::c_int),
    Continued,
    Exited(libc::c_int),
    Signaled(libc::c_int),
}

#[allow(dead_code)]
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

struct FixtureCapture {
    status: ExitStatus,
    stdout: Vec<u8>,
    stdout_eof: bool,
}

#[allow(dead_code)]
#[derive(Debug)]
enum FixtureLaunchError {
    Spawn(std::io::Error),
    Wait(std::io::Error),
    Capture(std::io::Error),
    CaptureTooLarge {
        bytes: usize,
        limit: usize,
    },
    Timeout,
    Cleanup {
        primary: Box<FixtureLaunchError>,
        wait: std::io::Error,
    },
    NonSuccess(ExitStatus),
    MissingStdoutEof,
    BadMagic,
    UnsupportedVersion(u8),
    ExpectedOneRecord,
    UnexpectedTag(u8),
    RecordTooLarge {
        bytes: usize,
        limit: usize,
    },
    Truncated,
    TrailingBytes {
        bytes: usize,
    },
    UnsupportedScenario(u8),
    ScenarioMismatch {
        expected: FixtureScenario,
        actual: FixtureScenario,
    },
    UnknownRole(u8),
    UnsupportedScenarioReport,
    InvalidBoolean {
        field: &'static str,
        value: u8,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum DrainState {
    Eof,
    WouldBlock,
    Yielded,
}

#[derive(Debug, PartialEq, Eq)]
enum Readiness {
    Ready,
    Deadline,
}

fn drain_stdout<R: Read>(
    stdout: &mut R,
    bytes: &mut Vec<u8>,
    deadline: Instant,
) -> Result<DrainState, FixtureLaunchError> {
    let mut buffer = [0; 1024];
    for _ in 0..MAX_DRAIN_READS_PER_TICK {
        if Instant::now() >= deadline {
            return Err(FixtureLaunchError::Timeout);
        }

        let remaining = MAX_CAPTURE_BYTES.saturating_sub(bytes.len());
        let read_buffer = if remaining == 0 {
            &mut buffer[..1]
        } else {
            let read_len = remaining.min(buffer.len());
            &mut buffer[..read_len]
        };
        match stdout.read(read_buffer) {
            Ok(0) => return Ok(DrainState::Eof),
            Ok(read) => {
                if Instant::now() >= deadline {
                    return Err(FixtureLaunchError::Timeout);
                }
                if remaining == 0 {
                    return Err(FixtureLaunchError::CaptureTooLarge {
                        bytes: MAX_CAPTURE_BYTES + read,
                        limit: MAX_CAPTURE_BYTES,
                    });
                }
                bytes.extend_from_slice(&buffer[..read]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return Ok(DrainState::WouldBlock);
            }
            Err(error) => return Err(FixtureLaunchError::Capture(error)),
        }
    }
    Ok(DrainState::Yielded)
}

fn wait_readable(stdout: &impl AsFd, deadline: Instant) -> Result<Readiness, std::io::Error> {
    loop {
        let Some(remaining) = deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
        else {
            return Ok(Readiness::Deadline);
        };
        let timeout = Timespec {
            tv_sec: i64::try_from(remaining.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: remaining.subsec_nanos().into(),
        };
        let mut fds = [PollFd::new(stdout, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Ok(Readiness::Deadline),
            Ok(_) => return Ok(Readiness::Ready),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

fn compose_cleanup_error(primary: FixtureLaunchError, wait: std::io::Error) -> FixtureLaunchError {
    FixtureLaunchError::Cleanup {
        primary: Box::new(primary),
        wait,
    }
}

trait ChildOps {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>>;
    fn kill(&mut self) -> std::io::Result<()>;
    fn wait(&mut self) -> std::io::Result<ExitStatus>;
}

impl ChildOps for Child {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        Child::try_wait(self)
    }

    fn kill(&mut self) -> std::io::Result<()> {
        Child::kill(self)
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        Child::wait(self)
    }
}

fn kill_and_wait_once(
    child: &mut impl ChildOps,
    primary: FixtureLaunchError,
) -> FixtureLaunchError {
    let _ = child.kill();
    match child.wait() {
        Ok(_) => primary,
        Err(wait) => compose_cleanup_error(primary, wait),
    }
}

fn finish_capture_at_deadline(
    child: &mut impl ChildOps,
    status: &mut Option<ExitStatus>,
    stdout: &mut Vec<u8>,
    stdout_eof: bool,
) -> Result<FixtureCapture, FixtureLaunchError> {
    if status.is_none() {
        match child.try_wait() {
            Ok(observed) => *status = observed,
            Err(error) => {
                return Err(kill_and_wait_once(child, FixtureLaunchError::Wait(error)));
            }
        }
    }

    match status.take() {
        Some(status) => Ok(FixtureCapture {
            status,
            stdout: std::mem::take(stdout),
            stdout_eof,
        }),
        None => Err(kill_and_wait_once(child, FixtureLaunchError::Timeout)),
    }
}

fn capture_bounded(
    mut child: Child,
    deadline: Instant,
) -> Result<FixtureCapture, FixtureLaunchError> {
    let mut stdout = child.stdout.take().expect("fixture stdout is piped");
    let stdout_flags = match fcntl_getfl(&stdout) {
        Ok(flags) => flags,
        Err(error) => {
            return Err(kill_and_wait_once(
                &mut child,
                FixtureLaunchError::Capture(error.into()),
            ));
        }
    };
    if let Err(error) = fcntl_setfl(&stdout, stdout_flags | OFlags::NONBLOCK) {
        return Err(kill_and_wait_once(
            &mut child,
            FixtureLaunchError::Capture(error.into()),
        ));
    }

    let mut stdout_bytes = Vec::new();
    let mut stdout_eof = false;
    let mut child_status = None;

    loop {
        if !stdout_eof {
            match drain_stdout(&mut stdout, &mut stdout_bytes, deadline) {
                Ok(DrainState::Eof) => stdout_eof = true,
                Ok(DrainState::WouldBlock | DrainState::Yielded) => {}
                Err(FixtureLaunchError::Timeout) => {
                    return finish_capture_at_deadline(
                        &mut child,
                        &mut child_status,
                        &mut stdout_bytes,
                        stdout_eof,
                    );
                }
                Err(primary) => {
                    return Err(kill_and_wait_once(&mut child, primary));
                }
            }
        }
        if child_status.is_none() {
            match child.try_wait() {
                Ok(status) => child_status = status,
                Err(error) => {
                    return Err(kill_and_wait_once(
                        &mut child,
                        FixtureLaunchError::Wait(error),
                    ));
                }
            }
        }
        if stdout_eof && let Some(status) = child_status.take() {
            return Ok(FixtureCapture {
                status,
                stdout: stdout_bytes,
                stdout_eof,
            });
        }
        if Instant::now() >= deadline {
            return finish_capture_at_deadline(
                &mut child,
                &mut child_status,
                &mut stdout_bytes,
                stdout_eof,
            );
        }
        match wait_readable(&stdout, deadline) {
            Ok(Readiness::Ready) => {}
            Ok(Readiness::Deadline) => {
                return finish_capture_at_deadline(
                    &mut child,
                    &mut child_status,
                    &mut stdout_bytes,
                    stdout_eof,
                );
            }
            Err(error) => {
                return Err(kill_and_wait_once(
                    &mut child,
                    FixtureLaunchError::Capture(error),
                ));
            }
        }
    }
}

fn accept_fixture_capture(
    requested: FixtureScenario,
    capture: FixtureCapture,
) -> Result<ScenarioReport, FixtureLaunchError> {
    if !capture.status.success() {
        return Err(FixtureLaunchError::NonSuccess(capture.status));
    }
    if !capture.stdout_eof {
        return Err(FixtureLaunchError::MissingStdoutEof);
    }
    if capture.stdout.get(..PROTOCOL_MAGIC.len()) != Some(PROTOCOL_MAGIC.as_slice()) {
        return Err(FixtureLaunchError::BadMagic);
    }
    if capture.stdout.get(4).copied() != Some(PROTOCOL_VERSION) {
        return Err(FixtureLaunchError::UnsupportedVersion(
            capture.stdout.get(4).copied().unwrap_or_default(),
        ));
    }
    if capture.stdout.len() < HEADER_BYTES {
        return Err(FixtureLaunchError::Truncated);
    }

    let payload_len = u32::from_be_bytes(
        capture.stdout[6..10]
            .try_into()
            .expect("fixed-size record header"),
    );
    let payload_len = usize::try_from(payload_len).expect("u32 fits supported usize");
    if payload_len > MAX_RECORD_BYTES {
        return Err(FixtureLaunchError::RecordTooLarge {
            bytes: payload_len,
            limit: MAX_RECORD_BYTES,
        });
    }
    let record_len = HEADER_BYTES + payload_len;
    if capture.stdout.len() < record_len {
        return Err(FixtureLaunchError::Truncated);
    }
    if capture.stdout.len() > record_len {
        let trailing = &capture.stdout[record_len..];
        if trailing.starts_with(&PROTOCOL_MAGIC) {
            return Err(FixtureLaunchError::ExpectedOneRecord);
        }
        return Err(FixtureLaunchError::TrailingBytes {
            bytes: trailing.len(),
        });
    }
    if capture.stdout[5] != SCENARIO_REPORT_TAG {
        return Err(FixtureLaunchError::UnexpectedTag(capture.stdout[5]));
    }

    let payload = &capture.stdout[HEADER_BYTES..record_len];
    if payload.is_empty() {
        return Err(FixtureLaunchError::Truncated);
    }
    let (decoded_scenario, report) = match payload[0] {
        DISPATCH_WATCHDOG_SCENARIO => {
            if payload.len() < 4 {
                return Err(FixtureLaunchError::Truncated);
            }
            let role = match payload[1] {
                1 => FixtureRole::Watchdog,
                2 => FixtureRole::SessionSupervisor,
                3 => FixtureRole::Probe,
                role => return Err(FixtureLaunchError::UnknownRole(role)),
            };
            let marker_len = usize::from(u16::from_be_bytes([payload[2], payload[3]]));
            if payload.len() < 4 + marker_len {
                return Err(FixtureLaunchError::Truncated);
            }
            if payload.len() > 4 + marker_len {
                return Err(FixtureLaunchError::TrailingBytes {
                    bytes: payload.len() - 4 - marker_len,
                });
            }
            let marker_bytes = &payload[4..];
            if !marker_bytes.is_ascii() {
                return Err(FixtureLaunchError::UnsupportedScenarioReport);
            }
            let marker = std::str::from_utf8(marker_bytes).expect("ASCII is valid UTF-8");
            if !matches!(marker, ENTRY_THREAD_SAME | ENTRY_THREAD_DIFFERENT) {
                return Err(FixtureLaunchError::UnsupportedScenarioReport);
            }
            (
                FixtureScenario::DispatchWatchdog,
                ScenarioReport {
                    role,
                    topology: None,
                    states: vec![],
                    terminal_bytes: vec![],
                    control_records: vec![marker.to_owned()],
                    probe_control_eof: false,
                    supervisor_status_eof: false,
                },
            )
        }
        EXEC_ERROR_EOF_SCENARIO => {
            if payload.len() < 5 {
                return Err(FixtureLaunchError::Truncated);
            }
            if payload.len() > 5 {
                return Err(FixtureLaunchError::TrailingBytes {
                    bytes: payload.len() - 5,
                });
            }
            let role = match payload[1] {
                1 => FixtureRole::Watchdog,
                2 | 3 => return Err(FixtureLaunchError::UnsupportedScenarioReport),
                role => return Err(FixtureLaunchError::UnknownRole(role)),
            };
            let all_exec_error_eof = match payload[2] {
                0 => false,
                1 => true,
                value => {
                    return Err(FixtureLaunchError::InvalidBoolean {
                        field: "all_exec_error_eof",
                        value,
                    });
                }
            };
            let probe_control_eof = match payload[3] {
                0 => false,
                1 => true,
                value => {
                    return Err(FixtureLaunchError::InvalidBoolean {
                        field: "probe_control_eof",
                        value,
                    });
                }
            };
            let supervisor_status_eof = match payload[4] {
                0 => false,
                1 => true,
                value => {
                    return Err(FixtureLaunchError::InvalidBoolean {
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
            (
                FixtureScenario::ExecErrorEof,
                ScenarioReport {
                    role,
                    topology: None,
                    states,
                    terminal_bytes: vec![],
                    control_records: vec![],
                    probe_control_eof,
                    supervisor_status_eof,
                },
            )
        }
        scenario => return Err(FixtureLaunchError::UnsupportedScenario(scenario)),
    };
    if decoded_scenario != requested {
        return Err(FixtureLaunchError::ScenarioMismatch {
            expected: requested,
            actual: decoded_scenario,
        });
    }

    Ok(report)
}

fn launch_fixture(requested: FixtureScenario) -> Result<ScenarioReport, FixtureLaunchError> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_marion-native-signal-fixture"));
    command
        .args(["protocol-v1", "watchdog", requested.selector()])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let child = command.spawn().map_err(FixtureLaunchError::Spawn)?;
    let capture = capture_bounded(child, Instant::now() + OUTER_BOUND)?;
    accept_fixture_capture(requested, capture)
}

#[test]
fn binary_entry_dispatches_watchdog_without_libtest() {
    let report = launch_fixture(FixtureScenario::DispatchWatchdog).expect(
        "fixture exits successfully, closes stdout, and emits exactly one decodable framed report",
    );

    assert_eq!(report.role, FixtureRole::Watchdog);
    assert_eq!(report.topology, None);
    assert!(report.states.is_empty());
    assert!(report.terminal_bytes.is_empty());
    assert!(!report.probe_control_eof);
    assert!(!report.supervisor_status_eof);
}

#[test]
fn binary_entry_marks_watchdog_dispatch_on_entry_thread() {
    let report = launch_fixture(FixtureScenario::DispatchWatchdog).expect(
        "fixture binds the requested scenario, exits zero after stdout EOF, and emits one frame",
    );

    assert_eq!(report.role, FixtureRole::Watchdog);
    assert_eq!(report.control_records, ["entry-thread=same"]);
}

#[test]
fn launcher_acceptance_rejects_mismatched_scenario() {
    use std::os::unix::process::ExitStatusExt;

    let capture = FixtureCapture {
        status: ExitStatus::from_raw(0),
        stdout: b"MSF1\x01\x02\x00\x00\x00\x15\x01\x01\x00\x11entry-thread=same".to_vec(),
        stdout_eof: true,
    };

    let error = accept_fixture_capture(FixtureScenario::FdTopology, capture)
        .expect_err("a decoded DispatchWatchdog report must not satisfy FdTopology");

    assert!(matches!(
        error,
        FixtureLaunchError::ScenarioMismatch {
            expected: FixtureScenario::FdTopology,
            actual: FixtureScenario::DispatchWatchdog,
        }
    ));
}

#[test]
fn launcher_acceptance_decodes_exec_error_eof_report() {
    use std::os::unix::process::ExitStatusExt;

    assert_eq!(FixtureScenario::ExecErrorEof.selector(), "exec-error-eof");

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
        let stdout = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], payload.as_slice()].concat();
        let capture = FixtureCapture {
            status: ExitStatus::from_raw(0),
            stdout,
            stdout_eof: true,
        };
        let report = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
            .expect("synthetic ExecErrorEof report decodes");
        let states = if all_exec_error_eof {
            vec![ProbeState::Phase(Phase::ExecStarted)]
        } else {
            vec![]
        };
        assert_eq!(
            report,
            ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: None,
                states,
                terminal_bytes: vec![],
                control_records: vec![],
                probe_control_eof,
                supervisor_status_eof,
            },
            "payload {payload:?}"
        );
    }

    let capture = FixtureCapture {
        status: ExitStatus::from_raw(0),
        stdout: b"MSF1\x01\x02\x00\x00\x00\x00".to_vec(),
        stdout_eof: true,
    };
    let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
        .expect_err("empty tag-2 payload is truncated");
    assert!(matches!(error, FixtureLaunchError::Truncated));

    for payload_len in 1..=4 {
        let mut payload = vec![0; payload_len];
        payload[0] = EXEC_ERROR_EOF_SCENARIO;
        let mut stdout = Vec::with_capacity(HEADER_BYTES + payload_len);
        stdout.extend_from_slice(b"MSF1");
        stdout.push(1);
        stdout.push(2);
        stdout.extend_from_slice(&(payload_len as u32).to_be_bytes());
        stdout.extend_from_slice(&payload);
        let capture = FixtureCapture {
            status: ExitStatus::from_raw(0),
            stdout,
            stdout_eof: true,
        };
        let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
            .expect_err("short ExecErrorEof payload is truncated");
        assert!(
            matches!(error, FixtureLaunchError::Truncated),
            "payload length {payload_len}"
        );
    }

    for payload_len in 6..=MAX_RECORD_BYTES {
        let mut payload = vec![0; payload_len];
        payload[0] = EXEC_ERROR_EOF_SCENARIO;
        let mut stdout = Vec::with_capacity(HEADER_BYTES + payload_len);
        stdout.extend_from_slice(b"MSF1");
        stdout.push(1);
        stdout.push(2);
        stdout.extend_from_slice(&(payload_len as u32).to_be_bytes());
        stdout.extend_from_slice(&payload);
        let capture = FixtureCapture {
            status: ExitStatus::from_raw(0),
            stdout,
            stdout_eof: true,
        };
        let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
            .expect_err("extra ExecErrorEof payload bytes are rejected");
        assert!(
            matches!(
                error,
                FixtureLaunchError::TrailingBytes { bytes }
                    if bytes == payload_len - 5
            ),
            "payload length {payload_len}"
        );
    }

    let capture = FixtureCapture {
        status: ExitStatus::from_raw(0),
        stdout: b"MSF1\x01\x02\x00\x00\x10\x01".to_vec(),
        stdout_eof: true,
    };
    let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
        .expect_err("oversized declaration is rejected before payload availability");
    assert!(matches!(
        error,
        FixtureLaunchError::RecordTooLarge {
            bytes,
            limit: MAX_RECORD_BYTES,
        } if bytes == MAX_RECORD_BYTES + 1
    ));

    for scenario in 0..=u8::MAX {
        if matches!(
            scenario,
            DISPATCH_WATCHDOG_SCENARIO | EXEC_ERROR_EOF_SCENARIO
        ) {
            continue;
        }
        let stdout = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 1], &[scenario]].concat();
        let capture = FixtureCapture {
            status: ExitStatus::from_raw(0),
            stdout,
            stdout_eof: true,
        };
        let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
            .expect_err("unknown scenario is rejected before scenario-specific layout");
        assert!(
            matches!(
                error,
                FixtureLaunchError::UnsupportedScenario(value) if value == scenario
            ),
            "scenario {scenario}"
        );
    }

    for role in 0..=u8::MAX {
        if matches!(role, 1..=3) {
            continue;
        }
        let payload = [EXEC_ERROR_EOF_SCENARIO, role, 0, 0, 0];
        let stdout = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], payload.as_slice()].concat();
        let capture = FixtureCapture {
            status: ExitStatus::from_raw(0),
            stdout,
            stdout_eof: true,
        };
        let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
            .expect_err("unknown role is rejected");
        assert!(
            matches!(error, FixtureLaunchError::UnknownRole(value) if value == role),
            "role {role}"
        );
    }

    for role in [2, 3] {
        let payload = [EXEC_ERROR_EOF_SCENARIO, role, 0, 0, 0];
        let stdout = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], payload.as_slice()].concat();
        let capture = FixtureCapture {
            status: ExitStatus::from_raw(0),
            stdout,
            stdout_eof: true,
        };
        let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
            .expect_err("recognized non-Watchdog role is unsupported");
        assert!(
            matches!(error, FixtureLaunchError::UnsupportedScenarioReport),
            "role {role}"
        );
    }

    let capture = FixtureCapture {
        status: ExitStatus::from_raw(0),
        stdout: b"MSF1\x01\x02\x00\x00\x00\x05\x02\x04\x02\x03\x04".to_vec(),
        stdout_eof: true,
    };
    let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
        .expect_err("role validation precedes every boolean");
    assert!(
        matches!(&error, FixtureLaunchError::UnknownRole(4)),
        "{error:?}"
    );

    let capture = FixtureCapture {
        status: ExitStatus::from_raw(0),
        stdout: b"MSF1\x01\x02\x00\x00\x00\x05\x02\x01\x02\x03\x04".to_vec(),
        stdout_eof: true,
    };
    let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
        .expect_err("exec boolean precedes both EOF booleans");
    assert!(
        matches!(
            &error,
            FixtureLaunchError::InvalidBoolean {
                field: "all_exec_error_eof",
                value: 2,
            }
        ),
        "{error:?}"
    );

    let capture = FixtureCapture {
        status: ExitStatus::from_raw(0),
        stdout: b"MSF1\x01\x02\x00\x00\x00\x05\x02\x01\x00\x03\x04".to_vec(),
        stdout_eof: true,
    };
    let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
        .expect_err("Probe-control boolean precedes Supervisor-status boolean");
    assert!(
        matches!(
            &error,
            FixtureLaunchError::InvalidBoolean {
                field: "probe_control_eof",
                value: 3,
            }
        ),
        "{error:?}"
    );

    for (field_index, field) in [
        (2, "all_exec_error_eof"),
        (3, "probe_control_eof"),
        (4, "supervisor_status_eof"),
    ] {
        for value in 2..=u8::MAX {
            let mut payload = [EXEC_ERROR_EOF_SCENARIO, 1, 0, 0, 0];
            payload[field_index] = value;
            let stdout = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 5], payload.as_slice()].concat();
            let capture = FixtureCapture {
                status: ExitStatus::from_raw(0),
                stdout,
                stdout_eof: true,
            };
            let error = accept_fixture_capture(FixtureScenario::ExecErrorEof, capture)
                .expect_err("invalid boolean is rejected");
            assert!(
                matches!(
                    error,
                    FixtureLaunchError::InvalidBoolean {
                        field: actual_field,
                        value: actual_value,
                    } if actual_field == field && actual_value == value
                ),
                "field {field} value {value}"
            );
        }
    }
}

#[cfg(test)]
mod capture_tests {
    use std::io::{self, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};

    use super::*;

    struct FiniteReadableBurst {
        remaining: usize,
        reads: usize,
    }

    impl FiniteReadableBurst {
        fn new(reads: usize) -> Self {
            Self {
                remaining: reads,
                reads: 0,
            }
        }
    }

    impl Read for FiniteReadableBurst {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.remaining == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.remaining -= 1;
            self.reads += 1;
            buffer[0] = 0xa5;
            Ok(1)
        }
    }

    struct InjectedChildOps {
        try_wait_result: Option<io::Result<Option<ExitStatus>>>,
        wait_result: Option<io::Result<ExitStatus>>,
        try_wait_calls: usize,
        kill_calls: usize,
        wait_calls: usize,
    }

    impl InjectedChildOps {
        fn exited(code: i32) -> Self {
            Self {
                try_wait_result: Some(Ok(Some(ExitStatus::from_raw(code << 8)))),
                wait_result: Some(Ok(ExitStatus::from_raw(code << 8))),
                try_wait_calls: 0,
                kill_calls: 0,
                wait_calls: 0,
            }
        }

        fn running() -> Self {
            Self {
                try_wait_result: Some(Ok(None)),
                wait_result: Some(Ok(ExitStatus::from_raw(0))),
                try_wait_calls: 0,
                kill_calls: 0,
                wait_calls: 0,
            }
        }

        fn failing_cleanup(message: &'static str) -> Self {
            Self {
                try_wait_result: None,
                wait_result: Some(Err(io::Error::other(message))),
                try_wait_calls: 0,
                kill_calls: 0,
                wait_calls: 0,
            }
        }
    }

    impl ChildOps for InjectedChildOps {
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            self.try_wait_calls += 1;
            self.try_wait_result
                .take()
                .expect("unexpected second try_wait")
        }

        fn kill(&mut self) -> io::Result<()> {
            self.kill_calls += 1;
            Ok(())
        }

        fn wait(&mut self) -> io::Result<ExitStatus> {
            self.wait_calls += 1;
            self.wait_result.take().expect("unexpected second wait")
        }
    }

    #[test]
    fn exited_non_success_at_deadline_reaches_status_before_missing_eof() {
        let mut child = InjectedChildOps::exited(7);
        let mut status = None;
        let mut stdout = Vec::new();

        let capture = finish_capture_at_deadline(&mut child, &mut status, &mut stdout, false)
            .expect("an exited direct child returns its typed capture at the deadline");
        let error = accept_fixture_capture(FixtureScenario::DispatchWatchdog, capture)
            .expect_err("non-success is classified before missing stdout EOF");

        assert!(matches!(
            error,
            FixtureLaunchError::NonSuccess(status) if status.code() == Some(7)
        ));
        assert_eq!(child.try_wait_calls, 1);
        assert_eq!(child.kill_calls, 0);
        assert_eq!(child.wait_calls, 0);
    }

    #[test]
    fn exited_success_at_deadline_reaches_missing_eof() {
        let mut child = InjectedChildOps::exited(0);
        let mut status = None;
        let mut stdout = Vec::new();

        let capture = finish_capture_at_deadline(&mut child, &mut status, &mut stdout, false)
            .expect("an exited direct child returns its typed capture at the deadline");
        let error = accept_fixture_capture(FixtureScenario::DispatchWatchdog, capture)
            .expect_err("a successful child with an open writer is missing stdout EOF");

        assert!(matches!(error, FixtureLaunchError::MissingStdoutEof));
        assert_eq!(child.try_wait_calls, 1);
        assert_eq!(child.kill_calls, 0);
        assert_eq!(child.wait_calls, 0);
    }

    #[test]
    fn still_running_child_at_deadline_is_timed_out_and_reaped_once() {
        let mut child = InjectedChildOps::running();
        let mut status = None;
        let mut stdout = Vec::new();

        let error = match finish_capture_at_deadline(&mut child, &mut status, &mut stdout, false) {
            Ok(_) => panic!("a still-running direct child returned a capture"),
            Err(error) => error,
        };

        assert!(matches!(error, FixtureLaunchError::Timeout));
        assert_eq!(child.try_wait_calls, 1);
        assert_eq!(child.kill_calls, 1);
        assert_eq!(child.wait_calls, 1);
    }

    #[test]
    fn drain_tick_yields_while_a_source_remains_continuously_readable() {
        let mut source = FiniteReadableBurst::new(MAX_DRAIN_READS_PER_TICK + 1);
        let mut bytes = Vec::new();

        let state = drain_stdout(
            &mut source,
            &mut bytes,
            Instant::now() + Duration::from_secs(1),
        )
        .expect("bounded synthetic reads succeed");

        assert_eq!(state, DrainState::Yielded);
        assert_eq!(source.reads, MAX_DRAIN_READS_PER_TICK);
        assert_eq!(bytes.len(), MAX_DRAIN_READS_PER_TICK);
    }

    #[test]
    fn drain_rejects_total_capture_before_growing_past_its_limit() {
        let mut source = FiniteReadableBurst::new(1);
        let mut bytes = vec![0; MAX_CAPTURE_BYTES];

        let error = drain_stdout(
            &mut source,
            &mut bytes,
            Instant::now() + Duration::from_secs(1),
        )
        .expect_err("one byte beyond the total capture bound is rejected");

        assert!(matches!(
            error,
            FixtureLaunchError::CaptureTooLarge {
                bytes,
                limit: MAX_CAPTURE_BYTES,
            } if bytes == MAX_CAPTURE_BYTES + 1
        ));
        assert_eq!(bytes.len(), MAX_CAPTURE_BYTES);
    }

    #[test]
    fn drain_checks_the_absolute_deadline_before_each_read() {
        let mut source = FiniteReadableBurst::new(1);
        let mut bytes = Vec::new();

        let error = drain_stdout(&mut source, &mut bytes, Instant::now())
            .expect_err("an expired capture performs no read");

        assert!(matches!(error, FixtureLaunchError::Timeout));
        assert_eq!(source.reads, 0);
        assert!(bytes.is_empty());
    }

    #[test]
    fn readiness_uses_one_absolute_deadline_without_timing_sleeps() {
        let (mut writer, reader) = UnixStream::pair().expect("local readiness pair");

        assert_eq!(
            wait_readable(&reader, Instant::now()).expect("expired readiness is observable"),
            Readiness::Deadline
        );
        assert_eq!(
            wait_readable(&reader, Instant::now() + Duration::from_millis(20))
                .expect("quiet readiness expires"),
            Readiness::Deadline
        );

        writer.write_all(b"x").expect("make reader ready");
        assert_eq!(
            wait_readable(&reader, Instant::now() + Duration::from_secs(1))
                .expect("written readiness is observable"),
            Readiness::Ready
        );
    }

    #[test]
    fn cleanup_waits_once_and_composes_timeout_with_wait_failure() {
        let mut child = InjectedChildOps::failing_cleanup("injected timeout wait failure");
        let timeout_error = kill_and_wait_once(&mut child, FixtureLaunchError::Timeout);

        match timeout_error {
            FixtureLaunchError::Cleanup { primary, wait } => {
                assert!(matches!(*primary, FixtureLaunchError::Timeout));
                assert_eq!(wait.to_string(), "injected timeout wait failure");
            }
            other => panic!("wait failure was discarded instead of composed: {other:?}"),
        }

        assert_eq!(child.kill_calls, 1);
        assert_eq!(child.wait_calls, 1);
        assert_eq!(child.try_wait_calls, 0);
    }

    #[test]
    fn cleanup_waits_once_and_composes_capture_with_wait_failure() {
        let mut child = InjectedChildOps::failing_cleanup("injected capture wait failure");
        let capture_error = kill_and_wait_once(
            &mut child,
            FixtureLaunchError::Capture(io::Error::other("primary capture failure")),
        );

        match capture_error {
            FixtureLaunchError::Cleanup { primary, wait } => {
                match *primary {
                    FixtureLaunchError::Capture(error) => {
                        assert_eq!(error.to_string(), "primary capture failure");
                    }
                    other => panic!("capture failure was not preserved: {other:?}"),
                }
                assert_eq!(wait.to_string(), "injected capture wait failure");
            }
            other => panic!("wait failure was discarded instead of composed: {other:?}"),
        }

        assert_eq!(child.kill_calls, 1);
        assert_eq!(child.wait_calls, 1);
        assert_eq!(child.try_wait_calls, 0);
    }
}

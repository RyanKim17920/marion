use std::io::Read;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

const PROTOCOL_MAGIC: [u8; 4] = *b"MSF1";
const PROTOCOL_VERSION: u8 = 1;
const SCENARIO_REPORT_TAG: u8 = 2;
const DISPATCH_WATCHDOG_SCENARIO: u8 = 1;
const HEADER_BYTES: usize = 10;
const MAX_RECORD_BYTES: usize = 4096;
const OUTER_BOUND: Duration = Duration::from_secs(13);

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureScenario {
    DispatchWatchdog,
    FdTopology,
}

impl FixtureScenario {
    fn selector(self) -> &'static str {
        match self {
            Self::DispatchWatchdog => "dispatch-watchdog",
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
    Timeout,
    NonSuccess(ExitStatus),
    MissingStdoutEof,
    BadMagic,
    UnsupportedVersion(u8),
    ExpectedOneRecord,
    UnexpectedTag(u8),
    RecordTooLarge { bytes: usize, limit: usize },
    Truncated,
    TrailingBytes { bytes: usize },
    UnsupportedScenario(u8),
    UnknownRole(u8),
    UnsupportedScenarioReport,
}

fn drain_stdout(stdout: &mut ChildStdout, bytes: &mut Vec<u8>) -> Result<bool, std::io::Error> {
    let mut buffer = [0; 1024];
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(read) => bytes.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) => return Err(error),
        }
    }
}

fn kill_and_wait_once(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn capture_bounded(
    mut child: Child,
    deadline: Instant,
) -> Result<FixtureCapture, FixtureLaunchError> {
    let mut stdout = child.stdout.take().expect("fixture stdout is piped");
    let stdout_flags = match fcntl_getfl(&stdout) {
        Ok(flags) => flags,
        Err(error) => {
            kill_and_wait_once(&mut child);
            return Err(FixtureLaunchError::Capture(error.into()));
        }
    };
    if let Err(error) = fcntl_setfl(&stdout, stdout_flags | OFlags::NONBLOCK) {
        kill_and_wait_once(&mut child);
        return Err(FixtureLaunchError::Capture(error.into()));
    }

    let mut stdout_bytes = Vec::new();
    let mut stdout_eof = false;
    let mut child_exited = false;

    loop {
        if !stdout_eof {
            match drain_stdout(&mut stdout, &mut stdout_bytes) {
                Ok(observed_eof) => stdout_eof = observed_eof,
                Err(error) => {
                    kill_and_wait_once(&mut child);
                    return Err(FixtureLaunchError::Capture(error));
                }
            }
        }
        if !child_exited {
            match child.try_wait() {
                Ok(status) => child_exited = status.is_some(),
                Err(error) => {
                    kill_and_wait_once(&mut child);
                    return Err(FixtureLaunchError::Wait(error));
                }
            }
        }
        if child_exited && stdout_eof {
            break;
        }
        if Instant::now() >= deadline {
            kill_and_wait_once(&mut child);
            return Err(FixtureLaunchError::Timeout);
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let status = child.wait().map_err(FixtureLaunchError::Wait)?;
    Ok(FixtureCapture {
        status,
        stdout: stdout_bytes,
        stdout_eof,
    })
}

fn accept_fixture_capture(
    requested: FixtureScenario,
    capture: FixtureCapture,
) -> Result<ScenarioReport, FixtureLaunchError> {
    let _ = requested;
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
    if payload.len() < 4 {
        return Err(FixtureLaunchError::Truncated);
    }
    let decoded_scenario = match payload[0] {
        DISPATCH_WATCHDOG_SCENARIO => FixtureScenario::DispatchWatchdog,
        scenario => return Err(FixtureLaunchError::UnsupportedScenario(scenario)),
    };
    let _ = decoded_scenario;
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
    if marker_len != 0 {
        return Err(FixtureLaunchError::UnsupportedScenarioReport);
    }

    Ok(ScenarioReport {
        role,
        topology: None,
        states: vec![],
        terminal_bytes: vec![],
        control_records: vec![],
        probe_control_eof: false,
        supervisor_status_eof: false,
    })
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

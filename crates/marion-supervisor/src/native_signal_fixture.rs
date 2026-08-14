use std::ffi::OsStr;
use std::io::Write;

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
const HEADER_BYTES: usize = 10;
const MAX_RECORD_BYTES: usize = 4096;
const ENTRY_THREAD_SAME: &str = "entry-thread=same";
const ENTRY_THREAD_DIFFERENT: &str = "entry-thread=different";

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

enum FixtureError {
    InvalidRole,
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
        Err(FixtureError::Protocol(_error)) => std::process::exit(70),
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
    (selector == OsStr::new("dispatch-watchdog")).then_some(FixtureScenario::DispatchWatchdog)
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
            if payload.len() < 4 {
                return Err(ProtocolError::Truncated);
            }
            if payload[0] != DISPATCH_WATCHDOG_SCENARIO {
                return Err(ProtocolError::UnsupportedScenarioReport);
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
        let encoded = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 4], &[2, 1, 0, 0]].concat();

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

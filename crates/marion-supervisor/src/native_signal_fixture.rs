use std::ffi::OsStr;
use std::io::Write;

const PROTOCOL_SELECTOR: &str = "protocol-v1";
const PROTOCOL_MAGIC: [u8; 4] = *b"MSF1";
const PROTOCOL_VERSION: u8 = 1;
const TERMINAL_BYTES_TAG: u8 = 1;
const SCENARIO_REPORT_TAG: u8 = 2;
const DISPATCH_WATCHDOG_SCENARIO: u8 = 1;
const HEADER_BYTES: usize = 10;
const MAX_RECORD_BYTES: usize = 4096;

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

    match (
        role.expect("validated role"),
        scenario.expect("validated scenario"),
    ) {
        (FixtureRole::Watchdog, scenario) => watchdog_main(scenario),
        (FixtureRole::SessionSupervisor | FixtureRole::Probe, _) => std::process::exit(64),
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

fn watchdog_main(scenario: FixtureScenario) -> ! {
    let record = FixtureRecord::ScenarioReport {
        scenario,
        report: ScenarioReport {
            role: FixtureRole::Watchdog,
            topology: None,
            states: vec![],
            terminal_bytes: vec![],
            control_records: vec![],
            probe_control_eof: false,
            supervisor_status_eof: false,
        },
    };
    let encoded = match encode_record(&record) {
        Ok(encoded) => encoded,
        Err(_) => std::process::exit(70),
    };
    {
        let stdout = std::io::stdout();
        let mut stdout = stdout.lock();
        if stdout.write_all(&encoded).is_err() || stdout.flush().is_err() {
            std::process::exit(74);
        }
    }
    std::process::exit(0)
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
enum FixtureRecord {
    TerminalBytes(Vec<u8>),
    ScenarioReport {
        scenario: FixtureScenario,
        report: ScenarioReport,
    },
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
    UnsupportedScenarioReport,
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
                && report.control_records.is_empty()
                && !report.probe_control_eof
                && !report.supervisor_status_eof =>
        {
            let role = match report.role {
                FixtureRole::Watchdog => 1,
                FixtureRole::SessionSupervisor => 2,
                FixtureRole::Probe => 3,
            };
            Ok([
                b"MSF1".as_slice(),
                &[PROTOCOL_VERSION, SCENARIO_REPORT_TAG, 0, 0, 0, 4],
                &[DISPATCH_WATCHDOG_SCENARIO, role, 0, 0],
            ]
            .concat())
        }
        FixtureRecord::ScenarioReport { .. } => Err(ProtocolError::UnsupportedScenarioReport),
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
    if !matches!(encoded[5], TERMINAL_BYTES_TAG | SCENARIO_REPORT_TAG) {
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
            let marker_len = u16::from_be_bytes([payload[2], payload[3]]);
            if marker_len != 0 {
                return Err(ProtocolError::UnsupportedScenarioReport);
            }
            if payload.len() > 4 {
                return Err(ProtocolError::TrailingBytes {
                    bytes: payload.len() - 4,
                });
            }
            Ok(FixtureRecord::ScenarioReport {
                scenario: FixtureScenario::DispatchWatchdog,
                report: ScenarioReport {
                    role,
                    topology: None,
                    states: vec![],
                    terminal_bytes: vec![],
                    control_records: vec![],
                    probe_control_eof: false,
                    supervisor_status_eof: false,
                },
            })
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
        let watchdog = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::DispatchWatchdog,
            report: ScenarioReport {
                role: FixtureRole::Watchdog,
                topology: None,
                states: vec![],
                terminal_bytes: vec![],
                control_records: vec![],
                probe_control_eof: false,
                supervisor_status_eof: false,
            },
        };
        let watchdog_encoded = encode_record(&watchdog).expect("role-only report encodes");
        assert_eq!(
            watchdog_encoded,
            b"MSF1\x01\x02\x00\x00\x00\x04\x01\x01\x00\x00"
        );
        assert_eq!(decode_record(&watchdog_encoded), Ok(watchdog));

        let session_supervisor = FixtureRecord::ScenarioReport {
            scenario: FixtureScenario::DispatchWatchdog,
            report: ScenarioReport {
                role: FixtureRole::SessionSupervisor,
                topology: None,
                states: vec![],
                terminal_bytes: vec![],
                control_records: vec![],
                probe_control_eof: false,
                supervisor_status_eof: false,
            },
        };
        let session_supervisor_encoded =
            encode_record(&session_supervisor).expect("role-only report encodes");
        assert_eq!(
            session_supervisor_encoded,
            b"MSF1\x01\x02\x00\x00\x00\x04\x01\x02\x00\x00"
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
                control_records: vec![],
                probe_control_eof: false,
                supervisor_status_eof: false,
            },
        };
        let probe_encoded = encode_record(&probe).expect("role-only report encodes");
        assert_eq!(
            probe_encoded,
            b"MSF1\x01\x02\x00\x00\x00\x04\x01\x03\x00\x00"
        );
        assert_eq!(decode_record(&probe_encoded), Ok(probe));
    }

    #[test]
    fn unknown_tag_precedes_outer_payload_validation() {
        let oversized = [b"MSF1".as_slice(), &[1, 3, 0, 0, 0x10, 1]].concat();
        assert_eq!(decode_record(&oversized), Err(ProtocolError::UnknownTag(3)));

        let truncated = [b"MSF1".as_slice(), &[1, 3, 0, 0, 0, 1]].concat();
        assert_eq!(decode_record(&truncated), Err(ProtocolError::UnknownTag(3)));

        let trailing = [b"MSF1".as_slice(), &[1, 3, 0, 0, 0, 0], &[42]].concat();
        assert_eq!(decode_record(&trailing), Err(ProtocolError::UnknownTag(3)));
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
    fn scenario_report_decoding_rejects_a_nonzero_marker_length() {
        let encoded = [b"MSF1".as_slice(), &[1, 2, 0, 0, 0, 4], &[1, 1, 0, 1]].concat();

        assert_eq!(
            decode_record(&encoded),
            Err(ProtocolError::UnsupportedScenarioReport)
        );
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
        unknown_tag[5] = 3;
        assert_eq!(
            decode_record(&unknown_tag),
            Err(ProtocolError::UnknownTag(3))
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

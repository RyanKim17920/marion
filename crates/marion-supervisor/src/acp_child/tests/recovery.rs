use super::*;

use marion_core::harness::Harness;
use marion_harness::{CallOutcome, HarnessAdapter, adapter_for_type};

const SESSION: &str = "ses_fake";
const DYNAMIC_SESSION_NEW_ID: u64 = 8;
const DYNAMIC_PRIMARY_PROMPT_ID: u64 = 9;
const DYNAMIC_RECOVERY_PROMPT_ID: u64 = 10;
const DYNAMIC_STEER_PROMPT_ID: u64 = 10;
const DYNAMIC_STEER_RECOVERY_PROMPT_ID: u64 = 11;

fn opencode_adapter() -> Box<dyn HarnessAdapter + Send + Sync> {
    adapter_for_type(Harness::Acp, Some("opencode"))
        .expect("the shipped ACP OpenCode adapter binds")
}

fn prompt_ids_after_primary(session_new_id: u64, primary_prompt_id: u64) -> PromptIds {
    let mut ids =
        PromptIds::after_setup(session_new_id).expect("the shipped setup ids leave prompt space");
    assert_eq!(ids.reserve(), Some(primary_prompt_id));
    ids
}

fn live_driver(dir: &std::path::Path, script: &str) -> (Driver, Arc<Mutex<Vec<Value>>>) {
    let inv = agent(dir, script);
    let wire = Arc::new(Mutex::new(Vec::<Value>::new()));
    let wire_log = Arc::clone(&wire);
    let driver = Driver::spawn_with_io(
        &inv,
        &[],
        move |_, stdin| {
            StdinWriter::start_with_serialization_hook(stdin, move |frame| {
                wire_log.lock().expect("wire log").push(frame.clone());
            })
        },
        start_stdout_reader,
        Drain::try_start,
    )
    .expect("the real private driver starts");
    (driver, wire)
}

fn agent_message(session: &str, text: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": session, "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": text}
        }}
    })
    .to_string()
}

fn wait_for_exact_frame(driver: &Driver, expected: &Value) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if driver
            .frames
            .lock()
            .expect("frame sink")
            .iter()
            .any(|frame| serde_json::from_str::<Value>(frame).is_ok_and(|frame| frame == *expected))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for exact response frame {expected}"
        );
        std::thread::yield_now();
    }
}

fn decline_matches(
    driver: &Driver,
    before_fence: &[String],
    after_fence: &[String],
    stop_reason: &str,
) -> bool {
    let response = json!({
        "jsonrpc": "2.0",
        "id": RECOVERY_PROMPT_ID,
        "result": {"stopReason": stop_reason}
    })
    .to_string();
    decline_matches_response(driver, before_fence, after_fence, &response)
}

fn decline_matches_response(
    driver: &Driver,
    before_fence: &[String],
    after_fence: &[String],
    response: &str,
) -> bool {
    let frame_fence = {
        let mut frames = driver.frames.lock().expect("frame sink");
        frames.clear();
        frames.extend_from_slice(before_fence);
        let frame_fence = frames.len();
        frames.extend_from_slice(after_fence);
        frames.push(response.to_string());
        frame_fence
    };
    driver.recovery_message_declined(frame_fence, SESSION, response)
}

fn report_attempt(status: &str) -> Vec<Value> {
    let report_tool = opencode_adapter().marion_tool_name("report");
    vec![
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": SESSION, "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "captured-report",
                "title": report_tool,
                "status": "pending",
                "rawInput": {}
            }}
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": SESSION, "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "captured-report",
                "title": "",
                "status": status,
                "content": [{"type": "content", "content": {
                    "type": "text", "text": "report was refused"
                }}]
            }}
        }),
    ]
}

fn prompt_ids(wire: &Mutex<Vec<Value>>) -> Vec<u64> {
    wire.lock()
        .expect("wire log")
        .iter()
        .filter(|frame| frame.get("method").and_then(Value::as_str) == Some("session/prompt"))
        .filter_map(|frame| frame.get("id").and_then(Value::as_u64))
        .collect()
}

fn no_report(_: &str) -> bool {
    true
}

fn no_observed_report(transcript: &str) -> bool {
    !opencode_adapter()
        .marion_calls(transcript)
        .iter()
        .any(|call| call.verb == "report")
}

fn pending_follow_up(
    driver: &mut Driver,
    deadline: Instant,
) -> std::thread::JoinHandle<Result<AcpSteerAck, AcpSteerError>> {
    let mut steer = None;
    driver.publish_steer(|handle| steer = Some(handle));
    let steer = steer.expect("one follow-up handle is published");
    let probe = steer.probe();
    let requester = std::thread::spawn(move || steer.request("focus the result".into()));
    assert!(
        probe.wait_until_pending(deadline),
        "the follow-up request did not queue"
    );
    requester
}

fn admitted_follow_up_defers_recovery(first_response_id: u64) {
    let dir = scratch("acp-steer-recovery-join");
    let (mut driver, wire) = live_driver(&dir, "sleep 15");
    let pid = driver.pid;
    driver.activate_session(SESSION);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut prompt_ids_after_primary =
        prompt_ids_after_primary(DYNAMIC_SESSION_NEW_ID, DYNAMIC_PRIMARY_PROMPT_ID);
    driver
        .send_request(
            acp::prompt_request(DYNAMIC_PRIMARY_PROMPT_ID, SESSION, "do the task"),
            "session/prompt",
            deadline,
        )
        .expect("the primary prompt crosses the bounded writer");

    let requester = pending_follow_up(&mut driver, deadline);

    let frames = Arc::clone(&driver.frames);
    let (result, finished) = sync_channel(1);
    let runner = std::thread::spawn(move || {
        let outcome = driver.settle_prompt_turn(
            SESSION,
            DYNAMIC_PRIMARY_PROMPT_ID,
            &mut prompt_ids_after_primary,
            deadline,
            Some(AcpRecovery::new("report now", &no_report)),
        );
        result.send((driver, outcome)).unwrap();
    });

    let mut early = None;
    super::cancel::wait_for("the admitted ID10 follow-up write", || {
        if prompt_ids(&wire).contains(&DYNAMIC_STEER_PROMPT_ID) {
            return true;
        }
        if let Ok(done) = finished.try_recv() {
            early = Some(done);
            return true;
        }
        false
    });
    if let Some((mut driver, outcome)) = early {
        let _ = driver.finish(false);
        runner.join().unwrap();
        panic!("the combined turn ended before ID10 was admitted: {outcome:?}");
    }
    assert_eq!(requester.join().unwrap(), Ok(AcpSteerAck::Sent));

    let second_response_id = if first_response_id == DYNAMIC_PRIMARY_PROMPT_ID {
        DYNAMIC_STEER_PROMPT_ID
    } else {
        DYNAMIC_PRIMARY_PROMPT_ID
    };
    frames.lock().expect("frame sink").extend([
        json!({
            "jsonrpc": "2.0",
            "id": first_response_id,
            "result": {"stopReason": "end_turn"}
        })
        .to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": 91,
            "method": "session/request_permission",
            "params": {
                "sessionId": SESSION,
                "toolCall": {"toolCallId": "join-proof", "title": "marion_report"},
                "options": [{"optionId": "no", "kind": "reject_once"}]
            }
        })
        .to_string(),
    ]);
    super::cancel::wait_for("the first response was consumed", || {
        wire.lock().expect("wire log").iter().any(|frame| {
            frame.get("id").and_then(Value::as_u64) == Some(91) && frame.get("result").is_some()
        })
    });
    assert_eq!(
        prompt_ids(&wire),
        [DYNAMIC_PRIMARY_PROMPT_ID, DYNAMIC_STEER_PROMPT_ID],
        "recovery ran while one admitted response was still pending"
    );

    frames.lock().expect("frame sink").push(
        json!({
            "jsonrpc": "2.0",
            "id": second_response_id,
            "result": {"stopReason": "end_turn"}
        })
        .to_string(),
    );
    super::cancel::wait_for("the one post-turn recovery prompt", || {
        prompt_ids(&wire).contains(&DYNAMIC_STEER_RECOVERY_PROMPT_ID)
    });
    frames.lock().expect("frame sink").push(
        json!({
            "jsonrpc": "2.0",
            "id": DYNAMIC_STEER_RECOVERY_PROMPT_ID,
            "result": {"stopReason": "end_turn"}
        })
        .to_string(),
    );

    let (mut driver, outcome) = finished
        .recv_timeout(Duration::from_secs(3))
        .expect("the joined turn and recovery settle");
    runner.join().unwrap();
    assert_eq!(outcome.unwrap(), AcpTurnOutcome::Answered);
    assert_eq!(
        prompt_ids(&wire),
        [
            DYNAMIC_PRIMARY_PROMPT_ID,
            DYNAMIC_STEER_PROMPT_ID,
            DYNAMIC_STEER_RECOVERY_PROMPT_ID,
        ],
        "the joined turn must emit one recovery and never ID12"
    );
    let (end, _) = driver.finish(false);
    assert!(!end.exit.timed_out);
    assert_eq!(unsafe { kill(pid, 0) }, -1, "the joined fake is reaped");
}

#[test]
fn an_admitted_follow_up_defers_one_recovery_until_both_responses_end() {
    for first_response_id in [DYNAMIC_PRIMARY_PROMPT_ID, DYNAMIC_STEER_PROMPT_ID] {
        admitted_follow_up_defers_recovery(first_response_id);
    }
}

#[test]
fn a_primary_response_beats_queued_steer_without_burning_the_recovery_id() {
    let dir = scratch("acp-steer-primary-wins-before-admission");
    let (mut driver, wire) = live_driver(&dir, "sleep 15");
    let pid = driver.pid;
    driver.activate_session(SESSION);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ids = prompt_ids_after_primary(PROMPT_ID - 1, PROMPT_ID);
    driver
        .send_request(
            acp::prompt_request(PROMPT_ID, SESSION, "do the task"),
            "session/prompt",
            deadline,
        )
        .unwrap();
    let requester = pending_follow_up(&mut driver, deadline);
    let frames = Arc::clone(&driver.frames);
    frames.lock().expect("frame sink").push(
        json!({"jsonrpc":"2.0","id":PROMPT_ID,"result":{"stopReason":"end_turn"}}).to_string(),
    );
    let runner = std::thread::spawn(move || {
        let outcome = driver.settle_prompt_turn(
            SESSION,
            PROMPT_ID,
            &mut ids,
            deadline,
            Some(AcpRecovery::new("report now", &no_report)),
        );
        (driver, ids, outcome)
    });

    super::cancel::wait_for("recovery reuses the unallocated ID3", || {
        prompt_ids(&wire).contains(&RECOVERY_PROMPT_ID)
    });
    frames.lock().expect("frame sink").push(
        json!({"jsonrpc":"2.0","id":RECOVERY_PROMPT_ID,"result":{"stopReason":"end_turn"}})
            .to_string(),
    );
    let (mut driver, mut ids, outcome) = runner.join().unwrap();

    assert_eq!(requester.join().unwrap(), Err(AcpSteerError::Stale));
    assert_eq!(outcome.unwrap(), AcpTurnOutcome::Answered);
    assert_eq!(prompt_ids(&wire), [PROMPT_ID, RECOVERY_PROMPT_ID]);
    assert_eq!(ids.reserve(), Some(RECOVERY_PROMPT_ID + 1));
    let (end, _) = driver.finish(false);
    assert!(!end.exit.timed_out);
    assert_eq!(
        unsafe { kill(pid, 0) },
        -1,
        "the primary-winner fake is reaped"
    );
}

#[test]
fn a_non_end_turn_or_report_from_the_follow_up_suppresses_recovery() {
    for (name, stop_reason, report) in [
        ("non-end-turn", "cancelled", false),
        ("reported", "end_turn", true),
    ] {
        let dir = scratch(&format!("acp-steer-recovery-suppressed-{name}"));
        let (mut driver, wire) = live_driver(&dir, "sleep 15");
        let pid = driver.pid;
        driver.activate_session(SESSION);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut ids = prompt_ids_after_primary(DYNAMIC_SESSION_NEW_ID, DYNAMIC_PRIMARY_PROMPT_ID);
        driver
            .send_request(
                acp::prompt_request(DYNAMIC_PRIMARY_PROMPT_ID, SESSION, "do the task"),
                "session/prompt",
                deadline,
            )
            .unwrap();
        let requester = pending_follow_up(&mut driver, deadline);
        let frames = Arc::clone(&driver.frames);
        let runner = std::thread::spawn(move || {
            let outcome = driver.settle_prompt_turn(
                SESSION,
                DYNAMIC_PRIMARY_PROMPT_ID,
                &mut ids,
                deadline,
                Some(AcpRecovery::new("report now", &no_observed_report)),
            );
            (driver, outcome)
        });

        super::cancel::wait_for("the admitted ID10 follow-up write", || {
            prompt_ids(&wire).contains(&DYNAMIC_STEER_PROMPT_ID)
        });
        assert_eq!(requester.join().unwrap(), Ok(AcpSteerAck::Sent));
        let mut captured = vec![json!({
            "jsonrpc": "2.0",
            "id": DYNAMIC_PRIMARY_PROMPT_ID,
            "result": {"stopReason": "end_turn"}
        })];
        if report {
            captured.extend(report_attempt("completed"));
        }
        captured.push(json!({
            "jsonrpc": "2.0",
            "id": DYNAMIC_STEER_PROMPT_ID,
            "result": {"stopReason": stop_reason}
        }));
        frames
            .lock()
            .expect("frame sink")
            .extend(captured.into_iter().map(|frame| frame.to_string()));

        let (mut driver, outcome) = runner.join().unwrap();
        assert_eq!(outcome.unwrap(), AcpTurnOutcome::Answered, "case={name}");
        assert_eq!(
            prompt_ids(&wire),
            [DYNAMIC_PRIMARY_PROMPT_ID, DYNAMIC_STEER_PROMPT_ID],
            "case={name}: an ineligible joined turn emitted recovery"
        );
        let (end, _) = driver.finish(false);
        assert!(!end.exit.timed_out);
        assert_eq!(unsafe { kill(pid, 0) }, -1, "case={name}: child reaped");
    }
}

#[derive(Clone, Copy)]
enum CombinedGraceTrigger {
    Cancel,
    Deadline,
}

fn combined_recovery_grace_retires_every_id(trigger: CombinedGraceTrigger) {
    let dir = scratch("acp-steer-recovery-terminal-grace");
    let (mut driver, wire) = live_driver(&dir, "sleep 15");
    let pid = driver.pid;
    driver.activate_session(SESSION);
    let deadline = Instant::now()
        + if matches!(trigger, CombinedGraceTrigger::Cancel) {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(500)
        };
    let mut ids = prompt_ids_after_primary(DYNAMIC_SESSION_NEW_ID, DYNAMIC_PRIMARY_PROMPT_ID);
    driver
        .send_request(
            acp::prompt_request(DYNAMIC_PRIMARY_PROMPT_ID, SESSION, "do the task"),
            "session/prompt",
            deadline,
        )
        .unwrap();
    let publishes = Cell::new(0);
    let mut cancel = None;
    driver.publish_cancel(|handle| {
        publishes.set(publishes.get() + 1);
        cancel = Some(handle);
    });
    let requester = pending_follow_up(&mut driver, deadline);
    let frames = Arc::clone(&driver.frames);
    let runner = std::thread::spawn(move || {
        let outcome = driver.settle_prompt_turn(
            SESSION,
            DYNAMIC_PRIMARY_PROMPT_ID,
            &mut ids,
            deadline,
            Some(AcpRecovery::new("report now", &no_report)),
        );
        (driver, outcome)
    });

    super::cancel::wait_for("the admitted ID10 follow-up write", || {
        prompt_ids(&wire).contains(&DYNAMIC_STEER_PROMPT_ID)
    });
    assert_eq!(requester.join().unwrap(), Ok(AcpSteerAck::Sent));
    frames.lock().expect("frame sink").extend(
        [DYNAMIC_PRIMARY_PROMPT_ID, DYNAMIC_STEER_PROMPT_ID].map(|id| {
            json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn"}}).to_string()
        }),
    );
    super::cancel::wait_for("the joined turn's recovery ID11", || {
        prompt_ids(&wire).contains(&DYNAMIC_STEER_RECOVERY_PROMPT_ID)
    });
    assert!(
        Instant::now() < deadline,
        "the joined recovery must start within the primary absolute deadline"
    );

    let cancel = cancel.expect("the primary published one cancel handle");
    let cancel_requester = std::thread::spawn(move || {
        if matches!(trigger, CombinedGraceTrigger::Deadline) {
            while Instant::now() < deadline {
                std::thread::yield_now();
            }
        }
        let requested_at = Instant::now();
        (requested_at, cancel.request())
    });
    super::cancel::wait_for("the one terminal session/cancel", || {
        wire.lock()
            .expect("wire log")
            .iter()
            .any(|frame| frame.get("method").and_then(Value::as_str) == Some("session/cancel"))
    });
    frames.lock().expect("frame sink").push(
        json!({
            "jsonrpc": "2.0",
            "id": DYNAMIC_STEER_RECOVERY_PROMPT_ID,
            "result": {"stopReason": "cancelled"}
        })
        .to_string(),
    );

    let (mut driver, outcome) = runner.join().unwrap();
    let expected = if matches!(trigger, CombinedGraceTrigger::Cancel) {
        AcpTurnOutcome::Cancelled
    } else {
        AcpTurnOutcome::TimedOut
    };
    assert_eq!(outcome.unwrap(), expected);
    let (requested_at, request) = cancel_requester.join().unwrap();
    assert_eq!(publishes.get(), 1, "recovery must not publish a new handle");
    if matches!(trigger, CombinedGraceTrigger::Deadline) {
        assert!(
            requested_at >= deadline,
            "cancel was requested before the primary deadline"
        );
        assert_eq!(request, Err(AcpCancelError::Stale));
    } else {
        assert_eq!(request, Ok(AcpCancelAck::Sent));
    }
    assert!(
        [
            DYNAMIC_PRIMARY_PROMPT_ID,
            DYNAMIC_STEER_PROMPT_ID,
            DYNAMIC_STEER_RECOVERY_PROMPT_ID,
        ]
        .into_iter()
        .all(|id| driver.responses.is_retired(id)),
        "one fixed terminal grace must retire every registered prompt id"
    );
    let (end, _) = driver.finish(expected == AcpTurnOutcome::TimedOut);
    assert_eq!(
        wire.lock().expect("wire log").as_slice(),
        [
            acp::prompt_request(DYNAMIC_PRIMARY_PROMPT_ID, SESSION, "do the task"),
            acp::prompt_request(DYNAMIC_STEER_PROMPT_ID, SESSION, "focus the result"),
            acp::prompt_request(DYNAMIC_STEER_RECOVERY_PROMPT_ID, SESSION, "report now"),
            acp::cancel_notification(SESSION),
        ]
    );
    assert_eq!(end.exit.timed_out, expected == AcpTurnOutcome::TimedOut);
    assert_eq!(unsafe { kill(pid, 0) }, -1, "the terminal fake is reaped");
}

#[test]
fn combined_recovery_terminal_grace_retires_every_registered_id() {
    for trigger in [CombinedGraceTrigger::Cancel, CombinedGraceTrigger::Deadline] {
        combined_recovery_grace_retires_every_id(trigger);
    }
}

fn recovery_prompt_ids(stop_reason: &str, after_primary: Vec<Value>) -> Vec<Option<u64>> {
    let dir = scratch("acp-recovery-policy");
    let (mut driver, wire) = live_driver(
        &dir,
        r#"IFS= read -r primary || exit 0
IFS= read -r recovery || exit 0
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
sleep 15"#,
    );
    let pid = driver.pid;
    driver.activate_session(SESSION);
    let deadline = Instant::now() + Duration::from_secs(5);
    driver
        .send_request(
            acp::prompt_request(PROMPT_ID, SESSION, "do the task"),
            "session/prompt",
            deadline,
        )
        .expect("the primary prompt crosses the real bounded writer");

    let mut captured = vec![json!({
        "jsonrpc": "2.0",
        "id": PROMPT_ID,
        "result": {"stopReason": stop_reason}
    })];
    captured.extend(after_primary);
    driver
        .frames
        .lock()
        .expect("frame sink")
        .extend(captured.into_iter().map(|frame| frame.to_string()));
    assert_eq!(
        unsafe { kill(pid, 0) },
        0,
        "the fake child is live before recovery classification"
    );
    let primary = match driver
        .settle_with_response_cancel(PROMPT_ID, deadline, ResponseCancel::Keep)
        .expect("the exact primary response settles")
    {
        SettleEvent::Response(primary) => primary,
        _ => panic!("the atomic batch must settle as the exact primary response"),
    };
    let adapter = opencode_adapter();
    let no_report = |transcript: &str| {
        !adapter
            .marion_calls(transcript)
            .iter()
            .any(|call| call.verb == "report")
    };
    assert!(
        Instant::now() < deadline,
        "the recovery policy starts before the original deadline"
    );
    let mut prompt_ids =
        prompt_ids_after_primary(marion_harness::adapter::SESSION_NEW_ID, PROMPT_ID);
    let recovery = driver.settle_recovery_after_turn(
        &primary,
        None,
        &mut prompt_ids,
        SESSION,
        deadline,
        AcpRecovery::new("report now", &no_report),
    );

    let (end, _) = driver.finish(false);
    assert!(!end.exit.timed_out);
    assert_eq!(
        unsafe { kill(pid, 0) },
        -1,
        "the real private driver reaps the fake child"
    );
    recovery.expect("the production-owned recovery decision settles");
    wire.lock()
        .expect("wire log")
        .iter()
        .filter(|frame| frame.get("method").and_then(Value::as_str) == Some("session/prompt"))
        .map(|frame| frame.get("id").and_then(Value::as_u64))
        .collect::<Vec<_>>()
}

#[test]
fn a_registered_request_returns_its_exact_transcript_fence() {
    let dir = scratch("acp-request-registration-fence");
    let (mut driver, _) = live_driver(&dir, "IFS= read -r request || exit 0\ncat >/dev/null");
    let pid = driver.pid;
    driver
        .frames
        .lock()
        .expect("frame sink")
        .push(agent_message(SESSION, REPORT_DECLINED_SENTINEL));
    let deadline = Instant::now() + Duration::from_secs(5);
    let frame_fence = driver
        .send_request(
            acp::prompt_request(PROMPT_ID, SESSION, "report now"),
            "session/prompt",
            deadline,
        )
        .expect("the registered request is flushed");
    let response = json!({
        "jsonrpc": "2.0",
        "id": PROMPT_ID,
        "result": {"stopReason": "end_turn"}
    })
    .to_string();
    driver.frames.lock().expect("frame sink").extend([
        agent_message(SESSION, REPORT_DECLINED_SENTINEL),
        response.clone(),
    ]);

    assert_eq!(
        frame_fence, 1,
        "the fence is sampled before the request flush"
    );
    assert!(
        driver.recovery_message_declined(frame_fence, SESSION, &response),
        "the returned fence did not exclude the pre-request transcript"
    );

    let (end, _) = driver.finish(false);
    assert!(!end.exit.timed_out);
    assert_eq!(unsafe { kill(pid, 0) }, -1, "the fence fixture is reaped");
}

#[test]
fn a_response_before_registration_cannot_satisfy_the_later_recovery_prompt() {
    let dir = scratch("acp-recovery-response-registration-fence");
    let (mut driver, wire) = live_driver(
        &dir,
        r#"IFS= read -r primary || exit 0
IFS= read -r recovery || exit 0
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","source":"after-registration"}}'
sleep 15"#,
    );
    let pid = driver.pid;
    driver.activate_session(SESSION);
    let deadline = Instant::now() + Duration::from_secs(5);
    driver
        .send_request(
            acp::prompt_request(PROMPT_ID, SESSION, "do the task"),
            "session/prompt",
            deadline,
        )
        .expect("the primary prompt crosses the real bounded writer");
    driver.frames.lock().expect("frame sink").extend([
        json!({
            "jsonrpc": "2.0",
            "id": RECOVERY_PROMPT_ID,
            "result": {"stopReason": "end_turn", "source": "before-registration"}
        })
        .to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": PROMPT_ID,
            "result": {"stopReason": "end_turn"}
        })
        .to_string(),
    ]);

    let primary = match driver
        .settle_with_response_cancel(PROMPT_ID, deadline, ResponseCancel::Keep)
        .expect("the registered primary response settles")
    {
        SettleEvent::Response(primary) => primary,
        _ => panic!("the primary response was misclassified"),
    };
    let no_report = |_: &str| true;
    let mut prompt_ids =
        prompt_ids_after_primary(marion_harness::adapter::SESSION_NEW_ID, PROMPT_ID);
    let (settled, recovery_id, report_declined) = driver
        .settle_recovery_after_turn(
            &primary,
            None,
            &mut prompt_ids,
            SESSION,
            deadline,
            AcpRecovery::new("report now", &no_report),
        )
        .expect("the later registered recovery prompt settles");
    let response = match settled {
        SettleEvent::Response(response) => response,
        _ => panic!("the recovery response was misclassified"),
    };
    let response: Value = serde_json::from_str(&response).expect("the response is JSON");
    let (end, _) = driver.finish(false);

    assert_eq!(recovery_id, Some(RECOVERY_PROMPT_ID));
    assert!(!report_declined);
    assert_eq!(
        response.pointer("/result/source").and_then(Value::as_str),
        Some("after-registration"),
        "a response captured before ID3 was registered satisfied the later request"
    );
    assert_eq!(
        wire.lock()
            .expect("wire log")
            .iter()
            .filter_map(|frame| frame.get("id").and_then(Value::as_u64))
            .collect::<Vec<_>>(),
        [PROMPT_ID, RECOVERY_PROMPT_ID]
    );
    assert!(!end.exit.timed_out);
    assert_eq!(unsafe { kill(pid, 0) }, -1, "the fake child is reaped");
}

#[test]
fn prompt_ids_are_allocated_after_the_declared_setup_id() {
    let dir = scratch("acp-recovery-dynamic-prompt-ids");
    let primary_frame = dir.join("primary.json");
    let recovery_frame = dir.join("recovery.json");
    let script = format!(
        r#"IFS= read -r initialize || exit 0
printf '%s\n' '{HELLO}'
IFS= read -r session_new || exit 0
printf '%s\n' '{{"jsonrpc":"2.0","id":8,"result":{{"sessionId":"{SESSION}"}}}}'
IFS= read -r primary || exit 0
printf '%s\n' "$primary" > '{primary_frame}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":9,"result":{{"stopReason":"end_turn"}}}}'
IFS= read -r recovery || exit 0
printf '%s\n' "$recovery" > '{recovery_frame}'
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":10,"result":{{"stopReason":"end_turn"}}}}'
sleep 15"#,
        primary_frame = primary_frame.display(),
        recovery_frame = recovery_frame.display(),
    );
    let inv = agent(&dir, &script);
    let on_started = |_| {};
    let mut driven = spec(&inv, Duration::from_secs(5), &on_started);
    driven.session_declaration = Some(acp::session_new_request(8, &dir, &[]));
    let no_report = |_: &str| true;
    let (_, outcome) = run_acp_child_controlled_observed(
        driven,
        |_| Ok(()),
        Some(AcpRecovery::new("report now", &no_report)),
        None,
        |_| {},
        None::<fn(AcpSteer)>,
        || {},
    )
    .expect("the dynamic primary and recovery requests settle");

    let request_id = |path: &std::path::Path| {
        serde_json::from_slice::<Value>(&std::fs::read(path).expect("captured request"))
            .expect("captured request JSON")
            .get("id")
            .and_then(Value::as_u64)
            .expect("numeric request id")
    };
    assert_eq!(outcome, AcpTurnOutcome::Answered);
    assert_eq!(
        [request_id(&primary_frame), request_id(&recovery_frame)],
        [9, 10],
        "prompt ids must be reserved monotonically after session/new id 8"
    );
}

#[test]
fn only_the_exact_fenced_same_session_recovery_message_is_an_explicit_decline() {
    let dir = scratch("acp-recovery-decline-matcher");
    let (mut driver, _) = live_driver(&dir, "sleep 15");
    let pid = driver.pid;
    let exact = REPORT_DECLINED_SENTINEL;
    let split = [
        agent_message(SESSION, "MARION_REPORT_"),
        agent_message(SESSION, "DECLINED"),
    ];
    #[rustfmt::skip]
    let cases = [
        ("split exact",   vec![],                              split.to_vec(),                                             "end_turn", true),
        ("leading",       vec![],                              vec![agent_message(SESSION, " MARION_REPORT_DECLINED")],    "end_turn", false),
        ("trailing",      vec![],                              vec![agent_message(SESSION, "MARION_REPORT_DECLINED ")],    "end_turn", false),
        ("extra",         vec![],                              vec![agent_message(SESSION, exact), agent_message(SESSION, "x")], "end_turn", false),
        ("non-ascii",     vec![],                              vec![agent_message(SESSION, "MARION_REPORT_DECLINÉ")],      "end_turn", false),
        ("wrong-session", vec![],                              vec![agent_message("ses_other", exact)],                   "end_turn", false),
        ("pre-fence",     vec![agent_message(SESSION, exact)], vec![],                                                     "end_turn", false),
        ("non-end-turn",  vec![],                              split.to_vec(),                                             "cancelled", false),
        ("malformed-frame", vec![],                            vec![agent_message(SESSION, exact), "{".into()],             "end_turn", false),
    ];
    for (name, before, after, stop_reason, expected) in cases {
        assert_eq!(
            decline_matches(&driver, &before, &after, stop_reason),
            expected,
            "case={name}"
        );
    }
    let error_response = json!({
        "jsonrpc": "2.0",
        "id": RECOVERY_PROMPT_ID,
        "error": {"code": -32000, "message": "recovery refused"}
    })
    .to_string();
    assert!(
        !decline_matches_response(&driver, &[], &split, &error_response),
        "case=correlated ID3 error response"
    );

    let (end, _) = driver.finish(false);
    assert!(!end.exit.timed_out);
    assert_eq!(unsafe { kill(pid, 0) }, -1, "the matcher fixture is reaped");
}

#[test]
fn a_report_attempt_after_the_recovery_response_vetoes_explicit_decline() {
    let dir = scratch("acp-recovery-decline-report-veto");
    let adapter = opencode_adapter();
    let report_tool = adapter.marion_tool_name("report");
    let script = format!(
        r#"trap '' INT
read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read primary
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
read recovery
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"{SESSION}","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"{REPORT_DECLINED_SENTINEL}"}}}}}}}}'
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
if IFS= read -r unexpected; then exit 97; fi
printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"{SESSION}","update":{{"sessionUpdate":"tool_call","toolCallId":"late-report","title":"{report_tool}","status":"pending","rawInput":{{}}}}}}}}'"#
    );
    let inv = agent(&dir, &script);
    let pid = Cell::new(0);
    let on_started = |started| pid.set(started);
    let no_report = |transcript: &str| {
        !adapter
            .marion_calls(transcript)
            .iter()
            .any(|call| call.verb == "report")
    };
    let running = Cell::new(0);
    let (run, outcome) = run_acp_child_controlled_observed(
        spec(&inv, Duration::from_secs(5), &on_started),
        |_| Ok(()),
        Some(AcpRecovery::new("report now", &no_report)),
        None,
        |_| {},
        None::<fn(AcpSteer)>,
        || running.set(running.get() + 1),
    )
    .expect("the controlled recovery turn completes");

    assert_eq!(outcome, AcpTurnOutcome::Answered);
    assert_eq!(
        running.get(),
        1,
        "same-session recovery must not publish a second Running transition"
    );
    assert!(!run.capture_truncated, "{}", run.stdout);
    let sentinel_at = run
        .stdout
        .find(REPORT_DECLINED_SENTINEL)
        .expect("sentinel frame");
    let response_at = run.stdout.find(r#""id":3,"result"#).expect("ID3 response");
    let report_at = run
        .stdout
        .find("late-report")
        .expect("post-ID3 report frame");
    assert!(
        sentinel_at < response_at && response_at < report_at,
        "{}",
        run.stdout
    );
    let calls = adapter.marion_calls(&run.stdout);
    assert_eq!(calls.len(), 1, "{}", run.stdout);
    assert_eq!(calls[0].verb, "report");
    assert_eq!(calls[0].outcome, CallOutcome::Unknown);
    assert_eq!(
        unsafe { kill(pid.get(), 0) },
        -1,
        "the controlled child is reaped"
    );
}

#[test]
fn a_report_attempt_already_captured_after_end_turn_suppresses_recovery_prompt() {
    let report = report_attempt("failed");
    let transcript = report
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let calls = opencode_adapter().marion_calls(&transcript);
    assert_eq!(calls.len(), 1, "the adapter recognizes the report attempt");
    assert_eq!(calls[0].verb, "report");
    assert_eq!(
        calls[0].outcome,
        CallOutcome::Refused("report was refused".into())
    );
    assert_eq!(
        recovery_prompt_ids("end_turn", report),
        [Some(PROMPT_ID)],
        "a report attempt already in the captured sink suppresses ID3"
    );
}

#[test]
fn only_exact_end_turn_without_a_report_attempt_emits_recovery_prompt() {
    for (stop_reason, expected) in [
        ("end_turn", vec![Some(PROMPT_ID), Some(RECOVERY_PROMPT_ID)]),
        ("cancelled", vec![Some(PROMPT_ID)]),
        ("refusal", vec![Some(PROMPT_ID)]),
        ("max_tokens", vec![Some(PROMPT_ID)]),
    ] {
        assert_eq!(
            recovery_prompt_ids(stop_reason, vec![]),
            expected,
            "stopReason={stop_reason:?}"
        );
    }
}

#[test]
fn a_recovery_wait_keeps_the_primary_absolute_deadline() {
    let dir = scratch("acp-recovery-primary-deadline");
    let (mut driver, wire) = live_driver(
        &dir,
        r#"IFS= read -r primary || exit 0
IFS= read -r recovery || exit 0
IFS= read -r cancel || exit 0
printf '%s\n' '{"jsonrpc":"2.0","id":10,"result":{"stopReason":"cancelled"}}'
sleep 15"#,
    );
    let pid = driver.pid;
    driver.activate_session(SESSION);
    let deadline = Instant::now() + Duration::from_secs(1);
    driver
        .send_request(
            acp::prompt_request(DYNAMIC_PRIMARY_PROMPT_ID, SESSION, "do the task"),
            "session/prompt",
            deadline,
        )
        .expect("the primary prompt crosses the real bounded writer");
    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    driver.frames.lock().expect("frame sink").push(
        json!({
            "jsonrpc": "2.0",
            "id": DYNAMIC_PRIMARY_PROMPT_ID,
            "result": {"stopReason": "end_turn"}
        })
        .to_string(),
    );
    let cancel = cancel.expect("the primary publishes one cancel handle");
    let requester = std::thread::spawn(move || {
        while Instant::now() < deadline {
            std::thread::yield_now();
        }
        let requested_at = Instant::now();
        (requested_at, cancel.request())
    });
    let no_report = |_: &str| true;
    let outcome = driver
        .settle_prompt_turn(
            SESSION,
            DYNAMIC_PRIMARY_PROMPT_ID,
            &mut prompt_ids_after_primary(DYNAMIC_SESSION_NEW_ID, DYNAMIC_PRIMARY_PROMPT_ID),
            deadline,
            Some(AcpRecovery::new("report now", &no_report)),
        )
        .expect("the recovery wait settles at the primary deadline");
    let (requested_at, request) = requester.join().expect("the requester does not panic");

    assert!(
        requested_at >= deadline,
        "cancel was requested before the original deadline"
    );
    assert_eq!(
        (outcome, request),
        (AcpTurnOutcome::TimedOut, Err(AcpCancelError::Stale))
    );
    wait_for_exact_frame(
        &driver,
        &json!({
            "jsonrpc": "2.0",
            "id": DYNAMIC_RECOVERY_PROMPT_ID,
            "result": {"stopReason": "cancelled"}
        }),
    );
    driver.capture();
    assert_eq!(
        driver.responses.take(DYNAMIC_RECOVERY_PROMPT_ID),
        None,
        "terminal grace did not consume the dynamic recovery response"
    );
    let (end, _) = driver.finish(outcome == AcpTurnOutcome::TimedOut);
    assert_eq!(
        wire.lock().expect("wire log").as_slice(),
        [
            acp::prompt_request(DYNAMIC_PRIMARY_PROMPT_ID, SESSION, "do the task"),
            acp::prompt_request(DYNAMIC_RECOVERY_PROMPT_ID, SESSION, "report now"),
            acp::cancel_notification(SESSION),
        ]
    );
    assert!(end.exit.timed_out);
    assert_eq!(unsafe { kill(pid, 0) }, -1, "the timed-out child is reaped");
}

#[test]
fn one_cancel_handle_remains_live_across_primary_and_recovery_prompts() {
    let dir = scratch("acp-recovery-cancel-continuity");
    let request_returned = dir.join("cancel-request-returned");
    let (mut driver, wire) = live_driver(
        &dir,
        r#"IFS= read -r primary || exit 0
IFS= read -r recovery || exit 0
while [ ! -f cancel-request-returned ]; do sleep 0.01; done
printf '%s\n' '{"jsonrpc":"2.0","id":10,"result":{"stopReason":"cancelled"}}'
sleep 15"#,
    );
    let pid = driver.pid;
    driver.activate_session(SESSION);
    let deadline = Instant::now() + Duration::from_secs(5);
    driver
        .send_request(
            acp::prompt_request(DYNAMIC_PRIMARY_PROMPT_ID, SESSION, "do the task"),
            "session/prompt",
            deadline,
        )
        .expect("the primary prompt crosses the real bounded writer");

    let publishes = Cell::new(0);
    let mut cancel = None;
    driver.publish_cancel(|handle| {
        publishes.set(publishes.get() + 1);
        cancel = Some(handle);
    });
    driver.frames.lock().expect("frame sink").push(
        json!({
            "jsonrpc": "2.0",
            "id": DYNAMIC_PRIMARY_PROMPT_ID,
            "result": {"stopReason": "end_turn"}
        })
        .to_string(),
    );
    let cancel = cancel.expect("one cancellation handle is published");
    let cancel_probe = cancel.probe();
    let requester = std::thread::spawn(move || {
        let result = cancel.request();
        std::fs::write(request_returned, b"returned")
            .expect("the requester releases the fake after every outcome");
        result
    });
    let queued_by = Instant::now() + Duration::from_secs(1);
    assert!(
        cancel_probe.wait_until_pending(queued_by),
        "the same handle did not queue"
    );
    let no_report = |_: &str| true;
    let outcome = driver
        .settle_prompt_turn(
            SESSION,
            DYNAMIC_PRIMARY_PROMPT_ID,
            &mut prompt_ids_after_primary(DYNAMIC_SESSION_NEW_ID, DYNAMIC_PRIMARY_PROMPT_ID),
            deadline,
            Some(AcpRecovery::new("report now", &no_report)),
        )
        .expect("the production turn policy settles through cancellation");
    let request = requester.join().expect("the requester does not panic");

    assert_eq!(publishes.get(), 1, "recovery must not publish a new handle");
    assert_eq!(outcome, AcpTurnOutcome::Cancelled);
    assert_eq!(request, Ok(AcpCancelAck::Sent));
    wait_for_exact_frame(
        &driver,
        &json!({
            "jsonrpc": "2.0",
            "id": DYNAMIC_RECOVERY_PROMPT_ID,
            "result": {"stopReason": "cancelled"}
        }),
    );
    driver.capture();
    assert_eq!(
        driver.responses.take(DYNAMIC_RECOVERY_PROMPT_ID),
        None,
        "cancellation grace did not consume the dynamic recovery response"
    );
    let (end, _) = driver.finish(false);
    assert_eq!(
        wire.lock().expect("wire log").as_slice(),
        [
            acp::prompt_request(DYNAMIC_PRIMARY_PROMPT_ID, SESSION, "do the task"),
            acp::prompt_request(DYNAMIC_RECOVERY_PROMPT_ID, SESSION, "report now"),
            acp::cancel_notification(SESSION),
        ]
    );
    assert!(!end.exit.timed_out);
    assert_eq!(
        unsafe { kill(pid, 0) },
        -1,
        "the real private driver reaps the cancelled child"
    );
}

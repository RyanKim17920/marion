use super::*;
const SESSION: &str = "ses_fake";
const STEER_PROMPT_ID: u64 = 3;

fn bound() -> Instant {
    Instant::now() + Duration::from_secs(3)
}

fn response_ids(stdout: &str) -> Vec<u64> {
    marion_harness::json_frames(stdout)
        .into_iter()
        .filter(|frame| frame.get("result").is_some())
        .filter_map(|frame| frame.get("id").and_then(Value::as_u64))
        .filter(|id| *id >= PROMPT_ID)
        .collect()
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    marion_harness::json_frames(&std::fs::read_to_string(path).unwrap())
}

fn broken_pipe(error: &AcpChildError, step: &str) -> bool {
    matches!(error, AcpChildError::Unwritable { step: actual, source } if *actual == step && source.kind() == std::io::ErrorKind::BrokenPipe)
}

fn recorded_driver(
    inv: &Invocation,
    mut hook: impl FnMut(&Value) + Send + 'static,
) -> (Driver, Arc<Mutex<Vec<Value>>>) {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&writes);
    let driver = Driver::spawn_with_io(
        inv,
        &[],
        move |_, stdin| {
            StdinWriter::start_with_serialization_hook(stdin, move |frame| {
                recorded.lock().unwrap().push(frame.clone());
                hook(frame);
            })
        },
        start_stdout_reader,
        Drain::try_start,
    )
    .unwrap();
    (driver, writes)
}

fn live_prompt(
    dir: &Path,
    session_new_id: u64,
    hook: impl FnMut(&Value) + Send + 'static,
) -> (Driver, Arc<Mutex<Vec<Value>>>, PromptIds, u64) {
    let inv = agent(dir, "sleep 15");
    let (mut driver, writes) = recorded_driver(&inv, hook);
    driver.activate_session(SESSION);
    let mut ids = PromptIds::after_setup(session_new_id).unwrap();
    let primary = ids.reserve().unwrap();
    driver
        .send_request(
            acp::prompt_request(primary, SESSION, "primary"),
            "session/prompt",
            bound(),
        )
        .unwrap();
    writes.lock().unwrap().clear();
    (driver, writes, ids, primary)
}

fn pending_steer(
    driver: &mut Driver,
    prompt: &'static str,
) -> std::thread::JoinHandle<Result<AcpSteerAck, AcpSteerError>> {
    let mut steer = None;
    driver.publish_steer(|handle| steer = Some(handle));
    let steer = steer.unwrap();
    let probe = steer.probe();
    let requester = std::thread::spawn(move || steer.request(prompt.into()));
    assert!(probe.wait_until_pending(bound()));
    requester
}

fn pending_cancel(
    driver: &mut Driver,
) -> std::thread::JoinHandle<Result<AcpCancelAck, AcpCancelError>> {
    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let cancel = cancel.unwrap();
    let probe = cancel.probe();
    let requester = std::thread::spawn(move || cancel.request());
    assert!(probe.wait_until_pending(bound()));
    requester
}

#[derive(Clone, Copy)]
enum GraceTrigger {
    Cancel,
    Deadline,
}

fn admitted_follow_up_grace_retires_both_responses(trigger: GraceTrigger) {
    let dir = scratch("acp-steer-terminal-grace");
    let (sent, cancel_written) = sync_channel(1);
    let (mut driver, _, mut ids, primary) = live_prompt(&dir, 8, move |frame| {
        if frame.get("method").and_then(Value::as_str) == Some("session/cancel") {
            sent.try_send(()).unwrap();
        }
    });
    let frames = Arc::clone(&driver.frames);
    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let steer = pending_steer(&mut driver, "follow up before terminal");
    let deadline = Instant::now()
        + if matches!(trigger, GraceTrigger::Cancel) {
            Duration::from_secs(3)
        } else {
            Duration::from_millis(400)
        };
    let runner = std::thread::spawn(move || {
        let outcome = driver
            .settle_prompt_turn(SESSION, primary, &mut ids, deadline, None)
            .unwrap();
        let retired = (
            driver.responses.is_retired(9),
            driver.responses.is_retired(10),
        );
        let (end, _) = driver.finish(outcome == AcpTurnOutcome::TimedOut);
        (outcome, retired, end)
    });

    assert_eq!(steer.join().unwrap(), Ok(AcpSteerAck::Sent));
    let cancel_result = matches!(trigger, GraceTrigger::Cancel).then(|| cancel.unwrap().request());
    cancel_written.recv_timeout(Duration::from_secs(3)).unwrap();
    frames.lock().unwrap().extend([9, 10].map(|id| {
        json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"cancelled"}}).to_string()
    }));
    let (outcome, retired, end) = runner.join().unwrap();

    assert_eq!(
        outcome,
        if matches!(trigger, GraceTrigger::Cancel) {
            AcpTurnOutcome::Cancelled
        } else {
            AcpTurnOutcome::TimedOut
        }
    );
    assert_eq!(
        cancel_result,
        matches!(trigger, GraceTrigger::Cancel).then_some(Ok(AcpCancelAck::Sent))
    );
    assert_eq!(retired, (true, true));
    assert_eq!(response_ids(&end.stdout), [9, 10]);
}

#[test]
fn admitted_follow_up_terminal_grace_retires_both_responses() {
    for trigger in [GraceTrigger::Cancel, GraceTrigger::Deadline] {
        admitted_follow_up_grace_retires_both_responses(trigger);
    }
}

#[derive(Clone, Copy)]
enum UnexecutedWinner {
    Primary,
    Cancel,
    Finish,
    Expired,
}

fn unexecuted_follow_up_loses_to(winner: UnexecutedWinner) {
    let dir = scratch("acp-unexecuted-steer");
    let (mut driver, writes, mut ids, primary) = live_prompt(&dir, 1, |_| {});
    let pid = driver.pid;
    let mut steer = Some(pending_steer(&mut driver, "must not arrive"));
    let cancel = if matches!(winner, UnexecutedWinner::Cancel) {
        Some(pending_cancel(&mut driver))
    } else {
        None
    };
    let mut finished = false;
    let mut steer_result = None;
    match winner {
        UnexecutedWinner::Primary => {
            driver.frames.lock().unwrap().push(
                json!({"jsonrpc":"2.0","id":primary,"result":{"stopReason":"end_turn"}})
                    .to_string(),
            );
            assert_eq!(
                driver
                    .settle_prompt_turn(SESSION, primary, &mut ids, bound(), None,)
                    .unwrap(),
                AcpTurnOutcome::Answered
            );
        }
        UnexecutedWinner::Cancel => {
            let mut turn = SteerTurn {
                session: SESSION,
                prompt_ids: &mut ids,
                admitted: None,
            };
            assert!(matches!(
                driver
                    .settle_live(primary, bound(), ResponseCancel::Keep, Some(&mut turn))
                    .unwrap(),
                SettleEvent::Cancelled
            ));
            assert_eq!(turn.admitted, None);
            driver.close_steer();
        }
        UnexecutedWinner::Finish => {
            let _ = driver.finish(false);
            finished = true;
        }
        UnexecutedWinner::Expired => {
            steer_result = Some(steer.take().unwrap().join().unwrap());
            assert_eq!(driver.poll_steer(SESSION, &mut ids, bound()).unwrap(), None);
        }
    }
    if !finished {
        let _ = driver.finish(false);
    }
    let steer_result = steer_result.unwrap_or_else(|| steer.take().unwrap().join().unwrap());
    assert_eq!(
        steer_result,
        if matches!(winner, UnexecutedWinner::Expired) {
            Err(AcpSteerError::AckTimeout)
        } else {
            Err(AcpSteerError::Stale)
        }
    );
    assert_eq!(ids.reserve(), Some(STEER_PROMPT_ID));
    assert_eq!(
        cancel.map(|request| request.join().unwrap()),
        matches!(winner, UnexecutedWinner::Cancel).then_some(Ok(AcpCancelAck::Sent))
    );
    let expected =
        matches!(winner, UnexecutedWinner::Cancel).then(|| acp::cancel_notification(SESSION));
    assert_eq!(writes.lock().unwrap().as_slice(), expected.as_slice());
    assert_eq!(unsafe { kill(pid, 0) }, -1);
}

#[test]
fn unexecuted_follow_ups_never_allocate_or_write() {
    for winner in [
        UnexecutedWinner::Primary,
        UnexecutedWinner::Cancel,
        UnexecutedWinner::Finish,
        UnexecutedWinner::Expired,
    ] {
        unexecuted_follow_up_loses_to(winner);
    }
}

#[test]
fn a_published_cancel_preempts_steer_before_its_command_is_enqueued() {
    let dir = scratch("acp-cancel-published-before-enqueue");
    let (mut driver, writes, mut ids, primary) = live_prompt(&dir, 1, |_| {});
    let pid = driver.pid;

    let mut steer = None;
    driver.publish_steer(|handle| steer = Some(handle));
    let steer_enqueued = Arc::new(std::sync::Barrier::new(2));
    let steer_handle = steer
        .unwrap()
        .gated_after_enqueue(Arc::clone(&steer_enqueued));
    let steer_request = std::thread::spawn(move || steer_handle.request("must not arrive".into()));
    steer_enqueued.wait();

    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let cancel_held = Arc::new(std::sync::Barrier::new(2));
    let cancel_handle = cancel
        .unwrap()
        .gated_before_enqueue(Arc::clone(&cancel_held));
    let (cancel_result_sent, cancel_result_received) = sync_channel(1);
    let cancel_request = std::thread::spawn(move || {
        let result = cancel_handle.request();
        cancel_result_sent.try_send(result).unwrap();
        result
    });
    cancel_held.wait();

    let runner = std::thread::spawn(move || {
        let mut turn = SteerTurn {
            session: SESSION,
            prompt_ids: &mut ids,
            admitted: None,
        };
        let event = driver
            .settle_live(primary, bound(), ResponseCancel::Keep, Some(&mut turn))
            .unwrap();
        let admitted = turn.admitted;
        (driver, ids, event, admitted)
    });

    let steer_result = steer_request.join().unwrap();
    let cancel_before_release = cancel_result_received.try_recv();
    let writes_before_release = writes.lock().unwrap().clone();
    cancel_held.wait();

    let cancel_result = cancel_request.join().unwrap();
    let (mut driver, mut ids, event, admitted) = runner.join().unwrap();
    let (end, _) = driver.finish(false);

    assert_eq!(steer_result, Err(AcpSteerError::Stale));
    assert_eq!(
        cancel_before_release,
        Err(std::sync::mpsc::TryRecvError::Empty),
        "publishing PENDING is not a cancellation acknowledgement"
    );
    assert!(writes_before_release.is_empty());
    assert_eq!(cancel_result, Ok(AcpCancelAck::Sent));
    assert!(matches!(event, SettleEvent::Cancelled));
    assert_eq!(admitted, None);
    assert_eq!(ids.reserve(), Some(STEER_PROMPT_ID));
    assert_eq!(
        writes.lock().unwrap().as_slice(),
        [acp::cancel_notification(SESSION)]
    );
    assert!(!end.exit.timed_out);
    assert_eq!(unsafe { kill(pid, 0) }, -1);
}

#[test]
fn a_failed_registered_steer_write_burns_its_id() {
    let dir = scratch("acp-failed-steer-write");
    let mut driver = super::cancel::closed_pipe_driver(&dir, |_| {});
    let pid = driver.pid;
    driver.activate_session(SESSION);
    let steer = pending_steer(&mut driver, "cannot arrive");
    let mut ids = PromptIds::after_setup(1).unwrap();
    assert_eq!(ids.reserve(), Some(PROMPT_ID));
    let deadline = bound();
    let error = loop {
        match driver.poll_steer(SESSION, &mut ids, deadline) {
            Err(error) => break error,
            Ok(None) => assert!(
                Instant::now() < deadline,
                "the queued follow-up never reached the driver"
            ),
            Ok(Some(id)) => panic!("closed stdin accepted follow-up ID {id}"),
        }
        std::thread::yield_now();
    };

    assert!(broken_pipe(&error, "in-flight follow-up session/prompt"));
    assert_eq!(steer.join().unwrap(), Err(AcpSteerError::Indeterminate));
    assert_eq!(ids.reserve(), Some(4));
    assert_eq!(unsafe { kill(pid, 0) }, -1);
}

#[test]
fn an_in_flight_primary_accepts_one_same_session_prompt_and_waits_for_both_responses() {
    let dir = scratch("acp-in-flight-steer");
    let wire = dir.join("prompts.jsonl");
    let steer_responded = dir.join("steer-responded");
    let release_primary = dir.join("release-primary");
    let hello = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"1.17.3"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}"#;
    let script = format!(
        r#"read init; printf '%s\n' '{hello}'
read new; printf '%s\n' '{OPENED}'
IFS= read -r primary || exit 0
printf '%s\n' "$primary" > '{wire}'
IFS= read -r steer || exit 0
printf '%s\n' "$steer" >> '{wire}'
printf '%s\n' '{{"jsonrpc":"2.0","id":{STEER_PROMPT_ID},"result":{{"stopReason":"end_turn","source":"steer"}}}}'
printf ready > '{steer_responded}'
while [ ! -f '{release_primary}' ]; do sleep 0.01; done
printf '%s\n' '{{"jsonrpc":"2.0","id":{PROMPT_ID},"result":{{"stopReason":"end_turn","source":"primary"}}}}'
sleep 15"#,
        wire = wire.display(),
        steer_responded = steer_responded.display(),
        release_primary = release_primary.display(),
    );
    let inv = agent(&dir, &script);
    let (events, recorded_events) = sync_channel(3);
    let (started, started_pid) = sync_channel(1);
    let (publish, receive) = sync_channel(1);
    let runner = std::thread::spawn(move || {
        let on_started = |pid| started.try_send(pid).unwrap();
        let cancel_events = events.clone();
        let steer_events = events.clone();
        let witness = AcpSteerWitness::new(&acp::OPENCODE, "1.17.3");
        run_acp_child_controlled_steered(
            spec(&inv, Duration::from_secs(5), &on_started),
            &witness,
            move |_| cancel_events.try_send("cancel").unwrap(),
            move |steer| {
                steer_events.try_send("steer").unwrap();
                publish.try_send(steer).unwrap();
            },
            move || events.try_send("running").unwrap(),
        )
    });

    let steer = receive.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(
        steer.request("focus on the failing test".into()),
        Ok(AcpSteerAck::Sent)
    );
    super::cancel::wait_for("the ID3 response before primary release", || {
        steer_responded.exists()
    });
    assert!(
        !runner.is_finished(),
        "the steer response completed the turn while primary ID2 was unresolved"
    );
    std::fs::write(&release_primary, b"release").expect("the test releases primary ID2");
    let (run, outcome) = runner.join().expect("the driver does not panic").unwrap();

    assert_eq!(outcome, AcpTurnOutcome::Answered);
    assert_eq!(
        std::array::from_fn(|_| recorded_events.recv().unwrap()),
        ["cancel", "steer", "running"]
    );
    assert_eq!(
        read_jsonl(&wire),
        [
            acp::prompt_request(PROMPT_ID, SESSION, "call marion's report tool"),
            acp::prompt_request(STEER_PROMPT_ID, SESSION, "focus on the failing test"),
        ]
    );
    assert_eq!(response_ids(&run.stdout), [STEER_PROMPT_ID, PROMPT_ID]);
    assert!(!run.exit.timed_out);
    assert_eq!(unsafe { kill(started_pid.recv().unwrap(), 0) }, -1);
}

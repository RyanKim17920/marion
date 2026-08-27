use super::*;

#[test]
fn prompt_ids_follow_setup_monotonically_and_never_wrap() {
    let mut ids = PromptIds::after_setup(marion_harness::adapter::SESSION_NEW_ID)
        .expect("the shipped setup ids leave prompt space");
    assert_eq!(ids.reserve(), Some(PROMPT_ID));
    assert_eq!(ids.reserve(), Some(RECOVERY_PROMPT_ID));

    let mut last =
        PromptIds::after_setup(u64::MAX - 1).expect("one request id remains after setup");
    assert_eq!(last.reserve(), Some(u64::MAX));
    assert_eq!(last.reserve(), None, "the allocator must not wrap to zero");
    assert!(
        PromptIds::after_setup(u64::MAX).is_none(),
        "setup at the numeric ceiling leaves no prompt id"
    );
}

#[test]
fn unknown_early_and_duplicate_responses_are_transcript_only_and_consumed_once() {
    let mut ledger = ResponseLedger::default();
    assert!(ledger.register(2, 1));
    let transcript = [
        (0, 2, "before-registration"),
        (1, 77, "unknown-id"),
        (2, 2, "registered-response"),
        (3, 2, "duplicate-response"),
    ];
    for (frame_index, id, frame) in transcript {
        ledger.capture(frame_index, id, frame.into());
    }

    assert_eq!(ledger.take(77), None);
    assert_eq!(ledger.take(2).as_deref(), Some("registered-response"));
    assert_eq!(
        ledger.take(2),
        None,
        "an already-consumed response cannot satisfy the request twice"
    );
    ledger.capture(transcript.len(), 2, "late-response".into());
    assert_eq!(
        ledger.take(2),
        None,
        "a late response cannot revive a consumed request"
    );
    assert!(
        !ledger.register(2, transcript.len()),
        "a consumed id remains reserved rather than admitting a delayed duplicate"
    );
}

#[test]
fn a_response_before_the_writer_ack_settles_the_registered_request() {
    let dir = scratch("acp-response-before-writer-ack");
    let inv = agent(&dir, "cat >/dev/null");
    let shared_sink = Arc::new(Mutex::new(None::<Arc<Mutex<Vec<String>>>>));
    let writer_sink = Arc::clone(&shared_sink);
    let stdout_sink = Arc::clone(&shared_sink);
    let response = json!({
        "jsonrpc": "2.0",
        "id": PROMPT_ID,
        "result": {"stopReason": "end_turn"}
    })
    .to_string();
    let hook_response = response.clone();
    let mut driver = Driver::spawn_with_io(
        &inv,
        &[],
        move |_, stdin| {
            StdinWriter::start_with_serialization_hook(stdin, move |frame| {
                if frame.get("id").and_then(Value::as_u64) == Some(PROMPT_ID) {
                    writer_sink
                        .lock()
                        .expect("shared frame sink")
                        .as_ref()
                        .expect("stdout installed its sink before the first write")
                        .lock()
                        .expect("frame sink")
                        .push(hook_response.clone());
                }
            })
        },
        move |stdout, frames, eof| {
            *stdout_sink.lock().expect("shared frame sink") = Some(Arc::clone(&frames));
            start_stdout_reader(stdout, frames, eof)
        },
        Drain::try_start,
    )
    .expect("the real private driver starts");
    let deadline = Instant::now() + Duration::from_secs(3);

    driver
        .send_request(
            acp::prompt_request(PROMPT_ID, "ses_fake", "answer now"),
            "session/prompt",
            deadline,
        )
        .expect("the request is registered before its writer acknowledgement");
    let settled = driver
        .settle(PROMPT_ID, deadline)
        .expect("the fast exact response settles");
    let (end, _) = driver.finish(false);

    assert!(matches!(settled, SettleEvent::Response(frame) if frame == response));
    assert!(!end.exit.timed_out);
    assert_eq!(
        unsafe { kill(driver.pid, 0) },
        -1,
        "the fake child is reaped"
    );
}

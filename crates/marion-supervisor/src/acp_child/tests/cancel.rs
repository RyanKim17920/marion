use super::*;

const BLOCKED_WRITER_CHILD: &str = "MARION_TEST_BLOCKED_ACP_WRITER_CHILD";
const BLOCKED_DEADLINE_CANCEL_CHILD: &str = "MARION_TEST_BLOCKED_DEADLINE_CANCEL_CHILD";
const BLOCKED_WRITER_PID_FILE: &str = "MARION_TEST_BLOCKED_ACP_WRITER_PID_FILE";
const BLOCKED_WRITER_REAP_FILE: &str = "MARION_TEST_BLOCKED_ACP_WRITER_REAP_FILE";
const BLOCKED_WRITER_STALL: &str = "MARION_TEST_BLOCKED_ACP_WRITER_STALL";
const BLOCKED_PROMPT_BUDGET: Duration = Duration::from_secs(2);
const BLOCKED_MARKER_BUDGET: Duration = Duration::from_secs(3);
const BLOCKED_EXPECTED_ACK_BUDGET: Duration = Duration::from_secs(1);
const BLOCKED_TEARDOWN_BUDGET: Duration = Duration::from_millis(250 + 2_000);
const BLOCKED_WATCHDOG_MARGIN: Duration = Duration::from_secs(1);
const BLOCKED_LONG_TURN_BUDGET: Duration = Duration::from_secs(12);
const BLOCKED_REPLY_SETUP_BUDGET: Duration = Duration::from_secs(1);
const BLOCKED_REPLY_INNER_CEILING: Duration = BLOCKED_REPLY_SETUP_BUDGET
    .saturating_add(BLOCKED_EXPECTED_ACK_BUDGET)
    .saturating_add(BLOCKED_TEARDOWN_BUDGET);
const BLOCKED_REPLY_WATCHDOG_BUDGET: Duration =
    BLOCKED_REPLY_INNER_CEILING.saturating_add(BLOCKED_WATCHDOG_MARGIN);
const REPLY_BATCH_STEP: Duration = Duration::from_millis(600);
const REPLY_BATCH_TURN_BUDGET: Duration = Duration::from_secs(3);
const REPLY_BATCH_COMPLETION_CEILING: Duration = Duration::from_millis(1_750);
const DEADLINE_CANCEL_TURN_BUDGET: Duration = Duration::from_secs(5);
const DEADLINE_CANCEL_COMPLETION_CEILING: Duration = Duration::from_secs(11);
const DEADLINE_CANCEL_WATCHDOG_BUDGET: Duration =
    DEADLINE_CANCEL_COMPLETION_CEILING.saturating_add(BLOCKED_WATCHDOG_MARGIN);
const BLOCKED_INNER_CEILING: Duration = BLOCKED_PROMPT_BUDGET
    .saturating_add(BLOCKED_MARKER_BUDGET)
    .saturating_add(BLOCKED_EXPECTED_ACK_BUDGET)
    .saturating_add(BLOCKED_TEARDOWN_BUDGET);
const BLOCKED_WATCHDOG_BUDGET: Duration =
    BLOCKED_INNER_CEILING.saturating_add(BLOCKED_WATCHDOG_MARGIN);
const BLOCKED_FIXTURE_SELF_DESTRUCT: Duration = Duration::from_secs(15);
const AGENT_HELPER_SELF_DESTRUCT: Duration = Duration::from_secs(20);
const WATCHDOG_REAP_BUDGET: Duration = Duration::from_secs(1);
const WATCHDOG_MUTATION_BUDGET: Duration = Duration::from_millis(500);
const WRITER_START_FAILURE: &str = "injected ACP writer thread start failure";
const STDOUT_START_FAILURE: &str = "injected ACP stdout reader thread start failure";
const STDERR_START_FAILURE: &str = "injected ACP stderr drain thread start failure";

unsafe extern "C" {
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
}

fn process_gone_within(pid: i32, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    loop {
        if unsafe { kill(pid, 0) } == -1 {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn clean_injected_writer_failure(leader: i32, descendant: i32) {
    kill_process_tree(leader);
    unsafe {
        kill(leader, SIGKILL);
        let mut status = 0;
        waitpid(leader, &mut status, 0);
    }
    let _ = process_gone_within(descendant, Duration::from_secs(1));
}

fn publish_blocked_pid(variable: &str, pid: i32) {
    if let Some(path) = std::env::var_os(variable) {
        std::fs::write(path, pid.to_string()).expect("publish the exact blocked-writer pid");
    }
}

fn published_pid(path: &Path) -> Option<i32> {
    std::fs::read_to_string(path).ok()?.parse().ok()
}

fn probed_writer(stdin: ChildStdin, stopped: Arc<AtomicBool>) -> std::io::Result<StdinWriter> {
    let (commands, received) = sync_channel::<WriteCommand>(1);
    let (finished, completion) = sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("marion-test-acp-stdin".into())
        .spawn(move || {
            while received.recv().is_ok() {}
            drop(stdin);
            stopped.store(true, Ordering::Release);
            let _ = finished.try_send(());
        })?;
    Ok(StdinWriter {
        commands: Some(commands),
        finished: completion,
        thread: Some(thread),
        poisoned: false,
    })
}

fn probed_stdout(
    stdout: std::process::ChildStdout,
    sink: Arc<Mutex<Vec<String>>>,
    eof: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("marion-test-acp-stdout".into())
        .spawn(move || {
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                sink.lock().expect("frame sink").push(line);
            }
            eof.store(true, Ordering::Release);
            stopped.store(true, Ordering::Release);
        })
}

fn flag_set_within(flag: &AtomicBool, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    while !flag.load(Ordering::Acquire) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    flag.load(Ordering::Acquire)
}

fn injected_post_writer_start_failure(failing_stage: &'static str) {
    let dir = scratch("acp-post-writer-start-failure");
    let descendant_file = dir.join("descendant.pid");
    let inv = agent(
        &dir,
        &format!(
            "sleep 15 &\nprintf '%s' $! > '{}'\nsleep 15",
            descendant_file.display()
        ),
    );
    let leader = Cell::new(None);
    let descendant = Cell::new(None);
    let writer_stopped = Arc::new(AtomicBool::new(false));
    let stdout_stopped = Arc::new(AtomicBool::new(false));
    let result = Driver::spawn_with_io(
        &inv,
        &[],
        |pid, stdin| {
            leader.set(Some(pid));
            wait_for("the post-writer-start descendant", || {
                let Some(pid) = published_pid(&descendant_file) else {
                    return false;
                };
                descendant.set(Some(pid));
                true
            });
            probed_writer(stdin, Arc::clone(&writer_stopped))
        },
        |stdout, sink, eof| {
            if failing_stage == STDOUT_START_FAILURE {
                drop(stdout);
                Err(std::io::Error::other(failing_stage))
            } else {
                probed_stdout(stdout, sink, eof, Arc::clone(&stdout_stopped))
            }
        },
        |stderr| {
            if failing_stage == STDERR_START_FAILURE {
                drop(stderr);
                Err(std::io::Error::other(failing_stage))
            } else {
                Ok(Drain::start(stderr))
            }
        },
    );
    let error = match result {
        Err(error) => error,
        Ok(mut driver) => {
            let _ = driver.finish(true);
            panic!("the injected {failing_stage} was ignored")
        }
    };
    match error {
        AcpChildError::Spawn { program, source } => {
            assert_eq!(program, inv.program);
            assert_eq!(source.kind(), std::io::ErrorKind::Other);
            assert!(source.to_string().contains(failing_stage));
        }
        other => panic!("expected a typed driver construction failure, got {other:?}"),
    }

    let leader = leader.get().unwrap();
    let descendant = descendant.get().unwrap();
    let leader_gone = process_gone_within(leader, Duration::from_secs(1));
    let descendant_gone = process_gone_within(descendant, Duration::from_secs(1));
    if !(leader_gone && descendant_gone) {
        clean_injected_writer_failure(leader, descendant);
    }
    assert!(leader_gone, "{failing_stage} leaked leader {leader}");
    assert!(
        descendant_gone,
        "{failing_stage} leaked descendant {descendant}"
    );
    assert!(
        flag_set_within(&writer_stopped, Duration::from_secs(1)),
        "{failing_stage} leaked the already-started writer"
    );
    if failing_stage == STDERR_START_FAILURE {
        assert!(
            flag_set_within(&stdout_stopped, Duration::from_secs(1)),
            "stderr start failure leaked the already-started stdout reader"
        );
    }
}

pub(super) fn wait_for(reason: &str, mut ready: impl FnMut() -> bool) {
    wait_for_with_budget(reason, Duration::from_secs(3), &mut ready);
}

fn wait_for_with_budget(reason: &str, budget: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + budget;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {reason}");
        std::thread::yield_now();
    }
}

pub(super) fn closed_pipe_driver(dir: &Path, hook: impl FnMut(&Value) + Send + 'static) -> Driver {
    let closed = dir.join("stdin-closed");
    let mut inv = agent(dir, "");
    inv.program = "/bin/sh".into();
    inv.args = vec![
        "-c".into(),
        format!(
            "exec 0<&-; printf closed > '{}'; exec sleep 15",
            closed.display()
        ),
    ];
    let driver = Driver::spawn_with_io(
        &inv,
        &[],
        move |_, stdin| StdinWriter::start_with_serialization_hook(stdin, hook),
        start_stdout_reader,
        Drain::try_start,
    )
    .unwrap();
    wait_for("the child to close stdin", || closed.exists());
    driver
}

fn register_primary_response(driver: &mut Driver) {
    let frame_fence = driver.frames.lock().expect("frame sink").len();
    assert!(
        driver.responses.register(PROMPT_ID, frame_fence),
        "the test fixture registers the primary response exactly once"
    );
}

fn queued_request(
    cancel: AcpCancel,
) -> std::thread::JoinHandle<Result<AcpCancelAck, AcpCancelError>> {
    let probe = cancel.probe();
    let requester = std::thread::spawn(move || cancel.request());
    assert!(
        probe.wait_until_pending(Instant::now() + Duration::from_secs(3)),
        "timed out waiting for the cancel command to queue"
    );
    requester
}

fn queued_timed_request(
    cancel: AcpCancel,
) -> std::thread::JoinHandle<(Result<AcpCancelAck, AcpCancelError>, Duration)> {
    let probe = cancel.probe();
    let requester = std::thread::spawn(move || {
        let started = Instant::now();
        (cancel.request(), started.elapsed())
    });
    assert!(
        probe.wait_until_pending(Instant::now() + Duration::from_secs(3)),
        "timed out waiting for the timed cancel command to queue"
    );
    requester
}

struct QueuedCancelRun {
    run: AcpRun,
    outcome: AcpTurnOutcome,
    request: Result<AcpCancelAck, AcpCancelError>,
    pid: i32,
}

#[derive(Clone, Copy, Debug)]
enum GraceTrigger {
    External,
    Deadline,
}

fn grace_reply_failure_scenario(trigger: GraceTrigger) {
    let _stress = real_pipe_stress_guard();
    let dir = scratch(match trigger {
        GraceTrigger::External => "acp-external-cancel-grace-reply-failure",
        GraceTrigger::Deadline => "acp-deadline-cancel-grace-reply-failure",
    });
    let wire = dir.join("cancel.jsonl");
    let descendant_file = dir.join("descendant.pid");
    let stderr_marker = dir.join("stderr-written");
    let request = json!({
        "jsonrpc": "2.0",
        "id": 95,
        "method": "unsupported",
        "params": {}
    });
    let script = format!(
        r#"( sleep 20; kill -9 $$ ) </dev/null >/dev/null 2>&1 &
sleep 15 </dev/null >/dev/null 2>&1 &
printf '%s' "$!" > '{descendant_file}'
read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
read cancel
printf '%s\n' "$cancel" > '{wire}'
exec 0<&-
printf '%s\n' 'grace reply stderr' >&2
printf written > '{stderr_marker}'
printf '%s\n' '{request}'
sleep 15"#,
        descendant_file = descendant_file.display(),
        wire = wire.display(),
        stderr_marker = stderr_marker.display(),
    );
    let inv = Invocation {
        program: "sh".into(),
        args: vec!["-c".into(), script],
        clear_env: false,
        env: vec![],
        pin: None,
        cwd: dir.to_path_buf(),
        model: None,
    };
    let leader = Cell::new(None);
    let mut requester = None;
    let result = run_acp_child_controlled(
        spec(
            &inv,
            match trigger {
                GraceTrigger::External => Duration::from_secs(3),
                GraceTrigger::Deadline => Duration::from_secs(2),
            },
            &|pid| leader.set(Some(pid)),
        ),
        |cancel| {
            if matches!(trigger, GraceTrigger::External) {
                requester = Some(queued_request(cancel));
            }
        },
    );

    if let Some(requester) = requester {
        assert_eq!(requester.join().unwrap(), Ok(AcpCancelAck::Sent));
    }
    assert_eq!(
        std::fs::read_to_string(&wire).unwrap(),
        format!("{}\n", acp::cancel_notification("ses_fake"))
    );
    assert_eq!(std::fs::read_to_string(&stderr_marker).unwrap(), "written");
    let leader = leader.get().expect("the grace child was started");
    let descendant = published_pid(&descendant_file).expect("the grace descendant was published");
    let leader_gone = process_gone_within(leader, Duration::from_secs(1));
    let descendant_gone = process_gone_within(descendant, Duration::from_secs(1));
    if !(leader_gone && descendant_gone) {
        clean_injected_writer_failure(leader, descendant);
    }
    assert!(leader_gone, "the grace child survived teardown");
    assert!(descendant_gone, "the grace descendant survived teardown");

    match result {
        Err(AcpChildError::Unwritable { step, source }) => {
            assert_eq!(step, "client response");
            assert_eq!(source.kind(), std::io::ErrorKind::BrokenPipe);
        }
        Err(other) => panic!("expected the grace client-response error, got {other:?}"),
        Ok((run, outcome)) => panic!(
            "the grace client-response error was swallowed as {outcome:?}: stderr={:?}, \
             capture_truncated={}, exit={:?}",
            run.stderr, run.capture_truncated, run.exit
        ),
    }
}

fn run_with_queued_cancel(
    inv: &Invocation,
    bound: Duration,
    mut ready: impl FnMut(Instant) -> bool,
) -> QueuedCancelRun {
    let started = Cell::new(None);
    let mut requester = None;
    let (run, outcome) = run_acp_child_controlled(
        spec(inv, bound, &|pid| started.set(Some((pid, Instant::now())))),
        |cancel| {
            wait_for("the cancel gate", || ready(started.get().unwrap().1));
            requester = Some(queued_request(cancel));
        },
    )
    .expect("the queued-cancel fixture returns a run");
    let request = requester.unwrap().join().unwrap();
    QueuedCancelRun {
        run,
        outcome,
        request,
        pid: started.get().unwrap().0,
    }
}

fn blocked_cancel_write_scenario() {
    let dir = scratch("acp-blocked-cancel-write");
    let ready = dir.join("not-reading-stdin");
    let inv = agent(
        &dir,
        &format!(
            "read prompt\nprintf ready > '{}'\nsleep 15",
            ready.display()
        ),
    );
    let mut driver = Driver::spawn(&inv, &[]).unwrap();
    publish_blocked_pid(BLOCKED_WRITER_PID_FILE, driver.pid);
    if std::env::var_os(BLOCKED_WRITER_STALL).is_some() {
        let _ = driver.settle(PROMPT_ID, Instant::now() + BLOCKED_FIXTURE_SELF_DESTRUCT);
        let _ = driver.finish(false);
        publish_blocked_pid(BLOCKED_WRITER_REAP_FILE, driver.pid);
        return;
    }
    let session = "s".repeat(2 * 1024 * 1024);
    driver.activate_session(&session);
    driver
        .send_request(
            acp::prompt_request(PROMPT_ID, &session, "stop reading after this"),
            "session/prompt",
            Instant::now() + BLOCKED_PROMPT_BUDGET,
        )
        .unwrap();
    wait_for_with_budget(
        "the child to stop reading stdin",
        BLOCKED_MARKER_BUDGET,
        || ready.exists(),
    );

    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let requester = queued_timed_request(cancel.unwrap());
    let started = Instant::now();
    let error = match driver.settle(PROMPT_ID, Instant::now() + BLOCKED_LONG_TURN_BUDGET) {
        Err(error) => error,
        Ok(_) => panic!("a blocked cancel write must fail within its requester bound"),
    };
    let driver_elapsed = started.elapsed();
    assert!(
        driver_elapsed
            < BLOCKED_EXPECTED_ACK_BUDGET + BLOCKED_TEARDOWN_BUDGET + BLOCKED_WATCHDOG_MARGIN,
        "blocked ACP stdin followed the {BLOCKED_LONG_TURN_BUDGET:?} turn deadline instead of the requester deadline plus teardown: {driver_elapsed:?}"
    );
    match error {
        AcpChildError::Unwritable { step, source } => {
            assert_eq!(step, "session/cancel");
            assert_eq!(source.kind(), std::io::ErrorKind::TimedOut);
        }
        other => panic!("expected a typed timed-out cancel write, got {other:?}"),
    }
    let (request, requester_elapsed) = requester.join().unwrap();
    assert_eq!(request, Err(AcpCancelError::Indeterminate));
    assert!(
        requester_elapsed < BLOCKED_EXPECTED_ACK_BUDGET + BLOCKED_WATCHDOG_MARGIN,
        "cancel requester outlived its acknowledgement budget: {requester_elapsed:?}"
    );
    assert_eq!(
        unsafe { kill(driver.pid, 0) },
        -1,
        "the child survived a poisoned ACP stdin writer"
    );
    publish_blocked_pid(BLOCKED_WRITER_REAP_FILE, driver.pid);
}

fn blocked_reply_cancel_scenario() {
    let dir = scratch("acp-blocked-reply-cancel");
    let inv = agent(&dir, "sleep 15");
    let (entered, writer_started) = sync_channel(1);
    let writes = Arc::new(AtomicU8::new(0));
    let write_count = Arc::clone(&writes);
    let mut driver = Driver::spawn_with_io(
        &inv,
        &[],
        move |_, stdin| {
            StdinWriter::start_with_serialization_hook(stdin, move |_| {
                if write_count.fetch_add(1, Ordering::AcqRel) == 0 {
                    let _ = entered.try_send(());
                }
            })
        },
        start_stdout_reader,
        Drain::try_start,
    )
    .unwrap();
    publish_blocked_pid(BLOCKED_WRITER_PID_FILE, driver.pid);
    driver.activate_session("ses_fake");
    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let requester = std::thread::spawn(move || {
        writer_started
            .recv_timeout(BLOCKED_REPLY_SETUP_BUDGET)
            .expect("the real client reply reached the writer");
        cancel.unwrap().request()
    });
    driver.frames.lock().unwrap().push(
        json!({
            "jsonrpc": "2.0",
            "id": 75,
            "method": "m".repeat(2 * 1024 * 1024),
            "params": {}
        })
        .to_string(),
    );

    let started = Instant::now();
    let result = driver.settle(PROMPT_ID, Instant::now() + BLOCKED_LONG_TURN_BUDGET);
    let driver_elapsed = started.elapsed();
    let request = requester.join().unwrap();
    let _ = driver.finish(true);
    let child_gone = unsafe { kill(driver.pid, 0) } == -1;
    publish_blocked_pid(BLOCKED_WRITER_REAP_FILE, driver.pid);

    match result {
        Err(AcpChildError::Unwritable { step, source }) => {
            assert_eq!(step, "client response");
            assert_eq!(source.kind(), std::io::ErrorKind::TimedOut);
        }
        Ok(_) => panic!("blocked client reply was not reported as a write failure"),
        Err(other) => panic!("expected the original client-reply failure, got {other:?}"),
    }
    assert!(
        driver_elapsed
            < BLOCKED_EXPECTED_ACK_BUDGET + BLOCKED_TEARDOWN_BUDGET + BLOCKED_WATCHDOG_MARGIN,
        "blocked client reply followed the {BLOCKED_LONG_TURN_BUDGET:?} turn deadline: {driver_elapsed:?}"
    );
    assert!(
        matches!(
            request,
            Err(AcpCancelError::Indeterminate | AcpCancelError::AckTimeout)
        ),
        "cancel during a poisoned reply was falsely acknowledged: {request:?}"
    );
    assert_eq!(
        writes.load(Ordering::Acquire),
        1,
        "poisoned stdin admitted a semantic cancel frame"
    );
    assert!(child_gone, "the blocked-reply child survived teardown");
}

#[test]
fn a_failed_client_reply_does_not_execute_steer_after_cancel_begins() {
    let dir = scratch("acp-reply-failure-cancel-before-steer");
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let writer_barrier = Arc::clone(&barrier);
    let mut driver = closed_pipe_driver(&dir, move |_| {
        writer_barrier.wait();
        writer_barrier.wait();
    });
    let pid = driver.pid;
    driver.activate_session("ses_fake");
    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let cancel = cancel.unwrap();
    let cancel_probe = cancel.probe();
    let mut steer = None;
    driver.publish_steer(|handle| steer = Some(handle));
    let steer = steer.unwrap();
    let steer_probe = steer.probe();
    driver
        .frames
        .lock()
        .unwrap()
        .push(json!({"jsonrpc":"2.0","id":91,"method":"unknown","params":{}}).to_string());
    let runner = std::thread::spawn(move || {
        let mut ids = PromptIds::after_setup(marion_harness::adapter::SESSION_NEW_ID).unwrap();
        assert_eq!(ids.reserve(), Some(PROMPT_ID));
        let mut turn = SteerTurn {
            session: "ses_fake",
            prompt_ids: &mut ids,
            admitted: None,
        };
        let result = driver.settle_live(
            PROMPT_ID,
            Instant::now() + Duration::from_secs(3),
            ResponseCancel::Keep,
            Some(&mut turn),
        );
        assert_eq!(turn.admitted, None);
        (result, ids)
    });

    barrier.wait();
    let cancel = std::thread::spawn(move || cancel.request());
    let steer = std::thread::spawn(move || steer.request("too late".into()));
    let deadline = Instant::now() + Duration::from_secs(3);
    assert!(cancel_probe.wait_until_pending(deadline));
    assert!(steer_probe.wait_until_pending(deadline));
    barrier.wait();
    let (result, mut ids) = runner.join().unwrap();

    assert!(
        matches!(result, Err(AcpChildError::Unwritable { step: "client response", source }) if source.kind() == std::io::ErrorKind::BrokenPipe)
    );
    assert!(matches!(
        cancel.join().unwrap(),
        Err(AcpCancelError::Indeterminate)
    ));
    assert_eq!(steer.join().unwrap(), Err(AcpSteerError::Stale));
    assert_eq!(ids.reserve(), Some(3));
    assert_eq!(unsafe { kill(pid, 0) }, -1, "the failed driver is reaped");
}

fn gated_reply_batch(dir: &Path) -> (Driver, Receiver<()>, SyncSender<()>, Arc<AtomicU8>) {
    let inv = agent(dir, "sleep 15");
    let (entered, reply_entered) = sync_channel(2);
    let (release, await_release) = sync_channel(2);
    let writes = Arc::new(AtomicU8::new(0));
    let write_count = Arc::clone(&writes);
    let mut driver = Driver::spawn_with_io(
        &inv,
        &[],
        move |_, stdin| {
            StdinWriter::start_with_serialization_hook(stdin, move |_| {
                write_count.fetch_add(1, Ordering::AcqRel);
                entered
                    .try_send(())
                    .expect("the reply-batch gate has capacity for both replies");
                await_release
                    .recv_timeout(Duration::from_secs(3))
                    .expect("the finite reply-batch gate is released");
            })
        },
        start_stdout_reader,
        Drain::try_start,
    )
    .unwrap();
    driver.activate_session("ses_fake");
    driver.frames.lock().unwrap().extend([
        r#"{"jsonrpc":"2.0","id":76,"method":"first","params":{}}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":77,"method":"second","params":{}}"#.to_string(),
    ]);
    (driver, reply_entered, release, writes)
}

#[test]
fn writer_thread_start_failure_reaps_the_spawned_agent_group() {
    let dir = scratch("acp-writer-start-failure");
    let descendant_file = dir.join("descendant.pid");
    let inv = agent(
        &dir,
        &format!(
            "sleep 15 &\nprintf '%s' $! > '{}'\nsleep 15",
            descendant_file.display()
        ),
    );
    let leader = Cell::new(None);
    let descendant = Cell::new(None);
    let result = Driver::spawn_with_io(
        &inv,
        &[],
        |pid, stdin| {
            leader.set(Some(pid));
            wait_for("the injected writer-start descendant", || {
                let Ok(contents) = std::fs::read_to_string(&descendant_file) else {
                    return false;
                };
                let Ok(pid) = contents.parse::<i32>() else {
                    return false;
                };
                descendant.set(Some(pid));
                true
            });
            drop(stdin);
            Err(std::io::Error::other(WRITER_START_FAILURE))
        },
        start_stdout_reader,
        Drain::try_start,
    );
    let error = match result {
        Err(error) => error,
        Ok(mut driver) => {
            let _ = driver.finish(true);
            panic!("the injected writer-start failure was ignored")
        }
    };
    match error {
        AcpChildError::Spawn { program, source } => {
            assert_eq!(program, inv.program);
            assert_eq!(source.kind(), std::io::ErrorKind::Other);
            assert!(source.to_string().contains(WRITER_START_FAILURE));
        }
        other => panic!("expected a typed writer-start failure, got {other:?}"),
    }

    let leader = leader.get().unwrap();
    let descendant = descendant.get().unwrap();
    let leader_gone = process_gone_within(leader, Duration::from_secs(1));
    let descendant_gone = process_gone_within(descendant, Duration::from_secs(1));
    if !(leader_gone && descendant_gone) {
        clean_injected_writer_failure(leader, descendant);
    }
    assert!(leader_gone, "writer-start failure leaked leader {leader}");
    assert!(
        descendant_gone,
        "writer-start failure leaked descendant {descendant}"
    );
}

#[test]
fn stdout_reader_start_failure_reaps_every_already_owned_resource() {
    injected_post_writer_start_failure(STDOUT_START_FAILURE);
}

#[test]
fn stderr_drain_start_failure_reaps_every_already_owned_resource() {
    injected_post_writer_start_failure(STDERR_START_FAILURE);
}

#[test]
fn a_completed_driver_disarms_construction_cleanup() {
    let dir = scratch("acp-complete-driver-disarm");
    let ready = dir.join("driver-survived-construction");
    let inv = agent(
        &dir,
        &format!("sleep 0.1\nprintf ready > '{}'\nsleep 15", ready.display()),
    );
    let mut driver = Driver::spawn(&inv, &[]).unwrap();
    let pid = driver.pid;
    let deadline = Instant::now() + Duration::from_secs(1);
    let survived_construction = loop {
        if ready.exists() {
            break true;
        }
        if matches!(driver.child.try_wait(), Ok(Some(_))) {
            break false;
        }
        assert!(
            Instant::now() < deadline,
            "child neither proved successful construction nor terminal state"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let _ = driver.finish(false);

    assert!(
        survived_construction,
        "completed Driver construction still killed child {pid}"
    );
    assert_eq!(unsafe { kill(pid, 0) }, -1, "finished Driver leaked {pid}");
}

#[test]
fn blocked_writer_watchdog_reaps_the_exact_inner_group_on_timeout() {
    let _stress = real_pipe_stress_guard();
    if std::env::var_os(BLOCKED_WRITER_CHILD).is_some() {
        blocked_cancel_write_scenario();
        return;
    }

    let test_name = std::thread::current()
        .name()
        .expect("the Rust test harness names its worker")
        .to_string();
    let run = run_blocked_writer_watchdog(
        &test_name,
        BLOCKED_WRITER_CHILD,
        WATCHDOG_MUTATION_BUDGET,
        true,
    );
    assert!(run.timed_out, "the containment oracle did not fire");
    assert!(
        run.inner_pid.is_some(),
        "the inner agent pid was not published"
    );
    assert!(
        run.inner_reaped,
        "the outer watchdog did not make the exact inner owner reap its child\nstdout:\n{}\nstderr:\n{}",
        run.stdout, run.stderr
    );
}

struct BlockedWriterWatchdogRun {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
    inner_pid: Option<i32>,
    timed_out: bool,
    inner_reaped: bool,
    marker_diagnostic: String,
}

fn run_blocked_writer_watchdog(
    test_name: &str,
    child_mode: &str,
    budget: Duration,
    stall: bool,
) -> BlockedWriterWatchdogRun {
    let dir = scratch("acp-blocked-writer-watchdog");
    let pid_file = dir.join("inner.pid");
    let reap_file = dir.join("inner-reaped.pid");
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .arg("--exact")
        .arg(test_name)
        .arg("--nocapture")
        .env(child_mode, "1")
        .env(BLOCKED_WRITER_PID_FILE, &pid_file)
        .env(BLOCKED_WRITER_REAP_FILE, &reap_file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stall {
        child.env(BLOCKED_WRITER_STALL, "1");
    }
    child.process_group(0);
    let mut child = child.spawn().unwrap();
    let wrapper_pid = child.id() as i32;
    let deadline = Instant::now() + budget;
    let mut inner_pid = None;
    let mut timed_out = false;
    let status = 'watchdog: loop {
        inner_pid = inner_pid.or_else(|| published_pid(&pid_file));
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            if let Some(pid) = inner_pid {
                // The inner agent leads a different process group from this test-wrapper process.
                // Kill that exact group first, then let the wrapper's Driver observe and reap its
                // own Child before the wrapper itself is a candidate for emergency termination.
                kill_process_tree(pid);
                unsafe { kill(pid, SIGKILL) };
            }
            let reap_deadline = Instant::now() + WATCHDOG_REAP_BUDGET;
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break 'watchdog status;
                }
                if Instant::now() >= reap_deadline {
                    if let Some(pid) = inner_pid {
                        kill_process_tree(pid);
                        unsafe { kill(pid, SIGKILL) };
                    }
                    kill_process_tree(wrapper_pid);
                    let _ = child.kill();
                    break 'watchdog child.wait().unwrap();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    inner_pid = inner_pid.or_else(|| published_pid(&pid_file));
    let mut stdout = String::new();
    let mut stderr = String::new();
    std::io::Read::read_to_string(child.stdout.as_mut().unwrap(), &mut stdout).unwrap();
    std::io::Read::read_to_string(child.stderr.as_mut().unwrap(), &mut stderr).unwrap();
    let reaped_pid = published_pid(&reap_file);
    let inner_reaped = inner_pid.is_some_and(|pid| {
        reaped_pid == Some(pid) && process_gone_within(pid, WATCHDOG_REAP_BUDGET)
    });
    let marker_diagnostic = format!(
        "pid marker {} => {inner_pid:?}; reap marker {} => {reaped_pid:?}",
        pid_file.display(),
        reap_file.display()
    );
    if let Some(pid) = inner_pid
        && !inner_reaped
    {
        // A failing containment assertion must not turn its finding into a persistent survivor.
        kill_process_tree(pid);
        unsafe { kill(pid, SIGKILL) };
        let _ = process_gone_within(pid, WATCHDOG_REAP_BUDGET);
    }
    BlockedWriterWatchdogRun {
        status,
        stdout,
        stderr,
        inner_pid,
        timed_out,
        inner_reaped,
        marker_diagnostic,
    }
}

#[test]
fn a_blocked_cancel_write_is_bounded_and_reaped() {
    let _stress = real_pipe_stress_guard();
    if std::env::var_os(BLOCKED_WRITER_CHILD).is_some() {
        blocked_cancel_write_scenario();
        return;
    }

    assert!(BLOCKED_WATCHDOG_BUDGET > BLOCKED_INNER_CEILING);
    assert_eq!(
        BLOCKED_WATCHDOG_BUDGET,
        BLOCKED_INNER_CEILING + BLOCKED_WATCHDOG_MARGIN
    );
    assert!(BLOCKED_WATCHDOG_BUDGET < BLOCKED_FIXTURE_SELF_DESTRUCT);
    assert!(BLOCKED_FIXTURE_SELF_DESTRUCT < AGENT_HELPER_SELF_DESTRUCT);

    let test_name = std::thread::current()
        .name()
        .expect("the Rust test harness names its worker")
        .to_string();
    let run = run_blocked_writer_watchdog(
        &test_name,
        BLOCKED_WRITER_CHILD,
        BLOCKED_WATCHDOG_BUDGET,
        false,
    );
    assert!(
        !run.timed_out,
        "blocked ACP stdin exceeded its {BLOCKED_WATCHDOG_BUDGET:?} watchdog"
    );
    assert!(
        run.inner_pid.is_some(),
        "the inner agent pid was not published"
    );
    assert!(
        run.inner_reaped,
        "the inner Driver did not prove it reaped its child"
    );
    assert!(
        run.status.success(),
        "bounded-writer child test failed: {}\nstdout:\n{}\nstderr:\n{}",
        run.status,
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_blocked_client_reply_cannot_starve_a_concurrent_cancel() {
    let _stress = real_pipe_stress_guard();
    if std::env::var_os(BLOCKED_WRITER_CHILD).is_some() {
        blocked_reply_cancel_scenario();
        return;
    }

    assert!(BLOCKED_REPLY_WATCHDOG_BUDGET > BLOCKED_REPLY_INNER_CEILING);
    assert_eq!(
        BLOCKED_REPLY_WATCHDOG_BUDGET,
        BLOCKED_REPLY_INNER_CEILING + BLOCKED_WATCHDOG_MARGIN
    );
    assert!(BLOCKED_REPLY_WATCHDOG_BUDGET < BLOCKED_LONG_TURN_BUDGET);
    assert!(BLOCKED_LONG_TURN_BUDGET < BLOCKED_FIXTURE_SELF_DESTRUCT);

    let test_name = std::thread::current()
        .name()
        .expect("the Rust test harness names its worker")
        .to_string();
    let run = run_blocked_writer_watchdog(
        &test_name,
        BLOCKED_WRITER_CHILD,
        BLOCKED_REPLY_WATCHDOG_BUDGET,
        false,
    );
    assert!(
        !run.timed_out,
        "blocked client reply exceeded its {BLOCKED_REPLY_WATCHDOG_BUDGET:?} watchdog"
    );
    assert!(
        run.inner_pid.is_some(),
        "the inner agent pid was not published"
    );
    assert!(
        run.inner_reaped,
        "the inner Driver did not prove it reaped the blocked-reply child"
    );
    assert!(
        run.status.success(),
        "blocked-reply child test failed: {}\nstdout:\n{}\nstderr:\n{}",
        run.status,
        run.stdout,
        run.stderr
    );
}

#[test]
fn post_publication_pending_replies_share_one_cancel_ack_budget() {
    let _stress = real_pipe_stress_guard();
    let dir = scratch("acp-shared-reply-batch-deadline");
    let (mut driver, reply_entered, release, writes) = gated_reply_batch(&dir);
    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let controller = std::thread::spawn(move || {
        reply_entered
            .recv_timeout(BLOCKED_REPLY_SETUP_BUDGET)
            .expect("the first pending reply reached the writer");
        let requester = std::thread::spawn(move || cancel.unwrap().request());
        std::thread::sleep(REPLY_BATCH_STEP);
        release.try_send(()).unwrap();
        reply_entered
            .recv_timeout(BLOCKED_REPLY_SETUP_BUDGET)
            .expect("the second pending reply reached the writer");
        std::thread::sleep(REPLY_BATCH_STEP);
        release.try_send(()).unwrap();
        requester.join().unwrap()
    });

    let started = Instant::now();
    let result = driver.settle(PROMPT_ID, Instant::now() + REPLY_BATCH_TURN_BUDGET);
    let elapsed = started.elapsed();
    let request = controller.join().unwrap();
    let mut child_gone = unsafe { kill(driver.pid, 0) } == -1;
    if !child_gone {
        let _ = driver.finish(true);
        child_gone = unsafe { kill(driver.pid, 0) } == -1;
    }

    match result {
        Err(AcpChildError::Unwritable { step, source }) => {
            assert_eq!(step, "client response");
            assert_eq!(source.kind(), std::io::ErrorKind::TimedOut);
        }
        Ok(_) => panic!("fresh per-reply deadlines let the batch escape its shared budget"),
        Err(other) => panic!("expected the shared-batch reply failure, got {other:?}"),
    }
    assert!(
        elapsed < REPLY_BATCH_COMPLETION_CEILING,
        "two pending replies received separate cancellation budgets: {elapsed:?}"
    );
    assert!(
        matches!(
            request,
            Err(AcpCancelError::Indeterminate | AcpCancelError::AckTimeout)
        ),
        "the starved cancel was falsely acknowledged: {request:?}"
    );
    assert_eq!(writes.load(Ordering::Acquire), 2);
    assert!(driver.stdin.is_poisoned());
    assert!(
        child_gone,
        "the shared-reply-budget child survived teardown"
    );
}

#[test]
fn pre_publication_pending_replies_retain_the_phase_deadline() {
    let _stress = real_pipe_stress_guard();
    let dir = scratch("acp-prepublication-reply-deadline");
    let (mut driver, reply_entered, release, writes) = gated_reply_batch(&dir);
    register_primary_response(&mut driver);
    let frames = Arc::clone(&driver.frames);
    let controller = std::thread::spawn(move || {
        reply_entered
            .recv_timeout(BLOCKED_REPLY_SETUP_BUDGET)
            .expect("the first pre-publication reply reached the writer");
        std::thread::sleep(REPLY_BATCH_STEP);
        release.try_send(()).unwrap();
        reply_entered
            .recv_timeout(BLOCKED_REPLY_SETUP_BUDGET)
            .expect("the second pre-publication reply reached the writer");
        std::thread::sleep(REPLY_BATCH_STEP);
        release.try_send(()).unwrap();
        frames
            .lock()
            .unwrap()
            .push(r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}"#.to_string());
    });

    let started = Instant::now();
    let event = driver
        .settle(PROMPT_ID, Instant::now() + REPLY_BATCH_TURN_BUDGET)
        .unwrap();
    let elapsed = started.elapsed();
    controller.join().unwrap();
    let poisoned = driver.stdin.is_poisoned();
    let (end, _) = driver.finish(false);

    assert!(matches!(event, SettleEvent::Response(_)));
    assert!(
        elapsed > BLOCKED_EXPECTED_ACK_BUDGET,
        "the aggregate oracle did not exceed the post-publication budget: {elapsed:?}"
    );
    assert!(elapsed < REPLY_BATCH_COMPLETION_CEILING);
    assert_eq!(writes.load(Ordering::Acquire), 2);
    assert!(!poisoned, "pre-publication replies were incorrectly capped");
    assert!(!end.exit.timed_out);
    assert_eq!(unsafe { kill(driver.pid, 0) }, -1);
}

#[test]
fn prompt_is_flushed_before_live_turn_controls_are_published() {
    let published = Arc::new(Mutex::new(Vec::new()));
    let cancel_published = Arc::clone(&published);
    let steer_published = Arc::clone(&published);
    let running_published = Arc::clone(&published);
    let (entered, send_entered) = sync_channel(1);
    let (release, await_release) = sync_channel(1);
    let sender = std::thread::spawn(move || {
        send_prompt_then_publish(
            &mut (),
            |_| {
                entered.try_send(()).expect("the send gate has capacity");
                await_release
                    .recv_timeout(BLOCKED_EXPECTED_ACK_BUDGET)
                    .expect("the blocked send is released");
                Ok::<_, &'static str>(())
            },
            |_| cancel_published.lock().unwrap().push("cancel"),
            |_| steer_published.lock().unwrap().push("steer"),
            |_| running_published.lock().unwrap().push("running"),
        )
    });
    send_entered
        .recv_timeout(BLOCKED_EXPECTED_ACK_BUDGET)
        .expect("the primary send reached its deterministic gate");
    assert!(
        published.lock().unwrap().is_empty(),
        "no lifecycle callback may run while the primary send is blocked"
    );
    release.try_send(()).expect("the send gate is waiting");
    assert_eq!(sender.join().unwrap(), Ok(()));
    assert_eq!(
        published.lock().unwrap().as_slice(),
        ["cancel", "steer", "running"],
        "the writer acknowledgement publishes cancel, steer, then Running"
    );

    let published = Arc::new(Mutex::new(Vec::new()));
    let cancel_published = Arc::clone(&published);
    let steer_published = Arc::clone(&published);
    let running_published = Arc::clone(&published);
    assert_eq!(
        send_prompt_then_publish(
            &mut (),
            |_| Err("closed stdin"),
            |_| cancel_published.lock().unwrap().push("cancel"),
            |_| steer_published.lock().unwrap().push("steer"),
            |_| running_published.lock().unwrap().push("running"),
        ),
        Err("closed stdin")
    );
    assert!(
        published.lock().unwrap().is_empty(),
        "failed prompt writes publish neither control nor Running"
    );
}

#[test]
fn a_captured_prompt_response_wins_over_an_already_queued_cancel() {
    let dir = scratch("acp-response-before-cancel");
    let wire = dir.join("cancel.jsonl");
    let script = format!(
        r#"read prompt
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
read cancel
printf '%s\n' "$cancel" > '{wire}'"#,
        wire = wire.display(),
    );
    let inv = agent(&dir, &script);
    let mut driver = Driver::spawn(&inv, &[]).unwrap();
    driver.activate_session("ses_fake");
    driver
        .send_request(
            acp::prompt_request(PROMPT_ID, "ses_fake", "answer now"),
            "session/prompt",
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    wait_for("the prompt response to reach the driver frame sink", || {
        driver
            .frames
            .lock()
            .expect("frame sink")
            .iter()
            .any(|frame| frame.contains(r#""id":2"#))
    });
    let requester = queued_request(cancel.unwrap());

    let event = driver
        .settle(PROMPT_ID, Instant::now() + Duration::from_secs(2))
        .unwrap();
    assert!(
        matches!(event, SettleEvent::Response(_)),
        "a captured response maps to the Answered turn outcome"
    );
    assert_eq!(requester.join().unwrap(), Err(AcpCancelError::Stale));
    let (end, _) = driver.finish(false);
    assert!(!end.exit.timed_out);
    assert!(!wire.exists(), "cancel was written after the response won");
}

#[test]
fn an_already_queued_cancel_is_polled_before_pending_client_replies() {
    let dir = scratch("acp-cancel-before-pending-reply");
    let inv = agent(&dir, "sleep 15");
    let admitted = Arc::new(Mutex::new(Vec::new()));
    let admission_log = Arc::clone(&admitted);
    let mut driver = Driver::spawn_with_io(
        &inv,
        &[],
        move |_, stdin| {
            StdinWriter::start_with_serialization_hook(stdin, move |frame| {
                admission_log.lock().unwrap().push(
                    frame
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or("<client-response>")
                        .to_string(),
                );
            })
        },
        start_stdout_reader,
        Drain::try_start,
    )
    .unwrap();
    driver.activate_session("ses_fake");
    driver
        .frames
        .lock()
        .unwrap()
        .push(r#"{"jsonrpc":"2.0","id":78,"method":"unsupported","params":{}}"#.to_string());
    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let requester = queued_request(cancel.unwrap());

    let event = driver
        .settle(PROMPT_ID, Instant::now() + Duration::from_secs(2))
        .unwrap();
    let request = requester.join().unwrap();
    let frames = admitted.lock().unwrap().clone();
    let (end, _) = driver.finish(false);

    assert!(matches!(event, SettleEvent::Cancelled));
    assert_eq!(request, Ok(AcpCancelAck::Sent));
    assert_eq!(frames, ["session/cancel"]);
    assert!(!end.exit.timed_out);
    assert_eq!(unsafe { kill(driver.pid, 0) }, -1);
}

#[test]
fn a_captured_response_wins_over_a_poisoned_best_effort_reply() {
    let dir = scratch("acp-response-before-poisoned-reply");
    let inv = agent(&dir, "sleep 15");
    let mut driver = Driver::spawn(&inv, &[]).unwrap();
    driver.activate_session("ses_fake");
    register_primary_response(&mut driver);
    let oversized_method = "m".repeat(2 * 1024 * 1024);
    let request = json!({
        "jsonrpc": "2.0",
        "id": 71,
        "method": oversized_method,
        "params": {}
    });
    driver.frames.lock().unwrap().push(request.to_string());
    let frames = Arc::clone(&driver.frames);
    let responder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        frames
            .lock()
            .unwrap()
            .push(r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}"#.to_string());
    });

    let started = Instant::now();
    let event = driver
        .settle(PROMPT_ID, Instant::now() + Duration::from_millis(350))
        .expect("the already-captured prompt response wins");
    responder.join().unwrap();
    assert!(matches!(event, SettleEvent::Response(_)));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the poisoned best-effort reply remained unbounded"
    );
    assert!(driver.stdin.is_poisoned());
    let (end, _) = driver.finish(false);
    assert_eq!(end.exit.code, None);
    assert_eq!(end.exit.signal, Some(SIGKILL));
    assert!(!end.exit.timed_out);
    assert_eq!(
        unsafe { kill(driver.pid, 0) },
        -1,
        "the child survived response settlement with poisoned stdin"
    );
}

#[test]
fn a_poisoned_writer_preserves_an_already_observed_child_exit() {
    let dir = scratch("acp-poisoned-writer-observed-exit");
    let exit_gate = dir.join("exit-now");
    let inv = agent(
        &dir,
        &format!(
            "while [ ! -e '{}' ]; do sleep 0.01; done\nexit 7",
            exit_gate.display()
        ),
    );
    let mut driver = Driver::spawn(&inv, &[]).unwrap();
    driver.activate_session("ses_fake");
    register_primary_response(&mut driver);
    driver.frames.lock().unwrap().push(
        json!({
            "jsonrpc": "2.0",
            "id": 73,
            "method": "m".repeat(2 * 1024 * 1024),
            "params": {}
        })
        .to_string(),
    );
    let frames = Arc::clone(&driver.frames);
    let responder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        frames
            .lock()
            .unwrap()
            .push(r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}"#.to_string());
        std::fs::write(exit_gate, b"exit").unwrap();
    });

    let event = driver
        .settle(PROMPT_ID, Instant::now() + Duration::from_millis(350))
        .expect("the captured response wins the poisoned reply write");
    responder.join().unwrap();
    assert!(matches!(event, SettleEvent::Response(_)));
    assert!(driver.stdin.is_poisoned());
    wait_for(
        "the poisoned writer's child exit 7",
        || matches!(driver.child.try_wait(), Ok(Some(status)) if status.code() == Some(7)),
    );

    let (end, _) = driver.finish(false);
    assert_eq!(end.exit.code, Some(7));
    assert_eq!(end.exit.signal, None);
    assert!(!end.exit.timed_out);
}

#[test]
fn a_captured_response_is_classified_before_later_client_requests() {
    let dir = scratch("acp-terminal-response-before-request");
    let inv = agent(&dir, "sleep 15");
    let mut driver = Driver::spawn(&inv, &[]).unwrap();
    driver.activate_session("ses_fake");
    register_primary_response(&mut driver);
    let oversized_method = "m".repeat(2 * 1024 * 1024);
    driver.frames.lock().unwrap().extend([
        r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}"#.to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": 72,
            "method": oversized_method,
            "params": {}
        })
        .to_string(),
    ]);

    let started = Instant::now();
    let event = driver
        .settle(PROMPT_ID, Instant::now() + Duration::from_secs(2))
        .unwrap();
    assert!(matches!(event, SettleEvent::Response(_)));
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "a later client request delayed an already-captured terminal response"
    );
    assert!(
        !driver.stdin.is_poisoned(),
        "the driver wrote a later request reply after the response was terminal"
    );
    let _ = driver.finish(false);
}

#[test]
fn an_expired_deadline_is_classified_before_pending_request_replies() {
    let dir = scratch("acp-deadline-before-request-reply");
    let inv = agent(&dir, "sleep 15");
    let reply_started = Arc::new(AtomicBool::new(false));
    let reply_probe = Arc::clone(&reply_started);
    let mut driver = Driver::spawn_with_io(
        &inv,
        &[],
        move |_, stdin| {
            StdinWriter::start_with_serialization_hook(stdin, move |_| {
                reply_probe.store(true, Ordering::Release);
            })
        },
        start_stdout_reader,
        Drain::try_start,
    )
    .unwrap();
    driver.activate_session("ses_fake");
    driver.frames.lock().unwrap().push(
        json!({
            "jsonrpc": "2.0",
            "id": 74,
            "method": "m".repeat(2 * 1024 * 1024),
            "params": {}
        })
        .to_string(),
    );
    assert!(
        matches!(driver.child.try_wait(), Ok(None)),
        "the ordering oracle requires a live child"
    );

    let event = driver.settle(PROMPT_ID, Instant::now());
    let reply_started = reply_started.load(Ordering::Acquire);
    let (end, _) = driver.finish(true);

    match event {
        Ok(SettleEvent::Deadline) => {}
        Ok(_) => panic!("an already-expired deadline was not terminal"),
        Err(error) => panic!("an expired deadline was misclassified as {error:?}"),
    }
    assert!(end.exit.timed_out);
    assert!(
        !reply_started,
        "the driver admitted a pending client reply after the deadline"
    );
    assert_eq!(
        unsafe { kill(driver.pid, 0) },
        -1,
        "the deadline-ordering child survived teardown"
    );
}

#[test]
fn a_live_turn_flushes_one_semantic_cancel_before_teardown() {
    let dir = scratch("acp-semantic-cancel");
    let wire = dir.join("cancel.jsonl");
    let script = format!(
        r#"read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
read cancel
printf '%s\n' "$cancel" > '{wire}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"cancelled"}}}}'
read extra
if [ -n "$extra" ]; then printf '%s\n' "$extra" >> '{wire}'; fi"#,
        wire = wire.display(),
    );
    let inv = agent(&dir, &script);
    let got = run_with_queued_cancel(&inv, Duration::from_secs(2), |_| true);

    assert_eq!(got.request, Ok(AcpCancelAck::Sent));
    assert_eq!(got.outcome, AcpTurnOutcome::Cancelled);
    assert_eq!(
        std::fs::read_to_string(&wire)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [acp::cancel_notification("ses_fake").to_string()]
    );
    assert!(
        got.run.stdout.contains(r#""stopReason":"cancelled""#),
        "{}",
        got.run.stdout
    );
    assert!(
        !got.run.exit.timed_out,
        "external cancellation is not expiry"
    );
    assert_eq!(
        unsafe { kill(got.pid, 0) },
        -1,
        "ACP child {} was not reaped",
        got.pid
    );
}

#[test]
fn an_external_cancel_grace_does_not_swallow_a_client_reply_failure() {
    grace_reply_failure_scenario(GraceTrigger::External);
}

#[test]
fn a_deadline_cancel_grace_does_not_swallow_a_client_reply_failure() {
    grace_reply_failure_scenario(GraceTrigger::Deadline);
}

#[test]
fn a_cancel_write_failure_remains_indeterminate_after_control_closes() {
    let dir = scratch("acp-cancel-broken-pipe");
    let closed = dir.join("stdin-closed");
    let script = format!(
        r#"read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
exec 0<&-
printf closed > '{closed}'
sleep 15"#,
        closed = closed.display(),
    );
    let inv = agent(&dir, &script);
    let pid = Cell::new(None);
    let mut requester = None;

    let error = run_acp_child_controlled(
        spec(&inv, Duration::from_secs(3), &|child| pid.set(Some(child))),
        |cancel| {
            wait_for("the child to close its stdin read end", || closed.exists());
            requester = Some(queued_request(cancel));
        },
    )
    .expect_err("the cancel write must retain its typed driver error");
    match error {
        AcpChildError::Unwritable { step, source } => {
            assert_eq!(step, "session/cancel");
            assert_eq!(source.kind(), std::io::ErrorKind::BrokenPipe);
        }
        other => panic!("expected a typed session/cancel write error, got {other:?}"),
    }
    assert_eq!(
        requester.unwrap().join().unwrap(),
        Err(AcpCancelError::Indeterminate)
    );
    assert_eq!(
        unsafe { kill(pid.get().unwrap(), 0) },
        -1,
        "the ACP child was not reaped after the cancel write failed"
    );
}

#[test]
fn unwritable_error_reports_indeterminate_full_frame_delivery() {
    let error = AcpChildError::Unwritable {
        step: "session/cancel",
        source: std::io::Error::new(std::io::ErrorKind::TimedOut, "bounded acknowledgement"),
    };
    let message = error.to_string();
    assert!(
        message.contains("could not confirm complete delivery"),
        "{message}"
    );
    assert!(
        message.contains("may have been partially or fully delivered"),
        "{message}"
    );
}

#[test]
fn a_failed_registered_write_burns_its_id_without_leaving_it_outstanding() {
    let dir = scratch("acp-failed-registered-request");
    let closed = dir.join("stdin-closed");
    let inv = Invocation {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            format!(
                "exec 0<&-; printf closed > '{}'; exec sleep 15",
                closed.display()
            ),
        ],
        clear_env: false,
        env: vec![],
        pin: None,
        cwd: dir.to_path_buf(),
        model: None,
    };
    let mut driver = Driver::spawn(&inv, &[]).expect("the response-ledger fixture starts");
    let pid = driver.pid;
    wait_for("the child to close its stdin read end", || closed.exists());

    let error = driver
        .send_request(
            acp::prompt_request(PROMPT_ID, "ses_fake", "cannot arrive"),
            "session/prompt",
            Instant::now() + Duration::from_secs(1),
        )
        .expect_err("the registered request cannot be confirmed on a closed pipe");

    assert!(
        matches!(
            &error,
            AcpChildError::Unwritable {
                step: "session/prompt",
                source,
            } if source.kind() == std::io::ErrorKind::BrokenPipe
        ),
        "the real closed pipe must fail as BrokenPipe: {error:?}"
    );
    driver
        .responses
        .capture(usize::MAX, PROMPT_ID, "late-response".into());
    assert_eq!(
        driver.responses.take(PROMPT_ID),
        None,
        "a late response settled the failed registered write"
    );
    assert!(
        !driver.responses.register(PROMPT_ID, 0),
        "the failed registered write made its id reusable"
    );
    assert_eq!(
        unsafe { kill(pid, 0) },
        -1,
        "the failed-write child is reaped"
    );
}

#[test]
fn a_queued_cancel_cannot_replace_an_already_exited_agent() {
    let dir = scratch("acp-cancel-after-exit");
    let inv = agent(&dir, "exit 7");
    let mut driver = Driver::spawn(&inv, &[]).unwrap();
    driver.activate_session("ses_fake");
    wait_for(
        "the driver to observe the exact terminal status",
        || matches!(driver.child.try_wait(), Ok(Some(status)) if status.code() == Some(7)),
    );

    let mut cancel = None;
    driver.publish_cancel(|handle| cancel = Some(handle));
    let requester = queued_request(cancel.unwrap());
    let event = driver
        .settle(PROMPT_ID, Instant::now() + Duration::from_secs(1))
        .unwrap();
    assert!(matches!(event, SettleEvent::AgentExited));
    assert_eq!(requester.join().unwrap(), Err(AcpCancelError::Stale));
    let (end, _) = driver.finish(false);
    assert_eq!(end.exit.code, Some(7));
    assert!(!end.exit.timed_out);
    assert_eq!(
        unsafe { kill(driver.pid, 0) },
        -1,
        "ACP child {} was not reaped",
        driver.pid
    );
}

#[test]
fn an_exited_agent_with_a_pending_request_is_not_reported_as_unwritable() {
    let dir = scratch("acp-request-then-exit");
    let inv = Invocation {
        program: "sh".into(),
        args: vec![
            "-c".into(),
            r#"printf '%s\n' '{"jsonrpc":"2.0","id":91,"method":"unsupported","params":{}}'
exit 7"#
                .into(),
        ],
        clear_env: false,
        env: vec![],
        pin: None,
        cwd: dir.to_path_buf(),
        model: None,
    };
    let mut driver = Driver::spawn(&inv, &[]).unwrap();
    wait_for("the request and exact child exit 7", || {
        let request_arrived = driver
            .frames
            .lock()
            .expect("frame sink")
            .iter()
            .any(|frame| frame.contains(r#""id":91"#));
        let exited =
            matches!(driver.child.try_wait(), Ok(Some(status)) if status.code() == Some(7));
        request_arrived && exited
    });

    let event = driver
        .settle(PROMPT_ID, Instant::now() + Duration::from_secs(1))
        .expect("an already-dead agent is terminal, not an unwritable live turn");
    assert!(matches!(event, SettleEvent::AgentExited));
    let (end, _) = driver.finish(false);
    assert_eq!(end.exit.code, Some(7));
    assert_eq!(end.exit.signal, None);
    assert!(!end.exit.timed_out);
}

#[test]
fn a_queued_cancel_cannot_replace_an_expired_deadline() {
    let dir = scratch("acp-cancel-after-deadline");
    let wire = dir.join("cancel.jsonl");
    let script = format!(
        r#"read init
printf '%s\n' '{HELLO}'
read new
printf '%s\n' '{OPENED}'
read prompt
read cancel
printf '%s\n' "$cancel" > '{wire}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"cancelled"}}}}'
sleep 15"#,
        wire = wire.display(),
    );
    let inv = agent(&dir, &script);
    let bound = Duration::from_secs(1);
    let got = run_with_queued_cancel(&inv, bound, |started| started.elapsed() >= bound);

    assert_eq!(got.outcome, AcpTurnOutcome::TimedOut);
    assert!(got.run.exit.timed_out);
    assert_eq!(got.request, Err(AcpCancelError::Stale));
    assert_eq!(
        std::fs::read_to_string(&wire)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [acp::cancel_notification("ses_fake").to_string()],
        "deadline emits only its existing timeout cancellation"
    );
}

#[test]
fn recovery_eligibility_that_crosses_the_original_deadline_sends_no_prompt_and_times_out() {
    let dir = scratch("acp-recovery-eligibility-deadline");
    let wire = dir.join("wire.jsonl");
    let script = format!(
        r#"read init
printf '%s\n' "$init" >> '{wire}'
printf '%s\n' '{HELLO}'
read new
printf '%s\n' "$new" >> '{wire}'
printf '%s\n' '{OPENED}'
read prompt
printf '%s\n' "$prompt" >> '{wire}'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
while IFS= read -r frame; do
  printf '%s\n' "$frame" >> '{wire}'
done"#,
        wire = wire.display(),
    );
    let inv = agent(&dir, &script);
    let bound = Duration::from_secs(1);
    let after_deadline = Duration::from_millis(100);
    let started = Cell::new(None);
    let predicate_returned = Cell::new(None);
    let live_before_wait = Cell::new(false);
    let live_after_wait = Cell::new(false);
    let eligibility_transcript = RefCell::new(String::new());
    let eligible = |transcript: &str| {
        eligibility_transcript.replace(transcript.to_string());
        let (leader, started_at) = started
            .get()
            .expect("the child start is published before recovery eligibility");
        live_before_wait.set(unsafe { kill(leader, 0) } == 0);
        let release_at = started_at + bound + after_deadline;
        while Instant::now() < release_at {
            std::thread::sleep(Duration::from_millis(5));
        }
        live_after_wait.set(unsafe { kill(leader, 0) } == 0);
        predicate_returned.set(Some(Instant::now()));
        true
    };
    let cancel = RefCell::new(None);

    let result = run_acp_child_controlled_with_recovery(
        spec(&inv, bound, &|pid| started.set(Some((pid, Instant::now())))),
        AcpRecovery::new("report now", &eligible),
        |handle| {
            cancel.replace(Some(handle));
        },
    );
    drop(cancel.into_inner());

    let (leader, started_at) = started.get().expect("the fake child started");
    let leader_gone = process_gone_within(leader, Duration::from_secs(1));
    if !leader_gone {
        kill_process_tree(leader);
        unsafe {
            kill(leader, SIGKILL);
            let mut status = 0;
            waitpid(leader, &mut status, 0);
        }
    }
    assert!(leader_gone, "the deadline-crossing child survived teardown");
    assert!(
        live_before_wait.get() && live_after_wait.get(),
        "the child must stay live throughout blocked eligibility"
    );
    assert!(
        predicate_returned
            .get()
            .expect("the eligibility predicate returned")
            >= started_at + bound,
        "eligibility must return after the original absolute deadline"
    );

    let transcript = eligibility_transcript.into_inner();
    let frames = transcript
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect::<Vec<_>>();
    let primary = frames
        .iter()
        .find(|frame| frame.get("id").and_then(Value::as_u64) == Some(PROMPT_ID))
        .expect("the predicate sees the exact primary response");
    assert_eq!(
        primary,
        &json!({"jsonrpc": "2.0", "id": PROMPT_ID, "result": {"stopReason": "end_turn"}})
    );
    assert!(
        !transcript.contains("marion_report"),
        "the primary transcript must contain no report attempt"
    );

    let requests = std::fs::read_to_string(&wire)
        .expect("the fake records every request admitted to its stdin")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("recorded request is JSON"))
        .collect::<Vec<_>>();
    let prompt_ids = requests
        .iter()
        .filter(|frame| frame.get("method").and_then(Value::as_str) == Some("session/prompt"))
        .map(|frame| frame.get("id").and_then(Value::as_u64))
        .collect::<Vec<_>>();
    assert_eq!(
        prompt_ids,
        [Some(PROMPT_ID)],
        "no recovery prompt may be admitted after the original deadline"
    );

    let (run, outcome) = result.unwrap_or_else(|error| {
        panic!("expired recovery eligibility must take the normal timeout path, got {error:?}")
    });
    assert_eq!(outcome, AcpTurnOutcome::TimedOut);
    assert!(run.exit.timed_out);
}

#[test]
fn a_blocked_deadline_cancel_terminates_without_resetting_grace() {
    let _stress = real_pipe_stress_guard();
    if std::env::var_os(BLOCKED_DEADLINE_CANCEL_CHILD).is_none() {
        assert_eq!(
            DEADLINE_CANCEL_WATCHDOG_BUDGET,
            DEADLINE_CANCEL_COMPLETION_CEILING + BLOCKED_WATCHDOG_MARGIN
        );
        assert!(DEADLINE_CANCEL_WATCHDOG_BUDGET < BLOCKED_FIXTURE_SELF_DESTRUCT);
        let test_name = std::thread::current()
            .name()
            .expect("the Rust test harness names its worker")
            .to_string();
        let run = run_blocked_writer_watchdog(
            &test_name,
            BLOCKED_DEADLINE_CANCEL_CHILD,
            DEADLINE_CANCEL_WATCHDOG_BUDGET,
            false,
        );
        assert!(
            !run.timed_out,
            "deadline-cancel child exceeded its {DEADLINE_CANCEL_WATCHDOG_BUDGET:?} watchdog"
        );
        assert!(
            run.inner_pid.is_some(),
            "the deadline-cancel pid was not published"
        );
        assert!(
            run.inner_reaped,
            "the deadline-cancel owner did not prove reap: {}\nstatus: {}\nstdout:\n{}\nstderr:\n{}",
            run.marker_diagnostic, run.status, run.stdout, run.stderr
        );
        assert!(
            run.status.success(),
            "deadline-cancel child test failed: {}\nstdout:\n{}\nstderr:\n{}",
            run.status,
            run.stdout,
            run.stderr
        );
        return;
    }

    let dir = scratch("acp-blocked-deadline-cancel");
    let opened = dir.join("opened.json");
    let session = "s".repeat(2 * 1024 * 1024);
    std::fs::write(
        &opened,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"sessionId": session}
        })
        .to_string(),
    )
    .unwrap();
    let prompt_bytes = acp::prompt_request(PROMPT_ID, &session, "call marion's report tool")
        .to_string()
        .len()
        + 1;
    let consumed = prompt_bytes - 4096;
    let inv = agent(
        &dir,
        &format!(
            "read init\nprintf '%s\\n' '{HELLO}'\nread new\ncat '{}'\nprintf '\\n'\n\
             dd bs={consumed} count=1 iflag=fullblock of=/dev/null 2>/dev/null\nsleep 15",
            opened.display(),
        ),
    );
    let pid = Cell::new(None);
    let started = Instant::now();
    let result = run_acp_child_controlled(
        spec(&inv, DEADLINE_CANCEL_TURN_BUDGET, &|child| {
            pid.set(Some(child));
            publish_blocked_pid(BLOCKED_WRITER_PID_FILE, child);
        }),
        |_| {},
    );

    let pid = pid.get().expect("the deadline-cancel child was started");
    let child_gone = unsafe { kill(pid, 0) } == -1;
    if child_gone {
        publish_blocked_pid(BLOCKED_WRITER_REAP_FILE, pid);
    }
    assert!(
        child_gone,
        "the child survived the poisoned deadline-cancel write"
    );
    let (run, outcome) =
        result.expect("deadline cancellation still returns the bounded transcript");

    assert_eq!(outcome, AcpTurnOutcome::TimedOut);
    assert!(run.exit.timed_out);
    assert!(DEADLINE_CANCEL_COMPLETION_CEILING < BLOCKED_FIXTURE_SELF_DESTRUCT);
    assert!(
        started.elapsed() < DEADLINE_CANCEL_COMPLETION_CEILING,
        "a poisoned deadline cancel consumed a fresh grace period"
    );
}

#[test]
fn an_expired_queued_cancel_is_abandoned_without_a_wire_write() {
    let dir = scratch("acp-expired-queued-cancel");
    let inv = agent(&dir, "sleep 15");
    let write_started = Arc::new(AtomicBool::new(false));
    let write_probe = Arc::clone(&write_started);
    let mut driver = Driver::spawn_with_io(
        &inv,
        &[],
        move |_, stdin| {
            StdinWriter::start_with_serialization_hook(stdin, move |_| {
                write_probe.store(true, Ordering::Release);
            })
        },
        start_stdout_reader,
        Drain::try_start,
    )
    .unwrap();
    driver.activate_session("ses_fake");
    let mut requester = None;
    driver.publish_cancel(|cancel| {
        requester = Some(queued_timed_request(cancel));
    });

    let (request, _) = requester.unwrap().join().unwrap();
    assert_eq!(request, Err(AcpCancelError::AckTimeout));
    let event = driver
        .settle(PROMPT_ID, Instant::now() + Duration::from_millis(100))
        .unwrap();
    let write_started = write_started.load(Ordering::Acquire);
    let (end, _) = driver.finish(true);

    assert!(matches!(event, SettleEvent::Deadline));
    assert!(end.exit.timed_out);
    assert!(
        !write_started,
        "an already-abandoned cancellation reached the wire"
    );
    assert_eq!(
        unsafe { kill(driver.pid, 0) },
        -1,
        "the expired-cancel child survived teardown"
    );
}

#[test]
fn an_agent_exit_is_not_reported_as_a_deadline() {
    let dir = scratch("acp-agent-exit");
    let inv = agent(
        &dir,
        &format!(
            "read init\nprintf '%s\\n' '{HELLO}'\nread new\nprintf '%s\\n' \
             '{OPENED}'\nread prompt\nexit 7"
        ),
    );
    let (run, outcome) =
        run_acp_child_controlled(spec(&inv, Duration::from_secs(5), &|_| {}), |_| {})
            .expect("a child exit still returns the transcript collected so far");

    assert_eq!(outcome, AcpTurnOutcome::AgentExited);
    assert_eq!(run.exit.code, Some(7));
    assert!(!run.exit.timed_out);
}

#[test]
fn public_run_keeps_the_legacy_unanswered_exit_attribution() {
    let dir = scratch("acp-public-agent-exit");
    let inv = agent(
        &dir,
        &format!(
            "read init\nprintf '%s\\n' '{HELLO}'\nread new\nprintf '%s\\n' \
             '{OPENED}'\nread prompt\nexit 7"
        ),
    );
    let run = run_acp_child(spec(&inv, Duration::from_secs(5), &|_| {}))
        .expect("the public driver retains the unanswered transcript");

    assert_eq!(run.exit.code, None);
    assert_eq!(run.exit.signal, Some(SIGINT));
    assert!(
        run.exit.timed_out,
        "the legacy public contract attributes every unanswered turn to marion's cutoff"
    );
}

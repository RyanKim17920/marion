use super::*;

#[test]
fn serialization_is_owned_by_the_bounded_writer_thread() {
    let _stress = real_pipe_stress_guard();
    let dir = scratch("acp-gated-serialization");
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg("sleep 15")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.process_group(0);
    let mut child = command.spawn().unwrap();
    let pid = child.id() as i32;
    let (entered, serialization_started) = sync_channel(1);
    let (release_serialization, release) = sync_channel(1);
    let mut writer = StdinWriter::start_with_serialization_hook(
        child.stdin.take().expect("stdin was piped"),
        move |_| {
            let _ = entered.try_send(());
            let _ = release.recv_timeout(Duration::from_secs(3));
        },
    )
    .unwrap();
    let releaser = std::thread::spawn(move || {
        serialization_started
            .recv_timeout(Duration::from_secs(1))
            .expect("serialization reached its deterministic gate");
        std::thread::sleep(Duration::from_secs(2));
        let _ = release_serialization.try_send(());
    });
    let frame = json!({ "payload": "x".repeat(4 * 1024 * 1024) });
    let started = Instant::now();
    let result = writer.write(frame, Instant::now() + Duration::from_millis(500));
    let elapsed = started.elapsed();

    writer.close();
    kill_process_tree(pid);
    let _ = child.kill();
    let _ = child.wait();
    kill_process_tree(pid);
    writer.finish_after_reap();
    releaser.join().unwrap();

    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    assert!(
        elapsed < Duration::from_millis(1_500),
        "driver-side JSON serialization escaped the 500 ms write deadline: {elapsed:?}"
    );
    assert_eq!(
        unsafe { kill(pid, 0) },
        -1,
        "serialization test leaked {pid}"
    );
}

#[cfg(unix)]
use std::path::Path;

#[cfg(unix)]
use super::{REPORT_RECOVERY_NARRATIVE, TREE_BOUND};

#[derive(Clone, Copy)]
pub(super) enum ReportRecoveryReply {
    Report,
    Decline,
}

#[cfg(unix)]
pub(super) fn retained_fifo(path: &Path) -> std::fs::File {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path_bytes = CString::new(path.as_os_str().as_bytes()).expect("a FIFO path has no NUL");
    let made = unsafe { libc::mkfifo(path_bytes.as_ptr(), 0o600) };
    assert!(
        made == 0,
        "cannot create {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .expect("the retained O_RDWR FIFO opens")
}

#[cfg(unix)]
pub(super) fn fifo_line(file: &mut std::fs::File, step: &str) -> String {
    use std::io::BufRead;
    use std::os::fd::AsRawFd;
    let mut ready = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    assert_eq!(
        unsafe { libc::poll(&mut ready, 1, TREE_BOUND.as_millis() as i32) },
        1,
        "timed out waiting for fake OpenCode: {step}"
    );
    let mut line = String::new();
    let read = std::io::BufReader::new(file).read_line(&mut line).unwrap();
    assert!(
        read > 0,
        "fake OpenCode closed its witness FIFO before {step}"
    );
    line.trim_end().to_string()
}

#[cfg(unix)]
pub(super) fn fake_opencode(bin: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin).unwrap();
    let program = bin.join("opencode");
    let script = r#"#!/bin/sh
if [ "${1-}" = "--version" ]; then printf '%s\n' '@VERSION@'; exit 0; fi
IFS= read -r initialize_request || exit 21
printf 'initialize-waiting\n' > "$MARION_TEST_WITNESS_FIFO" || exit 22
IFS= read -r release_initialize < "$MARION_TEST_CONTROL_FIFO" || exit 23
printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"@VERSION@"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}'
IFS= read -r session_new || exit 24
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_live_refinement"}}'
IFS= read -r session_prompt || exit 25
printf 'prompt-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 26
IFS= read -r release_turn < "$MARION_TEST_CONTROL_FIFO" || exit 27
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
IFS= read -r shutdown || exit 0
"#
    .replace("@VERSION@", version);
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
pub(super) fn fake_report_recovery_opencode(bin: &Path, version: &str, reply: ReportRecoveryReply) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin).unwrap();
    let program = bin.join("opencode");
    let recovery_update = match reply {
        ReportRecoveryReply::Report => {
            r#"printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_report_recovery","update":{"sessionUpdate":"tool_call","toolCallId":"report-recovery-1","title":"marion_report","status":"pending","rawInput":{}}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_report_recovery","update":{"sessionUpdate":"tool_call_update","toolCallId":"report-recovery-1","title":"marion_report","status":"completed","rawInput":{"narrative":"@NARRATIVE@"}}}}'"#
        }
        ReportRecoveryReply::Decline => {
            r#"printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_report_recovery","update":{"sessionUpdate":"agent_message_chunk","messageId":"msg_report_declined","content":{"type":"text","text":"MARION_REPORT_DECLINED"}}}}'"#
        }
    };
    let script = r#"#!/bin/sh
if [ "${1-}" = "--version" ]; then printf '%s\n' '@VERSION@'; exit 0; fi
trap '' INT
printf '%s\n' "$$" > "$MARION_TEST_FAKE_PID" || exit 20
: > "$MARION_TEST_ACP_WIRE" || exit 21
IFS= read -r initialize_request || exit 22
printf '%s\n' "$initialize_request" >> "$MARION_TEST_ACP_WIRE" || exit 23
printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"@VERSION@"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}'
IFS= read -r session_new || exit 24
printf '%s\n' "$session_new" >> "$MARION_TEST_ACP_WIRE" || exit 25
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_report_recovery"}}'
IFS= read -r primary_prompt || exit 26
printf '%s\n' "$primary_prompt" >> "$MARION_TEST_ACP_WIRE" || exit 27
exec 3<&0 || exit 28
(
  IFS= read -r recovery_prompt <&3 || exit 0
  printf '%s\n' "$recovery_prompt" >> "$MARION_TEST_ACP_WIRE" || exit 29
  (
    if IFS= read -r after_recovery <&3; then
      printf '%s\n' "$after_recovery" >> "$MARION_TEST_ACP_WIRE" || exit 30
    else
      printf 'recovery-stdin-closed\n' > "$MARION_TEST_STDIN_WITNESS_FIFO" || exit 31
    fi
  ) &
  stdin_reader=$!
  printf 'recovery-prompt-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 30
  IFS= read -r release_recovery < "$MARION_TEST_RECOVERY_CONTROL_FIFO" || exit 31
  @RECOVERY_UPDATE@
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
  kill "$stdin_reader" 2>/dev/null || :
  wait "$stdin_reader" 2>/dev/null || :
) &
recovery_reader=$!
printf 'primary-prompt-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 33
IFS= read -r release_primary < "$MARION_TEST_CONTROL_FIFO" || exit 34
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
printf 'primary-response-sent\n' > "$MARION_TEST_RESPONSE_WITNESS_FIFO" || exit 35
wait "$recovery_reader"
IFS= read -r release_exit < "$MARION_TEST_EXIT_CONTROL_FIFO" || exit 0
"#
    .replace("@VERSION@", version)
    .replace("@RECOVERY_UPDATE@", recovery_update)
    .replace("@NARRATIVE@", REPORT_RECOVERY_NARRATIVE);
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
pub(super) fn fake_cancellable_opencode(bin: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin).unwrap();
    let program = bin.join("opencode");
    let script = r#"#!/bin/sh
if [ "${1-}" = "--version" ]; then printf '%s\n' '@VERSION@'; exit 0; fi
printf '%s\n' "$$" > "$MARION_TEST_FAKE_PID" || exit 21
IFS= read -r initialize_request || exit 22
printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"@VERSION@"},"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}'
IFS= read -r session_new || exit 23
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"ses_tree_cancel"}}'
IFS= read -r session_prompt || exit 24
printf 'prompt-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 25
IFS= read -r steer_request || exit 26
printf '%s\n' "$steer_request" > "$MARION_TEST_CANCEL_WIRE" || exit 27
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
printf 'steer-response-sent\n' > "$MARION_TEST_WITNESS_FIFO" || exit 28
IFS= read -r cancel_request || exit 29
printf '%s\n' "$cancel_request" >> "$MARION_TEST_CANCEL_WIRE" || exit 30
printf 'cancel-seen\n' > "$MARION_TEST_WITNESS_FIFO" || exit 31
IFS= read -r release_cancel < "$MARION_TEST_CONTROL_FIFO" || exit 32
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}'
if IFS= read -r final_frame; then
  printf '%s\n' "$final_frame" >> "$MARION_TEST_CANCEL_WIRE" || exit 33
fi
"#
    .replace("@VERSION@", version);
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

use std::io::Write;
use std::process::ChildStdin;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::Instant;

use serde_json::Value;

use super::WRITE_JOIN_BUDGET;

pub(super) struct WriteCommand {
    pub(super) frame: Value,
    pub(super) ack: SyncSender<std::io::Result<()>>,
}

/// The sole owner of the ACP child's stdin.
///
/// A dedicated thread is deliberately more portable than mutating pipe flags: every caller waits
/// on a bounded acknowledgement, and a timeout poisons the owner so a partially written JSON frame
/// can never be retried or followed by another frame.
pub(super) struct StdinWriter {
    pub(super) commands: Option<SyncSender<WriteCommand>>,
    pub(super) finished: Receiver<()>,
    pub(super) thread: Option<std::thread::JoinHandle<()>>,
    pub(super) poisoned: bool,
}

impl StdinWriter {
    pub(super) fn start(stdin: ChildStdin) -> std::io::Result<Self> {
        Self::start_with_serialization_hook(stdin, |_| {})
    }

    pub(super) fn start_with_serialization_hook(
        mut stdin: ChildStdin,
        mut hook: impl FnMut(&Value) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (commands, received) = sync_channel::<WriteCommand>(1);
        let (finished, completion) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("marion-acp-stdin".into())
            .spawn(move || {
                while let Ok(command) = received.recv() {
                    hook(&command.frame);
                    let result = serde_json::to_writer(&mut stdin, &command.frame)
                        .map_err(|source| {
                            std::io::Error::new(
                                source
                                    .io_error_kind()
                                    .unwrap_or(std::io::ErrorKind::InvalidData),
                                source,
                            )
                        })
                        .and_then(|()| stdin.write_all(b"\n"))
                        .and_then(|()| stdin.flush());
                    let failed = result.is_err();
                    let _ = command.ack.try_send(result);
                    if failed {
                        break;
                    }
                }
                let _ = finished.try_send(());
            })?;
        Ok(Self {
            commands: Some(commands),
            finished: completion,
            thread: Some(thread),
            poisoned: false,
        })
    }

    pub(super) fn write(&mut self, frame: Value, deadline: Instant) -> std::io::Result<()> {
        if self.poisoned {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "marion has poisoned the agent's stdin after an indeterminate write",
            ));
        }
        let Some(commands) = self.commands.as_ref() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "marion has already closed the agent's stdin",
            ));
        };

        let (ack, received) = sync_channel(1);
        match commands.try_send(WriteCommand { frame, ack }) {
            Ok(()) => {}
            Err(TrySendError::Disconnected(_)) => {
                self.poisoned = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "the ACP stdin writer has stopped",
                ));
            }
            Err(TrySendError::Full(_)) => {
                self.poisoned = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "the ACP stdin writer still owns an earlier frame",
                ));
            }
        }

        let budget = deadline.saturating_duration_since(Instant::now());
        match received.recv_timeout(budget) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(source)) => {
                self.poisoned = true;
                Err(source)
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.poisoned = true;
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "the ACP stdin writer stopped before acknowledging the frame",
                ))
            }
            Err(RecvTimeoutError::Timeout) => {
                self.poisoned = true;
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the ACP stdin write exceeded its wall-clock bound",
                ))
            }
        }
    }

    pub(super) fn close(&mut self) {
        self.commands.take();
    }

    pub(super) fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    /// Called only after the child and its group have been reaped, so closing the pipe's read end
    /// has already released any blocked operating-system write.
    pub(super) fn finish_after_reap(&mut self) {
        self.close();
        if self.thread.is_none() {
            return;
        }
        if self.finished.recv_timeout(WRITE_JOIN_BUDGET).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        } else {
            // Detaching is the bounded last resort. The child and process group are already gone,
            // so this thread owns no live process and cannot delay its reap.
            self.thread.take();
        }
    }
}

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{
    Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError, sync_channel,
};
use std::time::{Duration, Instant};

const IDLE: u8 = 0;
const PENDING: u8 = 1;
const EXECUTING: u8 = 2;
const ABANDONED: u8 = 3;
const SENT: u8 = 4;
const CLOSED: u8 = 5;
const ACK_BUDGET: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcpSteerAck {
    Sent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AcpSteerError {
    #[error("the ACP turn is no longer accepting an in-flight follow-up")]
    Stale,
    #[error(
        "the ACP driver did not begin the in-flight follow-up before the acknowledgement bound"
    )]
    AckTimeout,
    #[error(
        "the ACP driver began the in-flight follow-up but its acknowledgement was not observed"
    )]
    Indeterminate,
}

#[derive(Debug)]
pub(crate) struct AcpSteer {
    commands: SyncSender<SteerCommand>,
    state: Arc<AtomicU8>,
    #[cfg(test)]
    after_enqueue: Option<Arc<std::sync::Barrier>>,
}

impl AcpSteer {
    pub(crate) fn request(self, prompt: String) -> Result<AcpSteerAck, AcpSteerError> {
        let ack_deadline = Instant::now() + ACK_BUDGET;
        if self
            .state
            .compare_exchange(IDLE, PENDING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(AcpSteerError::Stale);
        }
        let (ack, received) = sync_channel(1);
        let command = SteerCommand {
            prompt,
            state: Arc::clone(&self.state),
            ack,
            ack_deadline,
        };
        match self.commands.try_send(command) {
            Ok(()) => {}
            Err(TrySendError::Disconnected(_)) => {
                self.state.store(CLOSED, Ordering::Release);
                return Err(AcpSteerError::Stale);
            }
            Err(TrySendError::Full(_)) => return Err(AcpSteerError::Stale),
        }
        #[cfg(test)]
        if let Some(gate) = &self.after_enqueue {
            gate.wait();
        }

        await_ack(&self.state, &received, ack_deadline)
    }

    #[cfg(test)]
    pub(crate) fn controlled_for_test(
        control: impl FnOnce(String) -> Option<AcpSteerAck> + Send + 'static,
    ) -> Self {
        let (commands, received) = sync_channel::<SteerCommand>(1);
        let state = Arc::new(AtomicU8::new(IDLE));
        std::thread::spawn(move || {
            let Ok(command) = received.recv() else {
                return;
            };
            if let Some(ack) = control(command.prompt) {
                command.state.store(SENT, Ordering::Release);
                let _ = command.ack.send(ack);
            } else {
                command.state.store(CLOSED, Ordering::Release);
            }
        });
        Self {
            commands,
            state,
            after_enqueue: None,
        }
    }

    #[cfg(test)]
    pub(super) fn probe(&self) -> SteerProbe {
        SteerProbe {
            state: Arc::clone(&self.state),
        }
    }

    #[cfg(test)]
    pub(super) fn gated_after_enqueue(mut self, gate: Arc<std::sync::Barrier>) -> Self {
        self.after_enqueue = Some(gate);
        self
    }
}

fn await_ack(
    state: &AtomicU8,
    received: &Receiver<AcpSteerAck>,
    ack_deadline: Instant,
) -> Result<AcpSteerAck, AcpSteerError> {
    match received.recv_timeout(ack_deadline.saturating_duration_since(Instant::now())) {
        Ok(ack) => Ok(ack),
        Err(RecvTimeoutError::Timeout)
            if state
                .compare_exchange(PENDING, ABANDONED, Ordering::AcqRel, Ordering::Acquire)
                .is_ok() =>
        {
            Err(AcpSteerError::AckTimeout)
        }
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => received
            .try_recv()
            .map_err(|_| match state.load(Ordering::Acquire) {
                ABANDONED => AcpSteerError::AckTimeout,
                EXECUTING | SENT => AcpSteerError::Indeterminate,
                _ => AcpSteerError::Stale,
            }),
    }
}

struct SteerCommand {
    prompt: String,
    state: Arc<AtomicU8>,
    ack: SyncSender<AcpSteerAck>,
    ack_deadline: Instant,
}

pub(super) struct SteerInbox {
    commands: Option<Receiver<SteerCommand>>,
    state: Arc<AtomicU8>,
}

impl SteerInbox {
    pub(super) fn pair() -> (Self, AcpSteer) {
        let (commands, received) = sync_channel(1);
        let state = Arc::new(AtomicU8::new(IDLE));
        (
            Self {
                commands: Some(received),
                state: Arc::clone(&state),
            },
            AcpSteer {
                commands,
                state,
                #[cfg(test)]
                after_enqueue: None,
            },
        )
    }

    pub(super) fn poll(&mut self) -> Option<SteerPermit> {
        let command = match self.commands.as_ref()?.try_recv() {
            Ok(command) => {
                self.commands.take();
                command
            }
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                self.commands.take();
                return None;
            }
        };
        if Instant::now() >= command.ack_deadline {
            let _ = command.state.compare_exchange(
                PENDING,
                ABANDONED,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            return None;
        }
        if command
            .state
            .compare_exchange(PENDING, EXECUTING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        Some(SteerPermit { command })
    }

    pub(super) fn reply_deadline(&self, turn_deadline: Instant) -> Instant {
        if self.commands.is_none() {
            return turn_deadline;
        }
        let step = Instant::now()
            .checked_add(ACK_BUDGET)
            .unwrap_or_else(|| Instant::now() + ACK_BUDGET / 2);
        step.min(turn_deadline)
    }
}

impl Drop for SteerInbox {
    fn drop(&mut self) {
        let _ = self
            .state
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                matches!(state, IDLE | PENDING | SENT).then_some(CLOSED)
            });
    }
}

pub(super) struct SteerPermit {
    command: SteerCommand,
}

impl SteerPermit {
    pub(super) fn prompt(&self) -> &str {
        &self.command.prompt
    }

    pub(super) fn wire_deadline(&self, turn_deadline: Instant) -> Instant {
        turn_deadline.min(self.command.ack_deadline)
    }

    pub(super) fn sent(self) {
        self.sent_after(|| {});
    }

    pub(super) fn close_stale(self) {
        self.command
            .state
            .compare_exchange(EXECUTING, CLOSED, Ordering::AcqRel, Ordering::Acquire)
            .expect("an executing follow-up remains owned until it is sent or closed");
    }

    fn sent_after<R>(self, after_transition: impl FnOnce() -> R) -> R {
        self.command
            .state
            .compare_exchange(EXECUTING, SENT, Ordering::AcqRel, Ordering::Acquire)
            .expect("an executing follow-up remains owned until its wire flush finishes");
        let result = after_transition();
        let _ = self.command.ack.try_send(AcpSteerAck::Sent);
        result
    }
}

#[cfg(test)]
pub(super) struct SteerProbe {
    state: Arc<AtomicU8>,
}

#[cfg(test)]
impl SteerProbe {
    pub(super) fn wait_until_pending(&self, deadline: Instant) -> bool {
        while self.state.load(Ordering::Acquire) != PENDING {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flushed_follow_up_is_never_stale_before_ack_enqueue() {
        let state = Arc::new(AtomicU8::new(EXECUTING));
        let (ack, received) = sync_channel(1);
        let permit = SteerPermit {
            command: SteerCommand {
                prompt: "follow up".into(),
                state: Arc::clone(&state),
                ack,
                ack_deadline: Instant::now() + ACK_BUDGET,
            },
        };

        let result = permit.sent_after(|| {
            assert_eq!(state.load(Ordering::Acquire), SENT);
            await_ack(&state, &received, Instant::now() + ACK_BUDGET)
        });

        assert_eq!(result, Err(AcpSteerError::Indeterminate));
        assert_eq!(received.try_recv(), Ok(AcpSteerAck::Sent));
    }
}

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

/// The driver flushed marion's semantic cancellation notification to the active ACP session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcpCancelAck {
    Sent,
}

/// Why a semantic cancellation request did not receive a definite acknowledgement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AcpCancelError {
    #[error("this ACP turn already has a cancellation request")]
    Duplicate,
    #[error("the ACP turn is no longer active")]
    Stale,
    #[error("the ACP driver did not begin cancellation before the acknowledgement bound")]
    AckTimeout,
    #[error("the ACP driver began cancellation but its acknowledgement was not observed")]
    Indeterminate,
}

/// One bounded, single-use request handle for an active ACP turn.
#[derive(Debug)]
pub(crate) struct AcpCancel {
    commands: SyncSender<CancelCommand>,
    state: Arc<AtomicU8>,
    #[cfg(test)]
    before_enqueue: Option<Arc<std::sync::Barrier>>,
}

impl AcpCancel {
    pub(crate) fn request(&self) -> Result<AcpCancelAck, AcpCancelError> {
        let ack_deadline = Instant::now() + ACK_BUDGET;
        match self
            .state
            .compare_exchange(IDLE, PENDING, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {}
            Err(CLOSED) => return Err(AcpCancelError::Stale),
            Err(_) => return Err(AcpCancelError::Duplicate),
        }
        #[cfg(test)]
        if let Some(gate) = &self.before_enqueue {
            gate.wait();
            gate.wait();
        }

        let state = Arc::clone(&self.state);
        let (ack, received) = sync_channel(1);
        let command = CancelCommand {
            state: Arc::clone(&state),
            ack,
            ack_deadline,
        };
        match self.commands.try_send(command) {
            Ok(()) => {}
            Err(TrySendError::Disconnected(_)) => {
                state.store(CLOSED, Ordering::Release);
                return Err(AcpCancelError::Stale);
            }
            Err(TrySendError::Full(_)) => return Err(AcpCancelError::Duplicate),
        }

        match received.recv_timeout(ack_deadline.saturating_duration_since(Instant::now())) {
            Ok(ack) => Ok(ack),
            Err(RecvTimeoutError::Disconnected) if state.load(Ordering::Acquire) == EXECUTING => {
                Err(AcpCancelError::Indeterminate)
            }
            Err(RecvTimeoutError::Disconnected) if state.load(Ordering::Acquire) == ABANDONED => {
                Err(AcpCancelError::AckTimeout)
            }
            Err(RecvTimeoutError::Disconnected) => Err(AcpCancelError::Stale),
            Err(RecvTimeoutError::Timeout)
                if state
                    .compare_exchange(PENDING, ABANDONED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok() =>
            {
                Err(AcpCancelError::AckTimeout)
            }
            Err(RecvTimeoutError::Timeout) if state.load(Ordering::Acquire) == ABANDONED => {
                Err(AcpCancelError::AckTimeout)
            }
            Err(RecvTimeoutError::Timeout) if state.load(Ordering::Acquire) == CLOSED => {
                Err(AcpCancelError::Stale)
            }
            Err(RecvTimeoutError::Timeout) => received
                .try_recv()
                .map_err(|_| AcpCancelError::Indeterminate),
        }
    }

    #[cfg(test)]
    pub(crate) fn controlled_for_test(
        control: impl FnOnce() -> Option<AcpCancelAck> + Send + 'static,
    ) -> Self {
        let (commands, received) = sync_channel::<CancelCommand>(1);
        let state = Arc::new(AtomicU8::new(IDLE));
        std::thread::spawn(move || {
            let Ok(command) = received.recv() else {
                return;
            };
            if let Some(ack) = control() {
                command.state.store(SENT, Ordering::Release);
                let _ = command.ack.send(ack);
            } else {
                command.state.store(CLOSED, Ordering::Release);
            }
        });
        Self {
            commands,
            state,
            before_enqueue: None,
        }
    }

    #[cfg(test)]
    pub(super) fn probe(&self) -> CancelProbe {
        CancelProbe {
            state: Arc::clone(&self.state),
        }
    }

    #[cfg(test)]
    pub(super) fn gated_before_enqueue(mut self, gate: Arc<std::sync::Barrier>) -> Self {
        self.before_enqueue = Some(gate);
        self
    }
}

struct CancelCommand {
    state: Arc<AtomicU8>,
    ack: SyncSender<AcpCancelAck>,
    ack_deadline: Instant,
}

pub(super) struct CancelInbox {
    commands: Option<Receiver<CancelCommand>>,
    state: Arc<AtomicU8>,
}

impl CancelInbox {
    pub(super) fn pair() -> (Self, AcpCancel) {
        let (commands, received) = sync_channel(1);
        let state = Arc::new(AtomicU8::new(IDLE));
        (
            Self {
                commands: Some(received),
                state: Arc::clone(&state),
            },
            AcpCancel {
                commands,
                state,
                #[cfg(test)]
                before_enqueue: None,
            },
        )
    }

    pub(super) fn poll(&mut self) -> Option<CancelPermit> {
        self.poll_at(Instant::now)
    }

    pub(super) fn has_pending_request(&self) -> bool {
        self.state.load(Ordering::Acquire) == PENDING
    }

    fn poll_at(&mut self, now: impl FnOnce() -> Instant) -> Option<CancelPermit> {
        let command = match self.commands.as_ref()?.try_recv() {
            Ok(command) => command,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                self.commands.take();
                return None;
            }
        };
        let now = now();
        if now >= command.ack_deadline {
            let _ = command.state.compare_exchange(
                PENDING,
                ABANDONED,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            self.commands.take();
            return None;
        }
        if command
            .state
            .compare_exchange(PENDING, EXECUTING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.commands.take();
            return None;
        }
        Some(CancelPermit { command })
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

impl Drop for CancelInbox {
    fn drop(&mut self) {
        let _ = self
            .state
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                matches!(state, IDLE | PENDING | SENT).then_some(CLOSED)
            });
    }
}

pub(super) struct CancelPermit {
    command: CancelCommand,
}

impl CancelPermit {
    pub(super) fn wire_deadline(&self, turn_deadline: Instant) -> Instant {
        turn_deadline.min(self.command.ack_deadline)
    }

    pub(super) fn sent(self) {
        self.command
            .state
            .compare_exchange(EXECUTING, SENT, Ordering::AcqRel, Ordering::Acquire)
            .expect("an executing cancel remains owned until its wire flush finishes");
        // Capacity one and nonblocking: a requester that stopped waiting cannot hold the process
        // driver hostage merely by dropping its receive end.
        let _ = self.command.ack.try_send(AcpCancelAck::Sent);
    }
}

#[cfg(test)]
pub(super) struct CancelProbe {
    state: Arc<AtomicU8>,
}

#[cfg(test)]
impl CancelProbe {
    pub(super) fn wait_until_pending(&self, deadline: Instant) -> bool {
        while self.state.load(Ordering::Acquire) != PENDING {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
        true
    }

    pub(super) fn is_abandoned(&self) -> bool {
        self.state.load(Ordering::Acquire) == ABANDONED
    }

    pub(super) fn is_executing(&self) -> bool {
        self.state.load(Ordering::Acquire) == EXECUTING
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued_command(
        ack_deadline: Instant,
    ) -> (CancelInbox, CancelProbe, SyncSender<CancelCommand>) {
        let (commands, received) = sync_channel(1);
        let probe_commands = commands.clone();
        let state = Arc::new(AtomicU8::new(PENDING));
        let (ack, _acknowledged) = sync_channel(1);
        assert!(
            commands
                .try_send(CancelCommand {
                    state: Arc::clone(&state),
                    ack,
                    ack_deadline,
                })
                .is_ok(),
            "the test command queue accepts its one command"
        );
        (
            CancelInbox {
                commands: Some(received),
                state: Arc::clone(&state),
            },
            CancelProbe { state },
            probe_commands,
        )
    }

    fn permit_by(inbox: &mut CancelInbox, deadline: Instant) -> CancelPermit {
        loop {
            if let Some(permit) = inbox.poll() {
                return permit;
            }
            assert!(
                Instant::now() < deadline,
                "the pending request did not receive an execution permit"
            );
            std::thread::yield_now();
        }
    }

    fn request_without_ack(
        execute: bool,
    ) -> (
        Result<AcpCancelAck, AcpCancelError>,
        Result<AcpCancelAck, AcpCancelError>,
    ) {
        let (mut inbox, cancel) = CancelInbox::pair();
        let probe = cancel.probe();
        std::thread::scope(|scope| {
            let requester = scope.spawn(|| cancel.request());
            assert!(
                probe.wait_until_pending(Instant::now() + ACK_BUDGET),
                "the cancellation request did not queue"
            );
            let permit = execute.then(|| permit_by(&mut inbox, Instant::now() + ACK_BUDGET));
            let duplicate = cancel.request();
            let request = requester.join().unwrap();
            if execute {
                assert!(probe.is_executing());
            } else {
                assert!(probe.is_abandoned());
                assert!(
                    inbox.poll().is_none(),
                    "an acknowledgement timeout must make a later wire write impossible"
                );
            }
            drop(permit);
            (request, duplicate)
        })
    }

    #[test]
    fn cancel_ack_timeout_linearizes_before_or_after_execution() {
        let (abandoned, pending_duplicate) = request_without_ack(false);
        assert_eq!(abandoned, Err(AcpCancelError::AckTimeout));
        assert_eq!(pending_duplicate, Err(AcpCancelError::Duplicate));

        let (executing, executing_duplicate) = request_without_ack(true);
        assert_eq!(executing, Err(AcpCancelError::Indeterminate));
        assert_eq!(executing_duplicate, Err(AcpCancelError::Duplicate));
    }

    #[test]
    fn poll_rechecks_expiry_after_dequeue_instead_of_trusting_a_stale_sample() {
        let expired_at = Instant::now();
        let before_deadline = expired_at
            .checked_sub(Duration::from_nanos(1))
            .expect("the monotonic clock has a preceding instant");
        let after_deadline = expired_at
            .checked_add(Duration::from_nanos(1))
            .expect("the monotonic clock has a following instant");
        let (mut inbox, probe, probe_commands) = queued_command(expired_at);
        let (probe_ack, _probe_acknowledged) = sync_channel(1);
        let probe_command = CancelCommand {
            state: Arc::new(AtomicU8::new(PENDING)),
            ack: probe_ack,
            ack_deadline: after_deadline,
        };

        assert!(
            inbox
                .poll_at(|| match probe_commands.try_send(probe_command) {
                    Ok(()) => after_deadline,
                    Err(TrySendError::Full(_)) => before_deadline,
                    Err(TrySendError::Disconnected(_)) => {
                        panic!("the cancellation inbox disconnected before its expiry sample")
                    }
                })
                .is_none()
        );
        assert!(probe.is_abandoned());
    }

    #[test]
    fn an_idle_poll_keeps_the_inbox_usable_for_a_later_request() {
        let (mut inbox, cancel) = CancelInbox::pair();
        assert!(inbox.poll().is_none());
        let probe = cancel.probe();
        std::thread::scope(|scope| {
            let requester = scope.spawn(|| cancel.request());
            assert!(
                probe.wait_until_pending(Instant::now() + ACK_BUDGET),
                "the cancellation request did not become pending"
            );
            permit_by(&mut inbox, Instant::now() + ACK_BUDGET).sent();
            assert_eq!(requester.join().unwrap(), Ok(AcpCancelAck::Sent));
        });
    }

    #[test]
    fn closing_an_idle_pending_or_sent_inbox_makes_the_handle_stale() {
        let (idle_inbox, idle_cancel) = CancelInbox::pair();
        drop(idle_inbox);
        assert_eq!(idle_cancel.request(), Err(AcpCancelError::Stale));

        let (pending_inbox, pending_cancel) = CancelInbox::pair();
        let pending_probe = pending_cancel.probe();
        std::thread::scope(|scope| {
            let requester = scope.spawn(|| pending_cancel.request());
            assert!(
                pending_probe.wait_until_pending(Instant::now() + ACK_BUDGET),
                "the pending cancellation request did not queue"
            );
            drop(pending_inbox);
            assert_eq!(requester.join().unwrap(), Err(AcpCancelError::Stale));
        });
        assert_eq!(pending_cancel.request(), Err(AcpCancelError::Stale));

        let (mut sent_inbox, sent_cancel) = CancelInbox::pair();
        let sent_probe = sent_cancel.probe();
        std::thread::scope(|scope| {
            let requester = scope.spawn(|| sent_cancel.request());
            assert!(
                sent_probe.wait_until_pending(Instant::now() + ACK_BUDGET),
                "the sent cancellation request did not queue"
            );
            permit_by(&mut sent_inbox, Instant::now() + ACK_BUDGET).sent();
            assert_eq!(requester.join().unwrap(), Ok(AcpCancelAck::Sent));
        });
        drop(sent_inbox);
        assert_eq!(sent_cancel.request(), Err(AcpCancelError::Stale));
    }

    #[test]
    fn closing_an_executing_inbox_preserves_an_indeterminate_result() {
        let (mut inbox, cancel) = CancelInbox::pair();
        let probe = cancel.probe();
        std::thread::scope(|scope| {
            let requester = scope.spawn(|| cancel.request());
            assert!(
                probe.wait_until_pending(Instant::now() + ACK_BUDGET),
                "the executing cancellation request did not queue"
            );
            let permit = permit_by(&mut inbox, Instant::now() + ACK_BUDGET);
            drop(inbox);
            drop(permit);
            assert_eq!(
                requester.join().unwrap(),
                Err(AcpCancelError::Indeterminate)
            );
        });
        assert_eq!(cancel.request(), Err(AcpCancelError::Duplicate));
    }
}

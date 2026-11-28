use std::{
    io,
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

/// Holds a deadline across native calls which cannot be interrupted safely.
/// Dropping the owner disarms the deadline without joining on the render thread.
pub(crate) struct StopWatchdog {
    _cancel: Sender<()>,
}

impl StopWatchdog {
    pub(crate) fn start(
        timeout: Duration,
        expired: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let deadline = Instant::now() + timeout;
        let (cancel, cancelled) = mpsc::channel();
        thread::Builder::new()
            .name("video-stop-watch".into())
            .spawn(move || {
                if cancelled.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    == Err(RecvTimeoutError::Timeout)
                {
                    expired();
                }
            })?;
        Ok(Self { _cancel: cancel })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_shutdown_fires_without_waiting_for_the_render_thread() {
        let (expired, event) = mpsc::channel();
        let _watch = StopWatchdog::start(Duration::from_millis(10), move || {
            expired.send(()).unwrap();
        })
        .unwrap();

        assert_eq!(event.recv_timeout(Duration::from_secs(2)), Ok(()));
    }

    #[test]
    fn completed_shutdown_disarms_the_timeout() {
        let (expired, event) = mpsc::channel();
        let watch = StopWatchdog::start(Duration::from_secs(5), move || {
            expired.send(()).unwrap();
        })
        .unwrap();
        drop(watch);

        // The watchdog releases the sender when it acknowledges cancellation.
        assert_eq!(
            event.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}

use std::{
    io,
    sync::mpsc::{self, RecvTimeoutError, SyncSender},
    time::{Duration, Instant},
};

/// Keeps monitoring active until the render owner's native resources are dropped.
pub(super) struct RenderProgress {
    sender: SyncSender<Instant>,
    report_interval: Duration,
    next_report: Instant,
}

impl RenderProgress {
    pub(super) fn watch(
        timeout: Duration,
        probe_interval: Duration,
        wake: impl Fn() + Send + 'static,
        expired: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Instant>(1);
        let started = Instant::now();
        std::thread::Builder::new()
            .name("render-watch".into())
            .spawn(move || {
                let mut deadline = started + timeout;
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    match receiver.recv_timeout(remaining.min(probe_interval)) {
                        Ok(progress) => deadline = progress + timeout,
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                            expired();
                            return;
                        }
                        Err(RecvTimeoutError::Timeout) => wake(),
                    }
                }
            })?;
        Ok(Self {
            sender,
            report_interval: probe_interval / 2,
            next_report: started,
        })
    }

    pub(super) fn report(&mut self) {
        let now = Instant::now();
        if now >= self.next_report {
            let _ = self.sender.try_send(now);
            self.next_report = now + self.report_interval;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsive_idle_owner_is_woken_and_keeps_its_deadline() {
        let (wake, wakes) = mpsc::channel();
        let (expired, event) = mpsc::channel();
        let mut progress = RenderProgress::watch(
            Duration::from_millis(100),
            Duration::from_millis(10),
            move || wake.send(()).unwrap(),
            move || expired.send(()).unwrap(),
        )
        .unwrap();

        for _ in 0..20 {
            wakes.recv_timeout(Duration::from_secs(2)).unwrap();
            progress.report();
            assert_eq!(event.try_recv(), Err(mpsc::TryRecvError::Empty));
        }
        drop(progress);
        assert_eq!(
            event.recv_timeout(Duration::from_secs(2)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn releasing_native_owners_disarms_the_deadline() {
        let (expired, event) = mpsc::channel();
        let progress = RenderProgress::watch(
            Duration::from_secs(5),
            Duration::from_secs(1),
            || {},
            move || expired.send(()).unwrap(),
        )
        .unwrap();
        drop(progress);

        assert_eq!(
            event.recv_timeout(Duration::from_secs(2)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn blocked_native_call_expires_without_render_thread_cooperation() {
        let (expired, event) = mpsc::channel();
        let _progress = RenderProgress::watch(
            Duration::from_millis(30),
            Duration::from_millis(5),
            || {},
            move || expired.send(()).unwrap(),
        )
        .unwrap();

        assert_eq!(event.recv_timeout(Duration::from_secs(2)), Ok(()));
    }
}

use super::{
    image::{ImageLease, SessionPermit, SharedBudget},
    namespace::{Launch, Process},
    pcm::PcmLease,
};
use std::{
    io::{self, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

type Reply = mpsc::SyncSender<io::Result<Arc<Process>>>;
/// This thread creates the native init and survives until that exact child is
/// reaped. PDEATHSIG therefore cannot fire when a caller's temporary thread exits.
pub(crate) struct Reaper {
    send: Option<mpsc::SyncSender<(Launch, Reply)>>,
    worker: Option<Worker>,
    worker_failed: bool,
    process: Option<Arc<Process>>,
    timeout_ms: u32,
    budget: SharedBudget,
    _lease: TransportLease,
    _permit: Arc<SessionPermit>,
}
#[derive(Clone)]
struct TransportLease {
    _image: Option<ImageLease>,
    _pcm: Option<PcmLease>,
}
pub(crate) struct Worker {
    thread: JoinHandle<()>,
    cleaned: Arc<AtomicBool>,
}
impl Worker {
    /// A thread can exit through unwind. Only the normal return path publishes
    /// cleanup, and even that must be followed by actual thread completion.
    pub(crate) fn cleanup_verified(&self) -> Option<bool> {
        self.thread
            .is_finished()
            .then(|| self.cleaned.load(Ordering::Acquire))
    }
}
struct Cleanup(Arc<Process>);
impl Drop for Cleanup {
    fn drop(&mut self) {
        self.0.reclaim();
    }
}
fn reap(launch: Launch, reply: Reply) {
    match Process::spawn(launch) {
        Ok(process) => {
            let process = Arc::new(process);
            let _cleanup = Cleanup(process.clone());
            if reply.send(Ok(process.clone())).is_err() {
                return;
            }
            loop {
                let progress = process.tick().and_then(|done| {
                    if !done {
                        process.wait()?;
                    }
                    Ok(done)
                });
                match progress {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(error) => {
                        let _ = writeln!(
                            std::io::stderr(),
                            "web host reaper: {error}; initiating cleanup"
                        );
                        process.stop(Duration::ZERO);
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        }
        Err(error) => {
            // After clone succeeds, Process::drop waits for pidfd-verified
            // reclamation before Process::spawn can return an error.
            let _ = reply.send(Err(error));
        }
    }
}
impl Reaper {
    pub(crate) fn start(
        image: Option<ImageLease>,
        pcm: Option<PcmLease>,
        budget: &SharedBudget,
    ) -> io::Result<Self> {
        let lease = TransportLease {
            _image: image,
            _pcm: pcm,
        };
        Self::start_with(lease, budget, |task| {
            thread::Builder::new().name("cef-reaper".into()).spawn(task)
        })
    }
    fn start_with(
        lease: TransportLease,
        budget: &SharedBudget,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<JoinHandle<()>>,
    ) -> io::Result<Self> {
        let permit = budget.reserve_session()?;
        let worker_lease = lease.clone();
        let worker_permit = permit.clone();
        let (send, receive) = mpsc::sync_channel::<(Launch, Reply)>(1);
        let cleaned = Arc::new(AtomicBool::new(false));
        let worker_cleaned = cleaned.clone();
        let worker = spawn(Box::new(move || {
            {
                // The cleanup guard is dropped before these reservations, including unwind.
                // Release the transport before making the session slot available.
                let _permit = worker_permit;
                let _lease = worker_lease;
                if let Ok((launch, reply)) = receive.recv() {
                    reap(launch, reply);
                }
            }
            worker_cleaned.store(true, Ordering::Release);
        }))?;
        Ok(Self {
            send: Some(send),
            worker: Some(Worker {
                thread: worker,
                cleaned,
            }),
            worker_failed: false,
            process: None,
            timeout_ms: 5000,
            budget: budget.clone(),
            _lease: lease,
            _permit: permit,
        })
    }
    pub(crate) fn take_worker(&mut self) -> Worker {
        self.worker.take().expect("new reaper worker")
    }
    pub(crate) fn restore_worker(&mut self, worker: Worker) {
        self.worker = Some(worker);
    }
    pub(crate) fn launch(&mut self, launch: Launch, timeout: Duration) -> io::Result<Arc<Process>> {
        let timeout_ms = u32::try_from(timeout.as_millis()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "CEF shutdown timeout exceeds u32 milliseconds",
            )
        })?;
        let (reply, receive) = mpsc::sync_channel(1);
        self.send
            .take()
            .ok_or_else(|| io::Error::other("reaper already launched"))?
            .send((launch, reply))
            .map_err(|_| io::Error::other("reaper stopped before launch"))?;
        let process = receive
            .recv()
            .map_err(|_| io::Error::other("reaper failed during launch"))??;
        self.timeout_ms = timeout_ms;
        self.process = Some(process.clone());
        Ok(process)
    }
    pub(crate) fn poll_verified(&mut self) -> io::Result<bool> {
        if self.worker_failed {
            return Err(reaper_failure());
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.thread.is_finished())
        {
            return Ok(false);
        }
        if let Some(worker) = self.worker.take() {
            // A panic payload can itself panic while being destroyed. Record
            // the failed proof before dropping the join result.
            let joined = worker.thread.join();
            self.worker_failed = joined.is_err();
            joined.map_err(|_| reaper_failure())?;
        }
        Ok(true)
    }
    pub(crate) fn cleanup_unverified(&self) -> bool {
        self.worker_failed
            || self
                .worker
                .as_ref()
                .is_some_and(|worker| worker.cleanup_verified() == Some(false))
    }
}

fn reaper_failure() -> io::Error {
    io::Error::other("CEF reaper panicked before verifying cleanup")
}
impl Drop for Reaper {
    fn drop(&mut self) {
        if let Some(process) = &self.process {
            process.stop(Duration::from_millis(
                self.budget.shutdown_timeout_ms(self.timeout_ms) as u64,
            ));
        }
        // Dropping an unlaunched sender wakes the thread without a child.
        self.send.take();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::ImagePool;
    use std::num::NonZeroUsize;
    fn image_lease(pool: &ImagePool) -> TransportLease {
        TransportLease {
            _image: Some(pool.lease()),
            _pcm: None,
        }
    }
    #[test]
    fn thread_creation_failure_has_no_child_and_releases_capacity() {
        let budget = SharedBudget::with_session_limit(4096, NonZeroUsize::new(1).unwrap());
        let pool = ImagePool::new(64, budget.clone()).unwrap();
        assert!(
            Reaper::start_with(image_lease(&pool), &budget, |_| Err(io::Error::other(
                "injected thread creation failure"
            )))
            .is_err()
        );
        assert_eq!(budget.sessions(), 0);
        assert_eq!(budget.used(), 448);
        assert_eq!(budget.cpu_used(), 448);
        drop(pool);
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn startup_error_proof_waits_for_actual_thread_exit() {
        use std::{os::fd::AsRawFd, os::unix::net::UnixStream, time::Instant};
        let budget = SharedBudget::default();
        let unrelated = budget.reserve_pcm(7).unwrap();
        let pool = ImagePool::new(64, budget.clone()).unwrap();
        let (_control, native_control) = UnixStream::pair().unwrap();
        let (_supervision, native_supervision) = UnixStream::pair().unwrap();
        let mut launch = Launch::new(
            &std::env::current_exe().unwrap(),
            native_control.as_raw_fd(),
            native_supervision.as_raw_fd(),
            pool.fd(),
        )
        .unwrap();
        launch.fault = Some((0, false));
        let observed = launch.observed.clone();
        let (ran_tx, ran_rx) = mpsc::sync_channel(1);
        let (exit_tx, exit_rx) = mpsc::sync_channel(1);
        let mut reaper = Reaper::start_with(image_lease(&pool), &budget, |task| {
            thread::Builder::new().spawn(move || {
                task();
                ran_tx.send(()).unwrap();
                exit_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            })
        })
        .unwrap();
        let worker = reaper.take_worker();
        assert!(reaper.launch(launch, Duration::from_secs(60)).is_err());
        drop(reaper);
        drop(pool);
        ran_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let pid = observed.load(Ordering::Acquire);
        assert_ne!(pid, 0);
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        assert_eq!(budget.cpu_used(), 7);
        assert_eq!(worker.cleanup_verified(), None);
        exit_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(verified) = worker.cleanup_verified() {
                assert!(verified);
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        worker.thread.join().unwrap();
        drop(unrelated);
    }
    #[test]
    fn startup_failure_and_unwind_reap_init_before_releasing_every_reservation() {
        use std::{
            os::fd::AsRawFd, os::unix::net::UnixStream, sync::atomic::Ordering, time::Instant,
        };
        for stage in 0..=5 {
            for panic in [false, true] {
                let budget = SharedBudget::default();
                let pool = ImagePool::new(64, budget.clone()).unwrap();
                let (control, native_control) = UnixStream::pair().unwrap();
                let (supervision, native_supervision) = UnixStream::pair().unwrap();
                use std::os::unix::fs::MetadataExt;
                let owned: Vec<_> = [
                    pool.fd(),
                    control.as_raw_fd(),
                    native_control.as_raw_fd(),
                    supervision.as_raw_fd(),
                    native_supervision.as_raw_fd(),
                ]
                .into_iter()
                .map(|fd| {
                    let metadata = std::fs::metadata(format!("/proc/self/fd/{fd}")).unwrap();
                    (metadata.dev(), metadata.ino())
                })
                .collect();
                let mut launch = Launch::new(
                    &std::env::current_exe().unwrap(),
                    native_control.as_raw_fd(),
                    native_supervision.as_raw_fd(),
                    pool.fd(),
                )
                .unwrap();
                launch.fault = Some((stage, panic));
                let observed = launch.observed.clone();
                let mut reaper = Reaper::start(Some(pool.lease()), None, &budget).unwrap();
                assert_eq!(budget.cpu_used(), 64 * 1024 * 1024 + 448);
                let before = Instant::now();
                assert!(reaper.launch(launch, Duration::from_secs(60)).is_err());
                assert!(
                    before.elapsed() < Duration::from_secs(3),
                    "unwind must not wait the normal timeout"
                );
                let deadline = Instant::now() + Duration::from_secs(3);
                let worker = reaper.worker.as_ref().unwrap();
                loop {
                    if let Some(verified) = worker.cleanup_verified() {
                        assert_eq!(verified, !panic);
                        break;
                    }
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(reaper.cleanup_unverified(), panic);
                if panic {
                    assert!(reaper.poll_verified().is_err());
                    assert!(reaper.cleanup_unverified());
                    assert!(reaper.poll_verified().is_err());
                } else {
                    assert!(reaper.poll_verified().unwrap());
                }
                let pid = observed.load(Ordering::Acquire);
                assert_ne!(pid, 0);
                assert!(
                    !std::path::Path::new(&format!("/proc/{pid}")).exists(),
                    "stage {stage} init {pid} remains"
                );
                drop(reaper);
                drop(pool);
                drop((control, native_control, supervision, native_supervision));
                assert_eq!(budget.cpu_used(), 0);
                assert_eq!(budget.used(), 0);
                assert_eq!(budget.sessions(), 0);
                for entry in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
                    if let Ok(metadata) = std::fs::metadata(entry.path()) {
                        assert!(
                            !owned.contains(&(metadata.dev(), metadata.ino())),
                            "owned FD remains at {:?}",
                            entry.path()
                        );
                    }
                }
                eprintln!(
                    "startup stage={stage} panic={panic} pid={pid} reaped=true cpu=0 sessions=0 owned_fds_closed=true"
                );
            }
        }
    }
    #[test]
    #[ignore = "subprocess target for startup_parent_death_test.py"]
    fn startup_parent_probe() {
        use std::{os::fd::AsRawFd, os::unix::net::UnixStream};
        let budget = SharedBudget::default();
        let pool = ImagePool::new(64, budget.clone()).unwrap();
        let (_control, native_control) = UnixStream::pair().unwrap();
        let (_supervision, native_supervision) = UnixStream::pair().unwrap();
        let host = std::path::PathBuf::from(std::env::var_os("WALLPAPERENGINE_WEB_HOST").unwrap());
        let mut launch = Launch::new(
            &host,
            native_control.as_raw_fd(),
            native_supervision.as_raw_fd(),
            pool.fd(),
        )
        .unwrap();
        launch.pause_stage = Some((
            std::env::var("WEB_STARTUP_STAGE").unwrap().parse().unwrap(),
            std::env::var_os("WEB_STARTUP_MARKER").unwrap().into(),
        ));
        let mut reaper = Reaper::start(Some(pool.lease()), None, &budget).unwrap();
        let _process = reaper.launch(launch, Duration::from_secs(5)).unwrap();
        panic!("startup barrier was not reached");
    }
}

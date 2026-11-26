use crate::{
    AudioOutput, MemoryAsset, PreparedVideo, Result, StopReceipt, VideoCoreTarget, VideoDecoder,
    VideoWake, prepare_core, prepare_core_with_wakeup, unit,
};
use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread::JoinHandle,
};

struct Capacity {
    limit: usize,
    occupied: AtomicUsize,
}
pub(crate) struct Permit(Arc<Capacity>);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.occupied.fetch_sub(1, Ordering::AcqRel);
    }
}
/// Share one pool across the runtime. Slots cover preparation, playback and cleanup,
/// including jobs whose public handles were dropped before completion.
#[derive(Clone)]
pub struct VideoPreparer {
    capacity: Arc<Capacity>,
}
impl VideoPreparer {
    pub fn new(limit: NonZeroUsize) -> Self {
        Self {
            capacity: Arc::new(Capacity {
                limit: limit.get(),
                occupied: AtomicUsize::new(0),
            }),
        }
    }
    pub fn occupied(&self) -> usize {
        self.capacity.occupied.load(Ordering::Acquire)
    }
    pub fn start(
        &self,
        asset: MemoryAsset,
        volume: f64,
        muted: bool,
        audio: AudioOutput,
    ) -> Result<VideoPreparation> {
        unit(volume)?;
        self.start_job(move |permit| {
            prepare_core(asset, volume, muted, audio, "libmpv", Some(permit))
        })
    }
    /// Prepare a core that notifies the render loop about mpv events and
    /// renderer updates. Preparation and shutdown still require polling.
    pub fn start_with_wakeup(
        &self,
        asset: MemoryAsset,
        volume: f64,
        muted: bool,
        audio: AudioOutput,
        decoder: VideoDecoder,
        wake: VideoWake,
    ) -> Result<VideoPreparation> {
        unit(volume)?;
        self.start_job(move |permit| {
            prepare_core_with_wakeup(
                asset,
                volume,
                muted,
                audio,
                VideoCoreTarget {
                    vo: "libmpv",
                    decoder,
                },
                Some(permit),
                Some(wake),
            )
        })
    }
    pub(crate) fn start_job(
        &self,
        job: impl FnOnce(Permit) -> Result<PreparedVideo> + Send + 'static,
    ) -> Result<VideoPreparation> {
        self.capacity
            .occupied
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < self.capacity.limit).then_some(n + 1)
            })
            .map_err(|_| "media session capacity exhausted".to_string())?;
        let permit = Permit(self.capacity.clone());
        let (send, receive) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("mpv-prepare".into())
            .spawn(move || {
                let _ = send.send(job(permit));
            })
            .map_err(|e| e.to_string())?;
        Ok(VideoPreparation {
            receive,
            worker: Some(worker),
            result: None,
            cleanup: None,
            cancelling: false,
            done: false,
            failure: None,
        })
    }
}
/// Pollable owner of preparation and cancellation cleanup. Cancel is a request;
/// only poll_cancel()==Ok(true) acknowledges complete native/worker reclamation.
pub struct VideoPreparation {
    receive: mpsc::Receiver<Result<PreparedVideo>>,
    worker: Option<JoinHandle<()>>,
    result: Option<Result<PreparedVideo>>,
    cleanup: Option<StopReceipt>,
    cancelling: bool,
    done: bool,
    failure: Option<String>,
}
impl VideoPreparation {
    fn collect(&mut self) -> Result<bool> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if self.result.is_none() {
            match self.receive.try_recv() {
                Ok(result) => self.result = Some(result),
                Err(mpsc::TryRecvError::Empty) => return Ok(false),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.result = Some(Err("mpv preparation worker exited".into()))
                }
            }
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return Ok(false);
        }
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                self.failure = Some("mpv preparation worker panicked".into());
                return Err(self.failure.clone().unwrap());
            }
        }
        Ok(true)
    }
    pub fn poll(&mut self) -> Result<Option<PreparedVideo>> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if self.cancelling {
            self.poll_cancel()?;
            return Ok(None);
        }
        if self.done || !self.collect()? {
            return Ok(None);
        }
        self.done = true;
        self.result.take().unwrap().map(Some)
    }
    pub fn cancel(&mut self) -> Result<()> {
        if self.done && !self.cancelling {
            return Err("preparation result already transferred".into());
        }
        self.cancelling = true;
        Ok(())
    }
    pub fn poll_cancel(&mut self) -> Result<bool> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if !self.cancelling {
            return Err("cancellation has not been requested".into());
        }
        if self.done {
            return Ok(true);
        }
        if self.cleanup.is_none() {
            if !self.collect()? {
                return Ok(false);
            }
            match self.result.take().unwrap() {
                Ok(prepared) => self.cleanup = Some(prepared.shutdown()),
                Err(_) => {
                    self.done = true;
                    return Ok(true);
                }
            }
        }
        self.done = self.cleanup.as_mut().unwrap().poll()?;
        Ok(self.done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    fn cancellation_cleanup_panic_remains_failed() {
        let (_send, receive) = mpsc::channel();
        let cleanup = std::thread::spawn(|| panic!("injected native cleanup panic"));
        while !cleanup.is_finished() {
            std::thread::yield_now();
        }
        let mut job = VideoPreparation {
            receive,
            worker: None,
            result: None,
            cleanup: Some(StopReceipt::new(cleanup)),
            cancelling: true,
            done: false,
            failure: None,
        };
        assert!(job.poll_cancel().is_err());
        for _ in 0..3 {
            assert!(job.poll_cancel().is_err());
        }
    }
    #[test]
    fn spawn_failure_keeps_capacity_until_resource_destruction() {
        struct Probe {
            pool: VideoPreparer,
            seen: Arc<AtomicUsize>,
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                self.seen.store(self.pool.occupied(), Ordering::Release);
            }
        }
        let pool = VideoPreparer::new(NonZeroUsize::new(1).unwrap());
        let seen = Arc::new(AtomicUsize::new(0));
        let observation = seen.clone();
        let copy = pool.clone();
        let mut job = pool
            .start_job(move |permit| {
                crate::spawn_shutdown(
                    Arc::new(Probe {
                        pool: copy,
                        seen: observation,
                    }),
                    Some(permit),
                    |task| {
                        drop(task);
                        Err(std::io::Error::other("injected thread spawn failure"))
                    },
                )
                .map(|_| unreachable!())
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match job.poll() {
                Err(_) => break,
                Ok(None) => {}
                Ok(Some(_)) => panic!("spawn unexpectedly succeeded"),
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(seen.load(Ordering::Acquire), 1);
        assert_eq!(pool.occupied(), 0);
    }
    #[test]
    fn cancellation_does_not_release_capacity_or_assets_before_cleanup() {
        let pool = VideoPreparer::new(NonZeroUsize::new(1).unwrap());
        let (release, wait) = mpsc::channel();
        let bytes = crate::tests::wav();
        let weak = Arc::downgrade(&bytes);
        let mut job = pool
            .start_job(move |permit| {
                wait.recv().unwrap();
                prepare_core(
                    MemoryAsset::new(bytes),
                    1.0,
                    false,
                    AudioOutput::Null,
                    "null",
                    Some(permit),
                )
            })
            .unwrap();
        for _ in 0..32 {
            job.cancel().unwrap();
            assert!(!job.poll_cancel().unwrap());
            assert_eq!(pool.occupied(), 1);
            assert!(weak.upgrade().is_some());
            assert!(
                pool.start(
                    MemoryAsset::new(Arc::from([])),
                    1.0,
                    false,
                    AudioOutput::Null
                )
                .is_err()
            );
        }
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !job.poll_cancel().unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(pool.occupied(), 0);
        assert!(weak.upgrade().is_none());
        assert!(job.poll_cancel().unwrap());
    }
    #[test]
    fn dropped_preparation_remains_accounted_until_native_cleanup() {
        let pool = VideoPreparer::new(NonZeroUsize::new(1).unwrap());
        let (release, wait) = mpsc::channel();
        let bytes = crate::tests::wav();
        let weak = Arc::downgrade(&bytes);
        let job = pool
            .start_job(move |permit| {
                wait.recv().unwrap();
                prepare_core(
                    MemoryAsset::new(bytes),
                    1.0,
                    false,
                    AudioOutput::Null,
                    "null",
                    Some(permit),
                )
            })
            .unwrap();
        drop(job);
        assert_eq!(pool.occupied(), 1);
        assert!(weak.upgrade().is_some());
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while pool.occupied() != 0 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(weak.upgrade().is_none());
    }
}

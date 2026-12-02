//! Background preparation of smaller decode inputs for standalone video.
use super::proxy;
use std::{
    collections::VecDeque,
    fs::Metadata,
    io,
    os::unix::fs::MetadataExt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};
use wallpaperengine_media::{VideoAsset, VideoWake};

const CACHE_BYTES: usize = 256 * 1024 * 1024;
const CACHE_ENTRIES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::render) struct DecodeTarget {
    long: u32,
    short: u32,
    fps: u32,
}

impl DecodeTarget {
    pub(in crate::render) fn new(pixels: (i32, i32), fps: u32) -> Self {
        Self {
            long: pixels.0.max(pixels.1) as u32,
            short: pixels.0.min(pixels.1) as u32,
            fps,
        }
    }
}

#[derive(PartialEq, Eq)]
struct CacheKey {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    target: DecodeTarget,
}

impl CacheKey {
    fn new(info: &Metadata, target: DecodeTarget) -> Self {
        Self {
            device: info.dev(),
            inode: info.ino(),
            size: info.len(),
            modified: (info.mtime(), info.mtime_nsec()),
            changed: (info.ctime(), info.ctime_nsec()),
            target,
        }
    }
}

#[derive(Clone)]
pub(in crate::render) struct PreparedSource {
    pub asset: VideoAsset,
    pub duration: Option<Duration>,
}

#[derive(Default)]
struct ProxyCache {
    entries: VecDeque<(CacheKey, PreparedSource)>,
    bytes: usize,
}

impl ProxyCache {
    fn get(&mut self, key: &CacheKey) -> Option<PreparedSource> {
        let index = self.entries.iter().position(|(entry, _)| entry == key)?;
        let entry = self.entries.remove(index).unwrap();
        let hit = entry.1.clone();
        self.entries.push_back(entry);
        Some(hit)
    }

    fn put(&mut self, key: CacheKey, source: PreparedSource) {
        let bytes = source.asset.encoded_bytes();
        if bytes > CACHE_BYTES {
            return;
        }
        while self.bytes + bytes > CACHE_BYTES || self.entries.len() >= CACHE_ENTRIES {
            let (_, removed) = self.entries.pop_front().unwrap();
            self.bytes -= removed.asset.encoded_bytes();
        }
        self.bytes += bytes;
        self.entries.push_back((key, source));
    }
}

#[derive(Clone, Default)]
pub(in crate::render) struct ProxyPool(Arc<PoolState>);

#[derive(Default)]
struct PoolState {
    busy: AtomicBool,
    cache: Mutex<ProxyCache>,
}

struct Permit {
    state: Arc<PoolState>,
    wake: VideoWake,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.state.busy.store(false, Ordering::Release);
        (self.wake)();
    }
}

impl ProxyPool {
    fn start(
        &self,
        original: VideoAsset,
        target: DecodeTarget,
        wake: VideoWake,
    ) -> io::Result<Option<ProxyJob>> {
        if self
            .0
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(None);
        }
        let permit = Permit {
            state: self.0.clone(),
            wake,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (send, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("video-proxy".into())
            .spawn(move || {
                let result = prepare(&permit.state, &original, target, &worker_cancel);
                let _ = send.send(result);
                drop(permit);
            })?;
        Ok(Some(ProxyJob {
            target,
            cancel,
            result,
        }))
    }
}

fn prepare(
    pool: &PoolState,
    original: &VideoAsset,
    target: DecodeTarget,
    cancel: &AtomicBool,
) -> io::Result<Option<PreparedSource>> {
    let Some(input) = original.try_clone_file()? else {
        return Ok(None);
    };
    let key = CacheKey::new(&input.metadata()?, target);
    if let Some(hit) = pool
        .cache
        .lock()
        .map_err(|_| io::Error::other("video proxy cache lock poisoned"))?
        .get(&key)
    {
        return Ok(Some(hit));
    }
    let Some((file, duration)) =
        proxy::prepare(&input, target.long, target.short, target.fps, cancel)?
    else {
        return Ok(None);
    };
    let source = PreparedSource {
        asset: VideoAsset::from_file(file)?,
        duration,
    };
    if !cancel.load(Ordering::Acquire) && key == CacheKey::new(&input.metadata()?, target) {
        pool.cache
            .lock()
            .map_err(|_| io::Error::other("video proxy cache lock poisoned"))?
            .put(key, source.clone());
        Ok(Some(source))
    } else {
        Ok(None)
    }
}

struct ProxyJob {
    target: DecodeTarget,
    cancel: Arc<AtomicBool>,
    result: Receiver<io::Result<Option<PreparedSource>>>,
}

impl Drop for ProxyJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub(in crate::render) struct VideoProxy {
    pub original: VideoAsset,
    job: Option<ProxyJob>,
    attempted: Option<DecodeTarget>,
    using_proxy: bool,
    source_duration: Option<Duration>,
}

impl VideoProxy {
    pub(in crate::render) fn new(original: VideoAsset) -> Self {
        Self {
            original,
            job: None,
            attempted: None,
            using_proxy: false,
            source_duration: None,
        }
    }

    pub(in crate::render) fn switched(&mut self, duration: Option<Duration>, using_proxy: bool) {
        self.source_duration = duration;
        self.using_proxy = using_proxy;
    }

    pub(in crate::render) fn poll(
        &mut self,
        pool: &ProxyPool,
        target: DecodeTarget,
        wake: VideoWake,
    ) -> io::Result<Option<(PreparedSource, bool)>> {
        if self.job.as_ref().is_some_and(|job| job.target != target) {
            self.job = None;
        }
        if self.attempted == Some(target) {
            return Ok(None);
        }
        if let Some(job) = &self.job {
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => {
                    Err(io::Error::other("video proxy worker exited"))
                }
            };
            self.job = None;
            self.attempted = Some(target);
            return match result? {
                Some(proxy) => Ok(Some((proxy, true))),
                None if self.using_proxy => Ok(Some((
                    PreparedSource {
                        asset: self.original.clone(),
                        duration: self.source_duration,
                    },
                    false,
                ))),
                None => Ok(None),
            };
        }
        match pool.start(self.original.clone(), target, wake) {
            Ok(job) => self.job = job,
            Err(error) => {
                self.attempted = Some(target);
                return Err(error);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_the_monitor_keeps_the_decode_bounds() {
        assert_eq!(
            DecodeTarget::new((1080, 1920), 30),
            DecodeTarget::new((1920, 1080), 30)
        );
        assert_ne!(
            DecodeTarget::new((1080, 1920), 30),
            DecodeTarget::new((1080, 1920), 60)
        );
    }
}

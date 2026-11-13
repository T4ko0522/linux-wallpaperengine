//! Opt-in measurement output. File work stays off the render owner.
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

pub(super) struct PresentationTrace {
    sender: Option<mpsc::SyncSender<Value>>,
    dropped: Arc<AtomicU64>,
    worker: Option<JoinHandle<io::Result<()>>>,
}
impl PresentationTrace {
    pub(super) fn from_environment() -> io::Result<Option<Self>> {
        std::env::var_os("LWE_PRESENTATION_TRACE")
            .map(PathBuf::from)
            .map(|p| Self::open(&p))
            .transpose()
    }
    fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "presentation trace requires an absolute new file path",
            ));
        }
        let path = path.to_owned();
        Self::spawn(2048, move || {
            OpenOptions::new().write(true).create_new(true).open(path)
        })
    }
    fn spawn<W: Write + Send + 'static>(
        capacity: usize,
        open: impl FnOnce() -> io::Result<W> + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Value>(capacity);
        let dropped = Arc::new(AtomicU64::new(0));
        let lost = dropped.clone();
        let worker = thread::Builder::new().name("presentation-trace".into()).spawn(move || {
            let mut writer = BufWriter::new(open()?);
            writeln!(writer, "{}", json!({"kind":"header", "version":1, "clock":"CLOCK_MONOTONIC", "capacity":capacity}))?;
            for mut record in receiver {
                record["queue_dropped"] = json!(lost.load(Ordering::Acquire));
                serde_json::to_writer(&mut writer, &record)?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
            writeln!(writer, "{}", json!({"kind":"end", "queue_dropped":lost.load(Ordering::Acquire)}))?;
            writer.flush()
        })?;
        Ok(Self {
            sender: Some(sender),
            dropped,
            worker: Some(worker),
        })
    }
    pub(super) fn record(&self, value: Value) {
        if self
            .sender
            .as_ref()
            .is_none_or(|sender| sender.try_send(value).is_err())
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub(super) fn submitted(
        &self,
        submission: wallpaperengine_platform::wayland::FrameSubmission,
        before: Option<u64>,
        after: Option<u64>,
    ) {
        self.record(json!({"kind":"submission","output":submission.output.generation(),"sequence":submission.sequence,"feedback":format!("{:?}", submission.feedback),"before_ns":before,"after_ns":after}));
    }
    pub(super) fn feedback(&self, batch: wallpaperengine_platform::wayland::PresentationBatch) {
        use wallpaperengine_platform::wayland::PresentationOutcome;
        if batch.dropped != 0 {
            self.record(json!({"kind":"feedback_overflow","dropped":batch.dropped}));
        }
        for event in batch.feedback {
            let mut value = json!({"kind":"feedback","output":event.submission.output.generation(),"sequence":event.submission.sequence});
            match event.outcome {
                PresentationOutcome::Presented(frame) => {
                    value["outcome"] = json!("presented");
                    value["frame"] = json!({"clock_id":frame.clock_id,"seconds":frame.seconds,"nanoseconds":frame.nanoseconds,"refresh_ns":frame.refresh_ns,"sequence":frame.sequence,"flags":frame.flags,"synchronized_to_output":frame.synchronized_to_output});
                    value["correlation"] = correlate(frame.clock_id);
                }
                other => value["outcome"] = json!(format!("{other:?}")),
            }
            self.record(value);
        }
    }
    fn finish(&mut self) -> io::Result<()> {
        self.sender.take();
        self.worker.take().map_or(Ok(()), |worker| {
            worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("presentation trace writer panicked")))
        })
    }
}
impl Drop for PresentationTrace {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("presentation trace incomplete: {error}");
        }
    }
}

pub(super) fn clock_ns(clock: libc::clockid_t) -> Option<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // POSIX writes exactly one initialized timespec on success.
    if unsafe { libc::clock_gettime(clock, &mut time) } != 0 {
        return None;
    }
    u64::try_from(time.tv_sec)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(time.tv_nsec).ok()?)
}
pub(super) fn correlate(clock: Option<u32>) -> Value {
    let before = clock_ns(libc::CLOCK_MONOTONIC);
    let sampled = clock
        .and_then(|id| i32::try_from(id).ok())
        .and_then(clock_ns);
    let after = clock_ns(libc::CLOCK_MONOTONIC);
    json!({"clock_id":clock,"monotonic_before_ns":before,"clock_ns":sampled,"monotonic_after_ns":after})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[derive(Clone)]
    struct Bytes(Arc<Mutex<Vec<u8>>>);
    impl Write for Bytes {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn blocked_file_worker_does_not_block_records_and_reports_loss() {
        let bytes = Bytes(Arc::default());
        let output = bytes.clone();
        let (release, gate) = mpsc::channel();
        let mut trace = PresentationTrace::spawn(2, move || {
            gate.recv().unwrap();
            Ok(output)
        })
        .unwrap();
        for sequence in 0..3 {
            trace.record(json!({"sequence":sequence}));
        }
        release.send(()).unwrap();
        trace.finish().unwrap();
        let records: Vec<Value> = String::from_utf8(bytes.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(records[1], json!({"sequence":0,"queue_dropped":1}));
        assert_eq!(records[2], json!({"sequence":1,"queue_dropped":1}));
        assert_eq!(records[3], json!({"kind":"end","queue_dropped":1}));
    }
    #[test]
    fn trace_does_not_replace_an_existing_file() {
        let path = std::env::temp_dir().join(format!(
            "lwe-trace-{}-{}.json",
            std::process::id(),
            clock_ns(libc::CLOCK_MONOTONIC).unwrap()
        ));
        std::fs::write(&path, b"original").unwrap();
        let mut trace = PresentationTrace::open(&path).unwrap();
        assert_eq!(
            trace.finish().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn monotonic_clock_correlation_is_bracketed_and_unknown_is_absent() {
        let sample = correlate(Some(libc::CLOCK_MONOTONIC as u32));
        assert!(
            sample["monotonic_before_ns"].as_u64().unwrap() <= sample["clock_ns"].as_u64().unwrap()
        );
        assert!(
            sample["clock_ns"].as_u64().unwrap() <= sample["monotonic_after_ns"].as_u64().unwrap()
        );
        assert!(correlate(None)["clock_ns"].is_null());
    }
}

//! Opt-in AV diagnostics. Each owner has its own bounded writer.
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
};

const QUEUE: usize = 1024;
const LIMIT: usize = 32_768;

pub(crate) fn optional(owner: &'static str) -> Option<AvTrace> {
    match AvTrace::from_environment(owner) {
        Ok(trace) => trace,
        Err(error) => {
            eprintln!("AV diagnostics unavailable for {owner}: {error}");
            None
        }
    }
}

pub(crate) struct AvTrace {
    tx: Option<SyncSender<Value>>,
    writer: Option<JoinHandle<io::Result<()>>>,
    dropped: Arc<AtomicU64>,
    remaining: usize,
}

impl AvTrace {
    fn from_environment(owner: &'static str) -> io::Result<Option<Self>> {
        let Some(directory) = std::env::var_os("LWE_AV_DIAGNOSTICS_DIR") else {
            return Ok(None);
        };
        let directory = PathBuf::from(directory);
        if !directory.is_absolute() {
            return Err(io::Error::other(
                "AV diagnostics require an absolute directory",
            ));
        }
        Self::open(
            &directory.join(format!("{owner}.jsonl")),
            owner,
            QUEUE,
            LIMIT,
        )
        .map(Some)
    }

    fn open(path: &Path, owner: &'static str, capacity: usize, limit: usize) -> io::Result<Self> {
        let path = path.to_owned();
        let (tx, rx) = mpsc::sync_channel(capacity);
        let dropped = Arc::new(AtomicU64::new(0));
        let lost = dropped.clone();
        let writer = thread::Builder::new()
            .name(format!("av-{owner}"))
            .spawn(move || {
                let mut file =
                    BufWriter::new(OpenOptions::new().write(true).create_new(true).open(path)?);
                fn line(file: &mut impl Write, value: &Value) -> io::Result<()> {
                    serde_json::to_writer(&mut *file, value)?;
                    file.write_all(b"\n")
                }
                line(
                    &mut file,
                    &json!({
                        "event": "header", "version": 1, "clock": "CLOCK_MONOTONIC",
                        "owner": owner, "queue_capacity": capacity, "event_limit": limit,
                    }),
                )?;
                let mut written = 0;
                for value in rx {
                    line(&mut file, &value)?;
                    written += 1;
                }
                line(
                    &mut file,
                    &json!({
                        "event": "end", "written": written, "dropped": lost.load(Ordering::Acquire)
                    }),
                )?;
                file.flush()
            })?;
        Ok(Self {
            tx: Some(tx),
            writer: Some(writer),
            dropped,
            remaining: limit,
        })
    }

    pub(crate) fn record(&mut self, event: &'static str, fields: impl FnOnce() -> Value) {
        if self.remaining == 0 {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.remaining -= 1;
        let stamp = super::super::presentation_trace::clock_ns(libc::CLOCK_MONOTONIC);
        let value = json!({ "event": event, "mono_ns": stamp, "data": fields() });
        if self
            .tx
            .as_ref()
            .is_none_or(|tx| tx.try_send(value).is_err())
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        self.tx.take();
        self.writer.take().map_or(Ok(()), |writer| {
            writer
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("AV writer panicked")))
        })
    }
}

impl Drop for AvTrace {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("AV diagnostics incomplete: {error}");
        }
    }
}

pub(super) fn frame_mixes(frames: &[super::super::scene::SceneFrame]) -> Value {
    Value::Array(frames.iter().map(|frame| json!({
        "session": format_args!("{:?}", frame.session).to_string(),
        "generation": frame.generation, "opacity": frame.mix.opacity, "gain": frame.mix.gain,
    })).collect())
}

pub(super) fn web_receipt(
    session: wallpaperengine_runtime::session::SessionId,
    receipt: &wallpaperengine_media::web::PlaybackReceipt,
) -> Value {
    match receipt.status() {
        Ok(status) => web_status(session, status),
        Err(error) => json!({
            "session": format_args!("{session:?}").to_string(),
            "status_error": error.to_string(),
        }),
    }
}

pub(super) fn web_status(
    session: wallpaperengine_runtime::session::SessionId,
    status: wallpaperengine_media::web::PlaybackStatus,
) -> Value {
    let sink = |sink: wallpaperengine_media::web::PlaybackSinkStats| {
        let callback = sink.callback;
        json!({
            "pcm_session": sink.stream.session(), "pcm_generation": sink.stream.generation(),
            "published_revision": sink.published_gain.revision,
            "published_gain": sink.published_gain.effective,
            "callbacks": callback.callbacks, "consumed_frames": callback.consumed_frames,
            "underflow_frames": callback.underflow_frames,
            "first_consumed_sequence": callback.first_consumed_sequence,
            "consumed_sequence": callback.consumed_sequence,
            "applied_pcm_gain": callback.applied_pcm_gain.map(|sample| json!({
                "revision": sample.revision, "effective": sample.effective,
            })),
        })
    };
    json!({
        "session": format_args!("{session:?}").to_string(),
        "request": status.request.get(), "resize_epoch": status.resize_epoch,
        "audio": format_args!("{:?}", status.audio).to_string(),
        "received_pcm": status.audio_pcm.map(|pcm| json!({
            "pcm_session": pcm.stream.session(), "pcm_generation": pcm.stream.generation(),
            "first_sequence": pcm.first_sequence, "last_sequence": pcm.last_sequence,
            "received_packets": pcm.received_packets, "enqueued_packets": pcm.enqueued_packets,
            "zero_source_packets": pcm.zero_source_packets, "last_source_peak": pcm.last_source_peak,
            "dropped_open_busy": pcm.dropped_open_busy,
            "dropped_while_closing": pcm.dropped_while_closing,
            "dropped_ring_full": pcm.dropped_ring_full, "dropped_error": pcm.dropped_error,
            "sink": pcm.sink.map(sink),
        })),
        "retired_audio": status.retired_audio.map(sink),
        "transport": {
            "callbacks": status.pcm.callbacks, "stops": status.pcm.stops,
            "active": status.pcm.active, "close_errors": status.pcm.close_errors,
        },
        "shutdown": status.shutdown.map(|shutdown| json!({
            "reason": format_args!("{:?}", shutdown.reason).to_string(),
            "worker_status": shutdown.worker_status,
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_records_limit_loss_and_joins_writer() {
        let path = std::env::temp_dir().join(format!(
            "lwe-av-trace-{}-{}.jsonl",
            std::process::id(),
            super::super::super::presentation_trace::clock_ns(libc::CLOCK_MONOTONIC).unwrap()
        ));
        let mut trace = AvTrace::open(&path, "test", 2, 1).unwrap();
        trace.record("mix", || json!({"old": 0.75, "new": 0.25}));
        trace.record("excess", || panic!("event beyond limit was built"));
        trace.finish().unwrap();
        let data = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let lines: Vec<Value> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines[0]["clock"], "CLOCK_MONOTONIC");
        assert!(lines[1]["mono_ns"].is_u64());
        assert_eq!(lines[1]["data"]["new"], 0.25);
        assert_eq!(lines[2], json!({"event":"end", "written":1, "dropped":1}));
    }
}

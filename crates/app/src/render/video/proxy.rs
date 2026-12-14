use serde_json::Value;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek},
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const MAX_PROXY_BYTES: u64 = 256 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const FORMAT_WHITELIST: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpeg,mpegts,flv,asf,ogg";
static ENCODER: Mutex<()> = Mutex::new(());

/// Prepare a separate movie from a validated asset descriptor. None means the
/// original should keep playing. The unlinked output is owned by its descriptor.
pub(crate) fn prepare(
    source: &File,
    max_width: u32,
    max_height: u32,
    fps: u32,
    cancel: &AtomicBool,
) -> io::Result<Option<(File, Option<Duration>)>> {
    check_cancelled(cancel)?;
    if max_width < 2 || max_height < 2 || !(1..=60).contains(&fps) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if !source.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let ffprobe = program(option_env!("LWE_FFPROBE"), "ffprobe")?;
    let ffmpeg = program(option_env!("LWE_FFMPEG"), "ffmpeg")?;
    let _encoder = loop {
        check_cancelled(cancel)?;
        match ENCODER.try_lock() {
            Ok(guard) => break guard,
            Err(TryLockError::WouldBlock) => thread::sleep(POLL_INTERVAL),
            Err(TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("video encoder lock poisoned"));
            }
        }
    };

    let metadata = probe(ffprobe, source, cancel)?;
    let Some(stream) = metadata["streams"].get(0) else {
        return Ok(None);
    };
    let Some((width, height)) = stream["width"].as_u64().zip(stream["height"].as_u64()) else {
        return Ok(None);
    };
    let ratio = |field: &str| {
        let (numerator, denominator) = stream[field].as_str()?.split_once('/')?;
        let numerator: u32 = numerator.parse().ok()?;
        let denominator: u32 = denominator.parse().ok()?;
        (numerator > 0 && denominator > 0).then_some(f64::from(numerator) / f64::from(denominator))
    };
    let source_rate = ratio("avg_frame_rate")
        .unwrap_or(0.0)
        .max(ratio("r_frame_rate").unwrap_or(0.0));
    let duration = metadata["format"]["duration"]
        .as_str()
        .or_else(|| stream["duration"].as_str())
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|seconds| *seconds > 0.0)
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    let rotation = stream["side_data_list"]
        .as_array()
        .and_then(|data| data.iter().find_map(|entry| entry["rotation"].as_i64()))
        .unwrap_or(0);
    if rotation % 90 != 0
        || source_rate <= 0.0
        || width == 0
        || height == 0
        || !matches!(stream["pix_fmt"].as_str(), Some("yuv420p" | "yuvj420p"))
        || matches!(
            stream["color_transfer"].as_str(),
            Some("smpte2084" | "arib-std-b67")
        )
        || stream["color_primaries"].as_str() == Some("bt2020")
        // VP8/VP9 can store alpha outside the decoder's reported pixel format.
        || stream["tags"]["alpha_mode"].as_str().is_some_and(|mode| mode != "0")
        || matches!(
            stream["field_order"].as_str(),
            Some("tt" | "bb" | "tb" | "bt")
        )
    {
        return Ok(None);
    }
    let (width, height) = if rotation % 180 == 0 {
        (width, height)
    } else {
        (height, width)
    };
    let long = max_width.max(max_height);
    let short = max_width.min(max_height);
    let (max_width, max_height) = if width >= height {
        (long, short)
    } else {
        (short, long)
    };
    let reduce_rate = source_rate > f64::from(fps);
    let reduce_size = width > u64::from(max_width) || height > u64::from(max_height);
    if !reduce_rate && !reduce_size {
        return Ok(None);
    }
    let mut filters = Vec::with_capacity(2);
    if reduce_rate {
        filters.push(format!("fps=fps='min(source_fps,{fps})'"));
    }
    if reduce_size {
        filters.push(format!(
            "scale=w='min(iw,{max_width})':h='min(ih,{max_height})':force_original_aspect_ratio=decrease:force_divisible_by=2"
        ));
    }

    let mut output = temporary_file()?;
    let mut command = tool_command(ffmpeg, source)?;
    command
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-xerror",
            "-filter_threads",
            "1",
            "-threads",
            "2",
        ])
        .args(input_arguments())
        .args([
            "-map", "0:V:0", "-map", "0:a?", "-map", "0:s?", "-map", "0:t?",
        ])
        .arg("-vf")
        .arg(filters.join(","))
        .args([
            "-fps_mode",
            "vfr",
            "-threads:v",
            "2",
            "-c:v",
            "libx264",
            "-preset",
            "fast",
            "-crf",
            "18",
            "-c:a",
            "copy",
            "-c:s",
            "copy",
            "-c:t",
            "copy",
            "-avoid_negative_ts",
            "disabled",
            "-f",
            "matroska",
            "-fd",
            "1",
            "fd:",
        ])
        .stdout(Stdio::from(output.try_clone()?));
    run(
        command,
        MAX_PROXY_BYTES,
        Duration::from_secs(30 * 60),
        cancel,
    )?;
    if !(1..=MAX_PROXY_BYTES).contains(&output.metadata()?.len()) {
        return Err(io::Error::other("invalid generated video size"));
    }
    output.rewind()?;
    Ok(Some((output, duration)))
}

fn program<'a>(path: Option<&'a str>, name: &str) -> io::Result<&'a str> {
    path.filter(|path| Path::new(path).is_absolute())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("trusted {name} path was not configured"),
            )
        })
}

pub(in crate::render) fn embedded(
    bytes: &[u8],
    pixels: (i32, i32),
    fps: u32,
    cancel: &AtomicBool,
) -> io::Result<Option<File>> {
    use std::io::Write;
    let mut input = temporary_file()?;
    for chunk in bytes.chunks(1 << 20) {
        check_cancelled(cancel)?;
        input.write_all(chunk)?;
    }
    Ok(prepare(&input, pixels.0 as u32, pixels.1 as u32, fps, cancel)?.map(|(file, _)| file))
}

fn temporary_file() -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE)
        .open(std::env::temp_dir())
}

fn input_arguments() -> [&'static str; 8] {
    [
        "-protocol_whitelist",
        "fd",
        "-format_whitelist",
        FORMAT_WHITELIST,
        "-fd",
        "0",
        "-i",
        "fd:",
    ]
}

fn probe(ffprobe: &str, source: &File, cancel: &AtomicBool) -> io::Result<Value> {
    let mut command = tool_command(ffprobe, source)?;
    command
        .args(["-v", "error"])
        .args(input_arguments())
        .args([
            "-select_streams", "V:0", "-show_entries",
            "stream=width,height,avg_frame_rate,r_frame_rate,pix_fmt,color_transfer,color_primaries,field_order,duration:stream_tags=alpha_mode:stream_side_data=rotation:format=duration",
            "-of", "json",
        ])
        .stdout(Stdio::piped());
    let mut child = run(command, 4096, Duration::from_secs(15), cancel)?;
    let mut bytes = Vec::new();
    child
        .0
        .stdout
        .take()
        .unwrap()
        .take(4097)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err(io::Error::other("video probe returned too much metadata"));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

fn tool_command(program: &str, source: &File) -> io::Result<Command> {
    // Opening the validated descriptor independently keeps ffprobe, FFmpeg,
    // and the playback reader from sharing a seek position.
    let input = File::open(format!("/proc/self/fd/{}", source.as_raw_fd()))?;
    let mut command = Command::new(program);
    command
        .stdin(Stdio::from(input))
        .stderr(Stdio::null())
        .env_remove("FFREPORT");
    Ok(command)
}

fn check_cancelled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

struct ReapChild(Child);

impl Drop for ReapChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(
    mut command: Command,
    limit: u64,
    timeout: Duration,
    cancel: &AtomicBool,
) -> io::Result<ReapChild> {
    check_cancelled(cancel)?;
    // The pre-exec callback runs after fork. It only invokes Linux syscalls
    // and leaves process cleanup to the parent after successful spawn.
    unsafe {
        let parent = libc::getpid();
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let bound = libc::rlimit {
                rlim_cur: limit as _,
                rlim_max: limit as _,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &bound) == -1 {
                return Err(io::Error::last_os_error());
            }
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            Ok(())
        });
    }
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = ReapChild(command.spawn()?);
    let started = Instant::now();
    loop {
        check_cancelled(cancel)?;
        if let Some(status) = child.0.try_wait()? {
            return if status.success() {
                Ok(child)
            } else {
                Err(io::Error::other(format!("{program} exited with {status}")))
            };
        }
        if started.elapsed() >= timeout {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{program} timed out"),
            ));
        }
        thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Seek,
        process::{Command, Stdio},
    };

    #[test]
    fn embedded_portrait_keeps_orientation_and_caps_frame_rate() {
        let (Some(ffmpeg), Some(ffprobe)) = (option_env!("LWE_FFMPEG"), option_env!("LWE_FFPROBE"))
        else {
            return;
        };
        let mut source = fixture(ffmpeg, "testsrc2=size=72x128:rate=60");
        let mut bytes = Vec::new();
        source.read_to_end(&mut bytes).unwrap();
        let cancel = AtomicBool::new(false);
        let output = embedded(&bytes, (64, 40), 24, &cancel).unwrap().unwrap();
        let stream = &probe(ffprobe, &output, &cancel).unwrap()["streams"][0];
        assert_eq!(stream["width"], 36);
        assert_eq!(stream["height"], 64);
        assert_eq!(stream["avg_frame_rate"], "24/1");
    }

    fn video_fixture(ffmpeg: &str) -> File {
        fixture(ffmpeg, "testsrc2=size=128x72:rate=60")
    }

    fn fixture(ffmpeg: &str, pattern: &str) -> File {
        let mut file = temporary_file().unwrap();
        let status = Command::new(ffmpeg)
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                pattern,
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440",
                "-t",
                "1",
                "-c:v",
                "libx264",
                "-threads:v",
                "2",
                "-c:a",
                "aac",
                "-f",
                "matroska",
                "-fd",
                "1",
                "fd:",
            ])
            .stdout(Stdio::from(file.try_clone().unwrap()))
            .status()
            .unwrap();
        assert!(status.success());
        file.rewind().unwrap();
        file
    }

    #[test]
    fn encodes_a_smaller_video_at_the_requested_frame_rate_and_preserves_audio() {
        let (Some(ffmpeg), Some(ffprobe)) = (option_env!("LWE_FFMPEG"), option_env!("LWE_FFPROBE"))
        else {
            return;
        };
        let source = video_fixture(ffmpeg);
        let cancel = AtomicBool::new(false);
        let (movie, duration) = prepare(&source, 40, 64, 24, &cancel).unwrap().unwrap();
        assert!((0.97..=1.05).contains(&duration.unwrap().as_secs_f64()));
        let output = Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-fd",
                "0",
                "-i",
                "fd:",
                "-show_entries",
                "stream=width,height,avg_frame_rate,codec_name",
                "-of",
                "json",
            ])
            .stdin(Stdio::from(movie))
            .output()
            .unwrap();
        assert!(output.status.success());
        let actual: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            actual["streams"],
            serde_json::json!([
                {"width": 64, "height": 36, "avg_frame_rate": "24/1", "codec_name": "h264"},
                {"avg_frame_rate": "0/0", "codec_name": "aac"},
            ])
        );
    }

    #[test]
    fn skips_a_video_within_both_limits() {
        let Some(ffmpeg) = option_env!("LWE_FFMPEG") else {
            return;
        };
        if option_env!("LWE_FFPROBE").is_none() {
            return;
        }
        let source = video_fixture(ffmpeg);
        let cancel = AtomicBool::new(false);
        assert!(prepare(&source, 128, 72, 60, &cancel).unwrap().is_none());
    }

    #[test]
    fn preserves_a_webm_video_with_a_separate_alpha_plane() {
        let Some(ffmpeg) = option_env!("LWE_FFMPEG") else {
            return;
        };
        if option_env!("LWE_FFPROBE").is_none() {
            return;
        }
        let source = temporary_file().unwrap();
        let status = Command::new(ffmpeg)
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red@0.5:size=128x72:rate=30,format=yuva420p",
                "-t",
                "0.2",
                "-c:v",
                "libvpx-vp9",
                "-threads:v",
                "2",
                "-auto-alt-ref",
                "0",
                "-f",
                "webm",
                "-fd",
                "1",
                "fd:",
            ])
            .stdout(Stdio::from(source.try_clone().unwrap()))
            .status()
            .unwrap();
        assert!(status.success());
        let cancel = AtomicBool::new(false);
        assert!(prepare(&source, 64, 40, 30, &cancel).unwrap().is_none());
    }

    #[test]
    fn leaves_a_cancelled_job_unstarted() {
        let source = temporary_file().unwrap();
        let cancel = AtomicBool::new(true);
        assert_eq!(
            prepare(&source, 128, 72, 60, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }
}

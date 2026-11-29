//! Static WebP decoding with a per-process memory limit, off the renderer.
use super::{ErrorKind, ParseError, ReadBudget, Tex, TexLimits};
use crate::Reservation;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::fd::{FromRawFd, OwnedFd},
    os::unix::net::UnixStream,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const IMAGE_LIMIT: usize = 16 << 20;
const ADDRESS_LIMIT: usize = 128 << 20;
const RESPONSE_HEADER: usize = 8;
const DECODE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DIAGNOSTIC_BYTES: usize = 1024;

pub(super) fn decode_texture(
    texture: &mut Tex,
    limits: TexLimits,
    eager_bytes: u64,
    read: &ReadBudget<'_>,
    working: &mut Reservation,
) -> Result<(), ParseError> {
    let mut remaining = eager_bytes.min(IMAGE_LIMIT as u64) as usize;
    let mut encoded = 0;
    let mut largest_input = 0;
    for mip in texture.images.iter().flatten() {
        read.checkpoint(0)?;
        if mip.data.len() > IMAGE_LIMIT {
            return Err(limit());
        }
        encoded += mip.data.len();
        largest_input = largest_input.max(mip.data.len());
    }
    // Keep capacity for the original mipmaps, retained RGBA, both memory files,
    // the child's whole address space and room for metadata and page rounding.
    working
        .resize(
            encoded + remaining * 2 + largest_input + RESPONSE_HEADER + ADDRESS_LIMIT + (8 << 20),
        )
        .map_err(|_| ParseError::new(0, ErrorKind::Allocation))?;
    let helper = helper_path().map_err(io_error)?;
    for mip in texture.images.iter_mut().flatten() {
        let (dimensions, data) = decode(&helper, &mip.data, limits, remaining, read)?;
        remaining -= data.len();
        mip.data = data;
        mip.decoded_size = Some(dimensions);
    }
    Ok(())
}

fn helper_path() -> io::Result<PathBuf> {
    let mut executable = std::env::current_exe()?;
    executable.pop();
    // Cargo puts integration tests in target/<profile>/deps and binaries beside it.
    if executable.file_name().is_some_and(|name| name == "deps") {
        executable.pop();
    }
    Ok(executable.join("wallpaperengine-webp"))
}

fn decode(
    helper: &std::path::Path,
    bytes: &[u8],
    limits: TexLimits,
    max_output: usize,
    budget: &ReadBudget<'_>,
) -> Result<([u32; 2], Vec<u8>), ParseError> {
    budget.checkpoint(0)?;
    if max_output < 4 {
        return Err(limit());
    }
    let mut input = memory_file().map_err(io_error)?;
    input.write_all(bytes).map_err(io_error)?;
    input.seek(SeekFrom::Start(0)).map_err(io_error)?;
    let mut output = memory_file().map_err(io_error)?;
    let (mut stderr, child_stderr) = UnixStream::pair().map_err(io_error)?;
    stderr.set_nonblocking(true).map_err(io_error)?;
    let mut command = Command::new(helper);
    command
        .env_clear()
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output.try_clone().map_err(io_error)?))
        .stderr(Stdio::from(OwnedFd::from(child_stderr)));
    // SAFETY: the post-fork callback only adjusts limits through libc and
    // returns the corresponding OS error. All file and command setup is above.
    unsafe {
        command.pre_exec(move || {
            for (kind, value) in [
                (libc::RLIMIT_AS, ADDRESS_LIMIT),
                (libc::RLIMIT_FSIZE, max_output + RESPONSE_HEADER),
                (libc::RLIMIT_CORE, 0),
            ] {
                let value = value as libc::rlim_t;
                let limit = libc::rlimit {
                    rlim_cur: value,
                    rlim_max: value,
                };
                if libc::setrlimit(kind, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|error| {
        ParseError::with_detail(
            0,
            ErrorKind::Io(error.kind()),
            format!("could not start WebP decoder {}: {error}", helper.display()),
        )
    })?;
    let mut diagnostic = Vec::new();
    match wait_for_decode(&mut child, budget, &mut stderr, &mut diagnostic) {
        Ok(status) if status.success() => (),
        Ok(status) => return Err(decode_failure(status, &diagnostic)),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }

    output.seek(SeekFrom::Start(0)).map_err(io_error)?;
    let mut header = [0; RESPONSE_HEADER];
    output.read_exact(&mut header).map_err(io_error)?;
    let width = u32::from_le_bytes(header[..4].try_into().unwrap());
    let height = u32::from_le_bytes(header[4..].try_into().unwrap());
    let pixels = u64::from(width) * u64::from(height);
    if width == 0
        || height == 0
        || width > limits.max_dimension
        || height > limits.max_dimension
        || pixels > limits.max_pixels
        || pixels > (max_output / 4) as u64
    {
        return Err(limit());
    }
    let length = pixels as usize * 4;
    if output.metadata().map_err(io_error)?.len() != (length + RESPONSE_HEADER) as u64 {
        return Err(io_error(io::Error::from(io::ErrorKind::InvalidData)));
    }
    let mut data = Vec::new();
    data.try_reserve_exact(length)
        .map_err(|_| ParseError::new(0, ErrorKind::Allocation))?;
    data.resize(length, 0);
    output.read_exact(&mut data).map_err(io_error)?;
    budget.checkpoint(0)?;
    Ok(([width, height], data))
}

fn decode_failure(status: ExitStatus, diagnostic: &[u8]) -> ParseError {
    let detail = String::from_utf8_lossy(diagnostic);
    let detail = detail.trim();
    let message = if detail.is_empty() {
        format!("WebP decoder failed ({status})")
    } else {
        format!("WebP decoder failed ({status}): {detail}")
    };
    ParseError::with_detail(0, ErrorKind::Io(io::ErrorKind::InvalidData), message)
}

fn read_diagnostic(stderr: &mut UnixStream, diagnostic: &mut Vec<u8>) -> io::Result<()> {
    let mut chunk = [0; 4096];
    match stderr.read(&mut chunk) {
        Ok(n) => {
            diagnostic.extend_from_slice(&chunk[..n.min(MAX_DIAGNOSTIC_BYTES - diagnostic.len())])
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            ()
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

fn wait_for_decode(
    child: &mut Child,
    budget: &ReadBudget<'_>,
    stderr: &mut UnixStream,
    diagnostic: &mut Vec<u8>,
) -> Result<ExitStatus, ParseError> {
    let deadline = Instant::now() + DECODE_TIMEOUT;
    loop {
        budget.checkpoint(0)?;
        read_diagnostic(stderr, diagnostic).map_err(io_error)?;
        if let Some(status) = child.try_wait().map_err(io_error)? {
            read_diagnostic(stderr, diagnostic).map_err(io_error)?;
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(io_error(io::Error::new(
                io::ErrorKind::TimedOut,
                "WebP decoder timed out",
            )));
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn memory_file() -> io::Result<File> {
    // SAFETY: the name is NUL terminated and a successful call returns a new fd.
    let fd = unsafe { libc::memfd_create(c"lwe-webp".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn limit() -> ParseError {
    ParseError::new(0, ErrorKind::LimitExceeded)
}

fn io_error(error: io::Error) -> ParseError {
    ParseError::io(0, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn failed_decoder_keeps_exit_status_and_stderr() {
        let cancel = AtomicBool::new(false);
        let error = decode(
            std::path::Path::new("/bin/sh"),
            b"printf '%s\\n' 'specific decoder failure' >&2; exit 23\n",
            TexLimits::default(),
            4,
            &ReadBudget::new(0, &cancel),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("23") && error.contains("specific decoder failure"),
            "{error}"
        );
    }
}

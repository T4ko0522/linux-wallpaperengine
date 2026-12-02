use libmpv2::Mpv;
use std::{
    ffi::c_char,
    fs::File,
    io::{self, ErrorKind, Read},
    os::unix::fs::FileExt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use wallpaperengine_resources::{Budget, Reservation};
#[derive(Default, Debug)]
pub struct StreamStats {
    pub opens: AtomicUsize,
    pub reads: AtomicUsize,
    pub seeks: AtomicUsize,
    pub sizes: AtomicUsize,
    pub closes: AtomicUsize,
}
#[derive(Clone)]
pub struct VideoAsset {
    source: Encoded,
    stats: Arc<StreamStats>,
}

impl std::fmt::Debug for VideoAsset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoAsset")
            .field("encoded_bytes", &self.encoded_bytes())
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
enum Encoded {
    Comparison(Arc<[u8]>),
    Accounted(Arc<AccountedBytes>),
    File(Arc<FileAsset>),
}

struct AccountedBytes {
    bytes: Vec<u8>,
    _reservation: Reservation,
}

struct FileAsset {
    file: File,
    len: usize,
}

impl VideoAsset {
    /// Unaccounted bytes for explicit stock comparison only.
    pub fn new(bytes: Arc<[u8]>) -> Self {
        Self {
            source: Encoded::Comparison(bytes),
            stats: Arc::default(),
        }
    }

    /// Stream a caller-validated file by descriptor. Each mpv stream has its
    /// own cursor and reads directly into mpv's buffer.
    pub fn from_file(file: File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        let len = usize::try_from(metadata.len()).map_err(io::Error::other)?;
        if !metadata.is_file() || i64::try_from(len).is_err() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "video asset must be a regular file with a representable length",
            ));
        }
        Ok(Self {
            source: Encoded::File(Arc::new(FileAsset { file, len })),
            stats: Arc::default(),
        })
    }

    /// Read exactly the expected file length. Reserve before allocating and
    /// reading, and retain the charge until the last session/stream owner drops.
    /// Run this potentially blocking read on a CPU preparation thread.
    pub fn read_accounted(
        mut reader: impl Read,
        bytes: usize,
        budget: &Budget,
    ) -> crate::Result<Self> {
        let mut reservation = budget.reserve(bytes).map_err(|error| error.to_string())?;
        let mut encoded = Vec::new();
        encoded
            .try_reserve_exact(bytes)
            .map_err(|error| error.to_string())?;
        reservation
            .resize(encoded.capacity())
            .map_err(|error| error.to_string())?;
        encoded.resize(bytes, 0);
        reader
            .read_exact(&mut encoded)
            .map_err(|error| error.to_string())?;
        let mut extra = [0];
        loop {
            match reader.read(&mut extra) {
                Ok(0) => break,
                Ok(_) => return Err("video asset exceeds its reserved length".into()),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.to_string()),
            }
        }
        Self::from_reserved_bytes(encoded, reservation)
    }

    /// Transfer a Vec whose capacity was reserved before allocating or reading.
    pub fn from_reserved_bytes(
        bytes: Vec<u8>,
        mut reservation: Reservation,
    ) -> crate::Result<Self> {
        if bytes.capacity() > reservation.bytes() {
            return Err("video asset allocation exceeds its reservation".into());
        }
        reservation
            .resize(bytes.capacity())
            .map_err(|error| error.to_string())?;
        Ok(Self {
            source: Encoded::Accounted(Arc::new(AccountedBytes {
                bytes,
                _reservation: reservation,
            })),
            stats: Arc::default(),
        })
    }

    /// Clone a descriptor for background processing without reopening the source path.
    pub fn try_clone_file(&self) -> io::Result<Option<File>> {
        match &self.source {
            Encoded::File(asset) => asset.file.try_clone().map(Some),
            _ => Ok(None),
        }
    }

    pub(crate) fn is_comparison(&self) -> bool {
        matches!(self.source, Encoded::Comparison(_))
    }

    pub fn stats(&self) -> Arc<StreamStats> {
        self.stats.clone()
    }
    /// Length of the encoded stream in bytes.
    pub fn encoded_bytes(&self) -> usize {
        match &self.source {
            Encoded::Comparison(bytes) => bytes.len(),
            Encoded::Accounted(asset) => asset.bytes.len(),
            Encoded::File(asset) => asset.len,
        }
    }
}
pub(crate) struct Cursor {
    asset: VideoAsset,
    offset: usize,
}
fn open(asset: &mut VideoAsset, _: &str) -> Cursor {
    asset.stats.opens.fetch_add(1, Ordering::Relaxed);
    Cursor {
        asset: asset.clone(),
        offset: 0,
    }
}
fn read(cursor: &mut Cursor, output: &mut [c_char]) -> i64 {
    cursor.asset.stats.reads.fetch_add(1, Ordering::Relaxed);
    let n = output
        .len()
        .min(cursor.asset.encoded_bytes().saturating_sub(cursor.offset));
    if n == 0 {
        return 0;
    }
    // SAFETY: c_char and u8 are byte-sized with the same alignment, and
    // all byte patterns are valid. This retains output's exclusive borrow.
    let output = unsafe { std::slice::from_raw_parts_mut(output.as_mut_ptr().cast::<u8>(), n) };
    let read = match &cursor.asset.source {
        Encoded::Comparison(bytes) => {
            output.copy_from_slice(&bytes[cursor.offset..cursor.offset + n]);
            n
        }
        Encoded::Accounted(asset) => {
            output.copy_from_slice(&asset.bytes[cursor.offset..cursor.offset + n]);
            n
        }
        Encoded::File(asset) => loop {
            match asset.file.read_at(output, cursor.offset as u64) {
                Ok(0) => return -1, // The file was truncated below its advertised size.
                Ok(read) => break read,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return -1,
            }
        },
    };
    cursor.offset += read;
    read as i64
}
fn seek(cursor: &mut Cursor, offset: i64) -> i64 {
    cursor.asset.stats.seeks.fetch_add(1, Ordering::Relaxed);
    match usize::try_from(offset) {
        Ok(n) if n <= cursor.asset.encoded_bytes() => {
            cursor.offset = n;
            offset
        }
        _ => -1,
    }
}
fn size(cursor: &mut Cursor) -> i64 {
    cursor.asset.stats.sizes.fetch_add(1, Ordering::Relaxed);
    i64::try_from(cursor.asset.encoded_bytes()).unwrap_or(-1)
}
#[allow(clippy::boxed_local)] // libmpv2 StreamClose owns and releases the cookie.
fn close(cursor: Box<Cursor>) {
    cursor.asset.stats.closes.fetch_add(1, Ordering::Relaxed);
}
const SOURCE_URLS: [&str; 2] = ["asset://video", "asset://replacement"];

/// Two source names let old demuxers reopen their source until the new image
/// is ready. Open cursors keep their own asset even after its name is retired.
#[derive(Clone)]
pub(crate) struct Sources(Arc<Mutex<[Option<VideoAsset>; 2]>>);

impl Sources {
    pub fn new(asset: VideoAsset) -> Self {
        Self(Arc::new(Mutex::new([Some(asset), None])))
    }

    pub fn set(&self, index: usize, asset: Option<VideoAsset>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner())[index] = asset;
    }

    pub fn url(index: usize) -> &'static str {
        SOURCE_URLS[index]
    }
}

fn open_source(sources: &mut Sources, uri: &str) -> Cursor {
    let asset = SOURCE_URLS
        .iter()
        .position(|url| *url == uri)
        .and_then(|index| sources.0.lock().unwrap_or_else(|e| e.into_inner())[index].clone());
    let mut asset = asset.unwrap_or_else(|| VideoAsset::new(Arc::from([])));
    open(&mut asset, uri)
}

pub(crate) unsafe fn register(mpv: &mut Mpv, sources: Sources) -> Result<(), String> {
    unsafe {
        mpv.register_owned_protocol(
            "asset",
            sources,
            open_source,
            close,
            read,
            Some(seek),
            Some(size),
        )
    }
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn file_streams_have_independent_seek_positions() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let mut asset = VideoAsset::from_file(File::open(path).unwrap()).unwrap();
        let expected = include_bytes!("../Cargo.toml");
        let mut first = open(&mut asset, "asset://video");
        let mut second = open(&mut asset, "asset://video");
        let mut buffer = [0; 2];

        assert_eq!(
            seek(&mut first, expected.len() as i64 - 1),
            size(&mut first) - 1
        );
        assert_eq!(read(&mut first, &mut buffer), 1);
        assert_eq!(buffer[0] as u8, expected[expected.len() - 1]);
        assert_eq!(read(&mut first, &mut buffer), 0);
        assert_eq!(read(&mut second, &mut buffer), 2);
        assert_eq!(buffer.map(|byte| byte as u8), expected[..2]);
    }

    #[test]
    fn a_truncated_file_returns_a_read_error_before_the_original_eof() {
        let path =
            std::env::temp_dir().join(format!("lwe-video-truncation-{}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(path).unwrap();
        file.set_len(2).unwrap();
        let mut asset = VideoAsset::from_file(file.try_clone().unwrap()).unwrap();
        let mut cursor = open(&mut asset, "asset://video");
        assert_eq!(seek(&mut cursor, 1), 1);
        file.set_len(1).unwrap();
        assert_eq!(read(&mut cursor, &mut [0]), -1);
    }

    #[test]
    fn accounted_read_reserves_before_reading_and_charges_the_last_clone() {
        use std::io::{self, Read};
        use wallpaperengine_resources::Budget;

        struct Probe {
            budget: Budget,
            bytes: &'static [u8],
        }
        impl Read for Probe {
            fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
                assert_eq!(self.budget.used(), 4);
                self.bytes.read(output)
            }
        }
        let budget = Budget::new(8).unwrap();
        let asset = VideoAsset::read_accounted(
            Probe {
                budget: budget.clone(),
                bytes: b"1234",
            },
            4,
            &budget,
        )
        .unwrap();
        assert!(!asset.is_comparison());
        let clone = asset.clone();
        drop(asset);
        assert_eq!(budget.used(), 4);
        drop(clone);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn accounted_reads_reject_over_budget_or_mismatched_length_without_retaining_charge() {
        struct MustNotRead;
        impl std::io::Read for MustNotRead {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                panic!("budget rejection must precede read");
            }
        }
        let budget = Budget::new(4).unwrap();
        assert!(VideoAsset::read_accounted(MustNotRead, 5, &budget).is_err());
        assert!(VideoAsset::read_accounted(&b"x"[..], 2, &budget).is_err());
        assert!(VideoAsset::read_accounted(&b"xyz"[..], 2, &budget).is_err());
        assert!(VideoAsset::from_reserved_bytes(vec![0; 4], budget.reserve(2).unwrap()).is_err());
        assert_eq!(budget.used(), 0);
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        Open,
        Read,
        Seek,
        Size,
        Close,
    }
    struct Probe {
        fault: Fault,
        closes: Arc<AtomicUsize>,
        bytes: Vec<u8>,
        offset: usize,
        hits: Arc<AtomicUsize>,
    }
    fn open_probe(data: &mut (Fault, Arc<AtomicUsize>, Arc<AtomicUsize>), _: &str) -> Probe {
        if data.0 == Fault::Open {
            data.2.fetch_add(1, Ordering::SeqCst);
        }
        assert!(data.0 != Fault::Open, "open panic probe");
        Probe {
            fault: data.0,
            closes: data.1.clone(),
            bytes: crate::tests::wav().to_vec(),
            hits: data.2.clone(),
            offset: 0,
        }
    }
    fn read_probe(p: &mut Probe, out: &mut [c_char]) -> i64 {
        if p.fault == Fault::Read {
            p.hits.fetch_add(1, Ordering::SeqCst);
        }
        assert!(p.fault != Fault::Read, "read panic probe");
        let n = out.len().min(p.bytes.len().saturating_sub(p.offset));
        for (out, input) in out[..n].iter_mut().zip(&p.bytes[p.offset..p.offset + n]) {
            *out = *input as c_char;
        }
        p.offset += n;
        n as i64
    }
    fn seek_probe(p: &mut Probe, _: i64) -> i64 {
        if p.fault == Fault::Seek {
            p.hits.fetch_add(1, Ordering::SeqCst);
        }
        assert!(p.fault != Fault::Seek, "seek panic probe");
        0
    }
    fn size_probe(p: &mut Probe) -> i64 {
        if p.fault == Fault::Size {
            p.hits.fetch_add(1, Ordering::SeqCst);
        }
        assert!(p.fault != Fault::Size, "size panic probe");
        p.bytes.len() as i64
    }
    #[allow(clippy::boxed_local)]
    fn close_probe(p: Box<Probe>) {
        p.closes.fetch_add(1, Ordering::SeqCst);
        if p.fault == Fault::Close {
            p.hits.fetch_add(1, Ordering::SeqCst);
        }
        assert!(p.fault != Fault::Close, "close panic probe");
    }
    #[test]
    fn real_mpv_contains_stream_callback_panics_and_still_joins() {
        for fault in [
            Fault::Open,
            Fault::Read,
            Fault::Seek,
            Fault::Size,
            Fault::Close,
        ] {
            let mut mpv = Box::new(
                Mpv::with_initializer(|init| {
                    for (k, v) in [
                        ("config", "no"),
                        ("load-scripts", "no"),
                        ("clipboard-backends", ""),
                        ("vo", "null"),
                        ("ao", "null"),
                        ("volume", "0"),
                    ] {
                        init.set_option(k, v)?;
                    }
                    Ok(())
                })
                .unwrap(),
            );
            let closed = Arc::new(AtomicUsize::new(0));
            let hits = Arc::new(AtomicUsize::new(0));
            unsafe {
                mpv.register_owned_protocol(
                    "probe",
                    (fault, closed.clone(), hits.clone()),
                    open_probe,
                    close_probe,
                    read_probe,
                    Some(seek_probe),
                    Some(size_probe),
                )
            }
            .unwrap();
            mpv.command("loadfile", &["probe://bad"]).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if matches!(
                    mpv.wait_event(0.02),
                    Some(Err(_)) | Some(Ok(libmpv2::events::Event::EndFile(_)))
                ) {
                    break;
                }
            }
            drop(mpv);
            assert!(hits.load(Ordering::SeqCst) > 0, "fault callback must run");
            assert_eq!(
                closed.load(Ordering::SeqCst),
                if fault == Fault::Open { 0 } else { 1 }
            );
        }
    }
}

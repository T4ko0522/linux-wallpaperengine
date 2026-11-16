use libmpv2::Mpv;
use std::{
    ffi::c_char,
    io::{ErrorKind, Read},
    sync::{
        Arc,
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
pub struct MemoryAsset {
    bytes: Encoded,
    stats: Arc<StreamStats>,
}

impl std::fmt::Debug for MemoryAsset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryAsset")
            .field("encoded_bytes", &self.encoded_bytes())
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
enum Encoded {
    Comparison(Arc<[u8]>),
    Accounted(Arc<AccountedBytes>),
}

struct AccountedBytes {
    bytes: Vec<u8>,
    _reservation: Reservation,
}

impl MemoryAsset {
    /// Unaccounted bytes for explicit stock comparison only.
    pub fn new(bytes: Arc<[u8]>) -> Self {
        Self {
            bytes: Encoded::Comparison(bytes),
            stats: Arc::default(),
        }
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
            bytes: Encoded::Accounted(Arc::new(AccountedBytes {
                bytes,
                _reservation: reservation,
            })),
            stats: Arc::default(),
        })
    }

    pub fn is_accounted(&self) -> bool {
        matches!(self.bytes, Encoded::Accounted(_))
    }

    fn as_bytes(&self) -> &[u8] {
        match &self.bytes {
            Encoded::Comparison(bytes) => bytes,
            Encoded::Accounted(asset) => &asset.bytes,
        }
    }
    pub fn stats(&self) -> Arc<StreamStats> {
        self.stats.clone()
    }
    /// Tracked encoded buffer only, not decoder RSS or GPU allocation.
    pub fn encoded_bytes(&self) -> usize {
        self.as_bytes().len()
    }
}
pub(crate) struct Cursor {
    asset: MemoryAsset,
    offset: usize,
}
fn open(asset: &mut MemoryAsset, _: &str) -> Cursor {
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
    for (out, input) in output
        .iter_mut()
        .zip(&cursor.asset.as_bytes()[cursor.offset..cursor.offset + n])
    {
        *out = *input as c_char;
    }
    cursor.offset += n;
    n as i64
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
pub(crate) unsafe fn register(mpv: &mut Mpv, asset: MemoryAsset) -> Result<(), String> {
    unsafe {
        mpv.register_owned_protocol("asset", asset, open, close, read, Some(seek), Some(size))
    }
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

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
        let asset = MemoryAsset::read_accounted(
            Probe {
                budget: budget.clone(),
                bytes: b"1234",
            },
            4,
            &budget,
        )
        .unwrap();
        assert!(asset.is_accounted());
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
        assert!(MemoryAsset::read_accounted(MustNotRead, 5, &budget).is_err());
        assert!(MemoryAsset::read_accounted(&b"x"[..], 2, &budget).is_err());
        assert!(MemoryAsset::read_accounted(&b"xyz"[..], 2, &budget).is_err());
        assert!(MemoryAsset::from_reserved_bytes(vec![0; 4], budget.reserve(2).unwrap()).is_err());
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

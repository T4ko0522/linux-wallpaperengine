use std::io;

/// Session gain starts at zero. Muting never changes the requested gain.
#[derive(Default)]
pub struct PcmGain {
    gain: f32,
    muted: bool,
}
impl PcmGain {
    pub fn set_gain(&mut self, gain: f32) -> io::Result<()> {
        if !gain.is_finite() || !(0.0..=1.0).contains(&gain) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid PCM gain",
            ));
        }
        self.gain = gain;
        Ok(())
    }
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }
    pub fn sample(&self, sample: f32) -> f32 {
        if self.muted || self.gain == 0.0 {
            0.0
        } else {
            sample * self.gain
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::SharedBudget;
    #[test]
    fn init_byte_carries_pcm_then_wakeup_with_close_on_exec() {
        use std::os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::net::UnixStream,
        };
        let pool = PcmPool::new(&SharedBudget::default()).unwrap();
        let wake = crate::web::wake::Wake::new().unwrap();
        let (parent, child) = UnixStream::pair().unwrap();
        pool.send_init_byte(parent.as_raw_fd(), 0x51, &wake)
            .unwrap();
        let mut byte = 0u8;
        let mut vector = libc::iovec {
            iov_base: (&mut byte as *mut u8).cast(),
            iov_len: 1,
        };
        let mut control = [0usize; 8];
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut vector;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = size_of_val(&control);
        assert_eq!(
            unsafe { libc::recvmsg(child.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) },
            1
        );
        assert_eq!(byte, 0x51);
        assert_eq!(message.msg_flags & libc::MSG_CTRUNC, 0);
        let header = unsafe { libc::CMSG_FIRSTHDR(&message) };
        assert!(!header.is_null());
        assert_eq!(unsafe { (*header).cmsg_level }, libc::SOL_SOCKET);
        assert_eq!(unsafe { (*header).cmsg_type }, libc::SCM_RIGHTS);
        assert_eq!(unsafe { (*header).cmsg_len }, unsafe {
            libc::CMSG_LEN(2 * size_of::<i32>() as u32) as usize
        });
        assert!(unsafe { libc::CMSG_NXTHDR(&message, header) }.is_null());
        let descriptors = unsafe { libc::CMSG_DATA(header).cast::<i32>() };
        let pcm = unsafe { OwnedFd::from_raw_fd(descriptors.read_unaligned()) };
        let event = unsafe { OwnedFd::from_raw_fd(descriptors.add(1).read_unaligned()) };
        for fd in [&pcm, &event] {
            assert_eq!(
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) },
                libc::FD_CLOEXEC
            );
        }
        let mut magic = [0u8; 4];
        assert_eq!(
            unsafe { libc::pread(pcm.as_raw_fd(), magic.as_mut_ptr().cast(), 4, 0) },
            4
        );
        assert_eq!(u32::from_le_bytes(magic), 0x57455043);
        wake.notify();
        let mut count = 0u64;
        assert_eq!(
            unsafe { libc::read(event.as_raw_fd(), (&mut count as *mut u64).cast(), 8) },
            8
        );
        assert_eq!(count, 1);
    }
    #[test]
    fn ring_reserves_cpu_only_and_held_packet_owns_reservation() {
        let budget = SharedBudget::default();
        let mut pool = PcmPool::new(&budget).unwrap();
        assert_eq!(budget.used(), 0);
        assert_eq!(budget.cpu_used(), BYTES);
        publish(&pool, 0, 1, 1, 1234);
        let packet = pool.next().unwrap().unwrap();
        assert_eq!(packet.samples()[0], 0.5);
        assert_eq!(packet.sequence(), 1);
        assert!(!pool.readers_finished());
        assert_eq!(budget.cpu_used(), BYTES + 3840);
        drop(pool);
        assert_eq!(budget.cpu_used(), 3840);
        drop(packet);
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn child_overwriting_returned_packet_cannot_change_validated_samples() {
        use std::process::Command;
        let mut pool = PcmPool::new(&SharedBudget::default()).unwrap();
        publish(&pool, 0, 1, 1, 1234);
        let packet = pool.next().unwrap().unwrap();
        assert!(packet.samples().iter().all(|v| *v == 0.5));
        // An external process deliberately ignores READING and overwrites data/metadata.
        let path = format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            pool.mapping.file.as_raw_fd()
        );
        let status = Command::new("python3").arg("-c").arg(
            "import os,sys,struct; f=os.open(sys.argv[1],os.O_RDWR); os.pwrite(f,struct.pack('<f',float('nan'))*960,128); os.pwrite(f,b'\\xff'*56,72)"
        ).arg(path).status().unwrap();
        assert!(status.success());
        assert!(
            packet.samples().iter().all(|v| *v == 0.5),
            "child mutated an already validated safe slice"
        );
        assert_eq!(packet.sequence(), 1);
    }
    #[test]
    fn malformed_packets_fail_closed_without_exposing_samples() {
        for (offset, value) in [
            (4, 2),
            (8, 8),
            (12, 44100),
            (16, 2048),
            (20, 2),
            (24, 0),
            (32, 0),
            (40, 0),
            (48, u64::MAX),
            (56, 999999),
        ] {
            let mut pool = PcmPool::new(&SharedBudget::default()).unwrap();
            publish(&pool, 0, 1, 1, 1234);
            unsafe {
                let p = pool.mapping.ptr.as_ptr().add(HEADER + offset);
                if offset < 24 {
                    p.cast::<u32>().write(value as u32);
                } else {
                    p.cast::<u64>().write(value);
                }
            }
            assert!(pool.next().is_err(), "offset={offset}");
            assert!(pool.readers_finished());
            assert!(pool.next().is_err(), "failure is sticky");
        }
    }
    #[test]
    fn restart_sequence_is_separate_from_contiguous_ring_order() {
        let mut pool = PcmPool::new(&SharedBudget::default()).unwrap();
        for (slot, generation, seq) in [(0, 1, 1), (1, 1, 2), (2, 2, 1), (3, 2, 2)] {
            publish(&pool, slot, generation, seq, 1234 + slot as u64 * 10);
            let packet = pool.next().unwrap().unwrap();
            assert_eq!(packet.generation(), generation);
            assert_eq!(packet.sequence(), seq);
        }
        publish(&pool, 4, 1, 3, 1274);
        assert!(pool.next().is_err(), "late old stream must fail");
    }
    #[test]
    fn sequence_gap_regressing_time_nonfinite_and_overflow_are_errors() {
        for case in 0..4 {
            let mut pool = PcmPool::new(&SharedBudget::default()).unwrap();
            publish(&pool, 0, 1, 1, 1234);
            drop(pool.next().unwrap().unwrap());
            publish(
                &pool,
                1,
                1,
                if case == 0 { 3 } else { 2 },
                if case == 1 { 1233 } else { 1244 },
            );
            if case == 2 {
                unsafe {
                    pool.mapping
                        .ptr
                        .as_ptr()
                        .add(HEADER + STRIDE + 64)
                        .cast::<f32>()
                        .write(f32::NAN);
                }
            }
            if case == 3 {
                pool.mapping.atomic(24).store(1, Ordering::Release);
            }
            assert!(pool.next().is_err(), "case={case}");
        }
    }
    #[test]
    fn pcm_capacity_uses_common_cpu_limit_not_image_limit() {
        let cpu = wallpaperengine_resources::Budget::new(BYTES).unwrap();
        let budget =
            SharedBudget::with_cpu_budget(cpu.clone(), 1, std::num::NonZeroUsize::new(1).unwrap());
        let pool = PcmPool::new(&budget).unwrap();
        assert!(PcmPool::new(&budget).is_err());
        assert!(cpu.reserve(1).is_err());
        assert_eq!(budget.used(), 0);
        drop(pool);
        assert_eq!(cpu.used(), 0);
    }
    #[test]
    fn snapshots_are_bounded_and_release_ring_slots_before_packet_drop() {
        let budget = SharedBudget::default();
        let mut pool = PcmPool::new(&budget).unwrap();
        let mut held = Vec::new();
        for slot in 0..SLOTS {
            publish(&pool, slot, 1, slot as u64 + 1, 1234 + slot as u64 * 10);
            held.push(pool.next().unwrap().unwrap());
            assert_eq!(
                pool.mapping
                    .atomic(HEADER + slot * STRIDE)
                    .load(Ordering::Acquire),
                0
            );
        }
        assert_eq!(budget.cpu_used(), BYTES + 16 * 3840);
        publish(&pool, 0, 1, 17, 1394);
        assert!(pool.next().unwrap().is_none());
        assert_eq!(pool.mapping.atomic(HEADER).load(Ordering::Acquire), 2);
        assert!(
            pool.discard_next().unwrap(),
            "stop draining must ignore held snapshot cap"
        );
        assert!(!pool.readers_finished());
        publish(&pool, 1, 1, 18, 1404);
        drop(held.pop());
        let packet = pool.next().unwrap().unwrap();
        assert_eq!(packet.sequence(), 18);
        assert_eq!(held[0].samples()[0], 0.5);
        drop((pool, packet, held));
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn snapshot_admission_failure_returns_source_slot_without_leaking_reader() {
        let cpu = wallpaperengine_resources::Budget::new(BYTES + 3839).unwrap();
        let budget = SharedBudget::with_cpu_budget(cpu, 1, std::num::NonZeroUsize::new(1).unwrap());
        let mut pool = PcmPool::new(&budget).unwrap();
        publish(&pool, 0, 1, 1, 1234);
        assert!(pool.next().is_err());
        assert_eq!(budget.cpu_used(), BYTES);
        assert!(pool.readers_finished());
        assert_eq!(pool.mapping.atomic(HEADER).load(Ordering::Acquire), 0);
    }
    #[test]
    fn stopping_discards_valid_packets_without_any_snapshot_capacity() {
        let cpu = wallpaperengine_resources::Budget::new(BYTES).unwrap();
        let budget = SharedBudget::with_cpu_budget(cpu, 1, std::num::NonZeroUsize::new(1).unwrap());
        let mut pool = PcmPool::new(&budget).unwrap();
        publish(&pool, 0, 1, 1, 1234);
        assert!(pool.discard_next().unwrap());
        assert_eq!(pool.mapping.atomic(HEADER).load(Ordering::Acquire), 0);
        assert!(pool.readers_finished());
        assert_eq!(budget.cpu_used(), BYTES);
        assert!(!pool.discard_next().unwrap());
    }
    fn stolen_slot_owner(malformed: bool) {
        let budget = SharedBudget::default();
        let mut pool = PcmPool::new(&budget).unwrap();
        publish(&pool, 0, 1, 1, 1234);
        let path = format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            pool.mapping.file.as_raw_fd()
        );
        AFTER_CLAIM.with(|hook| *hook.borrow_mut() = Some(Box::new(move || {
            let script = "import os,sys,struct; f=os.open(sys.argv[1],os.O_RDWR); assert struct.unpack('<I',os.pread(f,4,64))[0]==3; os.pwrite(f,struct.pack('<I',1),64); os.pwrite(f,struct.pack('<I',9),68) if sys.argv[2]=='1' else None";
            assert!(std::process::Command::new("python3").arg("-c").arg(script).arg(path).arg(if malformed {"1"} else {"0"}).status().unwrap().success());
        })));
        let result = pool.next();
        let failed = result.is_err();
        drop(result);
        assert_eq!(
            pool.mapping.atomic(HEADER).load(Ordering::Acquire),
            1,
            "return must not overwrite another writer"
        );
        assert!(failed);
        assert!(pool.readers_finished());
        assert_eq!(budget.cpu_used(), BYTES);
        pool.mapping.atomic(HEADER).store(0, Ordering::Release);
        assert!(
            pool.check().is_err(),
            "child cannot clear parent ownership failure"
        );
        assert!(pool.next().is_err());
    }
    #[test]
    fn stolen_slot_owner_after_valid_read_is_sticky() {
        stolen_slot_owner(false);
    }
    #[test]
    fn stolen_slot_owner_on_validation_error_is_sticky() {
        stolen_slot_owner(true);
    }
    fn publish(pool: &PcmPool, slot: usize, generation: u64, seq: u64, pts: u64) {
        let m = &pool.mapping;
        let b = HEADER + slot * STRIDE;
        unsafe {
            for (offset, val) in [(4, 1), (8, 2), (12, 48000), (16, 480), (20, 1)] {
                m.ptr.as_ptr().add(b + offset).cast::<u32>().write(val);
            }
            for (offset, val) in [
                (24, m.session),
                (32, generation),
                (40, seq),
                (48, pts),
                (56, 3840),
            ] {
                m.ptr.as_ptr().add(b + offset).cast::<u64>().write(val);
            }
            for i in 0..960 {
                m.ptr.as_ptr().add(b + 64 + i * 4).cast::<f32>().write(0.5);
            }
        }
        m.atomic(b).store(2, Ordering::Release);
    }
}

use super::SharedBudget;
use std::{
    fs::File,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::FileExt,
    },
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
};
const HEADER: usize = 64;
const STRIDE: usize = 4096;
const SLOTS: usize = 16;
const BYTES: usize = HEADER + SLOTS * STRIDE;
static SESSION: AtomicU64 = AtomicU64::new(1);
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct Mapping {
    ptr: NonNull<u8>,
    file: File,
    session: u64,
    ownership_failed: AtomicBool,
    readers: Arc<AtomicUsize>,
    budget: SharedBudget,
    _reservation: wallpaperengine_resources::Reservation,
}
// Only fixed-offset state atomics are accessed through the mapping. Data and
// metadata cross the trust boundary via pread into parent-owned storage.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
impl Mapping {
    fn atomic(&self, offset: usize) -> &AtomicU32 {
        unsafe { &*self.ptr.as_ptr().add(offset).cast() }
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), BYTES);
        }
    }
}
#[derive(Clone)]
pub(crate) struct PcmLease {
    _mapping: Arc<Mapping>,
}
pub(crate) struct PcmPool {
    mapping: Arc<Mapping>,
    cursor: usize,
    generation: u64,
    sequence: u64,
    pts: u64,
    failed: bool,
}
impl PcmPool {
    pub(crate) fn new(budget: &SharedBudget) -> io::Result<Self> {
        let reservation = budget.reserve_pcm(BYTES)?;
        let session = SESSION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| invalid("PCM session identity exhausted"))?;
        let fd = unsafe {
            libc::memfd_create(
                c"web-pcm".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(BYTES as u64)?;
        if unsafe {
            libc::fcntl(
                fd,
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                BYTES,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let ptr = NonNull::new(ptr.cast::<u8>()).unwrap();
        unsafe {
            for (off, val) in [
                (0, 0x57455043),
                (4, 1),
                (8, SLOTS as u32),
                (12, STRIDE as u32),
            ] {
                ptr.as_ptr().add(off).cast::<u32>().write(val);
            }
            ptr.as_ptr().add(16).cast::<u64>().write(session);
        }
        Ok(Self {
            mapping: Arc::new(Mapping {
                ptr,
                file,
                session,
                ownership_failed: AtomicBool::new(false),
                readers: Arc::new(AtomicUsize::new(0)),
                budget: budget.clone(),
                _reservation: reservation,
            }),
            cursor: 0,
            generation: 0,
            sequence: 0,
            pts: 0,
            failed: false,
        })
    }
    pub(crate) fn lease(&self) -> PcmLease {
        PcmLease {
            _mapping: self.mapping.clone(),
        }
    }
    pub(crate) fn session(&self) -> u64 {
        self.mapping.session
    }
    pub(crate) fn readers_finished(&self) -> bool {
        self.mapping.readers.load(Ordering::Acquire) == 0
    }
    pub(crate) fn status(&self) -> PcmStatus {
        PcmStatus {
            callbacks: self.mapping.atomic(32).load(Ordering::Acquire),
            stops: self.mapping.atomic(36).load(Ordering::Acquire),
            active: self.mapping.atomic(28).load(Ordering::Acquire) != 0,
            close_errors: self.mapping.atomic(40).load(Ordering::Acquire),
        }
    }
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.mapping.ownership_failed.load(Ordering::Acquire) {
            return Err(invalid("PCM slot ownership lost during return"));
        }
        let error = self.mapping.atomic(24).load(Ordering::Acquire);
        if self.failed || error != 0 {
            return Err(io::Error::other(format!(
                "PCM transport failed: code={error}, malformed={}",
                self.failed
            )));
        }
        Ok(())
    }
    pub(crate) fn next(&mut self) -> io::Result<Option<PcmPacket>> {
        self.receive(false).map(|(_, packet)| packet)
    }
    pub(crate) fn discard_next(&mut self) -> io::Result<bool> {
        self.receive(true).map(|(received, _)| received)
    }
    fn receive(&mut self, discard: bool) -> io::Result<(bool, Option<PcmPacket>)> {
        self.check()?;
        let result = self.next_inner(discard);
        // SlotClaim has been dropped on every path, including validation errors.
        self.check()?;
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn next_inner(&mut self, discard: bool) -> io::Result<(bool, Option<PcmPacket>)> {
        let m = &self.mapping;
        if !discard && m.readers.load(Ordering::Acquire) >= SLOTS {
            return Ok((false, None));
        }
        let b = HEADER + self.cursor * STRIDE;
        match m
            .atomic(b)
            .compare_exchange(2, 3, Ordering::Acquire, Ordering::Relaxed)
        {
            Ok(_) => {}
            Err(0 | 1 | 3) => return Ok((false, None)),
            Err(_) => return Err(invalid("invalid PCM slot state")),
        }
        // RAII returns the source slot on success and on every read/validation error.
        let _slot = SlotClaim {
            mapping: m,
            offset: b,
        };
        #[cfg(test)]
        AFTER_CLAIM.with(|hook| {
            if let Some(action) = hook.borrow_mut().take() {
                action();
            }
        });
        let mut metadata = [0u8; 64];
        m.file.read_exact_at(&mut metadata, b as u64)?;
        let u32_at = |offset| u32::from_le_bytes(metadata[offset..offset + 4].try_into().unwrap());
        let u64_at = |offset| u64::from_le_bytes(metadata[offset..offset + 8].try_into().unwrap());
        if u32_at(4) != 1
            || u32_at(8) != 2
            || u32_at(12) != 48000
            || u32_at(16) != 480
            || u32_at(20) != 1
            || u64_at(24) != m.session
            || u64_at(56) != 3840
        {
            return Err(invalid("invalid PCM format, session or length"));
        }
        let (generation, seq, pts) = (u64_at(32), u64_at(40), u64_at(48));
        if generation == 0
            || generation < self.generation
            || seq == 0
            || pts == 0
            || pts > i64::MAX as u64
            || (generation == self.generation
                && (self.sequence.checked_add(1) != Some(seq) || pts < self.pts))
            || (generation > self.generation && seq != 1)
        {
            return Err(invalid("invalid PCM generation, sequence or timebase"));
        }
        let reservation = if discard {
            None
        } else {
            Some(m.budget.reserve_pcm(3840)?)
        };
        let mut samples = [0f32; 960];
        // Every f32 bit pattern is valid. The kernel writes only parent-owned bytes;
        // no Rust reference to child-writable sample storage is ever constructed.
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(samples.as_mut_ptr().cast::<u8>(), 3840) };
        m.file.read_exact_at(bytes, (b + 64) as u64)?;
        if samples.iter().any(|v| !v.is_finite()) {
            return Err(invalid("non-finite PCM sample"));
        }
        let packet = reservation.map(|reservation| {
            m.readers.fetch_add(1, Ordering::AcqRel);
            PcmPacket {
                samples: Box::new(samples),
                _reservation: reservation,
                _reader: SnapshotReader(m.readers.clone()),
                session: m.session,
                generation,
                sequence: seq,
                pts,
            }
        });
        self.generation = generation;
        self.sequence = seq;
        self.pts = pts;
        self.cursor = (self.cursor + 1) % SLOTS;
        Ok((true, packet))
    }
    /// Attach PCM then wakeup descriptors to the first framed init byte.
    pub(crate) fn send_init_byte(
        &self,
        socket: i32,
        byte: u8,
        wake: &super::wake::Wake,
    ) -> io::Result<()> {
        let mut byte = byte;
        let mut iov = libc::iovec {
            iov_base: (&mut byte as *mut u8).cast(),
            iov_len: 1,
        };
        // usize array provides cmsghdr alignment.
        let mut ancillary = [0usize; 8];
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = ancillary.as_mut_ptr().cast();
        let descriptors = [self.mapping.file.as_raw_fd(), wake.as_raw_fd()];
        let descriptor_bytes = size_of_val(&descriptors) as u32;
        msg.msg_controllen = unsafe { libc::CMSG_SPACE(descriptor_bytes) as usize };
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(descriptor_bytes) as usize;
            libc::CMSG_DATA(cmsg)
                .cast::<i32>()
                .copy_from_nonoverlapping(descriptors.as_ptr(), descriptors.len());
        }
        loop {
            let n = unsafe { libc::sendmsg(socket, &msg, libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) };
            if n == 1 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PcmStatus {
    pub callbacks: u32,
    pub stops: u32,
    pub active: bool,
    /// Known capture socket teardown events observed after requested browser close.
    pub close_errors: u32,
}
struct SlotClaim<'a> {
    mapping: &'a Mapping,
    offset: usize,
}
impl Drop for SlotClaim<'_> {
    fn drop(&mut self) {
        if self
            .mapping
            .atomic(self.offset)
            .compare_exchange(3, 0, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            // Keep the new owner untouched; the child cannot reset this local flag.
            self.mapping.ownership_failed.store(true, Ordering::Release);
        }
    }
}

/// Immutable parent-owned 480-frame stereo snapshot at 48 kHz, planar finite f32.
/// Source slots are returned immediately; at most 16 snapshots may be held per pool.
/// PTS is milliseconds since Unix epoch (CEF capture time), not a monotonic runtime clock.
pub struct PcmPacket {
    samples: Box<[f32; 960]>,
    _reservation: wallpaperengine_resources::Reservation,
    _reader: SnapshotReader,
    session: u64,
    generation: u64,
    sequence: u64,
    pts: u64,
}
impl PcmPacket {
    pub fn session(&self) -> u64 {
        self.session
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    pub fn pts_millis(&self) -> u64 {
        self.pts
    }
    pub fn samples(&self) -> &[f32] {
        self.samples.as_slice()
    }
    /// Caller owns output storage. No sink or allocation is created here.
    pub fn process(&self, gain: &PcmGain, output: &mut [f32; 960]) {
        for (out, sample) in output.iter_mut().zip(self.samples()) {
            *out = gain.sample(*sample);
        }
    }
}
struct SnapshotReader(Arc<AtomicUsize>);
impl Drop for SnapshotReader {
    fn drop(&mut self) {
        // PcmPacket drops payload and its reservation before this reader lease.
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
thread_local! {
    static AFTER_CLAIM: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

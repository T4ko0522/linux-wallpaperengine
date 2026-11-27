use super::wake::Wake;
use std::{
    fs::File,
    io,
    num::NonZeroUsize,
    os::fd::{AsRawFd, FromRawFd},
    os::unix::fs::FileExt,
    ptr::NonNull,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
};
use wallpaperengine_resources::{Budget as CpuBudget, Reservation as CpuReservation};

pub const DEFAULT_BUDGET: usize = 256 * 1024 * 1024;
// Keep in sync with the tmpfs size in native/web-host.
const PROFILE_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_SLOTS: usize = 3;
const MAGIC: u32 = 0x5745494d;
const FREE: u32 = 0;
const READY: u32 = 2;
const READING: u32 = 3;
// A separate read per row pays off when each gap would copy several KiB.
const MIN_SKIPPED_BYTES_PER_ROW: usize = 4 * 1024;
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Share one budget across runtime CPU consumers, including Web sessions and previews.
#[derive(Clone)]
pub struct SharedBudget(Arc<Budget>);
struct Budget {
    cpu: CpuBudget,
    image_limit: AtomicUsize,
    image_slots: AtomicUsize,
    shutdown_timeout_ms: Mutex<Option<u32>>,
    session_limit: usize,
    usage: Mutex<Usage>,
}
#[derive(Default)]
struct Usage {
    image_bytes: usize,
    sessions: usize,
}
#[derive(Clone, Copy)]
enum Resource {
    Image(usize),
    Profile,
}
impl Default for SharedBudget {
    fn default() -> Self {
        Self::new(DEFAULT_BUDGET)
    }
}
impl SharedBudget {
    pub fn new(limit: usize) -> Self {
        Self::with_session_limit(limit, NonZeroUsize::new(16).unwrap())
    }
    pub fn with_session_limit(limit: usize, sessions: NonZeroUsize) -> Self {
        Self::with_cpu_budget(CpuBudget::default(), limit, sessions)
    }
    /// Use the runtime's CPU budget for image buffers and Web profiles.
    pub fn with_cpu_budget(cpu: CpuBudget, image_limit: usize, sessions: NonZeroUsize) -> Self {
        Self(Arc::new(Budget {
            cpu,
            image_limit: AtomicUsize::new(image_limit),
            image_slots: AtomicUsize::new(DEFAULT_SLOTS),
            shutdown_timeout_ms: Mutex::new(None),
            session_limit: sessions.get(),
            usage: Mutex::new(Usage::default()),
        }))
    }
    pub fn sessions(&self) -> usize {
        self.usage().sessions
    }
    /// New pools use this slot count. Existing mappings and snapshots stay alive.
    pub fn set_image_slots(&self, count: NonZeroUsize) {
        self.0.image_slots.store(count.get(), Ordering::Release);
    }
    pub fn image_slots(&self) -> NonZeroUsize {
        NonZeroUsize::new(self.0.image_slots.load(Ordering::Acquire))
            .expect("positive configured image count")
    }
    /// Existing image reservations remain valid after lowering the limit.
    pub fn set_image_limit(&self, bytes: usize) {
        let _usage = self.usage();
        self.0.image_limit.store(bytes, Ordering::Release);
    }
    /// Applies to future stop requests, including sessions that are already running.
    pub fn set_shutdown_timeout_ms(&self, milliseconds: u32) {
        *self
            .0
            .shutdown_timeout_ms
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(milliseconds);
    }
    pub(crate) fn shutdown_timeout_ms(&self, configured_ms: u32) -> u32 {
        self.0
            .shutdown_timeout_ms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .unwrap_or(configured_ms)
    }
    pub(crate) fn reserve_session(&self) -> io::Result<Arc<SessionPermit>> {
        let reservation = self.reserve(Resource::Profile)?;
        Ok(Arc::new(SessionPermit {
            _reservation: reservation,
        }))
    }
    /// Bytes reserved for image buffers and snapshots, included in `cpu_used()`.
    pub fn used(&self) -> usize {
        self.usage().image_bytes
    }
    /// Bytes reserved in total for tracked CPU resources.
    pub fn cpu_used(&self) -> usize {
        self.0.cpu.used()
    }
    pub(crate) fn reserve_artwork(&self, bytes: usize) -> io::Result<CpuReservation> {
        self.0.cpu.reserve(bytes).map_err(io::Error::other)
    }
    pub(crate) fn reserve_pcm(&self, bytes: usize) -> io::Result<CpuReservation> {
        self.0.cpu.reserve(bytes).map_err(io::Error::other)
    }
    fn usage(&self) -> MutexGuard<'_, Usage> {
        self.0
            .usage
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
    fn reserve(&self, resource: Resource) -> io::Result<Reservation> {
        let mut usage = self.usage();
        let cpu = match resource {
            Resource::Image(size) => {
                let image_bytes = usage
                    .image_bytes
                    .checked_add(size)
                    .filter(|&bytes| bytes <= self.0.image_limit.load(Ordering::Acquire))
                    .ok_or_else(|| io::Error::other("shared image budget exhausted"))?;
                let cpu = self.0.cpu.reserve(size).map_err(io::Error::other)?;
                usage.image_bytes = image_bytes;
                cpu
            }
            Resource::Profile => {
                if usage.sessions >= self.0.session_limit {
                    return Err(io::Error::other("web session/reaper capacity exhausted"));
                }
                let cpu = self
                    .0
                    .cpu
                    .reserve(PROFILE_BYTES)
                    .map_err(io::Error::other)?;
                usage.sessions += 1;
                cpu
            }
        };
        Ok(Reservation {
            _cpu: cpu,
            _web: WebReservation {
                budget: self.clone(),
                resource,
            },
        })
    }
}
pub(crate) struct SessionPermit {
    _reservation: Reservation,
}

struct Reservation {
    // Return common capacity before exposing the corresponding Web capacity.
    _cpu: CpuReservation,
    _web: WebReservation,
}
struct WebReservation {
    budget: SharedBudget,
    resource: Resource,
}
impl Drop for WebReservation {
    fn drop(&mut self) {
        let mut usage = self.budget.usage();
        match self.resource {
            Resource::Image(size) => usage.image_bytes -= size,
            Resource::Profile => usage.sessions -= 1,
        }
        drop(usage);
        #[cfg(test)]
        if matches!(self.resource, Resource::Profile) {
            SESSION_RELEASE_OBSERVER.with(|slot| {
                let observer = slot.borrow_mut().take();
                if let Some(observer) = observer {
                    observer();
                }
            });
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    width: u32,
    height: u32,
}
impl Extent {
    pub fn new(width: u32, height: u32) -> io::Result<Self> {
        let n = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| invalid("image size overflow"))?;
        if width == 0
            || height == 0
            || width > i32::MAX as u32 / 4
            || height > i32::MAX as u32
            || n > isize::MAX as u64
        {
            return Err(invalid("invalid image extent"));
        }
        Ok(Self { width, height })
    }
    pub fn width(self) -> u32 {
        self.width
    }
    pub fn height(self) -> u32 {
        self.height
    }
    pub fn byte_len(self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

struct Mapping {
    ptr: NonNull<u8>,
    len: usize,
    capacity: usize,
    header: usize,
    slots: usize,
    file: File,
    _reservation: Reservation,
}
// Rust only takes references to aligned atomic state words after sharing the
// mapping. Metadata and owned snapshots use file reads. A mapped upload
// passes opaque pixel bytes to a synchronous foreign function.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
impl Mapping {
    fn state(&self, slot: usize) -> &AtomicU32 {
        unsafe { &*self.ptr.as_ptr().add(64 + slot * 64).cast() }
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

struct SlotClaim {
    slot: usize,
    mapping: Arc<Mapping>,
    ownership_lost: Arc<AtomicBool>,
}
impl SlotClaim {
    fn offset(&self) -> usize {
        self.mapping.header + self.slot * self.mapping.capacity
    }

    fn release(self) -> io::Result<()> {
        let ownership_lost = self.ownership_lost.clone();
        drop(self);
        check_ownership(&ownership_lost)
    }
}
impl Drop for SlotClaim {
    fn drop(&mut self) {
        if self
            .mapping
            .state(self.slot)
            .compare_exchange(READING, FREE, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            self.ownership_lost.store(true, Ordering::Release);
        }
    }
}

fn check_ownership(ownership_lost: &AtomicBool) -> io::Result<()> {
    if ownership_lost.load(Ordering::Acquire) {
        return Err(invalid("shared image slot ownership lost"));
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct ImageLease {
    _mapping: Arc<Mapping>,
}
pub struct ImagePool {
    mapping: Arc<Mapping>,
    last_frame: u64,
    budget: SharedBudget,
    readers: Arc<AtomicUsize>,
    wake: Option<Wake>,
    ownership_lost: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FrameRequest {
    pub uploaded: Option<FrameId>,
    pub direct_upload: bool,
}

impl ImagePool {
    /// Capacity per slot, fixed for the session. Resize changes generation within this reservation.
    pub fn new(capacity: usize, budget: SharedBudget) -> io::Result<Self> {
        let slots = budget.image_slots().get();
        let encoded_slots = u32::try_from(slots).map_err(|_| invalid("image count exceeds u32"))?;
        let header = slots
            .checked_add(1)
            .and_then(|count| count.checked_mul(64))
            .ok_or_else(|| invalid("image header size overflow"))?;
        let capacity = capacity
            .checked_add(63)
            .map(|n| n & !63)
            .filter(|&n| n > 0 && n <= isize::MAX as usize)
            .ok_or_else(|| invalid("invalid slot capacity"))?;
        let len = capacity
            .checked_mul(slots)
            .and_then(|n| n.checked_add(header))
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or_else(|| invalid("mapping size overflow"))?;
        let reservation = budget.reserve(Resource::Image(len))?;
        let fd = unsafe {
            libc::memfd_create(
                c"web-images".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(len as u64)?;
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
                len,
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
            ptr.as_ptr().cast::<u32>().write(MAGIC);
            ptr.as_ptr().add(4).cast::<u32>().write(3);
            ptr.as_ptr().add(8).cast::<u64>().write(capacity as u64);
            ptr.as_ptr().add(16).cast::<u64>().write(len as u64);
            ptr.as_ptr().add(24).cast::<u32>().write(encoded_slots);
        }
        Ok(Self {
            mapping: Arc::new(Mapping {
                ptr,
                len,
                capacity,
                header,
                slots,
                file,
                _reservation: reservation,
            }),
            last_frame: 0,
            budget,
            readers: Arc::new(AtomicUsize::new(0)),
            wake: None,
            ownership_lost: Arc::new(AtomicBool::new(false)),
        })
    }
    pub(crate) fn fd(&self) -> i32 {
        self.mapping.file.as_raw_fd()
    }
    pub(crate) fn set_wakeup(&mut self, wake: Wake) {
        self.wake = Some(wake);
    }
    pub(crate) fn readers_finished(&self) -> bool {
        self.readers.load(Ordering::Acquire) == 0
    }
    pub(crate) fn lease(&self) -> ImageLease {
        ImageLease {
            _mapping: self.mapping.clone(),
        }
    }
    pub fn capacity(&self) -> usize {
        self.mapping.capacity
    }
    pub(crate) fn check(&self) -> io::Result<()> {
        check_ownership(&self.ownership_lost)
    }
    /// Copies the newest valid frame into parent-owned storage. The current
    /// configured image count also bounds held snapshots independently of slot reuse.
    pub fn latest(&mut self, generation: u64, expected: Extent) -> io::Result<Option<Frame>> {
        self.latest_update(generation, expected, FrameRequest::default())?
            .map(FrameUpdate::into_full)
            .transpose()
    }
    pub(crate) fn latest_update(
        &mut self,
        generation: u64,
        expected: Extent,
        request: FrameRequest,
    ) -> io::Result<Option<FrameUpdate>> {
        self.check()?;
        let result = self.latest_inner(generation, expected, request);
        self.check()?;
        result
    }
    fn latest_inner(
        &mut self,
        generation: u64,
        expected: Extent,
        request: FrameRequest,
    ) -> io::Result<Option<FrameUpdate>> {
        if self.readers.load(Ordering::Acquire) >= self.budget.image_slots().get() {
            return Ok(None);
        }
        let mut newest: Option<(u64, SlotClaim, Option<DamageRect>)> = None;
        for slot in 0..self.mapping.slots {
            let state = self.mapping.state(slot);
            if state
                .compare_exchange(READY, READING, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                continue;
            }
            let claim = SlotClaim {
                slot,
                mapping: self.mapping.clone(),
                ownership_lost: self.ownership_lost.clone(),
            };
            #[cfg(test)]
            tests::after_slot_claim();
            let mut metadata = [0; 60];
            self.mapping
                .file
                .read_exact_at(&mut metadata, (64 + slot * 64 + 4) as u64)?;
            // Offsets within the slot record, excluding its four-byte state word.
            let word =
                |offset| u32::from_le_bytes(metadata[offset..offset + 4].try_into().unwrap());
            let wide =
                |offset| u64::from_le_bytes(metadata[offset..offset + 8].try_into().unwrap());
            let (format, width, height, stride) = (word(0), word(4), word(8), word(12));
            let (frame_generation, number, len) = (wide(20), wide(28), wide(36));
            let rect = DamageRect {
                x: word(44),
                y: word(48),
                width: word(52),
                height: word(56),
            };
            let extent = Extent::new(width, height)?;
            if format != 1
                || stride != width * 4
                || len != extent.byte_len() as u64
                || len > self.mapping.capacity as u64
                || number == 0
                || frame_generation == 0
                || frame_generation > generation
            {
                return Err(invalid("invalid shared frame metadata"));
            }
            let damage = if rect
                == (DamageRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                }) {
                None
            } else if rect.width == 0
                || rect.height == 0
                || rect.x.checked_add(rect.width).is_none_or(|end| end > width)
                || rect
                    .y
                    .checked_add(rect.height)
                    .is_none_or(|end| end > height)
            {
                return Err(invalid("invalid shared frame metadata"));
            } else {
                Some(rect)
            };
            if frame_generation != generation || number <= self.last_frame {
                continue;
            }
            if extent != expected {
                return Err(invalid("frame extent does not match generation"));
            }
            if newest.as_ref().is_none_or(|(old, _, _)| *old < number) {
                newest = Some((number, claim, damage));
            }
        }
        let Some((number, claim, damage)) = newest else {
            return Ok(None);
        };
        let id = FrameId { generation, number };
        // A pending upload and the worker's mailbox can each hold a slot.
        // Keep another physical slot available to the writer in that case.
        if request.direct_upload
            && self.mapping.slots >= 3
            && damage.is_none()
            && request
                .uploaded
                .is_some_and(|base| base.generation == generation)
        {
            self.last_frame = number;
            return Ok(Some(FrameUpdate::Mapped(MappedFrame {
                claim,
                extent: expected,
                id,
                budget: self.budget.clone(),
                reader: self.track_reader(),
            })));
        }
        // Keep a complete source available if the GPU texture disappears. The
        // producer must still have a slot it can write while a patch is held.
        let patch = damage.filter(|_| {
            self.mapping.slots > 1
                && request
                    .uploaded
                    .is_some_and(|previous| id.follows(previous))
        });
        let (pixels, reservation, row_length) = if let Some(rect) = patch {
            let stride = expected.width() as usize * 4;
            let row_bytes = rect.width as usize * 4;
            let start = rect.y as usize * stride + rect.x as usize * 4;
            let rows = rect.height as usize;
            if rows > 1 && stride - row_bytes >= MIN_SKIPPED_BYTES_PER_ROW {
                let (pixels, reservation) =
                    claim.read_rows(&self.budget, start, stride, row_bytes, rows)?;
                (pixels, reservation, rect.width)
            } else {
                let (pixels, reservation) =
                    claim.read(&self.budget, start, (rows - 1) * stride + row_bytes)?;
                (pixels, reservation, expected.width())
            }
        } else {
            let (pixels, reservation) = claim.read(&self.budget, 0, expected.byte_len())?;
            (pixels, reservation, expected.width())
        };
        let frame = Frame {
            pixels,
            extent: expected,
            generation,
            number,
            damage,
            _reservation: reservation,
            _reader: self.track_reader(),
        };
        let update = if let Some(rect) = patch {
            FrameUpdate::Patch(FramePatch {
                claim,
                frame,
                rect,
                row_length,
            })
        } else {
            claim.release()?;
            FrameUpdate::Full(frame)
        };
        self.last_frame = number;
        Ok(Some(update))
    }

    fn track_reader(&self) -> FrameReader {
        self.readers.fetch_add(1, Ordering::AcqRel);
        FrameReader {
            readers: self.readers.clone(),
            wake: self.wake.clone(),
        }
    }
}

impl SlotClaim {
    fn check(&self) -> io::Result<()> {
        if self.mapping.state(self.slot).load(Ordering::Acquire) != READING {
            self.ownership_lost.store(true, Ordering::Release);
        }
        check_ownership(&self.ownership_lost)
    }

    fn read(
        &self,
        budget: &SharedBudget,
        start: usize,
        len: usize,
    ) -> io::Result<(Vec<u8>, Reservation)> {
        self.read_rows(budget, start, len, len, 1)
    }

    fn read_rows(
        &self,
        budget: &SharedBudget,
        start: usize,
        stride: usize,
        row_bytes: usize,
        rows: usize,
    ) -> io::Result<(Vec<u8>, Reservation)> {
        check_ownership(&self.ownership_lost)?;
        let len = row_bytes * rows;
        let reservation = budget.reserve(Resource::Image(len))?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(len).map_err(io::Error::other)?;
        let offset = self.offset() + start;
        for row in 0..rows {
            read_pixels_exact_at(
                &self.mapping.file,
                (offset + row * stride) as u64,
                row_bytes,
                &mut pixels,
            )?;
        }
        self.check()?;
        Ok((pixels, reservation))
    }
}

fn read_pixels_exact_at(
    file: &File,
    offset: u64,
    len: usize,
    pixels: &mut Vec<u8>,
) -> io::Result<()> {
    let initial_len = pixels.len();
    let spare = pixels
        .spare_capacity_mut()
        .get_mut(..len)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut filled = 0;
    while filled < len {
        let position = offset
            .checked_add(filled as u64)
            .and_then(|position| libc::off_t::try_from(position).ok())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let unfilled = &mut spare[filled..];
        // pread writes at most unfilled.len() bytes and does not retain the
        // pointer. The spare capacity remains outside the Vec's length.
        let read = unsafe {
            libc::pread(
                file.as_raw_fd(),
                unfilled.as_mut_ptr().cast(),
                unfilled.len(),
                position,
            )
        };
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if read < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        filled += read as usize;
    }
    // Each successful read initialized its reported prefix of the spare
    // capacity. The complete range is initialized only after the loop.
    unsafe { pixels.set_len(initial_len + len) };
    Ok(())
}

/// Pixel bounds with a top-left origin in the containing frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DamageRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameId {
    pub generation: u64,
    pub number: u64,
}
impl FrameId {
    pub fn follows(self, previous: Self) -> bool {
        self.generation == previous.generation
            && previous.number.checked_add(1) == Some(self.number)
    }
}

pub enum FrameUpdate {
    Full(Frame),
    Patch(FramePatch),
    Mapped(MappedFrame),
}

impl FrameUpdate {
    pub fn id(&self) -> FrameId {
        match self {
            Self::Full(frame) => frame.id(),
            Self::Patch(patch) => patch.id(),
            Self::Mapped(frame) => frame.id(),
        }
    }

    pub(crate) fn into_full(self) -> io::Result<Frame> {
        match self {
            Self::Full(frame) => Ok(frame),
            Self::Patch(patch) => patch.into_full(),
            Self::Mapped(frame) => frame.into_full(),
        }
    }
}

/// A whole image held in a shared slot for a synchronous GPU upload.
pub struct MappedFrame {
    claim: SlotClaim,
    extent: Extent,
    id: FrameId,
    budget: SharedBudget,
    reader: FrameReader,
}
impl MappedFrame {
    pub fn extent(&self) -> Extent {
        self.extent
    }

    pub fn id(&self) -> FrameId {
        self.id
    }

    /// Lends a pointer to `extent().byte_len()` tightly packed BGRA8 bytes.
    ///
    /// # Safety
    /// The callback must use the pointer only for a synchronous foreign read
    /// of those bytes. It must neither produce a Rust reference to the shared
    /// memory nor write to it. The reader must not retain the pointer. Writes
    /// by a producer violating the slot protocol can change the pixels.
    pub unsafe fn with_pixels<R>(&self, consume: impl FnOnce(*const u8) -> R) -> io::Result<R> {
        self.claim.check()?;
        let ptr = unsafe { self.claim.mapping.ptr.as_ptr().add(self.claim.offset()) };
        let result = consume(ptr);
        self.claim.check()?;
        Ok(result)
    }

    fn into_full(self) -> io::Result<Frame> {
        let Self {
            claim,
            extent,
            id,
            budget,
            reader,
        } = self;
        let pixels = claim.read(&budget, 0, extent.byte_len());
        claim.release()?;
        let (pixels, reservation) = pixels?;
        Ok(Frame {
            pixels,
            extent,
            generation: id.generation,
            number: id.number,
            damage: None,
            _reservation: reservation,
            _reader: reader,
        })
    }
}

/// A parent-owned pixel range. Its source slot stays claimed so the worker can
/// read the complete image if the render owner can no longer apply the patch.
pub struct FramePatch {
    claim: SlotClaim,
    frame: Frame,
    rect: DamageRect,
    row_length: u32,
}
impl FramePatch {
    pub fn id(&self) -> FrameId {
        self.frame.id()
    }

    pub fn extent(&self) -> Extent {
        self.frame.extent()
    }

    pub fn rect(&self) -> DamageRect {
        self.rect
    }

    /// Number of BGRA pixels between the starts of consecutive rows.
    pub fn row_length(&self) -> u32 {
        self.row_length
    }

    /// Starts at the first changed pixel and ends at the last changed pixel,
    /// with rows spaced according to `row_length()`.
    pub fn pixels(&self) -> &[u8] {
        self.frame.pixels()
    }

    fn into_full(self) -> io::Result<Frame> {
        let Self {
            claim, mut frame, ..
        } = self;
        let budget = frame._reservation._web.budget.clone();
        drop(frame.pixels);
        drop(frame._reservation);
        let complete = claim.read(&budget, 0, frame.extent.byte_len());
        claim.release()?;
        (frame.pixels, frame._reservation) = complete?;
        frame.damage = None;
        Ok(frame)
    }
}

/// Parent-owned BGRA8 pixels with premultiplied alpha, top-left origin, and tight packing.
pub struct Frame {
    pixels: Vec<u8>,
    extent: Extent,
    generation: u64,
    number: u64,
    damage: Option<DamageRect>,
    // Free the allocation and its reservation before making another snapshot available.
    _reservation: Reservation,
    _reader: FrameReader,
}
impl Frame {
    pub fn id(&self) -> FrameId {
        FrameId {
            generation: self.generation,
            number: self.number,
        }
    }
    pub fn extent(&self) -> Extent {
        self.extent
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn number(&self) -> u64 {
        self.number
    }
    /// Changes relative to the immediately preceding paint in this generation.
    /// Consumers without that paint must read the whole snapshot.
    pub fn damage(&self) -> Option<DamageRect> {
        self.damage
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}
struct FrameReader {
    readers: Arc<AtomicUsize>,
    wake: Option<Wake>,
}
impl Drop for FrameReader {
    fn drop(&mut self) {
        self.readers.fetch_sub(1, Ordering::AcqRel);
        if let Some(wake) = &self.wake {
            wake.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_read_returns_only_the_requested_bytes() {
        let pool = ImagePool::new(64, SharedBudget::default()).unwrap();
        let offset = pool.mapping.len as u64 - 5;
        let bytes = [1, 2, 3, 4, 5];
        pool.mapping.file.write_all_at(&bytes, offset).unwrap();
        let mut pixels = Vec::with_capacity(3);
        read_pixels_exact_at(&pool.mapping.file, offset + 1, 3, &mut pixels).unwrap();
        assert_eq!(pixels, [2, 3, 4]);
    }

    #[test]
    fn a_short_pixel_read_cannot_publish_the_initialized_prefix() {
        let pool = ImagePool::new(64, SharedBudget::default()).unwrap();
        let offset = pool.mapping.len as u64 - 3;
        pool.mapping.file.write_all_at(&[1, 2, 3], offset).unwrap();
        let mut pixels = Vec::with_capacity(4);
        let error = read_pixels_exact_at(&pool.mapping.file, offset, 4, &mut pixels).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(pixels.is_empty());
    }
    #[test]
    fn snapshot_limit_changes_preserve_held_frames_and_apply_to_future_copies() {
        let budget = SharedBudget::new(4096);
        budget.set_image_slots(NonZeroUsize::new(2).unwrap());
        let mut pool = ImagePool::new(64, budget.clone()).unwrap();
        assert_eq!(budget.used(), 320);
        let extent = Extent::new(2, 2).unwrap();
        publish(&pool, 1, 8, 1, 1, 16);
        let first = pool.latest(1, extent).unwrap().unwrap();
        publish(&pool, 1, 8, 1, 2, 16);
        let second = pool.latest(1, extent).unwrap().unwrap();
        budget.set_image_slots(NonZeroUsize::new(1).unwrap());
        publish(&pool, 1, 8, 1, 3, 16);
        assert!(pool.latest(1, extent).unwrap().is_none());
        assert_eq!(first.pixels(), [0x42; 16]);
        assert_eq!(second.pixels(), [0x42; 16]);
        assert_eq!(budget.used(), 352);
        drop(first);
        assert!(pool.latest(1, extent).unwrap().is_none());
        drop(second);
        let latest = pool.latest(1, extent).unwrap().unwrap();
        assert_eq!(latest.number(), 3);
        assert_eq!(budget.used(), 336);
        drop(pool);
        assert_eq!(budget.used(), 16);
        drop(latest);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn lowering_image_limit_keeps_live_storage_and_rejects_new_pools() {
        let budget = SharedBudget::new(1024);
        let pool = ImagePool::new(64, budget.clone()).unwrap();
        budget.set_image_limit(1);
        assert_eq!(budget.used(), 448);
        assert!(ImagePool::new(64, budget.clone()).is_err());
        drop(pool);
        assert_eq!(budget.used(), 0);
        budget.set_image_limit(448);
        assert!(ImagePool::new(64, budget).is_ok());
    }

    #[test]
    fn sessions_cannot_reserve_more_profile_space_than_the_default_cpu_budget() {
        let budget = SharedBudget::with_session_limit(1024, NonZeroUsize::new(33).unwrap());
        // 32 profiles of 64 MiB consume the entire 2 GiB budget.
        let mut permits: Vec<_> = (0..32).map(|_| budget.reserve_session().unwrap()).collect();
        assert!(budget.reserve_session().is_err());
        assert_eq!(budget.sessions(), 32);
        drop(permits.pop());
        permits.push(budget.reserve_session().unwrap());
        drop(permits);
        assert_eq!(budget.sessions(), 0);
    }

    #[test]
    fn images_profiles_and_other_allocations_share_one_cpu_limit() {
        const PROFILE: usize = 64 << 20;
        let cpu = CpuBudget::new(PROFILE + 448 + 128).unwrap();
        let budget =
            SharedBudget::with_cpu_budget(cpu.clone(), 1024, NonZeroUsize::new(2).unwrap());
        let other = cpu.reserve(PROFILE + 129).unwrap();
        assert!(budget.reserve_session().is_err());
        assert!(ImagePool::new(64, budget.clone()).is_err());
        assert_eq!(budget.used(), 0);
        assert_eq!(budget.sessions(), 0);
        assert_eq!(budget.cpu_used(), PROFILE + 129);
        drop(other);

        let profile = budget.reserve_session().unwrap();
        let image = ImagePool::new(64, budget.clone()).unwrap();
        let other = cpu.reserve(128).unwrap();
        assert_eq!(budget.used(), 448);
        assert_eq!(budget.cpu_used(), PROFILE + 448 + 128);
        assert!(budget.reserve_session().is_err());
        assert!(ImagePool::new(64, budget.clone()).is_err());
        assert!(cpu.reserve(1).is_err());
        assert_eq!(budget.used(), 448);
        assert_eq!(budget.sessions(), 1);
        assert_eq!(budget.cpu_used(), PROFILE + 448 + 128);
        drop((image, profile, other));
        assert_eq!(budget.used(), 0);
        assert_eq!(budget.sessions(), 0);
        assert_eq!(budget.cpu_used(), 0);
        assert!(cpu.reserve(PROFILE + 448 + 128).is_ok());
    }

    #[test]
    fn image_limit_rejection_keeps_cpu_capacity_available() {
        let cpu = CpuBudget::new(1024).unwrap();
        let budget = SharedBudget::with_cpu_budget(cpu.clone(), 448, NonZeroUsize::new(1).unwrap());
        let image = ImagePool::new(64, budget.clone()).unwrap();
        assert!(ImagePool::new(64, budget.clone()).is_err());
        assert_eq!(budget.cpu_used(), 448);
        let rest = cpu.reserve(576).unwrap();
        assert_eq!(budget.cpu_used(), 1024);
        drop((image, rest));
        assert_eq!(budget.cpu_used(), 0);
    }

    // Emulate the process boundary, including malformed metadata from a faulty producer.
    #[test]
    fn published_damage_is_available_with_the_full_snapshot() {
        let mut pool = ImagePool::new(64, SharedBudget::default()).unwrap();
        publish(&pool, 1, 8, 1, 1, 16);
        for (offset, value) in [(112, 1_u32), (116, 0), (120, 1), (124, 2)] {
            pool.mapping
                .file
                .write_all_at(&value.to_le_bytes(), offset)
                .unwrap();
        }
        let frame = pool.latest(1, Extent::new(2, 2).unwrap()).unwrap().unwrap();
        assert_eq!(
            frame.damage(),
            Some(DamageRect {
                x: 1,
                y: 0,
                width: 1,
                height: 2
            })
        );
        assert_eq!(frame.pixels(), [0x42; 16]);
    }

    #[test]
    fn next_paint_can_fit_a_partial_read_when_a_full_image_exceeds_the_budget() {
        let extent = Extent::new(1080, 2).unwrap();
        let image_bytes = extent.byte_len();
        let pool_bytes = 256 + 3 * image_bytes;
        let budget = SharedBudget::new(pool_bytes + image_bytes);
        let mut pool = ImagePool::new(image_bytes, budget.clone()).unwrap();
        let publish = |pool: &ImagePool, number| {
            publish(pool, 1, extent.width() * 4, 1, number, image_bytes as u64);
            pool.mapping
                .file
                .write_all_at(&extent.width().to_le_bytes(), 72)
                .unwrap();
        };
        publish(&pool, 1);
        let first = pool.latest(1, extent).unwrap().unwrap();
        let uploaded = FrameId {
            generation: 1,
            number: first.number(),
        };
        drop(first);
        budget.set_image_limit(pool_bytes + 8);
        publish(&pool, 2);
        for (index, value) in [1079_u32, 0, 1, 2].into_iter().enumerate() {
            pool.mapping
                .file
                .write_all_at(&value.to_le_bytes(), 112 + index as u64 * 4)
                .unwrap();
        }
        pool.mapping
            .file
            .write_all_at(&[1, 2, 3, 4], 256 + 4316)
            .unwrap();
        pool.mapping
            .file
            .write_all_at(&[5, 6, 7, 8], 256 + 8636)
            .unwrap();
        let Some(FrameUpdate::Patch(next)) = pool
            .latest_update(
                1,
                extent,
                FrameRequest {
                    uploaded: Some(uploaded),
                    direct_upload: true,
                },
            )
            .unwrap()
        else {
            panic!("expected the two changed pixels to fit the budget");
        };
        assert_eq!(next.pixels(), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(next.row_length(), 1);
        assert_eq!(budget.used(), pool_bytes + 8);
        assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), READING);
        drop(next);
        assert_eq!(budget.used(), pool_bytes);
        assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), FREE);
    }

    #[test]
    fn a_paint_gap_or_only_one_shared_slot_requires_a_full_read() {
        let extent = Extent::new(2, 2).unwrap();
        for (slots, number) in [(3, 3), (1, 2)] {
            let budget = SharedBudget::default();
            budget.set_image_slots(NonZeroUsize::new(slots).unwrap());
            let mut pool = ImagePool::new(64, budget).unwrap();
            publish(&pool, 1, 8, 1, 1, 16);
            let base = pool.latest(1, extent).unwrap().unwrap().id();
            publish(&pool, 1, 8, 1, number, 16);
            for (index, value) in [1_u32, 1, 1, 1].into_iter().enumerate() {
                pool.mapping
                    .file
                    .write_all_at(&value.to_le_bytes(), 112 + index as u64 * 4)
                    .unwrap();
            }
            let Some(FrameUpdate::Full(frame)) = pool
                .latest_update(
                    1,
                    extent,
                    FrameRequest {
                        uploaded: Some(base),
                        direct_upload: true,
                    },
                )
                .unwrap()
            else {
                panic!("expected a complete image");
            };
            assert_eq!(frame.number(), number);
            assert_eq!(frame.pixels(), [0x42; 16]);
            assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), FREE);
        }
    }

    #[test]
    fn zero_damage_represents_a_full_frame() {
        let mut pool = ImagePool::new(64, SharedBudget::default()).unwrap();
        let mut version = [0; 4];
        pool.mapping.file.read_exact_at(&mut version, 4).unwrap();
        assert_eq!(u32::from_le_bytes(version), 3);
        publish(&pool, 1, 8, 1, 1, 16);
        let frame = pool.latest(1, Extent::new(2, 2).unwrap()).unwrap().unwrap();
        assert_eq!(frame.damage(), None);
    }

    #[test]
    fn invalid_damage_is_rejected_and_slot_released() {
        for rect in [
            [1_u32, 0, 0, 0],
            [0, 0, 1, 0],
            [0, 0, 0, 1],
            [2, 0, 1, 1],
            [0, 2, 1, 1],
            [1, 0, 2, 1],
            [0, 1, 1, 2],
            [u32::MAX, 0, 2, 1],
            [0, u32::MAX, 1, 2],
        ] {
            let mut pool = ImagePool::new(64, SharedBudget::default()).unwrap();
            publish(&pool, 1, 8, 1, 1, 16);
            for (index, value) in rect.into_iter().enumerate() {
                pool.mapping
                    .file
                    .write_all_at(&value.to_le_bytes(), 112 + index as u64 * 4)
                    .unwrap();
            }
            assert!(pool.latest(1, Extent::new(2, 2).unwrap()).is_err());
            assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), FREE);
        }
    }

    #[test]
    fn mapped_upload_holds_each_slot_until_consumed_or_recovered() {
        let budget = SharedBudget::default();
        let mut pool = ImagePool::new(64, budget.clone()).unwrap();
        let extent = Extent::new(2, 2).unwrap();
        let request = FrameRequest {
            uploaded: Some(FrameId {
                generation: 1,
                number: 1,
            }),
            direct_upload: true,
        };
        let pool_bytes = budget.used();
        let mut frames = Vec::new();
        for slot in 0..3 {
            publish_at(&pool, slot, 1, 8, 1, 2 + slot as u64, 16);
            let Some(FrameUpdate::Mapped(frame)) = pool.latest_update(1, extent, request).unwrap()
            else {
                panic!("full paint for the render owner should hold its shared slot");
            };
            assert_eq!(pool.mapping.state(slot).load(Ordering::Acquire), READING);
            frames.push(frame);
        }
        assert_eq!(budget.used(), pool_bytes);
        assert!(pool.latest_update(1, extent, request).unwrap().is_none());
        // Recovery copies the same paint before making the slot writable.
        let owned = frames.remove(0).into_full().unwrap();
        assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), FREE);
        pool.mapping
            .file
            .write_all_at(&[0x99; 16], pool.mapping.header as u64)
            .unwrap();
        assert_eq!(owned.pixels(), [0x42; 16]);
        drop((frames, owned));
        assert!(pool.readers_finished());
        assert!((0..3).all(|slot| pool.mapping.state(slot).load(Ordering::Acquire) == FREE));
        assert_eq!(budget.used(), pool_bytes);
    }

    #[test]
    fn mapped_upload_rejects_lost_slot_during_transfer() {
        let mut pool = ImagePool::new(64, SharedBudget::default()).unwrap();
        let extent = Extent::new(2, 2).unwrap();
        publish(&pool, 1, 8, 1, 2, 16);
        let request = FrameRequest {
            uploaded: Some(FrameId {
                generation: 1,
                number: 1,
            }),
            direct_upload: true,
        };
        let Some(FrameUpdate::Mapped(frame)) = pool.latest_update(1, extent, request).unwrap()
        else {
            panic!("expected a held slot");
        };
        let result =
            unsafe { frame.with_pixels(|_| pool.mapping.state(0).store(1, Ordering::Release)) };
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        drop(frame);
        assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), 1);
        assert!(pool.readers_finished());
        assert!(pool.check().is_err());
    }

    fn publish(pool: &ImagePool, format: u32, stride: u32, generation: u64, number: u64, len: u64) {
        publish_at(pool, 0, format, stride, generation, number, len);
    }
    fn publish_at(
        pool: &ImagePool,
        slot: usize,
        format: u32,
        stride: u32,
        generation: u64,
        number: u64,
        len: u64,
    ) {
        let ptr = unsafe { pool.mapping.ptr.as_ptr().add(64 * slot) };
        unsafe {
            ptr.add(68).cast::<u32>().write(format);
            ptr.add(72).cast::<u32>().write(2);
            ptr.add(76).cast::<u32>().write(2);
            ptr.add(80).cast::<u32>().write(stride);
            ptr.add(88).cast::<u64>().write(generation);
            ptr.add(96).cast::<u64>().write(number);
            ptr.add(104).cast::<u64>().write(len);
            ptr.add(112).write_bytes(0, 16);
            pool.mapping
                .ptr
                .as_ptr()
                .add(pool.mapping.header + slot * pool.mapping.capacity)
                .write_bytes(0x42, 16);
        }
        pool.mapping.state(slot).store(READY, Ordering::Release);
    }
    #[test]
    fn rejects_invalid_format_stride_generation_frame_and_size_without_exposing_pixels() {
        for (format, stride, generation, number, len) in [
            (2, 8, 1, 1, 16),
            (1, 9, 1, 1, 16),
            (1, 8, 0, 1, 16),
            (1, 8, 2, 1, 16),
            (1, 8, 1, 0, 16),
            (1, 8, 1, 1, 17),
        ] {
            let mut pool = ImagePool::new(64, SharedBudget::default()).unwrap();
            publish(&pool, format, stride, generation, number, len);
            assert!(pool.latest(1, Extent::new(2, 2).unwrap()).is_err());
            assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), FREE);
        }
    }
    #[test]
    fn stale_generation_and_duplicate_frame_are_returned_without_delivery() {
        let mut pool = ImagePool::new(64, SharedBudget::default()).unwrap();
        publish(&pool, 1, 8, 1, 1, 16);
        assert!(
            pool.latest(2, Extent::new(2, 2).unwrap())
                .unwrap()
                .is_none()
        );
        publish(&pool, 1, 8, 2, 2, 16);
        let frame = pool.latest(2, Extent::new(2, 2).unwrap()).unwrap().unwrap();
        assert_eq!(frame.pixels(), [0x42; 16]);
        drop(frame);
        publish(&pool, 1, 8, 2, 2, 16);
        assert!(
            pool.latest(2, Extent::new(2, 2).unwrap())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn retained_frame_is_immutable_after_external_writer_changes_the_slot() {
        let mut pool = ImagePool::new(64, SharedBudget::default()).unwrap();
        publish(&pool, 1, 8, 1, 1, 16);
        let frame = pool.latest(1, Extent::new(2, 2).unwrap()).unwrap().unwrap();
        assert_eq!(frame.pixels(), [0x42; 16]);

        run_slot_writer(&pool.mapping.file, "pixels");
        let mut changed = [0; 16];
        pool.mapping.file.read_exact_at(&mut changed, 256).unwrap();
        assert_eq!(changed, [0x99; 16]);
        assert_eq!(frame.pixels(), [0x42; 16]);
    }

    fn run_slot_writer(file: &File, action: &str) {
        use std::process::{Command, Stdio};

        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "web::image::tests::rewrite_published_image_slot",
            ])
            .env("LWE_TEST_REWRITE_PUBLISHED_IMAGE_SLOT", action)
            .stdin(Stdio::from(file.try_clone().unwrap()))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    #[ignore = "fixture invoked by image snapshot and slot ownership tests"]
    fn rewrite_published_image_slot() {
        use std::os::fd::AsFd;

        let Ok(action) = std::env::var("LWE_TEST_REWRITE_PUBLISHED_IMAGE_SLOT") else {
            return;
        };
        let file = File::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
        match action.as_str() {
            "pixels" => file.write_all_at(&[0x99; 16], 256).unwrap(),
            "state" => {
                let mut state = [0; 4];
                file.read_exact_at(&mut state, 64).unwrap();
                assert_eq!(u32::from_le_bytes(state), READING);
                file.write_all_at(&1u32.to_le_bytes(), 64).unwrap(); // WRITING
            }
            _ => panic!("unexpected image fixture action"),
        }
    }

    thread_local! {
        static AFTER_SLOT_CLAIM: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn after_slot_claim() {
        let callback = AFTER_SLOT_CLAIM.with(|hook| hook.borrow_mut().take());
        if let Some(callback) = callback {
            callback();
        }
    }

    #[test]
    fn losing_slot_ownership_discards_a_valid_snapshot() {
        rejects_changed_slot_owner(1);
    }

    #[test]
    fn losing_slot_ownership_is_detected_when_metadata_is_invalid() {
        rejects_changed_slot_owner(2);
    }

    fn rejects_changed_slot_owner(format: u32) {
        let budget = SharedBudget::default();
        let mut pool = ImagePool::new(64, budget.clone()).unwrap();
        publish(&pool, format, 8, 1, 1, 16);
        let file = pool.mapping.file.try_clone().unwrap();
        AFTER_SLOT_CLAIM.with(|hook| {
            hook.replace(Some(Box::new(move || run_slot_writer(&file, "state"))));
        });
        let extent = Extent::new(2, 2).unwrap();
        let result = pool.latest(1, extent);
        assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), 1);
        let Err(error) = result else {
            panic!("a frame was returned after losing slot ownership");
        };
        assert_eq!(error.to_string(), "shared image slot ownership lost");
        assert!(pool.readers_finished());
        assert_eq!(budget.used(), 448);
        assert_eq!(budget.cpu_used(), 448);

        // Later producer state changes cannot clear the parent's error.
        publish(&pool, 1, 8, 1, 2, 16);
        assert!(pool.latest(1, extent).is_err());
    }

    #[test]
    fn snapshots_return_slots_while_bounding_retained_frames_and_bytes() {
        let budget = SharedBudget::new(448 + 3 * 16);
        let mut pool = ImagePool::new(64, budget.clone()).unwrap();
        let extent = Extent::new(2, 2).unwrap();
        let mut held = Vec::new();
        for number in 1..=3 {
            // The producer can reuse the same shared slot before a Frame is dropped.
            assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), FREE);
            publish(&pool, 1, 8, 1, number, 16);
            held.push(pool.latest(1, extent).unwrap().unwrap());
        }
        publish(&pool, 1, 8, 1, 4, 16);
        assert!(pool.latest(1, extent).unwrap().is_none());
        assert_eq!(budget.used(), 448 + 3 * 16);
        assert_eq!(budget.cpu_used(), 448 + 3 * 16);
        assert!(!pool.readers_finished());

        drop(held.pop());
        held.push(pool.latest(1, extent).unwrap().unwrap());
        assert_eq!(held.last().unwrap().number(), 4);
        drop(pool);
        assert_eq!(budget.used(), 3 * 16);
        assert_eq!(budget.cpu_used(), 3 * 16);
        assert_eq!(held[0].pixels(), [0x42; 16]);
        drop(held);
        assert_eq!(budget.used(), 0);
        assert_eq!(budget.cpu_used(), 0);
    }

    #[test]
    fn snapshot_must_fit_both_image_and_cpu_limits() {
        let extent = Extent::new(2, 2).unwrap();
        for (cpu_limit, image_limit) in [(448, 464), (464, 448)] {
            let cpu = CpuBudget::new(cpu_limit).unwrap();
            let budget =
                SharedBudget::with_cpu_budget(cpu, image_limit, NonZeroUsize::new(1).unwrap());
            let mut pool = ImagePool::new(64, budget.clone()).unwrap();
            publish(&pool, 1, 8, 1, 1, 16);
            assert!(pool.latest(1, extent).is_err());
            assert_eq!(pool.mapping.state(0).load(Ordering::Acquire), FREE);
            assert!(pool.readers_finished());
            assert_eq!(budget.used(), 448);
            assert_eq!(budget.cpu_used(), 448);
        }
    }
}

#[cfg(test)]
thread_local! {
    static SESSION_RELEASE_OBSERVER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn observe_session_release(observer: impl FnOnce() + 'static) {
    SESSION_RELEASE_OBSERVER.with(|slot| *slot.borrow_mut() = Some(Box::new(observer)));
}

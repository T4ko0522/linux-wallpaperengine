//! One or two bounded PCM inputs and one asynchronous SDL device.
//! PTS is deliberately unused: capture epoch timestamps are not a fade clock.
use super::{PcmPacket, SharedBudget};
use crate::audio_runtime::{AudioClient, AudioFailure, AudioHandler};
use std::{
    cell::UnsafeCell,
    io,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
};

#[cfg(not(target_has_atomic = "64"))]
compile_error!("audio output requires lock-free 64-bit gain publication");
const FRAMES: usize = 480;
const SAMPLES: usize = FRAMES * 2;
// Web packets cover 10ms, while SDL may request 512 frames (10.667ms).
// Keep enough source data for that phase difference and up to 16ms packet
// delivery jitter. Gain is still applied only when the callback consumes PCM.
const START_PACKETS: usize = 4;
const PENDING: u8 = 0;
const RUNNING: u8 = 1;
const COMPLETE: u8 = 2;
const OPEN_FAILED: u8 = 3;
const OWNER_FAILED: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioStream {
    session: u64,
    generation: u64,
}
impl AudioStream {
    pub fn new(session: u64, generation: u64) -> io::Result<Self> {
        if session == 0 || generation == 0 {
            return Err(invalid("zero audio identity"));
        }
        Ok(Self {
            session,
            generation,
        })
    }
    pub fn session(self) -> u64 {
        self.session
    }
    pub fn generation(self) -> u64 {
        self.generation
    }
}
/// Source samples already include author/script volume. `volume` is the user's
/// additional volume; `session` is the runtime fade gain. Mute wins over both.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudioGain {
    volume: f32,
    session: f32,
    muted: bool,
}
impl AudioGain {
    pub fn new(volume: f32, session: f32, muted: bool) -> io::Result<Self> {
        if !volume.is_finite()
            || !session.is_finite()
            || !(0.0..=1.0).contains(&volume)
            || !(0.0..=1.0).contains(&session)
        {
            return Err(invalid("audio gain outside 0..=1"));
        }
        Ok(Self {
            volume,
            session,
            muted,
        })
    }
    fn effective(self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.volume * self.session
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioProgress {
    Pending,
    Running,
    Complete,
    OpenFailed,
    OwnerFailed,
}
fn progress(value: u8) -> AudioProgress {
    match value {
        PENDING => AudioProgress::Pending,
        RUNNING => AudioProgress::Running,
        COMPLETE => AudioProgress::Complete,
        OPEN_FAILED => AudioProgress::OpenFailed,
        _ => AudioProgress::OwnerFailed,
    }
}
struct Signal {
    stop: AtomicBool,
    progress: AtomicU8,
}
impl Signal {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            progress: AtomicU8::new(PENDING),
        }
    }

    fn poll(&self) -> AudioProgress {
        let value = self.progress.load(Ordering::Acquire);
        if value == RUNNING && self.stop.load(Ordering::Acquire) {
            AudioProgress::Pending
        } else {
            progress(value)
        }
    }
}

struct InputSignal {
    playback: Signal,
    released: AtomicBool,
    finished: AtomicBool,
    drained: AtomicBool,
}
/// Source PCM consumption only, not native close or physical playback.
#[derive(Clone)]
pub(super) struct AudioDrainReceipt {
    control: Arc<Control>,
    index: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AudioDrainProgress {
    Pending,
    Consumed,
    Cancelled,
}
impl AudioDrainReceipt {
    pub(super) fn poll(&self) -> AudioDrainProgress {
        let input = self.control.input(self.index);
        if input.drained.load(Ordering::Acquire) {
            AudioDrainProgress::Consumed
        } else if input.playback.stop.load(Ordering::Acquire)
            || self.control.group.stop.load(Ordering::Acquire)
        {
            AudioDrainProgress::Cancelled
        } else {
            AudioDrainProgress::Pending
        }
    }
}
/// Completion means no further access to this input and ring payload/budget release.
/// Already mixed audio in the device/server can finish playing. Group completion
/// additionally means native close and callback quiescence. Failed is never
/// converted to Complete, and a stalled native close remains Pending indefinitely.
#[derive(Clone)]
pub struct AudioReceipt {
    control: Arc<Control>,
    input: Option<usize>,
}

impl AudioReceipt {
    pub fn poll(&self) -> AudioProgress {
        match self.input {
            Some(i) => self.control.input(i).playback.poll(),
            None => self.control.group.poll(),
        }
    }

    /// True once this input's PCM payload and CPU reservation have been
    /// released. A group receipt also waits for native callback quiescence.
    /// This is independent of success or failure in [Self::poll]. It does not
    /// track the audio service's request queue capacity or buffered device audio.
    pub fn reclaimed(&self) -> bool {
        match self.input {
            Some(i) => self.control.input(i).released.load(Ordering::Acquire),
            None => {
                self.control.quiescent.load(Ordering::Acquire)
                    && self
                        .control
                        .inputs()
                        .all(|i| i.released.load(Ordering::Acquire))
            }
        }
    }
    pub(super) fn single_stats(&self) -> AudioCallbackStats {
        self.control.single_stats()
    }
}
struct Control {
    group: Signal,
    inputs: [Option<Arc<InputSignal>>; 2],
    quiescent: AtomicBool,
    gains: AtomicU64,
    single: bool,
    applied_pcm_gain: AtomicU64,
    callbacks: AtomicU64,
    underflow_frames: [AtomicU64; 2],
    consumed_frames: [AtomicU64; 2],
    first_consumed_sequence: AtomicU64,
    consumed_sequence: [AtomicU64; 2],
}
impl Control {
    fn new(rings: &[Arc<Ring>]) -> Self {
        Self {
            group: Signal::new(),
            inputs: std::array::from_fn(|index| {
                rings.get(index).map(|ring| ring.release.0.clone())
            }),
            quiescent: AtomicBool::new(false),
            gains: AtomicU64::new(0),
            single: rings.len() == 1,
            applied_pcm_gain: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            underflow_frames: std::array::from_fn(|_| AtomicU64::new(0)),
            consumed_frames: std::array::from_fn(|_| AtomicU64::new(0)),
            first_consumed_sequence: AtomicU64::new(0),
            consumed_sequence: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    fn input(&self, index: usize) -> &InputSignal {
        self.inputs[index]
            .as_deref()
            .expect("registered audio input")
    }

    fn inputs(&self) -> impl Iterator<Item = &InputSignal> {
        self.inputs.iter().filter_map(Option::as_deref)
    }
    fn single_stats(&self) -> AudioCallbackStats {
        let consumed_frames = self.consumed_frames[0].load(Ordering::Acquire);
        AudioCallbackStats {
            callbacks: self.callbacks.load(Ordering::Acquire),
            consumed_frames,
            underflow_frames: self.underflow_frames[0].load(Ordering::Relaxed),
            first_consumed_sequence: std::num::NonZeroU64::new(
                self.first_consumed_sequence.load(Ordering::Relaxed),
            )
            .map(std::num::NonZeroU64::get),
            consumed_sequence: if consumed_frames == 0 {
                None
            } else {
                std::num::NonZeroU64::new(self.consumed_sequence[0].load(Ordering::Relaxed))
                    .map(std::num::NonZeroU64::get)
            },
            applied_pcm_gain: (self.single && consumed_frames != 0)
                .then(|| gain_sample(self.applied_pcm_gain.load(Ordering::Relaxed))),
        }
    }
}
struct Slot {
    ready: AtomicBool,
    sequence: AtomicU64,
    samples: [AtomicU32; SAMPLES],
}
struct Ring {
    // Track the allocated slots, including ready flags/padding. Fixed control
    // handles and Weak headers are not payload and may outlive completion.
    slots: Box<[Slot]>,
    _reservation: wallpaperengine_resources::Reservation,
    // Field drop order publishes only after the budget returns, even if the
    // producer's in-flight Arc is the last reference after handler loss.
    release: RingRelease,
}
struct RingRelease(Arc<InputSignal>);
impl Drop for RingRelease {
    fn drop(&mut self) {
        self.0.released.store(true, Ordering::Release);
    }
}

impl Ring {
    fn new(budget: &SharedBudget, slots: usize) -> io::Result<Arc<Self>> {
        let reservation = budget.reserve_pcm(slots * std::mem::size_of::<Slot>())?;
        let mut data = Vec::new();
        data.try_reserve_exact(slots).map_err(io::Error::other)?;
        for _ in 0..slots {
            data.push(Slot {
                ready: AtomicBool::new(false),
                sequence: AtomicU64::new(0),
                samples: std::array::from_fn(|_| AtomicU32::new(0)),
            });
        }
        Ok(Arc::new(Self {
            slots: data.into_boxed_slice(),
            _reservation: reservation,
            release: RingRelease(Arc::new(InputSignal {
                playback: Signal::new(),
                released: AtomicBool::new(false),
                finished: AtomicBool::new(false),
                drained: AtomicBool::new(false),
            })),
        }))
    }
}
/// Single producer. Not Clone; mutable enqueue serializes writes. Only a Weak
/// ring is retained so holding this handle cannot prevent asynchronous cleanup.
pub struct AudioInput {
    ring: Weak<Ring>,
    control: Arc<Control>,
    index: usize,
    cursor: usize,
    stream: AudioStream,
}
impl AudioInput {
    /// Copies the immutable snapshot, then drops it on this producer thread,
    /// including on error. Never transfers PacketDrop's budget mutex to callback.
    pub fn enqueue(&mut self, packet: PcmPacket) -> io::Result<()> {
        self.enqueue_samples(
            AudioStream {
                session: packet.session(),
                generation: packet.generation(),
            },
            packet.samples(),
            packet.sequence(),
        )
    }
    fn enqueue_samples(
        &mut self,
        stream: AudioStream,
        samples: &[f32],
        sequence: u64,
    ) -> io::Result<()> {
        if stream != self.stream {
            return Err(invalid("stale audio session/generation"));
        }
        if self.control.group.stop.load(Ordering::Acquire)
            || self
                .control
                .input(self.index)
                .finished
                .load(Ordering::Acquire)
            || self
                .control
                .input(self.index)
                .playback
                .stop
                .load(Ordering::Acquire)
        {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "audio input stopped",
            ));
        }
        if samples.len() != SAMPLES || samples.iter().any(|s| !s.is_finite()) {
            return Err(invalid("invalid audio samples"));
        }
        let ring = self
            .ring
            .upgrade()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "audio owner released"))?;
        let slot = &ring.slots[self.cursor];
        if slot.ready.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "audio ring full"));
        }
        for (dst, sample) in slot.samples.iter().zip(samples) {
            dst.store(sample.to_bits(), Ordering::Relaxed);
        }
        slot.sequence.store(sequence, Ordering::Relaxed);
        slot.ready.store(true, Ordering::Release);
        self.cursor = (self.cursor + 1) % ring.slots.len();
        Ok(())
    }
    /// Ends this source without cancelling its queued PCM. Keep the input
    /// alive until consumption completes; Drop/stop still abort immediately.
    pub(super) fn finish(&self) -> AudioDrainReceipt {
        self.control
            .input(self.index)
            .finished
            .store(true, Ordering::Release);
        AudioDrainReceipt {
            control: self.control.clone(),
            index: self.index,
        }
    }
    pub fn stop(&self) -> AudioReceipt {
        self.control
            .input(self.index)
            .playback
            .stop
            .store(true, Ordering::Release);
        AudioReceipt {
            control: self.control.clone(),
            input: Some(self.index),
        }
    }
}
impl Drop for AudioInput {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct AudioOutput {
    control: Arc<Control>,
}

/// Revision and effective gain used by a completed single-input callback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioGainSample {
    /// Starts at zero and saturates at u32::MAX; repeated effective gain is
    /// the same revision. Revisions are local to this single-input device.
    pub revision: u32,
    pub effective: f32,
}

fn gain_sample(pair: u64) -> AudioGainSample {
    AudioGainSample {
        revision: (pair >> 32) as u32,
        effective: f32::from_bits(pair as u32),
    }
}

/// Independent counters sampled without stopping the callback. Fields can
/// describe neighboring callbacks. After quiescence they are final.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudioCallbackStats {
    pub callbacks: u64,
    pub consumed_frames: u64,
    pub first_consumed_sequence: Option<u64>,
    pub underflow_frames: u64,
    /// Latest packet sequence touched, including partial consumption.
    pub consumed_sequence: Option<u64>,
    /// Revision and effective gain are from the same atomic publication.
    /// Empty callbacks never update this field.
    pub applied_pcm_gain: Option<AudioGainSample>,
}

impl AudioOutput {
    /// Preparation-time allocation and bounded submission. SDL runs only when
    /// the exclusive process-main AudioRuntime is pumped. Reuse the SAME SharedBudget across all groups, sessions/previews.
    /// Capacity is 1..=64 packets per input (10 ms per packet); full is an error.
    pub fn open(
        client: &AudioClient,
        budget: &SharedBudget,
        streams: [AudioStream; 2],
        slots: usize,
    ) -> io::Result<(Self, [AudioInput; 2])> {
        Self::check_slots(slots)?;
        let rings = [Ring::new(budget, slots)?, Ring::new(budget, slots)?];
        let (output, inputs, handler) = Self::prepare(rings, streams);
        client.submit(Box::new(handler))?;
        Ok((output, inputs))
    }
    /// Connects one stream to a device, reserving exactly one PCM ring.
    /// The ring starts at zero gain. See [Self::open] for submission and capacity.
    pub fn open_single(
        client: &AudioClient,
        budget: &SharedBudget,
        stream: AudioStream,
        slots: usize,
    ) -> io::Result<(Self, AudioInput)> {
        Self::check_slots(slots)?;
        let (output, [input], handler) = Self::prepare([Ring::new(budget, slots)?], [stream]);
        client.submit(Box::new(handler))?;
        Ok((output, input))
    }
    /// Playback uses four packets of source headroom before first consumption
    /// and after a real shortage. Sample loudness does not affect priming; gain
    /// remains a callback-time operation rather than part of the queued PCM.
    pub(super) fn open_single_primed(
        client: &AudioClient,
        budget: &SharedBudget,
        stream: AudioStream,
        slots: usize,
        gain: AudioGain,
        packet: PcmPacket,
    ) -> io::Result<(Self, AudioInput)> {
        let (output, input, handler) =
            Self::prepare_single_primed(budget, stream, slots, gain, |input| {
                input.enqueue(packet)
            })?;
        client.submit(Box::new(handler))?;
        Ok((output, input))
    }
    fn prepare_single_primed(
        budget: &SharedBudget,
        stream: AudioStream,
        slots: usize,
        gain: AudioGain,
        prime: impl FnOnce(&mut AudioInput) -> io::Result<()>,
    ) -> io::Result<(Self, AudioInput, OutputHandler)> {
        Self::check_slots(slots)?;
        if slots < START_PACKETS {
            return Err(invalid("Web priming requires at least four audio packets"));
        }
        let (mut output, [mut input], mut handler) =
            Self::prepare([Ring::new(budget, slots)?], [stream]);
        let reader = handler.callback.get_mut().readers[0].as_mut().unwrap();
        reader.start_frames = START_PACKETS * FRAMES;
        reader.buffering = true;
        output.set_gain(gain);
        prime(&mut input)?;
        Ok((output, input, handler))
    }
    fn check_slots(slots: usize) -> io::Result<()> {
        if !(1..=64).contains(&slots) {
            return Err(invalid("audio capacity outside 1..=64"));
        }
        Ok(())
    }
    fn prepare<const N: usize>(
        rings: [Arc<Ring>; N],
        streams: [AudioStream; N],
    ) -> (Self, [AudioInput; N], OutputHandler) {
        let control = Arc::new(Control::new(&rings));
        let inputs = std::array::from_fn(|index| AudioInput {
            ring: Arc::downgrade(&rings[index]),
            control: control.clone(),
            index,
            cursor: 0,
            stream: streams[index],
        });
        let handler = OutputHandler::new(control.clone(), rings);
        (Self { control }, inputs, handler)
    }
    /// Publishes the gain for an output created with [Self::open_single].
    pub fn set_gain(&mut self, gain: AudioGain) {
        self.set_gains([gain, AudioGain::default()]);
    }
    /// Publishes effective gains in one lock-free operation. A single-input
    /// output uses the second half of the atomic word for its gain revision.
    /// The caller supplies the fade result.
    pub fn set_gains(&mut self, gains: [AudioGain; 2]) {
        let bits = gains[0].effective().to_bits();
        let upper = if self.control.single {
            let previous = self.control.gains.load(Ordering::Relaxed);
            if previous as u32 == bits {
                return;
            }
            ((previous >> 32) as u32).saturating_add(1)
        } else {
            gains[1].effective().to_bits()
        };
        self.control.gains.store(
            u64::from(bits) | (u64::from(upper) << 32),
            Ordering::Release,
        );
    }
    pub(super) fn single_stats(&self) -> AudioCallbackStats {
        self.control.single_stats()
    }
    pub(super) fn published_gain(&self) -> AudioGainSample {
        gain_sample(self.control.gains.load(Ordering::Relaxed))
    }
    pub fn progress(&self) -> AudioProgress {
        self.control.group.poll()
    }
    pub fn stop(&self) -> AudioReceipt {
        self.control.group.stop.store(true, Ordering::Release);
        AudioReceipt {
            control: self.control.clone(),
            input: None,
        }
    }
    /// Number of completed, nonempty callbacks. Opening a device alone does not
    /// prove that the backend has begun requesting output samples.
    pub fn callbacks(&self) -> u64 {
        self.control.callbacks.load(Ordering::Acquire)
    }
    pub(super) fn has_consumed_pcm(&self) -> bool {
        self.control.consumed_frames[0].load(Ordering::Acquire) != 0
    }
    pub fn underflow_frames(&self) -> [u64; 2] {
        std::array::from_fn(|i| self.control.underflow_frames[i].load(Ordering::Relaxed))
    }
}
impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.stop();
    }
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

struct Reader {
    ring: Arc<Ring>,
    cursor: usize,
    frame: usize,
    sequence: u64,
    start_frames: usize,
    buffering: bool,
    started: bool,
}
impl Reader {
    fn stop_requested(&self) -> bool {
        self.ring.release.0.playback.stop.load(Ordering::Acquire)
    }
    fn available_frames(&self) -> usize {
        let mut frames = 0;
        for offset in 0..self.ring.slots.len() {
            let slot = &self.ring.slots[(self.cursor + offset) % self.ring.slots.len()];
            if !slot.ready.load(Ordering::Acquire) {
                break;
            }
            frames += FRAMES - if offset == 0 { self.frame } else { 0 };
            if frames >= self.start_frames {
                break;
            }
        }
        frames
    }
}

struct Callback {
    control: Arc<Control>,
    readers: [Option<Reader>; 2],
}
impl Callback {
    fn new<const N: usize>(control: Arc<Control>, rings: [Arc<Ring>; N]) -> Self {
        let mut rings = rings.into_iter();
        Self {
            control,
            readers: std::array::from_fn(|_| {
                rings.next().map(|ring| Reader {
                    ring,
                    cursor: 0,
                    frame: 0,
                    sequence: 0,
                    start_frames: 0,
                    buffering: false,
                    started: false,
                })
            }),
        }
    }

    fn render(&mut self, output: &mut [f32]) {
        output.fill(0.0);
        if self.control.group.stop.load(Ordering::Acquire) {
            return;
        }
        let pair = self.control.gains.load(Ordering::Acquire);
        let gains = [
            f32::from_bits(pair as u32),
            if self.control.single {
                0.0
            } else {
                f32::from_bits((pair >> 32) as u32)
            },
        ];
        let mut consumed = [0; 2];
        let mut sequences = [0; 2];
        let mut first_sequence = 0;
        let mut completed_eof = false;
        for (index, reader) in self.readers.iter_mut().enumerate() {
            let Some(reader) = reader else {
                continue;
            };
            if reader.stop_requested() {
                continue;
            }
            let finished = reader.ring.release.0.finished.load(Ordering::Acquire);
            if reader.ring.release.0.drained.load(Ordering::Acquire) {
                completed_eof = true;
                continue;
            }
            let frames = output.len() / 2;
            if reader.buffering && !finished {
                if reader.available_frames() < reader.start_frames {
                    // Initial buffering is not a running-stream underflow.
                    // Recovery after a real shortage remains fully counted.
                    if reader.started {
                        self.control.underflow_frames[index]
                            .fetch_add(frames as u64, Ordering::Relaxed);
                    }
                    continue;
                }
                reader.buffering = false;
                reader.started = true;
            }
            let mut missing = 0;
            let mut read_frames = 0;
            for (frame_index, frame) in output.chunks_exact_mut(2).enumerate() {
                let slot = &reader.ring.slots[reader.cursor];
                if !slot.ready.load(Ordering::Acquire) {
                    if finished {
                        break;
                    }
                    if reader.start_frames != 0 {
                        missing = (frames - frame_index) as u64;
                        reader.buffering = true;
                        break;
                    }
                    missing += 1;
                    continue;
                }
                if reader.frame == 0 {
                    reader.sequence = slot.sequence.load(Ordering::Relaxed);
                }
                if reader.frame == 0 || sequences[index] == 0 {
                    if index == 0 && first_sequence == 0 {
                        first_sequence = reader.sequence;
                    }
                    sequences[index] = reader.sequence;
                }
                frame[0] += f32::from_bits(slot.samples[reader.frame].load(Ordering::Relaxed))
                    * gains[index];
                frame[1] +=
                    f32::from_bits(slot.samples[FRAMES + reader.frame].load(Ordering::Relaxed))
                        * gains[index];
                reader.frame += 1;
                read_frames += 1;
                if reader.frame == FRAMES {
                    slot.ready.store(false, Ordering::Release);
                    reader.cursor = (reader.cursor + 1) % reader.ring.slots.len();
                    reader.frame = 0;
                }
            }
            self.control.underflow_frames[index].fetch_add(missing, Ordering::Relaxed);
            if finished {
                // End padding is silence, not consumed source or an underflow.
                // Count actual PCM separately because the rest may be EOF pad.
                if reader.available_frames() == 0 {
                    reader.ring.release.0.drained.store(true, Ordering::Release);
                    completed_eof = true;
                }
            }
            consumed[index] = read_frames;
        }
        for sample in output.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
        if !output.is_empty() {
            if self.control.single && (consumed[0] != 0 || completed_eof) {
                self.control.applied_pcm_gain.store(pair, Ordering::Relaxed);
                if consumed[0] != 0
                    && self.control.first_consumed_sequence.load(Ordering::Relaxed) == 0
                {
                    self.control
                        .first_consumed_sequence
                        .store(first_sequence, Ordering::Relaxed);
                }
            }
            for (index, frames) in consumed.into_iter().enumerate() {
                if frames != 0 {
                    self.control.consumed_sequence[index]
                        .store(sequences[index], Ordering::Relaxed);
                    self.control.consumed_frames[index].fetch_add(frames, Ordering::Release);
                }
            }
            self.control.callbacks.fetch_add(1, Ordering::Release);
        }
    }
}
fn finish(control: &Control, status: u8) {
    for input in control.inputs() {
        if input.playback.progress.load(Ordering::Acquire) != COMPLETE {
            input.playback.progress.store(status, Ordering::Release);
        }
    }
    control.group.progress.store(status, Ordering::Release);
}

/// The service owns this handler. It calls poll only with SDL's callback locked,
/// and closed only after close has made callback access impossible. No native
/// device or global SDL operation is available to the Web client.
struct OutputHandler {
    control: Arc<Control>,
    callback: UnsafeCell<Callback>,
    main: UnsafeCell<MainState>,
}
struct MainState {
    retiring: [Option<Arc<Ring>>; 2],
    closing: bool,
    failure: Option<AudioFailure>,
}
// Safe operations access atomics only. The unsafe AudioHandler methods require
// SDL exclusion for callback state and serial non-reentrant main access for main
// state. render and reap may overlap, but touch distinct UnsafeCells.
unsafe impl Sync for OutputHandler {}
impl OutputHandler {
    fn new<const N: usize>(control: Arc<Control>, rings: [Arc<Ring>; N]) -> Self {
        Self {
            callback: UnsafeCell::new(Callback::new(control.clone(), rings)),
            control,
            main: UnsafeCell::new(MainState {
                retiring: [None, None],
                closing: false,
                failure: None,
            }),
        }
    }
}
impl Drop for OutputHandler {
    fn drop(&mut self) {
        // Service quiesces native callback before destroying this handler.
        // Failure is not proof that a producer's payload has been reclaimed.
        let state = self.control.group.progress.load(Ordering::Acquire);
        if state == PENDING || state == RUNNING {
            self.control.group.stop.store(true, Ordering::Release);
            finish(&self.control, OWNER_FAILED);
        }
        self.control.quiescent.store(true, Ordering::Release);
    }
}
// The service enforces the main-only lifecycle and callback exclusion contract.
unsafe impl AudioHandler for OutputHandler {
    unsafe fn render(&self, output: &mut [f32]) {
        unsafe {
            (&mut *self.callback.get()).render(output);
        }
    }
    unsafe fn poll(&self, shutdown: bool) -> bool {
        if shutdown
            || self.control.group.stop.load(Ordering::Acquire)
            || self
                .control
                .inputs()
                .all(|i| i.playback.stop.load(Ordering::Acquire))
        {
            self.control.group.stop.store(true, Ordering::Release);
            return true;
        }
        let callback = unsafe { &mut *self.callback.get() };
        let state = unsafe { &mut *self.main.get() };
        for (i, reader) in callback.readers.iter_mut().enumerate() {
            if reader.as_ref().is_some_and(Reader::stop_requested) {
                // Once per input, retiring is still None: only move ownership.
                // No Arc/free/budget operation occurs while SDL is locked.
                state.retiring[i] = reader.take().map(|r| r.ring);
            }
        }
        false
    }
    unsafe fn reap(&self) {
        let state = unsafe { &mut *self.main.get() };
        for (i, ring) in state.retiring.iter_mut().enumerate() {
            if ring.is_some() && reclaim(ring) && !state.closing {
                self.control
                    .input(i)
                    .playback
                    .progress
                    .store(COMPLETE, Ordering::Release);
            }
        }
    }
    unsafe fn opened(&self) {
        self.control
            .group
            .progress
            .store(RUNNING, Ordering::Release);
        for input in self.control.inputs() {
            if input.playback.progress.load(Ordering::Acquire) != COMPLETE {
                input.playback.progress.store(RUNNING, Ordering::Release);
            }
        }
    }
    unsafe fn closed(&self, failure: Option<AudioFailure>) -> bool {
        self.control.group.stop.store(true, Ordering::Release);
        {
            let state = unsafe { &mut *self.main.get() };
            if state.failure.is_none() {
                state.failure = failure;
            }
            if !state.closing {
                let callback = unsafe { &mut *self.callback.get() };
                for (i, reader) in callback.readers.iter_mut().enumerate() {
                    if let Some(reader) = reader.take() {
                        state.retiring[i] = Some(reader.ring);
                    }
                }
                state.closing = true;
            }
        }
        unsafe {
            self.reap();
        }
        let state = unsafe { &*self.main.get() };
        let complete = state.retiring.iter().all(Option::is_none);
        if complete {
            let status = match state.failure {
                None => COMPLETE,
                Some(AudioFailure::OpenFailed) => OPEN_FAILED,
                Some(_) => OWNER_FAILED,
            };
            finish(&self.control, status);
            self.control.quiescent.store(true, Ordering::Release);
        }
        complete
    }
}

fn reclaim(slot: &mut Option<Arc<Ring>>) -> bool {
    let Some(ring) = slot.take() else {
        return true;
    };
    match Arc::try_unwrap(ring) {
        Ok(ring) => {
            drop(ring);
            true
        }
        Err(ring) => {
            *slot = Some(ring);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harness(slots: usize) -> (SharedBudget, AudioOutput, [AudioInput; 2], Callback) {
        let budget = SharedBudget::default();
        let rings = [
            Ring::new(&budget, slots).unwrap(),
            Ring::new(&budget, slots).unwrap(),
        ];
        let control = Arc::new(Control::new(&rings));
        let inputs = std::array::from_fn(|index| AudioInput {
            ring: Arc::downgrade(&rings[index]),
            control: control.clone(),
            index,
            cursor: 0,
            stream: AudioStream::new(index as u64 + 1, 1).unwrap(),
        });
        let callback = Callback::new(control.clone(), rings);
        (budget, AudioOutput { control }, inputs, callback)
    }
    fn push(input: &mut AudioInput, left: f32, right: f32) {
        let mut samples = [left; SAMPLES];
        samples[FRAMES..].fill(right);
        input.enqueue_samples(input.stream, &samples, 1).unwrap();
    }
    fn gain(value: f32) -> AudioGain {
        AudioGain::new(1.0, value, false).unwrap()
    }
    #[test]
    fn opened_device_is_not_rendering_until_a_callback_completes() {
        let (_budget, output, _inputs, cb) = harness(1);
        let handler =
            OutputHandler::new(output.control.clone(), cb.readers.map(|r| r.unwrap().ring));
        unsafe {
            handler.opened();
        }
        assert_eq!(output.progress(), AudioProgress::Running);
        assert_eq!(output.callbacks(), 0);
        unsafe {
            handler.render(&mut [0.; 1024]);
        }
        assert_eq!(output.callbacks(), 1);
        assert!(unsafe { handler.closed(None) });
    }
    #[test]
    fn empty_callback_cannot_satisfy_pcm_readiness_but_muted_pcm_can() {
        let (_, output, [mut input, _], mut callback) = harness(1);
        callback.render(&mut [1.; 16]);
        assert_eq!(output.callbacks(), 1);
        assert!(!output.has_consumed_pcm());
        assert_eq!(output.underflow_frames()[0], 8);
        push(&mut input, 0.0, 0.0);
        let mut samples = [1.; 16];
        callback.render(&mut samples);
        assert_eq!(samples, [0.; 16]);
        assert!(output.has_consumed_pcm());
    }
    #[test]
    fn primed_web_output_absorbs_480_packet_512_callback_phase_and_bounded_jitter() {
        let budget = SharedBudget::default();
        let stream = AudioStream::new(42, 7).unwrap();
        let (output, mut input, handler) =
            AudioOutput::prepare_single_primed(&budget, stream, 16, gain(1.0), |input| {
                input.enqueue_samples(stream, &[1. / 1024.; SAMPLES], 1)
            })
            .unwrap();
        unsafe { handler.opened() };
        let mut rendered = [9.; 1024];
        unsafe { handler.render(&mut rendered) };
        assert_eq!(rendered, [0.; 1024]);
        assert!(!output.has_consumed_pcm());
        // A finite prebuffer is based on packet count, never sample loudness.
        for sequence in 2..=4 {
            input
                .enqueue_samples(stream, &[sequence as f32 / 1024.; SAMPLES], sequence)
                .unwrap();
        }
        // Producer releases 480 frames every 10ms, occasionally up to 16ms
        // late. Later packets remain in FIFO order.
        let mut sequence = 5;
        for tick in 0..900 {
            let now = tick * 512;
            while (sequence - 4) * 480 + (if sequence % 7 == 0 { 768 } else { 0 }) <= now {
                input
                    .enqueue_samples(stream, &[sequence as f32 / 1024.; SAMPLES], sequence as u64)
                    .unwrap();
                sequence += 1;
            }
            unsafe { handler.render(&mut rendered) };
            for (frame, sample) in rendered.chunks_exact(2).enumerate() {
                let expected = ((tick * 512 + frame) / 480 + 1) as f32 / 1024.;
                assert_eq!(
                    sample,
                    [expected, expected],
                    "callback {tick}, frame {frame}"
                );
            }
        }
        assert_eq!(output.underflow_frames()[0], 0);
        assert!(output.has_consumed_pcm());
        drop(input);
        assert!(unsafe { handler.closed(None) });
    }
    #[test]
    fn explicit_eof_drains_one_to_three_packets_without_the_start_watermark() {
        for packets in 1..=3 {
            let budget = SharedBudget::default();
            let stream = AudioStream::new(42, 7).unwrap();
            let (mut output, mut input, handler) =
                AudioOutput::prepare_single_primed(&budget, stream, 4, gain(0.5), |input| {
                    input.enqueue_samples(stream, &[0.5; SAMPLES], 1)
                })
                .unwrap();
            for sequence in 2..=packets {
                input
                    .enqueue_samples(stream, &[0.5; SAMPLES], sequence)
                    .unwrap();
            }
            unsafe { handler.opened() };
            let mut samples = [1.; 1024];
            unsafe { handler.render(&mut samples) };
            assert!(!output.has_consumed_pcm());
            let drained = input.finish();
            assert_eq!(drained.poll(), AudioDrainProgress::Pending);
            let mut played = 0;
            while drained.poll() == AudioDrainProgress::Pending {
                unsafe { handler.render(&mut samples) };
                let count = (packets as usize * FRAMES - played).min(512);
                assert_eq!(&samples[..count * 2], &vec![0.25; count * 2]);
                assert!(samples[count * 2..].iter().all(|&v| v == 0.));
                played += count;
            }
            assert_eq!(drained.poll(), AudioDrainProgress::Consumed);
            assert_eq!(played, packets as usize * FRAMES);
            assert_eq!(output.underflow_frames()[0], 0);
            assert!(
                !unsafe { handler.poll(false) },
                "natural EOF retains the native device"
            );
            output.set_gain(AudioGain::new(0.25, 0.3, true).unwrap());
            unsafe { handler.render(&mut samples) };
            assert_eq!(samples, [0.; 1024]);
            assert_eq!(
                output.single_stats().applied_pcm_gain,
                Some(output.published_gain())
            );
            output.set_gain(AudioGain::new(0.25, 1.0, false).unwrap());
            unsafe { handler.render(&mut samples) };
            assert_eq!(samples, [0.; 1024]);
            assert_eq!(
                output.single_stats().applied_pcm_gain,
                Some(output.published_gain())
            );
            assert_eq!(output.published_gain().effective, 0.25);
            assert!(output.has_consumed_pcm());
            assert_eq!(
                input
                    .enqueue_samples(stream, &[0.5; SAMPLES], 9)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::BrokenPipe
            );
            let receipt = output.stop();
            assert!(unsafe { handler.closed(None) });
            assert!(receipt.reclaimed());
            assert_eq!(budget.cpu_used(), 0);
        }
    }
    #[test]
    fn eof_while_rebuffering_drains_tail_but_abort_and_failure_cancel_it() {
        let budget = SharedBudget::default();
        let stream = AudioStream::new(42, 7).unwrap();
        let (output, mut input, handler) =
            AudioOutput::prepare_single_primed(&budget, stream, 4, gain(1.), |input| {
                input.enqueue_samples(stream, &[0.25; SAMPLES], 1)
            })
            .unwrap();
        for sequence in 2..=4 {
            input
                .enqueue_samples(stream, &[0.25; SAMPLES], sequence)
                .unwrap();
        }
        unsafe { handler.opened() };
        let mut samples = [0.; 1024];
        for _ in 0..4 {
            unsafe { handler.render(&mut samples) };
        }
        assert_eq!(output.underflow_frames()[0], 128);
        input.enqueue_samples(stream, &[0.75; SAMPLES], 5).unwrap();
        let receipt = input.finish();
        unsafe { handler.render(&mut samples) };
        assert_eq!(&samples[..960], &[0.75; 960]);
        assert_eq!(&samples[960..], &[0.; 64]);
        assert_eq!(receipt.poll(), AudioDrainProgress::Consumed);
        assert_eq!(output.underflow_frames()[0], 128);
        assert!(unsafe { handler.closed(None) });
        for failure in [
            None,
            Some(AudioFailure::OpenFailed),
            Some(AudioFailure::OwnerLost),
        ] {
            let (output, input, handler) =
                AudioOutput::prepare_single_primed(&budget, stream, 4, gain(1.), |i| {
                    i.enqueue_samples(stream, &[0.25; SAMPLES], 1)
                })
                .unwrap();
            let drained = input.finish();
            if failure.is_none() {
                let stopped = output.stop();
                unsafe { handler.render(&mut samples) };
                assert_eq!(samples, [0.; 1024]);
                assert_eq!(drained.poll(), AudioDrainProgress::Cancelled);
                assert!(unsafe { handler.closed(None) });
                assert!(stopped.reclaimed());
            } else {
                assert_eq!(drained.poll(), AudioDrainProgress::Pending);
                assert!(unsafe { handler.closed(failure) });
                assert_eq!(drained.poll(), AudioDrainProgress::Cancelled);
            }
            assert!(!output.has_consumed_pcm());
        }
        let next = AudioStream::new(42, 8).unwrap();
        let (output, mut input, handler) =
            AudioOutput::prepare_single_primed(&budget, next, 4, gain(1.), |i| {
                i.enqueue_samples(next, &[0.5; SAMPLES], 1)
            })
            .unwrap();
        assert!(input.enqueue_samples(stream, &[0.25; SAMPLES], 2).is_err());
        let receipt = input.finish();
        unsafe { handler.render(&mut samples) };
        assert_eq!(&samples[..960], &[0.5; 960]);
        assert_eq!(receipt.poll(), AudioDrainProgress::Consumed);
        assert_eq!(output.single_stats().consumed_frames, 480);
        assert!(unsafe { handler.closed(None) });
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn primed_web_output_rebuffers_real_shortage_without_discarding_or_repeating_pcm() {
        let budget = SharedBudget::default();
        let stream = AudioStream::new(42, 7).unwrap();
        let (mut output, mut input, handler) =
            AudioOutput::prepare_single_primed(&budget, stream, 16, gain(1.), |input| {
                input.enqueue_samples(stream, &[0.25; SAMPLES], 1)
            })
            .unwrap();
        for sequence in 2..=4 {
            input
                .enqueue_samples(stream, &[0.25; SAMPLES], sequence)
                .unwrap();
        }
        unsafe { handler.opened() };
        let mut samples = [0.; 1024];
        for _ in 0..3 {
            unsafe { handler.render(&mut samples) };
        }
        unsafe { handler.render(&mut samples) };
        assert_eq!(&samples[..768], &[0.25; 768]);
        assert_eq!(&samples[768..], &[0.; 256]);
        assert_eq!(output.underflow_frames()[0], 128);
        input.enqueue_samples(stream, &[0.5; SAMPLES], 5).unwrap();
        unsafe { handler.render(&mut samples) };
        assert_eq!(samples, [0.; 1024]);
        assert_eq!(output.single_stats().consumed_frames, 1920);
        for sequence in 6..=7 {
            input
                .enqueue_samples(stream, &[0.5; SAMPLES], sequence)
                .unwrap();
        }
        unsafe { handler.render(&mut samples) };
        assert_eq!(samples, [0.; 1024]);
        assert_eq!(output.single_stats().consumed_frames, 1920);
        input.enqueue_samples(stream, &[0.5; SAMPLES], 8).unwrap();
        output.set_gain(gain(0.5));
        unsafe { handler.render(&mut samples) };
        assert_eq!(samples, [0.25; 1024]);
        assert_eq!(output.single_stats().consumed_frames, 2432);
        assert_eq!(output.single_stats().consumed_sequence, Some(6));
        assert_eq!(output.underflow_frames()[0], 128 + 2 * 512);
        drop(input);
        assert!(unsafe { handler.closed(None) });
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn silent_packets_prime_without_loudness_checks_and_stop_reclaims_while_priming() {
        let budget = SharedBudget::default();
        let stream = AudioStream::new(42, 7).unwrap();
        let (mut output, mut input, handler) =
            AudioOutput::prepare_single_primed(&budget, stream, 4, gain(1.), |input| {
                input.enqueue_samples(stream, &[0.; SAMPLES], 1)
            })
            .unwrap();
        unsafe { handler.opened() };
        let mut samples = [1.; 1024];
        for sequence in 2..=3 {
            input
                .enqueue_samples(stream, &[0.; SAMPLES], sequence)
                .unwrap();
            unsafe { handler.render(&mut samples) };
            assert!(!output.has_consumed_pcm());
        }
        output.set_gain(AudioGain::new(0.25, 0.5, true).unwrap());
        input.enqueue_samples(stream, &[0.; SAMPLES], 4).unwrap();
        unsafe { handler.render(&mut samples) };
        assert_eq!(samples, [0.; 1024]);
        assert!(output.has_consumed_pcm());
        assert_eq!(
            output.single_stats().applied_pcm_gain.unwrap().effective,
            0.
        );
        assert_eq!(output.underflow_frames()[0], 0);
        assert!(unsafe { handler.closed(None) });
        let (output, input, handler) =
            AudioOutput::prepare_single_primed(&budget, stream, 4, gain(1.), |input| {
                input.enqueue_samples(stream, &[0.5; SAMPLES], 1)
            })
            .unwrap();
        let receipt = input.stop();
        assert!(unsafe { handler.poll(false) });
        assert!(unsafe { handler.closed(None) });
        assert_eq!(receipt.poll(), AudioProgress::Complete);
        assert!(receipt.reclaimed());
        assert_eq!(output.callbacks(), 0);
        assert_eq!(budget.cpu_used(), 0);
        assert!(
            AudioOutput::prepare_single_primed(&budget, stream, 3, gain(1.), |_| Ok(())).is_err()
        );
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn primed_buffer_consumes_in_order_and_applies_the_latest_gain_when_muted() {
        let budget = SharedBudget::default();
        let stream = AudioStream::new(42, 7).unwrap();
        let (mut output, mut input, handler) =
            AudioOutput::prepare_single_primed(&budget, stream, 4, gain(0.5), |input| {
                input.enqueue_samples(stream, &[0.5; SAMPLES], 19)
            })
            .unwrap();
        assert_eq!(stream.generation(), 7);
        assert_eq!(output.single_stats(), AudioCallbackStats::default());
        unsafe { handler.opened() };
        let mut frames = [0.; 2 * 512];
        for sequence in 20..=22 {
            input
                .enqueue_samples(stream, &[0.5; SAMPLES], sequence)
                .unwrap();
        }
        unsafe { handler.render(&mut frames) };
        assert_eq!(frames, [0.25; 2 * 512]);
        assert_eq!(
            output.single_stats(),
            AudioCallbackStats {
                callbacks: 1,
                consumed_frames: 512,
                underflow_frames: 0,
                first_consumed_sequence: Some(19),
                consumed_sequence: Some(20),
                applied_pcm_gain: Some(AudioGainSample {
                    revision: 1,
                    effective: 0.5
                }),
            }
        );
        output.set_gain(gain(0.5));
        assert_eq!(output.published_gain().revision, 1);
        output.set_gain(AudioGain::new(1.0, 0.5, true).unwrap());
        assert_eq!(output.published_gain().revision, 2);
        assert_eq!(output.single_stats().applied_pcm_gain.unwrap().revision, 1);
        unsafe { handler.render(&mut frames) };
        assert_eq!(frames, [0.; 2 * 512]);
        let receipt = output.stop();
        assert!(unsafe { handler.closed(None) });
        assert_eq!(
            receipt.single_stats(),
            AudioCallbackStats {
                callbacks: 2,
                consumed_frames: 1024,
                underflow_frames: 0,
                first_consumed_sequence: Some(19),
                consumed_sequence: Some(21),
                applied_pcm_gain: Some(AudioGainSample {
                    revision: 2,
                    effective: 0.0
                }),
            }
        );
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn single_input_uses_one_ring_and_renders_latest_gain() {
        let budget = SharedBudget::default();
        let rings = [Ring::new(&budget, 2).unwrap()];
        let (mut output, [mut input], handler) =
            AudioOutput::prepare(rings, [AudioStream::new(42, 1).unwrap()]);
        assert_eq!(budget.cpu_used(), 2 * std::mem::size_of::<Slot>());
        unsafe { handler.opened() };
        push(&mut input, 0.25, -0.5);
        output.set_gain(gain(0.5));
        let mut frame = [9.0; 2];
        unsafe { handler.render(&mut frame) };
        assert_eq!(frame, [0.125, -0.25]);
        output.set_gain(AudioGain::new(1.0, 1.0, true).unwrap());
        unsafe { handler.render(&mut frame) };
        assert_eq!(frame, [0.0, 0.0]);
        let receipt = input.stop();
        assert!(
            unsafe { handler.poll(false) },
            "one input is the entire device"
        );
        assert!(unsafe { handler.closed(None) });
        assert_eq!(receipt.poll(), AudioProgress::Complete);
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn callback_interleaves_partial_packets_and_uses_latest_gain() {
        let (_budget, mut output, [mut old, _new], mut cb) = harness(2);
        push(&mut old, 0.25, -0.5);
        let mut initial = [1.0; 22];
        cb.render(&mut initial);
        assert_eq!(initial, [0.0; 22]);
        output.set_gains([gain(0.5), gain(0.0)]);
        let mut partial = [0.0; 200];
        cb.render(&mut partial);
        assert!(partial.chunks_exact(2).all(|f| f == [0.125, -0.25]));
        output.set_gains([gain(1.0), gain(0.0)]);
        let mut remainder = [9.0; 800];
        cb.render(&mut remainder);
        assert!(remainder[..738].chunks_exact(2).all(|f| f == [0.25, -0.5]));
        assert!(remainder[738..].iter().all(|&f| f == 0.0));
        assert_eq!(output.underflow_frames()[0], 31);
        push(&mut old, 0.5, -0.5);
        output.set_gains([AudioGain::new(1.0, 1.0, true).unwrap(), gain(0.0)]);
        cb.render(&mut remainder);
        assert_eq!(remainder, [0.0; 800]);
    }
    #[test]
    fn finite_extreme_samples_mix_to_finite_clipped_output() {
        let (_, mut output, [mut old, mut new], mut cb) = harness(1);
        output.set_gains([gain(1.0), gain(1.0)]);
        push(&mut old, f32::MAX, -f32::MAX);
        push(&mut new, f32::MAX, -f32::MAX);
        let mut frame = [0.0; 2];
        cb.render(&mut frame);
        assert_eq!(frame, [1.0, -1.0]);
    }
    #[test]
    fn bounded_queue_rejects_full_stale_nonfinite_and_stopped_input() {
        let (budget, _output, [mut old, _new], mut cb) = harness(1);
        let used = budget.cpu_used();
        assert!(
            old.enqueue_samples(AudioStream::new(1, 2).unwrap(), &[0.0; SAMPLES], 1)
                .is_err()
        );
        assert!(
            old.enqueue_samples(AudioStream::new(2, 1).unwrap(), &[0.0; SAMPLES], 1)
                .is_err()
        );
        assert!(
            old.enqueue_samples(old.stream, &[f32::NAN; SAMPLES], 1)
                .is_err()
        );
        push(&mut old, 0.5, 0.5);
        assert_eq!(
            old.enqueue_samples(old.stream, &[0.0; SAMPLES], 1)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        cb.render(&mut [0.0; SAMPLES]);
        push(&mut old, 0.5, 0.5);
        old.stop();
        assert_eq!(
            old.enqueue_samples(old.stream, &[0.0; SAMPLES], 1)
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(budget.cpu_used(), used);
    }
    #[test]
    fn gain_pair_never_tears_during_concurrent_updates() {
        let (_, mut output, [mut old, mut new], mut cb) = harness(64);
        for _ in 0..64 {
            push(&mut old, 0.25, 0.0);
            push(&mut new, 0.0, 0.5);
        }
        output.set_gains([gain(1.0), gain(0.0)]);
        let writer = std::thread::spawn(move || {
            for _ in 0..100000 {
                output.set_gains([gain(0.0), gain(1.0)]);
                output.set_gains([gain(1.0), gain(0.0)]);
            }
            output
        });
        for _ in 0..20000 {
            let mut frame = [0.0; 2];
            cb.render(&mut frame);
            assert!(frame == [0.25, 0.0] || frame == [0.0, 0.5], "{frame:?}");
        }
        drop(writer.join().unwrap());
    }
    #[test]
    fn all_groups_charge_one_cpu_budget_and_failed_reservation_rolls_back() {
        let cpu = wallpaperengine_resources::Budget::new(1).unwrap();
        let budget = SharedBudget::with_cpu_budget(
            cpu.clone(),
            256 << 20,
            std::num::NonZeroUsize::new(16).unwrap(),
        );
        assert!(Ring::new(&budget, 1).is_err());
        assert_eq!(cpu.used(), 0);
        cpu.set_limit(100000).unwrap();
        let ring = Ring::new(&budget, 1).unwrap();
        let one = cpu.used();
        let other = Ring::new(&budget.clone(), 1).unwrap();
        assert_eq!(cpu.used(), 2 * one);
        drop(ring);
        drop(other);
        assert_eq!(cpu.used(), 0);
    }
    #[test]
    fn close_receipt_waits_for_service_and_producer_before_releasing_budget() {
        let (budget, output, _inputs, cb) = harness(2);
        let rings = cb.readers.map(|r| r.unwrap().ring);
        let held_copy = rings[0].clone();
        let handler = OutputHandler::new(output.control.clone(), rings);
        unsafe {
            handler.opened();
        }
        let receipt = output.stop();
        assert!(unsafe { handler.poll(false) });
        assert_eq!(receipt.poll(), AudioProgress::Pending);
        assert!(!receipt.reclaimed());
        assert!(budget.cpu_used() > 0);
        // The native service has now closed/quiesced the callback.
        assert!(!unsafe { handler.closed(None) });
        assert_eq!(receipt.poll(), AudioProgress::Pending);
        assert!(!receipt.reclaimed());
        drop(held_copy);
        assert!(unsafe { handler.closed(None) });
        assert_eq!(receipt.poll(), AudioProgress::Complete);
        assert!(receipt.reclaimed());
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn individual_stop_detaches_old_but_new_keeps_rendering() {
        let (budget, mut output, [old, mut new], cb) = harness(2);
        output.set_gains([gain(1.0), gain(1.0)]);
        push(&mut new, 0.25, 0.5);
        let rings = cb.readers.map(|r| r.unwrap().ring);
        let total = budget.cpu_used();
        let handler = OutputHandler::new(output.control.clone(), rings);
        unsafe {
            handler.opened();
        }
        let receipt = old.stop();
        assert!(!unsafe { handler.poll(false) });
        assert_eq!(
            budget.cpu_used(),
            total,
            "detach under SDL lock must not return budget"
        );
        assert_eq!(receipt.poll(), AudioProgress::Pending);
        assert!(!receipt.reclaimed());
        unsafe {
            handler.reap();
        }
        assert_eq!(receipt.poll(), AudioProgress::Complete);
        assert!(receipt.reclaimed());
        assert_eq!(budget.cpu_used(), total / 2);
        assert_eq!(output.progress(), AudioProgress::Running);
        let mut frame = [0.0; 2];
        unsafe {
            handler.render(&mut frame);
        }
        assert_eq!(frame, [0.25, 0.5]);
        assert!(unsafe { handler.poll(true) });
        assert!(unsafe { handler.closed(None) });
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn native_failure_and_owner_loss_are_not_success() {
        for failure in [
            AudioFailure::OpenFailed,
            AudioFailure::OwnerLost,
            AudioFailure::Panicked,
        ] {
            let (budget, output, _inputs, cb) = harness(1);
            let handler =
                OutputHandler::new(output.control.clone(), cb.readers.map(|r| r.unwrap().ring));
            assert!(unsafe { handler.closed(Some(failure)) });
            assert_eq!(budget.cpu_used(), 0);
            assert!(matches!(
                output.progress(),
                AudioProgress::OpenFailed | AudioProgress::OwnerFailed
            ));
            let receipt = output.stop();
            assert_eq!(receipt.poll(), output.progress());
            assert!(receipt.reclaimed());
        }
    }
    #[test]
    fn discarded_handler_reports_owner_loss_without_claiming_held_payload_released() {
        let (budget, output, _inputs, cb) = harness(1);
        let rings = cb.readers.map(|r| r.unwrap().ring);
        let held = rings[0].clone();
        let handler = OutputHandler::new(output.control.clone(), rings);
        let receipt = output.stop();
        drop(handler); // no callback was opened, safe owner-loss boundary
        assert_eq!(receipt.poll(), AudioProgress::OwnerFailed);
        assert!(!receipt.reclaimed());
        assert!(budget.cpu_used() > 0);
        drop(held);
        assert!(receipt.reclaimed());
        assert_eq!(receipt.poll(), AudioProgress::OwnerFailed);
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    fn reclaim_atomically_prevents_late_weak_upgrade() {
        let budget = SharedBudget::default();
        let ring = Ring::new(&budget, 1).unwrap();
        let weak = Arc::downgrade(&ring);
        let held = weak.upgrade().unwrap();
        let mut retiring = Some(ring);
        assert!(!reclaim(&mut retiring));
        assert!(budget.cpu_used() > 0);
        drop(held);
        assert!(reclaim(&mut retiring));
        assert!(weak.upgrade().is_none());
        assert_eq!(budget.cpu_used(), 0);
    }
}

//! Optional feedback for the surface commit performed by EGL swap.
use super::{FrameToken, OutputKey, client::Client};
use smithay_client_toolkit::reexports::protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use std::{collections::VecDeque, time::Duration};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::GlobalList,
    protocol::{wl_output::WlOutput, wl_surface::WlSurface},
};

const MAX_PENDING: usize = 64;
const MAX_RESULTS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackRequest {
    /// The caller used `present`, so no feedback request was sent.
    NotRequested,
    Requested,
    Unsupported,
    /// Outstanding compositor feedback reached the per-connection limit.
    AtCapacity,
}

/// Identity of a surface's EGL swap attempt. A value returned from
/// `present_with_feedback` means the swap succeeded, before actual display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSubmission {
    pub output: OutputKey,
    /// One-based sequence within this surface generation, including swaps
    /// performed through `present` without requesting feedback.
    pub sequence: u64,
    pub feedback: FeedbackRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentedFrame {
    /// Compositor's POSIX presentation clock. Compare only within this clock
    /// domain or against an explicit clock correlation sample.
    pub clock_id: Option<u32>,
    pub seconds: u64,
    pub nanoseconds: u32,
    pub refresh_ns: u32,
    /// Compositor's output retrace counter, distinct from the swap sequence.
    pub sequence: u64,
    pub flags: u32,
    /// Whether a `sync_output` event named this surface's selected output.
    /// `None` means no output association was reported.
    pub synchronized_to_output: Option<bool>,
}

impl PresentedFrame {
    /// Returns the compositor's timestamp in its own clock domain when known.
    pub fn timestamp(self) -> Option<Duration> {
        self.clock_id?;
        (self.nanoseconds < 1_000_000_000).then(|| Duration::new(self.seconds, self.nanoseconds))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationOutcome {
    Presented(PresentedFrame),
    /// Compositor explicitly reported that the content was not displayed.
    Discarded,
    /// Surface retired before feedback was observed. Display outcome unknown.
    Retired,
    /// EGL swap failed. Its feedback cannot be attributed to a successful swap.
    SwapFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentationFeedback {
    pub submission: FrameSubmission,
    pub outcome: PresentationOutcome,
}

#[derive(Debug, Default)]
pub struct PresentationBatch {
    pub feedback: Vec<PresentationFeedback>,
    /// Number of terminal records evicted since the last drain. A requested
    /// submission without a record is still unresolved, including after loss.
    pub dropped: u64,
}

struct Pending {
    submission: FrameSubmission,
    output: WlOutput,
    synchronized_to_output: Option<bool>,
    reported: bool,
}

pub(super) struct Presentation {
    globals: Option<GlobalList>,
    protocol: Option<WpPresentation>,
    clock_id: Option<u32>,
    pending: Vec<Pending>,
    results: VecDeque<PresentationFeedback>,
    dropped: u64,
}

impl Presentation {
    pub(super) fn new(globals: GlobalList) -> Self {
        Self {
            globals: Some(globals),
            protocol: None,
            clock_id: None,
            pending: Vec::new(),
            results: VecDeque::new(),
            dropped: 0,
        }
    }

    pub(super) fn request(
        &mut self,
        key: OutputKey,
        token: FrameToken,
        output: &WlOutput,
        surface: &WlSurface,
        qh: &QueueHandle<Client>,
    ) -> FrameSubmission {
        let mut submission = FrameSubmission {
            output: key,
            sequence: token.sequence,
            feedback: FeedbackRequest::Unsupported,
        };
        if let Some(globals) = self.globals.take() {
            self.protocol = globals.bind(qh, 1..=1, ()).ok();
        }
        let Some(protocol) = self.protocol.as_ref().filter(|proxy| proxy.is_alive()) else {
            return submission;
        };
        if self.pending.len() == MAX_PENDING {
            submission.feedback = FeedbackRequest::AtCapacity;
            return submission;
        }
        submission.feedback = FeedbackRequest::Requested;
        protocol.feedback(surface, qh, submission);
        self.pending.push(Pending {
            submission,
            output: output.clone(),
            synchronized_to_output: None,
            reported: false,
        });
        submission
    }

    pub(super) fn retire(&mut self, output: OutputKey) {
        for index in 0..self.pending.len() {
            let pending = &mut self.pending[index];
            if pending.submission.output == output && !pending.reported {
                pending.reported = true;
                let submission = pending.submission;
                self.push(submission, PresentationOutcome::Retired);
            }
        }
    }

    pub(super) fn swap_failed(&mut self, submission: FrameSubmission) {
        if let Some(pending) = self.pending.iter_mut().find(|p| p.submission == submission) {
            if !pending.reported {
                pending.reported = true;
                self.push(submission, PresentationOutcome::SwapFailed);
            }
        }
    }

    pub(super) fn take(&mut self) -> PresentationBatch {
        PresentationBatch {
            feedback: self.results.drain(..).collect(),
            dropped: std::mem::take(&mut self.dropped),
        }
    }

    fn push(&mut self, submission: FrameSubmission, outcome: PresentationOutcome) {
        if self.results.len() == MAX_RESULTS {
            self.results.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.results.push_back(PresentationFeedback {
            submission,
            outcome,
        });
    }

    fn event(&mut self, submission: FrameSubmission, event: wp_presentation_feedback::Event) {
        use wp_presentation_feedback::Event;
        let Some(index) = self.pending.iter().position(|p| p.submission == submission) else {
            return;
        };
        let outcome = match event {
            Event::SyncOutput { output } => {
                let pending = &mut self.pending[index];
                if !pending.reported {
                    let matches = pending.output == output;
                    pending.synchronized_to_output =
                        Some(matches || pending.synchronized_to_output.unwrap_or(false));
                }
                return;
            }
            Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                seq_hi,
                seq_lo,
                flags,
            } => PresentationOutcome::Presented(PresentedFrame {
                clock_id: self.clock_id,
                seconds: (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo),
                nanoseconds: tv_nsec,
                refresh_ns: refresh,
                sequence: (u64::from(seq_hi) << 32) | u64::from(seq_lo),
                flags: flags.into(),
                synchronized_to_output: self.pending[index].synchronized_to_output,
            }),
            Event::Discarded => PresentationOutcome::Discarded,
            _ => return,
        };
        // There is no client destroy request for feedback. A retired or failed
        // swap still occupies a slot until the compositor destroys its object.
        let pending = self.pending.swap_remove(index);
        if !pending.reported {
            self.push(submission, outcome);
        }
    }
}

impl Dispatch<WpPresentation, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            // The clock cannot change during a connection.
            state.presentation.clock_id.get_or_insert(clk_id);
        }
    }
}

impl Dispatch<WpPresentationFeedback, FrameSubmission> for Client {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        submission: &FrameSubmission,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.presentation.event(*submission, event);
    }
}

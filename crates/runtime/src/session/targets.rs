//! Output conflict classification. These are routing identities, not GPU handles.
//! A production span has one owner and one update/audio stream, regardless of
//! output count. Partial-span replacement requires an output repartition plan:
//! conflict expansion alone must not discard unaffected sibling outputs.
use std::collections::BTreeSet;
use wallpaperengine_protocol::{OutputId, SessionPurpose};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanOutputs(BTreeSet<OutputId>);
impl SpanOutputs {
    pub fn outputs(&self) -> &BTreeSet<OutputId> {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Screen(OutputId),
    Span(SpanOutputs),
    Preview { connection: u64, view: u64 },
    Window(u64),
    Capture(u64),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetError {
    EmptySpan,
    CapacityExceeded,
}
impl Target {
    pub fn span(outputs: impl IntoIterator<Item = OutputId>) -> Result<Self, TargetError> {
        let mut set = BTreeSet::new();
        for output in outputs {
            set.insert(output);
            if set.len() > crate::settings::MAX_REQUEST_OUTPUTS {
                return Err(TargetError::CapacityExceeded);
            }
        }
        if set.is_empty() {
            Err(TargetError::EmptySpan)
        } else {
            Ok(Self::Span(SpanOutputs(set)))
        }
    }
    pub fn purpose(&self) -> SessionPurpose {
        match self {
            Self::Screen(_) | Self::Span(_) => SessionPurpose::Production,
            Self::Preview { .. } => SessionPurpose::Preview,
            Self::Window(_) => SessionPurpose::Window,
            Self::Capture(_) => SessionPurpose::Screenshot,
        }
    }
    pub fn initially_muted(&self) -> bool {
        matches!(self, Self::Preview { .. } | Self::Capture(_))
    }
    /// Only overlapping production outputs conflict. Nonproduction identities
    /// occupy separate namespaces even if their numeric identifiers are equal.
    pub fn conflicts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Screen(a), Self::Screen(b)) => a == b,
            (Self::Screen(a), Self::Span(b)) | (Self::Span(b), Self::Screen(a)) => b.0.contains(a),
            (Self::Span(a), Self::Span(b)) => !a.0.is_disjoint(&b.0),
            (
                Self::Preview {
                    connection: a,
                    view: av,
                },
                Self::Preview {
                    connection: b,
                    view: bv,
                },
            ) => a == b && av == bv,
            (Self::Window(a), Self::Window(b)) | (Self::Capture(a), Self::Capture(b)) => a == b,
            _ => false,
        }
    }
    /// The outputs that must continue using an old span after a partial change.
    /// The router must plan their ownership before starting either transition.
    pub fn remaining_outputs(&self, replacement: &Self) -> BTreeSet<OutputId> {
        let outputs = match self {
            Self::Screen(o) => BTreeSet::from([o.clone()]),
            Self::Span(outputs) => outputs.0.clone(),
            _ => return BTreeSet::new(),
        };
        outputs
            .into_iter()
            .filter(|o| !replacement.conflicts(&Self::Screen(o.clone())))
            .collect()
    }
}

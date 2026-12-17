//! Typed control protocol, with a four-byte big-endian body length (not including
//! the prefix) followed by UTF-8 JSON. See the crate README for runtime duties.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
mod playback;
pub use playback::*;
mod types;
pub use types::*;
mod state;
pub use state::*;
mod framing;
pub use framing::{Decoder, FrameWriter, read_message};

pub const VERSION: u64 = 1;
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub enum Error {
    UnsupportedVersion(u64),
    Oversized(usize),
    Utf8(std::str::Utf8Error),
    Json(serde_json::Error),
    Invalid(&'static str),
    Io(std::io::Error),
    Truncated,
    Poisoned,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            Self::Oversized(n) => write!(f, "body length {n} exceeds {MAX_BODY_BYTES}"),
            Self::Utf8(e) => write!(f, "invalid UTF-8: {e}"),
            Self::Json(e) => write!(f, "invalid message: {e}"),
            Self::Invalid(e) => f.write_str(e),
            Self::Io(e) => e.fmt(f),
            Self::Truncated => f.write_str("truncated frame"),
            Self::Poisoned => f.write_str("decoder unusable after malformed frame"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Message {
    Request {
        id: RequestId,
        scope: Option<ClientScope>,
        operation: Box<Operation>,
    },
    Accepted {
        key: RequestKey,
    },
    Completed {
        key: RequestKey,
        outcome: TerminalOutcome,
    },
    Rejected {
        id: Option<RequestId>,
        error: ProtocolError,
    },
    Reply {
        id: RequestId,
        result: QueryResult,
    },
    StateChanged {
        previous: StateCursor,
        snapshot: Snapshot,
    },
    ResyncRequired {
        boot_id: BootId,
        reason: ResyncReason,
    },
}

/// Only constructed after structural and argument validation. Authentication,
/// lease validity and state-dependent checks remain the runtime's responsibility.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedMessage(Message);
impl ValidatedMessage {
    pub fn message(&self) -> &Message {
        &self.0
    }
    pub fn into_message(self) -> Message {
        self.0
    }
}

pub fn validate(message: Message) -> Result<ValidatedMessage, Error> {
    match &message {
        Message::Request {
            scope, operation, ..
        } => {
            if operation.requires_scope() && scope.is_none() {
                return Err(Error::Invalid(
                    "operation requires a server-issued client scope",
                ));
            }
            operation.validate()?;
        }
        Message::StateChanged { previous, snapshot } if !snapshot.cursor.follows(previous) => {
            return Err(Error::Invalid(
                "state event must advance exactly one revision in the same boot",
            ));
        }
        _ => {}
    }
    Ok(ValidatedMessage(message))
}

/// Decode one JSON body (without its length prefix), before any side effect.
pub fn decode(body: &[u8]) -> Result<ValidatedMessage, Error> {
    if body.len() > MAX_BODY_BYTES {
        return Err(Error::Oversized(body.len()));
    }
    let text = std::str::from_utf8(body).map_err(Error::Utf8)?;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope<'a> {
        version: u64,
        #[serde(borrow)]
        message: &'a serde_json::value::RawValue,
    }
    let envelope: Envelope<'_> = serde_json::from_str(text).map_err(Error::Json)?;
    if envelope.version != VERSION {
        return Err(Error::UnsupportedVersion(envelope.version));
    }
    validate(serde_json::from_str(envelope.message.get()).map_err(Error::Json)?)
}

/// Encode a validated message, including its four-byte length prefix.
pub fn encode(message: &ValidatedMessage) -> Result<Vec<u8>, Error> {
    #[derive(Serialize)]
    struct Envelope<'a> {
        version: u64,
        message: &'a Message,
    }
    let body = serde_json::to_vec(&Envelope {
        version: VERSION,
        message: message.message(),
    })
    .map_err(Error::Json)?;
    if body.len() > MAX_BODY_BYTES {
        return Err(Error::Oversized(body.len()));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

pub mod client;

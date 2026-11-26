//! One-shot CLI operations. Disconnect never cancels work or replays a mutation.
use std::{
    fmt,
    io::ErrorKind,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use wallpaperengine_protocol::{client::Client, *};

#[derive(Debug)]
pub enum FailureReason {
    Transport(Error),
    Protocol(&'static str),
    Rejected(ProtocolError),
    Terminal(TerminalOutcome),
    Unknown(UnknownReason),
    Pending,
}

#[derive(Debug)]
pub struct Failure {
    /// Retained even if the connection failed before acceptance was observed.
    pub key: Option<RequestKey>,
    pub reason: FailureReason,
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.reason {
            FailureReason::Transport(error) => {
                write!(f, "transport error; operation outcome unconfirmed: {error}")?
            }
            FailureReason::Protocol(reason) => write!(f, "invalid server response: {reason}")?,
            FailureReason::Rejected(error) => write!(
                f,
                "request rejected: {}",
                serde_json::to_string(error).expect("protocol error serializes")
            )?,
            FailureReason::Terminal(outcome) => write!(
                f,
                "operation did not succeed: {}",
                serde_json::to_string(outcome).expect("outcome serializes")
            )?,
            FailureReason::Unknown(reason) => write!(
                f,
                "operation outcome unknown: {}",
                serde_json::to_string(reason).expect("reason serializes")
            )?,
            FailureReason::Pending => f.write_str("operation is still pending")?,
        }
        if let Some(key) = &self.key {
            write!(
                f,
                "; request_key={}",
                serde_json::to_string(key).expect("key serializes")
            )?;
        }
        Ok(())
    }
}
impl std::error::Error for Failure {}
fn failure(reason: FailureReason, key: Option<&RequestKey>) -> Box<Failure> {
    Box::new(Failure {
        key: key.cloned(),
        reason,
    })
}
fn next_id() -> RequestId {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    RequestId::new(format!(
        "cli-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
    .expect("bounded request ID")
}
fn transport(error: Error, key: Option<&RequestKey>) -> Box<Failure> {
    failure(FailureReason::Transport(error), key)
}
fn query(client: &mut Client, operation: Operation) -> Result<Message, Box<Failure>> {
    let id = next_id();
    let key = match &operation {
        Operation::Result { target } => Some(target),
        _ => None,
    };
    client
        .send(id.clone(), None, operation.clone())
        .map_err(|e| transport(e, key))?;
    loop {
        let message = client.receive().map_err(|e| transport(e, key))?;
        match &message {
            Message::Reply {
                id: reply_id,
                result,
            } if reply_id == &id => {
                let matches = match (&operation, result) {
                    (Operation::AcquireClient {}, QueryResult::Client { lease, server_time }) => {
                        lease.expires_at > *server_time
                    }
                    (Operation::Status {}, QueryResult::Status { .. })
                    | (Operation::Resync {}, QueryResult::Resynced { .. }) => true,
                    (Operation::Result { target }, QueryResult::Result { target: actual, .. }) => {
                        target == actual
                    }
                    _ => false,
                };
                return if matches {
                    Ok(message)
                } else {
                    Err(failure(
                        FailureReason::Protocol(
                            "query result does not match request or lease is expired",
                        ),
                        key,
                    ))
                };
            }
            Message::Rejected {
                id: rejected,
                error,
            } if rejected.as_ref().is_none_or(|v| v == &id) => {
                return Err(failure(FailureReason::Rejected(error.clone()), key));
            }
            // Other requests and subscription events are not this query's reply.
            _ => {}
        }
    }
}
fn terminal(key: &RequestKey, outcome: &TerminalOutcome) -> Result<(), Box<Failure>> {
    match outcome {
        TerminalOutcome::Success { .. } => Ok(()),
        _ => Err(failure(FailureReason::Terminal(outcome.clone()), Some(key))),
    }
}
fn checked_reply(message: Message) -> Result<Message, Box<Failure>> {
    if let Message::Reply {
        result: QueryResult::Result { target, result },
        ..
    } = &message
    {
        match result {
            ResultState::Terminal { outcome } => terminal(target, outcome)?,
            ResultState::Unknown { reason } => {
                return Err(failure(FailureReason::Unknown(*reason), Some(target)));
            }
            ResultState::Pending {} => return Err(failure(FailureReason::Pending, Some(target))),
        }
    }
    Ok(message)
}
/// Executes a typed operation. Queries return their correlated Reply; mutations
/// return only their matching successful Completed. All other outcomes are errors.
/// `reconnect` must connect to the same endpoint without starting a new daemon.
/// A read timeout after acceptance triggers Result queries, never resubmission.
/// Accepted screenshots keep their live connection through long capture delays.
/// This is for independent CLI operations, not connection-owned GUI previews.
pub fn execute(
    client: &mut Client,
    operation: Operation,
    mut reconnect: impl FnMut() -> Result<Client, Error>,
) -> Result<Message, Box<Failure>> {
    if !operation.requires_scope() {
        return checked_reply(query(client, operation)?);
    }
    if matches!(
        operation,
        Operation::OpenPreview { .. }
            | Operation::ClosePreview { .. }
            | Operation::ResizePreview { .. }
            | Operation::PreviewFrame { .. }
    ) {
        return Err(failure(
            FailureReason::Protocol("connection-owned previews require a persistent client"),
            None,
        ));
    }
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = query(client, Operation::AcquireClient {})?
    else {
        unreachable!()
    };
    let key = RequestKey {
        scope: lease.scope,
        request_id: next_id(),
    };
    let screenshot = matches!(operation, Operation::Screenshot { .. });
    client
        .send(key.request_id.clone(), Some(key.scope.clone()), operation)
        .map_err(|e| transport(e, Some(&key)))?;
    let mut accepted = false;
    loop {
        let received = if accepted && screenshot {
            client.receive_blocking()
        } else {
            client.receive()
        };
        let message = match received {
            Ok(message) => message,
            Err(Error::Io(error))
                if accepted
                    && matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
            {
                // The framing transport is poisoned even by a partial-frame timeout.
                // Drop it and query the retained key on a fresh authenticated socket.
                *client = reconnect().map_err(|e| transport(e, Some(&key)))?;
                return await_result(client, &key);
            }
            Err(error) => return Err(transport(error, Some(&key))),
        };
        match message {
            Message::Accepted { key: actual } if actual == key => accepted = true,
            Message::Completed {
                key: actual,
                outcome,
            } if actual == key => {
                if !accepted {
                    return Err(failure(
                        FailureReason::Protocol("completion arrived before acceptance"),
                        Some(&key),
                    ));
                }
                terminal(&key, &outcome)?;
                return Ok(Message::Completed { key, outcome });
            }
            Message::Rejected { id, error }
                if id.as_ref().is_none_or(|id| id == &key.request_id) =>
            {
                if accepted {
                    return Err(failure(
                        FailureReason::Protocol(
                            "rejection arrived after acceptance; operation outcome unconfirmed",
                        ),
                        Some(&key),
                    ));
                }
                return Err(failure(FailureReason::Rejected(error), Some(&key)));
            }
            _ => {}
        }
    }
}
fn await_result(client: &mut Client, key: &RequestKey) -> Result<Message, Box<Failure>> {
    loop {
        let message = query(
            client,
            Operation::Result {
                target: key.clone(),
            },
        )?;
        let Message::Reply {
            result: QueryResult::Result { result, .. },
            ..
        } = message
        else {
            unreachable!()
        };
        match result {
            ResultState::Pending {} => std::thread::sleep(Duration::from_millis(50)),
            ResultState::Terminal { outcome } => {
                terminal(key, &outcome)?;
                return Ok(Message::Completed {
                    key: key.clone(),
                    outcome,
                });
            }
            ResultState::Unknown { reason } => {
                return Err(failure(FailureReason::Unknown(reason), Some(key)));
            }
        }
    }
}

//! Serialized protocol state adapter; no socket calls or renderer blocking work.
use std::time::Instant;
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::*;
#[derive(Clone)]
pub struct Clock(pub(super) Instant);
impl MonotonicClock for Clock {
    fn now(&self) -> BootTimeMs {
        BootTimeMs(self.0.elapsed().as_millis().min(u64::MAX as u128) as u64)
    }
}
/// Execution seam; serving methods are nonblocking, terminal shutdown may wait.
/// A boundary must reject unavailable operations
/// before acceptance, and retain accepted work independently of any connection.
/// Only a completed real apply/cleanup/save may report success.
pub trait Execution {
    /// Maximum body bytes for newly started incoming control frames.
    fn control_message_limit(&self) -> usize {
        MAX_BODY_BYTES
    }
    fn authorize_connection(
        &self,
        _connection: u64,
        _operation: &Operation,
    ) -> Result<(), ErrorCode> {
        Ok(())
    }
    fn admitted_on_connection(&mut self, _connection: u64, key: RequestKey, operation: Operation) {
        self.admitted(key, operation);
    }
    fn connection_closed(&mut self, _connection: u64) {}
    /// Authorize the connection before querying or returning an image lease.
    fn query_connection(
        &mut self,
        _connection: u64,
        _operation: &Operation,
    ) -> Option<Result<QueryResult, ErrorCode>> {
        None
    }
    /// Terminal reclamation, after serving ends. May block while process main
    /// continues pumping audio. Never persists a Stop intent. Do not serve again.
    fn shutdown(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    /// Irrecoverable owner loss retires this boot, unlike recoverable publication errors.
    fn restart_required(&self) -> bool {
        false
    }
    fn supports(&self, operation: &Operation) -> bool;
    /// Resource admission before Ledger or SettingsStore side effects.
    fn admission(&self, operation: &Operation) -> Result<(), ErrorCode>;
    /// A failed publication makes Status/Resync unavailable, not stale success.
    fn state_error(&self) -> Option<ProtocolError>;
    /// Called once, at Ledger admission (not priority dispatch order).
    fn admitted(&mut self, key: RequestKey, operation: Operation);
    fn start(&mut self, dispatch: Dispatch);
    /// Serialize apply/cancel with the ledger; return every live completion.
    fn tick(
        &mut self,
        ledger: &mut Ledger<Clock>,
        hub: &mut StateHub,
    ) -> Result<Vec<ValidatedMessage>, ErrorCode>;
}
pub struct Unavailable;
impl Execution for Unavailable {
    fn supports(&self, _: &Operation) -> bool {
        false
    }
    fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
        Err(ErrorCode::UnsupportedOperation)
    }
    fn state_error(&self) -> Option<ProtocolError> {
        None
    }
    fn admitted(&mut self, _: RequestKey, _: Operation) {}
    fn start(&mut self, _: Dispatch) {
        unreachable!("unavailable operations are rejected before acceptance")
    }
    fn tick(
        &mut self,
        _: &mut Ledger<Clock>,
        _: &mut StateHub,
    ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
        Ok(vec![])
    }
}
pub(super) struct Control<E> {
    pub ledger: Ledger<Clock>,
    pub hub: StateHub,
    pub execution: E,
    pub state_error: Option<ProtocolError>,
    clock: Clock,
}
impl<E: Execution> Control<E> {
    pub fn new(boot: BootId, execution: E) -> Self {
        let clock = Clock(Instant::now());
        let state_error = execution.state_error();
        Self {
            ledger: Ledger::new(boot.clone(), clock.clone()),
            hub: StateHub::new(boot, Limits::default()),
            execution,
            state_error,
            clock,
        }
    }
    pub fn handle_connection(
        &mut self,
        connection: u64,
        message: ValidatedMessage,
        subscription: &mut Option<Subscription>,
    ) -> Message {
        let Message::Request { id, operation, .. } = message.message() else {
            return rejection(
                None,
                ErrorCode::InvalidMessage,
                "clients may only send requests",
            );
        };
        let id = id.clone();
        let operation = operation.as_ref().clone();
        if let Some(result) = self.execution.query_connection(connection, &operation) {
            return match result {
                Ok(result) => Message::Reply { id, result },
                Err(code) => rejection(Some(id), code, "preview query failed"),
            };
        }
        if matches!(operation, Operation::Status {} | Operation::Resync {}) {
            if let Some(error) = &self.state_error {
                return Message::Rejected {
                    id: Some(id),
                    error: error.clone(),
                };
            }
        }
        let result = match operation {
            Operation::AcquireClient {} => {
                self.ledger
                    .acquire_client()
                    .map(|lease| QueryResult::Client {
                        lease,
                        server_time: self.clock.now(),
                    })
            }
            Operation::Status {} => Ok(QueryResult::Status {
                snapshot: (*self.hub.snapshot()).clone(),
            }),
            Operation::Result { ref target } => Ok(QueryResult::Result {
                result: self.ledger.result(target),
                target: target.clone(),
            }),
            Operation::Resync {} => match subscription {
                Some(sub) => self.hub.resync(*sub).map(|snapshot| QueryResult::Resynced {
                    snapshot: (*snapshot).clone(),
                }),
                None => self.hub.subscribe().map(|(snapshot, sub)| {
                    *subscription = Some(sub);
                    QueryResult::Resynced {
                        snapshot: (*snapshot).clone(),
                    }
                }),
            },
            _ if self.execution.supports(&operation) => {
                let Message::Request {
                    scope: Some(scope), ..
                } = message.message()
                else {
                    return rejection(Some(id), ErrorCode::InvalidMessage, "scope required");
                };
                let candidate = RequestKey {
                    scope: scope.clone(),
                    request_id: id.clone(),
                };
                let fresh = matches!(
                    self.ledger.result(&candidate),
                    ResultState::Unknown {
                        reason: UnknownReason::NotFound
                    }
                );
                if fresh {
                    if let Err(code) = self.execution.authorize_connection(connection, &operation) {
                        return rejection(
                            Some(id),
                            code,
                            "operation belongs to another connection or session",
                        );
                    }
                    if let Err(code) = self.execution.admission(&operation) {
                        let detail = (code == ErrorCode::Io)
                            .then(|| self.execution.state_error())
                            .flatten();
                        return reject_operation(
                            id,
                            &operation,
                            code,
                            detail.as_ref().map_or(
                                "operation cannot fit available execution-state capacity, or state is not ready",
                                |error| error.message.as_str(),
                            ),
                        );
                    }
                }
                return match self.ledger.submit(message) {
                    Ok(key) => {
                        if fresh {
                            self.execution.admitted_on_connection(
                                connection,
                                key.clone(),
                                operation,
                            );
                        }
                        Message::Accepted { key }
                    }
                    Err(code) => reject_operation(id, &operation, code, "operation rejected"),
                };
            }
            _ => Err(ErrorCode::UnsupportedOperation),
        };
        match result {
            Ok(result) => Message::Reply { id, result },
            Err(code) => reject_operation(
                id,
                &operation,
                code,
                "renderer and configuration execution are not connected",
            ),
        }
    }
}

fn reject_operation(
    id: RequestId,
    operation: &Operation,
    code: ErrorCode,
    message: &str,
) -> Message {
    if let Operation::Select { target, wallpaper } = operation {
        super::log_wallpaper_failure(
            &wallpaper.source,
            wallpaper.workshop_id.as_ref(),
            format_args!(
                "outputs={:?} request_id={:?}",
                target.outputs(),
                id.as_str()
            ),
            &format!("apply request rejected ({code:?}): {message}"),
        );
    }
    rejection(
        Some(id),
        code,
        super::execution::bounded_failure_reason(message),
    )
}
pub(super) fn rejection(id: Option<RequestId>, code: ErrorCode, message: &str) -> Message {
    Message::Rejected {
        id,
        error: ProtocolError {
            code,
            message: message.into(),
        },
    }
}

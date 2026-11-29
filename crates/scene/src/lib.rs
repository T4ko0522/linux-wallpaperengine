//! GL-free preparation: submit/poll/cancel never wait on native CPU work; budgets exclude native asset heaps.
//! Shutdown joins workers during owner teardown after rendering stops, never during active rendering.
//! Control observes the owner shutdown receipt without blocking on worker joins.
mod budget;
mod cache;
mod disk;
pub mod evaluation;
pub mod image_plan;
pub mod input;
mod native;
mod scheduler;
pub use budget::{Budget, BudgetError, Reservation};
pub use cache::Lease;
pub use scheduler::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    AlreadyReceived,
    InvalidConfig,
    QueueFull,
    Busy,
    Stopped,
    Cancelled,
    StaleGeneration,
    Budget(BudgetError),
    InvalidMetadata,
    Native(String),
    WorkerStart(String),
    WorkerPanic,
}
impl From<BudgetError> for Error {
    fn from(e: BudgetError) -> Self {
        Self::Budget(e)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WorkerStart(reason) => write!(f, "could not start Scene CPU worker: {reason}"),
            _ => write!(f, "{self:?}"),
        }
    }
}
impl std::error::Error for Error {}

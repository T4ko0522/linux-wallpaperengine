use std::{
    fmt,
    sync::{Arc, Mutex, MutexGuard},
};

/// A process-wide accounting contract for tracked CPU allocations.
///
/// Clone one budget into all consumers that share a limit. Reserve before
/// allocating and keep the reservation alive until the allocation is released.
#[derive(Clone, Debug)]
pub struct Budget(Arc<Mutex<Usage>>);

#[derive(Debug)]
struct Usage {
    limit: usize,
    used: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BudgetError {
    InvalidLimit,
    Capacity,
}

impl fmt::Display for BudgetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidLimit => "the active CPU limit must be positive",
            Self::Capacity => "the active CPU budget is exhausted",
        })
    }
}

impl std::error::Error for BudgetError {}

impl Default for Budget {
    fn default() -> Self {
        Self::new(2 << 30).expect("the default CPU limit is positive")
    }
}

impl Budget {
    pub fn new(limit: usize) -> Result<Self, BudgetError> {
        if limit == 0 {
            return Err(BudgetError::InvalidLimit);
        }
        Ok(Self(Arc::new(Mutex::new(Usage { limit, used: 0 }))))
    }

    /// A lower limit leaves existing reservations intact.
    pub fn set_limit(&self, limit: usize) -> Result<(), BudgetError> {
        if limit == 0 {
            return Err(BudgetError::InvalidLimit);
        }
        self.usage().limit = limit;
        Ok(())
    }

    pub fn limit(&self) -> usize {
        self.usage().limit
    }

    pub fn used(&self) -> usize {
        self.usage().used
    }

    pub fn shares_ledger(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn reserve(&self, bytes: usize) -> Result<Reservation, BudgetError> {
        let mut usage = self.usage();
        usage.used = usage
            .used
            .checked_add(bytes)
            .filter(|used| *used <= usage.limit)
            .ok_or(BudgetError::Capacity)?;
        Ok(Reservation {
            budget: self.clone(),
            bytes,
        })
    }

    fn usage(&self) -> MutexGuard<'_, Usage> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// One allocation's share of the active CPU budget. Moving the reservation
/// transfers the accounting obligation along with the allocation.
#[derive(Debug)]
pub struct Reservation {
    budget: Budget,
    bytes: usize,
}

impl Reservation {
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Transfer part of the existing charge to a separately owned allocation.
    pub fn split_off(&mut self, bytes: usize) -> Result<Self, BudgetError> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or(BudgetError::Capacity)?;
        Ok(Self {
            budget: self.budget.clone(),
            bytes,
        })
    }

    /// Resize an allocation's reservation. Shrinking remains possible when
    /// a lower limit has put existing allocations over budget.
    pub fn resize(&mut self, bytes: usize) -> Result<(), BudgetError> {
        let mut usage = self.budget.usage();
        if bytes <= self.bytes {
            usage.used -= self.bytes - bytes;
        } else {
            usage.used = usage
                .used
                .checked_add(bytes - self.bytes)
                .filter(|used| *used <= usage.limit)
                .ok_or(BudgetError::Capacity)?;
        }
        self.bytes = bytes;
        Ok(())
    }

    /// Whether this reservation charges the same ledger as `budget`.
    pub fn belongs_to(&self, budget: &Budget) -> bool {
        self.budget.shares_ledger(budget)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.usage().used -= self.bytes;
    }
}

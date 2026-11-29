use std::{
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    OutOfBounds,
    Overflow,
    LimitExceeded,
    Cancelled,
    Allocation,
    InvalidHeader,
    InvalidName,
    InvalidUtf8,
    NotFound,
    NotRegularFile,
    Io(io::ErrorKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub offset: u64,
    pub kind: ErrorKind,
    detail: Option<String>,
}
impl ParseError {
    pub(crate) fn new(offset: u64, kind: ErrorKind) -> Self {
        Self {
            offset,
            kind,
            detail: None,
        }
    }
    pub fn io(offset: u64, error: io::Error) -> Self {
        Self::with_detail(offset, ErrorKind::Io(error.kind()), error.to_string())
    }
    pub(crate) fn with_detail(offset: u64, kind: ErrorKind, detail: String) -> Self {
        Self {
            offset,
            kind,
            detail: Some(detail),
        }
    }
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "input error at byte {}: {:?}", self.offset, self.kind)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}
impl std::error::Error for ParseError {}

/// Validate without narrowing or wrapping an untrusted offset/length.
pub fn checked_range(offset: u64, length: u64, total: u64) -> Result<Range<u64>, ParseError> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| ParseError::new(offset, ErrorKind::Overflow))?;
    if end > total {
        return Err(ParseError::new(offset, ErrorKind::OutOfBounds));
    }
    Ok(offset..end)
}

/// Cumulative input bytes for a caller-defined operation, including index reads.
/// Failed/partial reads consume their reservation; this is not a live-heap budget.
pub struct ReadBudget<'a> {
    remaining: u64,
    cancel: &'a AtomicBool,
}
impl<'a> ReadBudget<'a> {
    pub fn new(bytes: u64, cancel: &'a AtomicBool) -> Self {
        Self {
            remaining: bytes,
            cancel,
        }
    }
    pub fn remaining(&self) -> u64 {
        self.remaining
    }
    pub(super) fn for_loaded_bytes(&self, bytes: u64) -> ReadBudget<'a> {
        ReadBudget::new(bytes, self.cancel)
    }
    pub fn checkpoint(&self, offset: u64) -> Result<(), ParseError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(ParseError::new(offset, ErrorKind::Cancelled));
        }
        Ok(())
    }
    pub(crate) fn check(&self, bytes: u64, offset: u64) -> Result<(), ParseError> {
        self.checkpoint(offset)?;
        if bytes > self.remaining {
            return Err(ParseError::new(offset, ErrorKind::LimitExceeded));
        }
        Ok(())
    }
    pub(super) fn charge(&mut self, bytes: u64, offset: u64) -> Result<(), ParseError> {
        self.check(bytes, offset)?;
        self.remaining -= bytes;
        Ok(())
    }
}

/// Owns a seekable source and tracks exact offsets. Constructing resets it to 0.
/// Source I/O is synchronous; cancellation is cooperative between bounded reads.
pub struct CheckedReader<'a, 'b, R> {
    source: R,
    offset: u64,
    length: u64,
    base: u64,
    budget: &'a mut ReadBudget<'b>,
}
impl<'a, 'b, R: Read + Seek> CheckedReader<'a, 'b, R> {
    pub fn new(mut source: R, budget: &'a mut ReadBudget<'b>) -> Result<Self, ParseError> {
        budget.checkpoint(0)?;
        let length = source
            .seek(SeekFrom::End(0))
            .map_err(|e| ParseError::io(0, e))?;
        Self::from_range(source, 0..length, budget)
    }
    pub(super) fn from_range(
        mut source: R,
        range: Range<u64>,
        budget: &'a mut ReadBudget<'b>,
    ) -> Result<Self, ParseError> {
        budget.checkpoint(0)?;
        source
            .seek(SeekFrom::Start(range.start))
            .map_err(|e| ParseError::io(0, e))?;
        Ok(Self {
            source,
            offset: 0,
            length: range.end - range.start,
            base: range.start,
            budget,
        })
    }
    pub fn position(&self) -> u64 {
        self.offset
    }
    pub fn length(&self) -> u64 {
        self.length
    }
    pub fn checkpoint(&self) -> Result<(), ParseError> {
        self.budget.checkpoint(self.offset)
    }
    pub fn check_available(&self, length: u64) -> Result<(), ParseError> {
        checked_range(self.offset, length, self.length)?;
        self.budget.check(length, self.offset)
    }
    pub fn seek(&mut self, offset: u64) -> Result<(), ParseError> {
        self.checkpoint()?;
        checked_range(offset, 0, self.length)?;
        self.source
            .seek(SeekFrom::Start(self.base + offset))
            .map_err(|e| ParseError::io(self.offset, e))?;
        self.offset = offset;
        Ok(())
    }
    pub fn read_exact(&mut self, output: &mut [u8]) -> Result<(), ParseError> {
        checked_range(self.offset, output.len() as u64, self.length)?;
        self.budget.charge(output.len() as u64, self.offset)?;
        for chunk in output.chunks_mut(64 * 1024) {
            let mut filled = 0;
            while filled < chunk.len() {
                self.checkpoint()?;
                match self.source.read(&mut chunk[filled..]) {
                    Ok(0) => return Err(ParseError::new(self.offset, ErrorKind::OutOfBounds)),
                    Ok(n) => {
                        filled += n;
                        self.offset += n as u64;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(ParseError::io(self.offset, e)),
                }
            }
        }
        self.checkpoint()
    }
    pub fn u32(&mut self) -> Result<u32, ParseError> {
        let mut bytes = [0; 4];
        self.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }
    pub fn bytes(&mut self, length: u64, limit: u64) -> Result<Vec<u8>, ParseError> {
        if length > limit {
            return Err(ParseError::new(self.offset, ErrorKind::LimitExceeded));
        }
        checked_range(self.offset, length, self.length)?;
        self.budget.check(length, self.offset)?;
        let size = usize::try_from(length)
            .map_err(|_| ParseError::new(self.offset, ErrorKind::Overflow))?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| ParseError::new(self.offset, ErrorKind::Allocation))?;
        bytes.resize(size, 0);
        self.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    /// The byte length prefix and payload both count toward the budget.
    pub fn sized_string(&mut self, max_bytes: u64) -> Result<String, ParseError> {
        let length = u64::from(self.u32()?);
        let start = self.offset;
        String::from_utf8(self.bytes(length, max_bytes)?).map_err(|e| {
            ParseError::new(
                start + e.utf8_error().valid_up_to() as u64,
                ErrorKind::InvalidUtf8,
            )
        })
    }
}

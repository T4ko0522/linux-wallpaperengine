use super::{CheckedReader, ErrorKind, ParseError, ReadBudget, checked_range};
use std::{
    fs::File,
    io::{Read, Seek},
    sync::Arc,
};

/// A canonical, root-relative Linux asset name. Raw non-UTF-8 names are preserved.
/// Empty, dot and parent components are rejected rather than silently normalized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetName(Vec<u8>);
impl AssetName {
    pub fn new(name: impl Into<Vec<u8>>) -> Result<Self, ParseError> {
        let name = name.into();
        if name.contains(&0)
            || name
                .split(|&b| b == b'/')
                .any(|part| part.is_empty() || part == b"." || part == b"..")
        {
            return Err(ParseError::new(0, ErrorKind::InvalidName));
        }
        Ok(Self(name))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for AssetName {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

/// All limits must be selected by the caller. Index bytes count entry structs and
/// name payloads, not allocator metadata. ReadBudget separately bounds total I/O.
#[derive(Debug, Clone, Copy)]
pub struct InputLimits {
    pub max_entries: u32,
    pub max_string_bytes: u32,
    pub max_table_bytes: u64,
    pub max_index_bytes: u64,
    pub max_asset_bytes: u64,
}

#[derive(Debug)]
pub struct PackageEntry {
    name: Vec<u8>,
    offset: u64,
    length: u64,
}
impl PackageEntry {
    /// Opaque on-disk key, including names unsuitable as directory paths.
    pub fn name(&self) -> &[u8] {
        &self.name
    }
    /// Absolute offset in the source package, already validated against its size.
    pub fn offset(&self) -> u64 {
        self.offset
    }
    pub fn length(&self) -> u64 {
        self.length
    }
}

#[derive(Debug)]
pub struct PackageIndex {
    entries: Vec<PackageEntry>,
    data_offset: u64,
}
impl PackageIndex {
    pub fn entries(&self) -> &[PackageEntry] {
        &self.entries
    }
    pub fn data_offset(&self) -> u64 {
        self.data_offset
    }
    pub fn find(&self, name: &[u8]) -> Option<&PackageEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }
    pub(super) fn retained_bytes(&self) -> usize {
        self.entries.capacity() * std::mem::size_of::<PackageEntry>()
            + self
                .entries
                .iter()
                .map(|entry| entry.name.capacity())
                .sum::<usize>()
    }
    /// Parse the table only. Entry payloads are never read or expanded here.
    pub fn parse<R: Read + Seek>(
        source: R,
        limits: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        let mut reader = CheckedReader::new(source, budget)?;
        let header = table_bytes(&mut reader, limits, u64::MAX)?;
        if !header.starts_with(b"PKGV") {
            return Err(ParseError::new(4, ErrorKind::InvalidHeader));
        }
        drop(header);
        let count_offset = reader.position();
        let count = table_u32(&mut reader, limits)?;
        if count > limits.max_entries {
            return Err(ParseError::new(count_offset, ErrorKind::LimitExceeded));
        }
        // Even empty names require three u32 fields. Reject impossible counts
        // before allocating the entry vector, independently of configured limits.
        reader.check_available(u64::from(count) * 12)?;
        table_room(&reader, u64::from(count) * 12, limits)?;
        let mut index_bytes = u64::from(count)
            .checked_mul(std::mem::size_of::<PackageEntry>() as u64)
            .ok_or_else(|| ParseError::new(count_offset, ErrorKind::Overflow))?;
        if index_bytes > limits.max_index_bytes {
            return Err(ParseError::new(count_offset, ErrorKind::LimitExceeded));
        }
        let count = usize::try_from(count)
            .map_err(|_| ParseError::new(count_offset, ErrorKind::Overflow))?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(count)
            .map_err(|_| ParseError::new(count_offset, ErrorKind::Allocation))?;
        for _ in 0..count {
            reader.checkpoint()?;
            // Package names are opaque lookup keys, never host filesystem paths.
            let name = table_bytes(&mut reader, limits, limits.max_index_bytes - index_bytes)?;
            index_bytes += name.len() as u64;
            let offset = u64::from(table_u32(&mut reader, limits)?);
            let length_offset = reader.position();
            let length = u64::from(table_u32(&mut reader, limits)?);
            if length > limits.max_asset_bytes {
                return Err(ParseError::new(length_offset, ErrorKind::LimitExceeded));
            }
            entries.push(PackageEntry {
                name,
                offset,
                length,
            });
        }
        let data_offset = reader.position();
        for entry in &mut entries {
            reader.checkpoint()?;
            entry.offset = data_offset
                .checked_add(entry.offset)
                .ok_or_else(|| ParseError::new(data_offset, ErrorKind::Overflow))?;
            checked_range(entry.offset, entry.length, reader.length())?;
        }
        Ok(Self {
            entries,
            data_offset,
        })
    }
}
fn table_room<R: Read + Seek>(
    reader: &CheckedReader<'_, '_, R>,
    size: u64,
    limits: InputLimits,
) -> Result<(), ParseError> {
    if reader
        .position()
        .checked_add(size)
        .is_none_or(|end| end > limits.max_table_bytes)
    {
        return Err(ParseError::new(reader.position(), ErrorKind::LimitExceeded));
    }
    Ok(())
}
fn table_u32<R: Read + Seek>(
    reader: &mut CheckedReader<'_, '_, R>,
    limits: InputLimits,
) -> Result<u32, ParseError> {
    table_room(reader, 4, limits)?;
    reader.u32()
}
fn table_bytes<R: Read + Seek>(
    reader: &mut CheckedReader<'_, '_, R>,
    limits: InputLimits,
    remaining_index: u64,
) -> Result<Vec<u8>, ParseError> {
    let length = u64::from(table_u32(reader, limits)?);
    table_room(reader, length, limits)?;
    reader.bytes(
        length,
        u64::from(limits.max_string_bytes).min(remaining_index),
    )
}

/// Keeps a validated index paired with its source. No API permits substituting
/// another source after parsing. Caller-owned streams must remain byte-stable.
#[derive(Debug)]
pub struct PackageAssets<R> {
    source: R,
    index: Arc<PackageIndex>,
    limits: InputLimits,
}
impl<R: Read + Seek> PackageAssets<R> {
    pub fn new(
        mut source: R,
        limits: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        let index = PackageIndex::parse(&mut source, limits, budget)?;
        Ok(Self {
            source,
            index: Arc::new(index),
            limits,
        })
    }
    pub fn index(&self) -> &PackageIndex {
        &self.index
    }
    pub fn read(
        &mut self,
        name: &(impl AsRef<[u8]> + ?Sized),
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<u8>, ParseError> {
        self.read_bounded(name, u64::MAX, budget)
    }
    pub(super) fn open_entry<'a, 'b>(
        &'a mut self,
        name: &(impl AsRef<[u8]> + ?Sized),
        budget: &'a mut ReadBudget<'b>,
    ) -> Result<CheckedReader<'a, 'b, &'a mut R>, ParseError> {
        budget.checkpoint(0)?;
        let name = name.as_ref();
        if name.len() as u64 > u64::from(self.limits.max_string_bytes) {
            return Err(ParseError::new(0, ErrorKind::LimitExceeded));
        }
        let entry = self
            .index
            .find(name)
            .ok_or_else(|| ParseError::new(0, ErrorKind::NotFound))?;
        CheckedReader::from_range(
            &mut self.source,
            entry.offset..entry.offset + entry.length,
            budget,
        )
    }

    pub(super) fn read_bounded(
        &mut self,
        name: &(impl AsRef<[u8]> + ?Sized),
        max_bytes: u64,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<u8>, ParseError> {
        let max_bytes = self.limits.max_asset_bytes.min(max_bytes);
        let mut reader = self.open_entry(name, budget)?;
        reader.bytes(reader.length(), max_bytes)
    }
}

impl PackageAssets<File> {
    // The recipient uses positional reads, so this duplicate may share the
    // same open file description without disturbing the parser's cursor.
    pub(super) fn share(&self) -> Result<(File, Arc<PackageIndex>), ParseError> {
        let file = self
            .source
            .try_clone()
            .map_err(|error| ParseError::io(0, error))?;
        Ok((file, self.index.clone()))
    }
}

use crate::{Error, MAX_BODY_BYTES, ValidatedMessage, decode, encode};
use std::io::{ErrorKind, Read, Write};

/// Incremental parser retaining at most one bounded frame. After an error,
/// close the connection; the decoder deliberately cannot recover by guessing.
pub struct Decoder {
    prefix: [u8; 4],
    prefix_len: usize,
    body: Vec<u8>,
    expected: Option<usize>,
    poisoned: bool,
    body_limit: usize,
    frame_limit: usize,
}
impl Default for Decoder {
    fn default() -> Self {
        Self {
            prefix: [0; 4],
            prefix_len: 0,
            body: Vec::new(),
            expected: None,
            poisoned: false,
            body_limit: MAX_BODY_BYTES,
            frame_limit: MAX_BODY_BYTES,
        }
    }
}
impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }
    /// Changes the limit for frames whose first prefix byte has not arrived.
    /// A partially read prefix or body retains its original limit.
    pub fn set_body_limit(&mut self, bytes: usize) -> Result<(), Error> {
        if bytes == 0 || bytes > MAX_BODY_BYTES {
            return Err(Error::Invalid(
                "body limit must be between 1 byte and 1 MiB",
            ));
        }
        self.body_limit = bytes;
        Ok(())
    }
    /// Consumes up to one frame. Process the returned message before feeding
    /// the unconsumed suffix. Empty input is not EOF; call `finish` for EOF.
    pub fn feed(&mut self, input: &[u8]) -> Result<(usize, Option<ValidatedMessage>), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let result = self.feed_inner(input);
        if result.is_err() {
            self.poisoned = true;
            self.body.clear();
        }
        result
    }
    fn feed_inner(&mut self, input: &[u8]) -> Result<(usize, Option<ValidatedMessage>), Error> {
        let mut consumed = 0;
        if self.expected.is_none() {
            if self.prefix_len == 0 && !input.is_empty() {
                self.frame_limit = self.body_limit;
            }
            let count = (4 - self.prefix_len).min(input.len());
            self.prefix[self.prefix_len..self.prefix_len + count].copy_from_slice(&input[..count]);
            self.prefix_len += count;
            consumed += count;
            if self.prefix_len < 4 {
                return Ok((consumed, None));
            }
            let length = u32::from_be_bytes(self.prefix) as usize;
            if length > MAX_BODY_BYTES {
                return Err(Error::Oversized(length));
            }
            if length > self.frame_limit {
                return Err(Error::Invalid("frame exceeds configured body limit"));
            }
            self.expected = Some(length);
        }
        let length = self.expected.expect("length was decoded above");
        let count = (length - self.body.len()).min(input.len() - consumed);
        self.body
            .extend_from_slice(&input[consumed..consumed + count]);
        consumed += count;
        if self.body.len() < length {
            return Ok((consumed, None));
        }
        let message = decode(&self.body)?;
        self.prefix_len = 0;
        self.expected = None;
        self.body.clear();
        Ok((consumed, Some(message)))
    }
    /// Call once on transport EOF, including after feeding all available bytes.
    pub fn finish(self) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if self.prefix_len != 0 {
            return Err(Error::Truncated);
        }
        Ok(())
    }
}

/// Read one frame from a blocking transport. `None` is a clean EOF between
/// frames. Any error ends this connection; for nonblocking I/O use `Decoder`
/// so partial input survives WouldBlock. This never reads into the next frame.
pub fn read_message(reader: &mut impl Read) -> Result<Option<ValidatedMessage>, Error> {
    let mut prefix = [0; 4];
    loop {
        match reader.read(&mut prefix[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::Io(e)),
        }
    }
    read_exact(reader, &mut prefix[1..])?;
    let length = u32::from_be_bytes(prefix) as usize;
    if length > MAX_BODY_BYTES {
        return Err(Error::Oversized(length));
    }
    let mut body = vec![0; length];
    read_exact(reader, &mut body)?;
    decode(&body).map(Some)
}
fn read_exact(reader: &mut impl Read, bytes: &mut [u8]) -> Result<(), Error> {
    reader.read_exact(bytes).map_err(|error| {
        if error.kind() == ErrorKind::UnexpectedEof {
            Error::Truncated
        } else {
            Error::Io(error)
        }
    })
}

/// A single encoded frame with a persistent write offset. Queue and flush
/// policy belongs to the caller. Never interleave two writers on one stream.
pub struct FrameWriter {
    frame: Vec<u8>,
    offset: usize,
}
impl FrameWriter {
    pub fn new(message: &ValidatedMessage) -> Result<Self, Error> {
        Ok(Self {
            frame: encode(message)?,
            offset: 0,
        })
    }
    pub fn is_complete(&self) -> bool {
        self.offset == self.frame.len()
    }
    /// On WouldBlock, retain this writer and resume after writability. Other
    /// I/O errors should close the connection. Recalling after completion is inert.
    pub fn write_to(&mut self, writer: &mut impl Write) -> Result<(), Error> {
        while !self.is_complete() {
            match writer.write(&self.frame[self.offset..]) {
                Ok(0) => return Err(Error::Io(ErrorKind::WriteZero.into())),
                Ok(n) => self.offset += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Ok(())
    }
}

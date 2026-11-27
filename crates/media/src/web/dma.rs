use super::Extent;
use std::{
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
    sync::{Arc, Mutex, MutexGuard},
};

const HEADER_BYTES: usize = 40;
const RECEIVED: u8 = 1;
const DISCARDED: u8 = 2;
const STOP: u8 = 3;
const ARGB8888: u32 = 0x3432_5241;
const ABGR8888: u32 = 0x3432_4241;
const FD_BYTES: usize = size_of::<libc::c_int>();
const CONTROL_WORDS: usize =
    (unsafe { libc::CMSG_SPACE(FD_BYTES as u32) } as usize).div_ceil(size_of::<usize>());

/// Render-side endpoint of a private Web session. The producer retains each
/// image until the renderer completes the copy, discards it, or disconnects.
pub struct DmaReceiver {
    endpoint: Arc<DmaEndpoint>,
}

pub(crate) struct DmaChild {
    socket: OwnedFd,
    parent: Arc<DmaEndpoint>,
}

impl DmaChild {
    pub(crate) fn fd(&self) -> RawFd {
        self.socket.as_raw_fd()
    }

    /// Keep the endpoint open during worker teardown.
    pub(crate) fn into_parent(self) -> Arc<DmaEndpoint> {
        self.parent
    }
}

impl DmaReceiver {
    pub(crate) fn pair() -> io::Result<(Self, DmaChild)> {
        let mut pair = [-1; 2];
        if unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                0,
                pair.as_mut_ptr(),
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let parent = Arc::new(DmaEndpoint {
            socket: unsafe { OwnedFd::from_raw_fd(pair[0]) },
            state: Mutex::new(State::Idle),
        });
        let socket = unsafe { OwnedFd::from_raw_fd(pair[1]) };
        Ok((
            Self {
                endpoint: parent.clone(),
            },
            DmaChild { socket, parent },
        ))
    }

    /// The current playback generation starts at 1. Older frames are returned
    /// unused, including paints which were queued before a resize.
    pub fn receive(&mut self, generation: u64, extent: Extent) -> io::Result<Option<DmaPaint<'_>>> {
        let endpoint = self.endpoint.as_ref();
        let mut state = endpoint.lock();
        match *state {
            State::Idle => {}
            State::Stopped => return Ok(None),
            State::Disconnected => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "DMA receiver disconnected",
                ));
            }
            State::Borrowed | State::Stopping => {
                return Err(io::Error::other("DMA paint still borrowed"));
            }
        }
        let image = match endpoint.next() {
            Ok(Some(image)) => image,
            Ok(None) => return Ok(None),
            Err(error) => {
                endpoint.disconnect(&mut state);
                return Err(error);
            }
        };
        if image.generation < generation {
            drop(image);
            endpoint.reply(&mut state, DISCARDED)?;
            return Ok(None);
        }
        if image.generation != generation || image.extent != extent {
            endpoint.disconnect(&mut state);
            return Err(invalid(
                "DMA paint does not match the requested extent or generation",
            ));
        }
        *state = State::Borrowed;
        Ok(Some(DmaPaint {
            endpoint,
            image: Some(image),
        }))
    }
}

impl AsFd for DmaReceiver {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.endpoint.socket.as_fd()
    }
}

impl Drop for DmaReceiver {
    fn drop(&mut self) {
        let _ = self.endpoint.stop();
    }
}

#[derive(Clone, Copy)]
enum State {
    Idle,
    Borrowed,
    Stopping,
    Stopped,
    Disconnected,
}

pub(crate) struct DmaEndpoint {
    socket: OwnedFd,
    state: Mutex<State>,
}

impl DmaEndpoint {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn stop(&self) -> io::Result<()> {
        let mut state = self.lock();
        match *state {
            State::Idle => {
                *state = State::Stopped;
                self.reply(&mut state, STOP)?;
            }
            State::Borrowed => *state = State::Stopping,
            State::Stopping | State::Stopped | State::Disconnected => {}
        }
        Ok(())
    }

    pub(crate) fn readers_finished(&self) -> bool {
        !matches!(*self.lock(), State::Borrowed | State::Stopping)
    }

    fn finish(&self, code: u8) -> io::Result<()> {
        let mut state = self.lock();
        match *state {
            State::Borrowed => {
                *state = State::Idle;
                self.reply(&mut state, code)
            }
            State::Stopping => {
                *state = State::Stopped;
                self.reply(&mut state, STOP)
            }
            _ => unreachable!("only the borrower can finish a DMA paint"),
        }
    }

    fn next(&self) -> io::Result<Option<Image>> {
        let mut bytes = [0; HEADER_BYTES];
        let mut control = [0usize; CONTROL_WORDS];
        let mut vector = libc::iovec {
            iov_base: bytes.as_mut_ptr().cast(),
            iov_len: bytes.len(),
        };
        // The kernel writes ancillary records into the aligned buffer.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut vector;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = size_of_val(&control);
        let received = unsafe {
            libc::recvmsg(
                self.socket.as_raw_fd(),
                &mut message,
                libc::MSG_CMSG_CLOEXEC,
            )
        };
        if received < 0 {
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(None),
                _ => Err(error),
            };
        }
        let fd = receive_descriptor(&message)?;
        if received as usize != bytes.len()
            || message.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0
        {
            return Err(invalid("truncated DMA paint"));
        }
        Image::decode(bytes, fd).map(Some)
    }

    fn reply(&self, state: &mut State, code: u8) -> io::Result<()> {
        let sent = loop {
            let length = unsafe {
                libc::send(
                    self.socket.as_raw_fd(),
                    (&code as *const u8).cast(),
                    1,
                    libc::MSG_NOSIGNAL,
                )
            };
            if length == 1 {
                return Ok(());
            }
            if length == 0 {
                break io::Error::new(io::ErrorKind::WriteZero, "DMA reply");
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                break error;
            }
        };
        self.disconnect(state);
        Err(sent)
    }

    fn disconnect(&self, state: &mut State) {
        *state = State::Disconnected;
        unsafe { libc::shutdown(self.socket.as_raw_fd(), libc::SHUT_RDWR) };
    }
}

fn receive_descriptor(message: &libc::msghdr) -> io::Result<OwnedFd> {
    let mut fd = None;
    let mut valid = true;
    let header_bytes = unsafe { libc::CMSG_LEN(0) } as usize;
    let mut header = unsafe { libc::CMSG_FIRSTHDR(message) };
    while !header.is_null() {
        // recvmsg provides initialized headers and installed descriptors. Even
        // on truncation, take ownership of every descriptor it did deliver.
        unsafe {
            let length = (*header).cmsg_len;
            if (*header).cmsg_level != libc::SOL_SOCKET
                || (*header).cmsg_type != libc::SCM_RIGHTS
                || length < header_bytes
            {
                valid = false;
            } else {
                let count = (length - header_bytes) / FD_BYTES;
                valid &= count == 1 && fd.is_none();
                let descriptors = libc::CMSG_DATA(header).cast::<RawFd>();
                for index in 0..count {
                    let descriptor = OwnedFd::from_raw_fd(descriptors.add(index).read_unaligned());
                    if fd.is_none() {
                        fd = Some(descriptor);
                    }
                }
            }
            header = libc::CMSG_NXTHDR(message, header);
        }
    }
    fd.filter(|_| valid)
        .ok_or_else(|| invalid("DMA paint requires one descriptor"))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct Image {
    generation: u64,
    modifier: u64,
    extent: Extent,
    fourcc: u32,
    offset: u32,
    stride: u32,
    fd: OwnedFd,
}

impl Image {
    fn decode(bytes: [u8; HEADER_BYTES], fd: OwnedFd) -> io::Result<Self> {
        let dword = |index| u64::from_le_bytes(bytes[index..index + 8].try_into().unwrap());
        let word = |index| u32::from_le_bytes(bytes[index..index + 4].try_into().unwrap());
        let generation = dword(0);
        let modifier = dword(8);
        let extent = Extent::new(word(16), word(20))?;
        let fourcc = word(24);
        let offset = word(28);
        let stride = word(32);
        if generation == 0
            || word(36) != 0
            || !matches!(fourcc, ARGB8888 | ABGR8888)
            || offset > i32::MAX as u32
            || !(extent.width() * 4..=i32::MAX as u32).contains(&stride)
        {
            return Err(invalid("invalid DMA paint metadata"));
        }
        Ok(Self {
            generation,
            modifier,
            extent,
            fourcc,
            offset,
            stride,
            fd,
        })
    }
}

/// A frame borrowed from CEF. An unfinished copy invalidates the connection
/// instead of allowing the producer to recycle the image.
pub struct DmaPaint<'a> {
    endpoint: &'a DmaEndpoint,
    image: Option<Image>,
}

impl DmaPaint<'_> {
    fn image(&self) -> &Image {
        self.image.as_ref().expect("unfinished DMA paint")
    }
    pub fn extent(&self) -> Extent {
        self.image().extent
    }
    pub fn fourcc(&self) -> u32 {
        self.image().fourcc
    }
    pub fn modifier(&self) -> u64 {
        self.image().modifier
    }
    pub fn offset(&self) -> u32 {
        self.image().offset
    }
    pub fn stride(&self) -> u32 {
        self.image().stride
    }
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.image().fd.as_fd()
    }
    /// Return the frame without submitting any reads of the borrowed image.
    pub fn discard(mut self) -> io::Result<()> {
        drop(self.image.take());
        self.endpoint.finish(DISCARDED)
    }
    /// Call only after the GPU has finished reading the borrowed image.
    pub fn release_after_copy(mut self) -> io::Result<()> {
        drop(self.image.take());
        self.endpoint.finish(RECEIVED)
    }
}

impl Drop for DmaPaint<'_> {
    fn drop(&mut self) {
        if let Some(image) = self.image.take() {
            drop(image);
            self.endpoint.disconnect(&mut self.endpoint.lock());
        }
    }
}

#[cfg(test)]
mod tests;

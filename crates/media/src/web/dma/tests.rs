use super::*;
use std::{fs::File, os::fd::AsRawFd};

fn header(generation: u64) -> [u8; 40] {
    let mut bytes = [0; 40];
    bytes[0..8].copy_from_slice(&generation.to_le_bytes());
    bytes[8..16].copy_from_slice(&0x0300_0000_0000_0816u64.to_le_bytes());
    for (index, field) in [8u32, 4, 0x3432_5241, 32, 64, 0].into_iter().enumerate() {
        let start = 16 + 4 * index;
        bytes[start..start + 4].copy_from_slice(&field.to_le_bytes());
    }
    bytes
}

fn send_paint(peer: &DmaChild, bytes: &[u8], num_fds: usize) {
    let file = File::open("/dev/null").unwrap();
    let fds = [file.as_raw_fd(); 3];
    let len = (num_fds * size_of::<libc::c_int>()) as libc::c_uint;
    let mut control = [0usize; 4];
    let mut vector = libc::iovec {
        iov_base: bytes.as_ptr().cast_mut().cast(),
        iov_len: bytes.len(),
    };
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut vector;
    message.msg_iovlen = 1;
    if num_fds > 0 {
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = unsafe { libc::CMSG_SPACE(len) } as usize;
        unsafe {
            let first = libc::CMSG_FIRSTHDR(&message);
            (*first).cmsg_level = libc::SOL_SOCKET;
            (*first).cmsg_type = libc::SCM_RIGHTS;
            (*first).cmsg_len = libc::CMSG_LEN(len) as usize;
            libc::CMSG_DATA(first)
                .cast::<libc::c_int>()
                .copy_from_nonoverlapping(fds.as_ptr(), num_fds);
        }
    }
    let sent = unsafe { libc::sendmsg(peer.fd(), &message, libc::MSG_NOSIGNAL) };
    assert_eq!(sent, bytes.len() as isize);
}

fn reply(peer: &DmaChild) -> Option<u8> {
    let mut byte = 0u8;
    match unsafe {
        libc::recv(
            peer.fd(),
            (&mut byte as *mut u8).cast(),
            1,
            libc::MSG_DONTWAIT,
        )
    } {
        1 => Some(byte),
        0 => Some(0),
        _ => {
            assert_eq!(io::Error::last_os_error().kind(), io::ErrorKind::WouldBlock);
            None
        }
    }
}

#[test]
fn each_frame_holds_its_descriptor_until_render_completes() {
    let (mut receiver, child) = DmaReceiver::pair().unwrap();
    let size = Extent::new(8, 4).unwrap();
    assert!(receiver.receive(1, size).unwrap().is_none());
    send_paint(&child, &header(1), 1);
    let frame = receiver.receive(1, size).unwrap().unwrap();
    assert_eq!(frame.extent(), size);
    assert_eq!(frame.fourcc(), 0x3432_5241);
    assert_eq!(frame.offset(), 32);
    assert_eq!(frame.stride(), 64);
    assert_eq!(frame.modifier(), 0x0300_0000_0000_0816);
    let flags = unsafe { libc::fcntl(frame.fd().as_raw_fd(), libc::F_GETFD) };
    assert_eq!(flags, libc::FD_CLOEXEC);
    assert_eq!(reply(&child), None);
    frame.release_after_copy().unwrap();
    assert_eq!(reply(&child), Some(1));
}

#[test]
fn stale_paints_are_discarded_and_dropping_a_lease_disconnects() {
    let (mut receiver, child) = DmaReceiver::pair().unwrap();
    let size = Extent::new(8, 4).unwrap();
    send_paint(&child, &header(2), 1);
    assert!(receiver.receive(3, size).unwrap().is_none());
    assert_eq!(reply(&child), Some(2));
    send_paint(&child, &header(3), 1);
    drop(receiver.receive(3, size).unwrap().unwrap());
    assert_eq!(reply(&child), Some(0));
}

#[test]
fn ordinary_close_requests_end_of_paint_even_if_worker_has_not_sent() {
    let (receiver, child) = DmaReceiver::pair().unwrap();
    drop(receiver);
    assert_eq!(reply(&child), Some(3));
    assert_eq!(reply(&child), None);
}

#[test]
fn stop_waits_for_a_held_paint_and_sends_stop_after_copy() {
    let (mut receiver, child) = DmaReceiver::pair().unwrap();
    let owner = child.parent.clone();
    let size = Extent::new(8, 4).unwrap();
    send_paint(&child, &header(1), 1);
    let paint = receiver.receive(1, size).unwrap().unwrap();
    owner.stop().unwrap();
    assert!(!owner.readers_finished());
    assert_eq!(reply(&child), None);
    paint.release_after_copy().unwrap();
    assert_eq!(reply(&child), Some(3));
    assert!(owner.readers_finished());
    drop(receiver);
    assert_eq!(reply(&child), None);
}

#[test]
fn malformed_or_unexpected_current_paint_cannot_be_exposed() {
    let size = Extent::new(8, 4).unwrap();
    let mut unsupported_format = header(1);
    unsupported_format[24..28].fill(0);
    let mut invalid_stride = header(1);
    invalid_stride[32..36].copy_from_slice(&31u32.to_le_bytes());
    let mut reserved = header(1);
    reserved[39] = 1;
    let mut other_extent = header(1);
    other_extent[20..24].copy_from_slice(&2u32.to_le_bytes());
    let mut packet_overflow = header(1).to_vec();
    packet_overflow.push(0);
    for (packet, descriptors) in [
        (&header(1)[..39], 1),
        (&header(1)[..], 0),
        (&header(1)[..], 2),
        (&header(1)[..], 3),
        (&packet_overflow[..], 1),
        (&header(2)[..], 1),
        (&unsupported_format[..], 1),
        (&invalid_stride[..], 1),
        (&reserved[..], 1),
        (&other_extent[..], 1),
    ] {
        let (mut receiver, child) = DmaReceiver::pair().unwrap();
        send_paint(&child, packet, descriptors);
        assert!(receiver.receive(1, size).is_err(), "{packet:?}");
        assert_eq!(reply(&child), Some(0));
    }
}

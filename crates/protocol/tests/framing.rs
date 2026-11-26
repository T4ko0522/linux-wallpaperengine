use std::io::{Cursor, Read, Write};
use wallpaperengine_protocol::*;
const STATUS: &[u8] = br#"{"version":1,"message":{"type":"request","id":"q1","scope":null,"operation":{"op":"status"}}}"#;

#[test]
fn every_split_and_consecutive_frames_preserve_message_boundaries() {
    let message = decode(STATUS).unwrap();
    let frame = encode(&message).unwrap();
    for split in 0..frame.len() {
        let mut decoder = Decoder::new();
        let (used, value) = decoder.feed(&frame[..split]).unwrap();
        assert_eq!(used, split);
        assert!(value.is_none());
        let (used, value) = decoder.feed(&frame[split..]).unwrap();
        assert_eq!(used, frame.len() - split);
        assert_eq!(value, Some(message.clone()));
        decoder.finish().unwrap();
    }
    let joined = [frame.clone(), frame.clone()].concat();
    let mut decoder = Decoder::new();
    let (used, first) = decoder.feed(&joined).unwrap();
    assert_eq!(used, frame.len());
    assert_eq!(first, Some(message.clone()));
    assert_eq!(decoder.feed(&joined[used..]).unwrap().1, Some(message));
    decoder.finish().unwrap();
}

#[test]
fn changing_body_limit_preserves_started_frames_and_limits_the_next_frame() {
    let message = decode(STATUS).unwrap();
    let frame = encode(&message).unwrap();
    for split in 1..frame.len() {
        let mut decoder = Decoder::new();
        decoder.feed(&frame[..split]).unwrap();
        decoder.set_body_limit(STATUS.len() - 1).unwrap();
        assert_eq!(
            decoder.feed(&frame[split..]).unwrap().1,
            Some(message.clone())
        );
        assert!(decoder.feed(&frame[..4]).is_err());
        assert!(matches!(decoder.feed(&[]), Err(Error::Poisoned)));
    }
    let mut decoder = Decoder::new();
    decoder.set_body_limit(STATUS.len()).unwrap();
    assert_eq!(decoder.feed(&frame).unwrap().1, Some(message.clone()));
    decoder.set_body_limit(MAX_BODY_BYTES).unwrap();
    assert_eq!(decoder.feed(&frame).unwrap().1, Some(message));
    assert!(decoder.set_body_limit(0).is_err());
    assert!(decoder.set_body_limit(MAX_BODY_BYTES + 1).is_err());
}

#[test]
fn eof_distinguishes_clean_close_from_short_prefix_or_body() {
    let frame = encode(&decode(STATUS).unwrap()).unwrap();
    assert!(read_message(&mut Cursor::new([])).unwrap().is_none());
    for end in 1..frame.len() {
        assert!(matches!(
            read_message(&mut Cursor::new(&frame[..end])),
            Err(Error::Truncated)
        ));
        let mut decoder = Decoder::new();
        decoder.feed(&frame[..end]).unwrap();
        assert!(matches!(decoder.finish(), Err(Error::Truncated)));
    }
}

#[test]
fn exact_body_limit_is_allowed_but_oversize_prefix_is_rejected_immediately() {
    for size in [MAX_BODY_BYTES - 1, MAX_BODY_BYTES] {
        let mut body = STATUS.to_vec();
        body.resize(size, b' ');
        assert!(decode(&body).is_ok());
        let frame = [(size as u32).to_be_bytes().as_slice(), &body].concat();
        assert!(read_message(&mut Cursor::new(frame)).unwrap().is_some());
    }
    assert!(matches!(
        decode(&vec![b' '; MAX_BODY_BYTES + 1]),
        Err(Error::Oversized(_))
    ));
    let mut decoder = Decoder::new();
    assert!(matches!(
        decoder.feed(&((MAX_BODY_BYTES + 1) as u32).to_be_bytes()),
        Err(Error::Oversized(_))
    ));
    assert!(matches!(decoder.feed(&[]), Err(Error::Poisoned)));
    assert!(matches!(
        read_message(&mut Cursor::new(u32::MAX.to_be_bytes())),
        Err(Error::Oversized(_))
    ));
}

#[test]
fn malformed_utf8_json_and_empty_body_are_rejected() {
    for body in [&[0xff][..], b"{", b"", b"null", b"[]", b"{} {}"] {
        assert!(decode(body).is_err());
        let frame = [(body.len() as u32).to_be_bytes().as_slice(), body].concat();
        assert!(Decoder::new().feed(&frame).is_err());
    }
}

#[cfg(unix)]
#[test]
fn real_socket_pair_handles_partial_reads_writes_and_replies() {
    use std::os::unix::net::UnixStream;
    struct Chunks<T>(T);
    impl<T: Write> Write for Chunks<T> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.write(&bytes[..bytes.len().min(3)])
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.0.flush()
        }
    }
    impl<T: Read> Read for Chunks<T> {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            let len = bytes.len().min(2);
            self.0.read(&mut bytes[..len])
        }
    }
    let (client, server) = UnixStream::pair().unwrap();
    for socket in [&client, &server] {
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        socket
            .set_write_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
    }
    let thread = std::thread::spawn(move || {
        let mut server = Chunks(server);
        for _ in 0..2 {
            let request = read_message(&mut server).unwrap().unwrap();
            assert_eq!(request, decode(STATUS).unwrap());
            let reply = decode(br#"{"version":1,"message":{"type":"rejected","id":"q1","error":{"code":"unsupported_operation","message":"runtime not implemented"}}}"#).unwrap();
            FrameWriter::new(&reply)
                .unwrap()
                .write_to(&mut server)
                .unwrap();
        }
    });
    let mut client = Chunks(client);
    for _ in 0..2 {
        let mut writer = FrameWriter::new(&decode(STATUS).unwrap()).unwrap();
        writer.write_to(&mut client).unwrap();
        assert!(writer.is_complete());
        assert!(matches!(
            read_message(&mut client).unwrap().unwrap().message(),
            Message::Rejected { .. }
        ));
    }
    thread.join().unwrap();
    assert!(read_message(&mut client).unwrap().is_none());
}

#[test]
fn writer_retains_offset_across_would_block_and_retries_interrupted() {
    struct Partial {
        bytes: Vec<u8>,
        calls: usize,
    }
    impl Write for Partial {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.calls += 1;
            match self.calls {
                1 => Err(std::io::ErrorKind::Interrupted.into()),
                3 => Err(std::io::ErrorKind::WouldBlock.into()),
                _ => {
                    let count = bytes.len().min(3);
                    self.bytes.extend_from_slice(&bytes[..count]);
                    Ok(count)
                }
            }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let message = decode(STATUS).unwrap();
    let mut writer = FrameWriter::new(&message).unwrap();
    let mut sink = Partial {
        bytes: Vec::new(),
        calls: 0,
    };
    assert!(
        matches!(writer.write_to(&mut sink), Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock)
    );
    assert!(!writer.is_complete());
    writer.write_to(&mut sink).unwrap();
    writer.write_to(&mut sink).unwrap();
    assert_eq!(sink.bytes, encode(&message).unwrap());
}

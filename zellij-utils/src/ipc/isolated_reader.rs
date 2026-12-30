//! Experimental receive-side policy for the R6 reader. Not wired to the
//! default IPC receiver. The parent owns framing, routing and the input stream.
use super::{framing, IpcReceiveError, ProtoServerToClientMsg, ServerToClientMsg};
use prost::Message;
use std::io::Read;

const RENDER_FIELD: usize = 20;
// A full 320×100 terminal frame alone needs ~640 KiB of cells. Keep
// the experiment bounded while supporting ordinary high-resolution startup.
// This is still deliberately below the general IPC framing limit.
pub const MAX_RENDER: usize = 4 * 1024 * 1024;
type Receive<T> = Result<T, IpcReceiveError>;

fn rejected<T>() -> Receive<T> {
    Err(IpcReceiveError::Disconnected)
}

// Canonical u32 protobuf varints only; never let an overflowing or ambiguous
// top-level field select a different decoder.
fn varint(bytes: &mut &[u8]) -> Receive<usize> {
    let mut value = 0u32;
    for shift in (0..35).step_by(7) {
        let Some((&byte, rest)) = bytes.split_first() else {
            return rejected();
        };
        *bytes = rest;
        if shift == 28 && byte > 15 {
            return rejected();
        }
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            if shift != 0 && byte == 0 {
                return rejected();
            }
            return Ok(value as usize);
        }
    }
    rejected()
}

fn field(mut bytes: &[u8]) -> Receive<(usize, &[u8])> {
    let tag = varint(&mut bytes)?;
    let len = varint(&mut bytes)?;
    if tag & 7 != 2 || len != bytes.len() {
        return rejected();
    }
    Ok((tag >> 3, bytes))
}

// Only the canonical generated oneof envelope is accepted in the candidate.
// Other encodings (including repeated or unknown outer fields) fail closed,
// rather than silently falling back to the full decoder on render traffic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReaderFailure {
    StreamClosed,
    Framing,
    Envelope,
    RenderEnvelope,
    RenderSize,
    Helper,
    ReplyLength,
    RenderDecode,
    ControlDecode,
    UnknownTag,
}

fn route(
    body: &[u8],
    validate: impl FnOnce(&[u8]) -> Receive<u32>,
) -> Result<ServerToClientMsg, ReaderFailure> {
    let (tag, payload) = field(body).map_err(|_| ReaderFailure::Envelope)?;
    match tag {
        RENDER_FIELD => {
            let (inner, frame) = field(payload).map_err(|_| ReaderFailure::RenderEnvelope)?;
            if inner != 1 {
                return Err(ReaderFailure::RenderEnvelope);
            }
            if frame.is_empty() || frame.len() > MAX_RENDER {
                return Err(ReaderFailure::RenderSize);
            }
            if validate(body).map_err(|_| ReaderFailure::Helper)? as usize != frame.len() {
                return Err(ReaderFailure::ReplyLength);
            }
            crate::structured_render::decode(frame).map_err(|_| ReaderFailure::RenderDecode)?;
            Ok(ServerToClientMsg::RenderFrame {
                frame: frame.to_vec(),
            })
        },
        1..=28 => {
            let proto =
                ProtoServerToClientMsg::decode(body).map_err(|_| ReaderFailure::ControlDecode)?;
            let msg: ServerToClientMsg =
                proto.try_into().map_err(|_| ReaderFailure::ControlDecode)?;
            // Defence in depth if the generated message layout changes.
            if matches!(msg, ServerToClientMsg::RenderFrame { .. }) {
                return Err(ReaderFailure::ControlDecode);
            }
            Ok(msg)
        },
        _ => Err(ReaderFailure::UnknownTag),
    }
}

/// Candidate reader with a single in-flight request. Pass the original buffered
/// stream by ownership (including any prefetched bytes), never a clone of its
/// socket. The callback receives only the immutable, bounded protobuf body and
/// must return the helper's checked frame length within its own deadline.
/// On failure the owned reader is dropped, including unread buffered bytes.
/// The caller must close the remaining sender/connection and reap its helper.
/// No API recovers the inner stream after an error.
pub struct IsolatedReader<R> {
    reader: Option<R>,
}

impl<R: Read> IsolatedReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader: Some(reader),
        }
    }

    pub fn receive(
        &mut self,
        validate: impl FnOnce(&[u8]) -> Receive<u32>,
    ) -> Receive<ServerToClientMsg> {
        self.receive_diagnosed(validate)
            .map_err(|_| IpcReceiveError::Disconnected)
    }

    /// The diagnostic reveals only a fixed failure class. Regardless of the
    /// class, the stream is abandoned and no retry or fallback is possible.
    pub fn receive_diagnosed(
        &mut self,
        validate: impl FnOnce(&[u8]) -> Receive<u32>,
    ) -> Result<ServerToClientMsg, ReaderFailure> {
        // Restore ownership only after success, so even an unwinding callback
        // cannot leave a partially consumed stream available to a caller.
        let Some(mut reader) = self.reader.take() else {
            return Err(ReaderFailure::StreamClosed);
        };
        let mut failure = ReaderFailure::Framing;
        match framing::read_framed_with(&mut reader, |body| {
            route(body, validate).map_err(|reason| {
                failure = reason;
                IpcReceiveError::Disconnected
            })
        }) {
            Ok(msg) => {
                self.reader = Some(reader);
                Ok(msg)
            },
            Err(_) => Err(failure),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structured_render::{FrameBuilder, WireCell};
    use std::io::{BufReader, Cursor};

    fn encoded(msg: ServerToClientMsg) -> Vec<u8> {
        let mut bytes = Vec::new();
        framing::write_protobuf_message(&mut bytes, &ProtoServerToClientMsg::from(msg)).unwrap();
        bytes
    }

    fn render() -> ServerToClientMsg {
        let mut frame = FrameBuilder::new(4, 2, 1);
        frame.push_row(
            0,
            0,
            &[WireCell {
                ch: 'a'.into(),
                ..WireCell::BLANK
            }],
        );
        ServerToClientMsg::RenderFrame {
            frame: frame.finish(),
        }
    }

    fn length(body: &[u8]) -> Receive<u32> {
        let (_, payload) = field(body)?;
        let (_, frame) = field(payload)?;
        Ok(frame.len() as u32)
    }

    #[test]
    fn actual_receiver_handoff_preserves_prefetched_bytes() {
        use crate::ipc::{IpcReceiverWithContext, IpcStream};
        use std::{
            io::{self, Write},
            sync::{
                atomic::{AtomicUsize, Ordering},
                Arc,
            },
            time::Duration,
        };

        struct Stream {
            input: Cursor<Vec<u8>>,
            bytes_read: Arc<AtomicUsize>,
        }
        impl Read for Stream {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let read = self.input.read(buf)?;
                self.bytes_read.fetch_add(read, Ordering::Relaxed);
                Ok(read)
            }
        }
        impl Write for Stream {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                panic!("receive half attempted to write to the server")
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl IpcStream for Stream {
            fn try_clone_stream(&self) -> io::Result<Box<dyn IpcStream>> {
                panic!("handoff attempted to clone the transport")
            }
            fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
                Ok(())
            }
        }

        let msgs = [
            ServerToClientMsg::Connected,
            render(),
            ServerToClientMsg::QueryTerminalSize,
        ];
        let wire: Vec<_> = msgs.iter().cloned().flat_map(encoded).collect();
        let size = wire.len();
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let mut reader =
            IpcReceiverWithContext::<ServerToClientMsg>::from_boxed(Box::new(Stream {
                input: Cursor::new(wire),
                bytes_read: bytes_read.clone(),
            }));
        assert_eq!(reader.try_recv_server_msg().unwrap().0, msgs[0]);
        // The small wire fits in the existing BufReader, so every following
        // byte has already been consumed at the transport layer.
        assert_eq!(bytes_read.load(Ordering::Relaxed), size);
        let mut reader = reader.into_isolated_reader();
        assert_eq!(reader.receive(length), Ok(msgs[1].clone()));
        assert_eq!(
            reader.receive(|_| panic!("control reached helper")),
            Ok(msgs[2].clone())
        );
        assert_eq!(bytes_read.load(Ordering::Relaxed), size);
    }

    #[test]
    fn mixed_messages_keep_order_and_control_out_of_helper() {
        let msgs = [
            ServerToClientMsg::Connected,
            render(),
            ServerToClientMsg::QueryTerminalSize,
            render(),
            ServerToClientMsg::RenamedSession {
                name: "fixture".into(),
            },
        ];
        let wire: Vec<_> = msgs.iter().cloned().flat_map(encoded).collect();
        let mut reader = IsolatedReader::new(BufReader::new(Cursor::new(wire)));
        let mut calls = 0;
        for msg in msgs {
            assert_eq!(
                reader.receive(|body| {
                    calls += 1;
                    length(body)
                }),
                Ok(msg)
            );
        }
        assert_eq!(calls, 2);
    }

    #[test]
    fn malformed_outer_fields_never_fall_back_to_control_decoder() {
        let wire = encoded(render());
        let control = encoded(ServerToClientMsg::Connected);
        let mut duplicated = wire[4..].to_vec();
        duplicated.extend_from_slice(&control[4..]);
        let reversed = [control[4..].as_ref(), wire[4..].as_ref()].concat();
        let mut noncanonical = wire[4..].to_vec();
        noncanonical.splice(..2, [0xa2, 0x81, 0]);
        for body in [
            duplicated,
            reversed,
            noncanonical,
            vec![0x82, 0x80, 0x80, 0x80, 0x10, 0], // u32 tag overflow
            vec![0xea, 1, 0],
            vec![0x22, 1, 2, 3],
        ] {
            let mut reader = IsolatedReader::new(Cursor::new(
                [
                    (body.len() as u32).to_le_bytes().as_slice(),
                    &body,
                    &control,
                ]
                .concat(),
            ));
            assert_eq!(
                reader.receive(|_| panic!("helper received invalid outer field")),
                rejected()
            );
            assert_eq!(
                reader.receive(|_| panic!("failed reader reused")),
                rejected()
            );
        }
    }

    #[test]
    fn large_native_startup_frame_uses_the_bounded_helper_path() {
        let mut builder = FrameBuilder::new(320, 100, 1);
        let row = [WireCell {
            ch: u32::from('x'),
            ..WireCell::BLANK
        }; 320];
        for y in 0..100 {
            builder.push_row(y, 0, &row);
        }
        let frame = builder.finish();
        assert!(frame.len() > 256 * 1024 && frame.len() < MAX_RENDER);
        let message = ServerToClientMsg::RenderFrame { frame };
        let mut reader = IsolatedReader::new(Cursor::new(encoded(message.clone())));
        assert_eq!(reader.receive_diagnosed(length), Ok(message));
        assert_eq!(
            reader.receive_diagnosed(length),
            Err(ReaderFailure::Framing)
        );
    }

    #[test]
    fn diagnostic_classes_do_not_recover_a_failed_stream() {
        for (frame, reason) in [
            (vec![0; MAX_RENDER + 1], ReaderFailure::RenderSize),
            (vec![0; 8], ReaderFailure::RenderDecode),
        ] {
            let wire = encoded(ServerToClientMsg::RenderFrame { frame });
            let mut reader = IsolatedReader::new(Cursor::new(wire));
            assert_eq!(reader.receive_diagnosed(length), Err(reason));
            assert_eq!(
                reader.receive_diagnosed(length),
                Err(ReaderFailure::StreamClosed)
            );
        }
        let mut reader = IsolatedReader::new(Cursor::new(encoded(render())));
        assert_eq!(
            reader.receive_diagnosed(|_| Ok(0)),
            Err(ReaderFailure::ReplyLength)
        );
        assert_eq!(
            reader.receive_diagnosed(length),
            Err(ReaderFailure::StreamClosed)
        );
    }

    #[test]
    fn invalid_structured_frame_and_over_limit_render_fail_closed() {
        for frame in [vec![0; 8], vec![0; MAX_RENDER + 1]] {
            let frame_len = frame.len();
            let wire = encoded(ServerToClientMsg::RenderFrame { frame });
            let mut reader = IsolatedReader::new(Cursor::new(wire));
            let mut called = false;
            assert_eq!(
                reader.receive(|body| {
                    called = true;
                    length(body)
                }),
                rejected()
            );
            assert_eq!(called, frame_len <= MAX_RENDER);
        }
    }

    #[test]
    fn failed_reader_drops_buffered_transport() {
        struct Tracked<'a> {
            dropped: &'a std::cell::Cell<bool>,
            input: Cursor<Vec<u8>>,
        }
        impl Read for Tracked<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.input.read(buf)
            }
        }
        impl Drop for Tracked<'_> {
            fn drop(&mut self) {
                self.dropped.set(true);
            }
        }
        let dropped = std::cell::Cell::new(false);
        let wire = [encoded(render()), encoded(ServerToClientMsg::Connected)].concat();
        let mut reader = IsolatedReader::new(BufReader::new(Tracked {
            dropped: &dropped,
            input: Cursor::new(wire),
        }));
        assert!(!dropped.get());
        assert_eq!(reader.receive(|_| Ok(0)), rejected());
        assert!(dropped.get());
        assert_eq!(
            reader.receive(|_| panic!("failed reader reused")),
            rejected()
        );
    }

    #[test]
    fn unwinding_validator_cannot_resume_the_stream() {
        let wire = [encoded(render()), encoded(ServerToClientMsg::Connected)].concat();
        let mut reader = IsolatedReader::new(BufReader::new(Cursor::new(wire)));
        let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = reader.receive(|_| panic!("synthetic validator panic"));
        }));
        assert!(failure.is_err());
        assert_eq!(
            reader.receive(|_| panic!("failed reader reused")),
            rejected()
        );
    }

    #[test]
    fn bad_helper_reply_poisoned_even_with_prefetched_control() {
        let wire = [encoded(render()), encoded(ServerToClientMsg::Connected)].concat();
        for reply in [Ok(0), Err(IpcReceiveError::Disconnected)] {
            let mut reader = IsolatedReader::new(BufReader::new(Cursor::new(wire.clone())));
            assert_eq!(reader.receive(|_| reply), rejected());
            assert_eq!(
                reader.receive(|_| panic!("failed reader reused")),
                rejected()
            );
        }
    }
}

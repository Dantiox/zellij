//! Limits for local length-prefixed protobufs. Only encoded receive buffers are
//! counted here. Decoded values, socket buffers and outbound queues are separate.
use super::IpcReceiveError;
use prost::Message;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

const MIB: usize = 1024 * 1024;
const MAX_FRAME: usize = 256 * MIB;
const INITIAL: usize = 256 * 1024;
const PROCESS_LIMIT: usize = 512 * MIB;
const SMALL_RESERVE: usize = 8 * MIB;
static RECEIVING: AtomicUsize = AtomicUsize::new(0);

struct Lease<'a> {
    counter: &'a AtomicUsize,
    held: usize,
}

impl Lease<'_> {
    fn grow(&mut self, additional: usize, limit: usize) -> Result<(), IpcReceiveError> {
        // The counter controls admission only. It never publishes buffer data.
        self.counter
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(additional).filter(|sum| *sum <= limit)
            })
            .map_err(|_| IpcReceiveError::Disconnected)?;
        self.held += additional;
        Ok(())
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(self.held, Ordering::Relaxed);
    }
}

pub(super) fn read_protobuf_message<T: Message + Default>(
    reader: &mut impl Read,
) -> Result<T, IpcReceiveError> {
    read_framed_with(reader, |data| {
        T::decode(data).map_err(|_| IpcReceiveError::Undecodable)
    })
}

// The encoded-byte lease remains held for the entire callback, including
// a synchronous helper round trip. It cannot escape with a borrowed body.
pub(super) fn read_framed_with<T>(
    reader: &mut impl Read,
    consume: impl FnOnce(&[u8]) -> Result<T, IpcReceiveError>,
) -> Result<T, IpcReceiveError> {
    let mut prefix = [0; 4];
    reader
        .read_exact(&mut prefix)
        .map_err(|_| IpcReceiveError::Disconnected)?;
    let len = u32::from_le_bytes(prefix) as usize;
    read_body_with(reader, len, MAX_FRAME, &RECEIVING, consume)
}

#[cfg(test)]
fn read_body<T: Message + Default>(
    reader: &mut impl Read,
    len: usize,
    max: usize,
    counter: &AtomicUsize,
) -> Result<T, IpcReceiveError> {
    read_body_with(reader, len, max, counter, |data| {
        T::decode(data).map_err(|_| IpcReceiveError::Undecodable)
    })
}

fn read_body_with<T>(
    reader: &mut impl Read,
    len: usize,
    max: usize,
    counter: &AtomicUsize,
    consume: impl FnOnce(&[u8]) -> Result<T, IpcReceiveError>,
) -> Result<T, IpcReceiveError> {
    // Refusal must end the connection. Continuing would treat unread body
    // bytes as the next header and lose framing.
    if len > max {
        return Err(IpcReceiveError::Disconnected);
    }
    let limit = if len <= INITIAL {
        PROCESS_LIMIT
    } else {
        PROCESS_LIMIT - SMALL_RESERVE
    };
    let mut lease = Lease { counter, held: 0 };
    let mut data = Vec::new();
    while data.len() < len {
        let start = data.len();
        // Small frames need a single read. Grow larger ones only after the
        // preceding chunk arrived, without reserving the entire declared size.
        let chunk = start.max(INITIAL).min(len - start);
        lease.grow(chunk, limit)?;
        data.try_reserve_exact(chunk)
            .map_err(|_| IpcReceiveError::Disconnected)?;
        data.resize(start + chunk, 0);
        reader
            .read_exact(&mut data[start..])
            .map_err(|_| IpcReceiveError::Disconnected)?;
    }
    consume(data.as_slice())
}

pub(super) fn write_protobuf_message<T: Message>(
    writer: &mut impl Write,
    msg: &T,
) -> io::Result<()> {
    let len = msg.encoded_len();
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC message exceeds 256 MiB",
        ));
    }
    let mut encoded = Vec::new();
    encoded.try_reserve_exact(len).map_err(io::Error::other)?;
    msg.encode(&mut encoded).map_err(io::Error::other)?;
    writer.write_all(&(len as u32).to_le_bytes())?;
    writer.write_all(&encoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{ClientToServerMsg, ProtoClientToServerMsg};

    #[test]
    fn callback_holds_the_receive_lease_and_releases_it_on_failure() {
        let counter = AtomicUsize::new(0);
        let body = [1, 2, 3];
        let result: Result<(), IpcReceiveError> = read_body_with(
            &mut body.as_slice(),
            body.len(),
            MAX_FRAME,
            &counter,
            |data| {
                assert_eq!(counter.load(Ordering::Relaxed), body.len());
                assert_eq!(data, body);
                Err(IpcReceiveError::Disconnected)
            },
        );
        assert_eq!(result, Err(IpcReceiveError::Disconnected));
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn exact_boundary_and_interrupted_reads_release_the_budget() {
        let counter = AtomicUsize::new(0);
        let message = ProtoClientToServerMsg::from(ClientToServerMsg::ClientExited);
        let body = message.encode_to_vec();
        let size = body.len();
        assert!(size > 0);
        let mut input = body.as_slice();
        let read = |r: &mut &[u8], max| read_body::<ProtoClientToServerMsg>(r, size, max, &counter);
        assert_eq!(
            read(&mut input, size - 1),
            Err(IpcReceiveError::Disconnected)
        );
        assert_eq!(input.len(), size);
        assert_eq!(read(&mut input, size), Ok(message));
        assert_eq!(read(&mut input, size), Err(IpcReceiveError::Disconnected));
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn interrupted_bulk_read_keeps_an_independent_reader_responsive() {
        struct PartialBody<'a> {
            counter: &'a AtomicUsize,
            calls: usize,
        }

        impl Read for PartialBody<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.calls += 1;
                match self.calls {
                    1 => {
                        assert_eq!(self.counter.load(Ordering::Relaxed), INITIAL);
                        assert_eq!(buf.len(), INITIAL);
                        buf.fill(0);
                        Ok(buf.len())
                    },
                    2 => Err(io::ErrorKind::Interrupted.into()),
                    _ => {
                        // Pause at the retry without timing or scheduling dependencies.
                        let held = INITIAL + 1;
                        assert_eq!(self.counter.load(Ordering::Relaxed), held);
                        let message = ProtoClientToServerMsg::from(ClientToServerMsg::ClientExited);
                        let body = message.encode_to_vec();
                        let result = read_body::<ProtoClientToServerMsg>(
                            &mut body.as_slice(),
                            body.len(),
                            MAX_FRAME,
                            self.counter,
                        );
                        assert_eq!(result, Ok(message));
                        assert_eq!(self.counter.load(Ordering::Relaxed), held);
                        Ok(0) // EOF with one byte still missing.
                    },
                }
            }
        }

        let counter = AtomicUsize::new(0);
        let mut reader = PartialBody {
            counter: &counter,
            calls: 0,
        };
        assert_eq!(
            read_body::<ProtoClientToServerMsg>(&mut reader, INITIAL + 1, MAX_FRAME, &counter),
            Err(IpcReceiveError::Disconnected)
        );
        assert_eq!(reader.calls, 3);
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn bulk_growth_stops_before_the_reserve_and_releases_the_lease() {
        let size = INITIAL + 1;
        let used = PROCESS_LIMIT - SMALL_RESERVE - INITIAL;
        let counter = AtomicUsize::new(used);
        let bytes = vec![0; size];
        let mut input = bytes.as_slice();
        assert_eq!(
            read_body::<ProtoClientToServerMsg>(&mut input, size, MAX_FRAME, &counter),
            Err(IpcReceiveError::Disconnected)
        );
        assert_eq!(input.len(), 1);
        assert_eq!(counter.load(Ordering::Relaxed), used);

        // Exactly enough space now. The invalid protobuf reaches the decoder.
        counter.store(used - 1, Ordering::Relaxed);
        let mut input = bytes.as_slice();
        assert_eq!(
            read_body::<ProtoClientToServerMsg>(&mut input, size, MAX_FRAME, &counter),
            Err(IpcReceiveError::Undecodable)
        );
        assert!(input.is_empty());
        assert_eq!(counter.load(Ordering::Relaxed), used - 1);
    }

    #[test]
    fn large_reads_leave_room_for_small_messages() {
        let counter = AtomicUsize::new(PROCESS_LIMIT - SMALL_RESERVE);
        let mut input = &[42u8][..];
        assert_eq!(
            read_body::<ProtoClientToServerMsg>(&mut input, INITIAL + 1, MAX_FRAME, &counter),
            Err(IpcReceiveError::Disconnected)
        );
        assert_eq!(input.len(), 1);
        let message = ProtoClientToServerMsg::from(ClientToServerMsg::ClientExited);
        let body = message.encode_to_vec();
        let decoded = read_body::<ProtoClientToServerMsg>(
            &mut body.as_slice(),
            body.len(),
            MAX_FRAME,
            &counter,
        );
        assert_eq!(decoded, Ok(message));
        assert_eq!(
            counter.load(Ordering::Relaxed),
            PROCESS_LIMIT - SMALL_RESERVE
        );
    }
}

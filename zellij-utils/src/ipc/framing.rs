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
    let mut prefix = [0; 4];
    reader
        .read_exact(&mut prefix)
        .map_err(|_| IpcReceiveError::Disconnected)?;
    let len = u32::from_le_bytes(prefix) as usize;
    read_body(reader, len, MAX_FRAME, &RECEIVING)
}

fn read_body<T: Message + Default>(
    reader: &mut impl Read,
    len: usize,
    max: usize,
    counter: &AtomicUsize,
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
    T::decode(data.as_slice()).map_err(|_| IpcReceiveError::Undecodable)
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

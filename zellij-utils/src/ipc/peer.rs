//! Linux local IPC. Check the connected endpoint before sending protocol data
//! or handing an accepted connection to a worker.
use interprocess::local_socket::traits::StreamCommon;
use nix::unistd::Uid;
use std::{
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd},
    path::Path,
    sync::LazyLock,
};

pub fn require_local_user(stream: &interprocess::local_socket::Stream) -> io::Result<()> {
    let interprocess::local_socket::Stream::UdSocket(socket) = stream;
    check_socket(socket)
}

pub(super) fn check_socket(stream: &(impl StreamCommon + AsFd)) -> io::Result<()> {
    check_uid(
        stream.peer_creds().map(|creds| creds.euid()),
        Uid::effective().as_raw(),
    )?;
    // Zellij does not transition SELinux domains. Cache the local label only.
    // A peer label is obtained from the connected socket on every connection.
    static LOCAL: LazyLock<io::Result<Option<Vec<u8>>>> = LazyLock::new(|| {
        if !Path::new("/sys/fs/selinux/enforce").try_exists()? {
            return Ok(None);
        }
        std::fs::read("/proc/thread-self/attr/current").map(Some)
    });
    let local = LOCAL.as_ref().map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Cannot determine Zellij's SELinux context",
        )
    })?;
    if let Some(expected) = local {
        let mut buffer = [0u8; 4096];
        let peer = socket_label(stream.as_fd(), &mut buffer)
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
        check_label(expected, peer)?;
    }
    Ok(())
}

fn socket_label<'a>(fd: BorrowedFd<'_>, buffer: &'a mut [u8; 4096]) -> io::Result<&'a [u8]> {
    let mut len = buffer.len() as libc::socklen_t;
    // SAFETY: fd stays borrowed for the call. The initialized buffer is writable
    // for len bytes, and the length pointer refers to a separate live socklen_t.
    let result = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERSEC,
            buffer.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    buffer
        .get(..len as usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid peer context length"))
}

fn check_label(local: &[u8], peer: &[u8]) -> io::Result<()> {
    // SO_PEERSEC may include one terminating NUL. Keep the entire security
    // context, including the MLS range and categories, in the comparison.
    let local = local.strip_suffix(&[0]).unwrap_or(local);
    let peer = peer.strip_suffix(&[0]).unwrap_or(peer);
    if !local.is_empty() && !local.contains(&0) && local == peer {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Zellij IPC requires matching SELinux contexts",
        ))
    }
}

fn check_uid(peer: io::Result<Option<libc::uid_t>>, expected: libc::uid_t) -> io::Result<()> {
    match peer {
        Ok(Some(uid)) if uid == expected => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Zellij IPC requires a peer with the same effective UID",
        )),
        Err(error) => Err(io::Error::new(io::ErrorKind::PermissionDenied, error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use interprocess::local_socket::traits::Listener as _;

    #[test]
    fn selinux_context_includes_the_entire_range() {
        let local = b"user_u:user_r:user_t:s0:c1,c2";
        assert!(check_label(local, b"user_u:user_r:user_t:s0:c1,c2\0").is_ok());
        assert!(check_label(b"user_u:user_r:user_t:s0:c1,c2\0", local).is_ok());
        for peer in [
            b"user_u:user_r:other_t:s0:c1,c2".as_slice(),
            b"user_u:user_r:user_t:s0:c1",
            b"user_u:user_r:user_t:s0:c1,c2\0\0",
            b"",
        ] {
            assert_eq!(
                check_label(local, peer).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        assert!(check_label(b"", b"").is_err());
        assert!(check_label(b"a\0b", b"a\0b").is_err());
    }

    #[test]
    fn both_local_endpoints_match_the_current_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer.sock");
        let listener = crate::consts::ipc_bind(&path).unwrap();
        let client = crate::consts::ipc_connect(&path).unwrap();
        let accepted = listener.accept().unwrap();
        require_local_user(&accepted).unwrap();
        require_local_user(&client).unwrap();
    }

    #[test]
    fn unknown_and_different_users_are_denied() {
        assert!(check_uid(Ok(Some(1000)), 1000).is_ok());
        for peer in [
            Ok(Some(0)),
            Ok(Some(1001)),
            Ok(None),
            Err(io::ErrorKind::Unsupported.into()),
        ] {
            assert_eq!(
                check_uid(peer, 1000).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
}

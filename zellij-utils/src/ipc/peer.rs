//! Linux local IPC. Check the connected endpoint before sending protocol data
//! or handing an accepted connection to a worker.
use interprocess::local_socket::traits::StreamCommon;
use nix::unistd::Uid;
use std::io;

pub fn require_local_user(stream: &impl StreamCommon) -> io::Result<()> {
    check_uid(
        stream.peer_creds().map(|creds| creds.euid()),
        Uid::effective().as_raw(),
    )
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

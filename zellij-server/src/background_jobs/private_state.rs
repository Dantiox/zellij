//! Linux snapshots are published one file at a time, with the layout last.
//! Never change the process umask shared with new shells.
use nix::errno::Errno;
use nix::fcntl::{openat, renameat, OFlag};
use nix::sys::stat::{mkdirat, Mode};
use nix::unistd::{geteuid, unlinkat, UnlinkatFlags};
use std::collections::BTreeMap;
use std::fs::{File, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use zellij_utils::consts::CLIENT_SERVER_CONTRACT_DIR;
use zellij_utils::session_index::{LAYOUT_AGE_MARKER, SESSION_LAYOUT_FILE_NAME};

fn component(name: &str) -> io::Result<()> {
    zellij_utils::sessions::validate_session_folder_name(name)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn directory(parent: &File, name: &str) -> io::Result<File> {
    component(name)?;
    let flags = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let open = || openat(parent, name, flags, Mode::empty());
    let fd = match open() {
        Err(Errno::ENOENT) => {
            match mkdirat(parent, name, Mode::S_IRWXU) {
                Ok(()) | Err(Errno::EEXIST) => {},
                Err(e) => return Err(e.into()),
            }
            open()?
        },
        result => result?,
    };
    let dir = File::from(fd);
    if dir.metadata()?.uid() != geteuid().as_raw() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(dir)
}

fn restrict(file: &File, mode: u32, allowed: u32) -> io::Result<()> {
    if mode & 0o7777 & !allowed != 0 {
        file.set_permissions(Permissions::from_mode(mode & allowed))?;
    }
    Ok(())
}

fn check_file(file: &File) -> io::Result<u64> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != geteuid().as_raw() || meta.nlink() != 1 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    restrict(file, meta.mode(), 0o600)?;
    Ok(meta.len())
}

// Keep all operations relative to the verified directory. Until rename succeeds,
// a failed or interrupted write cannot truncate the previous snapshot.
fn publish(
    dir: &File,
    name: &str,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let tmp = format!(".pending-{}", uuid::Uuid::new_v4());
    let mut file = File::from(openat(
        dir,
        tmp.as_str(),
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_CLOEXEC,
        Mode::S_IRUSR | Mode::S_IWUSR,
    )?);
    let result: io::Result<()> = (|| {
        write(&mut file)?;
        file.sync_all()?;
        renameat(dir, tmp.as_str(), dir, name)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = unlinkat(dir, tmp.as_str(), UnlinkatFlags::NoRemoveDir);
    }
    result?;
    dir.sync_all()
}

fn preserve_age(dir: &File, previous: &File) -> io::Result<()> {
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK;
    match openat(dir, LAYOUT_AGE_MARKER, flags, Mode::empty()) {
        Ok(fd) => {
            if check_file(&File::from(fd))? != 0 {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            Ok(())
        },
        Err(Errno::ENOENT) => {
            let metadata = previous.metadata()?;
            let created = metadata.created().or_else(|_| metadata.modified())?;
            publish(dir, LAYOUT_AGE_MARKER, |file| file.set_modified(created))
        },
        Err(e) => Err(e.into()),
    }
}

fn write_changed(dir: &File, name: &str, data: &[u8]) -> io::Result<()> {
    component(name)?;
    let flags = OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK | OFlag::O_NOCTTY;
    // Avoid write-open notifications for unchanged snapshots.
    match openat(dir, name, flags | OFlag::O_RDONLY, Mode::empty()) {
        Ok(fd) => {
            let mut file = File::from(fd);
            if check_file(&file)? == data.len() as u64 {
                let mut current = vec![0; data.len()];
                file.read_exact(&mut current)?;
                if current == data {
                    return Ok(());
                }
            }
            if name == SESSION_LAYOUT_FILE_NAME {
                preserve_age(dir, &file)?;
            }
        },
        Err(Errno::ENOENT) => {},
        Err(e) => return Err(e.into()),
    }
    publish(dir, name, |file| file.write_all(data))
}

pub(super) fn save(
    cache: &Path,
    id: &str,
    metadata: &str,
    (layout, contents): &(String, BTreeMap<String, String>),
) -> io::Result<()> {
    component(id)?;
    let open = || {
        File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(cache)
    };
    let root = match open() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(cache)?;
            open()?
        },
        other => other?,
    };
    if root.metadata()?.uid() != geteuid().as_raw() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let contract = directory(&root, &CLIENT_SERVER_CONTRACT_DIR)?;
    let sessions = directory(&contract, "session_info")?;
    let dir = directory(&sessions, id)?;
    restrict(&dir, dir.metadata()?.mode(), 0o700)?;
    write_changed(&dir, "session-metadata.kdl", metadata.as_bytes())?;
    if !layout.is_empty() {
        for (name, value) in contents {
            write_changed(&dir, name, value.as_bytes())?;
        }
        write_changed(&dir, SESSION_LAYOUT_FILE_NAME, layout.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use zellij_utils::input::layout::Layout;

    fn sessions(root: &Path) -> std::path::PathBuf {
        root.join(&*CLIENT_SERVER_CONTRACT_DIR).join("session_info")
    }

    #[test]
    fn private_snapshot_preserves_layout_identity() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cache = temp.path().join("cache");
        let id = "legacy name";
        let dir = sessions(&cache).join(id);
        let path = dir.join("session-layout.kdl");
        let mut snapshot = (
            String::from("layout {\n pane contents_file \"initial_contents_1\"\n}\n"),
            BTreeMap::from([("initial_contents_1".into(), "fixture".into())]),
        );
        save(&cache, id, "metadata", &snapshot)?;
        assert_eq!(dir.metadata()?.mode() & 0o777, 0o700);
        for name in [
            "session-layout.kdl",
            "session-metadata.kdl",
            "initial_contents_1",
        ] {
            assert_eq!(dir.join(name).metadata()?.mode() & 0o777, 0o600);
        }
        let before = path.metadata()?;
        fs::set_permissions(&dir, Permissions::from_mode(0o750))?;
        fs::set_permissions(&path, Permissions::from_mode(0o640))?;
        save(&cache, id, "metadata", &snapshot)?;
        assert_eq!(dir.metadata()?.mode() & 0o777, 0o700);
        assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
        assert_eq!(path.metadata()?.modified()?, before.modified()?);
        snapshot.0 = "layout {\n pane\n}\n".into();
        save(&cache, id, "new", &snapshot)?;
        let original_age = before.created().or_else(|_| before.modified())?;
        assert_ne!(path.metadata()?.ino(), before.ino());
        assert_eq!(
            zellij_utils::session_index::layout_creation_time(&path, &path.metadata()?)?,
            original_age
        );
        assert_eq!(
            dir.join(LAYOUT_AGE_MARKER).metadata()?.mode() & 0o777,
            0o600
        );
        let saved = fs::read_to_string(&path)?;
        assert_eq!(saved, snapshot.0);
        assert!(Layout::from_kdl(&saved, Some(path.display().to_string()), None, None).is_ok());
        assert_eq!(fs::read_to_string(dir.join("session-metadata.kdl"))?, "new");
        Ok(())
    }

    #[test]
    fn failed_write_leaves_previous_snapshot_intact() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = File::open(temp.path())?;
        let path = temp.path().join(SESSION_LAYOUT_FILE_NAME);
        write_changed(&dir, SESSION_LAYOUT_FILE_NAME, b"layout { }")?;
        let before = path.metadata()?;
        let result = publish(&dir, SESSION_LAYOUT_FILE_NAME, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated failure before publication"))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path)?, b"layout { }");
        assert_eq!(path.metadata()?.ino(), before.ino());
        assert_eq!(temp.path().read_dir()?.count(), 1);
        Ok(())
    }

    #[test]
    fn snapshot_rejects_links_and_invalid_names() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cache = temp.path().join("cache");
        let outside = temp.path().join("outside");
        fs::create_dir(&outside)?;
        let marker = outside.join("marker");
        fs::write(&marker, "unchanged")?;
        fs::set_permissions(&marker, Permissions::from_mode(0o640))?;
        let snapshot = ("layout {}".into(), BTreeMap::new());
        for id in ["", ".", "..", "a/b", "/absolute"] {
            assert!(save(&cache, id, "test", &snapshot).is_err());
        }
        save(&cache, "ok", "test", &snapshot)?;
        let root = sessions(&cache);
        symlink(&outside, root.join("linked"))?;
        assert!(save(&cache, "linked", "test", &snapshot).is_err());
        assert!(!outside.join("session-metadata.kdl").exists());
        let invalid = (
            "layout {}".into(),
            BTreeMap::from([("../marker".into(), "test".into())]),
        );
        assert!(save(&cache, "ok", "test", &invalid).is_err());
        assert!(!root.join("marker").exists());
        let layout = root.join("ok/session-layout.kdl");
        fs::remove_file(&layout)?;
        symlink(&marker, &layout)?;
        assert!(save(&cache, "ok", "test", &snapshot).is_err());
        fs::remove_file(&layout)?;
        fs::hard_link(&marker, &layout)?;
        assert!(save(&cache, "ok", "test", &snapshot).is_err());
        assert_eq!(fs::read_to_string(&marker)?, "unchanged");
        assert_eq!(marker.metadata()?.mode() & 0o777, 0o640);
        Ok(())
    }
}

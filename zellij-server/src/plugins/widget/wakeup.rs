//! A power change completes one outstanding widget timer early. The guest
//! reads its own cache and schedules the next wall-clock minute as usual.
use super::restricted;
use notify_debouncer_full::notify::{
    self,
    event::{ModifyKind, RenameMode},
    EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
};
use tokio::sync::{watch, Mutex as AsyncMutex};
use zellij_utils::input::layout::RunPluginLocation;

struct Directory {
    _watcher: RecommendedWatcher,
    changes: watch::Sender<()>,
}

impl Directory {
    fn open(path: &Path) -> notify::Result<Arc<Self>> {
        static WATCHES: LazyLock<Mutex<HashMap<PathBuf, Weak<Directory>>>> =
            LazyLock::new(Mutex::default);
        let mut watches = WATCHES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = watches.get(path).and_then(Weak::upgrade) {
            return Ok(active);
        }
        watches.retain(|_, entry| entry.strong_count() > 0);
        let (changes, _) = watch::channel(());
        let signal = changes.clone();
        let marker = path.join("refresh");
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if let Ok(event) = result {
                    // Linux also reports Both for the same rename. Count only To.
                    if event.kind == EventKind::Modify(ModifyKind::Name(RenameMode::To))
                        && event.paths.first() == Some(&marker)
                    {
                        signal.send_replace(());
                    }
                }
            })?;
        watcher.watch(path, RecursiveMode::NonRecursive)?;
        let directory = Arc::new(Self {
            _watcher: watcher,
            changes,
        });
        watches.insert(path.to_owned(), Arc::downgrade(&directory));
        Ok(directory)
    }
}

pub(in crate::plugins) struct Wakeup {
    _directory: Arc<Directory>,
    // Retain the last seen generation across timer calls. A change during
    // rendering stays pending, and bursts collapse into one cache read.
    receiver: Arc<AsyncMutex<watch::Receiver<()>>>,
}

impl Wakeup {
    pub(in crate::plugins) fn new(location: &RunPluginLocation, path: &Path) -> Option<Self> {
        if !cfg!(target_os = "linux") || !restricted(location) {
            return None;
        }
        let directory = Directory::open(path)
            .map_err(|error| {
                log::warn!("Power indicator will refresh on its timer only: {error}");
            })
            .ok()?;
        Some(Self {
            receiver: Arc::new(AsyncMutex::new(directory.changes.subscribe())),
            _directory: directory,
        })
    }

    pub(in crate::plugins) fn wait(
        &self,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let receiver = self.receiver.clone();
        async move {
            if receiver.lock().await.changed().await.is_err() {
                // Unloaded widget. Let the original timer deadline win.
                std::future::pending::<()>().await;
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    #[tokio::test]
    async fn power_marker_wakes_each_view_once() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let widget = RunPluginLocation::File("/example/zellij/plugins/zjstatus-minute.wasm".into());
        let ordinary = RunPluginLocation::File("/example/zellij/plugins/other.wasm".into());
        assert!(Wakeup::new(&ordinary, root).is_none());
        assert!(Wakeup::new(&widget, &root.join("missing")).is_none());
        let first = Wakeup::new(&widget, root).unwrap();
        let second = Wakeup::new(&widget, root).unwrap();
        assert!(Arc::ptr_eq(&first._directory, &second._directory));
        let weak = Arc::downgrade(&first._directory);
        let write = |name| -> std::io::Result<()> {
            fs::write(root.join(".tmp"), b"")?;
            fs::rename(root.join(".tmp"), root.join(name))
        };
        write("status")?;
        let quiet = Duration::from_millis(100);
        assert!(tokio::time::timeout(quiet, first.wait()).await.is_err());
        write("refresh")?;
        let deadline = Duration::from_secs(3);
        tokio::time::timeout(deadline, first.wait()).await?;
        tokio::time::timeout(deadline, second.wait()).await?;
        assert!(tokio::time::timeout(quiet, second.wait()).await.is_err());
        // Only the second view consumes events while the first is paused.
        // Its acknowledgements ensure the watcher saw each separate rename.
        for _ in 0..3 {
            write("refresh")?;
            tokio::time::timeout(deadline, second.wait()).await?;
        }
        tokio::time::timeout(deadline, first.wait()).await?;
        assert!(tokio::time::timeout(quiet, first.wait()).await.is_err());
        drop(first);
        write("refresh")?;
        tokio::time::timeout(deadline, second.wait()).await?;
        drop(second);
        assert!(weak.upgrade().is_none());
        Ok(())
    }
}

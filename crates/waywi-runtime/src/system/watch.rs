//! Zero-thread Linux `inotify` filesystem watcher subscription builders.

use std::path::PathBuf;

use crate::arena::FrameSharedFn;
use crate::subscription::{IntoSubscriptionKey, Subscription, SubscriptionSpec};

pub use waywi_system::watch::{
    FileWatchEvent, FileWatchKind, InotifyRegistration, InotifyWatcher,
    event_matches_watched_paths, normalize_watch_path,
};

/// Zero-thread Linux `inotify` filesystem watcher subscription builders.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileWatch;

impl FileWatch {
    /// Watches a single file or directory path for changes (including atomic-rename saves).
    pub fn path<M: 'static>(
        key: impl IntoSubscriptionKey,
        path: impl Into<PathBuf>,
        map: impl Fn(FileWatchEvent) -> M + 'static,
    ) -> Subscription<M> {
        Self::paths(key, [path.into()], map)
    }

    /// Watches multiple file or directory paths under a single subscription key.
    pub fn paths<M: 'static, I, P>(
        key: impl IntoSubscriptionKey,
        paths: I,
        map: impl Fn(FileWatchEvent) -> M + 'static,
    ) -> Subscription<M>
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        let mut normalized: Vec<PathBuf> = Vec::new();
        for p in paths {
            let pb = normalize_watch_path(p.into());
            if !normalized.contains(&pb) {
                normalized.push(pb);
            }
        }
        Subscription {
            spec: SubscriptionSpec::FileWatch {
                key: key.into_subscription_key(),
                paths: normalized,
                map: FrameSharedFn::new(map),
            },
        }
    }
}

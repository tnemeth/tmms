use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::ffi::OsString;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};


/// Quiet time after the last change before reporting it, so that a burst of
/// changes (an album being copied, an editor saving) is handled once.
const SETTLE: Duration = Duration::from_millis(500);


/// Watches a playlist source: a directory, recursively, or a file (m3u
/// playlist or single track) through its parent directory, as editors often
/// replace a file rather than write to it.
pub struct SourceWatcher {
    // Watching stops when this is dropped
    _watcher: RecommendedWatcher,
    events: Receiver<()>,
    pending_since: Option<Instant>,
}


impl SourceWatcher {
    pub fn new(source: &Path) -> notify::Result<Self> {
        let (tx, events) = channel();
        let (target, mode, only): (&Path, _, Option<OsString>) = if source.is_dir() {
            (source, RecursiveMode::Recursive, None)
        } else {
            let parent = source.parent().filter(|p| !p.as_os_str().is_empty());

            (parent.unwrap_or(Path::new(".")), RecursiveMode::NonRecursive,
             source.file_name().map(|n| n.to_os_string()))
        };
        let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let Ok(event) = result else { return };

            // Reading files (mpv playing them) is no change
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            if let Some(name) = &only {
                if !event.paths.iter().any(|p| p.file_name() == Some(name)) {
                    return;
                }
            }
            let _ = tx.send(());
        })?;

        watcher.watch(target, mode)?;
        Ok(SourceWatcher { _watcher: watcher, events, pending_since: None })
    }


    /// Whether the source changed and has been quiet for `SETTLE` since.
    pub fn changed(&mut self) -> bool {
        if self.events.try_iter().count() > 0 {
            self.pending_since = Some(Instant::now());
        }
        match self.pending_since {
            Some(since) if since.elapsed() >= SETTLE => {
                self.pending_since = None;
                true
            }
            _ => false,
        }
    }
}

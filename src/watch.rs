//! Watching of a playlist source for changes on disk.
//!
//! [`SourceWatcher`] turns the events of the `notify` crate into a single
//! question the main loop asks at each turn: has the source changed, and
//! has it been quiet since?

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::ffi::OsString;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};


/// Quiet time after the last change before reporting it: 500 ms.
///
/// A burst of changes (an album being copied, an editor saving) is then
/// handled once, after its last event, instead of once per event.
const SETTLE: Duration = Duration::from_millis(500);


/// Watches a playlist source: a directory, recursively, or a file (m3u
/// playlist or single track) through its parent directory, as editors often
/// replace a file rather than write to it.
pub struct SourceWatcher {
    /// The `notify` watcher; watching stops when it is dropped.
    _watcher: RecommendedWatcher,
    /// One `()` per relevant event, sent from the thread of `notify`.
    events: Receiver<()>,
    /// When the last change was seen, while it waits to be reported.
    pending_since: Option<Instant>,
}


impl SourceWatcher {
    /// Start watching `source`.
    ///
    /// Why: a playlist follows its source, so that files added or removed
    /// on disk show up without reloading it.
    ///
    /// When: once, as the collection or a playlist with a source is loaded
    /// (unless `watch_playlist` is off).
    ///
    /// How: a directory is watched recursively. A file is watched through
    /// its parent directory, keeping only the events that name it. Reads
    /// (mpv playing a file) are ignored. Each remaining event sends a `()`
    /// on a channel that [`changed`](Self::changed) drains.
    ///
    /// # Arguments
    ///
    /// * `source` - Directory, m3u playlist or single track to watch.
    ///
    /// # Returns
    ///
    /// The watcher, already watching. It stops when dropped.
    ///
    /// # Errors
    ///
    /// The error of `notify` when the watch cannot be set up, for instance
    /// when `source` or its directory does not exist.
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


    /// Tell whether the source changed and has been quiet for [`SETTLE`]
    /// since.
    ///
    /// Why: rereading the source is slow; it must happen once per burst of
    /// changes, not once per event.
    ///
    /// When: at each turn of the main loop. It never waits.
    ///
    /// How: drains the pending events. Any event restarts the quiet time.
    /// Once [`SETTLE`] has passed without event, the change is reported, and
    /// forgotten.
    ///
    /// # Returns
    ///
    /// `true` once per burst of changes, at least [`SETTLE`] (500 ms) after
    /// its last event; `false` otherwise.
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

//! Application state and main loop.
//!
//! [`App`] holds what tmms shows and plays: the playlist, the windows of
//! the collection and of the radio stations laid over it ([`Shown`]), the
//! playback state reported by mpv, the status line and the spectrum
//! analyzer. [`App::run`] is the main loop: it drains the events of the
//! [`Player`], merges the changes of the watched sources, draws, and
//! dispatches each key.
//!
//! Each list is a [`ListState`]. The free functions at the end are the
//! parts that need no [`App`], kept apart to be tested.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::config::{self, Config};
use crate::curses::*;
use crate::player::{Player, PlayerEvent};
use crate::playlist::{self, SortKey, Track};
use crate::spectrum::{bars_from_bands, Analysis, AnalysisState, SpectrumBars};
use crate::state::{self, RepeatMode};
use crate::tui::{Playing, Tui, View};
use crate::watch::SourceWatcher;


/// What describes a list of tracks: its tracks, the playing one, the cursor,
/// the selection, the order and the filters shown, and its source.
#[derive(Default)]
pub struct ListState {
    /// The tracks, in the order shown. Every index of this struct points
    /// into it, never into the filtered view.
    pub tracks: Vec<Track>,
    /// Index in [`tracks`](Self::tracks) of the playing track; `None` when
    /// nothing plays from this list (always so for the collection and the
    /// stations).
    pub current_index: Option<usize>,
    /// Index in [`tracks`](Self::tracks) of the track under the cursor.
    pub cursor: usize,
    /// Position in the filtered view ([`App::filtered_indices`]) of the
    /// first row shown.
    pub scroll_offset: usize,
    /// Indices in [`tracks`](Self::tracks) of the selected tracks.
    pub selected: HashSet<usize>,
    /// How [`tracks`](Self::tracks) is ordered, named in the bottom border.
    pub sort_order: SortOrder,
    /// The search applies: from Enter at the `/` prompt until Escape, `q`
    /// or another `/`, or until a track is played with Enter from the
    /// results of the playlist.
    pub search_mode: bool,
    /// Text the track names must contain while
    /// [`search_mode`](Self::search_mode) is on, whatever the case; empty:
    /// no search.
    pub search_query: String,
    /// Genre the tracks must have, whatever the case (see
    /// [`genre_exact`](Self::genre_exact)); empty: no genre filter.
    pub genre_filter: String,
    /// The genre filter matches whole genres (picked from the list) rather
    /// than any genre containing it (typed)
    pub genre_exact: bool,
    /// Years the tracks must be from; `None`: no year filter.
    pub year_filter: Option<YearFilter>,
    /// Absolute path the list was loaded from, saved with the session;
    /// `None` for the stations and once the list is emptied.
    pub playlist_path: Option<PathBuf>,
    /// Files read from the playlist source, followed for changes; `None`
    /// when the list has no source (stations, emptied playlist).
    pub source: Option<SourceState>,
}


/// The list shown: the playlist, or a window over it, which leaves what
/// plays alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// The playlist, the only list tracks play through
    Playlist,
    /// The tracks of the collection, sorted, to try and to add to the
    /// playlist
    Collection,
    /// The radio stations, to pick one
    Radio,
}


impl ListState {
    /// Empty the list, cut from its source; the filters stay.
    ///
    /// Why: an emptied playlist starts afresh, to be filled from the
    /// collection, but the filters the user set are still wanted.
    ///
    /// When: by [`App::clear_playlist`], on `C` in the playlist.
    ///
    /// How: replaces `self` with a default [`ListState`], moving the
    /// search query, the genre and year filters over.
    fn clear(&mut self) {
        *self = ListState {
            genre_filter: std::mem::take(&mut self.genre_filter),
            genre_exact: self.genre_exact,
            year_filter: self.year_filter.take(),
            search_query: std::mem::take(&mut self.search_query),
            ..ListState::default()
        };
    }


    /// Point the playing track and the selection at the same tracks as
    /// before, after the list was reordered.
    ///
    /// Why: [`current_index`](Self::current_index) and
    /// [`selected`](Self::selected) are indices, which a new order makes
    /// point at other tracks.
    ///
    /// When: after any reordering or removal: by
    /// [`merge_changes`](Self::merge_changes), [`remove`](Self::remove),
    /// [`sort_again`](Self::sort_again) and [`App::follow_order`] (sort,
    /// shuffle, `s o`).
    ///
    /// How: builds the map from old to new positions, then translates
    /// each index through it. Tracks left out of `order` are removed: a
    /// removed playing track is forgotten, removed selected ones dropped.
    ///
    /// # Arguments
    ///
    /// * `order` - The new order, `order[new] == old`, as indices in
    ///   [`tracks`](Self::tracks) before the change.
    fn follow_order(&mut self, order: &[usize]) {
        let old_len = order.iter().map(|&old| old + 1).max().unwrap_or(0)
            .max(self.current_index.map_or(0, |i| i + 1))
            .max(self.selected.iter().map(|&i| i + 1).max().unwrap_or(0));
        let mut new_pos = vec![None; old_len];

        for (new, &old) in order.iter().enumerate() {
            new_pos[old] = Some(new);
        }
        self.current_index = self.current_index.and_then(|i| new_pos[i]);
        self.selected = self.selected.iter().filter_map(|&i| new_pos[i]).collect();
    }


    /// Take the tracks of modified files read again, and drop those of the
    /// removed files.
    ///
    /// Why: the list follows its source on disk: retagged files show their
    /// new tags, deleted files leave the list.
    ///
    /// When: by [`App::sync_with_source`] and [`App::sync_collection`],
    /// once a watched source has changed and settled. New files are added
    /// apart, by [`append_new`](Self::append_new).
    ///
    /// How: replaces each modified track in place, then keeps the others
    /// than the removed ones. The playing track, the selection and the
    /// cursor follow the others ([`follow_order`](Self::follow_order));
    /// the cursor stays on its track, or at its place if that one goes.
    ///
    /// # Arguments
    ///
    /// * `changes` - What changed in the source, from [`source_changes`].
    ///
    /// # Returns
    ///
    /// Whether the playing track was dropped, for the caller to stop it.
    fn merge_changes(&mut self, changes: &SourceChanges) -> bool {
        for track in self.tracks.iter_mut() {
            if let Some(fresh) = changes.modified.get(&track.path) {
                *track = fresh.clone();
            }
        }
        if !self.tracks.iter().any(|t| changes.removed.contains(&t.path)) {
            return false;
        }
        let cursor_path = self.tracks.get(self.cursor).map(|t| t.path.clone());
        let order: Vec<usize> = (0..self.tracks.len())
            .filter(|&i| !changes.removed.contains(&self.tracks[i].path))
            .collect();
        let was_playing = self.current_index.is_some();

        self.tracks = order.iter().map(|&i| self.tracks[i].clone()).collect();
        self.follow_order(&order);
        self.cursor = cursor_path
            .and_then(|p| self.tracks.iter().position(|t| t.path == p))
            .unwrap_or(self.cursor.min(self.tracks.len().saturating_sub(1)));
        was_playing && self.current_index.is_none()
    }


    /// Drop the tracks at `indices`.
    ///
    /// Why: removing tracks must leave the playing track and the selection
    /// on the same tracks, and the cursor near where it was.
    ///
    /// When: by [`App::remove_from_playlist`], on Del in the playlist.
    ///
    /// How: keeps the other tracks, the playing track and the selection
    /// following them ([`follow_order`](Self::follow_order)). The cursor
    /// keeps its place, on the track that followed the one it was on if
    /// that one goes, moved back by the tracks removed before it.
    ///
    /// # Arguments
    ///
    /// * `indices` - Indices in [`tracks`](Self::tracks) of the tracks to
    ///   drop.
    ///
    /// # Returns
    ///
    /// Whether the playing track was dropped, for the caller to stop it.
    fn remove(&mut self, indices: &HashSet<usize>) -> bool {
        let order: Vec<usize> = (0..self.tracks.len())
            .filter(|i| !indices.contains(i))
            .collect();
        let before_cursor = indices.iter().filter(|&&i| i < self.cursor).count();
        let was_playing = self.current_index.is_some();

        self.tracks = std::mem::take(&mut self.tracks).into_iter()
            .enumerate()
            .filter(|(i, _)| !indices.contains(i))
            .map(|(_, t)| t)
            .collect();
        self.follow_order(&order);
        self.cursor = (self.cursor - before_cursor).min(self.tracks.len().saturating_sub(1));
        was_playing && self.current_index.is_none()
    }


    /// Add the `new` tracks not listed yet at the end.
    ///
    /// Why: tracks joining a list must neither be listed twice nor move
    /// the tracks already there, which the user may be listening through.
    ///
    /// When: by [`App::add_to_playlist`] (`a`, `A`, Enter in the
    /// collection), [`App::sync_with_source`], [`App::sync_collection`]
    /// and [`App::add_new_from_collection`].
    ///
    /// How: keeps the tracks whose paths are neither listed nor met
    /// earlier in `new`, then appends them sorted among themselves as the
    /// list is sorted ([`SortOrder::for_new_tracks`]), with
    /// [`playlist::append_sorted`].
    ///
    /// # Arguments
    ///
    /// * `new` - Tracks to add, some possibly listed already.
    ///
    /// # Returns
    ///
    /// How many tracks were added.
    fn append_new(&mut self, new: &[Track]) -> usize {
        let mut listed: HashSet<&Path> = self.tracks.iter().map(|t| t.path.as_path()).collect();
        let fresh: Vec<Track> = new.iter()
            .filter(|t| listed.insert(t.path.as_path()))
            .cloned()
            .collect();
        let count = fresh.len();

        playlist::append_sorted(&mut self.tracks, fresh, self.sort_order.for_new_tracks());
        count
    }


    /// Sort the list again by its sort key, if it has one.
    ///
    /// Why: the collection stays sorted, also after its new and retagged
    /// files joined it.
    ///
    /// When: by [`App::sync_collection`], after merging the changes of the
    /// collection.
    ///
    /// How: does nothing unless [`sort_order`](Self::sort_order) is
    /// [`SortOrder::By`]. Sorts with [`playlist::sort_by`], the playing
    /// track and the selection following
    /// ([`follow_order`](Self::follow_order)), the cursor staying on its
    /// track.
    fn sort_again(&mut self) {
        let SortOrder::By(key) = self.sort_order else { return };
        let cursor_path = self.tracks.get(self.cursor).map(|t| t.path.clone());
        let order = playlist::sort_by(&mut self.tracks, key);

        self.follow_order(&order);
        if let Some(p) = cursor_path {
            self.cursor = self.tracks.iter().position(|t| t.path == p).unwrap_or(0);
        }
    }
}


/// The application: the lists, what plays, the state of the screen, and
/// the mpv [`Player`] and [`Tui`] it drives.
pub struct App {
    /// The list shown
    pub list: ListState,
    /// Which list [`list`](Self::list) is: the playlist or a window.
    pub shown: Shown,
    /// The playlist, set aside while a window shows another list
    pub parked: ListState,
    /// The tracks of the collection, sorted, set aside while not shown
    pub collection: ListState,
    /// The radio stations, as read when their window was last opened
    pub stations: Vec<Track>,
    /// The playing station, in place of a track of the playlist
    pub radio: Option<Track>,
    /// The track of the collection played to try it, outside the playlist
    pub preview: Option<Track>,
    /// Track of the playlist played last, where the cursor lands at the
    /// next launch, even if a station or a track tried played since
    pub last_track: Option<PathBuf>,
    /// Station played last, where the cursor lands in the stations
    pub last_station: Option<PathBuf>,
    /// The playing station's stream dropped and is being played again
    pub reconnect: Option<Reconnect>,
    /// What the playing station says it plays, and when it was last asked
    pub stream_title: Option<String>,
    /// When the stream title was last asked, every [`TITLE_POLL`] (2 s).
    pub title_polled_at: Instant,
    /// Playback position last given by mpv, in seconds; see
    /// [`playback_time`](Self::playback_time) for the position now.
    pub time_pos: f64,
    /// When `time_pos` was last known, to extrapolate it while playing
    pub time_pos_at: Instant,
    /// Length of the playing track, in seconds; 0 when unknown, and for a
    /// station.
    pub duration: f64,
    /// Playback is paused, as mpv last said.
    pub paused: bool,
    /// The remaining time is shown rather than the elapsed one (`m`).
    pub show_remaining: bool,
    /// Genre column in the playlist (the G key toggles it)
    pub show_genre: bool,
    /// Year column in the playlist
    pub show_year: bool,
    /// Volume as mpv last gave it, in percent (100: unchanged sound);
    /// `None` until known.
    pub volume: Option<f64>,
    /// Repeat mode, cycled by `l` and saved with the session.
    pub repeat: RepeatMode,
    /// Waiting for the key that picks the sort order, after `s`
    pub sort_menu: bool,
    /// A save waits for `y`: the existing file it would replace, and what
    /// to save
    pub overwrite: Option<(PathBuf, CommandAction)>,
    /// The configuration, as read at startup.
    pub config: Config,
    /// Highlighted entry of the genre list shown while typing a genre
    pub genre_pick: usize,
    /// The command line takes the keys: a prompt is being answered.
    pub command_mode: bool,
    /// Prompt shown before the typed text ("Search: ", "Load: "…).
    pub command_prompt: String,
    /// Text typed at the prompt so far.
    pub command_buffer: String,
    /// What Enter does with the typed text.
    pub command_action: CommandAction,
    /// Searches made since tmms started, recalled at the search prompt.
    pub search_history: SearchHistory,
    /// Message of the status line; `None`: nothing to show.
    pub status: Option<StatusMessage>,
    /// The key help is shown over the list (`h` or `?`).
    pub help_open: bool,
    /// First line of the key help shown, from 0.
    pub help_scroll: usize,
    /// Frequency analysis of the playing track, for the spectrum analyzer
    pub analysis: Option<Analysis>,
    /// Analysis of the track that will follow, started ahead
    pub next_analysis: Option<Analysis>,
    /// Spectrum analyzer shown (the v key toggles it)
    pub show_spectrum: bool,
    /// The cursor follows the playing track while it is on it (the J key
    /// toggles it)
    pub auto_jump: bool,
    /// What the analyzer shows, and when it was last moved
    pub spectrum_bars: SpectrumBars,
    /// When [`spectrum_bars`](Self::spectrum_bars) was last moved, to move
    /// them by the time elapsed since.
    pub spectrum_at: Instant,
    /// Whether its bars or peaks are still falling
    pub spectrum_moving: bool,
    /// Track whose missing spectrum was already reported
    pub spectrum_failure: Option<PathBuf>,
    /// When the playback position was last asked to mpv
    pub polled_at: Instant,
    /// The mpv process and its IPC channel.
    pub player: Player,
    /// The screen, drawn with ncurses.
    pub tui: Tui,
}


/// Volume change per + / - key press, in percent
const VOLUME_STEP: f64 = 2.0;


/// Wait before each attempt to play a dropped stream again: 2, 5, then
/// 10 s; three attempts in all.
const RECONNECT_DELAYS: [Duration; 3] =
    [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(10)];


/// Seconds a stream played again must last for its attempts to count from
/// zero again: a stream dropping as soon as it starts is not back
const RECONNECTED_AFTER: f64 = 5.0;


/// How often the playing station is asked what it plays: every 2 s.
const TITLE_POLL: Duration = Duration::from_secs(2);


/// Attempts at playing a dropped stream again.
pub struct Reconnect {
    /// Attempts made, the pending one included
    pub attempts: usize,
    /// When the pending attempt starts; None once started
    pub due: Option<Instant>,
}


/// Give the wait before an attempt at playing a dropped stream again.
///
/// Why: a stream that dropped often comes back after a while; trying
/// again at once, and forever, would hammer the server.
///
/// When: by [`App::stream_ended`], each time the playing station's stream
/// ends or fails.
///
/// How: looks `attempt` up in [`RECONNECT_DELAYS`].
///
/// # Arguments
///
/// * `attempt` - Number of the attempt, from 0.
///
/// # Returns
///
/// The wait before that attempt: 2, 5 or 10 s; `None` after the last one,
/// when it is time to give up.
fn reconnect_delay(attempt: usize) -> Option<Duration> {
    RECONNECT_DELAYS.get(attempt).copied()
}


/// What the playlist was loaded from, to merge its later changes: the
/// modification time of each file it listed, and the watcher.
pub struct SourceState {
    /// Absolute path of the source: a directory, an m3u playlist or a
    /// single track.
    pub path: PathBuf,
    /// Each file the source listed, and its modification time when it
    /// was listed (`None`: unreadable, or a stream).
    pub files: HashMap<PathBuf, Option<SystemTime>>,
    /// Watcher of the source; `None` when not watched (`watch_playlist`
    /// off, or the watch could not be set up).
    pub watcher: Option<SourceWatcher>,
}


/// Give the modification time of a file.
///
/// Why: a file whose modification time changed may have new tags, to be
/// read again.
///
/// When: by [`source_files`], each time a source is listed.
///
/// How: reads the metadata of `path`, any error giving `None`.
///
/// # Arguments
///
/// * `path` - File to look at.
///
/// # Returns
///
/// Its modification time; `None` if it cannot be read (gone, a stream…).
fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}


/// Give the files of a source and their modification times, from its
/// entries.
///
/// Why: what a source lists, and when each file last changed, is what
/// later listings are compared with ([`source_changes`]).
///
/// When: as a source is loaded ([`App::load_playlist_from`],
/// [`App::load_collection`]), and by [`source_changes`] to list it again.
///
/// How: maps the path of each entry to its [`mtime`]; a path listed twice
/// appears once.
///
/// # Arguments
///
/// * `entries` - Entries of the source, from
///   [`playlist::source_entries`].
///
/// # Returns
///
/// Each path, with its modification time if it can be read.
fn source_files(entries: &[playlist::Entry]) -> HashMap<PathBuf, Option<SystemTime>> {
    entries.iter().map(|(p, _)| (p.clone(), mtime(p))).collect()
}


/// What changed in a source since it was last listed.
pub struct SourceChanges {
    /// Its files now, and their modification times
    pub files: HashMap<PathBuf, Option<SystemTime>>,
    /// The files it no longer lists
    pub removed: HashSet<PathBuf>,
    /// The tracks of the modified files, read again
    pub modified: HashMap<PathBuf, Track>,
    /// The tracks of the new files, read
    pub added: Vec<Track>,
}


impl SourceChanges {
    /// Tell whether nothing changed.
    ///
    /// Why: an unchanged source needs neither a merge nor a message.
    ///
    /// When: by [`App::sync_with_source`] and [`App::sync_collection`],
    /// before merging.
    ///
    /// How: checks that no file was removed, modified or added.
    ///
    /// # Returns
    ///
    /// `true` when no file was removed, modified or added.
    fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.modified.is_empty() && self.added.is_empty()
    }


    /// Summarize the changes for the status line.
    ///
    /// Why: after a merge, the user sees at a glance what changed.
    ///
    /// When: by [`App::sync_with_source`] and [`App::sync_collection`],
    /// once the changes are merged.
    ///
    /// How: "+2 −1 ~3": tracks added (`added` of them, some new files being
    /// listed already), removed and modified; a count of 0 is left out.
    ///
    /// # Arguments
    ///
    /// * `added` - Tracks actually added, from [`ListState::append_new`].
    ///
    /// # Returns
    ///
    /// The summary, such as "+2 −1 ~3"; empty when nothing counts.
    fn summary(&self, added: usize) -> String {
        let mut parts = Vec::new();

        if added > 0 { parts.push(format!("+{added}")); }
        if !self.removed.is_empty() { parts.push(format!("\u{2212}{}", self.removed.len())); }
        if !self.modified.is_empty() { parts.push(format!("~{}", self.modified.len())); }
        parts.join(" ")
    }
}


/// List `source` again and compare with what it listed.
///
/// Why: the lists follow their sources; only the files that changed are
/// read, reading every tag again being slow.
///
/// When: by [`App::sync_with_source`] and [`App::sync_collection`], once
/// the watcher reports a settled change.
///
/// How: lists the source again ([`playlist::source_entries`]) and compares
/// with [`SourceState::files`]: files gone, modified (another modification
/// time) and new, the tags of the last two read with
/// [`playlist::load_entries`]. A file listed twice counts once.
///
/// # Arguments
///
/// * `source` - The source, with the files it listed last.
///
/// # Returns
///
/// The changes, maybe none; `None` if the source itself is gone.
fn source_changes(source: &SourceState) -> Option<SourceChanges> {
    if !source.path.exists() {
        return None;
    }
    let entries = playlist::source_entries(&source.path);
    let files = source_files(&entries);
    let removed = source.files.keys().filter(|p| !files.contains_key(*p)).cloned().collect();
    let mut seen = HashSet::new();
    let (mut modified, mut added) = (Vec::new(), Vec::new());

    for entry in entries {
        if !seen.insert(entry.0.clone()) {
            continue;
        }
        match source.files.get(&entry.0) {
            None => added.push(entry),
            Some(old) if *old != files[&entry.0] => modified.push(entry),
            Some(_) => {}
        }
    }
    let modified = playlist::load_entries(modified).into_iter()
        .map(|t| (t.path.clone(), t))
        .collect();

    Some(SourceChanges { files, removed, modified, added: playlist::load_entries(added) })
}


/// Tell whether the source of `list` changed, and has settled since.
///
/// Why: the main loop merges the changes of a source once per burst of
/// changes.
///
/// When: at each turn of [`App::run`], for the playlist and for the
/// collection, whatever the list shown.
///
/// How: asks the watcher of the source, if any
/// ([`SourceWatcher::changed`]).
///
/// # Arguments
///
/// * `list` - The playlist or the collection.
///
/// # Returns
///
/// `true` once per settled burst of changes; `false` otherwise, and for a
/// list without source or watcher.
fn source_changed(list: &mut ListState) -> bool {
    list.source.as_mut()
        .and_then(|s| s.watcher.as_mut())
        .is_some_and(|w| w.changed())
}


/// Give the `tracks` whose paths are not among the `known` ones.
///
/// Why: files stored in the collection while tmms was not running join
/// the playlist at startup.
///
/// When: by [`App::add_new_from_collection`], at startup.
///
/// How: filters `tracks` against the set of `known` paths.
///
/// # Arguments
///
/// * `tracks` - Tracks of the collection.
/// * `known` - Paths of the collection at the end of the last session.
///
/// # Returns
///
/// The unknown tracks, in the order of `tracks`.
fn unknown_tracks(tracks: &[Track], known: &[String]) -> Vec<Track> {
    let known: HashSet<&Path> = known.iter().map(Path::new).collect();

    tracks.iter().filter(|t| !known.contains(t.path.as_path())).cloned().collect()
}


/// A message in the status line. Errors stay until the next key press;
/// other messages fade after `message_timeout` seconds.
pub struct StatusMessage {
    /// The message.
    pub text: String,
    /// An error: shown in the error color, and kept until a key press.
    pub error: bool,
    /// When it was shown, to fade it.
    pub shown_at: Instant,
}


/// Shown in the status line after `s`, until the next key
const SORT_MENU: &str = "Sort: a)rtist t)itle A)lbum g)enre y)ear o)riginal";


/// Name a sort order, in messages and in the bottom border.
///
/// Why: one name per order, the same everywhere it shows.
///
/// When: by [`SortOrder::label`] and
/// [`App::handle_sort_menu_input`] ("Sorted by artist").
///
/// How: matches `key`.
///
/// # Arguments
///
/// * `key` - The sort key.
///
/// # Returns
///
/// Its name in lower case: "artist", "title", "album", "genre", "year".
fn sort_key_name(key: SortKey) -> &'static str {
    match key {
        SortKey::Artist => "artist",
        SortKey::Title => "title",
        SortKey::Album => "album",
        SortKey::Genre => "genre",
        SortKey::Year => "year",
    }
}


/// How the playlist is currently ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    /// As loaded, or no longer sorted after an insertion
    #[default]
    None,
    /// Sorted by this key (`s` then the key)
    By(SortKey),
    /// Shuffled (`r`)
    Shuffled,
}


impl SortOrder {
    /// Name the order, as shown next to the genre filter.
    ///
    /// Why: the bottom border tells how the list is ordered.
    ///
    /// When: by [`App::draw`], at each frame.
    ///
    /// How: the name of the sort key ([`sort_key_name`]), or "shuffled".
    ///
    /// # Returns
    ///
    /// The name; `None` for the loaded order, which shows nothing.
    pub fn label(self) -> Option<&'static str> {
        match self {
            SortOrder::None => None,
            SortOrder::By(key) => Some(sort_key_name(key)),
            SortOrder::Shuffled => Some("shuffled"),
        }
    }


    /// Tell how new tracks are sorted among themselves, at the end of a
    /// playlist in this order.
    ///
    /// Why: new tracks go last without moving the others; some order among
    /// them still helps, the list's own when it has one.
    ///
    /// When: by [`ListState::append_new`], and by
    /// [`App::resume_session`] for the tracks new in the source.
    ///
    /// How: the list's key when it is sorted; artist otherwise.
    ///
    /// # Returns
    ///
    /// The key to sort the new tracks by: its key, else
    /// [`SortKey::Artist`].
    pub fn for_new_tracks(self) -> SortKey {
        match self {
            SortOrder::By(key) => key,
            SortOrder::None | SortOrder::Shuffled => SortKey::Artist,
        }
    }
}


/// Years the playlist is narrowed to, both ends included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YearFilter {
    /// First year, included.
    pub from: u32,
    /// Last year, included; at least [`from`](Self::from).
    pub to: u32,
    /// Shown in the bottom border: "1975", "1970-1979", "1970s"
    pub label: String,
}


impl YearFilter {
    /// Tell whether a track of `year` passes the filter.
    ///
    /// Why: the year filter narrows the list to the tracks of some years.
    ///
    /// When: by [`App::filtered_indices`], for each track.
    ///
    /// How: checks that `year` is between [`from`](Self::from) and
    /// [`to`](Self::to), both included.
    ///
    /// # Arguments
    ///
    /// * `year` - Year of the track; `None` when its tags give none.
    ///
    /// # Returns
    ///
    /// `true` when `year` is in the range; `false` otherwise, and for a
    /// track without a year.
    fn matches(&self, year: Option<u32>) -> bool {
        year.is_some_and(|y| (self.from..=self.to).contains(&y))
    }
}


/// Read a year filter from what was typed.
///
/// Why: the year prompt takes a year, a range or a decade, typed in the
/// forms people use.
///
/// When: by [`App::process_command`], on Enter at the year prompt (`y`).
///
/// How: a year ("1975"), a range ("1970-1979", either way round), or a
/// decade ("197x", "1970s", "70s"). A two-digit decade from "00s" to
/// "20s" is in the 2000s, the others in the 1900s. Spaces around and the
/// case do not matter.
///
/// # Arguments
///
/// * `text` - What was typed.
///
/// # Returns
///
/// The filter, with its label; `None` when `text` is none of these forms.
fn parse_year_filter(text: &str) -> Option<YearFilter> {
    let text = text.trim().to_lowercase();
    let digits = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_digit());
    let decade = |from: u32| Some(YearFilter {
        from,
        to: from + 9,
        label: format!("{from}s"),
    });

    if digits(&text, 4) {
        let year = text.parse().ok()?;

        return Some(YearFilter { from: year, to: year, label: text });
    }
    if let Some((a, b)) = text.split_once('-') {
        let (a, b) = (a.trim(), b.trim());

        if !digits(a, 4) || !digits(b, 4) {
            return None;
        }
        let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
        let (from, to) = (a.min(b), a.max(b));

        return Some(YearFilter { from, to, label: format!("{from}-{to}") });
    }
    if let Some(head) = text.strip_suffix('x') {
        if digits(head, 3) {
            return decade(head.parse::<u32>().ok()? * 10);
        }
        return None;
    }
    if let Some(head) = text.strip_suffix('s') {
        if digits(head, 4) && head.ends_with('0') {
            return decade(head.parse().ok()?);
        }
        if digits(head, 2) && head.ends_with('0') {
            let short: u32 = head.parse().ok()?;
            let century = if short <= 20 { 2000 } else { 1900 };

            return decade(century + short);
        }
    }
    None
}


/// What the command line does with the text typed at its prompt, on
/// Enter ([`App::process_command`]).
#[derive(Debug, Clone, PartialEq)]
pub enum CommandAction {
    /// No prompt is open
    None,
    /// Load the playlist of the path typed (`L`)
    LoadPlaylist,
    /// Save the list shown as an m3u playlist (`S`)
    SavePlaylist,
    /// Save the selected tracks as an m3u playlist (`W`)
    SaveSelection,
    /// Insert the tracks of the path typed at the cursor (`i`)
    InsertFile,
    /// Search the track names (`/`)
    Search,
    /// Filter by genre, typed or picked from the list (`g`)
    GenreFilter,
    /// Filter by year, range or decade (`y`)
    YearFilter,
}


/// Searches remembered at most, the oldest being forgotten first.
const SEARCH_HISTORY_MAX: usize = 100;


/// The searches made since tmms started, browsed with the up and down
/// arrows at the search prompt.
#[derive(Default)]
pub struct SearchHistory {
    /// The texts searched, the latest last, each one once.
    queries: Vec<String>,
    /// Index in [`queries`](Self::queries) of the search recalled; their
    /// number when none is, the prompt holding the listener's own text.
    pos: usize,
    /// Text typed before the first search was recalled.
    draft: String,
}


impl SearchHistory {
    /// Remember a search, as the latest one.
    ///
    /// Why: it can then be made again without typing it.
    ///
    /// When: by [`App::process_command`], on Enter at the search prompt.
    ///
    /// How: a text searched before moves to the end rather than appear
    /// twice. Beyond [`SEARCH_HISTORY_MAX`], the oldest is forgotten.
    ///
    /// # Arguments
    ///
    /// * `query` - The text searched, not empty.
    fn add(&mut self, query: &str) {
        self.queries.retain(|q| q != query);
        self.queries.push(query.to_string());
        if self.queries.len() > SEARCH_HISTORY_MAX {
            self.queries.remove(0);
        }
        self.rewind();
    }


    /// Go back after the latest search.
    ///
    /// Why: each prompt starts browsing from the latest search.
    ///
    /// When: by [`App::run`], as `/` opens the prompt, and by
    /// [`add`](Self::add).
    ///
    /// How: recalls no search, and forgets the text set aside.
    fn rewind(&mut self) {
        self.pos = self.queries.len();
        self.draft.clear();
    }


    /// Recall the search before the one shown.
    ///
    /// Why: to make an earlier search again, or edit it.
    ///
    /// When: by [`App::handle_command_input`], on the up arrow at the
    /// search prompt.
    ///
    /// How: moves one search back. From the listener's own text, sets it
    /// aside first, for [`newer`](Self::newer) to give it back.
    ///
    /// # Arguments
    ///
    /// * `typed` - The text at the prompt.
    ///
    /// # Returns
    ///
    /// The text to put at the prompt; `None` on the oldest search, or when
    /// there is none.
    fn older(&mut self, typed: &str) -> Option<String> {
        if self.pos == 0 {
            return None;
        }
        if self.pos == self.queries.len() {
            self.draft = typed.to_string();
        }
        self.pos -= 1;
        Some(self.queries[self.pos].clone())
    }


    /// Recall the search after the one shown.
    ///
    /// Why: to come back from an earlier search gone past.
    ///
    /// When: by [`App::handle_command_input`], on the down arrow at the
    /// search prompt.
    ///
    /// How: moves one search forward; after the latest comes the text set
    /// aside by [`older`](Self::older).
    ///
    /// # Returns
    ///
    /// The text to put at the prompt; `None` when no search is recalled.
    fn newer(&mut self) -> Option<String> {
        if self.pos == self.queries.len() {
            return None;
        }
        self.pos += 1;
        Some(self.queries.get(self.pos).unwrap_or(&self.draft).clone())
    }
}


impl App {
    /// Create the application, its playlist loaded and mpv ready.
    ///
    /// Why: tmms starts where the user left it, or on what they asked
    /// for, with the sound already loaded.
    ///
    /// When: once, by `main`, before [`run`](Self::run).
    ///
    /// How: starts mpv first, so that it boots while the playlist is
    /// scanned. Restores the repeat mode and the last station, then loads
    /// the path given, or else the last session, or else the collection
    /// ([`startup_playlist`], [`resumes_without_source`]). Loads the
    /// collection, and adds the files stored meanwhile when the playlist
    /// follows it. Then waits for mpv, restores the volume and loads the
    /// playing track paused where it was
    /// ([`resume_paused`](Self::resume_paused)).
    ///
    /// # Arguments
    ///
    /// * `config` - The configuration.
    /// * `initial_path` - Directory, playlist or track given on the command
    ///   line, relative or absolute; `None` when none is given.
    /// * `config_errors` - Problems found in the config file, shown at
    ///   startup.
    ///
    /// # Returns
    ///
    /// The application, ready for [`run`](Self::run).
    pub fn new(config: Config, initial_path: Option<PathBuf>, config_errors: Vec<String>) -> Self {
        let spectrum_shown = config.spectrum;
        let auto_jump = config.auto_jump;
        let mut player = Player::new();

        player.spawn(config.audio_buffer);

        let tui = Tui::new(&config);

        let mut app = App {
            list: ListState::default(),
            shown: Shown::Playlist,
            parked: ListState::default(),
            collection: ListState::default(),
            stations: Vec::new(),
            radio: None,
            preview: None,
            last_track: None,
            last_station: None,
            reconnect: None,
            stream_title: None,
            title_polled_at: Instant::now(),
            time_pos: 0.0,
            time_pos_at: Instant::now(),
            duration: 0.0,
            paused: false,
            show_remaining: false,
            show_genre: config.show_genre,
            show_year: config.show_year,
            volume: None,
            repeat: RepeatMode::Off,
            sort_menu: false,
            overwrite: None,
            config,
            genre_pick: 0,
            command_mode: false,
            command_prompt: String::new(),
            command_buffer: String::new(),
            command_action: CommandAction::None,
            search_history: SearchHistory::default(),
            status: None,
            help_open: false,
            help_scroll: 0,
            analysis: None,
            next_analysis: None,
            show_spectrum: spectrum_shown,
            auto_jump,
            spectrum_bars: SpectrumBars::default(),
            spectrum_at: Instant::now(),
            spectrum_moving: false,
            spectrum_failure: None,
            polled_at: Instant::now(),
            player,
            tui,
        };

        // Load initial path or restore state. The repeat mode and the last
        // station are restored either way.
        let saved = state::load_state();
        app.repeat = saved.repeat;
        app.last_station = saved.radio_station.as_ref().map(PathBuf::from);
        // A path given on the command line, or else the last session, or
        // else the collection of config.toml. The session is resumed in its
        // playlist, also when given on the command line.
        let given = initial_path.as_deref().map(absolute);
        let session = saved.playlist_path.as_deref()
            .map(|p| absolute(Path::new(p)))
            .filter(|p| p.exists());
        let alone = resumes_without_source(initial_path.is_some(), &saved);
        if let Some((path, resume)) = startup_playlist(given, session) {
            app.load_playlist_from(&path);
            if resume {
                app.resume_session(&saved);
            }
        } else if alone {
            app.resume_session(&saved);
        } else if let Some(collection) = app.config.collection.clone() {
            app.load_playlist_from(&collection);
        }
        app.load_collection();
        // Files stored while tmms was not running join the playlist; none
        // the first time, nothing being known yet
        if let Some(known) = &saved.collection_files {
            app.add_new_from_collection(known);
        }

        // mpv has been booting while the playlist was being scanned; only now
        // do we need the IPC channel.
        app.player.wait_ready();
        if let Some(volume) = saved.volume {
            app.player.set_volume(volume);
        }
        app.player.request_volume();

        // A restored track must be loaded in mpv too: paused where the last
        // session left it
        let start = saved.time_position.unwrap_or(0.0).max(0.0);
        app.resume_paused(start);

        if !config_errors.is_empty() {
            app.error(format!("Error: {}", config_errors.join("; ")));
        }

        app
    }


    /// Put the playlist of the last session back in the order it showed.
    ///
    /// Why: the user finds the playlist as they left it: its order, its
    /// playing and selected tracks, the cursor on the one played last.
    ///
    /// When: by [`new`](Self::new), at startup, when the playlist loaded is
    /// the session's, or when the session's playlist had no source.
    ///
    /// How: the tracks of its source, if any, are loaded already; they are
    /// put back in the saved order ([`in_saved_order`]). Older state files
    /// only give the sort, applied again. Then finds its playing and
    /// selected tracks, which go by path
    /// ([`restore_tracks`](Self::restore_tracks)), and centers the cursor
    /// on the playing one, or else on the one played last
    /// ([`startup_cursor`]).
    ///
    /// # Arguments
    ///
    /// * `saved` - The state of the last session.
    fn resume_session(&mut self, saved: &state::State) {
        if let Some(paths) = &saved.tracks {
            let loaded = std::mem::take(&mut self.list.tracks);

            self.list.sort_order = match saved.sort {
                _ if saved.shuffled => SortOrder::Shuffled,
                Some(key) => SortOrder::By(key),
                None => SortOrder::None,
            };
            self.list.tracks = in_saved_order(loaded, paths, self.list.sort_order.for_new_tracks(),
                                              playlist::load_entries);
        } else if let Some(key) = saved.sort {
            playlist::sort_by(&mut self.list.tracks, key);
            self.list.sort_order = SortOrder::By(key);
        }
        self.restore_tracks(saved);
        self.last_track = saved.last_track.as_ref().or(saved.current_track.as_ref())
            .map(PathBuf::from);
        if let Some(idx) = startup_cursor(&self.list.tracks, self.list.current_index,
                                          self.last_track.as_deref()) {
            // On screen, centered like `j` does: no filter is on yet, so the
            // track's position in the list is `idx`
            self.list.cursor = idx;
            self.list.scroll_offset = idx.saturating_sub(self.playlist_height() / 2);
            self.clamp_scroll();
        }
    }


    /// Empty the playlist.
    ///
    /// Why: to start a new playlist from the collection, rather than
    /// remove the tracks one by one.
    ///
    /// When: on `C` in the playlist, from [`run`](Self::run).
    ///
    /// How: stops the playing track, if any, then clears the list
    /// ([`ListState::clear`]). Its link with its source goes too: `s o`
    /// does not fill it again, nor do the new files of that source. The
    /// filters stay.
    fn clear_playlist(&mut self) {
        let count = self.list.tracks.len();
        let plural = if count == 1 { "" } else { "s" };

        if self.list.current_index.is_some() {
            self.stop();
        }
        self.list.clear();
        self.info(format!("Playlist emptied: {count} track{plural}"));
    }


    /// Remove the selected tracks from the playlist, or else the cursor
    /// track.
    ///
    /// Why: to drop unwanted tracks from the playlist without touching the
    /// files.
    ///
    /// When: on Del in the playlist, from [`run`](Self::run).
    ///
    /// How: removes them with [`ListState::remove`], the selection being
    /// consumed. The playing track removed stops. The files stay on disk,
    /// and the new files of the source are still added.
    fn remove_from_playlist(&mut self) {
        let indices = if self.list.selected.is_empty() {
            if self.list.tracks.is_empty() {
                return;
            }
            HashSet::from([self.list.cursor])
        } else {
            std::mem::take(&mut self.list.selected)
        };
        let count = indices.len();
        let plural = if count == 1 { "" } else { "s" };

        if self.list.remove(&indices) {
            self.stop();
        }
        self.clamp_scroll();
        self.info(format!("{count} track{plural} removed from the playlist"));
    }


    /// Add `tracks` at the end of the playlist set aside.
    ///
    /// Why: the collection is where tracks are picked to fill the
    /// playlist.
    ///
    /// When: on `a`, `A` or Enter in the collection, from
    /// [`run`](Self::run) and [`enter`](Self::enter).
    ///
    /// How: appends them sorted among themselves, unless listed already
    /// ([`ListState::append_new`]). The selection is cleared, and the
    /// count added shown.
    ///
    /// # Arguments
    ///
    /// * `tracks` - Tracks of the collection to add.
    fn add_to_playlist(&mut self, tracks: &[Track]) {
        let added = self.parked.append_new(tracks);
        let plural = if added == 1 { "" } else { "s" };

        self.list.selected.clear();
        if added == 0 {
            self.info("Already in the playlist");
        } else {
            self.info(format!("{added} track{plural} added to the playlist"));
        }
    }


    /// Load the playing track in mpv, paused at `start` seconds.
    ///
    /// Why: a track restored from the last session must be in mpv too, or
    /// the status would claim it plays and p would pause an idle mpv.
    ///
    /// When: by [`new`](Self::new), at startup, once mpv is ready.
    ///
    /// How: loads the file paused at `start`, starts its analysis, and
    /// marks it paused. A track no longer in the list is forgotten.
    ///
    /// # Arguments
    ///
    /// * `start` - Position to start from, in seconds.
    fn resume_paused(&mut self, start: f64) {
        let Some(idx) = self.playlist().current_index else { return };
        let Some(path) = self.playlist().tracks.get(idx).map(|t| t.path.clone()) else {
            self.playlist_mut().current_index = None;
            return;
        };

        self.player.load_file_paused_at(&path.to_string_lossy(), start);
        self.analyze(&path);
        self.set_time_pos(start);
        self.paused = true;
    }


    /// Give the playlist, whether shown or set aside for a window.
    ///
    /// Why: what plays comes from the playlist, whatever the list shown.
    ///
    /// When: wherever the playing track matters: playing, moving on,
    /// drawing, saving the session.
    ///
    /// How: [`list`](Self::list) while the playlist is shown,
    /// [`parked`](Self::parked) otherwise.
    ///
    /// # Returns
    ///
    /// The playlist.
    fn playlist(&self) -> &ListState {
        match self.shown {
            Shown::Playlist => &self.list,
            Shown::Radio | Shown::Collection => &self.parked,
        }
    }


    /// Open the window of the stations or of the collection, or close it
    /// when it is already open.
    ///
    /// Why: one key opens and closes each window.
    ///
    /// When: on `R` (stations) or `c` (collection), from
    /// [`run`](Self::run).
    ///
    /// How: shows `window`, or the playlist when `window` is shown
    /// already ([`show`](Self::show)).
    ///
    /// # Arguments
    ///
    /// * `window` - [`Shown::Radio`] or [`Shown::Collection`].
    fn toggle_window(&mut self, window: Shown) {
        self.show(if self.shown == window { Shown::Playlist } else { window });
    }


    /// Show the list of `target` in place of the one shown: a window over
    /// the playlist, or the playlist back.
    ///
    /// Why: the stations and the collection are browsed without losing
    /// the playlist. What plays goes on.
    ///
    /// When: by [`toggle_window`](Self::toggle_window) (`R`, `c`), on
    /// Escape from [`run`](Self::run), and by
    /// [`pick_station`](Self::pick_station) on Enter to close the stations.
    ///
    /// How: swaps the lists: the one shown goes back to its place (the
    /// field [`parked`](Self::parked) or the field `collection`; the
    /// stations are dropped), the target comes to [`list`](Self::list).
    /// - The radio stations are read again from the radios file, the cursor
    ///   on the playing station, or else on the one played last; a missing
    ///   or empty file is an error, and nothing changes.
    /// - The collection keeps its cursor and filters from one visit to the
    ///   next; it is an error when none is set.
    ///
    /// # Arguments
    ///
    /// * `target` - The list to show.
    fn show(&mut self, target: Shown) {
        if target == self.shown {
            return;
        }
        let incoming = match target {
            Shown::Playlist => None,
            Shown::Radio => match self.read_stations() {
                Some(stations) => Some(stations),
                None => return,
            },
            Shown::Collection => {
                if self.config.collection.is_none() {
                    self.error("Error: no collection set");
                    return;
                }
                Some(std::mem::take(&mut self.collection))
            }
        };
        let outgoing = std::mem::take(&mut self.list);

        match self.shown {
            Shown::Playlist => self.parked = outgoing,
            Shown::Collection => self.collection = outgoing,
            Shown::Radio => {}
        }
        self.shown = target;
        self.list = incoming.unwrap_or_else(|| std::mem::take(&mut self.parked));
        // Centered, like `j` does, on arrival in the stations
        if self.shown == Shown::Radio {
            self.list.scroll_offset = self.list.cursor.saturating_sub(self.playlist_height() / 2);
        }
        self.clamp_scroll();
        let count = self.list.tracks.len();
        let plural = if count == 1 { "" } else { "s" };
        match self.shown {
            Shown::Radio => self.info(format!("Radio: {count} station{plural}")),
            Shown::Collection => self.info(format!("Collection: {count} track{plural}")),
            Shown::Playlist => {}
        }
    }


    /// Read the radio stations again from the radios file.
    ///
    /// Why: the file may have been edited since the window was last open;
    /// the stations are also kept for `n` and `b`.
    ///
    /// When: by [`show`](Self::show), as the stations' window opens.
    ///
    /// How: loads the file ([`playlist::load_radios`]), with a hint when
    /// it is missing ([`config::radios_migration_hint`]). Keeps them in
    /// [`stations`](Self::stations), the cursor on the playing station, or
    /// else on the one played last, or else on the first.
    ///
    /// # Returns
    ///
    /// The list of the stations; `None`, with an error shown, when the
    /// file is missing or lists none.
    fn read_stations(&mut self) -> Option<ListState> {
        let path = self.config.radios.clone();
        let stations = match playlist::load_radios(&path) {
            Ok(stations) if !stations.is_empty() => stations,
            Ok(_) => {
                self.error(format!("Error: no station in {}", path.display()));
                return None;
            }
            Err(e) => {
                let reason = config::radios_migration_hint(&path)
                    .map_or_else(|| e.to_string(), |hint| format!("not found; {hint}"));

                self.error(format!("Error: {}: {reason}", path.display()));
                return None;
            }
        };
        let landing = self.radio.as_ref().map(|t| &t.path).or(self.last_station.as_ref());
        let cursor = landing
            .and_then(|p| stations.iter().position(|t| t.path == *p))
            .unwrap_or(0);

        self.stations = stations.clone();
        Some(ListState { tracks: stations, cursor, ..ListState::default() })
    }


    /// Give the position of the playing station among the stations.
    ///
    /// Why: the stations' window marks the playing one, and the status
    /// shows its rank.
    ///
    /// When: by [`shown_playing_index`](Self::shown_playing_index) and
    /// [`draw`](Self::draw).
    ///
    /// How: looks the path of [`radio`](Self::radio) up in
    /// [`stations`](Self::stations).
    ///
    /// # Returns
    ///
    /// Its index in [`stations`](Self::stations); `None` when no station
    /// plays, or when it is no longer listed.
    fn station_index(&self) -> Option<usize> {
        let playing = self.radio.as_ref()?;

        self.stations.iter().position(|t| t.path == playing.path)
    }


    /// Give the position of what plays in the list shown.
    ///
    /// Why: the list shown marks what plays, and `j` jumps to it.
    ///
    /// When: by [`jump_to_playing`](Self::jump_to_playing) and
    /// [`draw`](Self::draw).
    ///
    /// How: the track in the playlist, the station in the stations, the
    /// [track tried](Self::preview) in the collection.
    ///
    /// # Returns
    ///
    /// Its index in the `tracks` of [`list`](Self::list); `None` when it
    /// is not there.
    fn shown_playing_index(&self) -> Option<usize> {
        match self.shown {
            Shown::Playlist => self.list.current_index,
            Shown::Radio => self.station_index(),
            Shown::Collection => index_of(&self.list.tracks, self.preview.as_ref()?),
        }
    }


    /// Play `track` of the collection in place of what plays, outside the
    /// playlist.
    ///
    /// Why: the listener tries a track before adding it to the playlist.
    ///
    /// When: by [`pick_preview`](Self::pick_preview) (Enter, `p` in the
    /// collection).
    ///
    /// How: lifts mpv's pause and loads the file. Forgets the station, the
    /// stream title and the times, and the playing track of the playlist,
    /// which stops. Starts the analysis and keeps the track in
    /// [`preview`](Self::preview). The track is not saved with the session.
    ///
    /// # Arguments
    ///
    /// * `track` - The track to try.
    fn play_preview(&mut self, track: Track) {
        let path = track.path.clone();

        // mpv's pause outlives the file: lift it, or a track picked while
        // paused would load paused
        self.player.set_pause(false);
        self.player.load_file(&path.to_string_lossy());
        self.reconnect = None;
        self.stream_title = None;
        self.radio = None;
        self.playlist_mut().current_index = None;
        self.set_time_pos(0.0);
        self.duration = 0.0;
        self.paused = false;
        self.analyze(&path);
        self.preview = Some(track);
    }


    /// Play the track at the cursor of the collection, or pause or play it
    /// if it is playing.
    ///
    /// Why: Enter and `p` try a track; only `a` and `A` add it.
    ///
    /// When: on Enter or `p` in the collection, from
    /// [`run`](Self::run) and [`enter`](Self::enter).
    ///
    /// How: toggles the pause ([`toggle_pause`](Self::toggle_pause)) when
    /// that track plays already, else plays it
    /// ([`play_preview`](Self::play_preview)). Does nothing on an empty
    /// collection.
    fn pick_preview(&mut self) {
        let Some(track) = self.list.tracks.get(self.list.cursor).cloned() else { return };

        if self.playing_track().is_some_and(|t| t.path == track.path) {
            self.toggle_pause();
        } else {
            self.play_preview(track);
        }
    }


    /// Handle the end of the track tried: nothing plays any more.
    ///
    /// Why: a track tried is not followed by another, whatever the repeat
    /// mode.
    ///
    /// When: by [`run`](Self::run), when mpv reports the end of a file
    /// while a track is [tried](Self::preview).
    ///
    /// How: forgets the track and resets the times.
    fn preview_ended(&mut self) {
        self.preview = None;
        self.set_time_pos(0.0);
        self.duration = 0.0;
    }


    /// Play `station` in place of the track of the playlist, which stops.
    ///
    /// Why: a station and a track never play together; the station
    /// remembers its place, for the next visit and the next session.
    ///
    /// When: by [`pick_station`](Self::pick_station) (Enter, `p`),
    /// [`step_station`](Self::step_station) (`n`, `b`) and
    /// [`reconnect_when_due`](Self::reconnect_when_due).
    ///
    /// How: lifts mpv's pause and loads the stream. Forgets the attempts
    /// at reconnecting, the stream title, the playing track and the
    /// times. Sets [`last_station`](Self::last_station) and
    /// [`radio`](Self::radio).
    ///
    /// # Arguments
    ///
    /// * `station` - The station, its path being the stream's URL.
    fn play_station(&mut self, station: Track) {
        let path = station.path.clone();

        // mpv's pause outlives the file: lift it, or a station picked while
        // paused would load paused
        self.player.set_pause(false);
        self.player.load_file(&path.to_string_lossy());
        self.reconnect = None;
        self.stream_title = None;
        self.preview = None;
        self.playlist_mut().current_index = None;
        self.set_time_pos(0.0);
        self.duration = 0.0;
        self.paused = false;
        self.analyze(&path);
        self.last_station = Some(path);
        self.radio = Some(station);
    }


    /// Play the station at the cursor, or pause or play it if it is
    /// playing, and close the window or not.
    ///
    /// Why: Enter picks a station and goes back to the playlist; `p` tries
    /// one and leaves the window open to try the next.
    ///
    /// When: on Enter or `p` in the stations, from [`run`](Self::run) and
    /// [`enter`](Self::enter).
    ///
    /// How: toggles the pause ([`toggle_pause`](Self::toggle_pause)) when
    /// the station plays already, else plays it
    /// ([`play_station`](Self::play_station)); then shows the playlist if
    /// `close` is set.
    ///
    /// # Arguments
    ///
    /// * `close` - Whether to show the playlist afterwards.
    fn pick_station(&mut self, close: bool) {
        let Some(station) = self.list.tracks.get(self.list.cursor).cloned() else { return };

        if self.radio.as_ref().is_some_and(|t| t.path == station.path) {
            self.toggle_pause();
        } else {
            self.play_station(station);
        }
        if close {
            self.show(Shown::Playlist);
        }
    }


    /// Play the next or previous station, round the list.
    ///
    /// Why: `n` and `b` zap through the stations as they go through the
    /// tracks.
    ///
    /// When: on `n` or `b` while a station plays, from
    /// [`run`](Self::run).
    ///
    /// How: finds the station `step` places away ([`next_station`]) among
    /// [`stations`](Self::stations), as last read, and plays it. Does
    /// nothing when no station plays.
    ///
    /// # Arguments
    ///
    /// * `step` - Places to move: 1 for the next one, -1 for the previous
    ///   one.
    fn step_station(&mut self, step: isize) {
        let Some(playing) = &self.radio else { return };
        let Some(next) = next_station(&self.stations, &playing.path, step) else { return };
        let station = self.stations[next].clone();

        self.play_station(station);
    }


    /// Load the tracks of the collection, sorted by artist, and its
    /// watcher, whatever `watch_playlist` says.
    ///
    /// Why: the collection's window lists what is stored, and its new
    /// files join the playlist that follows it.
    ///
    /// When: once, by [`new`](Self::new), after the playlist is loaded.
    ///
    /// How: when the playlist was loaded from the collection itself, its
    /// tracks are taken rather than read again; otherwise the collection
    /// is read. A track listed twice is kept once. Does nothing when no
    /// collection is set; a watch that cannot be set up is an error.
    fn load_collection(&mut self) {
        let Some(path) = self.config.collection.as_deref().map(absolute) else { return };
        let (mut tracks, files) = match &self.list.source {
            Some(source) if source.path == path => {
                let tracks = self.list.tracks.iter()
                    .filter(|t| source.files.contains_key(&t.path))
                    .cloned()
                    .collect();

                (tracks, source.files.clone())
            }
            _ => {
                let entries = playlist::source_entries(&path);
                let files = source_files(&entries);

                (playlist::load_entries(entries), files)
            }
        };
        let mut seen = HashSet::new();
        let watcher = match SourceWatcher::new(&path) {
            Ok(watcher) => Some(watcher),
            Err(e) => {
                self.error(format!("Error: cannot watch {}: {e}", path.display()));
                None
            }
        };

        // A playlist may list a track twice; the collection, never
        tracks.retain(|t| seen.insert(t.path.clone()));
        playlist::sort_by(&mut tracks, SortKey::Artist);
        self.collection = ListState {
            tracks,
            sort_order: SortOrder::By(SortKey::Artist),
            playlist_path: Some(path.clone()),
            source: Some(SourceState { path, files, watcher }),
            ..ListState::default()
        };
    }


    /// Name the playing track or station, for messages.
    ///
    /// Why: messages about reconnecting say which station they are about.
    ///
    /// When: by [`stream_ended`](Self::stream_ended) and
    /// [`check_reconnected`](Self::check_reconnected).
    ///
    /// How: the title of [`playing_track`](Self::playing_track).
    ///
    /// # Returns
    ///
    /// Its title; empty when nothing plays.
    fn playing_name(&self) -> String {
        self.playing_track()
            .map(|t| t.title.clone())
            .unwrap_or_default()
    }


    /// Give the playing station, or else the playing track of the
    /// playlist.
    ///
    /// Why: many decisions only ask whether something plays, and what.
    ///
    /// When: by [`run`](Self::run) (polling, `p`),
    /// [`playing_name`](Self::playing_name) and
    /// [`is_playing`](Self::is_playing).
    ///
    /// How: [`radio`](Self::radio) if set, else the
    /// [track tried](Self::preview), else the track at the `current_index`
    /// of the [`playlist`](Self::playlist).
    ///
    /// # Returns
    ///
    /// The station or track, paused or not; `None` when nothing plays.
    fn playing_track(&self) -> Option<&Track> {
        let list = self.playlist();

        self.radio.as_ref()
            .or(self.preview.as_ref())
            .or_else(|| list.current_index.and_then(|i| list.tracks.get(i)))
    }


    /// Handle the end of a station's stream: play it again after a while,
    /// a few times, then stop.
    ///
    /// Why: a stream ends or fails when the network or the server
    /// hiccups; the listener wants that station back, rather than another
    /// one.
    ///
    /// When: by [`run`](Self::run), when mpv reports the end of the file,
    /// or an error, while a station plays.
    ///
    /// How: schedules the next attempt after its
    /// [`reconnect_delay`] in [`reconnect`](Self::reconnect), which
    /// [`reconnect_when_due`](Self::reconnect_when_due) starts. After the
    /// last attempt, stops and shows an error.
    fn stream_ended(&mut self) {
        let name = self.playing_name();
        let attempt = self.reconnect.as_ref().map_or(0, |r| r.attempts);

        match reconnect_delay(attempt) {
            Some(delay) => {
                self.reconnect = Some(Reconnect {
                    attempts: attempt + 1,
                    due: Some(Instant::now() + delay),
                });
                self.set_time_pos(0.0);
                self.info(format!("Reconnecting to {name} ({}/{})",
                                  attempt + 1, RECONNECT_DELAYS.len()));
            }
            None => {
                self.radio = None;
                self.stop();
                self.error(format!("Stream lost: {name}"));
            }
        }
    }


    /// Start the pending attempt at playing the dropped stream again, once
    /// it is due.
    ///
    /// Why: the attempts wait their delay without blocking the main loop.
    ///
    /// When: at each turn of [`run`](Self::run).
    ///
    /// How: once the `due` time of [`reconnect`](Self::reconnect) has
    /// come, plays the station again and marks the attempt started (`due`
    /// set to `None`), keeping the count of attempts.
    fn reconnect_when_due(&mut self) {
        let Some(Reconnect { attempts, due: Some(due) }) = self.reconnect else { return };
        let Some(station) = self.radio.clone() else { return };

        if Instant::now() >= due {
            // play_station forgets the attempts, as a station picked by hand
            // does
            self.play_station(station);
            self.reconnect = Some(Reconnect { attempts, due: None });
        }
    }


    /// Declare the stream back once the stream played again lasted.
    ///
    /// Why: the attempts count from zero again only for a stream that
    /// holds, not for one dropping as soon as it starts.
    ///
    /// When: by [`handle_player_event`](Self::handle_player_event), at each
    /// playback position mpv gives.
    ///
    /// How: once an attempt has started and the position reaches
    /// [`RECONNECTED_AFTER`] (5 s), forgets [`reconnect`](Self::reconnect)
    /// and says so.
    fn check_reconnected(&mut self) {
        if self.reconnect.as_ref().is_some_and(|r| r.due.is_none())
            && self.time_pos >= RECONNECTED_AFTER
        {
            self.reconnect = None;
            self.info(format!("Reconnected to {}", self.playing_name()));
        }
    }


    /// Stop mpv, the playing track staying known to `list`.
    ///
    /// Why: playback must stop when what plays is gone (emptied, removed,
    /// stream lost, reconnection cancelled).
    ///
    /// When: by [`clear_playlist`](Self::clear_playlist),
    /// [`remove_from_playlist`](Self::remove_from_playlist),
    /// [`sync_with_source`](Self::sync_with_source),
    /// [`sync_collection`](Self::sync_collection),
    /// [`stream_ended`](Self::stream_ended) and
    /// [`toggle_pause`](Self::toggle_pause).
    ///
    /// How: stops mpv and resets the stream title, the times and the
    /// pause. Any pending attempt at playing a dropped stream again is
    /// dropped. [`radio`](Self::radio) and `current_index` are left to the
    /// caller.
    fn stop(&mut self) {
        self.reconnect = None;
        self.stream_title = None;
        self.player.stop();
        self.set_time_pos(0.0);
        self.duration = 0.0;
        self.paused = false;
    }


    /// Load the playlist of `path` into the list shown.
    ///
    /// Why: a playlist comes from a directory, an m3u file or a track, and
    /// follows it while it changes.
    ///
    /// When: by [`new`](Self::new) at startup, and by
    /// [`process_command`](Self::process_command) on Enter at the `L`
    /// prompt.
    ///
    /// How: `path` is kept as an absolute path: the session saves it, and
    /// the next launch may start from another directory. Reads its
    /// tracks, and watches it when `watch_playlist` is on, unless it is
    /// the collection, whose watcher serves both. Resets the cursor, the
    /// scroll, the selection, the playing track and the order.
    ///
    /// # Arguments
    ///
    /// * `path` - Directory, m3u playlist or track, relative or absolute.
    pub fn load_playlist_from(&mut self, path: &Path) {
        let path = &absolute(path);
        let entries = playlist::source_entries(path);
        let files = source_files(&entries);

        self.list.tracks = playlist::load_entries(entries);
        self.list.playlist_path = Some(path.to_path_buf());
        // The collection itself is watched for the collection, and its
        // changes merged into the playlist from there
        let is_collection = self.config.collection.as_deref().map(absolute).as_deref() == Some(path);
        let watcher = if self.config.watch_playlist && !is_collection {
            match SourceWatcher::new(path) {
                Ok(watcher) => Some(watcher),
                Err(e) => {
                    self.error(format!("Error: cannot watch {}: {e}", path.display()));
                    None
                }
            }
        } else {
            None
        };
        self.list.source = Some(SourceState { path: path.to_path_buf(), files, watcher });
        self.list.cursor = 0;
        self.list.scroll_offset = 0;
        self.list.selected.clear();
        self.list.current_index = None;
        self.list.sort_order = SortOrder::None;
    }


    /// Point the playing track and the selection at the tracks of the last
    /// session in the reloaded playlist.
    ///
    /// Why: the playlist may have changed on disk since; indices alone
    /// would point at other tracks.
    ///
    /// When: by [`resume_session`](Self::resume_session), at startup, once
    /// the tracks are in their saved order.
    ///
    /// How: sets `current_index` and `selected` of [`list`](Self::list)
    /// from [`saved_tracks`].
    ///
    /// # Arguments
    ///
    /// * `saved` - The state of the last session.
    fn restore_tracks(&mut self, saved: &state::State) {
        (self.list.current_index, self.list.selected) = saved_tracks(&self.list.tracks, saved);
    }


    /// Start analyzing the track at `path`, for the spectrum analyzer.
    ///
    /// Why: the analyzer shows the spectrum of what plays, computed from
    /// the file ahead of the sound.
    ///
    /// When: each time a track or station is loaded:
    /// [`resume_paused`](Self::resume_paused),
    /// [`play_station`](Self::play_station) and
    /// [`play_track`](Self::play_track).
    ///
    /// How: does nothing if it is analyzed already. Takes over the
    /// analysis made ahead for it ([`analyze_ahead`](Self::analyze_ahead))
    /// if any, else starts one; the analysis of another track stops. A
    /// stream cannot be read ahead: it gets no analysis.
    ///
    /// # Arguments
    ///
    /// * `path` - File or stream URL loaded in mpv.
    fn analyze(&mut self, path: &Path) {
        if self.analysis.as_ref().map(|a| a.path.as_path()) == Some(path) {
            return;
        }
        if playlist::is_stream(path) {
            self.analysis = None;
            return;
        }
        self.analysis = match self.next_analysis.take() {
            Some(next) if next.path == path => Some(next),
            _ => Some(Analysis::start(path.to_path_buf())),
        };
    }


    /// Analyze the track that will follow the playing one, once that one
    /// is analyzed.
    ///
    /// Why: the spectrum of the next track is then ready from its first
    /// seconds.
    ///
    /// When: at each turn of [`run`](Self::run).
    ///
    /// How: waits for the analysis of the playing track to end. Not in
    /// track repeat mode, where the same track follows. Analyzes the one
    /// that will follow it (the one `n` would play,
    /// [`next_track_index`](Self::next_track_index)), unless it is a
    /// stream. A change of what follows replaces it.
    fn analyze_ahead(&mut self) {
        let Some(current) = &self.analysis else { return };

        if current.state() == AnalysisState::Running || self.repeat == RepeatMode::Track {
            return;
        }
        let Some(path) = self.next_track_index()
            .and_then(|i| self.playlist().tracks.get(i))
            .map(|t| t.path.clone())
            .filter(|p| *p != current.path && !playlist::is_stream(p))
        else {
            return;
        };
        if self.next_analysis.as_ref().map(|a| &a.path) != Some(&path) {
            self.next_analysis = Some(Analysis::start(path));
        }
    }


    /// Play track `index` of the playlist, in place of any station.
    ///
    /// Why: the single way a track starts playing, whatever asked for it.
    ///
    /// When: on Enter or `p` in the playlist, on `n` and `b`, and at the
    /// end of a track ([`advance_track`](Self::advance_track)); also from
    /// the search results
    /// ([`handle_search_input`](Self::handle_search_input)).
    ///
    /// How: lifts mpv's pause and loads the file. Forgets any station and
    /// attempts at reconnecting, sets the playing track, kept in
    /// [`last_track`](Self::last_track) too, and starts its analysis. The
    /// cursor moves with it when it followed the previous
    /// one ([`cursor_follows_playing`](Self::cursor_follows_playing)),
    /// the playlist being shown and the track visible.
    ///
    /// # Arguments
    ///
    /// * `index` - Index in the playlist's `tracks`; out of range, nothing
    ///   happens.
    fn play_track(&mut self, index: usize) {
        let Some(path) = self.playlist().tracks.get(index).map(|t| t.path.clone()) else {
            return;
        };
        // The cursor follows the playing track only on screen
        let follow = self.shown == Shown::Playlist && self.cursor_follows_playing();

        // mpv's pause outlives the file: lift it, or a track picked while
        // paused would load paused
        self.player.set_pause(false);
        self.player.load_file(&path.to_string_lossy());
        self.reconnect = None;
        self.stream_title = None;
        self.radio = None;
        self.preview = None;
        self.playlist_mut().current_index = Some(index);
        if follow && self.filtered_indices().contains(&index) {
            self.list.cursor = index;
            self.clamp_scroll();
        }
        self.set_time_pos(0.0);
        self.paused = false;
        self.analyze(&path);
        self.last_track = Some(path);
    }


    /// Tell whether `n`, `b` and the end of a track may land on track `i`
    /// of the playlist.
    ///
    /// Why: selecting tracks narrows playback to them, without building
    /// another playlist.
    ///
    /// When: by [`next_track_index`](Self::next_track_index),
    /// [`prev_track_index`](Self::prev_track_index), and on `n` when
    /// nothing plays, from [`run`](Self::run).
    ///
    /// How: when some tracks are selected, only those are played; else
    /// all are.
    ///
    /// # Arguments
    ///
    /// * `i` - Index in the playlist's `tracks`.
    ///
    /// # Returns
    ///
    /// `true` when nothing is selected or track `i` is.
    fn is_playable(&self, i: usize) -> bool {
        let list = self.playlist();

        list.selected.is_empty() || list.selected.contains(&i)
    }


    /// Tell whether `n` and `b` go round the playlist.
    ///
    /// Why: going round the playlist is what list repeat means.
    ///
    /// When: by [`next_track_index`](Self::next_track_index) and
    /// [`prev_track_index`](Self::prev_track_index).
    ///
    /// How: checks the repeat mode.
    ///
    /// # Returns
    ///
    /// `true` in list repeat mode ([`RepeatMode::List`]).
    fn wraps_around(&self) -> bool {
        self.repeat == RepeatMode::List
    }


    /// Find the next playable track after the current one.
    ///
    /// Why: `n` and the end of a track move on to it, and it is analyzed
    /// ahead.
    ///
    /// When: on `n`, from [`run`](Self::run), by
    /// [`advance_track`](Self::advance_track) and
    /// [`analyze_ahead`](Self::analyze_ahead).
    ///
    /// How: the first [playable](Self::is_playable) track after the
    /// current one; going round the list
    /// ([`wraps_around`](Self::wraps_around)), wraps around to the first
    /// one.
    ///
    /// # Returns
    ///
    /// Its index in the playlist's `tracks`; `None` when no track plays,
    /// or none follows.
    fn next_track_index(&self) -> Option<usize> {
        let current = self.playlist().current_index?;

        (current + 1..self.playlist().tracks.len())
            .find(|&i| self.is_playable(i))
            .or_else(|| {
                self.wraps_around()
                    .then(|| (0..=current).find(|&i| self.is_playable(i)))
                    .flatten()
            })
    }


    /// Find the previous playable track before the current one.
    ///
    /// Why: `b` goes back to it.
    ///
    /// When: on `b`, from [`run`](Self::run).
    ///
    /// How: the last [playable](Self::is_playable) track before the
    /// current one; going round the list
    /// ([`wraps_around`](Self::wraps_around)), wraps around to the last
    /// one.
    ///
    /// # Returns
    ///
    /// Its index in the playlist's `tracks`; `None` when no track plays,
    /// or none precedes.
    fn prev_track_index(&self) -> Option<usize> {
        let current = self.playlist().current_index?;
        let len = self.playlist().tracks.len();

        (0..current)
            .rev()
            .find(|&i| self.is_playable(i))
            .or_else(|| {
                self.wraps_around()
                    .then(|| (current..len).rev().find(|&i| self.is_playable(i)))
                    .flatten()
            })
    }


    /// Show a confirmation or a warning, fading after `message_timeout`.
    ///
    /// Why: the user sees what a key did, without a message to dismiss.
    ///
    /// When: after most actions, all over [`App`].
    ///
    /// How: sets [`status`](Self::status) to a non-error message. A
    /// pending error is not replaced: it waits for a key press.
    /// [`expire_status`](Self::expire_status) fades it.
    ///
    /// # Arguments
    ///
    /// * `text` - The message.
    fn info(&mut self, text: impl Into<String>) {
        if self.status.as_ref().is_some_and(|s| s.error) {
            return;
        }
        self.status = Some(StatusMessage { text: text.into(), error: false, shown_at: Instant::now() });
    }


    /// Show an error, kept until the next key press.
    ///
    /// Why: an error must not fade before the user has seen it.
    ///
    /// When: on failures all over [`App`]: config errors, unreadable
    /// files, mpv errors.
    ///
    /// How: sets [`status`](Self::status) to an error message, replacing
    /// any other; [`run`](Self::run) clears it at the next key press.
    ///
    /// # Arguments
    ///
    /// * `text` - The message.
    fn error(&mut self, text: impl Into<String>) {
        self.status = Some(StatusMessage { text: text.into(), error: true, shown_at: Instant::now() });
    }


    /// Drop a non-error message older than `message_timeout` (0: never).
    ///
    /// Why: confirmations fade by themselves, leaving the status line to
    /// the search reminder.
    ///
    /// When: at each turn of [`run`](Self::run).
    ///
    /// How: clears [`status`](Self::status) when it is not an error and
    /// was shown at least [`Config::message_timeout`] seconds ago.
    fn expire_status(&mut self) {
        let timeout = self.config.message_timeout;

        if timeout == 0 {
            return;
        }
        if self.status.as_ref().is_some_and(|s| {
            !s.error && s.shown_at.elapsed() >= Duration::from_secs(timeout)
        }) {
            self.status = None;
        }
    }


    /// Point the playing track and the selection at the same tracks, after
    /// the list shown was reordered: see [`ListState::follow_order`].
    ///
    /// Why: sorting and shuffling must not change what plays or what is
    /// selected.
    ///
    /// When: on `r` (shuffle) from [`run`](Self::run), by
    /// [`handle_sort_menu_input`](Self::handle_sort_menu_input) and
    /// [`restore_loaded_order`](Self::restore_loaded_order).
    ///
    /// How: hands over to [`ListState::follow_order`] on
    /// [`list`](Self::list).
    ///
    /// # Arguments
    ///
    /// * `order` - The new order, `order[new] == old`.
    fn follow_order(&mut self, order: &[usize]) {
        self.list.follow_order(order);
    }


    /// Give the playlist, whether shown or set aside, to change it.
    ///
    /// Why: what plays and what is merged from its source is in the
    /// playlist, whatever the list shown.
    ///
    /// When: to set the playing track, merge source changes and add
    /// tracks; also by [`run`](Self::run) to check its source.
    ///
    /// How: [`list`](Self::list) while the playlist is shown,
    /// [`parked`](Self::parked) otherwise.
    ///
    /// # Returns
    ///
    /// The playlist.
    fn playlist_mut(&mut self) -> &mut ListState {
        match self.shown {
            Shown::Playlist => &mut self.list,
            Shown::Radio | Shown::Collection => &mut self.parked,
        }
    }


    /// Give the collection, whether shown or set aside.
    ///
    /// Why: its tracks and its source matter whatever the list shown.
    ///
    /// When: by [`add_new_from_collection`](Self::add_new_from_collection),
    /// [`playlist_follows_collection`](Self::playlist_follows_collection)
    /// and [`save_state`](Self::save_state).
    ///
    /// How: [`list`](Self::list) while the collection is shown, the field
    /// `collection` otherwise.
    ///
    /// # Returns
    ///
    /// The collection.
    fn collection(&self) -> &ListState {
        match self.shown {
            Shown::Collection => &self.list,
            Shown::Playlist | Shown::Radio => &self.collection,
        }
    }


    /// Give the collection, whether shown or set aside, to change it.
    ///
    /// Why: its changes on disk are merged whatever the list shown.
    ///
    /// When: by [`sync_collection`](Self::sync_collection), and by
    /// [`run`](Self::run) to check its source.
    ///
    /// How: [`list`](Self::list) while the collection is shown, the field
    /// `collection` otherwise.
    ///
    /// # Returns
    ///
    /// The collection.
    fn collection_mut(&mut self) -> &mut ListState {
        match self.shown {
            Shown::Collection => &mut self.list,
            Shown::Playlist | Shown::Radio => &mut self.collection,
        }
    }


    /// Merge the changes of the playlist source, shown or set aside.
    ///
    /// Why: the playlist follows its file or directory, without reloading
    /// it, which would lose its order and its playing track.
    ///
    /// When: by [`run`](Self::run), once the watcher of the playlist
    /// source reports a settled change.
    ///
    /// How: drops the tracks of files it no longer lists, re-reads the
    /// tags of modified files, adds the new files at the end, sorted among
    /// themselves ([`source_changes`], [`ListState::merge_changes`],
    /// [`ListState::append_new`]). Tracks inserted with `i` from elsewhere
    /// stay. A dropped playing track stops. Then remembers the files now
    /// listed. A source gone is only reported.
    fn sync_with_source(&mut self) {
        let Some(source) = &self.playlist_mut().source else { return };
        let Some(changes) = source_changes(source) else {
            let gone = source.path.display().to_string();

            self.info(format!("Playlist source gone: {gone}"));
            return;
        };

        if !changes.is_empty() {
            let list = self.playlist_mut();
            let dropped = list.merge_changes(&changes);
            let added = list.append_new(&changes.added);

            // The playing track's file is gone: stop it rather than play on
            // a track the playlist no longer shows
            if dropped {
                self.stop();
            }
            self.clamp_scroll();
            self.info(format!("Playlist updated: {}", changes.summary(added)));
        }
        if let Some(source) = &mut self.playlist_mut().source {
            source.files = changes.files;
        }
    }


    /// Merge the changes of the collection, shown or set aside.
    ///
    /// Why: the collection holds what is stored; the playlist must neither
    /// keep files gone nor miss retagged ones, and the playlist that
    /// follows the collection takes its new files.
    ///
    /// When: by [`run`](Self::run), once the watcher of the collection
    /// reports a settled change.
    ///
    /// How: merges them into the collection, kept in its order
    /// ([`ListState::sort_again`]), and into the playlist, as its source
    /// would: files gone are dropped, modified ones read again, new ones
    /// added at the end, sorted among themselves, only when the playlist
    /// follows the collection (see [`follows_collection`]). A dropped
    /// playing track stops. A collection gone is only reported.
    fn sync_collection(&mut self) {
        let follows = self.playlist_follows_collection();
        let Some(source) = &self.collection_mut().source else { return };
        let Some(changes) = source_changes(source) else {
            let gone = source.path.display().to_string();

            self.info(format!("Collection gone: {gone}"));
            return;
        };

        if !changes.is_empty() {
            let collection = self.collection_mut();

            // The collection has no playing index: the track tried is
            // found by its path
            collection.merge_changes(&changes);
            let added = collection.append_new(&changes.added);

            collection.sort_again();
            let playlist = self.playlist_mut();
            let dropped = playlist.merge_changes(&changes);

            if follows {
                playlist.append_new(&changes.added);
            }
            if dropped {
                self.stop();
            }
            self.clamp_scroll();
            self.info(format!("Collection updated: {}", changes.summary(added)));
        }
        if let Some(source) = &mut self.collection_mut().source {
            source.files = changes.files;
        }
    }


    /// Add to the playlist the tracks of the collection that were not in it
    /// at the end of the last session.
    ///
    /// Why: files stored while tmms was not running are new as well; the
    /// watcher could not see them.
    ///
    /// When: once, by [`new`](Self::new), when the state file knows the
    /// files of the collection (not the first time).
    ///
    /// How: only when the playlist follows the collection
    /// ([`playlist_follows_collection`](Self::playlist_follows_collection)):
    /// appends the [`unknown_tracks`] at the end, and says how many.
    ///
    /// # Arguments
    ///
    /// * `known` - Paths of the collection's files at the end of the last
    ///   session.
    fn add_new_from_collection(&mut self, known: &[String]) {
        if !self.playlist_follows_collection() {
            return;
        }
        let new = unknown_tracks(&self.collection().tracks, known);
        let added = self.playlist_mut().append_new(&new);

        if added > 0 {
            let plural = if added == 1 { "" } else { "s" };

            self.info(format!("{added} new track{plural} from the collection"));
        }
    }


    /// Tell whether the playlist takes the new tracks of the collection:
    /// see [`follows_collection`].
    ///
    /// Why: only the playlist loaded from the collection follows it; one of
    /// its own file or directory keeps to it, one filled by hand to the
    /// tracks picked.
    ///
    /// When: by [`sync_collection`](Self::sync_collection),
    /// [`add_new_from_collection`](Self::add_new_from_collection) and
    /// [`draw`](Self::draw), which names only the other playlists.
    ///
    /// How: compares the sources of the playlist and of the collection
    /// with [`follows_collection`].
    ///
    /// # Returns
    ///
    /// `true` when the playlist was loaded from the collection.
    fn playlist_follows_collection(&self) -> bool {
        follows_collection(
            self.playlist().source.as_ref().map(|s| s.path.as_path()),
            self.collection().source.as_ref().map(|s| s.path.as_path()),
        )
    }


    /// Set the playback position, known now.
    ///
    /// Why: the position is extrapolated from when it was last known
    /// ([`playback_time`](Self::playback_time)); both go together.
    ///
    /// When: at each position mpv gives
    /// ([`handle_player_event`](Self::handle_player_event)), and when
    /// playback starts, resumes or stops.
    ///
    /// How: sets [`time_pos`](Self::time_pos) and
    /// [`time_pos_at`](Self::time_pos_at) to now.
    ///
    /// # Arguments
    ///
    /// * `time` - Playback position, in seconds.
    fn set_time_pos(&mut self, time: f64) {
        self.time_pos = time;
        self.time_pos_at = Instant::now();
    }


    /// Give the playback position now.
    ///
    /// Why: mpv is asked at most 5 times a second; the time shown and the
    /// analyzer must move smoothly between two answers.
    ///
    /// When: by [`update_spectrum`](Self::update_spectrum) and
    /// [`draw`](Self::draw), at each frame.
    ///
    /// How: the last one mpv gave, plus the time elapsed since while
    /// playing, capped by the track's duration ([`extrapolate`]).
    ///
    /// # Returns
    ///
    /// The position, in seconds.
    fn playback_time(&self) -> f64 {
        extrapolate(self.time_pos, self.time_pos_at.elapsed(), self.is_playing(), self.duration)
    }


    /// Tell whether mpv is playing.
    ///
    /// Why: the position moves, and the analyzer animates, only while
    /// playing.
    ///
    /// When: by [`playback_time`](Self::playback_time) and
    /// [`key_timeout_ms`](Self::key_timeout_ms).
    ///
    /// How: a track or a station is on and not paused, and not a dropped
    /// stream waiting to be played again.
    ///
    /// # Returns
    ///
    /// `true` while sound plays.
    fn is_playing(&self) -> bool {
        self.playing_track().is_some()
            && !self.paused
            && !self.waiting_to_reconnect()
    }


    /// Tell whether a dropped stream waits for its next attempt.
    ///
    /// Why: meanwhile mpv plays nothing: there is nothing to pause, and
    /// time does not move.
    ///
    /// When: by [`is_playing`](Self::is_playing) and
    /// [`toggle_pause`](Self::toggle_pause).
    ///
    /// How: an attempt is pending in [`reconnect`](Self::reconnect), not
    /// started yet.
    ///
    /// # Returns
    ///
    /// `true` while an attempt waits for its time.
    fn waiting_to_reconnect(&self) -> bool {
        self.reconnect.as_ref().is_some_and(|r| r.due.is_some())
    }


    /// Pause or play.
    ///
    /// Why: `p` pauses what plays; while a dropped stream waits, it is the
    /// way to give up.
    ///
    /// When: on `p` while something plays, on Enter on the playing track
    /// ([`enter`](Self::enter)), and by
    /// [`pick_station`](Self::pick_station) on the playing station.
    ///
    /// How: tells mpv to toggle its pause, and flips
    /// [`paused`](Self::paused). While waiting to play a dropped stream
    /// again, gives up instead, mpv having nothing to pause.
    fn toggle_pause(&mut self) {
        if self.waiting_to_reconnect() {
            self.radio = None;
            self.stop();
            self.info("Reconnection cancelled");
            return;
        }
        self.player.toggle_pause();
        self.paused = !self.paused;
    }


    /// Move on after the playing track ended.
    ///
    /// Why: playback goes on through the playlist, as the repeat mode
    /// says.
    ///
    /// When: by [`run`](Self::run), when mpv reports the end of a file
    /// while no station plays.
    ///
    /// How: in track repeat mode, plays the same track again; else plays
    /// the [next one](Self::next_track_index). With none, nothing plays
    /// any more and the times are reset.
    fn advance_track(&mut self) {
        if let (RepeatMode::Track, Some(current)) = (self.repeat, self.playlist().current_index) {
            self.play_track(current);
        } else if let Some(next) = self.next_track_index() {
            self.play_track(next);
        } else {
            self.playlist_mut().current_index = None;
            self.set_time_pos(0.0);
            self.duration = 0.0;
        }
    }


    /// Give the height of the list view.
    ///
    /// Why: scrolling, centering and paging depend on how many tracks fit.
    ///
    /// When: by [`clamp_scroll`](Self::clamp_scroll), the centering of
    /// [`resume_session`](Self::resume_session), [`show`](Self::show) and
    /// [`jump_to_playing`](Self::jump_to_playing), Page Up and Page Down,
    /// and the paging of the genre list.
    ///
    /// How: asks the [`Tui`], the analyzer taking room when shown.
    ///
    /// # Returns
    ///
    /// The rows of the list view: tracks shown at once.
    fn playlist_height(&self) -> usize {
        self.tui.playlist_rows(self.show_spectrum)
    }


    /// Tell whether the analyzer is on screen (shown, and room enough for
    /// it).
    ///
    /// Why: there is no need to compute or animate bars nobody sees.
    ///
    /// When: by [`update_spectrum`](Self::update_spectrum),
    /// [`key_timeout_ms`](Self::key_timeout_ms) and [`draw`](Self::draw).
    ///
    /// How: asks the [`Tui`] how many rows it gets.
    ///
    /// # Returns
    ///
    /// `true` when it is shown and gets at least one row.
    fn spectrum_on_screen(&self) -> bool {
        self.tui.spectrum_rows(self.show_spectrum) > 0
    }


    /// Move the analyzer's bars towards the spectrum at the playback
    /// position.
    ///
    /// Why: the bars dance with the sound, rising and falling smoothly.
    ///
    /// When: at each turn of [`run`](Self::run), before drawing.
    ///
    /// How: notes the time elapsed since the last move, then, if the
    /// analyzer is on screen, takes the spectrum at the playback position
    /// (shifted by `spectrum_offset`, in ms) from the analysis of the
    /// track playing in the [`playlist`](Self::playlist), whatever the list
    /// shown. A station, nothing playing or nothing analyzed, they fall. A
    /// track without spectrum is reported once.
    fn update_spectrum(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.spectrum_at).as_secs_f32();

        self.spectrum_at = now;
        if !self.spectrum_on_screen() {
            return;
        }
        let count = self.tui.spectrum_bar_count();
        let playlist = self.playlist();
        let playing_path = playlist.current_index
            .and_then(|i| playlist.tracks.get(i))
            .map(|t| t.path.clone());
        let analysis = self.analysis.as_ref().filter(|a| Some(&a.path) == playing_path.as_ref());
        let time = self.playback_time() + self.config.spectrum_offset as f64 / 1000.0;
        let targets = analysis
            .and_then(|a| a.with_spectrum(|s| s.and_then(|s| s.at(time)).map(|b| bars_from_bands(b, count))))
            .unwrap_or_else(|| vec![0.0; count]);
        self.spectrum_moving = self.spectrum_bars.update(&targets, elapsed);
        if let Some(AnalysisState::Failed(e)) = analysis.map(Analysis::state) {
            if self.spectrum_failure != playing_path {
                self.spectrum_failure = playing_path;
                self.info(format!("No spectrum: {e}"));
            }
        }
    }


    /// Tell how long to wait for a key.
    ///
    /// Why: the loop must turn often enough to animate the analyzer, and
    /// no more, to spare the CPU.
    ///
    /// When: by [`run`](Self::run), before each key wait outside command
    /// mode.
    ///
    /// How: a frame of the analyzer (1000 / `spectrum_fps`) while it is on
    /// screen and moves, else 500 ms.
    ///
    /// # Returns
    ///
    /// The wait for a key, in milliseconds, for ncurses' `timeout`.
    fn key_timeout_ms(&self) -> i32 {
        if self.spectrum_on_screen() && (self.is_playing() || self.spectrum_moving) {
            (1000 / self.config.spectrum_fps.max(1)) as i32
        } else {
            500
        }
    }


    /// Count the tracks left visible by the search and the filters.
    ///
    /// Why: an empty result is reported, and has no track to act on.
    ///
    /// When: by [`process_command`](Self::process_command) after a genre or
    /// year filter, and by
    /// [`handle_search_input`](Self::handle_search_input).
    ///
    /// How: the length of [`filtered_indices`](Self::filtered_indices).
    ///
    /// # Returns
    ///
    /// The number of tracks of the list shown that are visible.
    fn visible_track_count(&self) -> usize {
        self.filtered_indices().len()
    }


    /// Scroll the list view so that the cursor is on screen, and no row
    /// is left empty below the last track.
    ///
    /// Why: any move of the cursor, change of the list or of the screen
    /// size may leave the cursor outside the view, or on a track the
    /// search or the filters hide, which Del or `a` would then act on.
    ///
    /// When: after nearly every change of the cursor, the list shown, the
    /// tracks or the terminal size.
    ///
    /// How: moves the cursor off a hidden track, to the next visible one,
    /// or else the last. Then works on positions in the filtered view: brings
    /// [`scroll_offset`](ListState::scroll_offset) up to the cursor, or
    /// down so that the cursor is on the last row, then back so that the
    /// view is full when it can be. An empty view scrolls to 0.
    fn clamp_scroll(&mut self) {
        let h = self.playlist_height();
        let indices = self.filtered_indices();
        let visible = indices.len();

        if visible == 0 {
            self.list.scroll_offset = 0;
            return;
        }
        // In playlist order: the first one not before the cursor
        let cursor_pos = indices.partition_point(|&i| i < self.list.cursor).min(visible - 1);

        self.list.cursor = indices[cursor_pos];
        if cursor_pos < self.list.scroll_offset {
            self.list.scroll_offset = cursor_pos;
        } else if cursor_pos >= self.list.scroll_offset + h {
            self.list.scroll_offset = cursor_pos + 1 - h;
        }
        if self.list.scroll_offset + h > visible {
            self.list.scroll_offset = visible.saturating_sub(h);
        }
    }


    /// Tell whether the cursor follows the playing track.
    ///
    /// Why: with auto-jump, the cursor on the playing track moves along
    /// with it; moved away by hand, it stays.
    ///
    /// When: by [`play_track`](Self::play_track), on `r` from
    /// [`run`](Self::run), by
    /// [`handle_sort_menu_input`](Self::handle_sort_menu_input) and
    /// [`restore_loaded_order`](Self::restore_loaded_order).
    ///
    /// How: auto-jump is on, and the cursor is on the playing track of
    /// the list shown.
    ///
    /// # Returns
    ///
    /// `true` when the cursor must move along with the playing track.
    fn cursor_follows_playing(&self) -> bool {
        self.auto_jump && self.list.current_index == Some(self.list.cursor)
    }


    /// Place the cursor after the playlist was reordered.
    ///
    /// Why: after a sort or a shuffle, the cursor's old position means
    /// nothing: it goes to the top, or stays with the playing track.
    ///
    /// When: on `r` from [`run`](Self::run), by
    /// [`handle_sort_menu_input`](Self::handle_sort_menu_input) and
    /// [`restore_loaded_order`](Self::restore_loaded_order).
    ///
    /// How: the cursor back on the playing track if it follows it (see
    /// [`cursor_follows_playing`](Self::cursor_follows_playing)), else on
    /// the first visible track.
    ///
    /// # Arguments
    ///
    /// * `follow` - Whether the cursor followed the playing track before
    ///   the reordering.
    fn place_cursor_after_reorder(&mut self, follow: bool) {
        self.reset_to_first_visible();
        if follow {
            self.jump_to_playing();
        }
    }


    /// Put the cursor on the playing track or station, centered in the list
    /// view.
    ///
    /// Why: to find what plays in a long list.
    ///
    /// When: on `j`, from [`run`](Self::run);
    /// on `J` turning auto-jump on; by
    /// [`place_cursor_after_reorder`](Self::place_cursor_after_reorder).
    ///
    /// How: finds it in the list shown
    /// ([`shown_playing_index`](Self::shown_playing_index)) and in the
    /// filtered view, then scrolls to center it. Says so when nothing
    /// plays there, or when the filters hide it.
    fn jump_to_playing(&mut self) {
        let Some(idx) = self.shown_playing_index() else {
            self.info("Nothing playing");
            return;
        };
        if !self.filtered_indices().contains(&idx) {
            self.info("Playing track hidden by the filter");
            return;
        }

        self.list.cursor = idx;
        self.center_cursor();
    }


    /// Scroll the list view to center the cursor.
    ///
    /// Why: a track reached from afar is best seen among its neighbors.
    ///
    /// When: by [`jump_to_playing`](Self::jump_to_playing) and
    /// [`end_search`](Self::end_search).
    ///
    /// How: puts the cursor's row at half the height of the view, as far
    /// as the ends of the list allow ([`clamp_scroll`](Self::clamp_scroll)).
    fn center_cursor(&mut self) {
        let half = self.playlist_height() / 2;

        self.list.scroll_offset = self.cursor_filtered_pos().saturating_sub(half);
        self.clamp_scroll();
    }


    /// End the search: the whole list is back, the cursor on the same
    /// track.
    ///
    /// Why: the track found is then seen among its neighbors; the scroll
    /// of the results means nothing in the whole list.
    ///
    /// When: by [`handle_search_input`](Self::handle_search_input), and by
    /// [`run`](Self::run) on `/`, before another search.
    ///
    /// How: forgets the search and centers the cursor
    /// ([`center_cursor`](Self::center_cursor)). The genre and year
    /// filters stay on.
    fn end_search(&mut self) {
        self.list.search_mode = false;
        self.list.search_query.clear();
        self.center_cursor();
    }


    /// Give the position of the cursor in the filtered view.
    ///
    /// Why: the cursor is an index in the tracks, while scrolling counts
    /// visible rows.
    ///
    /// When: by [`center_cursor`](Self::center_cursor).
    ///
    /// How: looks the cursor up in
    /// [`filtered_indices`](Self::filtered_indices).
    ///
    /// # Returns
    ///
    /// Its position among the visible tracks; 0 when the cursor's track is
    /// hidden.
    fn cursor_filtered_pos(&self) -> usize {
        self.filtered_indices()
            .iter()
            .position(|&i| i == self.list.cursor)
            .unwrap_or(0)
    }


    /// Give the genre list shown while typing a genre.
    ///
    /// Why: picking a genre from the list beats typing it exactly.
    ///
    /// When: by [`draw`](Self::draw) at the genre prompt (`g`), and by
    /// [`handle_command_input`](Self::handle_command_input) to move in it
    /// and pick from it.
    ///
    /// How: the genres of the playlist containing the typed text, with
    /// their number of tracks, sorted; first, when nothing is typed yet,
    /// `None` for all genres. Genres differing only by case count as one,
    /// named as first met.
    ///
    /// # Returns
    ///
    /// Each genre (`None`: all genres) with its number of tracks in the
    /// list shown.
    fn genre_choices(&self) -> Vec<(Option<String>, usize)> {
        let mut genres: HashMap<String, (String, usize)> = HashMap::new();

        for track in self.list.tracks.iter().filter(|t| !t.genre.is_empty()) {
            genres.entry(track.genre.to_lowercase())
                .or_insert_with(|| (track.genre.clone(), 0))
                .1 += 1;
        }
        let typed = self.command_buffer.to_lowercase();
        let mut choices: Vec<(String, (String, usize))> = genres.into_iter()
            .filter(|(key, _)| key.contains(&typed))
            .collect();
        choices.sort_by(|a, b| a.0.cmp(&b.0));
        let mut list: Vec<(Option<String>, usize)> = Vec::new();
        if typed.is_empty() {
            list.push((None, self.list.tracks.len()));
        }
        list.extend(choices.into_iter().map(|(_, (name, count))| (Some(name), count)));
        list
    }


    /// Give the indices of the tracks currently shown: the filtered view.
    ///
    /// Why: the search, the genre filter and the year filter hide tracks
    /// without removing them.
    ///
    /// When: wherever the visible tracks matter: drawing, moving the
    /// cursor, scrolling, `A` in the collection.
    ///
    /// How: the search query, the genre filter and the year filter
    /// combine, and this is the only place any of them is applied. Texts
    /// are compared whatever the case. Tracks without a year are hidden by
    /// the year filter.
    ///
    /// # Returns
    ///
    /// Indices in the `tracks` of [`list`](Self::list), in order.
    fn filtered_indices(&self) -> Vec<usize> {
        let query = if self.list.search_mode && !self.list.search_query.is_empty() {
            Some(self.list.search_query.to_lowercase())
        } else {
            None
        };
        let genre = if self.list.genre_filter.is_empty() {
            None
        } else {
            Some(self.list.genre_filter.to_lowercase())
        };

        self.list.tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| match &query {
                Some(q) => t.display_name().to_lowercase().contains(q),
                None => true,
            })
            .filter(|(_, t)| match &genre {
                Some(g) if self.list.genre_exact => t.genre.to_lowercase() == *g,
                Some(g) => t.genre.to_lowercase().contains(g),
                None => true,
            })
            .filter(|(_, t)| match &self.list.year_filter {
                Some(years) => years.matches(t.year),
                None => true,
            })
            .map(|(i, _)| i)
            .collect()
    }


    /// Put the cursor back on a visible track after a filter change.
    ///
    /// Why: a new search or filter may hide the cursor's track.
    ///
    /// When: by [`process_command`](Self::process_command) after a search
    /// or filter, by [`handle_command_input`](Self::handle_command_input)
    /// after a genre picked, and by
    /// [`place_cursor_after_reorder`](Self::place_cursor_after_reorder).
    ///
    /// How: moves the cursor to the first visible track, if any, and
    /// scrolls to the top.
    fn reset_to_first_visible(&mut self) {
        if let Some(&first) = self.filtered_indices().first() {
            self.list.cursor = first;
        }
        self.list.scroll_offset = 0;
        self.clamp_scroll();
    }


    /// Move the cursor to the previous visible track.
    ///
    /// Why: the cursor moves through what is shown, skipping the tracks
    /// the search and the filters hide.
    ///
    /// When: on the up arrow, from [`run`](Self::run).
    ///
    /// How: steps back one place in
    /// [`filtered_indices`](Self::filtered_indices), staying on the first
    /// one, then scrolls.
    fn move_cursor_up(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        let pos = indices.iter().position(|&i| i == self.list.cursor)
            .unwrap_or(0);
        if pos > 0 {
            self.list.cursor = indices[pos - 1];
        }
        self.clamp_scroll();
    }


    /// Move the cursor to the next visible track.
    ///
    /// Why: the cursor moves through what is shown, skipping the tracks
    /// the search and the filters hide.
    ///
    /// When: on the down arrow, from [`run`](Self::run); after Space
    /// toggled a track's selection.
    ///
    /// How: steps forward one place in
    /// [`filtered_indices`](Self::filtered_indices), staying on the last
    /// one, then scrolls.
    fn move_cursor_down(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        let pos = indices.iter().position(|&i| i == self.list.cursor)
            .unwrap_or(0);
        if pos + 1 < indices.len() {
            self.list.cursor = indices[pos + 1];
        }
        self.clamp_scroll();
    }


    /// Move the cursor a page up among the visible tracks.
    ///
    /// Why: to go through a long list quickly.
    ///
    /// When: on Page Up, from [`run`](Self::run).
    ///
    /// How: steps back a page in
    /// [`filtered_indices`](Self::filtered_indices), stopping at the first
    /// one, then scrolls. A page is the rows of the list view
    /// ([`playlist_height`](Self::playlist_height)), at least 1.
    fn move_cursor_page_up(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        let page = self.playlist_height().max(1);
        let pos = indices.iter().position(|&i| i == self.list.cursor).unwrap_or(0);
        let new_pos = pos.saturating_sub(page);
        self.list.cursor = indices[new_pos];
        self.clamp_scroll();
    }


    /// Move the cursor a page down among the visible tracks.
    ///
    /// Why: to go through a long list quickly.
    ///
    /// When: on Page Down, from [`run`](Self::run).
    ///
    /// How: steps forward a page in
    /// [`filtered_indices`](Self::filtered_indices), stopping at the last
    /// one, then scrolls. A page is the rows of the list view
    /// ([`playlist_height`](Self::playlist_height)), at least 1.
    fn move_cursor_page_down(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        let page = self.playlist_height().max(1);
        let pos = indices.iter().position(|&i| i == self.list.cursor).unwrap_or(0);
        let new_pos = (pos + page).min(indices.len() - 1);
        self.list.cursor = indices[new_pos];
        self.clamp_scroll();
    }


    /// Move the cursor to the first visible track.
    ///
    /// Why: to go to the top of the list at once.
    ///
    /// When: on Home, from [`run`](Self::run).
    ///
    /// How: the first of [`filtered_indices`](Self::filtered_indices),
    /// then scrolls; nothing when none is visible.
    fn move_cursor_home(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        self.list.cursor = indices[0];
        self.clamp_scroll();
    }


    /// Move the cursor to the last visible track.
    ///
    /// Why: to go to the bottom of the list at once.
    ///
    /// When: on End, from [`run`](Self::run).
    ///
    /// How: the last of [`filtered_indices`](Self::filtered_indices),
    /// then scrolls; nothing when none is visible.
    fn move_cursor_end(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        self.list.cursor = indices[indices.len() - 1];
        self.clamp_scroll();
    }


    /// Open the command line with `prompt`, for `action`.
    ///
    /// Why: searching, filtering, loading, saving and inserting take a
    /// typed text.
    ///
    /// When: from [`run`](Self::run), on `/`, `S`, `W`, `L`, `g`, `y` and
    /// `i`.
    ///
    /// How: sets the prompt, an empty buffer and the action, shows the
    /// terminal cursor, and makes key waits block (ncurses' `timeout(-1)`)
    /// while typing.
    ///
    /// # Arguments
    ///
    /// * `prompt` - Shown before the typed text, such as "Search: ".
    /// * `action` - What Enter does with the text.
    fn enter_command_mode(&mut self, prompt: &str, action: CommandAction) {
        self.enter_command_mode_with(prompt, action, "");
    }


    /// Open the command line with `prompt`, for `action`, the text
    /// already typed.
    ///
    /// Why: saving proposes the name of the file the playlist came from;
    /// the listener edits it or presses Enter.
    ///
    /// When: from [`run`](Self::run), on `S`, and by
    /// [`enter_command_mode`](Self::enter_command_mode).
    ///
    /// How: as [`enter_command_mode`](Self::enter_command_mode), with
    /// `initial` in the buffer.
    ///
    /// # Arguments
    ///
    /// * `prompt` - Shown before the typed text, such as "Save: ".
    /// * `action` - What Enter does with the text.
    /// * `initial` - The text to start from; empty for none.
    fn enter_command_mode_with(&mut self, prompt: &str, action: CommandAction, initial: &str) {
        self.command_mode = true;
        self.command_prompt = prompt.to_string();
        self.command_buffer = initial.to_string();
        self.command_action = action;
        show_cursor(true);
        timeout(-1);
    }


    /// Close the command line.
    ///
    /// Why: once the text is taken or cancelled, keys go back to the list.
    ///
    /// When: on Escape and on a genre picked, from
    /// [`handle_command_input`](Self::handle_command_input), and first
    /// thing in [`process_command`](Self::process_command).
    ///
    /// How: clears the prompt, the buffer and the action, hides the
    /// terminal cursor, and sets the key wait back to 500 ms.
    fn exit_command_mode(&mut self) {
        self.command_mode = false;
        self.command_prompt = String::new();
        self.command_buffer = String::new();
        self.command_action = CommandAction::None;
        show_cursor(false);
        timeout(500);
    }


    /// Write the list or the selection of the list shown to `path`, as m3u.
    ///
    /// Why: one place saves, whether the file was free or the overwrite
    /// was confirmed.
    ///
    /// When: by [`process_command`](Self::process_command) and
    /// [`handle_overwrite_input`](Self::handle_overwrite_input).
    ///
    /// How: with [`CommandAction::SavePlaylist`] saves every track, with
    /// [`CommandAction::SaveSelection`] the selected ones in list order
    /// ([`playlist::save_m3u`]). Reports the file saved, or the error.
    ///
    /// # Arguments
    ///
    /// * `action` - What to save; any other action does nothing.
    /// * `path` - The file to write, replaced if it exists.
    fn save_to(&mut self, action: &CommandAction, path: &Path) {
        match action {
            CommandAction::SavePlaylist => {
                match playlist::save_m3u(path, &self.list.tracks) {
                    Ok(_) => self.info(format!("Saved {}", file_name(path))),
                    Err(e) => self.error(format!("Error: {}", e)),
                }
            }
            CommandAction::SaveSelection => {
                let tracks: Vec<&Track> = self.list.tracks.iter()
                    .enumerate()
                    .filter(|(i, _)| self.list.selected.contains(i))
                    .map(|(_, t)| t)
                    .collect();

                match playlist::save_m3u(path, tracks.iter().copied()) {
                    Ok(_) => self.info(format!("Saved {} ({} tracks)", file_name(path), tracks.len())),
                    Err(e) => self.error(format!("Error: {}", e)),
                }
            }
            _ => {}
        }
    }


    /// Take the key after the question about replacing a file: `y`
    /// saves; any other key cancels.
    ///
    /// Why: saving over an existing file loses it; the listener must say
    /// so.
    ///
    /// When: by [`run`](Self::run), for the key following the question
    /// ([`overwrite`](Self::overwrite)).
    ///
    /// How: takes the pending save, then writes it ([`save_to`](Self::save_to))
    /// on `y` or `Y`, else reports `Not saved`.
    ///
    /// # Arguments
    ///
    /// * `ch` - The key, as an ncurses key code.
    fn handle_overwrite_input(&mut self, ch: i32) {
        let Some((path, action)) = self.overwrite.take() else { return };

        if ch == 'y' as i32 || ch == 'Y' as i32 {
            self.save_to(&action, &path);
        } else {
            self.info("Not saved");
        }
    }


    /// Do what the command line was opened for, with the typed text.
    ///
    /// Why: one place runs each [`CommandAction`] once its text is typed.
    ///
    /// When: on Enter at the prompt, from
    /// [`handle_command_input`](Self::handle_command_input).
    ///
    /// How: closes the command line, then by action: loads the playlist,
    /// saves the list or the selection as m3u (after asking, when the file
    /// exists and is not the one the playlist came from), inserts tracks at the
    /// cursor (the playing and selected tracks following, the sort
    /// order broken), searches, the text being remembered
    /// ([`SearchHistory`]), or filters by genre or year. An empty
    /// genre or year lifts that filter; other empty prompts cancel.
    /// Missing paths and bad years are reported.
    fn process_command(&mut self) {
        let input = self.command_buffer.trim().to_string();
        let action = self.command_action.clone();

        self.exit_command_mode();

        if input.is_empty() {
            // An empty genre or year prompt lifts that filter; the other
            // prompts just cancel.
            match action {
                CommandAction::GenreFilter => self.list.genre_filter.clear(),
                CommandAction::YearFilter => self.list.year_filter = None,
                _ => return,
            }
            self.reset_to_first_visible();
            return;
        }

        match action {
            CommandAction::LoadPlaylist => {
                let path = PathBuf::from(&input);

                if path.exists() {
                    self.load_playlist_from(&path);
                    self.reset_to_first_visible();
                    self.info(format!("Loaded {}", file_name(&path)));
                } else {
                    self.info(format!("Path not found: {}", input));
                }
            }
            CommandAction::SavePlaylist | CommandAction::SaveSelection => {
                let path = PathBuf::from(&input);
                // The file the playlist came from is the name proposed:
                // saving there is no surprise. A selection is not the
                // playlist, so it always asks.
                let own = match action {
                    CommandAction::SavePlaylist => default_save_name(self.shown, &self.list),
                    _ => None,
                };

                if needs_overwrite_confirmation(&path, own.as_deref()) {
                    self.overwrite = Some((path, action));
                } else {
                    self.save_to(&action, &path);
                }
            }
            CommandAction::InsertFile => {
                let path = PathBuf::from(&input);

                if path.exists() {
                    let new_tracks = playlist::load_playlist(&absolute(&path));
                    let insert_pos = self.list.cursor.min(self.list.tracks.len());
                    let count = new_tracks.len();

                    for (i, t) in new_tracks.into_iter().enumerate() {
                        self.list.tracks.insert(insert_pos + i, t);
                    }
                    // The playing and selected tracks after the insertion
                    // point move down by the inserted count
                    let shift = |i: usize| if i >= insert_pos { i + count } else { i };
                    self.list.current_index = self.list.current_index.map(shift);
                    self.list.selected = self.list.selected.iter().map(|&i| shift(i)).collect();
                    // Inserted tracks break any sort order
                    self.list.sort_order = SortOrder::None;
                    self.clamp_scroll();
                    self.info(format!(
                        "Inserted {} track{}", count, if count == 1 { "" } else { "s" }));
                } else {
                    self.info(format!("Path not found: {}", input));
                }
            }
            CommandAction::Search => {
                self.search_history.add(&input);
                self.list.search_query = input;
                self.list.search_mode = true;
                self.reset_to_first_visible();
                if self.visible_track_count() == 0 {
                    self.info("No track found");
                }
            }
            CommandAction::GenreFilter => {
                self.list.genre_filter = input;
                self.list.genre_exact = false;
                self.reset_to_first_visible();
                if self.visible_track_count() == 0 {
                    self.info(format!("No track with genre '{}'", self.list.genre_filter));
                }
            }
            CommandAction::YearFilter => {
                let Some(years) = parse_year_filter(&input) else {
                    self.error(format!("Not a year, range or decade: {}", input));
                    return;
                };

                self.list.year_filter = Some(years);
                self.reset_to_first_visible();
                if self.visible_track_count() == 0 {
                    let label = self.list.year_filter.as_ref().map(|f| f.label.clone());

                    self.info(format!("No track from {}", label.unwrap_or_default()));
                }
            }
            CommandAction::None => {}
        }
    }


    /// Save the playlist's session, even while a window is open or a
    /// station plays.
    ///
    /// Why: the next launch resumes where this one left off.
    ///
    /// When: by [`run`](Self::run), on `q` and on SIGINT or SIGTERM,
    /// before quitting.
    ///
    /// How: writes a [`state::State`] with [`state::save_state`]: the
    /// playlist's source, its tracks in order, the playing and selected
    /// ones by index and by path, the one played last, the position (0 when
    /// no track plays), the sort, the repeat mode, the colors, the volume, the last station
    /// and the files of the collection.
    fn save_state(&self) {
        let list = self.playlist();
        let time_position = if list.current_index.is_some() { self.time_pos } else { 0.0 };
        let mut selected_indices: Vec<usize> = list.selected.iter().copied().collect();

        selected_indices.sort();
        let path_of = |i: &usize| list.tracks.get(*i).map(|t| t.path.to_string_lossy().into_owned());
        state::save_state(&state::State {
            playlist_path: list.playlist_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            current_index: list.current_index,
            time_position: Some(time_position),
            current_track: list.current_index.as_ref().and_then(path_of),
            last_track: self.last_track.as_ref().map(|p| p.to_string_lossy().into_owned()),
            selected_tracks: Some(selected_indices.iter().filter_map(path_of).collect()),
            selected_indices,
            repeat: self.repeat,
            colors_index: self.config.colors_index,
            volume: self.volume,
            radio_station: self.last_station.as_ref().map(|p| p.to_string_lossy().into_owned()),
            sort: match list.sort_order {
                SortOrder::By(key) => Some(key),
                SortOrder::None | SortOrder::Shuffled => None,
            },
            shuffled: list.sort_order == SortOrder::Shuffled,
            tracks: Some(list.tracks.iter().map(|t| t.path.to_string_lossy().into_owned()).collect()),
            collection_files: self.collection().source.as_ref().map(|s| {
                s.files.keys().map(|p| p.to_string_lossy().into_owned()).collect()
            }),
        });
    }


    /// Draw the screen.
    ///
    /// Why: the screen shows the state of [`App`]; this gathers it for the
    /// [`Tui`], which only draws.
    ///
    /// When: by [`run`](Self::run), once at start, then at each turn of
    /// the loop.
    ///
    /// How: picks the status line: the sort menu, else the message, else
    /// the search reminder. Builds the genre list at the genre prompt, the
    /// name of the list, and what plays. Hands it all to [`Tui::draw`] as
    /// a [`View`], draws the key help over it when open, and refreshes.
    pub fn draw(&self) {
        // A message shows over the search reminder, which comes back once
        // the message is gone
        let search_hint;
        let overwrite_question;
        let cmd_line = if self.sort_menu {
            SORT_MENU
        } else if let Some((path, _)) = &self.overwrite {
            overwrite_question = format!("Overwrite {}? (y/n)", file_name(path));
            overwrite_question.as_str()
        } else if let Some(status) = &self.status {
            status.text.as_str()
        } else if self.list.search_mode && !self.list.search_query.is_empty() {
            search_hint = format!("/ {}", self.list.search_query);
            search_hint.as_str()
        } else {
            ""
        };
        let cmd_is_error = self.status.as_ref().is_some_and(|s| s.error);
        let filtered = self.filtered_indices();
        let picker: Option<Vec<(String, String)>> =
            (self.command_mode && self.command_action == CommandAction::GenreFilter).then(|| {
                self.genre_choices().into_iter()
                    .map(|(genre, count)| {
                        (genre.unwrap_or_else(|| "(all genres)".to_string()), count.to_string())
                    })
                    .collect()
            });

        // A playlist kept to its own file or directory is named after it;
        // the one following the collection goes unnamed
        let source_name = (!self.playlist_follows_collection())
            .then(|| self.playlist().source.as_ref().map(|s| file_name(&s.path)))
            .flatten();
        let playing = match (&self.radio, &self.preview) {
            (Some(station), _) => Some(Playing {
                track: station,
                position: self.station_index().unwrap_or(0),
                total: self.stations.len().max(1),
            }),
            (None, Some(track)) => {
                let tracks = &self.collection().tracks;

                Some(Playing {
                    track,
                    position: index_of(tracks, track).unwrap_or(0),
                    total: tracks.len().max(1),
                })
            }
            (None, None) => {
                let list = self.playlist();

                list.current_index
                    .and_then(|i| list.tracks.get(i).map(|t| (i, t)))
                    .map(|(i, track)| Playing { track, position: i, total: list.tracks.len() })
            }
        };

        self.tui.draw(&View {
            tracks: &self.list.tracks,
            current_index: self.shown_playing_index(),
            playing,
            cursor: self.list.cursor,
            scroll_offset: self.list.scroll_offset,
            time_pos: self.playback_time(),
            duration: self.duration,
            paused: self.paused,
            show_remaining: self.show_remaining,
            show_genre: self.show_genre,
            show_year: self.show_year,
            volume: self.volume,
            repeat: self.repeat,
            selected: &self.list.selected,
            command_line: cmd_line,
            command_is_error: cmd_is_error,
            filtered: &filtered,
            genre_filter: &self.list.genre_filter,
            year_filter: self.list.year_filter.as_ref().map(|f| f.label.as_str()),
            sort_label: self.list.sort_order.label(),
            command_mode: self.command_mode,
            command_prompt: &self.command_prompt,
            command_buffer: &self.command_buffer,
            picker: picker.as_deref(),
            picker_selected: self.genre_pick,
            spectrum: self.spectrum_on_screen()
                .then_some((&self.spectrum_bars.heights[..], &self.spectrum_bars.peaks[..])),
            radio: self.radio.is_some(),
            list_name: match self.shown {
                Shown::Playlist => source_name.as_deref(),
                Shown::Radio => Some("radio"),
                Shown::Collection => Some("collection"),
            },
            stream_title: self.stream_title.as_deref(),
        });
        if self.help_open {
            self.tui.draw_help(self.help_scroll);
        }
        refresh();
    }


    /// Run the main loop, until `q` or a signal.
    ///
    /// Why: tmms reacts both to keys and to what happens meanwhile: mpv's
    /// events, source changes, the analyzer moving.
    ///
    /// When: once, by `main`, after [`new`](Self::new).
    ///
    /// How: at each turn, saves and quits on SIGINT or SIGTERM
    /// ([`crate::INTERRUPTED`]). Drains mpv's events, moving on at the end
    /// of a track or reconnecting a stream. Fades messages, reconnects,
    /// analyzes ahead, merges the source changes, polls the position
    /// (every 200 ms) and the stream title (every [`TITLE_POLL`]). Then
    /// draws and waits for a key ([`key_timeout_ms`](Self::key_timeout_ms)
    /// outside command mode). The key goes, in this order, to a resize,
    /// the command line, the key help, the sort menu, the search, or the
    /// main dispatch below, keys not for the window shown being refused.
    pub fn run(&mut self) {
        self.draw();

        loop {
            // Check for SIGINT / SIGTERM
            if crate::INTERRUPTED.load(std::sync::atomic::Ordering::SeqCst) {
                self.save_state();
                self.player.quit();
                break;
            }

            // Poll mpv events (non-blocking drain)
            let mut end_file = false;
            while let Ok(evt) = self.player.receiver.try_recv() {
                self.handle_player_event(evt, &mut end_file);
            }
            if end_file {
                if self.radio.is_some() {
                    self.stream_ended();
                } else if self.preview.is_some() {
                    self.preview_ended();
                } else {
                    self.advance_track();
                }
            }

            self.expire_status();
            self.reconnect_when_due();
            self.analyze_ahead();

            // Merge the changes of the playlist source and of the
            // collection once they settle, whatever the list shown
            if source_changed(self.playlist_mut()) {
                self.sync_with_source();
            }
            if source_changed(self.collection_mut()) {
                self.sync_collection();
            }

            // Poll time position periodically (at most 5 times a second: the
            // analyzer extrapolates between two answers)
            if self.playing_track().is_some() && self.polled_at.elapsed() >= Duration::from_millis(200) {
                self.player.poll_time_pos();
                self.polled_at = Instant::now();
            }
            if self.radio.is_some() && self.title_polled_at.elapsed() >= TITLE_POLL
            {
                self.player.request_stream_title();
                self.title_polled_at = Instant::now();
            }

            self.update_spectrum();
            self.draw();
            if !self.command_mode {
                timeout(self.key_timeout_ms());
            }

            // Get key: wait key_timeout_ms() outside command mode, forever
            // (timeout(-1)) in command mode.
            // get_wch decodes UTF-8, so a non-ASCII character typed in the
            // command line arrives whole rather than as separate bytes.
            let Some(key) = get_wch() else {
                continue;
            };
            // Any key press acknowledges an error; a terminal resize, also
            // reported as a key, does not
            if self.status.as_ref().is_some_and(|s| s.error)
                && !matches!(key, Key::Code(KEY_RESIZE))
            {
                self.status = None;
            }

            // A terminal resize applies whatever the mode: the modes below
            // would each have to handle it, and the search and command input
            // did not
            if matches!(key, Key::Code(KEY_RESIZE)) {
                self.handle_resize();
                continue;
            }

            if self.command_mode {
                self.handle_command_input(key);
                continue;
            }

            // Elsewhere keys are matched as i32 codes. Characters from 256 on
            // bind nothing, and would collide with the KEY_* codes.
            let ch = match key {
                Key::Code(code) => code,
                Key::Char(c) if c < 256 => c as i32,
                Key::Char(_) => continue,
            };

            if self.help_open {
                self.handle_help_input(ch);
                continue;
            }

            if self.overwrite.is_some() {
                self.handle_overwrite_input(ch);
                continue;
            }

            if self.sort_menu {
                self.handle_sort_menu_input(ch);
                continue;
            }

            // The keys the search results do not take act as in the whole
            // list
            if self.list.search_mode && self.handle_search_input(ch) {
                continue;
            }

            if (self.shown == Shown::Radio && not_for_stations(ch))
                || (self.shown == Shown::Collection && not_for_the_collection(ch))
            {
                self.info("Playlist only");
                continue;
            }

            match ch {
                // q: quit
                x if x == 'q' as i32 => {
                    self.save_state();
                    self.player.quit();
                    break;
                }
                // h or ?: key help
                x if x == 'h' as i32 || x == '?' as i32 => {
                    self.help_open = true;
                    self.help_scroll = 0;
                }
                // /: search, in place of the search on, if any
                x if x == '/' as i32 => {
                    if self.list.search_mode {
                        self.end_search();
                    }
                    self.search_history.rewind();
                    self.enter_command_mode("Search: ", CommandAction::Search);
                }
                // p: in the stations, as Enter but the window stays open; in
                // the collection, as Enter; elsewhere play/pause, or when
                // nothing plays, play the track at the cursor
                x if x == 'p' as i32 => {
                    if self.shown == Shown::Radio {
                        self.pick_station(false);
                    } else if self.shown == Shown::Collection {
                        self.pick_preview();
                    } else if self.playing_track().is_some() {
                        self.toggle_pause();
                    } else if self.shown == Shown::Playlist && !self.list.tracks.is_empty() {
                        let idx = self.list.cursor.min(self.list.tracks.len() - 1);

                        self.play_track(idx);
                    }
                }
                // S: save playlist
                x if x == 'S' as i32 => {
                    let name = default_save_name(self.shown, &self.list)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();

                    self.enter_command_mode_with("Save: ", CommandAction::SavePlaylist, &name);
                }
                // W: save the selected tracks, in playlist order
                x if x == 'W' as i32 => {
                    if self.list.selected.is_empty() {
                        self.info("No selection");
                    } else {
                        self.enter_command_mode("Save selection: ", CommandAction::SaveSelection);
                    }
                }
                // L: load playlist
                x if x == 'L' as i32 => {
                    self.enter_command_mode("Load: ", CommandAction::LoadPlaylist);
                }
                // r: shuffle
                x if x == 'r' as i32 => {
                    let follow = self.cursor_follows_playing();
                    let order = playlist::randomize(&mut self.list.tracks);

                    self.follow_order(&order);
                    self.place_cursor_after_reorder(follow);
                    self.list.sort_order = SortOrder::Shuffled;
                    self.info("Playlist shuffled");
                }
                // l: cycle repeat mode
                x if x == 'l' as i32 => {
                    self.repeat = self.repeat.next();
                    self.info(match self.repeat {
                        RepeatMode::Off => "Repeat off",
                        RepeatMode::Track => "Repeat track",
                        RepeatMode::List => "Repeat playlist",
                    });
                }
                // R, c: open the window of the radio stations or of the
                // collection, or close it; Escape closes it too
                x if x == 'R' as i32 => self.toggle_window(Shown::Radio),
                x if x == 'c' as i32 => self.toggle_window(Shown::Collection),
                27 => self.show(Shown::Playlist),
                // j: jump to the playing track
                x if x == 'j' as i32 => self.jump_to_playing(),
                // J: auto-jump on / off; turned on, the cursor goes to the
                // playing track to follow it
                x if x == 'J' as i32 => {
                    self.auto_jump = !self.auto_jump;
                    self.info(if self.auto_jump { "Auto-jump on" } else { "Auto-jump off" });
                    if self.auto_jump && self.list.current_index.is_some() {
                        self.jump_to_playing();
                    }
                }
                // G: show / hide the genre column
                x if x == 'G' as i32 => {
                    self.show_genre = !self.show_genre;
                }
                // Y: show / hide the year column
                x if x == 'Y' as i32 => {
                    self.show_year = !self.show_year;
                }
                // v: show / hide the spectrum analyzer
                x if x == 'v' as i32 => {
                    self.show_spectrum = !self.show_spectrum;
                    self.clamp_scroll();
                }
                // m: toggle elapsed / remaining time
                x if x == 'm' as i32 => {
                    self.show_remaining = !self.show_remaining;
                }
                // s: sort menu, the next key picks the order
                x if x == 's' as i32 => {
                    self.sort_menu = true;
                }
                // g: filter by genre
                x if x == 'g' as i32 => {
                    self.genre_pick = 0;
                    self.enter_command_mode("Genre: ", CommandAction::GenreFilter);
                }
                // y: filter by year
                x if x == 'y' as i32 => {
                    self.enter_command_mode("Year: ", CommandAction::YearFilter);
                }
                // i: insert at cursor
                x if x == 'i' as i32 => {
                    self.enter_command_mode("Insert: ", CommandAction::InsertFile);
                }
                // + / -: volume up / down
                x if x == '+' as i32 => {
                    self.player.add_volume(VOLUME_STEP);
                }
                x if x == '-' as i32 => {
                    self.player.add_volume(-VOLUME_STEP);
                }
                // Space: toggle the cursor track's selection, then move down
                x if x == ' ' as i32 => {
                    if !self.list.selected.remove(&self.list.cursor) {
                        self.list.selected.insert(self.list.cursor);
                    }
                    self.move_cursor_down();
                }
                // a: in the collection only, add the selection, or else the
                // cursor track, to the playlist
                x if x == 'a' as i32 && self.shown == Shown::Collection => {
                    let tracks = tracks_to_add(&self.list);

                    self.add_to_playlist(&tracks);
                }
                // A: in the collection only, add all its tracks left visible
                // by the search and the filters, whatever is selected
                x if x == 'A' as i32 && self.shown == Shown::Collection => {
                    let tracks: Vec<Track> = self.filtered_indices().into_iter()
                        .map(|i| self.list.tracks[i].clone())
                        .collect();

                    self.add_to_playlist(&tracks);
                }
                // C: empty the playlist, or clear the selection of the
                // collection; capital, not to be pressed by mistake
                x if x == 'C' as i32 && self.shown == Shown::Playlist => self.clear_playlist(),
                // Del: in the playlist only, remove the selection, or else
                // the cursor track; the collection holds what is on disk
                KEY_DC if self.shown == Shown::Playlist => self.remove_from_playlist(),
                x if x == 'C' as i32 => {
                    let n = self.list.selected.len();

                    self.list.selected.clear();
                    self.info(format!("{n} selected track(s) unselected"));
                }
                // Up arrow
                KEY_UP => {
                    self.move_cursor_up();
                }
                // Down arrow
                KEY_DOWN => {
                    self.move_cursor_down();
                }
                // Page Up
                KEY_PPAGE => {
                    self.move_cursor_page_up();
                }
                // Page Down
                KEY_NPAGE => {
                    self.move_cursor_page_down();
                }
                // Home
                KEY_HOME => {
                    self.move_cursor_home();
                }
                // End
                KEY_END => {
                    self.move_cursor_end();
                }
                // Right arrow: fast forward 5s
                KEY_RIGHT => {
                    self.player.seek(5.0);
                }
                // Left arrow: rewind 5s
                KEY_LEFT => {
                    self.player.seek(-5.0);
                }
                KEY_ENTER | 10 | 13 => self.enter(),
                // n: next track, or next station while one plays
                x if x == 'n' as i32 => {
                    if self.radio.is_some() {
                        self.step_station(1);
                    } else if let Some(next) = self.next_track_index() {
                        self.play_track(next);
                    } else if self.playlist().current_index.is_none() {
                        let len = self.playlist().tracks.len();

                        if let Some(first) = (0..len).find(|&i| self.is_playable(i)) {
                            self.play_track(first);
                        }
                    }
                }
                // b: previous track, or previous station while one plays
                x if x == 'b' as i32 => {
                    if self.radio.is_some() {
                        self.step_station(-1);
                    } else if let Some(prev) = self.prev_track_index() {
                        self.play_track(prev);
                    }
                }
                _ => {}
            }
        }
    }


    /// Act on the cursor track, as Enter does in the list shown.
    ///
    /// Why: Enter does the obvious thing in each list.
    ///
    /// When: on Enter, from [`run`](Self::run), but in the search results
    /// of the playlist
    /// ([`handle_search_input`](Self::handle_search_input)).
    ///
    /// How: depending on the list shown:
    /// - in the playlist, play the track at the cursor, or pause or play it
    ///   if it is playing;
    /// - in the collection, play the track at the cursor outside the
    ///   playlist, or pause or play it if it is playing (`a` and `A` add);
    /// - in the stations, play the one at the cursor and close the window.
    fn enter(&mut self) {
        if self.list.tracks.is_empty() {
            return;
        }
        let idx = self.list.cursor.min(self.list.tracks.len() - 1);

        match self.shown {
            Shown::Playlist if self.list.current_index == Some(idx) => self.toggle_pause(),
            Shown::Playlist => self.play_track(idx),
            Shown::Collection => self.pick_preview(),
            Shown::Radio => self.pick_station(true),
        }
    }


    /// Take the new size of the terminal.
    ///
    /// Why: the layout, the scroll and the key help depend on the size.
    ///
    /// When: by [`run`](Self::run), on the resize key (`KEY_RESIZE`),
    /// whatever the mode.
    ///
    /// How: ncurses is set up again ([`crate::tui::reinit_ncurses`]),
    /// which resets the cursor and the key timeout: command input wants
    /// them back. Then the [`Tui`] takes the new size, and the list and
    /// the help are scrolled back into range.
    fn handle_resize(&mut self) {
        crate::tui::reinit_ncurses(&self.config);
        if self.command_mode {
            show_cursor(true);
            timeout(-1);
        }
        self.tui.resize();
        self.clamp_scroll();
        self.help_scroll = self.help_scroll.min(self.tui.help_max_scroll());
    }


    /// Take an event of mpv into the state.
    ///
    /// Why: mpv tells the position, the duration, the pause, the volume,
    /// the stream title and the end of files; the state follows it.
    ///
    /// When: by [`run`](Self::run), for each pending event, at each turn.
    ///
    /// How: copies each value into its field. A position may also end a
    /// reconnection ([`check_reconnected`](Self::check_reconnected)). The
    /// duration of a station is ignored. The end of a file is only flagged
    /// in `end_file`, for [`run`](Self::run) to move on once all events
    /// are drained. Connection changes and errors are shown.
    ///
    /// # Arguments
    ///
    /// * `evt` - The event.
    /// * `end_file` - Set to `true` when a track reached its end, or a
    ///   station's stream ended or failed; left alone otherwise.
    fn handle_player_event(&mut self, evt: PlayerEvent, end_file: &mut bool) {
        match evt {
            PlayerEvent::TimePos(t) => {
                self.set_time_pos(t);
                self.check_reconnected();
            }
            // A live stream has no duration: mpv gives the length of its
            // cache, which would hold the elapsed time back
            PlayerEvent::Duration(d) => {
                if self.radio.is_none() {
                    self.duration = d;
                }
            }
            PlayerEvent::PauseState(p) => {
                self.paused = p;
            }
            PlayerEvent::Volume(v) => {
                self.volume = Some(v);
            }
            PlayerEvent::StreamTitle(title) => {
                self.stream_title = title;
            }
            PlayerEvent::EndFile { reason } => {
                // A stream that fails ends too, and so does a track tried; a
                // file of the playlist that fails is passed over in silence,
                // as before
                let tried = self.radio.is_some() || self.preview.is_some();

                if reason == "eof" || (tried && reason == "error") {
                    *end_file = true;
                }
            }
            PlayerEvent::Connected => {
                self.info("mpv connected");
            }
            PlayerEvent::Disconnected => {
                self.error("mpv disconnected");
            }
            PlayerEvent::Error(msg) => {
                self.error(format!("mpv: {msg}"));
            }
        }
    }


    /// Take the key after `s`: sort by the order it names; any other key
    /// cancels.
    ///
    /// Why: `s` opens a menu ([`SORT_MENU`]), one more key picks the order.
    ///
    /// When: by [`run`](Self::run), for the key following `s`.
    ///
    /// How: closes the menu. `o` goes back to the loaded order
    /// ([`restore_loaded_order`](Self::restore_loaded_order)); `a`, `t`,
    /// `A`, `g`, `y` sort the list shown with [`playlist::sort_by`], the
    /// playing track, the selection and the cursor following.
    ///
    /// # Arguments
    ///
    /// * `ch` - The key, as an ncurses key code.
    fn handle_sort_menu_input(&mut self, ch: i32) {
        self.sort_menu = false;
        let key = match char::from_u32(ch as u32) {
            Some('a') => SortKey::Artist,
            Some('t') => SortKey::Title,
            Some('A') => SortKey::Album,
            Some('g') => SortKey::Genre,
            Some('y') => SortKey::Year,
            Some('o') => return self.restore_loaded_order(),
            _ => return,
        };
        let follow = self.cursor_follows_playing();
        let order = playlist::sort_by(&mut self.list.tracks, key);

        self.follow_order(&order);
        self.place_cursor_after_reorder(follow);
        self.list.sort_order = SortOrder::By(key);
        self.info(format!("Sorted by {}", sort_key_name(key)));
    }


    /// Undo any sort or shuffle: the playlist back in the order of its
    /// source.
    ///
    /// Why: the order of an m3u file or of a directory often means
    /// something, an album's for one.
    ///
    /// When: on `s o`, by
    /// [`handle_sort_menu_input`](Self::handle_sort_menu_input). Not for
    /// the stations: `s` is refused there.
    ///
    /// How: reads the source (file or directory) again and reorders with
    /// [`playlist::restore_order`]. Tracks the source does not list go
    /// last. The playing track, the selection and the cursor follow,
    /// unless the order did not change.
    fn restore_loaded_order(&mut self) {
        let source: Vec<PathBuf> = match &self.list.source {
            Some(source) => playlist::source_entries(&source.path)
                .into_iter().map(|(p, _)| p).collect(),
            None => Vec::new(),
        };
        let follow = self.cursor_follows_playing();
        let order = playlist::restore_order(&mut self.list.tracks, &source);

        self.list.sort_order = SortOrder::None;
        if order.iter().enumerate().all(|(new, &old)| new == old) {
            self.info("Already in the loaded order");
            return;
        }
        self.follow_order(&order);
        self.place_cursor_after_reorder(follow);
        self.info("Back to the loaded order");
    }


    /// Take a key while the help overlay is shown: scroll it or close it.
    ///
    /// Why: the help is read without leaving tmms. Playback goes on
    /// meanwhile.
    ///
    /// When: by [`run`](Self::run), for each key while
    /// [`help_open`](Self::help_open) is set.
    ///
    /// How: `h`, `?`, `q` or Escape close it; the arrows scroll it by a
    /// line, Page Up and Page Down by a page, within
    /// [`Tui::help_max_scroll`]. Other keys do nothing.
    ///
    /// # Arguments
    ///
    /// * `ch` - The key, as an ncurses key code.
    fn handle_help_input(&mut self, ch: i32) {
        let page = self.tui.help_visible_lines().max(1);
        let max = self.tui.help_max_scroll();

        match ch {
            x if x == 'h' as i32 || x == '?' as i32 || x == 'q' as i32 || x == 27 => {
                self.help_open = false;
            }
            KEY_UP => self.help_scroll = self.help_scroll.saturating_sub(1),
            KEY_DOWN => self.help_scroll = (self.help_scroll + 1).min(max),
            KEY_PPAGE => self.help_scroll = self.help_scroll.saturating_sub(page),
            KEY_NPAGE => self.help_scroll = (self.help_scroll + page).min(max),
            _ => {}
        }
    }


    /// Take a key typed at the command line.
    ///
    /// Why: the command line is a small line editor, with a genre list to
    /// pick from at the genre prompt, and the earlier searches at the
    /// search prompt.
    ///
    /// When: by [`run`](Self::run), for each key while
    /// [`command_mode`](Self::command_mode) is set.
    ///
    /// How: Escape cancels. At the genre prompt, Enter
    /// picks the highlighted genre, matched whole, and the arrows and
    /// pages move in the list ([`genre_choices`](Self::genre_choices)).
    /// At the search prompt, the up and down arrows recall the earlier
    /// searches ([`SearchHistory`]).
    /// Otherwise Enter runs the command
    /// ([`process_command`](Self::process_command)), Backspace deletes the
    /// last character, and printable characters are added.
    ///
    /// # Arguments
    ///
    /// * `key` - The key, as decoded by `get_wch`: a whole character or an
    ///   ncurses key code.
    fn handle_command_input(&mut self, key: Key) {
        match key {
            // Escape: cancel
            Key::Char(27) => self.exit_command_mode(),
            // Enter on the genre list: filter by the highlighted genre
            Key::Code(KEY_ENTER) | Key::Char(10 | 13)
                if self.command_action == CommandAction::GenreFilter
                    && !self.genre_choices().is_empty() =>
            {
                let choices = self.genre_choices();
                let (genre, _) = &choices[self.genre_pick.min(choices.len() - 1)];

                self.list.genre_filter = genre.clone().unwrap_or_default();
                self.list.genre_exact = true;
                self.exit_command_mode();
                self.reset_to_first_visible();
            }
            // Moving in the genre list
            Key::Code(code @ (KEY_UP | KEY_DOWN | KEY_PPAGE | KEY_NPAGE))
                if self.command_action == CommandAction::GenreFilter =>
            {
                let last = self.genre_choices().len().saturating_sub(1);
                let page = self.playlist_height().max(1);

                self.genre_pick = match code {
                    KEY_UP => self.genre_pick.saturating_sub(1),
                    KEY_DOWN => self.genre_pick + 1,
                    KEY_PPAGE => self.genre_pick.saturating_sub(page),
                    _ => self.genre_pick + page,
                }
                .min(last);
            }
            // Recalling the earlier searches
            Key::Code(code @ (KEY_UP | KEY_DOWN))
                if self.command_action == CommandAction::Search =>
            {
                let recalled = if code == KEY_UP {
                    self.search_history.older(&self.command_buffer)
                } else {
                    self.search_history.newer()
                };

                if let Some(query) = recalled {
                    self.command_buffer = query;
                }
            }
            // Enter: execute
            Key::Code(KEY_ENTER) | Key::Char(10 | 13) => self.process_command(),
            // Backspace
            Key::Code(KEY_BACKSPACE) | Key::Char(127 | 8) => {
                self.command_buffer.pop();
                self.genre_pick = 0;
            }
            // Regular character
            Key::Char(c) if c >= 32 => {
                if let Some(ch) = char::from_u32(c) {
                    self.command_buffer.push(ch);
                    self.genre_pick = 0;
                }
            }
            _ => {}
        }
    }


    /// Take a key while the search results are shown, if it means something
    /// else there than in the whole list.
    ///
    /// Why: the results are played, selected and added as the list is;
    /// only leaving them is theirs.
    ///
    /// When: by [`run`](Self::run), for each key while `search_mode` is on
    /// and the command line is closed, before its main dispatch.
    ///
    /// How: Escape and `q` end the search ([`end_search`](Self::end_search)).
    /// Enter in the playlist plays the cursor track and ends the search;
    /// in the collection it is left to [`enter`](Self::enter), the search
    /// going on, to try or add more. Without results, the keys acting on
    /// the cursor track are refused: that track is hidden.
    ///
    /// # Arguments
    ///
    /// * `ch` - The key, as an ncurses key code.
    ///
    /// # Returns
    ///
    /// `true` when the key was taken; `false` when it acts as in the whole
    /// list.
    fn handle_search_input(&mut self, ch: i32) -> bool {
        let is = |c: char| ch == c as i32;
        let enter = matches!(ch, KEY_ENTER | 10 | 13);
        // p only pauses in the playlist while something plays
        let p_plays = self.shown != Shown::Playlist || self.playing_track().is_none();

        if ch == 27 || is('q') {
            self.end_search();
        } else if self.visible_track_count() == 0
            && (enter || ch == KEY_DC || is(' ') || is('a') || is('A') || (is('p') && p_plays))
        {
            self.info("No track found");
        } else if enter && self.shown == Shown::Playlist {
            self.play_track(self.list.cursor);
            self.end_search();
        } else {
            return false;
        }
        true
    }
}


/// Find the playing track and the selected ones of the `saved` session,
/// among `tracks`.
///
/// Why: tracks may have left the playlist, or joined it, meanwhile; the
/// saved positions alone would point at other tracks.
///
/// When: by [`App::restore_tracks`], at startup.
///
/// How: found by path; a path listed twice gives its first track. State
/// files written before paths were saved give positions, kept if still
/// in the list.
///
/// # Arguments
///
/// * `tracks` - The reloaded playlist.
/// * `saved` - The state of the last session.
///
/// # Returns
///
/// The index in `tracks` of the playing track (`None`: none, or gone),
/// and the indices of the selected ones still there.
fn saved_tracks(tracks: &[Track], saved: &state::State) -> (Option<usize>, HashSet<usize>) {
    // The first track of each path, a playlist listing one twice
    let positions: HashMap<&Path, usize> = tracks.iter().enumerate().rev()
        .map(|(i, t)| (t.path.as_path(), i))
        .collect();
    let find = |path: &String| positions.get(Path::new(path)).copied();
    let in_list = |&i: &usize| i < tracks.len();
    let current = match &saved.current_track {
        Some(path) => find(path),
        None => saved.current_index.filter(in_list),
    };
    let selected = match &saved.selected_tracks {
        Some(paths) => paths.iter().filter_map(find).collect(),
        None => saved.selected_indices.iter().copied().filter(in_list).collect(),
    };

    (current, selected)
}


/// Find the track the cursor lands on at startup.
///
/// Why: a station or a track of the collection stops the playlist's track;
/// the user still finds their place in the playlist at the next launch.
///
/// When: by [`App::resume_session`], at startup.
///
/// How: the playing track, or else the first one at the path `last`.
///
/// # Arguments
///
/// * `tracks` - The reloaded playlist.
/// * `current` - Index in `tracks` of the playing track, if any.
/// * `last` - Path of the playlist's track played last, if known.
///
/// # Returns
///
/// Its index in `tracks`; `None` when nothing was played, or when the track
/// left the playlist.
fn startup_cursor(tracks: &[Track], current: Option<usize>, last: Option<&Path>) -> Option<usize> {
    current.or_else(|| tracks.iter().position(|t| Some(t.path.as_path()) == last))
}


/// Rebuild the playlist of the last session, in the order it showed.
///
/// Why: a sorted, shuffled or hand-made playlist comes back as it was,
/// while its source may have changed meanwhile.
///
/// When: by [`App::resume_session`], at startup, when the state file
/// saved the tracks.
///
/// How: from the `loaded` tracks of its source read again:
/// - saved tracks are taken from `loaded` by path; those it does not list
///   (inserted from elsewhere) are read with `read`, if their file is
///   still there or they are streams, each once;
/// - tracks of `loaded` not saved, new in the source, go last, sorted by
///   `new_key` among themselves.
///
/// Saved tracks whose file is gone are dropped; a path saved twice comes
/// back twice.
///
/// # Arguments
///
/// * `loaded` - Tracks of the source, read again.
/// * `saved` - Paths of the tracks of the last session, in their order.
/// * `new_key` - Order of the new tracks among themselves.
/// * `read` - Reads the tags of entries; [`playlist::load_entries`],
///   replaced in tests.
///
/// # Returns
///
/// The playlist: saved tracks in their order, then the new ones.
fn in_saved_order(
    loaded: Vec<Track>,
    saved: &[String],
    new_key: SortKey,
    read: impl FnOnce(Vec<playlist::Entry>) -> Vec<Track>,
) -> Vec<Track> {
    let saved_paths: HashSet<&Path> = saved.iter().map(Path::new).collect();
    let mut by_path: HashMap<PathBuf, Track> =
        loaded.iter().map(|t| (t.path.clone(), t.clone())).collect();
    let mut seen = HashSet::new();
    let elsewhere: Vec<playlist::Entry> = saved.iter()
        .map(PathBuf::from)
        .filter(|p| !by_path.contains_key(p) && (p.exists() || playlist::is_stream(p)))
        .filter(|p| seen.insert(p.clone()))
        .map(|p| (p, None))
        .collect();

    for track in read(elsewhere) {
        by_path.insert(track.path.clone(), track);
    }
    let mut tracks: Vec<Track> = saved.iter()
        .filter_map(|p| by_path.get(Path::new(p)).cloned())
        .collect();

    let new = loaded.into_iter().filter(|t| !saved_paths.contains(t.path.as_path())).collect();

    playlist::append_sorted(&mut tracks, new, new_key);
    tracks
}


/// Tell whether a key is refused in the stations.
///
/// Why: the stations are only there to pick one: order, selection,
/// loading, saving, inserting, year filter make no sense there.
///
/// When: by [`App::run`], for each key while the stations are shown.
///
/// How: checks `ch` against `r`, `s`, `i`, `S`, `W`, `L`, `C`, `y` and
/// Space.
///
/// # Arguments
///
/// * `ch` - The key, as an ncurses key code.
///
/// # Returns
///
/// `true` when the key is refused ("Playlist only").
fn not_for_stations(ch: i32) -> bool {
    char::from_u32(ch as u32).is_some_and(|c| "rsiSWLCy ".contains(c))
}


/// Tell whether a key is refused in the collection.
///
/// Why: the collection stays sorted and holds what is stored: shuffling,
/// inserting, loading make no sense there.
///
/// When: by [`App::run`], for each key while the collection is shown.
///
/// How: checks `ch` against `r`, `i` and `L`.
///
/// # Arguments
///
/// * `ch` - The key, as an ncurses key code.
///
/// # Returns
///
/// `true` when the key is refused ("Playlist only").
fn not_for_the_collection(ch: i32) -> bool {
    char::from_u32(ch as u32).is_some_and(|c| "riL".contains(c))
}


/// Give the name to propose when saving the list shown.
///
/// Why: a playlist loaded from an m3u file is saved back to it, unless the
/// listener types another name.
///
/// When: by [`App::run`] on `S`, and by [`App::process_command`] to tell
/// that file from another.
///
/// How: the absolute path `list` was loaded from, when the playlist is
/// shown and that path is an `.m3u` file. A directory, a single track, the
/// collection and an emptied list have none.
///
/// # Arguments
///
/// * `shown` - Which list `list` is.
/// * `list` - The list shown.
///
/// # Returns
///
/// The path of the m3u file; `None` when there is nothing to propose.
fn default_save_name(shown: Shown, list: &ListState) -> Option<PathBuf> {
    if shown != Shown::Playlist {
        return None;
    }
    list.playlist_path.clone()
        .filter(|p| p.extension().is_some_and(|e| e == "m3u"))
}


/// Tell whether saving to `path` must be confirmed.
///
/// Why: saving replaces a file, whose content is lost.
///
/// When: by [`App::process_command`], once the name is typed.
///
/// How: an existing `path` needs it, except the file the playlist came
/// from (`own`), compared as absolute paths.
///
/// # Arguments
///
/// * `path` - The file to write, as typed.
/// * `own` - The file proposed, when there is one.
///
/// # Returns
///
/// `true` when the file exists and is not `own`.
fn needs_overwrite_confirmation(path: &Path, own: Option<&Path>) -> bool {
    path.exists() && !own.is_some_and(|o| o == absolute(path))
}


/// Find where `playing` is in `tracks`.
///
/// Why: a track tried is a copy of the collection's track; its place gives
/// the row to mark and the rank to show.
///
/// When: by [`App::shown_playing_index`] and [`App::draw`].
///
/// How: compares the paths.
///
/// # Arguments
///
/// * `tracks` - The list to look in.
/// * `playing` - The track to find.
///
/// # Returns
///
/// Its index in `tracks`; `None` when it is not listed.
fn index_of(tracks: &[Track], playing: &Track) -> Option<usize> {
    tracks.iter().position(|t| t.path == playing.path)
}


/// Make `path` absolute.
///
/// Why: the session saves the playlist's path, and the next launch may
/// start from another directory; the collection and the playlist are
/// also compared by path.
///
/// When: by [`App::new`], [`App::load_playlist_from`],
/// [`App::load_collection`] and [`App::process_command`] (`i`).
///
/// How: `path` from the root: relative to the current directory if it is
/// relative, without its `.` components. Symbolic links are not resolved,
/// so the tracks keep the paths of the playlist source.
///
/// # Arguments
///
/// * `path` - Relative or absolute path.
///
/// # Returns
///
/// The absolute path; `path` as given, without its `.` components, when
/// the current directory cannot be read.
fn absolute(path: &Path) -> PathBuf {
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |dir| dir.join(path))
    };

    full.components().collect()
}


/// Give the tracks `a` or Enter adds from `list`.
///
/// Why: in the collection, a selection is added whole, else the track at
/// hand.
///
/// When: by [`App::run`] on `a`, and by [`App::enter`], in the
/// collection.
///
/// How: the selected ones, in its order, or the one at the cursor when
/// none is selected.
///
/// # Arguments
///
/// * `list` - The collection, as shown.
///
/// # Returns
///
/// The tracks to add; empty when the list is.
fn tracks_to_add(list: &ListState) -> Vec<Track> {
    if list.selected.is_empty() {
        return list.tracks.get(list.cursor).cloned().into_iter().collect();
    }

    list.tracks.iter()
        .enumerate()
        .filter(|(i, _)| list.selected.contains(i))
        .map(|(_, t)| t.clone())
        .collect()
}


/// Tell whether a playlist loaded from `source` follows the collection
/// loaded from `collection`, taking its new tracks.
///
/// Why: new files stored in the collection belong in the playlist made
/// from it, not in a playlist of its own.
///
/// When: by [`App::playlist_follows_collection`].
///
/// How: only when loaded from it. A playlist loaded from a file or another
/// directory keeps to its own source; one without source (emptied, then
/// filled by hand) only holds the tracks picked.
///
/// # Arguments
///
/// * `source` - Source of the playlist; `None` when it has none.
/// * `collection` - Source of the collection; `None` when none is set.
///
/// # Returns
///
/// `true` when the playlist has the collection's source.
fn follows_collection(source: Option<&Path>, collection: Option<&Path>) -> bool {
    source.is_some() && source == collection
}


/// Find the station `step` places from the `playing` one.
///
/// Why: `n` and `b` zap through the stations, round the list.
///
/// When: by [`App::step_station`].
///
/// How: position among `stations` of the one `step` places from the
/// `playing` one, round the list; the first one when the playing one is
/// no longer listed.
///
/// # Arguments
///
/// * `stations` - The stations, as last read.
/// * `playing` - URL of the playing station.
/// * `step` - Places to move: 1 for the next one, -1 for the previous one.
///
/// # Returns
///
/// Its index in `stations`; `None` when there is no station.
fn next_station(stations: &[Track], playing: &Path, step: isize) -> Option<usize> {
    if stations.is_empty() {
        return None;
    }
    let Some(current) = stations.iter().position(|t| t.path == playing) else {
        return Some(0);
    };
    let len = stations.len() as isize;

    Some((current as isize + step).rem_euclid(len) as usize)
}


/// Tell whether the playlist of the last session is resumed from its saved
/// tracks alone.
///
/// Why: a playlist emptied with C, then filled from the collection, has
/// no source to read again; only its saved tracks hold it.
///
/// When: by [`App::new`], at startup.
///
/// How: no path given, and the playlist had no source, its tracks being
/// saved. State files written before 3.0 have no tracks: the collection
/// is loaded then.
///
/// # Arguments
///
/// * `path_given` - Whether a path was given on the command line.
/// * `saved` - The state of the last session.
///
/// # Returns
///
/// `true` when the saved tracks alone make the playlist.
fn resumes_without_source(path_given: bool, saved: &state::State) -> bool {
    !path_given && saved.playlist_path.is_none() && saved.tracks.is_some()
}


/// Choose the playlist to load at startup, and whether to resume the last
/// session in it.
///
/// Why: a path given on the command line wins, but the session is still
/// resumed when it is the session's own playlist.
///
/// When: by [`App::new`], at startup.
///
/// How: the path `given` on the command line, resumed if it is the
/// session's; else the `session` one, resumed.
///
/// # Arguments
///
/// * `given` - Absolute path given on the command line, if any.
/// * `session` - Absolute path of the last session's playlist, if it
///   still exists.
///
/// # Returns
///
/// The path to load, and whether to resume the session in it; `None`
/// when there is neither, the collection being loaded then.
fn startup_playlist(given: Option<PathBuf>, session: Option<PathBuf>) -> Option<(PathBuf, bool)> {
    match given {
        Some(path) => {
            let resume = session.as_ref() == Some(&path);

            Some((path, resume))
        }
        None => session.map(|path| (path, true)),
    }
}


/// Give the last component of `path`, for messages.
///
/// Why: messages and the bottom border name a file, not its whole path.
///
/// When: by [`App::process_command`] ("Loaded …", "Saved …") and
/// [`App::draw`] (name of the playlist's source).
///
/// How: the file name of `path`, or the whole path if it has none (such
/// as "/").
///
/// # Arguments
///
/// * `path` - The path to name.
///
/// # Returns
///
/// The name, non-UTF-8 bytes replaced.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}


/// Move a playback position known some time ago on to now.
///
/// Why: mpv gives the position at most 5 times a second; in between, it
/// is guessed, so that the time and the analyzer move smoothly.
///
/// When: by [`App::playback_time`].
///
/// How: `time` seconds known `since` ago, moved on by the elapsed time
/// while `playing`, without going past the track's `duration` (when
/// known). A position that is not a finite number is kept as is.
///
/// # Arguments
///
/// * `time` - Position last known, in seconds.
/// * `since` - Time elapsed since it was known.
/// * `playing` - Whether sound plays; paused, the position stays.
/// * `duration` - Length of the track, in seconds; 0 or less: unknown.
///
/// # Returns
///
/// The position now, in seconds.
fn extrapolate(time: f64, since: Duration, playing: bool, duration: f64) -> f64 {
    if !playing || !time.is_finite() {
        return time;
    }
    let now = time + since.as_secs_f64();
    if duration > 0.0 { now.min(duration) } else { now }
}


#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn extrapolation_moves_on_while_playing() {
        let half = Duration::from_millis(500);

        assert_eq!(extrapolate(10.0, half, true, 60.0), 10.5);
        assert_eq!(extrapolate(10.0, half, false, 60.0), 10.0, "paused");
        assert_eq!(extrapolate(59.8, half, true, 60.0), 60.0, "past the end");
        assert_eq!(extrapolate(10.0, half, true, 0.0), 10.5, "unknown duration");
        assert!(extrapolate(f64::NAN, half, true, 60.0).is_nan());
    }


    /// Build a track of `path` with empty tags.
    fn track(path: &str) -> Track {
        Track {
            path: PathBuf::from(path),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            genre: String::new(),
            year: None,
            track_number: None,
            duration_secs: 0.0,
        }
    }


    #[test]
    fn saved_tracks_are_found_by_path() {
        // Sorted when saved, reloaded in the order of the source
        let tracks = [track("/m/a.flac"), track("/m/b.flac"), track("/m/c.flac")];
        let saved = state::State {
            current_index: Some(0),
            current_track: Some("/m/c.flac".to_string()),
            selected_indices: vec![0, 2],
            selected_tracks: Some(vec!["/m/b.flac".to_string(), "/m/gone.flac".to_string()]),
            ..Default::default()
        };
        let (current, selected) = saved_tracks(&tracks, &saved);

        assert_eq!(current, Some(2));
        assert_eq!(selected, HashSet::from([1]), "gone tracks are dropped");
        // The playing track's file is gone
        let gone = state::State { current_track: Some("/m/gone.flac".to_string()), ..saved };
        assert_eq!(saved_tracks(&tracks, &gone).0, None);
    }


    #[test]
    fn the_cursor_comes_back_on_the_track_played_last() {
        let tracks = [track("/m/a.flac"), track("/m/b.flac"), track("/m/c.flac")];
        let last = Some(Path::new("/m/c.flac"));

        assert_eq!(startup_cursor(&tracks, Some(1), last), Some(1), "the playing track first");
        assert_eq!(startup_cursor(&tracks, None, last), Some(2), "the collection played since");
        assert_eq!(startup_cursor(&tracks, None, Some(Path::new("/m/gone.flac"))), None);
        assert_eq!(startup_cursor(&tracks, None, None), None);
    }


    #[test]
    fn older_state_files_give_positions() {
        let tracks = [track("/m/a.flac"), track("/m/b.flac")];
        let saved = state::State {
            current_index: Some(1),
            selected_indices: vec![0, 5],
            ..Default::default()
        };
        let (current, selected) = saved_tracks(&tracks, &saved);

        assert_eq!(current, Some(1));
        assert_eq!(selected, HashSet::from([0]), "positions beyond the list are dropped");
        let beyond = state::State { current_index: Some(7), ..saved };
        assert_eq!(saved_tracks(&tracks, &beyond).0, None);
    }


    #[test]
    fn playlist_paths_are_made_absolute() {
        let cwd = std::env::current_dir().unwrap();

        assert_eq!(absolute(Path::new("pl.m3u")), cwd.join("pl.m3u"));
        assert_eq!(absolute(Path::new("./m/pl.m3u")), cwd.join("m/pl.m3u"));
        assert_eq!(absolute(Path::new("/m/./pl.m3u")), PathBuf::from("/m/pl.m3u"));
        assert_eq!(absolute(Path::new("/m/")), PathBuf::from("/m"), "trailing slash");
    }


    #[test]
    fn given_playlist_resumes_the_session_if_it_is_its() {
        let (pl, other) = (PathBuf::from("/m/pl.m3u"), PathBuf::from("/m/other.m3u"));

        assert_eq!(startup_playlist(Some(pl.clone()), Some(pl.clone())), Some((pl.clone(), true)));
        assert_eq!(startup_playlist(Some(other.clone()), Some(pl.clone())), Some((other.clone(), false)));
        assert_eq!(startup_playlist(Some(other.clone()), None), Some((other, false)));
        assert_eq!(startup_playlist(None, Some(pl.clone())), Some((pl, true)));
        assert_eq!(startup_playlist(None, None), None);
    }


    #[test]
    fn a_playlist_without_source_is_resumed_from_its_tracks() {
        let alone = state::State { tracks: Some(vec!["/m/a".to_string()]), ..Default::default() };
        let sourced = state::State {
            playlist_path: Some("/m".to_string()),
            tracks: Some(vec!["/m/a".to_string()]),
            ..Default::default()
        };
        let older = state::State::default();

        assert!(resumes_without_source(false, &alone));
        assert!(resumes_without_source(false, &state::State { tracks: Some(Vec::new()),
                                                              ..Default::default() }), "emptied");
        assert!(!resumes_without_source(true, &alone), "a path is given");
        assert!(!resumes_without_source(false, &sourced), "its source is loaded");
        assert!(!resumes_without_source(false, &older), "before 3.0: the collection");
    }


    #[test]
    fn removed_tracks_leave_the_others_followed() {
        let mut list = list_of(&["/m/a", "/m/b", "/m/c", "/m/d"]);

        list.current_index = Some(3);
        list.selected = HashSet::from([2]);
        list.cursor = 1;
        assert!(!list.remove(&HashSet::from([0, 1])));
        assert_eq!(paths_of(&list), ["/m/c", "/m/d"]);
        assert_eq!(list.current_index, Some(1), "the playing track followed");
        assert_eq!(list.selected, HashSet::from([0]), "the selection followed");
        assert_eq!(list.cursor, 0, "on the track that followed");
        assert!(list.remove(&HashSet::from([1])), "the playing track went");
        assert_eq!(list.current_index, None);
        assert_eq!(list.cursor, 0);
        assert!(!list.remove(&HashSet::from([0])));
        assert!(list.tracks.is_empty());
        assert_eq!(list.cursor, 0, "an empty list");
    }


    #[test]
    fn an_emptied_list_keeps_its_filters_only() {
        let mut list = list_of(&["/m/a", "/m/b"]);

        list.current_index = Some(1);
        list.selected = HashSet::from([0]);
        list.cursor = 1;
        list.sort_order = SortOrder::Shuffled;
        list.genre_filter = "rock".to_string();
        list.playlist_path = Some(PathBuf::from("/m"));
        list.source = Some(SourceState { path: PathBuf::from("/m"), files: HashMap::new(),
                                         watcher: None });
        list.clear();
        assert!(list.tracks.is_empty() && list.selected.is_empty());
        assert_eq!((list.current_index, list.cursor), (None, 0));
        assert_eq!(list.sort_order, SortOrder::None);
        assert!(list.playlist_path.is_none() && list.source.is_none(), "cut from its source");
        assert_eq!(list.genre_filter, "rock");
    }


    #[test]
    fn reconnection_waits_longer_each_time() {
        let delays: Vec<Duration> = (0..).map_while(reconnect_delay).collect();

        assert_eq!(delays.len(), 3);
        assert!(delays.windows(2).all(|w| w[0] < w[1]));
    }


    #[test]
    fn the_stations_are_only_there_to_pick_one() {
        for key in ['r', 's', ' ', 'i', 'S', 'W', 'L', 'C', 'y'] {
            assert!(not_for_stations(key as i32), "{key}");
        }
        for key in [KEY_UP, KEY_DOWN, KEY_ENTER, 10, 27, KEY_LEFT, KEY_RIGHT] {
            assert!(!not_for_stations(key), "{key}");
        }
        // What plays is driven from anywhere
        for key in ['p', 'n', 'b', 'l', 'm', 'Y', 'R', 'c', 'q', '/', 'g', '+', 'j'] {
            assert!(!not_for_stations(key as i32), "{key}");
        }
    }


    #[test]
    fn a_adds_the_selection_or_the_cursor_track() {
        let mut collection = list_of(&["/m/a", "/m/b", "/m/c"]);

        collection.cursor = 1;
        assert_eq!(paths_of(&ListState { tracks: tracks_to_add(&collection),
                                         ..ListState::default() }), ["/m/b"]);
        collection.selected = HashSet::from([2, 0]);
        assert_eq!(paths_of(&ListState { tracks: tracks_to_add(&collection),
                                         ..ListState::default() }), ["/m/a", "/m/c"],
                   "in its order");
        assert!(tracks_to_add(&ListState::default()).is_empty(), "nothing to add");
    }


    #[test]
    fn only_the_playlist_of_the_collection_follows_it() {
        let music = Some(Path::new("/m"));

        assert!(follows_collection(Some(Path::new("/m")), music), "loaded from it");
        assert!(!follows_collection(None, music), "emptied, then filled by hand");
        assert!(!follows_collection(None, None), "neither source nor collection");
        assert!(!follows_collection(Some(Path::new("/m/list.m3u")), music), "a file");
        assert!(!follows_collection(Some(Path::new("/m/Jazz")), music), "another directory");
        assert!(!follows_collection(Some(Path::new("/m")), None), "no collection");
    }


    #[test]
    fn an_m3u_playlist_proposes_its_own_name() {
        let mut list = ListState::default();

        assert_eq!(default_save_name(Shown::Playlist, &list), None, "nothing loaded");
        list.playlist_path = Some(PathBuf::from("/m/mine.m3u"));
        assert_eq!(default_save_name(Shown::Playlist, &list), Some(PathBuf::from("/m/mine.m3u")));
        assert_eq!(default_save_name(Shown::Collection, &list), None, "the collection");
        list.playlist_path = Some(PathBuf::from("/m/albums"));
        assert_eq!(default_save_name(Shown::Playlist, &list), None, "a directory");
    }


    #[test]
    fn only_another_existing_file_is_confirmed() {
        let dir = std::env::temp_dir().join(format!("tmms-overwrite-{}", std::process::id()));
        let mine = dir.join("mine.m3u");
        let other = dir.join("other.m3u");

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&mine, "#EXTM3U\n").unwrap();
        std::fs::write(&other, "#EXTM3U\n").unwrap();

        assert!(!needs_overwrite_confirmation(&mine, Some(&mine)), "its own file");
        assert!(needs_overwrite_confirmation(&other, Some(&mine)), "another one");
        assert!(needs_overwrite_confirmation(&mine, None), "no name proposed");
        assert!(!needs_overwrite_confirmation(&dir.join("new.m3u"), None), "a free name");
        std::fs::remove_dir_all(&dir).unwrap();
    }


    #[test]
    fn the_track_tried_is_found_by_its_path() {
        let tracks = [track("/m/a.mp3"), track("/m/b.mp3"), track("/m/c.mp3")];

        assert_eq!(index_of(&tracks, &track("/m/b.mp3")), Some(1));
        assert_eq!(index_of(&tracks, &track("/m/gone.mp3")), None);
        assert_eq!(index_of(&[], &track("/m/a.mp3")), None);
    }


    #[test]
    fn stations_go_round() {
        let stations = [track("https://a"), track("https://b"), track("https://c")];
        let next = |playing: &str, step| next_station(&stations, Path::new(playing), step);

        assert_eq!(next("https://a", 1), Some(1));
        assert_eq!(next("https://c", 1), Some(0), "after the last, the first");
        assert_eq!(next("https://a", -1), Some(2), "before the first, the last");
        assert_eq!(next("https://gone", 1), Some(0), "no longer listed");
        assert_eq!(next_station(&[], Path::new("https://a"), 1), None);
    }


    #[test]
    fn the_playlist_keeps_its_order_as_tracks_join_or_leave() {
        let artist = |path: &str, name: &str| Track { artist: name.to_string(), ..track(path) };
        let mut playlist = list_of(&["/m/c", "/m/a", "/m/d", "/m/b"]);

        playlist.sort_order = SortOrder::By(SortKey::Artist);
        playlist.append_new(&[artist("/m/z", "Zz Top"), artist("/m/e", "Europe")]);
        playlist.merge_changes(&changes(&["/m/d"], &[], &[]));
        assert_eq!(paths_of(&playlist), ["/m/c", "/m/a", "/m/b", "/m/e", "/m/z"],
                   "the tracks there do not move, new ones go last, sorted");
    }


    #[test]
    fn the_collection_stays_sorted_and_whole() {
        for key in ['r', 'i', 'L'] {
            assert!(not_for_the_collection(key as i32), "{key}");
        }
        for key in ['s', ' ', 'C', 'S', 'W', 'c', 'R', 'p', 'n', 'l', '/', 'g', 'y'] {
            assert!(!not_for_the_collection(key as i32), "{key}");
        }
    }


    #[test]
    fn earlier_searches_are_recalled() {
        let mut history = SearchHistory::default();

        assert_eq!(history.older("typed"), None, "no search yet");
        assert_eq!(history.newer(), None);
        for query in ["abba", "blur", "cure", "abba"] {
            history.add(query);
        }
        assert_eq!(history.newer(), None, "nothing after the latest");
        assert_eq!(history.older("typed").as_deref(), Some("abba"));
        assert_eq!(history.older("abba").as_deref(), Some("cure"));
        assert_eq!(history.older("cure").as_deref(), Some("blur"), "abba appears once");
        assert_eq!(history.older("blur"), None, "the oldest");
        assert_eq!(history.newer().as_deref(), Some("cure"));
        assert_eq!(history.newer().as_deref(), Some("abba"));
        assert_eq!(history.newer().as_deref(), Some("typed"), "the text set aside");
        assert_eq!(history.newer(), None);
    }


    #[test]
    fn the_oldest_searches_are_forgotten() {
        let mut history = SearchHistory::default();

        for i in 0..=SEARCH_HISTORY_MAX {
            history.add(&i.to_string());
        }
        assert_eq!(history.queries.len(), SEARCH_HISTORY_MAX);
        assert_eq!(history.queries[0], "1");
    }


    /// Build a list of untagged tracks of `paths`.
    fn list_of(paths: &[&str]) -> ListState {
        ListState { tracks: paths.iter().map(|p| track(p)).collect(), ..ListState::default() }
    }


    /// Give the paths of the tracks of `list`, in order.
    fn paths_of(list: &ListState) -> Vec<String> {
        list.tracks.iter().map(|t| t.path.to_string_lossy().into_owned()).collect()
    }


    /// Build the changes of a source, its files left empty.
    fn changes(removed: &[&str], modified: &[Track], added: &[Track]) -> SourceChanges {
        SourceChanges {
            files: HashMap::new(),
            removed: removed.iter().map(PathBuf::from).collect(),
            modified: modified.iter().map(|t| (t.path.clone(), t.clone())).collect(),
            added: added.to_vec(),
        }
    }


    #[test]
    fn new_tracks_are_not_listed_twice() {
        let artist = |path: &str, name: &str| Track { artist: name.to_string(), ..track(path) };
        let mut list = list_of(&["/m/b", "/m/a"]);

        list.sort_order = SortOrder::Shuffled;
        let added = list.append_new(&[artist("/m/z", "Zz Top"), artist("/m/a", ""),
                                      artist("/m/e", "Europe"), artist("/m/z", "Zz Top")]);

        assert_eq!(added, 2);
        assert_eq!(paths_of(&list), ["/m/b", "/m/a", "/m/e", "/m/z"], "by artist, shuffled");
    }


    #[test]
    fn source_changes_follow_the_playing_track_and_the_cursor() {
        let mut list = list_of(&["/m/a", "/m/b", "/m/c", "/m/d"]);
        let retagged = Track { title: "New".to_string(), ..track("/m/d") };

        list.current_index = Some(2);
        list.selected = HashSet::from([0, 3]);
        list.cursor = 3;
        let dropped = list.merge_changes(&changes(&["/m/a", "/m/gone"], &[retagged], &[]));

        assert!(!dropped);
        assert_eq!(paths_of(&list), ["/m/b", "/m/c", "/m/d"]);
        assert_eq!(list.current_index, Some(1));
        assert_eq!(list.selected, HashSet::from([2]));
        assert_eq!(list.cursor, 2);
        assert_eq!(list.tracks[2].title, "New", "read again");
        assert!(list.merge_changes(&changes(&["/m/c"], &[], &[])), "the playing track is gone");
        assert_eq!(list.current_index, None);
    }


    #[test]
    fn a_sorted_list_is_sorted_again() {
        let titled = |path: &str, title: &str| Track { title: title.to_string(), ..track(path) };
        let mut list = ListState {
            tracks: vec![titled("/m/b", "B"), titled("/m/c", "C"), titled("/m/a", "A")],
            sort_order: SortOrder::By(SortKey::Title),
            current_index: Some(1),
            cursor: 2,
            ..ListState::default()
        };

        list.sort_again();
        assert_eq!(paths_of(&list), ["/m/a", "/m/b", "/m/c"]);
        assert_eq!((list.current_index, list.cursor), (Some(2), 0), "following the tracks");
    }


    #[test]
    fn source_changes_are_found_on_disk() {
        let dir = std::env::temp_dir().join(format!("tmms-source-changes-{}", std::process::id()));
        let file = |name: &str| dir.join(name);

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(file("a.mp3"), b"").unwrap();
        std::fs::write(file("b.mp3"), b"").unwrap();
        let source = SourceState {
            path: dir.clone(),
            files: source_files(&playlist::source_entries(&dir)),
            watcher: None,
        };
        let unchanged = source_changes(&source).unwrap();

        std::fs::remove_file(file("a.mp3")).unwrap();
        std::fs::write(file("c.mp3"), b"").unwrap();
        let changed = source_changes(&source).unwrap();

        std::fs::remove_dir_all(&dir).unwrap();
        assert!(unchanged.is_empty());
        assert_eq!(changed.removed, HashSet::from([file("a.mp3")]));
        assert_eq!(changed.added.iter().map(|t| t.path.clone()).collect::<Vec<_>>(), [file("c.mp3")]);
        assert!(changed.modified.is_empty());
        assert_eq!(changed.summary(1), "+1 \u{2212}1");
        assert!(source_changes(&source).is_none(), "the source is gone");
    }


    #[test]
    fn files_stored_meanwhile_are_unknown() {
        let tracks = [track("/m/a"), track("/m/new"), track("/m/b")];
        let known = ["/m/a".to_string(), "/m/b".to_string(), "/m/gone".to_string()];

        assert_eq!(paths_of(&ListState { tracks: unknown_tracks(&tracks, &known),
                                         ..ListState::default() }), ["/m/new"]);
    }


    #[test]
    fn collection_files_are_saved() {
        let state = state::State {
            collection_files: Some(vec!["/m/a".to_string()]),
            ..Default::default()
        };
        let read: state::State = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();

        assert_eq!(read.collection_files, state.collection_files);
        let older: state::State = serde_json::from_str(r#"{"selected_indices": []}"#).unwrap();
        assert_eq!(older.collection_files, None, "nothing known before");
    }


    #[test]
    fn year_filters_take_a_year_a_range_or_a_decade() {
        let range = |text: &str| parse_year_filter(text).map(|f| (f.from, f.to, f.label));

        assert_eq!(range("1975"), Some((1975, 1975, "1975".into())));
        assert_eq!(range(" 1970 - 1979 "), Some((1970, 1979, "1970-1979".into())));
        assert_eq!(range("1990-1985"), Some((1985, 1990, "1985-1990".into())));
        assert_eq!(range("197x"), Some((1970, 1979, "1970s".into())));
        assert_eq!(range("197X"), Some((1970, 1979, "1970s".into())));
        assert_eq!(range("1970s"), Some((1970, 1979, "1970s".into())));
        assert_eq!(range("80s"), Some((1980, 1989, "1980s".into())));
        assert_eq!(range("10s"), Some((2010, 2019, "2010s".into())));
        assert_eq!(range("00s"), Some((2000, 2009, "2000s".into())));
    }


    #[test]
    fn year_filters_reject_anything_else() {
        for text in ["abc", "75", "19755", "1975-", "-1975", "1975-80", "19x", "1975s",
                     "85s", "1970-1979-1989", "+975"] {
            assert_eq!(parse_year_filter(text), None, "{text}");
        }
    }


    #[test]
    fn year_filters_hide_tracks_without_a_year() {
        let years = parse_year_filter("70s").unwrap();

        assert!(years.matches(Some(1975)));
        assert!(!years.matches(Some(1980)));
        assert!(!years.matches(None));
    }


    #[test]
    fn state_files_without_paths_still_load() {
        let json = r#"{"playlist_path": "/m", "current_index": 3, "time_position": 1.5,
                       "selected_indices": [1], "repeat": "list"}"#;
        let saved: state::State = serde_json::from_str(json).unwrap();

        assert_eq!(saved.current_track, None);
        assert_eq!(saved.last_track, None);
        assert_eq!(saved.selected_tracks, None);
        assert_eq!(saved.radio_station, None, "no radio before 2.0");
        assert_eq!(saved.sort, None, "no sort in older state files");
    }


    #[test]
    fn sort_order_is_saved() {
        let state = state::State { sort: Some(SortKey::Year), ..Default::default() };
        let json = serde_json::to_string(&state).unwrap();

        assert!(json.contains(r#""sort":"year""#), "{json}");
        let read: state::State = serde_json::from_str(&json).unwrap();
        assert_eq!(read.sort, Some(SortKey::Year));
    }


    #[test]
    fn playlist_order_is_saved() {
        let state = state::State {
            shuffled: true,
            tracks: Some(vec!["/m/b.flac".to_string(), "/m/a.flac".to_string()]),
            ..Default::default()
        };
        let json = serde_json::to_string(&state).unwrap();
        let read: state::State = serde_json::from_str(&json).unwrap();

        assert!(read.shuffled);
        assert_eq!(read.tracks, state.tracks);
        let older: state::State =
            serde_json::from_str(r#"{"selected_indices": [], "sort": "year"}"#).unwrap();
        assert!(!older.shuffled);
        assert_eq!(older.tracks, None, "no order in older state files");
    }


    #[test]
    fn playlist_comes_back_in_its_saved_order() {
        let paths = |tracks: &[Track]| tracks.iter()
            .map(|t| t.path.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let dir = std::env::temp_dir().join(format!("tmms-saved-order-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let inserted = dir.join("inserted.flac");
        std::fs::write(&inserted, b"").unwrap();
        let inserted = inserted.to_string_lossy().into_owned();
        // The source now lists d and e (new) and no longer c; the inserted
        // track and the stream are not in the source
        let titled = |path: &str, title: &str| Track { title: title.to_string(), ..track(path) };
        let loaded = vec![track("/m/a.flac"), titled("/m/d.flac", "Zed"), track("/m/b.flac"),
                          titled("/m/e.flac", "Abc")];
        let saved: Vec<String> = ["/m/b.flac", &inserted, "/m/c.flac", "/m/a.flac",
                                  "https://host/live", "/m/b.flac"]
            .iter().map(|s| s.to_string()).collect();
        let mut read_paths = Vec::new();
        let tracks = in_saved_order(loaded, &saved, SortKey::Title, |entries| {
            read_paths = entries.iter().map(|(p, _)| p.clone()).collect();
            entries.into_iter().map(|(p, _)| track(&p.to_string_lossy())).collect()
        });

        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(paths(&tracks), ["/m/b.flac", &inserted, "/m/a.flac", "https://host/live",
                                    "/m/b.flac", "/m/e.flac", "/m/d.flac"],
                   "new tracks last, sorted among themselves");
        assert_eq!(read_paths, [PathBuf::from(&inserted), PathBuf::from("https://host/live")],
                   "only the tracks from elsewhere are read");
    }


    #[test]
    fn the_station_is_saved_and_the_mode_forgotten() {
        let state = state::State {
            radio_station: Some("https://host/live".to_string()),
            ..Default::default()
        };
        let json = serde_json::to_string(&state).unwrap();
        let read: state::State = serde_json::from_str(&json).unwrap();

        assert!(!json.contains("mode"), "{json}");
        assert_eq!(read.radio_station.as_deref(), Some("https://host/live"));
        // Older state files with a mode still load, the mode ignored
        let older = serde_json::from_str::<state::State>(r#"{"selected_indices": [], "mode": "radio"}"#);
        assert!(older.is_ok());
    }
}

use ncurses::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::config::{self, Config};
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
    pub tracks: Vec<Track>,
    pub current_index: Option<usize>,
    pub cursor: usize,
    pub scroll_offset: usize,
    pub selected: HashSet<usize>,
    pub sort_order: SortOrder,
    pub search_mode: bool,
    pub search_query: String,
    pub genre_filter: String,
    /// The genre filter matches whole genres (picked from the list) rather
    /// than any genre containing it (typed)
    pub genre_exact: bool,
    pub year_filter: Option<YearFilter>,
    pub playlist_path: Option<PathBuf>,
    /// Files read from the playlist source, followed for changes
    pub source: Option<SourceState>,
}


/// The list shown: the playlist, or a window over it, which leaves what
/// plays alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Playlist,
    /// The tracks of the collection, sorted, to add to the playlist
    Collection,
    /// The radio stations, to pick one
    Radio,
}


impl ListState {
    /// Empty the list, cut from its source; the filters stay.
    fn clear(&mut self) {
        *self = ListState {
            genre_filter: std::mem::take(&mut self.genre_filter),
            genre_exact: self.genre_exact,
            year_filter: self.year_filter.take(),
            search_query: std::mem::take(&mut self.search_query),
            ..ListState::default()
        };
    }


    /// After the list was reordered (`order[new] == old`, tracks left out
    /// of `order` being removed), point the playing track and the selection
    /// at the same tracks as before; a removed playing track is forgotten.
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
    /// removed files, the playing track, the selection and the cursor
    /// following the others. Whether the playing track was dropped.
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


    /// Drop the tracks at `indices`, the playing track and the selection
    /// following the others. The cursor keeps its place, on the track that
    /// followed the one it was on if that one goes. Whether the playing
    /// track was dropped.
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


    /// Add the `new` tracks not listed yet at the end, sorted among
    /// themselves as the list is sorted (`SortOrder::for_new_tracks`); the
    /// tracks already there do not move. How many were added.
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


    /// Sort the list again by its sort key, if it has one, the playing
    /// track, the selection and the cursor following.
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


pub struct App {
    /// The list shown
    pub list: ListState,
    pub shown: Shown,
    /// The playlist, set aside while a window shows another list
    pub parked: ListState,
    /// The tracks of the collection, sorted, set aside while not shown
    pub collection: ListState,
    /// The radio stations, as read when their window was last opened
    pub stations: Vec<Track>,
    /// The playing station, in place of a track of the playlist
    pub radio: Option<Track>,
    /// Station played last, where the cursor lands in the stations
    pub last_station: Option<PathBuf>,
    /// The playing station's stream dropped and is being played again
    pub reconnect: Option<Reconnect>,
    /// What the playing station says it plays, and when it was last asked
    pub stream_title: Option<String>,
    pub title_polled_at: Instant,
    pub time_pos: f64,
    /// When `time_pos` was last known, to extrapolate it while playing
    pub time_pos_at: Instant,
    pub duration: f64,
    pub paused: bool,
    pub show_remaining: bool,
    pub show_genre: bool,
    /// Year column in the playlist
    pub show_year: bool,
    pub volume: Option<f64>,
    pub repeat: RepeatMode,
    /// Waiting for the key that picks the sort order, after `s`
    pub sort_menu: bool,
    pub config: Config,
    /// Highlighted entry of the genre list shown while typing a genre
    pub genre_pick: usize,
    pub command_mode: bool,
    pub command_prompt: String,
    pub command_buffer: String,
    pub command_action: CommandAction,
    pub status: Option<StatusMessage>,
    pub help_open: bool,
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
    pub spectrum_at: Instant,
    /// Whether its bars or peaks are still falling
    pub spectrum_moving: bool,
    /// Track whose missing spectrum was already reported
    pub spectrum_failure: Option<PathBuf>,
    /// When the playback position was last asked to mpv
    pub polled_at: Instant,
    pub player: Player,
    pub tui: Tui,
}


/// Volume change per + / - key press, in percent
const VOLUME_STEP: f64 = 2.0;


/// Wait before each attempt to play a dropped stream again
const RECONNECT_DELAYS: [Duration; 3] =
    [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(10)];


/// Seconds a stream played again must last for its attempts to count from
/// zero again: a stream dropping as soon as it starts is not back
const RECONNECTED_AFTER: f64 = 5.0;


/// How often the playing station is asked what it plays
const TITLE_POLL: Duration = Duration::from_secs(2);


/// Attempts at playing a dropped stream again.
pub struct Reconnect {
    /// Attempts made, the pending one included
    pub attempts: usize,
    /// When the pending attempt starts; None once started
    pub due: Option<Instant>,
}


/// The wait before attempt `attempt` (from 0) at playing a dropped stream
/// again; None after the last one.
fn reconnect_delay(attempt: usize) -> Option<Duration> {
    RECONNECT_DELAYS.get(attempt).copied()
}


/// What the playlist was loaded from, to merge its later changes: the
/// modification time of each file it listed, and the watcher.
pub struct SourceState {
    pub path: PathBuf,
    pub files: HashMap<PathBuf, Option<SystemTime>>,
    pub watcher: Option<SourceWatcher>,
}


/// Modification time of a file, if it can be read
fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}


/// The files of a source and their modification times, from its entries.
fn source_files(entries: &[playlist::Entry]) -> HashMap<PathBuf, Option<SystemTime>> {
    entries.iter().map(|(p, _)| (p.clone(), mtime(p))).collect()
}


/// What changed in a source since it was last listed.
pub struct SourceChanges {
    /// Its files now, and their modification times
    pub files: HashMap<PathBuf, Option<SystemTime>>,
    pub removed: HashSet<PathBuf>,
    /// The tracks of the modified files, read again
    pub modified: HashMap<PathBuf, Track>,
    /// The tracks of the new files, read
    pub added: Vec<Track>,
}


impl SourceChanges {
    fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.modified.is_empty() && self.added.is_empty()
    }


    /// "+2 −1 ~3": tracks added (`added` of them, some new files being
    /// listed already), removed and modified.
    fn summary(&self, added: usize) -> String {
        let mut parts = Vec::new();

        if added > 0 { parts.push(format!("+{added}")); }
        if !self.removed.is_empty() { parts.push(format!("\u{2212}{}", self.removed.len())); }
        if !self.modified.is_empty() { parts.push(format!("~{}", self.modified.len())); }
        parts.join(" ")
    }
}


/// List `source` again and compare with what it listed: files gone,
/// modified and new, the tags of the last two read. None if the source
/// itself is gone.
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


/// Whether the source of `list` changed, and has settled since.
fn source_changed(list: &mut ListState) -> bool {
    list.source.as_mut()
        .and_then(|s| s.watcher.as_mut())
        .is_some_and(|w| w.changed())
}


/// The `tracks` whose paths are not among the `known` ones.
fn unknown_tracks(tracks: &[Track], known: &[String]) -> Vec<Track> {
    let known: HashSet<&Path> = known.iter().map(Path::new).collect();

    tracks.iter().filter(|t| !known.contains(t.path.as_path())).cloned().collect()
}


/// A message in the status line. Errors stay until the next key press;
/// other messages fade after `message_timeout` seconds.
pub struct StatusMessage {
    pub text: String,
    pub error: bool,
    pub shown_at: Instant,
}


/// Shown in the status line after `s`, until the next key
const SORT_MENU: &str = "Sort: a)rtist t)itle A)lbum g)enre y)ear o)riginal";


/// Name of a sort order in messages and in the bottom border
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
    By(SortKey),
    Shuffled,
}


impl SortOrder {
    /// Shown next to the genre filter; nothing for the loaded order
    pub fn label(self) -> Option<&'static str> {
        match self {
            SortOrder::None => None,
            SortOrder::By(key) => Some(sort_key_name(key)),
            SortOrder::Shuffled => Some("shuffled"),
        }
    }


    /// How new tracks are sorted among themselves, at the end of a playlist
    /// in this order: by its key, else by artist.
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
    pub from: u32,
    pub to: u32,
    /// Shown in the bottom border: "1975", "1970-1979", "1970s"
    pub label: String,
}


impl YearFilter {
    fn matches(&self, year: Option<u32>) -> bool {
        year.is_some_and(|y| (self.from..=self.to).contains(&y))
    }
}


/// A year filter from what was typed: a year ("1975"), a range
/// ("1970-1979", either way round), or a decade ("197x", "1970s", "70s").
/// A two-digit decade from "00s" to "20s" is in the 2000s, the others in
/// the 1900s.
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


#[derive(Debug, Clone, PartialEq)]
pub enum CommandAction {
    None,
    LoadPlaylist,
    SavePlaylist,
    SaveSelection,
    InsertFile,
    Search,
    GenreFilter,
    YearFilter,
}


impl App {
    /// `config_errors`: problems found in the config file, shown at startup.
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
            config,
            genre_pick: 0,
            command_mode: false,
            command_prompt: String::new(),
            command_buffer: String::new(),
            command_action: CommandAction::None,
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


    /// Put the playlist of the last session back in the order it showed, the
    /// tracks of its source, if any, being loaded already: older state files
    /// only give the sort. Then find its playing and selected tracks, which
    /// go by path, the cursor on the playing one.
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
        if let Some(idx) = self.list.current_index {
            // On screen, centered like `j` does: no filter is on yet, so the
            // track's position in the list is `idx`
            self.list.cursor = idx;
            self.list.scroll_offset = idx.saturating_sub(self.playlist_height() / 2);
            self.clamp_scroll();
        }
    }


    /// C in the playlist: empty it. Its link with its source goes too: `s o`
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


    /// Del in the playlist: remove the selected tracks, or else the cursor
    /// track. The playing track removed stops. The files stay on disk, and
    /// the new files of the source are still added.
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


    /// a, A or Enter in the collection: add `tracks` at the end of the
    /// playlist set aside, sorted among themselves, unless listed already.
    /// The selection is cleared.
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


    /// Load the playing track in mpv, paused at `start` seconds, or the
    /// status would claim it plays and p would pause an idle mpv. A track no
    /// longer in the list is forgotten.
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


    /// The playlist, whether shown or set aside for a window.
    fn playlist(&self) -> &ListState {
        match self.shown {
            Shown::Playlist => &self.list,
            Shown::Radio | Shown::Collection => &self.parked,
        }
    }


    /// R or c: open the window of the stations or of the collection, or
    /// close it when it is already open.
    fn toggle_window(&mut self, window: Shown) {
        self.show(if self.shown == window { Shown::Playlist } else { window });
    }


    /// Show the list of `target` in place of the one shown: a window over
    /// the playlist, or the playlist back. What plays goes on.
    /// - The radio stations are read again from the radios file, the cursor
    ///   on the playing station, or else on the one played last; a missing
    ///   or empty file is an error, and nothing changes.
    /// - The collection keeps its cursor and filters from one visit to the
    ///   next; it is an error when none is set.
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


    /// The radio stations, read again from the radios file and kept for
    /// `n` and `b`, the cursor on the playing station, or else on the one
    /// played last; None, with an error shown, when the file is missing or
    /// lists none.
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


    /// Position of the playing station among the stations, if one plays.
    fn station_index(&self) -> Option<usize> {
        let playing = self.radio.as_ref()?;

        self.stations.iter().position(|t| t.path == playing.path)
    }


    /// Position of what plays in the list shown, if it is there: the track
    /// in the playlist, the station in the stations; never in the
    /// collection.
    fn shown_playing_index(&self) -> Option<usize> {
        match self.shown {
            Shown::Playlist => self.list.current_index,
            Shown::Radio => self.station_index(),
            Shown::Collection => None,
        }
    }


    /// Play `station` in place of the track of the playlist, which stops.
    fn play_station(&mut self, station: Track) {
        let path = station.path.clone();

        // mpv's pause outlives the file: lift it, or a station picked while
        // paused would load paused
        self.player.set_pause(false);
        self.player.load_file(&path.to_string_lossy());
        self.reconnect = None;
        self.stream_title = None;
        self.playlist_mut().current_index = None;
        self.set_time_pos(0.0);
        self.duration = 0.0;
        self.paused = false;
        self.analyze(&path);
        self.last_station = Some(path);
        self.radio = Some(station);
    }


    /// Enter or p in the stations: play the one at the cursor, or pause or
    /// play it if it is playing, and close the window.
    fn pick_station(&mut self) {
        let Some(station) = self.list.tracks.get(self.list.cursor).cloned() else { return };

        if self.radio.as_ref().is_some_and(|t| t.path == station.path) {
            self.toggle_pause();
        } else {
            self.play_station(station);
        }
        self.show(Shown::Playlist);
    }


    /// n or b while a station plays: play the next or previous one, round
    /// the list.
    fn step_station(&mut self, step: isize) {
        let Some(playing) = &self.radio else { return };
        let Some(next) = next_station(&self.stations, &playing.path, step) else { return };
        let station = self.stations[next].clone();

        self.play_station(station);
    }


    /// The tracks of the collection, sorted by artist, and its watcher,
    /// whatever `watch_playlist` says. When the playlist was loaded from the
    /// collection itself, its tracks are taken rather than read again.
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


    /// Name of the playing track or station, for messages
    fn playing_name(&self) -> String {
        self.playing_track()
            .map(|t| t.title.clone())
            .unwrap_or_default()
    }


    /// The playing station, or else the playing track of the playlist.
    fn playing_track(&self) -> Option<&Track> {
        let list = self.playlist();

        self.radio.as_ref()
            .or_else(|| list.current_index.and_then(|i| list.tracks.get(i)))
    }


    /// A station's stream ended or failed: play it again after a while,
    /// a few times, then stop, rather than move on to another station.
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


    /// The stream played again lasted: it is back.
    fn check_reconnected(&mut self) {
        if self.reconnect.as_ref().is_some_and(|r| r.due.is_none())
            && self.time_pos >= RECONNECTED_AFTER
        {
            self.reconnect = None;
            self.info(format!("Reconnected to {}", self.playing_name()));
        }
    }


    /// Stop mpv, the playing track staying known to `list`. Any pending
    /// attempt at playing a dropped stream again is dropped.
    fn stop(&mut self) {
        self.reconnect = None;
        self.stream_title = None;
        self.player.stop();
        self.set_time_pos(0.0);
        self.duration = 0.0;
        self.paused = false;
    }


    /// Load the playlist of `path`, kept as an absolute path: the session
    /// saves it, and the next launch may start from another directory.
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
    fn restore_tracks(&mut self, saved: &state::State) {
        (self.list.current_index, self.list.selected) = saved_tracks(&self.list.tracks, saved);
    }


    /// Start analyzing the track at `path`, unless it is already, taking over
    /// the analysis made ahead for it if any; the analysis of another track
    /// stops. A stream cannot be read ahead: it gets no analysis.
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


    /// Once the playing track is analyzed, analyze the one that will follow
    /// it (the one `n` would play), so that its spectrum is ready from its
    /// first seconds. A change of what follows replaces it.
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
        self.playlist_mut().current_index = Some(index);
        if follow && self.filtered_indices().contains(&index) {
            self.list.cursor = index;
            self.clamp_scroll();
        }
        self.set_time_pos(0.0);
        self.paused = false;
        self.analyze(&path);
    }


    /// Whether `n`, `b` and the end of a track may land on track `i` of the
    /// playlist: when some tracks are selected, only those are played.
    fn is_playable(&self, i: usize) -> bool {
        let list = self.playlist();

        list.selected.is_empty() || list.selected.contains(&i)
    }


    /// Whether `n` and `b` go round the playlist: in list repeat mode.
    fn wraps_around(&self) -> bool {
        self.repeat == RepeatMode::List
    }


    /// Next playable track after the current one; going round the list,
    /// wraps around to the first one.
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


    /// Previous playable track before the current one; going round the
    /// list, wraps around to the last one.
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


    /// Show a confirmation or a warning, fading after `message_timeout`. A
    /// pending error is not replaced: it waits for a key press.
    fn info(&mut self, text: impl Into<String>) {
        if self.status.as_ref().is_some_and(|s| s.error) {
            return;
        }
        self.status = Some(StatusMessage { text: text.into(), error: false, shown_at: Instant::now() });
    }


    /// Show an error, kept until the next key press.
    fn error(&mut self, text: impl Into<String>) {
        self.status = Some(StatusMessage { text: text.into(), error: true, shown_at: Instant::now() });
    }


    /// Drop a non-error message older than `message_timeout` (0: never).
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


    /// After the list shown was reordered: see `ListState::follow_order`.
    fn follow_order(&mut self, order: &[usize]) {
        self.list.follow_order(order);
    }


    /// The playlist, whether shown or set aside.
    fn playlist_mut(&mut self) -> &mut ListState {
        match self.shown {
            Shown::Playlist => &mut self.list,
            Shown::Radio | Shown::Collection => &mut self.parked,
        }
    }


    /// The collection, whether shown or set aside.
    fn collection(&self) -> &ListState {
        match self.shown {
            Shown::Collection => &self.list,
            Shown::Playlist | Shown::Radio => &self.collection,
        }
    }


    /// The collection, whether shown or set aside.
    fn collection_mut(&mut self) -> &mut ListState {
        match self.shown {
            Shown::Collection => &mut self.list,
            Shown::Playlist | Shown::Radio => &mut self.collection,
        }
    }


    /// Merge the changes of the playlist source, shown or set aside: drop
    /// the tracks of files it no longer lists, re-read the tags of modified
    /// files, add the new files at the end, sorted among themselves. Tracks
    /// inserted with `i` from elsewhere stay.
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


    /// Merge the changes of the collection, shown or set aside: into the
    /// collection, kept in its order, and into the playlist, as its source
    /// would: files gone are dropped, modified ones read again, new ones
    /// added at the end, sorted among themselves, only when the playlist
    /// follows the collection (see `follows_collection`).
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

            // Nothing plays from the collection: its playing track is none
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


    /// Tracks of the collection that were not in it at the end of the last
    /// session (`known` paths): added to the playlist, at the end, when it
    /// follows the collection.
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


    /// Whether the playlist takes the new tracks of the collection: see
    /// `follows_collection`.
    fn playlist_follows_collection(&self) -> bool {
        follows_collection(
            self.playlist().source.as_ref().map(|s| s.path.as_path()),
            self.collection().source.as_ref().map(|s| s.path.as_path()),
        )
    }


    fn set_time_pos(&mut self, time: f64) {
        self.time_pos = time;
        self.time_pos_at = Instant::now();
    }


    /// The playback position now: the last one mpv gave, plus the time
    /// elapsed since while playing, so that it moves smoothly between two
    /// answers of mpv.
    fn playback_time(&self) -> f64 {
        extrapolate(self.time_pos, self.time_pos_at.elapsed(), self.is_playing(), self.duration)
    }


    /// Whether mpv is playing: a track or a station is on and not paused,
    /// and not a dropped stream waiting to be played again.
    fn is_playing(&self) -> bool {
        self.playing_track().is_some()
            && !self.paused
            && !self.waiting_to_reconnect()
    }


    /// Whether a dropped stream waits for its next attempt
    fn waiting_to_reconnect(&self) -> bool {
        self.reconnect.as_ref().is_some_and(|r| r.due.is_some())
    }


    /// Pause or play; while waiting to play a dropped stream again, give up
    /// instead, mpv having nothing to pause.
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


    fn playlist_height(&self) -> usize {
        self.tui.playlist_rows(self.show_spectrum)
    }


    /// Whether the analyzer is on screen (shown, and room enough for it).
    fn spectrum_on_screen(&self) -> bool {
        self.tui.spectrum_rows(self.show_spectrum) > 0
    }


    /// Move the analyzer's bars towards the spectrum at the playback
    /// position (shifted by `spectrum_offset`); nothing playing or nothing
    /// analyzed there, they fall. A track without spectrum is reported once.
    fn update_spectrum(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.spectrum_at).as_secs_f32();

        self.spectrum_at = now;
        if !self.spectrum_on_screen() {
            return;
        }
        let count = self.tui.spectrum_bar_count();
        let playing_path = self.list.current_index
            .and_then(|i| self.list.tracks.get(i))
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


    /// Wait for a key this long: a frame of the analyzer while it moves,
    /// else 500 ms.
    fn key_timeout_ms(&self) -> i32 {
        if self.spectrum_on_screen() && (self.is_playing() || self.spectrum_moving) {
            (1000 / self.config.spectrum_fps.max(1)) as i32
        } else {
            500
        }
    }


    fn visible_track_count(&self) -> usize {
        self.filtered_indices().len()
    }


    fn clamp_scroll(&mut self) {
        let h = self.playlist_height();
        let visible = self.visible_track_count();

        if visible == 0 {
            self.list.scroll_offset = 0;
            return;
        }
        let cursor_pos = self.cursor_filtered_pos();
        if cursor_pos < self.list.scroll_offset {
            self.list.scroll_offset = cursor_pos;
        } else if cursor_pos >= self.list.scroll_offset + h {
            self.list.scroll_offset = cursor_pos + 1 - h;
        }
        if self.list.scroll_offset + h > visible {
            self.list.scroll_offset = visible.saturating_sub(h);
        }
    }


    /// With auto-jump on, whether the cursor is on the playing track, so
    /// that it moves along with it.
    fn cursor_follows_playing(&self) -> bool {
        self.auto_jump && self.list.current_index == Some(self.list.cursor)
    }


    /// After the playlist was reordered: the cursor back on the playing
    /// track if it follows it (see `cursor_follows_playing`), else on the
    /// first track.
    fn place_cursor_after_reorder(&mut self, follow: bool) {
        self.list.cursor = 0;
        self.list.scroll_offset = 0;
        if follow {
            self.jump_to_playing();
        }
    }


    /// Put the cursor on the playing track or station, centered in the list
    /// view.
    fn jump_to_playing(&mut self) {
        let Some(idx) = self.shown_playing_index() else {
            self.info("Nothing playing");
            return;
        };
        let Some(pos) = self.filtered_indices().iter().position(|&i| i == idx) else {
            self.info("Playing track hidden by the filter");
            return;
        };

        self.list.cursor = idx;
        self.list.scroll_offset = pos.saturating_sub(self.playlist_height() / 2);
        self.clamp_scroll();
    }


    fn cursor_filtered_pos(&self) -> usize {
        self.filtered_indices()
            .iter()
            .position(|&i| i == self.list.cursor)
            .unwrap_or(0)
    }


    /// The genre list shown while typing a genre: the genres of the playlist
    /// containing the typed text, with their number of tracks, sorted; first,
    /// when nothing is typed yet, `None` for all genres.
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


    /// Indices of the tracks currently shown: the search query, the genre
    /// filter and the year filter combine, and this is the only place any
    /// of them is applied. Tracks without a year are hidden by the year
    /// filter.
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
    fn reset_to_first_visible(&mut self) {
        if let Some(&first) = self.filtered_indices().first() {
            self.list.cursor = first;
        }
        self.list.scroll_offset = 0;
        self.clamp_scroll();
    }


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


    fn move_cursor_page_up(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        let page = self.tui.help_visible_lines().max(1);
        let pos = indices.iter().position(|&i| i == self.list.cursor).unwrap_or(0);
        let new_pos = pos.saturating_sub(page);
        self.list.cursor = indices[new_pos];
        self.clamp_scroll();
    }


    fn move_cursor_page_down(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        let page = self.tui.help_visible_lines().max(1);
        let pos = indices.iter().position(|&i| i == self.list.cursor).unwrap_or(0);
        let new_pos = (pos + page).min(indices.len() - 1);
        self.list.cursor = indices[new_pos];
        self.clamp_scroll();
    }


    fn move_cursor_home(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        self.list.cursor = indices[0];
        self.clamp_scroll();
    }


    fn move_cursor_end(&mut self) {
        let indices = self.filtered_indices();

        if indices.is_empty() { return; }
        self.list.cursor = indices[indices.len() - 1];
        self.clamp_scroll();
    }


    fn enter_command_mode(&mut self, prompt: &str, action: CommandAction) {
        self.command_mode = true;
        self.command_prompt = prompt.to_string();
        self.command_buffer = String::new();
        self.command_action = action;
        curs_set(ncurses::CURSOR_VISIBILITY::CURSOR_VISIBLE);
        timeout(-1);
    }


    fn exit_command_mode(&mut self) {
        self.command_mode = false;
        self.command_prompt = String::new();
        self.command_buffer = String::new();
        self.command_action = CommandAction::None;
        curs_set(ncurses::CURSOR_VISIBILITY::CURSOR_INVISIBLE);
        timeout(500);
    }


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
                    self.info(format!("Loaded {}", file_name(&path)));
                } else {
                    self.info(format!("Path not found: {}", input));
                }
            }
            CommandAction::SavePlaylist => {
                let path = PathBuf::from(&input);

                match playlist::save_m3u(&path, &self.list.tracks) {
                    Ok(_) => self.info(format!("Saved {}", file_name(&path))),
                    Err(e) => self.error(format!("Error: {}", e)),
                }
            }
            CommandAction::SaveSelection => {
                let path = PathBuf::from(&input);
                let tracks: Vec<&Track> = self.list.tracks.iter()
                    .enumerate()
                    .filter(|(i, _)| self.list.selected.contains(i))
                    .map(|(_, t)| t)
                    .collect();

                match playlist::save_m3u(&path, tracks.iter().copied()) {
                    Ok(_) => self.info(format!("Saved {} ({} tracks)", file_name(&path), tracks.len())),
                    Err(e) => self.error(format!("Error: {}", e)),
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
                    self.info(format!(
                        "Inserted {} track{}", count, if count == 1 { "" } else { "s" }));
                } else {
                    self.info(format!("Path not found: {}", input));
                }
            }
            CommandAction::Search => {
                self.list.search_query = input;
                self.reset_to_first_visible();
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


    pub fn draw(&self) {
        // A message shows over the search reminder, which comes back once
        // the message is gone
        let search_hint;
        let cmd_line = if self.sort_menu {
            SORT_MENU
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
        let playing = match &self.radio {
            Some(station) => Some(Playing {
                track: station,
                position: self.station_index().unwrap_or(0),
                total: self.stations.len().max(1),
            }),
            None => {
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

            // Get key (timeout(500) in normal mode, timeout(-1) in command mode).
            // get_wch decodes UTF-8, so a non-ASCII character typed in the
            // command line arrives whole rather than as separate bytes.
            let Some(key) = get_wch() else {
                continue;
            };
            // Any key press acknowledges an error; a terminal resize, also
            // reported as a key, does not
            if self.status.as_ref().is_some_and(|s| s.error)
                && !matches!(key, WchResult::KeyCode(KEY_RESIZE))
            {
                self.status = None;
            }

            // A terminal resize applies whatever the mode: the modes below
            // would each have to handle it, and the search and command input
            // did not
            if matches!(key, WchResult::KeyCode(KEY_RESIZE)) {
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
                WchResult::KeyCode(code) => code,
                WchResult::Char(c) if c < 256 => c as i32,
                WchResult::Char(_) => continue,
            };

            if self.help_open {
                self.handle_help_input(ch);
                continue;
            }

            if self.sort_menu {
                self.handle_sort_menu_input(ch);
                continue;
            }

            // q quits from the search results too: the match below does it
            if self.list.search_mode && ch != 'q' as i32 {
                self.handle_search_input(ch);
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
                // /: search
                x if x == '/' as i32 => {
                    self.list.search_mode = true;
                    self.list.search_query = String::new();
                    self.enter_command_mode("Search: ", CommandAction::Search);
                }
                // p: in the stations, as Enter; elsewhere play/pause, or
                // when nothing plays, play the track at the cursor
                x if x == 'p' as i32 => {
                    if self.shown == Shown::Radio {
                        self.pick_station();
                    } else if self.playing_track().is_some() {
                        self.toggle_pause();
                    } else if self.shown == Shown::Playlist && !self.list.tracks.is_empty() {
                        let idx = self.list.cursor.min(self.list.tracks.len() - 1);

                        self.play_track(idx);
                    }
                }
                // S: save playlist
                x if x == 'S' as i32 => {
                    self.enter_command_mode("Save: ", CommandAction::SavePlaylist);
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
                // cursor track, to the playlist, as Enter does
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


    /// Enter, depending on the list shown:
    /// - in the playlist, play the track at the cursor, or pause or play it
    ///   if it is playing;
    /// - in the collection, add the selection, or else the track at the
    ///   cursor, to the playlist;
    /// - in the stations, play the one at the cursor and close the window.
    fn enter(&mut self) {
        if self.list.tracks.is_empty() {
            return;
        }
        let idx = self.list.cursor.min(self.list.tracks.len() - 1);

        match self.shown {
            Shown::Playlist if self.list.current_index == Some(idx) => self.toggle_pause(),
            Shown::Playlist => self.play_track(idx),
            Shown::Collection => {
                let tracks = tracks_to_add(&self.list);

                self.add_to_playlist(&tracks);
            }
            Shown::Radio => self.pick_station(),
        }
    }


    /// Take the new size of the terminal. ncurses is set up again, which
    /// resets the cursor and the key timeout: command input wants them back.
    fn handle_resize(&mut self) {
        crate::tui::reinit_ncurses(&self.config);
        if self.command_mode {
            curs_set(ncurses::CURSOR_VISIBILITY::CURSOR_VISIBLE);
            timeout(-1);
        }
        self.tui.resize();
        self.clamp_scroll();
        self.help_scroll = self.help_scroll.min(self.tui.help_max_scroll());
    }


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
                // A stream that fails ends too; a file that fails is passed
                // over in silence, as before
                if reason == "eof" || (self.radio.is_some() && reason == "error") {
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
            PlayerEvent::PropertyResponse { .. } => {}
        }
    }


    /// The key after `s`: sort by the order it names; any other key cancels.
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


    /// `s o`: undo any sort or shuffle, the playlist back in the order of
    /// its source (file or directory), read again. Tracks the source does
    /// not list go last. Not for the stations: `s` is refused there.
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


    /// Keys while the help overlay is shown: scroll it or close it.
    /// Playback goes on meanwhile.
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


    fn handle_command_input(&mut self, key: WchResult) {
        match key {
            // Escape: cancel
            WchResult::Char(27) => {
                if self.list.search_mode {
                    self.list.search_mode = false;
                    self.list.search_query = String::new();
                }
                self.exit_command_mode();
            }
            // Enter on the genre list: filter by the highlighted genre
            WchResult::KeyCode(KEY_ENTER) | WchResult::Char(10 | 13)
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
            WchResult::KeyCode(code @ (KEY_UP | KEY_DOWN | KEY_PPAGE | KEY_NPAGE))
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
            // Enter: execute
            WchResult::KeyCode(KEY_ENTER) | WchResult::Char(10 | 13) => {
                if self.command_action == CommandAction::Search {
                    self.list.search_mode = true;
                }
                self.process_command();
            }
            // Backspace
            WchResult::KeyCode(KEY_BACKSPACE) | WchResult::Char(127 | 8) => {
                self.command_buffer.pop();
                self.genre_pick = 0;
            }
            // Regular character
            WchResult::Char(c) if c >= 32 => {
                if let Some(ch) = char::from_u32(c) {
                    self.command_buffer.push(ch);
                    self.genre_pick = 0;
                }
            }
            _ => {}
        }
    }


    fn handle_search_input(&mut self, ch: i32) {
        match ch {
            27 => {
                // Escape: exit search. The genre filter, if any, stays on, so
                // the cursor must land on a track that is still visible.
                self.list.search_mode = false;
                self.list.search_query = String::new();
                self.reset_to_first_visible();
            }
            _ => {
                // Delegate normal keys in search-filtered view to normal nav
                self.handle_normal_key_in_search(ch);
            }
        }
    }


    fn handle_normal_key_in_search(&mut self, ch: i32) {
        match ch {
            KEY_UP => self.move_cursor_up(),
            KEY_DOWN => self.move_cursor_down(),
            KEY_PPAGE => self.move_cursor_page_up(),
            KEY_NPAGE => self.move_cursor_page_down(),
            KEY_HOME => self.move_cursor_home(),
            KEY_END => self.move_cursor_end(),
            x if x == 'j' as i32 => self.jump_to_playing(),
            // The search ends once a track plays from the playlist; it goes
            // on in the collection, to add more
            KEY_ENTER | 10 | 13 => {
                if self.list.tracks.is_empty() {
                    return;
                }
                if self.shown == Shown::Playlist {
                    let idx = self.list.cursor.min(self.list.tracks.len() - 1);

                    self.play_track(idx);
                    self.list.search_mode = false;
                    self.list.search_query = String::new();
                } else {
                    self.enter();
                }
            }
            _ => {}
        }
    }
}


/// The playing track and the selected ones of the `saved` session, among
/// `tracks`: found by path, since tracks may have left the playlist, or
/// joined it, meanwhile. State files written before paths were saved give
/// positions, kept if still in the list.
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


/// The playlist of the last session, in the order it showed (`saved`
/// paths), from the `loaded` tracks of its source read again:
/// - saved tracks are taken from `loaded` by path; those it does not list
///   (inserted from elsewhere) are read with `read`, if their file is
///   still there;
/// - tracks of `loaded` not saved, new in the source, go last, sorted by
///   `new_key` among themselves.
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


/// Keys refused in the stations, which are only there to pick one: order,
/// selection, loading, saving, inserting, year filter.
fn not_for_stations(ch: i32) -> bool {
    char::from_u32(ch as u32).is_some_and(|c| "rsiSWLCy ".contains(c))
}


/// Keys refused in the collection, which stays sorted and holds what is
/// stored: shuffling, inserting, loading.
fn not_for_the_collection(ch: i32) -> bool {
    char::from_u32(ch as u32).is_some_and(|c| "riL".contains(c))
}


/// `path` from the root: relative to the current directory if it is
/// relative, without its `.` components. Symbolic links are not resolved, so
/// the tracks keep the paths of the playlist source.
fn absolute(path: &Path) -> PathBuf {
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |dir| dir.join(path))
    };

    full.components().collect()
}


/// The tracks `a` or Enter adds from `list`: the selected ones, in its
/// order, or the one at the cursor when none is selected.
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


/// Whether a playlist loaded from `source` follows the collection loaded
/// from `collection`, taking its new tracks: when loaded from it, or from
/// nothing (emptied, then filled from the collection). A playlist loaded
/// from a file or another directory keeps to its own source.
fn follows_collection(source: Option<&Path>, collection: Option<&Path>) -> bool {
    source.is_none() || source == collection
}


/// Position among `stations` of the one `step` places from the `playing`
/// one, round the list; the first one when the playing one is no longer
/// listed. None when there is no station.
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


/// Whether the playlist of the last session is resumed from its saved
/// tracks alone: no path given, and the playlist had no source (emptied with
/// C, then filled from the collection). State files written before 3.0 have
/// no tracks: the collection is loaded then.
fn resumes_without_source(path_given: bool, saved: &state::State) -> bool {
    !path_given && saved.playlist_path.is_none() && saved.tracks.is_some()
}


/// The playlist to load at startup, and whether to resume the last session
/// in it: the path `given` on the command line, resumed if it is the
/// session's; else the `session` one, resumed. Both are absolute.
fn startup_playlist(given: Option<PathBuf>, session: Option<PathBuf>) -> Option<(PathBuf, bool)> {
    match given {
        Some(path) => {
            let resume = session.as_ref() == Some(&path);

            Some((path, resume))
        }
        None => session.map(|path| (path, true)),
    }
}


/// Last component of `path` for messages, or the whole path if it has none
/// (such as "/").
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}


/// `time` seconds known `since` ago, moved on by the elapsed time while
/// `playing`, without going past the track's `duration` (when known).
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
        assert!(follows_collection(None, music), "emptied, then filled from it");
        assert!(!follows_collection(Some(Path::new("/m/list.m3u")), music), "a file");
        assert!(!follows_collection(Some(Path::new("/m/Jazz")), music), "another directory");
        assert!(!follows_collection(Some(Path::new("/m")), None), "no collection");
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


    fn list_of(paths: &[&str]) -> ListState {
        ListState { tracks: paths.iter().map(|p| track(p)).collect(), ..ListState::default() }
    }


    fn paths_of(list: &ListState) -> Vec<String> {
        list.tracks.iter().map(|t| t.path.to_string_lossy().into_owned()).collect()
    }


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

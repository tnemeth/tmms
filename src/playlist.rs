//! Tracks, and the playlists made of them.
//!
//! Reads playlist sources (a directory, an m3u playlist, a single file) and
//! the tags of their files into [`Track`]s, reads the radio stations, saves
//! m3u playlists, and sorts, shuffles or restores the order of a playlist.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;


/// Extensions of the audio files a directory scan keeps, compared in
/// lowercase.
const AUDIO_EXTS: &[&str] = &["mp3", "flac", "ogg", "wav", "m4a", "opus", "aac", "wma"];


/// One entry of a playlist: an audio file, or a radio stream.
#[derive(Debug, Clone)]
pub struct Track {
    /// Path of the file, or URL of the stream (see [`is_stream`]).
    pub path: PathBuf,
    /// Title, from the tags, else from `#EXTINF` or the file name; the name
    /// of the station for a stream.
    pub title: String,
    /// Artist, empty if unknown.
    pub artist: String,
    /// Album, empty if unknown.
    pub album: String,
    /// Genre, empty if unknown.
    pub genre: String,
    /// Year of release, None if unknown.
    pub year: Option<u32>,
    /// Position of the track on its album, from 1; None if unknown.
    pub track_number: Option<u32>,
    /// Length in seconds; 0 when unknown, and for a stream.
    pub duration_secs: f64,
}


/// What a file's tags gave us. Empty or None fields mean "not tagged".
#[derive(Default)]
struct TrackMeta {
    /// Title tag.
    title: String,
    /// Artist tag.
    artist: String,
    /// Album tag.
    album: String,
    /// Genre tag.
    genre: String,
    /// Year tag, or else the year of the recording date.
    year: Option<u32>,
    /// Track number tag: position on the album, from 1.
    track_number: Option<u32>,
    /// Length of the audio in seconds, 0 when unreadable.
    duration_secs: f64,
}


impl Track {
    /// Name the track as the playlist shows it.
    ///
    /// Why: the title alone is ambiguous across artists.
    ///
    /// When: by the playlist view of [`crate::tui`], by the search of
    /// [`crate::app::App`], and by [`save_m3u`] for the `#EXTINF` lines.
    ///
    /// How: "Artist - Title", or the title alone when the artist is
    /// unknown.
    ///
    /// # Returns
    ///
    /// The display name, which [`split_display`] splits back.
    pub fn display_name(&self) -> String {
        if !self.artist.is_empty() {
            format!("{} - {}", self.artist, self.title)
        } else {
            self.title.clone()
        }
    }


    /// Format the length of the track.
    ///
    /// Why: the playlist shows each length in a fixed width.
    ///
    /// When: by the playlist view of [`crate::tui`].
    ///
    /// How: whole minutes and seconds, the fraction dropped.
    ///
    /// # Returns
    ///
    /// "MM:SS", "00:00" for a stream or an unknown length; minutes go past
    /// 99 without wrapping (more digits).
    pub fn duration_str(&self) -> String {
        let secs = self.duration_secs as u64;

        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}


/// Read the tags and the length of an audio file.
///
/// Why: titles, artists and the rest come from the tags.
///
/// When: by [`load_entries`], for each entry, on its worker threads.
///
/// How: reads the file with `lofty`, taking its primary tag, or else its
/// first one.
///
/// # Arguments
///
/// * `path` - Path of the audio file.
///
/// # Returns
///
/// What the tags gave; all empty when the file cannot be read (a stream,
/// a missing file, an unknown format).
fn read_metadata(path: &Path) -> TrackMeta {
    use lofty::file::{AudioFile, TaggedFileExt};
    use lofty::read_from_path;
    use lofty::tag::{Accessor, ItemKey};

    match read_from_path(path) {
        Ok(tagged_file) => {
            let duration_secs = tagged_file.properties().duration().as_secs_f64();
            let tag = tagged_file.primary_tag()
                .or_else(|| tagged_file.first_tag());
            let read = |key: &ItemKey| {
                tag.and_then(|t| t.get_string(key))
                    .map(|s| s.to_string())
                    .unwrap_or_default()
            };

            TrackMeta {
                title: read(&ItemKey::TrackTitle),
                artist: read(&ItemKey::TrackArtist),
                album: read(&ItemKey::AlbumTitle),
                genre: read(&ItemKey::Genre),
                // The year tag, or else the year of the recording date
                year: tag.and_then(|t| t.year()),
                track_number: tag.and_then(|t| t.track()),
                duration_secs,
            }
        }
        Err(_) => TrackMeta::default(),
    }
}


/// Guess the title and the artist of an untagged file from its name.
///
/// Why: an untagged file must still show something meaningful.
///
/// When: by [`build_track`], for a file with no title tag that does not
/// come from an m3u playlist.
///
/// How: splits the file stem at its first " - ", as in "Artist -
/// Title.mp3"; without one, the whole stem is the title.
///
/// # Arguments
///
/// * `path` - Path of the file.
///
/// # Returns
///
/// (title, artist), the artist empty when the name holds none.
fn fallback_title_artist(path: &Path) -> (String, String) {
    let stem = path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();

    if let Some(idx) = stem.find(" - ") {
        let artist = stem[..idx].to_string();
        let title = stem[idx + 3..].to_string();

        (title, artist)
    } else {
        (stem, String::new())
    }
}


/// Split an `#EXTINF` display string ("artist - title") into (title, artist).
///
/// Why: an m3u playlist names its tracks as [`Track::display_name`] does,
/// which can fill in for missing tags.
///
/// When: by [`build_track`], for an entry with `#EXTINF` data.
///
/// How: splits at the first " - "; without one, it is all title.
///
/// # Arguments
///
/// * `display` - Display name of the `#EXTINF` line.
///
/// # Returns
///
/// (title, artist), the artist empty when `display` holds none.
fn split_display(display: &str) -> (String, String) {
    match display.find(" - ") {
        Some(idx) => (display[idx + 3..].to_string(), display[..idx].to_string()),
        None => (display.to_string(), String::new()),
    }
}


/// Build a track from its tags.
///
/// Why: tags may be missing; the playlist line or the file name then
/// fills in.
///
/// When: by [`load_entries`], for each entry, once its tags are read.
///
/// How: tags win, `#EXTINF` fills the gaps (title, artist, length).
/// Without `#EXTINF`, an untitled file falls back to its file name, with
/// [`fallback_title_artist`].
///
/// # Arguments
///
/// * `path` - Path of the file.
/// * `meta` - What the tags of the file gave.
/// * `ext_info` - Duration (seconds) and display name of the `#EXTINF` line
///   when the track comes from an m3u playlist, None otherwise.
///
/// # Returns
///
/// The track.
fn build_track(path: PathBuf, meta: TrackMeta, ext_info: Option<(f64, String)>) -> Track {
    let TrackMeta { mut title, mut artist, album, genre, year, track_number, mut duration_secs } = meta;

    match ext_info {
        Some((dur, display)) => {
            let (m3u_title, m3u_artist) = split_display(&display);

            if title.is_empty() {
                title = m3u_title;
            }
            if artist.is_empty() {
                artist = m3u_artist;
            }
            if duration_secs == 0.0 {
                duration_secs = dur;
            }
        }
        None => {
            if title.is_empty() {
                let (t, a) = fallback_title_artist(&path);

                title = t;
                artist = a;
            }
        }
    }
    Track { path, title, artist, album, genre, year, track_number, duration_secs }
}


/// One playlist entry waiting for its tags: a path plus the `#EXTINF` data
/// (duration in seconds, display name) when it came from an m3u file.
pub type Entry = (PathBuf, Option<(f64, String)>);


/// Count the threads to use for tag reading.
///
/// Why: tag reading is I/O bound and independent per file, so it scales
/// with the number of cores up to a sane cap.
///
/// When: by [`load_entries`], before it splits the work.
///
/// How: the number of cores, 1 if unknown, capped at 8 and at the number
/// of entries.
///
/// # Arguments
///
/// * `entries` - Number of entries to read.
///
/// # Returns
///
/// The thread count, 1 to 8.
fn worker_count(entries: usize) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    cpus.clamp(1, 8).min(entries.max(1))
}


/// Read the tags of every entry, in parallel, preserving the input order.
///
/// Why: reading the tags of a large collection one file at a time is slow.
///
/// When: as a playlist or the collection is loaded, as a session is
/// resumed, and for the files added or modified in a watched source (see
/// [`crate::app::App`]); through [`load_playlist`] for an inserted file.
///
/// How: splits the entries into one chunk per worker (see
/// [`worker_count`]), each read on a scoped thread with [`read_metadata`]
/// and [`build_track`], then joins the chunks in order. With one worker,
/// reads them on the calling thread.
///
/// # Arguments
///
/// * `entries` - The entries to read, from [`source_entries`] for
///   instance.
///
/// # Returns
///
/// One track per entry, in the order of `entries`.
///
/// # Panics
///
/// If a tag reader thread panics.
pub fn load_entries(entries: Vec<Entry>) -> Vec<Track> {
    let workers = worker_count(entries.len());
    let read_entry = |(path, ext): &Entry| {
        let meta = read_metadata(path);

        build_track(path.clone(), meta, ext.clone())
    };

    if workers <= 1 {
        return entries.iter().map(read_entry).collect();
    }

    let chunk_size = entries.len().div_ceil(workers);
    let mut tracks = Vec::with_capacity(entries.len());
    std::thread::scope(|scope| {
        let handles: Vec<_> = entries
            .chunks(chunk_size)
            .map(|chunk| scope.spawn(move || chunk.iter().map(read_entry).collect::<Vec<_>>()))
            .collect();

        for handle in handles {
            tracks.extend(handle.join().expect("tag reader thread panicked"));
        }
    });
    tracks
}


/// List the audio files under `dir`, sorted by path.
///
/// Why: a directory is a playlist of the audio files it holds.
///
/// When: by [`source_entries`], for a directory source.
///
/// How: walks `dir` recursively, following links, keeps the files whose
/// extension is in [`AUDIO_EXTS`], whatever its case, skips unreadable
/// entries, and sorts with [`cmp_paths`].
///
/// # Arguments
///
/// * `dir` - Directory to scan.
///
/// # Returns
///
/// The entries, without `#EXTINF` data; empty if `dir` holds no audio file.
fn scan_directory(dir: &Path) -> Vec<Entry> {
    let mut paths: Vec<PathBuf> = WalkDir::new(dir)
        .follow_links(true)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| AUDIO_EXTS.contains(&ext.to_lowercase().as_str()))
                .unwrap_or(false)
        })
        .map(|e| e.path().to_path_buf())
        .collect();

    paths.sort_by(|a, b| cmp_paths(a, b));
    paths.into_iter().map(|path| (path, None)).collect()
}


/// Compare two paths, directory by directory.
///
/// Why: a directory must list in the order of `ls`, whatever the case,
/// accents or punctuation.
///
/// When: by [`scan_directory`], to sort the files it found.
///
/// How: compares the names component by component, each as a tag value
/// ([`cmp_text`]); a path that is a prefix of the other comes first. Paths
/// equal so far are ordered by their raw bytes, so that the order is total.
///
/// # Arguments
///
/// * `a` - First path.
/// * `b` - Second path.
///
/// # Returns
///
/// The order of `a` relative to `b`.
fn cmp_paths(a: &Path, b: &Path) -> Ordering {
    let names = |p: &Path| p.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let (a_names, b_names) = (names(a), names(b));

    a_names.iter().zip(&b_names)
        .map(|(x, y)| cmp_text(x, y))
        .find(|o| o.is_ne())
        .unwrap_or_else(|| a_names.len().cmp(&b_names.len()))
        .then_with(|| a.cmp(b))
}


/// Read the entries of an m3u playlist, in order.
///
/// Why: an m3u file is a playlist source, and its `#EXTINF` lines can fill
/// in for missing tags.
///
/// When: by [`source_entries`], for a source ending in `.m3u`.
///
/// How: skips blank lines and `#EXTM3U`, keeps the last
/// `#EXTINF:duration,display` line for the next path, ignores other `#`
/// lines. A relative path is taken from the directory of the playlist.
///
/// # Arguments
///
/// * `path` - Path of the m3u file.
///
/// # Returns
///
/// The entries; empty when the file cannot be read.
fn parse_m3u(path: &Path) -> Vec<Entry> {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let mut entries: Vec<Entry> = Vec::new();
    let mut ext_info: Option<(f64, String)> = None;

    for line in content.lines() {
        let line = line.trim();

        if line.is_empty() || line == "#EXTM3U" {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            // Parse "#EXTINF:duration,artist - title"
            if let Some(comma) = rest.find(',') {
                let dur_str = &rest[..comma];
                let display = &rest[comma + 1..];
                let dur: f64 = dur_str.parse().unwrap_or(0.0);

                ext_info = Some((dur, display.to_string()));
            }
        } else if !line.starts_with('#') {
            let file_path = if path.parent().is_some() && !std::path::Path::new(line).is_absolute() {
                path.parent().unwrap().join(line)
            } else {
                PathBuf::from(line)
            };

            entries.push((file_path, ext_info.take()));
        }
    }
    entries
}


/// Save tracks as an extended m3u playlist.
///
/// Why: a playlist, or its selection, can be kept and loaded again.
///
/// When: as the user saves the playlist or the selection, from the command
/// line of [`crate::app::App`].
///
/// How: writes `#EXTM3U`, then for each track an `#EXTINF` line (length in
/// whole seconds, [`Track::display_name`]) and its path. An existing file
/// is replaced.
///
/// # Arguments
///
/// * `path` - Path of the m3u file to write.
/// * `tracks` - The tracks, in playlist order.
///
/// # Errors
///
/// The I/O error when the file cannot be created or written.
pub fn save_m3u<'a>(path: &Path, tracks: impl IntoIterator<Item = &'a Track>) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    writeln!(f, "#EXTM3U")?;
    for track in tracks {
        let dur = track.duration_secs as i64;
        let display = track.display_name();

        writeln!(f, "#EXTINF:{},{}", dur, display)?;
        writeln!(f, "{}", track.path.display())?;
    }
    Ok(())
}


/// List the entries of a playlist source. Tags are not read.
///
/// Why: listing is quick, reading tags is not; the caller can compare the
/// entries with what it has, and read the tags of the new ones only.
///
/// When: as a playlist or the collection is loaded, as a watched source
/// changes, and as the order of the source is restored (see
/// [`crate::app::App`]); through [`load_playlist`] for an inserted file.
///
/// How: a directory gives its audio files ([`scan_directory`]), a `.m3u`
/// file its entries ([`parse_m3u`]); any other path is a single file.
///
/// # Arguments
///
/// * `source` - Directory, m3u playlist or single track.
///
/// # Returns
///
/// The entries, in the order of the source.
pub fn source_entries(source: &Path) -> Vec<Entry> {
    if source.is_dir() {
        scan_directory(source)
    } else if source.extension().and_then(|e| e.to_str()) == Some("m3u") {
        parse_m3u(source)
    } else {
        // Treat as single file
        vec![(source.to_path_buf(), None)]
    }
}


/// Read a playlist source into tracks.
///
/// Why: inserting a file or a playlist needs its tracks at once.
///
/// When: as the user inserts a file, directory or playlist with `i`.
///
/// How: [`source_entries`], then [`load_entries`].
///
/// # Arguments
///
/// * `source` - Directory, m3u playlist or single track.
///
/// # Returns
///
/// The tracks, in the order of the source.
pub fn load_playlist(source: &Path) -> Vec<Track> {
    load_entries(source_entries(source))
}


/// Tell whether `path` is a stream URL ("https://…") rather than a file.
///
/// Why: a stream cannot be read ahead nor checked on disk.
///
/// When: by [`crate::app::App`], before analyzing a track, and as a saved
/// session is restored, to keep its streams although they are no files.
///
/// How: it starts with a scheme, a letter then letters, digits, `+`, `-`
/// or `.`, followed by "://".
///
/// # Arguments
///
/// * `path` - Path or URL of a track.
///
/// # Returns
///
/// `true` for a stream URL, `false` for a file or a non-Unicode path.
pub fn is_stream(path: &Path) -> bool {
    let Some(text) = path.to_str() else { return false };
    let Some((scheme, _)) = text.split_once("://") else { return false };

    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
}


/// Read the radio stations of a radios.rc file, in the order of the file.
///
/// Why: the stations are shared with other players through this file.
///
/// When: as the stations are shown or played again, by
/// [`crate::app::App`], and by the configuration check of `main`, which
/// counts them.
///
/// How: reads the file, then [`parse_radios`] does the rest.
///
/// # Arguments
///
/// * `path` - Path of the radios.rc file.
///
/// # Returns
///
/// The stations, as tracks whose path is the stream URL; empty if the file
/// lists none.
///
/// # Errors
///
/// The I/O error when the file cannot be read, `NotFound` when it is
/// missing.
pub fn load_radios(path: &Path) -> std::io::Result<Vec<Track>> {
    Ok(parse_radios(&std::fs::read_to_string(path)?))
}


/// Parse the radio stations of the content of a radios.rc file.
///
/// Why: the reading is kept apart from the file so that it can be tested.
///
/// When: by [`load_radios`].
///
/// How: each `[section]` with a `stream` key is a station, titled by its
/// `station` key or else by its URL. Other keys are ignored: the file
/// may belong to other applications too, and tmms never writes it. Python's
/// configparser writes `%` as `%%`: `%%` is read as `%`. A `[DEFAULT]`
/// section, holding values for the other ones, is no station. Blank lines
/// and `#` or `;` comments are skipped.
///
/// # Arguments
///
/// * `content` - Text of the file.
///
/// # Returns
///
/// The stations, in the order of the file, with no tag but the title and a
/// length of 0.
fn parse_radios(content: &str) -> Vec<Track> {
    // (station, stream) of each section, in order
    let mut sections: Vec<(Option<String>, Option<String>)> = Vec::new();
    let mut in_default = false;

    for line in content.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_default = line == "[DEFAULT]";
            if !in_default {
                sections.push((None, None));
            }
            continue;
        }
        // Keys before the first section, or in [DEFAULT], belong to no station
        if in_default {
            continue;
        }
        let (Some(section), Some((key, value))) = (sections.last_mut(), line.split_once('=')) else {
            continue;
        };
        let value = value.trim().replace("%%", "%");
        match key.trim() {
            "station" => section.0 = Some(value),
            "stream" => section.1 = Some(value),
            _ => {}
        }
    }
    sections.into_iter()
        .filter_map(|(station, stream)| {
            let stream = stream.filter(|s| !s.is_empty())?;
            let title = station.filter(|s| !s.is_empty()).unwrap_or_else(|| stream.clone());

            Some(Track {
                path: PathBuf::from(stream),
                title,
                artist: String::new(),
                album: String::new(),
                genre: String::new(),
                year: None,
                track_number: None,
                duration_secs: 0.0,
            })
        })
        .collect()
}

// The reordering functions below return the order they applied: the track
// now at position `i` was at position `order[i]`. Callers use it to follow
// tracks known by index (the playing one, the selection).

/// What a playlist can be sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    /// Artist, then album, track number, title.
    Artist,
    /// Title alone.
    Title,
    /// Album, then track number, title.
    Album,
    /// Genre, then artist, album, track number, title.
    Genre,
    /// Year, then artist, album, track number, title.
    Year,
}


/// Fold an accented letter or a ligature to its base letters.
///
/// Why: sorting must not tell "é" from "e", nor "œ" from "oe".
///
/// When: by [`sort_key`], for each character.
///
/// How: looks the letter up in a table of the lowercase Latin letters
/// with accents, and of the ligatures.
///
/// # Arguments
///
/// * `c` - A lowercase character.
///
/// # Returns
///
/// The base letters of a lowercase Latin letter, or None when it has no
/// accent or ligature to fold.
fn fold_char(c: char) -> Option<&'static str> {
    let base = match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĵ' => "j",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' => "t",
        'þ' => "th",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => return None,
    };

    Some(base)
}


/// Reduce `text` to what sorting compares.
///
/// Why: "Été" must sort with "ete", "Œuvre" with "oeuvre" and "t.A.T.u."
/// with "tatu".
///
/// When: by [`cmp_text`], for each value compared.
///
/// How: lowercases, folds accents and ligatures with [`fold_char`], and
/// keeps only letters and digits. Spaces, punctuation and combining marks
/// (accents of decomposed text) are dropped.
///
/// # Arguments
///
/// * `text` - A tag value or a file name.
///
/// # Returns
///
/// The letters and digits of `text`, lowercased, without accents and with
/// ligatures split.
fn sort_key(text: &str) -> String {
    let mut key = String::with_capacity(text.len());

    for c in text.chars().flat_map(char::to_lowercase) {
        match fold_char(c) {
            Some(base) => key.push_str(base),
            None if c.is_alphanumeric() => key.push(c),
            None => {}
        }
    }
    key
}


/// Compare two tag values, whatever their case, accents or punctuation.
///
/// Why: people expect "Étoile" next to "Eva", not after "Zoé", and an
/// untagged track out of the way.
///
/// When: by [`cmp_tracks`] for the tags, and by [`cmp_paths`] for the
/// names of a path.
///
/// How: compares the [`sort_key`]s, then the lowercased values, so that
/// values equal but for case, accents or punctuation keep a stable order.
/// Untagged (empty) values go last.
///
/// # Arguments
///
/// * `a` - First value.
/// * `b` - Second value.
///
/// # Returns
///
/// The order of `a` relative to `b`.
fn cmp_text(a: &str, b: &str) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (false, false) => sort_key(a).cmp(&sort_key(b))
            .then_with(|| a.to_lowercase().cmp(&b.to_lowercase())),
        (a_empty, b_empty) => a_empty.cmp(&b_empty),
    }
}


/// Compare two numeric tag values, untagged (None) last.
///
/// Why: an untagged track must not come before the tagged ones.
///
/// When: by [`cmp_tracks`], for the year and the track number.
///
/// How: compares the numbers when both are tagged; otherwise the
/// untagged one goes last.
///
/// # Arguments
///
/// * `a` - First value.
/// * `b` - Second value.
///
/// # Returns
///
/// The order of `a` relative to `b`.
fn cmp_number(a: Option<u32>, b: Option<u32>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => a.is_none().cmp(&b.is_none()),
    }
}


/// Compare two tracks by `key`, with its tie-breakers.
///
/// Why: sorting by artist alone would mix up the albums of an artist.
///
/// When: by [`sort_by`] and [`append_sorted`].
///
/// How: compares the field of `key`, then its tie-breakers, as each
/// [`SortKey`] variant lists them.
///
/// # Arguments
///
/// * `a` - First track.
/// * `b` - Second track.
/// * `key` - What to sort by.
///
/// # Returns
///
/// The order of `a` relative to `b`.
fn cmp_tracks(a: &Track, b: &Track, key: SortKey) -> Ordering {
    let in_album = || cmp_number(a.track_number, b.track_number)
        .then_with(|| cmp_text(&a.title, &b.title));
    let by_artist = || cmp_text(&a.artist, &b.artist)
        .then_with(|| cmp_text(&a.album, &b.album))
        .then_with(in_album);

    match key {
        SortKey::Artist => by_artist(),
        SortKey::Title => cmp_text(&a.title, &b.title),
        SortKey::Album => cmp_text(&a.album, &b.album).then_with(in_album),
        SortKey::Genre => cmp_text(&a.genre, &b.genre).then_with(by_artist),
        SortKey::Year => cmp_number(a.year, b.year).then_with(by_artist),
    }
}


/// Sort `tracks` by `key`.
///
/// Why: the user sorts the playlist, and the collection is shown sorted.
///
/// When: as the user picks a key in the sort menu, as a sorted list takes
/// new tracks, as a session is resumed, and as the collection is loaded
/// (see [`crate::app::App`]).
///
/// How: sorts the indices with [`cmp_tracks`], stably, then applies that
/// order with [`apply_order`].
///
/// # Arguments
///
/// * `tracks` - The tracks, sorted in place.
/// * `key` - What to sort by.
///
/// # Returns
///
/// The order applied: the track now at position `i` was at `order[i]`.
pub fn sort_by(tracks: &mut Vec<Track>, key: SortKey) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tracks.len()).collect();

    order.sort_by(|&a, &b| cmp_tracks(&tracks[a], &tracks[b], key));
    apply_order(tracks, &order);
    order
}


/// Add `new` tracks at the end of `tracks`, sorted by `key` among
/// themselves; the tracks already there do not move.
///
/// Why: new tracks must be easy to find, without moving the tracks the
/// user is looking at, nor the playing one.
///
/// When: as a list takes the new tracks of its source or of the
/// collection, and as a saved session gets the tracks it did not list (see
/// [`crate::app::App`]).
///
/// How: sorts `new` with [`cmp_tracks`], then appends it.
///
/// # Arguments
///
/// * `tracks` - The list, extended in place.
/// * `new` - The tracks to add.
/// * `key` - What to sort the new tracks by.
pub fn append_sorted(tracks: &mut Vec<Track>, mut new: Vec<Track>, key: SortKey) {
    new.sort_by(|a, b| cmp_tracks(a, b, key));
    tracks.extend(new);
}


/// Shuffle `tracks`.
///
/// Why: the user may want the playlist in random order.
///
/// When: as the user presses `r`.
///
/// How: a Fisher-Yates shuffle of the indices, driven by a linear
/// congruential generator seeded with the nanoseconds of the clock, then
/// [`apply_order`]. It needs no extra crate and is no cryptographic
/// randomness.
///
/// # Arguments
///
/// * `tracks` - The tracks, shuffled in place.
///
/// # Returns
///
/// The order applied: the track now at position `i` was at `order[i]`.
pub fn randomize(tracks: &mut Vec<Track>) -> Vec<usize> {
    // Simple Fisher-Yates using std
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(42);
    let mut order: Vec<usize> = (0..tracks.len()).collect();
    let mut state = seed;
    for i in (1..order.len()).rev() {
        // LCG random
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let j = (state >> 33) as usize % (i + 1);
        order.swap(i, j);
    }
    apply_order(tracks, &order);
    order
}


/// Put `tracks` back in the order of `source`.
///
/// Why: the user can undo any sort or shuffle.
///
/// When: as the user picks `o` (original) in the sort menu, the source
/// read again.
///
/// How: gives each track the rank of its path in `source`. A path listed
/// several times keeps its occurrences in order; tracks the source does
/// not list (inserted with `i`) go last, in their current order. Then a
/// stable sort by rank, and [`apply_order`].
///
/// # Arguments
///
/// * `tracks` - The tracks, reordered in place.
/// * `source` - The paths of the playlist source as loaded, in order.
///
/// # Returns
///
/// The order applied: the track now at position `i` was at `order[i]`.
pub fn restore_order(tracks: &mut Vec<Track>, source: &[PathBuf]) -> Vec<usize> {
    let mut ranks: HashMap<&Path, VecDeque<usize>> = HashMap::new();

    for (rank, path) in source.iter().enumerate() {
        ranks.entry(path.as_path()).or_default().push_back(rank);
    }
    let keys: Vec<usize> = tracks.iter()
        .map(|t| ranks.get_mut(t.path.as_path())
            .and_then(VecDeque::pop_front)
            .unwrap_or(usize::MAX))
        .collect();
    let mut order: Vec<usize> = (0..tracks.len()).collect();

    // Stable: the unlisted tracks keep their order
    order.sort_by_key(|&i| keys[i]);
    apply_order(tracks, &order);
    order
}


/// Rearrange `tracks` so that the track at position `i` is the one that was
/// at `order[i]`.
///
/// Why: the reordering functions compute an order of indices, which they
/// also return to the caller.
///
/// When: by [`sort_by`], [`randomize`] and [`restore_order`].
///
/// How: moves each track out of a slot vector, in the order of `order`,
/// without cloning. An index out of range or repeated is skipped.
///
/// # Arguments
///
/// * `tracks` - The tracks, rearranged in place.
/// * `order` - A permutation of the indices of `tracks`.
fn apply_order(tracks: &mut Vec<Track>, order: &[usize]) {
    let mut slots: Vec<Option<Track>> = std::mem::take(tracks).into_iter().map(Some).collect();

    *tracks = order.iter().filter_map(|&i| slots[i].take()).collect();
}


#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn text_sorts_without_regard_to_accents() {
        let mut words = vec!["Zoé", "été", "Eva", "Œuvre", "ovni", "Étoile", "Ève", "", "e\u{301}cole"];

        words.sort_by(|a, b| cmp_text(a, b));
        assert_eq!(words, ["e\u{301}cole", "été", "Étoile", "Eva", "Ève", "Œuvre", "ovni", "Zoé", ""]);
    }


    #[test]
    fn text_sorts_without_regard_to_punctuation() {
        let mut words = vec!["A-ha", "Status Quo", "AC DC", "t.A.T.u.", "Aaron", "Tagada Jones", "Accept"];

        words.sort_by(|a, b| cmp_text(a, b));
        assert_eq!(words, ["Aaron", "Accept", "AC DC", "A-ha", "Status Quo", "Tagada Jones", "t.A.T.u."]);
    }


    #[test]
    fn directories_list_in_the_order_of_the_sort() {
        let mut paths: Vec<PathBuf> = [
            "/m/Zz Top - La Grange.mp3",
            "/m/t.A.T.u. - All The Things She Said.mp3",
            "/m/Måneskin - Beggin'.mp3",
            "/m/Étienne Daho - Duel au soleil.mp3",
            "/m/live/AIR - Sexy Boy.mp3",
            "/m/Europe - The Final Countdown.mp3",
            "/m/Manau - La Tribu de Dana.mp3",
            "/m/Tagada Jones - Mort aux cons.mp3",
        ].iter().map(PathBuf::from).collect();

        paths.sort_by(|a, b| cmp_paths(a, b));
        assert_eq!(paths, [
            "/m/Étienne Daho - Duel au soleil.mp3",
            "/m/Europe - The Final Countdown.mp3",
            "/m/live/AIR - Sexy Boy.mp3",
            "/m/Manau - La Tribu de Dana.mp3",
            "/m/Måneskin - Beggin'.mp3",
            "/m/Tagada Jones - Mort aux cons.mp3",
            "/m/t.A.T.u. - All The Things She Said.mp3",
            "/m/Zz Top - La Grange.mp3",
        ].map(PathBuf::from));
    }


    #[test]
    fn restored_order_follows_the_source() {
        let track = |path: &str| Track {
            path: PathBuf::from(path),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            genre: String::new(),
            year: None,
            track_number: None,
            duration_secs: 0.0,
        };
        let source: Vec<PathBuf> = ["/a", "/b", "/a", "/c"].iter().map(PathBuf::from).collect();
        // Sorted, "/x" and "/y" inserted from elsewhere
        let mut tracks: Vec<Track> = ["/y", "/c", "/a", "/x", "/b", "/a"]
            .iter().map(|p| track(p)).collect();

        let order = restore_order(&mut tracks, &source);
        let paths: Vec<&str> = tracks.iter().map(|t| t.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/a", "/b", "/a", "/c", "/y", "/x"]);
        assert_eq!(order, [2, 4, 5, 1, 0, 3]);
    }


    #[test]
    fn new_tracks_are_sorted_among_themselves_at_the_end() {
        let track = |path: &str, artist: &str| Track {
            path: PathBuf::from(path),
            title: String::new(),
            artist: artist.to_string(),
            album: String::new(),
            genre: String::new(),
            year: None,
            track_number: None,
            duration_secs: 0.0,
        };
        // Shuffled: the tracks already there stay where they are
        let mut tracks = vec![track("/z", "Zz Top"), track("/a", "AIR")];
        let new = vec![track("/m", "Manau"), track("/e", "Europe"), track("/b", "")];

        append_sorted(&mut tracks, new, SortKey::Artist);
        let paths: Vec<&str> = tracks.iter().map(|t| t.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/z", "/a", "/e", "/m", "/b"], "untagged last");
    }


    #[test]
    fn streams_are_told_from_files() {
        assert!(is_stream(Path::new("https://icecast.rtl.fr/rtl-1-44-128")));
        assert!(is_stream(Path::new("http://host:8000/live")));
        assert!(is_stream(Path::new("rtmp+tls://host/live")));
        assert!(!is_stream(Path::new("/home/me/Music/a.flac")));
        assert!(!is_stream(Path::new("Music/a.flac")));
        assert!(!is_stream(Path::new("/odd/dir://name.mp3")), "not a scheme");
        assert!(!is_stream(Path::new("://host")), "empty scheme");
        assert!(!is_stream(Path::new("1http://host")), "scheme starts with a digit");
    }


    const RADIOS: &str = "\
# This file is rewritten by radio: comments are not preserved.
[Radio 0]
station = RTL
stream = https://icecast.rtl.fr/rtl-1-44-128
preload = yes

; another comment style
[Radio 1]
station=Chérie FM
stream=https://scdn.nrjaudio.fm/audio1/fr/30201/mp3_128.mp3?a=b

[Radio 2]
station = Radio 100%%
stream = http://host/radio%%20100.mp3
";


    #[test]
    fn radios_are_read_in_order() {
        let stations = parse_radios(RADIOS);
        let found: Vec<(&str, &Path)> =
            stations.iter().map(|t| (t.title.as_str(), t.path.as_path())).collect();

        assert_eq!(found, [
            ("RTL", Path::new("https://icecast.rtl.fr/rtl-1-44-128")),
            ("Chérie FM", Path::new("https://scdn.nrjaudio.fm/audio1/fr/30201/mp3_128.mp3?a=b")),
            ("Radio 100%", Path::new("http://host/radio%20100.mp3")),
        ]);
        assert!(stations.iter().all(|t| t.artist.is_empty() && t.duration_secs == 0.0));
    }


    #[test]
    fn default_section_is_no_station() {
        let content = "\
[DEFAULT]
audio_buffer = 0.1
stream = http://default/stream

[fip]
station = FIP
stream = https://icecast.radiofrance.fr/fip-hifi.aac
preload = yes

[DEFAULT]
station = Not a station
";
        let stations = parse_radios(content);

        assert_eq!(stations.len(), 1, "[DEFAULT] is no station");
        assert_eq!(stations[0].title, "FIP", "its keys go to no other section");
        assert_eq!(stations[0].path, Path::new("https://icecast.radiofrance.fr/fip-hifi.aac"));
    }


    #[test]
    fn radios_without_stream_or_name() {
        let content = "\
stream = http://before/any/section
[No stream]
station = Silent
[No name]
stream = http://host/live
[Empty stream]
station = Empty
stream =
";
        let stations = parse_radios(content);

        assert_eq!(stations.len(), 1, "a station needs a stream, in a section");
        assert_eq!(stations[0].title, "http://host/live", "untitled: the URL");
    }


    /// lofty 0.18 rounded the length of a frame to the millisecond: MP3 files
    /// at 44.1 kHz came out 0.5 % too short, 1 to 2 seconds for a song.
    #[test]
    fn mp3_durations_are_exact() {
        let path = std::env::temp_dir().join(format!("tmms-duration-{}.mp3", std::process::id()));
        let made = std::process::Command::new("ffmpeg")
            .args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi",
                   "-i", "sine=frequency=440:duration=120:sample_rate=44100", "-c:a", "libmp3lame"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());

        if !made {
            eprintln!("ffmpeg or its MP3 encoder not found: skipped");
            return;
        }
        let duration = read_metadata(&path).duration_secs;
        let _ = std::fs::remove_file(&path);
        assert!((duration - 120.0).abs() < 0.2, "{duration} s instead of 120");
    }
}

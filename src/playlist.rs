use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;


const AUDIO_EXTS: &[&str] = &["mp3", "flac", "ogg", "wav", "m4a", "opus", "aac", "wma"];


#[derive(Debug, Clone)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: Option<u32>,
    /// Position of the track on its album
    pub track_number: Option<u32>,
    pub duration_secs: f64,
}


/// What a file's tags gave us. Empty or None fields mean "not tagged".
#[derive(Default)]
struct TrackMeta {
    title: String,
    artist: String,
    album: String,
    genre: String,
    year: Option<u32>,
    track_number: Option<u32>,
    duration_secs: f64,
}


impl Track {
    pub fn display_name(&self) -> String {
        if !self.artist.is_empty() {
            format!("{} - {}", self.artist, self.title)
        } else {
            self.title.clone()
        }
    }


    pub fn duration_str(&self) -> String {
        let secs = self.duration_secs as u64;

        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}


fn read_metadata(path: &Path) -> TrackMeta {
    use lofty::{Accessor, AudioFile, ItemKey, TaggedFileExt, read_from_path};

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
fn split_display(display: &str) -> (String, String) {
    match display.find(" - ") {
        Some(idx) => (display[idx + 3..].to_string(), display[..idx].to_string()),
        None => (display.to_string(), String::new()),
    }
}


/// Build a track from its tags. `ext_info` carries the duration and display
/// name of the `#EXTINF` line when the track comes from an m3u playlist: tags
/// win, `#EXTINF` fills the gaps. Without it, an untitled file falls back to
/// its file name.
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
/// when it came from an m3u file.
pub type Entry = (PathBuf, Option<(f64, String)>);


/// Threads to use for tag reading. Tag reading is I/O bound and independent
/// per file, so it scales with the number of cores up to a sane cap.
fn worker_count(entries: usize) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    cpus.clamp(1, 8).min(entries.max(1))
}


/// Read the tags of every entry, in parallel, preserving the input order.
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


/// The audio files under `dir`, sorted by path.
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


/// Order of two paths, directory by directory, each name compared as a tag
/// value (`cmp_text`): the order of `ls`, whatever the case, accents or
/// punctuation.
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


/// The entries of an m3u playlist, in order.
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


/// The entries of a playlist source: the audio files of a directory, the
/// entries of an m3u playlist, or a single file. Tags are not read.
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


pub fn load_playlist(source: &Path) -> Vec<Track> {
    load_entries(source_entries(source))
}


/// Whether `path` is a stream URL ("https://…") rather than a file: it
/// starts with a scheme, a letter then letters, digits, `+`, `-` or `.`,
/// followed by "://".
pub fn is_stream(path: &Path) -> bool {
    let Some(text) = path.to_str() else { return false };
    let Some((scheme, _)) = text.split_once("://") else { return false };

    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
}


/// The radio stations of a radios.rc file, in the order of the file. Each
/// `[section]` with a `stream` key is a station, titled by its `station` key
/// or else by its URL. Other keys are ignored: the file belongs to other
/// applications too, and tmms never writes it. Older versions of radio wrote
/// it with Python's configparser, which writes `%` as `%%`. A `[DEFAULT]`
/// section, holding values for the other ones, is no station.
pub fn load_radios(path: &Path) -> std::io::Result<Vec<Track>> {
    Ok(parse_radios(&std::fs::read_to_string(path)?))
}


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
    /// Artist, then album, track number, title
    Artist,
    Title,
    /// Album, then track number, title
    Album,
    /// Genre, then artist, album, track number, title
    Genre,
    /// Year, then artist, album, track number, title
    Year,
}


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


/// The letters and digits of `text`, lowercased, without accents and with
/// ligatures split, so that "Été" sorts with "ete", "Œuvre" with "oeuvre"
/// and "t.A.T.u." with "tatu". Spaces, punctuation and combining marks
/// (accents of decomposed text) are dropped.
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


/// Case-, accent- and punctuation-insensitive order of two tag values,
/// untagged (empty) last. Values equal but for case, accents or punctuation
/// keep a stable order.
fn cmp_text(a: &str, b: &str) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (false, false) => sort_key(a).cmp(&sort_key(b))
            .then_with(|| a.to_lowercase().cmp(&b.to_lowercase())),
        (a_empty, b_empty) => a_empty.cmp(&b_empty),
    }
}


/// Order of two numeric tag values, untagged (None) last.
fn cmp_number(a: Option<u32>, b: Option<u32>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => a.is_none().cmp(&b.is_none()),
    }
}


/// Order of two tracks by `key`, with its tie-breakers.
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


pub fn sort_by(tracks: &mut Vec<Track>, key: SortKey) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tracks.len()).collect();

    order.sort_by(|&a, &b| cmp_tracks(&tracks[a], &tracks[b], key));
    apply_order(tracks, &order);
    order
}


/// Add `new` tracks at the end of `tracks`, sorted by `key` among
/// themselves; the tracks already there do not move.
pub fn append_sorted(tracks: &mut Vec<Track>, mut new: Vec<Track>, key: SortKey) {
    new.sort_by(|a, b| cmp_tracks(a, b, key));
    tracks.extend(new);
}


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


/// Put `tracks` back in the order of `source`, the paths of the playlist
/// source as loaded. A path listed several times keeps its occurrences in
/// order; tracks the source does not list (inserted with `i`) go last, in
/// their current order.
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
}

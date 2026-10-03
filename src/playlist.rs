use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const AUDIO_EXTS: &[&str] = &["mp3", "flac", "ogg", "wav", "m4a", "opus", "aac", "wma"];

#[derive(Debug, Clone)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub genre: String,
    pub duration_secs: f64,
}

/// What a file's tags gave us. Empty fields mean "not tagged".
struct TrackMeta {
    title: String,
    artist: String,
    genre: String,
    duration_secs: f64,
}

impl TrackMeta {
    fn empty() -> Self {
        TrackMeta {
            title: String::new(),
            artist: String::new(),
            genre: String::new(),
            duration_secs: 0.0,
        }
    }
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
    use lofty::{AudioFile, ItemKey, TaggedFileExt, read_from_path};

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
                genre: read(&ItemKey::Genre),
                duration_secs,
            }
        }
        Err(_) => TrackMeta::empty(),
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
    let TrackMeta { mut title, mut artist, genre, mut duration_secs } = meta;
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
    Track { path, title, artist, genre, duration_secs }
}

pub fn load_track(path: PathBuf) -> Track {
    let meta = read_metadata(&path);
    build_track(path, meta, None)
}

/// One playlist entry waiting for its tags: a path plus the `#EXTINF` data
/// when it came from an m3u file.
type Entry = (PathBuf, Option<(f64, String)>);

/// Threads to use for tag reading. Tag reading is I/O bound and independent
/// per file, so it scales with the number of cores up to a sane cap.
fn worker_count(entries: usize) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    cpus.clamp(1, 8).min(entries.max(1))
}

/// Read the tags of every entry, in parallel, preserving the input order.
fn load_tracks(entries: Vec<Entry>) -> Vec<Track> {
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

pub fn scan_directory(dir: &Path) -> Vec<Track> {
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
    paths.sort();
    load_tracks(paths.into_iter().map(|path| (path, None)).collect())
}

pub fn load_m3u(path: &Path) -> Vec<Track> {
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
    load_tracks(entries)
}

pub fn save_m3u(path: &Path, tracks: &[Track]) -> std::io::Result<()> {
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

pub fn load_playlist(source: &Path) -> Vec<Track> {
    if source.is_dir() {
        scan_directory(source)
    } else if source.extension().and_then(|e| e.to_str()) == Some("m3u") {
        load_m3u(source)
    } else {
        // Treat as single file
        vec![load_track(source.to_path_buf())]
    }
}

// The reordering functions below return the order they applied: the track
// now at position `i` was at position `order[i]`. Callers use it to follow
// tracks known by index (the playing one, the selection).

pub fn sort_by_artist(tracks: &mut Vec<Track>) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tracks.len()).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (&tracks[a], &tracks[b]);
        a.artist.to_lowercase().cmp(&b.artist.to_lowercase())
            .then(a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    apply_order(tracks, &order);
    order
}

pub fn sort_by_title(tracks: &mut Vec<Track>) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tracks.len()).collect();
    order.sort_by(|&a, &b| {
        tracks[a].title.to_lowercase().cmp(&tracks[b].title.to_lowercase())
    });
    apply_order(tracks, &order);
    order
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

/// Rearrange `tracks` so that the track at position `i` is the one that was
/// at `order[i]`.
fn apply_order(tracks: &mut Vec<Track>, order: &[usize]) {
    let mut slots: Vec<Option<Track>> = std::mem::take(tracks).into_iter().map(Some).collect();
    *tracks = order.iter().filter_map(|&i| slots[i].take()).collect();
}

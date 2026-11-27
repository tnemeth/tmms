use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

use crate::playlist::SortKey;


/// What happens at the end of a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    /// Play the next track; stop after the last one
    #[default]
    Off,
    /// Play the same track again
    Track,
    /// Play the next track; go back to the first after the last one
    List,
}


impl RepeatMode {
    pub fn next(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::Track,
            RepeatMode::Track => RepeatMode::List,
            RepeatMode::List => RepeatMode::Off,
        }
    }
}


/// Which list is shown and played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// The playlist: files, from a directory, an m3u or a single file
    #[default]
    Playlist,
    /// The radio stations, the playlist being set aside
    Radio,
    /// The tracks of the collection, sorted, the playlist being set aside
    Collection,
}


#[derive(Debug, Serialize, Deserialize, Default)]
pub struct State {
    pub playlist_path: Option<String>,
    /// Position of the playing track, for state files without
    /// `current_track`; still written for older versions of tmms
    pub current_index: Option<usize>,
    pub time_position: Option<f64>,
    /// Positions of the selected tracks, for state files without
    /// `selected_tracks`; still written for older versions of tmms
    pub selected_indices: Vec<usize>,
    /// Path of the playing track: the playlist is reloaded in the order of
    /// its source, where a position would point to another track once the
    /// playlist was sorted or shuffled, or its source changed
    #[serde(default)]
    pub current_track: Option<String>,
    /// Paths of the selected tracks; None in state files written before
    #[serde(default)]
    pub selected_tracks: Option<Vec<String>>,
    // Missing from state files written before repeat modes existed
    #[serde(default)]
    pub repeat: RepeatMode,
    /// Position in `color_theme` of the colors last used, to cycle
    #[serde(default)]
    pub colors_index: Option<usize>,
    /// mpv volume, in percent
    #[serde(default)]
    pub volume: Option<f64>,
    /// Radio or playlist shown last; the playlist fields above describe the
    /// playlist either way
    #[serde(default)]
    pub mode: Mode,
    /// URL of the station played last
    #[serde(default)]
    pub radio_station: Option<String>,
    /// Order the playlist was sorted by; None when in the order of its
    /// source or shuffled
    #[serde(default)]
    pub sort: Option<SortKey>,
    /// The playlist was shuffled
    #[serde(default)]
    pub shuffled: bool,
    /// Paths of the playlist's tracks, in the order shown: sorted, shuffled,
    /// with the tracks inserted; None in state files written before
    #[serde(default)]
    pub tracks: Option<Vec<String>>,
    /// Paths of the collection's files, to tell those stored while tmms was
    /// not running; None in state files written before, or with no
    /// collection
    #[serde(default)]
    pub collection_files: Option<Vec<String>>,
}


fn state_path() -> PathBuf {
    let config_dir = if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        PathBuf::from(xdg)
    } else {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        let mut p = PathBuf::from(home);

        p.push(".config");
        p
    };
    let mut p = config_dir;

    p.push("tmms");
    p.push("state.json");
    p
}


pub fn load_state() -> State {
    let path = state_path();

    if path.exists() {
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(s) = serde_json::from_str::<State>(&content) {
                return s;
            }
        }
    }
    State::default()
}


pub fn save_state(state: &State) {
    let path = state_path();

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(state) {
        let _ = fs::write(&path, json);
    }
}

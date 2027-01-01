//! The session saved between two runs of tmms.
//!
//! [`State`] is written to `state.json` in the config directory when tmms
//! quits, and read back at the next launch to resume the playlist, the
//! playing track, its position and the other settings changed from keys.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

use crate::playlist::SortKey;


/// What happens at the end of a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    /// Play the next track; stop after the last one.
    #[default]
    Off,
    /// Play the same track again.
    Track,
    /// Play the next track; go back to the first after the last one.
    List,
}


impl RepeatMode {
    /// Return the mode that follows this one in the cycle.
    ///
    /// Why: a single key steps through the three modes.
    ///
    /// When: on the `l` key, in [`crate::app::App`]'s key handling.
    ///
    /// How: [`Off`](Self::Off) goes to [`Track`](Self::Track), then
    /// [`List`](Self::List), then back to [`Off`](Self::Off).
    ///
    /// # Returns
    ///
    /// The next repeat mode.
    pub fn next(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::Track,
            RepeatMode::Track => RepeatMode::List,
            RepeatMode::List => RepeatMode::Off,
        }
    }
}


/// The session of the playlist, as saved in `state.json` between two runs.
///
/// Fields added after the first versions carry `#[serde(default)]`, so that
/// older state files still load; some older fields are still written for
/// older versions of tmms.
#[derive(Debug, Serialize, Deserialize, Default)]
pub struct State {
    /// Absolute path the playlist was loaded from (directory, m3u playlist
    /// or file); `None` once the playlist was emptied.
    pub playlist_path: Option<String>,
    /// Position of the playing track (0-based), for state files without
    /// [`current_track`](Self::current_track); still written for older
    /// versions of tmms.
    pub current_index: Option<usize>,
    /// Playback position in the playing track, in seconds; 0 when no track
    /// plays.
    pub time_position: Option<f64>,
    /// Positions of the selected tracks (0-based, ascending), for state
    /// files without [`selected_tracks`](Self::selected_tracks); still
    /// written for older versions of tmms.
    pub selected_indices: Vec<usize>,
    /// Path of the playing track: the playlist is reloaded in the order of
    /// its source, where a position would point to another track once the
    /// playlist was sorted or shuffled, or its source changed.
    #[serde(default)]
    pub current_track: Option<String>,
    /// Path of the playlist's track played last, playing or not: the cursor
    /// comes back on it; `None` in state files written before.
    #[serde(default)]
    pub last_track: Option<String>,
    /// Paths of the selected tracks; `None` in state files written before.
    #[serde(default)]
    pub selected_tracks: Option<Vec<String>>,
    /// What happens at the end of a track. Missing from state files written
    /// before repeat modes existed: [`RepeatMode::Off`] then.
    #[serde(default)]
    pub repeat: RepeatMode,
    /// Position (0-based) in `color_theme` of the colors last used, to
    /// cycle; see [`crate::config::Config::colors_index`].
    #[serde(default)]
    pub colors_index: Option<usize>,
    /// mpv volume, in percent (0–100 by default).
    #[serde(default)]
    pub volume: Option<f64>,
    /// URL of the station played last.
    #[serde(default)]
    pub radio_station: Option<String>,
    /// Order the playlist was sorted by; `None` when in the order of its
    /// source or shuffled.
    #[serde(default)]
    pub sort: Option<SortKey>,
    /// The playlist was shuffled.
    #[serde(default)]
    pub shuffled: bool,
    /// Paths of the playlist's tracks, in the order shown: sorted, shuffled,
    /// with the tracks inserted; `None` in state files written before.
    #[serde(default)]
    pub tracks: Option<Vec<String>>,
    /// Paths of the collection's files, to tell those stored while tmms was
    /// not running; `None` in state files written before, or with no
    /// collection.
    #[serde(default)]
    pub collection_files: Option<Vec<String>>,
}


/// Return the path of the state file.
///
/// Why: the session lives next to the configuration, in the tmms config
/// directory.
///
/// When: by [`load_state`] and [`save_state`].
///
/// How: `$XDG_CONFIG_HOME/tmms/state.json`, or else
/// `$HOME/.config/tmms/state.json`, with `/tmp` standing for an unset
/// `$HOME`. An empty `$XDG_CONFIG_HOME` counts as unset, as the XDG
/// specification asks.
///
/// # Returns
///
/// The path of `state.json`, whether it exists or not.
fn state_path() -> PathBuf {
    let config_dir = if let Some(xdg) = std::env::var("XDG_CONFIG_HOME").ok().filter(|s| !s.is_empty()) {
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


/// Read the session saved by the last run.
///
/// Why: tmms resumes where it was left, and a forced color theme or the
/// color cycle needs the colors used last.
///
/// When: at startup, in [`crate::app::App::new`] to resume the session,
/// and in [`crate::main`] and [`crate::check_config`] for
/// [`colors_index`](State::colors_index) before loading the configuration.
///
/// How: reads and parses the JSON file at [`state_path`]. Any problem
/// (missing file, unreadable, invalid JSON) gives the default state.
///
/// # Returns
///
/// The saved state, or [`State::default`] when there is none or it cannot
/// be read.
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


/// Write the session for the next run.
///
/// Why: the next launch resumes the playlist, track, position and settings
/// from it.
///
/// When: from [`crate::app::App`]'s own `save_state`, as tmms quits on `q`
/// or on SIGINT / SIGTERM.
///
/// How: creates the config directory if needed, then writes `state` as
/// pretty-printed JSON to [`state_path`]. Failures are ignored: losing the
/// session must not prevent quitting.
///
/// # Arguments
///
/// * `state` - Session to save.
pub fn save_state(state: &State) {
    let path = state_path();

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(state) {
        let _ = fs::write(&path, json);
    }
}

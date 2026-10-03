use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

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

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct State {
    pub playlist_path: Option<String>,
    pub current_index: Option<usize>,
    pub time_position: Option<f64>,
    pub selected_indices: Vec<usize>,
    // Missing from state files written before repeat modes existed
    #[serde(default)]
    pub repeat: RepeatMode,
    /// Position in `colors_from` of the colors last used, to cycle
    #[serde(default)]
    pub colors_index: Option<usize>,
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

pub fn save_state(
    playlist_path: Option<&str>,
    current_index: Option<usize>,
    time_position: Option<f64>,
    selected: &HashSet<usize>,
    repeat: RepeatMode,
    colors_index: Option<usize>,
) {
    let path = state_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let state = State {
        playlist_path: playlist_path.map(|s| s.to_string()),
        current_index,
        time_position,
        selected_indices: {
            let mut v: Vec<usize> = selected.iter().copied().collect();
            v.sort();
            v
        },
        repeat,
        colors_index,
    };
    if let Ok(json) = serde_json::to_string_pretty(&state) {
        let _ = fs::write(&path, json);
    }
}

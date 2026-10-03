use serde::Deserialize;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Deserialize, Clone)]
pub struct ColorsConfig {
    #[serde(default = "default_border")]
    pub border: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default = "default_now_playing")]
    pub now_playing: String,
    #[serde(default = "default_times")]
    pub times: String,
    #[serde(default = "default_filenames")]
    pub filenames: String,
    #[serde(default = "default_selected")]
    pub selected: String,
    /// Error messages in the status line
    #[serde(default = "default_error")]
    pub error: String,
    /// Played part of the progress bar; defaults to `times`
    #[serde(default)]
    pub progress: Option<String>,
    /// Remaining part of the progress bar (dimmed); defaults to `border`
    #[serde(default)]
    pub progress_bg: Option<String>,
}

fn default_border() -> String { "cyan".to_string() }
fn default_status() -> String { "yellow".to_string() }
fn default_now_playing() -> String { "green".to_string() }
fn default_times() -> String { "white".to_string() }
fn default_filenames() -> String { "white".to_string() }
fn default_selected() -> String { "blue".to_string() }
fn default_error() -> String { "red".to_string() }

impl Default for ColorsConfig {
    fn default() -> Self {
        ColorsConfig {
            border: default_border(),
            status: default_status(),
            now_playing: default_now_playing(),
            times: default_times(),
            filenames: default_filenames(),
            selected: default_selected(),
            error: default_error(),
            progress: None,
            progress_bg: None,
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
pub struct Config {
    #[serde(default)]
    pub colors: ColorsConfig,
    #[serde(default = "default_border_style")]
    pub border_style: String,
    /// Cell of the progress bar; must be one character, one column wide
    #[serde(default = "default_progress_char")]
    pub progress_char: String,
    /// Seconds before a non-error message leaves the status line (0: never)
    #[serde(default = "default_message_timeout")]
    pub message_timeout: u64,
    /// Mark the playback position with a full-height playhead
    #[serde(default = "default_progress_playhead")]
    pub progress_playhead: bool,
}

fn default_border_style() -> String { "double".to_string() }
pub fn default_progress_char() -> String { "🬋".to_string() }
fn default_progress_playhead() -> bool { true }
fn default_message_timeout() -> u64 { 4 }

impl Default for Config {
    fn default() -> Self {
        Config {
            colors: ColorsConfig::default(),
            border_style: default_border_style(),
            progress_char: default_progress_char(),
            progress_playhead: default_progress_playhead(),
            message_timeout: default_message_timeout(),
        }
    }
}

pub fn config_path() -> PathBuf {
    let mut p = dirs_config();
    p.push("tmms");
    p.push("config.toml");
    p
}

fn dirs_config() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        PathBuf::from(xdg)
    } else {
        let mut home = dirs_home();
        home.push(".config");
        home
    }
}

fn dirs_home() -> PathBuf {
    if let Ok(h) = std::env::var("HOME") {
        PathBuf::from(h)
    } else {
        PathBuf::from("/tmp")
    }
}

pub fn load_config() -> Config {
    let path = config_path();
    if path.exists() {
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(cfg) = toml::from_str::<Config>(&content) {
                return cfg;
            }
        }
    }
    Config::default()
}

pub fn color_to_ncurses(name: &str) -> i16 {
    match name.to_lowercase().as_str() {
        // Dark (standard) colors — 0-7
        "black"          => ncurses::COLOR_BLACK,
        "red"            => ncurses::COLOR_RED,
        "green"          => ncurses::COLOR_GREEN,
        "yellow"         => ncurses::COLOR_YELLOW,
        "blue"           => ncurses::COLOR_BLUE,
        "magenta"        => ncurses::COLOR_MAGENTA,
        "cyan"           => ncurses::COLOR_CYAN,
        "white"          => ncurses::COLOR_WHITE,
        // Light (bright) colors — 8-15
        "light_black"    | "gray"    | "grey"    => 8,
        "light_red"      | "bright_red"          => 9,
        "light_green"    | "bright_green"        => 10,
        "light_yellow"   | "bright_yellow"       => 11,
        "light_blue"     | "bright_blue"         => 12,
        "light_magenta"  | "bright_magenta"      => 13,
        "light_cyan"     | "bright_cyan"         => 14,
        "light_white"    | "bright_white"        => 15,
        _                => ncurses::COLOR_WHITE,
    }
}

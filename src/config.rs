use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use toml::{Table, Value};
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone)]
pub struct ColorsConfig {
    pub border: String,
    pub status: String,
    pub now_playing: String,
    pub times: String,
    pub filenames: String,
    pub selected: String,
    /// Error messages in the status line
    pub error: String,
    /// Played part of the progress bar; defaults to `times`
    pub progress: Option<String>,
    /// Remaining part of the progress bar (dimmed); defaults to `border`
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

#[derive(Debug, Clone)]
pub struct Config {
    pub colors: ColorsConfig,
    /// "double", "single" or "rounded"
    pub border_style: String,
    /// Cell of the progress bar; one character, one column wide
    pub progress_char: String,
    /// Seconds before a non-error message leaves the status line (0: never)
    pub message_timeout: u64,
    /// Mark the playback position with a full-height playhead
    pub progress_playhead: bool,
}

fn default_border_style() -> String { "double".to_string() }
pub fn default_progress_char() -> String { "▬".to_string() }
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

impl Config {
    /// Apply the settings of a parsed config file over the current ones. An
    /// invalid setting keeps its current value and is described in `errors`.
    pub fn apply(&mut self, table: &Table, errors: &mut Vec<String>) {
        for (key, value) in table {
            match key.as_str() {
                "border_style" => match value.as_str() {
                    Some(style @ ("double" | "single" | "rounded")) => {
                        self.border_style = style.to_string();
                    }
                    _ => errors.push(format!(
                        "{key}: expected \"double\", \"single\" or \"rounded\"")),
                },
                "progress_char" => match value.as_str() {
                    Some(c) if c.chars().count() == 1 && c.width() == 1 => {
                        self.progress_char = c.to_string();
                    }
                    _ => errors.push(format!("{key}: expected one character, one column wide")),
                },
                "message_timeout" => match value.as_integer() {
                    Some(n) if n >= 0 => self.message_timeout = n as u64,
                    _ => errors.push(format!("{key}: expected a number of seconds")),
                },
                "progress_playhead" => match value.as_bool() {
                    Some(b) => self.progress_playhead = b,
                    None => errors.push(format!("{key}: expected true or false")),
                },
                "colors" => match value.as_table() {
                    Some(colors) => self.colors.apply(colors, errors),
                    None => errors.push(format!("{key}: expected a [colors] table")),
                },
                _ => errors.push(format!("unknown setting '{key}'")),
            }
        }
    }
}

impl ColorsConfig {
    /// Apply a `[colors]` table, like `Config::apply`.
    fn apply(&mut self, table: &Table, errors: &mut Vec<String>) {
        for (key, value) in table {
            let slot: &mut String = match key.as_str() {
                "border" => &mut self.border,
                "status" => &mut self.status,
                "now_playing" => &mut self.now_playing,
                "times" => &mut self.times,
                "filenames" => &mut self.filenames,
                "selected" => &mut self.selected,
                "error" => &mut self.error,
                "progress" => self.progress.get_or_insert_with(String::new),
                "progress_bg" => self.progress_bg.get_or_insert_with(String::new),
                _ => {
                    errors.push(format!("unknown setting 'colors.{key}'"));
                    continue;
                }
            };
            match color_name(value) {
                Ok(name) => *slot = name,
                Err(e) => errors.push(format!("colors.{key}: {e}")),
            }
        }
        // A rejected optional color must not leave an empty name behind
        for opt in [&mut self.progress, &mut self.progress_bg] {
            if opt.as_deref() == Some("") {
                *opt = None;
            }
        }
    }
}

/// A valid color name from a config value.
fn color_name(value: &Value) -> Result<String, String> {
    let name = value.as_str().ok_or("expected a color name")?;
    match parse_color(name) {
        Some(_) => Ok(name.to_string()),
        None => Err(format!("unknown color '{name}'")),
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

/// The configuration, from the defaults and `config.toml` if any, with the
/// problems found in the file, if any, as one line per file (its other
/// settings still apply).
pub fn load_config() -> (Config, Vec<String>) {
    let mut config = Config::default();
    let mut errors = Vec::new();
    match fs::read_to_string(config_path()) {
        Ok(content) => match content.parse::<Table>() {
            Ok(table) => config.apply(&table, &mut errors),
            Err(e) => errors.push(toml_error(&content, &e)),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => errors.push(e.to_string()),
    }
    let report = if errors.is_empty() {
        Vec::new()
    } else {
        vec![format!("config.toml: {}", errors.join("; "))]
    };
    (config, report)
}

/// One-line description of a TOML syntax error: "line N: message"
fn toml_error(content: &str, e: &toml::de::Error) -> String {
    match e.span() {
        Some(span) => {
            let line = content[..span.start.min(content.len())].lines().count().max(1);
            format!("line {line}: {}", e.message())
        }
        None => e.message().to_string(),
    }
}

/// ncurses color number of a color name, or the default white for an unknown
/// one (names are checked when the config is loaded).
pub fn color_to_ncurses(name: &str) -> i16 {
    parse_color(name).unwrap_or(ncurses::COLOR_WHITE)
}

pub fn parse_color(name: &str) -> Option<i16> {
    Some(match name.to_lowercase().as_str() {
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
        _                => return None,
    })
}

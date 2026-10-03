use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use toml::{Table, Value};
use unicode_width::UnicodeWidthStr;

/// How one role of the screen is drawn. Unset colors are the terminal's
/// own (or, for the progress bar, the `times` / `border` ones).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Style {
    pub fg: Option<String>,
    pub bg: Option<String>,
    pub bold: bool,
    pub dim: bool,
    pub reverse: bool,
    pub underline: bool,
}

impl Style {
    fn fg(name: &str) -> Self {
        Style { fg: Some(name.to_string()), ..Style::default() }
    }
}

/// The color roles of the screen.
#[derive(Debug, Clone)]
pub struct ColorsConfig {
    pub border: Style,
    pub status: Style,
    pub now_playing: Style,
    pub times: Style,
    pub filenames: Style,
    pub selected: Style,
    /// Error messages in the status line
    pub error: Style,
    /// Played part of the progress bar; colors default to `times`
    pub progress: Style,
    /// Remaining part of the progress bar; colors default to `border`
    pub progress_bg: Style,
    /// Playlist row under the cursor
    pub cursor: Style,
    /// Status line below the box
    pub status_line: Style,
}

impl Default for ColorsConfig {
    fn default() -> Self {
        ColorsConfig {
            border: Style::fg("cyan"),
            status: Style::fg("yellow"),
            now_playing: Style::fg("green"),
            times: Style::fg("white"),
            filenames: Style::fg("white"),
            selected: Style::fg("blue"),
            error: Style { reverse: true, ..Style::fg("red") },
            progress: Style { bold: true, ..Style::default() },
            progress_bg: Style { dim: true, ..Style::default() },
            cursor: Style { reverse: true, ..Style::default() },
            status_line: Style { reverse: true, ..Style::default() },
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
            let style = match key.as_str() {
                "border" => &mut self.border,
                "status" => &mut self.status,
                "now_playing" => &mut self.now_playing,
                "times" => &mut self.times,
                "filenames" => &mut self.filenames,
                "selected" => &mut self.selected,
                "error" => &mut self.error,
                "progress" => &mut self.progress,
                "progress_bg" => &mut self.progress_bg,
                "cursor" => &mut self.cursor,
                "status_line" => &mut self.status_line,
                _ => {
                    errors.push(format!("unknown setting 'colors.{key}'"));
                    continue;
                }
            };
            apply_style(style, value, &format!("colors.{key}"), errors);
        }
    }
}

/// Apply a style setting: a color name sets the text color only, keeping the
/// rest of the style; a table `{ fg, bg, bold, dim, reverse, underline }`
/// redefines the whole style, unset fields meaning no color / attribute off.
fn apply_style(style: &mut Style, value: &Value, name: &str, errors: &mut Vec<String>) {
    let color = |v: &Value, field: &str, errors: &mut Vec<String>| match v.as_str() {
        Some(c) if parse_color(c).is_some() => Some(c.to_string()),
        Some(c) => {
            errors.push(format!("{field}: unknown color '{c}'"));
            None
        }
        None => {
            errors.push(format!("{field}: expected a color name"));
            None
        }
    };
    match value {
        Value::String(_) => {
            if let Some(c) = color(value, name, errors) {
                style.fg = Some(c);
            }
        }
        Value::Table(table) => {
            *style = Style::default();
            for (key, v) in table {
                let field = format!("{name}.{key}");
                let flag = match key.as_str() {
                    "fg" | "bg" => {
                        if let Some(c) = color(v, &field, errors) {
                            *(if key == "fg" { &mut style.fg } else { &mut style.bg }) = Some(c);
                        }
                        continue;
                    }
                    "bold" => &mut style.bold,
                    "dim" => &mut style.dim,
                    "reverse" => &mut style.reverse,
                    "underline" => &mut style.underline,
                    _ => {
                        errors.push(format!("unknown setting '{field}'"));
                        continue;
                    }
                };
                match v.as_bool() {
                    Some(b) => *flag = b,
                    None => errors.push(format!("{field}: expected true or false")),
                }
            }
        }
        _ => errors.push(format!("{name}: expected a color name or a style table")),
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

/// ncurses color number of a style color: -1 (the terminal's own) when unset
/// or unknown (names are checked when the config is loaded).
pub fn color_to_ncurses(name: Option<&str>) -> i16 {
    name.and_then(parse_color).unwrap_or(-1)
}

/// ncurses color number of a color name: the 16 names below, "colorN" for
/// 0 <= N <= 255 (on 256-color terminals), or "default" (-1).
pub fn parse_color(name: &str) -> Option<i16> {
    let name = name.to_lowercase();
    if let Some(n) = name.strip_prefix("color") {
        return n.parse::<i16>().ok().filter(|n| (0..=255).contains(n));
    }
    Some(match name.as_str() {
        "default"        => -1,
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

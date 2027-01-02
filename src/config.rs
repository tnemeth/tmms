//! Configuration of tmms: `config.toml`, the style themes and the color
//! themes.
//!
//! [`load_config`] builds the [`Config`] from the defaults, the themes and
//! `config.toml`, and tells what it found in a [`ConfigReport`].
//! [`make_theme`] writes a color theme of the user's own. [`parse_color`]
//! and [`color_to_ncurses`] turn color names into ncurses colors.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use toml::{Table, Value};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};


/// How one role of the screen is drawn. Unset colors are the terminal's
/// own (or, for the progress bar, the `times` / `border` ones).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Style {
    /// Text color, a name [`parse_color`] accepts; `None`: unset.
    pub fg: Option<String>,
    /// Background color, a name [`parse_color`] accepts; `None`: unset.
    pub bg: Option<String>,
    /// Bold text.
    pub bold: bool,
    /// Dim text.
    pub dim: bool,
    /// Text and background colors swapped.
    pub reverse: bool,
    /// Underlined text.
    pub underline: bool,
}


impl Style {
    /// Make a style that only sets the text color `name`.
    ///
    /// Why: most roles only have a text color by default.
    ///
    /// When: by the [`Default`] of [`ColorsConfig`].
    ///
    /// How: the other fields keep their defaults: no background, no
    /// attribute.
    ///
    /// # Arguments
    ///
    /// * `name` - Color name, as [`parse_color`] accepts.
    ///
    /// # Returns
    ///
    /// The style.
    fn fg(name: &str) -> Self {
        Style { fg: Some(name.to_string()), ..Style::default() }
    }
}


/// The color roles of the screen.
#[derive(Debug, Clone)]
pub struct ColorsConfig {
    /// Borders of the windows.
    pub border: Style,
    /// Playback state and repeat mode.
    pub status: Style,
    /// Title of the playing track.
    pub now_playing: Style,
    /// Times, positions and volume.
    pub times: Style,
    /// Rows of the playlist.
    pub filenames: Style,
    /// Selected tracks.
    pub selected: Style,
    /// Error messages in the status line
    pub error: Style,
    /// Played part of the progress bar; colors default to `times`
    pub progress: Style,
    /// Remaining part of the progress bar; colors default to `border`
    pub progress_bg: Style,
    /// Playlist row under the cursor
    pub cursor: Style,
    /// Messages and input in the bottom border
    pub status_line: Style,
    /// Spectrum analyzer: the bottom of its bars (lowest quarter of its
    /// height)
    pub spectrum_low: Style,
    /// Spectrum analyzer: the middle of its bars (second quarter)
    pub spectrum_mid: Style,
    /// Spectrum analyzer: the top of its bars (upper half)
    pub spectrum_high: Style,
    /// Spectrum analyzer: the peaks above its bars
    pub spectrum_peak: Style,
}


impl Default for ColorsConfig {
    /// Give the default colors.
    ///
    /// Why: tmms must look right without any `config.toml` or theme.
    ///
    /// When: by the [`Default`] of [`Config`], before the themes and
    /// `config.toml` apply.
    ///
    /// How: a basic text color for most roles. The progress bar only gets
    /// bold or dim, its colors coming from `times` and `border`.
    ///
    /// # Returns
    ///
    /// The default colors.
    fn default() -> Self {
        ColorsConfig {
            border: Style::fg("cyan"),
            status: Style::fg("yellow"),
            now_playing: Style::fg("green"),
            times: Style::fg("white"),
            filenames: Style::fg("white"),
            selected: Style::fg("blue"),
            error: Style { bold: true, ..Style::fg("red") },
            progress: Style { bold: true, ..Style::default() },
            progress_bg: Style { dim: true, ..Style::default() },
            cursor: Style { reverse: true, ..Style::default() },
            status_line: Style::default(),
            spectrum_low: Style::fg("green"),
            spectrum_mid: Style::fg("yellow"),
            spectrum_high: Style::fg("red"),
            spectrum_peak: Style::fg("white"),
        }
    }
}


/// Every symbol drawn on screen but the borders (see `border_style`) and the
/// playhead shapes.
#[derive(Debug, Clone)]
pub struct GlyphsConfig {
    /// Playback state: playing
    pub play: String,
    /// Playback state: paused
    pub pause: String,
    /// Playback state: stopped
    pub stop: String,
    /// Repeat mode, after the state: repeat the track; nothing when off
    pub repeat_track: String,
    /// Repeat mode, after the state: repeat the list; nothing when off
    pub repeat_list: String,
    /// Before the volume
    pub volume: String,
    /// Between pieces of information sharing a border title
    pub separator: String,
    /// Playlist row marker: playing track
    pub playing: String,
    /// Playlist row marker: selected track
    pub selected: String,
    /// Right border next to the visible part of a long list; one column wide
    pub scroll_thumb: String,
    /// Spectrum analyzer bar cells, from the lowest level to a full cell;
    /// each character one column wide
    pub spectrum: String,
    /// Mark of a recent peak above a spectrum bar; one column wide
    pub spectrum_peak: String,
    /// Up and down arrow keys, in the help footer
    pub arrows: String,
}


impl Default for GlyphsConfig {
    /// Give the default glyphs.
    ///
    /// Why: tmms must draw its symbols without any `config.toml` or theme.
    ///
    /// When: by the [`Default`] of [`Config`], before the themes and
    /// `config.toml` apply.
    ///
    /// How: Unicode symbols, those of the scroll thumb, the spectrum and its
    /// peaks one column wide.
    ///
    /// # Returns
    ///
    /// The default glyphs.
    fn default() -> Self {
        GlyphsConfig {
            play: "▶".into(),
            pause: "Ⅱ".into(),
            stop: "■".into(),
            repeat_track: "⟳1".into(),
            repeat_list: "⟳".into(),
            volume: "♪".into(),
            separator: " · ".into(),
            playing: "> ".into(),
            selected: "+".into(),
            scroll_thumb: "┃".into(),
            spectrum: "▁▂▃▄▅▆▇█".into(),
            spectrum_peak: "▔".into(),
            arrows: "↑↓".into(),
        }
    }
}


impl GlyphsConfig {
    /// Apply a `[glyphs]` table, like [`Config::apply`].
    ///
    /// Why: each glyph can be changed on its own, by a style theme or by
    /// `config.toml`.
    ///
    /// When: by [`Config::apply`], for the `glyphs` key.
    ///
    /// How: each key names a glyph, whose string replaces the current one.
    /// The scroll thumb and the peak mark must be one character one column
    /// wide, the spectrum cells characters one column wide. An unknown key
    /// or an invalid value keeps the current glyph and is reported.
    ///
    /// # Arguments
    ///
    /// * `table` - The `[glyphs]` table of a parsed file.
    /// * `errors` - Gets one message per invalid setting.
    fn apply(&mut self, table: &Table, errors: &mut Vec<String>) {
        for (key, value) in table {
            let slot = match key.as_str() {
                "play" => &mut self.play,
                "pause" => &mut self.pause,
                "stop" => &mut self.stop,
                "repeat_track" => &mut self.repeat_track,
                "repeat_list" => &mut self.repeat_list,
                "volume" => &mut self.volume,
                "separator" => &mut self.separator,
                "playing" => &mut self.playing,
                "selected" => &mut self.selected,
                "scroll_thumb" => &mut self.scroll_thumb,
                "spectrum" => &mut self.spectrum,
                "spectrum_peak" => &mut self.spectrum_peak,
                "arrows" => &mut self.arrows,
                _ => {
                    errors.push(format!("unknown setting 'glyphs.{key}'"));
                    continue;
                }
            };
            let narrow = |g: &str| g.chars().all(|c| c.width() == Some(1));

            match value.as_str() {
                Some(g) if matches!(key.as_str(), "scroll_thumb" | "spectrum_peak")
                    && !(g.chars().count() == 1 && narrow(g)) =>
                {
                    errors.push(format!("glyphs.{key}: expected one character, one column wide"));
                }
                Some(g) if key == "spectrum" && (g.is_empty() || !narrow(g)) => {
                    errors.push(format!("glyphs.{key}: expected characters one column wide"));
                }
                Some(g) => *slot = g.to_string(),
                None => errors.push(format!("glyphs.{key}: expected a string")),
            }
        }
    }
}


/// The two kinds of themes, each in its own directory of themes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ThemeKind {
    /// Shapes: border style, progress bar, glyphs
    Style,
    /// Colors only
    Color,
}


impl ThemeKind {
    /// Name the directory of the themes of this kind.
    ///
    /// Why: each kind of themes has a directory of its own.
    ///
    /// When: by [`themes_in`].
    ///
    /// How: a fixed name per kind.
    ///
    /// # Returns
    ///
    /// "styles" or "colors".
    fn dir(self) -> &'static str {
        match self {
            ThemeKind::Style => "styles",
            ThemeKind::Color => "colors",
        }
    }


    /// List the built-in themes of this kind.
    ///
    /// Why: a theme name not found among the user's files may be a
    /// built-in one.
    ///
    /// When: by [`load_theme`], when the user has no file of that name.
    ///
    /// How: [`BUILTIN_STYLE_THEMES`] or [`BUILTIN_COLOR_THEMES`].
    ///
    /// # Returns
    ///
    /// The (name, content of the TOML file) pairs of the built-in themes.
    fn builtins(self) -> &'static [(&'static str, &'static str)] {
        match self {
            ThemeKind::Style => BUILTIN_STYLE_THEMES,
            ThemeKind::Color => BUILTIN_COLOR_THEMES,
        }
    }
}


/// Where settings come from: config.toml holds them all, a theme only those
/// of its kind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    /// `config.toml`: every setting.
    Config,
    /// A theme of the given kind: only the settings of that kind.
    Theme(ThemeKind),
}


/// The settings of tmms: the defaults, overridden by the themes and
/// `config.toml`.
#[derive(Debug, Clone)]
pub struct Config {
    /// Colors of the roles of the screen
    pub colors: ColorsConfig,
    /// Symbols drawn on screen
    pub glyphs: GlyphsConfig,
    /// Border style: "double", "single", "rounded" or "ascii"
    pub border_style: String,
    /// Cell of the progress bar; one character, one column wide
    pub progress_char: String,
    /// Seconds before a non-error message leaves the status line, 0 or more
    /// (0: never)
    pub message_timeout: u64,
    /// Where the music is stored: loaded at startup when no path is given
    /// and there is no last session to resume (a directory, a playlist or a
    /// single file)
    pub collection: Option<PathBuf>,
    /// Radio stations, in the radios.rc format shared with other players
    pub radios: PathBuf,
    /// Follow the changes of the playlist source (m3u file or directory)
    pub watch_playlist: bool,
    /// The cursor follows the playing track while it is on it
    pub auto_jump: bool,
    /// Year column shown at startup (the Y key toggles it)
    pub show_year: bool,
    /// Genre column shown at startup (the G key toggles it)
    pub show_genre: bool,
    /// Seconds of sound mpv decodes ahead, 0.05 to 10; None: the default of
    /// the platform (see `audio_buffer` in [`crate::player`])
    pub audio_buffer: Option<f64>,
    /// Spectrum analyzer shown at startup (the v key toggles it)
    pub spectrum: bool,
    /// Rows of the spectrum analyzer, 1 to 16
    pub spectrum_height: usize,
    /// Columns of a spectrum bar: 1 (bars side by side) or 2 (and a gap)
    pub spectrum_bar_width: usize,
    /// Frames per second of the spectrum analyzer while it moves, 1 to 60
    pub spectrum_fps: u32,
    /// Shift of the spectrum against the sound, in milliseconds, -5000 to
    /// 5000: added to the playback position where the spectrum is read, so
    /// a positive offset shows the bars that much before their sound, a
    /// negative one after it
    pub spectrum_offset: i64,
    /// Color themes: one, or several to cycle through, one per launch
    pub color_theme: Vec<String>,
    /// Position in `color_theme` of the colors in use, from 0, saved to
    /// cycle; None: no color theme list
    pub colors_index: Option<usize>,
    /// Mark the playback position with a full-height playhead
    pub progress_playhead: bool,
}


/// Give the default border style.
///
/// Why: one place for the default of `border_style`.
///
/// When: by the [`Default`] of [`Config`].
///
/// How: a constant.
///
/// # Returns
///
/// "double".
fn default_border_style() -> String { "double".to_string() }
/// Give the default cell of the progress bar.
///
/// Why: one place for the default of `progress_char`.
///
/// When: by the [`Default`] of [`Config`].
///
/// How: a constant.
///
/// # Returns
///
/// "▬", one character one column wide.
pub fn default_progress_char() -> String { "▬".to_string() }
/// Tell whether the playhead is shown by default.
///
/// Why: one place for the default of `progress_playhead`.
///
/// When: by the [`Default`] of [`Config`].
///
/// How: a constant.
///
/// # Returns
///
/// `true`: the playhead is shown.
fn default_progress_playhead() -> bool { true }
/// Give the default time a message stays in the status line.
///
/// Why: one place for the default of `message_timeout`.
///
/// When: by the [`Default`] of [`Config`].
///
/// How: a constant.
///
/// # Returns
///
/// 4 seconds.
fn default_message_timeout() -> u64 { 4 }


impl Default for Config {
    /// Give the default settings.
    ///
    /// Why: every setting has a value, whatever the files set.
    ///
    /// When: by [`load_config_in`], before the themes and `config.toml`
    /// apply, and once more to read the `color_theme` setting alone.
    ///
    /// How: the default colors and glyphs, no collection, the station list
    /// of [`default_radios`], the analyzer hidden.
    ///
    /// # Returns
    ///
    /// The default settings.
    fn default() -> Self {
        Config {
            colors: ColorsConfig::default(),
            glyphs: GlyphsConfig::default(),
            border_style: default_border_style(),
            progress_char: default_progress_char(),
            progress_playhead: default_progress_playhead(),
            message_timeout: default_message_timeout(),
            collection: None,
            radios: default_radios(),
            watch_playlist: true,
            auto_jump: false,
            show_year: false,
            show_genre: false,
            audio_buffer: None,
            spectrum: false,
            spectrum_height: 4,
            spectrum_bar_width: 1,
            spectrum_fps: 25,
            spectrum_offset: 0,
            color_theme: Vec::new(),
            colors_index: None,
        }
    }
}


impl Config {
    /// Apply the settings of a parsed config or theme file over the current
    /// ones.
    ///
    /// Why: the themes and `config.toml` share their settings, each file
    /// applying over the previous ones.
    ///
    /// When: by [`load_config_in`] for `config.toml` (and once alone for its
    /// `color_theme`), by [`apply_theme`] for each theme, and by the tests.
    ///
    /// How: each key is checked against what `source` may set, then its
    /// value against its type and range. Paths get "~" expanded and must
    /// exist. `library`, the name of tmms 2, applies as `collection` and is
    /// reported. `style_theme` is only checked: which themes to load is
    /// handled by [`load_config`]. An invalid setting keeps its current
    /// value and is described in `errors`.
    ///
    /// # Arguments
    ///
    /// * `table` - The settings of a parsed file.
    /// * `source` - Where they come from, which limits the keys allowed.
    /// * `errors` - Gets one message per invalid setting.
    pub fn apply(&mut self, table: &Table, source: Source, errors: &mut Vec<String>) {
        for (key, value) in table {
            let allowed = match source {
                Source::Config => true,
                Source::Theme(ThemeKind::Style) => matches!(
                    key.as_str(),
                    "border_style" | "progress_char" | "progress_playhead" | "glyphs"),
                Source::Theme(ThemeKind::Color) => key == "colors",
            };

            if !allowed {
                let kind = if source == Source::Theme(ThemeKind::Style) { "style" } else { "color" };

                errors.push(format!("'{key}' is not a {kind} theme setting"));
                continue;
            }
            match key.as_str() {
                "theme" => errors.push(
                    "'theme' is now 'style_theme' (shapes) and 'color_theme' (colors)".to_string()),
                "style_theme" => {
                    if value.as_str().filter(|n| valid_theme_name(n)).is_none() {
                        errors.push(format!("{key}: expected a theme name"));
                    }
                }
                // 'library' is the name of tmms 2: still applied, and reported
                // so that it gets renamed
                "collection" | "library" => match value.as_str() {
                    Some(path) => {
                        let path = expand_home(path);

                        if key == "library" {
                            errors.push("'library' is now 'collection'".to_string());
                        }
                        if path.exists() {
                            self.collection = Some(path);
                        } else {
                            errors.push(format!("{key}: not found: {}", path.display()));
                        }
                    }
                    None => errors.push(format!("{key}: expected a path")),
                },
                "radios" => match value.as_str() {
                    Some(path) => {
                        let path = expand_home(path);

                        if path.exists() {
                            self.radios = path;
                        } else {
                            errors.push(format!("{key}: not found: {}", path.display()));
                        }
                    }
                    None => errors.push(format!("{key}: expected a path")),
                },
                "border_style" => match value.as_str() {
                    Some(style @ ("double" | "single" | "rounded" | "ascii")) => {
                        self.border_style = style.to_string();
                    }
                    _ => errors.push(format!(
                        "{key}: expected \"double\", \"single\", \"rounded\" or \"ascii\"")),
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
                "color_theme" => {
                    let names: Option<Vec<String>> = match value {
                        Value::String(name) => Some(vec![name.clone()]),
                        Value::Array(names) => names.iter()
                            .map(|n| n.as_str().map(str::to_string))
                            .collect(),
                        _ => None,
                    };

                    match names {
                        Some(names) if !names.is_empty()
                            && names.iter().all(|n| valid_theme_name(n)) =>
                        {
                            self.color_theme = names;
                        }
                        _ => errors.push(format!("{key}: expected a theme name or a list of them")),
                    }
                }
                "spectrum" => match value.as_bool() {
                    Some(b) => self.spectrum = b,
                    None => errors.push(format!("{key}: expected true or false")),
                },
                "spectrum_height" => match value.as_integer() {
                    Some(n @ 1..=16) => self.spectrum_height = n as usize,
                    _ => errors.push(format!("{key}: expected a number of rows from 1 to 16")),
                },
                "spectrum_bar_width" => match value.as_integer() {
                    Some(n @ 1..=2) => self.spectrum_bar_width = n as usize,
                    _ => errors.push(format!("{key}: expected 1 or 2")),
                },
                "spectrum_fps" => match value.as_integer() {
                    Some(n @ 1..=60) => self.spectrum_fps = n as u32,
                    _ => errors.push(format!("{key}: expected frames per second from 1 to 60")),
                },
                "spectrum_offset" => match value.as_integer() {
                    // A range, not n.abs(): i64::MIN has no absolute value
                    Some(n @ -5000..=5000) => self.spectrum_offset = n,
                    _ => errors.push(format!("{key}: expected milliseconds from -5000 to 5000")),
                },
                "watch_playlist" => match value.as_bool() {
                    Some(b) => self.watch_playlist = b,
                    None => errors.push(format!("{key}: expected true or false")),
                },
                "auto_jump" => match value.as_bool() {
                    Some(b) => self.auto_jump = b,
                    None => errors.push(format!("{key}: expected true or false")),
                },
                "show_year" => match value.as_bool() {
                    Some(b) => self.show_year = b,
                    None => errors.push(format!("{key}: expected true or false")),
                },
                "show_genre" => match value.as_bool() {
                    Some(b) => self.show_genre = b,
                    None => errors.push(format!("{key}: expected true or false")),
                },
                // An integer is fine too: "audio_buffer = 1"
                "audio_buffer" => match value.as_float().or_else(|| value.as_integer().map(|n| n as f64)) {
                    Some(s) if (0.05..=10.0).contains(&s) => self.audio_buffer = Some(s),
                    _ => errors.push(format!("{key}: expected seconds from 0.05 to 10")),
                },
                // Still applied from config.toml, and reported so that it
                // moves to a theme
                "colors" => match value.as_table() {
                    Some(colors) => {
                        if source == Source::Config {
                            errors.push(
                                "[colors] belongs in a color theme: run tmms --upgrade-config".to_string());
                        }
                        self.colors.apply(colors, errors);
                    }
                    None => errors.push(format!("{key}: expected a [colors] table")),
                },
                "glyphs" => match value.as_table() {
                    Some(glyphs) => {
                        if source == Source::Config {
                            errors.push(
                                "[glyphs] belongs in a style theme: run tmms --upgrade-config".to_string());
                        }
                        self.glyphs.apply(glyphs, errors);
                    }
                    None => errors.push(format!("{key}: expected a [glyphs] table")),
                },
                _ => errors.push(format!("unknown setting '{key}'")),
            }
        }
    }
}


impl ColorsConfig {
    /// Apply a `[colors]` table, like [`Config::apply`].
    ///
    /// Why: each role can be changed on its own, by a color theme or by
    /// `config.toml`.
    ///
    /// When: by [`Config::apply`], for the `colors` key.
    ///
    /// How: each key names a role, whose style [`apply_style`] changes. An
    /// unknown key is reported.
    ///
    /// # Arguments
    ///
    /// * `table` - The `[colors]` table of a parsed file.
    /// * `errors` - Gets one message per invalid setting.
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
                "spectrum_low" => &mut self.spectrum_low,
                "spectrum_mid" => &mut self.spectrum_mid,
                "spectrum_high" => &mut self.spectrum_high,
                "spectrum_peak" => &mut self.spectrum_peak,
                _ => {
                    errors.push(format!("unknown setting 'colors.{key}'"));
                    continue;
                }
            };

            apply_style(style, value, &format!("colors.{key}"), errors);
        }
    }
}


/// Apply a style setting.
///
/// Why: a plain color name is the common case; a table gives the whole
/// style.
///
/// When: by [`ColorsConfig::apply`], for each role.
///
/// How: a color name sets the text color only, keeping the rest of the
/// style; a table `{ fg, bg, bold, dim, reverse, underline }` redefines the
/// whole style, unset fields meaning no color / attribute off. Colors are
/// checked with [`parse_color`].
///
/// # Arguments
///
/// * `style` - The style to change.
/// * `value` - A color name or a style table.
/// * `name` - Name of the setting in messages, e.g. "colors.border".
/// * `errors` - Gets one message per invalid setting.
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


/// Give the path of `config.toml`.
///
/// Why: the user is told which file is read.
///
/// When: by [`crate::check_config`], for `--check-config`.
///
/// How: `tmms/config.toml` in the config directory ([`dirs_config`]).
///
/// # Returns
///
/// The path, whether the file exists or not.
pub fn config_path() -> PathBuf {
    let mut p = dirs_config();

    p.push("tmms");
    p.push("config.toml");
    p
}


/// Give the default path of the station list: radio/stations.rc in the
/// config directory.
///
/// Why: outside the directory of tmms, other players can share the file.
///
/// When: by the [`Default`] of [`Config`].
///
/// How: joined to the config directory ([`dirs_config`]).
///
/// # Returns
///
/// The path, whether the file exists or not.
fn default_radios() -> PathBuf {
    dirs_config().join("radio").join("stations.rc")
}


/// Advise on the station list `radios` when it is missing while the one of
/// tmms 2.0, radios.rc in the config directory, is still there: it is to be
/// moved, its format being the same.
///
/// Why: a missing list after an upgrade is a list left behind, not lost.
///
/// When: by [`crate::check_config`] and by
/// [`crate::app::App::read_stations`], when the station list cannot be
/// read.
///
/// How: [`migration_hint`] with the old list of the config directory.
///
/// # Arguments
///
/// * `radios` - The station list in use.
///
/// # Returns
///
/// The advice; `None` when `radios` exists or the old list does not.
pub fn radios_migration_hint(radios: &Path) -> Option<String> {
    migration_hint(radios, &dirs_config().join("radios.rc"))
}


/// Advise on the station list `radios`, the old one being `legacy`.
///
/// Why: the paths are parameters, so that the tests need no environment
/// variable.
///
/// When: by [`radios_migration_hint`], and by the tests.
///
/// How: advice only when `radios` is missing and `legacy` exists.
///
/// # Arguments
///
/// * `radios` - The station list in use.
/// * `legacy` - The station list of tmms 2.0.
///
/// # Returns
///
/// The advice; `None` when `radios` exists or `legacy` does not.
fn migration_hint(radios: &Path, legacy: &Path) -> Option<String> {
    (!radios.exists() && legacy.exists()).then(|| {
        format!("{} is still there: move it to that path", legacy.display())
    })
}


/// Give the user's config directory.
///
/// Why: tmms, its themes and the station list live there, as the XDG base
/// directories say.
///
/// When: by [`config_path`], [`default_radios`],
/// [`radios_migration_hint`], [`load_config`] and [`themes_dir`].
///
/// How: `$XDG_CONFIG_HOME`, or else `.config` in the home directory
/// ([`dirs_home`]). An empty `$XDG_CONFIG_HOME` counts as unset, as the
/// XDG specification asks.
///
/// # Returns
///
/// The directory, whether it exists or not.
fn dirs_config() -> PathBuf {
    if let Some(xdg) = std::env::var("XDG_CONFIG_HOME").ok().filter(|s| !s.is_empty()) {
        PathBuf::from(xdg)
    } else {
        let mut home = dirs_home();

        home.push(".config");
        home
    }
}


/// Expand `path`, a leading "~" standing for the home directory.
///
/// Why: paths in `config.toml` are written as in a shell.
///
/// When: by [`Config::apply`], for `collection` and `radios`.
///
/// How: "~" alone or followed by "/" is replaced by [`dirs_home`]; any
/// other path, "~user" included, is kept as it is.
///
/// # Arguments
///
/// * `path` - The path as written in the file.
///
/// # Returns
///
/// The expanded path.
fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => dirs_home(),
        Some(rest) if rest.starts_with('/') => dirs_home().join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}


/// Give the user's home directory.
///
/// Why: the config directory, "~" and the music directory are found from
/// it.
///
/// When: by [`dirs_config`], [`expand_home`] and [`load_config`].
///
/// How: `$HOME`, or else "/tmp".
///
/// # Returns
///
/// The directory.
fn dirs_home() -> PathBuf {
    if let Ok(h) = std::env::var("HOME") {
        PathBuf::from(h)
    } else {
        PathBuf::from("/tmp")
    }
}


/// Style themes shipped in the binary, found after the user's own themes:
/// (name, content of the TOML file) pairs.
const BUILTIN_STYLE_THEMES: &[(&str, &str)] = &[
    ("ascii", include_str!("../files/styles/ascii.toml")),
];


/// Color themes shipped in the binary, found after the user's own themes:
/// (name, content of the TOML file) pairs.
const BUILTIN_COLOR_THEMES: &[(&str, &str)] = &[
    ("amber", include_str!("../files/colors/amber.toml")),
    ("green", include_str!("../files/colors/green.toml")),
    ("cyan", include_str!("../files/colors/cyan.toml")),
    ("blue", include_str!("../files/colors/blue.toml")),
    ("violet", include_str!("../files/colors/violet.toml")),
    ("white", include_str!("../files/colors/white.toml")),
];


/// What loading the configuration found.
#[derive(Debug, Default)]
pub struct ConfigReport {
    /// Whether `config.toml` exists
    pub config_found: bool,
    /// The style theme in use and where it came from:
    /// "perso (/path/style/perso.toml)"
    pub style_theme: Option<String>,
    /// The color theme in use and where it came from
    pub color_theme: Option<String>,
    /// Problems, by file: ("config.toml", [...]), ("style theme x", [...])
    pub problems: Vec<(String, Vec<String>)>,
    /// `config.toml` names a collection (or a library, its former name)
    pub collection_set: bool,
    /// The collection is the user's music directory, none being set
    pub collection_default: bool,
}


impl ConfigReport {
    /// Sum up the problems: one line per file with problems, "theme x:
    /// problem; problem".
    ///
    /// Why: the problems are shown in the status line at startup, which
    /// has room for one line at a time.
    ///
    /// When: by `main` at startup, for [`crate::app::App::new`].
    ///
    /// How: joins the problems of each file with "; ".
    ///
    /// # Returns
    ///
    /// One line per file with problems; empty when there is none.
    pub fn summary(&self) -> Vec<String> {
        self.problems.iter()
            .map(|(source, problems)| format!("{source}: {}", problems.join("; ")))
            .collect()
    }
}


/// Themes applied over everything else, `config.toml` included: given on the
/// command line, or the fallback on a terminal without colors.
#[derive(Debug, Default, Clone)]
pub struct ForcedThemes {
    /// Style theme to apply last; `None`: that of `config.toml`, if any
    pub style: Option<String>,
    /// Color theme to apply last; `None`: that of `config.toml`, if any
    pub colors: Option<String>,
}


/// Load the configuration: the defaults, then the style theme and the color
/// theme named in `config.toml` if any, then `config.toml` itself, then the
/// `forced` themes, which replace those of `config.toml`. Also reports what
/// was found, problems included (the other settings of a file still apply).
///
/// Why: tmms starts with every setting valid, whatever the files hold, and
/// the user can see what went wrong.
///
/// When: by `main` at startup, and by [`crate::check_config`] for
/// `--check-config`.
///
/// How: [`load_config_in`] in the config directory. With several color
/// themes, the one after `last_colors` (the position used at the previous
/// launch) is picked, cycling; a forced color theme leaves that position as
/// it was. Without a collection in `config.toml`, the collection is the
/// user's music directory ([`default_collection`]), if there is one.
///
/// # Arguments
///
/// * `last_colors` - Position in `color_theme` used at the previous
///   launch, from 0; `None` if unknown.
/// * `forced` - Themes applied over everything else.
///
/// # Returns
///
/// The configuration, and the report of what was found.
pub fn load_config(last_colors: Option<usize>, forced: &ForcedThemes) -> (Config, ConfigReport) {
    let dir = dirs_config();
    let (mut config, mut report) = load_config_in(&dir, last_colors, forced);

    if !report.collection_set {
        let user_dirs = fs::read_to_string(dir.join("user-dirs.dirs")).ok();
        let lang = ["LC_ALL", "LC_MESSAGES", "LANG"].iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty())
            .unwrap_or_default();

        config.collection = default_collection(&dirs_home(), user_dirs.as_deref(), &lang);
        report.collection_default = config.collection.is_some();
    }
    (config, report)
}


/// Find the user's music directory, the collection when none is set.
///
/// Why: tmms has music to show at first launch, without any setting.
///
/// When: by [`load_config`], when `config.toml` names no collection, and by
/// the tests.
///
/// How: the first directory found among
/// - `XDG_MUSIC_DIR` of `user_dirs` (the `user-dirs.dirs` file, the one
///   `xdg-user-dir MUSIC` reads), unless it is the home directory itself,
///   which disables it;
/// - `~/Musique` when the language (`lang`, as in `LANG`) is French;
/// - `~/Music`.
///
/// # Arguments
///
/// * `home` - The home directory.
/// * `user_dirs` - Content of the `user-dirs.dirs` file; `None` if
///   unreadable.
/// * `lang` - The language, as in `LANG` (e.g. "fr_FR.UTF-8").
///
/// # Returns
///
/// The music directory; `None` when none of them exists.
fn default_collection(home: &Path, user_dirs: Option<&str>, lang: &str) -> Option<PathBuf> {
    let xdg = user_dirs.into_iter()
        .flat_map(str::lines)
        .filter_map(|line| line.trim().strip_prefix("XDG_MUSIC_DIR="))
        .map(|value| {
            let value = value.trim().trim_matches('"');

            match value.strip_prefix("$HOME") {
                Some(rest) => home.join(rest.trim_start_matches('/')),
                None => PathBuf::from(value),
            }
        })
        .filter(|dir| dir.as_path() != home)
        .last();
    let french = lang.starts_with("fr").then(|| home.join("Musique"));

    xdg.into_iter()
        .chain(french)
        .chain([home.join("Music")])
        .find(|dir| dir.is_dir())
}


/// Load the configuration as [`load_config`] does, with `config.toml` and
/// the themes taken in `dir`, in place of the config directory.
///
/// Why: tests need no environment variable.
///
/// When: by [`load_config`], and by the tests.
///
/// How: reads and parses `tmms/config.toml` in `dir`. The themes it names
/// apply first, so that its settings apply over them; the color themes
/// not picked are only checked. Then `config.toml` applies, then the
/// `forced` themes. The collection is not looked for.
///
/// # Arguments
///
/// * `dir` - The config directory.
/// * `last_colors` - Position in `color_theme` used at the previous
///   launch, from 0; `None` if unknown.
/// * `forced` - Themes applied over everything else.
///
/// # Returns
///
/// The configuration, and the report of what was found.
fn load_config_in(dir: &Path, last_colors: Option<usize>, forced: &ForcedThemes)
    -> (Config, ConfigReport)
{
    let mut config = Config::default();
    let mut report = ConfigReport::default();
    let mut errors = Vec::new();
    let table = match fs::read_to_string(dir.join("tmms").join("config.toml")) {
        Ok(content) => {
            report.config_found = true;
            content.parse::<Table>()
                .map_err(|e| errors.push(toml_error(&content, &e)))
                .ok()
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => {
            report.config_found = true;
            errors.push(e.to_string());
            None
        }
    };

    if forced.colors.is_some() {
        config.colors_index = last_colors;
    }
    if let Some(table) = table {
        report.collection_set = table.contains_key("collection") || table.contains_key("library");
        // The themes first, so that config.toml settings apply over them
        // (both settings are checked when config.toml is applied below)
        if forced.style.is_none() {
            if let Some(name) = table.get("style_theme").and_then(|t| t.as_str()) {
                apply_theme(dir, &mut config, &mut report, ThemeKind::Style, name);
            }
        }
        let mut wanted = Config::default();
        wanted.apply(&table.iter()
            .filter(|(key, _)| *key == "color_theme")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(), Source::Config, &mut Vec::new());
        let names = wanted.color_theme;
        if !names.is_empty() {
            let mut name = None;

            if forced.colors.is_none() {
                let index = match last_colors {
                    Some(last) if names.len() > 1 => (last + 1) % names.len(),
                    _ => 0,
                };

                config.colors_index = Some(index);
                apply_theme(dir, &mut config, &mut report, ThemeKind::Color, &names[index]);
                name = Some(&names[index]);
            }
            // The others are only checked, so that a wrong name shows before
            // the cycle reaches it
            let unknown: Vec<String> = names.iter()
                .filter(|n| Some(*n) != name && load_theme(dir, ThemeKind::Color, n).is_err())
                .map(|n| format!("'{n}' not found"))
                .collect();
            if !unknown.is_empty() {
                report.problems.push(("color_theme".to_string(), unknown));
            }
        }
        config.apply(&table, Source::Config, &mut errors);
    }
    if !errors.is_empty() {
        report.problems.push(("config.toml".to_string(), errors));
    }
    if let Some(name) = &forced.style {
        apply_theme(dir, &mut config, &mut report, ThemeKind::Style, name);
    }
    if let Some(name) = &forced.colors {
        apply_theme(dir, &mut config, &mut report, ThemeKind::Color, name);
    }
    (config, report)
}


/// Apply theme `name` of `kind` over `config`, recording in `report` where it
/// came from and its problems.
///
/// Why: a theme that cannot be loaded, or has wrong settings, is reported
/// without stopping the rest of the configuration.
///
/// When: by [`load_config_in`], for the themes of `config.toml` and the
/// forced ones.
///
/// How: [`load_theme`], then [`Config::apply`] with the theme as source,
/// which only lets the settings of its kind through.
///
/// # Arguments
///
/// * `dir` - The config directory.
/// * `config` - The configuration to change.
/// * `report` - Gets the theme in use and its problems.
/// * `kind` - Style or color theme.
/// * `name` - Name of the theme.
fn apply_theme(dir: &Path, config: &mut Config, report: &mut ConfigReport, kind: ThemeKind,
               name: &str) {
    let mut theme_errors = Vec::new();

    match load_theme(dir, kind, name) {
        Ok((theme, origin)) => {
            let used = Some(format!("{name} ({origin})"));

            match kind {
                ThemeKind::Style => report.style_theme = used,
                ThemeKind::Color => report.color_theme = used,
            }
            config.apply(&theme, Source::Theme(kind), &mut theme_errors);
        }
        Err(e) => theme_errors.push(e),
    }
    if !theme_errors.is_empty() {
        let kind = if kind == ThemeKind::Style { "style" } else { "color" };

        report.problems.push((format!("{kind} theme {name}"), theme_errors));
    }
}


/// Read the settings of theme `name` of `kind`.
///
/// Why: the user's themes override the built-in ones of the same name.
///
/// When: by [`apply_theme`], and by [`load_config_in`] to check the color
/// themes not picked.
///
/// How: `styles/<name>.toml` or `colors/<name>.toml` among the themes of
/// the config directory `dir` ([`themes_in`]), or else the built-in theme
/// of that name.
///
/// # Arguments
///
/// * `dir` - The config directory.
/// * `kind` - Style or color theme.
/// * `name` - Name of the theme.
///
/// # Returns
///
/// The settings, with where they came from (the file path, or "built-in").
///
/// # Errors
///
/// "invalid theme name", "not found", the error of reading the file, or
/// the TOML syntax error ([`toml_error`]).
fn load_theme(dir: &Path, kind: ThemeKind, name: &str) -> Result<(Table, String), String> {
    if !valid_theme_name(name) {
        return Err("invalid theme name".to_string());
    }
    let path = themes_in(dir, kind).join(format!("{name}.toml"));
    let (content, origin) = match fs::read_to_string(&path) {
        Ok(content) => (content, path.display().to_string()),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            match kind.builtins().iter().find(|(n, _)| *n == name) {
                Some((_, content)) => (content.to_string(), "built-in".to_string()),
                None => return Err("not found".to_string()),
            }
        }
        Err(e) => return Err(e.to_string()),
    };
    let table = content.parse::<Table>().map_err(|e| toml_error(&content, &e))?;
    Ok((table, origin))
}


/// Tell whether `name` is a valid theme name.
///
/// Why: a theme name is a file name: it must not lead out of the themes
/// directory.
///
/// When: by [`Config::apply`] for `style_theme` and `color_theme`, by
/// [`load_theme`] and by [`make_theme`].
///
/// How: letters, digits, "-" and "_" only.
///
/// # Arguments
///
/// * `name` - The theme name to check.
///
/// # Returns
///
/// `true` when it is not empty and has only those characters.
fn valid_theme_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}


/// What [`make_theme`] wrote.
pub struct MadeTheme {
    /// The theme file written
    pub path: PathBuf,
    /// The shades, brightest first, as `#RRGGBB`
    pub shades: [String; 4],
    /// Whether two shades fall on the same color of the 256-color palette
    pub merged_shades: bool,
}


/// Write `colors/<name>.toml`, a monochrome color theme in shades of `base`
/// (`#RRGGBB`), laid out like the built-in ones: the base mixed half with
/// white for the playing track, the base itself, then 80 % and 45 % of it.
/// An existing file is never overwritten.
///
/// Why: a theme in the user's own color, without writing it by hand.
///
/// When: by [`crate::make_theme`], for `--make-theme`.
///
/// How: computes the four shades, checks with [`parse_color`] whether two
/// of them fall on the same palette color, then writes the file in the
/// user's color themes ([`themes_dir`]), creating the directory if needed.
///
/// # Arguments
///
/// * `name` - Name of the theme, as [`valid_theme_name`] accepts.
/// * `base` - The base color, `#RRGGBB`.
///
/// # Returns
///
/// What was written.
///
/// # Errors
///
/// An invalid name or color, a file that already exists, or the error of
/// creating the directory or writing the file.
pub fn make_theme(name: &str, base: &str) -> Result<MadeTheme, String> {
    if !valid_theme_name(name) {
        return Err(format!("invalid theme name '{name}': use letters, digits, - and _"));
    }
    let hex = base.strip_prefix('#')
        .filter(|h| h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| format!("invalid color '{base}': expected #RRGGBB"))?;
    let channel = |i: usize| f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0));
    let rgb = [channel(0), channel(2), channel(4)];
    let shade = |f: &dyn Fn(f64) -> f64| {
        let [r, g, b] = rgb.map(|c| f(c).round().clamp(0.0, 255.0) as u8);

        format!("#{r:02X}{g:02X}{b:02X}")
    };
    let shades = [
        shade(&|c| (c + 255.0) / 2.0),
        shade(&|c| c),
        shade(&|c| c * 0.8),
        shade(&|c| c * 0.45),
    ];
    let palette: HashSet<Option<i16>> = shades.iter().map(|s| parse_color(s)).collect();
    let path = themes_dir(ThemeKind::Color).join(format!("{name}.toml"));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    let [l0, l1, l2, l4] = &shades;
    let content = format!(r##"# tmms color theme "{name}": made by `tmms --make-theme {name} {base}`, in
# shades of a single color, from the brightest (playing track) to the dimmest
# (borders). Select it with `color_theme = "{name}"` in config.toml. Best on a
# dark terminal with 256 colors; on fewer, each shade falls back on the
# nearest basic color.

[colors]
now_playing = {{ fg = "{l0}", bold = true }}
selected    = {{ fg = "{l0}", underline = true }}
status      = {{ fg = "{l1}", bold = true }}
times       = "{l1}"
progress    = {{ fg = "{l1}", bold = true }}
filenames   = "{l2}"
status_line = "{l2}"
border      = "{l4}"
progress_bg = "{l4}"
cursor      = {{ fg = "#000000", bg = "{l1}" }}
error       = {{ fg = "{l0}", bold = true, reverse = true }}
spectrum_low  = "{l2}"
spectrum_mid  = "{l1}"
spectrum_high = "{l0}"
spectrum_peak = {{ fg = "{l0}", bold = true }}
"##);
    fs::create_dir_all(themes_dir(ThemeKind::Color)).map_err(|e| e.to_string())?;
    fs::write(&path, content).map_err(|e| e.to_string())?;
    Ok(MadeTheme { path, merged_shades: palette.len() < shades.len(), shades })
}


/// Give the directory of the user's themes of `kind`: `styles/` or
/// `colors/` in the config directory, laid out like `files/` in the sources
///
/// Why: a written theme goes where the themes are looked for.
///
/// When: by [`make_theme`].
///
/// How: [`themes_in`] the config directory ([`dirs_config`]).
///
/// # Arguments
///
/// * `kind` - Style or color themes.
///
/// # Returns
///
/// The directory, whether it exists or not.
pub fn themes_dir(kind: ThemeKind) -> PathBuf {
    themes_in(&dirs_config(), kind)
}


/// Give the directory of the themes of `kind` in the config directory `dir`
///
/// Why: the config directory is a parameter, so that the tests need no
/// environment variable.
///
/// When: by [`load_theme`] and [`themes_dir`].
///
/// How: `tmms/styles` or `tmms/colors` in `dir` ([`ThemeKind::dir`]).
///
/// # Arguments
///
/// * `dir` - The config directory.
/// * `kind` - Style or color themes.
///
/// # Returns
///
/// The directory, whether it exists or not.
fn themes_in(dir: &Path, kind: ThemeKind) -> PathBuf {
    dir.join("tmms").join(kind.dir())
}


/// Describe a TOML syntax error in one line: "line N: message"
///
/// Why: the problems are shown one per line, and a line number is what the
/// user needs to find the error.
///
/// When: by [`load_config_in`] and [`load_theme`], when a file does not
/// parse.
///
/// How: counts the lines up to the start of the error's span.
///
/// # Arguments
///
/// * `content` - The text of the file.
/// * `e` - The error of parsing it.
///
/// # Returns
///
/// "line N: message", N from 1; only the message without a span.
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
/// or unknown (names are checked when the config is loaded). A color beyond
/// what the terminal has (`COLORS`, 8 or 16 on some) falls back on the
/// nearest of its basic ones.
///
/// Why: ncurses knows color numbers, not names, and a terminal may have
/// fewer colors than the theme uses.
///
/// When: by [`crate::tui::init_color_pairs`], for the text and background
/// colors of each role.
///
/// How: [`parse_color`], then, beyond `COLORS`, [`nearest_color`] among the
/// basic colors the terminal has (at most 16).
///
/// # Arguments
///
/// * `name` - Color name; `None` when unset.
///
/// # Returns
///
/// The color number, 0 to 255 (below `COLORS`), or -1 for the terminal's
/// own.
pub fn color_to_ncurses(name: Option<&str>) -> i16 {
    let color = name.and_then(parse_color).unwrap_or(-1);
    let available = crate::curses::colors().clamp(8, 256) as usize;

    if color >= 0 && color as usize >= available {
        nearest_color(palette_rgb(color as usize), 0..available.min(16)) as i16
    } else {
        color
    }
}


/// The usual RGB value of a color of the 256-color xterm palette: the 16
/// basic colors (terminals may differ), a 6x6x6 cube, then 24 grays.
///
/// Why: picking the nearest color needs the RGB value of each.
///
/// When: by [`nearest_color`] and [`color_to_ncurses`].
///
/// How: a table for the basic colors, then computed for the cube and the
/// grays, as xterm does.
///
/// # Arguments
///
/// * `index` - Color number, 0 to 255; beyond, 255.
///
/// # Returns
///
/// The red, green and blue values, 0 to 255 each.
fn palette_rgb(index: usize) -> (u8, u8, u8) {
    /// RGB values of the 16 basic colors, as xterm shows them.
    const BASIC: [(u8, u8, u8); 16] = [
        (0, 0, 0), (205, 0, 0), (0, 205, 0), (205, 205, 0),
        (0, 0, 238), (205, 0, 205), (0, 205, 205), (229, 229, 229),
        (127, 127, 127), (255, 0, 0), (0, 255, 0), (255, 255, 0),
        (92, 92, 255), (255, 0, 255), (0, 255, 255), (255, 255, 255),
    ];
    /// The six levels, 0 to 255, of each channel of the 6x6x6 cube.
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        0..=15 => BASIC[index],
        16..=231 => {
            let n = index - 16;

            (CUBE[n / 36], CUBE[(n / 6) % 6], CUBE[n % 6])
        }
        _ => {
            let v = (8 + 10 * (index.min(255) - 232)) as u8;

            (v, v, v)
        }
    }
}


/// Find the color of `candidates` nearest to `rgb`.
///
/// Why: a `#RRGGBB` color, or one beyond what the terminal has, is shown
/// as the nearest one available.
///
/// When: by [`parse_color`] and [`color_to_ncurses`].
///
/// How: the smallest sum of the squared differences of red, green and blue
/// ([`palette_rgb`]); the first one on a tie.
///
/// # Arguments
///
/// * `rgb` - Red, green and blue, 0 to 255 each.
/// * `candidates` - Color numbers to choose from, within 0 to 255.
///
/// # Returns
///
/// The nearest color number; 0 when `candidates` is empty.
fn nearest_color(rgb: (u8, u8, u8), candidates: std::ops::Range<usize>) -> usize {
    let distance = |i: usize| {
        let (r, g, b) = palette_rgb(i);
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);

        d(r, rgb.0) + d(g, rgb.1) + d(b, rgb.2)
    };

    candidates.min_by_key(|&i| distance(i)).unwrap_or(0)
}


/// ncurses color number of a color name: the 16 names below, "colorN" for
/// 0 <= N <= 255 (on 256-color terminals), "#RRGGBB" for the nearest of
/// colors 16 to 255 (the basic 16 vary between terminals; a colored shade
/// only among the non-gray ones), or "default" (-1).
///
/// Why: colors are named in the files, but drawn by number.
///
/// When: by [`apply_style`] to check a color, by [`color_to_ncurses`], and
/// by [`make_theme`] to tell merged shades.
///
/// How: case is ignored. A `#RRGGBB` color whose channels differ by 32 or
/// more is matched among the 6x6x6 cube only ([`nearest_color`]).
///
/// # Arguments
///
/// * `name` - The color name.
///
/// # Returns
///
/// The color number, 0 to 255, or -1 for "default"; `None` when the name
/// is unknown.
pub fn parse_color(name: &str) -> Option<i16> {
    let name = name.to_lowercase();

    if let Some(n) = name.strip_prefix("color") {
        return n.parse::<i16>().ok().filter(|n| (0..=255).contains(n));
    }
    if let Some(hex) = name.strip_prefix('#') {
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        let rgb = (channel(0)?, channel(2)?, channel(4)?);
        // A clearly colored shade keeps its hue among the 6x6x6 cube rather
        // than falling on a slightly nearer gray
        let spread = rgb.0.max(rgb.1).max(rgb.2) - rgb.0.min(rgb.1).min(rgb.2);
        let candidates = if spread >= 32 { 16..232 } else { 16..256 };
        return Some(nearest_color(rgb, candidates) as i16);
    }
    Some(match name.as_str() {
        "default"        => -1,
        // Dark (standard) colors — 0-7
        "black"          => crate::curses::COLOR_BLACK,
        "red"            => crate::curses::COLOR_RED,
        "green"          => crate::curses::COLOR_GREEN,
        "yellow"         => crate::curses::COLOR_YELLOW,
        "blue"           => crate::curses::COLOR_BLUE,
        "magenta"        => crate::curses::COLOR_MAGENTA,
        "cyan"           => crate::curses::COLOR_CYAN,
        "white"          => crate::curses::COLOR_WHITE,
        // Light (bright) colors — 8-15
        "light_black"    | "bright_black"
        | "gray"         | "grey"                => 8,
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


#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn every_basic_color_has_a_light_and_a_bright_name() {
        let names = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];

        for (number, name) in (8..).zip(names) {
            assert_eq!(parse_color(&format!("light_{name}")), Some(number));
            assert_eq!(parse_color(&format!("bright_{name}")), Some(number));
        }
    }


    #[test]
    fn migration_hint_only_for_a_left_behind_list() {
        let dir = std::env::temp_dir().join(format!("tmms-test-radios-{}", std::process::id()));

        fs::create_dir_all(dir.join("radio")).unwrap();
        let (radios, legacy) = (dir.join("radio/stations.rc"), dir.join("radios.rc"));
        assert_eq!(migration_hint(&radios, &legacy), None, "neither file");
        fs::write(&legacy, "[Radio 0]\n").unwrap();
        let hint = migration_hint(&radios, &legacy).expect("old file only");
        assert!(hint.contains("radios.rc is still there: move it"), "{hint}");
        fs::write(&radios, "[Radio 0]\n").unwrap();
        assert_eq!(migration_hint(&radios, &legacy), None, "already migrated");
        fs::remove_dir_all(&dir).unwrap();
    }


    #[test]
    fn spectrum_offset_bounds() {
        let offset = |setting: &str| {
            let mut config = Config::default();
            let mut errors = Vec::new();

            config.apply(&setting.parse().unwrap(), Source::Config, &mut errors);
            (config.spectrum_offset, errors.len())
        };

        assert_eq!(offset("spectrum_offset = -5000"), (-5000, 0));
        assert_eq!(offset("spectrum_offset = 5000"), (5000, 0));
        assert_eq!(offset("spectrum_offset = 5001"), (0, 1));
        // Its absolute value overflows: refused, not a panic
        assert_eq!(offset("spectrum_offset = -9223372036854775808"), (0, 1));
    }


    #[test]
    fn audio_buffer_bounds() {
        let buffer = |setting: &str| {
            let mut config = Config::default();
            let mut errors = Vec::new();

            config.apply(&setting.parse().unwrap(), Source::Config, &mut errors);
            (config.audio_buffer, errors.len())
        };

        assert_eq!(buffer("audio_buffer = 0.5"), (Some(0.5), 0));
        assert_eq!(buffer("audio_buffer = 2"), (Some(2.0), 0), "an integer");
        assert_eq!(buffer("audio_buffer = 0.01"), (None, 1));
        assert_eq!(buffer("audio_buffer = 11"), (None, 1));
        assert_eq!(buffer("audio_buffer = \"1\""), (None, 1));
    }


    #[test]
    fn columns_shown_at_startup() {
        let columns = |setting: &str| {
            let mut config = Config::default();
            let mut errors = Vec::new();

            config.apply(&setting.parse().unwrap(), Source::Config, &mut errors);
            (config.show_year, config.show_genre, errors.len())
        };

        assert_eq!(columns(""), (false, false, 0), "hidden by default");
        assert_eq!(columns("show_year = true"), (true, false, 0));
        assert_eq!(columns("show_genre = true"), (false, true, 0));
        assert_eq!(columns("show_year = \"yes\"\nshow_genre = 1"), (false, false, 2));
    }


    #[test]
    fn colors_and_glyphs_are_reported_in_config_toml_only() {
        let problems = |source: Source| {
            let mut config = Config::default();
            let mut errors = Vec::new();
            let table: Table = "[colors]\nborder = \"red\"\n[glyphs]\nplay = \">\"\n".parse().unwrap();

            config.apply(&table, source, &mut errors);
            (config.colors.border.fg, config.glyphs.play, errors)
        };
        let (border, play, errors) = problems(Source::Config);

        assert_eq!((border.as_deref(), play.as_str()), (Some("red"), ">"), "still applied");
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().all(|e| e.contains("--upgrade-config")));
    }


    #[test]
    fn library_is_still_read_as_the_collection() {
        let collection = |setting: &str| {
            let mut config = Config::default();
            let mut errors = Vec::new();

            config.apply(&setting.parse().unwrap(), Source::Config, &mut errors);
            (config.collection, errors.len())
        };
        let dir = std::env::temp_dir();
        let setting = |key: &str| format!("{key} = {:?}", dir.display().to_string());

        assert_eq!(collection(&setting("collection")), (Some(dir.clone()), 0));
        assert_eq!(collection(&setting("library")), (Some(dir.clone()), 1), "applied, reported");
        assert_eq!(collection("collection = \"/no/such/dir\"").0, None);
    }


    #[test]
    fn the_collection_defaults_to_the_music_directory() {
        let home = std::env::temp_dir().join(format!("tmms-music-dir-{}", std::process::id()));
        let found = |user_dirs: Option<&str>, lang: &str| default_collection(&home, user_dirs, lang);
        let xdg = "# written by xdg-user-dirs-update\nXDG_MUSIC_DIR=\"$HOME/Son\"\n";

        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(found(None, "fr_FR.UTF-8"), None, "no directory");
        std::fs::create_dir_all(home.join("Music")).unwrap();
        assert_eq!(found(None, "fr_FR.UTF-8"), Some(home.join("Music")));
        std::fs::create_dir_all(home.join("Musique")).unwrap();
        assert_eq!(found(None, "fr_FR.UTF-8"), Some(home.join("Musique")));
        assert_eq!(found(None, "en_US.UTF-8"), Some(home.join("Music")));
        assert_eq!(found(Some(xdg), "fr_FR.UTF-8"), Some(home.join("Musique")), "Son is missing");
        std::fs::create_dir_all(home.join("Son")).unwrap();
        assert_eq!(found(Some(xdg), "en_US.UTF-8"), Some(home.join("Son")));
        assert_eq!(found(Some("XDG_MUSIC_DIR=\"$HOME/\""), "C"), Some(home.join("Music")),
                   "the home directory disables it");
        std::fs::remove_dir_all(&home).unwrap();
    }


    #[test]
    fn forced_themes_apply_over_config_toml() {
        // The only test reading a config.toml: a scratch one, passed as the
        // config directory, the environment being shared by all the tests
        let dir = std::env::temp_dir().join(format!("tmms-test-config-{}", std::process::id()));

        fs::create_dir_all(dir.join("tmms")).unwrap();
        fs::write(dir.join("tmms/config.toml"), r#"
            style_theme = "ascii"
            color_theme = ["amber", "green"]
            border_style = "single"
            [colors]
            border = "red"
        "#).unwrap();

        // The [colors] table still applies, and is the only thing reported
        let only_the_colors_note = |report: &ConfigReport| {
            let all: Vec<&String> = report.problems.iter().flat_map(|(_, p)| p).collect();

            assert_eq!(all.len(), 1, "{:?}", report.problems);
            assert!(all[0].contains("[colors]") && all[0].contains("--upgrade-config"));
        };

        let (config, report) = load_config_in(&dir, Some(0), &ForcedThemes::default());
        only_the_colors_note(&report);
        assert_eq!(config.colors_index, Some(1));
        assert_eq!(config.colors.border.fg.as_deref(), Some("red"));
        assert_eq!(config.border_style, "single");
        assert_eq!(config.progress_char, "=");

        let forced = ForcedThemes { style: Some("ascii".into()), colors: Some("white".into()) };
        let (config, report) = load_config_in(&dir, Some(0), &forced);
        only_the_colors_note(&report);
        // The cycle does not move, the forced themes win over config.toml
        assert_eq!(config.colors_index, Some(0));
        assert_eq!(config.colors.border.fg.as_deref(), Some("#6C6C6C"));
        assert_eq!(config.border_style, "ascii");
        assert!(report.color_theme.unwrap().starts_with("white "));

        let forced = ForcedThemes { style: None, colors: Some("nope".into()) };
        let (_, report) = load_config_in(&dir, None, &forced);
        assert!(report.problems.contains(
            &("color theme nope".to_string(), vec!["not found".to_string()])));

        fs::remove_dir_all(&dir).unwrap();
    }
}

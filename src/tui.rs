//! Drawing of the screen with ncurses.
//!
//! The app state is copied into a [`View`] at each frame; [`Tui::draw`] turns
//! it into the player box: header panels, spectrum analyzer, playlist and a
//! bottom border carrying the status line. [`Tui::draw_help`] draws the key
//! help over it. Colors and symbols come from the config, through [`Roles`]
//! and [`Glyphs`].

use ncurses::*;
use crate::config::{Config, ColorsConfig, Style, color_to_ncurses};
use crate::keys::KEYS;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use crate::playlist::Track;
use crate::state::RepeatMode;
use std::collections::HashSet;


// Color pair IDs, one per color role
/// ncurses color pair number (1) of the box borders.
pub const CP_BORDER: i16 = 1;
/// ncurses color pair number (2) of the playback state and repeat mode.
pub const CP_STATUS: i16 = 2;
/// ncurses color pair number (3) of the playing track.
pub const CP_NOW_PLAYING: i16 = 3;
/// ncurses color pair number (4) of times, durations, counts and positions.
pub const CP_TIMES: i16 = 4;
/// ncurses color pair number (5) of the playlist rows.
pub const CP_FILENAMES: i16 = 5;
/// ncurses color pair number (6) of the selected tracks.
pub const CP_SELECTED: i16 = 6;
/// ncurses color pair number (7) of the played part of the progress bar.
pub const CP_PROGRESS: i16 = 7;
/// ncurses color pair number (8) of the remaining part of the progress bar.
pub const CP_PROGRESS_BG: i16 = 8;
/// ncurses color pair number (9) of error messages.
pub const CP_ERROR: i16 = 9;
/// ncurses color pair number (10) of the playlist cursor.
pub const CP_CURSOR: i16 = 10;
/// ncurses color pair number (11) of the status line text.
pub const CP_STATUS_LINE: i16 = 11;
/// ncurses color pair number (12) of the bottom quarter of the analyzer.
pub const CP_SPECTRUM_LOW: i16 = 12;
/// ncurses color pair number (13) of the second quarter of the analyzer.
pub const CP_SPECTRUM_MID: i16 = 13;
/// ncurses color pair number (14) of the top half of the analyzer.
pub const CP_SPECTRUM_HIGH: i16 = 14;
/// ncurses color pair number (15) of the analyzer's peak marks.
pub const CP_SPECTRUM_PEAK: i16 = 15;


/// List each color role with its pair ID, the progress bar colors falling
/// back on the `times` and `border` ones.
///
/// Why: color pairs and role attributes must be built from the same list,
/// in the same order, so that a role always gets its own pair.
///
/// When: by [`init_color_pairs`] to set up the pairs, and by
/// [`Roles::new`] to build the attributes.
///
/// How: pairs each `CP_*` constant with the [`Style`] of its role. The
/// progress bar roles take the colors they leave unset from the `times`
/// and `border` roles.
///
/// # Arguments
///
/// * `c` - The color roles of the config.
///
/// # Returns
///
/// The 15 roles as (ncurses color pair number, style), in the order of the
/// pair numbers, [`CP_BORDER`] first.
fn role_styles(c: &ColorsConfig) -> [(i16, Style); 15] {
    let fallback = |style: &Style, colors_of: &Style| Style {
        fg: style.fg.clone().or_else(|| colors_of.fg.clone()),
        bg: style.bg.clone().or_else(|| colors_of.bg.clone()),
        ..style.clone()
    };

    [
        (CP_BORDER, c.border.clone()),
        (CP_STATUS, c.status.clone()),
        (CP_NOW_PLAYING, c.now_playing.clone()),
        (CP_TIMES, c.times.clone()),
        (CP_FILENAMES, c.filenames.clone()),
        (CP_SELECTED, c.selected.clone()),
        (CP_PROGRESS, fallback(&c.progress, &c.times)),
        (CP_PROGRESS_BG, fallback(&c.progress_bg, &c.border)),
        (CP_ERROR, c.error.clone()),
        (CP_CURSOR, c.cursor.clone()),
        (CP_STATUS_LINE, c.status_line.clone()),
        (CP_SPECTRUM_LOW, c.spectrum_low.clone()),
        (CP_SPECTRUM_MID, c.spectrum_mid.clone()),
        (CP_SPECTRUM_HIGH, c.spectrum_high.clone()),
        (CP_SPECTRUM_PEAK, c.spectrum_peak.clone()),
    ]
}


/// Compute the text attributes of a style, without its colors.
///
/// Why: a role is drawn with its color pair and its text attributes; the
/// pair is set up apart, the attributes are combined here.
///
/// When: by [`Roles::new`], for each role and for the cursor alone.
///
/// How: ORs the ncurses attribute of each flag set in the style (bold,
/// dim, reverse, underline) into `A_NORMAL`.
///
/// # Arguments
///
/// * `style` - The style of a color role.
///
/// # Returns
///
/// The ncurses text attributes of `style`, `A_NORMAL` when none is set.
fn style_attrs(style: &Style) -> attr_t {
    let mut attrs = A_NORMAL();

    for (on, attr) in [(style.bold, A_BOLD()), (style.dim, A_DIM()),
                       (style.reverse, A_REVERSE()), (style.underline, A_UNDERLINE())] {
        if on {
            attrs |= attr;
        }
    }
    attrs
}


/// Full attributes (color pair and text attributes) of each color role.
pub struct Roles {
    /// Box borders: ncurses attributes.
    pub border: attr_t,
    /// Playback state and repeat mode: ncurses attributes.
    pub status: attr_t,
    /// Playing track: ncurses attributes.
    pub now_playing: attr_t,
    /// Times, durations, counts and positions: ncurses attributes.
    pub times: attr_t,
    /// Playlist rows: ncurses attributes.
    pub filenames: attr_t,
    /// Selected tracks: ncurses attributes.
    pub selected: attr_t,
    /// Played part of the progress bar: ncurses attributes.
    pub progress: attr_t,
    /// Remaining part of the progress bar: ncurses attributes.
    pub progress_bg: attr_t,
    /// Error messages: ncurses attributes.
    pub error: attr_t,
    /// Playlist cursor: ncurses attributes.
    pub cursor: attr_t,
    /// Status line text: ncurses attributes.
    pub status_line: attr_t,
    /// Spectrum analyzer: bottom, middle and top of the bars (ncurses
    /// attributes)
    pub spectrum: [attr_t; 3],
    /// Spectrum analyzer: peaks (ncurses attributes)
    pub spectrum_peak: attr_t,
    /// Whether the cursor role has colors of its own
    cursor_colored: bool,
    /// Text attributes of the cursor role, added to the playing track or
    /// duration under the cursor when the cursor has no colors of its own
    cursor_attrs: attr_t,
}


impl Roles {
    /// Build the attributes of every role from the color config.
    ///
    /// Why: drawing code wants one ready value per role, not a style to
    /// interpret at each cell.
    ///
    /// When: once, by [`Tui::new`].
    ///
    /// How: combines each role's color pair with its text attributes
    /// ([`role_styles`], [`style_attrs`]). Without colors, a cursor drawn
    /// by its colors only would not show: it falls back on reverse video.
    ///
    /// # Arguments
    ///
    /// * `c` - The color roles of the config.
    ///
    /// # Returns
    ///
    /// The attributes of all the roles.
    fn new(c: &ColorsConfig) -> Self {
        let [border, status, now_playing, times, filenames, selected, progress,
             progress_bg, error, mut cursor, status_line, spectrum_low, spectrum_mid,
             spectrum_high, spectrum_peak] =
            role_styles(c).map(|(pair, style)| COLOR_PAIR(pair) | style_attrs(&style));
        let mut cursor_colored = c.cursor.fg.is_some() || c.cursor.bg.is_some();
        let mut cursor_attrs = style_attrs(&c.cursor);

        // Without colors, a cursor drawn by its colors only would not show:
        // it falls back on reverse video
        if !has_colors() {
            cursor_colored = false;
            if cursor_attrs == A_NORMAL() {
                cursor_attrs = A_REVERSE();
                cursor |= A_REVERSE();
            }
        }
        Roles {
            border, status, now_playing, times, filenames, selected, progress,
            progress_bg, error, cursor, status_line,
            spectrum: [spectrum_low, spectrum_mid, spectrum_high],
            spectrum_peak,
            cursor_colored,
            cursor_attrs,
        }
    }


    /// Compute `base` under the cursor.
    ///
    /// Why: the playing track or a duration under the cursor must show the
    /// cursor without losing its own role.
    ///
    /// When: by [`Tui::draw_picker`] and [`track_row`], for the cells under
    /// the cursor.
    ///
    /// How: a cursor with colors of its own replaces `base`; otherwise its
    /// text attributes are added to `base`.
    ///
    /// # Arguments
    ///
    /// * `base` - ncurses attributes of the cell away from the cursor.
    ///
    /// # Returns
    ///
    /// The ncurses attributes of the cell under the cursor.
    fn under_cursor(&self, base: attr_t) -> attr_t {
        if self.cursor_colored { self.cursor } else { base | self.cursor_attrs }
    }
}


/// Characters of the box borders, for one `border_style`; each is a string
/// one terminal cell wide.
pub struct BorderChars {
    /// Joins of the header panels' vertical line with the top border and
    /// with the separator below them
    pub top_tee:     String,
    /// See [`top_tee`](Self::top_tee): join with the separator.
    pub bot_tee:     String,
    /// Top left corner.
    pub top_left:    String,
    /// Top right corner.
    pub top_right:   String,
    /// Bottom left corner.
    pub bot_left:    String,
    /// Bottom right corner.
    pub bot_right:   String,
    /// Left end of a separator line (T junction).
    pub mid_left:    String,
    /// Right end of a separator line (T junction).
    pub mid_right:   String,
    /// Horizontal line.
    pub horiz:       String,
    /// Vertical line.
    pub vert:        String,
    /// Left side of the frame around a title in a border.
    pub title_left:  String,
    /// Right side of the frame around a title in a border.
    pub title_right: String,
}


impl BorderChars {
    /// Pick the border characters of a `border_style` name.
    ///
    /// Why: the box can be drawn in several styles, set in the config.
    ///
    /// When: once, by [`Glyphs::from_config`].
    ///
    /// How: from a `border_style` name: "single", "rounded", "ascii", else
    /// "double". The name is compared without case.
    ///
    /// # Arguments
    ///
    /// * `style` - Name of the border style
    ///   ([`Config::border_style`](crate::config::Config::border_style)).
    ///
    /// # Returns
    ///
    /// The characters of that style, of the double one for an unknown name.
    pub fn from_style(style: &str) -> Self {
        // corners top / bottom, middle T junctions, lines, title frame,
        // header panels' joins
        let [tl, tr, bl, br, ml, mr, h, v, ttl, ttr, tt, bt] = match style.to_lowercase().as_str() {
            "single" => ["┌", "┐", "└", "┘", "├", "┤", "─", "│", "┤", "├", "┬", "┴"],
            "rounded" => ["╭", "╮", "╰", "╯", "├", "┤", "─", "│", "┤", "├", "┬", "┴"],
            "ascii" => ["+", "+", "+", "+", "+", "+", "-", "|", "[", "]", "+", "+"],
            _ => ["╔", "╗", "╚", "╝", "╠", "╣", "═", "║", "╡", "╞", "╦", "╩"],
        };

        BorderChars {
            top_tee: tt.into(), bot_tee: bt.into(),
            top_left: tl.into(), top_right: tr.into(),
            bot_left: bl.into(), bot_right: br.into(),
            mid_left: ml.into(), mid_right: mr.into(),
            horiz: h.into(), vert: v.into(),
            title_left: ttl.into(), title_right: ttr.into(),
        }
    }
}


/// Every symbol drawn on screen, apart from the playhead shapes that only
/// fit the 🬋 bar.
pub struct Glyphs {
    /// Box border characters.
    pub border: BorderChars,
    /// Playback state: playing
    pub play: String,
    /// Playback state: paused
    pub pause: String,
    /// Playback state: stopped
    pub stop: String,
    /// Repeat mode, after the state; nothing when off: repeat the track
    pub repeat_track: String,
    /// Repeat mode, after the state: repeat the list
    pub repeat_list: String,
    /// Before the volume
    pub volume: String,
    /// Between pieces of information sharing a border title
    pub separator: String,
    /// Playlist row markers: playing track
    pub playing: String,
    /// Playlist row markers: selected track
    pub selected: String,
    /// Right border next to the visible part of a long list
    pub scroll_thumb: String,
    /// Spectrum bar cells, lowest level first, one character each
    pub spectrum: Vec<String>,
    /// Spectrum bar peak mark
    pub spectrum_peak: String,
    /// Up and down arrow keys, in the help footer
    pub arrows: String,
    /// Progress bar cell
    pub progress: String,
}


impl Glyphs {
    /// Gather the symbols of the config.
    ///
    /// Why: the drawing code wants every symbol at hand, in the form it
    /// draws it (the spectrum cells split into characters).
    ///
    /// When: once, by [`Tui::new`].
    ///
    /// How: copies the glyphs of the config, builds the border characters
    /// with [`BorderChars::from_style`] and takes the progress bar cell
    /// from [`Config::progress_char`].
    ///
    /// # Arguments
    ///
    /// * `config` - The loaded config.
    ///
    /// # Returns
    ///
    /// The symbols to draw with.
    pub fn from_config(config: &Config) -> Self {
        let g = &config.glyphs;

        Glyphs {
            border: BorderChars::from_style(&config.border_style),
            play: g.play.clone(),
            pause: g.pause.clone(),
            stop: g.stop.clone(),
            repeat_track: g.repeat_track.clone(),
            repeat_list: g.repeat_list.clone(),
            volume: g.volume.clone(),
            separator: g.separator.clone(),
            playing: g.playing.clone(),
            selected: g.selected.clone(),
            scroll_thumb: g.scroll_thumb.clone(),
            spectrum: g.spectrum.chars().map(String::from).collect(),
            spectrum_peak: g.spectrum_peak.clone(),
            arrows: g.arrows.clone(),
            progress: config.progress_char.clone(),
        }
    }
}


/// Start ncurses on the terminal.
///
/// Why: the player draws a full-screen interface and reads keys one at a
/// time, without echo.
///
/// When: at startup by `main`, before the config is loaded (whether the
/// terminal has colors decides the theme), and again by [`reinit_ncurses`].
///
/// How: enables UTF-8 locale support before `initscr`, then sets up
/// cbreak, no echo, the keypad, default colors and a hidden cursor. Key
/// reads (`get_wch`) wait 500 ms at most.
pub fn init_ncurses() {
    // Enable UTF-8 locale support before initscr
    setlocale(LcCategory::all, "");
    initscr();
    cbreak();
    noecho();
    keypad(stdscr(), true);
    start_color();
    use_default_colors();
    curs_set(CURSOR_VISIBILITY::CURSOR_INVISIBLE);
    // First get_wch wait, 500 ms (the main loop then sets it at each turn);
    // more portable than halfdelay on Termux
    timeout(500);
}


/// Set ncurses up again, for a new terminal size.
///
/// Why: after a resize, ncurses must learn the new size of the terminal.
///
/// When: by [`crate::app::App::handle_resize`], on a terminal resize.
///
/// How: ends ncurses, starts it again with [`init_ncurses`] and sets up
/// the color pairs with [`init_color_pairs`].
///
/// # Arguments
///
/// * `config` - The loaded config, for the colors.
pub fn reinit_ncurses(config: &Config) {
    endwin();
    init_ncurses();
    init_color_pairs(config);
}


/// Set up the ncurses color pair of each color role.
///
/// Why: ncurses draws with numbered color pairs; each role gets its own
/// (the `CP_*` constants).
///
/// When: by `main` once the config is loaded, and by [`reinit_ncurses`].
///
/// How: calls `init_pair` for each role of [`role_styles`]. Unset colors
/// are the terminal's own (-1), see [`color_to_ncurses`].
///
/// # Arguments
///
/// * `config` - The loaded config, for its color roles.
pub fn init_color_pairs(config: &Config) {
    // Unset colors are the terminal's own (-1)
    for (pair, style) in role_styles(&config.colors) {
        init_pair(pair, color_to_ncurses(style.fg.as_deref()), color_to_ncurses(style.bg.as_deref()));
    }
}


/// Give the terminal back.
///
/// Why: the terminal must not be left in raw mode when the player ends.
///
/// When: by `main` at exit, and by its panic hook.
///
/// How: ends ncurses (`endwin`).
pub fn cleanup_ncurses() {
    endwin();
}


/// What plays, for the header: the track or station, its position in its
/// list and the length of that list.
#[derive(Clone, Copy)]
pub struct Playing<'a> {
    /// The playing track, or station.
    pub track: &'a Track,
    /// Index (0-based) of the track in its list: playlist or stations.
    pub position: usize,
    /// Number of tracks (or stations) in that list.
    pub total: usize,
}


/// Everything a frame shows, taken from the app state for one [`Tui::draw`].
#[derive(Clone, Copy)]
pub struct View<'a> {
    /// Tracks of the list shown.
    pub tracks: &'a [Track],
    /// The playing track among `tracks`, if it is in the list shown
    pub current_index: Option<usize>,
    /// What plays, whatever the list shown
    pub playing: Option<Playing<'a>>,
    /// Index into `tracks` of the track under the cursor.
    pub cursor: usize,
    /// Index into `filtered` of the first track row shown.
    pub scroll_offset: usize,
    /// Playback position, in seconds.
    pub time_pos: f64,
    /// Duration of the playing track, in seconds (0 or less: unknown).
    pub duration: f64,
    /// Whether playback is paused.
    pub paused: bool,
    /// Whether the header shows the remaining time rather than the elapsed.
    pub show_remaining: bool,
    /// Genre column in the playlist
    pub show_genre: bool,
    /// Year column in the playlist
    pub show_year: bool,
    /// Volume, in % (0 to mpv's volume-max), once mpv has told it.
    pub volume: Option<f64>,
    /// Repeat mode.
    pub repeat: RepeatMode,
    /// Indices into `tracks` of the selected tracks.
    pub selected: &'a HashSet<usize>,
    /// Status line text when not typing: message or search reminder
    pub command_line: &'a str,
    /// Whether `command_line` is an error, drawn in the error role.
    pub command_is_error: bool,
    /// Indices of the visible tracks, in playlist order
    pub filtered: &'a [usize],
    /// Genre filter, empty when none.
    pub genre_filter: &'a str,
    /// Label of the year filter, if any: "1975", "1970-1979", "1970s"
    pub year_filter: Option<&'a str>,
    /// Label of the sort order, none for the playlist order.
    pub sort_label: Option<&'a str>,
    /// Whether text is being typed on the status line.
    pub command_mode: bool,
    /// Prompt before the typed text.
    pub command_prompt: &'a str,
    /// Text typed so far.
    pub command_buffer: &'a str,
    /// A list to pick from while typing (label, count)
    pub picker: Option<&'a [(String, String)]>,
    /// The highlighted entry of `picker`: an index into it
    pub picker_selected: usize,
    /// The spectrum analyzer, when shown: height and peak of each bar, as
    /// fractions of the full height
    pub spectrum: Option<(&'a [f32], &'a [f32])>,
    /// A station plays: its stream has no duration
    pub radio: bool,
    /// Name of the list shown: "radio", "collection", or the file of a
    /// playlist loaded from one; none for the playlist of the collection
    pub list_name: Option<&'a str>,
    /// What the playing station says it plays
    pub stream_title: Option<&'a str>,
}


/// The screen: its size, and how to draw on it.
pub struct Tui {
    /// Height of the terminal, in rows.
    pub rows: i32,
    /// Width of the terminal, in columns.
    pub cols: i32,
    /// Symbols to draw with.
    pub glyphs: Glyphs,
    /// Attributes of the color roles.
    pub roles: Roles,
    /// Whether a playhead marks the position on the progress bar
    pub playhead: bool,
    /// Spectrum analyzer rows wanted
    spectrum_height: usize,
    /// Spectrum analyzer: columns of a bar (1 or 2)
    spectrum_bar_width: usize,
}


impl Tui {
    /// Build the screen for the current terminal and the config.
    ///
    /// Why: drawing needs the terminal size, the symbols and the role
    /// attributes, set up once.
    ///
    /// When: once, by [`crate::app::App::new`], after ncurses and its color
    /// pairs are set up.
    ///
    /// How: reads the terminal size, builds [`Glyphs`] and [`Roles`]. The
    /// playhead glyphs (▌, 🬫) only match the 🬋 cell: any other cell goes
    /// without playhead.
    ///
    /// # Arguments
    ///
    /// * `config` - The loaded config.
    ///
    /// # Returns
    ///
    /// The screen, ready to draw.
    pub fn new(config: &Config) -> Self {
        let mut rows = 0;
        let mut cols = 0;

        getmaxyx(stdscr(), &mut rows, &mut cols);
        let glyphs = Glyphs::from_config(config);
        // The playhead glyphs (▌, 🬫) only match the 🬋 cell: any other cell
        // goes without playhead
        let playhead = config.progress_playhead && glyphs.progress == PLAYHEAD_CELL;
        let roles = Roles::new(&config.colors);
        Tui {
            rows, cols, glyphs, roles, playhead,
            spectrum_height: config.spectrum_height,
            spectrum_bar_width: config.spectrum_bar_width,
        }
    }


    /// Take the new size of the terminal.
    ///
    /// Why: every layout depends on [`rows`](Self::rows) and
    /// [`cols`](Self::cols).
    ///
    /// When: by [`crate::app::App::handle_resize`], after
    /// [`reinit_ncurses`].
    ///
    /// How: reads the size of the standard screen from ncurses.
    pub fn resize(&mut self) {
        let mut rows = 0;
        let mut cols = 0;

        getmaxyx(stdscr(), &mut rows, &mut cols);
        self.rows = rows;
        self.cols = cols;
    }


    /// Draw a horizontal border line using addstr (works correctly with
    /// UTF-8).
    ///
    /// Why: the bottom border carries framed titles, on its left and on its
    /// right, and must fill the rest of the width.
    ///
    /// When: by [`draw_bottom_border`](Self::draw_bottom_border), when
    /// nothing is being typed.
    ///
    /// How: draws `left`, the left title framed, enough `fill` to reach the
    /// right title, the right title framed, then `right`. Each title takes
    /// its width plus 4 cells.
    ///
    /// # Arguments
    ///
    /// * `y` - Screen row, from 0 at the top.
    /// * `left` - Left end of the line.
    /// * `fill` - Line character, repeated.
    /// * `right` - Right end of the line.
    /// * `title` - Text framed on the left; nothing drawn if None or empty.
    /// * `title_attr` - `title_color` / `right_title_color`: if Some, the
    ///   text inside the matching ╡…╞ is drawn in that color pair.
    /// * `right_title` - Text framed on the right; nothing drawn if None or
    ///   empty.
    /// * `right_title_attr` - As `title_attr`, for `right_title`.
    #[allow(clippy::too_many_arguments)]
    fn draw_hline(&self, y: i32, left: &str, fill: &str, right: &str,
                  title: Option<&str>, title_attr: Option<attr_t>,
                  right_title: Option<&str>, right_title_attr: Option<attr_t>) {
        let cols = self.cols as usize;

        mv(y, 0);
        let framed_len = |t: Option<&str>| t.filter(|t| !t.is_empty())
            .map_or(0, |t| t.width() + 4);
        let inner = cols.saturating_sub(2);
        let fill_count = inner.saturating_sub(framed_len(title) + framed_len(right_title));

        addstr(left);
        self.draw_framed(title, title_attr);
        addstr(&fill.repeat(fill_count));
        self.draw_framed(right_title, right_title_attr);
        addstr(right);
    }


    /// Draw "╡ text ╞" in the current (border) color, the text itself in
    /// `color` if given.
    ///
    /// Why: titles in a border stand out of the line by a frame, and often
    /// by a color of their own.
    ///
    /// When: by [`draw_hline`](Self::draw_hline), for each of its titles.
    ///
    /// How: draws the frame from the current position. Nothing is drawn for
    /// a missing or empty text. With an attribute, the border role is
    /// switched off around the text.
    ///
    /// # Arguments
    ///
    /// * `text` - Text to frame.
    /// * `attr` - ncurses attributes of the text; None: the border ones.
    fn draw_framed(&self, text: Option<&str>, attr: Option<attr_t>) {
        let Some(text) = text.filter(|t| !t.is_empty()) else { return };
        let b = &self.glyphs.border;

        addstr(&format!("{} ", b.title_left));
        if let Some(attr) = attr {
            attroff(self.roles.border);
            attron(attr);
            addstr(text);
            attroff(attr);
            attron(self.roles.border);
        } else {
            addstr(text);
        }
        addstr(&format!(" {}", b.title_right));
    }


    /// Draw a whole frame of the player.
    ///
    /// Why: the screen shows the state of the app: what plays, the list
    /// shown, the analyzer and the status line.
    ///
    /// When: by [`crate::app::App::draw`], at each turn of the main loop;
    /// the key help, if open, is drawn over it.
    ///
    /// How: rows: 0=top border, 1-2=header panels, 3=separator,
    /// 4..rows-2=tracks, rows-1=bottom border with the status line. Header:
    /// state and time, then repeat mode and position on the left; title and
    /// duration, then progress bar and volume on the right. Below come the
    /// spectrum analyzer, then a separator when the list keeps some rows,
    /// then the playlist area with its scrollbar thumb, the picker if any,
    /// and the bottom border. Nothing is refreshed here.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    pub fn draw(&self, view: &View) {
        erase();
        let inner = (self.cols - 2).max(0) as usize;
        let b = &self.glyphs.border;

        // rows: 0=top border, 1-2=header panels, 3=separator,
        //       4..rows-2=tracks, rows-1=bottom border with the status line
        // Header: state and time, then repeat mode and position on the left;
        // title and duration, then progress bar and volume on the right
        let (state, time) = (self.state_text(view), self.time_text(view));
        let (repeat, position) = (self.repeat_text(view), self.position_text(view));
        let left = self.left_panel_width(view).min(inner);
        let right = inner.saturating_sub(left + 1);
        let tee_line = |y: i32, l: &str, tee: &str, r: &str| {
            attron(self.roles.border);
            mvaddstr(y, 0, &format!("{l}{}{tee}{}{r}", b.horiz.repeat(left), b.horiz.repeat(right)));
            attroff(self.roles.border);
        };
        tee_line(0, &b.top_left, &b.top_tee, &b.top_right);
        self.header_row(1,
            &spread(Span::new(state, self.roles.status), Span::new(time, self.roles.times), left),
            &self.title_cell(view, right));
        self.header_row(2,
            &spread(Span::new(repeat, self.roles.status), Span::new(position, self.roles.times), left),
            &self.bar_cell(view, right));
        tee_line(3, &b.mid_left, &b.bot_tee, &b.mid_right);

        // Spectrum analyzer, then a separator when the list keeps some rows
        let spectrum_rows = self.spectrum_rows(view.spectrum.is_some());
        let playlist_height = self.playlist_rows(view.spectrum.is_some());
        if let Some((heights, peaks)) = view.spectrum.filter(|_| spectrum_rows > 0) {
            for row in 0..spectrum_rows {
                let level = spectrum_rows - 1 - row;
                let spans = self.spectrum_row(heights, peaks, level, spectrum_rows, inner);

                self.boxed_row(4 + row as i32, &spans, &b.vert);
            }
            if playlist_height > 0 {
                attron(self.roles.border);
                mvaddstr(4 + spectrum_rows as i32, 0,
                         &format!("{}{}{}", b.mid_left, b.horiz.repeat(inner), b.mid_right));
                attroff(self.roles.border);
            }
        }

        // === Playlist area ===
        let playlist_top = self.rows - 1 - playlist_height as i32;
        let thumb = scrollbar_thumb(view.filtered.len(), playlist_height, view.scroll_offset);
        let columns = ListColumns::new(view.tracks, inner, &self.glyphs,
                                       view.show_genre, view.show_year);
        for row in 0..playlist_height {
            let spans = match view.filtered.get(row + view.scroll_offset) {
                Some(&idx) => track_row(view, idx, &columns, &self.glyphs, &self.roles),
                None => vec![Span::new(" ".repeat(inner), self.roles.filenames)],
            };
            let on_thumb = thumb.as_ref().is_some_and(|t| t.contains(&row));

            self.boxed_row(playlist_top + row as i32, &spans,
                           if on_thumb { &self.glyphs.scroll_thumb } else { &b.vert });
        }

        if let Some(items) = view.picker {
            self.draw_picker("Genres", items, view.picker_selected);
        }
        self.draw_bottom_border(view, inner);
    }


    /// Draw a list over the playlist, just above the bottom border: label
    /// on the left, count on the right, the highlighted entry in the cursor
    /// role.
    ///
    /// Why: while typing a genre, the genres to pick from are shown with
    /// their number of tracks.
    ///
    /// When: by [`draw`](Self::draw), when [`View::picker`] is set.
    ///
    /// How: sizes a box to the widest label and count, centered, between
    /// the header separator (row 3) and the bottom border. The list scrolls
    /// to keep the highlighted entry visible. Nothing is drawn when there
    /// is no room.
    ///
    /// # Arguments
    ///
    /// * `title` - Title of the box, in its top border.
    /// * `items` - Entries: (label, count).
    /// * `selected` - Index into `items` of the highlighted entry; clamped.
    fn draw_picker(&self, title: &str, items: &[(String, String)], selected: usize) {
        let b = &self.glyphs.border;
        let label_w = items.iter().map(|(l, _)| l.width()).max().unwrap_or(0).max(title.width() + 4);
        let count_w = items.iter().map(|(_, c)| c.width()).max().unwrap_or(0);
        // " label  count "
        let inner = (label_w + count_w + 4).min((self.cols - 2).max(0) as usize);
        // Between the header separator (row 3) and the bottom border
        let visible = items.len().min((self.rows - 6).max(0) as usize);

        if inner < 4 || visible == 0 {
            return;
        }
        let selected = selected.min(items.len() - 1);
        let scroll = (selected + 1).saturating_sub(visible);
        let x0 = (self.cols - inner as i32 - 2) / 2;
        let y0 = self.rows - 1 - visible as i32 - 2;
        attron(self.roles.border);
        mvaddstr(y0, x0, &self.box_line(&b.top_left, &b.top_right, title, inner, false));
        attroff(self.roles.border);
        for (row, (label, count)) in items.iter().enumerate().skip(scroll).take(visible) {
            let y = y0 + 1 + (row - scroll) as i32;
            let (label_attr, count_attr) = if row == selected {
                (self.roles.cursor, self.roles.under_cursor(self.roles.times))
            } else {
                (self.roles.filenames, self.roles.times)
            };
            let label_room = inner.saturating_sub(count_w + 4);

            attron(self.roles.border);
            mvaddstr(y, x0, &b.vert);
            attroff(self.roles.border);
            put(&[
                Span::new(format!(" {}  ", fit_str(label, label_room)), label_attr),
                Span::new(format!("{:>count_w$} ", count), count_attr),
            ]);
            attron(self.roles.border);
            addstr(&b.vert);
            attroff(self.roles.border);
        }
        attron(self.roles.border);
        mvaddstr(y0 + 1 + visible as i32, x0, &self.box_line(&b.bot_left, &b.bot_right, "", inner, true));
        attroff(self.roles.border);
    }


    /// Compute the width of the header left panel.
    ///
    /// Why: the panel must not move with the repeat mode, the elapsed /
    /// remaining switch or the position: it only changes with the size of
    /// the list that plays or a track over 99 minutes.
    ///
    /// When: by [`draw`](Self::draw), at each frame.
    ///
    /// How: from the widest each of its pieces can get. The remaining time
    /// is the elapsed one with a "-"; a stream, without duration, can be
    /// listened to past 99 minutes. The position is sized on the total of
    /// the list that plays (`total` of [`View::playing`]), as
    /// [`position_text`](Self::position_text) prints it, whatever the list
    /// shown; nothing playing, it takes no room.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    ///
    /// # Returns
    ///
    /// Width of the panel in terminal cells, its borders left out.
    fn left_panel_width(&self, view: &View) -> usize {
        let g = &self.glyphs;
        let widest = |glyphs: &[&String]| glyphs.iter().map(|s| s.width()).max().unwrap_or(0);
        let state = widest(&[&g.play, &g.pause, &g.stop]);
        let repeat = widest(&[&g.repeat_track, &g.repeat_list]);
        // The remaining time is the elapsed one with a "-"; a stream, without
        // duration, can be listened to past 99 minutes
        let time = 1 + fmt_time(view.duration.max(view.time_pos)).width();
        let position = view.playing.map_or(0, |p| format!("{0}/{0}", p.total).width());

        (state + time).max(repeat + position) + HEADER_GAP + 2
    }


    /// Draw one header row: left panel, right panel, each framed by
    /// borders.
    ///
    /// Why: both header rows share the same frame.
    ///
    /// When: by [`draw`](Self::draw), for rows 1 and 2.
    ///
    /// How: draws the left border and the left panel with
    /// [`boxed_row`](Self::boxed_row) (its right border is the panels'
    /// separator), then the right panel and the right border.
    ///
    /// # Arguments
    ///
    /// * `y` - Screen row, from 0 at the top.
    /// * `left` - Content of the left panel.
    /// * `right` - Content of the right panel.
    fn header_row(&self, y: i32, left: &[Span], right: &[Span]) {
        let b = &self.glyphs.border;

        self.boxed_row(y, left, &b.vert);
        put(right);
        attron(self.roles.border);
        addstr(&b.vert);
        attroff(self.roles.border);
    }


    /// Draw the bottom border, which carries the status line.
    ///
    /// Why: the status line shows what is being typed over the whole width,
    /// or else the message (or search reminder) on the left and the list's
    /// name, sort order, filters and total duration on the right.
    ///
    /// When: by [`draw`](Self::draw), last, at each frame.
    ///
    /// How: while typing, frames the input line and puts the cursor, visible
    /// while typing, right after the text. Otherwise draws both titles with
    /// [`draw_hline`](Self::draw_hline). A framed title takes its text plus
    /// 4 cells ("┤ " and " ├"); at least one cell of border is kept between
    /// the two. When the message does not fit, the total duration is left
    /// out first, then the message is cut.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    /// * `inner` - Width inside the box, in terminal cells.
    fn draw_bottom_border(&self, view: &View, inner: usize) {
        let b = &self.glyphs.border;
        let y = self.rows - 1;

        if view.command_mode {
            // "┤ " + input + " ├"
            let room = inner.saturating_sub(4);
            let text = input_line(view.command_prompt, view.command_buffer, room);

            attron(self.roles.border);
            mvaddstr(y, 0, &format!("{}{} ", b.bot_left, b.title_left));
            attroff(self.roles.border);
            put(&[Span::new(fit_str(&text, room), self.roles.status_line)]);
            attron(self.roles.border);
            addstr(&format!(" {}{}", b.title_right, b.bot_right));
            attroff(self.roles.border);
            // The cursor, visible while typing, goes right after the text
            mv(y, (b.bot_left.width() + b.title_left.width() + 1 + text.width()) as i32);
            return;
        }
        // A framed title takes its text plus 4 cells ("┤ " and " ├"); keep
        // at least one cell of border between the two
        let framed = |t: &str| if t.is_empty() { 0 } else { t.width() + 4 };
        let room = |info: &str| inner.saturating_sub(framed(info) + 4 + 1);
        let mut info = self.list_info_text(view, true);

        // The message matters more than the total duration
        if view.command_line.width() > room(&info) {
            info = self.list_info_text(view, false);
        }
        let message = ellipsize(view.command_line, room(&info));
        let attr = if view.command_is_error { self.roles.error } else { self.roles.status_line };
        attron(self.roles.border);
        self.draw_hline(y, &b.bot_left, &b.horiz, &b.bot_right,
            Some(&message), Some(attr), Some(&info), Some(self.roles.times));
        attroff(self.roles.border);
    }


    /// Lay out the right panel, first row: " Artist - Title (04:56) ", the
    /// duration left out when it does not fit
    ///
    /// Why: the header tells what plays and how long it lasts.
    ///
    /// When: by [`draw`](Self::draw), for header row 1.
    ///
    /// How: the title is cut to the room the duration leaves; a station,
    /// without duration, gets none. Blank cells pad the row to `width`.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    /// * `width` - Width of the right panel, in terminal cells.
    ///
    /// # Returns
    ///
    /// The spans of the row, `width` cells in all.
    fn title_cell(&self, view: &View, width: usize) -> Vec<Span> {
        let title = self.title_text(view);
        let mut duration = if title.is_empty() || view.radio {
            String::new()
        } else {
            format!(" ({})", fmt_time(view.duration))
        };

        if duration.width() + 2 > width {
            duration.clear();
        }
        let room = width.saturating_sub(2 + duration.width());
        let title = truncate_str(&title, room);
        let used = 1 + title.width() + duration.width();
        vec![
            Span::plain(if width > 0 { " " } else { "" }),
            Span::new(title, self.roles.now_playing),
            Span::new(duration, self.roles.times),
            Span::plain(" ".repeat(width.saturating_sub(used))),
        ]
    }


    /// Lay out the right panel, second row: " ▬▬▬▬▬▬▬▬▬ ♪  70% ", the volume
    /// left out when it does not fit
    ///
    /// Why: the header shows where playback is and how loud.
    ///
    /// When: by [`draw`](Self::draw), for header row 2.
    ///
    /// How: the progress bar takes the room the volume, and a blank cell
    /// before it, leave. Blank cells pad the row to `width`.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    /// * `width` - Width of the right panel, in terminal cells.
    ///
    /// # Returns
    ///
    /// The spans of the row, `width` cells in all.
    fn bar_cell(&self, view: &View, width: usize) -> Vec<Span> {
        let mut volume = self.volume_text(view).unwrap_or_default();

        if volume.width() + 3 > width {
            volume.clear();
        }
        // The volume and a blank cell before it
        let volume_room = if volume.is_empty() { 0 } else { volume.width() + 1 };
        let bar_width = width.saturating_sub(2 + volume_room);
        let mut spans = vec![Span::plain(if width > 0 { " " } else { "" })];
        spans.extend(self.progress_bar(view, bar_width));
        if !volume.is_empty() {
            spans.push(Span::plain(" "));
            spans.push(Span::new(volume, self.roles.times));
        }
        let used = usize::from(width > 0) + bar_width + volume_room;
        spans.push(Span::plain(" ".repeat(width.saturating_sub(used))));
        spans
    }


    /// Draw one row inside the box: left border, `spans`, then `right` (the
    /// right border, or the scrollbar thumb).
    ///
    /// Why: analyzer, playlist and header rows all sit between borders.
    ///
    /// When: by [`draw`](Self::draw) and [`header_row`](Self::header_row).
    ///
    /// How: draws from column 0, the borders in the border role.
    ///
    /// # Arguments
    ///
    /// * `y` - Screen row, from 0 at the top.
    /// * `spans` - Content of the row.
    /// * `right` - Character drawn after the content.
    fn boxed_row(&self, y: i32, spans: &[Span], right: &str) {
        mv(y, 0);
        attron(self.roles.border);
        addstr(&self.glyphs.border.vert);
        attroff(self.roles.border);
        put(spans);
        attron(self.roles.border);
        addstr(right);
        attroff(self.roles.border);
    }

    // === Widgets: each one renders a piece of the view ===

    /// Render the playback state: "▶"
    ///
    /// Why: the header shows whether something plays, is paused or stopped.
    ///
    /// When: by [`draw`](Self::draw), for the header left panel.
    ///
    /// How: stopped when nothing plays, else paused or playing.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    ///
    /// # Returns
    ///
    /// The glyph of the state.
    fn state_text(&self, view: &View) -> String {
        let g = &self.glyphs;
        let symbol = if view.playing.is_some() {
            if view.paused { &g.pause } else { &g.play }
        } else {
            &g.stop
        };

        symbol.to_string()
    }


    /// Render the repeat mode: "⟳1", "⟳" or nothing
    ///
    /// Why: the header shows what happens at the end of a track.
    ///
    /// When: by [`draw`](Self::draw), for the header left panel.
    ///
    /// How: picks the glyph of the [`RepeatMode`].
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    ///
    /// # Returns
    ///
    /// The glyph of the mode, empty when repeat is off.
    fn repeat_text(&self, view: &View) -> String {
        match view.repeat {
            RepeatMode::Off => String::new(),
            RepeatMode::Track => self.glyphs.repeat_track.clone(),
            RepeatMode::List => self.glyphs.repeat_list.clone(),
        }
    }


    /// Render the elapsed (or remaining) time: "01:23" or "-03:33"
    ///
    /// Why: the header shows where playback is in the track.
    ///
    /// When: by [`draw`](Self::draw), for the header left panel.
    ///
    /// How: the elapsed time, always for a station; the remaining time
    /// when asked and the duration is known, else "--:--".
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    ///
    /// # Returns
    ///
    /// The time, formatted by [`fmt_time`].
    fn time_text(&self, view: &View) -> String {
        if !view.show_remaining || view.radio {
            fmt_time(view.time_pos)
        } else if view.duration > 0.0 && view.time_pos.is_finite() {
            format!("-{}", fmt_time((view.duration - view.time_pos).max(0.0)))
        } else {
            fmt_time(-1.0)
        }
    }


    /// Render the volume: "♪  70%", once mpv has told the volume.
    ///
    /// Why: the header shows how loud playback is.
    ///
    /// When: by [`bar_cell`](Self::bar_cell).
    ///
    /// How: the number is right-aligned on 3 columns (mpv caps it at
    /// volume-max, 130 by default), so the progress bar keeps its width from
    /// 0% to 100%.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    ///
    /// # Returns
    ///
    /// The volume glyph and percentage; None while mpv has not told it.
    fn volume_text(&self, view: &View) -> Option<String> {
        view.volume.map(|v| format!("{} {:>3.0}%", self.glyphs.volume, v))
    }


    /// Render the position of the playing track in its list: "7/89"
    ///
    /// Why: the header shows how far the list has been played.
    ///
    /// When: by [`draw`](Self::draw), for the header left panel.
    ///
    /// How: 1-based position and length of [`View::playing`]'s list.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    ///
    /// # Returns
    ///
    /// The position, empty when nothing plays.
    fn position_text(&self, view: &View) -> String {
        view.playing
            .map(|p| format!("{}/{}", p.position + 1, p.total))
            .unwrap_or_default()
    }


    /// Render "Artist - Title" of the playing track; for a station, its
    /// name and what it says it plays: "FIP · Artist - Title"
    ///
    /// Why: the header tells what plays.
    ///
    /// When: by [`title_cell`](Self::title_cell).
    ///
    /// How: [`Track::display_name`], followed for a station by its stream
    /// title after the separator glyph.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    ///
    /// # Returns
    ///
    /// The title, empty when nothing plays.
    fn title_text(&self, view: &View) -> String {
        let Some(track) = view.playing.map(|p| p.track) else {
            return String::new();
        };

        match view.stream_title {
            Some(title) if view.radio => {
                format!("{}{}{title}", track.display_name(), self.glyphs.separator)
            }
            _ => track.display_name(),
        }
    }


    /// Render the name of the list shown, sort order, genre and year
    /// filters, if any, and total duration: "artist · rock · 1970s · 5:12:33"
    ///
    /// Why: the bottom border reminds what the list shown is, how it is
    /// ordered and filtered, and how long it lasts.
    ///
    /// When: by [`draw_bottom_border`](Self::draw_bottom_border), when
    /// nothing is being typed.
    ///
    /// How: joins the pieces that are set with the separator glyph. The
    /// duration is that of the visible tracks ([`total_duration`]), left
    /// out when none is known, as for the stations.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    /// * `with_duration` - Whether to end with the total duration.
    ///
    /// # Returns
    ///
    /// The joined pieces, empty when none is set.
    fn list_info_text(&self, view: &View, with_duration: bool) -> String {
        let total = total_duration(view.tracks, view.filtered);
        let duration = fmt_total(total);
        let mut parts = Vec::new();

        if let Some(name) = view.list_name {
            parts.push(name);
        }
        if let Some(sort) = view.sort_label {
            parts.push(sort);
        }
        if !view.genre_filter.is_empty() {
            parts.push(view.genre_filter);
        }
        if let Some(years) = view.year_filter {
            parts.push(years);
        }
        if with_duration && total >= 1.0 {
            parts.push(&duration);
        }
        parts.join(&self.glyphs.separator)
    }


    /// Render the progress bar, `width` cells: played part (and playhead
    /// with a 🬋 bar) in the progress role, remaining part in the
    /// progress_bg one
    ///
    /// Why: the header shows where playback is at a glance.
    ///
    /// When: by [`bar_cell`](Self::bar_cell).
    ///
    /// How: counts the played half cells with [`progress_halves`]. The
    /// playhead sits on the last played half cell: the left half of its
    /// cell, or the right half after a played left half; it is shown from
    /// the start of playback. Without it, the bar only counts whole played
    /// cells. Nothing playing, the whole bar is remaining.
    ///
    /// # Arguments
    ///
    /// * `view` - What the frame shows.
    /// * `width` - Width of the bar, in terminal cells.
    ///
    /// # Returns
    ///
    /// Two spans: played part, remaining part.
    fn progress_bar(&self, view: &View, width: usize) -> Vec<Span> {
        let halves = view.playing
            .and_then(|_| progress_halves(view.time_pos, view.duration, width));
        // The playhead sits on the last played half cell: the left half of
        // its cell, or the right half after a played left half. Without it,
        // the bar only counts whole played cells.
        let (played, tip) = match halves {
            None => (0, None),
            Some(h) if self.playhead => {
                // Shown from the start of playback
                let h = h.max(1);

                ((h - 1) / 2, Some(if h % 2 == 1 { PLAYHEAD_LEFT } else { PLAYHEAD_RIGHT }))
            }
            Some(h) => (h / 2, None),
        };
        let mut played_text = self.glyphs.progress.repeat(played);

        played_text.push_str(tip.unwrap_or(""));
        let remaining = width - played - usize::from(tip.is_some());
        vec![
            Span::new(played_text, self.roles.progress),
            Span::new(self.glyphs.progress.repeat(remaining), self.roles.progress_bg),
        ]
    }


    /// Render one horizontal box border, `inner` cells wide between the
    /// corners, with `title` framed one cell from the left edge (or the
    /// right edge if `on_right`).
    ///
    /// Why: the overlays (key help, picker) carry a title or a footer in
    /// their borders.
    ///
    /// When: by [`draw_picker`](Self::draw_picker) and
    /// [`draw_help`](Self::draw_help), for their top and bottom borders.
    ///
    /// How: the title is dropped when it does not fit, leaving a plain
    /// line.
    ///
    /// # Arguments
    ///
    /// * `left` - Left corner.
    /// * `right` - Right corner.
    /// * `title` - Text to frame; empty for none.
    /// * `inner` - Width between the corners, in terminal cells.
    /// * `on_right` - Whether the title goes near the right edge.
    ///
    /// # Returns
    ///
    /// The border line, `inner + 2` cells wide.
    fn box_line(&self, left: &str, right: &str, title: &str, inner: usize, on_right: bool) -> String {
        let b = &self.glyphs.border;
        let framed = format!("{} {} {}", b.title_left, title, b.title_right);
        let len = framed.width();

        if title.is_empty() || len + 2 > inner {
            return format!("{left}{}{right}", b.horiz.repeat(inner));
        }
        let (before, after) = if on_right { (inner - len - 1, 1) } else { (1, inner - len - 1) };
        format!("{left}{}{framed}{}{right}", b.horiz.repeat(before), b.horiz.repeat(after))
    }


    /// Count the rows of the spectrum analyzer when `shown`.
    ///
    /// Why: the analyzer shares the list area with the playlist; the
    /// layout and the app must agree on its size.
    ///
    /// When: by [`draw`](Self::draw), by
    /// [`playlist_rows`](Self::playlist_rows), and by
    /// [`crate::app::App::spectrum_on_screen`].
    ///
    /// How: none on a screen too small for the player and 4 list rows; at
    /// most those 4 rows, which it then covers.
    ///
    /// # Arguments
    ///
    /// * `shown` - Whether the analyzer is on.
    ///
    /// # Returns
    ///
    /// Rows of the analyzer, from 0 to the rows of the list area.
    pub fn spectrum_rows(&self, shown: bool) -> usize {
        let list_area = (self.rows - 5).max(0) as usize;

        if !shown || list_area < 4 {
            0
        } else {
            self.spectrum_height.min(list_area)
        }
    }


    /// Count the rows left to the playlist, below the analyzer and its
    /// separator.
    ///
    /// Why: scrolling and drawing must agree on how many tracks show.
    ///
    /// When: by [`draw`](Self::draw), and by
    /// [`crate::app::App::playlist_height`].
    ///
    /// How: the list area (the screen less the header and the borders, 5
    /// rows), less the analyzer rows and the separator under them when
    /// the playlist keeps some rows.
    ///
    /// # Arguments
    ///
    /// * `spectrum_shown` - Whether the analyzer is on.
    ///
    /// # Returns
    ///
    /// Rows of the playlist, 0 or more.
    pub fn playlist_rows(&self, spectrum_shown: bool) -> usize {
        let list_area = (self.rows - 5).max(0) as usize;
        let spectrum = self.spectrum_rows(spectrum_shown);
        let separator = usize::from(spectrum > 0 && list_area > spectrum);

        list_area - spectrum - separator
    }


    /// Count the bars of the spectrum analyzer across the screen: one per
    /// column, or two columns and a gap each, inside a blank cell on each
    /// side.
    ///
    /// Why: the analysis is cut into as many bands as there are bars.
    ///
    /// When: by [`crate::app::App::update_spectrum`].
    ///
    /// How: divides the width inside the borders and the blank cells by the
    /// columns of a bar.
    ///
    /// # Returns
    ///
    /// Number of bars, 0 on a too narrow screen.
    pub fn spectrum_bar_count(&self) -> usize {
        let room = ((self.cols - 4).max(0)) as usize;

        match self.spectrum_bar_width {
            1 => room,
            _ => (room + 1) / 3,
        }
    }


    /// Render one row of the spectrum analyzer, `level` rows above its
    /// bottom (0), out of `rows`: each bar's cell for that row, colored by
    /// its height in the analyzer, or the bar's peak mark above it.
    ///
    /// Why: the analyzer is drawn row by row, as the rest of the screen.
    ///
    /// When: by [`draw`](Self::draw), for each analyzer row.
    ///
    /// How: each row holds as many steps as there are spectrum glyphs; a
    /// bar's cell is full, partial, its peak mark or blank. Color by the
    /// height of the cell's middle: low below a quarter of the analyzer,
    /// mid below half, high above.
    ///
    /// # Arguments
    ///
    /// * `heights` - Height of each bar, as a fraction (0.0 to 1.0) of the
    ///   analyzer.
    /// * `peaks` - Peak of each bar, as a fraction of the analyzer.
    /// * `level` - Row to render, 0 for the bottom one.
    /// * `rows` - Rows of the analyzer.
    /// * `width` - Width inside the box, in terminal cells.
    ///
    /// # Returns
    ///
    /// The spans of the row, padded to `width` cells.
    fn spectrum_row(&self, heights: &[f32], peaks: &[f32], level: usize, rows: usize,
                    width: usize) -> Vec<Span> {
        let cells = &self.glyphs.spectrum;
        let steps = cells.len().max(1);
        let total = (rows * steps) as f32;
        // Color by the height of the cell's middle: low below a quarter of
        // the analyzer, mid below half, high above
        let middle = (level as f32 + 0.5) / rows.max(1) as f32;
        let zone = self.roles.spectrum[if middle < 0.25 { 0 } else if middle < 0.5 { 1 } else { 2 }];
        let mut spans = vec![Span::plain(" ")];
        let mut used = 1;

        for (i, (&height, &peak)) in heights.iter().zip(peaks).enumerate() {
            let filled = (height * total).round() as usize;
            let fill = filled.saturating_sub(level * steps);
            let peak_at = (peak * total).round() as usize;
            let cell = if fill >= steps {
                Span::new(cells[steps - 1].clone(), zone)
            } else if fill > 0 {
                Span::new(cells[fill - 1].clone(), zone)
            } else if peak_at > filled && peak_at > 0 && (peak_at - 1) / steps == level {
                Span::new(self.glyphs.spectrum_peak.clone(), self.roles.spectrum_peak)
            } else {
                Span::plain(" ")
            };
            let repeat = if self.spectrum_bar_width == 1 { 1 } else { 2 };

            for _ in 0..repeat {
                spans.push(Span::new(cell.text.clone(), cell.attr));
            }
            used += repeat;
            if repeat == 2 && i + 1 < heights.len() {
                spans.push(Span::plain(" "));
                used += 1;
            }
        }
        spans.push(Span::plain(" ".repeat(width.saturating_sub(used))));
        spans
    }


    /// Count the key lines the help overlay can show at once.
    ///
    /// Why: the help scrolls when the keys do not all fit.
    ///
    /// When: by [`help_max_scroll`](Self::help_max_scroll) and
    /// [`draw_help`](Self::draw_help); by the app for its page moves in
    /// the help ([`crate::app::App::handle_help_input`]).
    ///
    /// How: the screen rows less 2 rows for the box borders.
    ///
    /// # Returns
    ///
    /// Number of key lines, 0 or more.
    pub fn help_visible_lines(&self) -> usize {
        // 2 rows for the box borders
        (self.rows - 2).max(0) as usize
    }


    /// Compute the largest useful scroll offset for the help overlay.
    ///
    /// Why: scrolling past it would leave blank lines at the bottom.
    ///
    /// When: by [`draw_help`](Self::draw_help), and by the app as it
    /// scrolls the help or the terminal is resized.
    ///
    /// How: the number of [`KEYS`] less the lines that fit.
    ///
    /// # Returns
    ///
    /// Index into [`KEYS`] of the first key shown when scrolled to the end.
    pub fn help_max_scroll(&self) -> usize {
        KEYS.len().saturating_sub(self.help_visible_lines())
    }


    /// Draw the key help as a centered box over the current screen,
    /// starting at the `scroll`-th key.
    ///
    /// Why: the keys are listed in the player itself, at a key press.
    ///
    /// When: by [`crate::app::App::draw`], after [`draw`](Self::draw),
    /// while the help is open.
    ///
    /// How: sizes the box to the widest key and description, titles it
    /// with the version ([`crate::short_version`]) and puts a footer with
    /// the keys to scroll (when the keys do not all fit) and close it.
    /// Nothing is drawn when there is no room.
    ///
    /// # Arguments
    ///
    /// * `scroll` - Index into [`KEYS`] of the first key shown; clamped to
    ///   [`help_max_scroll`](Self::help_max_scroll).
    pub fn draw_help(&self, scroll: usize) {
        let b = &self.glyphs.border;
        let key_w = KEYS.iter().map(|(k, _)| k.width()).max().unwrap_or(0);
        let desc_w = KEYS.iter().map(|(_, d)| d.width()).max().unwrap_or(0);
        // " key  desc " inside the borders
        let inner = (key_w + desc_w + 4).min((self.cols - 2).max(0) as usize);
        let visible = KEYS.len().min(self.help_visible_lines());

        if inner < 4 || visible == 0 {
            return;
        }
        let scroll = scroll.min(self.help_max_scroll());
        let x0 = (self.cols - inner as i32 - 2) / 2;
        let y0 = (self.rows - visible as i32 - 2).max(0) / 2;

        let g = &self.glyphs;
        let footer = if visible < KEYS.len() {
            format!("{} scroll{}h/? close", g.arrows, g.separator)
        } else {
            "h/? close".to_string()
        };
        attron(self.roles.border);
        let title = format!("{} - Keys", crate::short_version());
        mvaddstr(y0, x0, &self.box_line(&b.top_left, &b.top_right, &title, inner, false));
        attroff(self.roles.border);

        for (row, (key, desc)) in KEYS.iter().skip(scroll).take(visible).enumerate() {
            let y = y0 + 1 + row as i32;

            attron(self.roles.border);
            mvaddstr(y, x0, &b.vert);
            attroff(self.roles.border);
            let key_cell = truncate_str(&format!(" {key:<key_w$}  "), inner);
            let desc_room = inner.saturating_sub(key_cell.width() + 1);
            attron(self.roles.times | A_BOLD());
            addstr(&key_cell);
            attroff(self.roles.times | A_BOLD());
            attron(self.roles.filenames);
            addstr(&format!("{} ", fit_str(desc, desc_room)));
            attroff(self.roles.filenames);
            attron(self.roles.border);
            addstr(&b.vert);
            attroff(self.roles.border);
        }

        attron(self.roles.border);
        mvaddstr(y0 + 1 + visible as i32, x0,
                 &self.box_line(&b.bot_left, &b.bot_right, &footer, inner, true));
        attroff(self.roles.border);
    }
}


/// A piece of text drawn with the given attributes.
struct Span {
    /// Text to draw.
    text: String,
    /// ncurses attributes to draw it with; 0 for none.
    attr: attr_t,
}


impl Span {
    /// Make a span of `text` drawn with `attr`.
    ///
    /// Why: rows are built as lists of spans before being drawn.
    ///
    /// When: throughout the layout code of this module.
    ///
    /// How: stores both.
    ///
    /// # Arguments
    ///
    /// * `text` - Text to draw.
    /// * `attr` - ncurses attributes to draw it with.
    ///
    /// # Returns
    ///
    /// The span.
    fn new(text: impl Into<String>, attr: attr_t) -> Self {
        Span { text: text.into(), attr }
    }


    /// Make a span of `text` drawn without attributes.
    ///
    /// Why: blanks and padding need no role.
    ///
    /// When: throughout the layout code of this module.
    ///
    /// How: [`Span::new`] with attributes 0.
    ///
    /// # Arguments
    ///
    /// * `text` - Text to draw.
    ///
    /// # Returns
    ///
    /// The span.
    fn plain(text: impl Into<String>) -> Self {
        Span::new(text, 0)
    }
}


/// Draw `spans` from the current position.
///
/// Why: each span carries its own attributes, set only while it is drawn.
///
/// When: by the drawing methods of [`Tui`].
///
/// How: switches each span's attributes on, draws its text, switches them
/// off.
///
/// # Arguments
///
/// * `spans` - Spans to draw, left to right.
fn put(spans: &[Span]) {
    for span in spans {
        attron(span.attr);
        addstr(&span.text);
        attroff(span.attr);
    }
}


/// Column widths of the playlist rows, shared by all rows of a frame.
struct ListColumns {
    /// Artist column, in terminal cells; 0 when left out
    artist: usize,
    /// Title column, in terminal cells
    title: usize,
    /// Year column, in terminal cells; 0 when the year column is hidden
    year: usize,
    /// Genre column, in terminal cells; 0 when the genre column is hidden
    genre: usize,
}


impl ListColumns {
    /// Size the columns for rows `inner` cells wide.
    ///
    /// Why: all rows of a frame must line up, whatever their content.
    ///
    /// When: by [`Tui::draw`], once per frame.
    ///
    /// How: year column, if shown: 4 cells, left out when it would take
    /// more than a quarter of the room. Genre column, if shown: up to a
    /// quarter of the rest, no wider than the longest genre. Artist column:
    /// up to a third of the rest, no wider than the longest artist. A column
    /// is left out when no track has a value for it; "  " separates the
    /// columns. The title takes what remains.
    ///
    /// # Arguments
    ///
    /// * `tracks` - Tracks of the list shown.
    /// * `inner` - Width of a row, in terminal cells.
    /// * `glyphs` - Symbols, for the width of the row markers.
    /// * `show_genre` - Whether the genre column is on.
    /// * `show_year` - Whether the year column is on.
    ///
    /// # Returns
    ///
    /// The column widths.
    fn new(tracks: &[Track], inner: usize, glyphs: &Glyphs, show_genre: bool,
           show_year: bool) -> Self {
        // playing + selected markers, "  ", "MM:SS", " "
        let meta = glyphs.playing.width() + glyphs.selected.width() + 2 + 5 + 1;
        let mut names = inner.saturating_sub(meta);
        let longest = |field: fn(&Track) -> &str| {
            tracks.iter().map(|t| field(t).width()).max().unwrap_or(0)
        };
        let year = if show_year && tracks.iter().any(|t| t.year.is_some())
            && YEAR_WIDTH + 2 <= names / 4 {
            YEAR_WIDTH
        } else {
            0
        };

        if year > 0 {
            names -= year + 2;
        }
        let genre = if show_genre {
            longest(|t| &t.genre).min(names.saturating_sub(2) / 4)
        } else {
            0
        };

        if genre > 0 {
            names -= genre + 2;
        }
        let artist = longest(|t| &t.artist).min(names.saturating_sub(2) / 3);
        let title = if artist > 0 { names - artist - 2 } else { names };
        ListColumns { artist, title, year, genre }
    }
}


/// Cells of the year column
const YEAR_WIDTH: usize = 4;


/// Lay out one playlist row: markers, artist, title, year and genre
/// columns, duration.
///
/// Why: each track shows on one row, its columns lined up with the others.
///
/// When: by [`Tui::draw`], for each visible track.
///
/// How: picks the row's role (cursor, playing, selected, plain), draws the
/// markers, then each column cut or padded to its width with [`fit_str`].
///
/// # Arguments
///
/// * `view` - What the frame shows.
/// * `idx` - Index into [`View::tracks`] of the track.
/// * `columns` - Column widths of the frame.
/// * `glyphs` - Symbols, for the markers.
/// * `roles` - Attributes of the color roles.
///
/// # Returns
///
/// Two spans: markers and names, then the duration.
///
/// # Panics
///
/// If `idx` is out of [`View::tracks`].
fn track_row(view: &View, idx: usize, columns: &ListColumns, glyphs: &Glyphs,
             roles: &Roles) -> Vec<Span> {
    let is_cursor = idx == view.cursor;
    let is_selected = view.selected.contains(&idx);
    let is_playing = view.current_index == Some(idx);

    let name_attr = if is_cursor && is_playing {
        roles.under_cursor(roles.now_playing)
    } else if is_cursor {
        roles.cursor
    } else if is_playing {
        roles.now_playing
    } else if is_selected {
        roles.selected
    } else {
        roles.filenames
    };
    let time_attr = if is_cursor { roles.under_cursor(roles.times) } else { roles.times };

    let marker = |glyph: &str, on: bool| {
        if on { glyph.to_string() } else { " ".repeat(glyph.width()) }
    };
    let playing_marker = marker(&glyphs.playing, is_playing);
    let selected_marker = marker(&glyphs.selected, is_selected);
    let track = &view.tracks[idx];
    let mut names = if columns.artist > 0 {
        format!("{}  {}", fit_str(&track.artist, columns.artist),
                fit_str(&track.title, columns.title))
    } else {
        fit_str(&track.title, columns.title)
    };

    if columns.year > 0 {
        let year = track.year.map(|y| y.to_string()).unwrap_or_default();

        names.push_str("  ");
        names.push_str(&fit_str(&year, columns.year));
    }
    if columns.genre > 0 {
        names.push_str("  ");
        names.push_str(&fit_str(&track.genre, columns.genre));
    }
    vec![
        Span::new(format!("{}{}{}  ", playing_marker, selected_marker, names), name_attr),
        Span::new(format!("{} ", track.duration_str()), time_attr),
    ]
}


/// Least gap between the two pieces of a header left panel row, in
/// terminal cells
const HEADER_GAP: usize = 2;


/// Lay out " left   right ": `left` and `right` spread over `width` cells,
/// with a blank cell on each side.
///
/// Why: the header left panel shows two pieces per row, one at each end.
///
/// When: by [`Tui::draw`], for the header left panel rows.
///
/// How: pads the middle with blanks. When both do not fit, only `left` is
/// kept, cut to `width`.
///
/// # Arguments
///
/// * `left` - Piece on the left.
/// * `right` - Piece on the right.
/// * `width` - Width of the row, in terminal cells.
///
/// # Returns
///
/// The spans of the row, `width` cells in all.
fn spread(left: Span, right: Span, width: usize) -> Vec<Span> {
    let used = left.text.width() + right.text.width() + 2;

    if used > width {
        let text = fit_str(&format!(" {}", left.text), width);

        return vec![Span::new(text, left.attr)];
    }
    vec![
        Span::plain(" "),
        left,
        Span::plain(" ".repeat(width - used)),
        right,
        Span::plain(" "),
    ]
}


/// Cut `s` to `max_width` cells, ending with "…" when shortened.
///
/// Why: a cut message must show it is cut.
///
/// When: by [`Tui::draw_bottom_border`], for the message.
///
/// How: keeps `s` when it fits, else its start one cell shorter and "…".
///
/// # Arguments
///
/// * `s` - Text to cut.
/// * `max_width` - Width at most, in terminal cells.
///
/// # Returns
///
/// The text, `max_width` cells wide at most.
fn ellipsize(s: &str, max_width: usize) -> String {
    if s.width() <= max_width {
        s.to_string()
    } else if max_width == 0 {
        String::new()
    } else {
        format!("{}…", truncate_str(s, max_width - 1))
    }
}


/// Format a time as "MM:SS".
///
/// Why: times and durations show the same way across the header.
///
/// When: by [`Tui::time_text`], [`Tui::title_cell`],
/// [`Tui::left_panel_width`] and [`fmt_total`].
///
/// How: minutes and seconds on two digits at least; past 99 minutes the
/// minutes take more digits. A negative or NaN time is unknown.
///
/// # Arguments
///
/// * `secs` - Time, in seconds.
///
/// # Returns
///
/// "MM:SS", or "--:--" for an unknown time.
fn fmt_time(secs: f64) -> String {
    if secs < 0.0 || secs.is_nan() {
        return "--:--".to_string();
    }
    let s = secs as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}


/// Add up the durations of the visible tracks.
///
/// Why: the bottom border tells how long the list shown lasts.
///
/// When: by [`Tui::list_info_text`].
///
/// How: a track of unknown duration counts for nothing: 0, or the negative
/// one an m3u file may give.
///
/// # Arguments
///
/// * `tracks` - Tracks of the list shown.
/// * `filtered` - Indices into `tracks` of the visible ones.
///
/// # Returns
///
/// The total, in seconds; 0 when no duration is known.
fn total_duration(tracks: &[Track], filtered: &[usize]) -> f64 {
    filtered.iter()
        .filter_map(|&i| tracks.get(i))
        .map(|t| t.duration_secs.max(0.0))
        .sum()
}


/// Format the duration of a list as "H:MM:SS", or "MM:SS" under an hour.
///
/// Why: a list lasts hours, hard to read in minutes.
///
/// When: by [`Tui::list_info_text`].
///
/// How: hours take as many digits as needed, without days; under an hour,
/// hands over to [`fmt_time`].
///
/// # Arguments
///
/// * `secs` - Duration, in seconds, 0 or more.
///
/// # Returns
///
/// The duration, the fraction of a second dropped.
fn fmt_total(secs: f64) -> String {
    let s = secs as u64;

    if s < 3600 {
        return fmt_time(secs);
    }
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}


/// The only bar cell that gets a playhead
const PLAYHEAD_CELL: &str = "🬋";
/// Playhead on the left half of a cell
const PLAYHEAD_LEFT: &str = "▌";
/// Playhead on the right half of a cell, its left half played
const PLAYHEAD_RIGHT: &str = "🬫";


/// Count the half cells, out of `2 * width`, covered by `pos` out of
/// `total`.
///
/// Why: with a playhead, the progress bar moves by half cells.
///
/// When: by [`Tui::progress_bar`].
///
/// How: rounds the played ratio, clamped to 0–1, to the nearest half cell.
///
/// # Arguments
///
/// * `pos` - Playback position, in seconds.
/// * `total` - Duration, in seconds.
/// * `width` - Width of the bar, in terminal cells.
///
/// # Returns
///
/// Played half cells, from 0 to `2 * width`. None if the duration is
/// unknown or there is no room.
fn progress_halves(pos: f64, total: f64, width: usize) -> Option<usize> {
    if total.is_nan() || total <= 0.0 || !pos.is_finite() || width == 0 {
        return None;
    }
    let halves = 2 * width;
    let ratio = (pos / total).clamp(0.0, 1.0);
    Some(((ratio * halves as f64).round() as usize).min(halves))
}


/// Place the scrollbar thumb, for a list of `total` items shown `height` at
/// a time from `offset`.
///
/// Why: the right border shows which part of a long list is visible.
///
/// When: by [`Tui::draw`], for the playlist area.
///
/// How: the thumb is as tall, in proportion, as the visible part (1 row at
/// least), and placed as the offset is in its range.
///
/// # Arguments
///
/// * `total` - Number of items in the list.
/// * `height` - Rows shown at a time.
/// * `offset` - Index of the first item shown.
///
/// # Returns
///
/// Rows of the right border covered by the thumb, counted from the top of
/// the list area (0 to `height`). None when the whole list fits.
fn scrollbar_thumb(total: usize, height: usize, offset: usize) -> Option<std::ops::Range<usize>> {
    if height == 0 || total <= height {
        return None;
    }
    let size = (height * height / total).max(1);
    let start = offset.min(total - height) * (height - size) / (total - height);
    Some(start..start + size)
}


/// Take the longest prefix of `s` that fits in `max_width` terminal cells.
///
/// Why: characters can be wider than one cell; byte or char counts do not
/// tell what fits.
///
/// When: by [`fit_str`], [`ellipsize`], [`Tui::title_cell`] and
/// [`Tui::draw_help`].
///
/// How: adds up the widths of the characters until `max_width` is passed.
///
/// # Arguments
///
/// * `s` - Text to cut.
/// * `max_width` - Width at most, in terminal cells.
///
/// # Returns
///
/// The prefix, `max_width` cells wide at most.
fn truncate_str(s: &str, max_width: usize) -> String {
    let mut width = 0;

    s.chars()
        .take_while(|c| {
            width += c.width().unwrap_or(0);
            width <= max_width
        })
        .collect()
}


/// Take the longest suffix of `s` that fits in `max_width` terminal cells.
///
/// Why: while typing, the end of the text is what matters.
///
/// When: by [`input_line`].
///
/// How: adds up the widths of the characters from the end until
/// `max_width` is passed.
///
/// # Arguments
///
/// * `s` - Text to cut.
/// * `max_width` - Width at most, in terminal cells.
///
/// # Returns
///
/// The suffix, `max_width` cells wide at most.
fn tail_str(s: &str, max_width: usize) -> String {
    let mut width = 0;
    let mut tail: Vec<char> = s.chars()
        .rev()
        .take_while(|c| {
            width += c.width().unwrap_or(0);
            width <= max_width
        })
        .collect();

    tail.reverse();
    tail.into_iter().collect()
}


/// Lay out the prompt and typed text for a `width`-cell line, keeping a
/// free cell for the cursor.
///
/// Why: what is being typed must stay visible, however long it gets.
///
/// When: by [`Tui::draw_bottom_border`], while typing.
///
/// How: text too long to fit loses its start: "prompt…end of text", or
/// only the end of the whole line when the prompt takes more than half of
/// it.
///
/// # Arguments
///
/// * `prompt` - Prompt before the typed text.
/// * `buffer` - Text typed so far.
/// * `width` - Width of the line, in terminal cells.
///
/// # Returns
///
/// The line, `width - 1` cells wide at most.
fn input_line(prompt: &str, buffer: &str, width: usize) -> String {
    let room = width.saturating_sub(1);
    let line = format!("{prompt}{buffer}");

    if line.width() <= room {
        line
    } else if prompt.width() < room / 2 {
        format!("{prompt}…{}", tail_str(buffer, room - prompt.width() - 1))
    } else {
        tail_str(&line, room)
    }
}


/// Fit `s` to exactly `width` terminal cells, truncated or padded with
/// spaces.
///
/// Why: columns and boxes need cells of an exact width.
///
/// When: by [`track_row`], [`spread`], [`Tui::draw_picker`],
/// [`Tui::draw_bottom_border`] and [`Tui::draw_help`].
///
/// How: [`truncate_str`], then spaces up to `width`. A wide character that
/// would straddle the edge is replaced by padding.
///
/// # Arguments
///
/// * `s` - Text to fit.
/// * `width` - Width wanted, in terminal cells.
///
/// # Returns
///
/// The text, exactly `width` cells wide.
fn fit_str(s: &str, width: usize) -> String {
    let mut fitted = truncate_str(s, width);
    let used = fitted.width();

    fitted.push_str(&" ".repeat(width - used));
    fitted
}


#[cfg(test)]
mod tests {
    use super::*;


    fn track(duration_secs: f64) -> Track {
        Track {
            path: "/m/a.mp3".into(),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            genre: String::new(),
            year: None,
            track_number: None,
            duration_secs,
        }
    }


    #[test]
    fn total_duration_counts_the_visible_tracks() {
        let tracks = [track(60.5), track(-1.0), track(0.0), track(30.5)];

        assert_eq!(total_duration(&tracks, &[0, 1, 2, 3]), 91.0, "unknown ones left out");
        assert_eq!(total_duration(&tracks, &[1, 3]), 30.5, "hidden ones left out");
        assert_eq!(total_duration(&tracks, &[]), 0.0);
    }


    #[test]
    fn totals_show_hours_when_needed() {
        assert_eq!(fmt_total(754.9), "12:34");
        assert_eq!(fmt_total(3599.9), "59:59");
        assert_eq!(fmt_total(3600.0), "1:00:00");
        assert_eq!(fmt_total(100.0 * 3600.0 + 62.0), "100:01:02");
    }
}

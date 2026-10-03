use ncurses::*;
use crate::config::{Config, ColorsConfig, Style, color_to_ncurses};
use crate::keys::KEYS;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use crate::playlist::Track;
use crate::state::RepeatMode;
use std::collections::HashSet;

// Color pair IDs, one per color role
pub const CP_BORDER: i16 = 1;
pub const CP_STATUS: i16 = 2;
pub const CP_NOW_PLAYING: i16 = 3;
pub const CP_TIMES: i16 = 4;
pub const CP_FILENAMES: i16 = 5;
pub const CP_SELECTED: i16 = 6;
pub const CP_PROGRESS: i16 = 7;
pub const CP_PROGRESS_BG: i16 = 8;
pub const CP_ERROR: i16 = 9;
pub const CP_CURSOR: i16 = 10;
pub const CP_STATUS_LINE: i16 = 11;

/// Each color role with its pair ID, the progress bar colors falling back on
/// the `times` and `border` ones.
fn role_styles(c: &ColorsConfig) -> [(i16, Style); 11] {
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
    ]
}

/// Text attributes of a style, without its colors.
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
    pub border: attr_t,
    pub status: attr_t,
    pub now_playing: attr_t,
    pub times: attr_t,
    pub filenames: attr_t,
    pub selected: attr_t,
    pub progress: attr_t,
    pub progress_bg: attr_t,
    pub error: attr_t,
    pub cursor: attr_t,
    pub status_line: attr_t,
    /// Whether the cursor role has colors of its own
    cursor_colored: bool,
    /// Text attributes of the cursor role, added to the playing track or
    /// duration under the cursor when the cursor has no colors of its own
    cursor_attrs: attr_t,
}

impl Roles {
    fn new(c: &ColorsConfig) -> Self {
        let [border, status, now_playing, times, filenames, selected, progress,
             progress_bg, error, cursor, status_line] =
            role_styles(c).map(|(pair, style)| COLOR_PAIR(pair) | style_attrs(&style));
        Roles {
            border, status, now_playing, times, filenames, selected, progress,
            progress_bg, error, cursor, status_line,
            cursor_colored: c.cursor.fg.is_some() || c.cursor.bg.is_some(),
            cursor_attrs: style_attrs(&c.cursor),
        }
    }

    /// `base` under the cursor
    fn under_cursor(&self, base: attr_t) -> attr_t {
        if self.cursor_colored { self.cursor } else { base | self.cursor_attrs }
    }
}

pub struct BorderChars {
    pub top_left:    String,
    pub top_right:   String,
    pub bot_left:    String,
    pub bot_right:   String,
    pub mid_left:    String,
    pub mid_right:   String,
    pub horiz:       String,
    pub vert:        String,
    pub title_left:  String,
    pub title_right: String,
}

impl BorderChars {
    /// From a `border_style` name: "single", "rounded", "ascii", else "double"
    pub fn from_style(style: &str) -> Self {
        // corners top / bottom, middle T junctions, lines, title frame
        let [tl, tr, bl, br, ml, mr, h, v, ttl, ttr] = match style.to_lowercase().as_str() {
            "single" => ["┌", "┐", "└", "┘", "├", "┤", "─", "│", "┤", "├"],
            "rounded" => ["╭", "╮", "╰", "╯", "├", "┤", "─", "│", "┤", "├"],
            "ascii" => ["+", "+", "+", "+", "+", "+", "-", "|", "[", "]"],
            _ => ["╔", "╗", "╚", "╝", "╠", "╣", "═", "║", "╡", "╞"],
        };
        BorderChars {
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
    pub border: BorderChars,
    /// Playback state
    pub play: String,
    pub pause: String,
    pub stop: String,
    /// Repeat mode, after the state; nothing when off
    pub repeat_track: String,
    pub repeat_list: String,
    /// Before the volume
    pub volume: String,
    /// Before the playlist information in the separator
    pub list: String,
    /// Between pieces of information sharing a border title
    pub separator: String,
    /// Playlist row markers: playing track, selected track
    pub playing: String,
    pub selected: String,
    /// Right border next to the visible part of a long list
    pub scroll_thumb: String,
    /// Up and down arrow keys, in the help footer
    pub arrows: String,
    /// Progress bar cell
    pub progress: String,
}

impl Glyphs {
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
            list: g.list.clone(),
            separator: g.separator.clone(),
            playing: g.playing.clone(),
            selected: g.selected.clone(),
            scroll_thumb: g.scroll_thumb.clone(),
            arrows: g.arrows.clone(),
            progress: config.progress_char.clone(),
        }
    }
}

pub fn init_ncurses(config: &Config) {
    // Enable UTF-8 locale support before initscr
    setlocale(LcCategory::all, "");
    initscr();
    cbreak();
    noecho();
    keypad(stdscr(), true);
    start_color();
    use_default_colors();
    curs_set(CURSOR_VISIBILITY::CURSOR_INVISIBLE);
    // timeout(500) = 500ms get_wch wait; more portable than halfdelay on Termux
    timeout(500);

    init_color_pairs(config);
}

pub fn reinit_ncurses(config: &Config) {
    endwin();
    // Re-enable UTF-8 and reinit
    setlocale(LcCategory::all, "");
    initscr();
    cbreak();
    noecho();
    keypad(stdscr(), true);
    start_color();
    use_default_colors();
    curs_set(CURSOR_VISIBILITY::CURSOR_INVISIBLE);
    timeout(500);
    init_color_pairs(config);
}

fn init_color_pairs(config: &Config) {
    // Unset colors are the terminal's own (-1)
    for (pair, style) in role_styles(&config.colors) {
        init_pair(pair, color_to_ncurses(style.fg.as_deref()), color_to_ncurses(style.bg.as_deref()));
    }
}

pub fn cleanup_ncurses() {
    endwin();
}

/// Everything a frame shows, taken from the app state for one `Tui::draw`.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub tracks: &'a [Track],
    pub current_index: Option<usize>,
    pub cursor: usize,
    pub scroll_offset: usize,
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub show_remaining: bool,
    pub volume: Option<f64>,
    pub repeat: RepeatMode,
    pub selected: &'a HashSet<usize>,
    /// Status line text when not typing: message, search reminder or hint
    pub command_line: &'a str,
    pub command_is_error: bool,
    /// Indices of the visible tracks, in playlist order
    pub filtered: &'a [usize],
    pub genre_filter: &'a str,
    pub sort_label: Option<&'a str>,
    pub command_mode: bool,
    pub command_prompt: &'a str,
    pub command_buffer: &'a str,
}

pub struct Tui {
    pub rows: i32,
    pub cols: i32,
    pub glyphs: Glyphs,
    pub roles: Roles,
    /// Whether a playhead marks the position on the progress bar
    pub playhead: bool,
}

impl Tui {
    pub fn new(config: &Config) -> Self {
        let mut rows = 0;
        let mut cols = 0;
        getmaxyx(stdscr(), &mut rows, &mut cols);
        let glyphs = Glyphs::from_config(config);
        // The playhead glyphs (▌, 🬫) only match the 🬋 cell: any other cell
        // goes without playhead
        let playhead = config.progress_playhead && glyphs.progress == PLAYHEAD_CELL;
        let roles = Roles::new(&config.colors);
        Tui { rows, cols, glyphs, roles, playhead }
    }

    pub fn resize(&mut self) {
        let mut rows = 0;
        let mut cols = 0;
        getmaxyx(stdscr(), &mut rows, &mut cols);
        self.rows = rows;
        self.cols = cols;
    }

    /// Draw a horizontal border line using addstr (works correctly with UTF-8).
    /// `title_color` / `right_title_color`: if Some, the text inside the
    /// matching ╡…╞ is drawn in that color pair.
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
    /// `color` if given. Nothing is drawn for a missing or empty text.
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

    pub fn draw(&self, view: &View) {
        erase();
        let inner = (self.cols - 2).max(0) as usize;
        let b = &self.glyphs.border;

        // Top border (row 0): status on the left, volume and time on the right
        let mut right = self.time_text(view);
        if let Some(volume) = self.volume_text(view) {
            right = format!("{volume}{}{right}", self.glyphs.separator);
        }
        attron(self.roles.border);
        self.draw_hline(0, &b.top_left, &b.horiz, &b.top_right,
            Some(&self.status_text(view)), Some(self.roles.status), Some(&right), Some(self.roles.times));
        attroff(self.roles.border);

        // Position of the playing track in the playlist (row 1)
        let position = format!(" {}", fit_str(&self.position_text(view), inner.saturating_sub(1)));
        self.boxed_row(1, &[Span::new(position, self.roles.times)], &b.vert);

        // Now playing line (row 2)
        let title = format!(" {}", fit_str(&self.title_text(view), inner.saturating_sub(1)));
        self.boxed_row(2, &[Span::new(title, self.roles.now_playing)], &b.vert);

        // Progress bar line (row 3), one blank cell on each side
        let mut bar = vec![Span::plain(if inner > 0 { " " } else { "" })];
        bar.extend(self.progress_bar(view, inner.saturating_sub(2)));
        bar.push(Span::plain(if inner > 1 { " " } else { "" }));
        self.boxed_row(3, &bar, &b.vert);

        // Playlist separator (row 4)
        attron(self.roles.border);
        self.draw_hline(4, &b.mid_left, &b.horiz, &b.mid_right,
            Some(&self.list_info_text(view)), None, None, None);
        attroff(self.roles.border);

        // === Playlist area ===
        // rows: 0=top border, 1=position, 2=now playing, 3=progress, 4=separator,
        //       5..rows-3=tracks, rows-2=bottom border, rows-1=command line
        let playlist_top = 5;
        let playlist_bottom = self.rows - 2; // exclusive
        let playlist_height = (playlist_bottom - playlist_top).max(0) as usize;
        let thumb = scrollbar_thumb(view.filtered.len(), playlist_height, view.scroll_offset);
        let columns = ListColumns::new(view.tracks, inner, &self.glyphs);
        for row in 0..playlist_height {
            let spans = match view.filtered.get(row + view.scroll_offset) {
                Some(&idx) => track_row(view, idx, &columns, &self.glyphs, &self.roles),
                None => vec![Span::new(" ".repeat(inner), self.roles.filenames)],
            };
            let on_thumb = thumb.as_ref().is_some_and(|t| t.contains(&row));
            self.boxed_row(playlist_top + row as i32, &spans,
                           if on_thumb { &self.glyphs.scroll_thumb } else { &b.vert });
        }

        // Bottom border
        attron(self.roles.border);
        self.draw_hline(self.rows - 2, &b.bot_left, &b.horiz, &b.bot_right, None, None, None, None);
        attroff(self.roles.border);

        // Command line, below the box
        let (line, cursor_x) = status_line(view, self.cols.max(0) as usize, &self.roles);
        mv(self.rows - 1, 0);
        put(&line);
        // The cursor, visible while typing, goes right after the text
        if let Some(x) = cursor_x {
            mv(self.rows - 1, x as i32);
        }
    }

    /// One row inside the box: left border, `spans`, then `right` (the right
    /// border, or the scrollbar thumb).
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

    /// Playback state, then the repeat mode: "▶ ⟳1"
    fn status_text(&self, view: &View) -> String {
        let g = &self.glyphs;
        let symbol = if view.current_index.is_some() {
            if view.paused { &g.pause } else { &g.play }
        } else {
            &g.stop
        };
        match view.repeat {
            RepeatMode::Off => symbol.to_string(),
            RepeatMode::Track => format!("{symbol} {}", g.repeat_track),
            RepeatMode::List => format!("{symbol} {}", g.repeat_list),
        }
    }

    /// Elapsed (or remaining) time and duration: "01:23 / 04:56"
    fn time_text(&self, view: &View) -> String {
        let shown = if !view.show_remaining {
            fmt_time(view.time_pos)
        } else if view.duration > 0.0 && view.time_pos.is_finite() {
            format!("-{}", fmt_time((view.duration - view.time_pos).max(0.0)))
        } else {
            fmt_time(-1.0)
        };
        format!("{} / {}", shown, fmt_time(view.duration))
    }

    /// "🔊 70%", once mpv has told the volume
    fn volume_text(&self, view: &View) -> Option<String> {
        view.volume.map(|v| format!("{} {:.0}%", self.glyphs.volume, v))
    }

    /// Position of the playing track in the playlist: "7/89"
    fn position_text(&self, view: &View) -> String {
        view.current_index
            .filter(|&idx| idx < view.tracks.len())
            .map(|idx| format!("{}/{}", idx + 1, view.tracks.len()))
            .unwrap_or_default()
    }

    /// "Artist - Title" of the playing track
    fn title_text(&self, view: &View) -> String {
        view.current_index
            .and_then(|idx| view.tracks.get(idx))
            .map(|t| t.display_name())
            .unwrap_or_default()
    }

    /// Cursor position in the visible list, then the sort order and the
    /// genre filter if any: "≣ 12/240 · artist · genre: rock"
    fn list_info_text(&self, view: &View) -> String {
        let mut parts = Vec::new();
        if let Some(pos) = view.filtered.iter().position(|&i| i == view.cursor) {
            parts.push(format!("{}/{}", pos + 1, view.filtered.len()));
        }
        if let Some(sort) = view.sort_label {
            parts.push(sort.to_string());
        }
        if !view.genre_filter.is_empty() {
            parts.push(format!("genre: {}", view.genre_filter));
        }
        format!("{} {}", self.glyphs.list, parts.join(&self.glyphs.separator))
            .trim_end()
            .to_string()
    }

    /// The progress bar, `width` cells: played part (and playhead with a 🬋
    /// bar) in the progress role, remaining part in the progress_bg one
    fn progress_bar(&self, view: &View, width: usize) -> Vec<Span> {
        let halves = view.current_index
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

    /// One horizontal box border, `inner` cells wide between the corners, with
    /// `title` framed one cell from the left edge (or the right edge if
    /// `on_right`). The title is dropped when it does not fit.
    fn box_line(&self, left: &str, right: &str, title: &str, inner: usize, on_right: bool) -> String {
        let b = &self.glyphs.border;
        let framed = format!("{} {} {}", b.title_left, title, b.title_right);
        let len = framed.width();
        if len + 2 > inner {
            return format!("{left}{}{right}", b.horiz.repeat(inner));
        }
        let (before, after) = if on_right { (inner - len - 1, 1) } else { (1, inner - len - 1) };
        format!("{left}{}{framed}{}{right}", b.horiz.repeat(before), b.horiz.repeat(after))
    }

    /// Number of key lines the help overlay can show at once.
    pub fn help_visible_lines(&self) -> usize {
        // Keep the command line free; 2 rows for the box borders.
        (self.rows - 3).max(0) as usize
    }

    /// Largest useful scroll offset for the help overlay.
    pub fn help_max_scroll(&self) -> usize {
        KEYS.len().saturating_sub(self.help_visible_lines())
    }

    /// Draw the key help as a centered box over the current screen,
    /// starting at the `scroll`-th key.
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
        let y0 = ((self.rows - 1) - visible as i32 - 2).max(0) / 2;

        let g = &self.glyphs;
        let footer = if visible < KEYS.len() {
            format!("{} scroll{}h/? close", g.arrows, g.separator)
        } else {
            "h/? close".to_string()
        };
        attron(self.roles.border);
        mvaddstr(y0, x0, &self.box_line(&b.top_left, &b.top_right, "Keys", inner, false));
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
    text: String,
    attr: attr_t,
}

impl Span {
    fn new(text: impl Into<String>, attr: attr_t) -> Self {
        Span { text: text.into(), attr }
    }

    fn plain(text: impl Into<String>) -> Self {
        Span::new(text, 0)
    }
}

/// Draw `spans` from the current position.
fn put(spans: &[Span]) {
    for span in spans {
        attron(span.attr);
        addstr(&span.text);
        attroff(span.attr);
    }
}

/// Column widths of the playlist rows, shared by all rows of a frame.
struct ListColumns {
    artist: usize,
    title: usize,
}

impl ListColumns {
    /// For rows `inner` cells wide. Artist column: up to a third of the
    /// room, no wider than the longest artist; none at all when no track has
    /// one. "  " separates it from the title.
    fn new(tracks: &[Track], inner: usize, glyphs: &Glyphs) -> Self {
        // playing + selected markers, "  ", "MM:SS", " "
        let meta = glyphs.playing.width() + glyphs.selected.width() + 2 + 5 + 1;
        let names = inner.saturating_sub(meta);
        let longest_artist = tracks.iter().map(|t| t.artist.width()).max().unwrap_or(0);
        let artist = longest_artist.min(names.saturating_sub(2) / 3);
        let title = if artist > 0 { names - artist - 2 } else { names };
        ListColumns { artist, title }
    }
}

/// One playlist row: markers, artist and title columns, duration.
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
    let names = if columns.artist > 0 {
        format!("{}  {}", fit_str(&track.artist, columns.artist),
                fit_str(&track.title, columns.title))
    } else {
        fit_str(&track.title, columns.title)
    };
    vec![
        Span::new(format!("{}{}{}  ", playing_marker, selected_marker, names), name_attr),
        Span::new(format!("{} ", track.duration_str()), time_attr),
    ]
}

/// The status line, `width` cells: what is being typed, or else the message,
/// search reminder or hint, in the status_line role (error role for an error).
/// Also returns where the cursor goes while typing.
fn status_line(view: &View, width: usize, roles: &Roles) -> (Vec<Span>, Option<usize>) {
    let attr = if view.command_is_error && !view.command_mode {
        roles.error
    } else {
        roles.status_line
    };
    let text = if view.command_mode {
        input_line(view.command_prompt, view.command_buffer, width)
    } else if !view.command_line.is_empty() {
        view.command_line.to_string()
    } else {
        "> ".to_string()
    };
    let cursor_x = view.command_mode.then(|| text.width());
    (vec![Span::new(fit_str(&text, width), attr)], cursor_x)
}

fn fmt_time(secs: f64) -> String {
    if secs < 0.0 || secs.is_nan() {
        return "--:--".to_string();
    }
    let s = secs as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// The only bar cell that gets a playhead
const PLAYHEAD_CELL: &str = "🬋";
/// Playhead on the left half of a cell
const PLAYHEAD_LEFT: &str = "▌";
/// Playhead on the right half of a cell, its left half played
const PLAYHEAD_RIGHT: &str = "🬫";

/// Number of half cells, out of `2 * width`, covered by `pos` out of
/// `total`. None if the duration is unknown or there is no room.
fn progress_halves(pos: f64, total: f64, width: usize) -> Option<usize> {
    if total.is_nan() || total <= 0.0 || !pos.is_finite() || width == 0 {
        return None;
    }
    let halves = 2 * width;
    let ratio = (pos / total).clamp(0.0, 1.0);
    Some(((ratio * halves as f64).round() as usize).min(halves))
}


/// Rows of the right border covered by the scrollbar thumb, for a list of
/// `total` items shown `height` at a time from `offset`. None when the whole
/// list fits.
fn scrollbar_thumb(total: usize, height: usize, offset: usize) -> Option<std::ops::Range<usize>> {
    if height == 0 || total <= height {
        return None;
    }
    let size = (height * height / total).max(1);
    let start = offset.min(total - height) * (height - size) / (total - height);
    Some(start..start + size)
}

/// Longest prefix of `s` that fits in `max_width` terminal cells.
fn truncate_str(s: &str, max_width: usize) -> String {
    let mut width = 0;
    s.chars()
        .take_while(|c| {
            width += c.width().unwrap_or(0);
            width <= max_width
        })
        .collect()
}

/// Longest suffix of `s` that fits in `max_width` terminal cells.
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

/// Prompt and typed text for a `width`-cell line, keeping a free cell for
/// the cursor. Text too long to fit loses its start, so that what is being
/// typed stays visible: "prompt…end of text", or only the end of the whole
/// line when the prompt takes more than half of it.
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

/// `s` truncated or padded with spaces to exactly `width` terminal cells.
/// A wide character that would straddle the edge is replaced by padding.
fn fit_str(s: &str, width: usize) -> String {
    let mut fitted = truncate_str(s, width);
    let used = fitted.width();
    fitted.push_str(&" ".repeat(width - used));
    fitted
}

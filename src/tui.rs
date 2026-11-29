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
pub const CP_SPECTRUM_LOW: i16 = 12;
pub const CP_SPECTRUM_MID: i16 = 13;
pub const CP_SPECTRUM_HIGH: i16 = 14;
pub const CP_SPECTRUM_PEAK: i16 = 15;


/// Each color role with its pair ID, the progress bar colors falling back on
/// the `times` and `border` ones.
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
    /// Spectrum analyzer: bottom, middle and top of the bars, peaks
    pub spectrum: [attr_t; 3],
    pub spectrum_peak: attr_t,
    /// Whether the cursor role has colors of its own
    cursor_colored: bool,
    /// Text attributes of the cursor role, added to the playing track or
    /// duration under the cursor when the cursor has no colors of its own
    cursor_attrs: attr_t,
}


impl Roles {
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


    /// `base` under the cursor
    fn under_cursor(&self, base: attr_t) -> attr_t {
        if self.cursor_colored { self.cursor } else { base | self.cursor_attrs }
    }
}


pub struct BorderChars {
    /// Joins of the header panels' vertical line with the top border and
    /// with the separator below them
    pub top_tee:     String,
    pub bot_tee:     String,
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
    /// Between pieces of information sharing a border title
    pub separator: String,
    /// Playlist row markers: playing track, selected track
    pub playing: String,
    pub selected: String,
    /// Right border next to the visible part of a long list
    pub scroll_thumb: String,
    /// Spectrum bar cells, lowest level first, and the peak mark
    pub spectrum: Vec<String>,
    pub spectrum_peak: String,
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
    // timeout(500) = 500ms get_wch wait; more portable than halfdelay on Termux
    timeout(500);
}


pub fn reinit_ncurses(config: &Config) {
    endwin();
    init_ncurses();
    init_color_pairs(config);
}


pub fn init_color_pairs(config: &Config) {
    // Unset colors are the terminal's own (-1)
    for (pair, style) in role_styles(&config.colors) {
        init_pair(pair, color_to_ncurses(style.fg.as_deref()), color_to_ncurses(style.bg.as_deref()));
    }
}


pub fn cleanup_ncurses() {
    endwin();
}


/// What plays, for the header: the track or station, its position in its
/// list and the length of that list.
#[derive(Clone, Copy)]
pub struct Playing<'a> {
    pub track: &'a Track,
    pub position: usize,
    pub total: usize,
}


/// Everything a frame shows, taken from the app state for one `Tui::draw`.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub tracks: &'a [Track],
    /// The playing track among `tracks`, if it is in the list shown
    pub current_index: Option<usize>,
    /// What plays, whatever the list shown
    pub playing: Option<Playing<'a>>,
    pub cursor: usize,
    pub scroll_offset: usize,
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub show_remaining: bool,
    /// Genre column in the playlist
    pub show_genre: bool,
    /// Year column in the playlist
    pub show_year: bool,
    pub volume: Option<f64>,
    pub repeat: RepeatMode,
    pub selected: &'a HashSet<usize>,
    /// Status line text when not typing: message or search reminder
    pub command_line: &'a str,
    pub command_is_error: bool,
    /// Indices of the visible tracks, in playlist order
    pub filtered: &'a [usize],
    pub genre_filter: &'a str,
    /// Label of the year filter, if any: "1975", "1970-1979", "1970s"
    pub year_filter: Option<&'a str>,
    pub sort_label: Option<&'a str>,
    pub command_mode: bool,
    pub command_prompt: &'a str,
    pub command_buffer: &'a str,
    /// A list to pick from while typing (label, count), and its highlighted
    /// entry
    pub picker: Option<&'a [(String, String)]>,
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


pub struct Tui {
    pub rows: i32,
    pub cols: i32,
    pub glyphs: Glyphs,
    pub roles: Roles,
    /// Whether a playhead marks the position on the progress bar
    pub playhead: bool,
    /// Spectrum analyzer rows wanted, and columns of a bar
    spectrum_height: usize,
    spectrum_bar_width: usize,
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
        Tui {
            rows, cols, glyphs, roles, playhead,
            spectrum_height: config.spectrum_height,
            spectrum_bar_width: config.spectrum_bar_width,
        }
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


    /// A list over the playlist, just above the bottom border: label on the
    /// left, count on the right, the highlighted entry in the cursor role.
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


    /// Width of the header left panel, from the widest each of its pieces
    /// can get, so that it does not move with the repeat mode, the elapsed /
    /// remaining switch or the position: it only changes with the playlist
    /// size or a track over 99 minutes.
    fn left_panel_width(&self, view: &View) -> usize {
        let g = &self.glyphs;
        let widest = |glyphs: &[&String]| glyphs.iter().map(|s| s.width()).max().unwrap_or(0);
        let state = widest(&[&g.play, &g.pause, &g.stop]);
        let repeat = widest(&[&g.repeat_track, &g.repeat_list]);
        // The remaining time is the elapsed one with a "-"; a stream, without
        // duration, can be listened to past 99 minutes
        let time = 1 + fmt_time(view.duration.max(view.time_pos)).width();
        let n = view.tracks.len();
        let position = if n == 0 { 0 } else { format!("{n}/{n}").width() };

        (state + time).max(repeat + position) + HEADER_GAP + 2
    }


    /// One header row: left panel, right panel, each framed by borders.
    fn header_row(&self, y: i32, left: &[Span], right: &[Span]) {
        let b = &self.glyphs.border;

        self.boxed_row(y, left, &b.vert);
        put(right);
        attron(self.roles.border);
        addstr(&b.vert);
        attroff(self.roles.border);
    }


    /// The bottom border carries the status line: what is being typed over
    /// the whole width, or else the message (or search reminder) on the left
    /// and the list's name, sort order and filters on the right.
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
        let info = self.list_info_text(view);
        // A framed title takes its text plus 4 cells ("┤ " and " ├"); keep
        // at least one cell of border between the two
        let framed = |t: &str| if t.is_empty() { 0 } else { t.width() + 4 };
        let room = inner.saturating_sub(framed(&info) + 4 + 1);
        let message = ellipsize(view.command_line, room);
        let attr = if view.command_is_error { self.roles.error } else { self.roles.status_line };
        attron(self.roles.border);
        self.draw_hline(y, &b.bot_left, &b.horiz, &b.bot_right,
            Some(&message), Some(attr), Some(&info), Some(self.roles.times));
        attroff(self.roles.border);
    }


    /// Right panel, first row: " Artist - Title (04:56) ", the duration left
    /// out when it does not fit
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


    /// Right panel, second row: " ▬▬▬▬▬▬▬▬▬ ♪  70% ", the volume left out
    /// when it does not fit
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

    /// Playback state: "▶"
    fn state_text(&self, view: &View) -> String {
        let g = &self.glyphs;
        let symbol = if view.playing.is_some() {
            if view.paused { &g.pause } else { &g.play }
        } else {
            &g.stop
        };

        symbol.to_string()
    }


    /// Repeat mode: "⟳1", "⟳" or nothing
    fn repeat_text(&self, view: &View) -> String {
        match view.repeat {
            RepeatMode::Off => String::new(),
            RepeatMode::Track => self.glyphs.repeat_track.clone(),
            RepeatMode::List => self.glyphs.repeat_list.clone(),
        }
    }


    /// Elapsed (or remaining) time: "01:23" or "-03:33"
    fn time_text(&self, view: &View) -> String {
        if !view.show_remaining || view.radio {
            fmt_time(view.time_pos)
        } else if view.duration > 0.0 && view.time_pos.is_finite() {
            format!("-{}", fmt_time((view.duration - view.time_pos).max(0.0)))
        } else {
            fmt_time(-1.0)
        }
    }


    /// "♪  70%", once mpv has told the volume. The number is right-aligned
    /// on 3 columns (mpv caps it at volume-max, 130 by default), so the
    /// progress bar keeps its width from 0% to 100%.
    fn volume_text(&self, view: &View) -> Option<String> {
        view.volume.map(|v| format!("{} {:>3.0}%", self.glyphs.volume, v))
    }


    /// Position of the playing track in its list: "7/89"
    fn position_text(&self, view: &View) -> String {
        view.playing
            .map(|p| format!("{}/{}", p.position + 1, p.total))
            .unwrap_or_default()
    }


    /// "Artist - Title" of the playing track; for a station, its name and
    /// what it says it plays: "FIP · Artist - Title"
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


    /// Name of the list shown, sort order, genre and year filters, if any:
    /// "artist · rock · 1970s"
    fn list_info_text(&self, view: &View) -> String {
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
        parts.join(&self.glyphs.separator)
    }


    /// The progress bar, `width` cells: played part (and playhead with a 🬋
    /// bar) in the progress role, remaining part in the progress_bg one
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


    /// One horizontal box border, `inner` cells wide between the corners, with
    /// `title` framed one cell from the left edge (or the right edge if
    /// `on_right`). The title is dropped when it does not fit.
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


    /// Number of key lines the help overlay can show at once.
    /// Rows of the spectrum analyzer when `shown`: none on a screen too
    /// small for the player and 4 list rows; at most those 4 rows, which it
    /// then covers.
    pub fn spectrum_rows(&self, shown: bool) -> usize {
        let list_area = (self.rows - 5).max(0) as usize;

        if !shown || list_area < 4 {
            0
        } else {
            self.spectrum_height.min(list_area)
        }
    }


    /// Rows left to the playlist, below the analyzer and its separator.
    pub fn playlist_rows(&self, spectrum_shown: bool) -> usize {
        let list_area = (self.rows - 5).max(0) as usize;
        let spectrum = self.spectrum_rows(spectrum_shown);
        let separator = usize::from(spectrum > 0 && list_area > spectrum);

        list_area - spectrum - separator
    }


    /// Bars of the spectrum analyzer across the screen: one per column, or
    /// two columns and a gap each, inside a blank cell on each side.
    pub fn spectrum_bar_count(&self) -> usize {
        let room = ((self.cols - 4).max(0)) as usize;

        match self.spectrum_bar_width {
            1 => room,
            _ => (room + 1) / 3,
        }
    }


    /// One row of the spectrum analyzer, `level` rows above its bottom (0),
    /// out of `rows`: each bar's cell for that row, colored by its height in
    /// the analyzer, or the bar's peak mark above it.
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


    pub fn help_visible_lines(&self) -> usize {
        // 2 rows for the box borders
        (self.rows - 2).max(0) as usize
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
    /// 0 when the year column is hidden
    year: usize,
    /// 0 when the genre column is hidden
    genre: usize,
}


impl ListColumns {
    /// For rows `inner` cells wide. Year column, if shown: 4 cells, left
    /// out when it would take more than a quarter of the room. Genre column,
    /// if shown: up to a quarter of the rest, no wider than the longest
    /// genre. Artist column: up to a third of the rest, no wider than the
    /// longest artist. A column is left out when no track has a value for
    /// it; "  " separates the columns.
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


/// One playlist row: markers, artist, title, year and genre columns,
/// duration.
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


/// Least gap between the two pieces of a header left panel row
const HEADER_GAP: usize = 2;


/// " left   right ": `left` and `right` spread over `width` cells, with a
/// blank cell on each side.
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


/// `s` cut to `max_width` cells, ending with "…" when shortened.
fn ellipsize(s: &str, max_width: usize) -> String {
    if s.width() <= max_width {
        s.to_string()
    } else if max_width == 0 {
        String::new()
    } else {
        format!("{}…", truncate_str(s, max_width - 1))
    }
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

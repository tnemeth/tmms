use ncurses::*;
use crate::config::{Config, color_to_ncurses, default_progress_char};
use crate::keys::KEYS;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use crate::playlist::Track;
use crate::state::RepeatMode;
use std::collections::HashSet;

// Color pair IDs
pub const CP_BORDER: i16 = 1;
pub const CP_STATUS: i16 = 2;
pub const CP_NOW_PLAYING: i16 = 3;
pub const CP_TIMES: i16 = 4;
pub const CP_FILENAMES: i16 = 5;
pub const CP_CURSOR: i16 = 6;
pub const CP_PROGRESS: i16 = 7;
pub const CP_PROGRESS_BG: i16 = 8;
pub const CP_ERROR: i16 = 9;

pub struct BorderChars {
    pub top_left:    &'static str,
    pub top_right:   &'static str,
    pub bot_left:    &'static str,
    pub bot_right:   &'static str,
    pub mid_left:    &'static str,
    pub mid_right:   &'static str,
    pub horiz:       &'static str,
    pub vert:        &'static str,
    pub title_left:  &'static str,
    pub title_right: &'static str,
}

pub const BORDER_DOUBLE: BorderChars = BorderChars {
    top_left: "╔", top_right: "╗",
    bot_left: "╚", bot_right: "╝",
    mid_left: "╠", mid_right: "╣",
    horiz: "═", vert: "║",
    title_left: "╡", title_right: "╞",
};

pub const BORDER_SINGLE: BorderChars = BorderChars {
    top_left: "┌", top_right: "┐",
    bot_left: "└", bot_right: "┘",
    mid_left: "├", mid_right: "┤",
    horiz: "─", vert: "│",
    title_left: "┤", title_right: "├",
};

pub const BORDER_ROUNDED: BorderChars = BorderChars {
    top_left: "╭", top_right: "╮",
    bot_left: "╰", bot_right: "╯",
    ..BORDER_SINGLE
};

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
    let c = &config.colors;
    let bg = -1i16; // transparent background
    init_pair(CP_BORDER,      color_to_ncurses(&c.border),      bg);
    init_pair(CP_STATUS,      color_to_ncurses(&c.status),       bg);
    init_pair(CP_NOW_PLAYING, color_to_ncurses(&c.now_playing),  bg);
    init_pair(CP_TIMES,       color_to_ncurses(&c.times),        bg);
    init_pair(CP_FILENAMES,   color_to_ncurses(&c.filenames),    bg);
    init_pair(CP_CURSOR,      color_to_ncurses(&c.selected),     bg);
    init_pair(CP_PROGRESS,    color_to_ncurses(c.progress.as_ref().unwrap_or(&c.times)),     bg);
    init_pair(CP_PROGRESS_BG, color_to_ncurses(c.progress_bg.as_ref().unwrap_or(&c.border)), bg);
    init_pair(CP_ERROR,       color_to_ncurses(&c.error),        bg);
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
    pub border: &'static BorderChars,
    /// Progress bar cell, and whether a playhead marks the position
    pub progress_char: String,
    pub playhead: bool,
}

impl Tui {
    pub fn new(config: &Config) -> Self {
        let mut rows = 0;
        let mut cols = 0;
        getmaxyx(stdscr(), &mut rows, &mut cols);
        let border = border_chars(config);
        // Anything but a single one-column character would break the layout
        let progress_char = if config.progress_char.chars().count() == 1
            && config.progress_char.width() == 1
        {
            config.progress_char.clone()
        } else {
            default_progress_char()
        };
        // The playhead glyphs (▌, 🬫) only match the 🬋 cell: any other cell
        // goes without playhead
        let playhead = config.progress_playhead && progress_char == PLAYHEAD_CELL;
        Tui { rows, cols, border, progress_char, playhead }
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
                  title: Option<&str>, title_color: Option<i16>,
                  right_title: Option<&str>, right_title_color: Option<i16>) {
        let cols = self.cols as usize;
        mv(y, 0);
        let framed_len = |t: Option<&str>| t.filter(|t| !t.is_empty())
            .map_or(0, |t| t.width() + 4);
        let inner = cols.saturating_sub(2);
        let fill_count = inner.saturating_sub(framed_len(title) + framed_len(right_title));

        addstr(left);
        self.draw_framed(title, title_color);
        addstr(&fill.repeat(fill_count));
        self.draw_framed(right_title, right_title_color);
        addstr(right);
    }

    /// Draw "╡ text ╞" in the current (border) color, the text itself in
    /// `color` if given. Nothing is drawn for a missing or empty text.
    fn draw_framed(&self, text: Option<&str>, color: Option<i16>) {
        let Some(text) = text.filter(|t| !t.is_empty()) else { return };
        let b = self.border;
        addstr(&format!("{} ", b.title_left));
        if let Some(cp) = color {
            attroff(COLOR_PAIR(CP_BORDER));
            attron(COLOR_PAIR(cp));
            addstr(text);
            attroff(COLOR_PAIR(cp));
            attron(COLOR_PAIR(CP_BORDER));
        } else {
            addstr(text);
        }
        addstr(&format!(" {}", b.title_right));
    }

    pub fn draw(&self, view: &View) {
        let View {
            tracks, current_index, cursor, scroll_offset, time_pos, duration,
            paused, show_remaining, volume, repeat, selected, command_line,
            command_is_error, filtered, genre_filter, sort_label, command_mode,
            command_prompt, command_buffer,
        } = *view;
        erase();

        let cols = self.cols;
        let rows = self.rows;

        // === Top box (now playing) ===
        let now_str = if let Some(idx) = current_index {
            if idx < tracks.len() {
                tracks[idx].display_name()
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        let status_symbol = if current_index.is_some() {
            if paused { "Ⅱ" } else { "▶" }
        } else {
            "■"
        };
        let status_text = match repeat {
            RepeatMode::Off => status_symbol.to_string(),
            RepeatMode::Track => format!("{status_symbol} ⟳1"),
            RepeatMode::List => format!("{status_symbol} ⟳"),
        };

        let shown_time = if !show_remaining {
            fmt_time(time_pos)
        } else if duration > 0.0 && time_pos.is_finite() {
            format!("-{}", fmt_time((duration - time_pos).max(0.0)))
        } else {
            fmt_time(-1.0)
        };
        let mut time_str = format!("{} / {}", shown_time, fmt_time(duration));
        if let Some(v) = volume {
            time_str = format!("🔊 {:.0}% · {}", v, time_str);
        }

        // Top border line (row 0)
        attron(COLOR_PAIR(CP_BORDER));
        self.draw_hline(0, self.border.top_left, self.border.horiz, self.border.top_right,
            Some(&status_text), Some(CP_STATUS), Some(&time_str), Some(CP_TIMES));
        attroff(COLOR_PAIR(CP_BORDER));

        // Position of the playing track in the playlist (row 1)
        mv(1, 0);
        attron(COLOR_PAIR(CP_BORDER));
        addstr(self.border.vert);
        attroff(COLOR_PAIR(CP_BORDER));
        let position = current_index
            .filter(|&idx| idx < tracks.len())
            .map(|idx| format!("{}/{}", idx + 1, tracks.len()))
            .unwrap_or_default();
        let width = (cols - 2).max(0) as usize;
        attron(COLOR_PAIR(CP_TIMES));
        addstr(&format!(" {}", fit_str(&position, width.saturating_sub(1))));
        attroff(COLOR_PAIR(CP_TIMES));
        attron(COLOR_PAIR(CP_BORDER));
        addstr(self.border.vert);
        attroff(COLOR_PAIR(CP_BORDER));

        // Now playing line (row 2)
        mv(2, 0);
        attron(COLOR_PAIR(CP_BORDER));
        addstr(self.border.vert);
        attroff(COLOR_PAIR(CP_BORDER));

        attron(COLOR_PAIR(CP_NOW_PLAYING));
        let display_width = (cols - 2).max(0) as usize;
        let padded = format!(" {}", fit_str(&now_str, display_width.saturating_sub(1)));
        addstr(&padded);
        attroff(COLOR_PAIR(CP_NOW_PLAYING));

        attron(COLOR_PAIR(CP_BORDER));
        addstr(self.border.vert);
        attroff(COLOR_PAIR(CP_BORDER));

        // Progress bar line (row 3): " ▬▬▬▬▬▬ " — played part (and playhead
        // with a 🬋 bar) in CP_PROGRESS, remaining part dimmed in
        // CP_PROGRESS_BG
        mv(3, 0);
        attron(COLOR_PAIR(CP_BORDER));
        addstr(self.border.vert);
        attroff(COLOR_PAIR(CP_BORDER));
        let inner = (cols - 2).max(0) as usize;
        let bar_width = inner.saturating_sub(2);
        let halves = current_index.and_then(|_| progress_halves(time_pos, duration, bar_width));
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
        addstr(if inner > 0 { " " } else { "" });
        attron(COLOR_PAIR(CP_PROGRESS) | A_BOLD());
        addstr(&self.progress_char.repeat(played));
        addstr(tip.unwrap_or(""));
        attroff(COLOR_PAIR(CP_PROGRESS) | A_BOLD());
        attron(COLOR_PAIR(CP_PROGRESS_BG) | A_DIM());
        addstr(&self.progress_char.repeat(bar_width - played - usize::from(tip.is_some())));
        attroff(COLOR_PAIR(CP_PROGRESS_BG) | A_DIM());
        addstr(if inner > 1 { " " } else { "" });
        attron(COLOR_PAIR(CP_BORDER));
        addstr(self.border.vert);
        attroff(COLOR_PAIR(CP_BORDER));

        // Playlist separator (row 4), showing the cursor position in the
        // visible list, then the sort order and the genre filter if any
        let mut parts = Vec::new();
        if let Some(pos) = filtered.iter().position(|&i| i == cursor) {
            parts.push(format!("{}/{}", pos + 1, filtered.len()));
        }
        if let Some(sort) = sort_label {
            parts.push(sort.to_string());
        }
        if !genre_filter.is_empty() {
            parts.push(format!("genre: {}", genre_filter));
        }
        let playlist_title = format!("≣ {}", parts.join(" · ")).trim_end().to_string();
        attron(COLOR_PAIR(CP_BORDER));
        self.draw_hline(4, self.border.mid_left, self.border.horiz, self.border.mid_right, Some(&playlist_title), None, None, None);
        attroff(COLOR_PAIR(CP_BORDER));

        // === Playlist area ===
        // rows: 0=top border, 1=position, 2=now playing, 3=progress, 4=separator,
        //       5..rows-3=tracks, rows-2=bottom border, rows-1=command line
        let playlist_top = 5;
        let playlist_bottom = rows - 2; // exclusive
        let playlist_height = (playlist_bottom - playlist_top).max(0) as usize;
        let thumb = scrollbar_thumb(filtered.len(), playlist_height, scroll_offset);

        // playing(2) + selected(1) + "  "(2) + "MM:SS"(5) + " "(1) = 11
        let meta_width = 11;
        let names_width = ((cols - 2).max(0) as usize).saturating_sub(meta_width);
        // Artist column: up to a third of the room, no wider than the longest
        // artist; none at all when no track has one. "  " separates it from
        // the title.
        let longest_artist = tracks.iter().map(|t| t.artist.width()).max().unwrap_or(0);
        let artist_width = longest_artist.min(names_width.saturating_sub(2) / 3);
        let title_width = if artist_width > 0 { names_width - artist_width - 2 } else { names_width };

        for row in 0..playlist_height {
            let list_idx = row + scroll_offset;
            let track_idx_opt = filtered.get(list_idx).copied();
            let y = playlist_top + row as i32;
            mv(y, 0);

            attron(COLOR_PAIR(CP_BORDER));
            addstr(self.border.vert);
            attroff(COLOR_PAIR(CP_BORDER));

            let inner = (cols - 2).max(0) as usize;

            if let Some(track_idx) = track_idx_opt {
                let is_cursor = track_idx == cursor;
                let is_selected = selected.contains(&track_idx);
                let is_playing = current_index == Some(track_idx);

                let name_attr = if is_cursor && is_playing {
                    COLOR_PAIR(CP_NOW_PLAYING) | A_REVERSE()
                } else if is_cursor {
                    A_REVERSE()
                } else if is_playing {
                    COLOR_PAIR(CP_NOW_PLAYING)
                } else if is_selected {
                    COLOR_PAIR(CP_CURSOR)   // "selected" color as plain text, no reverse
                } else {
                    COLOR_PAIR(CP_FILENAMES)
                };
                // Times: reverse only on cursor row, plain CP_TIMES otherwise
                let time_attr = if is_cursor {
                    COLOR_PAIR(CP_TIMES) | A_REVERSE()
                } else {
                    COLOR_PAIR(CP_TIMES)
                };

                let playing_marker = if is_playing { "> " } else { "  " };
                let selected_marker = if is_selected { "+" } else { " " };
                let track = &tracks[track_idx];
                let dur_str = track.duration_str();

                // Name part: artist and title columns
                let names = if artist_width > 0 {
                    format!("{}  {}", fit_str(&track.artist, artist_width),
                            fit_str(&track.title, title_width))
                } else {
                    fit_str(&track.title, title_width)
                };
                attron(name_attr);
                addstr(&format!("{}{}{}  ", playing_marker, selected_marker, names));
                attroff(name_attr);

                // Duration part in CP_TIMES
                attron(time_attr);
                addstr(&format!("{} ", dur_str));
                attroff(time_attr);
            } else {
                // Empty row
                attron(COLOR_PAIR(CP_FILENAMES));
                let blank = format!("{:<width$}", "", width = inner);
                addstr(&blank);
                attroff(COLOR_PAIR(CP_FILENAMES));
            }

            attron(COLOR_PAIR(CP_BORDER));
            let on_thumb = thumb.as_ref().is_some_and(|t| t.contains(&row));
            addstr(if on_thumb { SCROLL_THUMB } else { self.border.vert });
            attroff(COLOR_PAIR(CP_BORDER));
        }

        // Bottom border
        attron(COLOR_PAIR(CP_BORDER));
        self.draw_hline(rows - 2, self.border.bot_left, self.border.horiz, self.border.bot_right, None, None, None, None);
        attroff(COLOR_PAIR(CP_BORDER));

        // Command line — genuine video-inverse of terminal default colors,
        // or of the error color for an error message
        mv(rows - 1, 0);
        let cmd_attr = if command_is_error && !command_mode {
            COLOR_PAIR(CP_ERROR) | A_REVERSE()
        } else {
            A_REVERSE()
        };
        attron(cmd_attr);
        let cmd_str = if command_mode {
            input_line(command_prompt, command_buffer, cols.max(0) as usize)
        } else if !command_line.is_empty() {
            command_line.to_string()
        } else {
            "> ".to_string()
        };
        let cmd_padded = fit_str(&cmd_str, cols.max(0) as usize);
        addstr(&cmd_padded);
        attroff(cmd_attr);
        // The cursor, visible while typing, goes right after the text
        if command_mode {
            mv(rows - 1, cmd_str.width() as i32);
        }
    }

    /// One horizontal box border, `inner` cells wide between the corners, with
    /// `title` framed one cell from the left edge (or the right edge if
    /// `on_right`). The title is dropped when it does not fit.
    fn box_line(&self, left: &str, right: &str, title: &str, inner: usize, on_right: bool) -> String {
        let b = self.border;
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
        let b = self.border;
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

        let footer = if visible < KEYS.len() { "↑↓ scroll · h/? close" } else { "h/? close" };
        attron(COLOR_PAIR(CP_BORDER));
        mvaddstr(y0, x0, &self.box_line(b.top_left, b.top_right, "Keys", inner, false));
        attroff(COLOR_PAIR(CP_BORDER));

        for (row, (key, desc)) in KEYS.iter().skip(scroll).take(visible).enumerate() {
            let y = y0 + 1 + row as i32;
            attron(COLOR_PAIR(CP_BORDER));
            mvaddstr(y, x0, b.vert);
            attroff(COLOR_PAIR(CP_BORDER));
            let key_cell = truncate_str(&format!(" {key:<key_w$}  "), inner);
            let desc_room = inner.saturating_sub(key_cell.width() + 1);
            attron(COLOR_PAIR(CP_TIMES) | A_BOLD());
            addstr(&key_cell);
            attroff(COLOR_PAIR(CP_TIMES) | A_BOLD());
            attron(COLOR_PAIR(CP_FILENAMES));
            addstr(&format!("{} ", fit_str(desc, desc_room)));
            attroff(COLOR_PAIR(CP_FILENAMES));
            attron(COLOR_PAIR(CP_BORDER));
            addstr(b.vert);
            attroff(COLOR_PAIR(CP_BORDER));
        }

        attron(COLOR_PAIR(CP_BORDER));
        mvaddstr(y0 + 1 + visible as i32, x0,
                 &self.box_line(b.bot_left, b.bot_right, footer, inner, true));
        attroff(COLOR_PAIR(CP_BORDER));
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

const SCROLL_THUMB: &str = "┃";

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

pub fn border_chars(config: &Config) -> &'static BorderChars {
    match config.border_style.to_lowercase().as_str() {
        "single" => &BORDER_SINGLE,
        "rounded" => &BORDER_ROUNDED,
        _ => &BORDER_DOUBLE,
    }
}

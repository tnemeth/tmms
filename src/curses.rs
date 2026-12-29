//! The part of the ncurses C library that tmms uses.
//!
//! [`tui`](crate::tui) and [`app`](crate::app) call these safe functions; the
//! declarations of the C library stay private, in [`c`]. The names are those
//! of ncurses, so its manual pages apply: `man 3ncurses attron`, say.
//!
//! All of them must be called from the main thread, as ncurses keeps its
//! state in global variables. Except [`start`], they need [`start`] to have
//! been called.

use libc::{c_int, c_uint};


/// Text attributes and color pair of a character (`attr_t` in C).
#[allow(non_camel_case_types)]
pub type attr_t = u32;

/// No attribute, and the default color pair.
pub const A_NORMAL: attr_t = 0;
/// Underlined text.
pub const A_UNDERLINE: attr_t = 1 << 17;
/// Text and background colors swapped.
pub const A_REVERSE: attr_t = 1 << 18;
/// Half-bright text.
pub const A_DIM: attr_t = 1 << 20;
/// Bold text.
pub const A_BOLD: attr_t = 1 << 21;

/// Color numbers of the eight basic colors.
pub const COLOR_BLACK: i16 = 0;
pub const COLOR_RED: i16 = 1;
pub const COLOR_GREEN: i16 = 2;
pub const COLOR_YELLOW: i16 = 3;
pub const COLOR_BLUE: i16 = 4;
pub const COLOR_MAGENTA: i16 = 5;
pub const COLOR_CYAN: i16 = 6;
pub const COLOR_WHITE: i16 = 7;

/// Codes of the special keys, in [`Key::Code`].
pub const KEY_DOWN: i32 = 0o402;
pub const KEY_UP: i32 = 0o403;
pub const KEY_LEFT: i32 = 0o404;
pub const KEY_RIGHT: i32 = 0o405;
pub const KEY_HOME: i32 = 0o406;
pub const KEY_BACKSPACE: i32 = 0o407;
/// The Delete key.
pub const KEY_DC: i32 = 0o512;
/// The Page Down key.
pub const KEY_NPAGE: i32 = 0o522;
/// The Page Up key.
pub const KEY_PPAGE: i32 = 0o523;
/// The Enter key of the numeric keypad.
pub const KEY_ENTER: i32 = 0o527;
pub const KEY_END: i32 = 0o550;
/// Not a key: the terminal has a new size.
pub const KEY_RESIZE: i32 = 0o632;


/// What [`get_wch`] read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A character, as its Unicode code point.
    Char(u32),
    /// A special key, one of the `KEY_*` codes.
    Code(i32),
}


/// The C library, as declared in `curses.h`.
///
/// libncursesw is the build of ncurses for wide characters. Its development
/// files bring libtinfo along where the two are separate, as on Debian.
mod c {
    use libc::{c_char, c_int, c_short, c_uint, c_void};

    /// Returned by `get_wch` for a character.
    pub const OK: c_int = 0;
    /// Returned by `get_wch` for a special key.
    pub const KEY_CODE_YES: c_int = 0o400;

    #[link(name = "ncursesw")]
    extern "C" {
        /// The standard screen, a `WINDOW *`; null before `initscr`.
        pub static stdscr: *mut c_void;
        /// Number of colors, set by `start_color`.
        pub static COLORS: c_int;

        pub fn initscr() -> *mut c_void;
        pub fn endwin() -> c_int;
        pub fn cbreak() -> c_int;
        pub fn noecho() -> c_int;
        pub fn keypad(window: *mut c_void, on: bool) -> c_int;
        pub fn start_color() -> c_int;
        pub fn use_default_colors() -> c_int;
        pub fn has_colors() -> u8;
        pub fn init_pair(pair: c_short, fg: c_short, bg: c_short) -> c_int;
        pub fn curs_set(visibility: c_int) -> c_int;
        pub fn timeout(delay: c_int);
        pub fn get_wch(key: *mut c_uint) -> c_int;
        pub fn getmaxy(window: *const c_void) -> c_int;
        pub fn getmaxx(window: *const c_void) -> c_int;
        #[link_name = "move"]
        pub fn move_to(y: c_int, x: c_int) -> c_int;
        pub fn addnstr(text: *const c_char, bytes: c_int) -> c_int;
        pub fn attron(attributes: c_int) -> c_int;
        pub fn attroff(attributes: c_int) -> c_int;
        pub fn erase() -> c_int;
        pub fn refresh() -> c_int;
    }
}


/// Take the terminal over.
///
/// Why: ncurses must know the terminal and its character set before
/// anything is drawn.
///
/// When: by [`crate::tui::init_ncurses`], at startup and after a resize.
///
/// How: sets the locale of the environment, which tells ncurses to read and
/// write UTF-8, then starts ncurses with colors, the terminal's own ones
/// included (-1). Keys come one by one, without echo, the special ones as
/// codes. When the terminal is unknown, ncurses prints an error and ends the
/// program.
pub fn start() {
    // SAFETY: the locale is a string ended by NUL; stdscr is set by initscr
    unsafe {
        libc::setlocale(libc::LC_ALL, b"\0".as_ptr().cast());
        c::initscr();
        c::cbreak();
        c::noecho();
        c::keypad(c::stdscr, true);
        c::start_color();
        c::use_default_colors();
    }
}


/// Give the terminal back, as it was before [`start`].
pub fn endwin() {
    // SAFETY: no argument; without effect when ncurses is not started
    unsafe { c::endwin(); }
}


/// Tell whether the terminal has colors.
///
/// # Returns
///
/// `true` when color pairs can be used.
pub fn has_colors() -> bool {
    // SAFETY: no argument
    unsafe { c::has_colors() != 0 }
}


/// Return the number of colors of the terminal.
///
/// # Returns
///
/// Usually 8, 16 or 256; 0 before [`start`] or without colors.
pub fn colors() -> i32 {
    // SAFETY: a plain integer, only written by ncurses, on this thread
    unsafe { c::COLORS }
}


/// Choose the colors of a color pair.
///
/// # Arguments
///
/// * `pair` - Number of the pair, from 1 to 255.
/// * `fg`, `bg` - Color numbers of the text and of the background; -1 for
///   the terminal's own.
pub fn init_pair(pair: i16, fg: i16, bg: i16) {
    // SAFETY: integers only; ncurses refuses those out of range
    unsafe { c::init_pair(pair, fg, bg); }
}


/// Return the attribute that draws with a color pair.
///
/// # Arguments
///
/// * `pair` - Number of the pair, from 0 (the default one) to 255.
///
/// # Returns
///
/// The attribute, to combine with the `A_*` ones.
pub const fn color_pair(pair: i16) -> attr_t {
    ((pair as attr_t) & 0xff) << 8
}


/// Show or hide the cursor of the terminal.
///
/// # Arguments
///
/// * `visible` - Whether to show it. Some terminals cannot hide it.
pub fn show_cursor(visible: bool) {
    // SAFETY: integer only
    unsafe { c::curs_set(c_int::from(visible)); }
}


/// Set how long [`get_wch`] waits for a key.
///
/// # Arguments
///
/// * `delay` - Time in milliseconds; -1 to wait for a key without limit.
pub fn timeout(delay: i32) {
    // SAFETY: integer only
    unsafe { c::timeout(delay); }
}


/// Wait for a key, for the time set by [`timeout`].
///
/// How: ncurses also shows what was drawn, as [`refresh`] does, and joins the
/// bytes of a character or of a special key.
///
/// # Returns
///
/// The key; `None` when none came in time.
pub fn get_wch() -> Option<Key> {
    let mut key: c_uint = 0;

    // SAFETY: `key` is a wint_t, valid for the time of the call
    match unsafe { c::get_wch(&mut key) } {
        c::OK => Some(Key::Char(key)),
        c::KEY_CODE_YES => Some(Key::Code(key as i32)),
        _ => None,
    }
}


/// Return the size of the screen.
///
/// # Returns
///
/// The numbers of rows and of columns; -1 for both before [`start`].
pub fn screen_size() -> (i32, i32) {
    // SAFETY: ncurses accepts a null window
    unsafe { (c::getmaxy(c::stdscr), c::getmaxx(c::stdscr)) }
}


/// Write text at the current position.
///
/// # Arguments
///
/// * `text` - The text. A NUL character ends it: a damaged tag may hold one.
pub fn addstr(text: &str) {
    let bytes = c_int::try_from(text.len()).unwrap_or(c_int::MAX);

    // SAFETY: ncurses reads at most `bytes` bytes, all inside `text`
    unsafe { c::addnstr(text.as_ptr().cast(), bytes); }
}


/// Move the current position.
///
/// # Arguments
///
/// * `y`, `x` - Row and column, from 0.
///
/// # Returns
///
/// `false` when the position is outside the screen: it does not move then.
pub fn mv(y: i32, x: i32) -> bool {
    // SAFETY: integers only
    unsafe { c::move_to(y, x) == c::OK }
}


/// Write text at a given position.
///
/// # Arguments
///
/// * `y`, `x` - Row and column, from 0. Nothing is written outside the screen.
/// * `text` - The text, as for [`addstr`].
pub fn mvaddstr(y: i32, x: i32, text: &str) {
    if mv(y, x) {
        addstr(text);
    }
}


/// Turn attributes on for the text written next.
///
/// # Arguments
///
/// * `attributes` - `A_*` attributes and [`color_pair`], combined with `|`.
pub fn attron(attributes: attr_t) {
    // SAFETY: integer only
    unsafe { c::attron(attributes as c_int); }
}


/// Turn attributes off for the text written next.
///
/// # Arguments
///
/// * `attributes` - The attributes, as for [`attron`]. With a color pair, the
///   default one comes back.
pub fn attroff(attributes: attr_t) {
    // SAFETY: integer only
    unsafe { c::attroff(attributes as c_int); }
}


/// Empty the screen, before it is drawn again; nothing shows until
/// [`refresh`].
pub fn erase() {
    // SAFETY: no argument
    unsafe { c::erase(); }
}


/// Show what was drawn: ncurses sends only what changed to the terminal.
pub fn refresh() {
    // SAFETY: no argument
    unsafe { c::refresh(); }
}

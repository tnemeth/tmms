//! The key bindings, listed once for the two places that show them.
//!
//! [`KEYS`] feeds both `tmms --help` ([`crate::print_help`]) and the in-app
//! help overlay ([`crate::tui::Tui::draw_help`]), so that they never differ.

/// Key bindings, as shown by `tmms --help` and by the in-app help overlay:
/// `(keys, description)` pairs, one per line.
///
/// Related keys share a line, so that the list fits a 80x25 terminal: at
/// most 23 lines (25 rows minus 2 borders), and the widest keys plus the
/// widest description within 74 columns (80 minus borders and padding).
/// The lines go by theme: general, playback, cursor, display, list,
/// selection.
pub const KEYS: &[(&str, &str)] = &[
    ("q",           "quit, saving the session"),
    ("h, ?",        "show this key list"),
    ("Enter",       "play at the cursor, or play/pause; also in the collection"),
    ("p",           "play/pause; play the track at the cursor when stopped"),
    ("n, b",        "next / previous track, or station while one plays"),
    ("Left, Right", "rewind / fast-forward 5 s"),
    ("+, -",        "volume up / down"),
    ("l",           "cycle repeat: off / track / playlist"),
    ("R, c",        "stations / collection over the playlist; Esc closes them"),
    ("Up, Down",    "move the cursor"),
    ("PgUp, PgDn",  "page up / down; Home, End: first / last track"),
    ("j, J",        "jump to the playing track; J: keep the cursor on it"),
    ("G, Y, m",     "show / hide the genre / year column; m: elapsed / remaining"),
    ("v",           "show / hide the spectrum analyzer"),
    ("/",           "search titles (Up: earlier searches); Esc, q: back to the list"),
    ("g, y",        "filter by genre (pick or type part of one) / year (1975, 70s)"),
    ("s",           "sort by artist, title, album, genre, year or as loaded"),
    ("r",           "shuffle the playlist"),
    ("L, i",        "load / insert at the cursor a playlist, directory or file"),
    ("S, W",        "save the playlist / the selected tracks as .m3u"),
    ("Space, C",    "select at the cursor, move down; C: clear selection / playlist"),
    ("Del",         "remove the selection, or the cursor track, from the playlist"),
    ("a, A",        "collection: add the selection, or the cursor track / all"),
];


#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn key_list_fits_a_80x25_terminal() {
        // The help overlay: 2 rows of borders, " key  desc " between 2 borders
        let key_w = KEYS.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
        let desc_w = KEYS.iter().map(|(_, d)| d.len()).max().unwrap_or(0);

        assert!(KEYS.len() + 2 <= 25, "{} lines", KEYS.len());
        assert!(key_w + desc_w + 4 + 2 <= 80, "{} columns", key_w + desc_w + 6);
    }
}

/// Key bindings, as shown by `tmms --help` and by the in-app help overlay.
pub const KEYS: &[(&str, &str)] = &[
    ("q",           "quit, saving the session"),
    ("h, ?",        "show this key list"),
    ("p, Space",    "play/pause; play the track at the cursor when stopped"),
    ("Enter",       "play the track at the cursor"),
    ("n, b",        "next / previous track"),
    ("Up, Down",    "move the cursor"),
    ("PgUp, PgDn",  "move the cursor one page"),
    ("Left, Right", "rewind / fast-forward 5 s"),
    ("/",           "search titles (ESC restores the full list)"),
    ("g",           "filter by genre (empty input lifts the filter)"),
    ("l",           "load a playlist, a directory or a single file"),
    ("s",           "save the playlist as .m3u"),
    ("i",           "insert a file, directory or playlist at the cursor"),
    ("r",           "shuffle the playlist"),
    ("a, t",        "sort by artist / by title"),
    ("+, -",        "select / unselect the track at the cursor"),
];

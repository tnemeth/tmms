mod app;
mod config;
mod player;
mod playlist;
mod state;
mod tui;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);

const HELP: &str = "\
tmms — terminal music player

USAGE:
    tmms [OPTIONS] [PATH]

ARGS:
    PATH             directory to scan, .m3u playlist or single audio file
                     (default: the playlist of the last session)

OPTIONS:
    -h, --help       print this help and exit

KEYS:
    q                quit, saving the session
    p, Space         play/pause; play the track at the cursor when stopped
    Enter            play the track at the cursor
    n, b             next / previous track
    Up, Down         move the cursor
    PgUp, PgDn       move the cursor one page
    Left, Right      rewind / fast-forward 5 s
    /                search titles (ESC restores the full list)
    g                filter by genre (empty input lifts the filter)
    l                load a playlist, a directory or a single file
    s                save the playlist as .m3u
    i                insert a file, directory or playlist at the cursor
    r                shuffle the playlist
    a, t             sort by artist / by title
    +, -             select / unselect the track at the cursor

FILES:
    ~/.config/tmms/config.toml    colors and border style
    ~/.config/tmms/state.json     last session: playlist, track, position
";

/// What the command line asked for.
enum Invocation {
    Run(Option<PathBuf>),
    Help,
    Error(String),
}

fn parse_args(args: impl Iterator<Item = String>) -> Invocation {
    let mut path: Option<PathBuf> = None;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Invocation::Help,
            flag if flag.starts_with('-') => {
                return Invocation::Error(format!("unknown option '{flag}'"));
            }
            _ => {
                if path.is_some() {
                    return Invocation::Error(format!("unexpected argument '{arg}'"));
                }
                path = Some(PathBuf::from(arg));
            }
        }
    }
    Invocation::Run(path)
}

extern "C" fn handle_signal(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

fn main() {
    // Command line first: -h must print to a plain terminal, before ncurses
    // takes it over.
    let initial_path = match parse_args(std::env::args().skip(1)) {
        Invocation::Run(path) => path,
        Invocation::Help => {
            print!("{HELP}");
            return;
        }
        Invocation::Error(message) => {
            eprintln!("tmms: {message}");
            eprintln!("Try 'tmms --help' for more information.");
            std::process::exit(2);
        }
    };

    // Clean up ncurses on panic so the terminal is not left in raw mode.
    std::panic::set_hook(Box::new(|info| {
        crate::tui::cleanup_ncurses();
        eprintln!("tmms panicked: {info}");
    }));

    // Restore terminal on Ctrl-C / SIGTERM.
    unsafe {
        libc::signal(libc::SIGINT,  handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
    }

    let config = config::load_config();
    crate::tui::init_ncurses(&config);

    let mut application = app::App::new(config.clone(), initial_path);
    application.run();

    crate::tui::cleanup_ncurses();
}


mod app;
mod config;
mod keys;
mod player;
mod playlist;
mod spectrum;
mod state;
mod watch;
mod tui;


use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};


pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);


const HELP_HEAD: &str = "\
tmms — terminal music player

USAGE:
    tmms [OPTIONS] [PATH]

ARGS:
    PATH             directory to scan, .m3u playlist or single audio file
                     (default: the playlist of the last session, or else
                     the collection set in config.toml)

OPTIONS:
    -h, --help       print this help and exit
    -v, --version    print the version, git branch, commit and state, and exit
    --check-config   check config.toml and its theme, print the problems
                     found and exit (status 1 if any)
    --make-theme NAME #RRGGBB
                     write colors/NAME.toml in the config directory, a
                     monochrome color theme in shades of the given color,
                     and exit
    --style NAME     use style theme NAME, over the style settings of
                     config.toml
    --colors NAME    use color theme NAME, over the colors of config.toml
                     (default on a terminal without colors: \"white\")

KEYS:
";


const HELP_TAIL: &str = "
FILES:
    ~/.config/tmms/config.toml      configuration: themes, collection, spectrum
    ~/.config/tmms/styles/*.toml    style themes
    ~/.config/tmms/colors/*.toml    color themes
    ~/.config/tmms/state.json       last session: playlist, track, position
    ~/.config/radio/stations.rc     radio stations, shared with other players
";


fn print_help() {
    print!("{HELP_HEAD}");
    for (key, desc) in keys::KEYS {
        println!("    {key:<16} {desc}");
    }
    print!("{HELP_TAIL}");
}


/// What the command line asked for.
enum Invocation {
    Run(Option<PathBuf>, config::ForcedThemes),
    Help,
    Version,
    CheckConfig(config::ForcedThemes),
    MakeTheme(String, String),
    Error(String),
}


fn parse_args(mut args: impl Iterator<Item = String>) -> Invocation {
    let mut path: Option<PathBuf> = None;
    let mut forced = config::ForcedThemes::default();
    let mut check = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Invocation::Help,
            "-v" | "--version" => return Invocation::Version,
            "--check-config" => check = true,
            "--style" | "--colors" => {
                let Some(name) = args.next() else {
                    return Invocation::Error(format!("{arg} expects a theme name"));
                };
                let slot = if arg == "--style" { &mut forced.style } else { &mut forced.colors };

                *slot = Some(name);
            }
            "--make-theme" => {
                return match (args.next(), args.next()) {
                    (Some(name), Some(color)) => Invocation::MakeTheme(name, color),
                    _ => Invocation::Error("--make-theme expects a name and a #RRGGBB color".into()),
                };
            }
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
    if check {
        Invocation::CheckConfig(forced)
    } else {
        Invocation::Run(path, forced)
    }
}


/// "tmms X.Y": the name and the version on two digits, as the help overlay
/// shows them.
fn short_version() -> String {
    format!("tmms {}.{}", env!("CARGO_PKG_VERSION_MAJOR"), env!("CARGO_PKG_VERSION_MINOR"))
}


/// "tmms X.Y (master, 12ab3c4, clean)": the short version, then the git
/// branch, commit and working tree state of the sources it was built from
/// (recorded by build.rs).
fn version() -> String {
    format!("{} ({}, {}, {})", short_version(),
            env!("TMMS_GIT_BRANCH"), env!("TMMS_GIT_COMMIT"), env!("TMMS_GIT_STATE"))
}


/// Load the configuration as tmms would, print what was found and the
/// problems, one per line. Exit status: 0 if none, 1 otherwise.
fn check_config(forced: &config::ForcedThemes) -> i32 {
    // The colors the next launch would use: the cycle does not move here
    let (config, report) = config::load_config(state::load_state().colors_index, forced);
    let path = config::config_path();

    if report.config_found {
        println!("config:     {}", path.display());
    } else {
        println!("config:     {} (not found, defaults apply)", path.display());
    }
    println!("style:      {}", report.style_theme.as_deref().unwrap_or("none"));
    println!("colors:     {}", report.color_theme.as_deref().unwrap_or("none"));
    match &config.collection {
        Some(collection) if report.collection_default => {
            println!("collection: {} (default)", collection.display());
        }
        Some(collection) => println!("collection: {}", collection.display()),
        None => println!("collection: none"),
    }
    // A missing station list is no problem: the radio mode reports it
    match playlist::load_radios(&config.radios) {
        Ok(stations) => println!("radios:     {} ({} stations)", config.radios.display(), stations.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match config::radios_migration_hint(&config.radios) {
                Some(hint) => println!("radios:     {} (not found; {hint})", config.radios.display()),
                None => println!("radios:     {} (not found)", config.radios.display()),
            }
        }
        Err(e) => println!("radios:     {} ({e})", config.radios.display()),
    }
    if report.problems.is_empty() {
        println!("no problem found");
        return 0;
    }
    for (source, problems) in &report.problems {
        for problem in problems {
            println!("{source}: {problem}");
        }
    }
    1
}


/// Write a monochrome theme in shades of `color` and tell how to use it.
/// Exit status: 0 if written, 1 otherwise.
fn make_theme(name: &str, color: &str) -> i32 {
    match config::make_theme(name, color) {
        Ok(made) => {
            println!("wrote {}", made.path.display());
            println!("shades: {}", made.shades.join(" "));
            if made.merged_shades {
                println!("note: some shades fall on the same of the 256 terminal colors");
            }
            println!("select it with: color_theme = \"{name}\"");
            0
        }
        Err(e) => {
            eprintln!("tmms: {e}");
            1
        }
    }
}


extern "C" fn handle_signal(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}


fn main() {
    // Command line first: -h must print to a plain terminal, before ncurses
    // takes it over.
    let (initial_path, mut forced) = match parse_args(std::env::args().skip(1)) {
        Invocation::Run(path, forced) => (path, forced),
        Invocation::Help => {
            print_help();
            return;
        }
        Invocation::Version => {
            println!("{}", version());
            return;
        }
        Invocation::CheckConfig(forced) => std::process::exit(check_config(&forced)),
        Invocation::MakeTheme(name, color) => std::process::exit(make_theme(&name, &color)),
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

    // ncurses first: whether the terminal has colors decides the theme
    crate::tui::init_ncurses();
    if !ncurses::has_colors() && forced.colors.is_none() {
        forced.colors = Some("white".to_string());
    }
    let (config, config_report) = config::load_config(state::load_state().colors_index, &forced);
    crate::tui::init_color_pairs(&config);

    let mut application = app::App::new(config.clone(), initial_path, config_report.summary());
    application.run();

    crate::tui::cleanup_ncurses();
}


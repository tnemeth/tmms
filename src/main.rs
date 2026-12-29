//! tmms, a terminal music player: entry point.
//!
//! Reads the command line, answers the options that print and exit
//! (`--help`, `--version`, `--check-config`, `--make-theme`,
//! `--upgrade-config`), or else sets
//! up the terminal and runs [`app::App`] until the user quits.

mod app;
mod config;
mod curses;
mod keys;
mod player;
mod playlist;
mod spectrum;
mod state;
mod watch;
mod tui;
mod upgrade;


use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};


/// Set when SIGINT (Ctrl-C) or SIGTERM was received, by [`handle_signal`].
///
/// [`app::App::run`] checks it at each turn, then saves the session and
/// quits, restoring the terminal.
pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);


/// Text of `tmms --help` before the key list: usage, arguments, options.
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
    --upgrade-config bring config.toml up to date with this version, keeping
                     its values; [colors] and [glyphs] move to themes, the
                     old file is saved as config.toml.bak, and exit
    --style NAME     use style theme NAME, over the style settings of
                     config.toml
    --colors NAME    use color theme NAME, over the colors of config.toml
                     (default on a terminal without colors: \"white\")

KEYS:
";


/// Text of `tmms --help` after the key list: the files tmms reads and
/// writes.
const HELP_TAIL: &str = "
FILES (in $XDG_CONFIG_HOME, by default ~/.config):
    tmms/config.toml       configuration: themes, collection, spectrum
    tmms/styles/*.toml     style themes
    tmms/colors/*.toml     color themes
    tmms/state.json        last session: playlist, track, position
    radio/stations.rc      radio stations, shared with other players
";


/// Print the help of `tmms --help` to standard output.
///
/// Why: the command line help must list the same keys as the in-app help
/// overlay.
///
/// When: from [`main`], for `-h` or `--help`, before ncurses starts.
///
/// How: prints [`HELP_HEAD`], then each line of [`keys::KEYS`] with the
/// keys padded to 16 columns, then [`HELP_TAIL`].
fn print_help() {
    print!("{HELP_HEAD}");
    for (key, desc) in keys::KEYS {
        println!("    {key:<16} {desc}");
    }
    print!("{HELP_TAIL}");
}


/// What the command line asked for.
enum Invocation {
    /// Run the player on the given path, if any, with the themes forced by
    /// `--style` / `--colors`.
    Run(Option<PathBuf>, config::ForcedThemes),
    /// `-h`, `--help`: print the help and exit.
    Help,
    /// `-v`, `--version`: print the version and exit.
    Version,
    /// `--check-config`: check the configuration, with the forced themes,
    /// and exit.
    CheckConfig(config::ForcedThemes),
    /// `--make-theme NAME #RRGGBB`: the theme name, then the color.
    MakeTheme(String, String),
    /// `--upgrade-config`: bring `config.toml` up to date and exit.
    UpgradeConfig,
    /// A wrong command line, with the message to print.
    Error(String),
}


/// Read the command line arguments into an [`Invocation`].
///
/// Why: the command line decides between running the player and one of
/// the options that print and exit.
///
/// When: first thing in [`main`], before the terminal is taken over.
///
/// How: walks the arguments once. `-h` and `-v` win as soon as they are
/// met; `--upgrade-config` ends the reading; `--make-theme` takes its two
/// values and ends the reading;
/// `--style` and `--colors` take a theme name. Any other option, or a
/// second path, is an error. `--check-config` is decided at the end, so
/// that the forced themes after it apply.
///
/// # Arguments
///
/// * `args` - Command line arguments, the program name left out.
///
/// # Returns
///
/// What the command line asks for; [`Invocation::Error`] with a message
/// for an unknown option, a missing value or an extra argument.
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
            "--upgrade-config" => return Invocation::UpgradeConfig,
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


/// Return "tmms X.Y": the name and the version on two digits, as the help
/// overlay shows them.
///
/// Why: the help overlay title has no room for the full version.
///
/// When: in the title of the help overlay
/// ([`crate::tui::Tui::draw_help`]), and at the start of [`version`].
///
/// How: from the major and minor version of `Cargo.toml`, read at compile
/// time.
///
/// # Returns
///
/// The short version, such as "tmms 3.0".
fn short_version() -> String {
    format!("tmms {}.{}", env!("CARGO_PKG_VERSION_MAJOR"), env!("CARGO_PKG_VERSION_MINOR"))
}


/// Return "tmms X.Y (master, 12ab3c4, clean)": the short version, then the
/// git branch, commit and working tree state of the sources it was built
/// from (recorded by build.rs).
///
/// Why: a binary must tell which sources it was built from.
///
/// When: from [`main`], for `-v` or `--version`.
///
/// How: [`short_version`], then the `TMMS_GIT_BRANCH`, `TMMS_GIT_COMMIT`
/// and `TMMS_GIT_STATE` variables that build.rs set at compile time. Without
/// a commit, as in a build from a source archive, [`short_version`] alone.
///
/// # Returns
///
/// The full version line.
fn version() -> String {
    match (env!("TMMS_GIT_BRANCH"), env!("TMMS_GIT_COMMIT"), env!("TMMS_GIT_STATE")) {
        (_, "", _) => short_version(),
        (branch, commit, state) => format!("{} ({branch}, {commit}, {state})", short_version()),
    }
}


/// Load the configuration as tmms would, print what was found and the
/// problems, one per line.
///
/// Why: a mistake in `config.toml` or a theme is easier to find from the
/// shell than through the in-app error line.
///
/// When: from [`main`], for `--check-config`; its result is the exit
/// status.
///
/// How: loads the configuration with [`config::load_config`], with the
/// colors index of the last session so that the cycle shows the colors the
/// next launch would use, without moving it. Prints the config file, the
/// themes, the collection and the station list
/// ([`playlist::load_radios`]), a missing station list being no problem.
/// Then prints each problem with its source.
///
/// # Arguments
///
/// * `forced` - Themes given by `--style` / `--colors`.
///
/// # Returns
///
/// The exit status: 0 if no problem was found, 1 otherwise.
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
///
/// Why: a color theme to taste, from a single color, without writing it by
/// hand.
///
/// When: from [`main`], for `--make-theme`; its result is the exit status.
///
/// How: [`config::make_theme`] writes the file. Prints its path, the
/// shades, a note when two shades fall on the same of the 256 terminal
/// colors, and the `color_theme` line that selects it; or the error on
/// standard error.
///
/// # Arguments
///
/// * `name` - Theme name: the file is `colors/<name>.toml`.
/// * `color` - Base color, as `#RRGGBB`.
///
/// # Returns
///
/// The exit status: 0 if written, 1 otherwise.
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


/// Bring `config.toml` up to date with this version and tell what changed.
///
/// Why: a new version adds settings and drops others; the listener keeps
/// the values already set without merging the file by hand.
///
/// When: from [`main`], for `--upgrade-config`; its result is the exit
/// status.
///
/// How: [`upgrade::upgrade_files`] does the work. Prints the backup, the
/// themes written and each alert, then checks the new configuration as
/// `--check-config` does. Prints the error on standard error.
///
/// # Returns
///
/// The exit status: 0 if the file is up to date and no problem is found, 1
/// otherwise.
fn upgrade_config() -> i32 {
    let path = config::config_path();
    let result = upgrade::upgrade_files(
        &path,
        &config::themes_dir(config::ThemeKind::Color),
        &config::themes_dir(config::ThemeKind::Style));

    match result {
        Ok(outcome) if outcome.unchanged => {
            println!("{} is up to date", path.display());
            0
        }
        Ok(outcome) => {
            println!("wrote {}", path.display());
            if let Some(backup) = &outcome.backup {
                println!("old file saved as {}", backup.display());
            }
            for theme in &outcome.themes {
                println!("wrote {}", theme.display());
            }
            for warning in &outcome.warnings {
                println!("warning: {warning}");
            }
            check_config(&config::ForcedThemes::default())
        }
        Err(e) => {
            eprintln!("tmms: {e}");
            1
        }
    }
}


/// Note that SIGINT or SIGTERM was received.
///
/// Why: quitting from the signal handler would leave the terminal in raw
/// mode and lose the session; the main loop must quit cleanly instead.
///
/// When: called by the system on SIGINT (Ctrl-C) or SIGTERM, as installed
/// by [`main`].
///
/// How: only sets [`INTERRUPTED`], which is safe in a signal handler;
/// [`app::App::run`] does the rest.
///
/// # Arguments
///
/// * `_` - Signal number, unused: both signals mean the same.
extern "C" fn handle_signal(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}


/// Run tmms.
///
/// Why: entry point of the program.
///
/// When: at launch.
///
/// How: reads the command line with [`parse_args`] first, so that the
/// options that print do it to a plain terminal, before ncurses takes it
/// over; they exit with status 0 or 1, a wrong command line with status 2.
/// Then installs a panic hook and the signal handlers that restore the
/// terminal, starts ncurses (whether the terminal has colors decides the
/// theme: "white" without colors, unless one is forced), loads the
/// configuration and runs [`app::App`] until the user quits.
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
        Invocation::UpgradeConfig => std::process::exit(upgrade_config()),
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
    if !curses::has_colors() && forced.colors.is_none() {
        forced.colors = Some("white".to_string());
    }
    let (config, config_report) = config::load_config(state::load_state().colors_index, &forced);
    crate::tui::init_color_pairs(&config);

    let mut application = app::App::new(config.clone(), initial_path, config_report.summary());
    application.run();

    crate::tui::cleanup_ncurses();
}


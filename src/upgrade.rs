//! `tmms --upgrade-config`: bring `config.toml` up to date with the template
//! shipped with this version, keeping the values already set.
//!
//! [`upgrade`] is the pure part: old text and template in, new text out.
//! [`upgrade_files`] reads and writes the files around it.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use toml::{Table, Value};


/// The template of `config.toml` shipped with this version: every setting
/// commented out, with its documentation.
pub const TEMPLATE: &str = include_str!("../files/config.toml");


/// The settings of `config.toml`, in the order of the template.
///
/// The three last ones are no longer in the template: a style theme holds
/// them. They are kept when the old file sets them.
const SETTINGS: &[&str] = &[
    "style_theme", "color_theme", "collection", "radios", "watch_playlist",
    "auto_jump", "show_year", "show_genre", "audio_buffer", "spectrum",
    "spectrum_height", "spectrum_bar_width", "spectrum_fps", "spectrum_offset",
    "message_timeout", "border_style", "progress_char", "progress_playhead",
];


/// The settings that stay in `config.toml` when set, though the template
/// no longer lists them.
const KEPT: &[&str] = &["border_style", "progress_char", "progress_playhead"];


/// Line that opens the commented-out settings at the end of the file.
const REMOVED_HEADER: &str = "# Settings no longer supported, commented out by --upgrade-config:";


/// Line that opens the settings kept without a line in the template.
const KEPT_HEADER: &str = "# Kept from the previous file (a style theme holds them as well):";


/// What bringing a file up to date gives.
#[derive(Debug, PartialEq)]
pub struct Upgrade {
    /// The new `config.toml`
    pub config: String,
    /// The color theme made of the old `[colors]` table, when there was one
    pub colors: Option<String>,
    /// The style theme made of the old `[glyphs]` table, when there was one
    pub styles: Option<String>,
    /// One alert per setting moved, renamed or commented out
    pub warnings: Vec<String>,
}


/// Find the setting a template line shows, commented out or not.
///
/// Why: the template is the one source of the layout; its lines for the
/// settings are replaced, the others copied.
///
/// When: by [`upgrade`], for each line of the template.
///
/// How: the line must read `key = …` or `# key = …`, the key being one of
/// [`SETTINGS`]. Indented lines, the examples of the documentation, do not
/// match.
///
/// # Arguments
///
/// * `line` - A line of the template.
///
/// # Returns
///
/// The key and what follows ` = `; `None` for any other line.
fn key_line(line: &str) -> Option<(&str, &str)> {
    let body = line.strip_prefix("# ").unwrap_or(line);
    let (key, rest) = body.split_once(" = ")?;

    SETTINGS.contains(&key).then_some((key, rest))
}


/// Measure the value at the start of `rest`, before any comment.
///
/// Why: a template line may end with a comment, which is kept when the
/// value changes.
///
/// When: by [`upgrade`], for a line [found](key_line) in the template.
///
/// How: stops at the first `#` outside a double-quoted string, and leaves
/// out the spaces before it.
///
/// # Arguments
///
/// * `rest` - The text after ` = `.
///
/// # Returns
///
/// The length of the value in bytes; what follows is the comment, with the
/// spaces before it.
fn value_len(rest: &str) -> usize {
    let mut quoted = false;
    let mut escaped = false;

    for (i, c) in rest.char_indices() {
        match c {
            '\\' if quoted && !escaped => {
                escaped = true;
                continue;
            }
            '"' if !escaped => quoted = !quoted,
            '#' if !quoted => return rest[..i].trim_end().len(),
            _ => {}
        }
        escaped = false;
    }
    rest.trim_end().len()
}


/// Write the content of a theme file made of one table of the old file.
///
/// Why: `[colors]` and `[glyphs]` no longer belong in `config.toml`; their
/// values go to a theme, which looks the same once selected.
///
/// When: by [`upgrade`], for each of the two tables.
///
/// How: a comment on the origin, then the table.
///
/// # Arguments
///
/// * `kind` - "color" or "style".
/// * `name` - The name of the theme.
/// * `table_name` - "colors" or "glyphs".
/// * `table` - The values.
///
/// # Returns
///
/// The text of the file, or the error of the serializer.
fn theme_text(kind: &str, name: &str, table_name: &str, table: &Table) -> Result<String, String> {
    let mut whole = Table::new();

    whole.insert(table_name.to_string(), Value::Table(table.clone()));
    // Through Value, which writes the plain values of a table before its
    // sub-tables, whatever the order of the keys
    let body = toml::to_string(&Value::Table(whole)).map_err(|e| e.to_string())?;

    Ok(format!(
        "# tmms {kind} theme \"{name}\": the [{table_name}] table of config.toml, moved\n\
         # here by `tmms --upgrade-config`. Select it with `{kind}_theme = \"{name}\"`\n\
         # in config.toml.\n\
         \n\
         {body}"))
}


/// Bring the text of a `config.toml` up to date with `template`.
///
/// Why: a new version adds settings and documentation, and drops others;
/// the listener should not have to merge them by hand.
///
/// When: by [`upgrade_files`].
///
/// How: parses `old`. Each setting line of `template` is replaced by the
/// old value when there is one, the comment after the value kept; the
/// other lines are copied. `library` counts as `collection`. A `[colors]`
/// or `[glyphs]` table moves to a theme, which `color_theme` or
/// `style_theme` selects unless already set. The shapes the template no
/// longer lists are kept when set. Any other setting is commented out at
/// the end, under [`REMOVED_HEADER`], whose earlier content is kept. Each
/// change is told in `warnings`. Values are copied, not checked: that is
/// for `--check-config`.
///
/// # Arguments
///
/// * `old` - The text of the current `config.toml`.
/// * `template` - The template of this version.
/// * `colors_name` - The name for the color theme, if one is made.
/// * `style_name` - The name for the style theme, if one is made.
///
/// # Returns
///
/// The new file and the themes to write; the error message when `old` is
/// not valid TOML.
pub fn upgrade(old: &str, template: &str, colors_name: &str, style_name: &str)
    -> Result<Upgrade, String>
{
    // The commented-out settings of an earlier run come along unchanged
    let (head, earlier) = match old.split_once(REMOVED_HEADER) {
        Some((head, tail)) => (head, tail.lines().skip(1).map(str::to_string).collect()),
        None => (old, Vec::<String>::new()),
    };
    let mut table: Table = head.parse().map_err(|e| format!("config.toml: {e}"))?;
    let mut warnings = Vec::new();
    let mut colors = None;
    let mut styles = None;

    if let Some(library) = table.remove("library") {
        if table.contains_key("collection") {
            table.insert("library".to_string(), library);
        } else {
            table.insert("collection".to_string(), library);
            warnings.push("'library' is now 'collection': renamed".to_string());
        }
    }
    if let Some(Value::Table(t)) = table.get("colors").filter(|v| v.as_table().is_some_and(|t| !t.is_empty())) {
        colors = Some(theme_text("color", colors_name, "colors", t)?);
        table.remove("colors");
        warnings.push(format!("[colors] moved to the color theme '{colors_name}'"));
        if table.contains_key("color_theme") {
            warnings.push(format!(
                "color_theme is set: add '{colors_name}' to it to use the moved colors"));
        } else {
            table.insert("color_theme".to_string(), Value::String(colors_name.to_string()));
        }
    }
    if let Some(Value::Table(t)) = table.get("glyphs").filter(|v| v.as_table().is_some_and(|t| !t.is_empty())) {
        styles = Some(theme_text("style", style_name, "glyphs", t)?);
        table.remove("glyphs");
        warnings.push(format!("[glyphs] moved to the style theme '{style_name}'"));
        if table.contains_key("style_theme") {
            warnings.push(format!(
                "style_theme is set: use '{style_name}' instead to get the moved glyphs"));
        } else {
            table.insert("style_theme".to_string(), Value::String(style_name.to_string()));
        }
    }

    // An empty table, such as the old template's, holds nothing to keep
    for name in ["colors", "glyphs"] {
        if table.get(name).and_then(Value::as_table).is_some_and(Table::is_empty) {
            table.remove(name);
        }
    }

    let mut used: HashSet<&str> = HashSet::new();
    let mut lines: Vec<String> = Vec::new();

    for line in template.lines() {
        let line_key = key_line(line).filter(|(key, _)| !used.contains(key));

        match line_key.and_then(|(key, rest)| table.get(key).map(|v| (key, rest, v))) {
            Some((key, rest, value)) => {
                used.insert(key);
                lines.push(format!("{key} = {value}{}", &rest[value_len(rest)..]));
            }
            None => lines.push(line.to_string()),
        }
    }

    let mut kept: Vec<String> = Vec::new();
    let mut removed = earlier;

    for (key, value) in &table {
        if used.contains(key.as_str()) {
            continue;
        }
        if KEPT.contains(&key.as_str()) {
            kept.push(format!("{key} = {value}"));
            continue;
        }
        let text = match key.as_str() {
            "theme" => "'theme' is now 'style_theme' and 'color_theme'".to_string(),
            "library" => "'library' is now 'collection', which is set too".to_string(),
            _ => format!("'{key}' is not a setting of this version"),
        };

        removed.push(format!("# {key} = {value}"));
        warnings.push(format!("{text}: commented out"));
    }

    let mut config = lines.join("\n");

    config.push('\n');
    if !kept.is_empty() {
        config.push_str(&format!("\n{KEPT_HEADER}\n{}\n", kept.join("\n")));
    }
    if !removed.is_empty() {
        config.push_str(&format!("\n{REMOVED_HEADER}\n{}\n", removed.join("\n")));
    }

    Ok(Upgrade { config, colors, styles, warnings })
}


/// Find a theme name that is free in `dir`: `perso`, then `perso-2`, …
///
/// Why: the themes made from the old file must not replace the listener's.
///
/// When: by [`upgrade_files`].
///
/// # Arguments
///
/// * `dir` - The directory of themes of one kind.
///
/// # Returns
///
/// The first name with no `<name>.toml` file in `dir`.
fn free_theme_name(dir: &Path) -> String {
    let mut name = "perso".to_string();
    let mut n = 1;

    while dir.join(format!("{name}.toml")).exists() {
        n += 1;
        name = format!("perso-{n}");
    }
    name
}


/// Find a backup name that is free next to `config`: `config.toml.bak`,
/// then `config.toml.bak.1`, …
///
/// Why: the old file is the only place of the comments the new one drops.
///
/// When: by [`upgrade_files`], before it writes.
///
/// # Arguments
///
/// * `config` - The path of `config.toml`.
///
/// # Returns
///
/// The path of the backup.
fn free_backup_name(config: &Path) -> PathBuf {
    let base = format!("{}.bak", config.display());
    let mut path = PathBuf::from(&base);
    let mut n = 0;

    while path.exists() {
        n += 1;
        path = PathBuf::from(format!("{base}.{n}"));
    }
    path
}


/// What [`upgrade_files`] did.
#[derive(Debug)]
pub struct Outcome {
    /// The file was already up to date: nothing was written
    pub unchanged: bool,
    /// Copy of the old file
    pub backup: Option<PathBuf>,
    /// The theme files written
    pub themes: Vec<PathBuf>,
    /// The alerts of [`upgrade`]
    pub warnings: Vec<String>,
}


/// Bring the file `config` up to date, with a backup.
///
/// Why: this is the whole of `tmms --upgrade-config`, apart from printing.
///
/// When: from [`main`](crate), through its `upgrade_config`.
///
/// How: reads `config` and runs [`upgrade`] with the [`TEMPLATE`]. When the
/// result is the file as it is, writes nothing. Otherwise writes the themes
/// first, then a copy of the old file ([`free_backup_name`]), then the new
/// one: a failure leaves the old file in place.
///
/// # Arguments
///
/// * `config` - The path of `config.toml`.
/// * `colors_dir` - The directory of the color themes.
/// * `styles_dir` - The directory of the style themes.
///
/// # Returns
///
/// What was done; the error message when a file cannot be read or written,
/// or the old one is not valid TOML.
pub fn upgrade_files(config: &Path, colors_dir: &Path, styles_dir: &Path)
    -> Result<Outcome, String>
{
    let old = fs::read_to_string(config)
        .map_err(|e| format!("{}: {e}", config.display()))?;
    let made = upgrade(&old, TEMPLATE, &free_theme_name(colors_dir), &free_theme_name(styles_dir))?;

    if made.config == old {
        return Ok(Outcome { unchanged: true, backup: None, themes: vec![], warnings: made.warnings });
    }

    let mut themes = Vec::new();

    for (dir, text, name) in [
        (colors_dir, &made.colors, free_theme_name(colors_dir)),
        (styles_dir, &made.styles, free_theme_name(styles_dir)),
    ] {
        let Some(text) = text else { continue };
        let path = dir.join(format!("{name}.toml"));

        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        themes.push(path);
    }
    let backup = free_backup_name(config);

    fs::copy(config, &backup).map_err(|e| format!("{}: {e}", backup.display()))?;
    fs::write(config, &made.config).map_err(|e| format!("{}: {e}", config.display()))?;
    Ok(Outcome { unchanged: false, backup: Some(backup), themes, warnings: made.warnings })
}


#[cfg(test)]
mod tests {
    use super::*;


    fn run(old: &str) -> Upgrade {
        upgrade(old, TEMPLATE, "perso", "perso").unwrap()
    }


    #[test]
    fn the_template_lists_its_settings() {
        for key in SETTINGS.iter().filter(|k| !KEPT.contains(*k)) {
            assert!(TEMPLATE.lines().any(|l| key_line(l).is_some_and(|(k, _)| k == *key)),
                    "{key} has no line in the template");
        }
        for key in KEPT {
            assert!(!TEMPLATE.lines().any(|l| key_line(l).is_some_and(|(k, _)| k == *key)),
                    "{key} is kept, not listed");
        }
    }


    #[test]
    fn the_template_has_no_table() {
        let table: Table = TEMPLATE.parse().unwrap();

        assert!(table.is_empty(), "every setting is commented out");
    }


    #[test]
    fn an_empty_file_gives_the_template() {
        let made = run("");

        assert_eq!(made.config, TEMPLATE);
        assert!(made.warnings.is_empty());
        assert_eq!((made.colors, made.styles), (None, None));
    }


    #[test]
    fn values_are_kept_with_the_comment_of_the_template() {
        let made = run("spectrum_height = 8\naudio_buffer = 0.5\ncollection = \"/m\"\n");
        let line = |key: &str| made.config.lines()
            .find(|l| l.starts_with(&format!("{key} = "))).unwrap().to_string();

        assert_eq!(line("spectrum_height"), "spectrum_height = 8       # rows, from 1 to 16");
        assert_eq!(line("audio_buffer"), "audio_buffer = 0.5");
        assert_eq!(line("collection"), "collection = \"/m\"");
        assert!(made.config.contains("# spectrum = false"), "the others stay commented");
        assert!(made.warnings.is_empty());
    }


    #[test]
    fn a_setting_is_set_once() {
        let made = run("color_theme = [\"amber\", \"green\"]\n");
        let sets = made.config.lines().filter(|l| l.starts_with("color_theme = ")).count();

        assert_eq!(sets, 1);
        assert!(made.config.contains("# color_theme = [\"amber\", \"green\", \"cyan\"]"),
                "the second example stays");
    }


    #[test]
    fn library_becomes_collection() {
        let made = run("library = \"/m\"\n");

        assert!(made.config.contains("\ncollection = \"/m\""));
        assert!(!made.config.contains("library = "));
        assert_eq!(made.warnings.len(), 1);
    }


    #[test]
    fn colors_and_glyphs_move_to_themes() {
        // A sub-table sorts before a plain value here, which must still parse
        let made = run("[colors]\nborder = { fg = \"red\", bold = true }\nerror = \"red\"\n\
                        [glyphs]\nplay = \">\"\n");
        let colors = made.colors.unwrap();
        let styles = made.styles.unwrap();
        let theme: Table = colors.parse().unwrap();

        assert_eq!(theme["colors"]["error"].as_str(), Some("red"));
        assert_eq!(theme["colors"]["border"]["bold"].as_bool(), Some(true));
        assert!(styles.contains("[glyphs]") && styles.contains("play = \">\""));
        assert!(made.config.contains("\ncolor_theme = \"perso\""));
        assert!(made.config.contains("\nstyle_theme = \"perso\""));
        assert!(!made.config.contains("border = "), "no table is left in the file");
        assert_eq!(made.warnings.len(), 2);
    }


    #[test]
    fn empty_tables_vanish_without_an_alert() {
        let made = run("[colors]\n[glyphs]\n");

        assert_eq!(made.config, TEMPLATE);
        assert!(made.warnings.is_empty(), "{:?}", made.warnings);
        assert_eq!((made.colors, made.styles), (None, None));
    }


    #[test]
    fn a_color_theme_already_set_is_not_replaced() {
        let made = run("color_theme = \"amber\"\n[colors]\nborder = \"red\"\n");

        assert!(made.config.contains("\ncolor_theme = \"amber\""));
        assert!(made.colors.is_some());
        assert_eq!(made.warnings.len(), 2, "moved, and how to use it");
    }


    #[test]
    fn the_shapes_are_kept_only_when_set() {
        let set = |config: &str| config.lines().any(|l| l.starts_with("border_style"));

        assert!(!set(&run("").config), "the template only mentions it");
        let made = run("border_style = \"single\"\nprogress_playhead = true\n");

        assert!(made.config.contains(KEPT_HEADER));
        assert!(made.config.contains("\nborder_style = \"single\"\n"));
        assert!(made.config.contains("\nprogress_playhead = true\n"));
        assert!(made.warnings.is_empty());
    }


    #[test]
    fn unknown_settings_are_commented_out_and_reported() {
        let made = run("theme = \"x\"\nbogus = 3\n");

        assert!(made.config.contains(&format!("{REMOVED_HEADER}\n# bogus = 3\n# theme = \"x\"\n")));
        assert_eq!(made.warnings.len(), 2);
        assert!(made.warnings.iter().all(|w| w.ends_with("commented out")));
    }


    #[test]
    fn a_second_run_changes_nothing() {
        let first = run("spectrum = true\nbogus = 3\nborder_style = \"single\"\n\
                         [colors]\nborder = \"red\"\n").config;
        let second = run(&first);

        assert_eq!(second.config, first);
        assert!(second.warnings.is_empty(), "{:?}", second.warnings);
    }


    #[test]
    fn invalid_toml_is_an_error() {
        assert!(upgrade("spectrum = ", TEMPLATE, "perso", "perso").is_err());
    }


    #[test]
    fn the_files_are_written_with_a_backup() {
        let dir = std::env::temp_dir().join(format!("tmms-upgrade-{}", std::process::id()));
        let config = dir.join("config.toml");
        let (colors, styles) = (dir.join("colors"), dir.join("styles"));
        let old = "spectrum = true\n[colors]\nborder = \"red\"\n";

        std::fs::create_dir_all(&colors).unwrap();
        std::fs::write(&config, old).unwrap();
        std::fs::write(colors.join("perso.toml"), "[colors]\n").unwrap();

        let outcome = upgrade_files(&config, &colors, &styles).unwrap();

        assert!(!outcome.unchanged);
        assert_eq!(std::fs::read_to_string(outcome.backup.unwrap()).unwrap(), old);
        assert_eq!(outcome.themes, vec![colors.join("perso-2.toml")], "perso was taken");
        assert!(std::fs::read_to_string(&config).unwrap().contains("color_theme = \"perso-2\""));

        let again = upgrade_files(&config, &colors, &styles).unwrap();

        assert!(again.unchanged, "up to date now");
        assert!(upgrade_files(&dir.join("missing.toml"), &colors, &styles).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

//! Records the git branch, commit and working tree state of the sources for
//! `tmms --version`; "unknown" when git or the repository is not there (a
//! source archive, say).
//!
//! A build outside the repository, such as the Debian package, can give them
//! in the environment variables of the same names as below.
//!
//! They reach the code as the compile-time environment variables
//! `TMMS_GIT_BRANCH`, `TMMS_GIT_COMMIT` and `TMMS_GIT_STATE`, read by
//! `version` in `src/main.rs`.

use std::path::Path;
use std::process::Command;


/// Run git with `args` and return its trimmed standard output.
///
/// Why: each piece of the version string is one git query, and any of them
/// may fail outside a repository.
///
/// When: three times from [`main`], for the branch, the commit and the
/// working tree state.
///
/// How: runs `git` in the current directory (the package root under
/// cargo), and keeps its standard output, lossily decoded as UTF-8 and
/// trimmed, only when it exits with success.
///
/// # Arguments
///
/// * `args` - Arguments given to `git`, subcommand first.
///
/// # Returns
///
/// The trimmed standard output; `None` when git cannot be run or exits
/// with a failure status (no repository, say).
fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;

    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}


/// Return the value that the environment gives for `name`.
///
/// Why: a package is built from a copy of the sources, without the
/// repository; the script that makes the copy knows what git says.
///
/// When: three times from [`main`]; the value wins over what [`git`] found.
///
/// How: reads the environment variable `name`; an empty one does not count.
///
/// # Arguments
///
/// * `name` - Name of the environment variable, such as `TMMS_GIT_COMMIT`.
///
/// # Returns
///
/// The value; `None` when the variable is not set or is empty.
fn given(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}


/// Record the git branch, commit and state, and tell cargo when to do it
/// again.
///
/// Why: `tmms --version` tells which sources a binary was built from.
///
/// When: by cargo, before compiling the crate, and again whenever one of
/// the watched paths changes.
///
/// How: takes each value from the environment when it is [`given`]; or else
/// asks [`git`] for the branch ("detached" on a detached HEAD), the short
/// commit and whether tracked files have changes ("clean" or "dirty"), each
/// "unknown" when git fails. Prints them as `cargo:rustc-env` lines, each
/// with a `cargo:rerun-if-env-changed` line, then a `cargo:rerun-if-changed`
/// line for each existing path among the git metadata and the sources.
fn main() {
    let branch = match git(&["rev-parse", "--abbrev-ref", "HEAD"]) {
        Some(b) if b == "HEAD" => "detached".to_string(),
        Some(b) => b,
        None => "unknown".to_string(),
    };
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".to_string());
    // Changes to tracked files only: an untracked note does not count
    let state = match git(&["status", "--porcelain", "--untracked-files=no"]) {
        Some(changes) if changes.is_empty() => "clean".to_string(),
        Some(_) => "dirty".to_string(),
        None => "unknown".to_string(),
    };

    for (name, found) in [("TMMS_GIT_BRANCH", branch), ("TMMS_GIT_COMMIT", commit), ("TMMS_GIT_STATE", state)] {
        println!("cargo:rustc-env={name}={}", given(name).unwrap_or(found));
        println!("cargo:rerun-if-env-changed={name}");
    }

    // Run again when the commit, the index or a tracked file changes (under
    // doc/, only architecture.md and screenshots/ are tracked)
    for path in [".git/HEAD", ".git/index", ".git/refs", "src", "files", "doc/architecture.md",
                 "doc/screenshots", "Cargo.toml", "Cargo.lock", "Makefile", "deploy.sh", "build.rs",
                 "debian", "docker", "scripts", ".github", ".gitignore", "LICENSE", "README.md", "README.fr.md"] {
        if Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}

//! Records the git branch, commit and working tree state of the sources for
//! `tmms --version`; "unknown" when git or the repository is not there (a
//! source archive, say).

use std::path::Path;
use std::process::Command;


fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;

    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}


fn main() {
    let branch = match git(&["rev-parse", "--abbrev-ref", "HEAD"]) {
        Some(b) if b == "HEAD" => "detached".to_string(),
        Some(b) => b,
        None => "unknown".to_string(),
    };
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".to_string());
    // Changes to tracked files only: an untracked note does not count
    let state = match git(&["status", "--porcelain", "--untracked-files=no"]) {
        Some(changes) if changes.is_empty() => "clean",
        Some(_) => "dirty",
        None => "unknown",
    };

    println!("cargo:rustc-env=TMMS_GIT_BRANCH={branch}");
    println!("cargo:rustc-env=TMMS_GIT_COMMIT={commit}");
    println!("cargo:rustc-env=TMMS_GIT_STATE={state}");

    // Run again when the commit, the index or a source changes
    for path in [".git/HEAD", ".git/index", ".git/refs", "src", "files", "docs",
                 "Cargo.toml", "Cargo.lock", "Makefile", "deploy.sh", "build.rs"] {
        if Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}

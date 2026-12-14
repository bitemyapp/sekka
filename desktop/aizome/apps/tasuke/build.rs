//! Capture the checkout at compile time. Nix builds have no .git directory.
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let Some(mut rev) = git(&["rev-parse", "--short=10", "HEAD"]) else { return };
    // Linked worktrees have separate HEADs but share their branch refs.
    let branch = git(&["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "index"].into_iter().chain(branch.as_deref()) {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    for path in ["src", "Cargo.toml", "../../../../apps/tasuke/crates"] {
        println!("cargo:rerun-if-changed={path}");
    }
    if git(&["--no-optional-locks", "status", "--porcelain", "--", ".", "../../../../apps/tasuke"])
        .is_some_and(|s| !s.is_empty())
    {
        rev.push_str(" + local changes");
    }
    println!("cargo:rustc-env=TASUKE_GIT_REV={rev}");
}

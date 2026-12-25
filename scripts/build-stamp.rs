//! The build number and commit an app prints as its version. Only the apps' build scripts emit it, so a commit
//! compiles the apps again and none of the crates under them.
use std::{env, path::Path, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub fn emit() {
    // Stamped releases and Studio source archives need no Git checkout. For ordinary cargo
    // builds watch the actual worktree HEAD and branch, so a commit refreshes --version.
    let mut build = env::var("CRYPT_BUILD_NUMBER").ok();
    let mut commit = env::var("CRYPT_RELEASE_COMMIT").ok();
    for key in ["CRYPT_BUILD_NUMBER", "CRYPT_RELEASE_COMMIT"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    if (build.is_none() || commit.is_none()) && Path::new("../../.git").exists() {
        // HEAD holds the commit or names the branch, whose own file holds the commit. A packed branch has no such file
        // until its next commit; this worktree's log of HEAD changes with that one too. packed-refs is only for a
        // checkout that keeps no log: it is one file for every worktree, written anew whenever any branch is deleted.
        let path = |name: &str| git(&["rev-parse", "--git-path", name]).filter(|p| Path::new(p).exists());
        let branch = git(&["symbolic-ref", "-q", "HEAD"]).and_then(|b| path(&b));
        for path in [path("HEAD"), branch, path("logs/HEAD").or_else(|| path("packed-refs"))].into_iter().flatten() {
            println!("cargo:rerun-if-changed={path}");
        }
        build = build.or_else(|| git(&["rev-list", "--count", "HEAD"]));
        commit = commit.or_else(|| git(&["rev-parse", "HEAD"]));
    }
    // Names of their own: the apps also read the release's CRYPT_* variables, which are unset in ordinary builds.
    println!("cargo:rustc-env=INBOX_STAMP_BUILD={}", build.as_deref().unwrap_or("0"));
    println!("cargo:rustc-env=INBOX_STAMP_COMMIT={}", commit.as_deref().unwrap_or("unknown"));
}

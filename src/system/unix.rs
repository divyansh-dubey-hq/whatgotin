//! What macOS and Linux have in common.
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn is_admin() -> bool {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: takes nothing, changes nothing and can't fail.
    unsafe { geteuid() == 0 }
}

pub fn run_uninstaller(command: &str) -> anyhow::Result<i32> {
    let status = Command::new("/bin/sh").arg("-c").arg(command).status()?;
    Ok(status.code().unwrap_or(-1))
}

/// What is directly inside a folder. A missing folder has nothing.
pub fn names_in(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    match std::fs::read_dir(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        found => found?.map(|item| Ok(item?.path())).collect(),
    }
}

/// A package name goes to a package manager, so it must not look like an option.
pub fn plain_name(name: &str) -> anyhow::Result<&str> {
    if name.is_empty() || name.starts_with('-') || name.contains(char::is_whitespace) {
        anyhow::bail!("{name:?} is not a package name");
    }
    Ok(name)
}

//! Moves things to the trash of the system. Nothing in here deletes for good: what can't go to
//! the trash stays where it is, and that is an error.
use crate::held::Folder;
use anyhow::Context;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "linux", test))]
mod freedesktop;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(any(target_os = "linux", test))]
pub use self::freedesktop::decode_mount;
#[cfg(target_os = "linux")]
use self::linux::put;
#[cfg(target_os = "macos")]
use self::macos::put;
#[cfg(windows)]
use self::windows::put;

pub trait Trash {
    /// Takes `name` out of a folder that the caller holds, so that it can't be swapped meanwhile.
    fn put_from(&self, folder: &Folder, name: &OsStr) -> anyhow::Result<()>;

    /// Only for where nobody gains anything by swapping the folder.
    fn put(&self, path: &Path) -> anyhow::Result<()> {
        let folder = Folder::unheld(path.parent().context("it is not in a folder")?)?;
        self.put_from(&folder, path.file_name().context("it has no name")?)
    }
}

/// The Recycle Bin or trash.
pub struct SystemTrash;

impl Trash for SystemTrash {
    fn put_from(&self, folder: &Folder, name: &OsStr) -> anyhow::Result<()> {
        put(folder, name)
    }
}

/// A plain folder, for tests.
pub struct FolderTrash(pub PathBuf);

impl Trash for FolderTrash {
    fn put_from(&self, folder: &Folder, name: &OsStr) -> anyhow::Result<()> {
        fs::create_dir_all(&self.0)?;
        let trash = Folder::unheld(&self.0)?;
        let mut names = (1..).map(|n| n.to_string());
        let free = names.find(|name| !trash.has(name));
        Ok(folder.rename(name, &trash, free.unwrap())?)
    }
}

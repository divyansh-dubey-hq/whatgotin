use crate::held::Folder;
use anyhow::{Context, anyhow, bail};
use objc2_foundation::{NSFileManager, NSURL};
use std::ffi::OsStr;

/// Asks macOS itself. Asking Finder needs permission to control it.
pub fn put(folder: &Folder, name: &OsStr) -> anyhow::Result<()> {
    let is_folder = folder.is_folder(name)?;
    let id = folder.id(name)?;
    // macOS only takes a path, so this is asked at the last moment.
    let path = &folder.real()?.join(name);
    // macOS stops the program at a name that isn't proper text.
    path.to_str().context("macOS can't read its name")?;
    let url = if is_folder {
        NSURL::from_directory_path(path)
    } else {
        NSURL::from_file_path(path)
    };
    let url = url.context("macOS can't read its name")?;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| anyhow!("{error}"))?;
    // Another program may have made a new one by now, and that is fine.
    if folder.id(name).is_ok_and(|now| now == id) {
        bail!(
            "someone put another folder in the place of {} at the last moment, and what had this \
             name in there is in the trash now. Look there, and put it back",
            folder.real()?.display()
        );
    }
    Ok(())
}

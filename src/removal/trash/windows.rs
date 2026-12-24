//! The Recycle Bin.
use crate::held::Folder;
use crate::places;
use anyhow::{Context, anyhow, bail};
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::core::{HRESULT, HSTRING};

/// `RecycleItem` recycles or fails. The usual ways, `IFileOperation` and `SHFileOperation`, delete
/// for good what doesn't fit in the Recycle Bin.
pub fn put(folder: &Folder, name: &OsStr) -> anyhow::Result<()> {
    let path = &places::plain(&folder.real()?).join(name);
    let item = shell_item(path)?;
    // SAFETY: calls on objects that live until the end of this block.
    let recycled = unsafe {
        SHGetKnownFolderItem::<IShellItem>(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)
            .and_then(|bin| {
                let folder = item.GetParent()?;
                let source: ITransferSource = folder.BindToHandler(None, &BHID_Transfer)?;
                source.RecycleItem(&item, &bin, TSF_NORMAL.0 as u32)
            })
    };
    recycled.map_err(|error| anyhow!(reason(error.code())))?;
    if fs::symlink_metadata(exact(path)).is_ok() {
        bail!("Windows left it where it was");
    }
    Ok(())
}

/// Looks up a file the way Explorer does. That way takes `x.` for `x`, which can be another file,
/// so this makes sure that it found the right one.
fn shell_item(path: &Path) -> anyhow::Result<IShellItem> {
    let name = HSTRING::from(plain(path).as_os_str());
    // SAFETY: `name` outlives the calls, and the text is ours to free after copying it.
    let (item, found) = unsafe {
        // This fails if the thread already works in another mode. That one is fine too.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        SHCreateItemFromParsingName::<_, _, IShellItem>(&name, None).and_then(|item| {
            let text = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let found = PathBuf::from(HSTRING::from_wide(text.as_wide()).to_os_string());
            CoTaskMemFree(Some(text.0 as _));
            Ok((item, found))
        })
    }
    .map_err(|error| anyhow!(reason(error.code())))?;
    if !is_same(&exact(path), &found)? {
        bail!("the Recycle Bin can't handle its name");
    }
    Ok(item)
}

/// With `\` everywhere, because the shell doesn't know `/`.
fn plain(path: &Path) -> PathBuf {
    path.components().collect()
}

/// The spelling that Windows takes literally, for any name and any length.
fn exact(path: &Path) -> PathBuf {
    let path = plain(path);
    match path.components().next() {
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)) => {
            let mut exact = OsString::from(r"\\?\");
            exact.push(path);
            exact.into()
        }
        _ => path,
    }
}

/// Whether both are the same file, however they are spelled. Doesn't follow links.
fn is_same(a: &Path, b: &Path) -> anyhow::Result<bool> {
    let id = |path: &Path| {
        let file = OpenOptions::new()
            .access_mode(0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file stays open during the call, and `info` is ours.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
            .context("can't tell which file it is")?;
        let index = (info.nFileIndexHigh, info.nFileIndexLow);
        anyhow::Ok((info.dwVolumeSerialNumber, index))
    };
    Ok(id(a)? == id(b)?)
}

fn reason(code: HRESULT) -> String {
    const SHELL: i32 = 0x27;
    let text = match code {
        COPYENGINE_E_RECYCLE_SIZE_TOO_BIG => "it is too big for the Recycle Bin",
        COPYENGINE_E_RECYCLE_PATH_TOO_LONG | COPYENGINE_E_PATH_TOO_DEEP_SRC => {
            "its path is too long for the Recycle Bin"
        }
        COPYENGINE_E_RECYCLE_FORCE_NUKE | COPYENGINE_E_RECYCLE_BIN_NOT_FOUND => {
            "this disk has no Recycle Bin, or it is turned off"
        }
        // The second one is what a program that is running gets.
        COPYENGINE_E_SHARING_VIOLATION_SRC | COPYENGINE_E_SHARING_VIOLATION_DEST => {
            "a program is using it"
        }
        COPYENGINE_E_ACCESS_DENIED_SRC | COPYENGINE_E_REQUIRES_ELEVATION => {
            "Windows doesn't allow it"
        }
        // Windows has no text for the others of this kind, or a wrong one.
        _ if (code.0 >> 16) & 0x1fff == SHELL => {
            return format!("the Recycle Bin refused it ({:#010x})", code.0);
        }
        _ => return code.message(),
    };
    text.into()
}

/// These only look things up. The tests that really recycle are in `super::tests`.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::link_dir;
    use windows::Win32::Foundation::E_ACCESSDENIED;

    #[test]
    fn finds_files_and_folders_with_long_paths() {
        let dir = tempfile::tempdir().unwrap();
        let mut folder = dir.path().to_path_buf();
        while folder.as_os_str().len() < 300 {
            folder.push("a folder with a long name");
        }
        let file = folder.join("file.txt");
        fs::create_dir_all(exact(&folder)).unwrap();
        fs::write(exact(&file), "1").unwrap();
        for path in [&file, &folder, dir.path()] {
            assert!(shell_item(path).is_ok(), "{:?}", shell_item(path));
        }
    }

    #[test]
    fn never_takes_another_file_for_this_one() {
        let dir = tempfile::tempdir().unwrap();
        // Windows reads `x.` as `x` in most places, but both can be there.
        for (asked, other) in [("x.", "x"), ("y ", "y")] {
            let (asked, other) = (dir.path().join(asked), dir.path().join(other));
            fs::write(exact(&asked), "1").unwrap();
            assert!(shell_item(&asked).is_err(), "{asked:?}");
            fs::write(&other, "2").unwrap();
            let error = shell_item(&asked).unwrap_err().to_string();
            assert!(error.contains("name"), "{error}");
            assert!(shell_item(&other).is_ok());
        }
        assert!(shell_item(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn a_link_is_not_what_it_points_to() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, link) = (dir.path().join("folder"), dir.path().join("link"));
        fs::create_dir(&folder).unwrap();
        link_dir(&folder, &link);
        assert!(is_same(&link, &link).unwrap());
        assert!(!is_same(&link, &folder).unwrap());
        // Also when the other end is gone.
        fs::remove_dir(&folder).unwrap();
        assert!(shell_item(&link).is_ok(), "{:?}", shell_item(&link));
    }

    #[test]
    fn says_why_the_recycle_bin_refused() {
        assert_eq!(
            reason(COPYENGINE_E_RECYCLE_SIZE_TOO_BIG),
            "it is too big for the Recycle Bin"
        );
        let off = reason(COPYENGINE_E_RECYCLE_FORCE_NUKE);
        assert!(off.contains("turned off"), "{off}");
        let running = reason(COPYENGINE_E_SHARING_VIOLATION_DEST);
        assert_eq!(running, "a program is using it");
        // Windows has no text, or a wrong one, for the others of this kind.
        let other = reason(COPYENGINE_E_CANCELLED);
        assert_eq!(other, "the Recycle Bin refused it (0x80270001)");
        assert!(!reason(E_ACCESSDENIED).is_empty());
    }
}

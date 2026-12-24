use super::{elsewhere, not_ours, single};
use crate::places::{APP, plain};
use crate::run::random_number;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::*;

/// Where an open file or folder really is, without any links.
pub fn real_path(file: &File) -> io::Result<PathBuf> {
    let mut text = vec![0; 1024];
    loop {
        // SAFETY: the file stays open during the call, which gets the real length of `text`.
        let length = unsafe {
            let file = HANDLE(file.as_raw_handle());
            GetFinalPathNameByHandleW(file, &mut text, FILE_NAME_NORMALIZED)
        } as usize;
        match text.get(..length) {
            Some([]) => return Err(io::Error::last_os_error()),
            Some(found) => return Ok(OsString::from_wide(found).into()),
            None => text.resize(length, 0),
        }
    }
}

/// A folder that nobody can move, replace or turn into a link for as long as this exists. The same
/// goes for every folder above it.
pub struct Folder {
    real: PathBuf,
    /// A file of our own that is open in there. Windows doesn't move or delete the folders above an
    /// open file. Only holding the folder itself isn't enough: someone could still empty it, and
    /// then turn it into a link where it is. Windows deletes this file as soon as it is closed.
    _pin: Option<File>,
}

impl Folder {
    /// Follows links, so `is_fine` is asked about where the folder really is.
    pub fn open(path: &Path, is_fine: impl Fn(&Path) -> bool) -> io::Result<Folder> {
        Folder::hold(path, FILE_FLAG_BACKUP_SEMANTICS, is_fine)
    }

    /// Fails if there is a link at the end of the path.
    pub fn open_no_link(path: &Path) -> io::Result<Folder> {
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        Folder::hold(path, flags, |_| true)
    }

    /// Only the path. Without admin rights, nobody gains anything by swapping it.
    pub fn unheld(path: &Path) -> io::Result<Folder> {
        Ok(Folder {
            real: path.to_path_buf(),
            _pin: None,
        })
    }

    fn hold(
        path: &Path,
        flags: FILE_FLAGS_AND_ATTRIBUTES,
        is_fine: impl Fn(&Path) -> bool,
    ) -> io::Result<Folder> {
        let folder = File::options()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .custom_flags(flags.0)
            .open(path)?;
        let data = folder.metadata()?;
        if data.is_symlink() {
            return Err(io::Error::other(format!(
                "{} is a link",
                plain(path).display()
            )));
        }
        if !data.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let real = real_path(&folder)?;
        if !is_fine(&real) {
            return Err(elsewhere());
        }
        let pin = File::options()
            .write(true)
            .create_new(true)
            .access_mode((DELETE | FILE_WRITE_DATA).0)
            // Not for deleting, or others could move it out of the way.
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .attributes((FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_TEMPORARY).0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
            .open(real.join(format!(".{APP}-{:016x}.tmp", random_number())))?;
        // From here on nothing can be swapped. Until now it could.
        if real_path(&pin)?.parent() != Some(&real) {
            return Err(elsewhere());
        }
        Ok(Folder {
            real,
            _pin: Some(pin),
        })
    }

    /// Where it really is.
    pub fn real(&self) -> io::Result<PathBuf> {
        Ok(self.real.clone())
    }

    fn at(&self, name: &OsStr) -> io::Result<PathBuf> {
        Ok(self.real.join(single(name)?))
    }

    /// Opens a folder in this one. Never follows a link.
    pub fn inner(&self, name: impl AsRef<OsStr>) -> io::Result<Folder> {
        Folder::open_no_link(&self.at(name.as_ref())?)
    }

    pub fn make(&self, name: impl AsRef<OsStr>) -> io::Result<Folder> {
        let name = name.as_ref();
        fs::create_dir(self.at(name)?)?;
        self.inner(name)
    }

    /// Makes a new file. Never writes over one that is there, or where a link leads.
    pub fn create(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        File::create_new(self.at(name.as_ref())?)
    }

    /// Opens a file of ours, or makes it. Never follows a link.
    pub fn open_or_create(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        self.open_ours(name.as_ref(), &mut options)
    }

    pub fn open_to_read(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        self.open_ours(name.as_ref(), File::options().read(true))
    }

    fn open_ours(&self, name: &OsStr, options: &mut OpenOptions) -> io::Result<File> {
        let options = options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
        let file = options.open(self.at(name)?)?;
        match file.metadata()?.is_file() {
            true => Ok(file),
            false => Err(not_ours()),
        }
    }

    /// Moves something from this folder to another one.
    pub fn rename(
        &self,
        name: impl AsRef<OsStr>,
        to: &Folder,
        new: impl AsRef<OsStr>,
    ) -> io::Result<()> {
        fs::rename(self.at(name.as_ref())?, to.at(new.as_ref())?)
    }

    pub fn remove_file(&self, name: impl AsRef<OsStr>) -> io::Result<()> {
        fs::remove_file(self.at(name.as_ref())?)
    }

    pub fn remove_folder(&self, name: impl AsRef<OsStr>) -> io::Result<()> {
        fs::remove_dir(self.at(name.as_ref())?)
    }

    /// Fails if there is nothing with this name. A link is not a folder.
    pub fn is_folder(&self, name: impl AsRef<OsStr>) -> io::Result<bool> {
        Ok(fs::symlink_metadata(self.at(name.as_ref())?)?.is_dir())
    }

    pub fn names(&self) -> io::Result<Vec<OsString>> {
        fs::read_dir(&self.real)?
            .map(|item| Ok(item?.file_name()))
            .collect()
    }
}

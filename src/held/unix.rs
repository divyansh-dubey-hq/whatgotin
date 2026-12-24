use super::{elsewhere, not_ours, single};
use libc::{c_int, c_uint};
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::{self, File, Metadata, Permissions};
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

/// Where an open file or folder really is, without any links.
#[cfg(target_os = "linux")]
pub fn real_path(file: &File) -> io::Result<PathBuf> {
    fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// Where an open file or folder really is, without any links.
#[cfg(target_os = "macos")]
pub fn real_path(file: &File) -> io::Result<PathBuf> {
    let mut text = [0_u8; libc::PATH_MAX as usize];
    // SAFETY: `text` has room for the longest path there is, and the file stays open.
    done(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, text.as_mut_ptr()) })?;
    let end = text.iter().position(|byte| *byte == 0).unwrap_or_default();
    Ok(OsStr::from_bytes(&text[..end]).into())
}

fn done(result: c_int) -> io::Result<()> {
    match result {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

fn text(name: &OsStr) -> io::Result<CString> {
    Ok(CString::new(single(name)?.as_bytes())?)
}

fn is_root() -> bool {
    // SAFETY: takes nothing, changes nothing and can't fail.
    unsafe { libc::geteuid() == 0 }
}

/// Who the things belong to that we make in the home folder: the user and the group. With admin rights
/// that is whoever has this home folder, and so with `sudo` the user who typed it. They couldn't use
/// what belongs to the administrator.
pub fn owner() -> (u32, u32) {
    let home = dirs::home_dir().and_then(|home| fs::metadata(home).ok());
    match home {
        Some(home) if is_root() => (home.uid(), home.gid()),
        // SAFETY: these take nothing, change nothing and can't fail.
        _ => unsafe { (libc::geteuid(), libc::getegid()) },
    }
}

/// Gives something that we have just made to the user. Only an administrator can do that, and
/// without admin rights it is theirs already.
fn give(file: &File, user: u32, group: u32) -> io::Result<()> {
    if !is_root() || file.metadata()?.uid() == user {
        return Ok(());
    }
    fchown(file, Some(user), Some(group))
}

/// An open folder. Everything goes through the open one, so it doesn't matter what its path leads to
/// by then. What is made in it belongs to whoever owns the folder. With `sudo` that is the user, who
/// couldn't change it later if it belonged to the administrator.
pub struct Folder {
    open: File,
}

impl Folder {
    /// Follows links, so `is_fine` is asked about where the folder really is.
    pub fn open(path: &Path, is_fine: impl Fn(&Path) -> bool) -> io::Result<Folder> {
        let folder = Folder::open_with(path, 0)?;
        match is_fine(&folder.real()?) {
            true => Ok(folder),
            false => Err(elsewhere()),
        }
    }

    /// Fails if there is a link at the end of the path.
    pub fn open_no_link(path: &Path) -> io::Result<Folder> {
        let is_link = fs::symlink_metadata(path)?.is_symlink();
        Folder::open_with(path, libc::O_NOFOLLOW).map_err(|error| match is_link {
            true => io::Error::other(format!("{} is a link", path.display())),
            false => error,
        })
    }

    /// Without admin rights, nobody gains anything by swapping it. It is held all the same, because
    /// that takes nothing here.
    pub fn unheld(path: &Path) -> io::Result<Folder> {
        Folder::open_with(path, 0)
    }

    fn open_with(path: &Path, flags: c_int) -> io::Result<Folder> {
        let open = File::options()
            .read(true)
            .custom_flags(flags | libc::O_DIRECTORY)
            .open(path)?;
        Ok(Folder { open })
    }

    /// Opens a folder, or makes it with everything above it that is missing. Follows links in what
    /// is there. But an administrator only makes something where it belongs to this user anyway, and
    /// so never in a folder of the system.
    pub fn open_or_make_for(path: &Path, user: u32) -> anyhow::Result<Folder> {
        let (folder, missing) = Folder::open_what_is_there(path, |_, _| true)?;
        if is_root() && folder.data()?.uid() != user {
            let folder = folder.real()?;
            anyhow::bail!("{} belongs to someone else", folder.display());
        }
        Ok(folder.make_all(missing)?)
    }

    /// Where it really is right now.
    pub fn real(&self) -> io::Result<PathBuf> {
        real_path(&self.open)
    }

    pub fn data(&self) -> io::Result<Metadata> {
        self.open.metadata()
    }

    /// Keeps other users of this computer out.
    pub fn make_private(&self) -> io::Result<()> {
        match self.data()?.mode() & 0o777 {
            0o700 => Ok(()),
            _ => self.open.set_permissions(Permissions::from_mode(0o700)),
        }
    }

    /// Opens something in this folder. Never follows a link.
    fn open_at(&self, name: &CStr, flags: c_int, mode: c_uint) -> io::Result<File> {
        let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `name` ends in a zero and outlives the call, and the folder stays open.
        let file = unsafe { libc::openat(self.open.as_raw_fd(), name.as_ptr(), flags, mode) };
        done(file)?;
        // SAFETY: it has just been opened, and nobody else knows about it.
        Ok(unsafe { File::from_raw_fd(file) })
    }

    /// Opens a folder in this one. Never follows a link.
    pub fn inner(&self, name: impl AsRef<OsStr>) -> io::Result<Folder> {
        let name = name.as_ref();
        let flags = libc::O_RDONLY | libc::O_DIRECTORY;
        match self.open_at(&text(name)?, flags, 0) {
            Ok(open) => Ok(Folder { open }),
            Err(_) if self.kind(name).is_ok_and(|kind| kind == libc::S_IFLNK) => {
                let path = self.real()?.join(name);
                Err(io::Error::other(format!("{} is a link", path.display())))
            }
            Err(error) => Err(error),
        }
    }

    /// Makes a folder that only its owner can open.
    pub fn make(&self, name: impl AsRef<OsStr>) -> io::Result<Folder> {
        let owner = self.data()?;
        self.make_for(name, owner.uid(), owner.gid())
    }

    pub fn make_for(&self, name: impl AsRef<OsStr>, user: u32, group: u32) -> io::Result<Folder> {
        let path = text(name.as_ref())?;
        // SAFETY: `path` ends in a zero and outlives the call, and the folder stays open.
        done(unsafe { libc::mkdirat(self.open.as_raw_fd(), path.as_ptr(), 0o700) })?;
        let made = self.inner(name)?;
        if is_root() {
            // Someone may have put another folder there since, and that isn't ours to give away.
            let is_ours = [0, user].contains(&made.data()?.uid()) && made.names()?.is_empty();
            if !is_ours {
                return Err(elsewhere());
            }
        }
        give(&made.open, user, group)?;
        Ok(made)
    }

    /// Makes a new file that only its owner can read. Never writes over one that is there, or where
    /// a link leads.
    pub fn create(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        let file = self.open_at(&text(name.as_ref())?, flags, 0o600)?;
        let owner = self.data()?;
        give(&file, owner.uid(), owner.gid())?;
        Ok(file)
    }

    /// Opens a file of ours, or makes it. Never follows a link.
    pub fn open_or_create(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        let name = name.as_ref();
        match self.open_ours(name, libc::O_RDWR) {
            Err(e) if e.kind() == ErrorKind::NotFound => match self.create(name) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    self.open_ours(name, libc::O_RDWR)
                }
                made => made,
            },
            found => found,
        }
    }

    pub fn open_to_read(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        self.open_ours(name.as_ref(), libc::O_RDONLY)
    }

    fn open_ours(&self, name: &OsStr, flags: c_int) -> io::Result<File> {
        // Some things, such as pipes, make us wait when they are opened.
        let file = self.open_at(&text(name)?, flags | libc::O_NONBLOCK, 0)?;
        let data = file.metadata()?;
        // With a second name, it could be a file of the system.
        match data.is_file() && data.nlink() == 1 {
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
        let (name, new) = (text(name.as_ref())?, text(new.as_ref())?);
        let (from, to) = (self.open.as_raw_fd(), to.open.as_raw_fd());
        // SAFETY: both names end in a zero and outlive the call, and both folders stay open.
        done(unsafe { libc::renameat(from, name.as_ptr(), to, new.as_ptr()) })
    }

    pub fn remove_file(&self, name: impl AsRef<OsStr>) -> io::Result<()> {
        self.remove(name.as_ref(), 0)
    }

    pub fn remove_folder(&self, name: impl AsRef<OsStr>) -> io::Result<()> {
        self.remove(name.as_ref(), libc::AT_REMOVEDIR)
    }

    fn remove(&self, name: &OsStr, flags: c_int) -> io::Result<()> {
        let name = text(name)?;
        // SAFETY: `name` ends in a zero and outlives the call, and the folder stays open.
        done(unsafe { libc::unlinkat(self.open.as_raw_fd(), name.as_ptr(), flags) })
    }

    /// Fails if there is nothing with this name. A link is not a folder.
    pub fn is_folder(&self, name: impl AsRef<OsStr>) -> io::Result<bool> {
        Ok(self.kind(name.as_ref())? == libc::S_IFDIR)
    }

    /// Tells this one apart from everything else that could get the same name.
    pub fn id(&self, name: impl AsRef<OsStr>) -> io::Result<(libc::dev_t, libc::ino_t)> {
        let data = self.look_at(name.as_ref())?;
        Ok((data.st_dev, data.st_ino))
    }

    /// What there is with this name, without following a link.
    fn kind(&self, name: &OsStr) -> io::Result<libc::mode_t> {
        Ok(self.look_at(name)?.st_mode & libc::S_IFMT)
    }

    fn look_at(&self, name: &OsStr) -> io::Result<libc::stat> {
        let name = text(name)?;
        // SAFETY: `stat` is plain numbers, so zeros are fine.
        let mut data: libc::stat = unsafe { std::mem::zeroed() };
        let flags = libc::AT_SYMLINK_NOFOLLOW;
        // SAFETY: `name` ends in a zero, `data` is ours, and the folder stays open.
        let found =
            unsafe { libc::fstatat(self.open.as_raw_fd(), name.as_ptr(), &mut data, flags) };
        done(found)?;
        Ok(data)
    }

    pub fn names(&self) -> io::Result<Vec<OsString>> {
        let list = self.open_at(c".", libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
        let mut names = Vec::new();
        // SAFETY: `folder` is only used here and closed at the end. Each entry is read before the
        // next call, and its name ends in a zero.
        unsafe {
            let folder = libc::fdopendir(list.into_raw_fd());
            if folder.is_null() {
                return Err(io::Error::last_os_error());
            }
            loop {
                let entry = libc::readdir(folder);
                if entry.is_null() {
                    break;
                }
                let name = CStr::from_ptr((&raw const (*entry).d_name).cast());
                let name = OsStr::from_bytes(name.to_bytes());
                if name != "." && name != ".." {
                    names.push(name.to_os_string());
                }
            }
            libc::closedir(folder);
        }
        Ok(names)
    }
}

/// Whether only an administrator can change what is at this path: the folder itself, everything
/// above it, and where the links on the way lead.
pub fn is_only_for_root(path: &Path, links: u32) -> bool {
    path.is_absolute()
        && links < 20
        && path.ancestors().all(|folder| {
            let Ok(data) = fs::symlink_metadata(folder) else {
                return false;
            };
            if data.uid() != 0 {
                return false;
            }
            if !data.is_symlink() {
                return data.mode() & 0o022 == 0;
            }
            // macOS has some of these, such as `/var`.
            let above = folder.parent().unwrap_or(folder);
            fs::read_link(folder).is_ok_and(|to| is_only_for_root(&above.join(to), links + 1))
        })
}

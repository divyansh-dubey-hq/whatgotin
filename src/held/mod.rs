//! Files and folders that stay the ones we looked at.
//!
//! Any program can put a link in a folder that it may write in, so a path can lead somewhere else a
//! moment after it was checked. That matters with admin rights, because then we can change files that
//! the other program can't. So what we open is asked where it really is, and from there on we only
//! use what is open, and never go back to the path.
use crate::places::{Places, plain};
use anyhow::Context;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::path::{Component, Path};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use self::unix::{Folder, owner, real_path};
#[cfg(windows)]
pub use self::windows::{Folder, real_path};

pub fn elsewhere() -> io::Error {
    io::Error::other("it is linked to another place")
}

pub fn not_a_file() -> io::Error {
    io::Error::other("it is not a normal file")
}

fn not_ours() -> io::Error {
    io::Error::other("it is a link, and not a file of ours")
}

/// The name of one thing in a folder. Never a way out of that folder.
fn single(name: &OsStr) -> io::Result<&OsStr> {
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(only)), None) if only == name => Ok(name),
        _ => Err(io::Error::other(format!("{name:?} is not a name"))),
    }
}

impl Folder {
    /// Makes a folder of ours, and everything above it that is missing. If there is one already, it
    /// must not be a link.
    pub fn make_ours(path: &Path) -> anyhow::Result<Folder> {
        let name = path.file_name().context("it has no name")?;
        let above = path.parent().context("it is not in a folder")?;
        #[cfg(windows)]
        let above = Folder::open_or_make(above, |_, _| true)?;
        #[cfg(unix)]
        let above = Folder::open_or_make_for(above, unix::owner().0)?;
        Ok(above.folder(name)?)
    }

    /// The text of a file of ours. Never follows a link.
    pub fn read(&self, name: impl AsRef<OsStr>) -> io::Result<Vec<u8>> {
        let mut text = Vec::new();
        self.open_to_read(name)?.read_to_end(&mut text)?;
        Ok(text)
    }

    /// Opens a folder in this one, or makes it. Never follows a link.
    pub fn folder(&self, name: impl AsRef<OsStr>) -> io::Result<Folder> {
        let name = name.as_ref();
        self.find_or_make(name, || self.make(name))
    }

    /// Another program may make the same folder at the same moment. Then that one is just as good.
    pub fn find_or_make(
        &self,
        name: &OsStr,
        make: impl FnOnce() -> io::Result<Folder>,
    ) -> io::Result<Folder> {
        match self.inner(name) {
            Err(e) if e.kind() == ErrorKind::NotFound => match make() {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => self.inner(name),
                made => made,
            },
            found => found,
        }
    }

    /// Opens a folder, or makes it with everything above it that is missing. Follows links in what
    /// is there already, so `is_fine` is asked about that: the path, and where it really is.
    pub fn open_or_make(path: &Path, is_fine: impl Fn(&Path, &Path) -> bool) -> io::Result<Folder> {
        let (folder, missing) = Folder::open_what_is_there(path, is_fine)?;
        folder.make_all(missing)
    }

    /// Opens the lowest folder on this path that is there. Also returns the names of the missing
    /// ones, the last one first.
    fn open_what_is_there(
        path: &Path,
        is_fine: impl Fn(&Path, &Path) -> bool,
    ) -> io::Result<(Folder, Vec<&OsStr>)> {
        let mut there = path;
        let mut missing = Vec::new();
        loop {
            match Folder::open(there, |real| is_fine(there, real)) {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let (Some(name), Some(above)) = (there.file_name(), there.parent()) else {
                        return Err(e);
                    };
                    missing.push(name);
                    there = above;
                }
                found => return Ok((found?, missing)),
            }
        }
    }

    fn make_all(self, missing: Vec<&OsStr>) -> io::Result<Folder> {
        let mut names = missing.into_iter().rev();
        names.try_fold(self, |folder, name| folder.folder(name))
    }

    /// Whether there is anything with this name, even a link that leads nowhere.
    pub fn has(&self, name: impl AsRef<OsStr>) -> bool {
        self.is_folder(name).is_ok()
    }

    /// Writes a file so that a crash leaves either the old version or the new one, never half.
    pub fn write_whole(&self, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
        self.write_as(name, bytes, |_| Ok(()))
    }

    /// The same for a program, which everyone may start.
    pub fn write_program(&self, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
        self.write_as(name, bytes, |_file| {
            #[cfg(unix)]
            _file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
            Ok(())
        })
    }

    fn write_as(
        &self,
        name: &str,
        bytes: &[u8],
        finish: impl Fn(&File) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        let part = format!("{name}.new");
        let write = || {
            // From a crash, or a link that would make us write in another place. Windows has links
            // that count as folders. A real folder with something in it stays.
            if self.has(&part) {
                self.remove_file(&part)
                    .or_else(|_| self.remove_folder(&part))?;
            }
            let mut file = self.create(&part)?;
            file.write_all(bytes)?;
            finish(&file)?;
            // Windows can't move it while it is open.
            drop(file);
            self.rename(&part, self, name)
                .inspect_err(|_| drop(self.remove_file(&part)))
        };
        write().with_context(|| {
            let folder = self.real().unwrap_or_default();
            format!("can't write {}", plain(&folder).join(name).display())
        })
    }
}

/// Opens a normal file for reading. A pipe or a device could make us wait forever.
pub fn open_plain(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NONBLOCK | libc::O_NOCTTY,
    );
    if !fs::metadata(path)?.is_file() {
        return Err(not_a_file());
    }
    let file = options.open(path)?;
    // It could be another one by now.
    match file.metadata()?.is_file() {
        true => Ok(file),
        false => Err(not_a_file()),
    }
}

/// Reads a normal file that isn't longer than this.
pub fn read_plain(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    let length = open_plain(path)?.take(most + 1).read_to_end(&mut text)?;
    match length as u64 > most {
        true => Err(io::Error::other("it is too long")),
        false => Ok(text),
    }
}

/// Opens a settings file. With admin rights only one that is really in the place its path says, or
/// any program could make us read or write a file of the system. Without them, a link leads to
/// nothing that your other programs can't change.
pub fn open_settings(
    path: &Path,
    places: &Places,
    is_admin: bool,
    for_writing: bool,
) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(for_writing);
    // Or a pipe would make us wait until someone writes something in it.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NONBLOCK | libc::O_NOCTTY,
    );
    if !is_admin {
        let file = options.open(path)?;
        // Only Windows never opens a folder like this.
        return match file.metadata()?.is_dir() {
            true => Err(not_a_file()),
            false => Ok(file),
        };
    }
    // Some things, such as devices, do something just because they are opened. So look first.
    if !fs::metadata(path)?.is_file() {
        return Err(not_a_file());
    }
    if places.leads_elsewhere(path) {
        return Err(elsewhere());
    }
    let file = options.open(path)?;
    check_open(&file, path, places)?;
    Ok(file)
}

/// The path can lead to another file since we looked, so this only asks the one that is open.
fn check_open(file: &File, path: &Path, places: &Places) -> io::Result<()> {
    let data = file.metadata()?;
    if !data.is_file() {
        return Err(not_a_file());
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&data) > 1 {
        return Err(elsewhere());
    }
    match places.is_in_its_place(path, &real_path(file)?) {
        true => Ok(()),
        false => Err(elsewhere()),
    }
}

/// The text of a settings file, if it may be read.
pub fn read_settings(path: &Path, places: &Places, is_admin: bool) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    open_settings(path, places, is_admin, false)?.read_to_end(&mut text)?;
    Ok(text)
}

/// Writes into the open file, which keeps its owner, its permissions and any link to it.
pub fn write_over(file: &mut File, text: &[u8]) -> io::Result<()> {
    file.rewind()?;
    file.write_all(text)?;
    file.set_len(text.len() as u64)
}

/// Whether other programs could have changed what is in this folder, or put another one in its
/// place. In doubt, they could.
pub fn others_can_write(folder: &Path) -> bool {
    #[cfg(windows)]
    {
        let _ = folder;
        true
    }
    #[cfg(unix)]
    !unix::is_only_for_root(folder, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pc::Pc;
    use crate::test_support::{link_dir, swap};
    use std::path::PathBuf;

    /// A folder in some others, and one of the system with the same things in it.
    fn setup() -> Pc {
        let pc = Pc::new();
        for (folder, text) in [("home/a/b/held", "mine"), ("system", "system")] {
            pc.write(&format!("{folder}/x"), text);
        }
        for folder in ["system/held", "system/b/held"] {
            pc.write(&format!("{folder}/x"), "system");
        }
        fs::create_dir(pc.path("other")).unwrap();
        pc
    }

    #[test]
    #[cfg(unix)]
    fn a_file_is_told_apart_from_another_one_with_its_name() {
        let pc = setup();
        let folder = Folder::unheld(&pc.path("home/a/b/held")).unwrap();
        let id = folder.id("x").unwrap();
        folder.rename("x", &folder, "y").unwrap();
        folder.create("x").unwrap();
        assert_ne!(folder.id("x").unwrap(), id);
        assert_eq!(folder.id("y").unwrap(), id);
    }

    #[test]
    fn a_folder_that_somebody_else_makes_first_is_used() {
        let pc = setup();
        let above = Folder::unheld(&pc.path("home")).unwrap();
        let name = OsStr::new("new");
        let made = above.find_or_make(name, || {
            pc.write("home/new/theirs", "x");
            above.make(name)
        });
        assert!(made.unwrap().has("theirs"));
        // But not if it is a link.
        let name = OsStr::new("link");
        let made = above.find_or_make(name, || {
            link_dir(&pc.path("system"), &pc.path("home/link"));
            above.make(name)
        });
        assert!(made.is_err());
    }

    #[test]
    fn a_link_that_appears_right_before_a_settings_file_is_opened_is_noticed() {
        let pc = Pc::new();
        for folder in ["home/.config/fish", "system"] {
            pc.write(&format!("{folder}/config.fish"), "text");
        }
        let path = pc.path("home/.config/fish/config.fish");
        let check = |file: &File| check_open(file, &path, &pc.places);
        check(&File::open(&path).unwrap()).unwrap();
        assert!(swap(&pc.path("home/.config/fish"), &pc.path("system")));
        let error = check(&File::open(&path).unwrap()).unwrap_err();
        assert!(error.to_string().contains("another place"), "{error}");
        // And one that is gone again doesn't help, because the wrong file is still open.
        let other = File::open(pc.path("system/config.fish")).unwrap();
        assert!(check(&other).is_err());
    }

    /// Every file below here, with its text.
    fn all(folder: &Path) -> Vec<(PathBuf, String)> {
        let mut found = Vec::new();
        for item in fs::read_dir(folder).unwrap().flatten() {
            match item.path().is_dir() {
                true => found.extend(all(&item.path())),
                false => found.push((item.path(), fs::read_to_string(item.path()).unwrap())),
            }
        }
        found.sort();
        found
    }

    #[test]
    fn a_held_folder_stays_the_same_whatever_others_do() {
        for (swapped, other) in [
            ("home/a/b/held", "system"),
            ("home/a/b", "system/b"),
            ("home/a", "system"),
        ] {
            let pc = setup();
            let path = pc.path("home/a/b/held");
            let system = all(&pc.path("system"));
            let folder = Folder::open(&path, |real| pc.places.is_exactly(&path, real)).unwrap();
            let worked = swap(&pc.path(swapped), &pc.path(other));
            // Windows doesn't allow it. Elsewhere it changes nothing for what is already open.
            assert_eq!(worked, cfg!(unix), "{swapped}");
            folder.create("new").unwrap().write_all(b"from us").unwrap();
            folder.make("made").unwrap().create("inside").unwrap();
            folder.write_whole("whole", b"from us").unwrap();
            let elsewhere = Folder::unheld(&pc.path("other")).unwrap();
            folder.rename("new", &elsewhere, "new").unwrap();
            assert_eq!(all(&pc.path("system")), system, "{swapped}");
            assert_eq!(all(&pc.path("other")).len(), 1);
        }
    }

    #[test]
    fn without_holding_it_the_folder_can_be_swapped() {
        let pc = setup();
        // Or the test above would prove nothing.
        assert!(swap(&pc.path("home/a/b/held"), &pc.path("system")));
        assert_eq!(pc.read("home/a/b/held/x"), "system");
        #[cfg(windows)]
        {
            let pc = setup();
            let path = pc.path("home/a/b/held");
            let only_open = {
                use std::os::windows::fs::OpenOptionsExt;
                let mut options = File::options();
                // To list it, and not shared for moving or deleting it.
                options.access_mode(1).share_mode(1 | 2);
                options.custom_flags(0x0200_0000).open(&path).unwrap()
            };
            assert!(swap(&path, &pc.path("system")));
            assert_eq!(pc.read("home/a/b/held/x"), "system");
            drop(only_open);
        }
    }

    #[test]
    fn holding_a_folder_leaves_nothing_behind() {
        let pc = setup();
        let path = pc.path("home/a/b/held");
        let folder = Folder::unheld(&path).unwrap();
        let before = folder.names().unwrap();
        for _ in 0..2 {
            let one = Folder::open(&path, |_| true).unwrap();
            let two = Folder::open_no_link(&path).unwrap();
            assert!(one.has("x") && two.has("x") && !one.has("y"));
        }
        assert_eq!(folder.names().unwrap(), before);
        fs::remove_dir_all(pc.path("home/a")).unwrap();
    }

    #[test]
    fn a_folder_that_leads_elsewhere_is_not_used() {
        let pc = setup();
        let link = pc.path("home/link");
        link_dir(&pc.path("system"), &link);
        let system = all(&pc.path("system"));
        let is_fine = |path: &Path, real: &Path| pc.places.is_exactly(path, real);
        for path in ["home/link", "home/link/held", "home/link/new/folder"] {
            let error = Folder::open_or_make(&pc.path(path), is_fine).err().unwrap();
            assert!(error.to_string().contains("link"), "{path}: {error}");
        }
        assert!(Folder::open_no_link(&link).is_err());
        let home = Folder::open_no_link(&pc.path("home")).unwrap();
        for error in [home.inner("link").err(), home.folder("link").err()] {
            assert!(error.unwrap().to_string().contains("link"));
        }
        assert_eq!(all(&pc.path("system")), system);
        assert!(!pc.path("system/new").exists());
    }

    #[test]
    fn makes_the_folders_that_are_missing() {
        let pc = setup();
        let path = pc.path("home/a/new/folder");
        let is_fine = |path: &Path, real: &Path| pc.places.is_exactly(path, real);
        for _ in 0..2 {
            let folder = Folder::open_or_make(&path, is_fine).unwrap();
            assert!(pc.places.is_exactly(&path, &folder.real().unwrap()));
        }
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    }

    #[test]
    fn a_name_is_never_a_way_out() {
        let pc = setup();
        let folder = Folder::unheld(&pc.path("home/a/b")).unwrap();
        let mut bad = vec!["", ".", "..", "../b", "held/x", "/x"];
        if cfg!(windows) {
            bad.extend([r"held\x", r"C:\x", "C:"]);
        }
        for name in bad {
            assert!(!folder.has(name), "{name:?}");
            assert!(folder.create(name).is_err(), "{name:?}");
            assert!(folder.rename("held", &folder, name).is_err(), "{name:?}");
        }
    }

    /// The folder is swapped after the file was checked and read, and before it is written.
    #[test]
    fn a_settings_file_is_written_where_it_was_read() {
        let pc = Pc::new();
        pc.write("home/.config/fish/config.fish", "mine");
        pc.write("system/config.fish", "system");
        let path = pc.path("home/.config/fish/config.fish");
        let mut file = open_settings(&path, &pc.places, true, true).unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        swap(&pc.path("home/.config/fish"), &pc.path("system"));
        write_over(&mut file, b"new").unwrap();
        drop(file);
        assert_eq!(text, "mine");
        assert_eq!(pc.read("system/config.fish"), "system");
        let folders = ["fish", "fish.away", "fish.out"];
        let texts = folders.map(|f| fs::read(pc.path(&format!("home/.config/{f}/config.fish"))));
        assert!(texts.iter().any(|t| matches!(t, Ok(t) if t == b"new")));
    }

    #[test]
    fn a_program_is_replaced_as_a_whole() {
        let pc = Pc::new();
        // Half of one, from a crash.
        pc.write("home/tool.new", "ha");
        let folder = Folder::open(&pc.path("home"), |_| true).unwrap();
        for text in ["version 1", "2"] {
            folder.write_program("tool", text.as_bytes()).unwrap();
            assert_eq!(pc.read("home/tool"), text);
            assert!(!folder.has("tool.new"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(pc.path("home/tool")).unwrap().permissions();
                assert_eq!(mode.mode() & 0o777, 0o755);
            }
        }
        // What is in the way stays, and nothing else is left.
        pc.write("home/folder/mine", "mine");
        folder.write_program("folder", b"1").unwrap_err();
        assert!(!folder.has("folder.new"));
        assert_eq!(pc.read("home/folder/mine"), "mine");
    }

    #[test]
    fn a_shorter_text_leaves_nothing_of_the_longer_one() {
        let pc = Pc::new();
        for text in ["a much longer text\n", "", "x"] {
            pc.write("home/.bashrc", "the old text\n");
            let path = pc.path("home/.bashrc");
            let mut file = open_settings(&path, &pc.places, true, true).unwrap();
            write_over(&mut file, text.as_bytes()).unwrap();
            drop(file);
            assert_eq!(pc.read("home/.bashrc"), text);
        }
    }

    #[test]
    fn with_admin_rights_a_settings_file_has_to_be_where_its_path_says() {
        let pc = Pc::new();
        pc.write("system/config.fish", "system");
        pc.write("home/dotfiles/config.nu", "mine");
        fs::create_dir_all(pc.path("home/.config")).unwrap();
        for (target, link) in [("system", "fish"), ("home/dotfiles", "nushell")] {
            let link = pc.path(&format!("home/.config/{link}"));
            link_dir(&pc.path(target), &link);
        }
        fs::create_dir(pc.path("home/.npmrc")).unwrap();
        for (name, admin, others) in [
            ("home/.config/fish/config.fish", false, true),
            // A link that stays in the home folder is fine.
            ("home/.config/nushell/config.nu", true, true),
            ("home/.npmrc", false, false),
            ("home/.zshrc", false, false),
        ] {
            for (is_admin, expected) in [(true, admin), (false, others)] {
                for for_writing in [true, false] {
                    let path = pc.path(name);
                    let file = open_settings(&path, &pc.places, is_admin, for_writing);
                    assert_eq!(file.is_ok(), expected, "{name} {is_admin} {file:?}");
                }
            }
        }
        let missing = read_settings(&pc.path("home/.zshrc"), &pc.places, true);
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);
    }

    #[test]
    #[cfg(unix)]
    fn what_we_make_is_private() {
        use std::os::unix::fs::MetadataExt;
        let pc = Pc::new();
        let folder = Folder::open_no_link(&pc.path("home")).unwrap();
        folder.make("folder").unwrap();
        folder.create("file").unwrap();
        folder.open_or_create("lock").unwrap();
        for (name, mode) in [("folder", 0o700), ("file", 0o600), ("lock", 0o600)] {
            let data = fs::metadata(pc.path("home").join(name)).unwrap();
            assert_eq!(data.mode() & 0o777, mode, "{name}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_lock_is_never_somewhere_else() {
        let pc = Pc::new();
        pc.write("system/file", "system");
        let folder = Folder::open_no_link(&pc.path("home")).unwrap();
        std::os::unix::fs::symlink(pc.path("system/file"), pc.path("home/one")).unwrap();
        std::os::unix::fs::symlink(pc.path("system/new"), pc.path("home/two")).unwrap();
        fs::hard_link(pc.path("system/file"), pc.path("home/three")).unwrap();
        for name in ["one", "two", "three"] {
            assert!(folder.open_or_create(name).is_err(), "{name}");
        }
        assert!(!pc.path("system/new").exists());
        assert!(folder.open_or_create("lock").is_ok() && folder.open_or_create("lock").is_ok());
    }

    /// Something that waits for ever when it is opened, and a file of the system with a second name.
    #[test]
    #[cfg(unix)]
    fn with_admin_rights_only_a_normal_file_is_opened() {
        let pc = Pc::new();
        let pipe = std::ffi::CString::new(pc.path("home/.bashrc").to_str().unwrap()).unwrap();
        // SAFETY: the path ends in a zero and outlives the call.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        pc.write("system/file", "system");
        fs::hard_link(pc.path("system/file"), pc.path("home/.zshrc")).unwrap();
        for name in ["home/.bashrc", "home/.zshrc"] {
            assert!(read_settings(&pc.path(name), &pc.places, true).is_err());
        }
        assert!(read_settings(&pc.path("home/.zshrc"), &pc.places, false).is_ok());
    }

    #[test]
    #[cfg(unix)]
    fn only_folders_of_the_administrator_are_safe_from_others() {
        assert!(!others_can_write("/".as_ref()));
        assert!(!others_can_write("/usr/bin".as_ref()));
        assert!(others_can_write("/var/tmp".as_ref()));
        assert!(others_can_write("/no-such-folder".as_ref()));
        assert!(others_can_write("usr".as_ref()));
        // The folder above it counts too, and so does where a link leads.
        let pc = Pc::new();
        std::os::unix::fs::symlink("/usr/bin", pc.path("home/link")).unwrap();
        assert!(others_can_write(&pc.path("home/link")));
        assert!(others_can_write(&pc.path("home/link/env")));
        assert!(others_can_write("/var/tmp/..".as_ref()));
    }
}

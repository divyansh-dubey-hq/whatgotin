use super::freedesktop::{Bin, put_in, top_folder};
use crate::held::{self, Folder};
use anyhow::{Context, bail};
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn put(folder: &Folder, name: &OsStr) -> anyhow::Result<()> {
    let data = dirs::data_dir().context("can't find your home folder")?;
    User::current().put(folder, name, &data.join("Trash"))
}

/// Who the trash belongs to.
struct User {
    id: u32,
    group: u32,
}

impl User {
    /// With `sudo`, this is the user who typed it. A trash of the administrator would be of no use
    /// to them.
    fn current() -> User {
        let (id, group) = held::owner();
        User { id, group }
    }

    fn put(&self, folder: &Folder, name: &OsStr, home_trash: &Path) -> anyhow::Result<()> {
        let real = folder.real()?;
        let path = real.join(name);
        let mounts = fs::read("/proc/self/mounts").context("can't list the disks")?;
        let mounts = String::from_utf8_lossy(&mounts);
        let top = top_folder(&real, &mounts);
        // The trash may not be there yet, but then it will be on the same disk as this.
        let mut above = home_trash.ancestors();
        let home = above.find_map(|folder| fs::canonicalize(folder).ok());
        let home = home.context("can't find your home folder")?;
        let (trash, original) = if top == top_folder(&home, &mounts) {
            (self.trash_at(home_trash)?, path.as_path())
        } else {
            (self.trash_on(&top)?, path.strip_prefix(&top)?)
        };
        let bin = Bin::open(&trash)?;
        for folder in [&trash, &bin.files, &bin.info] {
            self.check(folder)?;
        }
        put_in(&bin, folder, name, original, &now())?;
        Ok(())
    }

    /// The trash in the home folder.
    fn trash_at(&self, path: &Path) -> anyhow::Result<Folder> {
        let above = path.parent().context("it is not in a folder")?;
        let name = path.file_name().context("it has no name")?;
        // The folder above may belong to anyone, as long as we don't have to make something in it.
        let mine = Folder::unheld(above).and_then(|above| above.inner(name));
        match mine {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.folder(&Folder::open_or_make_for(above, self.id)?, name)
            }
            found => {
                let mine = found?;
                self.check(&mine)?;
                Ok(mine)
            }
        }
    }

    /// The trash on a disk other than the one with the home folder.
    fn trash_on(&self, top: &Path) -> anyhow::Result<Folder> {
        const STICKY: u32 = 0o1000;
        let disk = Folder::open(top, |real| real == top)?;
        // Everyone can write in there. Without the sticky bit, others could take your files away.
        if let Ok(shared) = disk.inner(".Trash")
            && shared.data()?.mode() & STICKY != 0
            && let Ok(mine) = self.folder(&shared, self.id.to_string().as_ref())
        {
            return Ok(mine);
        }
        self.folder(&disk, format!(".Trash-{}", self.id).as_ref())
            .with_context(|| format!("can't use a trash in {}", top.display()))
    }

    /// Opens a folder of this user, or makes it. Never follows a link.
    fn folder(&self, above: &Folder, name: &OsStr) -> anyhow::Result<Folder> {
        let mine = above.find_or_make(name, || above.make_for(name, self.id, self.group))?;
        self.check(&mine)?;
        Ok(mine)
    }

    fn check(&self, folder: &Folder) -> anyhow::Result<()> {
        if folder.data()?.uid() != self.id {
            bail!("{} is not your own folder", folder.real()?.display());
        }
        Ok(())
    }
}

/// The local time, as the trash rules want it.
fn now() -> String {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let seconds = since.map_or(0, |s| s.as_secs()) as _;
    // SAFETY: `tm` is plain numbers and a pointer that may be null.
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both point to values of our own that outlive the call.
    unsafe { libc::localtime_r(&seconds, &mut time) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec
    )
}

/// These use a home trash in a temporary folder. The tests with the real one are in
/// `tests/system_trash.rs`.
#[cfg(test)]
mod tests {
    use super::super::{SystemTrash, Trash};
    use super::*;
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    impl User {
        fn put_path(&self, path: &Path, home_trash: &Path) -> anyhow::Result<()> {
            let folder = Folder::unheld(path.parent().unwrap())?;
            self.put(&folder, path.file_name().unwrap(), home_trash)
        }
    }

    #[test]
    fn makes_a_private_trash_at_home() {
        let dir = tempfile::tempdir().unwrap();
        let (file, trash) = (dir.path().join("x"), dir.path().join("data/share/Trash"));
        fs::write(&file, "1").unwrap();
        User::current().put_path(&file, &trash).unwrap();
        assert!(!file.exists());
        assert_eq!(fs::read_to_string(trash.join("files/x")).unwrap(), "1");
        let info = fs::read_to_string(trash.join("info/x.trashinfo")).unwrap();
        let real = fs::canonicalize(dir.path()).unwrap();
        let start = format!("[Trash Info]\nPath={}/x\nDeletionDate=20", real.display());
        assert!(info.starts_with(&start), "{info}");
        for folder in ["", "files", "info"] {
            let mode = fs::metadata(trash.join(folder)).unwrap().mode();
            assert_eq!(mode & 0o777, 0o700, "{folder}");
        }
    }

    /// On a new computer there is no trash yet, and more than one program may be about to make it.
    #[test]
    fn many_can_make_the_trash_at_the_same_time() {
        for _ in 0..50 {
            let dir = tempfile::tempdir().unwrap();
            let trash = dir.path().join("share/Trash");
            let start = std::sync::Barrier::new(8);
            std::thread::scope(|scope| {
                for number in 0..8 {
                    let (file, trash, start) =
                        (dir.path().join(format!("{number}")), &trash, &start);
                    scope.spawn(move || {
                        fs::write(&file, "1").unwrap();
                        start.wait();
                        User::current().put_path(&file, trash).unwrap();
                    });
                }
            });
            assert_eq!(fs::read_dir(trash.join("files")).unwrap().count(), 8);
        }
    }

    #[test]
    fn a_link_goes_without_what_it_points_to() {
        let dir = tempfile::tempdir().unwrap();
        let (link, trash) = (dir.path().join("link"), dir.path().join("Trash"));
        fs::create_dir(dir.path().join("target")).unwrap();
        symlink("target", &link).unwrap();
        User::current().put_path(&link, &trash).unwrap();
        assert!(fs::symlink_metadata(&link).is_err() && dir.path().join("target").exists());
        let kept = fs::read_link(trash.join("files/link")).unwrap();
        assert_eq!(kept, Path::new("target"));
    }

    #[test]
    fn a_shared_trash_is_only_used_when_it_is_safe() {
        let user = User::current();
        let trash_on = |top: &Path| user.trash_on(top).map(|trash| trash.real().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let top = fs::canonicalize(dir.path()).unwrap();
        let shared = top.join(".Trash");
        let (mine, own) = (
            shared.join(user.id.to_string()),
            format!(".Trash-{}", user.id),
        );
        // Without the sticky bit, others could take your files out of there.
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, Permissions::from_mode(0o777)).unwrap();
        assert_eq!(trash_on(&top).unwrap(), top.join(&own));
        assert_eq!(fs::metadata(top.join(&own)).unwrap().mode() & 0o777, 0o700);
        fs::set_permissions(&shared, Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(trash_on(&top).unwrap(), mine);
        assert!(mine.is_dir());
        // A link could lead anywhere.
        fs::rename(&shared, top.join("elsewhere")).unwrap();
        symlink("elsewhere", &shared).unwrap();
        assert_eq!(trash_on(&top).unwrap(), top.join(&own));
        fs::remove_dir(top.join(&own)).unwrap();
        symlink("elsewhere", top.join(&own)).unwrap();
        assert!(trash_on(&top).is_err());
    }

    #[test]
    fn a_trash_of_somebody_else_is_not_used() {
        let me = User::current();
        let dir = tempfile::tempdir().unwrap();
        let other = User {
            id: me.id + 1,
            ..me
        };
        let top = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir(top.join(format!(".Trash-{}", other.id))).unwrap();
        assert!(other.trash_on(&top).is_err());
        // The same at home.
        let (file, trash) = (top.join("x"), top.join("Trash"));
        fs::write(&file, "1").unwrap();
        for name in ["files", "info"] {
            fs::create_dir_all(trash.join(name)).unwrap();
        }
        let error = other.put_path(&file, &trash).unwrap_err().to_string();
        assert!(error.contains("not your own folder"), "{error}");
        assert!(file.exists());
    }

    #[test]
    fn a_trash_that_is_a_link_is_not_used() {
        for linked in ["Trash", "Trash/files", "Trash/info"] {
            let dir = tempfile::tempdir().unwrap();
            let (file, trash) = (dir.path().join("evil.sh"), dir.path().join("Trash"));
            fs::write(&file, "1").unwrap();
            fs::create_dir(dir.path().join("system")).unwrap();
            let link = dir.path().join(linked);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(dir.path().join("system"), link).unwrap();
            let error = User::current().put_path(&file, &trash).unwrap_err();
            assert!(error.to_string().contains("is a link"), "{linked}: {error}");
            assert!(file.exists(), "{linked}");
            let system = fs::read_dir(dir.path().join("system")).unwrap();
            assert_eq!(system.count(), 0, "{linked}");
        }
    }

    /// `/dev/shm` is a disk of its own on every Linux.
    #[test]
    #[ignore = "makes a trash on a real disk, so it only runs on GitHub"]
    fn other_disks_have_their_own_trash() {
        crate::test_support::only_on_github();
        let dir = tempfile::tempdir_in("/dev/shm").unwrap();
        let home = tempfile::tempdir().unwrap();
        let name = format!("{}-x", dir.path().file_name().unwrap().display());
        let file = dir.path().join(&name);
        fs::write(&file, "1").unwrap();
        let user = User::current();
        user.put_path(&file, &home.path().join("Trash")).unwrap();
        assert!(!file.exists() && !home.path().join("Trash").exists());
        let trash = PathBuf::from(format!("/dev/shm/.Trash-{}", user.id));
        let info = fs::read_to_string(trash.join(format!("info/{name}.trashinfo"))).unwrap();
        // From the top of that disk, because it can be mounted somewhere else next time.
        let start = format!(
            "[Trash Info]\nPath={}/",
            dir.path().file_name().unwrap().display()
        );
        assert!(info.starts_with(&start), "{info}");
        fs::rename(trash.join("files").join(&name), &file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "1");
        fs::remove_file(trash.join(format!("info/{name}.trashinfo"))).unwrap();
    }

    /// Runs itself again with `sudo`, which GitHub allows without a password.
    #[test]
    #[ignore = "uses sudo, so it only runs on GitHub"]
    fn with_sudo_the_trash_belongs_to_the_user() {
        crate::test_support::only_on_github();
        if let Some(file) = std::env::var_os("TRASH_THIS") {
            return SystemTrash.put(Path::new(&file)).unwrap();
        }
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("x");
        fs::write(&file, "1").unwrap();
        let done = again_with_sudo(home.path(), &file);
        assert!(done.status.success(), "{done:?}");
        assert!(!file.exists(), "{done:?}");
        let me = User::current().id;
        for made in [
            ".local",
            ".local/share",
            ".local/share/Trash",
            ".local/share/Trash/files",
            ".local/share/Trash/info",
            ".local/share/Trash/info/x.trashinfo",
        ] {
            let owner = fs::metadata(home.path().join(made)).unwrap().uid();
            assert_eq!(owner, me, "{made}");
        }
        // Any program could have made it a link to a folder of the system.
        for linked in [".local/share", ".local/share/Trash/files"] {
            let link = home.path().join(linked);
            fs::rename(&link, home.path().join("away")).unwrap();
            symlink("/etc/profile.d", &link).unwrap();
            let evil = home.path().join("whatgotin-test.sh");
            fs::write(&evil, "1").unwrap();
            let done = again_with_sudo(home.path(), &evil);
            assert!(!done.status.success(), "{linked} {done:?}");
            assert!(evil.exists(), "{linked}");
            for name in ["whatgotin-test.sh", "Trash"] {
                let made = Path::new("/etc/profile.d").join(name);
                assert!(!made.exists(), "{linked} {made:?}");
            }
            fs::remove_file(&link).unwrap();
            fs::rename(home.path().join("away"), &link).unwrap();
        }
    }

    fn again_with_sudo(home: &Path, file: &Path) -> std::process::Output {
        let set = |name: &str, path: &Path| format!("{name}={}", path.display());
        std::process::Command::new("sudo")
            .args(["env", "-u", "XDG_DATA_HOME"])
            .args(crate::test_support::GITHUB.map(|(name, value)| set(name, value.as_ref())))
            .args([set("HOME", home), set("TRASH_THIS", file)])
            .arg(std::env::current_exe().unwrap())
            .args(["--ignored", "with_sudo_the_trash_belongs_to_the_user"])
            .output()
            .unwrap()
    }
}

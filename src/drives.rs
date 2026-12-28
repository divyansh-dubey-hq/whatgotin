//! The built-in disks. An install can put things anywhere on them, outside of the watched places too.
//! We look there as well, but only a completely new folder can go, and only if you agree to it by name.
use crate::places::{is_inside, is_personal};
#[cfg(any(target_os = "linux", test))]
use crate::removal::trash::decode_mount;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long all of them together may take. The first look after a restart can need 10 seconds on a fast
/// laptop. An old disk with a million files needs minutes, and an agent waits for us.
const PATIENCE: Duration = Duration::from_secs(30);

/// What we never look into at the top of a disk, in small letters.
#[derive(Debug)]
pub struct Rules {
    /// Folders and files of the system.
    system: &'static [&'static str],
    /// All others that start like this belong to it too.
    system_starts: &'static [&'static str],
    /// The folder with everyone's home folder.
    people: &'static str,
    /// What is in there and isn't a home folder.
    shared: &'static [&'static str],
    /// Whether everyone's own things can be in there too, such as shared documents.
    is_for_people: bool,
}

pub const WINDOWS: Rules = Rules {
    system: &[
        "config.msi",
        "deliveryoptimization",
        "documents and settings",
        "hiberfil.sys",
        "msocache",
        "onedrivetemp",
        "pagefile.sys",
        "perflogs",
        "recovery",
        "swapfile.sys",
        "system volume information",
        "windows",
        "windows.old",
        "windowsapps",
        "wpsystem",
        "wudownloadcache",
    ],
    system_starts: &["$", "dumpstack.log"],
    people: "users",
    shared: &["public"],
    is_for_people: true,
};
pub const MACOS: Rules = Rules {
    system: &[
        "bin", "cores", "dev", "etc", "home", "net", "network", "nix", "private", "sbin", "system",
        "tmp", "usr", "var", "volumes",
    ],
    system_starts: &["."],
    people: "users",
    shared: &["shared"],
    is_for_people: true,
};
/// What packages of the system put in `usr` is in the list of packages. The store of Nix is one too.
pub const LINUX: Rules = Rules {
    system: &[
        ".snapshots",
        "bin",
        "boot",
        "cdrom",
        "dev",
        "gnu",
        "lost+found",
        "media",
        "nix",
        "proc",
        "root",
        "run",
        "sbin",
        "snap",
        "swap.img",
        "swapfile",
        "sys",
        "timeshift",
        "tmp",
        "usr",
        "var",
    ],
    system_starts: &[".trash", "bin.", "lib", "sbin."],
    people: "home",
    // Homebrew has a user of its own.
    shared: &["linuxbrew"],
    is_for_people: false,
};
pub const HERE: &Rules = if cfg!(windows) {
    &WINDOWS
} else if cfg!(target_os = "macos") {
    &MACOS
} else {
    &LINUX
};

#[derive(Debug, Clone)]
pub struct Drives {
    /// The top folder of each one.
    pub tops: Vec<PathBuf>,
    /// What else is mounted somewhere on them, such as a network drive.
    pub mounted: Vec<PathBuf>,
    /// What to look at: all of them, or only these folders.
    pub look_at: Vec<PathBuf>,
    /// New folders that you have agreed to remove.
    pub agreed: Vec<PathBuf>,
    pub patience: Duration,
    rules: &'static Rules,
}

impl Drives {
    pub fn new(tops: Vec<PathBuf>, mounted: Vec<PathBuf>, rules: &'static Rules) -> Drives {
        Drives {
            look_at: tops.clone(),
            tops,
            mounted,
            agreed: Vec::new(),
            patience: PATIENCE,
            rules,
        }
    }

    /// The disk that this path is on, if it is one of these.
    pub fn top_of(&self, path: &Path) -> Option<&Path> {
        let around = self.tops.iter().filter(|top| is_inside(path, top));
        let top = around.max_by_key(|top| top.components().count());
        top.map(PathBuf::as_path)
    }

    /// The names from the top on, in small letters. On Linux and macOS, all other disks are somewhere
    /// on the first one, and the names count from there.
    fn names(&self, path: &Path) -> Option<Vec<String>> {
        let around = self.tops.iter().filter(|top| is_inside(path, top));
        let first = around.map(|top| top.components().count()).min()?;
        let names = path.components().skip(first);
        Some(
            names
                .map(|name| name.as_os_str().to_string_lossy().to_lowercase())
                .collect(),
        )
    }

    /// How many folders are above this one, up to the top.
    pub fn depth(&self, path: &Path) -> Option<usize> {
        self.names(path).map(|names| names.len())
    }

    /// Whether this is in a folder of the system, or in one of a person. We never look into those, and
    /// never touch them.
    pub fn is_left_out(&self, path: &Path) -> bool {
        let Some(names) = self.names(path) else {
            return true;
        };
        let Some(first) = names.first() else {
            return false;
        };
        let rules = self.rules;
        if rules.system.contains(&first.as_str())
            || rules
                .system_starts
                .iter()
                .any(|start| first.starts_with(start))
            || is_personal(first)
        {
            return true;
        }
        match names.get(1) {
            Some(second) if first == rules.people => {
                // Installs put icons on everyone's desktop.
                let is_theirs = |third: &String| is_personal(third) && third != "desktop";
                !rules.shared.contains(&second.as_str())
                    || rules.is_for_people && names.get(2).is_some_and(is_theirs)
            }
            _ => self.is_left_out_on_disk(path),
        }
    }

    /// The same for the top of another disk, which is a folder on the first one.
    fn is_left_out_on_disk(&self, path: &Path) -> bool {
        const OF_THE_DISK: &[&str] = &["lost+found", ".snapshots", "timeshift"];
        let Some(top) = self.top_of(path) else {
            return true;
        };
        let first = path.components().nth(top.components().count());
        first.is_some_and(|name| {
            let name = name.as_os_str().to_string_lossy().to_lowercase();
            OF_THE_DISK.contains(&&*name) || name.starts_with(".trash") || is_personal(&name)
        })
    }

    /// Whether something in this folder is left out, so that nobody can tell what goes with it.
    pub fn holds_left_out(&self, path: &Path) -> bool {
        self.names(path).is_none_or(|names| match &names[..] {
            [] => true,
            [first] => first == self.rules.people,
            [first, second] => {
                first == self.rules.people
                    && self.rules.is_for_people
                    && self.rules.shared.contains(&second.as_str())
            }
            _ => false,
        })
    }
}

/// What Linux says in `/proc/self/mountinfo`.
#[cfg(any(target_os = "linux", test))]
pub fn from_mounts(text: &str) -> Drives {
    // Network drives have others, and so do the disks of Windows and sticks.
    const OF_LINUX: &[&str] = &[
        "bcachefs", "btrfs", "ext2", "ext3", "ext4", "f2fs", "jfs", "reiserfs", "xfs", "zfs",
    ];
    let mut drives = Drives::new(vec!["/".into()], Vec::new(), &LINUX);
    let (mut disks, mut others) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let Some((place, about)) = line.split_once(" - ") else {
            continue;
        };
        let mut place = place.split(' ').skip(3);
        let (Some(part), Some(top)) = (place.next(), place.next()) else {
            continue;
        };
        let top = PathBuf::from(decode_mount(top));
        if top == Path::new("/") || drives.is_left_out(&top) {
            continue;
        }
        let kind = about.split(' ').next().unwrap_or_default();
        // A folder can also be mounted in a second place. With btrfs, each part looks like that.
        let is_whole = part == "/" || kind == "btrfs";
        match is_whole && OF_LINUX.contains(&kind) {
            true => disks.push(top),
            false => others.push(top),
        }
    }
    drives.tops.extend(disks);
    drives.look_at = drives.tops.clone();
    drives.mounted = others;
    drives
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top() -> PathBuf {
        std::env::temp_dir().join("drive")
    }

    fn drives(rules: &'static Rules) -> Drives {
        Drives::new(vec![top()], Vec::new(), rules)
    }

    fn at(name: &str) -> PathBuf {
        name.split('/').fold(top(), |path, part| path.join(part))
    }

    #[test]
    fn folders_of_the_system_and_of_people_are_left_out() {
        let windows = [
            "Windows",
            "Windows/System32/x.dll",
            "windows.old",
            "$RECYCLE.BIN/S-1",
            "$WinREAgent",
            "System Volume Information",
            "pagefile.sys",
            "Users/other/x",
            "Users/other",
            "Users/Public/Documents/x",
            "OneDrive - Company/x",
        ];
        let macos = [
            "System/x",
            "private/var/x",
            "usr/bin/x",
            "Volumes/Stick",
            ".Spotlight-V100",
            "Users/other/x",
            "Users/Shared/Music",
        ];
        let linux = [
            "usr/bin/x",
            "var/log",
            "proc",
            "lib64",
            "tmp/x",
            "media/me/stick",
            ".snapshots",
            ".Trash-1000/files",
            "home/other/x",
            "root/x",
        ];
        for (rules, names) in [
            (&WINDOWS, &windows[..]),
            (&MACOS, &macos[..]),
            (&LINUX, &linux[..]),
        ] {
            for name in names.iter().chain(&["Documents", "Pictures/x"]) {
                assert!(drives(rules).is_left_out(&at(name)), "{name}");
            }
        }
    }

    #[test]
    fn all_else_is_looked_at() {
        for (rules, people, shared) in [
            (&WINDOWS, "Users", "Users/Public"),
            (&MACOS, "Users", "Users/Shared"),
            (&LINUX, "home", "home/linuxbrew"),
        ] {
            let drives = drives(rules);
            let desktop = format!("{shared}/Desktop/App.lnk");
            for name in [
                "Android",
                "Android/Windows/usr",
                "Projects/usr/Documents",
                people,
                shared,
                &desktop,
            ] {
                assert!(!drives.is_left_out(&at(name)), "{name}");
            }
            assert!(!drives.is_left_out(&top()));
            // Nobody knows what is on other disks.
            assert!(drives.is_left_out(&std::env::temp_dir().join("other")));
            assert!(drives.holds_left_out(&at(people)));
            assert_eq!(drives.holds_left_out(&at(shared)), people == "Users");
            assert!(!drives.holds_left_out(&at("Android")) && drives.holds_left_out(&top()));
        }
    }

    #[test]
    fn the_nearest_disk_counts() {
        let inner = at("mnt/data");
        let drives = Drives::new(vec![top(), inner.clone()], Vec::new(), HERE);
        assert_eq!(drives.top_of(&inner.join("x")), Some(&*inner));
        assert_eq!(drives.top_of(&at("x")), Some(&*top()));
        assert_eq!(drives.top_of(&std::env::temp_dir()), None);
    }

    /// They are all somewhere on the first one there.
    #[test]
    fn other_disks_of_linux_have_a_trash_and_personal_folders_too() {
        let inner = at("mnt/data");
        let drives = Drives::new(vec![top(), inner.clone()], Vec::new(), &LINUX);
        for name in [".Trash-1000/x", "lost+found", "Documents/x", "timeshift"] {
            assert!(drives.is_left_out(&inner.join(name)), "{name}");
        }
        for name in ["usr", "sdk/Documents", "home/me"] {
            assert!(!drives.is_left_out(&inner.join(name)), "{name}");
        }
        assert!(!drives.is_left_out(&inner));
        // This one has nothing of a person in it, so it may go once it is agreed to.
        assert!(!drives.holds_left_out(&at("home/linuxbrew")));
        assert!(!drives.is_left_out(&at("home/linuxbrew/Documents")));
    }

    #[test]
    fn only_built_in_disks_of_linux_count() {
        let mounts = "\
22 28 0:21 / /proc rw,nosuid shared:14 - proc proc rw
28 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw
30 28 8:3 / /home rw,relatime shared:2 - ext4 /dev/sda3 rw
31 28 8:4 / /mnt/my\\040data rw shared:3 - xfs /dev/sdb1 rw
32 28 0:50 / /mnt/c rw,noatime - 9p C:\\134 rw
33 28 0:51 / /srv/nas rw - nfs4 nas:/x rw
34 28 8:5 / /mnt/windows rw - ntfs3 /dev/sda4 rw
35 28 8:2 /home/me/www /srv/www rw - ext4 /dev/sda2 rw
36 28 8:6 / /media/me/disk rw - ext4 /dev/sdc1 rw
37 28 7:1 / /snap/core/1 ro - squashfs /dev/loop1 ro
38 28 0:40 /@data /data rw - btrfs /dev/sdd1 rw
not a line of it
";
        let drives = from_mounts(mounts);
        let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        let tops = paths(&["/", "/home", "/mnt/my data", "/data"]);
        assert_eq!(drives.tops, tops);
        assert_eq!(drives.look_at, tops);
        let others = paths(&["/mnt/c", "/srv/nas", "/mnt/windows", "/srv/www"]);
        let missing: Vec<_> = others
            .iter()
            .filter(|path| !drives.mounted.contains(path))
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
        // Without an answer, there is at least the one that Linux runs from.
        assert_eq!(from_mounts("").tops, paths(&["/"]));
    }
}

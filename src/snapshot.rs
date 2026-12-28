//! Lists the files in the watched places, and in the rest of the disks.
use crate::drives::Drives;
use crate::listing::Listing;
use crate::places::{Places, path_key, same_path};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Instant, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    File,
    Dir,
    Link,
}

/// Size and time are zero for folders and links, because theirs change when nothing important did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub kind: Kind,
    pub size: u64,
    pub modified_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Files {
    pub entries: Listing,
    /// Folders and settings files that couldn't be opened, and names that can't be saved as text.
    pub unreadable: Vec<PathBuf>,
    /// Those of them that are folders, and when something was last added or removed there, if that
    /// can be told.
    pub closed: BTreeMap<PathBuf, Option<i64>>,
    /// The other places that were looked at, and which disk that was. A letter such as `E:` can
    /// belong to another one tomorrow.
    pub drives: BTreeMap<PathBuf, u64>,
    /// Disks that would have taken too long.
    pub too_slow: Vec<PathBuf>,
}

#[derive(Default)]
struct Found {
    entries: Vec<(PathBuf, Entry)>,
    unreadable: Vec<PathBuf>,
    closed: Vec<(PathBuf, Option<i64>)>,
    drives: BTreeMap<PathBuf, u64>,
    too_slow: Vec<PathBuf>,
}

impl Found {
    fn add(&mut self, mut other: Found) {
        self.entries.append(&mut other.entries);
        self.unreadable.append(&mut other.unreadable);
        self.closed.append(&mut other.closed);
        self.drives.append(&mut other.drives);
        self.too_slow.append(&mut other.too_slow);
    }

    fn add_closed(&mut self, folder: &Path, error: &io::Error) {
        self.unreadable.push(folder.to_path_buf());
        // macOS keeps some folders from every program that you haven't let in, also from one with
        // admin rights. So the installer couldn't open them either, and they change all the time.
        const NOT_PERMITTED: i32 = 1;
        if cfg!(target_os = "macos") && error.raw_os_error() == Some(NOT_PERMITTED) {
            return;
        }
        let modified = fs::metadata(folder).map(|data| modified_ms(&data));
        let modified = modified.ok().filter(|ms| *ms != 0);
        self.closed.push((folder.to_path_buf(), modified));
    }
}

/// Folders that are left out.
struct Never {
    keys: HashSet<String>,
    /// Where they are, so that only there each name has to be looked up.
    above: HashSet<String>,
}

/// How to go through a folder with all that is in it.
struct Way<'a> {
    never: &'a Never,
    /// Only for what isn't in a watched place.
    drives: Option<&'a Drives>,
    /// On Linux, the only disk to look at. Another one can be connected to any folder at any time.
    disk: Option<u64>,
    until: Option<Instant>,
    is_late: AtomicBool,
}

impl Way<'_> {
    fn is_over(&self) -> bool {
        if self.until.is_some_and(|until| Instant::now() >= until) {
            self.is_late.store(true, Relaxed);
        }
        self.is_late.load(Relaxed)
    }
}

pub fn list_files(places: &Places) -> Files {
    let drives = &places.drives;
    // Without a slash at the end, which the folders in `above` don't have either.
    let plain = |path: &PathBuf| path.components().collect::<PathBuf>();
    // A watched place can be in another one, and nearly always is on one of the disks. Each has a
    // look of its own.
    let on_drives = places.roots.iter().chain(&drives.tops);
    let left_out: Vec<PathBuf> = on_drives.chain(&drives.mounted).map(plain).collect();
    let left_out = || places.never.iter().chain(&left_out);
    let never = Never {
        keys: left_out().map(|path| path_key(path)).collect(),
        above: left_out()
            .filter_map(|path| Some(path_key(path.parent()?)))
            .collect(),
    };
    let way = Way {
        never: &never,
        drives: None,
        disk: None,
        until: None,
        is_late: AtomicBool::new(false),
    };
    let mut found = Found::default();
    let each: Vec<Found> = places
        .roots
        .par_iter()
        .map(|root| walk(&plain(root), &way))
        .collect();
    each.into_iter().for_each(|one| found.add(one));

    // These come last, so that they don't lose any of their time to the others.
    let until = Instant::now() + drives.patience;
    let each: Vec<Found> = drives
        .look_at
        .par_iter()
        .map(|place| look_elsewhere(&plain(place), until, &never, drives))
        .collect();
    each.into_iter().for_each(|one| found.add(one));
    found.unreadable.sort();
    Files {
        entries: Listing::new(found.entries),
        unreadable: found.unreadable,
        closed: found.closed.into_iter().collect(),
        drives: found.drives,
        too_slow: found.too_slow,
    }
}

/// Lists a whole disk or only a folder of it. A disk that isn't there, or that takes too long, has
/// nothing at all: the other half of a list would look new or gone.
fn look_elsewhere(place: &Path, until: Instant, never: &Never, drives: &Drives) -> Found {
    let number = number_of(place);
    let mut way = Way {
        never,
        drives: Some(drives),
        disk: number.filter(|_| cfg!(target_os = "linux")),
        until: None,
        is_late: AtomicBool::new(false),
    };
    if !drives.tops.iter().any(|top| same_path(top, place)) {
        return walk_from(place, &way);
    }
    let Some(number) = number else {
        return Found::default();
    };
    way.until = Some(until);
    let mut found = walk(place, &way);
    if way.is_late.into_inner() {
        return Found {
            too_slow: vec![place.to_path_buf()],
            ..Found::default()
        };
    }
    if found.closed.iter().any(|(folder, _)| folder == place) {
        return Found::default();
    }
    found.drives.insert(place.to_path_buf(), number);
    found
}

/// Lists a folder, in order, together with itself.
fn walk_from(folder: &Path, way: &Way) -> Found {
    let mut found = Found::default();
    let data = fs::symlink_metadata(folder);
    match data.and_then(|data| entry_of(data.file_type(), || Ok(data))) {
        Ok(entry) => {
            found.entries.push((folder.to_path_buf(), entry));
            if entry.kind == Kind::Dir {
                found.add(walk(folder, way));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(_) => found.unreadable.push(folder.to_path_buf()),
    }
    found
}

/// Lists what is in a folder, in order.
fn walk(folder: &Path, way: &Way) -> Found {
    let mut found = Found::default();
    let is_other = |disk| number_of(folder).is_some_and(|here| here != disk);
    if way.is_over() || way.disk.is_some_and(is_other) {
        return found;
    }
    let items = match fs::read_dir(folder) {
        Ok(items) => items,
        // Folders come and go while we look. A missing one is not a problem.
        Err(e) if e.kind() == ErrorKind::NotFound => return found,
        Err(e) => {
            found.add_closed(folder, &e);
            return found;
        }
    };
    let never = way.never;
    let has_never = never.above.contains(&path_key(folder));
    // What is left out on a disk is never further down than this.
    let near_top = way.drives;
    let near_top = near_top.filter(|drives| drives.depth(folder).is_none_or(|depth| depth < 3));
    let mut here: Vec<(PathBuf, Entry)> = Vec::new();
    for item in items {
        // Something in here can't be seen, so the folder must never be taken for fully known.
        let item = match item {
            Ok(item) => item,
            Err(e) => {
                found.add_closed(folder, &e);
                continue;
            }
        };
        let path = item.path();
        if near_top.is_some_and(|drives| drives.is_left_out(&path)) {
            continue;
        }
        if path.to_str().is_none() {
            found
                .unreadable
                .push(path.to_string_lossy().into_owned().into());
            continue;
        }
        if has_never && never.keys.contains(&path_key(&path)) {
            continue;
        }
        match describe(&item) {
            Ok(entry) => here.push((path, entry)),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => found.unreadable.push(path),
        }
    }
    // They only differ in their last part.
    here.sort_unstable_by(|a, b| a.0.as_os_str().cmp(b.0.as_os_str()));
    let folders: Vec<&Path> = here
        .iter()
        .filter(|(_, entry)| entry.kind == Kind::Dir)
        .map(|(path, _)| path.as_path())
        .collect();
    let inside: Vec<Found> = folders.par_iter().map(|path| walk(path, way)).collect();
    let count = inside.iter().map(|one| one.entries.len()).sum::<usize>();
    found.entries.reserve(here.len() + count);
    let mut inside = inside.into_iter();
    for item in here {
        let is_folder = item.1.kind == Kind::Dir;
        found.entries.push(item);
        if is_folder {
            found.add(inside.next().unwrap_or_default());
        }
    }
    found
}

/// Tells one disk from another.
fn number_of(top: &Path) -> Option<u64> {
    #[cfg(windows)]
    if top.parent().is_none() {
        return crate::system::number_of_disk(top);
    }
    let data = fs::metadata(top).ok()?;
    #[cfg(unix)]
    return Some(std::os::unix::fs::MetadataExt::dev(&data));
    // Only in tests, where a folder plays the disk.
    #[cfg(windows)]
    return Some(std::os::windows::fs::MetadataExt::creation_time(&data));
}

fn describe(item: &fs::DirEntry) -> io::Result<Entry> {
    // Neither of these follows links, and junctions count as links.
    entry_of(item.file_type()?, || item.metadata())
}

fn entry_of(
    kind: fs::FileType,
    data: impl FnOnce() -> io::Result<fs::Metadata>,
) -> io::Result<Entry> {
    if kind.is_symlink() || kind.is_dir() {
        let kind = if kind.is_dir() { Kind::Dir } else { Kind::Link };
        return Ok(Entry {
            kind,
            size: 0,
            modified_ms: 0,
        });
    }
    let data = data()?;
    Ok(Entry {
        kind: Kind::File,
        size: data.len(),
        modified_ms: modified_ms(&data),
    })
}

pub fn modified_ms(data: &fs::Metadata) -> i64 {
    data.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{link_dir, set_readable};
    use std::fs;

    fn setup() -> (tempfile::TempDir, Places, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let places = Places::for_test(dir.path());
        (dir, places, home)
    }

    #[test]
    fn lists_nested_files_with_size() {
        let (dir, places, home) = setup();
        fs::create_dir_all(home.join(".nvm/versions")).unwrap();
        fs::write(home.join(".nvm/versions/node"), "12345").unwrap();
        fs::create_dir_all(dir.path().join("programs/app")).unwrap();
        let files = list_files(&places);
        assert_eq!(files.entries[&home.join(".nvm")].kind, Kind::Dir);
        let node = &files.entries[&home.join(".nvm/versions/node")];
        assert_eq!((node.kind, node.size), (Kind::File, 5));
        assert!(node.modified_ms > 1_700_000_000_000);
        assert!(files.entries.contains_key(&dir.path().join("programs/app")));
        assert_eq!(files.entries.len(), 4);
        assert!(files.unreadable.is_empty());
    }

    #[test]
    fn skips_never_places() {
        let (_dir, places, home) = setup();
        for folder in ["Documents", ".ssh"] {
            fs::create_dir_all(home.join(folder)).unwrap();
            fs::write(home.join(folder).join("private"), "x").unwrap();
        }
        assert!(list_files(&places).entries.is_empty());
    }

    /// `HOME=/home/me/` is unusual, but fine.
    #[test]
    fn a_slash_at_the_end_opens_no_private_folder() {
        let (_dir, mut places, home) = setup();
        fs::create_dir_all(home.join("Documents")).unwrap();
        fs::write(home.join("Documents").join("private"), "x").unwrap();
        fs::write(home.join("file"), "x").unwrap();
        places.roots[0] = home.join("");
        let files = list_files(&places);
        assert_eq!(files.entries.len(), 1);
        assert!(files.entries.contains_key(&home.join("file")));
    }

    #[test]
    fn lists_a_link_but_not_its_contents() {
        let (dir, places, home) = setup();
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("file"), "x").unwrap();
        link_dir(&outside, &home.join("link"));
        let files = list_files(&places);
        assert_eq!(files.entries[&home.join("link")].kind, Kind::Link);
        assert_eq!(files.entries.len(), 1);
    }

    #[test]
    fn handles_paths_over_260_characters() {
        let (_dir, places, home) = setup();
        let mut deep = home.clone();
        for _ in 0..8 {
            deep.push("a".repeat(40));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("end"), "x").unwrap();
        assert!(deep.as_os_str().len() > 260);
        assert!(list_files(&places).entries.contains_key(&deep.join("end")));
    }

    #[test]
    fn unreadable_folder_is_recorded_not_fatal() {
        let (_dir, places, home) = setup();
        let locked = home.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(home.join("open"), "x").unwrap();
        set_readable(&locked, false);
        let files = list_files(&places);
        set_readable(&locked, true);
        assert_eq!(files.unreadable, std::slice::from_ref(&locked));
        // Its own date can still be read.
        let date = modified_ms(&fs::metadata(&locked).unwrap());
        assert_eq!(files.closed, BTreeMap::from([(locked, Some(date))]));
        assert!(files.entries.contains_key(&home.join("open")));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_name_that_is_not_text_is_recorded_as_unreadable() {
        use std::os::unix::ffi::OsStrExt;
        let (_dir, places, home) = setup();
        fs::write(home.join(std::ffi::OsStr::from_bytes(b"bad\xff")), "x").unwrap();
        let files = list_files(&places);
        assert!(files.entries.is_empty());
        assert_eq!(files.unreadable.len(), 1);
    }

    #[test]
    fn looks_at_the_rest_of_the_disk() {
        let (dir, mut places, home) = setup();
        // As usual: the watched places are on the same disk as everything else.
        places.drives.tops = vec![dir.path().to_path_buf()];
        places.drives.look_at = places.drives.tops.clone();
        let personal = dir.path().join("Documents");
        let of_the_system = dir
            .path()
            .join(if cfg!(windows) { "Windows" } else { "usr" });
        let sdk = dir.path().join("sdk");
        for folder in [&personal, &of_the_system, &sdk, &sdk.join("Documents")] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("x"), "x").unwrap();
        }
        fs::write(home.join("file"), "x").unwrap();
        let files = list_files(&places);
        let listed: Vec<_> = files.entries.iter().map(|(path, _)| path.clone()).collect();
        let expected = [
            home.join("file"),
            sdk.clone(),
            sdk.join("Documents"),
            sdk.join("Documents").join("x"),
            sdk.join("x"),
        ];
        assert_eq!(listed, expected);
        assert_eq!(files.drives.keys().collect::<Vec<_>>(), [dir.path()]);
        assert!(files.too_slow.is_empty());
    }

    #[test]
    fn a_slow_disk_is_not_waited_for() {
        let (dir, mut places, home) = setup();
        fs::write(home.join("file"), "x").unwrap();
        let drive = dir.path().join("drive");
        fs::create_dir_all(drive.join("folder")).unwrap();
        places.drives.patience = std::time::Duration::ZERO;
        let files = list_files(&places);
        // Half a list would make the other half look new.
        assert_eq!(files.entries.len(), 1);
        assert!(files.drives.is_empty());
        assert_eq!(files.too_slow, [drive]);
    }

    #[test]
    fn looks_only_at_some_folders_of_a_disk() {
        let (dir, mut places, _home) = setup();
        let drive = dir.path().join("drive");
        for name in ["sdk/bin", "other"] {
            fs::create_dir_all(drive.join(name)).unwrap();
        }
        places.drives.look_at = vec![drive.join("sdk"), drive.join("gone")];
        places.drives.patience = std::time::Duration::ZERO;
        let files = list_files(&places);
        let listed: Vec<_> = files.entries.iter().map(|(path, _)| path.clone()).collect();
        assert_eq!(listed, [drive.join("sdk"), drive.join("sdk").join("bin")]);
        assert!(files.unreadable.is_empty() && files.too_slow.is_empty());
    }

    #[test]
    fn what_is_mounted_on_a_disk_is_left_out() {
        let (dir, mut places, _home) = setup();
        let drive = dir.path().join("drive");
        fs::create_dir_all(drive.join("nas/x")).unwrap();
        places.drives.mounted = vec![drive.join("nas")];
        assert!(list_files(&places).entries.is_empty());
    }

    /// A disk can be connected while something installs.
    #[cfg(target_os = "linux")]
    #[test]
    fn another_disk_on_a_disk_is_not_opened() {
        let (_dir, mut places, _home) = setup();
        let other = tempfile::tempdir_in("/dev/shm").unwrap();
        fs::write(other.path().join("x"), "x").unwrap();
        places.drives.tops = vec!["/dev".into()];
        places.drives.look_at = places.drives.tops.clone();
        let files = list_files(&places);
        assert!(files.entries.contains_key(Path::new("/dev/shm")));
        assert!(!files.entries.contains_key(other.path()));
        // But as a disk of its own.
        places.drives.tops = vec!["/dev/shm".into()];
        places.drives.look_at = places.drives.tops.clone();
        assert!(list_files(&places).entries.contains_key(other.path()));
    }

    /// Only asks for names and numbers.
    #[test]
    fn this_computer_has_a_disk_with_a_number() {
        let places = Places::for_this_computer().unwrap();
        let tops = &places.drives.tops;
        assert!(!tops.is_empty() && tops.iter().any(|top| number_of(top).is_some()));
        assert!(tops.iter().all(|top| !places.drives.is_left_out(top)));
    }

    #[test]
    fn missing_places_are_fine() {
        let dir = tempfile::tempdir().unwrap();
        let files = list_files(&Places::for_test(dir.path()));
        assert!(files.entries.is_empty() && files.unreadable.is_empty());
    }
}

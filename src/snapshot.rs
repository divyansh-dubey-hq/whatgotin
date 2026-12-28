//! Lists the files in the watched places.
use crate::listing::Listing;
use crate::places::{Places, path_key};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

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
}

#[derive(Default)]
struct Found {
    entries: Vec<(PathBuf, Entry)>,
    unreadable: Vec<PathBuf>,
    closed: Vec<(PathBuf, Option<i64>)>,
}

impl Found {
    fn add(&mut self, mut other: Found) {
        self.entries.append(&mut other.entries);
        self.unreadable.append(&mut other.unreadable);
        self.closed.append(&mut other.closed);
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

pub fn list_files(places: &Places) -> Files {
    let never = Never {
        keys: places.never.iter().map(|path| path_key(path)).collect(),
        above: places
            .never
            .iter()
            .filter_map(|path| Some(path_key(path.parent()?)))
            .collect(),
    };
    let each: Vec<Found> = places
        .roots
        .par_iter()
        // Without a slash at the end, which the folders in `never.above` don't have either.
        .map(|root| walk(&root.components().collect::<PathBuf>(), &never))
        .collect();
    let mut found = Found::default();
    each.into_iter().for_each(|one| found.add(one));
    found.unreadable.sort();
    Files {
        entries: Listing::new(found.entries),
        unreadable: found.unreadable,
        closed: found.closed.into_iter().collect(),
    }
}

/// Lists a folder, in order.
fn walk(folder: &Path, never: &Never) -> Found {
    let mut found = Found::default();
    let items = match fs::read_dir(folder) {
        Ok(items) => items,
        // Folders come and go while we look. A missing one is not a problem.
        Err(e) if e.kind() == ErrorKind::NotFound => return found,
        Err(e) => {
            found.add_closed(folder, &e);
            return found;
        }
    };
    let has_never = never.above.contains(&path_key(folder));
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
    let inside: Vec<Found> = folders.par_iter().map(|path| walk(path, never)).collect();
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

fn describe(item: &fs::DirEntry) -> io::Result<Entry> {
    // `file_type` never follows links, and junctions count as links.
    let kind = item.file_type()?;
    if kind.is_symlink() || kind.is_dir() {
        let kind = if kind.is_dir() { Kind::Dir } else { Kind::Link };
        return Ok(Entry {
            kind,
            size: 0,
            modified_ms: 0,
        });
    }
    let data = item.metadata()?;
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
    fn missing_places_are_fine() {
        let dir = tempfile::tempdir().unwrap();
        let files = list_files(&Places::for_test(dir.path()));
        assert!(files.entries.is_empty() && files.unreadable.is_empty());
    }
}

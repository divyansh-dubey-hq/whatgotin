//! The trash rules that file managers on Linux share.
//! See https://specifications.freedesktop.org/trash-spec/latest/
use crate::held::Folder;
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// The two folders in a trash.
pub struct Bin {
    pub files: Folder,
    pub info: Folder,
}

impl Bin {
    /// Makes them if they aren't there yet. Never follows a link, because that could make us put
    /// something in a folder of the system.
    pub fn open(trash: &Folder) -> io::Result<Bin> {
        Ok(Bin {
            files: trash.folder("files")?,
            info: trash.folder("info")?,
        })
    }
}

/// Moves `name` from this folder into the trash, and returns the name of its info file. `original`
/// is where that file says it was. Fails if it would have to be copied to another disk, because a
/// copy can lose things, such as its owner.
pub fn put_in(
    bin: &Bin,
    folder: &Folder,
    name: &OsStr,
    original: &Path,
    date: &str,
) -> io::Result<OsString> {
    let is_folder = folder.is_folder(name)?;
    let short = short_name(name);
    let text = format!(
        "[Trash Info]\nPath={}\nDeletionDate={date}\n",
        encode(original)
    );
    let mut number = 1;
    loop {
        let mut new = short.clone();
        if number > 1 {
            new.push(format!(".{number}"));
        }
        number += 1;
        let mut info = new.clone();
        info.push(".trashinfo");
        // Only one program can create a file, so from here on this name is ours.
        let mut writer = match bin.info.create(&info) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            made => made?,
        };
        let moved = writer
            .write_all(text.as_bytes())
            .and_then(|()| move_to(folder, name, &bin.files, &new, is_folder));
        // On a network disk, a move can work and still report an error.
        if moved.is_err() && folder.has(name) {
            let _ = bin.info.remove_file(&info);
        }
        match moved {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            moved => return moved.map(|()| info),
        }
    }
}

/// Moving replaces what is there, so first makes sure that it is something empty of our own.
fn move_to(
    from: &Folder,
    name: &OsStr,
    to: &Folder,
    new: &OsStr,
    is_folder: bool,
) -> io::Result<()> {
    if is_folder {
        to.make(new)?;
    } else {
        to.create(new)?;
    }
    let moved = from.rename(name, to, new);
    if moved.is_err() && from.has(name) {
        let _ = if is_folder {
            to.remove_folder(new)
        } else {
            to.remove_file(new)
        };
    }
    moved
}

/// The name with room for what gets added to it. No name can be longer than 255 bytes.
fn short_name(name: &OsStr) -> OsString {
    const LONGEST: usize = 200;
    if name.len() <= LONGEST {
        return name.into();
    }
    let text = name.to_string_lossy();
    let letters = text.char_indices().take_while(|(at, _)| *at < LONGEST);
    letters.map(|(_, c)| c).collect::<String>().into()
}

fn encode(path: &Path) -> String {
    let mut text = String::new();
    for byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'/' | b'-' | b'_' | b'.' | b'~' => text.push(*byte as char),
            _ if byte.is_ascii_alphanumeric() => text.push(*byte as char),
            _ => text += &format!("%{byte:02X}"),
        }
    }
    text
}

/// The top folder of the disk that `folder` is on. `mounts` is what `/proc/self/mounts` says.
pub fn top_folder(folder: &Path, mounts: &str) -> PathBuf {
    let tops = mounts.lines().filter_map(|line| line.split(' ').nth(1));
    tops.map(|top| PathBuf::from(decode_mount(top)))
        .filter(|top| folder.starts_with(top))
        .max_by_key(|top| top.components().count())
        .unwrap_or_else(|| "/".into())
}

/// Spaces and a few others are written like `\040` in there.
pub fn decode_mount(text: &str) -> String {
    let mut parts = text.split('\\');
    let mut whole = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let code = part.get(..3).and_then(|c| u8::from_str_radix(c, 8).ok());
        match code {
            Some(code) => {
                whole.push(code as char);
                whole += &part[3..];
            }
            None => {
                whole.push('\\');
                whole += part;
            }
        }
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::link_dir;
    use std::fs;
    use tempfile::TempDir;

    const DATE: &str = "2026-12-23T08:30:00";

    /// A temporary folder with an empty trash in it.
    fn with_trash() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("trash");
        for name in ["files", "info"] {
            fs::create_dir_all(trash.join(name)).unwrap();
        }
        (dir, trash)
    }

    /// Returns the info file.
    fn put_in(trash: &Path, path: &Path, original: &Path, date: &str) -> io::Result<PathBuf> {
        let folder = Folder::unheld(path.parent().unwrap())?;
        let bin = Bin::open(&Folder::open_no_link(trash)?)?;
        let info = super::put_in(&bin, &folder, path.file_name().unwrap(), original, date)?;
        Ok(trash.join("info").join(info))
    }

    fn names(folder: PathBuf) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn writes_down_where_a_file_was() {
        let (dir, trash) = with_trash();
        let file = dir.path().join("a b.txt");
        fs::write(&file, "mine").unwrap();
        let info = put_in(&trash, &file, Path::new("/home/me/100% ü/a b.txt"), DATE).unwrap();
        assert!(!file.exists());
        let kept = fs::read_to_string(trash.join("files/a b.txt")).unwrap();
        assert_eq!(kept, "mine");
        assert_eq!(info, trash.join("info").join("a b.txt.trashinfo"));
        assert_eq!(
            fs::read_to_string(info).unwrap(),
            "[Trash Info]\nPath=/home/me/100%25%20%C3%BC/a%20b.txt\nDeletionDate=2026-12-23T08:30:00\n"
        );
    }

    #[test]
    fn a_folder_goes_in_one_piece() {
        let (dir, trash) = with_trash();
        let folder = dir.path().join("tool");
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::write(folder.join("bin/app"), "1").unwrap();
        put_in(&trash, &folder, Path::new("tool"), DATE).unwrap();
        assert!(!folder.exists());
        assert_eq!(
            fs::read_to_string(trash.join("files/tool/bin/app")).unwrap(),
            "1"
        );
    }

    #[test]
    fn nothing_in_the_trash_is_written_over() {
        let (dir, trash) = with_trash();
        // The second one has lost its info file, and the third one its file.
        fs::write(trash.join("files/x"), "first").unwrap();
        fs::write(trash.join("info/x.trashinfo"), "first").unwrap();
        fs::write(trash.join("files/x.2"), "second").unwrap();
        fs::write(trash.join("info/x.3.trashinfo"), "third").unwrap();
        let file = dir.path().join("x");
        fs::write(&file, "new").unwrap();
        put_in(&trash, &file, Path::new("x"), DATE).unwrap();
        for (name, text) in [("x", "first"), ("x.2", "second"), ("x.4", "new")] {
            let path = trash.join("files").join(name);
            assert_eq!(fs::read_to_string(path).unwrap(), text, "{name}");
        }
        assert_eq!(names(trash.join("files")), ["x", "x.2", "x.4"]);
        assert_eq!(
            names(trash.join("info")),
            ["x.3.trashinfo", "x.4.trashinfo", "x.trashinfo"]
        );
    }

    #[test]
    fn a_folder_never_lands_in_another_one() {
        let (dir, trash) = with_trash();
        fs::create_dir(trash.join("files/tool")).unwrap();
        let folder = dir.path().join("tool");
        fs::create_dir(&folder).unwrap();
        put_in(&trash, &folder, Path::new("tool"), DATE).unwrap();
        assert_eq!(names(trash.join("files")), ["tool", "tool.2"]);
    }

    #[test]
    fn what_cant_be_moved_stays_and_leaves_no_trace() {
        let (dir, trash) = with_trash();
        fs::write(dir.path().join("mine"), "1").unwrap();
        // A folder can't go into a trash that is inside of it.
        assert!(put_in(&trash, dir.path(), Path::new("x"), DATE).is_err());
        assert_eq!(fs::read_to_string(dir.path().join("mine")).unwrap(), "1");
        assert!(put_in(&trash, &dir.path().join("missing"), Path::new("x"), DATE).is_err());
        assert!(names(trash.join("files")).is_empty());
        assert!(names(trash.join("info")).is_empty());
    }

    /// Any program could make it one, and then wait for a removal with admin rights.
    #[test]
    fn a_trash_with_a_link_in_it_is_not_used() {
        for linked in ["trash", "trash/files", "trash/info"] {
            let (dir, trash) = with_trash();
            let system = dir.path().join("system");
            for name in ["files", "info"] {
                fs::create_dir_all(system.join(name)).unwrap();
            }
            let file = dir.path().join("evil.sh");
            fs::write(&file, "1").unwrap();
            let link: PathBuf = dir.path().join(linked).components().collect();
            fs::remove_dir_all(&link).unwrap();
            link_dir(&system, &link);
            let error = put_in(&trash, &file, Path::new("evil.sh"), DATE).unwrap_err();
            assert!(error.to_string().contains("is a link"), "{linked}: {error}");
            assert!(file.exists(), "{linked}");
            assert_eq!(names(system.clone()), ["files", "info"], "{linked}");
            for name in ["files", "info"] {
                assert!(names(system.join(name)).is_empty(), "{linked}");
            }
        }
    }

    #[test]
    fn a_very_long_name_still_fits() {
        let (dir, trash) = with_trash();
        // The info file has a longer name than the file, and 255 is the most.
        let name = "n".repeat(250);
        for text in ["1", "2"] {
            // Windows needs this spelling for long paths.
            let folder = fs::canonicalize(dir.path()).unwrap();
            fs::write(folder.join(&name), text).unwrap();
            put_in(&trash, &folder.join(&name), Path::new(&name), DATE).unwrap();
        }
        assert_eq!(names(trash.join("files")).len(), 2);
        let info = trash.join("info").join(&names(trash.join("info"))[0]);
        assert!(fs::read_to_string(info).unwrap().contains(&name));
    }

    #[test]
    fn finds_the_disk_of_a_folder() {
        let mounts = "/dev/a / ext4 rw 0 0\n\
                      /dev/b /home ext4 rw 0 0\n\
                      tmpfs /home/me/my\\040disk\\134x tmpfs rw 0 0\n\
                      /dev/c /home/me vfat rw 0 0\n";
        for (folder, top) in [
            ("/", "/"),
            ("/usr/bin", "/"),
            ("/home2/x", "/"),
            ("/home", "/home"),
            ("/home/you", "/home"),
            ("/home/me/a", "/home/me"),
            (r"/home/me/my disk\x/a", r"/home/me/my disk\x"),
        ] {
            let found = top_folder(Path::new(folder), mounts);
            assert_eq!(found, Path::new(top), "{folder}");
        }
    }
}

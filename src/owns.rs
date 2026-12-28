//! Finds which install a file, folder or PATH entry came from.
use crate::places::{is_inside, path_key, same_path};
use crate::receipt::Receipt;
use crate::system::same_entry;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Added,
    Edited,
    Replaced,
    PutOnPath,
    /// Not listed, but inside a folder that the install created.
    InItsFolder,
}

impl How {
    pub fn text(self) -> &'static str {
        match self {
            How::Added => "added",
            How::Edited => "edited",
            How::Replaced => "replaced",
            How::PutOnPath => "put on the PATH",
            How::InItsFolder => "in a folder it added",
        }
    }
}

pub fn how(path: &Path, receipt: &Receipt) -> Option<How> {
    let changes = &receipt.changes;
    let key = path_key(path);
    let mut trees = changes.added.iter().chain(&changes.elsewhere.folders);
    let tree = trees.find(|t| is_inside(path, &t.root));
    if tree.is_some_and(|t| t.entries.iter().any(|(p, _)| path_key(p) == key)) {
        Some(How::Added)
    } else if changes
        .settings
        .iter()
        .any(|edit| same_path(&edit.path, path))
    {
        Some(How::Edited)
    } else if changes.changed.iter().any(|p| path_key(p) == key) {
        Some(How::Replaced)
    } else if changes
        .path_added
        .iter()
        .any(|(_, entry)| same_entry(entry, &path.to_string_lossy()))
    {
        Some(How::PutOnPath)
    } else {
        let mut ssh = changes.ssh.files.iter();
        let file = ssh.find(|f| f.after.is_some() && same_path(&f.path, path));
        match file {
            Some(file) if file.before.is_none() => Some(How::Added),
            Some(_) => Some(How::Edited),
            None => tree.map(|_| How::InItsFolder),
        }
    }
}

/// Receipts that list `path`, or else those that created a folder it is in.
pub fn owners<'a>(path: &Path, receipts: &'a [Receipt]) -> Vec<&'a Receipt> {
    let found: Vec<_> = receipts
        .iter()
        .filter_map(|r| Some((r, how(path, r)?)))
        .collect();
    let listed = found.iter().any(|(_, how)| *how != How::InItsFolder);
    let wanted = found
        .iter()
        .filter(|(_, how)| !listed || *how != How::InItsFolder);
    wanted.map(|(receipt, _)| *receipt).collect()
}

/// Turns `~/x`, `x` and `a/../x` into the full path that receipts use.
pub fn whole_path(path: &Path, home: &Path) -> PathBuf {
    let path = match path.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
    };
    let mut whole = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(whole.pop()),
            Component::CurDir => {}
            other => whole.push(other),
        }
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{Scope, SystemState};
    use crate::test_pc::Pc;

    fn names(path: &Path, receipts: &[Receipt]) -> Vec<String> {
        owners(path, receipts)
            .iter()
            .map(|r| r.name.clone())
            .collect()
    }

    fn installs(pc: &Pc) -> Vec<Receipt> {
        pc.write("home/.bashrc", "mine\n");
        pc.write("programs/yarn/old", "1");
        let nvm = pc.install("nvm", || {
            pc.write("home/.nvm/bin/node", "1");
            pc.write("home/.bashrc", "mine\nexport A\n");
        });
        let yarn = pc.install("yarn", || {
            pc.write("home/.nvm/bin/yarn", "1");
            pc.write("programs/yarn/old", "22");
            let path = vec![(Scope::User, r"C:\yarn\bin".into())];
            pc.system
                .write(&SystemState {
                    path,
                    ..SystemState::default()
                })
                .unwrap();
        });
        vec![nvm, yarn]
    }

    #[test]
    fn finds_the_receipt_for_a_file_inside_a_folder() {
        let pc = Pc::new();
        let all = installs(&pc);
        assert_eq!(names(&pc.path("home/.nvm/bin/node"), &all), ["nvm"]);
        assert_eq!(names(&pc.path("home/.nvm"), &all), ["nvm"]);
        // Exactly listed beats merely being in the folder.
        assert_eq!(names(&pc.path("home/.nvm/bin/yarn"), &all), ["yarn"]);
        // Appeared later, so nobody listed it, but it is clear whose folder it is.
        let later = pc.path("home/.nvm/versions/v22");
        assert_eq!(names(&later, &all), ["nvm"]);
        assert_eq!(how(&later, &all[0]), Some(How::InItsFolder));
        assert!(names(&pc.path("home/.nvmrc"), &all).is_empty());
    }

    #[test]
    fn finds_the_receipt_for_a_new_folder_elsewhere() {
        let pc = Pc::new();
        pc.write("drive/Projects/x", "mine");
        let all = [pc.install("demo", || {
            pc.write("drive/sdk/adb", "1");
            pc.write("drive/Projects/new", "mine");
        })];
        assert_eq!(names(&pc.path("drive/sdk/adb"), &all), ["demo"]);
        // There is no telling who made this one.
        assert!(names(&pc.path("drive/Projects/new"), &all).is_empty());
    }

    #[test]
    fn finds_the_receipt_that_edited_a_profile() {
        let pc = Pc::new();
        let all = installs(&pc);
        assert_eq!(names(&pc.path("home/.bashrc"), &all), ["nvm"]);
        assert_eq!(how(&pc.path("home/.bashrc"), &all[0]), Some(How::Edited));
        assert_eq!(
            how(&pc.path("programs/yarn/old"), &all[1]),
            Some(How::Replaced)
        );
        assert_eq!(
            how(Path::new(r"c:\YARN\bin\"), &all[1]),
            Some(How::PutOnPath)
        );
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn ignores_capitals_on_windows() {
        let pc = Pc::new();
        let all = installs(&pc);
        assert_eq!(names(&pc.path("HOME/.NVM/Bin/NODE"), &all), ["nvm"]);
    }

    #[test]
    fn lists_both_when_shared() {
        let pc = Pc::new();
        let mut all = installs(&pc);
        let copy = Receipt {
            name: "copy".into(),
            ..all[0].clone()
        };
        all.push(copy);
        assert_eq!(names(&pc.path("home/.nvm/bin/node"), &all), ["nvm", "copy"]);
    }

    #[test]
    fn understands_short_and_relative_paths() {
        let home = std::env::temp_dir().join("home");
        assert_eq!(
            whole_path(Path::new("~/.nvm/x"), &home),
            home.join(".nvm").join("x")
        );
        assert_eq!(whole_path(Path::new("~"), &home), home);
        let here = std::env::current_dir().unwrap();
        assert_eq!(whole_path(Path::new("a/../b"), &home), here.join("b"));
    }
}

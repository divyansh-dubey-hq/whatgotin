//! Extensions of code editors, such as `code --install-extension ms-python.python`. The editors update
//! those that are there by themselves all the time, so a new folder alone says nothing.
use crate::changes::Snapshot;
use crate::places::{Places, is_inside};
use crate::snapshot::Kind;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const OPTION: &str = "--install-extension";
/// In the home folder.
const EDITORS: &[&str] = &[
    ".antigravity",
    ".cursor",
    ".vscode",
    ".vscode-insiders",
    ".vscode-oss",
    ".vscode-server",
    ".windsurf",
];

/// The words of a command that say what it installs. The editor in front of them is there already.
pub fn without_editor<'a, 'b>(words: &'b [&'a str]) -> &'b [&'a str] {
    let start = words.iter().position(|word| word.starts_with(OPTION));
    &words[start.unwrap_or(0)..]
}

pub fn is_in(command: &str) -> bool {
    command.contains(OPTION)
}

/// `python` for `ms-python.python`.
pub fn name_in(command: &str) -> Option<&str> {
    let (_, rest) = command.split_once(OPTION)?;
    let id = rest.trim_start_matches([' ', '=', '"', '\'']);
    let id = id.split([' ', '"', '\'', '@', ';', '&', '|']).next()?;
    let (_, name) = id.split_once('.')?;
    (!name.is_empty() && !id.contains(['/', '\\'])).then_some(name)
}

/// The folders of extensions that weren't there before in any version. Those that come along with the
/// one in the command are among them.
pub fn new_ones(before: &Snapshot, after: &Snapshot, places: &Places) -> Vec<PathBuf> {
    let mut new = Vec::new();
    for editor in EDITORS {
        let folder = places.roots[0].join(editor).join("extensions");
        let there = |shot: &Snapshot| -> Vec<PathBuf> {
            let all = shot.files.entries.below(&folder).iter();
            let all = all
                .filter(|(path, entry)| entry.kind == Kind::Dir && path.parent() == Some(&folder));
            all.map(|(path, _)| path.clone()).collect()
        };
        let old: BTreeSet<String> = there(before).iter().map(|path| id(path)).collect();
        new.extend(
            there(after)
                .into_iter()
                .filter(|path| !old.contains(&id(path))),
        );
    }
    new
}

/// Whether this is in the folder of an extension.
pub fn is_one(path: &Path, places: &Places) -> bool {
    EDITORS.iter().any(|editor| {
        let folder = places.roots[0].join(editor).join("extensions");
        is_inside(path, &folder) && !is_inside(&folder, path)
    })
}

/// `ms-python.python-2026.1.0-win32-x64` without its version.
fn id(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_lowercase();
    let is_version =
        |(at, _): &(usize, &str)| name[at + 1..].starts_with(|c: char| c.is_ascii_digit());
    let end = name.match_indices('-').find(is_version);
    end.map_or(name.clone(), |(at, _)| name[..at].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_name_of_an_extension() {
        for (command, name) in [
            ("code --install-extension ms-python.python", Some("python")),
            (
                "codium --install-extension=dbaeumer.vscode-eslint@3.0.1 --force",
                Some("vscode-eslint"),
            ),
            (r#"cursor --install-extension "a.b""#, Some("b")),
            ("code --install-extension ./my.vsix", None),
            ("code --install-extension", None),
            ("npm install -g typescript", None),
        ] {
            assert_eq!(name_in(command), name, "{command}");
        }
        assert_eq!(
            id(Path::new("ms-python.python-2026.1.0-win32-x64")),
            "ms-python.python"
        );
        assert_eq!(id(Path::new("A.b")), "a.b");
    }
}

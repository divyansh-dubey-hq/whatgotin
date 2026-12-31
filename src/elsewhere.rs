//! What changed outside of the watched places during an install. Nobody can tell who did that, and your
//! own work is there too. So all of it is shown, and only a completely new folder can go.
use crate::belongs::{is_called, is_in_list, is_noisy, leads_into};
use crate::changes::{AddedTree, Changes, Edit, Own, SettingsEdit, Snapshot, copies};
use crate::places::{Places, is_inside};
use crate::system::{ItemKind, Scope, SystemItem};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Elsewhere {
    /// Completely new folders that are probably from the install. Each one only goes if you agree.
    pub folders: Vec<AddedTree>,
    /// All else could be your own work. It is only shown.
    pub added: Vec<PathBuf>,
    pub changed: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
    /// Disks that would have taken too long, so changes there are missing here.
    pub too_slow: Vec<PathBuf>,
}

/// What two looks found, before anyone asks whose it is.
#[derive(Default)]
pub struct Found {
    pub trees: Vec<AddedTree>,
    /// New folders with something in them that you had before, so they only have another name.
    pub moved: Vec<PathBuf>,
    pub changed: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
}

/// Folders at the top of a disk that hold programs, in small letters.
const SHELVES: &[&str] = &[
    "applications",
    "apps",
    "program files",
    "program files (x86)",
    "programs",
    "tools",
];

impl Elsewhere {
    /// Decides which of the new folders are probably from the install.
    pub fn new(
        found: Found,
        before: &Snapshot,
        after: &Snapshot,
        own: &Own,
        clues: &Clues,
        places: &Places,
    ) -> Elsewhere {
        let mut all = Elsewhere {
            added: found.moved,
            changed: found.changed,
            deleted: found.deleted,
            too_slow: before.files.too_slow.clone(),
            ..Elsewhere::default()
        };
        all.too_slow.extend(after.files.too_slow.clone());
        all.too_slow.sort();
        all.too_slow.dedup();
        let guard = places.guard();
        for tree in found.trees {
            // A question about something that can never go would help nobody.
            let may_go = is_likely(&tree, clues, own, places) && guard.may_ask(&tree.root).is_ok();
            match may_go {
                true => all.folders.push(tree),
                false => all.added.push(tree.root),
            }
        }
        all.added.sort();
        all
    }

    /// Adds what a later run found. What it did in the folders of the install is known already.
    pub fn merge(&mut self, new: Elsewhere) {
        for (all, new) in [
            (&mut self.added, new.added),
            (&mut self.changed, new.changed),
            (&mut self.deleted, new.deleted),
            (&mut self.too_slow, new.too_slow),
        ] {
            all.extend(new);
            all.sort();
            all.dedup();
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Elsewhere::default()
    }

    /// How many changes are only shown.
    pub fn others(&self) -> usize {
        self.added.len() + self.changed.len() + self.deleted.len()
    }
}

fn is_likely(tree: &AddedTree, clues: &Clues, own: &Own, places: &Places) -> bool {
    let root = &tree.root;
    if own.folders.iter().any(|folder| is_inside(root, folder)) {
        return true;
    }
    let Some(top) = places.drives.top_of(root).filter(|_| tree.is_folder()) else {
        return false;
    };
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    if is_noisy(&name) {
        return false;
    }
    let below = root.components().skip(top.components().count());
    let mut above = below.map(|part| part.as_os_str().to_string_lossy().to_lowercase());
    let is_on_shelf = match (above.next(), above.next(), above.next()) {
        (Some(_), None, _) => true,
        (Some(shelf), Some(_), None) => SHELVES.contains(&shelf.as_str()),
        _ => false,
    };
    is_on_shelf || own.names.iter().any(|tool| is_called(&name, tool)) || clues.lead_into(root)
}

/// What is new on the computer and has a path in it.
pub struct Clues<'a> {
    path: Vec<&'a str>,
    items: Vec<&'a SystemItem>,
    /// What the install put in settings files, with one kind of slashes.
    lines: Vec<String>,
}

impl<'a> Clues<'a> {
    pub fn new(before: &'a Snapshot, after: &'a Snapshot, settings: &[SettingsEdit]) -> Clues<'a> {
        let (old, new) = (&before.system, &after.system);
        let is_new = |entry: &&(Scope, String)| copies(&old.path, entry) == 0;
        let path = new.path.iter().filter(is_new);
        let items = new.items.difference(&old.items);
        Clues {
            path: path.map(|(_, entry)| entry.as_str()).collect(),
            items: items.filter(|item| old.looked_for(item)).collect(),
            lines: new_lines(settings).collect(),
        }
    }

    /// The same from a receipt. What starts by itself could be yours too, so that only counts if it
    /// `has_its_name`.
    pub fn in_receipt(
        changes: &'a Changes,
        has_its_name: impl Fn(&SystemItem) -> bool,
        home: &Path,
    ) -> Clues<'a> {
        let items = changes.items_added.iter().filter(|item| match item.kind {
            ItemKind::Startup | ItemKind::Service | ItemKind::ScheduledTask => has_its_name(item),
            _ => true,
        });
        Clues {
            path: changes.path_added.iter().map(|(_, e)| e.as_str()).collect(),
            items: items.collect(),
            lines: new_lines(&changes.settings)
                .map(|text| with_whole_home(&text, home))
                .collect(),
        }
    }

    /// New entries in the lists of installed programs and packages.
    pub fn programs(&self) -> Vec<&'a SystemItem> {
        let items = self.items.iter().copied();
        let is_program = |item: &&SystemItem| {
            [ItemKind::InstalledProgram, ItemKind::Package].contains(&item.kind)
        };
        items.filter(is_program).collect()
    }

    pub fn lead_into(&self, folder: &Path) -> bool {
        let text = folder.to_string_lossy().replace('\\', "/");
        let names_it = |line: &String| names_path(line, &text);
        self.path.iter().any(|entry| is_in_list(entry, folder))
            || self.items.iter().any(|item| leads_into(item, folder))
            || self.lines.iter().any(names_it)
    }
}

/// Whether this path is somewhere in the text. `/data/sdk-2` is another one than `/data/sdk`.
pub fn names_path(text: &str, path: &str) -> bool {
    let is_whole = |after: &str| !after.starts_with(|c: char| c.is_alphanumeric() || c == '-');
    let mut places = text.match_indices(path);
    places.any(|(at, _)| is_whole(&text[at + path.len()..]))
}

fn new_lines(settings: &[SettingsEdit]) -> impl Iterator<Item = String> {
    let edits = settings.iter().flat_map(|file| &file.edits);
    edits.map(|edit: &Edit| String::from_utf8_lossy(&edit.added).replace('\\', "/"))
}

/// Most lines in a shell profile say `$HOME/.cargo` or `~/.cargo`.
fn with_whole_home(text: &str, home: &Path) -> String {
    let home = home.to_string_lossy().replace('\\', "/") + "/";
    let ways = [
        "$HOME/",
        "${HOME}/",
        "$env:USERPROFILE/",
        "%USERPROFILE%/",
        "~/",
    ];
    let mut text = text.to_string();
    for way in ways {
        text = text.replace(way, &home);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::Changes;
    use crate::system::SystemState;
    use crate::test_pc::Pc;
    use std::collections::BTreeMap;
    use std::fs;

    /// A disk with some of your own things on it.
    fn pc() -> Pc {
        let pc = Pc::new();
        for file in [
            "Projects/app/main.rs",
            "Projects/app/old.rs",
            "Games/chess/x",
        ] {
            pc.write(&format!("drive/{file}"), "mine");
        }
        pc
    }

    fn roots(changes: &Changes) -> Vec<PathBuf> {
        let folders = changes.elsewhere.folders.iter();
        folders.map(|tree| tree.root.clone()).collect()
    }

    fn assert_nothing_else(changes: &Changes) {
        let changes = Changes {
            elsewhere: Elsewhere::default(),
            ..changes.clone()
        };
        assert_eq!(changes, Changes::default());
    }

    #[test]
    fn a_new_folder_at_the_top_of_a_disk_is_probably_from_the_install() {
        let pc = pc();
        let before = pc.take();
        pc.write("drive/Android/Sdk/adb", "12345");
        let changes = pc.changes(&before, &["studio"]);
        let [tree] = &changes.elsewhere.folders[..] else {
            panic!("{changes:?}");
        };
        assert_eq!(tree.root, pc.path("drive/Android"));
        assert_eq!((tree.file_count(), tree.bytes), (1, 5));
        assert_eq!(changes.elsewhere.others(), 0);
        assert_nothing_else(&changes);
        assert!(!changes.is_nothing());
    }

    #[test]
    fn your_own_work_is_only_shown() {
        let pc = pc();
        let before = pc.take();
        pc.write("drive/Projects/app/main.rs", "mine, and longer");
        pc.write("drive/Projects/app/new.rs", "mine");
        pc.write("drive/Projects/other/main.rs", "mine");
        pc.write("drive/notes.txt", "mine");
        fs::remove_file(pc.path("drive/Projects/app/old.rs")).unwrap();
        // It says nothing about who made it.
        pc.write("drive/temp/x", "?");
        let changes = pc.changes(&before, &["demo"]);
        let paths =
            |names: &[&str]| -> Vec<PathBuf> { names.iter().map(|name| pc.path(name)).collect() };
        let expected = Elsewhere {
            added: paths(&[
                "drive/Projects/app/new.rs",
                "drive/Projects/other",
                "drive/notes.txt",
                "drive/temp",
            ]),
            changed: paths(&["drive/Projects/app/main.rs"]),
            deleted: paths(&["drive/Projects/app/old.rs"]),
            ..Elsewhere::default()
        };
        assert_eq!(changes.elsewhere, expected);
        assert_nothing_else(&changes);
        // An agent's install needs no receipt for that.
        assert!(changes.is_nothing());
    }

    #[test]
    fn a_new_folder_further_down_needs_a_clue() {
        let into = |kind, id: &str, value: String| SystemItem {
            kind,
            id: id.into(),
            value,
        };
        let pc = pc();
        pc.write("drive/Tools/old/x", "mine");
        let folder = pc.path("drive/Games/demo-4").display().to_string();
        let variable = into(ItemKind::EnvVar(Scope::User), "X_HOME", folder.clone());
        let program = into(
            ItemKind::InstalledProgram,
            "x",
            format!("X\n\"{folder}/remove.exe\" /S\n{folder}"),
        );
        let service = into(ItemKind::Service, "x", format!("\"{folder}/bin/x.exe\" -k"));
        let on_path = SystemState {
            path: vec![(Scope::User, format!("{folder}/bin"))],
            ..SystemState::default()
        };
        let with = |item: &SystemItem| SystemState {
            items: [item.clone()].into(),
            ..SystemState::default()
        };
        let nothing = SystemState::default();
        let before = pc.take();
        pc.write("drive/Games/demo-4/bin/x", "1");
        pc.write("drive/Tools/new/x", "1");
        for (state, names, expected) in [
            (&nothing, &["other"][..], false),
            // Part of a name is no clue. This could be your own folder.
            (&nothing, &["demo"], false),
            (&nothing, &["demo-4"], true),
            (&on_path, &[], true),
            (&with(&variable), &[], true),
            (&with(&program), &[], true),
            (&with(&service), &[], true),
        ] {
            pc.system.write(state).unwrap();
            let changes = pc.changes(&before, names);
            let mut all = vec![pc.path("drive/Tools/new")];
            if expected {
                all.insert(0, pc.path("drive/Games/demo-4"));
            }
            assert_eq!(roots(&changes), all, "{state:?} {names:?}");
            assert_eq!(changes.elsewhere.others(), usize::from(!expected));
            // The clue works in both directions.
            assert_eq!(changes.items_added.len(), state.items.len(), "{changes:?}");
        }
        pc.system.write(&nothing).unwrap();
        let line = format!("export PATH=\"{}/bin:$PATH\"\n", folder.replace('\\', "/"));
        pc.write("home/.bashrc", &line);
        assert_eq!(roots(&pc.changes(&before, &[])).len(), 2);
    }

    /// There would be a question about it that no answer helps with.
    #[test]
    fn what_can_never_go_is_only_shown() {
        let mut pc = pc();
        let before = pc.take();
        pc.write("drive/sdk/x", "1");
        pc.write("drive/other/mine/x", "1");
        pc.places.never.push(pc.path("drive/other/mine"));
        let changes = pc.changes(&before, &["other"]);
        assert_eq!(roots(&changes), [pc.path("drive/sdk")]);
        assert_eq!(changes.elsewhere.added, [pc.path("drive/other")]);
    }

    #[test]
    fn your_own_folder_is_not_new_because_it_has_another_name() {
        let pc = pc();
        pc.write("home/code/x", "mine");
        let before = pc.take();
        fs::rename(pc.path("drive/Projects"), pc.path("drive/Work")).unwrap();
        fs::rename(pc.path("home/code"), pc.path("drive/code")).unwrap();
        pc.write("drive/sdk/x", "1");
        let changes = pc.changes(&before, &[]);
        assert_eq!(roots(&changes), [pc.path("drive/sdk")]);
        let mine = [pc.path("drive/Work"), pc.path("drive/code")];
        assert_eq!(changes.elsewhere.added, mine);
        assert_eq!(changes.elsewhere.deleted, [pc.path("drive/Projects")]);
    }

    /// Nobody saw what was in it before.
    #[test]
    fn a_folder_that_could_not_be_opened_before_has_nothing_new() {
        let pc = pc();
        let mut before = pc.take();
        let tools = pc.path("drive/Tools");
        pc.write("drive/Tools/old/x", "mine");
        let entry = crate::snapshot::Entry {
            kind: crate::snapshot::Kind::Dir,
            size: 0,
            modified_ms: 0,
        };
        let mut entries: Vec<_> = before.files.entries.clone().into_iter().collect();
        entries.push((tools.clone(), entry));
        before.files.entries = crate::listing::Listing::new(entries);
        before.files.unreadable.push(tools);
        let changes = pc.changes(&before, &["old"]);
        assert!(changes.elsewhere.is_empty(), "{:?}", changes.elsewhere);
    }

    /// Otherwise everything on it would look new or gone.
    #[test]
    fn a_disk_that_only_one_look_has_seen_counts_for_nothing() {
        let pc = pc();
        let (without, with) = (Pc::new().take(), pc.take());
        for (mut before, after) in [(without.clone(), with.clone()), (with, without)] {
            // An older version of us didn't look there at all.
            let compare = |before: &Snapshot| {
                crate::changes::compare(before, &after, &Own::default(), &pc.places)
            };
            assert_eq!(compare(&before), Changes::default());
            for number in before.files.drives.values_mut() {
                *number += 1;
            }
            assert_eq!(compare(&before), Changes::default());
        }
        // Another disk has the same letter now.
        let before = pc.take();
        pc.write("drive/Android/x", "1");
        let mut after = pc.take();
        *after.files.drives.values_mut().next().unwrap() += 1;
        let changes = crate::changes::compare(&before, &after, &Own::default(), &pc.places);
        assert_eq!(changes, Changes::default());
    }

    #[test]
    fn says_which_disk_takes_too_long() {
        let mut pc = pc();
        pc.places.drives.patience = std::time::Duration::ZERO;
        let before = pc.take();
        pc.write("drive/Android/x", "1");
        let changes = pc.changes(&before, &[]);
        assert_eq!(changes.elsewhere.too_slow, [pc.path("drive")]);
        assert!(changes.elsewhere.folders.is_empty() && changes.is_nothing());
    }

    #[test]
    fn a_later_run_adds_to_the_same_folder() {
        let pc = pc();
        let first = pc.take();
        pc.write("drive/Android/old", "1");
        pc.write("drive/Android/gone", "1");
        let mut all = pc.changes(&first, &[]);
        let before = pc.take();
        pc.write("drive/Android/old", "22");
        pc.write("drive/Android/new/x", "333");
        pc.write("drive/Projects/app/new.rs", "mine");
        fs::remove_file(pc.path("drive/Android/gone")).unwrap();
        let own = Own {
            names: Vec::new(),
            folders: all.own_folders(&pc.places),
        };
        let after = pc.take();
        let new = crate::changes::compare(&before, &after, &own, &pc.places);
        all.merge(new, &BTreeMap::new(), &before, &after);
        let [tree] = &all.elsewhere.folders[..] else {
            panic!("{all:?}");
        };
        let files: Vec<_> = tree.entries.iter().map(|(path, _)| path.clone()).collect();
        let names = ["", "/new", "/new/x", "/old"];
        assert_eq!(
            files,
            names.map(|name| pc
                .path(&format!("drive/Android{name}"))
                .components()
                .collect::<PathBuf>())
        );
        assert_eq!(tree.bytes, 5);
        assert_eq!(all.elsewhere.added, [pc.path("drive/Projects/app/new.rs")]);
        assert_eq!(all.elsewhere.others(), 1);
        assert_nothing_else(&all);
    }

    /// The receipts that you already have don't have this, and older versions don't know it.
    #[test]
    fn is_left_out_of_a_receipt_without_it() {
        let empty = serde_json::to_value(Changes::default()).unwrap();
        assert!(empty.get("elsewhere").is_none());
        let old: Changes = serde_json::from_value(empty).unwrap();
        assert!(old.elsewhere.is_empty());
    }
}

//! Compares two snapshots and separates the install's work from everything else.
use crate::agent_settings;
use crate::belongs::{
    Clues, belongs, browser_folders, class_name, could_be_a_program, folders_with_a_clue,
    is_shared, own_folders,
};
use crate::elsewhere::{self, Elsewhere, Found};
use crate::held;
use crate::installs::Reach;
use crate::listing::Listing;
use crate::places::{Places, is_inside, path_key};
use crate::snapshot::{Entry, Files, Kind, list_files, modified_ms};
use crate::ssh;
use crate::system::{
    Commands, ItemKind, Scope, System, SystemItem, SystemState, UNKNOWN, same_entry,
};
use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffOp, capture_diff_slices};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Everything we look at, at one moment.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub taken_ms: i64,
    /// Admin rights can show things that were hidden before.
    pub admin: bool,
    pub files: Files,
    pub system: SystemState,
    /// Contents of the shell profiles and other small settings files that exist.
    pub settings: BTreeMap<PathBuf, Vec<u8>>,
    /// Those that we couldn't read or, with admin rights, didn't want to. Only their dates.
    pub unread: BTreeMap<PathBuf, i64>,
    pub ssh: ssh::Files,
    /// All that is in some of the registry keys, however deep. `system` has only the upper ones.
    pub keys_inside: KeysInside,
    /// What the scheduled tasks run, and some services. This has a part of its own in the file, because older versions
    /// didn't write it down.
    #[serde(skip)]
    pub tasks: Commands,
    /// What Claude Code starts by itself. The same goes for this.
    #[serde(skip)]
    pub agent: agent_settings::Commands,
}

/// The keys in a registry key, for each one that was looked into.
pub type KeysInside = BTreeMap<String, BTreeSet<String>>;

/// A new file, or a new folder with everything in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddedTree {
    pub root: PathBuf,
    /// Includes the root itself.
    pub entries: Vec<(PathBuf, Entry)>,
    pub bytes: u64,
}

impl AddedTree {
    pub fn new(root: PathBuf, entries: Vec<(PathBuf, Entry)>) -> AddedTree {
        let mut tree = AddedTree {
            root,
            entries,
            bytes: 0,
        };
        tree.count_bytes();
        tree
    }

    pub fn is_folder(&self) -> bool {
        self.entries
            .first()
            .is_some_and(|(_, e)| e.kind == Kind::Dir)
    }

    /// Entries are always in order, which makes this quick.
    fn find(&mut self, path: &Path) -> Option<&mut Entry> {
        let at = self
            .entries
            .binary_search_by(|(p, _)| p.as_path().cmp(path))
            .ok()?;
        Some(&mut self.entries[at].1)
    }

    fn count_bytes(&mut self) {
        self.bytes = self.entries.iter().map(|(_, e)| e.size).sum();
    }

    pub fn file_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|(_, e)| e.kind != Kind::Dir)
            .count()
    }
}

/// One place in a settings file: the lines the install put there, and the ones it took away.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Edit {
    #[serde(with = "text")]
    pub added: Vec<u8>,
    #[serde(with = "text", default, skip_serializing_if = "Vec::is_empty")]
    pub lost: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsEdit {
    pub path: PathBuf,
    /// The file before the install. Missing if there was none.
    pub before_hash: Option<u64>,
    pub edits: Vec<Edit>,
    /// Tells whether the file is still exactly as the install left it. Missing if it was deleted.
    pub after_hash: Option<u64>,
}

/// A system setting that existed before and now has another value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemChange {
    pub item: SystemItem,
    pub before: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Changes {
    pub added: Vec<AddedTree>,
    pub settings: Vec<SettingsEdit>,
    pub changed: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
    pub path_added: Vec<(Scope, String)>,
    pub path_removed: Vec<(Scope, String)>,
    /// The whole PATH as it was, if the install changed it.
    pub path_before: Option<Vec<(Scope, String)>>,
    pub items_added: Vec<SystemItem>,
    pub items_removed: Vec<SystemItem>,
    pub items_changed: Vec<ItemChange>,
    /// Those of the items above that something ties to the install. Receipts of older versions
    /// don't have this. They blame every change on the install.
    pub items_checked: BTreeSet<(ItemKind, String)>,
    /// What was in each new registry key right after the install. Receipts of older versions don't
    /// have this.
    pub keys_inside: KeysInside,
    /// Probably other programs at work. Never removed without asking.
    pub unsure: Vec<PathBuf>,
    /// System items that are probably from other programs. They are shown, and never removed.
    pub items_unsure: Vec<SystemItem>,
    /// Kinds of settings that couldn't be read, so changes to them are missing here.
    pub not_checked: Vec<ItemKind>,
    /// Folders and settings files that couldn't be opened, and that may have changed.
    pub closed: Vec<PathBuf>,
    /// Files that decide who can sign in with SSH. They are shown, and never changed back.
    pub ssh: ssh::Changes,
    /// What isn't in a watched place.
    #[serde(skip_serializing_if = "Elsewhere::is_empty")]
    pub elsewhere: Elsewhere,
    /// What Claude Code starts by itself since then. It is shown, and never taken out.
    #[serde(skip_serializing_if = "agent_settings::Changes::is_empty")]
    pub agent: agent_settings::Changes,
    /// What only the time ties to the install. Noted when a removal begins, because what goes first can be
    /// what shows that the rest is the install's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maybe_yours: Option<Vec<PathBuf>>,
}

/// What helps tell the tool's files apart from those of other programs.
#[derive(Debug, Clone, Default)]
pub struct Own {
    /// Words that identify it, such as `nvm`.
    pub names: Vec<String>,
    /// Folders an earlier run already showed to be its own.
    pub folders: Vec<PathBuf>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn take(places: &Places, system: &dyn System) -> anyhow::Result<Snapshot> {
    take_within(Reach::Everything, places, system)
}

impl Snapshot {
    pub fn to_bytes(&self) -> anyhow::Result<Vec<u8>> {
        let mut bytes = postcard::to_extend(&self.tasks, postcard::to_stdvec(self)?)?;
        bytes = postcard::to_extend(&self.agent, bytes)?;
        Ok(bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Snapshot> {
        let (shot, rest): (Snapshot, _) = postcard::take_from_bytes(bytes)?;
        let (tasks, rest) = match rest.is_empty() {
            true => (Commands::new(), rest),
            false => postcard::take_from_bytes(rest)?,
        };
        let agent = match rest.is_empty() {
            true => None,
            false => postcard::from_bytes(rest)?,
        };
        Ok(Snapshot {
            tasks,
            agent,
            ..shot
        })
    }
}

/// Lists the files only if everything is within reach.
pub fn take_within(reach: Reach, places: &Places, system: &dyn System) -> anyhow::Result<Snapshot> {
    let taken_ms = now_ms();
    let list = || match reach {
        Reach::Everything => list_files(places),
        Reach::Settings | Reach::Nothing => Files::default(),
    };
    let read = || rayon::join(|| system.read(), || system.commands_of_tasks());
    let (mut files, (state, tasks)) = rayon::join(list, read);
    let admin = system.is_admin();
    let (mut settings, mut unread) = (BTreeMap::new(), BTreeMap::new());
    for path in &places.settings_files {
        match held::read_settings(path, places, admin) {
            Ok(text) => drop(settings.insert(path.clone(), text)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => {
                let date = fs::metadata(path).map_or(0, |data| modified_ms(&data));
                unread.insert(path.clone(), date);
                files.unreadable.push(path.clone());
            }
        }
    }
    files.unreadable.sort();
    let state = state?;
    let mut tasks = tasks.unwrap_or_default();
    tasks.extend(system.commands_of_services(&state));
    Ok(Snapshot {
        taken_ms,
        admin,
        files,
        system: state,
        settings,
        unread,
        ssh: ssh::look(places, admin),
        keys_inside: KeysInside::new(),
        tasks,
        agent: agent_settings::look(places, admin),
    })
}

/// Lists all that is in these registry keys. Without an answer, nothing is noted.
pub fn look_into_keys<'a>(
    shot: &mut Snapshot,
    keys: impl IntoIterator<Item = &'a SystemItem>,
    system: &dyn System,
) {
    for key in keys {
        if key.kind == ItemKind::RegistryKey
            && let Ok(inside) = system.keys_inside(&key.id)
        {
            let inside = inside.into_iter().collect();
            shot.keys_inside.insert(key.id.clone(), inside);
        }
    }
}

/// Looks into the keys that are new, and again into those that were looked into before.
pub fn look_into_new_keys(before: &Snapshot, after: &mut Snapshot, system: &dyn System) {
    if before.system.unread.contains(&ItemKind::RegistryKey) {
        return;
    }
    let is_wanted = |key: &&SystemItem| {
        !before.system.items.contains(key) || before.keys_inside.contains_key(&key.id)
    };
    let items = after.system.items.iter();
    let keys = items.filter(|item| item.kind == ItemKind::RegistryKey);
    let keys: Vec<SystemItem> = keys.filter(is_wanted).cloned().collect();
    look_into_keys(after, &keys, system);
}

pub fn compare(before: &Snapshot, after: &Snapshot, own: &Own, places: &Places) -> Changes {
    let mut changes = Changes::default();
    let paths: BTreeSet<_> = before
        .settings
        .keys()
        .chain(after.settings.keys())
        .collect();
    for path in paths {
        let (old, now) = (before.settings.get(path), after.settings.get(path));
        match edit_between(path, old, now) {
            Some(_) if is_hidden(path, &before.files, &after.files) => {}
            Some(edit) => changes.settings.push(edit),
            None => {}
        }
    }
    let clues = elsewhere::Clues::new(before, after, &changes.settings);
    let elsewhere = compare_files(before, after, own, &clues, places, &mut changes);
    changes.closed = closed(before, after, places);
    changes.elsewhere = Elsewhere::new(elsewhere, before, after, own, &clues, places);
    compare_system(before, after, own, places, &mut changes);
    changes.ssh = ssh::compare(&before.ssh, &after.ssh);
    let files = [&before.files.entries, &after.files.entries];
    changes.agent = agent_settings::compare(&before.agent, &after.agent, files, places);
    changes
}

fn is_hidden(file: &PathBuf, old: &Files, new: &Files) -> bool {
    old.unreadable.contains(file) || new.unreadable.contains(file)
}

/// What couldn't be opened before or after the install, unless its date says that it is the same.
fn closed(before: &Snapshot, after: &Snapshot, places: &Places) -> Vec<PathBuf> {
    let (old, new) = (&before.files, &after.files);
    let is_there = |files: &Files, folder: &PathBuf| {
        files.entries.contains_key(folder) || places.roots.contains(folder)
    };
    let date = |files: &Files, folder: &PathBuf| files.closed.get(folder).copied().flatten();
    let is_other = |was: Option<i64>, now: Option<i64>| was.is_none() || was != now;
    // A new folder is listed as such, and a removal says so if it still can't be opened.
    let folders = old.closed.keys().chain(new.closed.keys()).filter(|folder| {
        is_other(date(old, folder), date(new, folder))
            && is_there(old, folder)
            && is_there(new, folder)
    });
    let entry = |files: &Files, file: &PathBuf| files.entries.get(file).copied();
    let files = places.settings_files.iter().filter(|file| {
        let is_other = match (before.unread.get(*file), after.unread.get(*file)) {
            // These are the dates of the file itself, even if there is a link to it.
            (Some(was), Some(now)) => was != now,
            _ => entry(old, file).is_none() || entry(old, file) != entry(new, file),
        };
        is_hidden(file, old, new) && is_other
    });
    let all: BTreeSet<&PathBuf> = folders.chain(files).collect();
    all.into_iter().cloned().collect()
}

/// Returns what isn't in a watched place.
fn compare_files(
    before: &Snapshot,
    after: &Snapshot,
    own: &Own,
    clues: &elsewhere::Clues,
    places: &Places,
    out: &mut Changes,
) -> Found {
    let settings: HashSet<String> = places.settings_files.iter().map(|p| path_key(p)).collect();
    let (old, new) = (&before.files.entries, &after.files.entries);
    let unreadable_in = |shot: &Snapshot, path: &Path| {
        let mut folders = shot.files.unreadable.iter();
        folders.find(|folder| is_inside(path, folder)).cloned()
    };

    let mut elsewhere = Found::default();
    let is_unseen =
        |path: &Path| places.is_elsewhere(path) && !is_on_same_disk(path, before, after);

    let (gone, different) = Listing::compare(old, new);
    let mut gone: HashMap<String, (&PathBuf, &Entry)> = gone
        .into_iter()
        .filter(|(path, _)| !is_unseen(path))
        .map(|(path, entry)| (path_key(path), (path, entry)))
        .collect();
    let mut trees: Vec<(PathBuf, Vec<(PathBuf, Entry)>)> = Vec::new();
    let mut changed: Vec<&PathBuf> = Vec::new();

    // Paths are sorted, so a folder always comes right before its contents.
    for (path, entry, was) in different {
        if is_unseen(path) {
            continue;
        }
        // The same path with different capitals is not a new one.
        let was = was.or_else(|| gone.remove(&path_key(path)).map(|(_, e)| e));
        if was == Some(entry) || settings.contains(&path_key(path)) {
            continue;
        }
        if was.is_some() {
            changed.push(path);
            continue;
        }
        if let Some((root, entries)) = trees.last_mut()
            && path.starts_with(root)
        {
            entries.push((path.clone(), *entry));
            continue;
        }
        if out.unsure.last().is_some_and(|u| path.starts_with(u)) {
            continue;
        }
        // It may have been there all along: the first look couldn't see into this folder.
        match unreadable_in(before, path) {
            Some(folder) if before.files.closed.contains_key(&folder) => {}
            Some(folder) => out.unsure.push(folder),
            None => trees.push((path.clone(), vec![(path.clone(), *entry)])),
        }
    }

    // What a file is still like after someone has moved it.
    let id = |path: &Path, entry: &Entry| {
        let is_file = entry.kind == Kind::File && entry.size > 0;
        let name = path.file_name().map(|name| name.to_os_string());
        is_file.then_some((name, entry.size, entry.modified_ms))
    };
    let had = gone.values().filter_map(|(path, entry)| id(path, entry));
    let had: HashSet<_> = had.collect();
    let is_mine = |(path, entry): &(PathBuf, Entry)| {
        !had.is_empty() && id(path, entry).is_some_and(|id| had.contains(&id))
    };
    let new = trees.iter().flat_map(|(_, entries)| entries);
    let folders = new.filter(|(_, entry)| entry.kind == Kind::Dir);
    let folders = folders.map(|(path, _)| path);
    let leads_into = |folder: &Path| clues.lead_into(folder);
    let clear = folders_with_a_clue(folders, leads_into, &clues.programs(), own, places);
    let own = &Own {
        names: own.names.clone(),
        folders: [&own.folders[..], &clear].concat(),
    };
    for (root, entries) in trees {
        if !places.is_elsewhere(&root) {
            sort_out(root, entries, own, places, out);
        } else if entries.iter().any(is_mine) {
            elsewhere.moved.push(root);
        } else {
            elsewhere.trees.push(AddedTree::new(root, entries));
        }
    }
    for path in changed {
        if places.is_elsewhere(path) {
            elsewhere.changed.push(path.clone());
        } else if belongs(path, false, own, places) {
            out.changed.push(path.clone());
        } else {
            out.unsure.push(path.clone());
        }
    }
    let mut gone: Vec<_> = gone.into_values().collect();
    gone.sort_by_key(|(path, _)| *path);
    for (path, entry) in gone {
        if places.is_elsewhere(path) {
            let deleted = &mut elsewhere.deleted;
            let known = deleted.last().is_some_and(|d| path.starts_with(d));
            if !known && unreadable_in(after, path).is_none() {
                deleted.push(path.clone());
            }
            continue;
        }
        let known = out.deleted.last().is_some_and(|d| path.starts_with(d));
        if !known
            && !settings.contains(&path_key(path))
            && belongs(path, entry.kind == Kind::Dir, own, places)
            && unreadable_in(after, path).is_none()
        {
            out.deleted.push(path.clone());
        }
    }
    elsewhere
}

/// Whether both looks have seen the disk that this is on. If not, everything there would look new, or
/// gone.
fn is_on_same_disk(path: &Path, before: &Snapshot, after: &Snapshot) -> bool {
    let (old, new) = (&before.files.drives, &after.files.drives);
    let around = old.keys().chain(new.keys());
    let around = around.filter(|top| is_inside(path, top));
    let top = around.max_by_key(|top| top.components().count());
    top.is_some_and(|top| old.get(top).is_some() && old.get(top) == new.get(top))
}

/// Decides about a new folder as a whole, unless many programs share it, such as `.config`. Then
/// each thing inside is judged on its own.
fn sort_out(
    root: PathBuf,
    entries: Vec<(PathBuf, Entry)>,
    own: &Own,
    places: &Places,
    out: &mut Changes,
) {
    let (mut mine, mut others) = (Vec::new(), Vec::new());
    let mut any = false;
    let mut last: Option<(PathBuf, bool)> = None;
    let browsers = browser_folders(&entries, own, places);
    for (path, entry) in entries {
        if let Some((folder, yes)) = &last
            && path.starts_with(folder)
        {
            if *yes {
                mine.push((path, entry));
            }
            continue;
        }
        let is_folder = entry.kind == Kind::Dir;
        if is_folder && is_shared(&path, places) {
            mine.push((path, entry));
            continue;
        }
        let yes = !browsers.contains(&path) && belongs(&path, is_folder, own, places);
        last = Some((path.clone(), yes));
        any |= yes;
        if yes {
            mine.push((path, entry));
        } else {
            others.push(path);
        }
    }
    if any || others.is_empty() {
        out.added.push(AddedTree::new(root, mine));
        out.unsure.extend(others);
    } else {
        out.unsure.push(root);
    }
}

fn edit_between(path: &Path, old: Option<&Vec<u8>>, now: Option<&Vec<u8>>) -> Option<SettingsEdit> {
    if old == now {
        return None;
    }
    Some(match now {
        Some(now) => settings_edit(path, old, now),
        None => SettingsEdit {
            path: path.to_path_buf(),
            before_hash: old.map(|text| hash(text)),
            edits: Vec::new(),
            after_hash: None,
        },
    })
}

pub fn settings_edit(path: &Path, old: Option<&Vec<u8>>, now: &[u8]) -> SettingsEdit {
    let before = old.map_or(&[][..], |o| o);
    // If the last line had no line break, adding one is not a change to that line.
    let mut ends = vec![&b""[..]];
    if !before.is_empty() && !before.ends_with(b"\n") {
        ends.splice(0..0, line_ends(before));
    }
    let edits = ends
        .iter()
        .map(|end| edits(&[before, end].concat(), now))
        .min_by_key(|edits| lost_lines(edits))
        .unwrap_or_default();
    SettingsEdit {
        path: path.to_path_buf(),
        before_hash: old.map(|text| hash(text)),
        edits,
        after_hash: Some(hash(now)),
    }
}

/// The line breaks this text may use, the likely one first. Windows sometimes saves settings with
/// two bytes per letter.
fn line_ends(text: &[u8]) -> [&'static [u8]; 2] {
    let [short, long]: [&[u8]; 2] = if !text.contains(&0) {
        [b"\n", b"\r\n"]
    } else if text.starts_with(&[0xfe, 0xff]) || text[0] == 0 {
        [b"\0\n", b"\0\r\0\n"]
    } else {
        [b"\n\0", b"\r\0\n\0"]
    };
    if text.contains(&b'\r') {
        [long, short]
    } else {
        [short, long]
    }
}

/// Asks what each new scheduled task runs.
pub fn look_at_new_tasks(before: &Snapshot, after: &mut Snapshot, system: &dyn System) {
    let is_unread = |shot: &Snapshot| shot.system.unread.contains(&ItemKind::ScheduledTask);
    if is_unread(before) || before.admin != after.admin {
        return;
    }
    let old: HashSet<&str> = tasks(&before.system).map(|task| task.id.as_str()).collect();
    let new = tasks(&after.system).filter(|task| !old.contains(task.id.as_str()));
    let new: Vec<SystemItem> = new.filter(|task| task.value.is_empty()).cloned().collect();
    for task in new {
        if let Some(value) = system.task_program(&task) {
            after.system.items.remove(&task);
            after.system.items.insert(SystemItem { value, ..task });
        }
    }
}

fn tasks(state: &SystemState) -> impl Iterator<Item = &SystemItem> {
    let items = state.items.iter();
    items.filter(|item| item.kind == ItemKind::ScheduledTask)
}

/// How often `entry` is on this PATH, whatever way it is written.
pub fn copies(path: &[(Scope, String)], entry: &(Scope, String)) -> usize {
    let same = |other: &&(Scope, String)| other.0 == entry.0 && same_entry(&other.1, &entry.1);
    path.iter().filter(same).count()
}

impl Changes {
    /// New folders that nobody can put down to the install, but that look like one.
    pub fn unclear(&self, after: &Snapshot, places: &Places) -> Vec<PathBuf> {
        let files = &after.files.entries;
        let is_folder = |path: &&PathBuf| files.get(path).is_some_and(|e| e.kind == Kind::Dir);
        let could_be = |path: &&PathBuf| {
            let mut inside = files.below(path).iter();
            inside.any(|(path, entry)| entry.kind != Kind::Dir && could_be_a_program(path, places))
        };
        let folders = self.unsure.iter().filter(is_folder);
        folders.filter(could_be).cloned().collect()
    }

    /// Whether nothing of this can be put down to the install.
    pub fn is_nothing(&self) -> bool {
        let Changes {
            added,
            settings,
            changed,
            deleted,
            path_added,
            path_removed,
            path_before: _,
            items_added,
            items_removed,
            items_changed,
            items_checked: _,
            keys_inside: _,
            unsure: _,
            items_unsure: _,
            not_checked: _,
            closed: _,
            ssh,
            elsewhere,
            agent,
            // It says nothing new.
            maybe_yours: _,
        } = self;
        added.is_empty()
            && settings.is_empty()
            && [changed, deleted].iter().all(|paths| paths.is_empty())
            && [path_added, path_removed]
                .iter()
                .all(|entries| entries.is_empty())
            && [items_added, items_removed]
                .iter()
                .all(|items| items.is_empty())
            && items_changed.is_empty()
            && ssh.is_empty()
            && elsewhere.folders.is_empty()
            && agent.new.is_empty()
    }

    /// New folders that belong to the tool alone. A later run may count on those.
    pub fn own_folders(&self, places: &Places) -> Vec<PathBuf> {
        own_folders(self.added.iter().chain(&self.elsewhere.folders), places)
    }

    /// Receipts of older versions blame every system item on the install. This asks for the clues
    /// that such an item needs today, with all that the receipt knows.
    pub fn check_items(&mut self, names: Vec<String>, places: &Places) {
        let own = Own {
            names,
            folders: Vec::new(),
        };
        let added = std::mem::take(&mut self.items_added);
        let trees = self.added.iter().chain(&self.elsewhere.folders);
        let clues = Clues::new(&own, trees, &added, places);
        let known = &self.items_checked;
        let is_ours = |item: &SystemItem| {
            known.contains(&(item.kind, item.id.clone())) || clues.is_ours(item)
        };
        let (ours, others): (Vec<_>, Vec<_>) = added.into_iter().partition(&is_ours);
        let (changed, others_changed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items_changed)
            .into_iter()
            .partition(|change| is_ours(&change.item));
        self.items_removed.retain(is_ours);
        self.items_added = ours;
        self.items_changed = changed;
        self.items_unsure.extend(others);
        let others = others_changed.into_iter().map(|change| change.item);
        self.items_unsure.extend(others);
        self.items_unsure.sort();
        self.items_unsure.dedup();
        self.note_checked();
    }

    fn note_checked(&mut self) {
        let changed = self.items_changed.iter().map(|change| &change.item);
        let items = self.items_added.iter().chain(&self.items_removed);
        // A package needs no clue.
        let items = items.chain(changed).filter(|i| i.kind != ItemKind::Package);
        self.items_checked = items.map(|i| (i.kind, i.id.clone())).collect();
    }

    /// Adds what a later run did. `first` holds settings files as they were before the first run,
    /// `before` and `after` belong to the later one.
    pub fn merge(
        &mut self,
        mut new: Changes,
        first: &BTreeMap<PathBuf, Vec<u8>>,
        before: &Snapshot,
        after: &Snapshot,
    ) {
        // Now it has to be found out again.
        self.maybe_yours = None;
        let elsewhere = &mut new.elsewhere;
        for (deleted, all) in [
            (&mut new.deleted, &mut self.deleted),
            (&mut elsewhere.deleted, &mut self.elsewhere.deleted),
        ] {
            for path in std::mem::take(deleted) {
                let mut trees = self.added.iter_mut().chain(&mut self.elsewhere.folders);
                match trees.find(|tree| is_inside(&path, &tree.root)) {
                    Some(tree) => {
                        tree.entries.retain(|(p, _)| !p.starts_with(&path));
                        tree.count_bytes();
                    }
                    None => all.push(path),
                }
            }
        }
        for trees in [&mut self.added, &mut self.elsewhere.folders] {
            trees.retain(|tree| !tree.entries.is_empty());
        }
        let changed = new.changed.into_iter().map(|path| (path, false));
        let other = std::mem::take(&mut elsewhere.changed).into_iter();
        for (path, is_elsewhere) in changed.chain(other.map(|path| (path, true))) {
            let entry = after.files.entries.get(&path);
            let was = before.files.entries.get(&path);
            let known = self.tree_of(&path).and_then(|tree| tree.find(&path));
            if let (Some(old), Some(new)) = (known, entry) {
                // If someone edited it between the two runs, the old record must stay. That is
                // how a removal sees that the file isn't only the install's work.
                if was == Some(old) {
                    *old = *new;
                }
            } else {
                let all = match is_elsewhere {
                    true => &mut self.elsewhere.changed,
                    false => &mut self.changed,
                };
                if !all.contains(&path) {
                    all.push(path);
                }
            }
        }
        for (new, all) in [
            (new.added, &mut self.added),
            (
                std::mem::take(&mut elsewhere.folders),
                &mut self.elsewhere.folders,
            ),
        ] {
            for tree in new {
                match all.iter_mut().find(|old| is_inside(&tree.root, &old.root)) {
                    Some(known) => {
                        known.entries.retain(|(p, _)| !p.starts_with(&tree.root));
                        known.entries.extend(tree.entries);
                    }
                    None => {
                        all.retain(|old| !old.root.starts_with(&tree.root));
                        all.push(tree);
                    }
                }
            }
            for tree in all {
                tree.entries.sort_by(|a, b| a.0.cmp(&b.0));
                tree.count_bytes();
            }
        }
        self.elsewhere.merge(new.elsewhere);
        for edit in new.settings {
            let Some(at) = self.settings.iter().position(|old| old.path == edit.path) else {
                self.settings.push(edit);
                continue;
            };
            let old = &mut self.settings[at];
            let (was, now) = (
                before.settings.get(&old.path),
                after.settings.get(&old.path),
            );
            let first = first.get(&old.path);
            // A backup that was changed says nothing about how the file was before.
            let is_original = first.map(|text| hash(text)) == old.before_hash;
            if was.map(|text| hash(text)) == old.after_hash && is_original {
                match edit_between(&old.path, first, now) {
                    Some(edit) => *old = edit,
                    None => drop(self.settings.remove(at)),
                }
            } else if now.is_none() {
                old.after_hash = None;
            } else {
                // Someone edited the file between the two runs. Keeping the old hash means the
                // backup is never put back over that edit. Only the install's lines will go.
                old.edits.extend(edit.edits);
            }
        }
        self.items_checked.extend(new.items_checked);
        for (key, known) in &mut self.keys_inside {
            // What came between the two runs isn't the install's.
            if let (Some(old), Some(now)) =
                (before.keys_inside.get(key), after.keys_inside.get(key))
            {
                known.extend(now.difference(old).cloned());
            }
        }
        self.keys_inside.extend(new.keys_inside);
        self.merge_system(new.path_added, new.path_removed, before);
        self.path_before = self.path_before.take().or(new.path_before);

        let id = |i: &SystemItem| (i.kind, i.id.clone());
        for item in new.items_removed {
            let count = self.items_added.len() + self.items_unsure.len();
            self.items_added.retain(|old| id(old) != id(&item));
            self.items_unsure.retain(|old| id(old) != id(&item));
            if self.items_added.len() + self.items_unsure.len() == count {
                self.items_removed.push(item);
            }
        }
        // That list leaves out what nothing ties to the install. Other keys may only be hidden.
        let has = |shot: &Snapshot, item: &SystemItem| {
            let mut items = shot.system.items.iter();
            items.any(|i| i.kind == item.kind && i.id == item.id)
        };
        let is_gone = |item: &SystemItem| {
            (item.kind != ItemKind::RegistryKey || class_name(item).is_some())
                && !new.not_checked.contains(&item.kind)
                && has(before, item)
                && !has(after, item)
        };
        self.items_added.retain(|old| !is_gone(old));
        self.items_unsure.retain(|old| !is_gone(old));
        for item in new.items_added {
            self.items_added.retain(|old| id(old) != id(&item));
            self.items_unsure.retain(|old| id(old) != id(&item));
            self.items_added.push(item);
        }
        for item in new.items_unsure {
            // What the install added is still its own if something changes it.
            let mut ours = self.items_added.iter_mut();
            if let Some(old) = ours.find(|old| id(old) == id(&item)) {
                if before.system.items.contains(old) {
                    *old = item;
                }
                continue;
            }
            self.items_unsure.retain(|old| id(old) != id(&item));
            self.items_unsure.push(item);
        }
        self.items_unsure.sort();
        for change in new.items_changed {
            let key = id(&change.item);
            if let Some(old) = self.items_added.iter_mut().find(|old| id(old) == key) {
                if old.value == change.before {
                    *old = change.item;
                }
            } else if let Some(old) = self.items_unsure.iter_mut().find(|old| id(old) == key) {
                *old = change.item;
            } else if let Some(old) = self.items_changed.iter_mut().find(|c| id(&c.item) == key) {
                old.item = change.item;
            } else {
                self.items_changed.push(change);
            }
        }
        self.unsure.extend(new.unsure);
        self.unsure.sort();
        self.unsure.dedup();
        self.not_checked.extend(new.not_checked);
        self.not_checked.sort();
        self.not_checked.dedup();
        self.closed.extend(new.closed);
        self.closed.sort();
        self.closed.dedup();
        self.ssh.merge(new.ssh, &after.ssh);
        self.agent.merge(new.agent, &after.agent);
    }

    fn merge_system(
        &mut self,
        added: Vec<(Scope, String)>,
        removed: Vec<(Scope, String)>,
        before: &Snapshot,
    ) {
        // Entries that were taken off the PATH again before this run no longer count.
        let mut kept: Vec<(Scope, String)> = Vec::new();
        for entry in std::mem::take(&mut self.path_added) {
            if copies(&before.system.path, &entry) > copies(&kept, &entry) {
                kept.push(entry);
            }
        }
        for entry in removed {
            match kept
                .iter()
                .position(|old| copies(std::slice::from_ref(old), &entry) > 0)
            {
                Some(at) => drop(kept.remove(at)),
                None => self.path_removed.push(entry),
            }
        }
        kept.extend(added);
        self.path_added = kept;
    }

    fn tree_of(&mut self, path: &Path) -> Option<&mut AddedTree> {
        let mut trees = self.added.iter_mut().chain(&mut self.elsewhere.folders);
        trees.find(|t| is_inside(path, &t.root))
    }
}

impl SettingsEdit {
    pub fn existed(&self) -> bool {
        self.before_hash.is_some()
    }

    pub fn added_lines(&self) -> Vec<&[u8]> {
        self.edits
            .iter()
            .flat_map(|e| split_lines(&e.added))
            .collect()
    }

    pub fn lines_lost(&self) -> usize {
        lost_lines(&self.edits)
    }
}

fn lost_lines(edits: &[Edit]) -> usize {
    edits.iter().map(|e| split_lines(&e.lost).len()).sum()
}

pub fn split_lines(text: &[u8]) -> Vec<&[u8]> {
    text.split_inclusive(|b| *b == b'\n').collect()
}

fn edits(before: &[u8], after: &[u8]) -> Vec<Edit> {
    let (old, new) = (split_lines(before), split_lines(after));
    let differs = |op: &DiffOp| !matches!(op, DiffOp::Equal { .. });
    let ops = capture_diff_slices(Algorithm::Myers, &old, &new).into_iter();
    ops.filter(differs)
        .map(|op| Edit {
            added: new[op.new_range()].concat(),
            lost: old[op.old_range()].concat(),
        })
        .collect()
}

/// FNV-1a: small, and the same in every version, so old receipts keep working.
pub fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn compare_system(
    before: &Snapshot,
    after: &Snapshot,
    own: &Own,
    places: &Places,
    out: &mut Changes,
) {
    let mut skip = &before.system.unread | &after.system.unread;
    if before.admin != after.admin {
        // Windows shows some tasks to administrators only.
        skip.insert(ItemKind::ScheduledTask);
    }
    let looked_into = &after.keys_inside;
    let (before, after) = (&before.system, &after.system);

    let mut old: Vec<_> = before.path.iter().collect();
    let mut new: Vec<_> = after.path.iter().collect();
    // Entries that look exactly the same first, then those that only mean the same.
    let exactly = |a: &str, b: &str| a == b;
    for same in [&exactly as &dyn Fn(&str, &str) -> bool, &same_entry] {
        new.retain(|(scope, entry)| {
            let at = old.iter().position(|(s, e)| s == scope && same(e, entry));
            at.map(|at| old.remove(at)).is_none()
        });
    }
    let known = |entry: &&(Scope, String)| !skip.contains(&ItemKind::EnvVar(entry.0));
    out.path_added = new.into_iter().filter(known).cloned().collect();
    out.path_removed = old.into_iter().filter(known).cloned().collect();
    if before.path != after.path {
        out.path_before = Some(before.path.clone());
    }

    let values = |state: &SystemState| -> HashMap<(ItemKind, String), String> {
        let items = state.items.iter();
        items
            .map(|i| ((i.kind, i.id.clone()), i.value.clone()))
            .collect()
    };
    let (old, new) = (values(before), values(after));
    let mut added = only_in(after, &old, &skip);
    added.retain(|item| before.looked_for(item));
    let mut removed = only_in(before, &new, &skip);
    let trees = out.added.iter().chain(&out.elsewhere.folders);
    let clues = Clues::new(own, trees, &added, places);
    let (mut ours, mut others): (Vec<_>, Vec<_>) =
        added.into_iter().partition(|item| clues.is_ours(item));
    // A new key can be another program's, or everyone's, with one of the install's own in it.
    let is_in_others = |item: &&SystemItem| {
        let parent = item.id.rsplit_once('\\').map_or("", |(parent, _)| parent);
        let is_parent = |key: &SystemItem| key.kind == item.kind && key.id == parent;
        item.kind == ItemKind::RegistryKey && others.iter().any(is_parent)
    };
    let inside = after.items.iter().filter(is_in_others);
    ours.extend(inside.filter(|item| clues.is_ours(item)).cloned());
    ours.sort();
    removed.retain(|item| clues.is_ours(item));
    for item in after.items.iter().filter(|i| !skip.contains(&i.kind)) {
        if let Some(value) = old.get(&(item.kind, item.id.clone()))
            && ![value.as_str(), &item.value].contains(&UNKNOWN)
            && *value != item.value
        {
            if clues.is_ours(item) {
                out.items_changed.push(ItemChange {
                    item: item.clone(),
                    before: value.clone(),
                });
            } else {
                others.push(item.clone());
            }
        }
    }
    others.sort();
    let keys = ours.iter().map(|item| &item.id);
    let keys = keys.filter_map(|id| looked_into.get_key_value(id));
    out.keys_inside = keys.map(|(id, all)| (id.clone(), all.clone())).collect();
    out.items_added = ours;
    out.items_unsure = others;
    out.items_removed = removed;
    out.note_checked();
    out.not_checked = skip.into_iter().collect();
}

/// Items of `state` that the other look didn't have.
fn only_in(
    state: &SystemState,
    other: &HashMap<(ItemKind, String), String>,
    skip: &BTreeSet<ItemKind>,
) -> Vec<SystemItem> {
    let mut found = Vec::new();
    let mut keys: HashSet<&str> = HashSet::new();
    // Items are sorted, so a registry key comes before the keys inside it.
    for item in &state.items {
        if skip.contains(&item.kind) || other.contains_key(&(item.kind, item.id.clone())) {
            continue;
        }
        if item.kind == ItemKind::RegistryKey {
            let parent = item.id.rsplit_once('\\').map_or("", |(parent, _)| parent);
            let hidden = other.get(&(item.kind, parent.to_string()));
            let known = keys.contains(parent) || hidden.is_some_and(|v| v == UNKNOWN);
            keys.insert(&item.id);
            if known {
                continue;
            }
        }
        found.push(item.clone());
    }
    found
}

/// Saves lines as readable text where possible, and as numbers where not.
mod text {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Lines {
        Text(String),
        Bytes(Vec<u8>),
    }

    pub fn serialize<S: Serializer>(lines: &[u8], to: S) -> Result<S::Ok, S::Error> {
        match std::str::from_utf8(lines) {
            Ok(text) => Lines::Text(text.to_string()),
            Err(_) => Lines::Bytes(lines.to_vec()),
        }
        .serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
        Ok(match Lines::deserialize(from)? {
            Lines::Text(text) => text.into_bytes(),
            Lines::Bytes(bytes) => bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pc::Pc;
    use std::fs;

    fn roots(changes: &Changes) -> Vec<PathBuf> {
        changes.added.iter().map(|t| t.root.clone()).collect()
    }

    fn blocks(edit: &SettingsEdit) -> Vec<&[u8]> {
        edit.edits.iter().map(|e| &e.added[..]).collect()
    }

    #[test]
    fn nothing_changed_means_no_changes() {
        let pc = Pc::new();
        pc.write("home/.demo/a", "1");
        pc.write("home/.bashrc", "x\n");
        assert_eq!(pc.changes(&pc.take(), &[]), Changes::default());
    }

    #[test]
    fn new_folder_is_one_tree() {
        let pc = Pc::new();
        let before = pc.take();
        for (file, text) in [("a", "12"), ("bin/b", "345"), ("bin/c", "")] {
            pc.write(&format!("home/.nvm/{file}"), text);
        }
        let changes = pc.changes(&before, &[]);
        assert_eq!(roots(&changes), [pc.path("home/.nvm")]);
        assert_eq!(
            (changes.added[0].file_count(), changes.added[0].bytes),
            (3, 5)
        );
        assert!(changes.unsure.is_empty());
    }

    #[test]
    fn profile_edit_lists_only_added_lines() {
        let pc = Pc::new();
        pc.write("home/.bashrc", "one\ntwo\n");
        let before = pc.take();
        pc.write("home/.bashrc", "one\nA\ntwo\nB\nC\n");
        let changes = pc.changes(&before, &[]);
        let edit = &changes.settings[0];
        assert_eq!(edit.path, pc.path("home/.bashrc"));
        assert!(edit.existed());
        assert_eq!(blocks(edit), [&b"A\n"[..], b"B\nC\n"]);
        assert_eq!(edit.added_lines(), [b"A\n", b"B\n", b"C\n"]);
        assert_eq!(edit.lines_lost(), 0);
        assert!(changes.changed.is_empty() && changes.added.is_empty());
    }

    #[test]
    fn profile_without_a_final_line_break_loses_nothing() {
        let pc = Pc::new();
        pc.write("home/.bashrc", "one");
        let before = pc.take();
        pc.write("home/.bashrc", "one\nA\n");
        let edit = &pc.changes(&before, &[]).settings[0];
        assert_eq!((blocks(edit), edit.lines_lost()), (vec![&b"A\n"[..]], 0));
    }

    #[test]
    fn utf16_profile_without_a_final_line_break_loses_nothing() {
        for big_endian in [false, true] {
            let utf16 = |text: &str| -> Vec<u8> {
                let bytes = |c: u16| {
                    if big_endian {
                        c.to_be_bytes()
                    } else {
                        c.to_le_bytes()
                    }
                };
                text.encode_utf16().flat_map(bytes).collect()
            };
            for end in ["\n", "\r\n"] {
                let after = utf16(&format!("\u{feff}one{end}A{end}"));
                let edit = settings_edit("x".as_ref(), Some(&utf16("\u{feff}one")), &after);
                assert_eq!(
                    (edit.edits.len(), edit.lines_lost()),
                    (1, 0),
                    "{end:?} {big_endian}"
                );
            }
        }
    }

    #[test]
    fn new_profile_did_not_exist_before() {
        let pc = Pc::new();
        let before = pc.take();
        pc.write("home/.zshrc", "A\n");
        let changes = pc.changes(&before, &[]);
        assert!(!changes.settings[0].existed());
        assert!(changes.added.is_empty() && changes.unsure.is_empty());
    }

    /// Without a clue, a new folder of yours would go to the trash with the install.
    #[test]
    fn a_new_folder_in_your_home_folder_needs_a_clue() {
        let pc = Pc::new();
        let before = pc.take();
        pc.write("home/holiday/photo.jpg", "mine");
        pc.write("home/sdk-tools/bin/x", "1");
        pc.write("home/runner/x", "1");
        pc.write(
            "home/.bashrc",
            &format!("export RUNNER={}\n", pc.path("home/runner").display()),
        );
        let entry = pc.path("home/sdk-tools/bin").display().to_string();
        let state = SystemState {
            path: vec![(Scope::User, entry)],
            ..SystemState::default()
        };
        pc.system.write(&state).unwrap();
        let changes = pc.changes(&before, &["demo"]);
        let roots: Vec<_> = changes.added.iter().map(|tree| tree.root.clone()).collect();
        assert_eq!(roots, [pc.path("home/runner"), pc.path("home/sdk-tools")]);
        assert_eq!(changes.unsure, [pc.path("home/holiday")]);
    }

    /// Windows brings new ones by itself too, and what a Store app comes with has other names.
    #[test]
    fn a_store_app_needs_the_name_of_the_install() {
        let pc = Pc::new();
        let [app, helper, other] = [
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm",
            "Microsoft.VCLibs.140.00_8wekyb3d8bbwe",
            "Other_8wekyb3d8bbwe",
        ];
        let folder = |name: &str| pc.path(&format!("home/AppData/Local/Packages/{name}"));
        let item = |family: &str| SystemItem {
            kind: ItemKind::InstalledProgram,
            id: format!("store:{family}"),
            value: format!("{family}\nuninstall {family}"),
        };
        let with = |families: &[&str]| SystemState {
            items: families.iter().map(|family| item(family)).collect(),
            ..SystemState::default()
        };
        pc.write("home/AppData/Local/Packages/Other_8wekyb3d8bbwe/x", "old");
        let from_older_version = pc.take();
        pc.system.write(&with(&[other])).unwrap();
        let before = pc.take();
        for name in [app, helper] {
            pc.write(&format!("home/AppData/Local/Packages/{name}/x"), "1");
        }
        pc.system.write(&with(&[other, app, helper])).unwrap();
        let changes = pc.changes(&before, &["whatsapp"]);
        let roots: Vec<_> = changes.added.iter().map(|tree| tree.root.clone()).collect();
        assert_eq!(roots, [folder(app)]);
        assert_eq!(changes.unsure, [folder(helper)]);
        assert_eq!(changes.items_added, [item(app)]);
        assert_eq!(changes.items_unsure, [item(helper)]);

        // An older version didn't look at those, so nobody knows which of them are new.
        let changes = pc.changes(&from_older_version, &["whatsapp"]);
        assert!(changes.items_added.is_empty(), "{:?}", changes.items_added);
        assert!(
            changes.items_unsure.is_empty(),
            "{:?}",
            changes.items_unsure
        );
        assert!(changes.added.is_empty());
    }

    /// Browsers write all the time, but not if one of them is what gets installed.
    #[test]
    fn a_browser_can_be_the_install() {
        let pc = Pc::new();
        pc.write("home/AppData/Local/Mozilla/Firefox/x", "old");
        let before = pc.take();
        pc.write(
            "home/AppData/Local/Google/Chrome/Application/chrome.exe",
            "1",
        );
        pc.write("home/AppData/Local/Mozilla/Firefox/cache2", "1");
        let noise = pc.changes(&before, &["demo"]);
        assert!(noise.added.is_empty(), "{:?}", noise.added);
        let folder = pc.path("home/AppData/Local/Google/Chrome/Application");
        let program = SystemItem {
            kind: ItemKind::InstalledProgram,
            id: r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Google Chrome".into(),
            value: format!("Google Chrome\n\n{}", folder.display()),
        };
        let state = SystemState {
            items: [program].into(),
            ..SystemState::default()
        };
        pc.system.write(&state).unwrap();
        let changes = pc.changes(&before, &["chromesetup"]);
        let roots: Vec<_> = changes.added.iter().map(|tree| tree.root.clone()).collect();
        assert_eq!(roots, [pc.path("home/AppData/Local/Google")]);
        assert_eq!(changes.items_added.len(), 1);
        assert_eq!(
            changes.unsure,
            [pc.path("home/AppData/Local/Mozilla/Firefox/cache2")]
        );
    }

    #[test]
    fn browser_cache_write_is_unsure() {
        let pc = Pc::new();
        pc.write("home/AppData/Local/Google/Chrome/User Data/old", "");
        let before = pc.take();
        pc.write("home/AppData/Local/Google/Chrome/User Data/new", "");
        let changes = pc.changes(&before, &[]);
        assert!(changes.added.is_empty());
        assert_eq!(
            changes.unsure,
            [pc.path("home/AppData/Local/Google/Chrome/User Data/new")]
        );
    }

    #[test]
    fn files_in_another_apps_folder_are_unsure() {
        let pc = Pc::new();
        for app in [
            "home/AppData/Roaming/Spotify",
            "home/.config/other",
            "home/.other",
        ] {
            pc.write(&format!("{app}/old"), "1");
        }
        let before = pc.take();
        for app in [
            "home/AppData/Roaming/Spotify",
            "home/.config/other",
            "home/.other",
        ] {
            pc.write(&format!("{app}/new"), "1");
            pc.write(&format!("{app}/folder/new"), "1");
            pc.write(&format!("{app}/old"), "longer");
        }
        let changes = pc.changes(&before, &["demo"]);
        assert!(
            changes.added.is_empty() && changes.changed.is_empty(),
            "{changes:?}"
        );
        assert_eq!(changes.unsure.len(), 9);
    }

    #[test]
    fn cache_folder_named_after_the_tool_is_installed() {
        let pc = Pc::new();
        pc.write("home/.cache/other/x", "");
        let before = pc.take();
        pc.write("home/.cache/uv/x", "");
        pc.write("home/.cache/louvre/x", "");
        let changes = pc.changes(&before, &["uv"]);
        assert_eq!(roots(&changes), [pc.path("home/.cache/uv")]);
        assert_eq!(changes.unsure, [pc.path("home/.cache/louvre")]);
    }

    #[test]
    fn new_version_inside_the_tools_own_folder_is_installed() {
        let pc = Pc::new();
        pc.write("home/.nvm/versions/v20/node", "");
        let before = pc.take();
        pc.write("home/.nvm/versions/v22/node", "");
        assert_eq!(
            roots(&pc.changes(&before, &["nvm"])),
            [pc.path("home/.nvm/versions/v22")]
        );
        assert!(pc.changes(&before, &["demo"]).added.is_empty());
    }

    #[test]
    fn new_command_in_a_bin_folder_is_installed() {
        let pc = Pc::new();
        pc.write("home/.local/bin/old", "");
        let before = pc.take();
        pc.write("home/.local/bin/demo", "");
        assert_eq!(
            roots(&pc.changes(&before, &[])),
            [pc.path("home/.local/bin/demo")]
        );
    }

    #[test]
    fn a_settings_file_in_a_subfolder_is_listed_once() {
        let pc = Pc::new();
        let profile = "home/.config/powershell/profile.ps1";
        pc.write(profile, "mine\n");
        let before = pc.take();
        pc.write(profile, "mine\nadded\n");
        let changes = pc.changes(&before, &["powershell"]);
        assert_eq!(changes.settings.len(), 1);
        assert!(
            changes.changed.is_empty() && changes.unsure.is_empty(),
            "{changes:?}"
        );
    }

    #[test]
    fn the_trash_is_not_part_of_an_install() {
        let pc = Pc::new();
        let before = pc.take();
        for trash in ["home/.Trash", "home/.local/share/Trash"] {
            pc.write(&format!("{trash}/demo/app"), "1");
            assert!(
                pc.places
                    .may_remove(&pc.path(&format!("{trash}/demo")))
                    .is_err()
            );
        }
        let changes = pc.changes(&before, &["demo"]);
        assert!(!format!("{changes:?}").contains("app"), "{changes:?}");
    }

    #[test]
    fn overwritten_program_is_changed() {
        let pc = Pc::new();
        pc.write("programs/tool/tool.exe", "1");
        let before = pc.take();
        pc.write("programs/tool/tool.exe", "22");
        assert_eq!(
            pc.changes(&before, &["tool"]).changed,
            [pc.path("programs/tool/tool.exe")]
        );
    }

    #[test]
    fn deleted_folder_is_listed_once() {
        let pc = Pc::new();
        pc.write("programs/old/bin/a", "1");
        let before = pc.take();
        fs::remove_dir_all(pc.path("programs/old")).unwrap();
        assert_eq!(pc.changes(&before, &[]).deleted, [pc.path("programs/old")]);
    }

    #[test]
    #[cfg(windows)]
    fn a_change_of_capitals_is_not_a_change() {
        let pc = Pc::new();
        pc.write("programs/tool/a", "1");
        let before = pc.take();
        fs::rename(pc.path("programs/tool"), pc.path("programs/Tool")).unwrap();
        assert_eq!(pc.changes(&before, &[]), Changes::default());
    }

    #[test]
    fn system_changes_are_found() {
        let item = |kind, id: &str, value: &str| SystemItem {
            kind,
            id: id.into(),
            value: value.into(),
        };
        let java = |v| item(ItemKind::EnvVar(Scope::User), "JAVA_HOME", v);
        let key = |id| item(ItemKind::RegistryKey, id, "");
        let pc = Pc::new();
        let old = SystemState {
            path: vec![(Scope::User, "a".into()), (Scope::User, "b".into())],
            items: [java("17")].into(),
            ..SystemState::default()
        };
        pc.system.write(&old).unwrap();
        let before = pc.take();
        let new = SystemState {
            path: ["a", "b", "c", "a"]
                .map(|p| (Scope::User, p.to_string()))
                .into(),
            items: [
                java("21"),
                key(r"HKCU\Software\Demo"),
                key(r"HKCU\Software\Demo\App"),
            ]
            .into(),
            ..SystemState::default()
        };
        pc.system.write(&new).unwrap();
        let changes = pc.changes(&before, &["java", "demo"]);
        assert_eq!(
            changes.path_added,
            [(Scope::User, "c".into()), (Scope::User, "a".into())]
        );
        assert_eq!(changes.items_added, [key(r"HKCU\Software\Demo")]);
        let changed = ItemChange {
            item: java("21"),
            before: "17".into(),
        };
        assert_eq!(changes.items_changed, [changed]);
        assert_eq!(changes.path_before, Some(old.path));
    }

    fn class_key(name: &str) -> SystemItem {
        SystemItem {
            kind: ItemKind::RegistryKey,
            id: format!(r"HKCU\Software\Classes\{name}"),
            value: String::new(),
        }
    }

    fn program(key: &str, name: &str) -> SystemItem {
        SystemItem {
            kind: ItemKind::InstalledProgram,
            id: format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}"),
            value: format!("{name}\nun.exe"),
        }
    }

    /// A driver that Microsoft Defender adds and removes by itself.
    const KSLD: &str = r"\??\C:\Windows\system32\drivers\wd\KslD.sys";

    fn service(id: &str, value: &str) -> SystemItem {
        SystemItem {
            kind: ItemKind::Service,
            id: id.into(),
            value: value.into(),
        }
    }

    fn task(id: &str) -> SystemItem {
        SystemItem {
            kind: ItemKind::ScheduledTask,
            id: id.into(),
            value: String::new(),
        }
    }

    fn variable(name: &str, value: &str) -> SystemItem {
        SystemItem {
            kind: ItemKind::EnvVar(Scope::User),
            id: name.into(),
            value: value.into(),
        }
    }

    fn startup(name: &str) -> SystemItem {
        SystemItem {
            kind: ItemKind::Startup,
            id: format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run\{name}"),
            value: "x".into(),
        }
    }

    fn set_items(pc: &Pc, items: &[SystemItem]) {
        let state = SystemState {
            items: items.iter().cloned().collect(),
            ..SystemState::default()
        };
        pc.system.write(&state).unwrap();
    }

    #[test]
    fn a_class_key_named_after_the_install_is_installed() {
        for (names, file, program, key) in [
            (&["demo"][..], None, None, "Demo.Document.1"),
            (&[], Some("programs/Painter/app"), None, ".painter"),
            (&[], Some("home/.config/painter/x"), None, "painter"),
            (&[], Some("home/.local/bin/sketch.exe"), None, "Sketch"),
            (
                &["kit"],
                None,
                Some(program("kit", "Demo App")),
                "DemoApp.File",
            ),
            (&["kit"], None, Some(program("Easel", "Kit")), "easel-link"),
        ] {
            let pc = Pc::new();
            let before = pc.take();
            if let Some(file) = file {
                pc.write(file, "");
            }
            let key = class_key(key);
            let items: Vec<_> = program.into_iter().chain([key.clone()]).collect();
            set_items(&pc, &items);
            let changes = pc.changes(&before, names);
            assert!(changes.items_added.contains(&key), "{changes:?}");
            assert!(changes.items_unsure.is_empty(), "{changes:?}");
        }
    }

    #[test]
    fn what_other_programs_add_is_unsure() {
        let key = |id: &str| SystemItem {
            id: id.into(),
            ..class_key("")
        };
        let others = [
            key(r"HKCU\Software\Classes\feedback-hub"),
            key(r"HKCU\software\CLASSES\.fh"),
            key(r"HKLM\Software\Classes\insiderhub"),
            key(r"HKLM\Software\WOW6432Node\Classes\insiderhub"),
            key(r"HKCU\Software\Maker"),
            startup("Helper"),
            task(r"\Helper"),
            variable("HELPER_HOME", r"C:\Helper"),
            // It can't vouch for itself.
            program("Other", "Other"),
        ];
        let pc = Pc::new();
        let before = pc.take();
        set_items(&pc, &others);
        let changes = pc.changes(&before, &["demo"]);
        let mut others = others.to_vec();
        others.sort();
        assert_eq!(changes.items_unsure, others);
        assert!(changes.items_added.is_empty(), "{changes:?}");
    }

    #[test]
    fn class_keys_of_store_apps_are_always_unsure() {
        let keys = [
            class_key("AppXm4fjth7rfv9b2vppk3w1gcpsf4gy9r3n"),
            class_key("Appxq0fevzme2pys62n3e0fbqa7peapykr8v"),
        ];
        let pc = Pc::new();
        let before = pc.take();
        pc.write("programs/App/x", "");
        set_items(&pc, &[&keys[..], &[program("App", "AppX")]].concat());
        let changes = pc.changes(
            &before,
            &["app", "appx", "AppXm4fjth7rfv9b2vppk3w1gcpsf4gy9r3n"],
        );
        assert_eq!(changes.items_unsure, keys);
    }

    #[test]
    fn names_that_say_nothing_claim_no_class_keys() {
        for (names, file, program, key) in [
            (&["windows"][..], None, None, "windows-feedback"),
            (&[], Some("programs/bin/x"), None, "bin"),
            (&[], Some("programs/Extensions/x"), None, "Extensions"),
            (&[], Some("programs/12/x"), None, "Word.Document.12"),
            (
                &[],
                Some("programs/MicrosoftEdge/x"),
                None,
                "microsoft-edge",
            ),
            (
                &[],
                None,
                Some(program("x", "Microsoft Edge")),
                "microsoft-edge",
            ),
            (
                &["kit"],
                None,
                Some(program("kit", "Microsoft Edge")),
                "microsoft-edge",
            ),
            // Many programs share this folder, and the key as well.
            (
                &[],
                Some("home/.local/share/applications/x"),
                None,
                "Applications",
            ),
            // The tool's own folder was there already. What is in it can have any name.
            (
                &["demo"],
                Some("home/.demo/settings.json"),
                None,
                "ms-settings",
            ),
        ] {
            let pc = Pc::new();
            pc.write("home/.demo/old", "");
            let before = pc.take();
            if let Some(file) = file {
                pc.write(file, "");
            }
            let key = class_key(key);
            let items: Vec<_> = program.into_iter().chain([key.clone()]).collect();
            set_items(&pc, &items);
            let changes = pc.changes(&before, names);
            assert!(changes.items_unsure.contains(&key), "{changes:?}");
        }
    }

    #[test]
    fn a_service_that_runs_a_program_of_the_install_is_installed() {
        let pc = Pc::new();
        pc.write("home/.local/bin/old", "");
        let before = pc.take();
        pc.write("programs/Demo Tools/bin/x.exe", "");
        pc.write("home/.local/bin/y.exe", "");
        let text = |name: &str| pc.path(name).display().to_string();
        let (x, y) = (
            text("programs/Demo Tools/bin/x.exe"),
            text("home/.local/bin/y.exe"),
        );
        let mut values = vec![
            x.clone(),
            format!("\"{x}\" -k run"),
            format!("{x} -k run --in {y}"),
            format!(r"\??\{x}"),
            format!("{y} --as service"),
        ];
        if cfg!(windows) {
            values.push(x.to_uppercase());
            values.push(x.replace('\\', "/"));
        }
        for value in values {
            let helper = service("Helper", &value);
            set_items(&pc, std::slice::from_ref(&helper));
            let changes = pc.changes(&before, &["other"]);
            assert_eq!(changes.items_added, [helper], "{changes:?}");
        }
    }

    /// The names of these say nothing. Only their paths do.
    #[test]
    fn what_runs_or_names_something_of_the_install_is_installed() {
        let pc = Pc::new();
        let before = pc.take();
        pc.write("programs/Suite/x.exe", "");
        let folder = pc.path("programs/Suite").display().to_string();
        let run = format!("\"{folder}/x.exe\" --hidden");
        let with = |item: SystemItem, value: String| SystemItem { value, ..item };
        for item in [
            with(startup("Helper"), run.clone()),
            with(task(r"\Helper"), run.clone()),
            with(program("{1}", ""), format!("Helper\n{run}")),
            with(program("{1}", ""), format!("Helper\nMsiExec.exe\n{folder}")),
            variable("HELPERS", &format!("C:\\Other;{folder}")),
        ] {
            set_items(&pc, std::slice::from_ref(&item));
            let changes = pc.changes(&before, &["other"]);
            assert_eq!(changes.items_added, [item], "{changes:?}");
        }
        let beside = format!("{folder}-2");
        for item in [
            with(startup("Helper"), format!("\"{beside}/x.exe\"")),
            with(task(r"\Helper"), format!("\"{beside}/x.exe\" {folder}")),
            with(program("{1}", ""), format!("Helper\n\n{beside}")),
            variable("HELPERS", &beside),
        ] {
            set_items(&pc, std::slice::from_ref(&item));
            let changes = pc.changes(&before, &["other"]);
            assert_eq!(changes.items_unsure, [item], "{changes:?}");
        }
    }

    #[test]
    fn a_startup_item_on_a_mac_comes_with_its_own_file() {
        let pc = Pc::new();
        let before = pc.take();
        pc.write("programs/LaunchDaemons/helper.plist", "");
        let item = SystemItem {
            kind: ItemKind::Startup,
            id: pc
                .path("programs/LaunchDaemons/helper.plist")
                .display()
                .to_string(),
            value: String::new(),
        };
        set_items(&pc, std::slice::from_ref(&item));
        assert_eq!(pc.changes(&before, &["other"]).items_added, [item]);
    }

    #[test]
    fn a_key_of_the_install_in_a_new_key_of_others_is_installed() {
        let key = |id: &str| SystemItem {
            id: format!(r"HKCU\Software\{id}"),
            ..class_key("")
        };
        let pc = Pc::new();
        let before = pc.take();
        let (python, uv) = (key("Python"), key(r"Python\uv"));
        set_items(&pc, &[python.clone(), key(r"Python\Core"), uv.clone()]);
        let changes = pc.changes(&before, &["uv"]);
        assert_eq!(changes.items_added, [uv]);
        assert_eq!(changes.items_unsure, [python]);
    }

    #[test]
    fn what_other_programs_change_is_unsure() {
        let pc = Pc::new();
        let both = |value: &str| [service("Defender", value), service("demo", value)];
        set_items(&pc, &both("1"));
        let before = pc.take();
        set_items(&pc, &both("2"));
        let changes = pc.changes(&before, &["demo"]);
        let [other, item] = both("2");
        let before = "1".into();
        assert_eq!(changes.items_changed, [ItemChange { item, before }]);
        assert_eq!(changes.items_unsure, [other]);
    }

    #[test]
    fn an_item_of_the_first_run_that_changes_in_a_later_one_is_still_installed() {
        let pc = Pc::new();
        let changes = two_runs(
            &pc,
            || {
                pc.write("home/.kit/app", "");
                let app = pc.path("home/.kit/app").display().to_string();
                set_items(&pc, &[service("Helper", &app)]);
            },
            || (),
            || set_items(&pc, &[service("Helper", "C:/new")]),
        );
        assert_eq!(changes.items_added, [service("Helper", "C:/new")]);
        assert!(changes.items_unsure.is_empty(), "{changes:?}");
    }

    /// Windows doesn't say what a task runs unless it is asked for each.
    #[test]
    fn only_new_tasks_are_asked_about() {
        struct Asked(std::sync::Mutex<Vec<String>>);
        impl System for Asked {
            fn read(&self) -> anyhow::Result<SystemState> {
                Ok(SystemState::default())
            }
            fn is_admin(&self) -> bool {
                true
            }
            fn remove_path_entry(&mut self, _: Scope, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn add_path_entry(&mut self, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn remove_item(&mut self, _: &SystemItem, _: &Path) -> anyhow::Result<()> {
                Ok(())
            }
            fn run_uninstaller(&mut self, _: &str) -> anyhow::Result<i32> {
                Ok(0)
            }
            fn task_program(&self, task: &SystemItem) -> Option<String> {
                self.0.lock().unwrap().push(task.id.clone());
                Some("\"x\"".into())
            }
        }
        let shot = |items: &[SystemItem]| Snapshot {
            system: SystemState {
                items: items.iter().cloned().collect(),
                ..SystemState::default()
            },
            ..Snapshot::default()
        };
        let mut before = shot(&[task(r"\Old")]);
        let mut after = shot(&[task(r"\Old"), task(r"\New"), startup("New")]);
        let system = Asked(Default::default());
        look_at_new_tasks(&before, &mut after, &system);
        assert_eq!(*system.0.lock().unwrap(), [r"\New"]);
        let new = SystemItem {
            value: "\"x\"".into(),
            ..task(r"\New")
        };
        let wanted = shot(&[task(r"\Old"), new, startup("New")]);
        assert_eq!(after.system, wanted.system);
        // Without the first list, every task looks new.
        before.system.unread.insert(ItemKind::ScheduledTask);
        look_at_new_tasks(&before, &mut shot(&[task(r"\New")]), &system);
        assert_eq!(system.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_later_run_knows_services_in_the_folders_of_the_first() {
        let pc = Pc::new();
        let x = pc.path("programs/Demo/x.exe").display().to_string();
        let helper = service("Helper", &x);
        let changes = two_runs(
            &pc,
            || pc.write("programs/Demo/x.exe", ""),
            || (),
            || set_items(&pc, std::slice::from_ref(&helper)),
        );
        assert_eq!(changes.items_added, [helper]);
    }

    #[test]
    fn services_of_other_programs_are_unsure() {
        let pc = Pc::new();
        let before = pc.take();
        pc.write("programs/demo/x.exe", "");
        // The install made this folder, but other programs use it too.
        pc.write("home/.config/demo/x", "");
        let text = |name: &str| pc.path(name).display().to_string();
        let demo = text("programs/demo");
        for value in [
            KSLD.to_string(),
            String::new(),
            UNKNOWN.into(),
            r"%SystemRoot%\system32\svchost.exe -k netsvcs".into(),
            demo.clone(),
            text("programs/demo-other/x.exe"),
            text("programs/demo other/x.exe"),
            text("programs/demo/../other/x.exe"),
            text("home/.config/other/x.exe"),
            format!("{} --watch {demo}/x.exe", text("programs/other/y.exe")),
            format!("\"{}\" \"{demo}/x.exe\"", text("programs/other/y.exe")),
        ] {
            let helper = service("KslD", &value);
            set_items(&pc, std::slice::from_ref(&helper));
            let changes = pc.changes(&before, &["demo"]);
            assert_eq!(changes.items_unsure, [helper], "{changes:?}");
            assert!(changes.items_added.is_empty(), "{changes:?}");
        }
    }

    #[test]
    fn a_service_named_after_the_tool_is_installed() {
        for (name, id) in [
            ("demo", "DemoAgent"),
            ("my-tool", "my-tool.service"),
            ("my-tool", "user:my-tool.service"),
        ] {
            let pc = Pc::new();
            let before = pc.take();
            set_items(&pc, &[service(id, "")]);
            let changes = pc.changes(&before, &[name]);
            assert_eq!(changes.items_added, [service(id, "")], "{changes:?}");
        }
        // Every one of them has these words in it.
        let pc = Pc::new();
        let before = pc.take();
        let other = service("user:other.service", "");
        set_items(&pc, std::slice::from_ref(&other));
        let changes = pc.changes(&before, &["service", "user"]);
        assert_eq!(changes.items_unsure, [other]);
    }

    #[test]
    fn a_service_comes_with_its_own_file() {
        let pc = Pc::new();
        let (all, mine) = ("programs/systemd/system", "home/.config/systemd/user");
        pc.write(&format!("{all}/old.service"), "");
        pc.write(&format!("{mine}/old.service"), "");
        let before = pc.take();
        // These names say nothing, so only the files can tell.
        pc.write(&format!("{all}/cache.service"), "");
        pc.write(&format!("{mine}/data.service"), "");
        let ours = [
            service("cache.service", ""),
            service("user:data.service", ""),
        ];
        let others = [
            service("data.service", ""),
            service("user:cache.service", ""),
        ];
        set_items(&pc, &[&ours[..], &others].concat());
        let changes = pc.changes(&before, &["demo"]);
        assert_eq!(changes.items_added, ours);
        assert_eq!(changes.items_unsure, others);
    }

    #[test]
    fn tasks_and_startup_items_need_a_clue() {
        let apple = SystemItem {
            id: "/Library/LaunchDaemons/com.apple.x.plist".into(),
            ..startup("")
        };
        let others = [
            task(r"\Microsoft\Windows\UpdateOrchestrator\Scan"),
            task(r"\Other"),
            apple,
            startup("Other"),
        ];
        let ours = [task(r"\Microsoft\Windows\Demo\Update"), startup("Demo")];
        let pc = Pc::new();
        let before = pc.take();
        set_items(&pc, &[&others[..], &ours].concat());
        let changes = pc.changes(&before, &["demo"]);
        assert_eq!(changes.items_unsure, others);
        assert_eq!(changes.items_added, ours);
    }

    #[test]
    fn what_windows_takes_from_its_own_apps_is_not_blamed_on_the_install() {
        let pc = Pc::new();
        set_items(
            &pc,
            &[
                class_key("AppXm4fjth7rfv9b2vppk3w1gcpsf4gy9r3n"),
                class_key("Demo.Document.1"),
                class_key("feedback-hub"),
                service("KslD", KSLD),
                service("demo-agent", "x"),
                task(r"\Microsoft\Windows\Defender\Scan"),
                startup("Helper"),
                startup("Demo Helper"),
                variable("HELPER_HOME", "x"),
                program("Other", "Other"),
            ],
        );
        let before = pc.take();
        set_items(&pc, &[]);
        let changes = pc.changes(&before, &["demo"]);
        assert_eq!(
            changes.items_removed,
            [
                service("demo-agent", "x"),
                startup("Demo Helper"),
                class_key("Demo.Document.1")
            ]
        );
        assert!(changes.items_unsure.is_empty(), "{changes:?}");
    }

    #[test]
    fn saved_lines_survive_json_even_when_not_text() {
        let edit = SettingsEdit {
            path: "x".into(),
            before_hash: Some(2),
            edits: vec![Edit {
                added: b"text\n".to_vec(),
                lost: vec![0xff, 0, 10],
            }],
            after_hash: Some(1),
        };
        let json = serde_json::to_string(&edit).unwrap();
        assert!(json.contains(r#""text\n""#), "{json}");
        assert_eq!(serde_json::from_str::<SettingsEdit>(&json).unwrap(), edit);
    }

    /// Records two runs into one receipt, with `between` happening after the first.
    fn two_runs(pc: &Pc, first: impl Fn(), between: impl Fn(), second: impl Fn()) -> Changes {
        let before = pc.take();
        first();
        let mut all = pc.changes(&before, &[]);
        between();
        let before_second = pc.take();
        second();
        let own = Own {
            names: Vec::new(),
            folders: all.own_folders(&pc.places),
        };
        let after = pc.take();
        let new = compare(&before_second, &after, &own, &pc.places);
        all.merge(new, &before.settings, &before_second, &after);
        all
    }

    #[test]
    fn second_run_grows_and_updates_the_same_folder() {
        let pc = Pc::new();
        let changes = two_runs(
            &pc,
            || {
                pc.write("home/.demo/app", "1");
                pc.write("home/.demo/old", "1");
            },
            || (),
            || {
                pc.write("home/.demo/app", "longer");
                pc.write("home/.demo/logs/new", "123");
                fs::remove_file(pc.path("home/.demo/old")).unwrap();
            },
        );
        // Its own files were updated, so nothing that existed before the first run was touched.
        assert!(
            changes.changed.is_empty() && changes.deleted.is_empty() && changes.unsure.is_empty()
        );
        assert_eq!(roots(&changes), [pc.path("home/.demo")]);
        let tree = &changes.added[0];
        assert_eq!((tree.file_count(), tree.bytes), (2, 9));
        let app = tree
            .entries
            .iter()
            .find(|(p, _)| p.ends_with("app"))
            .unwrap();
        assert_eq!(app.1.size, 6);
    }

    #[test]
    fn second_run_joins_settings_edits() {
        let pc = Pc::new();
        pc.write("home/.bashrc", "mine\n");
        let edit = two_runs(
            &pc,
            || pc.write("home/.bashrc", "mine\nA=1\n"),
            || (),
            || pc.write("home/.bashrc", "mine\nA=2\nB\n"),
        )
        .settings
        .remove(0);
        assert_eq!(
            (blocks(&edit), edit.lines_lost()),
            (vec![&b"A=2\nB\n"[..]], 0)
        );
        assert_eq!(edit.after_hash, Some(hash(b"mine\nA=2\nB\n")));
    }

    #[test]
    fn my_edit_between_two_runs_blocks_restoring_the_backup() {
        let pc = Pc::new();
        pc.write("home/.bashrc", "mine\n");
        let edit = two_runs(
            &pc,
            || pc.write("home/.bashrc", "mine\nA\n"),
            || pc.write("home/.bashrc", "mine\nA\nmy own\n"),
            || pc.write("home/.bashrc", "mine\nA\nmy own\nB\n"),
        )
        .settings
        .remove(0);
        assert_eq!(blocks(&edit), [b"A\n", b"B\n"]);
        assert_ne!(edit.after_hash, Some(hash(b"mine\nA\nmy own\nB\n")));
    }

    #[test]
    fn unsure_items_of_two_runs_are_joined() {
        let pc = Pc::new();
        let (hub, insider) = (class_key("feedback-hub"), class_key("insiderhub"));
        let changes = two_runs(
            &pc,
            || set_items(&pc, std::slice::from_ref(&hub)),
            || set_items(&pc, &[]),
            || set_items(&pc, &[insider.clone(), hub.clone()]),
        );
        assert_eq!(changes.items_unsure, [hub, insider]);
        assert!(changes.items_added.is_empty(), "{changes:?}");
    }

    #[test]
    fn an_unsure_item_that_a_later_run_removes_is_forgotten() {
        // Without the folder, nothing says that the key belongs to the later run.
        for folder in [None, Some("home/.feedback/x")] {
            let pc = Pc::new();
            let (hub, insider) = (class_key("feedback-hub"), class_key("insiderhub"));
            let gone = [hub, service("KslD", KSLD), task(r"\Microsoft\Windows\x")];
            let changes = two_runs(
                &pc,
                || set_items(&pc, &[&gone[..], std::slice::from_ref(&insider)].concat()),
                || (),
                || {
                    set_items(&pc, std::slice::from_ref(&insider));
                    if let Some(folder) = folder {
                        pc.write(folder, "");
                    }
                },
            );
            assert_eq!(changes.items_unsure, [insider], "{folder:?}");
            assert!(changes.items_removed.is_empty(), "{changes:?}");
        }
    }

    #[test]
    fn a_key_of_the_first_run_that_a_later_run_removes_is_forgotten() {
        let pc = Pc::new();
        // Only the program ties the key to the install, and the second run doesn't see that.
        let demo = program("kit", "Demo App");
        let changes = two_runs(
            &pc,
            || {
                pc.write("home/.kit/app", "");
                set_items(&pc, &[demo.clone(), class_key("DemoApp.File")]);
            },
            || (),
            || set_items(&pc, std::slice::from_ref(&demo)),
        );
        assert_eq!(changes.items_added, [demo]);
        assert!(changes.items_removed.is_empty(), "{changes:?}");
    }

    #[test]
    fn an_unsure_item_stays_when_a_later_run_cannot_look() {
        let pc = Pc::new();
        let hub = class_key("feedback-hub");
        let (driver, task) = (service("KslD", KSLD), task(r"\Microsoft\Windows\x"));
        let items = [driver, task, hub];
        let changes = two_runs(
            &pc,
            || set_items(&pc, &items),
            || (),
            || {
                let blind = SystemState {
                    unread: [ItemKind::RegistryKey, ItemKind::Service].into(),
                    ..SystemState::default()
                };
                pc.system.write(&blind).unwrap();
                // Windows shows some tasks to administrators only.
                pc.system.set_admin(false).unwrap();
            },
        );
        assert_eq!(changes.items_unsure, items);
    }

    #[test]
    fn an_unsure_item_that_changes_later_is_not_called_a_setting_you_had() {
        let pc = Pc::new();
        let newer = service("KslD", r"\??\C:\Windows\system32\drivers\wd\new.sys");
        let changes = two_runs(
            &pc,
            || set_items(&pc, &[service("KslD", KSLD)]),
            || (),
            || set_items(&pc, std::slice::from_ref(&newer)),
        );
        assert_eq!(changes.items_unsure, [newer]);
        assert!(changes.items_changed.is_empty(), "{changes:?}");
    }

    #[test]
    fn an_item_is_never_both_certain_and_unsure() {
        let key = class_key("DemoApp.File");
        let named = [program("kit", "Demo App"), key.clone()];
        let unnamed = std::slice::from_ref(&key);
        for (first, second) in [(unnamed, &named[..]), (&named[..], unnamed)] {
            let pc = Pc::new();
            let changes = two_runs(
                &pc,
                || {
                    pc.write("home/.kit/app", "");
                    set_items(&pc, first);
                },
                || set_items(&pc, &[]),
                || set_items(&pc, second),
            );
            assert!(changes.items_added.contains(&key), "{changes:?}");
            assert!(changes.items_unsure.is_empty(), "{changes:?}");
        }
    }

    #[test]
    fn a_later_run_knows_the_folders_of_the_first() {
        let pc = Pc::new();
        let key = class_key("Demo.File");
        let changes = two_runs(
            &pc,
            || pc.write("home/.demo/app", ""),
            || (),
            || set_items(&pc, std::slice::from_ref(&key)),
        );
        assert_eq!(changes.items_added, [key]);
    }
}

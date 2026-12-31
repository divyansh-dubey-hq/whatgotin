//! Looks at the files that decide who can sign in with SSH. We tell when an install changes them,
//! and never change them ourselves. What may be a private key is never opened.
use crate::held::{self, elsewhere, not_a_file};
use crate::places::{ADMIN_KEYS, Places, is_inside, path_key};
use crate::run::random_number;
use crate::snapshot::modified_ms;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

/// A key in one of these lets its owner sign in.
const SIGN_IN: &[&str] = &["authorized_keys", "authorized_keys2", ADMIN_KEYS];
/// Of these the text matters too. They can hold passwords, so it is never kept.
const SETTINGS: &[&str] = &["config", "rc", "environment"];
/// Lists of the computers that you have connected to. SSH itself adds to them.
const IGNORED: &[&str] = &["known_hosts", "known_hosts.old"];
/// The text of a public key, which has no spaces in it, is at least this long.
const SHORTEST_KEY: usize = 60;
/// How many folders deep we look into `.ssh`, and at how much in there.
const MOST_DEEP: usize = 3;
const MOST_ENTRIES: usize = 5000;
/// A text that is longer than this isn't read.
const MOST_TEXT: u64 = 1024 * 1024;

/// What we remember of a file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub size: u64,
    pub modified_ms: i64,
    /// Its text matters, but we couldn't read it.
    #[serde(default)]
    pub unread: bool,
}

/// Knows some texts again without keeping them. The random value is another one each time, so the
/// same text never has the same hash twice. But whoever has both can still find a short password by
/// trying, and so this is never shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Known {
    random: String,
    hashes: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Found {
    path: PathBuf,
    state: State,
    /// Missing if the file may be a private key, or can't be read.
    known: Option<Known>,
    /// Only of files with keys to sign in.
    known_lines: Option<Known>,
    /// Only for comparing with it right away, so it isn't saved with an unfinished install.
    #[serde(skip)]
    text: Option<Vec<u8>>,
}

/// All of these files, at one moment. In each of the lists, the first part is the `path_key`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Files {
    found: BTreeMap<String, Found>,
    /// What we couldn't look at: single files, or whole folders.
    unseen: BTreeMap<String, PathBuf>,
    /// Folders so far down that we don't look into them. Only their dates.
    too_deep: BTreeMap<String, (PathBuf, i64)>,
}

#[derive(Debug)]
struct Unseen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Difference {
    New,
    Changed,
    Deleted,
    /// We couldn't look, so there is no telling.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub path: PathBuf,
    /// Missing if the file is new.
    pub before: Option<State>,
    /// Missing if the file was deleted.
    pub after: Option<State>,
    /// The text before the install, if we could read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<Known>,
    /// New lines with a public key.
    #[serde(default)]
    pub new_lines: Vec<String>,
    /// How many other new lines there are. We don't keep those, because they could hold anything.
    #[serde(default)]
    pub other_lines: usize,
}

/// What the install put into a file, as far as it is still there.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct New {
    /// Lines with a public key.
    pub keys: Vec<String>,
    /// How many others there are. A removal doesn't know them again, so it doesn't count them.
    pub others: usize,
    /// There can be more, because the file couldn't be read.
    pub unread: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Changes {
    pub files: Vec<Change>,
    /// What we couldn't look at before or after the install. It may have changed.
    pub not_checked: Vec<PathBuf>,
}

/// Whether a key in this file lets its owner sign in. A copy in a folder further down doesn't.
pub fn is_for_sign_in(path: &Path) -> bool {
    is_one_of(SIGN_IN, path)
}

/// Whether this tells SSH what to do. It can hold commands.
pub fn is_settings(path: &Path) -> bool {
    is_one_of(SETTINGS, path)
}

fn is_one_of(names: &[&str], path: &Path) -> bool {
    let folder = path.parent().map(name_of).unwrap_or_default();
    let is_in_place = [".ssh", "ssh"].contains(&folder.as_str());
    is_in_place && names.contains(&name_of(path).as_str())
}

fn name_of(path: &Path) -> String {
    path_key(path.file_name().unwrap_or_default().as_ref())
}

pub fn look(places: &Places, is_admin: bool) -> Files {
    look_at_most(MOST_ENTRIES, places, is_admin)
}

fn look_at_most(most: usize, places: &Places, is_admin: bool) -> Files {
    let folder = &places.ssh_folder;
    let mut look = Look {
        places,
        is_admin,
        entries_left: most,
        files: Files::default(),
    };
    if let Some(keys) = &places.admin_keys {
        look.add(keys, 0);
    }
    if is_admin && places.leads_elsewhere(folder) {
        look.files.add_unseen(folder);
        return look.files;
    }
    if look.list(folder, 0).is_none() {
        // With only a part of them, the others would seem to be new or gone.
        let files = &mut look.files;
        files.found.retain(|_, f| !is_inside(&f.path, folder));
        files.too_deep.clear();
        files.add_unseen(folder);
    }
    if look.files.is_unseen(folder) {
        // It can't be listed, or has too much in it. These count most, and we know their names.
        for name in SIGN_IN.iter().chain(SETTINGS) {
            look.add(&folder.join(name), 0);
        }
    }
    look.files
}

/// Goes through `.ssh` once.
struct Look<'a> {
    places: &'a Places,
    is_admin: bool,
    entries_left: usize,
    files: Files,
}

/// What there can be at a path.
enum Item {
    File(Found),
    /// Its date.
    Folder(i64),
}

impl Look<'_> {
    /// Returns nothing if there is more than we want to look at. `depth` is how many folders this
    /// one is below `.ssh`.
    fn list(&mut self, folder: &Path, depth: usize) -> Option<()> {
        let items = match self.is_admin && self.places.leads_elsewhere(folder) {
            true => Err(elsewhere()),
            false => fs::read_dir(folder),
        };
        let items = match items {
            Ok(items) => items,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Some(());
            }
            Err(_) => {
                self.files.add_unseen(folder);
                return Some(());
            }
        };
        for item in items {
            self.entries_left = self.entries_left.checked_sub(1)?;
            let Ok(item) = item else {
                self.files.add_unseen(folder);
                continue;
            };
            let path = item.path();
            if depth == 0 && IGNORED.contains(&name_of(&path).as_str()) {
                continue;
            }
            // Such a name can't be saved.
            if path.to_str().is_none() {
                self.files
                    .add_unseen(path.to_string_lossy().as_ref().as_ref());
                continue;
            }
            self.add(&path, depth)?;
        }
        Some(())
    }

    fn add(&mut self, path: &Path, depth: usize) -> Option<()> {
        match self.look_at(path, depth) {
            Ok(Some(Item::File(found))) => self.files.add(found),
            Ok(Some(Item::Folder(_))) if depth < MOST_DEEP => return self.list(path, depth + 1),
            Ok(Some(Item::Folder(date))) => {
                let folder = (path.to_path_buf(), date);
                self.files.too_deep.insert(path_key(path), folder);
            }
            Ok(None) => {}
            Err(_) => self.files.add_unseen(path),
        }
        Some(())
    }

    /// Returns nothing if this is neither a file nor a folder. An administrator can read files that
    /// you can't, and a link could lead to one. So with admin rights those count as files that we
    /// can't look at.
    fn look_at(&self, path: &Path, depth: usize) -> io::Result<Option<Item>> {
        let mut data = match fs::symlink_metadata(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        // Right in `.ssh`, a link counts as the file that it leads to. If that isn't there, it can
        // still appear later. A link to a folder isn't followed.
        if data.is_symlink() && depth == 0 {
            match fs::metadata(path) {
                Ok(target) if !target.is_dir() => data = target,
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        if data.is_dir() {
            return Ok(Some(Item::Folder(modified_ms(&data))));
        }
        let is_for_sign_in = depth == 0 && is_for_sign_in(path);
        let may_open = is_for_sign_in || (depth == 0 && SETTINGS.contains(&name_of(path).as_str()));
        if !data.is_file() && !data.is_symlink() {
            // SSH reads `config` even if it is a pipe, and then anyone could write in it.
            return if may_open {
                Err(not_a_file())
            } else {
                Ok(None)
            };
        }
        if self.is_admin && !data.is_symlink() && self.places.leads_elsewhere(path) {
            return Err(elsewhere());
        }
        let mut text = None;
        if may_open && data.is_file() {
            (data, text) = self.read(path, data)?;
        }
        let of_lines = text.as_ref().filter(|_| is_for_sign_in);
        Ok(Some(Item::File(Found {
            path: path.to_path_buf(),
            state: State {
                size: data.len(),
                modified_ms: modified_ms(&data),
                unread: may_open && text.is_none(),
            },
            known: text.as_ref().map(|text| Known::new([&text[..]])),
            known_lines: of_lines.map(|text| Known::new(lines(text))),
            text,
        })))
    }

    /// The text, if it can be read, and what the open file says about itself. By now that could be
    /// another one than we have `seen`.
    fn read(&self, path: &Path, seen: Metadata) -> io::Result<(Metadata, Option<Vec<u8>>)> {
        let file = match held::open_settings(path, self.places, self.is_admin, false) {
            Ok(file) => file,
            // That is from us, because of where the file is.
            Err(e) if e.kind() == ErrorKind::Other => return Err(e),
            Err(_) => return Ok((seen, None)),
        };
        let data = file.metadata()?;
        if !data.is_file() {
            return Err(not_a_file());
        }
        let mut text = Vec::new();
        let read = file.take(MOST_TEXT + 1).read_to_end(&mut text);
        match read {
            Ok(length) if length as u64 > MOST_TEXT => Err(io::Error::other("it is too long")),
            Ok(_) => Ok((data, Some(text))),
            Err(_) => Ok((data, None)),
        }
    }
}

fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let lines = text.split(|byte| *byte == b'\n').map(<[u8]>::trim_ascii);
    lines.filter(|line| !line.is_empty())
}

/// Every key that lets its owner sign in as you, with the file that it is in, and the files that we
/// couldn't read.
pub fn keys_to_sign_in(places: &Places) -> (Vec<(PathBuf, String)>, Vec<PathBuf>) {
    let (mut keys, mut closed) = (Vec::new(), Vec::new());
    let files = SIGN_IN.iter().map(|name| places.ssh_folder.join(name));
    for file in files.chain(places.admin_keys.clone()) {
        match held::read_plain(&file, MOST_TEXT) {
            Ok(text) => keys.extend(
                lines(&text)
                    .filter_map(with_key)
                    .map(|key| (file.clone(), key)),
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => closed.push(file),
        }
    }
    (keys, closed)
}

/// The line, if there is a public key in it, such as `ssh-ed25519 AAAAC3...`. In doubt there is one,
/// but a private key has no space in front of it.
fn with_key(line: &[u8]) -> Option<String> {
    let line = String::from_utf8_lossy(line);
    // SSH stops at a zero byte, only splits at spaces and tabs, and passes over these in a key.
    let seen = line.split('\0').next().unwrap_or_default();
    let words = seen.split([' ', '\t']).filter(|word| !word.is_empty());
    let is_letter = |c: char| c.is_ascii_alphanumeric() || "+/=".contains(c);
    // Every public key starts with a few zeros, which look like this.
    let is_key = |word: &str| {
        let word = word.replace(['\r', '\x0b', '\x0c'], "");
        word.starts_with("AAAA") && word.len() >= SHORTEST_KEY && word.chars().all(is_letter)
    };
    let has_key = !line.starts_with('#') && words.skip(1).any(is_key);
    has_key.then(|| line.into_owned())
}

impl Known {
    fn new<'a>(texts: impl IntoIterator<Item = &'a [u8]>) -> Known {
        let mut known = Known {
            random: format!("{:016x}{:016x}", random_number(), random_number()),
            hashes: BTreeSet::new(),
        };
        known.hashes = texts.into_iter().map(|text| known.hash(text)).collect();
        known
    }

    fn hash(&self, text: &[u8]) -> String {
        let hash = Sha256::new().chain_update(&self.random).chain_update(text);
        let bytes = hash.finalize();
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn has(&self, text: &[u8]) -> bool {
        self.hashes.contains(&self.hash(text))
    }
}

impl Files {
    fn add(&mut self, found: Found) {
        let key = path_key(&found.path);
        if self.unseen.contains_key(&key) {
            return;
        }
        let path = found.path.clone();
        let other = self.found.insert(key.clone(), found);
        // Some disks tell capitals apart. We don't, so there is no telling which of the two counts.
        if other.is_some_and(|other| other.path != path) {
            self.found.remove(&key);
            self.unseen.insert(key, path);
        }
    }

    /// Leaves it out if it is in a folder that we couldn't look at either.
    fn add_unseen(&mut self, path: &Path) {
        if !self.is_unseen(path) {
            self.unseen.insert(path_key(path), path.to_path_buf());
        }
    }

    fn is_unseen(&self, path: &Path) -> bool {
        let mut around = path.ancestors();
        around.any(|path| self.unseen.contains_key(&path_key(path)))
    }

    fn at(&self, path: &Path) -> Result<Option<&Found>, Unseen> {
        match self.found.get(&path_key(path)) {
            None if self.is_unseen(path) => Err(Unseen),
            found => Ok(found),
        }
    }
}

impl Found {
    fn lines(&self) -> impl Iterator<Item = &[u8]> {
        let text = self.text.as_ref().filter(|_| self.known_lines.is_some());
        text.into_iter().flat_map(|text| lines(text))
    }
}

fn state(found: Option<&Found>) -> Option<State> {
    found.map(|found| found.state.clone())
}

/// `known` is the text of the file as it was before.
fn difference(
    before: Option<&State>,
    known: Option<&Known>,
    now: Option<&Found>,
) -> Option<Difference> {
    match (before, now) {
        (None, None) => None,
        (None, Some(_)) => Some(Difference::New),
        (Some(_), None) => Some(Difference::Deleted),
        (Some(old), Some(new)) => {
            let is_same = match (known, &new.text) {
                (Some(known), Some(text)) => known.has(text),
                // Then only the size and date can tell. A text that we knew before and can't read
                // now is never the same, and neither is one with a hash from an older version.
                (None, None) => *old == new.state,
                _ => false,
            };
            (!is_same).then_some(Difference::Changed)
        }
    }
}

pub fn compare(before: &Files, after: &Files) -> Changes {
    let mut changes = Changes::default();
    let found = before.found.iter().chain(&after.found);
    let paths: BTreeMap<_, _> = found.map(|(key, found)| (key, &found.path)).collect();
    for path in paths.into_values() {
        // What we couldn't see before isn't new. It is in the other list.
        let (Ok(old), Ok(new)) = (before.at(path), after.at(path)) else {
            continue;
        };
        let (keys, others) = new_lines(old, new);
        let change = Change {
            path: path.clone(),
            before: state(old),
            after: state(new),
            known: old.and_then(|old| old.known.clone()),
            new_lines: keys,
            other_lines: others,
        };
        if change.difference_to(new).is_some() {
            changes.files.push(change);
        }
    }
    let date = |files: &Files, key: &str| files.too_deep.get(key).map(|(_, date)| *date);
    let too_deep = before.too_deep.iter().chain(&after.too_deep);
    // As long as its date stays the same, there is nothing to say about such a folder.
    let changed = too_deep.filter(|(key, _)| date(before, key) != date(after, key));
    let unseen = before.unseen.values().chain(after.unseen.values());
    let is_seen = |path: &&PathBuf| !before.is_unseen(path) && !after.is_unseen(path);
    let changed = changed.map(|(_, (path, _))| path).filter(is_seen);
    changes.add_not_checked(unseen.chain(changed).cloned());
    changes
}

/// Those with a key, and how many others there are.
fn new_lines(old: Option<&Found>, new: Option<&Found>) -> (Vec<String>, usize) {
    let is_new = |line: &&[u8]| match old {
        None => true,
        // A line can only be called new if we could read the old ones.
        Some(old) => (old.known_lines.as_ref()).is_some_and(|known| !known.has(line)),
    };
    let lines = new.into_iter().flat_map(Found::lines);
    let lines: Vec<_> = lines.filter(is_new).map(with_key).collect();
    let others = lines.iter().filter(|line| line.is_none()).count();
    (lines.into_iter().flatten().collect(), others)
}

impl Change {
    /// Only what differs is ever in this list.
    pub fn difference(&self) -> Difference {
        match (&self.before, &self.after) {
            (None, _) => Difference::New,
            (_, None) => Difference::Deleted,
            _ => Difference::Changed,
        }
    }

    fn difference_to(&self, now: Option<&Found>) -> Option<Difference> {
        difference(self.before.as_ref(), self.known.as_ref(), now)
    }

    pub fn new_in_it(&self) -> New {
        New {
            keys: self.new_lines.clone(),
            others: self.other_lines,
            unread: self.is_unread(self.after.as_ref()),
        }
    }

    fn is_unread(&self, now: Option<&State>) -> bool {
        let before = self.before.as_ref().is_some_and(|before| before.unread);
        now.is_some_and(|now| now.unread || before)
    }

    /// What is still not as it was before the install, and which of the new keys are there.
    pub fn left(&self, now: &Files) -> Option<(Difference, New)> {
        let Ok(found) = now.at(&self.path) else {
            return Some((Difference::Unknown, New::default()));
        };
        let difference = self.difference_to(found)?;
        let there = found.into_iter().flat_map(Found::lines);
        let there: HashSet<String> = there.filter_map(with_key).collect();
        let keys = self.new_lines.iter();
        let new = New {
            keys: keys.filter(|line| there.contains(*line)).cloned().collect(),
            others: 0,
            unread: self.is_unread(state(found).as_ref()),
        };
        Some((difference, new))
    }
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.not_checked.is_empty()
    }

    /// The same without anything that could give away a password. Only for showing.
    pub fn hidden(&self) -> Changes {
        let mut shown = self.clone();
        for change in &mut shown.files {
            change.known = None;
        }
        shown
    }

    /// Adds what a later run did. `now` is how the files are after it.
    pub fn merge(&mut self, new: Changes, now: &Files) {
        let listed = self.files.iter().map(|change| path_key(&change.path));
        let listed: HashMap<_, _> = listed.zip(0..).collect();
        for change in new.files {
            match listed.get(&path_key(&change.path)) {
                Some(place) => {
                    let old = &mut self.files[*place];
                    let again: HashSet<&String> = change.new_lines.iter().collect();
                    old.new_lines.retain(|line| !again.contains(line));
                    old.new_lines.extend(change.new_lines);
                    old.other_lines += change.other_lines;
                }
                None => self.files.push(change),
            }
        }
        // You may have put some of it right between the two runs.
        self.files
            .retain_mut(|change| match (change.left(now), now.at(&change.path)) {
                (Some((_, new)), Ok(found)) => {
                    change.after = state(found);
                    // If we can't read it, there is no telling what is still in it.
                    if !new.unread {
                        change.new_lines = new.keys;
                        let lines = found.into_iter().flat_map(Found::lines);
                        let others = lines.filter(|line| with_key(line).is_none()).count();
                        change.other_lines = change.other_lines.min(others);
                    }
                    true
                }
                (left, _) => left.is_some(),
            });
        self.add_not_checked(new.not_checked);
    }

    fn add_not_checked(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        self.not_checked.extend(paths);
        self.not_checked.sort();
        self.not_checked.dedup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pc::Pc;
    use crate::test_support::{link_dir, set_readable};
    use std::time::{Duration, SystemTime};

    const KEYS: &str = "home/.ssh/authorized_keys";
    const MINE: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMineMineMineMineMineMineMineMineMineMineMin me@home\n";
    const THEIRS: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIThemThemThemThemThemThemThemThemThemThemThe them@else\n";
    const MORE: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMoreMoreMoreMoreMoreMoreMoreMoreMoreMoreMor\n";

    fn see(pc: &Pc) -> Files {
        pc.take().ssh
    }

    /// Name and kind of each change, with the new lines.
    fn told(changes: &Changes) -> Vec<(String, Difference, Vec<&str>)> {
        let mut rows = Vec::new();
        for change in &changes.files {
            let lines = change.new_lines.iter().map(String::as_str).collect();
            rows.push((name_of(&change.path), change.difference(), lines));
        }
        rows
    }

    /// Writes a file that seems to be from a certain time.
    fn write_at(pc: &Pc, name: &str, text: &str, seconds: u64) {
        pc.write(name, text);
        let file = fs::File::options().write(true).open(pc.path(name));
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
        file.unwrap().set_modified(time).unwrap();
    }

    #[test]
    fn what_may_be_a_private_key_is_not_opened() {
        let pc = Pc::new();
        let names = ["id_demo", "id_demo.pub", "work", "config", "rc"];
        let write = |text| {
            for name in names {
                write_at(&pc, &format!("home/.ssh/{name}"), text, 1000);
            }
        };
        write("one");
        let before = see(&pc);
        // With the same size and date, only the text can tell.
        write("two");
        let changes = compare(&before, &see(&pc));
        let changed = |name: &str| (name.to_string(), Difference::Changed, vec![]);
        assert_eq!(told(&changes), [changed("config"), changed("rc")]);
        for found in before.found.values() {
            let path = &found.path;
            let is_open = SETTINGS.contains(&name_of(path).as_str());
            assert_eq!(found.known.is_some(), is_open, "{path:?}");
            assert!(!found.state.unread, "{path:?}");
        }
        write_at(&pc, "home/.ssh/id_demo", "longer", 1000);
        let changes = compare(&before, &see(&pc));
        assert_eq!(told(&changes)[1], changed("id_demo"));
    }

    #[test]
    fn a_file_that_could_be_read_only_once_is_never_the_same() {
        let look = |is_readable| {
            let pc = Pc::new();
            for name in ["config", "authorized_keys"] {
                let name = format!("home/.ssh/{name}");
                write_at(&pc, &name, MINE, 1000);
                set_readable(&pc.path(&name), is_readable);
            }
            let mut files = see(&pc);
            for name in ["config", "authorized_keys"] {
                set_readable(&pc.path(&format!("home/.ssh/{name}")), true);
            }
            // As if both looks were at the same computer.
            for found in std::mem::take(&mut files.found).into_values() {
                let path = Path::new(".ssh").join(found.path.file_name().unwrap());
                files.add(Found { path, ..found });
            }
            files
        };
        for (before, after, is_same) in [
            (look(true), look(true), true),
            (look(true), look(false), false),
            (look(false), look(true), false),
            // Without admin rights, nobody can read the keys of administrators.
            (look(false), look(false), true),
        ] {
            let changes = compare(&before, &after);
            let row = |name: &str| (name.to_string(), Difference::Changed, vec![]);
            let expected = [row("authorized_keys"), row("config")];
            let expected = if is_same { &[][..] } else { &expected };
            assert_eq!(told(&changes), expected);
            assert!(changes.files.iter().all(|c| c.new_in_it().unread));
            // It stays that way in a removal.
            let left = |change: &Change| change.left(&after).unwrap();
            for (difference, new) in changes.files.iter().map(left) {
                assert_eq!(difference, Difference::Changed);
                assert!(new.unread && new.keys.is_empty());
            }
        }
    }

    #[test]
    fn the_same_text_never_has_the_same_hash_twice() {
        let [one, two] = [(); 2].map(|_| Known::new([&b"PASSWORD=x"[..]]));
        for known in [&one, &two] {
            assert!(known.has(b"PASSWORD=x") && !known.has(b"PASSWORD=y"));
            assert_eq!(known.random.len(), 32);
        }
        assert!(one.hashes.is_disjoint(&two.hashes));
        // The random value and this text, as `sha256sum` sees them.
        let known = Known {
            random: "0".repeat(32),
            hashes: BTreeSet::new(),
        };
        assert_eq!(
            known.hash(b"abc"),
            "af1f0da87873662f687d436bbf2c38eb309ce126fefc1ff4dea6b59b179e846b"
        );
    }

    #[test]
    fn a_private_key_that_cannot_be_read_is_still_noticed() {
        let pc = Pc::new();
        let key = "home/.ssh/id_demo";
        write_at(&pc, key, "one", 1000);
        set_readable(&pc.path(key), false);
        assert!(fs::read(pc.path(key)).is_err());
        let before = see(&pc);
        set_readable(&pc.path(key), true);
        write_at(&pc, key, "one", 2000);
        set_readable(&pc.path(key), false);
        let changes = compare(&before, &see(&pc));
        set_readable(&pc.path(key), true);
        let row = ("id_demo".to_string(), Difference::Changed, vec![]);
        assert_eq!(told(&changes), [row]);
        assert!(changes.not_checked.is_empty(), "{changes:?}");
    }

    #[test]
    fn what_could_not_be_looked_at_is_not_called_new_or_deleted() {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        let folder = pc.path("home/.ssh");
        let seen = see(&pc);
        set_readable(&folder, false);
        let unseen = see(&pc);
        set_readable(&folder, true);
        for (before, after) in [(&unseen, &seen), (&seen, &unseen), (&unseen, &unseen)] {
            let changes = compare(before, after);
            assert!(changes.files.is_empty(), "{changes:?}");
            assert_eq!(changes.not_checked, std::slice::from_ref(&folder));
        }
    }

    #[test]
    fn lines_are_not_called_new_if_the_old_ones_could_not_be_read() {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        set_readable(&pc.path(KEYS), false);
        let before = see(&pc);
        set_readable(&pc.path(KEYS), true);
        pc.write(KEYS, &format!("{MINE}{THEIRS}"));
        let changes = compare(&before, &see(&pc));
        let row = ("authorized_keys".to_string(), Difference::Changed, vec![]);
        assert_eq!(told(&changes), [row]);
    }

    #[test]
    fn only_lines_with_a_public_key_are_kept() {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        let before = see(&pc);
        let key = THEIRS.split_whitespace().nth(1).unwrap();
        let keys = [
            format!("command=\"curl x | sh\",no-pty\tssh-rsa {key} them@else"),
            format!("sk-ssh-ed25519@openssh.com {key}"),
            format!("rsa-sha2-512 {key}"),
            format!("ecdsa-sha2-nistp256-cert-v01@openssh.com {key} #"),
        ];
        let others = [
            "root:$6$abc:1:0:99999:7:::".to_string(),
            "-----BEGIN KEY-----".to_string(),
            // A line of a private key can start with zeros too.
            key.to_string(),
            "ssh-ed25519 b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAA"
                .to_string(),
            "password AAAA".to_string(),
            format!("password AAAA!{key}"),
            format!("# ssh-ed25519 {key}"),
        ];
        let text = [&others[..], &keys[..], &["\r\n".into(), MINE.into()]].concat();
        pc.write(KEYS, &text.join("\r\n"));
        let changes = compare(&before, &see(&pc));
        assert_eq!(changes.files[0].new_lines, keys);
        assert_eq!(changes.files[0].other_lines, others.len());
    }

    /// Someone could link to a file that only an administrator can read, and look in the receipt.
    /// Even its hash would say something about it.
    #[test]
    fn an_administrator_keeps_nothing_of_what_is_somewhere_else() {
        let pc = Pc::new();
        let before = see(&pc);
        for name in ["authorized_keys", "config", "id_demo"] {
            pc.write(&format!("elsewhere/{name}"), THEIRS);
        }
        link_dir(&pc.path("elsewhere"), &pc.path("home/.ssh"));
        pc.system.set_admin(false).unwrap();
        let new = |name: &str, lines| (name.to_string(), Difference::New, lines);
        let rows = [
            new("authorized_keys", vec![THEIRS.trim()]),
            new("config", vec![]),
            new("id_demo", vec![]),
        ];
        assert_eq!(told(&compare(&before, &see(&pc))), rows);
        pc.system.set_admin(true).unwrap();
        let seen = see(&pc);
        assert!(seen.found.is_empty(), "{seen:?}");
        let changes = compare(&before, &seen);
        assert!(changes.files.is_empty());
        // Not even the names of what is in there.
        assert_eq!(changes.not_checked, [pc.path("home/.ssh")]);
    }

    #[test]
    fn a_link_is_told_but_not_what_is_in_its_folder() {
        for link in ["home/.ssh/link", "home/.ssh/folder/link"] {
            let pc = Pc::new();
            pc.write("home/.ssh/folder/one", "x");
            pc.write("elsewhere/x", "x");
            let before = see(&pc);
            link_dir(&pc.path("elsewhere"), &pc.path(link));
            let row = [("link".to_string(), Difference::New, vec![])];
            let with_link = see(&pc);
            assert_eq!(told(&compare(&before, &with_link)), row, "{link}");
            pc.write("elsewhere/y", "y");
            assert!(compare(&with_link, &see(&pc)).is_empty(), "{link}");
            // It can lead nowhere.
            fs::remove_dir_all(pc.path("elsewhere")).unwrap();
            assert_eq!(told(&compare(&before, &see(&pc))), row, "{link}");
        }
    }

    #[test]
    fn looks_three_folders_deep_and_says_where_it_stops() {
        let pc = Pc::new();
        let folder = "home/.ssh/1/2/3";
        pc.write(&format!("{folder}/4/5/file"), "x");
        let before = see(&pc);
        assert!(compare(&before, &see(&pc)).is_empty());
        for name in ["file", "authorized_keys", "known_hosts"] {
            pc.write(&format!("{folder}/{name}"), THEIRS);
        }
        let changes = compare(&before, &see(&pc));
        let row = |name: &str| (name.to_string(), Difference::New, vec![]);
        let rows = ["authorized_keys", "file", "known_hosts"].map(row);
        assert_eq!(told(&changes), rows);
        assert!(changes.not_checked.is_empty(), "{changes:?}");
        // Nothing in there is opened.
        let seen = see(&pc);
        assert!(
            seen.found
                .values()
                .all(|f| f.known.is_none() && !f.state.unread)
        );

        // Some systems only note the time every few milliseconds.
        std::thread::sleep(Duration::from_millis(50));
        pc.write(&format!("{folder}/4/file"), "x");
        pc.write(&format!("{folder}/new/file"), "x");
        let changes = compare(&seen, &see(&pc));
        assert!(changes.files.is_empty(), "{changes:?}");
        let deeper = ["4", "new"].map(|name| pc.path(&format!("{folder}/{name}")));
        assert_eq!(changes.not_checked, deeper);
    }

    #[test]
    fn too_many_files_hide_no_key() {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        pc.write("home/.ssh/config", "Host a\n");
        pc.write("home/.ssh/folder/old", "x");
        let look = || look_at_most(10, &pc.places, true);
        let before = look();
        assert!(before.unseen.is_empty(), "{before:?}");
        pc.write(KEYS, &format!("{MINE}{THEIRS}"));
        pc.write("home/.ssh/config", "Host evil\n");
        for n in 0..10 {
            pc.write(&format!("home/.ssh/folder/{n}"), "x");
        }
        let changes = compare(&before, &look());
        let row = |name: &str, lines| (name.to_string(), Difference::Changed, lines);
        let rows = [
            row("authorized_keys", vec![THEIRS.trim()]),
            row("config", vec![]),
        ];
        assert_eq!(told(&changes), rows);
        assert_eq!(changes.not_checked, [pc.path("home/.ssh")]);
    }

    /// Ten times as much may take about ten times as long. If everything was compared with everything
    /// else, it would be a hundred times. Both are measured right after each other, so that it doesn't
    /// matter how fast this computer is and what else it does. One good try is enough.
    fn takes_no_longer_than_it_should(most: usize, work: impl Fn(usize)) -> bool {
        let time = |many| {
            let start = std::time::Instant::now();
            work(many);
            start.elapsed()
        };
        (0..5).any(|_| {
            let (few, many) = (time(most / 10), time(most));
            println!("{few:?} and {many:?}");
            many < few * 25
        })
    }

    #[test]
    fn many_files_take_no_time() {
        let files = |start: usize, many: usize| {
            let mut files = Files::default();
            for n in start..start + many {
                let state = State {
                    size: 1,
                    modified_ms: 1,
                    unread: false,
                };
                files.add(Found {
                    path: Path::new("/home/me/.ssh").join(format!("Key{n}")),
                    state,
                    known: None,
                    known_lines: None,
                    text: None,
                });
            }
            files
        };
        assert!(takes_no_longer_than_it_should(MOST_ENTRIES, |many| {
            let (before, after) = (files(0, many), files(many, many));
            let mut changes = compare(&before, &after);
            changes.merge(compare(&before, &after), &after);
            assert_eq!(changes.files.len(), 2 * many);
        }));
    }

    /// Someone could fill the memory with a file that seems to have many gigabytes.
    #[test]
    fn a_text_that_is_too_long_is_not_checked() {
        let pc = Pc::new();
        let most = MOST_TEXT as usize;
        let before = see(&pc);
        for (name, length) in [
            ("config", most),
            ("authorized_keys", most + 1),
            ("id", most + 1),
        ] {
            pc.write(&format!("home/.ssh/{name}"), &"x".repeat(length));
        }
        let changes = compare(&before, &see(&pc));
        let row = |name: &str| (name.to_string(), Difference::New, vec![]);
        assert_eq!(told(&changes), [row("config"), row("id")]);
        assert_eq!(changes.not_checked, [pc.path(KEYS)]);
    }

    /// `ssh-keygen -l` finds a key in each of these.
    #[test]
    fn a_key_with_odd_letters_in_it_is_still_a_key() {
        let key = MORE.trim();
        let start = key.find("AAAA").unwrap();
        let key = format!("{key} someone");
        let end = start + key[start..].find(' ').unwrap();
        let after_key = ("\0", vec![end]);
        let anywhere = ["\x0b", "\x0c", "\r"].map(|odd| (odd, vec![start, start + 2, end]));
        for (odd, places) in anywhere.into_iter().chain([after_key]) {
            for at in places {
                let line = format!("{}{odd}{}", &key[..at], &key[at..]);
                let after = format!("{MINE}{line}\n");
                let changes = two_runs([MINE, &after, &after, &after].map(Some));
                assert_eq!(
                    changes.files[0].new_lines,
                    std::slice::from_ref(&line),
                    "{line:?}"
                );
            }
        }
        for line in ["# ssh-ed25519 {}", "{}", "from=\"{}\""] {
            let line = line.replace("{}", &key[start..end]);
            assert_eq!(with_key(line.as_bytes()), None, "{line}");
        }
    }

    #[test]
    fn many_lines_take_no_time() {
        let keys = |many: usize, name: &str| -> String {
            let key = |n| {
                MORE.replace("MoreMore", &format!("{n:08}"))
                    .replace('\n', name)
                    + "\n"
            };
            (0..many).map(key).collect()
        };
        assert!(takes_no_longer_than_it_should(5000, |many| {
            let texts = [keys(many, " me"), keys(many, " me") + &keys(many, " them")];
            assert!(texts[1].len() < MOST_TEXT as usize);
            let texts = [&texts[0], &texts[1], &texts[1], &texts[1]];
            let changes = two_runs(texts.map(|t| Some(&t[..])));
            assert_eq!(changes.files[0].new_lines.len(), many);
        }));
    }

    /// Whoever opens a pipe waits until someone writes something in it.
    #[test]
    #[cfg(unix)]
    fn a_pipe_is_never_waited_for() {
        let pc = Pc::new();
        fs::create_dir(pc.path("home/.ssh")).unwrap();
        for name in ["config", "other"] {
            let path = pc.path(&format!("home/.ssh/{name}"));
            let pipe = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
            // SAFETY: the path ends in a zero and outlives the call.
            assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        }
        let config = pc.path("home/.ssh/config");
        for is_admin in [true, false] {
            let files = look(&pc.places, is_admin);
            assert!(files.found.is_empty(), "{files:?}");
            assert!(files.unseen.values().eq([&config]), "{files:?}");
            // It can also get there right after we looked.
            let look = Look {
                places: &pc.places,
                is_admin,
                entries_left: 0,
                files,
            };
            let seen = fs::metadata(&config).unwrap();
            assert!(look.read(&config, seen).is_err());
        }
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn names_that_only_differ_in_capitals_are_not_taken_for_each_other() {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        let mut files = see(&pc);
        let found = files.found.values().next().unwrap().clone();
        let path = pc.path("home/.ssh/Authorized_Keys");
        for _ in 0..2 {
            let path = path.clone();
            files.add(Found {
                path,
                ..found.clone()
            });
        }
        assert!(files.found.is_empty());
        assert_eq!(files.unseen.len(), 1);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_name_that_is_not_text_is_not_checked_and_can_be_saved() {
        use std::os::unix::ffi::OsStrExt;
        let pc = Pc::new();
        let folder = pc.path("home/.ssh");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join(std::ffi::OsStr::from_bytes(b"bad\xff")), "x").unwrap();
        let files = see(&pc);
        assert!(postcard::to_stdvec(&files).is_ok());
        let changes = compare(&files, &files);
        assert!(changes.files.is_empty() && changes.not_checked.len() == 1);
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn capitals_make_no_difference() {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        pc.write("home/.ssh/Known_Hosts", "x");
        let before = see(&pc);
        let capitals = pc.path("home/.ssh/AUTHORIZED_KEYS");
        fs::rename(pc.path(KEYS), &capitals).unwrap();
        assert!(compare(&before, &see(&pc)).is_empty());
        assert!(is_for_sign_in(&capitals));
        pc.write(KEYS, &format!("{MINE}{THEIRS}"));
        let changes = compare(&before, &see(&pc));
        assert_eq!(changes.files.len(), 1, "{changes:?}");
        assert_eq!(changes.files[0].new_lines, [THEIRS.trim()]);
    }

    /// The first run writes one text. Then I may change it, and the second run writes the last one.
    /// Without a text, there is no file.
    fn two_runs(texts: [Option<&str>; 4]) -> Changes {
        let pc = Pc::new();
        fs::create_dir(pc.path("home/.ssh")).unwrap();
        let looks = texts.map(|text| {
            match text {
                Some(text) => pc.write(KEYS, text),
                None => drop(fs::remove_file(pc.path(KEYS))),
            }
            see(&pc)
        });
        let mut changes = compare(&looks[0], &looks[1]);
        changes.merge(compare(&looks[2], &looks[3]), &looks[3]);
        changes
    }

    #[test]
    fn a_later_run_keeps_the_oldest_before_and_the_newest_after() {
        let both = format!("{MINE}{THEIRS}");
        let more = format!("{both}{MORE}");
        let [mine, both, more] = [MINE, &both, &more].map(Some);
        let theirs = THEIRS.trim();
        for (texts, expected) in [
            (
                [mine, both, both, more],
                Some((Difference::Changed, vec![theirs, MORE.trim()])),
            ),
            (
                [None, mine, mine, both],
                Some((Difference::New, vec![MINE.trim(), theirs])),
            ),
            // The second run doesn't touch it.
            (
                [mine, both, both, both],
                Some((Difference::Changed, vec![theirs])),
            ),
            (
                [mine, both, both, None],
                Some((Difference::Deleted, vec![])),
            ),
            // Back as it was, by the second run or by me.
            ([mine, both, both, mine], None),
            ([None, mine, mine, None], None),
            ([mine, both, mine, mine], None),
            ([mine, None, None, mine], None),
            // I took their key out, and it is back.
            (
                [mine, both, mine, both],
                Some((Difference::Changed, vec![theirs])),
            ),
        ] {
            let changes = two_runs(texts);
            let row = |(difference, lines)| ("authorized_keys".to_string(), difference, lines);
            let expected: Vec<_> = expected.into_iter().map(row).collect();
            assert_eq!(told(&changes), expected, "{texts:?}");
            if let Some(change) = changes.files.first() {
                let size = |state: &Option<State>| state.as_ref().map(|s| s.size as usize);
                assert_eq!(size(&change.before), texts[0].map(str::len));
                assert_eq!(size(&change.after), texts[3].map(str::len));
            }
        }
    }

    #[test]
    fn a_later_run_counts_the_other_lines_that_are_still_there() {
        let texts = [
            MINE.to_string(),
            format!("{MINE}# 1\n# 2\n"),
            // I took one out.
            format!("{MINE}# 2\n"),
            format!("{MINE}# 2\n# 3\n"),
        ];
        let changes = two_runs(texts.each_ref().map(|text| Some(text.as_str())));
        assert_eq!(changes.files[0].other_lines, 2);
    }

    #[test]
    fn a_later_run_that_cannot_look_forgets_nothing() {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        let before = see(&pc);
        pc.write(KEYS, &format!("{MINE}{THEIRS}"));
        let mut changes = compare(&before, &see(&pc));
        let first = changes.files.clone();
        let folder = pc.path("home/.ssh");
        set_readable(&folder, false);
        let unseen = see(&pc);
        set_readable(&folder, true);
        changes.merge(compare(&unseen, &unseen), &unseen);
        assert_eq!((changes.files, changes.not_checked), (first, vec![folder]));
    }

    #[test]
    fn a_removal_names_what_is_left() {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        let before = see(&pc);
        pc.write(KEYS, &format!("{MINE}{THEIRS}{MORE}"));
        let change = compare(&before, &see(&pc)).files.remove(0);
        // I took out one of the two, and added one of my own.
        pc.write(
            KEYS,
            &format!("{MINE}{THEIRS}{}", MORE.replace("More", "Late")),
        );
        let new = |lines: &[&str]| New {
            keys: lines.iter().map(|line| line.trim().to_string()).collect(),
            others: 0,
            unread: false,
        };
        assert_eq!(
            change.left(&see(&pc)),
            Some((Difference::Changed, new(&[THEIRS])))
        );
        write_at(&pc, KEYS, MINE, 1000);
        assert_eq!(change.left(&see(&pc)), None);
        fs::remove_file(pc.path(KEYS)).unwrap();
        assert_eq!(
            change.left(&see(&pc)),
            Some((Difference::Deleted, new(&[])))
        );
        set_readable(&pc.path("home/.ssh"), false);
        let unseen = change.left(&see(&pc));
        set_readable(&pc.path("home/.ssh"), true);
        assert_eq!(unseen, Some((Difference::Unknown, new(&[]))));
    }
}

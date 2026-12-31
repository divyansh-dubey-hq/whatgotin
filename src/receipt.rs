//! Receipts: the saved record of what one install added or changed.
use crate::changes::{Changes, hash};
use crate::control::Sign;
use crate::held::Folder;
use crate::places::{APP, is_link, path_key, same_path};
use crate::secrets::{HIDDEN, hide, hide_bytes, is_secret_name};
use crate::system::{ItemKind, SystemItem, this_computer};
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub format: u32,
    pub name: String,
    /// Who installed it, such as "Claude Code". Missing if you did, and in older receipts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    pub commands: Vec<String>,
    /// Where they ran, and the scripts that they were in. Missing in older receipts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ran: Vec<Ran>,
    pub started_ms: i64,
    pub finished_ms: i64,
    /// Missing if the installer was stopped before it could finish.
    pub exit_code: Option<i32>,
    pub complete: bool,
    /// The number of each recording in here, so that none is added twice. Old receipts have none.
    #[serde(default)]
    pub recordings: Vec<u64>,
    /// What could take control of this computer and wasn't there before. Missing in older receipts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signs: Vec<Sign>,
    /// What starts by itself since then, if we couldn't tell what it runs. Missing in older receipts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unclear: Vec<String>,
    /// How many more there are that you trust. Only for showing it.
    #[serde(skip)]
    pub trusted: usize,
    pub changes: Changes,
}

/// Where a command ran, and what it ran.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ran {
    pub folder: Option<PathBuf>,
    /// The scripts with an install in them.
    #[serde(default)]
    pub scripts: Vec<PathBuf>,
}

impl Receipt {
    /// The same without passwords and keys. Only for showing: a removal needs the real text.
    pub fn hidden(&self) -> Receipt {
        let mut shown = self.clone();
        for command in &mut shown.commands {
            *command = hide(command);
        }
        let changes = &mut shown.changes;
        for edit in changes.settings.iter_mut().flat_map(|s| &mut s.edits) {
            edit.added = hide_bytes(&edit.added);
            edit.lost = hide_bytes(&edit.lost);
        }
        changes.ssh = changes.ssh.hidden();
        for command in &mut changes.agent.new {
            command.line = hide(&command.line);
        }
        for line in changes.ssh.files.iter_mut().flat_map(|f| &mut f.new_lines) {
            *line = hide(line);
        }
        let hide_value = |item: &SystemItem, value: &str| match item.kind {
            ItemKind::EnvVar(_) if is_secret_name(&item.id) => HIDDEN.to_string(),
            _ => hide(value),
        };
        for change in &mut changes.items_changed {
            change.before = hide_value(&change.item, &change.before);
            change.item.value = hide_value(&change.item, &change.item.value);
        }
        let items = changes.items_added.iter_mut();
        let items = items.chain(&mut changes.items_unsure);
        for item in items.chain(&mut changes.items_removed) {
            item.value = hide_value(item, &item.value);
            // A job of cron has its whole command in the name.
            if item.kind == ItemKind::ScheduledTask {
                item.id = hide(&item.id);
            }
        }
        shown
    }
}

/// Keeps each receipt in `dir/receipts/<name>`, next to backups of the files it changed.
pub struct Store {
    pub dir: PathBuf,
}

impl Store {
    pub fn folder(&self, name: &str) -> PathBuf {
        self.dir.join("receipts").join(name)
    }

    /// We never make links in our folder. One from someone else could lead us to files that we must
    /// not change. Asked before everything we do in there.
    pub fn refuse_links(&self) -> anyhow::Result<()> {
        // You may keep the whole folder on another disk, but an administrator can't trust that.
        if is_link(&self.dir) && this_computer().is_admin() {
            bail!(
                "{} is a link, which could lead to files of the system. With admin rights, {APP} \
                 only works with a real folder",
                self.dir.display()
            );
        }
        for part in [
            "receipts",
            "removed",
            "pending",
            "recording.lock",
            "trusted.json",
        ] {
            refuse_link(&self.dir.join(part))?;
        }
        Ok(())
    }

    /// The same for everything we keep about one install.
    pub fn refuse_links_of(&self, name: &str) -> anyhow::Result<()> {
        check_name(name)?;
        self.refuse_links()?;
        let folder = self.folder(name);
        let backup = self.backup_dir(name);
        for path in [&folder, &folder.join("receipt.json"), &backup] {
            refuse_link(path)?;
        }
        let mut saved = fs::read_dir(backup).into_iter().flatten().flatten();
        saved.try_for_each(|file| refuse_link(&file.path()))
    }

    /// Our folder, which can't be swapped from here on. Makes it if it isn't there. Settings files
    /// can hold passwords, so other users of this computer shouldn't see the copies in there. On
    /// Windows it is already private.
    pub fn hold(&self) -> anyhow::Result<Folder> {
        self.refuse_links()?;
        let held = match this_computer().is_admin() {
            true => Folder::open_no_link(&self.dir),
            false => Folder::open(&self.dir, |_| true),
        };
        let folder = match held {
            Err(e) if e.kind() == ErrorKind::NotFound => Folder::make_ours(&self.dir)
                .with_context(|| format!("can't create {}", self.dir.display()))?,
            found => found.with_context(|| format!("can't open {}", self.dir.display()))?,
        };
        #[cfg(unix)]
        folder.make_private()?;
        Ok(folder)
    }

    /// The folder with the backups of one install, held in the same way.
    pub fn hold_backups(&self, name: &str) -> anyhow::Result<Folder> {
        self.refuse_links_of(name)?;
        let receipt = self.hold()?.folder("receipts")?.folder(name)?;
        Ok(receipt.folder("backup")?)
    }

    /// `originals` are settings files as they were before the install.
    pub fn save(&self, r: &Receipt, originals: &BTreeMap<PathBuf, Vec<u8>>) -> anyhow::Result<()> {
        check_name(&r.name)?;
        self.refuse_links_of(&r.name)?;
        if self.is_half_saved(&r.name) {
            // Those backups may be from an earlier install, and this one needs its own.
            self.archive(&r.name)?;
        }
        let folder = self.hold()?.folder("receipts")?.folder(&r.name)?;
        let backup = folder.folder("backup")?;
        for (path, text) in originals {
            // An older backup is from before the first install, so it is the one to keep. Unless
            // a removal has put it back already, and the receipt is about a newer text.
            if let Some(old) = self.original(&r.name, path)? {
                let meant = Some(hash(text));
                let mut edits = r.changes.settings.iter();
                let is_newer = edits.any(|e| e.path == *path && e.before_hash == meant);
                if !is_newer || old == *text {
                    continue;
                }
                self.keep_copy(&r.name, path, &old)?;
            }
            backup.write_whole(&backup_name(path), text)?;
        }
        // Always last, because this is what makes it a receipt.
        folder.write_whole("receipt.json", &serde_json::to_vec(r)?)
    }

    /// Whether we were stopped while saving this, so that it never became a receipt.
    /// A folder that we can't look into counts as a receipt, because it may well be one.
    fn is_half_saved(&self, name: &str) -> bool {
        let folder = self.folder(name);
        let receipt = fs::symlink_metadata(folder.join("receipt.json"));
        fs::read_dir(folder).is_ok() && receipt.is_err_and(|e| e.kind() == ErrorKind::NotFound)
    }

    pub fn has(&self, name: &str) -> anyhow::Result<bool> {
        self.refuse_links_of(name)?;
        let receipt = fs::symlink_metadata(self.folder(name).join("receipt.json"));
        Ok(!receipt.is_err_and(|e| e.kind() == ErrorKind::NotFound))
    }

    /// The receipt of an install that brought something with this name.
    fn with_a_part_called(&self, name: &str) -> Option<String> {
        let is_it = |path: &Path| {
            let part = path.file_name().unwrap_or_default().to_string_lossy();
            part.trim_start_matches('.').eq_ignore_ascii_case(name)
        };
        let has_it = |other: &String| {
            let receipt = self.load(other);
            receipt.is_ok_and(|r| r.changes.added.iter().any(|tree| is_it(&tree.root)))
        };
        self.names().ok()?.into_iter().find(has_it)
    }

    pub fn load(&self, name: &str) -> anyhow::Result<Receipt> {
        self.refuse_links_of(name)?;
        let text = match fs::read(self.folder(name).join("receipt.json")) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if let Some(other) = self.with_a_part_called(name) {
                    bail!(
                        "there is no receipt called \"{name}\". It is in the receipt \"{other}\", so \
                         use that name instead"
                    );
                }
                bail!(
                    "there is no receipt called \"{name}\", and {APP} only knows installs that it has \
                     recorded. See them all with: {APP} list"
                )
            }
            other => other.with_context(|| format!("can't open the receipt \"{name}\""))?,
        };
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let damaged = || format!("the receipt \"{name}\" is damaged");
        let Format { format } = serde_json::from_slice(&text).with_context(damaged)?;
        if format > FORMAT {
            bail!(
                "the receipt \"{name}\" was saved by a newer version of {APP}. Update {APP} to use it"
            );
        }
        let mut receipt: Receipt = serde_json::from_slice(&text).with_context(damaged)?;
        receipt.name = name.to_string();
        Ok(receipt)
    }

    /// The settings file as it was before the install, if it existed.
    pub fn original(&self, name: &str, path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
        match self.hold_backups(name)?.read(backup_name(path)) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            other => Ok(Some(other?)),
        }
    }

    pub fn names(&self) -> anyhow::Result<Vec<String>> {
        self.refuse_links()?;
        let entries = match fs::read_dir(self.dir.join("receipts")) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            other => other?,
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| check_name(name).is_ok() && !self.is_half_saved(name))
            .collect();
        names.sort();
        Ok(names)
    }

    pub fn backup_dir(&self, name: &str) -> PathBuf {
        self.folder(name).join("backup")
    }

    /// Saves a settings file as it is now, before a removal edits it.
    pub fn keep_copy(&self, name: &str, path: &Path, text: &[u8]) -> anyhow::Result<()> {
        let backup = self.hold_backups(name)?;
        let id = backup_name(path);
        let copies = (1..).map(|n| format!("{id}.before-removal-{n}"));
        backup.write_whole(&free(&backup, copies)?, text)
    }

    /// The name itself, or with a number if it is already used.
    pub fn free_name(&self, name: &str) -> String {
        let numbered = (2..).map(|n| format!("{name}-{n}"));
        std::iter::once(name.to_string())
            .chain(numbered)
            .find(|name| !self.folder(name).exists() || self.is_half_saved(name))
            .unwrap()
    }

    /// Takes a removed install off the list but keeps its record and backups. Returns where.
    pub fn archive(&self, name: &str) -> anyhow::Result<PathBuf> {
        self.refuse_links_of(name)?;
        let data = self.hold()?;
        let removed = data.folder("removed")?;
        let record = free(&removed, (1..).map(|n| format!("{name}-{n}")))?;
        let receipts = data.folder("receipts")?;
        receipts
            .rename(name, &removed, &record)
            .with_context(|| format!("can't take the receipt \"{name}\" off the list"))?;
        Ok(self.dir.join("removed").join(record))
    }

    /// The records of removed installs: the name, and the folder of each record. Without a name,
    /// all of them.
    pub fn removed(&self, name: Option<&str>) -> anyhow::Result<BTreeMap<String, Vec<PathBuf>>> {
        self.refuse_links()?;
        let entries = match fs::read_dir(self.dir.join("removed")) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            other => other?,
        };
        let mut found: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for entry in entries.flatten() {
            if let Some(of) = removed_name(&entry.file_name())
                && name.is_none_or(|name| same_path(name.as_ref(), of.as_ref()))
            {
                refuse_link(&entry.path())?;
                found.entry(of).or_default().push(entry.path());
            }
        }
        Ok(found)
    }

    /// Whether deleting something in our folder can't hit anything else. Elsewhere than on Windows a
    /// folder can always be swapped while it is being deleted.
    pub fn check_may_delete(&self) -> anyhow::Result<()> {
        #[cfg(unix)]
        if this_computer().is_admin() && crate::held::others_can_write(&self.dir) {
            bail!(
                "nothing was deleted, because with admin rights a program could make this delete \
                 files of the system. The records are your own, so run this again without sudo"
            );
        }
        Ok(())
    }

    /// Deletes one of the folders that `removed` found, for good.
    pub fn delete(&self, record: &Path) -> anyhow::Result<()> {
        self.check_may_delete()?;
        let removed = self.dir.join("removed");
        let name = record.file_name().unwrap_or_default();
        if record.parent() != Some(&removed) || removed_name(name).is_none() {
            bail!("{} is not a record of a removed install", record.display());
        }
        let removed = self.hold()?.folder("removed")?;
        refuse_link(record)?;
        // Links inside of it are deleted, not followed.
        fs::remove_dir_all(removed.real()?.join(name))
            .with_context(|| format!("can't delete {}", record.display()))
    }

    pub fn backup_file(&self, name: &str, path: &Path) -> PathBuf {
        self.backup_dir(name).join(backup_name(path))
    }
}

fn backup_name(path: &Path) -> String {
    format!("{:016x}", hash(path_key(path).as_bytes()))
}

/// The name of the install that a folder in `removed` is about. `archive` puts a number at the end.
fn removed_name(folder: &OsStr) -> Option<String> {
    let (name, number) = folder.to_str()?.rsplit_once('-')?;
    let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    (is_number && check_name(name).is_ok()).then(|| name.to_string())
}

/// The first of these names that nothing in the folder has. Lists the folder only once, because
/// another program could have put a lot in there.
fn free(folder: &Folder, mut names: impl Iterator<Item = String>) -> anyhow::Result<String> {
    let used: HashSet<String> = folder
        .names()?
        .iter()
        .map(|name| path_key(name.as_ref()))
        .collect();
    let is_free = |name: &String| !used.contains(&path_key(name.as_ref()));
    names.find(is_free).context("every name is used already")
}

fn refuse_link(path: &Path) -> anyhow::Result<()> {
    if is_link(path) {
        bail!(
            "{} is a link. {APP} never makes links in its own folder, so something else did. \
             Look where it leads, and take it away",
            path.display()
        );
    }
    Ok(())
}

/// A receipt's name is also a folder name and something people type after a command.
pub fn check_name(name: &str) -> anyhow::Result<()> {
    let ok = |c: char| c.is_alphanumeric() || "-_.+@".contains(c);
    let stem = name.split('.').next().unwrap_or_default().to_lowercase();
    // Windows keeps these for devices, whatever comes after the dot.
    let device = ["con", "prn", "aux", "nul"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")));
    let bad_ends = name.starts_with(['.', '-']) || name.ends_with('.');
    if name.is_empty() || name.len() > 100 || device || bad_ends || !name.chars().all(ok) {
        bail!("\"{name}\" can't be used as a name. Use letters, numbers, dashes and dots");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::{AddedTree, Edit, SettingsEdit};
    use crate::snapshot::{Entry, Kind};
    use crate::test_support::link_dir;

    fn receipt(name: &str, started_ms: i64) -> Receipt {
        let file = Entry {
            kind: Kind::File,
            size: 7,
            modified_ms: 5,
        };
        Receipt {
            format: FORMAT,
            name: name.into(),
            by: None,
            commands: vec!["install demo".into()],
            started_ms,
            finished_ms: started_ms + 10,
            exit_code: Some(0),
            complete: true,
            recordings: vec![u64::MAX],
            ran: Vec::new(),
            signs: Vec::new(),
            unclear: Vec::new(),
            trusted: 0,
            changes: Changes {
                added: vec![AddedTree {
                    root: "/x/é".into(),
                    entries: vec![("/x/é".into(), file)],
                    bytes: 7,
                }],
                settings: vec![SettingsEdit {
                    path: "/x/.bashrc".into(),
                    before_hash: Some(1),
                    edits: vec![Edit {
                        added: b"A\n".to_vec(),
                        lost: Vec::new(),
                    }],
                    after_hash: Some(u64::MAX),
                }],
                ..Changes::default()
            },
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            dir: dir.path().join("data"),
        };
        (dir, store)
    }

    #[test]
    fn saves_and_loads_the_same_receipt() {
        let (_dir, store) = store();
        let saved = receipt("demo", 1);
        let bashrc = PathBuf::from("/x/.bashrc");
        let originals = BTreeMap::from([(bashrc.clone(), vec![0xff, 0, 1])]);
        store.save(&saved, &originals).unwrap();
        assert_eq!(store.load("demo").unwrap(), saved);
        assert_eq!(
            store.original("demo", &bashrc).unwrap(),
            Some(vec![0xff, 0, 1])
        );
        assert_eq!(
            store.original("demo", Path::new("/x/.zshrc")).unwrap(),
            None
        );
    }

    #[test]
    fn a_receipt_from_before_unsure_items_still_loads() {
        let (_dir, store) = store();
        let saved = receipt("demo", 1);
        store.save(&saved, &BTreeMap::new()).unwrap();
        let file = store.folder("demo").join("receipt.json");
        let mut json: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let changes = json["changes"].as_object_mut().unwrap();
        assert!(changes.remove("items_unsure").is_some());
        fs::write(&file, json.to_string()).unwrap();
        assert_eq!(store.load("demo").unwrap(), saved);
    }

    #[test]
    fn passwords_in_unsure_items_are_hidden_too() {
        let mut r = receipt("demo", 1);
        r.changes.items_unsure = vec![SystemItem {
            kind: ItemKind::RegistryKey,
            id: r"HKCU\Software\Classes\other".into(),
            value: "x.exe --token my-key".into(),
        }];
        let value = &r.hidden().changes.items_unsure[0].value;
        assert_eq!(*value, format!("x.exe --token {HIDDEN}"));
    }

    #[test]
    fn saving_again_keeps_the_oldest_backup() {
        let (_dir, store) = store();
        let path = PathBuf::from("/x/.bashrc");
        for text in ["first", "second"] {
            let originals = BTreeMap::from([(path.clone(), text.into())]);
            store.save(&receipt("demo", 1), &originals).unwrap();
        }
        assert_eq!(
            store.original("demo", &path).unwrap(),
            Some(b"first".to_vec())
        );
    }

    /// A removal put the first text back, and I changed the file before an update of the tool.
    #[test]
    fn the_backup_is_the_text_that_the_receipt_is_about() {
        let (_dir, store) = store();
        let path = PathBuf::from("/x/.bashrc");
        for text in ["first", "second"] {
            let mut receipt = receipt("demo", 1);
            receipt.changes.settings[0].before_hash = Some(hash(text.as_bytes()));
            let originals = BTreeMap::from([(path.clone(), text.into())]);
            store.save(&receipt, &originals).unwrap();
            let saved = store.original("demo", &path).unwrap();
            assert_eq!(saved, Some(text.into()));
        }
        // The first one isn't lost either.
        let files = fs::read_dir(store.backup_dir("demo")).unwrap().flatten();
        let texts: Vec<_> = files.map(|f| fs::read(f.path()).unwrap()).collect();
        assert!(texts.contains(&b"first".to_vec()), "{texts:?}");
    }

    #[test]
    fn a_file_is_written_here_and_not_where_a_link_leads() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        fs::create_dir(path("elsewhere")).unwrap();
        fs::write(path("elsewhere/file"), "other").unwrap();
        let mut plant: Vec<fn(&Path, &Path)> = vec![link_dir, |_, new| {
            fs::write(new, "half of it").unwrap();
        }];
        #[cfg(unix)]
        plant.push(|elsewhere, new| {
            std::os::unix::fs::symlink(elsewhere.join("file"), new).unwrap();
        });
        plant.push(|_, _| ());
        for plant in plant {
            plant(&path("elsewhere"), &path("receipt.json.new"));
            let folder = Folder::unheld(dir.path()).unwrap();
            folder.write_whole("receipt.json", b"mine").unwrap();
            assert_eq!(fs::read(path("receipt.json")).unwrap(), b"mine");
            assert_eq!(fs::read(path("elsewhere/file")).unwrap(), b"other");
            assert!(fs::symlink_metadata(path("receipt.json.new")).is_err());
            assert!(!is_link(&path("receipt.json")));
            fs::remove_file(path("receipt.json")).unwrap();
        }
    }

    #[test]
    fn rejects_names_with_slashes_or_dots_only() {
        for bad in [
            "", ".", "..", "a/b", r"a\b", "../x", ".hidden", "-x", "a b", "a:b", "x.", "con",
            "NUL.txt",
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
            assert!(store().1.load(bad).is_err(), "{bad:?}");
            assert!(
                store().1.save(&receipt(bad, 1), &BTreeMap::new()).is_err(),
                "{bad:?}"
            );
            assert!(store().1.archive(bad).is_err(), "{bad:?}");
        }
        for good in ["nvm", "node-22.1", "g++", "python_3", "café", "console"] {
            assert!(check_name(good).is_ok(), "{good:?}");
        }
    }

    #[test]
    fn newer_format_gives_a_clear_error() {
        let (_dir, store) = store();
        store.save(&receipt("demo", 1), &BTreeMap::new()).unwrap();
        fs::write(
            store.folder("demo").join("receipt.json"),
            r#"{"format":2,"anything":[]}"#,
        )
        .unwrap();
        let error = store.load("demo").unwrap_err().to_string();
        assert!(
            error.contains("newer version") && error.contains("Update"),
            "{error}"
        );
    }

    #[test]
    fn a_used_name_gets_a_number() {
        let (_dir, store) = store();
        assert_eq!(store.free_name("demo"), "demo");
        for name in ["demo", "demo-2"] {
            assert_eq!(store.free_name("demo"), name);
            store.save(&receipt(name, 1), &BTreeMap::new()).unwrap();
        }
        assert_eq!(store.free_name("demo"), "demo-3");
    }

    #[test]
    fn a_half_saved_receipt_is_moved_away_when_its_name_is_used() {
        let (_dir, store) = store();
        let path = PathBuf::from("/x/.bashrc");
        let old = store.backup_file("demo", &path);
        fs::create_dir_all(store.backup_dir("demo")).unwrap();
        fs::write(&old, "from an earlier install").unwrap();
        assert!(store.names().unwrap().is_empty());
        assert_eq!(store.free_name("demo"), "demo");

        let originals = BTreeMap::from([(path.clone(), b"right before this one".to_vec())]);
        store.save(&receipt("demo", 1), &originals).unwrap();
        assert_eq!(store.names().unwrap(), ["demo"]);
        assert_eq!(
            store.original("demo", &path).unwrap(),
            Some(b"right before this one".to_vec())
        );
        let kept = store.dir.join("removed/demo-1/backup");
        assert_eq!(
            fs::read(kept.join(old.file_name().unwrap())).unwrap(),
            b"from an earlier install"
        );
    }

    /// It may well be a whole receipt, for example one that a `sudo` run saved.
    #[test]
    #[cfg(unix)]
    fn a_folder_we_cannot_look_into_counts_as_a_receipt() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (dir, store) = store();
        store.save(&receipt("demo", 1), &BTreeMap::new()).unwrap();
        symlink(dir.path().join("unplugged"), store.folder("link")).unwrap();
        for mode in [0o000, 0o444, 0o111] {
            let set = |mode| {
                let mode = fs::Permissions::from_mode(mode);
                fs::set_permissions(store.folder("demo"), mode).unwrap();
            };
            set(mode);
            let (names, free) = (store.names().unwrap(), store.free_name("demo"));
            set(0o755);
            assert_eq!(names, ["demo", "link"], "{mode:o}");
            assert_eq!(free, "demo-2", "{mode:o}");
        }
    }

    #[test]
    fn missing_receipt_gives_a_clear_error() {
        let error = store().1.load("nope").unwrap_err().to_string();
        assert!(error.contains(r#"no receipt called "nope""#), "{error}");
    }

    #[test]
    fn lists_every_name_even_of_a_damaged_receipt() {
        let (_dir, store) = store();
        assert!(store.names().unwrap().is_empty());
        for name in ["b", "a"] {
            store.save(&receipt(name, 1), &BTreeMap::new()).unwrap();
        }
        fs::write(store.folder("a").join("receipt.json"), "{").unwrap();
        assert_eq!(store.names().unwrap(), ["a", "b"]);
        let error = store.load("a").unwrap_err().to_string();
        assert!(error.contains("damaged"), "{error}");
    }

    #[test]
    fn a_receipt_cannot_choose_its_own_name() {
        let (_dir, store) = store();
        store.save(&receipt("demo", 1), &BTreeMap::new()).unwrap();
        let file = store.folder("demo").join("receipt.json");
        let text = fs::read_to_string(&file)
            .unwrap()
            .replace(r#""demo""#, r#""../../x""#);
        fs::write(file, text).unwrap();
        assert_eq!(store.load("demo").unwrap().name, "demo");
    }

    #[test]
    fn archive_keeps_the_backup_but_leaves_the_list() {
        let (dir, store) = store();
        let originals = BTreeMap::from([(PathBuf::from("/x/.bashrc"), b"old".to_vec())]);
        for _ in 0..2 {
            store.save(&receipt("demo", 1), &originals).unwrap();
            store.archive("demo").unwrap();
        }
        assert!(store.names().unwrap().is_empty() && store.load("demo").is_err());
        let kept = fs::read_dir(dir.path().join("data/removed"))
            .unwrap()
            .count();
        assert_eq!(kept, 2);
    }

    /// Another program does this all the time, and hopes that we look away for a moment.
    #[test]
    fn nothing_of_ours_goes_where_a_sudden_link_leads() {
        for swapped in [
            "receipts",
            "removed",
            "receipts/demo",
            "receipts/demo/backup",
        ] {
            let (dir, store) = store();
            let elsewhere = dir.path().join("elsewhere");
            fs::create_dir_all(elsewhere.join("demo-1")).unwrap();
            fs::write(elsewhere.join("demo-1").join("theirs"), "1").unwrap();
            let folder: PathBuf = store.dir.join(swapped).components().collect();
            let (away, link) = (dir.path().join("away"), dir.path().join("link"));
            let bashrc = PathBuf::from("/x/.bashrc");
            let originals = BTreeMap::from([(bashrc.clone(), b"old".to_vec())]);
            let is_done = std::sync::atomic::AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while !is_done.load(std::sync::atomic::Ordering::SeqCst) {
                        if !is_link(&link) {
                            // Our folder may be here now, and still get a new file while it goes.
                            let _ = fs::remove_dir_all(&link);
                            if fs::symlink_metadata(&link).is_ok() {
                                continue;
                            }
                            link_dir(&elsewhere, &link);
                        }
                        let _ = fs::remove_dir_all(&away);
                        let _ = fs::rename(&folder, &away);
                        let _ = fs::rename(&link, &folder);
                        let _ = fs::rename(&folder, &link);
                        let _ = fs::rename(&away, &folder);
                    }
                });
                // Most of these fail, and that is fine.
                for _ in 0..20 {
                    let _ = store.save(&receipt("demo", 1), &originals);
                    let _ = store.keep_copy("demo", &bashrc, b"now");
                    let _ = store.archive("demo");
                    // Elsewhere, `forget` refuses if this could matter.
                    #[cfg(windows)]
                    let _ = store.delete(&store.dir.join("removed").join("demo-1"));
                }
                is_done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            let names = |folder: &Path| -> Vec<_> {
                let items = fs::read_dir(folder).unwrap().flatten();
                items.map(|item| item.file_name()).collect()
            };
            assert_eq!(names(&elsewhere), ["demo-1"], "{swapped}");
            assert_eq!(names(&elsewhere.join("demo-1")), ["theirs"], "{swapped}");
        }
    }

    #[test]
    fn a_link_in_our_folder_stops_everything_that_we_do_in_there() {
        for linked in ["receipts", "removed", "receipts/demo/backup"] {
            let (dir, store) = store();
            let bashrc = Path::new("/x/.bashrc");
            let originals = BTreeMap::from([(bashrc.to_path_buf(), b"old".to_vec())]);
            for name in ["gone", "demo"] {
                store.save(&receipt(name, 1), &originals).unwrap();
            }
            let record = store.archive("gone").unwrap();
            let folder: PathBuf = store.dir.join(linked).components().collect();
            let elsewhere = dir.path().join("elsewhere");
            fs::rename(&folder, &elsewhere).unwrap();
            link_dir(&elsewhere, &folder);
            let mut errors = vec![
                store.keep_copy("demo", bashrc, b"now").unwrap_err(),
                store.archive("demo").unwrap_err(),
                store.original("demo", bashrc).unwrap_err(),
                store.save(&receipt("demo", 2), &originals).unwrap_err(),
            ];
            if linked != "receipts/demo/backup" {
                errors.push(store.delete(&record).unwrap_err());
            }
            for error in errors {
                assert!(format!("{error:#}").contains("is a link"), "{error:#}");
            }
            fs::remove_dir(&folder)
                .or_else(|_| fs::remove_file(&folder))
                .unwrap();
            fs::rename(&elsewhere, &folder).unwrap();
            assert_eq!(store.load("demo").unwrap(), receipt("demo", 1), "{linked}");
            assert_eq!(fs::read_dir(store.backup_dir("demo")).unwrap().count(), 1);
            assert!(record.join("receipt.json").exists());
        }
    }

    /// `forget` deletes for good, so it only touches what `archive` has put there.
    #[test]
    fn only_records_of_removed_installs_are_deleted() {
        let (_dir, store) = store();
        for name in ["demo", "node-22"] {
            store.save(&receipt(name, 1), &BTreeMap::new()).unwrap();
        }
        store.archive("node-22").unwrap();
        let removed = store.dir.join("removed");
        let not_ours = ["my-notes", "notes", "demo-", "demo-1x", "-1"];
        for name in not_ours {
            fs::create_dir(removed.join(name)).unwrap();
        }
        let found = store.removed(None).unwrap();
        let record = removed.join("node-22-1");
        assert_eq!(
            found,
            BTreeMap::from([("node-22".into(), vec![record.clone()])])
        );
        let mut others: Vec<PathBuf> = not_ours.iter().map(|name| removed.join(name)).collect();
        others.push(store.folder("node-22"));
        others.push(store.folder("demo"));
        others.push(removed.join("node-22-1").join(".."));
        for other in others {
            assert!(store.delete(&other).is_err(), "{other:?}");
        }
        for name in not_ours {
            assert!(removed.join(name).exists(), "{name}");
        }
        assert_eq!(store.names().unwrap(), ["demo"]);
        store.delete(&record).unwrap();
        assert!(!record.exists());
    }

    #[test]
    fn every_copy_before_a_removal_is_kept() {
        let (_dir, store) = store();
        let path = Path::new("/x/.bashrc");
        store.save(&receipt("demo", 1), &BTreeMap::new()).unwrap();
        for text in ["1", "2", "3"] {
            store.keep_copy("demo", path, text.as_bytes()).unwrap();
        }
        let copy = |n: u32| {
            let extension = format!("before-removal-{n}");
            fs::read_to_string(store.backup_file("demo", path).with_extension(extension)).unwrap()
        };
        assert_eq!([1, 2, 3].map(copy), ["1", "2", "3"]);
    }

    /// Runs itself again with `sudo`, which GitHub allows without a password.
    #[test]
    #[cfg(unix)]
    #[ignore = "uses sudo, so it only runs on GitHub"]
    fn with_sudo_our_folder_belongs_to_the_user() {
        use std::os::unix::fs::MetadataExt;
        crate::test_support::only_on_github();
        let path = PathBuf::from("/x/.bashrc");
        if let Some(dir) = std::env::var_os("KEEP_IN") {
            let store = Store { dir: dir.into() };
            let originals = BTreeMap::from([(path.clone(), b"old".to_vec())]);
            store.save(&receipt("gone", 1), &originals).unwrap();
            store.archive("gone").unwrap();
            store.save(&receipt("demo", 1), &originals).unwrap();
            return store.keep_copy("demo", &path, b"now").unwrap();
        }
        let home = tempfile::tempdir().unwrap();
        let again_with_sudo = |dir: &Path| {
            let done = std::process::Command::new("sudo")
                .arg("env")
                .args(crate::test_support::GITHUB.map(|(name, value)| format!("{name}={value}")))
                .arg(format!("HOME={}", home.path().display()))
                .arg(format!("KEEP_IN={}", dir.display()))
                .arg(std::env::current_exe().unwrap())
                .args(["--ignored", "with_sudo_our_folder_belongs_to_the_user"])
                .output();
            done.unwrap()
        };
        let share = home.path().join(".local").join("share");
        let done = again_with_sudo(&share.join("data"));
        assert!(done.status.success(), "{done:?}");
        let me = fs::metadata(home.path()).unwrap().uid();
        let mut folders = vec![home.path().to_path_buf()];
        let mut files = 0;
        while let Some(folder) = folders.pop() {
            for item in fs::read_dir(folder).unwrap().flatten() {
                let data = item.metadata().unwrap();
                assert_eq!(data.uid(), me, "{item:?}");
                assert_eq!(data.mode() & 0o077, 0, "{item:?}");
                match data.is_dir() {
                    true => folders.push(item.path()),
                    false => files += 1,
                }
            }
        }
        assert_eq!(files, 5);
        // Any program could have made this a link to a folder of the system.
        link_dir("/etc".as_ref(), &home.path().join("link"));
        let done = again_with_sudo(&home.path().join("link").join("whatgotin-test"));
        assert!(!done.status.success(), "{done:?}");
        assert!(!Path::new("/etc/whatgotin-test").exists());
    }

    #[test]
    #[cfg(unix)]
    fn other_users_cannot_read_receipts() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        store.save(&receipt("demo", 1), &BTreeMap::new()).unwrap();
        assert_eq!(
            fs::metadata(&store.dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

//! A pretend computer for tests, kept in a JSON file.
use super::{
    Commands, ItemKind, Protection, Scope, Signature, StillNeeded, System, SystemItem, SystemState,
};
use super::{has_whole_path, is_in_key, only_known_keys, same_entry, split_command};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    state: SystemState,
    /// Admin rights are missing only when a test asks for that.
    #[serde(default)]
    not_admin: bool,
    #[serde(default)]
    packages: BTreeMap<String, FakePackage>,
    /// Registry keys that are too deep for `read`.
    #[serde(default)]
    deep_keys: BTreeSet<String>,
    /// Who signed these programs, or nobody. For all others that can't be told.
    #[serde(default)]
    signed: BTreeMap<PathBuf, Option<String>>,
    #[serde(default)]
    protection: Vec<Protection>,
    #[serde(default)]
    hides_protection: bool,
    /// What the scheduled tasks run.
    #[serde(default)]
    tasks: Commands,
    #[serde(default)]
    hides_tasks: bool,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct FakePackage {
    pub files: Vec<PathBuf>,
    pub settings: Vec<PathBuf>,
    /// Another program uses it, so it can't be removed.
    pub needed: bool,
}

pub struct FakeSystem {
    pub file: PathBuf,
}

impl FakeSystem {
    pub fn new(file: PathBuf) -> FakeSystem {
        FakeSystem { file }
    }

    pub fn write(&self, state: &SystemState) -> anyhow::Result<()> {
        let mut saved = self.load()?;
        saved.state = state.clone();
        self.save(&saved)
    }

    pub fn set_admin(&self, admin: bool) -> anyhow::Result<()> {
        let mut saved = self.load()?;
        saved.not_admin = !admin;
        self.save(&saved)
    }

    pub fn describe_package(&self, id: &str, package: FakePackage) -> anyhow::Result<()> {
        let mut saved = self.load()?;
        saved.packages.insert(id.into(), package);
        self.save(&saved)
    }

    pub fn set_deep_keys(&self, keys: &[&str]) -> anyhow::Result<()> {
        let mut saved = self.load()?;
        saved.deep_keys = keys.iter().map(|key| key.to_string()).collect();
        self.save(&saved)
    }

    pub fn sign(&self, program: &Path, by: Option<&str>) -> anyhow::Result<()> {
        let mut saved = self.load()?;
        saved.signed.insert(program.into(), by.map(str::to_string));
        self.save(&saved)
    }

    /// `None` if nobody can find out.
    pub fn set_protection(&self, events: Option<&[Protection]>) -> anyhow::Result<()> {
        let mut saved = self.load()?;
        saved.hides_protection = events.is_none();
        saved.protection = events.unwrap_or_default().to_vec();
        self.save(&saved)
    }

    /// What each scheduled task runs.
    pub fn set_tasks(&self, tasks: &[(&str, &str)]) -> anyhow::Result<()> {
        let mut saved = self.load()?;
        let mut all = Commands::new();
        for (name, command) in tasks {
            let commands = all.entry(name.to_string()).or_default();
            commands.insert(command.to_string());
        }
        saved.tasks = all;
        self.save(&saved)
    }

    /// Nobody can find out what they run.
    pub fn hide_tasks(&self) -> anyhow::Result<()> {
        let mut saved = self.load()?;
        saved.hides_tasks = true;
        self.save(&saved)
    }

    fn package(&self, item: &SystemItem) -> FakePackage {
        let packages = self.load().map(|s| s.packages).unwrap_or_default();
        packages.get(&item.id).cloned().unwrap_or_default()
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.file.with_file_name(name)
    }

    fn load(&self) -> anyhow::Result<Saved> {
        if !self.file.exists() {
            return Ok(Saved::default());
        }
        Ok(serde_json::from_slice(&fs::read(&self.file)?)?)
    }

    fn save(&self, saved: &Saved) -> anyhow::Result<()> {
        Ok(fs::write(&self.file, serde_json::to_vec_pretty(saved)?)?)
    }
}

impl System for FakeSystem {
    fn read(&self) -> anyhow::Result<SystemState> {
        Ok(self.load()?.state)
    }

    fn is_admin(&self) -> bool {
        self.load().is_ok_and(|s| !s.not_admin)
    }

    fn remove_path_entry(&mut self, scope: Scope, entry: &str) -> anyhow::Result<()> {
        let mut state = self.read()?;
        let last = |same: &dyn Fn(&str) -> bool| {
            let mut entries = state.path.iter();
            entries.rposition(|(s, e)| *s == scope && same(e))
        };
        let at = last(&|e| e == entry)
            .or_else(|| last(&|e| same_entry(e, entry)))
            .ok_or_else(|| anyhow::anyhow!("{entry} is not on the PATH"))?;
        state.path.remove(at);
        self.write(&state)
    }

    fn add_path_entry(&mut self, entry: &str) -> anyhow::Result<()> {
        let mut state = self.read()?;
        state.path.push((Scope::User, entry.into()));
        self.write(&state)
    }

    fn remove_item(&mut self, item: &SystemItem, _backup_dir: &Path) -> anyhow::Result<()> {
        if self.package(item).needed {
            return Err(StillNeeded("required by other".into()).into());
        }
        let mut saved = self.load()?;
        if item.kind == ItemKind::RegistryKey {
            only_known_keys(item, &self.keys_inside(&item.id)?)?;
            saved.deep_keys.retain(|key| !is_in_key(key, &item.id));
        }
        saved.state.items.retain(|i| {
            let goes_along = i.kind == ItemKind::RegistryKey && is_in_key(&i.id, &item.id);
            i.kind != item.kind || i.id != item.id && !goes_along
        });
        self.save(&saved)
    }

    fn keys_inside(&self, key: &str) -> anyhow::Result<Vec<String>> {
        let saved = self.load()?;
        let items = saved.state.items.into_iter();
        let keys = items.filter(|item| item.kind == ItemKind::RegistryKey);
        let all = keys.map(|item| item.id).chain(saved.deep_keys);
        let mut inside: Vec<String> = all.filter(|id| is_in_key(id, key)).collect();
        inside.sort();
        Ok(inside)
    }

    /// Looks in the folder `windows` next to the file, and then on the PATH. A command that names
    /// a folder is always right.
    fn find_uninstaller(&self, program: &str) -> Option<PathBuf> {
        if has_whole_path(program) {
            return Some(program.into());
        }
        let path = self.read().ok()?.path;
        let folders = path.into_iter().map(|(_, folder)| folder.into());
        let mut folders = [self.folder("windows")].into_iter().chain(folders);
        folders.find_map(|folder| Some(folder.join(program)).filter(|file| file.is_file()))
    }

    fn is_from_an_admin(&self, program: &Path) -> bool {
        ["windows", "programs"]
            .iter()
            .any(|name| program.starts_with(self.folder(name)))
    }

    /// Writes down what it was asked to start.
    fn run_uninstaller(&mut self, command: &str) -> anyhow::Result<i32> {
        fs::write(self.folder("started"), command)?;
        if command.contains("cancelled") {
            return Ok(1);
        }
        let mut state = self.read()?;
        let (file, rest) = split_command(command);
        let is_it = |registered: String| {
            let (name, its_rest) = split_command(&registered);
            Path::new(&file).ends_with(name) && its_rest == rest
        };
        state
            .items
            .retain(|item| !item.uninstall_command().is_some_and(is_it));
        self.write(&state)?;
        Ok(0)
    }

    fn signature(&self, program: &Path) -> Signature {
        let signed = self.load().map(|saved| saved.signed).unwrap_or_default();
        match signed.get(program) {
            Some(Some(name)) => Signature::By(name.clone()),
            Some(None) => Signature::Nobody,
            None => Signature::Unknown,
        }
    }

    fn commands_of_tasks(&self) -> Option<Commands> {
        let saved = self.load().ok()?;
        (!saved.hides_tasks).then_some(saved.tasks)
    }

    fn you(&self) -> Vec<String> {
        vec!["root".into(), "you".into()]
    }

    fn protection(&self, _within_ms: i64) -> Option<Vec<Protection>> {
        let saved = self.load().ok()?;
        (!saved.hides_protection).then_some(saved.protection)
    }

    fn package_files(&self, item: &SystemItem) -> Vec<PathBuf> {
        self.package(item).files
    }

    fn package_settings(&self, item: &SystemItem) -> Vec<PathBuf> {
        self.package(item).settings
    }
}

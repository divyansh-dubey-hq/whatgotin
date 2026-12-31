//! Puts this program in its place, so that every terminal finds it. Saves a receipt like any other
//! install, so that `remove` can take it away again.
use crate::changes::{AddedTree, Changes, Own, Snapshot, compare, now_ms};
use crate::held::{self, Folder};
use crate::places::{APP, Places, same_path};
use crate::receipt::{FORMAT, Receipt, Store};
use crate::removal::{ask, ourselves};
use crate::report::{Row, print, size, table, tilde};
use crate::snapshot::{Entry, Kind, modified_ms};
use crate::system::{Scope, System, SystemState, same_entry, sudo};
use anyhow::{Context, bail};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Mac,
    Linux,
}

/// What the terminal says about itself.
#[derive(Debug, Clone)]
pub struct Around {
    pub os: Os,
    pub shell: Option<PathBuf>,
    pub path: Option<OsString>,
    /// Where zsh and the others keep their settings, if someone has moved those.
    pub zsh_folder: Option<PathBuf>,
    pub config_folder: Option<PathBuf>,
    pub is_sudo: bool,
}

impl Around {
    pub fn here() -> Around {
        let folder = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        Around {
            os: if cfg!(windows) {
                Os::Windows
            } else if cfg!(target_os = "macos") {
                Os::Mac
            } else {
                Os::Linux
            },
            shell: folder("SHELL").map(PathBuf::from),
            path: folder("PATH"),
            zsh_folder: folder("ZDOTDIR").map(PathBuf::from),
            config_folder: folder("XDG_CONFIG_HOME").map(PathBuf::from),
            is_sudo: sudo::this_user().is_some(),
        }
    }
}

/// How a new terminal gets to know the program.
#[derive(Debug, Clone, PartialEq)]
enum Way {
    /// It does already.
    Known,
    /// An entry in the PATH that Windows keeps.
    Entry(String),
    /// A line in this settings file of the shell.
    Line(PathBuf, String),
    /// A line, and only the user knows where it goes.
    ByHand(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Found {
    Nothing,
    ThisVersion,
    AnotherVersion,
}

/// `program` is what goes in its place. Returns whether it is set up now.
pub fn set_up(
    program: &[u8],
    yes: bool,
    around: &Around,
    places: &Places,
    system: &mut dyn System,
    store: &Store,
) -> anyhow::Result<bool> {
    let is_admin = system.is_admin();
    if around.os != Os::Windows && around.is_sudo && is_admin {
        bail!("{APP} sets itself up only for you. So run this again without sudo");
    }
    let found = look(program, places)?;
    let way = way(around, places, system)?;
    // Before anything changes, because a damaged one would stop us halfway.
    let earlier = match store.has(APP)? {
        true => Some(store.load(APP)?),
        false => None,
    };
    let rows = rows(found, &way, program, places);
    if rows.is_empty() {
        print(&nothing_to_do(&way))?;
        return Ok(true);
    }
    let intro = match found {
        Found::Nothing => "isn't set up on this computer yet",
        Found::AnotherVersion => "is set up here already, but not this version",
        Found::ThisVersion => "is set up here already, but a new terminal wouldn't find it",
    };
    print(&format!("{APP} {intro}.\n\nThis will:\n{}", table(&rows)))?;
    match yes {
        true => print("\n")?,
        false if ask("Set it up?")? => {}
        false => {
            eprintln!("Nothing was changed.");
            return Ok(false);
        }
    }

    // Our own folder can be in one of these, so look before it is made.
    let missing = missing(&places.program_folder);
    ourselves::clean_up(&store.hold()?);
    let mut record = Record::new(earlier, kept_path(around, system)?, store);
    if found != Found::ThisVersion {
        put(program, places)?;
    }
    // Also if it was there already: it may be in no receipt, for example after `forget`.
    let noted = tree(missing, &places.program()).and_then(|tree| record.add(tree));
    noted.with_context(|| {
        let place = tilde(&places.program(), &places.roots[0]);
        format!("{APP} is in its place now, but that couldn't be noted. It is here: {place}")
    })?;
    match &way {
        // Noted first: something that is noted but wasn't done does no harm in a removal.
        Way::Entry(entry) => {
            record.add_entry(entry, places)?;
            system.add_path_entry(entry)?;
        }
        Way::Line(file, line) => {
            let old = read(file, places, is_admin)?;
            let new = with_line(old.as_deref().unwrap_or_default(), line);
            record.add_line(file, line, old.as_ref(), &new, places)?;
            write(file, old.as_deref(), &new, places, is_admin)?;
        }
        Way::Known | Way::ByHand(_) => {}
    }
    print(&done(&way))?;
    Ok(true)
}

/// Makes sure that the program can go to its place, and also away again.
fn look(program: &[u8], places: &Places) -> anyhow::Result<Found> {
    let target = places.program();
    let name = tilde(&target, &places.roots[0]);
    let found = match fs::symlink_metadata(&target) {
        Err(e) if e.kind() == ErrorKind::NotFound => Found::Nothing,
        Err(e) => return Err(e).with_context(|| format!("can't look at {name}")),
        Ok(data) if !data.is_file() => {
            bail!(
                "{name} isn't a file. Look what it is, and take it away before you run this again"
            )
        }
        Ok(_) => {
            let there = fs::read(&target).with_context(|| format!("can't read {name}"))?;
            match there == program {
                true => Found::ThisVersion,
                false => Found::AnotherVersion,
            }
        }
    };
    if let Err(refusal) = places.may_remove(&target) {
        bail!(
            "{APP} can't be set up in {name}, because {refusal}. A removal couldn't take it away \
             again. So put it in a folder on your PATH yourself"
        );
    }
    Ok(found)
}

fn way(around: &Around, places: &Places, system: &dyn System) -> anyhow::Result<Way> {
    let (folder, home) = (&places.program_folder, &places.roots[0]);
    let separator = if around.os == Os::Windows { ';' } else { ':' };
    let is_fine = |part: Component| match part {
        Component::Normal(name) => name.to_str().is_some_and(|name| !name.contains(separator)),
        _ => true,
    };
    let text = folder.to_str().filter(|_| folder.components().all(is_fine));
    let text = text.with_context(|| {
        let folder = tilde(folder, home);
        format!("{folder} can't be on the PATH, because of a letter in its name")
    })?;
    if around.os == Os::Windows {
        let path = kept_path(around, system)?;
        return Ok(
            match path.iter().any(|(_, entry)| same_entry(entry, text)) {
                true => Way::Known,
                false => Way::Entry(text.into()),
            },
        );
    }
    let path = around.path.iter().flat_map(std::env::split_paths);
    if path.into_iter().any(|entry| same_path(&entry, folder)) {
        return Ok(Way::Known);
    }
    let line = line(shell(around), folder, home);
    let Some(file) = profile(around, home) else {
        return Ok(Way::ByHand(line));
    };
    let there = read(&file, places, system.is_admin());
    Ok(match there {
        Ok(Some(text)) if has_line(&text, &line) => Way::Known,
        Ok(_) => Way::Line(file, line),
        Err(_) => Way::ByHand(line),
    })
}

/// The PATH that the system keeps. Only Windows does, and elsewhere it would take a while to say so.
fn kept_path(around: &Around, system: &dyn System) -> anyhow::Result<Vec<(Scope, String)>> {
    match around.os {
        Os::Windows => Ok(system.read()?.path),
        Os::Mac | Os::Linux => Ok(Vec::new()),
    }
}

fn shell(around: &Around) -> &str {
    let name = around.shell.as_ref().and_then(|shell| shell.file_name());
    name.and_then(|name| name.to_str()).unwrap_or_default()
}

/// The settings file that this shell reads in every new terminal, if we are sure about it.
fn profile(around: &Around, home: &Path) -> Option<PathBuf> {
    let is_at = |folder: &Option<PathBuf>, usual: &Path| {
        folder
            .as_ref()
            .is_none_or(|folder| same_path(folder, usual))
    };
    let config = home.join(".config");
    match shell(around) {
        "zsh" if is_at(&around.zsh_folder, home) => Some(home.join(".zshrc")),
        // On macOS every terminal is a login, and bash then reads the first of these, and no other.
        "bash" if around.os == Os::Mac => {
            let all = [".bash_profile", ".bash_login", ".profile"].map(|name| home.join(name));
            let first = all.iter().find(|file| fs::symlink_metadata(file).is_ok());
            Some(first.unwrap_or(&all[0]).clone())
        }
        "bash" => Some(home.join(".bashrc")),
        "fish" if is_at(&around.config_folder, &config) => {
            let folder = config.join("fish");
            folder.is_dir().then(|| folder.join("config.fish"))
        }
        _ => None,
    }
}

fn line(shell: &str, folder: &Path, home: &Path) -> String {
    let folder = match folder.strip_prefix(home) {
        Ok(rest) => {
            let parts: Vec<_> = rest.iter().map(|part| part.to_string_lossy()).collect();
            format!("$HOME/{}", parts.join("/"))
        }
        Err(_) => folder.to_string_lossy().into_owned(),
    };
    match shell {
        "fish" => format!("set -gx PATH $PATH \"{folder}\""),
        _ => format!("export PATH=\"$PATH:{folder}\""),
    }
}

fn has_line(text: &[u8], line: &str) -> bool {
    let mut lines = text.split(|byte| *byte == b'\n');
    lines.any(|there| there.trim_ascii() == line.as_bytes())
}

fn with_line(text: &[u8], line: &str) -> Vec<u8> {
    let is_whole = text.is_empty() || text.ends_with(b"\n");
    let gap: &[u8] = if is_whole { b"" } else { b"\n" };
    [text, gap, line.as_bytes(), b"\n"].concat()
}

/// Nothing, if there is no such file.
fn read(file: &Path, places: &Places, is_admin: bool) -> anyhow::Result<Option<Vec<u8>>> {
    match held::read_settings(file, places, is_admin) {
        // A link that leads nowhere isn't found either, but there is no writing a new file there.
        Err(e) if e.kind() == ErrorKind::NotFound && fs::symlink_metadata(file).is_err() => {
            Ok(None)
        }
        found => Ok(Some(found?)),
    }
}

fn write(
    file: &Path,
    old: Option<&[u8]>,
    new: &[u8],
    places: &Places,
    is_admin: bool,
) -> anyhow::Result<()> {
    let write = || -> anyhow::Result<()> {
        if old.is_none() {
            let folder = file.parent().context("it is not in a folder")?;
            let is_fine = |real: &Path| !is_admin || places.is_in_its_place(folder, real);
            let folder = Folder::open(folder, is_fine)?;
            let name = file.file_name().context("it has no name")?;
            return Ok(folder.create(name)?.write_all(new)?);
        }
        let mut open = held::open_settings(file, places, is_admin, true)?;
        let mut now = Vec::new();
        open.read_to_end(&mut now)?;
        if Some(&now[..]) != old {
            bail!("it changed a moment ago. Run this again");
        }
        Ok(held::write_over(&mut open, new)?)
    };
    write().with_context(|| format!("can't write {}", tilde(file, &places.roots[0])))
}

/// The folders that have to be made, the highest one first.
fn missing(folder: &Path) -> Vec<PathBuf> {
    let is_missing = |path: &&Path| fs::symlink_metadata(path).is_err();
    let folders = folder.ancestors().take_while(is_missing);
    let mut folders: Vec<PathBuf> = folders.map(Path::to_path_buf).collect();
    folders.reverse();
    folders
}

fn put(program: &[u8], places: &Places) -> anyhow::Result<()> {
    let target = places.program();
    let folder = Folder::open_or_make(&places.program_folder, |path, real| {
        places.is_exactly(path, real)
    });
    let name = target.file_name().context("it has no name")?;
    let name = name.to_string_lossy();
    let written = folder
        .with_context(|| format!("can't open {}", places.program_folder.display()))
        .and_then(|folder| folder.write_program(&name, program));
    if written.is_err() && is_running(&target) {
        bail!(
            "{APP} is still running, maybe in another terminal. Close it, and then run this again"
        );
    }
    written
}

/// Windows doesn't let anyone write to a program that is running. Elsewhere that isn't a problem,
/// because the new one is another file.
fn is_running(program: &Path) -> bool {
    const IN_USE: i32 = 32;
    let open = fs::File::options().write(true).open(program);
    cfg!(windows) && open.is_err_and(|e| e.raw_os_error() == Some(IN_USE))
}

/// The program, and the folders that were made for it.
fn tree(missing: Vec<PathBuf>, program: &Path) -> anyhow::Result<AddedTree> {
    let folder = Entry {
        kind: Kind::Dir,
        size: 0,
        modified_ms: 0,
    };
    let data = fs::symlink_metadata(program)?;
    let file = Entry {
        kind: Kind::File,
        size: data.len(),
        modified_ms: modified_ms(&data),
    };
    let root = missing.first().map_or(program, |highest| highest);
    let root = root.to_path_buf();
    let folders = missing.into_iter().map(|path| (path, folder));
    let entries = folders.chain([(program.to_path_buf(), file)]).collect();
    Ok(AddedTree::new(root, entries))
}

/// The receipt, which is saved again after every step.
struct Record<'a> {
    receipt: Receipt,
    /// The PATH before we change it.
    path: Vec<(Scope, String)>,
    store: &'a Store,
}

impl Record<'_> {
    fn new(earlier: Option<Receipt>, path: Vec<(Scope, String)>, store: &Store) -> Record<'_> {
        let mut receipt = earlier.unwrap_or_else(|| Receipt {
            format: FORMAT,
            name: APP.into(),
            by: None,
            commands: Vec::new(),
            started_ms: now_ms(),
            finished_ms: 0,
            exit_code: Some(0),
            complete: true,
            recordings: Vec::new(),
            ran: Vec::new(),
            signs: Vec::new(),
            unclear: Vec::new(),
            trusted: 0,
            changes: Changes::default(),
        });
        let command = format!("{APP} setup");
        if !receipt.commands.contains(&command) {
            receipt.commands.push(command);
        }
        Record {
            receipt,
            path,
            store,
        }
    }

    fn look(&self) -> Snapshot {
        Snapshot {
            system: SystemState {
                path: self.path.clone(),
                ..SystemState::default()
            },
            ..Snapshot::default()
        }
    }

    fn add(&mut self, tree: AddedTree) -> anyhow::Result<()> {
        let new = Changes {
            added: vec![tree],
            ..Changes::default()
        };
        let look = self.look();
        self.save(new, &look, &look)
    }

    fn add_entry(&mut self, entry: &str, places: &Places) -> anyhow::Result<()> {
        let (before, mut after) = (self.look(), self.look());
        after.system.path.push((Scope::User, entry.into()));
        let new = compare(&before, &after, &Own::default(), places);
        self.save(new, &before, &after)
    }

    fn add_line(
        &mut self,
        file: &Path,
        line: &str,
        old: Option<&Vec<u8>>,
        new: &[u8],
        places: &Places,
    ) -> anyhow::Result<()> {
        // Someone has taken an earlier one out, so there is nothing left of it to undo.
        let settings = &mut self.receipt.changes.settings;
        for edit in settings.iter_mut().filter(|edit| edit.path == file) {
            edit.edits
                .retain(|edit| edit.added.trim_ascii() != line.as_bytes());
        }
        settings.retain(|edit| edit.path != file || !edit.edits.is_empty());

        let (mut before, mut after) = (self.look(), self.look());
        before
            .settings
            .extend(old.map(|text| (file.into(), text.clone())));
        after.settings.insert(file.into(), new.into());
        let new = compare(&before, &after, &Own::default(), places);
        self.save(new, &before, &after)
    }

    fn save(&mut self, new: Changes, before: &Snapshot, after: &Snapshot) -> anyhow::Result<()> {
        let mut first = BTreeMap::new();
        for edit in &self.receipt.changes.settings {
            if let Some(text) = self.store.original(APP, &edit.path)? {
                first.insert(edit.path.clone(), text);
            }
        }
        self.receipt.changes.merge(new, &first, before, after);
        self.receipt.finished_ms = now_ms();
        self.store.save(&self.receipt, &before.settings)
    }
}

fn rows(found: Found, way: &Way, program: &[u8], places: &Places) -> Vec<Row> {
    let home = &places.roots[0];
    let target = tilde(&places.program(), home);
    let mut rows = match found {
        Found::Nothing => {
            let size = size(program.len() as u64);
            vec![("Create", format!("{target}  ({size})"))]
        }
        Found::AnotherVersion => vec![("Replace", format!("{target}  with version {VERSION}"))],
        Found::ThisVersion => Vec::new(),
    };
    match way {
        Way::Entry(_) => {
            let folder = tilde(&places.program_folder, home);
            rows.push(("Add", format!("{folder} to your PATH")));
        }
        Way::Line(file, line) => {
            let is_there = fs::symlink_metadata(file).is_ok();
            let label = if is_there { "Edit" } else { "Create" };
            rows.push((label, tilde(file, home)));
            rows.push(("", format!("+ {line}")));
        }
        Way::Known | Way::ByHand(_) => {}
    }
    rows
}

fn nothing_to_do(way: &Way) -> String {
    match way {
        Way::ByHand(line) => format!("{APP} {VERSION} is already set up.\n{}", by_hand(line)),
        _ => format!("{APP} {VERSION} is already set up. Open a terminal and type: {APP}\n"),
    }
}

fn done(way: &Way) -> String {
    let next = match way {
        Way::ByHand(line) => format!("{APP} is in its place.\n{}", by_hand(line)),
        _ => format!("Done. Open a new terminal and type: {APP}\n"),
    };
    format!("{next}To take it away again: {APP} remove {APP}\n")
}

fn by_hand(line: &str) -> String {
    format!(
        "One thing is left for you, because {APP} doesn't know where your shell keeps its settings.\n\
         Add the folder to your PATH there. In most shells, this line does it:\n\n  {line}\n\n\
         Then open a new terminal and type: {APP}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receipt::Receipt;
    use crate::removal::plan::{RemovalPlan, Step, plan};
    use crate::system::{Scope, SystemState};
    use crate::test_pc::Pc;
    use crate::test_support::link_dir;
    use std::fs;

    fn around(os: Os, shell: &str) -> Around {
        Around {
            os,
            shell: Some(shell.into()),
            path: Some("/usr/bin".into()),
            zsh_folder: None,
            config_folder: None,
            is_sudo: false,
        }
    }

    fn windows() -> Around {
        Around {
            shell: None,
            ..around(Os::Windows, "")
        }
    }

    fn linux(shell: &str) -> Around {
        around(Os::Linux, shell)
    }

    fn store(pc: &Pc) -> Store {
        Store {
            dir: pc.places.data_dir.clone(),
        }
    }

    fn try_it(pc: &mut Pc, program: &str, around: &Around) -> anyhow::Result<bool> {
        let store = store(pc);
        set_up(
            program.as_bytes(),
            true,
            around,
            &pc.places,
            &mut pc.system,
            &store,
        )
    }

    fn set_it_up(pc: &mut Pc, program: &str, around: &Around) -> Receipt {
        assert!(try_it(pc, program, around).unwrap());
        assert_eq!(fs::read_to_string(pc.places.program()).unwrap(), program);
        store(pc).load(APP).unwrap()
    }

    fn removal(pc: &Pc, receipt: &Receipt) -> RemovalPlan {
        plan(receipt, &pc.take(), &[], &pc.places, &[])
    }

    fn trashed(plan: &RemovalPlan) -> Vec<&Path> {
        let paths = plan.steps.iter().filter_map(|step| match step {
            Step::Trash { path, .. } => Some(path.as_path()),
            _ => None,
        });
        paths.collect()
    }

    fn line(pc: &Pc) -> String {
        let folder = pc.places.program_folder.strip_prefix(pc.path("home"));
        let parts: Vec<_> = folder
            .unwrap()
            .iter()
            .map(|p| p.to_str().unwrap())
            .collect();
        format!("export PATH=\"$PATH:$HOME/{}\"", parts.join("/"))
    }

    fn user_path(pc: &Pc) -> Vec<String> {
        let path = pc.system.read().unwrap().path.into_iter();
        path.map(|(_, entry)| entry).collect()
    }

    fn write_path(pc: &Pc, entries: &[&str]) {
        let path = entries.iter().map(|e| (Scope::User, e.to_string()));
        let state = SystemState {
            path: path.collect(),
            ..SystemState::default()
        };
        pc.system.write(&state).unwrap();
    }

    #[test]
    fn a_newer_version_takes_the_place_of_the_old_one() {
        for around in [windows(), linux("/bin/bash")] {
            let mut pc = Pc::new();
            pc.write("home/.bashrc", "mine\n");
            write_path(&pc, &["C:\\mine"]);
            let first = set_it_up(&mut pc, "version 1", &around);
            let second = set_it_up(&mut pc, "version 2, longer", &around);
            assert_eq!(second.commands, first.commands);
            assert_eq!(second.changes.path_added, first.changes.path_added);
            assert_eq!(second.changes.settings, first.changes.settings);
            let files = |r: &Receipt| {
                r.changes
                    .added
                    .iter()
                    .map(|t| t.file_count())
                    .sum::<usize>()
            };
            assert_eq!((files(&first), files(&second)), (1, 1));
            let plan = removal(&pc, &second);
            // Every folder that it made goes too.
            let highest = pc.path(if cfg!(windows) {
                "home/AppData"
            } else {
                "home/.local"
            });
            assert_eq!(trashed(&plan), [highest]);
            assert_eq!(plan.steps.len(), 2, "{:?}", plan.steps);
            assert!(plan.kept.is_empty(), "{:?}", plan.kept);
        }
    }

    #[test]
    fn a_second_time_changes_nothing() {
        for around in [windows(), linux("/bin/zsh")] {
            let mut pc = Pc::new();
            let first = set_it_up(&mut pc, "1", &around);
            let (path, before) = (user_path(&pc), pc.take());
            assert_eq!(set_it_up(&mut pc, "1", &around), first);
            assert_eq!(user_path(&pc), path);
            let now = pc.take();
            assert_eq!((now.files, now.settings), (before.files, before.settings));
        }
    }

    #[test]
    fn windows_keeps_the_path_itself() {
        let mut pc = Pc::new();
        write_path(&pc, &["C:\\mine"]);
        let receipt = set_it_up(&mut pc, "1", &windows());
        let folder = pc.places.program_folder.to_str().unwrap().to_string();
        assert_eq!(user_path(&pc), ["C:\\mine", &folder]);
        assert_eq!(receipt.changes.path_added, [(Scope::User, folder.clone())]);
        let before = receipt.changes.path_before.unwrap();
        assert_eq!(before, [(Scope::User, "C:\\mine".to_string())]);
        // Taken off by hand, and set up once more.
        write_path(&pc, &["C:\\mine"]);
        let receipt = set_it_up(&mut pc, "1", &windows());
        assert_eq!(user_path(&pc), ["C:\\mine", &folder]);
        assert_eq!(receipt.changes.path_added, [(Scope::User, folder.clone())]);
        // Somebody else's way to write it counts as well.
        let mut pc = Pc::new();
        let folder = pc.places.program_folder.to_str().unwrap().to_uppercase();
        write_path(&pc, &[&format!("{folder}\\")]);
        let receipt = set_it_up(&mut pc, "1", &windows());
        assert_eq!(user_path(&pc).len(), 1);
        assert!(receipt.changes.path_added.is_empty());
    }

    #[test]
    fn each_shell_gets_its_line_where_it_looks_for_it() {
        let fish = "home/.config/fish/config.fish";
        for (os, shell, there, expected) in [
            (
                Os::Linux,
                "/bin/bash",
                &["home/.bashrc", "home/.profile"][..],
                "home/.bashrc",
            ),
            (Os::Linux, "/usr/bin/zsh", &[], "home/.zshrc"),
            (Os::Mac, "/bin/zsh", &["home/.zshrc"], "home/.zshrc"),
            (
                Os::Mac,
                "/bin/bash",
                &["home/.bashrc"],
                "home/.bash_profile",
            ),
            (
                Os::Mac,
                "/bin/bash",
                &["home/.profile", "home/.bash_login"],
                "home/.bash_login",
            ),
            (Os::Mac, "/bin/bash", &["home/.profile"], "home/.profile"),
            (Os::Linux, "/usr/bin/fish", &[fish], fish),
        ] {
            let mut pc = Pc::new();
            for file in there {
                pc.write(file, "mine\n");
            }
            let receipt = set_it_up(&mut pc, "1", &around(os, shell));
            let [edit] = &receipt.changes.settings[..] else {
                panic!("{shell}: {:?}", receipt.changes.settings);
            };
            assert_eq!(edit.path, pc.path(expected), "{os:?} {shell}");
            let mine = if there.contains(&expected) {
                "mine\n"
            } else {
                ""
            };
            let line = match shell.ends_with("fish") {
                true => line(&pc).replace("export PATH=\"$PATH:", "set -gx PATH $PATH \""),
                false => line(&pc),
            };
            assert_eq!(pc.read(expected), format!("{mine}{line}\n"));
            for other in there.iter().filter(|file| **file != expected) {
                assert_eq!(pc.read(other), "mine\n");
            }
            assert!(user_path(&pc).is_empty());
            let plan = removal(&pc, &receipt);
            assert!(plan.kept.is_empty(), "{shell}: {:?}", plan.kept);
        }
    }

    /// After `forget`, or if something went wrong right before the receipt was saved.
    #[test]
    fn a_program_that_is_in_no_receipt_is_noted() {
        let mut pc = Pc::new();
        fs::create_dir_all(&pc.places.program_folder).unwrap();
        fs::write(pc.places.program(), "1").unwrap();
        let receipt = set_it_up(&mut pc, "1", &windows());
        let plan = removal(&pc, &receipt);
        assert_eq!(trashed(&plan), [pc.places.program()]);
    }

    /// On a new Linux, setting up makes `.local`, where our own records then go too.
    #[test]
    fn our_records_can_be_next_to_the_program() {
        let mut pc = Pc::new();
        let local = pc.path("home/.local");
        pc.places.program_folder = local.join("bin");
        pc.places.data_dir = local.join("share").join(APP);
        pc.places.never.push(pc.places.data_dir.clone());
        let receipt = set_it_up(&mut pc, "1", &linux("/bin/bash"));
        assert_eq!(receipt.changes.added[0].root, local);
        let plan = removal(&pc, &receipt);
        assert_eq!(trashed(&plan)[..1], [local.join("bin")]);
        assert!(plan.kept.is_empty(), "{:?}", plan.kept);
    }

    #[test]
    fn a_removal_gives_back_the_exact_settings_file() {
        // The second one has no line break at its end.
        for text in ["mine\n", "first\nmine", ""] {
            let mut pc = Pc::new();
            pc.write("home/.bashrc", text);
            let receipt = set_it_up(&mut pc, "1", &linux("/bin/bash"));
            let gap = if text.ends_with('\n') || text.is_empty() {
                ""
            } else {
                "\n"
            };
            let expected = format!("{text}{gap}{}\n", line(&pc));
            assert_eq!(pc.read("home/.bashrc"), expected);
            let restores = |step: &Step| matches!(step, Step::RestoreFile { path, .. } if *path == pc.path("home/.bashrc"));
            let plan = removal(&pc, &receipt);
            assert!(plan.steps.iter().any(restores), "{:?}", plan.steps);
            let backup = store(&pc).original(APP, &pc.path("home/.bashrc")).unwrap();
            assert_eq!(backup.unwrap(), text.as_bytes());
        }
        // A file that wasn't there goes again.
        let mut pc = Pc::new();
        let receipt = set_it_up(&mut pc, "1", &linux("/bin/zsh"));
        let plan = removal(&pc, &receipt);
        assert!(trashed(&plan).contains(&pc.path("home/.zshrc").as_path()));
    }

    #[test]
    fn a_line_that_is_there_is_not_written_again() {
        let mut pc = Pc::new();
        let text = format!("first\n  {}  \r\nlast\n", line(&pc));
        pc.write("home/.bashrc", &text);
        let receipt = set_it_up(&mut pc, "1", &linux("/bin/bash"));
        assert_eq!(pc.read("home/.bashrc"), text);
        assert!(receipt.changes.settings.is_empty());
    }

    #[test]
    fn a_line_that_was_taken_out_by_hand_comes_back_once() {
        let mut pc = Pc::new();
        pc.write("home/.bashrc", "mine\n");
        set_it_up(&mut pc, "1", &linux("/bin/bash"));
        pc.write("home/.bashrc", "mine\nlater\n");
        let receipt = set_it_up(&mut pc, "2", &linux("/bin/bash"));
        assert_eq!(
            pc.read("home/.bashrc"),
            format!("mine\nlater\n{}\n", line(&pc))
        );
        let plan = removal(&pc, &receipt);
        assert!(plan.kept.is_empty(), "{:?}", plan.kept);
        assert_eq!(receipt.changes.settings.len(), 1);
        assert_eq!(receipt.changes.settings[0].edits.len(), 1);
        let backup = store(&pc).original(APP, &pc.path("home/.bashrc")).unwrap();
        assert_eq!(backup.unwrap(), b"mine\nlater\n");
    }

    #[test]
    fn a_folder_that_is_on_the_path_already_needs_no_line() {
        let mut pc = Pc::new();
        let folders = [Path::new("/usr/bin"), &pc.places.program_folder];
        let around = Around {
            path: Some(std::env::join_paths(folders).unwrap()),
            ..linux("/bin/bash")
        };
        let receipt = set_it_up(&mut pc, "1", &around);
        assert!(receipt.changes.settings.is_empty());
        assert!(!pc.path("home/.bashrc").exists());
    }

    #[test]
    fn settings_that_we_do_not_know_are_left_to_you() {
        let elsewhere = || Some(PathBuf::from("/elsewhere"));
        for around in [
            linux("/bin/tcsh"),
            Around {
                shell: None,
                ..linux("")
            },
            // Its folder isn't there.
            linux("/usr/bin/fish"),
            Around {
                zsh_folder: elsewhere(),
                ..linux("/bin/zsh")
            },
            Around {
                config_folder: elsewhere(),
                ..linux("/usr/bin/fish")
            },
        ] {
            let mut pc = Pc::new();
            for file in ["home/.bashrc", "home/.zshrc"] {
                pc.write(file, "mine\n");
            }
            if around.config_folder.is_some() {
                pc.write("home/.config/fish/config.fish", "mine\n");
            }
            let before = pc.take().settings;
            let receipt = set_it_up(&mut pc, "1", &around);
            assert!(receipt.changes.settings.is_empty(), "{around:?}");
            assert_eq!(pc.take().settings, before, "{around:?}");
        }
        // The usual place, just written down.
        let mut pc = Pc::new();
        let around = Around {
            zsh_folder: Some(pc.path("home")),
            ..linux("/bin/zsh")
        };
        set_it_up(&mut pc, "1", &around);
        assert_eq!(pc.read("home/.zshrc"), format!("{}\n", line(&pc)));
    }

    #[test]
    fn what_is_in_the_way_stays() {
        for around in [windows(), linux("/bin/bash")] {
            // A folder where the program should go.
            let mut pc = Pc::new();
            fs::create_dir_all(pc.places.program()).unwrap();
            let error = try_it(&mut pc, "1", &around).unwrap_err().to_string();
            assert!(error.contains("isn't a file"), "{error}");
            // Links, to another folder and to nothing.
            for target in ["other", "gone"] {
                let mut pc = Pc::new();
                fs::create_dir_all(&pc.places.program_folder).unwrap();
                fs::create_dir(pc.path("other")).unwrap();
                link_dir(&pc.path("other"), &pc.places.program());
                if target == "gone" {
                    fs::remove_dir(pc.path("other")).unwrap();
                }
                let error = try_it(&mut pc, "1", &around).unwrap_err().to_string();
                assert!(error.contains("isn't a file"), "{error}");
                assert!(!store(&pc).has(APP).unwrap() && user_path(&pc).is_empty());
            }
            // A removal wouldn't follow this one.
            let mut pc = Pc::new();
            let folder = pc.places.program_folder.clone();
            fs::create_dir_all(folder.parent().unwrap()).unwrap();
            fs::create_dir(pc.path("other")).unwrap();
            link_dir(&pc.path("other"), &folder);
            let error = try_it(&mut pc, "1", &around).unwrap_err().to_string();
            assert!(error.contains("behind a link"), "{error}");
            assert!(fs::read_dir(pc.path("other")).unwrap().next().is_none());
            assert!(!store(&pc).has(APP).unwrap() && user_path(&pc).is_empty());
        }
    }

    #[test]
    fn with_sudo_it_would_be_for_the_wrong_user() {
        let mut pc = Pc::new();
        let sudo = Around {
            is_sudo: true,
            ..linux("/bin/bash")
        };
        let error = try_it(&mut pc, "1", &sudo).unwrap_err().to_string();
        assert!(error.contains("without sudo"), "{error}");
        assert!(!pc.places.program().exists());
        // `sudo -u somebody` gives no admin rights.
        pc.system.set_admin(false).unwrap();
        set_it_up(&mut pc, "1", &sudo);
    }

    #[test]
    fn what_you_recorded_yourself_stays_in_the_receipt() {
        let mut pc = Pc::new();
        pc.write("home/.bashrc", "mine\n");
        let old = pc.install(APP, || {
            pc.write("home/.whatgotin/notes", "1");
            pc.write("home/.bashrc", "mine\nalias w=whatgotin\n");
        });
        let first = [(pc.path("home/.bashrc"), b"mine\n".to_vec())].into();
        store(&pc).save(&old, &first).unwrap();
        let receipt = set_it_up(&mut pc, "1", &linux("/bin/bash"));
        assert_eq!(receipt.commands.len(), 2);
        assert_eq!(receipt.changes.added.len(), 2);
        let plan = removal(&pc, &receipt);
        assert_eq!(plan.steps.len(), 3, "{:?}", plan.steps);
        assert!(plan.kept.is_empty(), "{:?}", plan.kept);
        let backup = store(&pc).original(APP, &pc.path("home/.bashrc")).unwrap();
        assert_eq!(backup.unwrap(), b"mine\n");
    }

    #[test]
    fn a_damaged_receipt_stops_it_before_anything_changes() {
        let mut pc = Pc::new();
        pc.write("data/receipts/whatgotin/receipt.json", "{");
        assert!(try_it(&mut pc, "1", &windows()).is_err());
        assert!(!pc.places.program().exists() && user_path(&pc).is_empty());
    }

    #[test]
    fn a_program_from_before_is_cleaned_up() {
        let mut pc = Pc::new();
        let old = format!("data/last-program{}", std::env::consts::EXE_SUFFIX);
        pc.write(&old, "old");
        set_it_up(&mut pc, "1", &windows());
        assert!(!pc.path(&old).exists());
    }
}

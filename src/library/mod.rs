//! What well-known tools put on a computer, for those that were installed without us.
//!
//! The library is a part of this program and only has places, lines and names, never commands. It is
//! never read from the disk, where another program could change it.
pub mod describe;

use crate::changes::{AddedTree, Changes, Edit, SettingsEdit, Snapshot, hash};
use crate::places::{Places, is_inside, path_key};
use crate::receipt::{FORMAT, Receipt};
use crate::removal::lines::{cut, is_needed};
use crate::removal::plan::{KeepReason, RemovalPlan, Step, Thing};
use crate::snapshot::Kind;
use crate::system::{ItemKind, SystemItem, expand};
use anyhow::Context;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// The name of each tool, and its file for this system. Put together by `build.rs`.
const BUILT_IN: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/library.rs"));

/// One tool on one system.
///
/// A place starts with `{home}`, `{program_files}`, `{program_files_x86}` or `{program_data}`, or is
/// a whole path on Linux and macOS. A `*` in its last name, or in the name of a program or package,
/// stands for a version: digits, and `.`, `_`, `-` or `+` between them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tool {
    #[serde(skip)]
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also_called: Vec<String>,
    /// Files and folders with nothing in them but the tool itself.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub program: Vec<String>,
    /// Files and folders that may hold your own data, or that something else may use too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub maybe_yours: Vec<String>,
    /// What it adds to settings files. Several lines in one text only go together.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    /// Its names in the list of programs of Windows.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub installed_programs: Vec<String>,
    /// With the package manager in front, such as `apt:nodejs`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
}

struct Place {
    folder: PathBuf,
    name: String,
    maybe_yours: bool,
}

impl Place {
    fn new(text: &str, maybe_yours: bool, places: &Places) -> Option<Place> {
        let path = whole(text, places)?;
        Some(Place {
            folder: path.parent()?.into(),
            name: path_key(path.file_name()?.as_ref()),
            maybe_yours,
        })
    }

    fn has_name_of(&self, path: &Path) -> bool {
        let name = path.file_name().map(|name| path_key(name.as_ref()));
        name.is_some_and(|name| fits(&self.name, &name))
    }

    fn is(&self, path: &Path) -> bool {
        let folder = path.parent().map(path_key);
        self.has_name_of(path) && folder == Some(path_key(&self.folder))
    }

    fn holds(&self, path: &Path) -> bool {
        path.ancestors().any(|folder| self.is(folder))
    }

    /// The same for a path without links.
    fn really_holds(&self, path: &Path) -> bool {
        fs::canonicalize(&self.folder).is_ok_and(|folder| {
            let (name, maybe_yours) = (self.name.clone(), self.maybe_yours);
            let real = Place {
                folder,
                name,
                maybe_yours,
            };
            real.holds(path)
        })
    }
}

/// The path on this computer that a text of the library means.
fn whole(text: &str, places: &Places) -> Option<PathBuf> {
    let Some(text) = text.strip_prefix('{') else {
        return Some(text.into());
    };
    let (start, rest) = text.split_once('}')?;
    let root = match start {
        "home" => 0,
        "program_data" => 1,
        "program_files" => 2,
        "program_files_x86" => 3,
        _ => return None,
    };
    // Tests have a single folder for all programs.
    let root = places.roots.get(root).or(places.roots.get(1))?;
    let parts = rest.split('/').filter(|part| !part.is_empty());
    Some(parts.fold(root.clone(), |path, part| path.join(part)))
}

/// What the `*` stands for, if everything around it is the same.
fn version<'a>(pattern: &str, name: &'a str) -> Option<&'a str> {
    let (start, end) = pattern.split_once('*')?;
    let version = name.strip_prefix(start)?.strip_suffix(end)?;
    let is_one = version.starts_with(|c: char| c.is_ascii_digit());
    is_one.then_some(version)
}

/// Something of your own may be called `Python3-my-work`. So a version has no letters.
fn fits(pattern: &str, name: &str) -> bool {
    let is_version = |c: char| c.is_ascii_digit() || "._-+".contains(c);
    pattern == name || version(pattern, name).is_some_and(|version| version.chars().all(is_version))
}

/// The same for the list of programs of Windows, where more can follow, such as `(64-bit)`.
fn fits_title(pattern: &str, title: &str) -> bool {
    let (pattern, title) = (pattern.to_lowercase(), title.to_lowercase());
    pattern == title || version(&pattern, &title).is_some()
}

pub fn read(name: &str, text: &str) -> anyhow::Result<Tool> {
    let tool = serde_json::from_str(text);
    let mut tool: Tool = tool.with_context(|| format!("\"{name}\" in the library is damaged"))?;
    tool.name = name.into();
    Ok(tool)
}

pub fn all() -> anyhow::Result<Vec<Tool>> {
    let built_in = BUILT_IN.iter().map(|(name, text)| read(name, text));
    #[cfg_attr(not(debug_assertions), allow(unused_mut))]
    let mut tools = built_in.collect::<anyhow::Result<Vec<Tool>>>()?;
    #[cfg(debug_assertions)]
    if let Some(dir) = crate::places::test_root() {
        for file in fs::read_dir(dir.join("library")).into_iter().flatten() {
            let file = file?.path();
            let name = file.file_stem().unwrap_or_default().to_string_lossy();
            tools.push(read(&name, &fs::read_to_string(&file)?)?);
        }
    }
    Ok(tools)
}

pub fn find(name: &str) -> anyhow::Result<Option<Tool>> {
    let name = name.to_lowercase();
    let is_it = |tool: &Tool| tool.names().any(|known| known.to_lowercase() == name);
    Ok(all()?.into_iter().find(is_it))
}

/// The tools that usually put this file or folder there.
pub fn owners(path: &Path, places: &Places) -> anyhow::Result<Vec<String>> {
    let mut tools = all()?;
    tools.retain(|tool| tool.holds(path, places));
    Ok(tools.into_iter().map(|tool| tool.name).collect())
}

impl Tool {
    pub fn names(&self) -> impl Iterator<Item = &String> {
        [&self.name].into_iter().chain(&self.also_called)
    }

    fn places(&self, places: &Places) -> Vec<Place> {
        let program = self.program.iter().map(|text| (text, false));
        let maybe_yours = self.maybe_yours.iter().map(|text| (text, true));
        let all = program.chain(maybe_yours);
        all.filter_map(|(text, maybe)| Place::new(text, maybe, places))
            .collect()
    }

    /// Whether this is one of its places, or in one of them.
    pub fn holds(&self, path: &Path, places: &Places) -> bool {
        self.places(places).iter().any(|place| place.holds(path))
    }

    /// Whether some place of this tool is there. Quicker than a whole look at the computer.
    pub fn is_here(&self, places: &Places) -> bool {
        self.places(places).iter().any(|place| {
            let inside = fs::read_dir(&place.folder).into_iter().flatten().flatten();
            inside.map(|item| item.path()).any(|path| place.is(&path))
        })
    }

    /// Everything of this tool that is here, as if an install had just put it there. What may be
    /// yours isn't listed, so it counts as something that came later.
    pub fn receipt(&self, now: &Snapshot, places: &Places) -> Receipt {
        let wanted = self.places(places);
        let mut by_folder: HashMap<String, Vec<&Place>> = HashMap::new();
        for place in &wanted {
            let folder = path_key(&place.folder);
            by_folder.entry(folder).or_default().push(place);
        }
        let entries = &now.files.entries;
        let found: BTreeMap<&Path, bool> = entries
            .par_iter()
            .filter_map(|(path, entry)| {
                let inside = by_folder.get(&path_key(path.parent()?))?;
                let place = inside.iter().find(|place| place.has_name_of(path))?;
                // Homebrew and pipx, for example, put links to their own copy there.
                let leads_away = || {
                    let real = fs::canonicalize(path);
                    !real.is_ok_and(|real| wanted.iter().any(|place| place.really_holds(&real)))
                };
                let is_other = entry.kind == Kind::Link && leads_away();
                Some((path.as_path(), place.maybe_yours || is_other))
            })
            .collect();
        let may_be_yours = |path: &Path| {
            let place = path.ancestors().find_map(|folder| found.get(folder));
            *place.unwrap_or(&true)
        };
        let mut added: Vec<AddedTree> = Vec::new();
        for root in found.keys() {
            if added
                .last()
                .is_some_and(|tree| root.starts_with(&tree.root))
            {
                continue;
            }
            let inside = entries.range(root.to_path_buf()..);
            let inside = inside.take_while(|(path, _)| path.starts_with(root));
            let program = inside.filter(|(path, _)| !may_be_yours(path));
            let program = program.map(|(path, entry)| (path.clone(), *entry));
            added.push(AddedTree::new(root.to_path_buf(), program.collect()));
        }

        let is_ours = |entry: &str| {
            let folder = PathBuf::from(expand(entry));
            wanted.iter().any(|place| place.holds(&folder))
        };
        let path = now.system.path.iter().filter(|(_, entry)| is_ours(entry));
        let items = now.system.items.iter().filter(|item| self.lists(item));
        Receipt {
            format: FORMAT,
            name: self.name.clone(),
            by: None,
            commands: Vec::new(),
            started_ms: now.taken_ms,
            finished_ms: now.taken_ms,
            exit_code: None,
            complete: true,
            recordings: Vec::new(),
            changes: Changes {
                added,
                settings: self.settings(now, &places.roots[0]),
                path_added: path.cloned().collect(),
                items_added: items.cloned().collect(),
                ..Changes::default()
            },
        }
    }

    fn lists(&self, item: &SystemItem) -> bool {
        let title = item.program_name();
        match item.kind {
            ItemKind::InstalledProgram => {
                let mut names = self.installed_programs.iter();
                names.any(|known| fits_title(known, title))
            }
            ItemKind::Package => self.packages.iter().any(|known| fits(known, &item.id)),
            _ => false,
        }
    }

    fn settings(&self, now: &Snapshot, home: &Path) -> Vec<SettingsEdit> {
        let home = home.to_string_lossy();
        let find = |text: &[u8]| -> Vec<Edit> {
            let blocks = self
                .lines
                .iter()
                .map(|block| block.replace("{home}", &home));
            let found = blocks.filter_map(|block| {
                // Installers like to leave a blank line first.
                let ways = [format!("\n{block}\n"), format!("{block}\n")];
                let ways = ways
                    .into_iter()
                    .flat_map(|way| [way.replace('\n', "\r\n"), way]);
                let edits = ways.map(|way| Edit {
                    added: way.into(),
                    lost: Vec::new(),
                });
                let is_there = |edit: &Edit| {
                    let goes = cut(text, std::slice::from_ref(edit)).1.is_empty();
                    goes && !is_needed(text, &edit.added)
                };
                edits.into_iter().find(is_there)
            });
            found.collect()
        };
        // Any other hash means that the file has changed since then, so only these lines may go.
        let unknown = Some(hash(b""));
        let all = now.settings.iter().map(|(path, text)| SettingsEdit {
            path: path.clone(),
            before_hash: unknown,
            edits: find(text),
            after_hash: unknown,
        });
        all.filter(|edit| !edit.edits.is_empty()).collect()
    }
}

/// Keeps everything that may be yours, unless it is one of the `approved`. Nobody saw the install,
/// so lines in a settings file may be yours too.
pub fn keep_yours(plan: &mut RemovalPlan, approved: &[PathBuf]) {
    plan.from_library = true;
    for kept in &mut plan.kept {
        if matches!(
            kept.reason,
            KeepReason::AppearedLater | KeepReason::EditedSince
        ) {
            kept.reason = match &kept.what {
                Thing::Path(path) => match fs::read_link(path) {
                    Ok(target) => KeepReason::LinkTo(target),
                    Err(_) => KeepReason::MayBeYours,
                },
                _ => KeepReason::MayBeYours,
            };
        }
    }
    // Only files count as something that came later. But if a folder may be yours, the empty ones in it
    // may be too.
    let yours = plan
        .kept
        .iter()
        .filter_map(|kept| match (&kept.what, &kept.reason) {
            (Thing::Path(path), KeepReason::MayBeYours) => Some(path),
            _ => None,
        });
    let yours: Vec<&PathBuf> = yours.collect();
    plan.steps.retain(|step| {
        !matches!(step, Step::Trash { path, files: 0, .. }
            if yours.iter().any(|folder| is_inside(path, folder)))
    });
    let going = plan.steps.iter().filter_map(|step| match step {
        Step::Trash { path, .. } => Some(path.clone()),
        _ => None,
    });
    let going: Vec<PathBuf> = going.collect();
    for step in std::mem::take(&mut plan.steps) {
        let stays = match &step {
            Step::RemoveLines { path, edits } if !approved.contains(path) => {
                Some(Thing::Lines(path.clone(), edits.clone()))
            }
            Step::RemovePathEntry(scope, entry) => {
                let folder = PathBuf::from(expand(entry));
                let goes = going.iter().any(|gone| is_inside(&folder, gone))
                    || folder.try_exists().is_ok_and(|exists| !exists);
                (!goes).then(|| Thing::PathEntry(*scope, entry.clone()))
            }
            _ => None,
        };
        match stays {
            Some(what) => plan.keep(what, KeepReason::MayBeYours),
            None => plan.steps.push(step),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::belongs::{is_in_a_tools_folder, is_or_holds_shared};
    use crate::places::Refusal;
    use crate::receipt::check_name;
    use crate::system::may_remove_item;
    use crate::test_pc::Pc;
    use std::collections::HashSet;

    const SYSTEMS: [&str; 3] = ["windows", "linux", "macos"];

    /// The watched places of a system, on any system. Nothing of it is there.
    fn computer(system: &str) -> Places {
        let dir = Path::new(if cfg!(windows) {
            r"C:\nobody"
        } else {
            "/nobody"
        });
        let mut places = Places::for_test(dir);
        let programs: &[&str] = match system {
            // Not `data`: our receipts are there, so it's protected.
            "windows" => &["program_data", "programs", "programs86"],
            "linux" => &["/usr/local", "/opt", "/etc"],
            "macos" => &[
                "/Library",
                "/Applications",
                "/usr/local",
                "/opt",
                "/private/etc",
            ],
            other => panic!("there is no system called {other}"),
        };
        // On Windows, `C:` goes in front of `/opt` for a whole path.
        places.roots = vec![dir.join("home")];
        places
            .roots
            .extend(programs.iter().map(|folder| dir.join(folder)));
        places
    }

    /// Why a place can't be in the library.
    fn wrong_place(text: &str, maybe_yours: bool, system: &str) -> Option<String> {
        let places = computer(system);
        let is_windows = system == "windows";
        let bad = |why: &str| Some(format!("{text}: {why}"));
        if text.contains(['\\', '~', '$', '%']) || text.contains("//") || text.ends_with('/') {
            return bad("has to be written with single / and names in {}");
        }
        let start = text.split('/').next().unwrap_or_default();
        let is_known = match start {
            "{home}" => true,
            "{program_files}" | "{program_files_x86}" | "{program_data}" => is_windows,
            "" => !is_windows,
            _ => false,
        };
        let path = whole(text, &places).filter(|_| is_known);
        let Some(path) = path else {
            return bad("starts with something unknown");
        };
        let path = places.roots[0].join(path);
        if let Err(refusal) = places.may_remove(&path) {
            return Some(format!("{text}: {refusal}"));
        }
        // It asks about this one, and all of it is in the tool's own folder.
        let is_asked_about = maybe_yours && is_in_a_tools_folder(&path, &places);
        if is_or_holds_shared(&path, &places) && !is_asked_about {
            return bad("other programs use this folder too");
        }
        let below_home: Vec<&str> = match text.strip_prefix("{home}/") {
            Some(rest) => rest.split('/').collect(),
            None => Vec::new(),
        };
        match below_home[..] {
            ["AppData" | "Library"] | ["AppData", _] => {
                return bad("other programs use this folder too");
            }
            [first, ..]
                if !maybe_yours
                    && !first.starts_with('.')
                    && !["AppData", "Library"].contains(&first) =>
            {
                return bad("in the home folder, that is always maybe yours");
            }
            _ => {}
        }
        wrong_star(text)
    }

    fn wrong_star(text: &str) -> Option<String> {
        let last = text.rsplit('/').next().unwrap_or(text);
        let before = last.split('*').next().unwrap_or(last);
        let letters = before.chars().filter(|c| c.is_alphabetic()).count();
        match text.matches('*').count() {
            0 => None,
            1 if last.contains('*') && letters >= 3 => None,
            _ => Some(format!(
                "{text}: * is for one version, after three letters of the last name"
            )),
        }
    }

    fn problems(tool: &Tool, system: &str) -> Vec<String> {
        let mut found = Vec::new();
        let places = [(&tool.program, false), (&tool.maybe_yours, true)];
        for (places, maybe_yours) in places {
            found.extend(
                places
                    .iter()
                    .filter_map(|text| wrong_place(text, maybe_yours, system)),
            );
        }
        for name in [&tool.name].into_iter().chain(&tool.also_called) {
            if check_name(name).is_err() || *name != name.to_lowercase() {
                found.push(format!(
                    "{name}: names are typed, so only small letters without spaces"
                ));
            }
        }
        for block in &tool.lines {
            let letters = block.chars().filter(|c| c.is_alphanumeric()).count();
            if letters < 8 || block.trim_matches(['\n', '\r']) != block {
                found.push(format!("{block:?}: too short, or blank lines around it"));
            }
        }
        for name in &tool.installed_programs {
            let letters = name.chars().filter(|c| c.is_alphabetic()).count();
            if letters < 3 || system != "windows" {
                found.push(format!("{name}: not the name of a Windows program"));
            }
            found.extend(wrong_star(name));
        }
        for id in &tool.packages {
            let managers: &[&str] = match system {
                "linux" => &["apt", "rpm", "pacman"],
                "macos" => &["brew", "cask"],
                _ => &[],
            };
            let package = SystemItem {
                kind: ItemKind::Package,
                id: id.clone(),
                value: String::new(),
            };
            let manager = id.split_once(':').map_or("", |(manager, _)| manager);
            if !managers.contains(&manager) || !may_remove_item(&package) {
                found.push(format!("{id}: not a package that may go"));
            }
            found.extend(wrong_star(id));
        }
        let much = [
            &tool.program,
            &tool.maybe_yours,
            &tool.lines,
            &tool.installed_programs,
            &tool.packages,
        ];
        let much = much.map(|list| list.len());
        if much.iter().any(|length| *length > 40) || much.iter().sum::<usize>() == 0 {
            found.push(format!("{much:?}: nothing in it, or too much for one tool"));
        }
        found
    }

    /// Every file of the library: its tool, its system, and what is in it.
    fn library() -> Vec<(String, Tool)> {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("library");
        let mut all = Vec::new();
        for tool in fs::read_dir(folder).into_iter().flatten() {
            let folder = tool.unwrap().path();
            let name = folder.file_name().unwrap().to_str().unwrap();
            for system in SYSTEMS {
                if let Ok(text) = fs::read_to_string(folder.join(format!("{system}.json"))) {
                    let tool = read(name, &text).unwrap_or_else(|e| panic!("{system}: {e:#}"));
                    all.push((system.to_string(), tool));
                }
            }
        }
        all
    }

    #[test]
    fn the_library_only_names_what_may_go() {
        for (system, tool) in library() {
            let found = problems(&tool, &system);
            assert!(
                found.is_empty(),
                "{} on {system}:\n{}",
                tool.name,
                found.join("\n")
            );
        }
    }

    #[test]
    fn no_two_tools_have_the_same_name_or_place() {
        let mut seen: HashSet<(String, &str, String)> = HashSet::new();
        for (system, tool) in library() {
            let names: Vec<&String> = tool.names().collect();
            let places = tool.program.iter().chain(&tool.maybe_yours).collect();
            // Bun is also the name of its Windows program.
            let programs = tool.installed_programs.iter().collect();
            for (kind, texts) in [("name", names), ("place", places), ("program", programs)] {
                for text in texts {
                    let is_new = seen.insert((system.clone(), kind, text.to_lowercase()));
                    assert!(is_new, "the {kind} {text} is there twice for {system}");
                }
            }
        }
    }

    #[test]
    fn everything_for_this_system_is_built_in() {
        let ours = std::env::consts::OS;
        let files = library().into_iter().filter(|(system, _)| system == ours);
        let mut files: Vec<String> = files.map(|(_, tool)| tool.name).collect();
        files.sort();
        let built_in = BUILT_IN.iter().map(|(name, _)| name.to_string());
        assert_eq!(built_in.collect::<Vec<_>>(), files);
    }

    #[test]
    fn refuses_places_that_are_not_a_tools_own() {
        for (system, text) in [
            ("linux", "{home}"),
            ("linux", "{home}/"),
            ("linux", "{home}/.ssh"),
            ("linux", "{home}/.ssh/config"),
            ("linux", "{home}/Documents/tool"),
            ("linux", "{home}/.config"),
            ("linux", "{home}/.config/fish"),
            ("linux", "{home}/.config/systemd"),
            ("linux", "{home}/.local/share/man"),
            ("linux", "/usr/local/share/man"),
            ("linux", "/usr/local/share/zsh"),
            ("linux", "/etc/systemd"),
            ("windows", "{home}/AppData/Roaming/Microsoft/Windows"),
            ("linux", "{home}/.local/bin"),
            ("linux", "{home}/../other"),
            ("linux", "{home}/projects"),
            ("linux", "~/.nvm"),
            ("linux", "$HOME/.nvm"),
            ("linux", "{program_files}/Tool"),
            ("linux", "/usr/local"),
            ("linux", "/usr/local/bin"),
            ("linux", "/usr/bin/tool"),
            ("linux", "/etc"),
            ("linux", "/"),
            ("linux", ""),
            ("macos", "{home}/Library"),
            ("macos", "{home}/Library/Caches"),
            ("macos", "{home}/Library/Application Support"),
            ("macos", "/Applications"),
            ("macos", "/System/Library/x"),
            ("windows", "{home}/AppData"),
            ("windows", "{home}/AppData/Local"),
            ("windows", "{home}/AppData/Roaming/npm"),
            ("windows", r"{home}\.nvm"),
            ("windows", "C:/Program Files/Tool"),
            ("windows", "{windows}/Tool"),
            ("windows", "{program_files}"),
            ("windows", "{program_files}/*"),
            ("windows", "{program_files}/Go*/x"),
            ("windows", "{program_files}/Go*"),
            ("windows", "{program_files}/Tool*x*"),
        ] {
            assert!(
                wrong_place(text, false, system).is_some(),
                "{system}: {text}"
            );
        }
        // Yours, but it can be asked about.
        assert_eq!(wrong_place("{home}/go", true, "linux"), None);
        let versions = "{home}/.pyenv/versions";
        assert_eq!(wrong_place(versions, true, "linux"), None);
        assert!(wrong_place(versions, false, "linux").is_some());
        assert!(wrong_place("{home}/.config", true, "linux").is_some());
        assert_eq!(
            wrong_place("{home}/AppData/Roaming/npm-cache", true, "windows"),
            None
        );
        for (system, text) in [
            ("linux", "{home}/.nvm"),
            ("linux", "{home}/.local/bin/uv"),
            ("linux", "/usr/local/go"),
            ("macos", "/Applications/Demo.app"),
            ("macos", "{home}/Library/Application Support/Demo"),
            ("windows", "{program_files}/nodejs"),
            ("windows", "{home}/AppData/Local/Programs/Python/Python3*"),
        ] {
            assert_eq!(wrong_place(text, false, system), None, "{system}");
        }
    }

    #[test]
    fn a_star_is_only_a_version() {
        for (pattern, name, fine) in [
            ("python*", "python312", true),
            ("python*", "python", false),
            ("python*", "python-tools", false),
            ("python*", "python3.13-32", true),
            ("python*", "python3-my-work", false),
            ("python*", "python3 backup", false),
            ("python*", "python3.old", false),
            ("jdk-*-hotspot", "jdk-21.0.5.11-hotspot", true),
            ("jdk-*", "jdk-21.0.5.11-hotspot", false),
            ("node*.msi", "node22.msi", true),
            ("node*.msi", "node.msi", false),
            ("nvm", "nvm", true),
            ("nvm", "nvm2", false),
        ] {
            assert_eq!(fits(pattern, name), fine, "{pattern} {name}");
        }
        // Windows' list of programs has more behind the version.
        assert!(fits_title(
            "Miniconda3 py*",
            "miniconda3 py313_25.9 (64-bit)"
        ));
        assert!(!fits_title("Miniconda3 py*", "miniconda3 python"));
    }

    #[test]
    fn a_place_that_can_not_be_read_or_removed_stays() {
        let pc = Pc::new();
        pc.write("home/.demo/app", "x");
        let tool = Tool {
            program: vec!["{home}/.demo".into(), "{home}/.ssh".into(), "/etc".into()],
            ..Tool::default()
        };
        pc.write("home/.ssh/id_demo", "secret");
        let now = pc.take();
        let receipt = tool.receipt(&now, &pc.places);
        let plan = crate::removal::plan::plan(&receipt, &now, &[], &pc.places, &[]);
        let [Step::Trash { path, .. }] = &plan.steps[..] else {
            panic!("{plan:?}");
        };
        assert_eq!(*path, pc.path("home/.demo"));
        assert_eq!(
            pc.places.may_remove(&pc.path("home/.ssh")),
            Err(Refusal::NeverTouch)
        );
    }
}

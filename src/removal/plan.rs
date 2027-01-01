//! Decides what a removal does. Changes nothing itself.
//!
//! The rule for every doubt is to keep: a leftover file is annoying, a lost one can't be forgiven.
use super::lines::cut;
use crate::agent_settings;
use crate::belongs::is_shared;
use crate::changes::{AddedTree, Changes, Edit, KeysInside, SettingsEdit, Snapshot};
use crate::changes::{copies, hash, settings_edit};
use crate::commands::{Runs, what_runs};
use crate::downloads::{self, Downloads};
use crate::places::{Guard, Places, Refusal, is_inside, path_key, same_path};
use crate::receipt::{Receipt, Store};
use crate::snapshot::{Entry, Kind};
use crate::ssh::{self, Difference};
use crate::system::{ItemKind, STORE, Scope, System, SystemItem, is_in_key};
use crate::system::{join_command, split_command};
use crate::system::{may_remove_item, may_remove_key, may_remove_path_entry};
use crate::ties::{is_about, maybe_yours};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// The command comes from this computer's own records, never from the receipt. After
    /// `find_uninstallers` it has the full path of the file that will run.
    OfficialUninstaller {
        id: String,
        program: String,
        command: String,
    },
    Trash {
        path: PathBuf,
        files: usize,
        bytes: u64,
    },
    /// Puts the backup back, if the file still has the `expected` hash, or is still missing.
    RestoreFile {
        path: PathBuf,
        expected: Option<u64>,
    },
    RemoveLines {
        path: PathBuf,
        edits: Vec<Edit>,
    },
    RemovePathEntry(Scope, String),
    RemoveItem(SystemItem),
}

impl Step {
    pub fn needs_admin(&self, places: &Places) -> bool {
        match self {
            // Whether it does only shows when it starts. If so, we say what to do.
            Step::OfficialUninstaller { .. } => false,
            Step::Trash { path, .. }
            | Step::RestoreFile { path, .. }
            | Step::RemoveLines { path, .. } => places.needs_admin(path),
            Step::RemovePathEntry(scope, _) => *scope == Scope::Machine,
            Step::RemoveItem(item) => item.needs_admin(),
        }
    }

    /// Whether this can change more than what is only yours.
    pub fn reaches_others(&self, places: &Places) -> bool {
        match self {
            // It can do anything.
            Step::OfficialUninstaller { .. } => true,
            Step::Trash { path, .. }
            | Step::RestoreFile { path, .. }
            | Step::RemoveLines { path, .. } => !is_inside(path, &places.roots[0]),
            Step::RemovePathEntry(scope, _) => *scope == Scope::Machine,
            // Tasks of the system look the same as yours.
            Step::RemoveItem(item) => item.needs_admin() || item.kind == ItemKind::ScheduledTask,
        }
    }
}

/// The settings files as they were before the install.
pub type Originals = BTreeMap<PathBuf, Vec<u8>>;

#[derive(Debug, Clone, PartialEq)]
pub enum KeepReason {
    AppearedLater,
    EditedSince,
    /// The name of another receipt.
    UsedBy(String),
    Refused(Refusal),
    NoBackup,
    /// The backup is gone, or isn't the text that the receipt is about.
    WrongBackup,
    /// It could be a file of the system. Without admin rights it can still go.
    LeadsElsewhere,
    Unreadable,
    /// The install took lines out of this settings file that can't be put back by themselves.
    /// The whole old version is in this file.
    OldVersionAt(PathBuf),
    /// We never change these files back.
    Ssh(Difference),
    /// A command in the settings of Claude Code. We don't change those.
    ClaudeRunsIt,
    /// The folder of the keys for administrators, which can't go as long as those are in it.
    HoldsAdminKeys,
    /// We don't start this uninstall command: its program isn't there, or with admin rights, it
    /// could be anyone's.
    Uninstaller {
        command: String,
        is_there: bool,
    },
    /// A registry key with this one in it, and the other receipt that it belongs to, if any.
    HoldsKey(String, Option<String>),
    /// Nobody noted what was in this registry key, or it can't be read now.
    HoldsUnknownKeys,
    /// It couldn't be opened during the install, so there is no telling what is new in it.
    MayHaveChanged,
    /// It isn't in a watched place, so it needs a yes of its own.
    Elsewhere {
        declined: bool,
    },
    /// It was new, but only its place ties it to the install. You could have made it.
    MaybeYours {
        declined: bool,
    },
}

impl KeepReason {
    /// Whether the removal isn't finished as long as this is there.
    pub fn is_open(&self) -> bool {
        use KeepReason::*;
        matches!(
            self,
            Unreadable
                | Refused(_)
                | OldVersionAt(_)
                | WrongBackup
                | LeadsElsewhere
                | Uninstaller { .. }
                | Elsewhere { declined: false }
                | MaybeYours { declined: false }
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Thing {
    Path(PathBuf),
    /// Lines in a settings file.
    Lines(PathBuf, Vec<Edit>),
    /// A file for SSH, and what is still in it from the install.
    Ssh(PathBuf, ssh::New),
    /// The settings of Claude Code, and what they start since the install.
    Commands(PathBuf, Vec<agent_settings::Command>),
    PathEntry(Scope, String),
    Item(SystemItem),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub what: Thing,
    pub reason: KeepReason,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemovalPlan {
    pub steps: Vec<Step>,
    pub kept: Vec<Kept>,
    /// What the install replaced without a copy, and is no longer there.
    pub lost: Vec<Thing>,
    /// Changes in the caches of package managers.
    pub downloads: Downloads,
    /// How many changes are probably from other programs.
    pub unsure: usize,
    /// How many changes on the disks are maybe your own work.
    pub elsewhere: usize,
    /// What steps change in a settings file, to show it.
    pub edits: Vec<(Step, Vec<Edit>)>,
}

impl RemovalPlan {
    pub fn needs_admin(&self, places: &Places) -> bool {
        self.steps.iter().any(|step| step.needs_admin(places))
    }

    /// Works out what will be written in settings files. Those where that can't be trusted stay.
    pub fn check_settings(
        &mut self,
        now: &Snapshot,
        originals: &Originals,
        places: &Places,
        is_admin: bool,
    ) {
        for step in std::mem::take(&mut self.steps) {
            let (path, new) = match &step {
                Step::RestoreFile { path, .. } => (path, originals.get(path).cloned()),
                Step::RemoveLines { path, edits } => {
                    let text = now.settings.get(path);
                    (path, text.map(|text| cut(text, edits).0))
                }
                Step::Trash { path, .. } if places.is_settings_file(path) => (path, None),
                _ => {
                    self.steps.push(step);
                    continue;
                }
            };
            if is_admin && places.leads_elsewhere(path) {
                self.keep(Thing::Path(path.clone()), KeepReason::LeadsElsewhere);
                continue;
            }
            if let Some(new) = new {
                let edit = settings_edit(path, now.settings.get(path), &new);
                self.edits.push((step.clone(), edit.edits));
            } else if !matches!(step, Step::Trash { .. }) {
                self.keep(Thing::Path(path.clone()), KeepReason::WrongBackup);
                continue;
            }
            self.steps.push(step);
        }
        for kept in &mut self.kept {
            if let (Thing::Lines(path, _), KeepReason::OldVersionAt(_)) = (&kept.what, &kept.reason)
                && !originals.contains_key(path)
            {
                kept.reason = KeepReason::WrongBackup;
            }
            // It wasn't read because of that.
            if let (Thing::Path(path), KeepReason::Unreadable) = (&kept.what, &kept.reason)
                && is_admin
                && places.is_settings_file(path)
                && places.leads_elsewhere(path)
            {
                kept.reason = KeepReason::LeadsElsewhere;
            }
        }
    }

    /// Finds the file that each uninstall command starts, so that the list shows what really runs. With
    /// admin rights, only those of an administrator do.
    pub fn find_uninstallers(&mut self, system: &dyn System, is_admin: bool) {
        for step in std::mem::take(&mut self.steps) {
            let Step::OfficialUninstaller {
                id,
                program,
                command,
            } = step
            else {
                self.steps.push(step);
                continue;
            };
            let (name, rest) = split_command(&command);
            let file = system.find_uninstaller(&name);
            let whole = file.as_ref().and_then(|file| join_command(file, &rest));
            let item = SystemItem {
                kind: ItemKind::InstalledProgram,
                id,
                value: format!("{program}\n{command}"),
            };
            match whole {
                Some(command) if !is_admin || is_of_an_admin(&item, &command, system) => {
                    self.steps.push(Step::OfficialUninstaller {
                        id: item.id,
                        program,
                        command,
                    });
                }
                whole => {
                    let is_there = whole.is_some();
                    let command = whole.unwrap_or(command);
                    let reason = KeepReason::Uninstaller { command, is_there };
                    self.keep(Thing::Item(item), reason);
                }
            }
        }
    }

    /// Notes what you wanted to keep.
    pub fn note_declined(&mut self, paths: &[PathBuf], places: &Places) {
        for kept in &mut self.kept {
            let (KeepReason::Elsewhere { declined } | KeepReason::MaybeYours { declined }) =
                &mut kept.reason
            else {
                continue;
            };
            *declined = match &kept.what {
                Thing::Path(path) => paths.contains(path),
                Thing::Item(item) => paths.iter().any(|path| is_about(item, path, places)),
                _ => false,
            };
        }
    }

    pub fn keep(&mut self, what: Thing, reason: KeepReason) {
        self.kept.push(Kept {
            what,
            reason,
            bytes: 0,
        });
    }
}

/// Whether only an administrator could have chosen what this uninstaller does. Any program can change your
/// own list of programs, and a program of Windows such as `cmd` runs whatever it is given. The command for
/// an app from the Microsoft Store is our own.
fn is_of_an_admin(item: &SystemItem, command: &str, system: &dyn System) -> bool {
    let (program, _) = split_command(command);
    let is_fine = |file: &Path| system.is_from_an_admin(file);
    let hands_on_others = || {
        let mut runs = what_runs(command).into_iter();
        runs.any(|runs| matches!(runs, Runs::File(file) if !is_fine(&file)))
    };
    item.id.starts_with(STORE)
        || item.needs_admin() && is_fine(program.as_ref()) && !hands_on_others()
}

/// `approved` are kept files and folders that the user has agreed to remove after all.
pub fn plan(
    receipt: &Receipt,
    now: &Snapshot,
    others: &[Receipt],
    places: &Places,
    approved: &[PathBuf],
) -> RemovalPlan {
    let changes = &receipt.changes;
    let (downloads, unsure) = downloads::sort_out(&changes.unsure, &places.roots[0]);
    let mut plan = RemovalPlan {
        unsure: unsure.len() + changes.items_unsure.len(),
        downloads,
        elsewhere: changes.elsewhere.others(),
        ..RemovalPlan::default()
    };
    let mut settings = RemovalPlan::default();
    for edit in &changes.settings {
        plan_settings(&receipt.name, edit, now, places, &mut settings);
    }

    let look = Look {
        now: that_matter(changes, now),
        unreadable: &now.files.unreadable,
        shared: others
            .iter()
            .flat_map(|r| {
                let trees = r.changes.added.iter().chain(&r.changes.elsewhere.folders);
                trees
                    .flat_map(|t| &t.entries)
                    .map(|(p, _)| (key(p), r.name.as_str()))
            })
            .collect(),
        maybe_yours: (changes.maybe_yours.clone())
            .unwrap_or_else(|| maybe_yours(receipt, now.admin, places))
            .iter()
            .filter(|path| !approved.contains(path))
            .map(|path| key(path))
            .collect(),
        approved: approved.iter().map(|p| key(p)).collect(),
        settings: changes.settings.iter().map(|e| key(&e.path)).collect(),
        trashed_settings: settings
            .steps
            .iter()
            .filter_map(|step| match step {
                Step::Trash { path, .. } => Some(key(path)),
                _ => None,
            })
            .collect(),
        guard: places.guard(),
        places,
    };
    for tree in &changes.added {
        plan_tree(tree, &look, &mut plan);
    }
    for tree in &changes.elsewhere.folders {
        plan_elsewhere(tree, &look, &mut plan);
    }
    for path in &changes.changed {
        let thing = Thing::Path(path.clone());
        if look.now.contains_key(&key(path)) || look.is_unreadable(path) {
            plan.keep(thing, KeepReason::NoBackup);
        } else {
            plan.lost.push(thing);
        }
    }

    for path in &changes.closed {
        let is_there = look.now.contains_key(&key(path))
            || look.is_unreadable(path)
            || now.settings.contains_key(path)
            || places.roots.contains(path);
        let mut trees = changes.added.iter().flat_map(|tree| &tree.entries);
        // What is in a folder of the install was looked at above.
        if is_there && !trees.any(|(known, _)| same_path(known, path)) {
            plan.keep(Thing::Path(path.clone()), KeepReason::MayHaveChanged);
        }
    }

    // A settings file in a folder that goes as a whole needs no step of its own.
    let covered = |step: &Step| match step {
        Step::Trash { path, .. } => {
            let mut trees = plan.steps.iter();
            trees.any(|s| matches!(s, Step::Trash { path: tree, .. } if is_inside(path, tree)))
        }
        _ => false,
    };
    settings.steps.retain(|step| !covered(step));
    plan.steps.extend(settings.steps);
    plan.kept.extend(settings.kept);

    plan_system(receipt, now, others, &look, &mut plan);
    plan_ssh(&changes.ssh, &now.ssh, &mut plan);
    plan_agent(&changes.agent, &now.agent, &mut plan);
    plan.steps.sort_by_key(order);
    plan
}

/// Programs before their files, and files before the records that point to them.
fn order(step: &Step) -> u8 {
    match step {
        Step::OfficialUninstaller { .. } => 0,
        Step::RemoveItem(item) => match item.kind {
            ItemKind::Package => 1,
            ItemKind::Service | ItemKind::ScheduledTask | ItemKind::Startup => 2,
            ItemKind::EnvVar(_) => 6,
            ItemKind::RegistryKey => 7,
            ItemKind::InstalledProgram | ItemKind::Account => 8,
        },
        Step::Trash { .. } => 3,
        Step::RestoreFile { .. } | Step::RemoveLines { .. } => 4,
        Step::RemovePathEntry(..) => 5,
    }
}

/// Compares path by path, so that a folder comes right before everything inside it.
fn key(path: &Path) -> PathBuf {
    path_key(path).into()
}

/// The files that this receipt could be about, in any spelling. There are many hundred thousand
/// others.
fn that_matter<'a>(changes: &Changes, now: &'a Snapshot) -> BTreeMap<PathBuf, (&'a Path, Entry)> {
    let trees = changes.added.iter().chain(&changes.elsewhere.folders);
    let roots = trees.map(|tree| &tree.root);
    let roots = roots.chain(&changes.changed).chain(&changes.closed);
    let roots: HashSet<PathBuf> = roots.map(|path| key(path)).collect();
    let all = now.files.entries.par_iter().filter_map(|(path, entry)| {
        let key = key(path);
        let is_wanted = key.ancestors().any(|folder| roots.contains(folder));
        is_wanted.then_some((key, (path.as_path(), *entry)))
    });
    // A tree is quicker to build from a list that is in order.
    all.collect::<Vec<_>>().into_iter().collect()
}

struct Look<'a> {
    now: BTreeMap<PathBuf, (&'a Path, Entry)>,
    unreadable: &'a [PathBuf],
    /// What other receipts list, and which receipt that is.
    shared: HashMap<PathBuf, &'a str>,
    /// What only its place ties to the install, unless the user has agreed to it.
    maybe_yours: Vec<PathBuf>,
    approved: HashSet<PathBuf>,
    settings: HashSet<PathBuf>,
    trashed_settings: HashSet<PathBuf>,
    guard: Guard<'a>,
    places: &'a Places,
}

impl Look<'_> {
    /// Whether there is no telling if it is there.
    fn is_unreadable(&self, path: &Path) -> bool {
        let mut unreadable = self.unreadable.iter();
        unreadable.any(|folder| is_inside(path, folder))
    }
}

/// Your own work is on the same disks, so nothing goes there that you haven't agreed to by name.
fn plan_elsewhere(tree: &AddedTree, look: &Look, plan: &mut RemovalPlan) {
    let root = &tree.root;
    let mut agreed = look.places.drives.agreed.iter();
    if agreed.any(|folder| same_path(folder, root)) {
        return plan_tree(tree, look, plan);
    }
    let reason = match look.guard.may_ask(root) {
        Err(refusal) => KeepReason::Refused(refusal),
        Ok(()) if look.is_unreadable(root) => KeepReason::Unreadable,
        Ok(()) if look.now.contains_key(&key(root)) => KeepReason::Elsewhere { declined: false },
        Ok(()) => return,
    };
    let start = key(root);
    let here = look.now.range(start.clone()..);
    let here = here.take_while(|(k, _)| k.starts_with(&start));
    plan.kept.push(Kept {
        what: Thing::Path(root.clone()),
        reason,
        bytes: here.map(|(_, (_, entry))| entry.size).sum(),
    });
}

fn plan_tree(tree: &AddedTree, look: &Look, plan: &mut RemovalPlan) {
    let refuse = |refusal| KeepReason::Refused(refusal);
    // A folder with something protected in it stays, but the rest of what is in it can go.
    if let Err(refusal) = look.guard.check(&tree.root)
        && refusal != Refusal::HoldsProtected
    {
        plan.keep(Thing::Path(tree.root.clone()), refuse(refusal));
        return;
    }
    let root = key(&tree.root);
    let recorded: HashMap<PathBuf, &Entry> =
        tree.entries.iter().map(|(p, e)| (key(p), e)).collect();
    let here = || {
        look.now
            .range(root.clone()..)
            .take_while(|(k, _)| k.starts_with(&root))
    };

    // Why each file has to stay, if it does.
    let mut reasons: HashMap<&Path, KeepReason> = HashMap::new();
    // Folders that can't go as a whole.
    let mut stay: HashSet<&Path> = HashSet::new();
    let is_approved = |k: &Path| {
        let mut folders = k.ancestors().take_while(|a| a.starts_with(&root));
        folders.any(|a| look.approved.contains(a))
    };
    let maybe_yours = look.maybe_yours.iter();
    let maybe_yours: Vec<_> = maybe_yours.filter(|path| path.starts_with(&root)).collect();
    for (k, (_, entry)) in here() {
        if !recorded.contains_key(k) && !look.shared.contains_key(k) {
            let mut folders = k.ancestors().skip(1);
            let known = folders.find(|a| recorded.contains_key(*a));
            // Other programs also use a folder like `.config`. What they put there isn't a
            // leftover, so there is nothing to say or to ask about it.
            if known.is_some_and(|folder| is_shared(folder, look.places))
                && !look.settings.contains(k)
            {
                stay.extend(k.ancestors().take_while(|a| a.starts_with(&root)));
                continue;
            }
        }
        let reason = if let Some(name) = look.shared.get(k) {
            KeepReason::UsedBy(name.to_string())
        } else if look.settings.contains(k) {
            // The settings steps deal with this file, and say so.
            if !look.trashed_settings.contains(k) {
                stay.extend(k.ancestors().take_while(|a| a.starts_with(&root)));
            }
            continue;
        } else {
            match recorded.get(k) {
                Some(old) if *old == entry => {
                    if !maybe_yours.iter().any(|path| k.starts_with(path)) {
                        continue;
                    }
                    KeepReason::MaybeYours { declined: false }
                }
                Some(_) => KeepReason::EditedSince,
                None if entry.kind == Kind::Dir => continue,
                None => KeepReason::AppearedLater,
            }
        };
        let own = matches!(reason, KeepReason::AppearedLater | KeepReason::EditedSince);
        if own && is_approved(k) {
            continue;
        }
        stay.extend(k.ancestors().take_while(|a| a.starts_with(&root)));
        if reason == KeepReason::AppearedLater {
            // Name the new folder rather than each file in it.
            let new_folder = |a: &&Path| a.starts_with(&root) && !recorded.contains_key(*a);
            for folder in k.ancestors().skip(1).take_while(new_folder) {
                reasons.insert(folder, KeepReason::AppearedLater);
            }
        }
        reasons.insert(k, reason);
    }
    let unreadable: Vec<(PathBuf, &PathBuf)> = look
        .unreadable
        .iter()
        .map(|path| (key(path), path))
        .filter(|(k, _)| k.starts_with(&root))
        .collect();
    for (k, path) in &unreadable {
        stay.extend(k.ancestors().take_while(|a| a.starts_with(&root)));
        plan.keep(Thing::Path((*path).clone()), KeepReason::Unreadable);
    }

    let mut groups: HashMap<&Path, usize> = HashMap::new();
    let mut going: Option<&Path> = None;
    for (k, (path, entry)) in here() {
        if let Some(reason) = reasons.get(k.as_path()) {
            let parent = k.parent().and_then(|p| groups.get(p)).copied();
            let group = parent
                .filter(|g| plan.kept[*g].reason == *reason)
                .unwrap_or_else(|| {
                    plan.keep(Thing::Path(path.to_path_buf()), reason.clone());
                    plan.kept.len() - 1
                });
            plan.kept[group].bytes += entry.size;
            groups.insert(k, group);
            continue;
        }
        if stay.contains(k.as_path()) {
            continue;
        }
        if going.is_none_or(|g| !k.starts_with(g)) {
            if let Err(refusal) = look.guard.check(path) {
                if refusal == Refusal::HoldsProtected && is_shared(path, look.places) {
                    continue;
                }
                let keys = look.places.admin_keys.as_deref().and_then(Path::parent);
                let holds_keys = keys.is_some_and(|folder| same_path(folder, path));
                let reason = match refusal {
                    Refusal::HoldsProtected if holds_keys => KeepReason::HoldsAdminKeys,
                    _ => refuse(refusal),
                };
                plan.keep(Thing::Path(path.to_path_buf()), reason);
                continue;
            }
            going = Some(k);
            let path = path.to_path_buf();
            plan.steps.push(Step::Trash {
                path,
                files: 0,
                bytes: 0,
            });
        }
        if let Some(Step::Trash { files, bytes, .. }) = plan.steps.last_mut() {
            *files += usize::from(entry.kind != Kind::Dir);
            *bytes += entry.size;
        }
    }
}

fn plan_settings(
    name: &str,
    edit: &SettingsEdit,
    now: &Snapshot,
    places: &Places,
    plan: &mut RemovalPlan,
) {
    let path = &edit.path;
    if !places.is_settings_file(path) {
        let refused = KeepReason::Refused(Refusal::OutsideWatchedPlaces);
        plan.keep(Thing::Path(path.clone()), refused);
        return;
    }
    if now.files.unreadable.contains(path) {
        plan.keep(Thing::Path(path.clone()), KeepReason::Unreadable);
        return;
    }
    let Some(text) = now.settings.get(path) else {
        // Either you deleted it, which is fine, or the install did.
        if edit.after_hash.is_none() {
            plan.steps.push(Step::RestoreFile {
                path: path.clone(),
                expected: None,
            });
        }
        return;
    };
    let trash = |bytes: usize| Step::Trash {
        path: path.clone(),
        files: 1,
        bytes: bytes as u64,
    };
    let now_hash = Some(hash(text));
    if now_hash == edit.before_hash {
        return;
    }
    if now_hash == edit.after_hash {
        plan.steps.push(if edit.existed() {
            Step::RestoreFile {
                path: path.clone(),
                expected: edit.after_hash,
            }
        } else {
            trash(text.len())
        });
        return;
    }
    let (rest, missing) = cut(text, &edit.edits);
    if edit.after_hash.is_none() || missing.iter().any(|e| !e.lost.is_empty()) {
        // Half of an exchange would leave a file without the old lines and without the new ones.
        let store = Store {
            dir: places.data_dir.clone(),
        };
        let old = KeepReason::OldVersionAt(store.backup_file(name, path));
        plan.keep(Thing::Lines(path.clone(), edit.edits.clone()), old);
        return;
    }
    let empty = rest.iter().all(|b| *b == 0 || b.is_ascii_whitespace());
    if !edit.existed() && empty {
        plan.steps.push(trash(text.len()));
    } else if rest != *text {
        let found = |e: &&Edit| !missing.contains(e);
        plan.steps.push(Step::RemoveLines {
            path: path.clone(),
            edits: edit.edits.iter().filter(found).cloned().collect(),
        });
    }
    if !missing.is_empty() {
        plan.keep(Thing::Lines(path.clone(), missing), KeepReason::EditedSince);
    }
}

/// These files are only ever named, never changed.
fn plan_ssh(changes: &ssh::Changes, now: &ssh::Files, plan: &mut RemovalPlan) {
    for change in &changes.files {
        if let Some((difference, new)) = change.left(now) {
            let file = Thing::Ssh(change.path.clone(), new);
            plan.keep(file, KeepReason::Ssh(difference));
        }
    }
    for path in &changes.not_checked {
        let file = Thing::Ssh(path.clone(), ssh::New::default());
        plan.keep(file, KeepReason::Ssh(Difference::Unknown));
    }
}

/// These settings are also only ever named. If all of the file goes, there is nothing to say.
fn plan_agent(
    changes: &agent_settings::Changes,
    now: &agent_settings::Commands,
    plan: &mut RemovalPlan,
) {
    let goes =
        |step: &Step| matches!(step, Step::Trash { path, .. } if is_inside(&changes.file, path));
    if changes.is_empty() || plan.steps.iter().any(goes) {
        return;
    }
    let left = changes.left(now);
    if !left.is_empty() {
        let commands = Thing::Commands(changes.file.clone(), left);
        plan.keep(commands, KeepReason::ClaudeRunsIt);
    }
    if changes.unclear {
        let file = Thing::Path(changes.file.clone());
        plan.keep(file, KeepReason::MayHaveChanged);
    }
}

fn plan_system(
    receipt: &Receipt,
    now: &Snapshot,
    others: &[Receipt],
    look: &Look,
    plan: &mut RemovalPlan,
) {
    let refused = || KeepReason::Refused(Refusal::NeverTouch);
    let changes = &receipt.changes;
    let unread = &now.system.unread;
    // Copies that were on the PATH before the install, and those that are dealt with below.
    let mut others_copies = changes.path_before.clone().unwrap_or_default();
    for new in &changes.path_added {
        let (scope, entry) = new;
        let thing = Thing::PathEntry(*scope, entry.clone());
        if unread.contains(&ItemKind::EnvVar(*scope)) {
            plan.keep(thing, KeepReason::Unreadable);
            continue;
        }
        if copies(&now.system.path, new) <= copies(&others_copies, new) {
            continue;
        }
        others_copies.push(new.clone());
        let used_by = |r: &&Receipt| copies(&r.changes.path_added, new) > 0;
        if !may_remove_path_entry(entry) {
            plan.keep(thing, refused());
        } else if let Some(other) = others.iter().find(used_by) {
            plan.keep(thing, KeepReason::UsedBy(other.name.clone()));
        } else {
            plan.steps
                .push(Step::RemovePathEntry(*scope, entry.clone()));
        }
    }

    let id = |item: &SystemItem| (item.kind, path_key(item.id.as_ref()));
    let current: HashMap<_, &SystemItem> = now.system.items.iter().map(|i| (id(i), i)).collect();
    let mut shared: HashMap<_, &str> = HashMap::new();
    for other in others {
        shared.extend(
            other
                .changes
                .items_added
                .iter()
                .map(|i| (id(i), other.name.as_str())),
        );
    }
    let mut seen = HashSet::new();
    let mut keys = Keys::new(changes, now, others);
    // A key comes before those in it.
    let mut items: Vec<&SystemItem> = changes.items_added.iter().collect();
    items.sort_by_key(|item| (item.kind == ItemKind::RegistryKey).then_some(item.id.len()));
    for item in items {
        if !seen.insert(id(item)) {
            continue;
        }
        if unread.contains(&item.kind) {
            plan.keep(Thing::Item(item.clone()), KeepReason::Unreadable);
            continue;
        }
        // What this computer says now, not what the receipt says.
        let Some(real) = current.get(&id(item)) else {
            // Only an administrator can look, so it may well be there. This makes the removal ask
            // for admin rights, instead of saying that all is gone.
            if item.kind == ItemKind::ScheduledTask && item.needs_admin() && !now.admin {
                plan.steps.push(Step::RemoveItem(item.clone()));
            }
            continue;
        };
        let thing = Thing::Item((*real).clone());
        // What a task runs is only in the receipt.
        let is_same = real.value == item.value || item.kind == ItemKind::ScheduledTask;
        let is_program = item.kind == ItemKind::InstalledProgram;
        let mut maybe_yours = look.maybe_yours.iter();
        if !may_remove_item(real) {
            plan.keep(thing, refused());
        } else if maybe_yours.any(|path| is_about(real, path, look.places)) {
            plan.keep(thing, KeepReason::MaybeYours { declined: false });
        } else if let Some(name) = shared.get(&id(item)) {
            plan.keep(thing, KeepReason::UsedBy(name.to_string()));
        } else if item.kind == ItemKind::RegistryKey {
            keys.plan(item, plan);
        } else if let Some(command) = real.uninstall_command() {
            plan.steps.push(Step::OfficialUninstaller {
                id: real.id.clone(),
                program: real.program_name().to_string(),
                command,
            });
        } else if !is_same && !is_program {
            plan.keep(thing, KeepReason::EditedSince);
        } else {
            plan.steps.push(Step::RemoveItem((*real).clone()));
        }
    }
    for change in &changes.items_changed {
        match current.get(&id(&change.item)) {
            Some(real) if real.value == change.before => {}
            Some(real) => plan.keep(Thing::Item((*real).clone()), KeepReason::NoBackup),
            None if unread.contains(&change.item.kind) => {
                plan.keep(Thing::Item(change.item.clone()), KeepReason::NoBackup)
            }
            None => plan.lost.push(Thing::Item(change.item.clone())),
        }
    }
}

/// A registry key goes with everything in it, so all of that has to be the install's own.
struct Keys<'a> {
    now: &'a KeysInside,
    /// What was in the keys of the install right after it.
    noted: &'a KeysInside,
    /// All keys of the install, in small letters.
    own: HashSet<String>,
    /// Those of other receipts, and which receipt that is.
    others: HashMap<String, &'a str>,
    /// Keys that are dealt with, and so is everything in them.
    done: Vec<&'a str>,
}

impl<'a> Keys<'a> {
    fn new(changes: &'a Changes, now: &'a Snapshot, others: &'a [Receipt]) -> Keys<'a> {
        fn ids(changes: &Changes) -> impl Iterator<Item = String> {
            let items = changes.items_added.iter();
            let keys = items.filter(|item| item.kind == ItemKind::RegistryKey);
            keys.map(|key| key.id.to_lowercase())
        }
        let inside = changes.keys_inside.values().flatten();
        let of = |other: &'a Receipt| ids(&other.changes).map(|id| (id, other.name.as_str()));
        Keys {
            now: &now.keys_inside,
            noted: &changes.keys_inside,
            own: inside
                .map(|id| id.to_lowercase())
                .chain(ids(changes))
                .collect(),
            others: others.iter().flat_map(of).collect(),
            done: Vec::new(),
        }
    }

    fn plan(&mut self, key: &'a SystemItem, plan: &mut RemovalPlan) {
        if self.done.iter().any(|done| is_in_key(&key.id, done)) {
            return;
        }
        self.done.push(&key.id);
        let Some(inside) = self.now.get(&key.id) else {
            plan.keep(Thing::Item(key.clone()), KeepReason::HoldsUnknownKeys);
            return;
        };
        let Some(reason) = self.reason_to_stay(key, inside) else {
            plan.steps.push(remove_key(&key.id, inside));
            return;
        };
        let is_known = reason != KeepReason::HoldsUnknownKeys;
        plan.keep(Thing::Item(key.clone()), reason);
        // What is the install's own in there goes by itself.
        let mut gone: Vec<&str> = Vec::new();
        for id in inside.iter().filter(|id| is_known && may_remove_key(id)) {
            let known = gone.iter().any(|gone| is_in_key(id, gone));
            if !known && self.is_ours(id) && inside_of(id, inside).all(|id| self.is_ours(id)) {
                plan.steps.push(remove_key(id, inside));
                gone.push(id);
            }
        }
    }

    fn is_ours(&self, id: &str) -> bool {
        let id = id.to_lowercase();
        self.own.contains(&id) && !self.others.contains_key(&id)
    }

    fn reason_to_stay(&self, key: &SystemItem, inside: &BTreeSet<String>) -> Option<KeepReason> {
        let foreign = |id: &&String| self.others.contains_key(&id.to_lowercase());
        if let Some(id) = inside.iter().find(foreign) {
            let name = self.others[&id.to_lowercase()].to_string();
            return Some(KeepReason::HoldsKey(id.clone(), Some(name)));
        }
        let new = inside.iter().find(|id| !self.is_ours(id))?;
        Some(match self.noted.contains_key(&key.id) {
            true => KeepReason::HoldsKey(new.clone(), None),
            false => KeepReason::HoldsUnknownKeys,
        })
    }
}

fn inside_of<'a>(key: &'a str, all: &'a BTreeSet<String>) -> impl Iterator<Item = &'a String> {
    all.iter().filter(move |id| is_in_key(id, key))
}

/// The step lists what is in the key, so that nothing else can go with it.
fn remove_key(key: &str, all: &BTreeSet<String>) -> Step {
    let inside: Vec<&str> = inside_of(key, all).map(String::as_str).collect();
    Step::RemoveItem(SystemItem {
        kind: ItemKind::RegistryKey,
        id: key.into(),
        value: inside.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::{AddedTree, hash, look_into_keys};
    use crate::snapshot::Entry;
    use crate::system::SystemState;
    use crate::test_pc::Pc;
    use crate::test_support::link_dir;
    use std::fs;

    fn removal(pc: &Pc, receipt: &Receipt, others: &[Receipt]) -> RemovalPlan {
        plan(receipt, &pc.take(), others, &pc.places, &[])
    }

    fn trashed(plan: &RemovalPlan) -> Vec<PathBuf> {
        let path = |step: &Step| match step {
            Step::Trash { path, .. } => Some(path.clone()),
            _ => None,
        };
        plan.steps.iter().filter_map(path).collect()
    }

    fn kept(plan: &RemovalPlan) -> Vec<(PathBuf, KeepReason)> {
        let path = |kept: &Kept| match &kept.what {
            Thing::Path(path) | Thing::Lines(path, _) => (path.clone(), kept.reason.clone()),
            other => panic!("{other:?}"),
        };
        plan.kept.iter().map(path).collect()
    }

    fn nvm(pc: &Pc) -> Receipt {
        pc.install("nvm", || {
            for file in ["nvm.sh", "bin/node", "bin/npm"] {
                pc.write(&format!("home/.nvm/{file}"), "12345");
            }
        })
    }

    /// What goes at once, and what needs a question, because only its place ties it to the install.
    fn sorted(pc: &Pc, receipt: &Receipt) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let plan = removal(pc, receipt, &[]);
        let asked = kept(&plan).into_iter().filter_map(|(path, reason)| {
            matches!(reason, KeepReason::MaybeYours { declined: false }).then_some(path)
        });
        (trashed(&plan), asked.collect())
    }

    /// Each line is a new file or folder, with `+` if something ties it to the install.
    fn check_ties(command: &str, before: &[&str], new: &str) {
        let pc = Pc::new();
        for file in before {
            pc.write(file, "old");
        }
        let lines = new.lines().filter_map(|line| line.trim().split_once(' '));
        let lines: Vec<(&str, &str)> = lines.collect();
        let names = crate::run::names_in(command);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let shot = pc.take();
        for (_, name) in &lines {
            match name.strip_suffix('/') {
                Some(folder) => pc.write(&format!("{folder}/x"), "1"),
                None => pc.write(name, "1"),
            }
        }
        let changes = pc.changes(&shot, &names);
        let receipt = Receipt {
            commands: vec![command.into()],
            changes,
            ..pc.install("nothing", || {})
        };
        let (goes, asked) = sorted(&pc, &receipt);
        for (sign, name) in lines {
            let path = pc.path(name.trim_end_matches('/'));
            let is_in = |list: &[PathBuf]| list.iter().any(|root| is_inside(&path, root));
            let wanted = (sign == "+", sign == "?");
            assert_eq!((is_in(&goes), is_in(&asked)), wanted, "{command}: {name}");
        }
    }

    #[test]
    fn a_place_and_a_shared_word_are_no_tie() {
        check_ties(
            "npm install -g @anthropic-ai/claude-code",
            &[
                "home/AppData/Roaming/Claude/old.json",
                "home/AppData/Roaming/npm/node_modules/npm/x",
                "home/.local/bin/old",
            ],
            "+ home/AppData/Roaming/npm/node_modules/@anthropic-ai/
             + home/AppData/Roaming/npm/claude.cmd
             ? home/AppData/Roaming/Claude/new-chat.json
             ? home/AppData/Roaming/my-game/
             ? home/.local/bin/my-script",
        );
        check_ties(
            "curl -fsSL https://get.docker.com | sh",
            &["home/.config/old/x", "home/.claude/skills/old/x"],
            "+ home/.docker/
             + home/.config/docker/
             ? home/.config/docker-notes/
             ? home/.claude/skills/docker-help/
             ? home/.brand-new/",
        );
    }

    #[test]
    fn the_name_of_the_tool_is_a_tie_in_any_common_spelling() {
        for (command, name) in [
            ("curl https://sh.rustup.rs | sh", "home/.rustup/"),
            (r".\rustup-init.exe", "home/.rustup/"),
            ("curl https://bun.sh/install | bash", "home/.bun/"),
            (
                "curl https://astral.sh/uv/install.sh | sh",
                "home/.local/bin/uv",
            ),
            ("bash install-nvm.sh", "home/.nvm/"),
            (
                r"C:\me\VSCodeUserSetup-x64-1.99.1.exe",
                "home/AppData/Local/Programs/Microsoft VS Code/",
            ),
            (
                r"C:\me\python-3.14.1-amd64.exe",
                "home/AppData/Local/Programs/Python314/",
            ),
            (
                "brew install --cask visual-studio-code",
                "programs/Visual Studio Code.app/",
            ),
        ] {
            check_ties(
                command,
                &[
                    "home/.local/bin/old",
                    "home/AppData/Local/Programs/old/x",
                    "programs/old/x",
                ],
                &format!("+ {name}"),
            );
        }
    }

    /// Nobody else puts things there, and what a package needs has other names.
    #[test]
    fn what_is_in_a_folder_of_a_package_manager_is_never_asked_about() {
        check_ties(
            "pip install black",
            &[
                "home/.local/lib/python3.12/site-packages/pip/x",
                "home/miniconda3/Scripts/pip.exe",
            ],
            "+ home/.local/lib/python3.12/site-packages/black/
             + home/.local/lib/python3.12/site-packages/click/
             + home/miniconda3/Scripts/dmypy.exe",
        );
        // The folders around it can be as new as the package.
        check_ties(
            "pip install black",
            &["home/x"],
            "+ home/.local/lib/python3.12/site-packages/click/
             ? home/.local/bin/my-script",
        );
        check_ties(
            "npm install -g cowsay",
            &["home/x"],
            "+ home/AppData/Roaming/npm/cowthink
             ? home/AppData/Roaming/my-game/",
        );
        check_ties(
            "cargo install ripgrep",
            &[
                "home/.cargo/bin/cargo",
                "programs/bin/old",
                "programs/Cellar/old/x",
            ],
            "+ home/.cargo/bin/rg
             + programs/Cellar/pcre2/
             ? programs/bin/anything",
        );
    }

    #[test]
    fn what_something_of_the_install_leads_to_is_tied_to_it() {
        let pc = Pc::new();
        pc.write("home/.bashrc", "mine\n");
        pc.write("home/.local/bin/old", "mine");
        pc.system.set_admin(false).unwrap();
        let receipt = pc.install("demo", || {
            pc.write("home/.demo/bin/demo", "1");
            for folder in [".engine", ".sdk", ".mine"] {
                pc.write(&format!("home/{folder}/x"), "1");
            }
            pc.write("home/.local/bin/env", "1");
            let app = pc.path("home/.demo/bin/demo");
            pc.write(
                "home/.local/bin/other",
                &format!("exec '{}'", app.display()),
            );
            pc.write("home/.local/bin/mine", "exec something");
            pc.write(
                "home/.bashrc",
                "mine\n. \"$HOME/.local/bin/env\"\nexport SDK=~/.sdk\n",
            );
            let entry = pc.path("home/.engine/bin").to_string_lossy().into_owned();
            let state = SystemState {
                path: vec![(Scope::User, entry)],
                ..SystemState::default()
            };
            pc.system.write(&state).unwrap();
        });
        let (goes, asked) = sorted(&pc, &receipt);
        for name in [
            ".demo",
            ".engine",
            ".sdk",
            ".local/bin/env",
            ".local/bin/other",
        ] {
            assert!(
                goes.contains(&pc.path(&format!("home/{name}"))),
                "{name} {goes:?}"
            );
        }
        assert_eq!(
            asked,
            [pc.path("home/.local/bin/mine"), pc.path("home/.mine")]
        );
    }

    #[test]
    fn what_is_linked_into_a_folder_of_the_install_is_tied_to_it() {
        let pc = Pc::new();
        pc.write("programs/bin/old", "mine");
        pc.write("elsewhere/x", "mine");
        let receipt = pc.install("demo", || {
            pc.write("programs/Cellar/demo/1.0/x", "1");
            link_dir(
                &pc.path("programs/Cellar/demo/1.0"),
                &pc.path("programs/bin/other"),
            );
            link_dir(&pc.path("elsewhere"), &pc.path("programs/bin/mine"));
        });
        let (goes, asked) = sorted(&pc, &receipt);
        assert!(goes.contains(&pc.path("programs/bin/other")), "{goes:?}");
        assert_eq!(asked, [pc.path("programs/bin/mine")]);
    }

    /// The installer of uv also brings `uvx`, and nothing else shows that. People write scripts, and hardly
    /// ever a program that was compiled.
    #[test]
    fn a_program_next_to_the_tool_that_begins_with_its_name_is_tied_to_it() {
        let systems = [("\x7fELF", ""), ("MZ", ".exe")];
        for ((start, end), is_admin) in systems
            .into_iter()
            .flat_map(|one| [(one, true), (one, false)])
        {
            let pc = Pc::new();
            pc.system.set_admin(is_admin).unwrap();
            pc.write("home/.local/bin/old", "old");
            let file = |name: &str| format!("home/.local/bin/{name}{end}");
            let receipt = pc.install("uv", || {
                for name in ["uv", "uvx", "other"] {
                    pc.write(&file(name), start);
                }
                pc.write("home/.local/bin/uv-backup.sh", "#!/bin/sh");
            });
            let (goes, mut asked) = sorted(&pc, &receipt);
            for name in ["uv", "uvx"] {
                assert!(goes.contains(&pc.path(&file(name))), "{name}: {goes:?}");
            }
            let mut wanted = [
                pc.path(&file("other")),
                pc.path("home/.local/bin/uv-backup.sh"),
            ];
            wanted.sort();
            asked.sort();
            assert_eq!(asked, wanted);
        }
    }

    /// A service that you made yourself starts a script that you made yourself.
    #[test]
    fn a_service_of_something_that_may_be_yours_stays_with_it() {
        let pc = Pc::new();
        pc.write("home/.config/systemd/user/old.service", "mine");
        let service = |name: &str, program: &str| SystemItem {
            kind: ItemKind::Service,
            id: format!("user:{name}.service"),
            value: pc.path(program).to_string_lossy().into_owned(),
        };
        let mine = service("backup", "home/.local/bin/backup");
        let its = service("demo", "home/.demo/demo");
        let receipt = pc.install("demo", || {
            pc.write("home/.demo/demo", "1");
            pc.write("home/.local/bin/backup", "1");
            for name in ["backup", "demo"] {
                pc.write(&format!("home/.config/systemd/user/{name}.service"), "1");
            }
            let state = SystemState {
                items: [mine.clone(), its.clone()].into(),
                ..SystemState::default()
            };
            pc.system.write(&state).unwrap();
        });
        let plan = removal(&pc, &receipt, &[]);
        assert!(plan.steps.contains(&Step::RemoveItem(its)), "{plan:?}");
        let stays = Kept {
            what: Thing::Item(mine.clone()),
            reason: KeepReason::MaybeYours { declined: false },
            bytes: 0,
        };
        assert!(plan.kept.contains(&stays), "{plan:?}");
        // It goes with its files, if you agree to those.
        let agreed: Vec<PathBuf> = plan
            .kept
            .iter()
            .filter_map(|kept| match &kept.what {
                Thing::Path(path) => Some(path.clone()),
                _ => None,
            })
            .collect();
        let plan = super::plan(&receipt, &pc.take(), &[], &pc.places, &agreed);
        assert!(plan.steps.contains(&Step::RemoveItem(mine)), "{plan:?}");
        assert!(plan.kept.is_empty(), "{plan:?}");
    }

    #[test]
    fn a_job_of_the_administrator_is_not_called_gone() {
        let pc = Pc::new();
        let mut receipt = pc.install("demo", || pc.write("home/.demo/x", "1"));
        let job = SystemItem {
            kind: ItemKind::ScheduledTask,
            id: "root's cron @daily /opt/demo/x".into(),
            value: "/opt/demo/x".into(),
        };
        receipt.changes.items_added = vec![job.clone()];
        let mut now = pc.take();
        now.admin = false;
        let step = Step::RemoveItem(job.clone());
        let has_step = |now: &Snapshot| {
            let plan = plan(&receipt, now, &[], &pc.places, &[]);
            (plan.steps.contains(&step), plan.needs_admin(&pc.places))
        };
        assert_eq!(has_step(&now), (true, true));
        // An administrator sees that it isn't there.
        now.admin = true;
        assert_eq!(has_step(&now), (false, false));
        now.system.items.insert(job);
        assert_eq!(has_step(&now), (true, true));
    }

    #[test]
    fn knows_what_is_not_only_mine() {
        let pc = Pc::new();
        let step = |kind, id: &str| Step::RemoveItem(item(kind, id, ""));
        let trash = |name: &str| Step::Trash {
            path: pc.path(name),
            files: 1,
            bytes: 1,
        };
        for mine in [
            trash("home/.demo"),
            Step::RemovePathEntry(Scope::User, "x".into()),
            step(ItemKind::EnvVar(Scope::User), "X"),
            step(ItemKind::RegistryKey, r"HKCU\Software\Demo"),
        ] {
            assert!(!mine.reaches_others(&pc.places), "{mine:?}");
        }
        for others in [
            Step::OfficialUninstaller {
                id: r"HKCU\x".into(),
                program: "Demo".into(),
                command: "x".into(),
            },
            trash("programs/demo"),
            Step::RestoreFile {
                path: pc.path("etc/profile"),
                expected: None,
            },
            Step::RemoveLines {
                path: pc.path("etc/profile"),
                edits: Vec::new(),
            },
            Step::RemovePathEntry(Scope::Machine, "x".into()),
            step(ItemKind::EnvVar(Scope::Machine), "X"),
            step(ItemKind::RegistryKey, r"HKLM\Software\Demo"),
            step(ItemKind::Service, "demo"),
            step(ItemKind::ScheduledTask, r"\Demo"),
            step(ItemKind::Package, "apt:demo"),
        ] {
            assert!(others.reaches_others(&pc.places), "{others:?}");
        }
    }

    /// A real receipt never has two records for one file. In a fake one, both have to be seen.
    #[test]
    fn two_edits_of_one_file_are_both_shown() {
        let pc = Pc::new();
        pc.write(BASHRC, "A\nB\n");
        let edit = |added: &str, lost: &str| SettingsEdit {
            path: pc.path(BASHRC),
            before_hash: Some(1),
            edits: vec![Edit {
                added: added.into(),
                lost: lost.into(),
            }],
            after_hash: Some(2),
        };
        let mut receipt = nvm(&pc);
        receipt.changes.settings = vec![edit("A\n", "evil\n"), edit("B\n", "")];
        let now = pc.take();
        let mut plan = plan(&receipt, &now, &[], &pc.places, &[]);
        plan.check_settings(&now, &Originals::new(), &pc.places, false);
        let shown = crate::report::preview(&plan, &pc.places.roots[0], true);
        for line in ["+ evil", "- A", "- B"] {
            assert!(shown.contains(line), "{line}: {shown}");
        }
    }

    #[test]
    fn untouched_folder_is_trashed_whole() {
        let pc = Pc::new();
        let receipt = nvm(&pc);
        let plan = removal(&pc, &receipt, &[]);
        let path = pc.path("home/.nvm");
        assert_eq!(
            plan.steps,
            [Step::Trash {
                path,
                files: 3,
                bytes: 15
            }]
        );
        assert!(plan.kept.is_empty() && !plan.needs_admin(&pc.places));
    }

    #[test]
    fn later_files_are_kept() {
        let pc = Pc::new();
        let receipt = nvm(&pc);
        pc.write("home/.nvm/my-notes.txt", "mine");
        pc.write("home/.nvm/data/deep/db", "1234567");
        fs::create_dir_all(pc.path("home/.nvm/empty/inside")).unwrap();
        let plan = removal(&pc, &receipt, &[]);
        assert_eq!(
            trashed(&plan),
            ["bin", "empty", "nvm.sh"].map(|f| pc.path("home/.nvm").join(f))
        );
        // A new folder is one line, not one per file.
        let later = ["data", "my-notes.txt"]
            .map(|f| (pc.path("home/.nvm").join(f), KeepReason::AppearedLater));
        assert_eq!(kept(&plan), later);
        assert_eq!(plan.kept[0].bytes, 7);
    }

    #[test]
    fn a_file_changed_since_is_kept() {
        let pc = Pc::new();
        let receipt = nvm(&pc);
        pc.write("home/.nvm/bin/npm", "my own version");
        let plan = removal(&pc, &receipt, &[]);
        assert_eq!(
            kept(&plan),
            [(pc.path("home/.nvm/bin/npm"), KeepReason::EditedSince)]
        );
        assert_eq!(
            trashed(&plan),
            ["bin/node", "nvm.sh"].map(|f| pc.path(&format!("home/.nvm/{f}")))
        );
    }

    #[test]
    fn approved_files_go_too_but_only_those() {
        let pc = Pc::new();
        let receipt = nvm(&pc);
        pc.write("home/.nvm/data/db", "1");
        pc.write("home/.nvm/notes", "1");
        let approve =
            |names: &[&str]| -> Vec<PathBuf> { names.iter().map(|n| pc.path(n)).collect() };
        let some = plan(
            &receipt,
            &pc.take(),
            &[],
            &pc.places,
            &approve(&["home/.nvm/data"]),
        );
        assert_eq!(
            kept(&some),
            [(pc.path("home/.nvm/notes"), KeepReason::AppearedLater)]
        );
        assert!(trashed(&some).contains(&pc.path("home/.nvm/data")));
        let all = plan(
            &receipt,
            &pc.take(),
            &[],
            &pc.places,
            &approve(&["home/.nvm/data", "home/.nvm/notes"]),
        );
        assert_eq!(trashed(&all), [pc.path("home/.nvm")]);
        // Approval is for the install's own folders. It opens nothing else.
        let elsewhere = plan(&receipt, &pc.take(), &[], &pc.places, &approve(&["home"]));
        let own = ["bin", "nvm.sh"].map(|f| pc.path("home/.nvm").join(f));
        assert_eq!(trashed(&elsewhere), own);
    }

    #[test]
    fn shared_item_is_kept() {
        let pc = Pc::new();
        let receipt = nvm(&pc);
        let same = Receipt {
            name: "other".into(),
            ..receipt.clone()
        };
        let plan = removal(&pc, &receipt, &[same]);
        assert!(plan.steps.is_empty(), "{:?}", plan.steps);
        assert_eq!(
            kept(&plan),
            [(pc.path("home/.nvm"), KeepReason::UsedBy("other".into()))]
        );
    }

    #[test]
    fn what_another_install_put_inside_is_kept() {
        let pc = Pc::new();
        let first = nvm(&pc);
        let second = pc.install("yarn", || pc.write("home/.nvm/bin/yarn", "1"));
        assert_eq!(second.changes.added[0].root, pc.path("home/.nvm/bin/yarn"));
        let plan = removal(&pc, &first, std::slice::from_ref(&second));
        assert_eq!(
            kept(&plan),
            [(
                pc.path("home/.nvm/bin/yarn"),
                KeepReason::UsedBy("yarn".into())
            )]
        );
        assert!(!trashed(&plan).contains(&pc.path("home/.nvm/bin")));
        // The other way round, only its own file goes.
        assert_eq!(
            trashed(&removal(&pc, &second, &[first])),
            [pc.path("home/.nvm/bin/yarn")]
        );
    }

    #[test]
    fn folder_that_cannot_be_read_is_kept() {
        let pc = Pc::new();
        let receipt = nvm(&pc);
        let mut now = pc.take();
        now.files.unreadable.push(pc.path("home/.nvm/bin/secret"));
        let plan = plan(&receipt, &now, &[], &pc.places, &[]);
        assert_eq!(
            kept(&plan),
            [(pc.path("home/.nvm/bin/secret"), KeepReason::Unreadable)]
        );
        assert!(!trashed(&plan).contains(&pc.path("home/.nvm/bin")));
    }

    #[test]
    fn folder_swapped_for_a_link_is_left_alone() {
        let pc = Pc::new();
        let receipt = nvm(&pc);
        pc.write("home/precious/node", "12345");
        fs::remove_dir_all(pc.path("home/.nvm/bin")).unwrap();
        link_dir(&pc.path("home/precious"), &pc.path("home/.nvm/bin"));
        let plan = removal(&pc, &receipt, &[]);
        assert_eq!(trashed(&plan), [pc.path("home/.nvm/nvm.sh")]);
        assert_eq!(
            kept(&plan),
            [(pc.path("home/.nvm/bin"), KeepReason::EditedSince)]
        );
    }

    const BASHRC: &str = "home/.bashrc";

    fn profile(pc: &Pc) -> Receipt {
        pc.install("demo", || pc.write(BASHRC, "mine\nexport A=1\n"))
    }

    #[test]
    fn untouched_profile_is_restored() {
        let pc = Pc::new();
        pc.write(BASHRC, "mine\n");
        let receipt = profile(&pc);
        let expected = hash(b"mine\nexport A=1\n");
        let restore = Step::RestoreFile {
            path: pc.path(BASHRC),
            expected: Some(expected),
        };
        assert_eq!(removal(&pc, &receipt, &[]).steps, [restore]);
    }

    #[test]
    fn edited_profile_loses_only_the_added_lines() {
        let pc = Pc::new();
        pc.write(BASHRC, "mine\n");
        let receipt = profile(&pc);
        pc.write(BASHRC, "mine\nexport A=1\nlater\n");
        let plan = removal(&pc, &receipt, &[]);
        let edits = vec![Edit {
            added: b"export A=1\n".to_vec(),
            lost: Vec::new(),
        }];
        assert_eq!(
            plan.steps,
            [Step::RemoveLines {
                path: pc.path(BASHRC),
                edits
            }]
        );
        assert!(plan.kept.is_empty());
    }

    #[test]
    fn changed_added_lines_are_left_alone() {
        let pc = Pc::new();
        pc.write(BASHRC, "mine\n");
        let receipt = profile(&pc);
        pc.write(BASHRC, "mine\nexport A=2\n");
        let plan = removal(&pc, &receipt, &[]);
        assert!(plan.steps.is_empty());
        assert_eq!(kept(&plan), [(pc.path(BASHRC), KeepReason::EditedSince)]);
    }

    #[test]
    fn profile_created_by_the_installer_is_trashed() {
        let pc = Pc::new();
        let receipt = profile(&pc);
        assert_eq!(trashed(&removal(&pc, &receipt, &[])), [pc.path(BASHRC)]);
        // But not once there is something of mine in it.
        pc.write(BASHRC, "mine\nexport A=1\nlater\n");
        let steps = removal(&pc, &receipt, &[]).steps;
        assert!(matches!(steps[..], [Step::RemoveLines { .. }]), "{steps:?}");
    }

    #[test]
    fn new_settings_folder_goes_whole_unless_the_profile_was_edited() {
        let pc = Pc::new();
        let fish = "home/.config/fish/config.fish";
        fs::create_dir_all(pc.path("home/.config")).unwrap();
        let receipt = pc.install("fish", || {
            pc.write(fish, "a=1\n");
            pc.write("home/.config/fish/other", "x");
        });
        let whole = removal(&pc, &receipt, &[]);
        assert_eq!(trashed(&whole), [pc.path("home/.config/fish")]);
        assert_eq!(whole.steps.len(), 1);
        pc.write(fish, "a=1\nmine\n");
        let edited = removal(&pc, &receipt, &[]);
        assert_eq!(trashed(&edited), [pc.path("home/.config/fish/other")]);
        assert!(
            edited.kept.is_empty() && edited.steps.len() == 2,
            "{edited:?}"
        );
    }

    #[test]
    fn overwritten_file_is_kept() {
        let pc = Pc::new();
        pc.write("programs/tool/a", "1");
        let receipt = pc.install("tool", || pc.write("programs/tool/a", "22"));
        let plan = removal(&pc, &receipt, &[]);
        assert!(plan.steps.is_empty());
        assert_eq!(
            kept(&plan),
            [(pc.path("programs/tool/a"), KeepReason::NoBackup)]
        );
    }

    #[test]
    fn things_already_gone_need_nothing() {
        let pc = Pc::new();
        pc.write(BASHRC, "mine\n");
        let receipt = pc.install("nvm", || {
            pc.write("home/.nvm/a", "1");
            pc.write(BASHRC, "mine\nexport A\n");
        });
        fs::remove_dir_all(pc.path("home/.nvm")).unwrap();
        fs::remove_file(pc.path(BASHRC)).unwrap();
        assert_eq!(removal(&pc, &receipt, &[]), RemovalPlan::default());
    }

    #[test]
    fn hostile_receipt_is_refused() {
        let pc = Pc::new();
        pc.write("home/.ssh/id_rsa", "secret");
        pc.write("home/work/thesis.txt", "precious");
        pc.write("elsewhere/x", "1");
        let mut receipt = nvm(&pc);
        let now = pc.take();
        let everything: Vec<(PathBuf, Entry)> = now
            .files
            .entries
            .iter()
            .map(|(p, e)| (p.clone(), *e))
            .collect();
        let up = pc.path("home/.nvm").join("..").join("work");
        let mut roots = ["home", "home/.ssh", "elsewhere", "programs"]
            .map(|r| pc.path(r))
            .to_vec();
        roots.extend([
            up,
            PathBuf::from("C:\\Windows"),
            "/etc/passwd".into(),
            "/".into(),
            "..".into(),
            "".into(),
        ]);
        let tree = |root| AddedTree {
            root,
            entries: everything.clone(),
            bytes: 0,
        };
        let setting = |path| crate::changes::settings_edit(path, None, b"secret");
        receipt.changes = Changes {
            added: roots.into_iter().map(tree).collect(),
            settings: vec![
                setting(&pc.path("home/.ssh/id_rsa")),
                setting(&pc.path("home/work/thesis.txt")),
            ],
            path_added: vec![
                (Scope::Machine, r"C:\Windows\system32".into()),
                (Scope::Machine, r"%SystemRoot%".into()),
            ],
            items_added: vec![SystemItem {
                kind: ItemKind::RegistryKey,
                id: r"HKLM\SYSTEM\CurrentControlSet".into(),
                value: String::new(),
            }],
            ..Changes::default()
        };
        pc.system
            .write(&SystemState {
                path: receipt.changes.path_added.clone(),
                items: receipt.changes.items_added.iter().cloned().collect(),
                ..SystemState::default()
            })
            .unwrap();
        let plan = removal(&pc, &receipt, &[]);
        assert!(plan.steps.is_empty(), "{:?}", plan.steps);
        assert!(
            plan.kept
                .iter()
                .all(|k| matches!(k.reason, KeepReason::Refused(_))),
            "{:?}",
            plan.kept
        );
    }

    #[test]
    fn a_receipt_cannot_reach_outside_its_own_folder() {
        let pc = Pc::new();
        pc.write("home/work/thesis.txt", "precious");
        let mut receipt = nvm(&pc);
        let now = pc.take();
        let stolen = pc.path("home/work/thesis.txt");
        receipt.changes.added[0]
            .entries
            .push((stolen.clone(), now.files.entries[&stolen]));
        assert_eq!(
            trashed(&removal(&pc, &receipt, &[])),
            [pc.path("home/.nvm")]
        );
    }

    fn item(kind: ItemKind, id: &str, value: &str) -> SystemItem {
        SystemItem {
            kind,
            id: id.into(),
            value: value.into(),
        }
    }

    #[test]
    fn official_uninstaller_comes_first() {
        let pc = Pc::new();
        let program = |command: &str| {
            item(
                ItemKind::InstalledProgram,
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Demo",
                &format!("Demo\n{command}"),
            )
        };
        let install = |state: SystemState| {
            pc.install("demo", || {
                pc.write("home/.demo/a", "1");
                pc.system.write(&state).unwrap();
            })
        };
        let state = |items: Vec<SystemItem>| SystemState {
            path: vec![(Scope::User, "bin".into())],
            items: items.into_iter().collect(),
            ..SystemState::default()
        };
        let mut receipt = install(state(vec![
            item(ItemKind::Service, "demo", "x"),
            program("un.exe"),
        ]));
        // Only this computer's own record counts, whatever the receipt says.
        let recorded = receipt
            .changes
            .items_added
            .iter_mut()
            .find(|i| i.kind == ItemKind::InstalledProgram);
        recorded.unwrap().value = "Demo\nformat c:".into();
        let plan = removal(&pc, &receipt, &[]);
        let uninstaller = Step::OfficialUninstaller {
            id: program("").id,
            program: "Demo".into(),
            command: "un.exe".into(),
        };
        assert_eq!(plan.steps[0], uninstaller);
        assert!(matches!(&plan.steps[1], Step::RemoveItem(i) if i.kind == ItemKind::Service));
        assert!(matches!(plan.steps[2], Step::Trash { .. }));
        assert_eq!(
            plan.steps[3],
            Step::RemovePathEntry(Scope::User, "bin".into())
        );
        assert!(plan.needs_admin(&pc.places));

        // Without a command, the entry itself is just a leftover.
        pc.system.write(&state(vec![program("")])).unwrap();
        let steps = removal(&pc, &receipt, &[]).steps;
        assert!(
            matches!(steps.last(), Some(Step::RemoveItem(i)) if i.kind == ItemKind::InstalledProgram)
        );
    }

    #[test]
    fn a_key_that_goes_with_a_bigger_one_has_no_step_of_its_own() {
        let pc = Pc::new();
        let key = |id: &str| item(ItemKind::RegistryKey, &format!(r"HKCU\Software\{id}"), "");
        let (demo, app, two) = (key("Demo"), key(r"Demo\App"), key("Demo2"));
        let state = |items: &[&SystemItem]| SystemState {
            items: items.iter().copied().cloned().collect(),
            ..SystemState::default()
        };
        let mut receipt = pc.install("demo", || {
            pc.system.write(&state(&[&demo, &app, &two])).unwrap()
        });
        // As if a later run had added it, and in any order.
        receipt.changes.items_added.insert(0, app.clone());
        // A program can write its own name in another way later on.
        let again = key(if cfg!(windows) { "DEMO2" } else { "Demo2" });
        pc.system.write(&state(&[&demo, &app, &again])).unwrap();
        let with_app = SystemItem {
            value: app.id.clone(),
            ..demo.clone()
        };
        let steps = [with_app, two].map(Step::RemoveItem);
        let mut now = pc.take();
        look_into_keys(&mut now, &receipt.changes.items_added, &pc.system);
        let plan_with = |now: &Snapshot| plan(&receipt, now, &[], &pc.places, &[]);
        assert_eq!(plan_with(&now).steps, steps);
        // Without a look into the key, there is no telling.
        let blind = Snapshot {
            keys_inside: KeysInside::new(),
            ..now
        };
        let plan = plan_with(&blind);
        assert!(plan.steps.is_empty(), "{:?}", plan.steps);
        assert_eq!(plan.kept[0].reason, KeepReason::HoldsUnknownKeys);
        assert!(!plan.kept[0].reason.is_open());
    }

    #[test]
    fn a_key_that_two_receipts_list_does_not_go_by_itself() {
        let pc = Pc::new();
        let key = |id: &str| item(ItemKind::RegistryKey, &format!(r"HKCU\Software\{id}"), "");
        let (demo, app) = (key("Demo"), key(r"Demo\App"));
        let state = SystemState {
            items: [demo.clone(), app.clone()].into(),
            ..SystemState::default()
        };
        let receipt = pc.install("demo", || pc.system.write(&state).unwrap());
        let mut other = receipt.clone();
        other.name = "other".into();
        other.changes.items_added = vec![app.clone()];
        let plan = plan(&receipt, &pc.take(), &[other], &pc.places, &[]);
        assert!(plan.steps.is_empty(), "{:?}", plan.steps);
        let reason = KeepReason::HoldsKey(app.id, Some("other".into()));
        assert_eq!(plan.kept[0].what, Thing::Item(demo));
        assert_eq!(plan.kept[0].reason, reason);
    }

    #[test]
    fn settings_changed_or_shared_since_are_kept() {
        let pc = Pc::new();
        let var = |id: &str, value: &str| item(ItemKind::EnvVar(Scope::User), id, value);
        let state = |home: &str| SystemState {
            path: vec![(Scope::User, "shared".into()), (Scope::User, "gone".into())],
            items: [var("JAVA_HOME", home), var("JAVA_SHARED", "1")].into(),
            ..SystemState::default()
        };
        let receipt = pc.install("java", || pc.system.write(&state("21")).unwrap());
        let other = Receipt {
            name: "other".into(),
            changes: Changes {
                path_added: vec![(Scope::User, "SHARED".into())],
                items_added: vec![var("JAVA_SHARED", "1")],
                ..Changes::default()
            },
            ..receipt.clone()
        };
        let mut now = state("my own");
        now.path.pop();
        pc.system.write(&now).unwrap();
        let plan = removal(&pc, &receipt, &[other]);
        assert!(plan.steps.is_empty(), "{:?}", plan.steps);
        let reasons: Vec<_> = plan.kept.iter().map(|k| k.reason.clone()).collect();
        let shared = KeepReason::UsedBy("other".into());
        assert_eq!(reasons, [shared.clone(), KeepReason::EditedSince, shared]);
    }
}

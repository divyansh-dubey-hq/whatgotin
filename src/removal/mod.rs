//! Reverses an install: decide first, ask, then act.
pub mod apply;
pub mod lines;
pub mod ourselves;
pub mod plan;
pub mod trash;

use crate::auto;
use crate::changes::{Changes, Snapshot, hash, look_into_keys, take};
use crate::held;
use crate::library::{self, Tool};
use crate::places::{APP, Places, is_inside, path_key, same_path};
use crate::receipt::{Receipt, Store};
use crate::report::{self, Farewell, print};
use crate::run::known_names;
use crate::snapshot::Kind;
use crate::system::{AS_ADMIN, ItemKind, System, SystemItem, expand, sudo};
use anyhow::{Context, bail};
use apply::apply;
use plan::{KeepReason, Originals, RemovalPlan, Step, Thing, plan};
use std::collections::BTreeMap;
use std::io::stdin;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use trash::{SystemTrash, Trash};

pub fn this_trash() -> Box<dyn Trash> {
    #[cfg(debug_assertions)]
    if let Some(dir) = crate::places::test_root() {
        return Box::new(trash::FolderTrash(dir.join("trash")));
    }
    Box::new(SystemTrash)
}

/// Returns whether everything that could go is gone. Without a receipt, the library has to know the
/// tool.
pub fn remove(
    name: &str,
    yes: bool,
    places: &Places,
    system: &mut dyn System,
    trash: &dyn Trash,
    store: &Store,
) -> anyhow::Result<bool> {
    if store.has(name)? {
        return remove_with(None, name, yes, places, system, trash, store);
    }
    let tool = library::find(name)?.with_context(|| {
        format!(
            "there is no receipt called \"{name}\", and the library doesn't know it. See them \
             with: {APP} list, and {APP} list --library"
        )
    })?;
    // Your own receipt knows more, also if you typed another name of the same tool.
    for known in tool.names() {
        if store.has(known)? {
            eprintln!("{APP}: using your receipt \"{known}\"");
            return remove_with(None, known, yes, places, system, trash, store);
        }
    }
    remove_with(Some(&tool), name, yes, places, system, trash, store)
}

/// The same with a tool of the library, or else with the receipt of this name.
pub fn remove_with(
    tool: Option<&Tool>,
    name: &str,
    yes: bool,
    places: &Places,
    system: &mut dyn System,
    trash: &dyn Trash,
    store: &Store,
) -> anyhow::Result<bool> {
    // Asked again later, because our folder could be another one by then.
    let others_could = held::others_can_write(&store.dir);
    let mut places = places.clone();
    // Only what the receipt knows matters.
    places.drives.look_at = Vec::new();
    let home = &places.roots[0].clone();
    // Windows can't move a folder that a program is working in, and that could be us.
    let _ = std::env::set_current_dir(home);

    eprintln!("{APP}: looking at your computer...");
    let look = |receipt: &Receipt, places: &Places, system: &dyn System| {
        let mut now = take(places, system)?;
        look_into_keys(&mut now, &receipt.changes.items_added, system);
        anyhow::Ok(now)
    };
    let (mut receipt, now) = match tool {
        Some(tool) => {
            let now = take(&places, system)?;
            (tool.receipt(&now, &places), now)
        }
        None => {
            let mut receipt = store.load(name)?;
            let names = known_names(&receipt);
            receipt.changes.check_items(names, &places);
            let changes = &receipt.changes;
            let folders = changes.elsewhere.folders.iter().map(|tree| &tree.root);
            let closed = changes.closed.iter();
            let closed = closed.filter(|folder| places.is_elsewhere(folder));
            places.drives.look_at = folders.chain(closed).cloned().collect();
            let now = look(&receipt, &places, system)?;
            (receipt, now)
        }
    };
    if tool.is_some() {
        if receipt.changes == Changes::default() {
            bail!(
                "\"{}\" isn't on this computer, as far as the library knows",
                receipt.name
            );
        }
        print(&report::from_library(&receipt.name))?;
    }
    let originals = match tool {
        Some(_) => Originals::new(),
        None => originals(store, &receipt)?,
    };
    let others = others(store, &receipt)?;
    // Nobody can change the library, but it only knows where things usually are.
    let others_could = others_could || held::others_can_write(&store.dir) || tool.is_some();
    let is_admin = system.is_admin();
    let decide = |receipt: &Receipt,
                  now: &Snapshot,
                  places: &Places,
                  approved: &[PathBuf],
                  system: &dyn System| {
        let mut plan = plan(receipt, now, &others, places, approved);
        if tool.is_some() {
            library::keep_yours(&mut plan, approved);
        }
        plan.check_settings(now, &originals, places, is_admin);
        plan.find_uninstallers(system, is_admin);
        plan
    };
    let first = decide(&receipt, &now, &places, &[], system);
    let must_read =
        is_admin && first.steps.iter().any(|step| step.reaches_others(&places)) && others_could;
    print(&report::preview(&first, home, must_read))?;
    if must_read && yes {
        let why = match tool {
            Some(_) => "the library only knows where things usually are",
            None => "any program could have changed the record that says what to do",
        };
        bail!(
            "nothing was removed. With admin rights this changes more than your own things, and \
             {why}. So please read the list, and run this again without --yes"
        );
    }
    let is_left = |reason: &KeepReason| matches!(reason, KeepReason::Uninstaller { .. });
    if yes && first.kept.iter().any(|kept| is_left(&kept.reason)) {
        bail!(
            "nothing was removed, because an uninstaller has to go first and can't be started. \
             Run it yourself. Or run this again without --yes, to remove the rest"
        );
    }
    let uninstallers: Vec<_> = first
        .steps
        .iter()
        .filter(|step| matches!(step, Step::OfficialUninstaller { .. }))
        .collect();
    if yes && tool.is_some() && !uninstallers.is_empty() {
        bail!(
            "nothing was removed. An uninstaller deletes things for good, and maybe also what may \
             be yours. So please read the list, and run this again without --yes"
        );
    }
    if ourselves::is_in(&first.steps, &places) {
        print(&report::receipts_left(others.len()))?;
        if auto::is_on(&places, is_admin) {
            print("This also turns off the automatic receipts in Claude Code.\n")?;
        }
    }
    if uninstallers.is_empty() {
        check_admin(&first, &places, system, name, "Nothing was removed")?;
    }
    if !first.steps.is_empty() && !yes && !go_ahead(&first, home, must_read)? {
        eprintln!("Nothing was changed.");
        return Ok(false);
    }
    let mut declined = Vec::new();
    if !yes {
        let may_go = |path: &Path| is_admin || !places.needs_admin(path);
        let answers = ask_about_elsewhere(&first, &receipt, home, may_go, name)?;
        (places.drives.agreed, declined) = answers;
    }
    let approved = match tool {
        _ if yes => Vec::new(),
        Some(_) => ask_about_each(&first, home)?,
        None if places.drives.agreed.is_empty() => ask_about_later_files(&first)?,
        None => ask_about_later_files(&decide(&receipt, &now, &places, &[], system))?,
    };
    let mut agreed = decide(&receipt, &now, &places, &approved, system);
    agreed.note_declined(&declined);
    let runs_them = |plan: &RemovalPlan| -> anyhow::Result<bool> {
        Ok(tool.is_none() || uninstallers.is_empty() || ask_about_uninstallers(plan, home)?)
    };
    if tool.is_some() && agreed.steps.is_empty() || !runs_them(&agreed)? {
        eprintln!("Nothing was changed.");
        return Ok(false);
    }
    if agreed.steps.is_empty() {
        return nothing_to_do(&receipt, &agreed, yes, store);
    }

    // Someone could have put a link in our folder while the question was open.
    store.refuse_links_of(name)?;
    for step in uninstallers {
        run_official(step, system)?;
        forget(&mut receipt.changes, step);
        if tool.is_none() {
            store.save(&receipt, &BTreeMap::new())?;
        }
    }
    // Look again: the uninstaller did some of the work, and time has passed.
    let now = look(&receipt, &places, system)?;
    let mut last = decide(&receipt, &now, &places, &approved, system);
    last.note_declined(&declined);
    if !last
        .steps
        .iter()
        .all(|step| was_agreed(step, &agreed, &now))
    {
        bail!("something changed while waiting for your answer. Run this again to see what");
    }
    check_admin(&last, &places, system, name, "Nothing else was removed")?;

    let saved_as = receipt.name.clone();
    // The settings steps look for lines and PATH entries, not for one certain file. A second try
    // must not take out your own identical line, so note right away which ones are done.
    let mut note = |step: &Step| {
        forget(&mut receipt.changes, step);
        let at_once = matches!(
            step,
            Step::RestoreFile { .. } | Step::RemoveLines { .. } | Step::RemovePathEntry(..)
        );
        if at_once && tool.is_none() {
            store.save(&receipt, &BTreeMap::new())?;
        }
        Ok(())
    };
    let steps = &last.steps;
    let is_ours = ourselves::is_in(steps, &places);
    // First, because without the program every command of an agent would end with a message.
    if is_ours && let Err(error) = auto::turn_off(&places, is_admin) {
        let why = report::error(&error);
        eprintln!("{APP}: the hooks for Claude Code are still in its settings: {why}");
    }
    let aside = match ourselves::running_in(steps) {
        Some(program) if cfg!(windows) => ourselves::step_aside(&program, &places, store, is_admin)
            .inspect_err(|error| {
                let why = report::error(error);
                eprintln!("{APP}: the program that is running can't make room: {why}");
            })
            .ok(),
        _ => None,
    };
    let farewell = is_ours.then_some(Farewell {
        records: &store.dir,
        is_still_there: aside.is_some(),
    });
    let outcome = apply(
        steps, &places, system, trash, store, &saved_as, &originals, &mut note,
    );
    print(&report::outcome(&receipt, &last, &outcome, home, farewell))?;
    let is_open = last.kept.iter().any(|kept| kept.reason.is_open());
    let is_done = !is_open && outcome.failed.is_empty() && outcome.needed.is_empty();
    if tool.is_some() {
        // Only there if a settings file or a system setting was changed.
        if store.folder(&saved_as).exists() {
            store.archive(&saved_as)?;
            print(&report::copies_kept(&saved_as))?;
        }
        return Ok(is_done);
    }
    if !is_done {
        for (_, files) in &outcome.settings_left {
            forget_files(&mut receipt.changes, files);
        }
        store.save(&receipt, &BTreeMap::new())?;
        return Ok(false);
    }
    store.archive(name)?;
    if library::find(name)?.is_some_and(|tool| tool.is_here(&places)) {
        print(&report::library_knows_more(name))?;
    }
    Ok(true)
}

/// Everything is gone already, or has to stay. The receipt only goes if you agree, because a
/// folder can also be missing for a while, for example on a disk that isn't connected.
fn nothing_to_do(
    receipt: &Receipt,
    plan: &RemovalPlan,
    yes: bool,
    store: &Store,
) -> anyhow::Result<bool> {
    let name = report::clean(&receipt.name);
    let is_open =
        |reason: &KeepReason| reason.is_open() && !matches!(reason, KeepReason::Refused(_));
    let agreed = if yes {
        !plan.kept.iter().any(|kept| is_open(&kept.reason))
    } else {
        ask(&format!("Take \"{name}\" off the list?"))?
    };
    if !agreed {
        eprintln!("\"{name}\" stays on the list.");
        return Ok(false);
    }
    let folder = store.archive(&receipt.name)?;
    print(&format!(
        "Took \"{name}\" off the list. Its record and backups are now in {}\n",
        report::clean(&folder.to_string_lossy())
    ))?;
    Ok(true)
}

/// Takes a finished step out of the record.
fn forget(changes: &mut Changes, step: &Step) {
    let id = |item: &SystemItem| (item.kind, path_key(item.id.as_ref()));
    match step {
        Step::RestoreFile { path, .. } => changes.settings.retain(|edit| edit.path != *path),
        Step::RemoveLines { path, edits } => {
            for edit in changes.settings.iter_mut().filter(|e| e.path == *path) {
                edit.edits.retain(|e| !edits.contains(e));
            }
            changes
                .settings
                .retain(|edit| edit.path != *path || !edit.edits.is_empty());
        }
        Step::RemovePathEntry(scope, entry) => {
            let mut entries = changes.path_added.iter();
            if let Some(at) = entries.rposition(|(s, e)| s == scope && e == entry) {
                changes.path_added.remove(at);
            }
        }
        Step::RemoveItem(gone) => changes.items_added.retain(|item| id(item) != id(gone)),
        Step::OfficialUninstaller { id: gone, .. } => changes.items_added.retain(|item| {
            item.kind != ItemKind::InstalledProgram
                || path_key(item.id.as_ref()) != path_key(gone.as_ref())
        }),
        // A file is only removed if it is still the same, so this can't go wrong twice.
        Step::Trash { .. } => {}
    }
}

fn forget_files(changes: &mut Changes, files: &[PathBuf]) {
    for tree in &mut changes.added {
        tree.entries
            .retain(|(path, _)| !files.iter().any(|file| same_path(file, path)));
    }
    changes.added.retain(|tree| !tree.entries.is_empty());
}

/// Read only once, so that what is shown is also what is written. Leaves out a backup that isn't
/// the text that the receipt is about.
fn originals(store: &Store, receipt: &Receipt) -> anyhow::Result<Originals> {
    let mut originals = Originals::new();
    for edit in &receipt.changes.settings {
        let text = store.original(&receipt.name, &edit.path);
        let text = text.with_context(|| format!("can't read the backup of {:?}", edit.path))?;
        if let Some(text) = text.filter(|text| edit.before_hash == Some(hash(text))) {
            originals.insert(edit.path.clone(), text);
        }
    }
    Ok(originals)
}

fn others(store: &Store, receipt: &Receipt) -> anyhow::Result<Vec<Receipt>> {
    let mut others = Vec::new();
    for name in store.names()? {
        // On Windows and macOS, `NVM` opens the receipt called `nvm`.
        if same_path(&store.folder(&name), &store.folder(&receipt.name)) {
            continue;
        }
        let other = store.load(&name).with_context(|| {
            let folder = store.folder(&name);
            format!(
                "nothing was removed, because there is no telling what \"{}\" shares with \
                 \"{name}\". Repair \"{name}\", or move its folder away: {}",
                receipt.name,
                folder.display()
            )
        })?;
        others.push(other);
    }
    Ok(others)
}

fn read_answer(question: &str) -> anyhow::Result<String> {
    eprint!("\n{question} ");
    let mut answer = String::new();
    stdin().read_line(&mut answer)?;
    eprintln!();
    Ok(answer.trim().to_lowercase())
}

pub fn ask(question: &str) -> anyhow::Result<bool> {
    let answer = read_answer(&format!("{question} [y/N]"))?;
    Ok(["y", "yes"].contains(&answer.as_str()))
}

fn go_ahead(plan: &RemovalPlan, home: &Path, saw_everything: bool) -> anyhow::Result<bool> {
    let everything = report::steps(plan, home, true);
    if saw_everything || everything == report::steps(plan, home, false) {
        return ask("Go ahead?");
    }
    loop {
        match read_answer("Go ahead? [y/N, or l to list everything]")?.as_str() {
            "l" | "list" => print(&everything)?,
            answer => return Ok(["y", "yes"].contains(&answer)),
        }
    }
}

/// One question for each new folder that isn't in a watched place. Returns those that may go, and those
/// that you want to keep.
fn ask_about_elsewhere(
    plan: &RemovalPlan,
    receipt: &Receipt,
    home: &Path,
    may_go: impl Fn(&Path) -> bool,
    name: &str,
) -> anyhow::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let (mut agreed, mut declined) = (Vec::new(), Vec::new());
    for tree in &receipt.changes.elsewhere.folders {
        let is_it = |kept: &plan::Kept| {
            matches!((&kept.what, &kept.reason), (Thing::Path(path), KeepReason::Elsewhere { .. })
                if *path == tree.root)
        };
        if !plan.kept.iter().any(is_it) {
            continue;
        }
        let folder = report::tilde(&tree.root, home);
        if !may_go(&tree.root) {
            eprintln!(
                "{folder} needs admin rights to go, so it stays for now. {}",
                how_as_admin(name)
            );
            continue;
        }
        let files = report::count(tree.file_count(), "file");
        let much = format!("({files}, {})", report::size(tree.bytes));
        let question = format!("{folder} {much} was new with this install. Remove it too?");
        match ask(&question)? {
            true => agreed.push(tree.root.clone()),
            false => declined.push(tree.root.clone()),
        }
    }
    Ok((agreed, declined))
}

fn ask_about_later_files(plan: &RemovalPlan) -> anyhow::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut bytes = 0;
    for kept in &plan.kept {
        if let (Thing::Path(path), KeepReason::AppearedLater | KeepReason::EditedSince) =
            (&kept.what, &kept.reason)
        {
            paths.push(path.clone());
            bytes += kept.bytes;
        }
    }
    if paths.is_empty() {
        return Ok(paths);
    }
    let these = report::count(paths.len(), "item");
    let size = report::size(bytes);
    eprintln!(
        "{these} ({size}) appeared or changed after the install, and may hold your own data."
    );
    Ok(if ask("Remove those too?")? {
        paths
    } else {
        Vec::new()
    })
}

/// One question for each place and each settings file that the library isn't sure about.
fn ask_about_each(plan: &RemovalPlan, home: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut asked: Vec<&PathBuf> = Vec::new();
    let mut approved = Vec::new();
    for kept in &plan.kept {
        let (Thing::Path(path) | Thing::Lines(path, _)) = &kept.what else {
            continue;
        };
        let name = report::tilde(path, home);
        let leads_here = |other: &plan::Kept| {
            matches!(&other.what, Thing::PathEntry(_, entry)
                if is_inside(expand(entry).as_ref(), path))
        };
        let path_too = match plan.kept.iter().any(leads_here) {
            true => ", with its entry in the PATH",
            false => "",
        };
        let question = match (&kept.what, &kept.reason) {
            (Thing::Lines(..), KeepReason::MayBeYours) => {
                format!("Take the lines above out of {name} too?")
            }
            (_, KeepReason::MayBeYours) => {
                let size = report::size(kept.bytes);
                format!("{name} ({size}) may hold your own data. Remove it too{path_too}?")
            }
            (_, KeepReason::LinkTo(target)) => {
                let target = report::tilde(target, home);
                format!("{name} is a link to {target}. Remove the link too{path_too}?")
            }
            _ => continue,
        };
        if asked.contains(&path) {
            continue;
        }
        asked.push(path);
        if ask(&question)? {
            approved.push(path.clone());
        }
    }
    Ok(approved)
}

/// It deletes what its makers want, whatever our list says.
fn ask_about_uninstallers(plan: &RemovalPlan, home: &Path) -> anyhow::Result<bool> {
    let programs = plan.steps.iter().filter_map(|step| match step {
        Step::OfficialUninstaller { program, .. } => Some(report::quoted(program)),
        _ => None,
    });
    let programs: Vec<String> = programs.collect();
    let stays = plan.kept.iter().filter_map(|kept| match &kept.what {
        Thing::Path(path) => Some(format!("\n  {}", report::tilde(path, home))),
        _ => None,
    });
    let stays: String = stays.collect();
    let warning = match stays.is_empty() {
        true => String::new(),
        false => format!(" It may also delete what else would stay:{stays}"),
    };
    eprintln!(
        "\nThe uninstaller of {} deletes things for good, not to the trash.{warning}",
        programs.join(", ")
    );
    ask("Run it?")
}

fn check_admin(
    plan: &RemovalPlan,
    places: &Places,
    system: &dyn System,
    name: &str,
    so_far: &str,
) -> anyhow::Result<()> {
    if !plan.needs_admin(places) || system.is_admin() {
        return Ok(());
    }
    let steps = plan.steps.iter().filter(|step| step.needs_admin(places));
    let list = report::shorten(
        steps
            .map(|s| report::step_line(s, &places.roots[0]))
            .collect(),
        10,
    );
    bail!(
        "these need admin rights:\n  {}\n{so_far}. {}",
        list.join("\n  "),
        how_as_admin(name)
    )
}

fn how_as_admin(name: &str) -> String {
    if cfg!(windows) {
        return AS_ADMIN.to_string();
    }
    // The administrator may not have this program on the PATH.
    let program = std::env::current_exe().unwrap_or_else(|_| APP.into());
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    // Others don't count.
    let data_home = data_home.filter(|folder| folder.is_absolute());
    let command = sudo::command(&program, name, data_home.as_deref());
    format!("Run it like this: {command}")
}

fn run_official(step: &Step, system: &mut dyn System) -> anyhow::Result<()> {
    let Step::OfficialUninstaller {
        id,
        program,
        command,
    } = step
    else {
        return Ok(());
    };
    const LONGEST_WAIT: Duration = Duration::from_secs(300);
    let program = report::quoted(program);
    eprintln!("{APP}: starting the uninstaller of {program}...");
    let code = system.run_uninstaller(command)?;
    let start = Instant::now();
    loop {
        let items = system.read()?.items;
        let is_it = |item: &SystemItem| {
            item.kind == ItemKind::InstalledProgram
                && path_key(item.id.as_ref()) == path_key(id.as_ref())
        };
        if !items.iter().any(is_it) {
            return Ok(());
        }
        // Many uninstallers carry on in the background after the first program ends.
        if code != 0 || start.elapsed() > LONGEST_WAIT {
            bail!(
                "the uninstaller of {program} didn't finish, so nothing else was removed. Run this again to retry"
            );
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Whether a step is part of what the user was shown.
fn was_agreed(step: &Step, agreed: &RemovalPlan, now: &Snapshot) -> bool {
    let was_shown = |path: &Path| {
        let mut shown = agreed.steps.iter();
        shown.any(|s| matches!(s, Step::Trash { path: shown, .. } if is_inside(path, shown)))
    };
    match step {
        // An uninstaller often leaves empty folders. A folder that was only going to lose some of
        // its files can go as a whole if those were the last ones.
        Step::Trash { path, .. } => {
            let here = &now.files.entries;
            let mut inside = here.below(path).iter();
            was_shown(path)
                || here.contains_key(path)
                    && inside.all(|(p, e)| e.kind == Kind::Dir || was_shown(p))
        }
        // Some of the lines may be gone by now.
        Step::RemoveLines { path, edits } => agreed.steps.iter().any(|shown| {
            matches!(shown, Step::RemoveLines { path: file, edits: all }
                if file == path && edits.iter().all(|edit| all.contains(edit)))
        }),
        // Some of the keys in it may be gone by now, or it was going to go with a bigger one.
        Step::RemoveItem(key) if key.kind == ItemKind::RegistryKey => {
            agreed.steps.iter().any(|shown| {
                let Step::RemoveItem(shown) = shown else {
                    return false;
                };
                let all: Vec<&str> = [shown.id.as_str()]
                    .into_iter()
                    .chain(shown.value.lines())
                    .collect();
                let mut keys = [key.id.as_str()].into_iter().chain(key.value.lines());
                shown.kind == key.kind && keys.all(|id| all.contains(&id))
            })
        }
        _ => agreed.steps.contains(step),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::Edit;

    /// Such as a PowerShell profile, which is in Documents, where we don't look at other files.
    #[test]
    fn an_edited_profile_that_is_not_in_any_list_is_not_thrown_away() {
        let path = PathBuf::from("/x/profile.ps1");
        let edits = Vec::new();
        let edited = RemovalPlan {
            steps: vec![Step::RemoveLines {
                path: path.clone(),
                edits,
            }],
            ..RemovalPlan::default()
        };
        let trash = Step::Trash {
            path,
            files: 1,
            bytes: 1,
        };
        assert!(!was_agreed(&trash, &edited, &Snapshot::default()));
        let thrown_away = RemovalPlan {
            steps: vec![trash.clone()],
            ..RemovalPlan::default()
        };
        assert!(was_agreed(&trash, &thrown_away, &Snapshot::default()));
    }

    #[test]
    fn only_the_lines_that_were_shown_are_taken_out() {
        let take_out = |lines: &[&str]| Step::RemoveLines {
            path: "/x/.bashrc".into(),
            edits: lines
                .iter()
                .map(|line| Edit {
                    added: (*line).into(),
                    lost: Vec::new(),
                })
                .collect(),
        };
        let shown = RemovalPlan {
            steps: vec![take_out(&["a\n", "b\n"])],
            ..RemovalPlan::default()
        };
        let is_fine = |lines: &[&str]| was_agreed(&take_out(lines), &shown, &Snapshot::default());
        assert!(is_fine(&["a\n", "b\n"]));
        // An uninstaller has taken out the other one.
        assert!(is_fine(&["b\n"]));
        assert!(!is_fine(&["b\n", "c\n"]));
    }

    #[test]
    fn only_the_registry_keys_that_were_shown_go() {
        let take_out = |keys: &[&str]| {
            Step::RemoveItem(SystemItem {
                kind: ItemKind::RegistryKey,
                id: keys[0].into(),
                value: keys[1..].join("\n"),
            })
        };
        let demo = r"HKCU\Software\Demo";
        let [app, deep, other] = ["App", r"App\Deep", "Other"].map(|k| format!(r"{demo}\{k}"));
        let shown = RemovalPlan {
            steps: vec![take_out(&[demo, &app, &deep])],
            ..RemovalPlan::default()
        };
        let is_fine = |keys: &[&str]| was_agreed(&take_out(keys), &shown, &Snapshot::default());
        assert!(is_fine(&[demo, &app, &deep]));
        // An uninstaller has cleared some of it, or something else has appeared in the big one.
        assert!(is_fine(&[demo, &app]) && is_fine(&[&app, &deep]));
        assert!(!is_fine(&[demo, &app, &other]) && !is_fine(&[&other]));
    }
}

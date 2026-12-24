//! Carries out a removal. Every step checks the safety rules again right before it acts.
use super::lines::cut;
use super::plan::{Originals, Step};
use super::trash::Trash;
use crate::changes::hash;
use crate::held::{self, Folder};
use crate::places::{Guard, Places, is_inside, plain};
use crate::receipt::Store;
use crate::system::{
    ItemKind, StillNeeded, System, SystemItem, may_remove_item, may_remove_path_entry,
};
use anyhow::{Context, anyhow, bail};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Outcome {
    pub done: Vec<Step>,
    pub failed: Vec<(Step, String)>,
    /// Packages that another program still needs.
    pub needed: Vec<(Step, String)>,
    /// Removed packages whose settings files stay, because the package manager still counts on
    /// them.
    pub settings_left: Vec<(SystemItem, Vec<PathBuf>)>,
}

/// `originals` are the backups that were shown. The files may be different ones by now.
/// Calls `done` after every step that worked, so that a second try doesn't do it again.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    steps: &[Step],
    places: &Places,
    system: &mut dyn System,
    trash: &dyn Trash,
    store: &Store,
    name: &str,
    originals: &Originals,
    done: &mut dyn FnMut(&Step) -> anyhow::Result<()>,
) -> Outcome {
    let guard = places.guard();
    let is_admin = system.is_admin();
    let mut outcome = Outcome::default();
    let is_package = |s: &&Step| matches!(s, Step::RemoveItem(i) if i.kind == ItemKind::Package);
    let (mut packages, rest): (Vec<&Step>, Vec<&Step>) = steps.iter().partition(is_package);
    let mut finish = |step: &Step, outcome: &mut Outcome| match done(step) {
        Ok(()) => outcome.done.push(step.clone()),
        Err(error) => {
            let why = format!("this worked, but it couldn't be noted: {error:#}");
            outcome.failed.push((step.clone(), why));
        }
    };

    // One package can need another to go first, so keep trying while it helps.
    let mut keep: Vec<PathBuf> = Vec::new();
    while !packages.is_empty() {
        let before = packages.len();
        outcome.failed.clear();
        outcome.needed.clear();
        packages.retain(|step| {
            let Step::RemoveItem(item) = step else {
                return false;
            };
            let settings = system.package_settings(item);
            match act(step, places, system, store, name, originals) {
                Ok(()) => {
                    let left = settings.into_iter().filter(|file| file.exists());
                    let left: Vec<PathBuf> = left.collect();
                    if !left.is_empty() {
                        keep.extend(left.iter().cloned());
                        outcome.settings_left.push((item.clone(), left));
                    }
                    finish(step, &mut outcome);
                    false
                }
                Err(error) => {
                    let list = if error.is::<StillNeeded>() {
                        &mut outcome.needed
                    } else {
                        &mut outcome.failed
                    };
                    list.push(((*step).clone(), format!("{error:#}")));
                    true
                }
            }
        });
        if packages.len() == before {
            break;
        }
    }
    if !outcome.failed.is_empty() {
        // Taking files away from a package that is still installed would break it.
        return outcome;
    }
    for (step, _) in &outcome.needed {
        if let Step::RemoveItem(item) = step {
            keep.extend(system.package_files(item));
        }
    }

    for step in rest {
        if let Step::Trash { path, .. } = step {
            let failed = outcome.failed.len();
            if places.is_settings_file(path) && is_admin && places.leads_elsewhere(path) {
                let why = "it is linked to another place".to_string();
                outcome.failed.push((step.clone(), why));
                continue;
            }
            let put = |path: &Path, is_settings| {
                let (folder, name) = folder_of(path, places, is_settings, is_admin)?;
                // Again, because now nobody can swap anything any more.
                if !is_settings {
                    guard.check(path).map_err(|refusal| anyhow!("{refusal}"))?;
                }
                trash.put_from(&folder, name)
            };
            trash_what_we_can(path, places, &guard, &put, &keep, &mut outcome.failed);
            if outcome.failed.len() == failed {
                finish(step, &mut outcome);
            }
            continue;
        }
        match act(step, places, system, store, name, originals) {
            Ok(()) => finish(step, &mut outcome),
            Err(error) => {
                // A service that still runs can only be stopped later if its file is still there.
                if let Step::RemoveItem(item) = step {
                    keep.extend(system.package_files(item));
                }
                outcome.failed.push((step.clone(), format!("{error:#}")));
            }
        }
    }
    outcome
}

/// The folder that this is in, and its name in there. With admin rights the folder is held, and it
/// has to be where the path says. Someone could have swapped it, or one above it, a moment ago.
pub fn folder_of<'a>(
    path: &'a Path,
    places: &Places,
    is_settings: bool,
    is_admin: bool,
) -> anyhow::Result<(Folder, &'a OsStr)> {
    let folder = path.parent().context("it is not in a folder")?;
    let name = path.file_name().context("it has no name")?;
    let folder = match (is_admin, is_settings) {
        (false, _) => Folder::unheld(folder),
        (true, true) => Folder::open(folder, |real| places.is_in_its_place(folder, real)),
        (true, false) => Folder::open(folder, |real| places.is_exactly(folder, real)),
    };
    Ok((folder?, name))
}

/// Moves a folder in one go. If something in it is stuck, moves everything else, so that the
/// report can name exactly what is left. Never moves anything in `keep`.
fn trash_what_we_can(
    path: &Path,
    places: &Places,
    guard: &Guard,
    put: &dyn Fn(&Path, bool) -> anyhow::Result<()>,
    keep: &[PathBuf],
    failed: &mut Vec<(Step, String)>,
) {
    if keep.iter().any(|kept| is_inside(path, kept)) {
        return;
    }
    let kind = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        found => found.map(|m| m.file_type()),
    };
    let is_folder = kind.is_ok_and(|k| k.is_dir());
    let mut fail = |why: String| {
        let path = path.to_path_buf();
        failed.push((
            Step::Trash {
                path,
                files: 1,
                bytes: 0,
            },
            why,
        ));
    };
    let is_settings = !is_folder && places.is_settings_file(path);
    if !is_settings && let Err(refusal) = guard.check(path) {
        return fail(refusal.to_string());
    }
    let holds_kept = is_folder && keep.iter().any(|kept| is_inside(kept, path));
    let error = if holds_kept {
        None
    } else {
        match put(path, is_settings) {
            Ok(()) => return,
            Err(error) => Some(error),
        }
    };
    let children: Vec<PathBuf> = match fs::read_dir(path) {
        Ok(entries) if is_folder => entries.flatten().map(|e| e.path()).collect(),
        _ => Vec::new(),
    };
    if children.is_empty()
        && let Some(error) = error
    {
        return fail(format!("{error:#}"));
    }
    let before = failed.len();
    for child in children {
        trash_what_we_can(&child, places, guard, put, keep, failed);
    }
    if failed.len() == before
        && !holds_kept
        && let Err(error) = put(path, is_settings)
    {
        let path = path.to_path_buf();
        failed.push((
            Step::Trash {
                path,
                files: 0,
                bytes: 0,
            },
            format!("{error:#}"),
        ));
    }
}

fn act(
    step: &Step,
    places: &Places,
    system: &mut dyn System,
    store: &Store,
    name: &str,
    originals: &Originals,
) -> anyhow::Result<()> {
    let is_admin = system.is_admin();
    match step {
        Step::RestoreFile { path, .. } | Step::RemoveLines { path, .. }
            if !places.is_settings_file(path) =>
        {
            bail!("it is not a settings file")
        }
        Step::RestoreFile { path, expected } => {
            let original = originals.get(path).context("its backup is missing")?;
            let Some(expected) = expected else {
                return put_back(path, original, places, is_admin);
            };
            let (mut file, now) = open_to_write(path, places, is_admin)?;
            if hash(&now) != *expected {
                bail!("it changed a moment ago");
            }
            store.keep_copy(name, path, &now)?;
            Ok(held::write_over(&mut file, original)?)
        }
        Step::RemoveLines { path, edits } => {
            let (mut file, now) = open_to_write(path, places, is_admin)?;
            let (rest, missing) = cut(&now, edits);
            if !missing.is_empty() {
                bail!("it changed a moment ago");
            }
            store.keep_copy(name, path, &now)?;
            Ok(held::write_over(&mut file, &rest)?)
        }
        Step::RemovePathEntry(scope, entry) => {
            if !may_remove_path_entry(entry) {
                bail!("Windows needs it");
            }
            system.remove_path_entry(*scope, entry)
        }
        Step::RemoveItem(item) => {
            if !may_remove_item(item) {
                bail!("it is protected");
            }
            let backups = store.hold_backups(name)?;
            system.remove_item(item, &plain(&backups.real()?))
        }
        Step::Trash { .. } | Step::OfficialUninstaller { .. } => bail!("not handled here"),
    }
}

/// Opens a settings file once, for reading what is in it now and for writing the new text. In between,
/// its path could start to lead somewhere else.
fn open_to_write(path: &Path, places: &Places, is_admin: bool) -> anyhow::Result<(File, Vec<u8>)> {
    let mut file = held::open_settings(path, places, is_admin, true)?;
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    Ok((file, text))
}

/// Brings back a settings file that the install deleted. Never writes over a new one. It can hold
/// passwords, so only its owner may read it.
fn put_back(path: &Path, text: &[u8], places: &Places, is_admin: bool) -> anyhow::Result<()> {
    let folder = path.parent().context("it is not in a folder")?;
    let folder = if is_admin {
        Folder::open_or_make(folder, |path, real| places.is_in_its_place(path, real))?
    } else {
        fs::create_dir_all(folder)?;
        Folder::unheld(folder)?
    };
    let mut file = folder.create(path.file_name().context("it has no name")?)?;
    // Everybody needs those of the whole computer, such as `/etc/profile`.
    #[cfg(unix)]
    if !is_inside(path, &places.roots[0]) {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o644))?;
    }
    Ok(file.write_all(text)?)
}

#[cfg(test)]
mod tests {
    use super::super::trash::FolderTrash;
    use super::*;
    use crate::system::{FakePackage, FakeSystem};
    use crate::test_pc::Pc;
    use crate::test_support::{link_dir, swap};

    /// Does something else right before it moves anything.
    struct Meanwhile<'a>(FolderTrash, &'a dyn Fn());

    impl Trash for Meanwhile<'_> {
        fn put_from(&self, folder: &Folder, name: &OsStr) -> anyhow::Result<()> {
            self.1();
            self.0.put_from(folder, name)
        }
    }

    fn trash(pc: &Pc, name: &str) -> Step {
        Step::Trash {
            path: pc.path(name),
            files: 1,
            bytes: 1,
        }
    }

    /// `mine` is how every settings file was before the install.
    fn run(pc: &Pc, steps: &[Step], mine: &str, meanwhile: &dyn Fn()) -> Outcome {
        let store = Store {
            dir: pc.places.data_dir.clone(),
        };
        fs::create_dir_all(store.backup_dir("demo")).unwrap();
        let files = pc.places.settings_files.iter();
        let originals = files.map(|path| (path.clone(), mine.into())).collect();
        apply(
            steps,
            &pc.places,
            &mut FakeSystem::new(pc.path("system.json")),
            &Meanwhile(FolderTrash(pc.path("trash")), meanwhile),
            &store,
            "demo",
            &originals,
            &mut |_| Ok(()),
        )
    }

    /// The two ways to change a settings file that has this text after the install.
    fn edits(path: &Path, text: &str, added: &str) -> [Step; 2] {
        let (path, edit) = (
            path.to_path_buf(),
            crate::changes::Edit {
                added: added.into(),
                lost: Vec::new(),
            },
        );
        [
            Step::RestoreFile {
                path: path.clone(),
                expected: Some(hash(text.as_bytes())),
            },
            Step::RemoveLines {
                path,
                edits: vec![edit],
            },
        ]
    }

    #[test]
    fn a_folder_cannot_be_swapped_while_something_in_it_goes_to_the_trash() {
        for (swapped, other) in [("home/.demo/bin", "system/bin"), ("home/.demo", "system")] {
            let pc = Pc::new();
            pc.write("home/.demo/bin/app", "mine");
            pc.write("home/.demo/keep", "mine");
            pc.write("system/bin/app", "system");
            let step = trash(&pc, "home/.demo/bin/app");
            let outcome = run(&pc, &[step], "", &|| {
                swap(&pc.path(swapped), &pc.path(other));
            });
            assert_eq!(pc.read("system/bin/app"), "system", "{outcome:?}");
            if cfg!(unix) {
                assert_eq!(pc.read("trash/1"), "mine");
            }
        }
    }

    #[test]
    fn what_is_behind_a_link_never_goes_to_the_trash() {
        let pc = Pc::new();
        pc.write("home/.demo/app", "mine");
        pc.write("home/.more/bin/app", "mine");
        pc.write("system/bin/app", "system");
        // The first one is fine. While it goes, the folder of the second one is swapped.
        let steps = [trash(&pc, "home/.demo"), trash(&pc, "home/.more/bin/app")];
        let outcome = run(&pc, &steps, "", &|| {
            assert!(swap(&pc.path("home/.more/bin"), &pc.path("system/bin")));
        });
        assert_eq!(outcome.done, steps[..1]);
        let why = &outcome.failed[0].1;
        assert!(why.contains("link"), "{why}");
        assert_eq!(pc.read("system/bin/app"), "system");
        // What the check for links in the path would miss, if it was swapped right after that.
        let path = pc.path("home/.more/bin/app");
        let folder = |is_settings, is_admin| folder_of(&path, &pc.places, is_settings, is_admin);
        assert!(folder(false, true).is_err() && folder(true, true).is_err());
        assert!(folder(false, false).is_ok());
    }

    #[test]
    fn a_settings_file_whose_folder_was_swapped_is_not_written() {
        for step in 0..2 {
            let pc = Pc::new();
            pc.write("home/.demo/app", "1");
            // The same text, so that only the link tells them apart.
            for folder in ["home/.config/fish", "system"] {
                pc.write(&format!("{folder}/config.fish"), "mine\nDEMO=1\n");
            }
            let path = pc.path("home/.config/fish/config.fish");
            let edit = edits(&path, "mine\nDEMO=1\n", "DEMO=1\n")[step].clone();
            let steps = [trash(&pc, "home/.demo"), edit];
            let outcome = run(&pc, &steps, "mine\n", &|| {
                assert!(swap(&pc.path("home/.config/fish"), &pc.path("system")));
            });
            let failed = &outcome.failed;
            assert!(
                failed.len() == 1 && failed[0].1.contains("link"),
                "{failed:?}"
            );
            assert_eq!(pc.read("system/config.fish"), "mine\nDEMO=1\n");
        }
    }

    /// Without its file, there would be no way to stop it later.
    #[test]
    fn the_file_of_a_service_that_could_not_be_stopped_stays() {
        for needed in [true, false] {
            let pc = Pc::new();
            let unit = "home/.config/systemd/user/demo.service";
            pc.write(unit, "1");
            pc.write("home/.config/systemd/user/other", "1");
            let service = SystemItem {
                kind: ItemKind::Service,
                id: "user:demo.service".into(),
                value: "/home/me/demo".into(),
            };
            let package = FakePackage {
                files: vec![pc.path(unit)],
                needed,
                ..FakePackage::default()
            };
            pc.system.describe_package(&service.id, package).unwrap();
            let steps = [Step::RemoveItem(service), trash(&pc, "home/.config")];
            let outcome = run(&pc, &steps, "", &|| ());
            assert_eq!(outcome.failed.len(), usize::from(needed), "{outcome:?}");
            assert_eq!(pc.path(unit).exists(), needed);
            assert!(!pc.path("home/.config/systemd/user/other").exists());
        }
    }

    #[test]
    fn a_settings_file_that_changed_a_moment_ago_is_not_written() {
        for (step, text) in [(0, "mine\nDEMO=1\nmore\n"), (1, "mine\n")] {
            let pc = Pc::new();
            pc.write("home/.demo/app", "1");
            pc.write("home/.bashrc", "mine\nDEMO=1\n");
            let path = pc.path("home/.bashrc");
            let edit = edits(&path, "mine\nDEMO=1\n", "DEMO=1\n")[step].clone();
            let steps = [trash(&pc, "home/.demo"), edit];
            let outcome = run(&pc, &steps, "mine\n", &|| pc.write("home/.bashrc", text));
            let failed = &outcome.failed;
            assert!(
                failed.len() == 1 && failed[0].1.contains("changed"),
                "{failed:?}"
            );
            assert_eq!(pc.read("home/.bashrc"), text);
        }
    }

    /// Windows keeps the PowerShell profile in Documents, and those can be on another disk.
    #[test]
    fn a_settings_file_on_another_disk_can_be_put_right() {
        for (linked, step) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
            let mut pc = Pc::new();
            let top = plain(&fs::canonicalize(pc.dir.path()).unwrap());
            let documents = top.join("disk").join("Documents");
            let path = documents.join("PowerShell").join("profile.ps1");
            pc.places.settings_files.push(path.clone());
            pc.write("disk/Documents/PowerShell/profile.ps1", "mine\nDEMO=1\n");
            if linked {
                assert!(swap(&documents, &top.join("disk").join("Documents.away")));
            }
            let edit = edits(&path, "mine\nDEMO=1\n", "DEMO=1\n")[step].clone();
            let outcome = run(&pc, &[edit], "mine\n", &|| ());
            assert_eq!(outcome.failed.is_empty(), !linked, "{outcome:?}");
            let text = if linked { "mine\nDEMO=1\n" } else { "mine\n" };
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn a_settings_file_that_may_only_be_read_stays_as_it_is() {
        let pc = Pc::new();
        pc.write("home/.bashrc", "mine\nDEMO=1\n");
        let path = pc.path("home/.bashrc");
        let set_read_only = |read_only| {
            let mut permissions = fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(read_only);
            fs::set_permissions(&path, permissions).unwrap();
        };
        set_read_only(true);
        let outcome = run(&pc, &edits(&path, "mine\nDEMO=1\n", "DEMO=1\n"), "", &|| ());
        set_read_only(false);
        assert_eq!(outcome.failed.len(), 2, "{outcome:?}");
        assert_eq!(pc.read("home/.bashrc"), "mine\nDEMO=1\n");
    }

    #[test]
    fn a_deleted_settings_file_comes_back_where_it_was() {
        let pc = Pc::new();
        let path = pc.path("home/.config/fish/config.fish");
        let step = Step::RestoreFile {
            path,
            expected: None,
        };
        let outcome = run(&pc, std::slice::from_ref(&step), "mine\n", &|| ());
        assert!(outcome.failed.is_empty(), "{outcome:?}");
        assert_eq!(pc.read("home/.config/fish/config.fish"), "mine\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let data = fs::metadata(pc.path("home/.config/fish/config.fish")).unwrap();
            assert_eq!(data.mode() & 0o777, 0o600);
        }
        // Someone else made a new one in the meantime.
        pc.write("home/.config/fish/config.fish", "new\n");
        let outcome = run(&pc, &[step], "mine\n", &|| ());
        assert_eq!(outcome.failed.len(), 1, "{outcome:?}");
        assert_eq!(pc.read("home/.config/fish/config.fish"), "new\n");
    }

    #[test]
    fn a_deleted_settings_file_does_not_come_back_in_another_place() {
        for (linked, file) in [
            ("home/.config/fish", "system/config.fish"),
            ("home/.config", "system/fish"),
        ] {
            let pc = Pc::new();
            pc.write("home/.demo/app", "1");
            pc.write("system/x", "system");
            fs::create_dir_all(pc.path(linked)).unwrap();
            let steps = [
                trash(&pc, "home/.demo"),
                Step::RestoreFile {
                    path: pc.path("home/.config/fish/config.fish"),
                    expected: None,
                },
            ];
            let outcome = run(&pc, &steps, "mine\n", &|| {
                assert!(swap(&pc.path(linked), &pc.path("system")));
            });
            let failed = &outcome.failed;
            assert!(
                failed.len() == 1 && failed[0].1.contains("link"),
                "{failed:?}"
            );
            assert!(!pc.path(file).exists());
        }
    }

    /// Everything was fine when the list was made, and then someone put links in the way.
    #[test]
    fn links_are_looked_for_again_right_before_each_step() {
        let pc = Pc::new();
        pc.write("system/config.fish", "DEMO=1\n");
        pc.write("system/profile", "DEMO=1\n");
        pc.write("home/.config/x", "1");
        link_dir(&pc.path("system"), &pc.path("home/.config/fish"));
        let path = pc.path("home/.config/fish/config.fish");
        let restore = |path: &Path| Step::RestoreFile {
            path: path.into(),
            expected: Some(hash(b"DEMO=1\n")),
        };
        let trash = Step::Trash {
            path: path.clone(),
            files: 1,
            bytes: 7,
        };
        let store = Store {
            dir: pc.places.data_dir.clone(),
        };
        pc.write("data/receipts/demo/backup/x", "1");
        link_dir(
            &pc.path("system"),
            &pc.path("data/receipts/demo/backup/link"),
        );
        let item = Step::RemoveItem(SystemItem {
            kind: ItemKind::RegistryKey,
            id: r"HKCU\Software\Demo".into(),
            value: String::new(),
        });
        let steps = vec![restore(&path), trash, item];
        let bashrc = pc.path("home/.bashrc");
        #[cfg(unix)]
        let steps = {
            fs::hard_link(pc.path("system/profile"), &bashrc).unwrap();
            [steps, vec![restore(&bashrc)]].concat()
        };
        let originals = [path, bashrc].map(|path| (path, b"mine\n".to_vec()));
        let originals = Originals::from(originals);
        let mut system = FakeSystem::new(pc.path("system.json"));
        let outcome = apply(
            &steps,
            &pc.places,
            &mut system,
            &FolderTrash(pc.path("trash")),
            &store,
            "demo",
            &originals,
            &mut |_| Ok(()),
        );
        assert!(outcome.done.is_empty(), "{:?}", outcome.done);
        for (step, why) in &outcome.failed {
            assert!(why.contains("link"), "{step:?}: {why}");
        }
        assert_eq!(outcome.failed.len(), steps.len());
        for file in ["system/config.fish", "system/profile"] {
            let left = fs::read_to_string(pc.path(file)).unwrap();
            assert_eq!(left, "DEMO=1\n");
        }
    }
}

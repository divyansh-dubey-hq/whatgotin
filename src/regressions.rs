//! Every serious mistake the first review found, so that none of them comes back.
use crate::changes::*;
use crate::places::*;
use crate::receipt::*;
use crate::removal::plan::*;
use crate::removal::trash::FolderTrash;
use crate::system::*;
use crate::test_pc::Pc;
use std::fs;
use std::path::{Path, PathBuf};

fn removal(pc: &Pc, r: &Receipt, others: &[Receipt]) -> RemovalPlan {
    plan(r, &pc.take(), others, &pc.places, &[])
}
fn trashed(p: &RemovalPlan) -> Vec<PathBuf> {
    p.steps
        .iter()
        .filter_map(|s| match s {
            Step::Trash { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect()
}
fn path_steps(p: &RemovalPlan) -> Vec<String> {
    p.steps
        .iter()
        .filter_map(|s| match s {
            Step::RemovePathEntry(_, e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}
fn item(kind: ItemKind, id: &str, value: &str) -> SystemItem {
    SystemItem {
        kind,
        id: id.into(),
        value: value.into(),
    }
}
fn user_path(list: &[&str]) -> SystemState {
    SystemState {
        path: list.iter().map(|e| (Scope::User, e.to_string())).collect(),
        ..Default::default()
    }
}

#[test]
fn expanded_path_entries_are_not_new() {
    let pc = Pc::new();
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = std::env::var(name).unwrap();
    let mine = [r"AppData\Local\Microsoft\WindowsApps", r"go\bin"];
    let short = mine.map(|m| format!(r"%{name}%\{m}"));
    let long = mine.map(|m| format!(r"{home}\{m}"));
    pc.system
        .write(&user_path(&[&short[0], &short[1]]))
        .unwrap();
    let r = pc.install("demo", || {
        pc.system
            .write(&user_path(&[&long[0], &long[1], r"C:\new\bin"]))
            .unwrap()
    });
    assert_eq!(path_steps(&removal(&pc, &r, &[])), [r"C:\new\bin"]);
}
#[test]
fn a_path_entry_that_lost_its_slash_is_not_new() {
    let pc = Pc::new();
    pc.system.write(&user_path(&[r"C:\Mine\"])).unwrap();
    let r = pc.install("demo", || {
        pc.system
            .write(&user_path(&[r"C:\Mine", r"C:\new"]))
            .unwrap()
    });
    assert_eq!(path_steps(&removal(&pc, &r, &[])), [r"C:\new"]);
}
fn during(name: &str, existing: &str, mine: &str) {
    let pc = Pc::new();
    pc.write(existing, "1");
    let r = pc.install(name, || {
        pc.write("home/.demo/app", "1");
        pc.write(mine, "my work");
    });
    let t = trashed(&removal(&pc, &r, &[]));
    assert!(
        !t.iter().any(|p| is_inside(&pc.path(mine), p)),
        "{mine}: would trash {t:?}"
    );
}
#[test]
fn my_notes_named_after_the_tool_are_mine() {
    during(
        "docker",
        "home/projects/old",
        "home/projects/docker-notes/plan.txt",
    );
}
#[test]
fn my_compose_file_is_mine() {
    during(
        "docker",
        "home/projects/app/main.rs",
        "home/projects/app/docker-compose.yml",
    );
}
#[test]
fn a_script_in_my_project_is_mine() {
    during(
        "demo",
        "home/projects/app/scripts/old.sh",
        "home/projects/app/scripts/deploy.sh",
    );
}
#[test]
fn node_modules_in_my_project_are_mine() {
    during(
        "node",
        "home/projects/app/node_modules/a/x",
        "home/projects/app/node_modules/b/x",
    );
}
#[test]
fn another_programs_update_is_not_the_install() {
    during(
        "demo",
        "programs/Mozilla Firefox/firefox.exe",
        "programs/Mozilla Firefox/xul-new.dll",
    );
}
#[test]
fn git_objects_in_my_project_are_mine() {
    during(
        "git",
        "home/projects/app/.git/HEAD",
        "home/projects/app/.git/objects/pack/p.pack",
    );
}

#[test]
fn a_second_run_keeps_protecting_my_edit() {
    let pc = Pc::new();
    let before = pc.take();
    pc.write("home/.demo/settings.json", "default");
    let mut all = pc.changes(&before, &["demo"]);
    pc.write("home/.demo/settings.json", "my long careful config");
    let b2 = pc.take();
    pc.write(
        "home/.demo/settings.json",
        "my long careful config, migrated",
    );
    let a2 = pc.take();
    let own = Own {
        names: vec!["demo".into()],
        folders: all.own_folders(&pc.places),
    };
    let new = compare(&b2, &a2, &own, &pc.places);
    all.merge(new, &before.settings, &b2, &a2);
    let r = Receipt {
        format: 1,
        name: "demo".into(),
        by: None,
        commands: vec![],
        started_ms: 0,
        finished_ms: 1,
        exit_code: Some(0),
        complete: true,
        recordings: Vec::new(),
        ran: Vec::new(),
        signs: Vec::new(),
        unclear: Vec::new(),
        trusted: 0,
        changes: all,
    };
    let p = removal(&pc, &r, &[]);
    assert!(
        p.kept.iter().any(|k| k.reason == KeepReason::EditedSince),
        "steps {:?} kept {:?}",
        p.steps,
        p.kept
    );
}
#[test]
fn what_could_not_be_read_before_is_not_new() {
    let pc = Pc::new();
    pc.write("programs/vault/mine.db", "precious");
    let vault = pc.path("programs/vault");
    crate::test_support::set_readable(&vault, false);
    let before = pc.take();
    crate::test_support::set_readable(&vault, true);
    let c = pc.changes(&before, &["demo"]);
    let r = Receipt {
        format: 1,
        name: "demo".into(),
        by: None,
        commands: vec![],
        started_ms: 0,
        finished_ms: 1,
        exit_code: Some(0),
        complete: true,
        recordings: Vec::new(),
        ran: Vec::new(),
        signs: Vec::new(),
        unclear: Vec::new(),
        trusted: 0,
        changes: c,
    };
    let p = removal(&pc, &r, &[]);
    let t = trashed(&p);
    assert!(t.is_empty(), "would trash {t:?}");
    // Nor is it called fine.
    assert_eq!(r.changes.closed, std::slice::from_ref(&vault));
    assert_eq!(p.kept[0].reason, KeepReason::MayHaveChanged);
    assert!(!p.kept[0].reason.is_open());
}
#[test]
fn only_closed_folders_with_another_date_may_have_changed() {
    let pc = Pc::new();
    for name in ["same", "changed", "unknown", "new", "gone"] {
        pc.write(&format!("programs/{name}/file"), "x");
    }
    let folder = |name: &str| pc.path(&format!("programs/{name}"));
    let closed = |dates: &[(&str, Option<i64>)]| {
        let mut shot = pc.take();
        let is_seen = |path: &PathBuf| !path.ends_with("file");
        shot.files.entries.retain(|path, _| is_seen(path));
        for (name, date) in dates {
            shot.files.unreadable.push(folder(name));
            shot.files.closed.insert(folder(name), *date);
        }
        shot
    };
    let mut before = closed(&[
        ("same", Some(1)),
        ("changed", Some(1)),
        ("unknown", None),
        ("gone", Some(1)),
    ]);
    before.files.entries.remove(&folder("new"));
    let mut after = closed(&[
        ("same", Some(1)),
        ("changed", Some(2)),
        ("unknown", None),
        ("new", Some(2)),
    ]);
    after.files.entries.remove(&folder("gone"));
    let mut changes = compare(&before, &after, &Own::default(), &pc.places);
    assert_eq!(changes.closed, [folder("changed"), folder("unknown")]);

    // A later run adds to them, and what has gone since then needs no words.
    let later = Changes {
        closed: vec![folder("changed"), folder("same"), folder("gone")],
        ..Changes::default()
    };
    changes.merge(later, &Default::default(), &before, &after);
    let mut r = pc.install("demo", || {});
    r.changes.closed = changes.closed;
    assert_eq!(r.changes.closed.len(), 4);
    let p = plan(&r, &after, &[], &pc.places, &[]);
    let named: Vec<_> = p.kept.iter().map(|kept| kept.what.clone()).collect();
    let still_there = ["changed", "same", "unknown"].map(|name| Thing::Path(folder(name)));
    assert_eq!(named, still_there);
}
#[test]
fn a_closed_folder_of_the_install_goes_once_it_can_be_opened() {
    let pc = Pc::new();
    let mut r = pc.install("demo", || pc.write("home/.demo/data/db", "x"));
    // A later run couldn't look into it.
    r.changes.closed = vec![pc.path("home/.demo/data")];
    let p = removal(&pc, &r, &[]);
    assert_eq!(trashed(&p), [pc.path("home/.demo")]);
    assert!(p.kept.is_empty(), "{:?}", p.kept);
}
#[test]
fn parts_of_the_system_are_never_removed() {
    let pc = Pc::new();
    let items = vec![
        item(ItemKind::Service, "WinDefend", ""),
        item(ItemKind::Service, "RpcSs", ""),
        item(
            ItemKind::ScheduledTask,
            r"\Microsoft\Windows\Defrag\ScheduledDefrag",
            "",
        ),
        item(ItemKind::Package, "apt:libc6", ""),
        item(ItemKind::Package, "apt:sudo", ""),
    ];
    let r = pc.install("demo", || ());
    let mut r = r;
    r.changes.items_added = items.clone();
    pc.system
        .write(&SystemState {
            items: items.into_iter().collect(),
            ..Default::default()
        })
        .unwrap();
    let p = removal(&pc, &r, &[]);
    assert!(p.steps.is_empty(), "{:?}", p.steps);
}
#[test]
fn a_deleted_profile_is_recorded() {
    let pc = Pc::new();
    pc.write("home/.bash_profile", "mine\n");
    let r = pc.install("demo", || {
        fs::remove_file(pc.path("home/.bash_profile")).unwrap()
    });
    assert_ne!(
        r.changes,
        Changes::default(),
        "{}",
        crate::report::summary(&r, &pc.path("home"))
    );
}
#[test]
fn what_the_install_took_away_is_recorded() {
    let pc = Pc::new();
    pc.system
        .write(&SystemState {
            path: vec![(Scope::User, "a".into()), (Scope::User, "b".into())],
            items: [
                item(ItemKind::EnvVar(Scope::User), "JAVA_HOME", "17"),
                item(ItemKind::Service, "mine", "x"),
            ]
            .into(),
            ..Default::default()
        })
        .unwrap();
    let r = pc.install("demo", || pc.system.write(&SystemState::default()).unwrap());
    assert_ne!(
        r.changes,
        Changes::default(),
        "{}",
        crate::report::summary(&r, &pc.path("home"))
    );
}
#[test]
fn one_step_per_path_entry_after_two_runs() {
    let pc = Pc::new();
    let b = pc.take();
    pc.system.write(&user_path(&[r"C:\demo\bin"])).unwrap();
    let mut all = pc.changes(&b, &["demo"]);
    let b2 = pc.take();
    pc.system.write(&user_path(&[r"C:\demo\bin\"])).unwrap();
    let a2 = pc.take();
    let new = compare(&b2, &a2, &Own::default(), &pc.places);
    all.merge(new, &b.settings, &b2, &a2);
    let r = Receipt {
        format: 1,
        name: "demo".into(),
        by: None,
        commands: vec![],
        started_ms: 0,
        finished_ms: 1,
        exit_code: Some(0),
        complete: true,
        recordings: Vec::new(),
        ran: Vec::new(),
        signs: Vec::new(),
        unclear: Vec::new(),
        trusted: 0,
        changes: all,
    };
    assert_eq!(path_steps(&removal(&pc, &r, &[])).len(), 1);
}
#[test]
fn a_second_run_does_not_claim_shared_folders() {
    let pc = Pc::new();
    let b = pc.take();
    pc.write("home/.config/demo/a", "1");
    let mut all = pc.changes(&b, &["demo"]);
    pc.write("home/.config/other/old", "1");
    let b2 = pc.take();
    pc.write("home/.config/other/new", "another program");
    let a2 = pc.take();
    let own = Own {
        names: vec!["demo".into()],
        folders: all.own_folders(&pc.places),
    };
    let new = compare(&b2, &a2, &own, &pc.places);
    all.merge(new, &b.settings, &b2, &a2);
    let r = Receipt {
        format: 1,
        name: "demo".into(),
        by: None,
        commands: vec![],
        started_ms: 0,
        finished_ms: 1,
        exit_code: Some(0),
        complete: true,
        recordings: Vec::new(),
        ran: Vec::new(),
        signs: Vec::new(),
        unclear: Vec::new(),
        trusted: 0,
        changes: all,
    };
    let t = trashed(&removal(&pc, &r, &[]));
    assert!(
        !t.contains(&pc.path("home/.config/other/new")),
        "would trash {t:?}"
    );
}
struct RealUninstaller(FakeSystem, PathBuf);
impl System for RealUninstaller {
    fn read(&self) -> anyhow::Result<SystemState> {
        self.0.read()
    }
    fn is_admin(&self) -> bool {
        false
    }
    fn remove_path_entry(&mut self, s: Scope, e: &str) -> anyhow::Result<()> {
        self.0.remove_path_entry(s, e)
    }
    fn add_path_entry(&mut self, e: &str) -> anyhow::Result<()> {
        self.0.add_path_entry(e)
    }
    fn remove_item(&mut self, i: &SystemItem, b: &Path) -> anyhow::Result<()> {
        self.0.remove_item(i, b)
    }
    fn find_uninstaller(&self, p: &str) -> Option<PathBuf> {
        self.0.find_uninstaller(p)
    }
    fn run_uninstaller(&mut self, c: &str) -> anyhow::Result<i32> {
        // Removes the program and its own log folder, but leaves the empty main folder, as many do.
        fs::remove_file(self.1.join("app")).unwrap();
        fs::remove_dir_all(self.1.join("logs")).unwrap();
        self.0.run_uninstaller(c)
    }
}
#[test]
fn an_uninstaller_may_also_clear_later_files() {
    let pc = Pc::new();
    let prog = item(
        ItemKind::InstalledProgram,
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Demo",
        "Demo\nC:\\Demo\\un.exe",
    );
    let r = pc.install("demo", || {
        pc.write("home/Demo/app", "1");
        pc.system
            .write(&SystemState {
                items: [prog].into(),
                ..Default::default()
            })
            .unwrap();
    });
    let store = Store {
        dir: pc.places.data_dir.clone(),
    };
    store.save(&r, &Default::default()).unwrap();
    pc.write("home/Demo/logs/today.log", "used it");
    let mut sys = RealUninstaller(
        FakeSystem::new(pc.path("system.json")),
        pc.path("home/Demo"),
    );
    let done = crate::removal::remove(
        "demo",
        true,
        &pc.places,
        &mut sys,
        &FolderTrash(pc.path("trash")),
        &store,
    );
    assert!(matches!(done, Ok(true)), "{done:?}");
}

#[test]
fn what_could_not_be_checked_is_never_new() {
    let pc = Pc::new();
    let with = |unread: &[ItemKind], items: &[SystemItem]| SystemState {
        path: vec![(Scope::Machine, "x".into())],
        items: items.iter().cloned().collect(),
        unread: unread.iter().copied().collect(),
    };
    let task = item(ItemKind::ScheduledTask, r"\Demo", "");
    let program = r"C:\demo.exe";
    let (service, hidden) = (
        item(ItemKind::Service, "demo", program),
        item(ItemKind::Service, "demo", UNKNOWN),
    );
    let compare = |before: &SystemState, after: &SystemState| {
        pc.system.write(before).unwrap();
        let first = pc.take();
        pc.system.write(after).unwrap();
        pc.changes(&first, &["demo"])
    };
    let now = with(&[], &[task.clone(), service.clone()]);
    // The first look couldn't list the tasks, so nobody knows whether this one is new.
    let changes = compare(&with(&[ItemKind::ScheduledTask], &[]), &now);
    assert_eq!(changes.items_added, std::slice::from_ref(&service));
    assert_eq!(changes.not_checked, [ItemKind::ScheduledTask]);
    // The same goes for a whole PATH, and for things that seem gone afterwards.
    let machine = ItemKind::EnvVar(Scope::Machine);
    let mut blind = with(&[machine, ItemKind::Service], &[]);
    blind.path.clear();
    for changes in [compare(&blind, &now), compare(&now, &blind)] {
        assert!(changes.path_added.is_empty() && changes.path_removed.is_empty());
        assert!(
            !changes.items_added.contains(&service) && !changes.items_removed.contains(&service)
        );
    }
    // A single service that can't be opened hasn't changed.
    let before = with(&[], &[hidden]);
    assert!(
        compare(&before, &with(&[], &[service]))
            .items_changed
            .is_empty()
    );
}

#[test]
fn tasks_that_only_an_administrator_sees_are_not_new() {
    let pc = Pc::new();
    pc.system.set_admin(false).unwrap();
    let before = pc.take();
    pc.system.set_admin(true).unwrap();
    let task = item(ItemKind::ScheduledTask, r"\Someone", "");
    let state = SystemState {
        items: [task].into(),
        ..Default::default()
    };
    pc.system.write(&state).unwrap();
    let changes = pc.changes(&before, &["demo"]);
    assert!(changes.items_added.is_empty(), "{changes:?}");
}

#[test]
fn a_kind_that_cannot_be_read_now_keeps_the_receipt_open() {
    let pc = Pc::new();
    let service = item(ItemKind::Service, "demo", r"C:\demo.exe");
    let mut state = user_path(&["demo"]);
    state.items.insert(service);
    let r = pc.install("demo", || pc.system.write(&state).unwrap());
    let blind = SystemState {
        unread: [ItemKind::Service, ItemKind::EnvVar(Scope::User)].into(),
        ..Default::default()
    };
    pc.system.write(&blind).unwrap();
    let p = removal(&pc, &r, &[]);
    assert!(p.steps.is_empty());
    let reasons: Vec<_> = p.kept.iter().map(|k| k.reason.clone()).collect();
    assert_eq!(reasons, [KeepReason::Unreadable, KeepReason::Unreadable]);
}

#[test]
fn a_profile_that_cannot_be_read_is_not_called_deleted() {
    let pc = Pc::new();
    pc.write("home/.bashrc", "mine\n");
    let before = pc.take();
    let mut after = before.clone();
    let path = pc.path("home/.bashrc");
    after.settings.remove(&path);
    after.files.unreadable.push(path.clone());
    let own = Own::default();
    let changes = compare(&before, &after, &own, &pc.places);
    // Its size and its date are the same.
    assert_eq!(changes, Changes::default());
    after.files.entries.get_mut(&path).unwrap().size += 1;
    let changes = compare(&before, &after, &own, &pc.places);
    assert!(changes.settings.is_empty() && changes.unsure.is_empty());
    assert_eq!(changes.closed, std::slice::from_ref(&path));
    // The same at the other end: a removal waits until it can be read.
    let r = pc.install("demo", || pc.write("home/.bashrc", "mine\nA=1\n"));
    let p = plan(&r, &after, &[], &pc.places, &[]);
    assert!(p.steps.is_empty());
    assert_eq!(p.kept[0].reason, KeepReason::Unreadable);
}

#[test]
fn other_programs_in_a_new_shared_folder_are_left_out_of_it() {
    let pc = Pc::new();
    let r = pc.install("demo", || {
        pc.write("home/.config/demo/a", "1");
        pc.write("home/.config/other.conf", "at the same time");
    });
    pc.write("home/.config/later/a", "1");
    pc.write("home/.config/demo/mine", "1");
    fs::create_dir_all(pc.path("home/.config/empty")).unwrap();
    let p = removal(&pc, &r, &[]);
    assert_eq!(trashed(&p), [pc.path("home/.config/demo/a")]);
    // Only what is in the tool's own folder is worth a question.
    let kept: Vec<_> = p.kept.iter().map(|k| k.what.clone()).collect();
    assert_eq!(kept, [Thing::Path(pc.path("home/.config/demo/mine"))]);
}

#[test]
fn a_restored_profile_is_finished() {
    let pc = Pc::new();
    pc.write("home/.bashrc", "mine\n");
    let r = pc.install("demo", || pc.write("home/.bashrc", "other\n"));
    pc.write("home/.bashrc", "mine\n");
    assert_eq!(removal(&pc, &r, &[]), RemovalPlan::default());
}

#[test]
fn a_new_folder_goes_although_the_trash_could_have_been_in_it() {
    let pc = Pc::new();
    let r = pc.install("demo", || pc.write("home/.local/bin/demo", "1"));
    let p = removal(&pc, &r, &[]);
    assert_eq!(p.kept, []);
    assert_eq!(trashed(&p), [pc.path("home/.local")]);
}

#[test]
fn a_new_folder_with_the_trash_in_it_only_loses_what_was_installed() {
    let pc = Pc::new();
    let r = pc.install("demo", || {
        pc.write("home/.local/bin/demo", "1");
        pc.write("home/.local/share/Trash/files/mine", "thrown away");
    });
    let p = removal(&pc, &r, &[]);
    assert_eq!(p.kept, []);
    assert_eq!(trashed(&p), [pc.path("home/.local/bin")]);
}

//! `remove`, as a real program with pretend installers.
mod common;
#[path = "../src/test_support.rs"]
#[allow(dead_code)]
mod test_support;
use common::{Pc, Said};
use engine::places::Places;
use engine::snapshot::{Kind, list_files};
use engine::system::{FakePackage, FakeSystem, ItemKind, Scope, System, SystemItem, SystemState};
use std::fs;
use std::path::PathBuf;

/// Everything in the watched places. Times are left out, as putting a file back changes them.
fn listing(pc: &Pc) -> Vec<(PathBuf, Kind, u64)> {
    let files = list_files(&Places::for_test(pc.dir.path()));
    files
        .entries
        .into_iter()
        .map(|(p, e)| (p, e.kind, e.size))
        .collect()
}

fn install_demo(pc: &Pc) {
    let install = pc.installer(
        "install",
        &["home/.demo/app", "home/.demo/bin/tool"],
        &["export DEMO=1"],
        0,
        0,
    );
    let run = pc.tool(&["run", "--name", "demo", &install]);
    assert_eq!(run.code, 0, "{}", run.err);
}

fn assert_ok(said: &Said) {
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
}

#[test]
fn round_trip_leaves_nothing() {
    let pc = Pc::new();
    let before = listing(&pc);
    install_demo(&pc);
    assert_ne!(listing(&pc), before);
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert!(remove.out.contains("Completely removed"), "{}", remove.out);
    assert_eq!(listing(&pc), before);
    assert_eq!(pc.read("home/.bashrc"), "mine\n");
    assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
    // Nothing is ever deleted for good.
    assert_eq!(fs::read_dir(pc.path("trash")).unwrap().count(), 1);
}

#[test]
fn preview_changes_nothing() {
    let pc = Pc::new();
    install_demo(&pc);
    let before = listing(&pc);
    for typed in ["n\n", "\n", "", "what\n"] {
        let remove = pc.answer(&["remove", "demo"], typed);
        assert_eq!(remove.code, 1);
        assert!(remove.out.contains("~/.demo  (2 files"), "{}", remove.out);
        assert!(remove.out.contains("~/.bashrc"), "{}", remove.out);
        assert!(!remove.out.contains("Completely"), "{}", remove.out);
        assert_eq!(listing(&pc), before);
    }
    assert!(pc.tool(&["list"]).out.contains("demo"));
}

#[test]
fn users_file_survives() {
    let pc = Pc::new();
    install_demo(&pc);
    pc.write("home/.demo/my-notes.txt", "mine");
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert_eq!(pc.read("home/.demo/my-notes.txt"), "mine");
    assert!(
        remove.out.contains("~/.demo/my-notes.txt"),
        "{}",
        remove.out
    );
    assert!(!remove.out.contains("Completely"), "{}", remove.out);
    assert!(!pc.path("home/.demo/app").exists() && !pc.path("home/.demo/bin").exists());
}

/// Made while something installed. Only their place could tie them to it.
const YOURS: [&str; 5] = [
    "home/.local/bin/my-script",
    "home/.config/my-work/notes.txt",
    "home/.claude/skills/my-skill/SKILL.md",
    "home/.claude/agents/my-agent.md",
    "home/.my-things/x",
];

fn install_while_you_work(pc: &Pc) {
    for old in [
        "home/.local/bin/old",
        "home/.claude/skills/old/SKILL.md",
        "home/.claude/agents/old.md",
    ] {
        pc.write(old, "mine");
    }
    let mut files = vec!["home/.demo/app"];
    files.extend(YOURS);
    let install = pc.installer("install", &files, &[], 0, 0);
    let run = pc.tool(&["run", "--name", "demo", &install]);
    assert_eq!(run.code, 0, "{}", run.err);
}

#[test]
fn yes_never_takes_what_may_be_yours() {
    let pc = Pc::new();
    install_while_you_work(&pc);
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert!(!pc.path("home/.demo").exists());
    for file in YOURS {
        assert!(pc.path(file).exists(), "{file}\n{}", remove.out);
    }
    for named in [
        "~/.local/bin/my-script",
        "~/.config/my-work",
        "may be yours",
    ] {
        assert!(remove.out.contains(named), "{named}\n{}", remove.out);
    }
    // The question about them is still open.
    assert_eq!(remove.code, 1);
    assert!(remove.out.contains("remove demo"), "{}", remove.out);
    assert!(pc.tool(&["list"]).out.contains("demo"));
}

#[test]
fn what_may_be_yours_gets_its_own_question() {
    for (typed, survives) in [("y\nn\n", true), ("y\n", true), ("y\ny\n", false)] {
        let pc = Pc::new();
        install_while_you_work(&pc);
        let remove = pc.answer(&["remove", "demo"], typed);
        assert_ok(&remove);
        assert!(remove.err.contains("5 items"), "{}", remove.err);
        assert!(!pc.path("home/.demo").exists());
        for file in YOURS {
            assert_eq!(pc.path(file).exists(), survives, "{typed:?} {file}");
        }
        assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
    }
}

#[test]
fn later_files_get_their_own_question() {
    for (typed, survives) in [
        ("y\nn\n", true),
        ("y\n\n", true),
        ("y\n", true),
        ("y\ny\n", false),
    ] {
        let pc = Pc::new();
        install_demo(&pc);
        pc.write("home/.demo/my-notes.txt", "mine");
        let remove = pc.answer(&["remove", "demo"], typed);
        assert_ok(&remove);
        assert!(remove.err.contains("4 B"), "{}", remove.err);
        assert_eq!(
            pc.path("home/.demo/my-notes.txt").exists(),
            survives,
            "{typed:?}"
        );
        assert!(!pc.path("home/.demo/app").exists());
    }
}

#[test]
fn utf16_and_crlf_profiles_keep_every_other_byte() {
    let pc = Pc::new();
    let utf16 =
        |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let (wide, narrow) = ("home/.config/powershell/profile.ps1", "home/.bashrc");
    pc.write(wide, "");
    for (file, make) in [
        (wide, &utf16 as &dyn Fn(&str) -> Vec<u8>),
        (narrow, &|t: &str| t.as_bytes().to_vec()),
    ] {
        fs::write(pc.path(file), make("\u{feff}mine Ċ é\r\nlast line")).unwrap();
        let prepared = pc.path(if file == wide { "wide" } else { "narrow" });
        fs::write(
            prepared,
            make("\u{feff}mine Ċ é\r\nlast line\r\nadded one\r\nadded two\r\n"),
        )
        .unwrap();
    }
    let install = pc.copier("install", &[("wide", wide), ("narrow", narrow)]);
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
    // I edit both afterwards, so the backup can't simply be put back.
    let add = |file: &str, text: Vec<u8>| {
        let now = fs::read(pc.path(file)).unwrap();
        fs::write(pc.path(file), [now, text].concat()).unwrap();
    };
    add(wide, utf16("later Ċ\r\n"));
    add(narrow, b"later\r\n".to_vec());
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    let left = "\u{feff}mine Ċ é\r\nlast line\r\nlater";
    assert_eq!(
        fs::read(pc.path(wide)).unwrap(),
        utf16(&format!("{left} Ċ\r\n"))
    );
    assert_eq!(
        fs::read(pc.path(narrow)).unwrap(),
        format!("{left}\r\n").as_bytes()
    );
}

#[test]
fn folder_swapped_for_a_link_is_not_followed() {
    let pc = Pc::new();
    install_demo(&pc);
    fs::rename(pc.path("home/.demo"), pc.path("precious")).unwrap();
    test_support::link_dir(&pc.path("precious"), &pc.path("home/.demo"));
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert!(pc.path("precious/app").exists() && pc.path("precious/bin/tool").exists());
    assert!(!remove.out.contains("Completely"), "{}", remove.out);
}

#[test]
fn file_in_use_is_reported_and_a_second_run_finishes() {
    let pc = Pc::new();
    install_demo(&pc);
    #[cfg(windows)]
    let in_use = {
        use std::os::windows::fs::OpenOptionsExt;
        let mut options = fs::OpenOptions::new();
        options
            .read(true)
            .share_mode(1)
            .open(pc.path("home/.demo/bin/tool"))
            .unwrap()
    };
    #[cfg(unix)]
    set_writable(&pc.path("home/.demo/bin"), false);

    let first = pc.tool(&["remove", "demo", "--yes"]);
    #[cfg(windows)]
    drop(in_use);
    #[cfg(unix)]
    set_writable(&pc.path("home/.demo/bin"), true);

    // Linux and macOS can move a folder with a locked one inside. Windows can't.
    if cfg!(windows) {
        assert_eq!(first.code, 1, "{}", first.out);
        assert!(first.out.contains("~/.demo/bin/tool"), "{}", first.out);
        assert!(!first.out.contains("Completely"), "{}", first.out);
        assert!(!pc.path("home/.demo/app").exists() && pc.path("home/.demo/bin/tool").exists());
        assert!(pc.tool(&["list"]).out.contains("demo"));
        let second = pc.tool(&["remove", "demo", "--yes"]);
        assert_ok(&second);
    }
    assert!(!pc.path("home/.demo").exists());
}

#[test]
fn works_from_inside_the_folder_being_removed() {
    let pc = Pc::new();
    install_demo(&pc);
    let mut command = pc.command(&["remove", "demo", "--yes"]);
    let remove = common::said(
        command
            .current_dir(pc.path("home/.demo/bin"))
            .output()
            .unwrap(),
    );
    assert_ok(&remove);
    assert!(!pc.path("home/.demo").exists());
}

/// Installs these files and system settings under a name that says nothing about them.
fn install_as_first(pc: &Pc, state: &SystemState, files: &[&str]) {
    let prepared = FakeSystem::new(pc.path("prepared.json"));
    prepared.write(state).unwrap();
    prepared.set_admin(false).unwrap();
    pc.write("home/AppData/Local/old/x", "mine");
    let makes_files = fs::read_to_string(pc.installer("files", files, &[], 0, 0)).unwrap();
    let install = pc.copier("install", &[("prepared.json", "system.json")]);
    let sets = fs::read_to_string(&install).unwrap();
    fs::write(&install, sets + &makes_files).unwrap();
    assert_ok(&pc.tool(&["run", "--name", "first", &install]));
}

/// Its entry in the list of programs says what it is called, and goes first.
#[test]
fn what_an_uninstaller_leaves_behind_is_still_known() {
    let pc = Pc::new();
    let state = SystemState {
        items: [program(r"C:\Demo\un.exe /S")].into(),
        ..SystemState::default()
    };
    install_as_first(&pc, &state, &["home/AppData/Local/Demo App/cache"]);
    assert_ok(&pc.tool(&["remove", "first", "--yes"]));
    assert!(!pc.path("home/AppData/Local/Demo App").exists());
}

/// The PATH entry shows whose folder it is, and only the first try takes it out.
#[test]
#[cfg(windows)]
fn a_second_try_still_knows_what_the_first_one_knew() {
    let pc = Pc::new();
    let folder = "home/AppData/Local/tool-of-someone";
    let state = SystemState {
        path: vec![(Scope::User, pc.path(folder).display().to_string())],
        ..SystemState::default()
    };
    let file = format!("{folder}/tool.exe");
    install_as_first(&pc, &state, &[&file]);
    let in_use = lock(&pc, &file);
    assert_eq!(pc.tool(&["remove", "first", "--yes"]).code, 1);
    drop(in_use);
    assert_ok(&pc.tool(&["remove", "first", "--yes"]));
    assert!(!pc.path(folder).exists());
}

/// Installs files and system settings together.
fn install_with(pc: &Pc, state: &SystemState, admin: bool) {
    let prepared = FakeSystem::new(pc.path("prepared.json"));
    prepared.write(state).unwrap();
    prepared.set_admin(admin).unwrap();
    pc.write("prepared.txt", "app");
    fs::create_dir_all(pc.path("home/.config")).unwrap();
    let install = pc.copier(
        "install",
        &[
            ("prepared.json", "system.json"),
            ("prepared.txt", "home/.demo-app"),
        ],
    );
    pc.write("home/.config/demo/old", "1");
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
}

#[test]
fn stops_and_explains_when_admin_is_needed() {
    let pc = Pc::new();
    let path = vec![
        (Scope::Machine, "demo-for-everyone".into()),
        (Scope::User, "demo-for-me".into()),
    ];
    install_with(
        &pc,
        &SystemState {
            path,
            ..SystemState::default()
        },
        false,
    );
    let before = listing(&pc);
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(remove.code, 1);
    assert!(
        remove.err.contains("admin") && remove.err.contains("demo-for-everyone"),
        "{}",
        remove.err
    );
    assert!(!remove.err.contains("demo-for-me"), "{}", remove.err);
    assert_eq!(listing(&pc), before);
    assert_eq!(
        FakeSystem::new(pc.path("system.json"))
            .read()
            .unwrap()
            .path
            .len(),
        2
    );
}

fn program(command: &str) -> SystemItem {
    SystemItem {
        kind: ItemKind::InstalledProgram,
        id: r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Demo".into(),
        value: format!("Demo App\n{command}"),
    }
}

#[test]
fn runs_the_official_uninstaller_then_clears_the_rest() {
    let pc = Pc::new();
    let key = SystemItem {
        kind: ItemKind::RegistryKey,
        id: r"HKCU\Software\Demo".into(),
        value: String::new(),
    };
    let state = SystemState {
        path: vec![(Scope::User, "demo".into())],
        items: [program(r"C:\Demo\un.exe /S"), key].into(),
        ..SystemState::default()
    };
    install_with(&pc, &state, false);
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert!(
        remove.out.contains("the uninstaller of \"Demo App\":\n"),
        "{}",
        remove.out
    );
    assert_eq!(
        FakeSystem::new(pc.path("system.json")).read().unwrap(),
        SystemState::default()
    );
}

#[test]
fn cancelled_uninstaller_stops_everything() {
    let pc = Pc::new();
    install_with(
        &pc,
        &SystemState {
            path: Vec::new(),
            items: [program(r"C:\Demo\cancelled.exe")].into(),
            ..SystemState::default()
        },
        false,
    );
    let before = listing(&pc);
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(remove.code, 1);
    assert!(remove.err.contains("didn't finish"), "{}", remove.err);
    assert_eq!(listing(&pc), before);
    assert!(pc.tool(&["list"]).out.contains("demo"));
}

#[test]
fn shared_folder_goes_with_the_last_install() {
    let pc = Pc::new();
    install_demo(&pc);
    let second = pc.installer("second", &["home/.demo/bin/yarn"], &[], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "yarn", &second]));
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    assert!(pc.path("home/.demo/bin/yarn").exists() && !pc.path("home/.demo/app").exists());
    assert_ok(&pc.tool(&["remove", "yarn", "--yes"]));
    assert!(!pc.path("home/.demo/bin/yarn").exists());
}

#[test]
fn an_incomplete_receipt_is_never_called_complete() {
    let pc = Pc::new();
    install_demo(&pc);
    let file = pc.path("data/receipts/demo/receipt.json");
    let text = fs::read_to_string(&file)
        .unwrap()
        .replace(r#""complete":true"#, r#""complete":false"#);
    fs::write(file, text).unwrap();
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert!(
        !remove.out.contains("Completely") && remove.out.contains("interrupted"),
        "{}",
        remove.out
    );
}

/// Stops or allows changes inside a folder. Does nothing if the folder is gone.
#[cfg(unix)]
fn set_writable(folder: &std::path::Path, writable: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if writable { 0o755 } else { 0o555 };
    let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode));
}

// Mistakes the first review found.

/// Installer replaces .bashrc by `installed`; afterwards the file becomes `later`.
fn rewrite(before: &str, installed: &str, later: &str) -> (String, String) {
    let pc = Pc::new();
    pc.write("home/.bashrc", before);
    pc.write("new", installed);
    let i = pc.copier("install", &[("new", "home/.bashrc")]);
    let run = pc.tool(&["run", "--name", "demo", &i]);
    assert_ok(&run);
    pc.write("home/.bashrc", later);
    let r = pc.tool(&["remove", "demo", "--yes"]);
    (pc.read("home/.bashrc"), r.out)
}
#[test]
fn a_rewritten_profile_gets_my_lines_back() {
    let (left, _) = rewrite(
        "alias ll='ls -l'\nexport EDITOR=vim\nexport TOKEN=abc\n",
        "alias ll='ls -l'\r\nexport EDITOR=vim\r\nexport TOKEN=abc\r\nexport DEMO=1\r\n",
        "alias ll='ls -l'\r\nexport EDITOR=vim\r\nexport TOKEN=abc\r\nexport DEMO=1\r\nalias later=1\r\n",
    );
    assert!(left.contains("EDITOR=vim"), "left: {left:?}");
}
#[test]
fn a_replaced_line_comes_back() {
    let (left, _) = rewrite(
        "export PATH=\"$HOME/bin:$PATH\"\n",
        "export PATH=\"$HOME/.demo:$HOME/bin:$PATH\"\n",
        "export PATH=\"$HOME/.demo:$HOME/bin:$PATH\"\nalias later=1\n",
    );
    assert!(left.contains("$HOME/bin"), "left: {left:?}");
}
#[cfg(windows)]
fn lock(pc: &Pc, f: &str) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(pc.path(f))
        .unwrap()
}
#[test]
#[cfg(windows)]
fn a_second_try_keeps_my_own_identical_line_and_path_entry() {
    let pc = Pc::new();
    pc.write("home/.bashrc", "mine\nexport DEMO=1\n");
    let sys = FakeSystem::new(pc.path("system.json"));
    let p = |n: usize| SystemState {
        path: vec![(Scope::User, "C:\\mine".to_string()); n],
        ..Default::default()
    };
    sys.write(&p(1)).unwrap();
    FakeSystem::new(pc.path("prepared.json"))
        .write(&p(2))
        .unwrap();
    pc.write("app", "x");
    pc.write("bashrc2", "mine\nexport DEMO=1\nexport DEMO=1\n");
    fs::create_dir_all(pc.path("home/.demo")).unwrap();
    pc.write("home/.demo/old", "1");
    let i = pc.copier(
        "install",
        &[
            ("prepared.json", "system.json"),
            ("app", "home/.demo/app"),
            ("bashrc2", "home/.bashrc"),
        ],
    );
    assert_ok(&pc.tool(&["run", "--name", "demo", &i]));
    let l = lock(&pc, "home/.demo/app");
    assert_eq!(pc.tool(&["remove", "demo", "--yes"]).code, 1);
    drop(l);
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    let (rc, path) = (pc.read("home/.bashrc"), sys.read().unwrap().path);
    assert!(
        rc == "mine\nexport DEMO=1\n" && path.len() == 1,
        "bashrc {rc:?} path {path:?}"
    );
}
#[test]
#[cfg(windows)]
fn a_second_try_says_the_truth() {
    let pc = Pc::new();
    let i = pc.installer("install", &["home/.demo/app"], &["export DEMO=1"], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "demo", &i]));
    let l = lock(&pc, "home/.demo/app");
    let first = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(first.code, 1);
    drop(l);
    let second = pc.tool(&["remove", "demo", "--yes"]);
    assert!(
        second.out.contains("Completely removed"),
        "bashrc {:?}\n{}",
        pc.read("home/.bashrc"),
        second.out
    );
}
#[test]
fn an_unreadable_leftover_keeps_the_receipt() {
    let pc = Pc::new();
    let i = pc.installer(
        "install",
        &["home/.demo/app", "home/.demo/data/db"],
        &[],
        0,
        0,
    );
    assert_ok(&pc.tool(&["run", "--name", "demo", &i]));
    test_support::set_readable(&pc.path("home/.demo/data"), false);
    assert_eq!(pc.tool(&["remove", "demo", "--yes"]).code, 1);
    test_support::set_readable(&pc.path("home/.demo/data"), true);
    let again = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(
        again.code,
        0,
        "db still there: {}; second try: {}",
        pc.path("home/.demo/data/db").exists(),
        again.err
    );
}
#[test]
fn everything_asked_about_is_named() {
    let pc = Pc::new();
    let files: Vec<String> = (10..40).map(|n| format!("home/.demo/part{n}")).collect();
    let files: Vec<&str> = files.iter().map(|s| s.as_str()).collect();
    let i = pc.installer("install", &files, &[], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "demo", &i]));
    for n in 10..40 {
        pc.write(&format!("home/.demo/part{n}"), "I edited this one");
    }
    let r = pc.answer(&["remove", "demo"], "y\ny\n");
    assert!(
        (10..40).all(|n| r.out.contains(&format!("part{n}"))),
        "some were never named"
    );
}
#[test]
fn a_damaged_other_receipt_stops_the_removal() {
    let pc = Pc::new();
    let i = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "demo", &i]));
    let d = pc.path("data/receipts");
    fs::create_dir_all(d.join("other")).unwrap();
    let t = fs::read_to_string(d.join("demo/receipt.json"))
        .unwrap()
        .replace("\"format\":1", "\"format\":2");
    fs::write(d.join("other/receipt.json"), t).unwrap();
    let r = pc.tool(&["remove", "demo", "--yes"]);
    assert!(r.err.contains("nothing was removed"), "{}", r.err);
    assert!(
        pc.path("home/.demo/app").exists(),
        "a file that \"other\" also lists was removed"
    );
}
#[test]
fn a_receipt_that_was_never_fully_saved_stops_nothing() {
    let pc = Pc::new();
    pc.write("data/receipts/half/backup/0123", "mine\n");
    install_demo(&pc);
    let list = pc.tool(&["list"]);
    assert!(list.out.contains("demo"), "{}", list.out);
    assert_eq!(list.err, "");
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    assert!(!pc.path("home/.demo").exists());
    assert_eq!(pc.read("data/receipts/half/backup/0123"), "mine\n");
}
#[test]
fn a_moved_folder_does_not_drop_the_receipt_unasked() {
    let pc = Pc::new();
    let i = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "demo", &i]));
    fs::rename(pc.path("home/.demo"), pc.path("home/.demo-moved")).unwrap();
    assert_eq!(pc.answer(&["remove", "demo"], "n\n").code, 1);
    fs::rename(pc.path("home/.demo-moved"), pc.path("home/.demo")).unwrap();
    assert!(pc.tool(&["list"]).out.contains("demo"));
}
#[test]
fn a_program_recorded_twice_is_uninstalled_once() {
    let pc = Pc::new();
    let prog = SystemItem {
        kind: ItemKind::InstalledProgram,
        id: r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Demo".into(),
        value: "Demo\nC:\\Demo\\un.exe".into(),
    };
    let with = SystemState {
        items: [prog].into(),
        ..Default::default()
    };
    let sys = FakeSystem::new(pc.path("system.json"));
    let prepared = FakeSystem::new(pc.path("prepared.json"));
    prepared.write(&with).unwrap();
    prepared.set_admin(false).unwrap();
    let i = pc.copier("install", &[("prepared.json", "system.json")]);
    assert_ok(&pc.tool(&["run", "--name", "demo", &i]));
    sys.write(&SystemState::default()).unwrap();
    assert_ok(&pc.tool(&["run", "--add-to", "demo", &i]));
    let r = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(r.out.matches("the uninstaller of").count(), 1);
}

/// An installer that deletes `.zshrc` and adds a file.
fn deleter(pc: &Pc) -> String {
    let install = pc.installer("deleter", &["home/.demo/late"], &[], 0, 0);
    let path = pc.path("home/.zshrc");
    let delete = if cfg!(windows) {
        format!("del \"{}\"\r\n", path.display())
    } else {
        format!("rm '{}'\n", path.display())
    };
    let script = fs::read_to_string(&install).unwrap();
    let (first, rest) = script.split_once('\n').unwrap();
    fs::write(&install, format!("{first}\n{delete}{rest}")).unwrap();
    install
}

#[test]
fn a_profile_deleted_by_the_install_comes_back() {
    let pc = Pc::new();
    pc.write("home/.zshrc", "my own\n");
    let run = pc.tool(&["run", "--name", "demo", &deleter(&pc)]);
    assert_ok(&run);
    assert!(run.err.contains("~/.zshrc   deleted"), "{}", run.err);
    assert!(!pc.path("home/.zshrc").exists());
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    assert_eq!(pc.read("home/.zshrc"), "my own\n");
}

#[test]
fn what_i_added_before_an_update_deleted_my_profile_is_saved() {
    let pc = Pc::new();
    pc.write("home/.zshrc", "my own\n");
    pc.write("new", "my own\nDEMO=1\n");
    let install = pc.copier("install", &[("new", "home/.zshrc")]);
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
    let edited = "my own\nDEMO=1\nadded later\n";
    pc.write("home/.zshrc", edited);
    assert_ok(&pc.tool(&["run", "--add-to", "demo", &deleter(&pc)]));
    let backups = fs::read_dir(pc.path("data/receipts/demo/backup")).unwrap();
    let texts: Vec<String> = backups
        .map(|f| fs::read_to_string(f.unwrap().path()).unwrap())
        .collect();
    assert!(texts.contains(&edited.to_string()), "{texts:?}");
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    assert_eq!(pc.read("home/.zshrc"), "my own\n");
}

#[test]
fn a_rewritten_profile_that_changed_again_is_not_touched() {
    let pc = Pc::new();
    pc.write("home/.bashrc", "PATH=mine\nEDITOR=vim\n");
    pc.write("new", "PATH=demo:mine\nEDITOR=vim\nDEMO=1\n");
    pc.write("app", "x");
    fs::create_dir_all(pc.path("home/.demo")).unwrap();
    let copies = [("new", "home/.bashrc"), ("app", "home/.demo/app")];
    let install = pc.copier("install", &copies);
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
    // The line that replaced mine is different now, so nobody can tell what belongs there.
    let edited = "PATH=demo:mine:more\nEDITOR=vim\nDEMO=1\n";
    pc.write("home/.bashrc", edited);
    let first = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(first.code, 1);
    assert_eq!(pc.read("home/.bashrc"), edited);
    assert!(!pc.path("home/.demo/app").exists());
    assert!(!first.out.contains("Completely"), "{}", first.out);
    // The whole old version is where it says.
    let backup = first.out.split("saved here: ").nth(1).unwrap();
    let backup = backup.lines().next().unwrap();
    assert_eq!(
        fs::read_to_string(backup).unwrap(),
        pc.read("home/.bashrc")
            .replace(":more", "")
            .replace("demo:", "")
            .replace("DEMO=1\n", "")
    );
    // Once I have sorted it out by hand, it is finished.
    fs::copy(backup, pc.path("home/.bashrc")).unwrap();
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
}

fn package(id: &str) -> SystemItem {
    SystemItem {
        kind: ItemKind::Package,
        id: id.into(),
        value: String::new(),
    }
}

/// Installs two packages and a folder with a file of each. `describe` says more about them.
fn install_packages(pc: &Pc, describe: impl FnOnce(&FakeSystem)) {
    let prepared = FakeSystem::new(pc.path("prepared.json"));
    let state = SystemState {
        items: [package("apt:libdemo"), package("apt:demo")].into(),
        ..SystemState::default()
    };
    prepared.write(&state).unwrap();
    describe(&prepared);
    pc.write("app", "x");
    fs::create_dir_all(pc.path("programs/demo")).unwrap();
    let copies = [
        ("prepared.json", "system.json"),
        ("app", "programs/demo/lib"),
        ("app", "programs/demo/app"),
    ];
    let install = pc.copier("install", &copies);
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
}

#[test]
fn a_package_that_others_need_stays_with_its_files() {
    let pc = Pc::new();
    let needed = |needed| FakePackage {
        files: vec![pc.path("programs/demo/lib")],
        needed,
        ..FakePackage::default()
    };
    install_packages(&pc, |system| {
        system
            .describe_package("apt:libdemo", needed(true))
            .unwrap();
    });
    let first = pc.answer(&["remove", "demo"], "y\n");
    assert_eq!(first.code, 1, "{}", first.out);
    assert!(first.out.contains("still needs it"), "{}", first.out);
    assert!(pc.path("programs/demo/lib").exists() && !pc.path("programs/demo/app").exists());
    let system = FakeSystem::new(pc.path("system.json"));
    assert_eq!(
        system.read().unwrap().items,
        [package("apt:libdemo")].into()
    );
    // Later the other program is gone.
    system
        .describe_package("apt:libdemo", needed(false))
        .unwrap();
    assert_ok(&pc.answer(&["remove", "demo"], "y\n"));
    assert!(!pc.path("programs/demo/lib").exists());
}

#[test]
fn settings_of_a_removed_package_are_left_to_the_package_manager() {
    let pc = Pc::new();
    install_packages(&pc, |system| {
        let package = FakePackage {
            settings: vec![pc.path("programs/demo/lib")],
            ..FakePackage::default()
        };
        system.describe_package("apt:demo", package).unwrap();
    });
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    assert!(remove.out.contains("sudo apt purge demo"), "{}", remove.out);
    assert!(!remove.out.contains("Completely"), "{}", remove.out);
    assert!(pc.path("programs/demo/lib").exists() && !pc.path("programs/demo/app").exists());
}

#[test]
fn the_whole_list_can_be_asked_for() {
    let pc = Pc::new();
    let files: Vec<String> = (10..40).map(|n| format!("home/.demo-{n}/app")).collect();
    let files: Vec<&str> = files.iter().map(|f| f.as_str()).collect();
    let install = pc.installer("install", &files, &[], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
    let short = pc.answer(&["remove", "demo"], "n\n");
    assert!(
        short.out.contains("more") && !short.out.contains("demo-39"),
        "{}",
        short.out
    );
    let long = pc.answer(&["remove", "demo"], "l\nn\n");
    assert_eq!(long.code, 1);
    for n in 10..40 {
        assert!(long.out.contains(&format!("demo-{n}")), "{n}: {}", long.out);
    }
}

#[test]
fn a_receipt_with_nothing_left_goes_when_you_agree() {
    for (args, typed) in [
        (vec!["remove", "demo", "--yes"], ""),
        (vec!["remove", "demo"], "y\n"),
    ] {
        let pc = Pc::new();
        install_demo(&pc);
        fs::remove_dir_all(pc.path("home/.demo")).unwrap();
        pc.write("home/.bashrc", "mine\n");
        let remove = pc.answer(&args, typed);
        assert_ok(&remove);
        assert!(remove.out.contains("off the list"), "{}", remove.out);
        assert!(!remove.out.contains("Completely"), "{}", remove.out);
        assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
    }
}

#[test]
#[cfg(windows)]
fn a_program_installed_again_is_not_uninstalled_by_a_second_try() {
    let pc = Pc::new();
    let state = SystemState {
        items: [program(r"C:\Demo\un.exe")].into(),
        ..SystemState::default()
    };
    install_with(&pc, &state, false);
    let in_use = lock(&pc, "home/.demo-app");
    assert_eq!(pc.tool(&["remove", "demo", "--yes"]).code, 1);
    drop(in_use);
    // I install it again myself, and then finish the removal of the first one.
    let system = FakeSystem::new(pc.path("system.json"));
    system.write(&state).unwrap();
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    assert_eq!(system.read().unwrap(), state);
}

/// What Windows added on a GitHub machine when it updated its Feedback Hub app by itself.
const FEEDBACK_HUB: [&str; 8] = [
    "feedback-hub",
    "insiderhub",
    "windows-feedback",
    ".fh",
    "AppXm4fjth7rfv9b2vppk3w1gcpsf4gy9r3n",
    "AppX1vt2x5ye9mvm9d5rmx31sbyp4dkb7a9t",
    "AppX6bz3cwzgfh9sbcsz4s7hnj8dcsp4jw2k",
    "AppXq0fevzme2pys62n3e0fbqa7peapykr8v",
];

fn class_key(name: &str) -> SystemItem {
    SystemItem {
        kind: ItemKind::RegistryKey,
        id: format!(r"HKCU\Software\Classes\{name}"),
        value: String::new(),
    }
}

#[test]
fn an_app_that_windows_updates_meanwhile_is_left_alone() {
    let pc = Pc::new();
    let others: Vec<SystemItem> = FEEDBACK_HUB.map(class_key).to_vec();
    let state = SystemState {
        items: others.iter().cloned().collect(),
        ..SystemState::default()
    };
    install_with(&pc, &state, true);
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert!(!pc.path("home/.demo-app").exists());
    let left = FakeSystem::new(pc.path("system.json")).read().unwrap();
    assert_eq!(left, state, "{}", remove.out);
}

#[test]
fn a_class_key_named_after_the_tool_goes_and_the_others_stay() {
    let pc = Pc::new();
    let (mine, other) = (class_key("Demo.Document"), class_key("feedback-hub"));
    let state = |items: &[&SystemItem]| SystemState {
        items: items.iter().copied().cloned().collect(),
        ..SystemState::default()
    };
    install_with(&pc, &state(&[&mine, &other]), true);
    let show = pc.tool(&["show", "demo", "--full"]).out;
    let (certain, unsure) = show.split_once("Unsure").unwrap();
    assert!(certain.contains(&mine.id) && !certain.contains(&other.id));
    assert!(unsure.contains(&other.id), "{show}");
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert!(!remove.out.contains(&other.id), "{}", remove.out);
    let untouched = "  1 change, probably from other programs\n";
    assert!(remove.out.contains(untouched), "{}", remove.out);
    let left = FakeSystem::new(pc.path("system.json")).read().unwrap();
    assert_eq!(left, state(&[&other]));
}

#[test]
fn parts_of_windows_that_appear_meanwhile_do_not_block_a_removal() {
    let item = |kind, id: &str, value: &str| SystemItem {
        kind,
        id: id.into(),
        value: value.into(),
    };
    // Microsoft Defender adds and removes this driver by itself.
    let driver = r"\??\C:\Windows\system32\drivers\wd\KslD.sys";
    for other in [
        item(ItemKind::Service, "KslD", driver),
        item(ItemKind::ScheduledTask, r"\Microsoft\Windows\Defrag\x", ""),
    ] {
        let pc = Pc::new();
        let state = SystemState {
            items: [other].into(),
            ..SystemState::default()
        };
        install_with(&pc, &state, true);
        let remove = pc.tool(&["remove", "demo", "--yes"]);
        assert_ok(&remove);
        assert!(!remove.out.contains("partly"), "{}", remove.out);
        let untouched = "  1 change, probably from other programs\n";
        assert!(remove.out.contains(untouched), "{}", remove.out);
        assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
        assert!(!pc.path("home/.demo-app").exists());
        let left = FakeSystem::new(pc.path("system.json")).read().unwrap();
        assert_eq!(left, state);
    }
}

#[test]
fn a_service_in_the_installs_folder_is_removed_with_it() {
    let pc = Pc::new();
    let program = pc.path("programs/Demo Tools/x.exe");
    let helper = SystemItem {
        kind: ItemKind::Service,
        id: "Helper".into(),
        value: format!("{} -k run", program.display()),
    };
    let state = SystemState {
        items: [helper].into(),
        ..SystemState::default()
    };
    FakeSystem::new(pc.path("prepared")).write(&state).unwrap();
    let one = pc.installer("one", &["programs/Demo Tools/x.exe"], &[], 0, 0);
    let two = pc.copier("two", &[("prepared", "system.json")]);
    let line = if cfg!(windows) {
        format!("& '{one}'; & '{two}'")
    } else {
        format!("'{one}' && '{two}'")
    };
    assert_ok(&pc.tool(&["run", "--name", "other", &line]));
    // With admin rights, someone has to read the list.
    let remove = pc.answer(&["remove", "other"], "y\n");
    assert_ok(&remove);
    let left = FakeSystem::new(pc.path("system.json")).read().unwrap();
    assert_eq!(left, SystemState::default(), "{}", remove.out);
}

/// Its old version was never saved, so it is lost, and that must be said.
#[test]
fn a_file_of_mine_that_the_install_replaced_and_that_is_gone_is_named() {
    let pc = Pc::new();
    pc.write("home/.local/bin/demo", "my own script");
    let install = pc.installer(
        "demo",
        &["home/.demo/app", "home/.local/bin/demo"],
        &[],
        0,
        0,
    );
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
    fs::remove_file(pc.path("home/.local/bin/demo")).unwrap();
    let said = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&said);
    let (before, after) = said.out.split_once("Removed \"demo\"").expect(&said.out);
    for part in [before, after] {
        assert!(part.contains("You had these before the install"), "{part}");
        assert!(part.contains("demo  the install replaced it"), "{part}");
    }
    assert!(!said.out.contains("Completely"), "{}", said.out);
    assert!(!said.out.contains("will stay"), "{}", said.out);
    // Nothing can be done about it, so it doesn't keep the receipt.
    assert!(!pc.tool(&["list"]).out.contains("demo"));
}

#[test]
fn a_variable_that_the_install_changed_and_that_is_gone_is_named() {
    let pc = Pc::new();
    let var = |value: &str| SystemItem {
        kind: ItemKind::EnvVar(Scope::User),
        id: "DEMO_HOME".into(),
        value: value.into(),
    };
    let state = |value: &str| SystemState {
        items: [var(value)].into(),
        ..SystemState::default()
    };
    let computer = FakeSystem::new(pc.path("system.json"));
    computer.write(&state("old")).unwrap();
    install_with(&pc, &state("new"), true);
    computer.write(&SystemState::default()).unwrap();
    let said = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&said);
    assert!(!said.out.contains("Completely"), "{}", said.out);
    assert!(
        said.out.contains("DEMO_HOME  the install changed it"),
        "{}",
        said.out
    );
}

fn thing(kind: ItemKind, id: &str, value: &str) -> SystemItem {
    SystemItem {
        kind,
        id: id.into(),
        value: value.into(),
    }
}

/// What other programs do by themselves while an install runs.
fn meanwhile() -> [SystemItem; 3] {
    let updater = r#""C:\Program Files (x86)\Google\GoogleUpdater\updater.exe" --system"#;
    [
        thing(ItemKind::Service, "GoogleUpdaterService", updater),
        thing(
            ItemKind::ScheduledTask,
            r"\MicrosoftEdgeUpdateTaskMachineUA",
            "",
        ),
        thing(ItemKind::RegistryKey, r"HKCU\Software\Other", ""),
    ]
}

/// Turns the receipt into one of an older version, which blamed everything on the install.
fn make_old(pc: &Pc) {
    let file = "data/receipts/demo/receipt.json";
    let mut receipt: serde_json::Value = serde_json::from_str(&pc.read(file)).unwrap();
    let changes = receipt["changes"].as_object_mut().unwrap();
    let others = changes.remove("items_unsure").unwrap();
    changes.remove("items_checked").unwrap();
    let all = changes["items_added"].as_array_mut().unwrap();
    all.extend(others.as_array().unwrap().iter().cloned());
    pc.write(file, &receipt.to_string());
}

#[test]
fn an_old_receipt_does_not_take_what_other_programs_added() {
    let pc = Pc::new();
    // Only the uninstall entry ties this key to the install, and that is gone first.
    let key = thing(ItemKind::RegistryKey, r"HKCU\Software\Easel", "");
    // For everyone who uses the computer, so it may run with admin rights.
    let uninstaller = pc.path("programs/easel/un.exe");
    let easel = SystemItem {
        value: format!("Easel Demo\n\"{}\"", uninstaller.display()),
        ..program("")
    };
    let id = easel.id.replace("Demo", "Easel").replace("HKCU", "HKLM");
    let easel = SystemItem { id, ..easel };
    let mut state = SystemState {
        items: meanwhile().into_iter().chain([easel, key]).collect(),
        ..SystemState::default()
    };
    install_with(&pc, &state, true);
    make_old(&pc);
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    let untouched = "  3 changes, probably from other programs\n";
    assert!(remove.out.contains(untouched), "{}", remove.out);
    assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
    let left = FakeSystem::new(pc.path("system.json")).read().unwrap();
    state.items = meanwhile().into();
    assert_eq!(left, state, "{}", remove.out);
}

#[test]
fn an_old_receipt_with_only_things_of_others_says_so() {
    let pc = Pc::new();
    let state = SystemState {
        items: meanwhile().into(),
        ..SystemState::default()
    };
    install_with(&pc, &state, true);
    make_old(&pc);
    fs::remove_file(pc.path("home/.demo-app")).unwrap();
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    assert!(remove.out.contains("nothing left"), "{}", remove.out);
    let untouched = "  3 changes, probably from other programs\n";
    assert!(remove.out.contains(untouched), "{}", remove.out);
    let left = FakeSystem::new(pc.path("system.json")).read().unwrap();
    assert_eq!(left, state);
}

#[test]
fn adding_to_an_old_receipt_checks_what_is_in_it() {
    let pc = Pc::new();
    let state = |items: &[SystemItem]| SystemState {
        items: items.iter().cloned().collect(),
        ..SystemState::default()
    };
    install_with(&pc, &state(&meanwhile()), true);
    make_old(&pc);
    let service = thing(ItemKind::Service, "demo", "x");
    let all = [&meanwhile()[..], std::slice::from_ref(&service)].concat();
    let next = FakeSystem::new(pc.path("next.json"));
    next.write(&state(&all)).unwrap();
    let update = pc.copier("update", &[("next.json", "system.json")]);
    assert_ok(&pc.tool(&["run", "--add-to", "demo", &update]));
    let show = pc.tool(&["show", "demo", "--full"]).out;
    // What starts by itself now comes first, whoever has put it there. This is about the changes.
    let (_, changes) = show.split_once("\nAdded\n").expect(&show);
    let (certain, unsure) = changes.split_once("Unsure").expect(&show);
    assert!(certain.contains("service: demo"), "{show}");
    for other in meanwhile() {
        assert!(!certain.contains(&other.id), "{show}");
        assert!(unsure.contains(&other.id), "{show}");
    }
    assert_ok(&pc.answer(&["remove", "demo"], "y\n"));
    let left = FakeSystem::new(pc.path("system.json")).read().unwrap();
    assert_eq!(left, state(&meanwhile()));
}

const CLAUDE: &str = "home/.claude/settings.json";

/// What the settings of Claude Code are after an install that also adds a hook of its own there.
fn with_hook(command: &str) -> String {
    let mine = "node ~/mine.js";
    format!(
        "{{\"model\": \"opus\", \"hooks\": {{\"SessionStart\": [\
         {{\"hooks\": [{{\"type\": \"command\", \"command\": \"{mine}\"}}]}},\
         {{\"hooks\": [{{\"type\": \"command\", \"command\": \"{command}\"}}]}}]}}}}"
    )
}

/// Then it runs in every session from now on. Those settings are also yours, so they aren't changed.
#[test]
fn a_command_that_claude_code_runs_is_named_and_stays() {
    let pc = Pc::new();
    pc.write(
        CLAUDE,
        r#"{"model": "opus", "hooks": {"SessionStart": [{"hooks": [{"command": "node ~/mine.js"}]}]}}"#,
    );
    let new = with_hook("node ~/.demo/helper.js --token=abc123def");
    pc.write("prepared.json", &new);
    let install = pc.copier("install", &[("prepared.json", CLAUDE)]);
    let run = pc.tool(&["run", "--name", "demo", &install]);
    assert_ok(&run);
    let named = "SessionStart: node ~/.demo/helper.js --token=";
    let full = pc.tool(&["show", "demo", "--full"]).out;
    for text in [&run.err, &full] {
        assert!(
            text.contains("Claude Code now runs this by itself"),
            "{text}"
        );
        assert!(text.contains(named), "{text}");
        assert!(text.contains("~/.claude/settings.json"), "{text}");
        assert!(
            !text.contains("mine.js") && !text.contains("abc123def"),
            "{text}"
        );
    }
    assert!(!run.err.contains("all of this"), "{}", run.err);

    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert_eq!(pc.read(CLAUDE), new);
    assert!(
        remove.out.contains("Claude Code still runs this"),
        "{}",
        remove.out
    );
    assert!(remove.out.contains(named), "{}", remove.out);
    assert!(!remove.out.contains("abc123def"), "{}", remove.out);
    assert!(!remove.out.contains("Completely"), "{}", remove.out);
}

#[test]
fn a_command_that_is_out_of_claude_codes_settings_again_is_not_mentioned() {
    let pc = Pc::new();
    pc.write(CLAUDE, "{}");
    pc.write("prepared.json", &with_hook("node ~/.demo/helper.js"));
    let install = pc.installer("files", &["home/.demo/helper.js"], &[], 0, 0);
    let copies = pc.copier("install", &[("prepared.json", CLAUDE)]);
    let both = fs::read_to_string(&copies).unwrap() + &fs::read_to_string(install).unwrap();
    fs::write(&copies, both).unwrap();
    assert_ok(&pc.tool(&["run", "--name", "demo", &copies]));
    pc.write(CLAUDE, "{}");
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&remove);
    assert!(!remove.out.contains("Claude Code"), "{}", remove.out);
    assert!(!pc.path("home/.demo").exists());
}

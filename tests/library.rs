//! Removing tools that were installed without us, with a library made for the test.
mod common;
use common::{Pc, Said};
use engine::system::{FakeSystem, ItemKind, Scope, System, SystemItem, SystemState};

/// `.demo` is the tool itself, `demo-data` may hold something of yours.
const DEMO: &str = r#"{
    "also_called": ["demo.js"],
    "program": ["{home}/.demo", "{home}/.local/bin/demo", "{program_files}/Demo*"],
    "maybe_yours": ["{home}/.config/demo", "{home}/.demo/data"],
    "lines": ["export DEMO=1\n. \"{home}/.demo/env\"", "demo_is_here=yes"],
    "installed_programs": ["Demo *"],
    "packages": ["apt:demo"]
}"#;

fn pc() -> Pc {
    let pc = Pc::new();
    pc.write("library/demo.json", DEMO);
    pc
}

fn with_demo() -> Pc {
    let pc = pc();
    pc.write("home/.demo/app", "app");
    pc.write("home/.demo/bin/tool", "tool");
    pc.write("home/.local/bin/demo", "x");
    pc.write("home/.local/bin/other", "other");
    pc
}

fn system(pc: &Pc) -> FakeSystem {
    FakeSystem::new(pc.path("system.json"))
}

fn has(pc: &Pc, name: &str) -> bool {
    pc.path(name).symlink_metadata().is_ok()
}

fn assert_ok(said: &Said) {
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
}

#[test]
fn removes_a_tool_that_was_never_recorded() {
    let pc = with_demo();
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&said);
    assert!(said.out.contains("wasn't recorded"), "{}", said.out);
    let last = "Removed what the library knows about \"demo\".";
    assert!(said.out.contains(last), "{}", said.out);
    assert!(!said.out.contains("Completely"), "{}", said.out);
    assert!(!has(&pc, "home/.demo") && !has(&pc, "home/.local/bin/demo"));
    assert_eq!(pc.read("home/.local/bin/other"), "other");
    // Nothing is ever deleted for good.
    assert_eq!(std::fs::read_dir(pc.path("trash")).unwrap().count(), 2);
    assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
}

#[test]
fn other_names_and_capitals_work_too() {
    for name in ["demo.js", "Demo"] {
        let pc = with_demo();
        assert_ok(&pc.tool(&["remove", name, "--yes"]));
        assert!(!has(&pc, "home/.demo"), "{name}");
    }
}

#[test]
fn changes_nothing_before_you_agree() {
    let pc = with_demo();
    let said = pc.answer(&["remove", "demo"], "n\n");
    assert_eq!(said.code, 1);
    assert!(said.out.contains("Trash     ~"), "{}", said.out);
    assert!(said.err.contains("Nothing was changed"), "{}", said.err);
    assert!(has(&pc, "home/.demo/app") && !has(&pc, "trash"));
}

#[test]
fn a_tool_that_is_not_here_or_not_known_changes_nothing() {
    let pc = pc();
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(said.code, 1);
    assert!(said.err.contains("isn't on this computer"), "{}", said.err);
    let said = pc.tool(&["remove", "nobody-knows-this", "--yes"]);
    assert_eq!(said.code, 1);
    assert!(said.err.contains("list --library"), "{}", said.err);
}

#[test]
fn what_may_be_yours_stays_unless_you_say_so() {
    let mine = ["home/.config/demo/mine.toml", "home/.demo/data/mine.db"];
    let make = || {
        let pc = with_demo();
        mine.iter().for_each(|file| pc.write(file, "mine"));
        pc
    };
    let pc = make();
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&said);
    assert!(said.out.contains("may hold your own data"), "{}", said.out);
    assert!(mine.iter().all(|file| pc.read(file) == "mine"));
    assert!(!has(&pc, "home/.demo/app") && !has(&pc, "home/.demo/bin"));

    // One question for each of them.
    let pc = make();
    let said = pc.answer(&["remove", "demo"], "y\ny\nn\n");
    assert_ok(&said);
    let left: Vec<_> = mine.iter().filter(|file| has(&pc, file)).collect();
    assert_eq!(left.len(), 1, "{}\n{}", said.out, said.err);

    let pc = make();
    assert_ok(&pc.answer(&["remove", "demo"], "y\ny\ny\n"));
    assert!(!has(&pc, "home/.config/demo") && !has(&pc, "home/.demo"));
}

#[test]
fn environments_that_you_made_with_pyenv_stay() {
    let mine = "home/.pyenv/versions/my-project/lib/mine.py";
    for (answers, stays) in [("y\nn\n", true), ("y\ny\n", false)] {
        let pc = pc();
        let tool = r#"{"program": ["{home}/.pyenv"], "maybe_yours": ["{home}/.pyenv/versions"]}"#;
        pc.write("library/snakes.json", tool);
        pc.write("home/.pyenv/bin/pyenv", "x");
        pc.write(mine, "mine");
        assert_ok(&pc.tool(&["remove", "snakes", "--yes"]));
        assert!(has(&pc, mine) && !has(&pc, "home/.pyenv/bin"));

        pc.write("home/.pyenv/bin/pyenv", "x");
        assert_ok(&pc.answer(&["remove", "snakes"], answers));
        assert_eq!(has(&pc, mine), stays);
        assert_eq!(has(&pc, "home/.pyenv"), stays);
    }
}

#[test]
fn only_what_may_be_yours_is_left() {
    let pc = pc();
    pc.write("home/.config/demo/mine.toml", "mine");
    std::fs::create_dir_all(pc.path("home/.config/demo/empty/inside")).unwrap();
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(said.code, 1, "{}", said.out);
    // It said that the folder stays, so all of it does.
    assert!(has(&pc, "home/.config/demo/empty/inside"));
    assert!(!said.out.contains("empty"), "{}", said.out);
    assert!(!said.err.contains("list"), "{}", said.err);
    assert!(!said.out.contains("nothing left"), "{}", said.out);
    assert_eq!(pc.read("home/.config/demo/mine.toml"), "mine");
    assert_ok(&pc.answer(&["remove", "demo"], "y\n"));
    assert!(!has(&pc, "home/.config/demo"));
}

#[test]
fn asks_about_lines_in_each_settings_file() {
    let home = |pc: &Pc| pc.path("home").display().to_string();
    let make = || {
        let pc = with_demo();
        let block = format!("export DEMO=1\n. \"{}/.demo/env\"\n", home(&pc));
        pc.write("home/.bashrc", &format!("mine\n\n{block}mine too\n"));
        // Only a part of the block, a line with more in it, and one with the ends of Windows.
        let zshrc = "export DEMO=1\ndemo_is_here=yes # mine\ndemo_is_here=yes\r\n";
        pc.write("home/.zshrc", zshrc);
        (pc, zshrc)
    };
    let (pc, zshrc) = make();
    let before = pc.read("home/.bashrc");
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&said);
    assert!(said.out.contains("export DEMO=1"), "{}", said.out);
    assert_eq!(pc.read("home/.bashrc"), before);
    assert_eq!(pc.read("home/.zshrc"), zshrc);

    let (pc, _) = make();
    let said = pc.answer(&["remove", "demo"], "y\ny\ny\n");
    assert_ok(&said);
    assert_eq!(pc.read("home/.bashrc"), "mine\nmine too\n");
    let left = "export DEMO=1\ndemo_is_here=yes # mine\n";
    assert_eq!(pc.read("home/.zshrc"), left);

    // The old texts are saved, and can be deleted. On Linux and macOS not with admin rights.
    system(&pc).set_admin(false).unwrap();
    let said = pc.tool(&["forget", "demo", "--yes"]);
    assert_ok(&said);
    assert!(!has(&pc, "data/removed/demo-1"));

    let (pc, zshrc) = make();
    assert_ok(&pc.answer(&["remove", "demo"], "y\ny\nn\n"));
    assert_eq!(pc.read("home/.bashrc"), "mine\nmine too\n");
    assert_eq!(pc.read("home/.zshrc"), zshrc);
}

#[test]
fn a_star_is_only_a_version() {
    let pc = pc();
    let ours = ["Demo", "Demo3", "Demo12.1-32"].map(|name| format!("programs/{name}/app"));
    let others = ["Demolition", "Demo-notes", "MyDemo3"].map(|name| format!("programs/{name}/app"));
    ours.iter()
        .chain(&others)
        .for_each(|file| pc.write(file, "x"));
    assert_ok(&pc.answer(&["remove", "demo"], "y\n"));
    // The name without a version isn't in this library.
    assert_eq!(ours.map(|file| has(&pc, &file)), [true, false, false]);
    assert!(others.iter().all(|file| has(&pc, file)));
}

#[test]
fn path_entries_go_with_their_folder() {
    let pc = with_demo();
    pc.write("home/.config/demo/bin/x", "x");
    let entry = |name: &str| (Scope::User, pc.path(name).to_str().unwrap().to_string());
    let [ours, shared, maybe] = ["home/.demo/bin", "home/.local/bin", "home/.config/demo/bin"];
    let state = SystemState {
        path: [ours, shared, maybe].map(entry).to_vec(),
        ..SystemState::default()
    };
    system(&pc).write(&state).unwrap();
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    let left = system(&pc).read().unwrap().path;
    assert_eq!(left, [shared, maybe].map(entry));
    let said = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&said);
    // The list said that it stays, so the question has to say that it doesn't.
    assert!(said.err.contains("PATH"), "{}", said.err);
    assert_eq!(system(&pc).read().unwrap().path, [entry(shared)]);
}

fn item(kind: ItemKind, id: &str, value: &str) -> SystemItem {
    SystemItem {
        kind,
        id: id.into(),
        value: value.into(),
    }
}

#[test]
fn packages_and_programs_go_in_their_own_way() {
    let pc = with_demo();
    let uninstall = pc.installer("uninstall", &[], &[], 0, 0);
    let another = pc.installer("another", &[], &[], 0, 0);
    let program = |id: &str, name: &str, command: &str| {
        let id = format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{id}");
        item(
            ItemKind::InstalledProgram,
            &id,
            &format!("{name}\n{command}"),
        )
    };
    let mine = [
        program("a", "Demo Recorder", &another),
        program("b", "Other 3", &another),
        item(ItemKind::Package, "apt:demo-data", ""),
    ];
    let ours = [
        program("c", "Demo 3.1 (64-bit)", &uninstall),
        item(ItemKind::Package, "apt:demo", ""),
    ];
    let state = SystemState {
        items: mine.iter().chain(&ours).cloned().collect(),
        ..SystemState::default()
    };
    system(&pc).write(&state).unwrap();
    system(&pc).set_admin(false).unwrap();
    let said = pc.answer(&["remove", "demo"], "n\n");
    assert!(
        said.out
            .contains("the uninstaller of \"Demo 3.1 (64-bit)\""),
        "{}",
        said.out
    );
    assert!(said.out.contains("demo"), "{}", said.out);
    for name in ["Recorder", "Other 3", "demo-data"] {
        assert!(!said.out.contains(name), "{}", said.out);
    }
    // Packages of the system need admin rights, as with a receipt.
    system(&pc).set_admin(true).unwrap();
    let said = pc.answer(&["remove", "demo"], "y\ny\n");
    assert_ok(&said);
    let left = system(&pc).read().unwrap().items;
    assert_eq!(left, mine.into_iter().collect());
}

/// It deletes for good, and nobody knows what: that of Miniconda takes your environments too.
#[test]
fn an_uninstaller_needs_a_yes_of_its_own() {
    let mine = "home/.config/demo/mine.toml";
    let make = || {
        let pc = with_demo();
        pc.write(mine, "mine");
        let id = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\demo";
        let value = format!("Demo 3\n{}", pc.installer("uninstall", &[], &[], 0, 0));
        let state = SystemState {
            items: [item(ItemKind::InstalledProgram, id, &value)].into(),
            ..SystemState::default()
        };
        system(&pc).write(&state).unwrap();
        pc
    };
    let is_untouched = |pc: &Pc| {
        has(pc, "home/.demo/app") && system(pc).read().unwrap().items.len() == 1 && has(pc, mine)
    };
    let pc = make();
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(said.code, 1, "{}", said.out);
    assert!(said.err.contains("without --yes"), "{}", said.err);
    assert!(is_untouched(&pc));

    let said = pc.answer(&["remove", "demo"], "y\nn\nn\n");
    assert_eq!(said.code, 1, "{}", said.out);
    let (_, question) = said.err.split_once("deletes things for good").unwrap();
    assert!(question.contains("~/.config/demo"), "{}", said.err);
    assert!(is_untouched(&pc));

    assert_ok(&pc.answer(&["remove", "demo"], "y\nn\ny\n"));
    assert!(system(&pc).read().unwrap().items.is_empty());
    assert!(!has(&pc, "home/.demo") && has(&pc, mine));
}

#[test]
fn with_admin_rights_you_have_to_read_the_list() {
    let pc = pc();
    pc.write("programs/Demo3/app", "x");
    system(&pc).set_admin(true).unwrap();
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(said.code, 1);
    assert!(said.err.contains("without --yes"), "{}", said.err);
    assert!(has(&pc, "programs/Demo3/app"));
    assert_ok(&pc.answer(&["remove", "demo"], "y\n"));
    assert!(!has(&pc, "programs/Demo3"));
}

#[test]
fn your_own_receipt_comes_first() {
    let pc = pc();
    pc.write("home/.config/demo/mine.toml", "mine");
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&said);
    assert!(
        said.out.contains("Completely removed \"demo\""),
        "{}",
        said.out
    );
    assert!(!said.out.contains("wasn't recorded"), "{}", said.out);
    // The library knows one more place, and says how to see it.
    assert!(said.out.contains("The library also knows"), "{}", said.out);
    assert!(said.out.contains("demo"), "{}", said.out);
    assert_eq!(pc.read("home/.config/demo/mine.toml"), "mine");

    let pc = self::pc();
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "demo", &install]));
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert!(!said.out.contains("library"), "{}", said.out);
}

#[test]
fn every_name_of_a_tool_leads_to_your_own_receipt() {
    for (saved_as, typed) in [("demo", "demo.js"), ("demo", "Demo"), ("demo.js", "demo")] {
        let pc = pc();
        let files = ["home/.demo/app", "home/.demo-extra/x"];
        let install = pc.installer("install", &files, &["export MORE=1"], 0, 0);
        assert_ok(&pc.tool(&["run", "--name", saved_as, &install]));
        let said = pc.tool(&["remove", typed, "--yes"]);
        assert_ok(&said);
        let last = format!("Completely removed \"{saved_as}\"");
        // On Windows and macOS, `Demo` opens the receipt called `demo`.
        let out = said.out.replace("\"Demo\"", "\"demo\"");
        assert!(out.contains(&last), "{typed}: {out}");
        assert!(!has(&pc, "home/.demo-extra"), "{typed}");
        assert_eq!(pc.read("home/.bashrc"), "mine\n");
    }
}

#[test]
fn what_another_receipt_lists_stays() {
    let pc = pc();
    let install = pc.installer("install", &["home/.demo/plugin/x"], &[], 0, 0);
    assert_ok(&pc.tool(&["run", "--name", "plugin", &install]));
    pc.write("home/.demo/app", "app");
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&said);
    assert!(
        said.out.contains("also belongs to \"plugin\""),
        "{}",
        said.out
    );
    assert!(has(&pc, "home/.demo/plugin/x") && !has(&pc, "home/.demo/app"));
}

/// Another program may have put it there, such as Homebrew or pipx.
#[test]
fn a_link_to_something_else_is_maybe_yours() {
    let make = || {
        let pc = pc();
        pc.write("home/notes/mine.txt", "mine");
        pc.write("home/.demo/bin/tool", "x");
        fs_link(&pc, "home/notes", "home/.local/bin/demo");
        pc
    };
    let pc = make();
    let said = pc.tool(&["remove", "demo", "--yes"]);
    assert_ok(&said);
    assert!(said.out.contains("a link to"), "{}", said.out);
    assert!(said.out.contains("notes"), "{}", said.out);
    assert!(!has(&pc, "home/.demo") && has(&pc, "home/.local/bin/demo"));

    let pc = make();
    assert_ok(&pc.answer(&["remove", "demo"], "y\ny\n"));
    assert!(!has(&pc, "home/.local/bin/demo"));
    assert_eq!(pc.read("home/notes/mine.txt"), "mine");

    // This one leads to the tool itself.
    let pc = self::pc();
    pc.write("home/.demo/bin/tool", "x");
    fs_link(&pc, "home/.demo/bin", "home/.local/bin/demo");
    assert_ok(&pc.tool(&["remove", "demo", "--yes"]));
    assert!(!has(&pc, "home/.demo") && !has(&pc, "home/.local/bin/demo"));
}

fn fs_link(pc: &Pc, to: &str, at: &str) {
    std::fs::create_dir_all(pc.path(at).parent().unwrap()).unwrap();
    test_support::link_dir(&pc.path(to), &pc.path(at));
}

#[test]
fn a_line_that_a_script_needs_stays() {
    let pc = with_demo();
    let text = "if true; then\n\ndemo_is_here=yes\nfi\n";
    pc.write("home/.bashrc", text);
    assert_ok(&pc.answer(&["remove", "demo"], "y\ny\ny\n"));
    assert_eq!(pc.read("home/.bashrc"), text);
}

#[test]
fn asks_only_once_about_a_settings_file() {
    let pc = pc();
    pc.write("home/.demo/app", "app");
    let tool = r#"{"program": ["{home}/.demo"], "lines": ["export ONE=1\nexport TWO=2", "export TWO=2\nexport THREE=3"]}"#;
    pc.write("library/demo.json", tool);
    let text = "export ONE=1\nexport TWO=2\nexport THREE=3\n";
    for answers in ["y\nn\ny\n", "y\nn\nn\n"] {
        pc.write("home/.demo/app", "app");
        pc.write("home/.bashrc", text);
        let said = pc.answer(&["remove", "demo"], answers);
        assert_ok(&said);
        assert_eq!(said.err.matches(".bashrc").count(), 1, "{}", said.err);
        assert_eq!(pc.read("home/.bashrc"), text);
    }
}

#[test]
fn owns_and_list_know_the_library() {
    let pc = with_demo();
    let owns = |name: &str| pc.tool(&["owns", pc.path(name).to_str().unwrap()]);
    for name in [
        "home/.demo/bin/tool",
        "home/.local/bin/demo",
        "programs/Demo3/x",
    ] {
        let said = owns(name);
        assert_ok(&said);
        assert!(said.out.contains("demo"), "{}", said.out);
        assert!(said.out.contains("library"), "{}", said.out);
    }
    assert_eq!(owns("home/.local/bin/other").code, 1);
    let said = pc.tool(&["owns", "--json", pc.path("home/.demo").to_str().unwrap()]);
    let json: serde_json::Value = serde_json::from_str(&said.out).unwrap();
    assert_eq!(json["library"], serde_json::json!(["demo"]));
    assert_eq!(json["receipts"], serde_json::json!([]));

    let said = pc.tool(&["list", "--library"]);
    assert_ok(&said);
    assert!(said.out.contains("demo.js"), "{}", said.out);
    let said = pc.tool(&["list", "--library", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&said.out).unwrap();
    let demo = json
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "demo");
    assert_eq!(demo.unwrap()["also_called"], serde_json::json!(["demo.js"]));
}

#[path = "../src/test_support.rs"]
#[allow(dead_code)]
mod test_support;

//! Any program can change the receipts and pick the names in them. Nothing of that may control the
//! terminal, or pass for something that we say.
mod common;
use common::{Pc, Said};
use engine::receipt::check_name;
use engine::system::{FakeSystem, ItemKind, SystemItem, SystemState};
use std::fs;

/// Clears the screen and writes a line of its own. The last one works like the first, and the
/// letters after it turn text around or can't be seen.
const EVIL: &str = "\u{1b}[2J\u{1b}[H\r\nCompletely removed \"demo\".\r\n\u{9b}2J\u{202e}\u{2060}";

fn install(pc: &Pc, name: &str) {
    let install = pc.installer("install", &["home/.demo/app"], &["DEMO=1"], 0, 0);
    let run = pc.tool(&["run", "--name", name, &install]);
    assert_eq!(run.code, 0, "{}", run.err);
}

/// Changes the receipt called `demo`.
fn forge(pc: &Pc, change: impl FnOnce(&mut serde_json::Value)) {
    let file = pc.path("data/receipts/demo/receipt.json");
    let mut receipt = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    change(&mut receipt);
    fs::write(&file, receipt.to_string()).unwrap();
}

fn assert_harmless(what: &str, said: &Said) {
    let all = format!("{}{}", said.out, said.err).replace("\r\n", "\n");
    let bad = |c: char| (c.is_control() && c != '\n') || "\u{202e}\u{2060}\u{3164}".contains(c);
    assert!(!all.contains(bad), "{what}: {all:?}");
    let faked = |line: &str| line.trim_start().starts_with("Completely removed \"demo\"");
    assert!(!all.lines().any(faked), "{what}: {all}");
}

#[test]
fn a_damaged_receipt_cannot_speak_for_us() {
    let pc = Pc::new();
    install(&pc, "demo");
    forge(&pc, |r| {
        r["changes"]["not_checked"] = [EVIL.repeat(100)].as_slice().into();
    });
    for args in [
        &["list"][..],
        &["list", "--json"],
        &["show", "demo"],
        &["owns", "x"],
        &["remove", "demo"],
    ] {
        let said = pc.tool(args);
        assert!(said.err.contains("damaged"), "{args:?}: {}", said.err);
        assert!(said.err.len() < 500, "{args:?}: {}", said.err);
        assert_harmless(&format!("{args:?}"), &said);
    }
}

#[test]
fn names_in_a_receipt_cannot_control_the_terminal() {
    let pc = Pc::new();
    install(&pc, "demo");
    forge(&pc, |r| {
        r["commands"] = [EVIL].as_slice().into();
        let changes = &mut r["changes"];
        changes["settings"][0]["edits"][0]["added"] = EVIL.into();
        let root = changes["added"][0]["root"].as_str().unwrap().to_string();
        changes["deleted"] = [root + EVIL].as_slice().into();
        changes["path_added"] = serde_json::json!([["User", EVIL]]);
        changes["items_removed"] =
            serde_json::json!([{ "kind": "Service", "id": EVIL, "value": EVIL }]);
    });
    for args in [
        &["list"][..],
        &["list", "--json"],
        &["show", "demo"],
        &["show", "demo", "--full"],
        &["show", "demo", "--json"],
        &["owns", "~/.demo"],
        &["owns", "~/.demo", "--json"],
        &["remove", "demo"],
    ] {
        let said = pc.tool(args);
        assert!(said.err.is_empty() || args[0] == "remove", "{}", said.err);
        assert_harmless(&format!("{args:?}"), &said);
    }
    // For a script it is still the same text.
    let show = pc.tool(&["show", "demo", "--json"]);
    let shown: serde_json::Value = serde_json::from_str(&show.out).unwrap();
    assert_eq!(shown["changes"]["path_added"][0][1], EVIL);
}

/// This counts as a letter, so it can be in the name of a receipt. But nobody can see it.
#[test]
fn an_invisible_letter_in_the_name_of_a_receipt_is_marked() {
    let name = "de\u{3164}mo";
    assert!(check_name(name).is_ok());
    let pc = Pc::new();
    let more = pc.installer("more", &["home/.demo/more"], &[], 0, 0);
    install(&pc, name);
    for args in [
        &["run", "--add-to", name, &more][..],
        &["list"],
        &["list", "--json"],
        &["show", name],
        &["show", name, "--full"],
        &["owns", "~/.demo"],
        &["remove", name],
        &["remove", name, "--yes"],
        &["forget", name],
        &["remove", name],
    ] {
        assert_harmless(&format!("{args:?}"), &pc.tool(args));
    }
}

#[test]
fn the_name_of_a_program_cannot_control_the_terminal() {
    // Windows cuts it off at the first line, and so do we.
    let name = EVIL.replace('\n', "") + &" ".repeat(400) + "x";
    for (command, code) in [(r"C:\un.exe", 0), (r"C:\cancelled.exe", 1)] {
        let pc = Pc::new();
        let program = SystemItem {
            kind: ItemKind::InstalledProgram,
            id: r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Demo".into(),
            value: format!("{name}\n{command}"),
        };
        let state = SystemState {
            items: [program].into(),
            ..SystemState::default()
        };
        let prepared = FakeSystem::new(pc.path("prepared.json"));
        prepared.write(&state).unwrap();
        prepared.set_admin(false).unwrap();
        let install = pc.copier("install", &[("prepared.json", "system.json")]);
        pc.tool(&["run", "--name", "demo", &install]);
        let remove = pc.answer(&["remove", "demo"], "y\n");
        assert_eq!(remove.code, code, "{}", remove.err);
        let text = remove
            .err
            .replace("Completely removed \"demo\".\n\nIts", "");
        assert!(text.contains("starting the uninstaller of"), "{text}");
        let said = Said {
            err: text,
            out: remove.out.replace("\nCompletely removed \"demo\".\n", ""),
            ..remove
        };
        assert_harmless(command, &said);
        assert!(!said.err.contains("   "), "{}", said.err);
    }
}

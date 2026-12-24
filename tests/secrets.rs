//! Passwords and keys that end up in receipts, as a real program with pretend installers.
mod common;
use common::Pc;
use std::fs;
use std::path::Path;

const BEFORE: &str = "//registry.npmjs.org/:_authToken=old-key\n";
const AFTER: &str = "//registry.npmjs.org/:_authToken=new-key\ncolor=always\n";

/// An installer that puts another key in `.npmrc`, and gets one itself.
fn install(pc: &Pc, name: &str) {
    pc.write("home/.npmrc", BEFORE);
    pc.write("prepared", AFTER);
    let install = pc.copier("install", &[("prepared", "home/.npmrc")]);
    let run = pc.tool(&[
        "run", "--name", name, "--json", &install, "--token", "my-key",
    ]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("color=always"), "{}", run.out);
    assert_hidden(&run.out);
    assert_eq!(pc.read("home/.npmrc"), AFTER);
}

fn assert_hidden(text: &str) {
    for key in ["old-key", "new-key", "my-key"] {
        assert!(!text.contains(key), "{key} is in: {text}");
    }
    assert!(text.contains("[hidden]"), "{text}");
}

/// The files below `folder` that have `text` in them.
fn files_with(folder: &Path, text: &str) -> usize {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let count = |path: &Path| match fs::read_to_string(path) {
        Ok(found) => usize::from(found.contains(text)),
        Err(_) => files_with(path, text),
    };
    entries.map(|entry| count(&entry.path())).sum()
}

#[test]
fn passwords_are_not_shown_but_come_back() {
    let pc = Pc::new();
    install(&pc, "demo");
    for args in [
        &["show", "demo", "--full"][..],
        &["show", "demo", "--json"],
        &["list", "--json"],
    ] {
        assert_hidden(&pc.tool(args).out);
    }
    // The command is only kept to look at, so its password isn't needed.
    assert_eq!(files_with(&pc.path("data"), "my-key"), 0);
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(remove.code, 0, "{}", remove.err);
    assert_eq!(pc.read("home/.npmrc"), BEFORE);
}

#[test]
fn old_records_can_be_deleted() {
    let pc = Pc::new();
    // Elsewhere, that is for the user and not for an administrator.
    let system = engine::system::FakeSystem::new(pc.path("system.json"));
    system.set_admin(cfg!(windows)).unwrap();
    for name in ["demo", "demo", "other"] {
        install(&pc, name);
        let remove = pc.tool(&["remove", name, "--yes"]);
        let how = format!("whatgotin forget {name}");
        assert!(remove.out.contains(&how), "{}", remove.out);
    }
    install(&pc, "still-here");
    let removed = pc.path("data/removed");
    let has_old_keys = || files_with(&removed, "old-key") > 0;
    assert!(has_old_keys());

    let no = pc.answer(&["forget"], "n\n");
    assert_eq!(no.code, 1);
    assert!(no.out.contains("demo  (2 records)") && no.out.contains("other"));
    assert_eq!(fs::read_dir(&removed).unwrap().count(), 3);

    assert_eq!(pc.answer(&["forget", "demo"], "y\n").code, 0);
    assert_eq!(fs::read_dir(&removed).unwrap().count(), 1);
    assert_eq!(pc.tool(&["forget", "--yes"]).code, 0);
    assert!(!has_old_keys());
    assert!(pc.tool(&["forget"]).out.contains("nothing to delete"));

    // What is still installed keeps its record, because a removal needs it.
    let refused = pc.tool(&["forget", "still-here", "--yes"]);
    assert_eq!(refused.code, 1);
    assert!(
        refused.err.contains("whatgotin remove still-here"),
        "{}",
        refused.err
    );
    assert!(pc.tool(&["forget", "nope"]).err.contains("nope"));
    assert!(
        pc.tool(&["forget", "../receipts"])
            .err
            .contains("can't be used as a name")
    );
    assert_eq!(pc.tool(&["remove", "still-here", "--yes"]).code, 0);
}

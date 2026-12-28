//! Installs that put things outside of the watched places, where your own work is too.
mod common;
use common::{Pc, Said};
use std::fs;

const ASKS: &str = "(2 files, ";

fn assert_ok(said: &Said) {
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
}

/// A second disk with your own work on it, and an install that uses both.
fn installed(files: &[&str]) -> Pc {
    let pc = Pc::new();
    pc.write("drive/Projects/app/main.rs", "mine");
    let install = pc.installer("install", files, &[], 0, 0);
    let run = pc.tool(&["run", "--name", "demo", &install]);
    assert_ok(&run);
    assert!(run.err.contains("Elsewhere 1 new folder"), "{}", run.err);
    pc
}

const BOTH: &[&str] = &[
    "home/.demo/app",
    "drive/sdk/bin/adb",
    "drive/sdk/version",
    "drive/Projects/app/new.rs",
];

fn is_listed(pc: &Pc) -> bool {
    pc.tool(&["list"]).out.contains("demo")
}

#[test]
fn a_new_folder_goes_if_you_agree_and_your_work_stays() {
    let pc = installed(BOTH);
    let show = pc.tool(&["show", "demo"]);
    assert!(show.out.contains("1 other change, maybe"), "{}", show.out);
    let remove = pc.answer(&["remove", "demo"], "y\ny\n");
    assert_ok(&remove);
    // It is named with its whole path before anyone agrees to anything.
    let folder = pc.path("drive/sdk").display().to_string();
    assert!(remove.out.contains(&folder), "{}", remove.out);
    assert!(
        remove.err.contains(&format!("{folder} {ASKS}")),
        "{}",
        remove.err
    );
    assert!(
        !pc.path("drive/sdk").exists() && !pc.path("home/.demo").exists(),
        "{}",
        remove.out
    );
    assert!(pc.path("drive/Projects/app/new.rs").exists());
    let others = "Not touched: 1 change elsewhere, maybe your own work.";
    assert!(remove.out.contains(others), "{}", remove.out);
    assert!(!is_listed(&pc));
    // Nothing is ever deleted for good.
    assert_eq!(fs::read_dir(pc.path("trash")).unwrap().count(), 2);
}

#[test]
fn a_new_folder_stays_if_you_want_to_keep_it() {
    for typed in ["y\nn\n", "y\n"] {
        let pc = installed(BOTH);
        let remove = pc.answer(&["remove", "demo"], typed);
        assert_ok(&remove);
        assert!(pc.path("drive/sdk/bin/adb").exists() && !pc.path("home/.demo").exists());
        assert!(
            remove.out.contains("you wanted to keep it"),
            "{}",
            remove.out
        );
        assert!(!remove.out.contains("Completely"), "{}", remove.out);
        assert!(!is_listed(&pc));
    }
    // Then there are no other questions either.
    let pc = installed(BOTH);
    let remove = pc.answer(&["remove", "demo"], "n\ny\n");
    assert_eq!(remove.code, 1);
    assert!(pc.path("drive/sdk").exists() && pc.path("home/.demo").exists());
    assert!(!remove.err.contains(ASKS), "{}", remove.err);
}

#[test]
fn nobody_agrees_with_yes() {
    let pc = installed(BOTH);
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(remove.code, 1, "{}", remove.out);
    assert!(pc.path("drive/sdk/bin/adb").exists() && !pc.path("home/.demo").exists());
    assert!(remove.out.contains("only partly removed"), "{}", remove.out);
    assert!(is_listed(&pc));
    // The rest still works later.
    let again = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&again);
    assert!(!pc.path("drive/sdk").exists() && !is_listed(&pc));
}

#[test]
fn an_install_can_be_only_elsewhere() {
    let pc = installed(&["drive/sdk/bin/adb", "drive/sdk/version"]);
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    assert!(!pc.path("drive/sdk").exists());
    assert!(remove.out.contains("Completely removed"), "{}", remove.out);
}

#[test]
fn what_you_put_in_there_later_has_a_question_of_its_own() {
    for (typed, is_there) in [("y\ny\nn\n", true), ("y\ny\ny\n", false)] {
        let pc = installed(BOTH);
        pc.write("drive/sdk/my-notes.txt", "mine");
        let remove = pc.answer(&["remove", "demo"], typed);
        assert_ok(&remove);
        assert_eq!(pc.path("drive/sdk/my-notes.txt").exists(), is_there);
        assert!(!pc.path("drive/sdk/bin").exists());
    }
}

/// A receipt is only a file, and someone could have changed it.
#[test]
fn a_changed_receipt_reaches_nothing_else() {
    for target in ["drive", "drive/Documents", "data", "home/Documents"] {
        let pc = installed(BOTH);
        let receipt = pc.path("data/receipts/demo/receipt.json");
        let text = fs::read_to_string(&receipt).unwrap();
        let json = |name: &str| serde_json::to_string(&pc.path(name)).unwrap();
        pc.write(&format!("{target}/mine"), "mine");
        let changed = text.replace(
            &json("drive/sdk").replace('"', ""),
            &json(target).replace('"', ""),
        );
        assert_ne!(changed, text);
        fs::write(&receipt, &changed).unwrap();
        let remove = pc.answer(&["remove", "demo"], "y\ny\ny\ny\n");
        assert!(
            pc.path(&format!("{target}/mine")).exists(),
            "{target}: {}",
            remove.out
        );
        assert!(!remove.err.contains(ASKS), "{target}: {}", remove.err);
        assert!(pc.path("drive/Projects/app/main.rs").exists());
    }
}

//! Some folders can only be opened by an administrator. An installer that has those rights can
//! still put something in there.
mod common;
#[path = "../src/test_support.rs"]
#[allow(dead_code)]
mod test_support;
use common::{Pc, Said};
use std::fs;
use test_support::set_readable;

const CLOSED: &str = "programs/closed.d";
const NAMED: &str =
    "closed.d   wasn't opened during the install, so something in it may have changed";

fn assert_ok(said: &Said) {
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
}

/// `run` keeps its output free for the installer.
fn run(pc: &Pc, install: &str) -> Said {
    let mut said = pc.tool(&["run", "--name", "demo", install]);
    said.out += &said.err;
    said
}

fn with_closed_folder() -> Pc {
    let pc = Pc::new();
    pc.write(&format!("{CLOSED}/mine"), "mine");
    set_readable(&pc.path(CLOSED), false);
    pc
}

/// An installer that may do more than we can.
fn installer(pc: &Pc, files: &[&str]) -> String {
    let install = pc.installer("install", files, &[], 0, 0);
    if cfg!(unix) {
        let folder = pc.path(CLOSED);
        let open = format!(
            "#!/bin/sh\nchmod 755 '{0}'\ntrap \"chmod 0 '{0}'\" EXIT\n",
            folder.display()
        );
        let script = pc.read("install.sh").replacen("#!/bin/sh\n", &open, 1);
        fs::write(&install, script).unwrap();
    }
    install
}

fn assert_off_the_list(pc: &Pc) {
    let list = pc.tool(&["list"]).out;
    assert!(!list.contains("demo"), "{list}");
}

#[test]
fn a_change_in_a_closed_folder_is_not_called_nothing() {
    let pc = with_closed_folder();
    let install = installer(&pc, &["programs/closed.d/new"]);
    let run = run(&pc, &install);
    let [show, full] = [&["show", "demo"][..], &["show", "demo", "--full"]].map(|a| pc.tool(a));
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    set_readable(&pc.path(CLOSED), true);
    for said in [&run, &show] {
        assert_ok(said);
        assert!(said.out.contains(NAMED), "{}", said.out);
        assert!(!said.out.contains("No changes found"), "{}", said.out);
        assert!(!said.out.contains("To reverse"), "{}", said.out);
    }
    assert!(full.out.contains("closed.d"), "{}", full.out);
    assert_ok(&remove);
    assert!(remove.out.contains("closed.d"), "{}", remove.out);
    assert!(pc.path("programs/closed.d/new").exists());
    assert_off_the_list(&pc);
}

#[test]
fn a_change_in_a_closed_folder_is_named_when_the_rest_goes() {
    let pc = with_closed_folder();
    let install = installer(&pc, &["home/.demo/app", "programs/closed.d/new"]);
    let run = run(&pc, &install);
    let remove = pc.answer(&["remove", "demo"], "y\n");
    set_readable(&pc.path(CLOSED), true);
    assert_ok(&run);
    assert!(run.out.contains("To reverse the rest"), "{}", run.out);
    assert_ok(&remove);
    let named = NAMED.replace("   ", "  ");
    assert_eq!(remove.out.matches(&named).count(), 2, "{}", remove.out);
    assert!(!remove.out.contains("Completely"), "{}", remove.out);
    assert!(!pc.path("home/.demo").exists());
    assert!(pc.path("programs/closed.d/new").exists());
    assert_off_the_list(&pc);
}

/// Some computers always have such folders.
#[test]
fn a_closed_folder_that_stays_the_same_is_not_mentioned() {
    let pc = with_closed_folder();
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    let run = run(&pc, &install);
    let full = pc.tool(&["show", "demo", "--full"]);
    let remove = pc.answer(&["remove", "demo"], "y\n");
    set_readable(&pc.path(CLOSED), true);
    for said in [&run, &full, &remove] {
        assert_ok(said);
        assert!(!said.out.contains("closed.d"), "{}", said.out);
    }
    assert!(run.out.contains("To reverse all of this"), "{}", run.out);
    assert!(remove.out.contains("Completely removed"), "{}", remove.out);
}

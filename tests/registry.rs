//! Registry keys go with everything in them, so everything in them has to be the install's own.
mod common;
use common::{Pc, Said};
use engine::system::{FakeSystem, ItemKind, System, SystemItem, SystemState};

const DEMO: &str = r"HKCU\Software\Demo";
const APP: &str = r"HKCU\Software\Demo\App";
const OTHER: &str = r"HKCU\Software\Demo\Other";
/// So deep down that a look at the whole computer doesn't see it.
const DEEP: &str = r"HKCU\Software\Demo\App\Deep";

fn key(id: &str) -> SystemItem {
    SystemItem {
        kind: ItemKind::RegistryKey,
        id: id.into(),
        value: String::new(),
    }
}

fn state(keys: &[&str]) -> SystemState {
    SystemState {
        items: keys.iter().map(|id| key(id)).collect(),
        ..SystemState::default()
    }
}

fn computer(pc: &Pc) -> FakeSystem {
    FakeSystem::new(pc.path("system.json"))
}

/// The keys that are left, with the deep ones.
fn left(pc: &Pc) -> Vec<String> {
    computer(pc).keys_inside(r"HKCU\Software").unwrap()
}

fn assert_ok(said: &Said) {
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
}

/// An install that adds these keys to those that are there.
fn install(pc: &Pc, args: &[&str], keys: &[&str], deep: &[&str]) {
    let prepared = FakeSystem::new(pc.path("prepared.json"));
    let mut items = computer(pc).read().unwrap();
    items.items.extend(state(keys).items);
    prepared.write(&items).unwrap();
    prepared.set_deep_keys(deep).unwrap();
    let install = pc.copier("install", &[("prepared.json", "system.json")]);
    assert_ok(&pc.tool(&[&["run"], args, &[&install]].concat()));
}

/// What another program does later.
fn add_later(pc: &Pc, keys: &[&str]) {
    let mut now = computer(pc).read().unwrap();
    now.items.extend(state(keys).items);
    computer(pc).write(&now).unwrap();
}

fn make_old(pc: &Pc) {
    let file = "data/receipts/demo/receipt.json";
    let mut receipt: serde_json::Value = serde_json::from_str(&pc.read(file)).unwrap();
    let changes = receipt["changes"].as_object_mut().unwrap();
    changes.remove("keys_inside").unwrap();
    pc.write(file, &receipt.to_string());
}

fn assert_off_the_list(pc: &Pc) {
    let list = pc.tool(&["list"]).out;
    assert!(!list.contains("demo"), "{list}");
}

#[test]
fn a_key_goes_with_all_that_the_install_put_in_it() {
    let pc = Pc::new();
    install(&pc, &["--name", "demo"], &[DEMO, APP], &[DEEP]);
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    assert!(remove.out.contains("Completely removed"), "{}", remove.out);
    assert!(left(&pc).is_empty());
}

#[test]
fn a_later_key_of_another_program_stays_with_the_key_it_is_in() {
    let pc = Pc::new();
    install(&pc, &["--name", "demo"], &[DEMO, APP], &[DEEP]);
    add_later(&pc, &[OTHER]);
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    assert_eq!(left(&pc), [DEMO, OTHER], "{}", remove.out);
    let why = format!("{DEMO}  holds {OTHER}, which wasn't there right after the install");
    assert_eq!(remove.out.matches(&why).count(), 2, "{}", remove.out);
    assert!(!remove.out.contains("Completely"), "{}", remove.out);
    assert_off_the_list(&pc);
}

#[test]
fn a_later_key_far_down_is_seen_too() {
    let pc = Pc::new();
    let second = r"HKCU\Software\Demo\Second";
    install(&pc, &["--name", "demo"], &[DEMO, APP, second], &[]);
    computer(&pc).set_deep_keys(&[DEEP]).unwrap();
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    assert_eq!(left(&pc), [DEMO, APP, DEEP], "{}", remove.out);
    let why = format!("{DEMO}  holds {DEEP}, which wasn't there");
    assert!(remove.out.contains(&why), "{}", remove.out);
    assert_off_the_list(&pc);
}

#[test]
fn a_key_with_one_of_another_receipt_in_it_stays() {
    let pc = Pc::new();
    install(&pc, &["--name", "demo"], &[DEMO, APP], &[]);
    install(&pc, &["--name", "other"], &[OTHER], &[]);
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    assert_eq!(left(&pc), [DEMO, OTHER], "{}", remove.out);
    let why = format!("{DEMO}  holds {OTHER}, which belongs to \"other\"");
    assert!(remove.out.contains(&why), "{}", remove.out);
    assert_off_the_list(&pc);
    assert_ok(&pc.answer(&["remove", "other"], "y\n"));
    assert_eq!(left(&pc), [DEMO]);
}

#[test]
fn a_later_run_can_add_keys_everywhere() {
    let pc = Pc::new();
    install(&pc, &["--name", "demo"], &[DEMO, APP], &[]);
    install(&pc, &["--add-to", "demo"], &[OTHER], &[DEEP]);
    let remove = pc.answer(&["remove", "demo"], "y\n");
    assert_ok(&remove);
    assert!(remove.out.contains("Completely removed"), "{}", remove.out);
    assert!(left(&pc).is_empty());
}

#[test]
fn what_came_between_two_runs_is_not_the_installs() {
    let pc = Pc::new();
    install(&pc, &["--name", "demo"], &[DEMO, APP], &[]);
    computer(&pc).set_deep_keys(&[DEEP]).unwrap();
    install(&pc, &["--add-to", "demo"], &[OTHER], &[DEEP]);
    assert_ok(&pc.answer(&["remove", "demo"], "y\n"));
    assert_eq!(left(&pc), [DEMO, APP, DEEP]);
    assert_off_the_list(&pc);
}

#[test]
fn an_old_receipt_does_not_know_what_was_in_a_key() {
    for (keys, stays) in [(&[DEMO][..], &[][..]), (&[DEMO, APP], &[DEMO, APP])] {
        let pc = Pc::new();
        install(&pc, &["--name", "demo"], keys, &[]);
        make_old(&pc);
        let remove = pc.answer(&["remove", "demo"], "y\n");
        assert_ok(&remove);
        assert_eq!(left(&pc), stays, "{}", remove.out);
        let is_told = remove.out.contains("no telling if the install made them");
        assert_eq!(is_told, !stays.is_empty(), "{}", remove.out);
        assert_off_the_list(&pc);
    }
}

#[test]
fn a_key_that_appears_during_the_question_is_not_lost() {
    let pc = Pc::new();
    install(&pc, &["--name", "demo"], &[DEMO, APP], &[]);
    let remove = pc.answer_after(&["remove", "demo"], || add_later(&pc, &[OTHER]), "y\n");
    assert_ok(&remove);
    assert_eq!(left(&pc), [DEMO, OTHER], "{}", remove.out);
}

/// The last check, right before a key goes.
#[test]
fn a_key_only_goes_with_what_was_known_to_be_in_it() {
    let pc = Pc::new();
    let mut computer = computer(&pc);
    computer.write(&state(&[DEMO, APP])).unwrap();
    computer.set_deep_keys(&[DEEP]).unwrap();
    let with = |inside: &[&str]| SystemItem {
        value: inside.join("\n"),
        ..key(DEMO)
    };
    for too_little in [&[][..], &[APP], &[DEEP]] {
        let error = computer.remove_item(&with(too_little), pc.dir.path());
        assert!(error.is_err());
        assert_eq!(left(&pc).len(), 3);
    }
    let all = with(&[APP, DEEP]);
    computer.remove_item(&all, pc.dir.path()).unwrap();
    assert!(left(&pc).is_empty());
}

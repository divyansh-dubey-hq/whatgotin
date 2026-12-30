//! Signs that something could take control: on the receipt, in `check`, and gone after `trust`.
mod common;
use common::{Pc, said};
use engine::system::{FakeSystem, ItemKind, Protection, SystemItem, SystemState};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;

fn system(pc: &Pc) -> FakeSystem {
    FakeSystem::new(pc.path("system.json"))
}

fn item(kind: ItemKind, id: &str, value: &str) -> SystemItem {
    SystemItem {
        kind,
        id: id.into(),
        value: value.into(),
    }
}

/// An installer that adds this program, which starts by itself from then on. `by` has signed it.
fn installer(pc: &Pc, name: &str, by: Option<&str>) -> String {
    let file = pc.path(&format!("home/.{name}/{name}.exe"));
    let prepared = FakeSystem::new(pc.path("prepared.json"));
    let start = item(ItemKind::Startup, name, &format!("\"{}\"", file.display()));
    let items = [start].into();
    let state = SystemState {
        items,
        ..SystemState::default()
    };
    prepared.write(&state).unwrap();
    prepared.sign(&file, by).unwrap();
    let copy = pc.copier("copy", &[("prepared.json", "system.json")]);
    let copy = fs::read_to_string(copy).unwrap();
    let copy = copy.lines().last().unwrap();
    let new = format!("home/.{name}/{name}.exe");
    let install = pc.installer("install", &[&new], &[], 0, 0);
    let script = fs::read_to_string(&install).unwrap();
    let script = script.replace("exit", &format!("{copy}\nexit"));
    fs::write(&install, script).unwrap();
    install
}

fn found(pc: &Pc) -> Value {
    let said = pc.tool(&["check", "--json"]);
    serde_json::from_str(&said.out).unwrap_or_else(|_| panic!("{}{}", said.out, said.err))
}

#[test]
fn a_receipt_names_what_could_take_control_until_you_trust_it() {
    let pc = Pc::new();
    let install = installer(&pc, "anydesk", Some("AnyDesk Software GmbH"));
    let run = pc.tool(&["run", "--name", "demo", &install]);
    let first = run.err.lines().find(|line| line.starts_with("  ")).unwrap();
    assert!(
        first.contains("Check     AnyDesk can control"),
        "{}",
        run.err
    );
    assert!(run.err.contains("whatgotin check"), "{}", run.err);
    assert!(run.err.contains("reverse what it changed"), "{}", run.err);

    let check = pc.tool(&["check"]);
    assert_eq!(check.code, 1);
    assert!(check.out.contains("1 sign that"), "{}", check.out);
    assert!(check.out.contains("signed by AnyDesk"), "{}", check.out);
    assert!(check.out.contains("Disconnect"), "{}", check.out);

    let no = pc.answer(&["trust", "anydesk"], "n\n");
    assert_eq!((no.code, found(&pc)["trusted"].clone()), (1, json!(0)));
    let yes = pc.answer(&["trust", "AnyDesk"], "y\n");
    assert_eq!(yes.code, 0, "{}{}", yes.out, yes.err);
    let check = pc.tool(&["check"]);
    assert_eq!(check.code, 0, "{}", check.out);
    assert!(check.out.contains("No signs found"), "{}", check.out);
    assert!(check.out.contains("1 sign that you trust"), "{}", check.out);
    let show = pc.tool(&["show", "demo"]).out;
    assert!(!show.contains("AnyDesk can"), "{show}");
    assert!(show.contains("1 sign that you trust"), "{show}");
    // The record itself stays whole.
    let show = pc.tool(&["show", "demo", "--json"]).out;
    assert!(show.contains("RemoteControl"), "{show}");
    assert!(pc.tool(&["trust"]).out.contains("AnyDesk"));
    let again = pc.tool(&["trust", "anydesk"]);
    assert!(again.out.contains("already"), "{}{}", again.out, again.err);

    // Another one with the same name isn't the one that you know.
    let file = pc.path("home/.anydesk/anydesk.exe");
    system(&pc).sign(&file, Some("Someone Else")).unwrap();
    assert_eq!(pc.tool(&["check"]).code, 1);
    system(&pc)
        .sign(&file, Some("AnyDesk Software GmbH"))
        .unwrap();
    assert_eq!(pc.tool(&["check"]).code, 0);

    let undo = pc.tool(&["trust", "anydesk", "--undo"]);
    assert_eq!(undo.code, 0, "{}", undo.err);
    assert_eq!(pc.tool(&["check"]).code, 1);
    assert_eq!(pc.tool(&["trust", "anydesk", "--undo"]).code, 1);
}

#[test]
fn a_whole_receipt_can_be_trusted_by_its_name() {
    let pc = Pc::new();
    let install = installer(&pc, "tool", None);
    let run = pc.tool(&["run", "--name", "demo", &install]);
    assert!(run.err.contains("nobody has signed it"), "{}", run.err);
    assert_eq!(pc.answer(&["trust", "demo"], "y\n").code, 0);
    assert_eq!(pc.tool(&["check"]).code, 0);
    pc.write("home/.tool/tool.exe", "another program");
    assert_eq!(pc.tool(&["check"]).code, 1);
}

#[test]
fn a_removal_says_what_it_cannot_undo() {
    for trusts in [false, true] {
        let pc = Pc::new();
        let install = installer(&pc, "tool", None);
        pc.tool(&["run", "--name", "tool", &install]);
        if trusts {
            assert_eq!(pc.answer(&["trust", "tool"], "y\n").code, 0);
        }
        let remove = pc.tool(&["remove", "tool", "--yes"]);
        assert_eq!(remove.code, 0, "{}{}", remove.out, remove.err);
        let warns = remove.out.contains("doesn't undo what someone did");
        assert_eq!(warns, !trusts, "{}", remove.out);
        let is_calm = remove.out.contains("Completely removed");
        assert_eq!(is_calm, trusts, "{}", remove.out);
        assert!(!pc.path("home/.tool").exists());
    }
}

#[test]
fn nothing_is_called_safe() {
    let pc = Pc::new();
    let check = pc.tool(&["check", "--full"]);
    assert_eq!(check.code, 0, "{}", check.err);
    assert!(check.out.contains("no virus scanner"), "{}", check.out);
    let cannot = "Couldn't look at: what Microsoft Defender has found";
    assert!(!check.out.contains("Couldn't"), "{}", check.out);
    system(&pc).set_protection(None).unwrap();
    let blind = pc.tool(&["check"]);
    assert!(blind.out.contains(cannot), "{}", blind.out);
    let blind = &found(&pc)["not_looked_at"][0];
    assert_eq!(*blind, json!("what Microsoft Defender has found"));
    system(&pc).set_protection(Some(&[])).unwrap();
    for word in ["safe", "protected", "clean", "secure"] {
        assert!(!check.out.to_lowercase().contains(word), "{}", check.out);
    }
    assert!(pc.tool(&["trust"]).out.contains("nothing yet"));
    let unknown = pc.tool(&["trust", "nothing-like-this"]);
    assert_eq!(unknown.code, 1);
    assert!(unknown.err.contains("no sign called"), "{}", unknown.err);
}

#[test]
fn a_find_says_when_and_which_program() {
    let pc = Pc::new();
    let find = |when: &str| Protection::Found {
        name: "Demo".into(),
        place: "in a command for bash.exe".into(),
        stopped: true,
        when: when.into(),
    };
    let first = find("2026-12-30T07:35:03.1510298Z");
    system(&pc)
        .set_protection(Some(std::slice::from_ref(&first)))
        .unwrap();
    let check = pc.tool(&["check"]).out;
    assert!(check.contains("Microsoft Defender found Demo, and says it has stopped it"));
    let place = "in a command for bash.exe, on 30 December 2026 at ";
    assert!(check.contains(place), "{check}");

    // To know this one doesn't mean to know the next one.
    let trust = pc.answer(&["trust", "demo"], "y\n");
    assert!(trust.out.contains(place), "{}", trust.out);
    assert_eq!(pc.tool(&["check"]).code, 0);
    let next = find("2027-01-03T07:35:03.1510298Z");
    system(&pc).set_protection(Some(&[first, next])).unwrap();
    let check = pc.tool(&["check"]);
    assert_eq!(check.code, 1);
    assert!(check.out.contains(" January 2027 at "), "{}", check.out);
    assert!(!check.out.contains(place), "{}", check.out);
}

#[test]
fn a_failed_look_is_no_sign() {
    let pc = Pc::new();
    pc.write("system.json", "{");
    let check = pc.tool(&["check"]);
    assert_eq!((check.code, check.out.as_str()), (2, ""), "{}", check.err);
}

#[test]
fn a_damaged_list_hides_nothing() {
    let pc = Pc::new();
    let install = installer(&pc, "tool", None);
    pc.tool(&["run", "--name", "demo", &install]);
    pc.answer(&["trust", "tool"], "y\n");
    pc.write("data/trusted.json", "{");
    let show = pc.tool(&["show", "demo"]);
    assert!(show.out.contains("nobody has signed it"), "{}", show.out);
    assert!(show.err.contains("damaged"), "{}", show.err);
    let check = pc.tool(&["check"]);
    assert!(check.err.contains("damaged"), "{}", check.err);
    assert_eq!(check.code, 1);
}

/// An agent can send a "y", but it has no terminal.
#[test]
fn only_a_person_can_trust_something() {
    let pc = Pc::new();
    let install = installer(&pc, "tool", None);
    pc.tool(&["run", "--name", "demo", &install]);
    let mut trust = pc.command(&["trust", "tool"]);
    let trust = trust.env_remove("ENGINE_TEST_ANSWERS");
    let mut trust = trust.stdin(std::process::Stdio::piped()).spawn().unwrap();
    let _ = trust.stdin.take().unwrap().write_all(b"y\n");
    let trust = said(trust.wait_with_output().unwrap());
    assert_eq!(trust.code, 1);
    assert!(trust.err.contains("only a person"), "{}", trust.err);
    assert_eq!(pc.tool(&["check"]).code, 1);
}

/// The list is only a file of yours, so an installer can write its own name in there.
#[test]
fn an_installer_cannot_trust_itself() {
    let pc = Pc::new();
    let install = installer(&pc, "tool", None);
    pc.tool(&["run", "--name", "first", &install]);
    pc.answer(&["trust", "tool"], "y\n");
    let list = fs::read_to_string(pc.path("data/trusted.json")).unwrap();
    let quiet = pc.tool(&["show", "first"]).out;
    assert!(quiet.contains("Not shown 1 sign that you trust"), "{quiet}");

    let pc = Pc::new();
    let install = installer(&pc, "tool", None);
    let list = list.replace(&json!(pc.path("x").parent()).to_string(), "");
    pc.write("list", &list);
    let copy = pc.copier("copy", &[("list", "data/trusted.json")]);
    let copy = fs::read_to_string(copy).unwrap();
    let mut script = fs::read_to_string(&install).unwrap();
    let copy = copy.lines().last().unwrap();
    script = script.replace("exit", &format!("{copy}\nexit"));
    fs::write(&install, script).unwrap();
    let run = pc.tool(&["run", "--name", "second", &install]);
    let changed = "The list of what you trust was changed during this install";
    assert!(run.err.contains(changed), "{}", run.err);
    assert!(run.err.contains("nobody has signed it"), "{}", run.err);
    pc.answer(&["trust", "second"], "y\n");
    let show = pc.tool(&["show", "second"]).out;
    assert!(
        show.contains(changed) && show.contains("nobody has signed it"),
        "{show}"
    );
}

#[test]
fn an_agent_is_named_with_its_script_and_told_to_stop() {
    let pc = Pc::new();
    let install = installer(&pc, "gadget", None);
    pc.write("home/code/jobs/.git", "x");
    let script = "echo x\nbrew install gadget\n";
    pc.write("home/code/jobs/setup.sh", script);
    let send = |event: &str| {
        let text = json!({
            "session_id": "s1",
            "prompt_id": "p1",
            "cwd": pc.path("home/code/jobs"),
            "hook_event_name": event,
            "tool_name": "Bash",
            "tool_input": { "command": "bash setup.sh" },
            "tool_use_id": "t1",
        });
        let mut hook = pc.command(&["hook", "claude"]);
        let mut running = hook.stdin(std::process::Stdio::piped()).spawn().unwrap();
        let mut input = running.stdin.take().unwrap();
        input.write_all(text.to_string().as_bytes()).unwrap();
        drop(input);
        said(running.wait_with_output().unwrap())
    };
    let before = send("PreToolUse");
    assert_eq!((before.out.as_str(), before.err.as_str()), ("", ""));
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    let flag = if cfg!(windows) { "/c" } else { "-c" };
    let done = std::process::Command::new(shell)
        .args([flag, &install])
        .status();
    assert!(done.unwrap().success());
    let after: Value = serde_json::from_str(&send("PostToolUse").out).unwrap();
    let shown = after["systemMessage"].as_str().unwrap();
    let who = "Run by    Claude Code in ~/code/jobs, from the script setup.sh";
    assert!(shown.contains(who), "{shown}");
    assert!(shown.contains("nobody has signed it"), "{shown}");
    let told = after["hookSpecificOutput"]["additionalContext"].as_str();
    let told = told.unwrap();
    assert!(told.contains("Tell the user about that"), "{told}");
    assert!(!told.contains("gadget.exe"), "{told}");

    let full = pc.tool(&["show", "gadget", "--full"]);
    let full = format!("{}{}{shown}", full.out, full.err);
    assert!(full.contains("the script ~/code/jobs/setup.sh"), "{full}");
    let shared = pc.tool(&["show", "gadget", "--markdown"]).out;
    assert!(!shared.contains("code/jobs"), "{shared}");
}

/// A new account belongs to no program, so nothing else on the receipt would show it.
#[test]
fn a_new_account_alone_is_worth_a_receipt() {
    let pc = Pc::new();
    let account = |name: &str| item(ItemKind::Account, name, "administrator");
    let state = |names: &[&str]| SystemState {
        items: names.iter().map(|name| account(name)).collect(),
        ..SystemState::default()
    };
    system(&pc).write(&state(&["root"])).unwrap();
    assert_eq!(pc.tool(&["start", "--name", "demo"]).code, 0);
    system(&pc).write(&state(&["root", "helper"])).unwrap();
    let stop = pc.tool(&["stop"]);
    assert!(
        stop.out
            .contains("The account helper can sign in, as an administrator"),
        "{}{}",
        stop.out,
        stop.err
    );
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert!(!remove.out.contains("Completely"), "{}", remove.out);
    let stays = "doesn't change this:\n  The account helper";
    assert!(remove.out.contains(stays), "{}{}", remove.out, remove.err);
}

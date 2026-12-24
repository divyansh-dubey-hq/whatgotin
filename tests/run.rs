//! `run` and `finish`, as real programs with pretend installers.
mod common;
use common::{Pc, said, wait_for};
use engine::receipt::{Receipt, Store};
use engine::system::{FakeSystem, Scope, System, SystemState};
use std::fs;

fn receipt(pc: &Pc, name: &str) -> Receipt {
    Store {
        dir: pc.path("data"),
    }
    .load(name)
    .unwrap()
}

#[test]
fn records_an_install() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &["export DEMO=1"], 0, 0);
    let run = pc.tool(&["run", &install]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("~/.demo"), "{}", run.err);
    assert!(run.err.contains("~/.bashrc   +1 line"), "{}", run.err);
    // Only the installer may write here, because it might be piped into something.
    assert_eq!(run.out, "");
    let show = pc.tool(&["show", "demo"]);
    assert!(
        show.out.contains("~/.demo") && show.out.contains("To reverse all of this"),
        "{}",
        show.out
    );
    let store = Store {
        dir: pc.path("data"),
    };
    let original = store.original("demo", &pc.path("home/.bashrc")).unwrap();
    assert_eq!(original.as_deref(), Some(&b"mine\n"[..]));
    assert!(!pc.path("data/pending").exists());
}

#[test]
fn returns_the_installers_exit_code() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 3);
    let run = pc.tool(&["run", &install]);
    assert_eq!(run.code, 3, "{}", run.err);
    assert_eq!(receipt(&pc, "demo").exit_code, Some(3));
}

#[test]
fn a_quoted_command_runs_in_a_shell() {
    let pc = Pc::new();
    let one = pc.installer("one", &["home/.demo/a"], &[], 0, 0);
    let two = pc.installer("two", &["home/.demo/b"], &[], 0, 0);
    let line = if cfg!(windows) {
        format!("& '{one}'; & '{two}'")
    } else {
        format!("'{one}' && '{two}'")
    };
    let run = pc.tool(&["run", &line]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(receipt(&pc, "demo").changes.added[0].file_count(), 2);
}

#[test]
fn names_are_checked_before_installing() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    for args in [["--name", "../x"], ["--add-to", "nope"]] {
        let run = pc.tool(&["run", args[0], args[1], &install]);
        assert_eq!(run.code, 1, "{}", run.err);
        assert!(!pc.path("home/.demo").exists());
    }
}

#[test]
fn a_used_name_gets_a_number() {
    let pc = Pc::new();
    for file in ["home/.demo/a", "home/.other/b"] {
        let install = pc.installer("install", &[file], &[], 0, 0);
        assert_eq!(pc.tool(&["run", "--name", "demo", &install]).code, 0);
    }
    assert_eq!(
        receipt(&pc, "demo").changes.added[0].root,
        pc.path("home/.demo")
    );
    assert_eq!(
        receipt(&pc, "demo-2").changes.added[0].root,
        pc.path("home/.other")
    );
}

#[test]
fn add_to_extends_a_receipt() {
    let pc = Pc::new();
    let first = pc.installer("install", &["home/.demo/app"], &["export A=1"], 0, 0);
    pc.tool(&["run", &first]);
    let second = pc.installer(
        "again",
        &["home/.demo/cache/x", "home/.demo2/y"],
        &["export B=2"],
        0,
        0,
    );
    let run = pc.tool(&["run", "--add-to", "demo", &second]);
    assert_eq!(run.code, 0, "{}", run.err);
    let r = receipt(&pc, "demo");
    assert_eq!(r.commands.len(), 2);
    let roots: Vec<_> = r.changes.added.iter().map(|t| t.root.clone()).collect();
    assert_eq!(roots, [pc.path("home/.demo"), pc.path("home/.demo2")]);
    assert_eq!(r.changes.added[0].file_count(), 2);
    assert_eq!(r.changes.settings.len(), 1);
    assert_eq!(r.changes.settings[0].added_lines().len(), 2);
    let original = Store {
        dir: pc.path("data"),
    }
    .original("demo", &pc.path("home/.bashrc"))
    .unwrap();
    assert_eq!(original.as_deref(), Some(&b"mine\n"[..]));
}

#[test]
fn interrupted_run_can_be_finished() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &[], 3, 0);
    let mut running = pc.command(&["run", &install]).spawn().unwrap();
    wait_for(&pc.path("home/.demo/app"));

    // Another window can't take over a recording that is still going.
    for args in [vec!["finish"], vec!["run", &install]] {
        let other = pc.tool(&args);
        assert_eq!(other.code, 1);
        assert!(other.err.contains("still being recorded"), "{}", other.err);
    }
    running.kill().unwrap();
    running.wait().unwrap();
    wait_for(&pc.path("install.done"));

    let list = pc.tool(&["list"]);
    assert!(list.err.contains("finish"), "{}", list.err);
    let run = pc.tool(&["run", &install]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("finish"), "{}", run.err);

    let finish = pc.tool(&["finish"]);
    assert_eq!(finish.code, 0, "{}", finish.err);
    let r = receipt(&pc, "demo");
    assert_eq!((r.complete, r.exit_code), (true, None));
    assert_eq!(pc.tool(&["finish"]).code, 1);
    assert!(!pc.tool(&["list"]).err.contains("finish"));
}

#[test]
fn a_run_stopped_while_saving_can_be_finished_under_its_name() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &[], 1, 0);
    let run = ["run", "--name", "demo", &install];
    let mut running = pc.command(&run).spawn().unwrap();
    wait_for(&pc.path("home/.demo/app"));
    running.kill().unwrap();
    running.wait().unwrap();
    wait_for(&pc.path("install.done"));
    // What is there after the first steps of saving.
    std::fs::create_dir_all(pc.path("data/receipts/demo/backup")).unwrap();

    let finish = pc.tool(&["finish"]);
    assert_eq!(finish.code, 0, "{}", finish.err);
    let list = pc.tool(&["list"]);
    assert!(!list.out.contains("demo-2"), "{}", list.out);
    assert_eq!(receipt(&pc, "demo").changes.added[0].file_count(), 1);
}

/// Runs an install that copies `files` into place. Then puts its unfinished record back, as if we
/// were stopped after saving the receipt and before throwing that record away.
fn stopped_after_saving(pc: &Pc, args: &[&str], files: &[(&str, &str)]) {
    let record = [
        ("data/pending/before", "kept/before"),
        ("data/pending/started.json", "kept/started.json"),
    ];
    fs::create_dir_all(pc.path("kept")).unwrap();
    let install = pc.copier("install", &[&record, files].concat());
    let run = pc.tool(&[&["run"], args, &[&install]].concat());
    assert_eq!(run.code, 0, "{}", run.err);
    fs::rename(pc.path("kept"), pc.path("data/pending")).unwrap();
}

#[test]
fn a_run_stopped_right_after_saving_is_not_saved_twice() {
    let pc = Pc::new();
    pc.write("app", "x");
    stopped_after_saving(&pc, &["--name", "half"], &[("app", "home/.half-app")]);
    let saved = pc.read("data/receipts/half/receipt.json");

    let finish = pc.tool(&["finish"]);
    assert_eq!(finish.code, 0, "{}", finish.err);
    assert!(finish.err.contains("already saved"), "{}", finish.err);
    assert!(finish.out.contains("~/.half-app"), "{}", finish.out);
    assert!(!pc.path("data/receipts/half-2").exists());
    assert_eq!(pc.read("data/receipts/half/receipt.json"), saved);
    assert!(!pc.path("data/pending").exists());

    let remove = pc.tool(&["remove", "half", "--yes"]);
    assert_eq!(remove.code, 0, "{}{}", remove.out, remove.err);
    assert!(!pc.path("home/.half-app").exists());
}

#[test]
fn a_line_added_to_a_receipt_is_not_added_twice() {
    let pc = Pc::new();
    pc.write("app", "x");
    let install = pc.copier("first", &[("app", "home/.demo-app")]);
    assert_eq!(pc.tool(&["run", "--name", "demo", &install]).code, 0);
    // I already have the same line myself.
    pc.write("home/.bashrc", "export DEMO=1\nmine\n");
    pc.write("new", "export DEMO=1\nmine\nexport DEMO=1\n");
    stopped_after_saving(&pc, &["--add-to", "demo"], &[("new", "home/.bashrc")]);

    let finish = pc.tool(&["finish"]);
    assert_eq!(finish.code, 0, "{}", finish.err);
    let r = receipt(&pc, "demo");
    pc.write(
        "home/.bashrc",
        "export DEMO=1\nmine\nexport DEMO=1\nlater\n",
    );
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(remove.code, 0, "{}{}", remove.out, remove.err);
    assert_eq!(pc.read("home/.bashrc"), "export DEMO=1\nmine\nlater\n");
    assert_eq!(r.commands.len(), 2, "{:?}", r.commands);
    assert_eq!(r.changes.settings[0].added_lines(), [b"export DEMO=1\n"]);
}

#[test]
fn a_path_entry_added_to_a_receipt_is_not_added_twice() {
    let pc = Pc::new();
    let system = FakeSystem::new(pc.path("system.json"));
    let state = |entries: &[&str]| SystemState {
        path: entries
            .iter()
            .map(|e| (Scope::User, e.to_string()))
            .collect(),
        ..SystemState::default()
    };
    let prepare = |entries| {
        let prepared = FakeSystem::new(pc.path("prepared.json"));
        prepared.write(&state(entries)).unwrap();
    };
    let copies = [("prepared.json", "system.json")];
    prepare(&["demo"]);
    let install = pc.copier("first", &copies);
    assert_eq!(pc.tool(&["run", "--name", "demo", &install]).code, 0);
    // I add an entry myself, and then the update adds the same one.
    system.write(&state(&["demo", "tools"])).unwrap();
    prepare(&["demo", "tools", "tools"]);
    stopped_after_saving(&pc, &["--add-to", "demo"], &copies);

    let finish = pc.tool(&["finish"]);
    assert_eq!(finish.code, 0, "{}", finish.err);
    let added = receipt(&pc, "demo").changes.path_added;
    let remove = pc.tool(&["remove", "demo", "--yes"]);
    assert_eq!(remove.code, 0, "{}{}", remove.out, remove.err);
    assert_eq!(system.read().unwrap(), state(&["tools"]));
    assert_eq!(added, state(&["demo", "tools"]).path);
}

#[test]
fn a_saved_run_does_not_hold_up_the_next_one() {
    let pc = Pc::new();
    pc.write("app", "x");
    for args in [["--name", "one"], ["--name", "two"]] {
        stopped_after_saving(&pc, &args, &[("app", "home/.demo-app")]);
    }
    let list = pc.tool(&["list"]);
    assert!(!list.err.contains("finish"), "{}", list.err);
    assert!(!pc.path("data/pending").exists());
}

/// Otherwise the file I changed would look like the install's own work.
#[test]
fn a_saved_run_cannot_be_finished_after_its_removal() {
    let pc = Pc::new();
    pc.write("app", "x");
    stopped_after_saving(&pc, &["--name", "half"], &[("app", "home/.half-app")]);
    pc.write("home/.half-app", "changed by me");
    let first = pc.tool(&["remove", "half", "--yes"]);
    assert_eq!(pc.read("home/.half-app"), "changed by me");
    assert!(first.out.contains("off the list"), "{}", first.out);

    pc.tool(&["finish"]);
    let again = pc.tool(&["remove", "half", "--yes"]);
    assert!(pc.path("home/.half-app").exists(), "{}", again.out);
}

#[test]
fn the_same_install_run_again_is_not_taken_for_the_saved_one() {
    let pc = Pc::new();
    pc.write("app", "x");
    let files = [("app", "home/.demo-app")];
    let args = ["--name", "demo"];
    stopped_after_saving(&pc, &args, &files);
    assert_eq!(pc.tool(&["finish"]).code, 0);
    let first = pc.read("data/receipts/demo/receipt.json");
    fs::remove_file(pc.path("home/.demo-app")).unwrap();

    // This time we are stopped before anything is saved.
    stopped_after_saving(&pc, &args, &files);
    fs::remove_dir_all(pc.path("data/receipts/demo-2")).unwrap();
    let finish = pc.tool(&["finish"]);
    assert_eq!(finish.code, 0, "{}", finish.err);
    assert_eq!(receipt(&pc, "demo-2").changes.added.len(), 1);
    assert_eq!(pc.read("data/receipts/demo/receipt.json"), first);
}

/// Records from before they had a number can't be told apart, so each one is saved.
#[test]
fn old_records_are_never_taken_for_each_other() {
    let pc = Pc::new();
    pc.write("app", "x");
    let forget = |file: &str, key: &str| {
        let mut json: serde_json::Value = serde_json::from_str(&pc.read(file)).unwrap();
        json.as_object_mut().unwrap().remove(key);
        pc.write(file, &json.to_string());
    };
    for name in ["one", "two"] {
        let file = format!("home/.{name}-app");
        stopped_after_saving(&pc, &["--name", name], &[("app", &file)]);
        forget(&format!("data/receipts/{name}/receipt.json"), "recordings");
        forget("data/pending/started.json", "recording");
        let finish = pc.tool(&["finish"]);
        assert_eq!(finish.code, 0, "{}", finish.err);
        let again = receipt(&pc, &format!("{name}-2"));
        assert_eq!(again.changes.added, receipt(&pc, name).changes.added);
    }
}

#[test]
fn an_unfinished_run_can_be_thrown_away() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &[], 1, 0);
    let mut running = pc.command(&["run", &install]).spawn().unwrap();
    wait_for(&pc.path("home/.demo/app"));
    running.kill().unwrap();
    running.wait().unwrap();
    wait_for(&pc.path("install.done"));
    assert_eq!(pc.tool(&["finish", "--discard"]).code, 0);
    assert!(!pc.path("data/pending").exists());
    assert!(pc.path("home/.demo/app").exists());
    assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
}

#[test]
fn ctrl_c_still_saves_an_incomplete_receipt() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    // Something that Ctrl+C really stops, unlike a batch file, which asks first.
    let line = if cfg!(windows) {
        format!("call \"{install}\" & waitfor /t 30 enginetestnever")
    } else {
        format!("'{install}'; sleep 30")
    };
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    let mut command = pc.command(&["run", "--shell", shell, &line]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let started = std::time::Instant::now();
    let running = command.spawn().unwrap();
    wait_for(&pc.path("home/.demo/app"));
    // What we want to stop starts after that, and on a busy computer it takes a moment.
    std::thread::sleep(std::time::Duration::from_secs(3));
    press_ctrl_c(running.id());
    let run = said(running.wait_with_output().unwrap());
    assert!(
        started.elapsed().as_secs() < 20,
        "the installer wasn't stopped"
    );
    assert!(!receipt(&pc, "demo").complete, "{}", run.err);
    assert!(run.err.contains("interrupted"), "{}", run.err);
    assert_ne!(run.code, 0);
}

/// Sends it to a whole group of programs, as a terminal does.
#[cfg(windows)]
fn press_ctrl_c(group: u32) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }
    const CTRL_BREAK: u32 = 1;
    // SAFETY: takes two plain numbers. The group is the one this test started.
    assert_ne!(unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK, group) }, 0);
}

#[cfg(unix)]
fn press_ctrl_c(group: u32) {
    let sent = std::process::Command::new("kill")
        .args(["-INT", "--", &format!("-{group}")])
        .status();
    assert!(sent.unwrap().success());
}

#[test]
fn bare_curl_into_a_pipe_warns() {
    let pc = Pc::new();
    // `--version` needs no network.
    let run = pc.tool(&["run", "curl", "--version"]);
    assert!(
        run.err.contains("put the whole command in quotes"),
        "{}",
        run.err
    );
    let install = pc.installer("install", &[], &[], 0, 0);
    assert!(!pc.tool(&["run", &install]).err.contains("in quotes"));
}

#[test]
fn a_command_that_does_not_exist_leaves_nothing_behind() {
    let pc = Pc::new();
    let run = pc.tool(&["run", "no-such-program-here", "x"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("no-such-program-here"), "{}", run.err);
    assert!(!pc.path("data/pending").exists());
    assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
}

#[test]
fn wait_asks_before_looking_again() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    let run = pc.tool(&["run", "--wait", &install]);
    assert!(run.err.contains("Press Enter"), "{}", run.err);
    assert_eq!(run.code, 0);
}

#[test]
fn json_goes_to_stdout_and_nothing_else_does() {
    let pc = Pc::new();
    let line = if cfg!(windows) {
        "echo noise"
    } else {
        "echo noise;"
    };
    let run = pc.tool(&["run", "--json", "--name", "x", line]);
    let json: serde_json::Value =
        serde_json::from_str(&run.out).unwrap_or_else(|_| panic!("{}", run.out));
    assert_eq!(json["name"], "x");
    assert!(run.err.contains("noise"), "{}", run.err);
}

/// Many setup programs only start the real one and end right away.
#[test]
#[cfg(windows)]
fn an_installer_that_carries_on_in_the_background_is_waited_for() {
    let pc = Pc::new();
    let slow = pc.installer("slow", &[], &[], 2, 0);
    let late = pc.installer("late", &["home/.demo/late"], &[], 0, 0);
    let both = pc.path("both.cmd");
    let text = format!("@echo off\r\ncall \"{slow}\"\r\ncall \"{late}\"\r\n");
    std::fs::write(&both, text).unwrap();
    let line = format!(
        "Start-Process -WindowStyle Hidden '{}'; exit 0",
        both.display()
    );
    let run = pc.tool(&["run", "--name", "demo", &line]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("waiting for programs"), "{}", run.err);
    let changes = receipt(&pc, "demo").changes;
    let late = pc.path("home/.demo/late");
    let mut entries = changes.added.iter().flat_map(|t| &t.entries);
    assert!(entries.any(|(path, _)| *path == late), "{}", run.err);
}

/// `local` is part of the path of nearly everything, so it can't tell programs apart.
#[test]
fn a_common_word_as_a_name_claims_nothing() {
    let pc = Pc::new();
    pc.write("programs/Local Tools/old", "1");
    let install = pc.installer("install", &["programs/Local Tools/new"], &[], 0, 0);
    let run = pc.tool(&["run", "--name", "local", &install]);
    assert_eq!(run.code, 0, "{}", run.err);
    let changes = receipt(&pc, "local").changes;
    assert!(changes.added.is_empty(), "{:?}", changes.added);
    assert_eq!(changes.unsure, [pc.path("programs/Local Tools/new")]);
}

/// PowerShell 7 sets a module path that breaks the older PowerShell that comes with Windows.
#[test]
#[cfg(windows)]
fn works_from_powershell_7() {
    let pc = Pc::new();
    let module = "modules/Microsoft.PowerShell.Security/Microsoft.PowerShell.Security.psd1";
    pc.write(
        module,
        "@{ ModuleVersion = '7.0.0.0'; PowerShellVersion = '7.0'; CompatiblePSEditions = @('Core')
            CmdletsToExport = @('Get-ExecutionPolicy') }",
    );
    let line = "$ErrorActionPreference = 'Stop'; $null = Get-ExecutionPolicy";
    for command in [
        vec!["run", "--name", "demo", line],
        vec![
            "run",
            "--name",
            "demo2",
            "powershell",
            "-NoProfile",
            "-Command",
            line,
        ],
    ] {
        let mut run = pc.command(&command);
        let run = said(
            run.env("PSModulePath", pc.path("modules"))
                .output()
                .unwrap(),
        );
        assert_eq!(run.code, 0, "{}", run.err);
    }
}

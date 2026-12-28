//! `setup` puts the program in its place, and `remove whatgotin` takes it away again.
mod common;
use common::{Pc, Said, only_on_a_pretend_computer, said};
use engine::places::{APP, Places};
use engine::receipt::Store;
use engine::setup::{Around, set_up};
use engine::snapshot::{Entry, Kind, list_files};
use engine::system::{FakeSystem, Scope, System, SystemState};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The program somewhere in `pc`, in a terminal that knows nothing about it yet.
fn command(pc: &Pc, program: &Path, args: &[&str]) -> Command {
    only_on_a_pretend_computer();
    let mut command = Command::new(program);
    command
        .args(args)
        .env("ENGINE_TEST_ROOT", pc.dir.path())
        .env("SHELL", "/bin/bash")
        .env("PATH", "/usr/bin:/bin")
        .env_remove("SUDO_USER")
        .env_remove("ZDOTDIR")
        .env_remove("XDG_CONFIG_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if cfg!(windows) {
        // Windows needs the real one to start programs.
        command.env("PATH", std::env::var_os("PATH").unwrap());
        for name in ["TEMP", "TMP"] {
            command.env(name, pc.dir.path());
        }
    }
    command
}

fn answer(pc: &Pc, program: &Path, args: &[&str], typed: &str) -> Said {
    let mut running = command(pc, program, args).spawn().unwrap();
    // It may finish without reading everything.
    let _ = running.stdin.take().unwrap().write_all(typed.as_bytes());
    said(running.wait_with_output().unwrap())
}

fn downloaded() -> PathBuf {
    assert_cmd::cargo::cargo_bin(env!("CARGO_PKG_NAME"))
}

fn set_it_up(pc: &Pc, typed: &str) -> Said {
    answer(pc, &downloaded(), &["setup"], typed)
}

fn places(pc: &Pc) -> Places {
    Places::for_test(pc.dir.path())
}

fn installed(pc: &Pc) -> PathBuf {
    places(pc).program()
}

fn system(pc: &Pc) -> FakeSystem {
    FakeSystem::new(pc.path("system.json"))
}

fn path(pc: &Pc) -> Vec<(Scope, String)> {
    system(pc).read().unwrap().path
}

type Everything = (BTreeMap<PathBuf, (Kind, u64)>, String, Vec<(Scope, String)>);

/// Every file and folder, the text of the profile, and the PATH.
fn everything(pc: &Pc) -> Everything {
    let files = list_files(&places(pc)).entries.into_iter();
    let files = files.map(|(path, Entry { kind, size, .. })| (path, (kind, size)));
    (files.collect(), pc.read("home/.bashrc"), path(pc))
}

/// With something of my own in all the places that matter.
fn computer() -> Pc {
    let pc = Pc::new();
    // The file that bash reads on macOS.
    pc.write("home/.bash_profile", "mine too\n");
    pc.write("home/.local/share/other/app", "1");
    let mine = SystemState {
        path: vec![(Scope::User, "/mine".into())],
        ..SystemState::default()
    };
    system(&pc).write(&mine).unwrap();
    pc
}

fn assert_ok(said: &Said) {
    assert_eq!(said.code, 0, "{}{}", said.out, said.err);
}

#[test]
fn sets_itself_up_and_takes_itself_away_again() {
    let pc = computer();
    let before = everything(&pc);
    let said = set_it_up(&pc, "y\n");
    assert_ok(&said);
    let start = "whatgotin isn't set up on this computer yet.\n\nThis will:\n  Create    ~/";
    assert!(said.out.starts_with(start), "{}", said.out);
    let end = "\nDone. Open a new terminal and type: whatgotin\n\
               To take it away again: whatgotin remove whatgotin\n";
    assert!(said.out.ends_with(end), "{}", said.out);
    assert!(said.err.contains("Set it up? [y/N]"), "{}", said.err);
    let program = installed(&pc);
    assert_eq!(fs::read(&program).unwrap(), fs::read(downloaded()).unwrap());
    let folder = program.parent().unwrap().to_str().unwrap();
    if cfg!(windows) {
        assert!(said.out.contains("\n  Add       ~/"), "{}", said.out);
        assert!(said.out.contains(" to your PATH\n"), "{}", said.out);
        assert_eq!(path(&pc)[1], (Scope::User, folder.to_string()));
    } else {
        let line = r#"export PATH="$PATH:$HOME/.local/bin""#;
        let mac = cfg!(target_os = "macos");
        let file = if mac { ".bash_profile" } else { ".bashrc" };
        let shown = format!("\n  Edit      ~/{file}\n            + {line}\n");
        assert!(said.out.contains(&shown), "{}", said.out);
        let mine = if mac { "mine too" } else { "mine" };
        let text = pc.read(&format!("home/{file}"));
        assert_eq!(text, format!("{mine}\n{line}\n"));
    }

    // From now on it is the installed one that runs.
    let list = answer(&pc, &program, &["list"], "");
    assert!(list.out.contains(APP), "{}", list.out);
    let said = answer(&pc, &program, &["remove", APP], "y\n");
    assert_ok(&said);
    let gone = "Completely removed \"whatgotin\".";
    assert!(said.out.contains(gone), "{}", said.out);
    assert!(!said.out.contains("other receipt"), "{}", said.out);
    assert!(!said.out.contains("whatgotin forget"), "{}", said.out);
    let data = pc.path("data");
    let kept = format!("backups are kept in {}", data.display());
    assert!(said.out.contains(&kept), "{}", said.out);
    // Windows can't take away a program that is running.
    let aside = data.join("last-program.exe");
    assert_eq!(aside.exists(), cfg!(windows));
    let running = said
        .out
        .contains("the copy of whatgotin that is running right now");
    assert_eq!(running, cfg!(windows), "{}", said.out);
    assert_eq!(everything(&pc), before);
    assert_eq!(pc.read("home/.bash_profile"), "mine too\n");
    let trash = list_trash(&pc);
    let name = program.file_name().unwrap();
    assert!(trash.iter().any(|path| path.ends_with(name)), "{trash:?}");
}

fn list_trash(pc: &Pc) -> Vec<PathBuf> {
    let mut folders = vec![pc.path("trash")];
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        for item in fs::read_dir(&folder).unwrap() {
            let path = item.unwrap().path();
            // The program can be in the trash as a file that has a number for its name.
            let is_program = |path: &Path| fs::metadata(path).unwrap().len() > 1_000_000;
            match path.is_dir() {
                true => folders.push(path),
                false if is_program(&path) => {
                    files.push(path.join(installed(pc).file_name().unwrap()))
                }
                false => files.push(path),
            }
        }
    }
    files
}

#[test]
fn nothing_changes_without_a_yes() {
    for typed in ["n\n", "\n", ""] {
        let pc = computer();
        let before = everything(&pc);
        let said = set_it_up(&pc, typed);
        assert_eq!(said.code, 1, "{}", said.out);
        let why = match typed {
            // An agent runs this, and nobody can answer.
            "" => "nothing was changed, because nobody is here",
            _ => "Nothing was changed.\n",
        };
        assert!(said.err.contains(why), "{}", said.err);
        assert_eq!(everything(&pc), before);
        assert!(!pc.path("data").exists());
    }
}

#[test]
fn asks_nothing_with_yes_and_nothing_the_second_time() {
    let pc = computer();
    let first = answer(&pc, &downloaded(), &["setup", "--yes"], "");
    assert_ok(&first);
    assert!(!first.err.contains("[y/N]"), "{}", first.err);
    assert!(first.out.contains("\n\nDone. "), "{}", first.out);
    let before = everything(&pc);
    // The downloaded one, and the one that is in its place already.
    for program in [downloaded(), installed(&pc)] {
        let second = answer(&pc, &program, &["setup"], "");
        assert_ok(&second);
        let version = env!("CARGO_PKG_VERSION");
        let expected =
            format!("whatgotin {version} is already set up. Open a terminal and type: whatgotin\n");
        assert_eq!(second.out, expected);
        assert_eq!(second.err, "");
        assert_eq!(everything(&pc), before);
    }
}

/// An older version, which is no real program.
fn set_up_an_old_one(pc: &Pc) -> anyhow::Result<bool> {
    let store = Store {
        dir: places(pc).data_dir,
    };
    let around = Around {
        shell: Some("/bin/bash".into()),
        path: None,
        ..Around::here()
    };
    set_up(b"old", true, &around, &places(pc), &mut system(pc), &store)
}

#[test]
fn an_older_version_is_replaced_and_goes_with_everything_else() {
    let pc = computer();
    let before = everything(&pc);
    assert!(set_up_an_old_one(&pc).unwrap());
    let said = set_it_up(&pc, "y\n");
    assert_ok(&said);
    let other =
        "whatgotin is set up here already, but not this version.\n\nThis will:\n  Replace   ";
    assert!(said.out.starts_with(other), "{}", said.out);
    let version = format!("  with version {}\n", env!("CARGO_PKG_VERSION"));
    assert!(said.out.contains(&version), "{}", said.out);
    assert_eq!(said.out.matches("PATH").count(), 0, "{}", said.out);
    assert_eq!(
        fs::read(installed(&pc)).unwrap(),
        fs::read(downloaded()).unwrap()
    );
    let removed = answer(&pc, &installed(&pc), &["remove", APP, "--yes"], "");
    assert_ok(&removed);
    assert_eq!(everything(&pc), before);
}

#[cfg(unix)]
#[test]
fn everyone_may_start_it_but_only_you_can_change_it() {
    use std::os::unix::fs::PermissionsExt;
    let pc = computer();
    assert_ok(&set_it_up(&pc, "y\n"));
    let mode = fs::metadata(installed(&pc)).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
}

/// Asks real shells, in a home folder that is only for this.
#[cfg(unix)]
#[test]
fn a_new_terminal_finds_it() {
    let mut asked = 0;
    for shell in ["bash", "zsh", "fish"] {
        let Ok(shell) = which::which(shell) else {
            continue;
        };
        let pc = computer();
        pc.write("home/.config/fish/config.fish", "");
        let mut setup = command(&pc, &downloaded(), &["setup", "--yes"]);
        assert_ok(&said(setup.env("SHELL", &shell).output().unwrap()));
        // On macOS, every new terminal is a login.
        let new = if cfg!(target_os = "macos") {
            "-lic"
        } else {
            "-ic"
        };
        let found = Command::new(&shell)
            .args([new, "command -v whatgotin"])
            .env("HOME", pc.path("home"))
            .env("PATH", "/usr/bin:/bin")
            .env_remove("ZDOTDIR")
            .env_remove("XDG_CONFIG_HOME")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let found = said(found);
        let expected = installed(&pc).display().to_string();
        assert!(
            found.out.lines().any(|line| line == expected),
            "{shell:?}: {}{}",
            found.out,
            found.err
        );
        asked += 1;
    }
    assert!(asked > 0, "there is no shell to ask");
}

/// Windows keeps the file of a program that is running.
#[cfg(windows)]
#[test]
fn a_running_program_is_not_replaced() {
    let pc = computer();
    assert_ok(&set_it_up(&pc, "y\n"));
    let program = installed(&pc);
    // It waits for an answer.
    let mut waiting = command(&pc, &program, &["remove", APP]).spawn().unwrap();
    let error = set_up_an_old_one(&pc).unwrap_err().to_string();
    assert!(error.contains("still running"), "{error}");
    drop(waiting.stdin.take());
    waiting.wait().unwrap();
    let folder = program.parent().unwrap();
    let names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .flatten()
        .map(|f| f.file_name())
        .collect();
    assert_eq!(names, [program.file_name().unwrap()]);
    assert_ok(&answer(&pc, &program, &["remove", APP, "--yes"], ""));
}

/// Then you still have the program, so there is no goodbye.
#[cfg(windows)]
#[test]
fn a_program_that_could_not_go_says_no_goodbye() {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARE_READ: u32 = 1;
    let pc = computer();
    assert_ok(&set_it_up(&pc, "y\n"));
    let mut open = fs::File::options();
    let open = open.read(true).share_mode(SHARE_READ).open(installed(&pc));
    for program in [downloaded(), installed(&pc)] {
        let said = answer(&pc, &program, &["remove", APP, "--yes"], "");
        assert_ne!(said.code, 0, "{}", said.out);
        assert!(said.out.contains("is only partly removed"), "{}", said.out);
        assert!(
            !said.out.contains("receipts and backups are kept in"),
            "{}",
            said.out
        );
        assert_eq!(
            fs::read(installed(&pc)).unwrap(),
            fs::read(downloaded()).unwrap()
        );
    }
    drop(open.unwrap());
    let said = answer(&pc, &installed(&pc), &["remove", APP, "--yes"], "");
    assert_ok(&said);
    assert!(!installed(&pc).exists());
}

#[test]
fn says_that_other_receipts_would_be_useless() {
    let pc = computer();
    for name in ["one", "two"] {
        let install = pc.installer(name, &[&format!("home/.{name}/app")], &[], 0, 0);
        assert_ok(&pc.tool(&["run", "--name", name, &install]));
        assert_ok(&set_it_up(&pc, "y\n"));
        let said = answer(&pc, &installed(&pc), &["remove", APP], "n\n");
        let expected = match name {
            "one" => "You still have 1 other receipt. Without whatgotin, you can't use it to",
            _ => "You still have 2 other receipts. Without whatgotin, you can't use them to",
        };
        assert!(said.out.contains(expected), "{}", said.out);
        assert!(installed(&pc).exists());
        // That has nothing to do with the other ones.
        let other = answer(&pc, &installed(&pc), &["remove", name], "n\n");
        assert!(!other.out.contains("You still have"), "{}", other.out);
    }
}

#[test]
fn without_a_command_there_is_help_and_no_setup() {
    let pc = computer();
    let said = answer(&pc, &downloaded(), &[], "y\n");
    assert_eq!(said.code, 1);
    assert!(said.err.contains("Usage: "), "{}", said.err);
    assert!(said.err.contains("setup"), "{}", said.err);
    assert!(!installed(&pc).exists());
}

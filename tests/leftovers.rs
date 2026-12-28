//! Installs a real tool, uninstalls it the way its makers say and with our own receipt, and measures
//! what each of the two leaves behind. The real thing only runs on GitHub's throwaway machines, and
//! here with a pretend tool.
mod common;
use common::{Pc, said};
use engine::belongs::is_shared;
use engine::changes::{Changes, Own, Snapshot, compare, now_ms, take};
use engine::places::{Places, path_key};
use engine::receipt::{Receipt, Store};
use engine::report::{item_line, lines_of, tilde};
use engine::run::known_names;
use engine::snapshot::Kind;
use engine::system::{ItemKind, System, this_computer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::env::{consts::OS, var};
use std::fs;
use std::io::Write;
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const YES_TO_ALL: usize = 60;

/// One tool on one system. See `leftovers/tools.toml`.
#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Recipe {
    /// Where its makers say how to uninstall it.
    page: String,
    checked: Option<String>,
    command: Option<String>,
    by_hand: Option<String>,
    /// Takes away a copy that the test machine already has.
    before: String,
    install: String,
    /// Commands that use the tool, because some of its folders only come with that.
    #[serde(rename = "use")]
    uses: Vec<String>,
    /// Whether it can only be installed with admin rights. Read by `.github/leftovers.sh`.
    admin: bool,
    /// Files and folders with nothing in them but the tool itself. They start with `{home}`,
    /// `{program_files}` or `{program_data}`, or are whole paths.
    program: Vec<String>,
    /// What other programs did meanwhile.
    not_its_own: Vec<String>,
}

type Recipes = BTreeMap<String, BTreeMap<String, Recipe>>;

fn recipes(file: Option<String>) -> Recipes {
    let text = match file {
        Some(file) => fs::read_to_string(file).unwrap(),
        None => include_str!("../leftovers/tools.toml").into(),
    };
    toml::from_str(&text).unwrap()
}

/// Whether the path is one of these places, or in one of them.
fn is_in(list: &[String], path: &Path, places: &Places) -> bool {
    let is_it = |place: &String| {
        let place = whole(place, places);
        path.ancestors()
            .any(|folder| path_key(folder) == path_key(&place))
    };
    list.iter().any(is_it)
}

/// The path on this computer that a text of the list means.
fn whole(text: &str, places: &Places) -> PathBuf {
    let Some((start, rest)) = text.strip_prefix('{').and_then(|text| text.split_once('}')) else {
        return text.into();
    };
    let root = match start {
        "home" => 0,
        "program_data" => 1,
        "program_files" => 2,
        _ => panic!("{text}: what is {start}?"),
    };
    // Tests have a single folder for all programs.
    let root = places.roots.get(root).unwrap_or(&places.roots[1]);
    let parts = rest.split('/').filter(|part| !part.is_empty());
    parts.fold(root.clone(), |path, part| path.join(part))
}

/// Everything below installs and removes things, so it must never run on someone's own computer.
fn throwaway_places() -> Places {
    let places = Places::for_this_computer().unwrap();
    // Only debug builds know this variable.
    let pretend = var("ENGINE_TEST_ROOT")
        .ok()
        .filter(|_| cfg!(debug_assertions));
    match pretend {
        Some(dir) => assert!(places.roots.iter().all(|root| root.starts_with(&dir))),
        None => common::only_on_github(),
    }
    places
}

/// Runs our program with these lines typed in.
fn ours(args: &[&str], typed: &str) -> String {
    let mut command = Command::new(assert_cmd::cargo::cargo_bin(env!("CARGO_PKG_NAME")));
    run(command.args(args), typed, &format!("{args:?}"))
}

fn run(command: &mut Command, typed: &str, what: &str) -> String {
    let start = Instant::now();
    let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut running = command.stderr(Stdio::piped()).spawn().unwrap();
    // It may finish without reading everything.
    let _ = running.stdin.take().unwrap().write_all(typed.as_bytes());
    let said = said(running.wait_with_output().unwrap());
    let seconds = start.elapsed().as_secs();
    println!(
        "$ {what}  ({seconds} s, exit {})\n{}{}",
        said.code, said.out, said.err
    );
    assert_eq!(said.code, 0, "{what} failed");
    said.out + &said.err
}

/// One tool on this machine.
struct Job {
    name: String,
    recipe: Recipe,
    places: Places,
    store: Store,
    before: Snapshot,
}

impl Job {
    fn look(&self) -> Snapshot {
        take(&self.places, &*this_computer()).unwrap()
    }

    fn install(&self) -> Receipt {
        ours(&["run", "--name", &self.name, &self.recipe.install], "");
        for command in &self.recipe.uses {
            ours(&["run", "--add-to", &self.name, command], "");
        }
        self.uninstall_without_questions();
        self.store.load(&self.name).unwrap()
    }

    /// Uninstallers of Windows like to open a window, and nobody is here to click.
    fn uninstall_without_questions(&self) {
        if !cfg!(windows) || var("ENGINE_TEST_ROOT").is_ok() {
            return;
        }
        let script = r#"
            $key = "Registry::$env:PROGRAM"
            $item = Get-ItemProperty -LiteralPath $key
            $command = $item.UninstallString
            $quiet = if ($command -match '^\s*"?MsiExec(\.exe)?"?\s+/[IX]\s*(\{[^}]+\})') {
                "MsiExec.exe /X$($Matches[2]) /qn /norestart"
            } elseif ($command -match 'Uninstall-Miniconda3\.exe') {
                # It only finds its own entry by the old text, so that has to be back when it starts.
                $first = "Set-ItemProperty -LiteralPath '$key' UninstallString '$command'"
                $code = [Text.Encoding]::Unicode.GetBytes("$first; & $command /S")
                "$PSHOME\powershell.exe -NoProfile -EncodedCommand $([Convert]::ToBase64String($code))"
            } elseif ($item.QuietUninstallString) { $item.QuietUninstallString }
            elseif ($command -match 'unins\d+\.exe') { "$command /VERYSILENT /NORESTART" }
            elseif ($command -match 'self uninstall$') { "$command -y" }
            if ($quiet) { Set-ItemProperty -LiteralPath $key UninstallString $quiet }
            "$($item.DisplayName): $command -> $quiet""#;
        let before = &self.before.system.items;
        for item in this_computer().read().unwrap().items {
            if item.kind == ItemKind::InstalledProgram && !before.contains(&item) {
                let mut command = Command::new("powershell");
                command.args(["-NoProfile", "-Command", script]);
                run(command.env("PROGRAM", &item.id), "", "a quiet uninstaller");
            }
        }
    }

    /// What is left of the tool.
    fn left(&self, receipt: &Receipt) -> Changes {
        let trees = receipt.changes.added.iter();
        let own = Own {
            names: known_names(receipt),
            folders: trees.map(|tree| tree.root.clone()).collect(),
        };
        let mut left = compare(&self.before, &self.look(), &own, &self.places);
        left.added.retain(|tree| {
            // Other tools use a folder such as `.local/bin` too, so an empty one stays.
            let has_files = tree
                .entries
                .iter()
                .any(|(_, entry)| entry.kind != Kind::Dir);
            has_files && !is_in(&self.recipe.not_its_own, &tree.root, &self.places)
        });
        left.settings.retain(|edit| {
            let lines = edit.edits.iter().flat_map(|edit| [&edit.added, &edit.lost]);
            lines.flatten().any(|byte| !byte.is_ascii_whitespace())
        });
        left
    }
}

/// Takes away what GitHub's machines already have.
fn prepare(recipe: &Recipe) {
    if !recipe.before.is_empty() {
        in_a_shell(&recipe.before, "before");
    }
}

fn in_a_shell(script: &str, what: &str) {
    let mut command = if cfg!(windows) {
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command"]);
        command
    } else {
        let mut command = Command::new("bash");
        command.arg("-c");
        command
    };
    run(command.arg(script), "", what);
}

/// Makes sure that the tool isn't here yet, and looks at the machine without it.
fn start(name: &str, recipe: &Recipe) -> Job {
    let places = throwaway_places();
    let store = Store {
        dir: places.data_dir.clone(),
    };
    if var("LEFTOVERS_IS_PREPARED").is_ok() {
        assert!(!this_computer().is_admin(), "this has admin rights");
    } else {
        prepare(recipe);
    }
    let is_here = |place: &String| whole(place, &places).symlink_metadata().is_ok();
    assert!(
        !recipe.program.iter().any(is_here),
        "{name} is already here, so this would prove nothing. Take it away with `before`"
    );
    let before = take(&places, &*this_computer()).unwrap();
    Job {
        name: name.into(),
        recipe: recipe.clone(),
        places,
        store,
        before,
    }
}

#[derive(Default, Serialize)]
struct Amount {
    files: usize,
    bytes: u64,
    places: BTreeSet<String>,
}

/// What is still there of a tool after it was uninstalled.
#[derive(Default, Serialize)]
struct Left {
    program: Amount,
    /// An uninstaller may leave settings and your own work on purpose.
    maybe_yours: Amount,
    lines: Vec<String>,
    path: Vec<String>,
    system: Vec<String>,
}

impl Left {
    fn new(changes: &Changes, recipe: &Recipe, places: &Places) -> Left {
        let home = &places.roots[0];
        let mut left = Left::default();
        for tree in &changes.added {
            let mut root: Option<&Path> = None;
            for (path, entry) in &tree.entries {
                let is_known = root.is_some_and(|root| path.starts_with(root));
                if !is_known && !is_shared(path, places) {
                    root = Some(path);
                }
                if entry.kind == Kind::Dir {
                    continue;
                }
                let amount = match is_in(&recipe.program, path, places) {
                    true => &mut left.program,
                    false => &mut left.maybe_yours,
                };
                amount.files += 1;
                amount.bytes += entry.size;
                amount.places.insert(tilde(root.unwrap_or(path), home));
            }
        }
        for edit in &changes.settings {
            let file = tilde(&edit.path, home);
            let lines = lines_of(edit).into_iter();
            let lines = lines.filter(|line| line.len() > "+ ".len());
            left.lines
                .extend(lines.map(|line| format!("{file}: {line}")));
        }
        let entries = changes.path_added.iter();
        left.path = entries
            .map(|(_, entry)| tilde(Path::new(entry), home))
            .collect();
        left.system = changes.items_added.iter().map(item_line).collect();
        left
    }
}

impl Job {
    fn uninstall_the_official_way(&self) {
        if let Some(command) = &self.recipe.command {
            return in_a_shell(command, "the official way");
        }
        let mut system = this_computer();
        let find = |system: &dyn System| {
            let items = system.read().unwrap().items.into_iter();
            let mut new = items.filter(|item| !self.before.system.items.contains(item));
            new.find(|item| item.kind == ItemKind::InstalledProgram)
        };
        let program = find(&*system).expect("it isn't in the list of installed programs");
        let command = program.uninstall_command().expect("it has no uninstaller");
        println!("$ {command}");
        system.run_uninstaller(&command).unwrap();
        // Many of them go on in the background, also after they have left the list.
        let start = Instant::now();
        while find(&*system).is_some() {
            assert!(start.elapsed().as_secs() < 300, "it didn't finish");
            sleep(Duration::from_secs(1));
        }
        sleep(Duration::from_secs(20));
    }

    /// Installs the tool, uninstalls it like this, and looks at what is left.
    fn measure(&self, uninstall: impl FnOnce()) -> Left {
        let receipt = self.install();
        uninstall();
        let left = self.left(&receipt);
        for path in left.unsure.iter().chain(&left.changed) {
            println!(
                "NOTE {}: is this left from it? {}",
                self.name,
                path.display()
            );
        }
        Left::new(&left, &self.recipe, &self.places)
    }
}

/// Uninstalls a tool in two ways, with a new install each time. Writes down what is left, whatever that is.
fn measure(results: &Path, name: &str) {
    let recipe = recipe(name);
    let Some(checked) = &recipe.checked else {
        panic!("{name}: nobody has checked its command, so compare it with its page first");
    };
    let job = start(name, &recipe);

    // This one shows what is new, and it leaves the machine as it was.
    let receipt = job.install();
    let installed = Left::new(&receipt.changes, &recipe, &job.places);
    let yes = "y\n".repeat(YES_TO_ALL);
    let remove = || drop(ours(&["remove", name], &yes));
    remove();
    let whatgotin = Left::new(&job.left(&receipt), &recipe, &job.places);
    fs::remove_dir_all(job.store.dir.join("removed")).unwrap();

    let official = job.measure(|| job.uninstall_the_official_way());
    let run =
        ["GITHUB_SERVER_URL", "GITHUB_REPOSITORY", "GITHUB_RUN_ID"].map(|name| var(name).ok());
    let run = match run {
        [Some(server), Some(repository), Some(id)] => {
            Some(format!("{server}/{repository}/actions/runs/{id}"))
        }
        _ => None,
    };
    let found = serde_json::json!({
        "installed": {
            "files": installed.program.files + installed.maybe_yours.files,
            "bytes": installed.program.bytes + installed.maybe_yours.bytes,
        },
        "install": recipe.install.trim(),
        "uninstall": recipe.command.as_deref().map(str::trim),
        "page": recipe.page,
        "checked": checked,
        "by_hand": recipe.by_hand,
        "official": official,
        "whatgotin": whatgotin,
        "run": run,
        "measured_ms": now_ms(),
    });
    let text = serde_json::to_string_pretty(&found).unwrap() + "\n";
    println!("{text}");
    let result = results.join(name).join(format!("{OS}.json"));
    fs::create_dir_all(result.parent().unwrap()).unwrap();
    fs::write(result, text).unwrap();
    println!("DONE {name}");
}

fn recipe(name: &str) -> Recipe {
    let mut recipes = recipes(var("LEFTOVERS_LIST").ok());
    let recipe = recipes.get_mut(name).and_then(|systems| systems.remove(OS));
    recipe.unwrap_or_else(|| panic!("{name} has no way to uninstall it on {OS}"))
}

#[test]
#[ignore = "installs real tools, so it only runs on GitHub"]
fn job_measures_tools() {
    let Ok(names) = var("LEFTOVERS_TOOLS") else {
        return;
    };
    let results = PathBuf::from(var("LEFTOVERS_RESULTS").unwrap());
    throwaway_places();
    let failed = names.split_whitespace().filter(|name| {
        println!("\n======== {name}");
        catch_unwind(|| measure(&results, name)).is_err()
    });
    let failed: Vec<&str> = failed.collect();
    assert!(failed.is_empty(), "these failed: {}", failed.join(", "));
}

/// On Windows this part needs admin rights, but most tools get installed without them.
#[test]
#[ignore = "only for the test above"]
fn job_prepares() {
    let Ok(name) = var("LEFTOVERS_TOOLS") else {
        return;
    };
    throwaway_places();
    prepare(&recipe(&name));
}

const WINDOWS: &str = "mkdir ROOT\\home\\.demo\necho x> ROOT\\home\\.demo\\app
mkdir ROOT\\home\\.config\\demo\necho x> ROOT\\home\\.config\\demo\\settings
echo.>> ROOT\\home\\.bashrc\necho export DEMO=1 >> ROOT\\home\\.bashrc\n";
const UNIX: &str = "mkdir -p ROOT/home/.demo ROOT/home/.config/demo\necho x > ROOT/home/.demo/app
echo x > ROOT/home/.config/demo/settings\nprintf '\\nexport DEMO=1 \\n' >> ROOT/home/.bashrc\n";

/// Measures a pretend tool. Its own uninstaller runs `script`.
fn pretend(recipe: &str, windows: &str, unix: &str) -> (Pc, common::Said) {
    let pc = Pc::new();
    let write = |name: &str, windows: &str, unix: &str| {
        let script = match cfg!(windows) {
            true => format!("@echo off\r\n{}", windows.replace('\n', "\r\n")),
            false => format!("#!/bin/sh\n{unix}"),
        };
        let file = pc.installer(name, &["home/.demo/app"], &[], 0, 0);
        let root = pc.dir.path().display().to_string();
        fs::write(&file, script.replace("ROOT", &root)).unwrap();
        file
    };
    let install = write("install", WINDOWS, UNIX);
    let command = write("uninstall", windows, unix);
    let list = format!(
        "[demo.{OS}]\npage = 'https://example.com'\ninstall = '{install}'\ncommand = '{command}'\n{recipe}\n"
    );
    pc.write("tools.toml", &list);
    let done = Command::new(std::env::current_exe().unwrap())
        .args(["job_measures_tools", "--exact", "--ignored", "--nocapture"])
        .env("ENGINE_TEST_ROOT", pc.dir.path())
        .env("LEFTOVERS_LIST", pc.path("tools.toml"))
        .env("LEFTOVERS_TOOLS", "demo")
        .env("LEFTOVERS_RESULTS", pc.path("results"))
        .output()
        .unwrap();
    (pc, said(done))
}

#[test]
fn measures_what_two_ways_to_uninstall_leave() {
    let (pc, said) = pretend(
        "checked = '2026-12-28'\nprogram = ['{home}/.demo']",
        "rmdir /s /q ROOT\\home\\.demo\n",
        "rm -r ROOT/home/.demo\n",
    );
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
    let found = pc.read(&format!("results/demo/{OS}.json"));
    let found: serde_json::Value = serde_json::from_str(&found).unwrap();
    assert_eq!(found["installed"]["files"], 2, "{found:#}");
    let theirs = &found["official"];
    assert_eq!(theirs["program"]["files"], 0, "{found:#}");
    // It may have left that on purpose, so it is counted on its own.
    assert_eq!(theirs["maybe_yours"]["files"], 1, "{found:#}");
    let places = serde_json::json!(["~/.config/demo"]);
    assert_eq!(theirs["maybe_yours"]["places"], places);
    let lines = theirs["lines"].as_array().unwrap();
    assert!(lines[0].as_str().unwrap().contains("export DEMO=1"));
    let ours = &found["whatgotin"];
    assert_eq!(ours["program"]["files"], 0);
    assert_eq!(ours["maybe_yours"]["files"], 0);
    assert_eq!(ours["lines"], serde_json::json!([]), "{found:#}");
    assert_eq!(found["page"], "https://example.com");
}

#[test]
fn does_not_measure_a_command_that_nobody_has_checked() {
    let (pc, said) = pretend("", "", "");
    assert_ne!(said.code, 0);
    let all = said.out + &said.err;
    assert!(all.contains("compare it with its page first"), "{all}");
    assert!(!pc.path(&format!("results/demo/{OS}.json")).exists());
}

#[test]
fn does_not_measure_what_is_already_there() {
    let recipe = "checked = '2026-12-28'\nprogram = ['{home}/.bashrc']";
    let (_, said) = pretend(recipe, "", "");
    assert_ne!(said.code, 0);
    let all = said.out + &said.err;
    assert!(all.contains("is already here"), "{all}");
}

#[test]
fn every_tool_says_how_to_install_and_uninstall_it() {
    for (name, systems) in recipes(None) {
        for (system, recipe) in systems {
            let what = format!("{name} on {system}");
            assert!(["windows", "macos", "linux"].contains(&&*system), "{what}");
            assert!(recipe.page.starts_with("https://"), "{what}");
            assert!(!recipe.install.is_empty(), "{what}");
            // Without a command, it is Windows' own entry for the tool.
            assert!(recipe.command.is_some() || system == "windows", "{what}");
            assert!(!recipe.admin || !recipe.install.contains("sudo"), "{what}");
            let commands = [&recipe.install, &recipe.before].into_iter();
            for command in commands.chain(&recipe.uses).chain(&recipe.command) {
                assert!(!command.contains("http://"), "{what}: {command}");
            }
            for place in recipe.program.iter().chain(&recipe.not_its_own) {
                assert!(place.starts_with(['{', '/']), "{what}: {place}");
            }
        }
    }
}

#[test]
fn nothing_real_is_installed_here() {
    if var("RUNNER_ENVIRONMENT").is_ok() || var("ENGINE_TEST_ROOT").is_ok() {
        return;
    }
    assert!(catch_unwind(throwaway_places).is_err());
}

//! Makes the files of the library. Installs each tool for real, writes down what it left behind, and
//! removes it in both ways: with its own receipt, and with the new file. The real thing only runs on
//! GitHub's throwaway machines, and here with a pretend tool.
//!
//! Another job also uninstalls each tool the way its makers say, and measures what that leaves behind.
mod common;
use common::{Pc, said};
use engine::belongs::is_or_holds_shared;
use engine::changes::{Changes, Own, Snapshot, compare, now_ms, take};
use engine::library::describe::{Recipe, Recipes, describe};
use engine::library::{Tool, read};
use engine::places::Places;
use engine::receipt::{Receipt, Store};
use engine::removal::{remove_with, this_trash};
use engine::report::{item_line, lines_of, tilde};
use engine::run::known_names;
use engine::snapshot::Kind;
use engine::system::{ItemKind, System, SystemItem, this_computer};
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

fn recipes(folder: &Path, name: &str) -> Recipes {
    let file = folder.join(name).join("tool.toml");
    let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{file:?}: {e}"));
    toml::from_str(&text).unwrap_or_else(|e| panic!("{file:?}: {e}"))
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

    /// Removes it as if nobody had recorded it. The new file isn't built in yet, so another copy of
    /// this test does it.
    fn remove_with_library(&self, file: &Path, typed: &str) -> String {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["job_removes_one", "--exact", "--ignored", "--nocapture"]);
        command
            .env("LIBRARY_TOOL", &self.name)
            .env("LIBRARY_FILE", file);
        run(&mut command, typed, "remove with the library")
    }

    /// What is left of the tool.
    fn left(&self, receipt: &Receipt) -> Changes {
        let trees = receipt.changes.added.iter();
        let own = Own {
            names: known_names(receipt),
            folders: trees.map(|tree| tree.root.clone()).collect(),
        };
        let mut left = compare(&self.before, &self.look(), &own, &self.places);
        let others = Tool {
            maybe_yours: self.recipe.not_its_own.clone(),
            ..Tool::default()
        };
        left.added.retain(|tree| {
            // Other tools use a folder such as `.local/bin` too, so an empty one stays.
            let has_files = tree
                .entries
                .iter()
                .any(|(_, entry)| entry.kind != Kind::Dir);
            has_files && !others.holds(&tree.root, &self.places)
        });
        left.settings.retain(|edit| {
            let lines = edit.edits.iter().flat_map(|edit| [&edit.added, &edit.lost]);
            lines.flatten().any(|byte| !byte.is_ascii_whitespace())
        });
        left
    }

    fn check_gone(&self, receipt: &Receipt, tool: &Tool, how: &str, with_library: bool) {
        let left = self.left(receipt);
        let mut lines: Vec<String> = Vec::new();
        let files = left.added.iter().flat_map(|tree| &tree.entries);
        let files = files.filter(|(_, entry)| entry.kind != Kind::Dir);
        lines.extend(files.take(30).map(|(path, _)| path.display().to_string()));
        lines.extend(
            left.deleted
                .iter()
                .map(|path| format!("{} is gone", path.display())),
        );
        lines.extend(left.settings.iter().map(|edit| format!("{edit:?}")));
        for (scope, entry) in &left.path_added {
            // The library can't know whether another tool needs `.local/bin` on the PATH.
            if with_library && is_or_holds_shared(Path::new(entry), &self.places) {
                println!("NOTE {}: stays on the PATH: {entry}", tool.name);
            } else {
                lines.push(format!("PATH {scope:?} {entry}"));
            }
        }
        // The library has no keys, services and such. Only the tool's own uninstaller takes those.
        let is_known = |item: &&SystemItem| {
            !with_library || matches!(item.kind, ItemKind::InstalledProgram | ItemKind::Package)
        };
        let (known, others): (Vec<_>, Vec<_>) = left.items_added.iter().partition(is_known);
        lines.extend(known.iter().map(|item| format!("{item:?}")));
        for item in others {
            println!("NOTE {}: the library doesn't take out {item:?}", tool.name);
        }
        // We think that these are from something else. A person has to look.
        let unsure = left.unsure.iter().chain(&left.changed);
        let unsure = unsure.map(|path| path.display().to_string());
        let items = left.items_unsure.iter().map(|item| format!("{item:?}"));
        for text in unsure.chain(items) {
            println!("NOTE {}: is this left from it? {text}", tool.name);
        }
        assert!(
            lines.is_empty(),
            "left after the removal with {how}:\n{}",
            lines.join("\n")
        );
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
fn start(recipes: &Recipes, name: &str) -> Job {
    let recipe = recipes
        .on(OS)
        .unwrap_or_else(|| panic!("{name} has no [{OS}]"));
    let places = throwaway_places();
    let store = Store {
        dir: places.data_dir.clone(),
    };
    if var("LIBRARY_IS_PREPARED").is_ok() {
        assert!(!this_computer().is_admin(), "this has admin rights");
    } else {
        prepare(recipe);
    }
    let by_hand = Tool {
        program: recipe.program.clone(),
        maybe_yours: recipe.maybe_yours.clone(),
        ..Tool::default()
    };
    assert!(
        !by_hand.is_here(&places),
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

/// The new file only gets its name when everything is checked.
fn record(folder: &Path, results: &Path, name: &str) {
    let recipes = recipes(folder, name);
    let job = start(&recipes, name);
    let recipe = &job.recipe;

    let receipt = job.install();
    ours(&["show", name, "--full"], "");
    let called = &recipes.also_called;
    let (tool, notes) = describe(name, called, recipe, &receipt.changes, &job.places);
    let result = results.join(name).join(format!("{OS}.json"));
    let file = result.with_extension("not-checked");
    let text = serde_json::to_string_pretty(&tool).unwrap() + "\n";
    println!("{}:\n{text}", result.display());
    notes
        .iter()
        .for_each(|note| println!("NOTE {name}: {note}"));
    fs::create_dir_all(result.parent().unwrap()).unwrap();
    fs::write(&file, text).unwrap();

    let yes = "y\n".repeat(YES_TO_ALL);
    ours(&["remove", name], &yes);
    job.check_gone(&receipt, &tool, "its own receipt", false);
    // With admin rights, `forget` refuses on Linux and macOS.
    fs::remove_dir_all(job.store.dir.join("removed")).unwrap();

    let receipt = job.install();
    fs::remove_dir_all(job.store.folder(name)).unwrap();
    let mine: Vec<PathBuf> = receipt
        .changes
        .added
        .iter()
        .flat_map(|tree| &tree.entries)
        .filter(|(path, entry)| {
            let only_yours = Tool {
                maybe_yours: tool.maybe_yours.clone(),
                ..Tool::default()
            };
            let is_first = |path: &Path| only_yours.holds(path, &job.places);
            entry.kind == Kind::Dir && is_first(path) && !path.parent().is_some_and(is_first)
        })
        .map(|(path, _)| path.join("my-notes.txt"))
        .collect();
    for file in &mine {
        fs::write(file, "mine").unwrap();
    }
    let lists = [&tool.program, &tool.installed_programs, &tool.packages];
    if lists.iter().any(|list| !list.is_empty()) {
        // Yes to the list, and no to every question. That also keeps it from starting an uninstaller,
        // and then nothing may happen at all.
        job.remove_with_library(&file, "y\n");
        for file in &mine {
            assert_eq!(fs::read_to_string(file).unwrap(), "mine", "{file:?}");
        }
        let program = Tool {
            program: tool.program.clone(),
            ..Tool::default()
        };
        let is_left = |path: &PathBuf| program.holds(path, &job.places);
        let kept_by_mine = mine.iter().any(is_left);
        let has_uninstaller = !tool.installed_programs.is_empty();
        assert!(
            kept_by_mine || has_uninstaller || !program.is_here(&job.places),
            "a program stayed"
        );
    }
    if tool.receipt(&job.look(), &job.places).changes != Changes::default() {
        job.remove_with_library(&file, &yes);
    }
    job.check_gone(&receipt, &tool, "the library", true);
    let _ = fs::remove_dir_all(job.store.dir.join("removed"));
    fs::rename(&file, &result).unwrap();
    // Nobody may put a place into a pull request that the tool never made.
    if let Ok(text) = fs::read_to_string(folder.join(name).join(format!("{OS}.json"))) {
        let known = read(name, &text).unwrap();
        assert_eq!(known, tool, "{name}: its file isn't what was recorded now");
    }
    println!("DONE {name}");
}

/// How the makers of a tool say to uninstall it. See `leftovers/tools.toml`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Official {
    page: String,
    checked: Option<String>,
    command: Option<String>,
    by_hand: Option<String>,
}

type Ways = BTreeMap<String, BTreeMap<String, Official>>;

fn official_ways(file: Option<String>) -> Ways {
    let text = match file {
        Some(file) => fs::read_to_string(file).unwrap(),
        None => include_str!("../leftovers/tools.toml").into(),
    };
    toml::from_str(&text).unwrap()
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
    fn new(changes: &Changes, tool: &Tool, places: &Places) -> Left {
        let home = &places.roots[0];
        let program = Tool {
            program: tool.program.clone(),
            ..Tool::default()
        };
        let mut left = Left::default();
        for tree in &changes.added {
            let mut root: Option<&Path> = None;
            for (path, entry) in &tree.entries {
                let is_known = root.is_some_and(|root| path.starts_with(root));
                if !is_known && !is_or_holds_shared(path, places) {
                    root = Some(path);
                }
                if entry.kind == Kind::Dir {
                    continue;
                }
                let amount = match program.holds(path, places) {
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
    fn uninstall_the_official_way(&self, way: &Official) {
        if let Some(command) = &way.command {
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
    fn measure(&self, tool: &Tool, uninstall: impl FnOnce()) -> Left {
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
        Left::new(&left, tool, &self.places)
    }
}

/// Uninstalls a tool in two ways, with a new install each time. Writes down what is left, whatever that is.
fn measure(folder: &Path, results: &Path, name: &str) {
    let mut ways = official_ways(var("LEFTOVERS_LIST").ok());
    let way = ways.get_mut(name).and_then(|systems| systems.remove(OS));
    let way = way.unwrap_or_else(|| panic!("{name} has no way to uninstall it on {OS}"));
    let Some(checked) = &way.checked else {
        panic!("{name}: nobody has checked its command, so compare it with its page first");
    };
    let recipes = recipes(folder, name);
    let job = start(&recipes, name);

    // This one shows what is new, and it leaves the machine as it was.
    let receipt = job.install();
    let called = &recipes.also_called;
    let (tool, _) = describe(name, called, &job.recipe, &receipt.changes, &job.places);
    let installed = Left::new(&receipt.changes, &tool, &job.places);
    let yes = "y\n".repeat(YES_TO_ALL);
    let remove = || drop(ours(&["remove", name], &yes));
    remove();
    let whatgotin = Left::new(&job.left(&receipt), &tool, &job.places);
    fs::remove_dir_all(job.store.dir.join("removed")).unwrap();

    let official = job.measure(&tool, || job.uninstall_the_official_way(&way));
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
        "install": job.recipe.install.trim(),
        "uninstall": way.command.as_deref().map(str::trim),
        "page": way.page,
        "checked": checked,
        "by_hand": way.by_hand,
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

#[test]
#[ignore = "installs real tools, so it only runs on GitHub"]
fn job_records_tools() {
    for_each_tool(record);
}

#[test]
#[ignore = "installs real tools, so it only runs on GitHub"]
fn job_measures_tools() {
    for_each_tool(measure);
}

fn for_each_tool(job: fn(&Path, &Path, &str)) {
    let (Ok(names), Ok(folder)) = (var("LIBRARY_TOOLS"), var("LIBRARY_FOLDER")) else {
        return;
    };
    let results = PathBuf::from(var("LIBRARY_RESULTS").unwrap());
    throwaway_places();
    let failed = names.split_whitespace().filter(|name| {
        println!("\n======== {name}");
        catch_unwind(|| job(Path::new(&folder), &results, name)).is_err()
    });
    let failed: Vec<&str> = failed.collect();
    assert!(failed.is_empty(), "these failed: {}", failed.join(", "));
}

/// On Windows this part needs admin rights, but most tools get installed without them.
#[test]
#[ignore = "only for the test above"]
fn job_prepares() {
    let (Ok(name), Ok(folder)) = (var("LIBRARY_TOOLS"), var("LIBRARY_FOLDER")) else {
        return;
    };
    throwaway_places();
    prepare(recipes(Path::new(&folder), &name).on(OS).unwrap());
}

#[test]
#[ignore = "a part of the test above"]
fn job_removes_one() {
    let (Ok(name), Ok(file)) = (var("LIBRARY_TOOL"), var("LIBRARY_FILE")) else {
        return;
    };
    let places = throwaway_places();
    let tool = read(&name, &fs::read_to_string(file).unwrap()).unwrap();
    let store = Store {
        dir: places.data_dir.clone(),
    };
    let (mut system, trash) = (this_computer(), this_trash());
    remove_with(
        Some(&tool),
        &name,
        false,
        &places,
        &mut *system,
        &*trash,
        &store,
    )
    .unwrap();
}

/// Runs the whole job for a pretend tool. Its installer runs `script`, once for each install.
fn pretend(recipe: &str, windows: &str, unix: &str) -> (Pc, common::Said) {
    pretend_with(Pc::new(), recipe, windows, unix)
}

fn pretend_with(pc: Pc, recipe: &str, windows: &str, unix: &str) -> (Pc, common::Said) {
    pretend_job("job_records_tools", pc, recipe, windows, unix)
}

fn pretend_job(job: &str, pc: Pc, recipe: &str, windows: &str, unix: &str) -> (Pc, common::Said) {
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    let (script, start) = match cfg!(windows) {
        true => (windows.replace('\n', "\r\n"), "@echo off\r\n"),
        false => (unix.to_string(), "#!/bin/sh\n"),
    };
    let root = pc.dir.path().display().to_string();
    fs::write(
        &install,
        format!("{start}{}", script.replace("ROOT", &root)),
    )
    .unwrap();
    let text = format!("[{OS}]\ninstall = '{install}'\n{recipe}");
    pc.write("recipes/demo/tool.toml", &text);
    let done = Command::new(std::env::current_exe().unwrap())
        .args([job, "--exact", "--ignored", "--nocapture"])
        .env("ENGINE_TEST_ROOT", pc.dir.path())
        .env("LEFTOVERS_LIST", pc.path("official.toml"))
        .env("LIBRARY_TOOLS", "demo")
        .env("LIBRARY_FOLDER", pc.path("recipes"))
        .env("LIBRARY_RESULTS", pc.path("results"))
        .output()
        .unwrap();
    (pc, said(done))
}

const WINDOWS: &str = "mkdir ROOT\\home\\.demo\necho x> ROOT\\home\\.demo\\app
mkdir ROOT\\home\\.config\\demo\necho x> ROOT\\home\\.config\\demo\\settings
echo.>> ROOT\\home\\.bashrc\necho export DEMO=1 >> ROOT\\home\\.bashrc\n";
const UNIX: &str = "mkdir -p ROOT/home/.demo ROOT/home/.config/demo\necho x > ROOT/home/.demo/app
echo x > ROOT/home/.config/demo/settings\nprintf '\\nexport DEMO=1 \\n' >> ROOT/home/.bashrc\n";

#[test]
fn records_a_pretend_tool() {
    let (pc, said) = pretend("program = ['{home}/.demo']", WINDOWS, UNIX);
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
    assert!(said.out.contains("DONE demo"), "{}", said.out);
    let tool = read("demo", &pc.read(&format!("results/demo/{OS}.json"))).unwrap();
    assert_eq!(tool.program, ["{home}/.demo"]);
    assert_eq!(tool.maybe_yours, ["{home}/.config/demo"]);
    assert_eq!(tool.lines, ["export DEMO=1 "]);
    assert_eq!(pc.read("home/.bashrc").trim_end(), "mine");
}

#[test]
fn notices_what_the_library_would_leave_behind() {
    // Another folder each time, so the file from the first install can't know the second one.
    let windows = "if exist ROOT\\once (set to=two) else (set to=one)\necho x> ROOT\\once
mkdir ROOT\\home\\.config\\demo-%to%\necho x> ROOT\\home\\.config\\demo-%to%\\x\n";
    let unix = "to=one\n[ -e ROOT/once ] && to=two\necho x > ROOT/once
mkdir -p ROOT/home/.config/demo-$to\necho x > ROOT/home/.config/demo-$to/x\n";
    let (pc, said) = pretend(
        "",
        &(WINDOWS.to_string() + windows),
        &(UNIX.to_string() + unix),
    );
    assert_ne!(said.code, 0, "{}", said.out);
    let all = said.out + &said.err;
    assert!(
        all.contains("left after the removal with the library"),
        "{all}"
    );
    assert!(all.contains("demo-two"), "{all}");
    // So there is no file that someone could take for a good one.
    assert!(!pc.path(&format!("results/demo/{OS}.json")).exists());
}

#[test]
fn a_file_in_a_pull_request_has_to_be_what_was_recorded() {
    let recipe = "program = ['{home}/.demo']";
    let (good, said) = pretend(recipe, WINDOWS, UNIX);
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
    let good = good.read(&format!("results/demo/{OS}.json"));
    let bad = good.replace("{home}/.config/demo", "{home}/.mozilla");
    assert_ne!(good, bad);
    for (text, fits) in [(good, true), (bad, false)] {
        let pc = Pc::new();
        pc.write(&format!("recipes/demo/{OS}.json"), &text);
        let (_, said) = pretend_with(pc, recipe, WINDOWS, UNIX);
        let all = said.out + &said.err;
        assert_eq!(said.code == 0, fits, "{all}");
        assert_eq!(all.contains("isn't what was recorded"), !fits, "{all}");
    }
}

#[test]
fn does_not_record_what_is_already_there() {
    let recipe = "program = ['{home}/.bashrc']";
    let (_, said) = pretend(recipe, WINDOWS, UNIX);
    assert_ne!(said.code, 0);
    let all = said.out + &said.err;
    assert!(all.contains("is already here"), "{all}");
}

/// Measures a pretend tool. Its own uninstaller runs `script`.
fn pretend_measurement(checked: &str, windows: &str, unix: &str) -> (Pc, common::Said) {
    let pc = Pc::new();
    let script = match cfg!(windows) {
        true => format!("@echo off\r\n{}", windows.replace('\n', "\r\n")),
        false => format!("#!/bin/sh\n{unix}"),
    };
    let script = script.replace("ROOT", &pc.dir.path().display().to_string());
    let command = pc.installer("uninstall", &[], &[], 0, 0);
    fs::write(&command, script).unwrap();
    let list =
        format!("[demo.{OS}]\npage = 'https://example.com'\n{checked}\ncommand = '{command}'\n");
    pc.write("official.toml", &list);
    pretend_job(
        "job_measures_tools",
        pc,
        "program = ['{home}/.demo']",
        WINDOWS,
        UNIX,
    )
}

#[test]
fn measures_what_two_ways_to_uninstall_leave() {
    let (pc, said) = pretend_measurement(
        "checked = '2026-12-28'",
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
    let (pc, said) = pretend_measurement("", "", "");
    assert_ne!(said.code, 0);
    let all = said.out + &said.err;
    assert!(all.contains("compare it with its page first"), "{all}");
    assert!(!pc.path(&format!("results/demo/{OS}.json")).exists());
}

#[test]
fn every_way_to_uninstall_belongs_to_a_tool_of_the_library() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("library");
    for (name, systems) in official_ways(None) {
        let recipes = recipes(&folder, &name);
        for (system, way) in systems {
            let what = format!("{name} on {system}");
            assert!(recipes.on(&system).is_some(), "{what}");
            assert!(way.page.starts_with("https://"), "{what}");
            assert!(
                folder.join(&name).join(format!("{system}.json")).exists(),
                "{what}"
            );
        }
    }
}

/// What the program believes has to be what a person wrote down, not only what a file says.
#[test]
fn every_file_of_the_library_fits_its_recipe() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("library");
    for tool in fs::read_dir(&folder).into_iter().flatten().flatten() {
        let name = tool.file_name().into_string().unwrap();
        let recipes = recipes(&folder, &name);
        for system in ["windows", "linux", "macos"] {
            let file = tool.path().join(format!("{system}.json"));
            let Some(recipe) = recipes.on(system) else {
                assert!(!file.exists(), "{name} has no [{system}]");
                continue;
            };
            let commands = [&recipe.install, &recipe.before].into_iter();
            for command in commands.chain(&recipe.uses) {
                assert!(!command.contains("http://"), "{name}: {command}");
            }
            assert!(!recipe.install.is_empty(), "{name} on {system}");
            let Ok(text) = fs::read_to_string(file) else {
                continue;
            };
            let tool = read(&name, &text).unwrap();
            assert_eq!(tool.also_called, recipes.also_called, "{name} on {system}");
            for (used, known) in [
                (&tool.program, &recipe.program),
                (&tool.installed_programs, &recipe.installed_programs),
                (&tool.packages, &recipe.packages),
            ] {
                let missing: Vec<_> = used.iter().filter(|text| !known.contains(text)).collect();
                assert!(missing.is_empty(), "{name} on {system}: {missing:?}");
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

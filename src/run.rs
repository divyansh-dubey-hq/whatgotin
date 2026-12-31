//! Records an install: look at the computer, run the installer, look again.
use crate::belongs::{last_part, whole_name};
use crate::changes::{Changes, Own, Snapshot, compare, now_ms, take, take_within};
use crate::changes::{look_at_new_tasks, look_into_keys, look_into_new_keys};
use crate::control;
use crate::extensions;
use crate::installs::{Language, Reach, look_at};
use crate::open;
use crate::pending::{Open, Pending, Started};
use crate::places::{APP, Places};
use crate::receipt::{FORMAT, Ran, Receipt, Store, check_name};
use crate::removal::plan::plan;
use crate::report;
use crate::scripts::Around;
use crate::secrets::{HIDDEN, hide, hide_args};
use crate::snapshot::list_files;
use crate::system::{AS_ADMIN, ItemKind, System, needs_elevation, system_program};
use crate::trust;
use crate::typed;
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{IsTerminal, stderr, stdin, stdout};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CommandLine {
    Direct(Vec<String>),
    Shell(String),
}

/// `run "curl x | sh"` needs a shell. `run npm install x` doesn't.
pub fn parse(args: &[String]) -> CommandLine {
    match args {
        [line] if line.contains(' ') && !Path::new(line).is_file() => {
            CommandLine::Shell(line.clone())
        }
        _ => CommandLine::Direct(args.to_vec()),
    }
}

impl CommandLine {
    /// The same without passwords and keys. The rest of us only needs it to read and for names.
    fn hidden(&self) -> CommandLine {
        match self {
            CommandLine::Shell(line) => CommandLine::Shell(hide(line)),
            CommandLine::Direct(args) => CommandLine::Direct(hide_args(args)),
        }
    }

    pub fn text(&self) -> String {
        match self {
            CommandLine::Shell(line) => line.clone(),
            CommandLine::Direct(args) => {
                let quote = |a: &String| {
                    if a.contains(' ') {
                        format!("\"{a}\"")
                    } else {
                        a.clone()
                    }
                };
                args.iter().map(quote).collect::<Vec<_>>().join(" ")
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Options {
    pub name: Option<String>,
    pub add_to: Option<String>,
    pub wait: bool,
    pub shell: Option<String>,
    /// Keeps the installer's own output out of the JSON.
    pub json: bool,
}

pub fn random_number() -> u64 {
    // The standard library has no other way to ask for one.
    RandomState::new().build_hasher().finish()
}

pub fn record(
    cmd: CommandLine,
    opts: Options,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<Receipt> {
    if let Some(name) = &opts.name {
        check_name(name)?;
    }
    if let Some(name) = &opts.add_to {
        store.load(name)?;
    }
    let pending = Pending::lock(store)?;
    pending.discard_if_saved(store)?;
    if let Some(by) = pending.recorded_for() {
        bail!(
            "{by} is being recorded right now, so nothing was started. When that is done, run this \
             again. If it is done already, save its receipt with: {APP} finish"
        );
    }
    if pending.exists() {
        bail!(
            "an earlier install wasn't finished being recorded. Finish it with: {APP} finish\n\
             Or throw that record away with: {APP} finish --discard"
        );
    }
    warn_about_pipes(&cmd);
    let mut installer = prepare(&cmd, &opts)?;

    eprintln!("{APP}: looking at your computer before the install...");
    let mut before = take(places, system)?;
    if let Some(name) = &opts.add_to {
        let earlier = store.load(name)?.changes.items_added;
        look_into_keys(&mut before, &earlier, system);
    }
    let started = Started {
        recording: random_number(),
        command: cmd.hidden(),
        options: opts,
        started_ms: now_ms(),
        open: None,
        ran: where_it_runs(&cmd, places),
        trusted: Some(trust::mark(store)),
    };
    pending.save(&started, &before)?;

    let status = match run_installer(&mut installer, started.options.wait) {
        Ok(status) => status,
        Err(error) => {
            pending.discard()?;
            let program = installer.get_program().to_string_lossy();
            if needs_elevation(&error) {
                bail!("{program} needs admin rights. {AS_ADMIN}");
            }
            return Err(error).with_context(|| format!("can't start {program}"));
        }
    };
    let interrupted = INTERRUPTED.load(SeqCst);
    if started.options.wait && !interrupted {
        eprintln!("{APP}: Press Enter when the install has finished.");
        typed::line();
    }
    conclude(
        &pending,
        started,
        before,
        status.code(),
        !interrupted,
        places,
        system,
        store,
    )
}

/// The folder that we are in, and the scripts that this command runs.
fn where_it_runs(cmd: &CommandLine, places: &Places) -> Ran {
    let Ok(folder) = std::env::current_dir() else {
        return Ran::default();
    };
    let around = Around {
        folder: folder.clone(),
        home: places.roots[0].clone(),
        script: None,
    };
    let language = match cfg!(windows) {
        true => Language::PowerShell,
        false => Language::Shell,
    };
    // In PowerShell, a first word in quotes is only a text.
    let line = match (cmd, cfg!(windows)) {
        (CommandLine::Direct(_), true) => format!("& {}", cmd.text()),
        _ => cmd.text(),
    };
    Ran {
        folder: Some(folder),
        scripts: look_at(&line, language, Some(&around)).scripts,
    }
}

/// Completes a recording that was cut off, for example by a restart.
pub fn finish(places: &Places, system: &dyn System, store: &Store) -> anyhow::Result<Receipt> {
    let pending = Pending::lock(store)?;
    if let Some(receipt) = pending.discard_if_saved(store)? {
        eprintln!("{APP}: this install was already saved.");
        return Ok(receipt);
    }
    let (started, before) = pending.load()?;
    if started.open.is_some() {
        return match open::close(&pending, started, before, places, system, store)? {
            Kept::Receipt(receipt) => Ok(*receipt),
            Kept::Nothing => bail!("nothing changed, so there is no receipt"),
            Kept::Unclear(new, starts) => {
                let text = report::unclear(&new, &starts, &places.roots[0]);
                bail!("{}", text.trim_end())
            }
        };
    }
    let age = crate::report::ago(started.started_ms, now_ms());
    eprintln!(
        "{APP}: this install started {age}. Anything else installed since then will be included."
    );
    conclude(&pending, started, before, None, true, places, system, store)
}

pub fn discard(store: &Store) -> anyhow::Result<()> {
    let pending = Pending::lock(store)?;
    if !pending.exists() {
        bail!("there is no unfinished install");
    }
    pending.discard()
}

/// What there is to say about a recording that isn't over.
pub fn unfinished(store: &Store) -> Option<String> {
    if !store.dir.join("pending").exists() {
        return None;
    }
    // If someone is busy with it, all is well.
    let pending = Pending::lock(store).ok()?;
    // If this fails the record is still there, and `finish` will say what is wrong.
    let _ = pending.discard_if_saved(store);
    if !pending.exists() {
        return None;
    }
    Some(
        match pending.started().ok().and_then(|started| started.open) {
            None => {
                format!("an install wasn't finished being recorded. Finish it with: {APP} finish")
            }
            Some(Open { by: None, .. }) => {
                format!("everything is being recorded. When you are done: {APP} stop")
            }
            Some(Open { by: Some(by), .. }) => format!(
                "an install by {by} is being recorded. If it is done already, save its receipt with: \
             {APP} finish"
            ),
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub fn conclude(
    pending: &Pending,
    started: Started,
    before: Snapshot,
    exit_code: Option<i32>,
    complete: bool,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<Receipt> {
    eprintln!("{APP}: looking at what changed...");
    let after = look_again(&before, places, system, Reach::Everything)?;
    let receipt = save_receipt(
        pending, started, before, after, exit_code, complete, places, system, store,
    )?;
    match receipt {
        Kept::Receipt(receipt) => Ok(*receipt),
        _ => bail!("there is no receipt"),
    }
}

/// The look after an install.
pub fn look_again(
    before: &Snapshot,
    places: &Places,
    system: &dyn System,
    reach: Reach,
) -> anyhow::Result<Snapshot> {
    let mut places = places.clone();
    // Only these can be compared.
    places.drives.look_at = before.files.drives.keys().cloned().collect();
    let mut after = take_within(reach, &places, system)?;
    look_at_new_tasks(before, &mut after, system);
    look_into_new_keys(before, &mut after, system);
    Ok(after)
}

/// What became of a recording that others begin and end.
#[derive(Debug, Default)]
pub enum Kept {
    Receipt(Box<Receipt>),
    #[default]
    Nothing,
    /// These folders are new, but could be from any program. So could these, which start by themselves.
    Unclear(Vec<PathBuf>, Vec<String>),
}

/// Compares the two looks and saves the receipt. Nobody waits for one from a recording that others
/// begin and end, so that has none if nothing changed.
#[allow(clippy::too_many_arguments)]
pub fn save_receipt(
    pending: &Pending,
    started: Started,
    before: Snapshot,
    after: Snapshot,
    exit_code: Option<i32>,
    complete: bool,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<Kept> {
    let (commands, about, ran) = (started.commands(), started.about(), started.ran());
    let earlier = match &started.options.add_to {
        Some(name) => Some(store.load(name)?),
        None => None,
    };
    let mut own = Own {
        names: about
            .iter()
            .flat_map(|command| names_in(command))
            .chain(started.options.name.clone())
            .chain(earlier.as_ref().map(|r| r.name.clone()))
            .filter(|name| !COMMON.contains(&name.to_lowercase().as_str()))
            .collect(),
        folders: earlier
            .as_ref()
            .map(|r| r.changes.own_folders(places))
            .unwrap_or_default(),
    };
    if about.iter().any(|line| extensions::is_in(line)) {
        own.folders
            .extend(extensions::new_ones(&before, &after, places));
    }
    let changes = compare(&before, &after, &own, places);
    let new = control::since(&before, &after, started.started_ms, system);
    let (mut signs, starts) = (new.signs, new.unclear);
    let is_other = |mark: &String| *mark != trust::mark(store);
    if started.trusted.as_ref().is_some_and(is_other) {
        signs.push(control::trust_changed());
        signs.sort();
    }
    if started.open.is_some() && changes.is_nothing() && signs.is_empty() {
        pending.discard()?;
        let unclear = changes.unclear(&after, places);
        return Ok(match unclear.is_empty() && starts.is_empty() {
            true => Kept::Nothing,
            false => Kept::Unclear(unclear, starts),
        });
    }

    // Only files that this receipt hasn't seen before still have their original text.
    let known = |path: &PathBuf| {
        let mut seen = earlier.iter().flat_map(|r| &r.changes.settings);
        seen.any(|edit| edit.path == *path)
    };
    let originals: BTreeMap<_, _> = changes
        .settings
        .iter()
        .filter(|edit| !known(&edit.path))
        .filter_map(|edit| Some((edit.path.clone(), before.settings.get(&edit.path)?.clone())))
        .collect();

    let receipt = if let Some(mut receipt) = earlier {
        let mut first = BTreeMap::new();
        for edit in &receipt.changes.settings {
            if let Some(text) = store.original(&receipt.name, &edit.path)? {
                first.insert(edit.path.clone(), text);
            }
            // The backup is older than this. You may have added something since then.
            if let Some(text) = before.settings.get(&edit.path)
                && !after.settings.contains_key(&edit.path)
            {
                store.keep_copy(&receipt.name, &edit.path, text)?;
            }
        }
        receipt.changes.merge(changes, &first, &before, &after);
        receipt.commands.extend(commands);
        receipt.ran.extend(ran);
        for sign in signs {
            if !receipt.signs.iter().any(|known| known.is_same(&sign)) {
                receipt.signs.push(sign);
            }
        }
        // Only the first few are shown.
        receipt.signs = control::tidy(receipt.signs);
        for start in starts {
            if !receipt.unclear.contains(&start) {
                receipt.unclear.push(start);
            }
        }
        receipt.finished_ms = after.taken_ms;
        receipt.exit_code = exit_code;
        receipt.complete &= complete;
        receipt.recordings.push(started.recording);
        let names = known_names(&receipt);
        receipt.changes.check_items(names, places);
        receipt
    } else {
        let name = match started.options.name {
            Some(name) => name,
            // Claude gets to know the name, so the installer has no say in it.
            None if started.open.as_ref().is_some_and(|open| open.by.is_some()) => {
                name_from(&changes, &about, &[])
            }
            None => ask_name(&suggest_name(&changes, &about))?,
        };
        Receipt {
            format: FORMAT,
            name: store.free_name(&name),
            by: started.open.and_then(|open| open.by),
            commands,
            started_ms: started.started_ms,
            finished_ms: after.taken_ms,
            exit_code,
            complete,
            recordings: vec![started.recording],
            ran,
            signs,
            unclear: starts,
            trusted: 0,
            changes,
        }
    };
    store.save(&receipt, &originals)?;
    pending.discard()?;
    Ok(Kept::Receipt(Box::new(receipt)))
}

/// What a recording would do, without an install and without saving anything of it.
pub fn time_each_step(places: &Places, system: &dyn System) -> anyhow::Result<String> {
    let mut text = String::new();
    let mut last = Instant::now();
    let mut note = |what: &str, much: String| {
        text += &format!("{what:<9} {:>6.2}s  {much}\n", last.elapsed().as_secs_f32());
        last = Instant::now();
    };
    let files = list_files(places);
    let (items, unread) = (files.entries.len(), files.unreadable.len());
    let (disks, slow) = (files.drives.len(), files.too_slow.len());
    note(
        "files",
        format!("{items} items, {unread} unreadable, {disks} disks, {slow} too slow"),
    );
    let state = system.read()?;
    note("system", format!("{} items", state.items.len()));
    let before = Snapshot {
        files,
        system: state,
        ..Snapshot::default()
    };
    let bytes = before.to_bytes()?;
    note("pack", format!("{} MB", bytes.len() / 1_000_000));
    let before = Snapshot::from_bytes(&bytes)?;
    note("unpack", String::new());
    drop(bytes);
    let after = take(places, system)?;
    note("look", "the whole second one".into());
    let changes = compare(&before, &after, &Own::default(), places);
    note("compare", format!("{} changes", changes.unsure.len()));
    let receipt = Receipt {
        format: FORMAT,
        name: APP.into(),
        by: None,
        commands: Vec::new(),
        started_ms: 0,
        finished_ms: 0,
        exit_code: None,
        complete: true,
        recordings: Vec::new(),
        ran: Vec::new(),
        signs: Vec::new(),
        unclear: Vec::new(),
        trusted: 0,
        changes,
    };
    let plan = plan(&receipt, &after, &[], places, &[]);
    note("plan", format!("{} steps for a removal", plan.steps.len()));
    drop((before, after));
    note("tidy up", String::new());
    Ok(text)
}

static INSTALLING: AtomicBool = AtomicBool::new(false);
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Ctrl+C goes to the installer and to us, and we may hear of it last. If we took that for a new one,
/// it would end us without a receipt. So if an installer failed, this gives the news a moment.
fn listen_for_ctrl_c(failed: bool, heard: &AtomicBool) {
    const A_MOMENT: Duration = Duration::from_secs(1);
    let begin = Instant::now();
    while failed && !heard.load(SeqCst) && begin.elapsed() < A_MOMENT {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Ctrl+C reaches the installer too. We stay alive to write down what it did until then.
fn run_installer(installer: &mut Command, will_ask: bool) -> std::io::Result<ExitStatus> {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Without this, Ctrl+C ends us as well, and `finish` can still save the receipt.
        let _ = ctrlc::set_handler(|| {
            if !INSTALLING.load(SeqCst) {
                std::process::exit(130);
            }
            INTERRUPTED.store(true, SeqCst);
        });
    });
    INSTALLING.store(true, SeqCst);
    #[cfg(windows)]
    let group = crate::group::Group::new();
    let status = installer.status();
    listen_for_ctrl_c(status.as_ref().is_ok_and(|s| !s.success()), &INTERRUPTED);
    #[cfg(windows)]
    if let (Some(group), true, false) = (group, status.is_ok(), will_ask)
        && !group.wait_for_the_rest("install", || INTERRUPTED.load(SeqCst))
    {
        eprintln!("{APP}: they are still running, so this may not be everything.");
    }
    #[cfg(not(windows))]
    let _ = will_ask;
    INSTALLING.store(false, SeqCst);
    status
}

fn prepare(cmd: &CommandLine, opts: &Options) -> anyhow::Result<Command> {
    let mut command = match cmd {
        CommandLine::Direct(args) => {
            let (program, rest) = args.split_first().context("no command given")?;
            // On Windows this also finds commands such as npm, which is really npm.cmd.
            let mut command = Command::new(find(program)?);
            command.args(rest);
            command
        }
        CommandLine::Shell(line) => in_shell(line, opts.shell.as_deref())?,
    };
    // PowerShell 7 sets this for its own modules. With it, the older PowerShell that comes with
    // Windows can't load its basic ones. Without it, that one finds them by itself.
    let program = Path::new(command.get_program()).file_stem();
    if program.is_some_and(|name| name.eq_ignore_ascii_case("powershell")) {
        command.env_remove("PSModulePath");
    }
    if opts.json {
        command.stdout(Stdio::from(stderr()));
    }
    Ok(command)
}

/// Looks on the PATH only. Windows by itself would also look next to our own program.
fn find(program: &str) -> anyhow::Result<PathBuf> {
    which::which(program).with_context(|| format!("can't find \"{program}\""))
}

fn in_shell(line: &str, shell: Option<&str>) -> anyhow::Result<Command> {
    let usual = if cfg!(windows) {
        "powershell".into()
    } else {
        std::env::var("SHELL").unwrap_or_else(|_| "sh".into())
    };
    let shell = shell.unwrap_or(&usual);
    let stem = Path::new(shell)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let is_from_windows = cfg!(windows) && ["powershell", "cmd"].contains(&stem.as_str());
    let mut command = Command::new(if is_from_windows && !shell.contains(['\\', '/']) {
        system_program(&stem)
    } else {
        find(shell)?
    });
    match stem.as_str() {
        "powershell" | "pwsh" => {
            command.args(["-NoProfile", "-Command", line]);
        }
        #[cfg(windows)]
        "cmd" => {
            use std::os::windows::process::CommandExt;
            command.raw_arg(format!("/d /s /c \"{line}\""));
        }
        _ => {
            command.args(["-c", line]);
        }
    }
    Ok(command)
}

/// In `run curl x | sh`, the outer shell pipes *us* into `sh`, so only the download is recorded.
fn warn_about_pipes(cmd: &CommandLine) {
    if let CommandLine::Direct(args) = cmd
        && let Some(program) = args.first()
        && ["curl", "curl.exe", "wget", "wget.exe"].contains(&program.as_str())
        && !stdout().is_terminal()
    {
        eprintln!(
            "{APP}: only {program} will be recorded, not what comes after the |. \
             To record the install, put the whole command in quotes:\n  \
             {APP} run \"{program} ... | sh\""
        );
    }
}

fn ask_name(suggested: &str) -> anyhow::Result<String> {
    if !stdin().is_terminal() || !stderr().is_terminal() {
        return Ok(suggested.to_string());
    }
    let shown = crate::report::clean(suggested);
    loop {
        eprint!("Name for this receipt [{shown}]: ");
        match typed::line().trim() {
            "" => return Ok(suggested.to_string()),
            name => match check_name(name) {
                Ok(()) => return Ok(name.to_string()),
                Err(error) => eprintln!("{}", crate::report::error(&error)),
            },
        }
    }
}

/// Programs that install other things. Their own names say nothing about what is installed.
const RUNNERS: &[&str] = &[
    "npm", "npx", "pnpm", "yarn", "bun", "bunx", "deno", "node", "pip", "pip3", "pipx", "uv",
    "uvx", "python", "python3", "py", "cargo", "go", "gem", "ruby", "brew", "winget", "choco",
    "scoop", "apt", "dnf", "yum", "zypper", "pacman", "snap", "flatpak", "sudo", "doas", "env",
    "curl", "wget", "irm", "iwr", "iex", "msiexec", "start", "cp", "git", "ln", "mv", "rsync",
    "source", "tee", "unzip",
];
/// Words that say nothing about which tool it is, or that also name folders of other programs.
/// A name on this list can never make another program's files count as part of an install.
pub const COMMON: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "cmd",
    "powershell",
    "pwsh",
    "ps1",
    "exe",
    "msi",
    "pkg",
    "dmg",
    "deb",
    "rpm",
    "zip",
    "tar",
    "gz",
    "xz",
    "com",
    "org",
    "net",
    "dev",
    "io",
    "www",
    "raw",
    "api",
    "cdn",
    "dl",
    "aka",
    "ms",
    "github",
    "githubusercontent",
    "gitlab",
    "clone",
    "install",
    "installer",
    "setup",
    "get",
    "download",
    "downloads",
    "release",
    "releases",
    "latest",
    "stable",
    "main",
    "master",
    "head",
    "blob",
    "refs",
    "heads",
    "tags",
    "add",
    "global",
    "user",
    "users",
    "package",
    "packages",
    "script",
    "scripts",
    "src",
    "source",
    "code",
    "bin",
    "lib",
    "opt",
    "usr",
    "etc",
    "var",
    "tmp",
    "temp",
    "home",
    "share",
    "local",
    "roaming",
    "appdata",
    "library",
    "config",
    "cache",
    "caches",
    "logs",
    "data",
    "files",
    "program",
    "programs",
    "windows",
    "linux",
    "macos",
    "darwin",
    "win32",
    "win64",
    "x64",
    "x86",
    "amd64",
    "arm64",
    "aarch64",
    "google",
    "chrome",
    "microsoft",
    "edge",
    "mozilla",
    "firefox",
    "apple",
    "safari",
    "now",
    "and",
    "the",
    "for",
    "all",
    "new",
    "tool",
    "tools",
    "plugin",
    "plugins",
    "component",
    "components",
    "toolchain",
    "upgrade",
    "update",
    "reinstall",
    "import",
    "pull",
    "run",
    "link",
    "lts",
    "node_modules",
    "modules",
    "extensions",
    "default",
    "system",
];

/// All that a receipt knows of the install's names.
pub fn known_names(receipt: &Receipt) -> Vec<String> {
    let mut names: Vec<String> = receipt.commands.iter().flat_map(|c| names_in(c)).collect();
    names.push(receipt.name.clone());
    names
}

/// The same names, but nothing that is only a part of one: `claude-code` isn't `claude`.
pub fn whole_names(receipt: &Receipt) -> Vec<String> {
    let mut names = vec![receipt.name.clone()];
    for word in receipt.commands.iter().flat_map(|line| words_in(line)) {
        let part = useful_part(&word);
        let mut pieces = part.split('/');
        if word.contains("://")
            && let [only] = &telling(pieces.next().unwrap_or_default())[..]
        {
            names.push(only.clone());
        }
        names.extend(pieces.filter_map(whole_name));
    }
    for item in &receipt.changes.items_added {
        let says = match item.kind {
            ItemKind::InstalledProgram => vec![item.program_name(), last_part(&item.id)],
            ItemKind::Package => item.id.split(':').skip(1).collect(),
            _ => continue,
        };
        names.extend(says.into_iter().filter_map(whole_name));
    }
    names
}

/// Words in a command, as it is in the receipt, that identify the tool, such as `nvm`.
pub fn names_in(command: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for word in words_in(command) {
        for name in telling(&useful_part(&word)) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The parts of a word that can tell one tool from another.
fn telling(word: &str) -> Vec<String> {
    let parts = word.split(|c: char| !c.is_alphanumeric());
    let parts = parts.map(str::to_lowercase).filter(|name| {
        let version = name.trim_start_matches('v');
        let is_version = version.starts_with(|c: char| c.is_ascii_digit());
        name.chars().count() > 1 && !is_version && !COMMON.contains(&name.as_str())
    });
    parts.collect()
}

/// All words but the program that installs, and its options.
fn words_in(command: &str) -> Vec<String> {
    let mut all = Vec::new();
    for part in command.replace(HIDDEN, "").split(['|', ';', '&']) {
        let words = part.split_whitespace();
        let words: Vec<&str> = words
            .map(|w| w.trim_matches(['"', '\'', '(', ')']))
            .collect();
        let words = extensions::without_editor(&words).iter().copied();
        let mut words = words.peekable();
        while words
            .next_if(|w| RUNNERS.contains(w) || *w == "apt-get")
            .is_some()
        {}
        let words = words.filter(|w| !w.starts_with('-') && !w.contains('='));
        all.extend(words.map(str::to_string));
    }
    all
}

/// The end of a file path, or a web address without its ending: `C:\me\foo.exe` gives `foo.exe`,
/// and `https://sh.rustup.rs/x` gives `sh.rustup/x`.
fn useful_part(word: &str) -> String {
    if let Some((_, address)) = word.split_once("://") {
        let (host, rest) = address.split_once('/').unwrap_or((address, ""));
        let host = host.rsplit_once('.').map_or(host, |(name, _)| name);
        return format!("{host}/{rest}");
    }
    if word.contains('\\') || word.starts_with(['/', '~', '.']) {
        return word
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_string();
    }
    word.to_string()
}

pub fn suggest_name(changes: &Changes, commands: &[String]) -> String {
    let programs = changes
        .items_added
        .iter()
        .filter(|i| i.kind == ItemKind::InstalledProgram);
    let mut names: Vec<String> = programs.map(|i| simple_name(i.program_name())).collect();
    names.extend(folder_names(changes));
    name_from(changes, commands, &names)
}

/// The names of new folders, the largest one first.
fn folder_names(changes: &Changes) -> Vec<String> {
    let elsewhere = &changes.elsewhere.folders;
    let mut trees: Vec<_> = changes.added.iter().chain(elsewhere).collect();
    trees.sort_by_key(|t| std::cmp::Reverse(t.bytes));
    trees
        .iter()
        .filter_map(|t| t.root.file_name())
        .map(|name| simple_name(&name.to_string_lossy()))
        .filter(|name| check_name(name).is_ok() && !COMMON.contains(&name.as_str()))
        .collect()
}

/// `others` are only taken if no word of the commands is the name of a new folder.
fn name_from(changes: &Changes, commands: &[String], others: &[String]) -> String {
    if commands.iter().all(|line| line.is_empty())
        && let Some(name) = changes
            .settings
            .iter()
            .find_map(|edit| edit.path.file_name())
    {
        // Only a settings file was edited, so that is what this is about.
        return simple_name(&name.to_string_lossy());
    }
    let extension = commands.iter().find_map(|line| extensions::name_in(line));
    if let Some(name) = extension.map(simple_name)
        && check_name(&name).is_ok()
    {
        return name;
    }
    let folders = folder_names(changes);
    let words: Vec<String> = commands.iter().flat_map(|line| names_in(line)).collect();
    let both = words.iter().find(|w| folders.contains(w));
    both.into_iter()
        .chain(others)
        .chain(&words)
        .find(|name| check_name(name).is_ok())
        .cloned()
        .unwrap_or_else(|| "install".into())
}

fn simple_name(text: &str) -> String {
    let text = text.to_lowercase();
    let text = text.strip_suffix(".exe").unwrap_or(&text);
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words.join("-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::AddedTree;
    use crate::receipt::check_name;
    use crate::snapshot::{Entry, Kind};

    fn shell(line: &str) -> CommandLine {
        CommandLine::Shell(line.into())
    }

    #[test]
    fn ctrl_c_counts_even_if_the_installer_is_gone_before_we_hear_of_it() {
        let heard = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                heard.store(true, SeqCst);
            });
            listen_for_ctrl_c(true, &heard);
            assert!(heard.load(SeqCst));
        });
    }

    #[test]
    fn an_install_without_ctrl_c_goes_on_soon() {
        let heard = AtomicBool::new(false);
        let begin = Instant::now();
        listen_for_ctrl_c(false, &heard);
        assert!(begin.elapsed() < Duration::from_millis(500));
        // This one failed by itself.
        listen_for_ctrl_c(true, &heard);
        assert!(begin.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn only_a_single_argument_with_a_space_is_a_shell_command() {
        let parse = |args: &[&str]| parse(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(parse(&["curl x | sh"]), shell("curl x | sh"));
        assert_eq!(
            parse(&["setup.exe"]),
            CommandLine::Direct(vec!["setup.exe".into()])
        );
        assert_eq!(
            parse(&["npm", "a b"]),
            CommandLine::Direct(vec!["npm".into(), "a b".into()])
        );
    }

    #[test]
    fn finds_the_tools_name_in_the_command() {
        for (line, names) in [
            (
                "curl -o- https://raw.githubusercontent.com/nvm-sh/nvm/v0.40.1/install.sh | bash",
                &["nvm"][..],
            ),
            (
                "curl --proto '=https' -sSf https://sh.rustup.rs | sh",
                &["rustup"],
            ),
            (
                "curl -LsSf https://astral.sh/uv/install.sh | sh",
                &["astral", "uv"],
            ),
            ("irm bun.sh/install.ps1 | iex", &["bun"]),
            ("npm install -g typescript", &["typescript"]),
            ("winget install --id Python.Python.3.12 -e", &["python"]),
            (r"C:\Users\sam\Downloads\FooSetup-x64.exe /S", &["foosetup"]),
            ("sudo apt-get install -y ripgrep", &["ripgrep"]),
            ("mv jq /usr/local/bin/", &["jq"]),
            (
                "git clone https://github.com/pyenv/pyenv ~/.pyenv",
                &["pyenv"],
            ),
        ] {
            assert_eq!(names_in(line), names, "{line}");
        }
    }

    #[test]
    fn a_download_from_a_browser_maker_does_not_claim_browser_folders() {
        for line in [
            "curl https://dl.google.com/go/go1.22.tar.gz",
            "irm https://aka.ms/microsoft-edge/chrome/firefox | iex",
            r"C:\Users\local\AppData\Local\Temp\setup.exe",
        ] {
            for name in names_in(line) {
                assert!(
                    ![
                        "google",
                        "chrome",
                        "microsoft",
                        "edge",
                        "firefox",
                        "local",
                        "appdata",
                        "temp"
                    ]
                    .contains(&name.as_str()),
                    "{line}: {name}"
                );
            }
        }
    }

    fn added(root: &str, bytes: u64) -> AddedTree {
        let entry = Entry {
            kind: Kind::Dir,
            size: 0,
            modified_ms: 0,
        };
        AddedTree {
            root: root.into(),
            entries: vec![(root.into(), entry)],
            bytes,
        }
    }

    #[test]
    fn suggests_a_usable_name() {
        let changes = |trees| Changes {
            added: trees,
            ..Changes::default()
        };
        for (trees, line, name) in [
            (
                vec![added("h/.cache-x", 9), added("h/.nvm", 1)],
                "curl https://x.com/nvm/install.sh | sh",
                "nvm",
            ),
            (
                vec![added("h/.demo", 1), added("h/.big", 5)],
                "./install.sh now",
                "big",
            ),
            (
                vec![added("p/Foo Bar.exe", 1)],
                "./install.sh now",
                "foo-bar",
            ),
            (vec![], "curl https://sh.rustup.rs | sh", "rustup"),
            (vec![added("h/..", 1)], "./install.sh now", "install"),
            (vec![], "sh -c x", "install"),
        ] {
            let suggested = suggest_name(&changes(trees), &[line.into()]);
            assert_eq!(suggested, name, "{line}");
            assert!(check_name(&suggested).is_ok());
        }
    }
}

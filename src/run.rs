//! Records an install: look at the computer, run the installer, look again.
use crate::changes::{Changes, Own, Snapshot, compare, now_ms, take};
use crate::changes::{look_at_new_tasks, look_into_keys, look_into_new_keys};
use crate::places::{APP, Places};
use crate::receipt::{FORMAT, Receipt, Store, check_name};
use crate::secrets::{HIDDEN, hide, hide_args};
use crate::system::{AS_ADMIN, ItemKind, System, needs_elevation, system_program};
use crate::typed;
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{IsTerminal, stderr, stdin, stdout};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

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

    fn text(&self) -> String {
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

/// What has to survive a crash, next to the first snapshot.
#[derive(Serialize, Deserialize)]
struct Started {
    /// Tells this recording from any other, also later in its receipt. An unfinished record from
    /// before this existed gets a new number each time, so it is never taken for a saved one.
    #[serde(default = "random_number")]
    recording: u64,
    command: CommandLine,
    options: Options,
    started_ms: i64,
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

/// Completes a recording that was cut off, for example by a restart.
pub fn finish(places: &Places, system: &dyn System, store: &Store) -> anyhow::Result<Receipt> {
    let pending = Pending::lock(store)?;
    if let Some(receipt) = pending.discard_if_saved(store)? {
        eprintln!("{APP}: this install was already saved.");
        return Ok(receipt);
    }
    let (started, before) = pending.load()?;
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

/// Whether a recording was cut off and is waiting for `finish`.
pub fn is_unfinished(store: &Store) -> bool {
    store.dir.join("pending").exists()
        && Pending::lock(store).is_ok_and(|pending| {
            // If this fails the record is still there, and `finish` will say what is wrong.
            let _ = pending.discard_if_saved(store);
            pending.exists()
        })
}

#[allow(clippy::too_many_arguments)]
fn conclude(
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
    let mut after = take(places, system)?;
    look_at_new_tasks(&before, &mut after, system);
    look_into_new_keys(&before, &mut after, system);
    let earlier = match &started.options.add_to {
        Some(name) => Some(store.load(name)?),
        None => None,
    };
    let own = Own {
        names: tool_names(&started.command)
            .into_iter()
            .chain(started.options.name.clone())
            .chain(earlier.as_ref().map(|r| r.name.clone()))
            .filter(|name| !COMMON.contains(&name.to_lowercase().as_str()))
            .collect(),
        folders: earlier
            .as_ref()
            .map(|r| r.changes.own_folders(places))
            .unwrap_or_default(),
    };
    let changes = compare(&before, &after, &own, places);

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

    let command = started.command.text();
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
        receipt.commands.push(command);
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
            None => ask_name(&suggest_name(&changes, &started.command))?,
        };
        Receipt {
            format: FORMAT,
            name: store.free_name(&name),
            commands: vec![command],
            started_ms: started.started_ms,
            finished_ms: after.taken_ms,
            exit_code,
            complete,
            recordings: vec![started.recording],
            changes,
        }
    };
    store.save(&receipt, &originals)?;
    pending.discard()?;
    Ok(receipt)
}

/// The first snapshot, kept on disk until the receipt is saved. One recording at a time.
struct Pending<'a> {
    store: &'a Store,
    dir: PathBuf,
    _lock: File,
}

impl Pending<'_> {
    fn lock(store: &Store) -> anyhow::Result<Pending<'_>> {
        let lock = store.hold()?.open_or_create("recording.lock")?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => bail!("another install is still being recorded"),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        Ok(Pending {
            store,
            dir: store.dir.join("pending"),
            _lock: lock,
        })
    }

    fn exists(&self) -> bool {
        self.dir.join("before").exists()
    }

    fn save(&self, started: &Started, before: &Snapshot) -> anyhow::Result<()> {
        let folder = self.store.hold()?.folder("pending")?;
        folder.write_whole("started.json", &serde_json::to_vec(started)?)?;
        folder.write_whole("before", &postcard::to_stdvec(before)?)
    }

    fn load(&self) -> anyhow::Result<(Started, Snapshot)> {
        if !self.exists() {
            bail!("there is no unfinished install");
        }
        let read = || -> anyhow::Result<_> {
            let started = self.started()?;
            let before = postcard::from_bytes(&fs::read(self.dir.join("before"))?)?;
            Ok((started, before))
        };
        read().with_context(|| {
            format!("the unfinished record is damaged. Throw it away with: {APP} finish --discard")
        })
    }

    fn started(&self) -> anyhow::Result<Started> {
        let text = fs::read(self.dir.join("started.json"))?;
        Ok(serde_json::from_slice(&text)?)
    }

    /// If we were stopped after saving the receipt, all that is left to do is to throw this away.
    /// Saving it again would count the same changes twice, and a removal would then also take out
    /// your own line or PATH entry that looks the same. Returns that receipt.
    fn discard_if_saved(&self, store: &Store) -> anyhow::Result<Option<Receipt>> {
        if !self.exists() {
            return Ok(None);
        }
        // What can't be read proves nothing, so then this still has to be finished.
        let Ok(started) = self.started() else {
            return Ok(None);
        };
        let names = store.names()?;
        let mut receipts = names.iter().filter_map(|name| store.load(name).ok());
        let saved = receipts.find(|r| r.recordings.contains(&started.recording));
        if saved.is_some() {
            self.discard()?;
        }
        Ok(saved)
    }

    fn discard(&self) -> anyhow::Result<()> {
        let data = self.store.hold()?;
        let folder = data.folder("pending")?;
        for name in ["before", "started.json"] {
            if folder.has(name) {
                folder.remove_file(name)?;
            }
        }
        drop(folder);
        // Fails if something else is in there, which is fine.
        let _ = data.remove_folder("pending");
        Ok(())
    }
}

static INSTALLING: AtomicBool = AtomicBool::new(false);
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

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
    "curl", "wget", "irm", "iwr", "iex", "msiexec", "start",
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
    "node_modules",
    "modules",
    "extensions",
    "default",
    "system",
];

fn tool_names(cmd: &CommandLine) -> Vec<String> {
    names_in(&cmd.text())
}

/// All that a receipt knows of the install's names.
pub fn known_names(receipt: &Receipt) -> Vec<String> {
    let mut names: Vec<String> = receipt.commands.iter().flat_map(|c| names_in(c)).collect();
    names.push(receipt.name.clone());
    names
}

/// Words in a command, as it is in the receipt, that identify the tool, such as `nvm`.
pub fn names_in(command: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for part in command.replace(HIDDEN, "").split(['|', ';', '&']) {
        let mut words = part
            .split_whitespace()
            .map(|w| w.trim_matches(['"', '\'', '(', ')']))
            .peekable();
        while words
            .next_if(|w| RUNNERS.contains(w) || *w == "apt-get")
            .is_some()
        {}
        for word in words.filter(|w| !w.starts_with('-') && !w.contains('=')) {
            for name in useful_part(word).split(|c: char| !c.is_alphanumeric()) {
                let name = name.to_lowercase();
                let version = name
                    .trim_start_matches('v')
                    .starts_with(|c: char| c.is_ascii_digit());
                if name.chars().count() > 1
                    && !version
                    && !COMMON.contains(&name.as_str())
                    && !names.contains(&name)
                {
                    names.push(name);
                }
            }
        }
    }
    names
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

pub fn suggest_name(changes: &Changes, cmd: &CommandLine) -> String {
    let mut trees: Vec<_> = changes.added.iter().collect();
    trees.sort_by_key(|t| std::cmp::Reverse(t.bytes));
    let folders: Vec<String> = trees
        .iter()
        .filter_map(|t| t.root.file_name())
        .map(|name| simple_name(&name.to_string_lossy()))
        .filter(|name| check_name(name).is_ok() && !COMMON.contains(&name.as_str()))
        .collect();
    let words = tool_names(cmd);
    let programs = changes
        .items_added
        .iter()
        .filter(|i| i.kind == ItemKind::InstalledProgram);
    let programs: Vec<String> = programs.map(|i| simple_name(i.program_name())).collect();

    let both = words.iter().find(|w| folders.contains(w));
    both.into_iter()
        .chain(&programs)
        .chain(&folders)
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
        ] {
            assert_eq!(tool_names(&shell(line)), names, "{line}");
        }
    }

    #[test]
    fn a_download_from_a_browser_maker_does_not_claim_browser_folders() {
        for line in [
            "curl https://dl.google.com/go/go1.22.tar.gz",
            "irm https://aka.ms/microsoft-edge/chrome/firefox | iex",
            r"C:\Users\local\AppData\Local\Temp\setup.exe",
        ] {
            for name in tool_names(&shell(line)) {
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
            let suggested = suggest_name(&changes(trees), &shell(line));
            assert_eq!(suggested, name, "{line}");
            assert!(check_name(&suggested).is_ok());
        }
    }
}

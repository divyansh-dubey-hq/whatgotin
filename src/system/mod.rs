//! PATH, services, installed programs and other settings that aren't plain files.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

pub mod accounts;
pub mod cron;
mod defender;
mod fake;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod signature;
pub mod sudo;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub use defender::{Protection, still_so, time_in_words};
pub use fake::{FakePackage, FakeSystem};
#[cfg(target_os = "linux")]
pub use linux::{RealSystem, drives};
#[cfg(target_os = "macos")]
pub use macos::{RealSystem, drives};
#[cfg(windows)]
pub use windows::{RealSystem, drives, number_of_disk, program_folders};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Scope {
    User,
    Machine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ItemKind {
    EnvVar(Scope),
    Service,
    ScheduledTask,
    Startup,
    InstalledProgram,
    RegistryKey,
    Package,
    /// Someone who can sign in. The value says if that is an administrator.
    Account,
}

/// Whose signature a program has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signature {
    By(String),
    /// It has none.
    Nobody,
    /// It has one, but this computer doesn't accept it. The file could have been changed later, or
    /// someone made the signature up.
    Doubtful,
    /// This system has no signatures that we could look at, or the file can't be read.
    Unknown,
}

/// The scheduled tasks of Windows by name, and the commands of each.
pub type Commands = BTreeMap<String, BTreeSet<String>>;

/// The value of something that is there but couldn't be read.
pub const UNKNOWN: &str = "\u{fffd}";

/// For an installed program, `value` has its name, its uninstall command and, if Windows knows it,
/// its folder, each on a line. For a Windows service, and a new scheduled task in a receipt, it is
/// the program it runs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SystemItem {
    pub kind: ItemKind,
    pub id: String,
    pub value: String,
}

impl SystemItem {
    pub fn program_name(&self) -> &str {
        let name = self.value.lines().next();
        name.filter(|n| *n != UNKNOWN).unwrap_or(&self.id)
    }

    pub fn uninstall_command(&self) -> Option<String> {
        let command = self.value.lines().nth(1)?.trim();
        (self.kind == ItemKind::InstalledProgram && !command.is_empty())
            .then(|| command.to_string())
    }

    /// The folder of an installed program.
    pub fn program_folder(&self) -> Option<&str> {
        let folder = self.value.lines().nth(2)?.trim();
        (self.kind == ItemKind::InstalledProgram && !folder.is_empty()).then_some(folder)
    }

    pub fn starts_by_itself(&self) -> bool {
        [
            ItemKind::Service,
            ItemKind::ScheduledTask,
            ItemKind::Startup,
        ]
        .contains(&self.kind)
    }

    /// Its command is in its name, and goes to a shell.
    pub fn is_of_cron(&self) -> bool {
        self.kind == ItemKind::ScheduledTask && cron::line_of(&self.id).is_some()
    }

    /// Whether changing this affects everyone who uses the computer.
    pub fn needs_admin(&self) -> bool {
        match self.kind {
            ItemKind::EnvVar(scope) => scope == Scope::Machine,
            ItemKind::Account => true,
            ItemKind::Service => !self.id.starts_with("user:"),
            ItemKind::ScheduledTask => cron::line_of(&self.id).is_some_and(|(_, of_root)| of_root),
            ItemKind::Package => !self.id.starts_with("brew:") && !self.id.starts_with("cask:"),
            _ => self.id.to_uppercase().starts_with("HKLM") || self.id.starts_with("/Library"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SystemState {
    pub path: Vec<(Scope, String)>,
    pub items: BTreeSet<SystemItem>,
    /// Kinds that couldn't be listed. `EnvVar` also stands for the PATH.
    #[serde(default)]
    pub unread: BTreeSet<ItemKind>,
}

impl SystemState {
    /// Whether this look would have found the item, had it been there. Older versions didn't look at
    /// apps from the Microsoft Store or at accounts, and each computer has some.
    pub fn looked_for(&self, item: &SystemItem) -> bool {
        let is_store_app = |item: &SystemItem| item.id.starts_with(STORE);
        let is_account = |item: &SystemItem| item.kind == ItemKind::Account;
        [&is_store_app as &dyn Fn(&SystemItem) -> bool, &is_account]
            .iter()
            .all(|is_one| !is_one(item) || self.items.iter().any(is_one))
    }
}

/// Another program needs this package, so the package manager refused to remove it.
#[derive(Debug)]
pub struct StillNeeded(pub String);

impl std::fmt::Display for StillNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "another program still needs it ({})", self.0)
    }
}

impl std::error::Error for StillNeeded {}

pub trait System: Sync {
    fn read(&self) -> anyhow::Result<SystemState>;
    fn is_admin(&self) -> bool;
    fn remove_path_entry(&mut self, scope: Scope, entry: &str) -> anyhow::Result<()>;
    /// Adds a folder at the end of your own PATH.
    fn add_path_entry(&mut self, entry: &str) -> anyhow::Result<()>;
    /// Saves what it removes in `backup_dir` first. For a registry key, the value lists the keys in
    /// it that may go with it.
    fn remove_item(&mut self, item: &SystemItem, backup_dir: &Path) -> anyhow::Result<()>;
    /// The file that an uninstall command starts, if it is there. The command may only say
    /// `MsiExec.exe`.
    fn find_uninstaller(&self, _program: &str) -> Option<PathBuf> {
        None
    }
    /// Whether only an administrator could have put this program where it is.
    fn is_from_an_admin(&self, _program: &Path) -> bool {
        false
    }
    /// `command` must come from this computer's own records, never from a receipt, and have the
    /// full path of the program.
    fn run_uninstaller(&mut self, command: &str) -> anyhow::Result<i32>;
    /// All keys in a registry key, however deep. `read` has only the upper ones.
    fn keys_inside(&self, key: &str) -> anyhow::Result<Vec<String>> {
        let items = self.read()?.items.into_iter();
        let keys = items.filter(|item| item.kind == ItemKind::RegistryKey);
        let inside = keys.map(|item| item.id).filter(|id| is_in_key(id, key));
        Ok(inside.collect())
    }
    /// The program that a scheduled task runs. Windows leaves that out of its list, and takes a
    /// moment for each.
    fn task_program(&self, _task: &SystemItem) -> Option<String> {
        None
    }
    /// Files, or whole folders, that this needs for as long as it is installed.
    fn package_files(&self, _item: &SystemItem) -> Vec<PathBuf> {
        Vec::new()
    }
    /// What all scheduled tasks run. `None` if we couldn't find out. Only for Windows: a job of cron has
    /// its command in its name.
    fn commands_of_tasks(&self) -> Option<Commands> {
        Some(Commands::new())
    }
    /// The program behind each service that is only a part of another one, by the name of the service.
    fn commands_of_services(&self, _state: &SystemState) -> Commands {
        Commands::new()
    }
    /// Names of accounts that are no news: yours, and the one that every system has.
    fn you(&self) -> Vec<String> {
        Vec::new()
    }
    /// All that starts without anyone asking for it. The value is the whole command, as far as the system
    /// says it.
    fn starts(&self, state: &SystemState, tasks: &Commands) -> Vec<SystemItem> {
        with_commands(state, tasks)
    }
    fn signature(&self, _program: &Path) -> Signature {
        Signature::Unknown
    }
    /// What happened to the virus scanner of the system in the last so many milliseconds. `None` if we
    /// couldn't find out.
    fn protection(&self, _within_ms: i64) -> Option<Vec<Protection>> {
        Some(Vec::new())
    }
    /// Settings files that the package manager still keeps track of after removing the package.
    fn package_settings(&self, _item: &SystemItem) -> Vec<PathBuf> {
        Vec::new()
    }
}

pub fn this_computer() -> Box<dyn System> {
    #[cfg(debug_assertions)]
    if let Some(dir) = crate::places::test_root() {
        return Box::new(FakeSystem::new(dir.join("system.json")));
    }
    Box::new(RealSystem)
}

/// Removes one entry from a PATH, leaving every other character alone.
/// Takes the last match, because installs add to what was already there. An entry that is written
/// exactly like this one goes before one that only means the same.
pub fn without_entry(path: &str, entry: &str, separator: char) -> Option<String> {
    let mut parts: Vec<&str> = path.split(separator).collect();
    let exact = parts.iter().rposition(|p| *p == entry);
    let at = exact.or_else(|| parts.iter().rposition(|p| same_entry(p, entry)))?;
    parts.remove(at);
    Some(parts.join(&separator.to_string()))
}

/// Adds an entry at the end of a PATH, so that `without_entry` gives back exactly what was there.
pub fn with_entry(path: &str, entry: &str, separator: char) -> String {
    match path.is_empty() {
        true => entry.into(),
        false => format!("{path}{separator}{entry}"),
    }
}

/// Whether two PATH entries mean the same folder, such as `%USERPROFILE%\\bin` and `C:\\me\\bin\\`.
pub fn same_entry(a: &str, b: &str) -> bool {
    let clean = |s: &str| {
        let whole = expand(s).replace('/', "\\").to_lowercase();
        let whole = whole.trim_matches(|c: char| c == '"' || c.is_whitespace());
        whole.trim_end_matches('\\').to_string()
    };
    clean(a) == clean(b)
}

/// Fills in `%NAME%`, as Windows does.
pub fn expand(text: &str) -> String {
    let mut whole = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        let Some((name, end)) = after.split_once('%') else {
            break;
        };
        whole += before;
        rest = match variable(name) {
            Some(value) => {
                whole += &value;
                end
            }
            None => {
                whole.push('%');
                after
            }
        };
    }
    whole + rest
}

/// The ones that lead to Windows are never looked up: any program can change them.
fn variable(name: &str) -> Option<String> {
    match name.to_ascii_lowercase().as_str() {
        "systemroot" | "windir" => Some(windows_folder()),
        "systemdrive" => Some(windows_folder()[..2].into()),
        _ => std::env::var(name).ok(),
    }
}

pub fn windows_folder() -> String {
    #[cfg(windows)]
    if let Some(folder) = windows::system_folder().parent().and_then(Path::to_str)
        && folder.as_bytes().get(1) == Some(&b':')
    {
        return folder.into();
    }
    r"C:\Windows".into()
}

/// Windows itself needs these to start programs.
pub fn may_remove_path_entry(entry: &str) -> bool {
    !entry.trim().is_empty() && !is_in_windows_folder(entry)
}

pub fn is_in_windows_folder(path: &str) -> bool {
    let path = expand(path).trim().to_lowercase().replace('/', "\\");
    let path = path.trim_start_matches('"');
    let path = path.strip_prefix(r"\??\").unwrap_or(path);
    [
        &windows_folder().to_lowercase(),
        r"\systemroot",
        "system32",
        "syswow64",
    ]
    .iter()
    .filter_map(|folder| path.strip_prefix(folder))
    .any(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// Without these a computer doesn't start, or nobody can repair it.
const NEEDED_PACKAGES: &[&str] = &[
    "apt",
    "bash",
    "bsdutils",
    "coreutils",
    "dash",
    "debianutils",
    "diffutils",
    "dnf",
    "dnf5",
    "dpkg",
    "e2fsprogs",
    "filesystem",
    "findutils",
    "gcc-libs",
    "grep",
    "gzip",
    "hostname",
    "initramfs-tools",
    "libc-bin",
    "libstdc++",
    "libstdc++6",
    "libsystemd0",
    "libzypp",
    "login",
    "mount",
    "ncurses-base",
    "pacman",
    "passwd",
    "perl-base",
    "rpm",
    "sed",
    "setup",
    "shadow",
    "shadow-utils",
    "sudo",
    "sysvinit-utils",
    "tar",
    "udev",
    "yum",
    "zypper",
];
/// These come in many packages: `linux` also stands for `linux-image-6.8`.
const NEEDED_FAMILIES: &[&str] = &[
    "base",
    "glibc",
    "grub",
    "grub2",
    "init",
    "kernel",
    "libc6",
    "libgcc",
    "linux",
    "systemd",
    "util-linux",
];
/// The same for services that Linux keeps in the folder where programs add theirs.
const NEEDED_SERVICES: &[&str] = &[
    "dbus",
    "display-manager",
    "getty",
    "networkmanager",
    "ssh",
    "systemd",
];

fn is_family(name: &str, family: &str) -> bool {
    let rest = name.strip_prefix(family);
    rest.is_some_and(|r| r.is_empty() || r.starts_with(['-', '.', '@', ':']))
}

fn may_remove_service(item: &SystemItem) -> bool {
    let name = item.id.to_lowercase();
    let name = name.strip_prefix("user:").unwrap_or(&name);
    if name.ends_with(".service") {
        let short = name.strip_prefix("sshd").map(|_| "ssh").unwrap_or(name);
        return !NEEDED_SERVICES
            .iter()
            .any(|needed| is_family(short, needed));
    }
    !item.value.trim().is_empty() && item.value != UNKNOWN && !is_in_windows_folder(&item.value)
}

pub fn may_remove_item(item: &SystemItem) -> bool {
    const NEEDED: [&str; 7] = [
        "path",
        "pathext",
        "comspec",
        "windir",
        "systemroot",
        "temp",
        "tmp",
    ];
    match item.kind {
        ItemKind::InstalledProgram if item.id.starts_with(STORE) => {
            // Those of Windows itself, such as its search.
            !item.id.to_lowercase().ends_with("_cw5n1h2txyewy")
        }
        ItemKind::RegistryKey | ItemKind::InstalledProgram => may_remove_key(&item.id),
        ItemKind::EnvVar(_) => !NEEDED.contains(&item.id.to_lowercase().as_str()),
        ItemKind::Service => may_remove_service(item),
        ItemKind::ScheduledTask => !item.id.to_lowercase().starts_with(r"\microsoft\"),
        ItemKind::Startup => !item.id.contains("/com.apple."),
        // Someone's files go with it.
        ItemKind::Account => false,
        ItemKind::Package => match item.id.split_once(':') {
            Some(("brew" | "cask", _)) | None => true,
            Some((_, name)) => {
                let name = name.split(':').next().unwrap_or(name);
                !NEEDED_PACKAGES.contains(&name)
                    && !NEEDED_FAMILIES.iter().any(|family| is_family(name, family))
            }
        },
    }
}

/// What the id of an app from the Microsoft Store starts with. The rest is its name without the version,
/// so an update isn't a new app.
pub const STORE: &str = "store:";

/// The apps from the Microsoft Store, by the names of their packages, such as
/// `Demo.App_1.2.0.0_x64__cv1g1gvanyjgm`. `shell` is Windows' own PowerShell.
#[allow(dead_code)]
fn store_apps(names: &[String], shell: &Path) -> BTreeSet<SystemItem> {
    // Any program of yours can add a name to that list, and it ends up in a command.
    let is_plain = |text: &str| {
        let is_fine = |c: char| c.is_ascii_alphanumeric() || ".-".contains(c);
        !text.is_empty() && text.chars().all(is_fine)
    };
    let app = |package: &String| {
        let parts: Vec<&str> = package.split('_').collect();
        let [name, _, _, _, publisher] = parts[..] else {
            return None;
        };
        let family = format!("{name}_{publisher}");
        let command = format!(
            "\"{}\" -NoProfile -NonInteractive -Command \"Get-AppxPackage -Name '{name}' | \
             Where-Object PackageFamilyName -eq '{family}' | Remove-AppxPackage\"",
            shell.display()
        );
        (is_plain(name) && is_plain(publisher)).then(|| SystemItem {
            kind: ItemKind::InstalledProgram,
            id: format!("{STORE}{family}"),
            value: format!("{name}\n{command}"),
        })
    };
    names.iter().filter_map(app).collect()
}

/// Splits an uninstall command into the program and the rest. Windows programs often register
/// these without quotes, even when the path has spaces.
pub fn split_command(command: &str) -> (String, String) {
    let command = command.trim();
    let (program, rest) = if let Some(after) = command.strip_prefix('"') {
        after.split_once('"').unwrap_or((after, ""))
    } else if let Some(at) = command.to_ascii_lowercase().find(".exe") {
        command.split_at(at + 4)
    } else {
        command.split_once(' ').unwrap_or((command, ""))
    };
    let mut rest = rest.trim().to_string();
    // `/I` opens a repair window. `/X` is the one that uninstalls.
    if program.to_ascii_lowercase().ends_with("msiexec.exe") {
        rest = rest.replacen("/I{", "/X{", 1).replacen("/i{", "/X{", 1);
    }
    (program.to_string(), rest)
}

/// The opposite: a command that starts exactly this file.
pub fn join_command(file: &Path, rest: &str) -> Option<String> {
    let command = format!("\"{}\" {rest}", file.to_str()?);
    Some(command.trim_end().to_string())
}

/// Whether a command says exactly where its program is. Any program can change what the `%NAME%` of
/// a variable stands for.
pub fn has_whole_path(program: &str) -> bool {
    let starts_whole = matches!(
        program.as_bytes(),
        [_, b':', b'\\' | b'/', ..] | [b'\\', b'\\', ..] | [b'/', ..]
    );
    starts_whole && !program.contains('%')
}

/// The program in Windows' description of a scheduled task, in quotes.
#[allow(dead_code)]
fn program_in_task(xml: &str) -> Option<String> {
    let (_, rest) = xml.split_once("<Command>")?;
    let (program, _) = rest.split_once("</Command>")?;
    let program = plain_xml(program);
    Some(format!("\"{}\"", program.trim().trim_matches('"')))
}

fn plain_xml(text: &str) -> String {
    let text = text.replace("&quot;", "\"").replace("&apos;", "'");
    let text = text.replace("&lt;", "<").replace("&gt;", ">");
    text.replace("&amp;", "&")
}

/// All that starts by itself, one for each command. If we know no more about one, it stays as it is.
fn with_commands(state: &SystemState, tasks: &Commands) -> Vec<SystemItem> {
    let items = state.items.iter().filter(|item| item.starts_by_itself());
    let mut all = Vec::new();
    for item in items {
        let has_more = [ItemKind::ScheduledTask, ItemKind::Service].contains(&item.kind);
        let commands = tasks.get(&item.id).filter(|_| has_more);
        match commands.filter(|commands| !commands.is_empty()) {
            Some(commands) => all.extend(commands.iter().map(|command| SystemItem {
                value: command.clone(),
                ..item.clone()
            })),
            None => all.push(item.clone()),
        }
    }
    all
}

/// Reads the list of all scheduled tasks. A task can also name a part of a program that is written down in
/// the registry, by a number. `part` says which commands that can be.
#[allow(dead_code)]
fn commands_in(xml: &str, part: impl Fn(&str) -> Vec<String>) -> Commands {
    let mut all = Commands::new();
    let xml = without_data(xml);
    // Now `<` is always written as `&lt;` inside of a task. It could still have a note in it that looks
    // like the name of the next one.
    let mut tasks: Vec<(&str, String)> = Vec::new();
    for task in xml.split("<!-- \\").skip(1) {
        let (name, rest) = task.split_once(" -->").unwrap_or((task, ""));
        let is_one = ["<?xml", "<Task"]
            .iter()
            .any(|start| rest.trim_start().starts_with(start));
        match tasks.last_mut().filter(|_| !is_one) {
            Some((_, last)) => last.push_str(rest),
            None => tasks.push((name, rest.into())),
        }
    }
    for (name, rest) in &tasks {
        let commands = all.entry(format!("\\{}", plain_xml(name))).or_default();
        for number in rest.split("<ClassId>").skip(1) {
            let number = number.split("</ClassId>").next().unwrap_or_default();
            let known = part(number);
            match known.is_empty() {
                true => drop(commands.insert(number.into())),
                false => commands.extend(known),
            }
        }
        for action in rest.split("<Exec").skip(1) {
            let action = action.split("</Exec>").next().unwrap_or_default();
            let Some(program) = program_in_task(action) else {
                continue;
            };
            let words = action.split_once("<Arguments>");
            let words = words.and_then(|(_, rest)| rest.split_once("</Arguments>"));
            let words = plain_xml(words.map_or("", |(words, _)| words));
            let command = format!("{program} {}", words.trim());
            commands.insert(command.trim_end().into());
        }
    }
    all
}

/// A task can hold any data for its own program, and that could look like a command.
fn without_data(xml: &str) -> String {
    let (mut plain, mut rest) = (String::new(), xml);
    while let Some((before, after)) = rest.split_once("<![CDATA[") {
        plain += before;
        rest = after.split_once("]]>").map_or("", |(_, after)| after);
    }
    plain + rest
}

/// The program that a Windows service runs. Without quotes, a path with spaces can end at any of
/// them, so there may be several answers.
pub fn service_programs(command: &str) -> Vec<PathBuf> {
    let plain = |text: &str| text.strip_prefix(r"\??\").unwrap_or(text).to_string();
    let command = plain(expand(command).trim());
    let quoted = command.strip_prefix('"').and_then(|c| c.split('"').next());
    let whole = quoted.map_or(command.clone(), plain);
    // `C:\Demo\..\Other\x.exe` only looks as if it was in `C:\Demo`.
    if Path::new(&whole)
        .components()
        .any(|c| c == Component::ParentDir)
    {
        return Vec::new();
    }
    let ends = whole.match_indices(' ').map(|(at, _)| at);
    let ends = ends.filter(|_| quoted.is_none()).chain([whole.len()]);
    ends.map(|end| whole[..end].into()).collect()
}

/// Whether one registry key is somewhere in another one.
pub fn is_in_key(id: &str, key: &str) -> bool {
    let (id, key) = (id.to_lowercase(), key.to_lowercase());
    let rest = id.strip_prefix(&key);
    rest.is_some_and(|rest| rest.len() > 1 && rest.starts_with('\\'))
}

/// Refuses to remove a key with something in it that wasn't there when that was decided.
fn only_known_keys(key: &SystemItem, inside: &[String]) -> anyhow::Result<()> {
    let known: BTreeSet<String> = key.value.lines().map(str::to_lowercase).collect();
    match inside.iter().find(|id| !known.contains(&id.to_lowercase())) {
        Some(new) => anyhow::bail!("{new} has appeared in it"),
        None => Ok(()),
    }
}

/// Keys in `Software\Classes` where many programs put something of their own.
const SHARED_CLASSES: &[&str] = &[
    "*",
    "activatableclasses",
    "allfilesystemobjects",
    "appid",
    "applications",
    "audiocd",
    "cid",
    "clsid",
    "component categories",
    "desktopbackground",
    "directory",
    "drive",
    "dvd",
    "extensions",
    "folder",
    "installer",
    "interface",
    "libraryfolder",
    "local settings",
    "media type",
    "mime",
    "network",
    "packagedcom",
    "protocols",
    "record",
    "systemfileassociations",
    "typelib",
    "unknown",
    "virtualstore",
    "wow6432node",
];

/// The registry's version of the safety boundary: only a program's own keys may go.
pub fn may_remove_key(id: &str) -> bool {
    /// Windows' own, and those where many programs write something down.
    const SHARED: [&str; 14] = [
        "appdatalow",
        "classes",
        "clients",
        "im providers",
        "javasoft",
        "khronos",
        "microsoft",
        "mozillaplugins",
        "odbc",
        "policies",
        "qtproject",
        "registeredapplications",
        "trolltech",
        "wow6432node",
    ];
    let id = id.to_lowercase();
    let parts: Vec<&str> = id.split('\\').collect();
    if parts.len() < 3 || parts.iter().any(|p| p.is_empty()) {
        return false;
    }
    if !matches!(parts[0], "hkcu" | "hklm") || parts[1] != "software" {
        return false;
    }
    let rest = match &parts[2..] {
        ["wow6432node", rest @ ..] => rest,
        rest => rest,
    };
    match rest {
        ["microsoft", "windows", "currentversion", "uninstall", _] => true,
        ["classes", class] => !SHARED_CLASSES.contains(class),
        [vendor] | [vendor, _] => !SHARED.contains(vendor),
        _ => false,
    }
}

/// Whether starting a program failed because Windows wants an administrator to do it.
pub fn needs_elevation(error: &std::io::Error) -> bool {
    cfg!(windows) && error.raw_os_error() == Some(740)
}

pub const AS_ADMIN: &str =
    "Open a terminal with \"Run as administrator\" and run the same command there.";

/// Recognises the refusals of dpkg, rpm, pacman and Homebrew.
#[allow(dead_code)]
fn is_still_needed(said: &str) -> bool {
    [
        "dependency problems prevent removal",
        "is needed by (installed)",
        "breaks dependency",
        "because it is required by",
        "because they are required by",
    ]
    .iter()
    .any(|text| said.contains(text))
}

/// Reads `dpkg-query`'s list of a state and a name per line. Packages that were removed but left
/// their settings behind are in there too, and don't count.
#[allow(dead_code)]
fn installed_debian_packages(list: &str) -> Vec<&str> {
    let lines = list.lines().filter_map(|line| line.split_once('\t'));
    let is_there = |state: &str| !matches!(state.chars().nth(1), None | Some('n' | 'c'));
    lines
        .filter(|(state, _)| is_there(state))
        .map(|(_, name)| name.trim())
        .collect()
}

/// The full path of a program that comes with the system. Given only a name, Windows first looks
/// next to our own program, which may be in Downloads. A fake one in there must never run.
#[cfg(windows)]
pub fn system_program(name: &str) -> PathBuf {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let folder = windows::system_folder();
    if name == "powershell" {
        return folder.join(r"WindowsPowerShell\v1.0\powershell.exe");
    }
    folder.join(format!("{name}.exe"))
}

/// The full path of a program that comes with the system. An administrator may have a PATH with
/// folders in it that any program can write to, so only the system's own folders count then.
#[cfg(unix)]
pub fn system_program(name: &str) -> PathBuf {
    if name.contains('/') {
        return name.into();
    }
    let folders = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"].iter();
    let mut paths = folders.map(|folder| Path::new(folder).join(name));
    let first = paths.clone().next().unwrap_or_default();
    match paths.find(|path| path.exists()) {
        Some(path) => path,
        None if unix::is_admin() => first,
        None => name.into(),
    }
}

/// Runs a command and turns a failure into a readable error.
#[allow(dead_code)]
fn run(program: &str, args: &[&str]) -> anyhow::Result<()> {
    let done = std::process::Command::new(system_program(program))
        .args(args)
        // In English, so that we can tell the reasons apart.
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()?;
    if !done.status.success() {
        let said = if done.stderr.is_empty() {
            done.stdout
        } else {
            done.stderr
        };
        let said = String::from_utf8_lossy(&said);
        if is_still_needed(&said) {
            return Err(StillNeeded(said.trim().to_string()).into());
        }
        anyhow::bail!("{program} said: {}", said.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(id: &str) -> SystemItem {
        SystemItem {
            kind: ItemKind::InstalledProgram,
            id: id.into(),
            value: "Demo App\nC:\\Demo\\uninstall.exe /now".into(),
        }
    }

    #[test]
    fn lists_each_store_app_once() {
        let shell = Path::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
        let names = [
            "5319275A.WhatsAppDesktop_2.2541.3.0_neutral_split.scale-125_cv1g1gvanyjgm",
            "5319275A.WhatsAppDesktop_2.2649.103.0_x64__cv1g1gvanyjgm",
            "Microsoft.Paint_1_x64__8wekyb3d8bbwe",
            // Any program can write a name here, and it goes into a command.
            "Bad'; calc_1_x64__cv1g1gvanyjgm",
            "Bad_1_x64__$(calc)",
            "Bad",
        ];
        let names = names.map(str::to_string);
        let apps = store_apps(&names, shell);
        let ids: Vec<&str> = apps.iter().map(|app| app.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "store:5319275A.WhatsAppDesktop_cv1g1gvanyjgm",
                "store:Microsoft.Paint_8wekyb3d8bbwe",
            ]
        );
        let app = apps.first().unwrap();
        assert_eq!(app.program_name(), "5319275A.WhatsAppDesktop");
        let command = app.uninstall_command().unwrap();
        let (program, rest) = split_command(&command);
        assert_eq!(Path::new(&program), shell);
        assert!(rest.contains("Remove-AppxPackage"), "{rest}");
        assert!(
            rest.contains("'5319275A.WhatsAppDesktop_cv1g1gvanyjgm'"),
            "{rest}"
        );
        assert!(may_remove_item(app));
        // A part of Windows itself.
        let shell_app = SystemItem {
            id: "store:Microsoft.Windows.Search_cw5n1h2txyewy".into(),
            ..app.clone()
        };
        assert!(!may_remove_item(&shell_app));
    }

    #[test]
    fn fake_system_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = FakeSystem::new(dir.path().join("system.json"));
        assert_eq!(fake.read().unwrap(), SystemState::default());
        let state = SystemState {
            path: vec![(Scope::User, "a".into()), (Scope::User, "b".into())],
            items: [program("demo")].into(),
            ..SystemState::default()
        };
        fake.write(&state).unwrap();
        assert_eq!(fake.read().unwrap(), state);
        fake.remove_path_entry(Scope::User, "a").unwrap();
        fake.remove_item(&program("demo"), dir.path()).unwrap();
        fake.add_path_entry("c").unwrap();
        let left = fake.read().unwrap();
        let entries = ["b", "c"].map(|entry| (Scope::User, entry.to_string()));
        assert_eq!(left.path, entries);
        assert!(left.items.is_empty());
    }

    #[test]
    fn programs_of_the_system_have_a_full_path() {
        let names = if cfg!(windows) {
            vec!["reg", "sc.exe", "schtasks", "PowerShell", "cmd"]
        } else {
            vec!["sh", "ls"]
        };
        for name in names {
            let path = system_program(name);
            assert!(path.is_absolute() && path.is_file(), "{path:?}");
        }
    }

    #[test]
    fn removing_a_path_entry_keeps_the_others_in_order() {
        let path = r"C:\b;%USERPROFILE%\bin;;C:\Tool\;C:\a";
        assert_eq!(
            without_entry(path, r"c:\tool", ';').as_deref(),
            Some(r"C:\b;%USERPROFILE%\bin;;C:\a")
        );
        assert_eq!(without_entry(path, r"C:\missing", ';'), None);
        // The newest copy goes, because that is the one the install added.
        assert_eq!(without_entry("x;y;x", "x", ';').as_deref(), Some("x;y"));
        assert_eq!(without_entry("x", "x", ';').as_deref(), Some(""));
        // `X\` is somebody else's way to write it, so the exact copy goes first.
        assert_eq!(without_entry(r"x;y;X\", "x", ';').as_deref(), Some(r"y;X\"));
    }

    #[test]
    fn an_added_path_entry_can_be_taken_back_exactly() {
        for path in [
            "",
            r"C:\a",
            r"C:\a;%USERPROFILE%\bin;",
            r"C:\new;;C:\a",
            ";",
        ] {
            let added = with_entry(path, r"C:\new", ';');
            assert!(added.starts_with(path) && added.ends_with(r"C:\new"));
            assert_eq!(without_entry(&added, r"C:\new", ';').as_deref(), Some(path));
        }
        assert_eq!(with_entry("a:b", "c", ':'), "a:b:c");
    }

    #[test]
    fn different_ways_to_write_a_path_entry() {
        let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = std::env::var(name).unwrap();
        let short = format!(r"%{name}%\bin");
        assert!(same_entry(&short, &format!(r"{home}\bin\")));
        assert!(same_entry(&format!("\"{home}/bin\""), &short));
        assert!(!same_entry(&short, &home));
        // Nothing is made up for a name that isn't set, or for a lonely percent sign.
        for text in ["%NO_SUCH_NAME%/x", "100%", "%", "%%", "a%b%c%"] {
            assert_eq!(expand(text), text);
        }
    }

    #[test]
    fn reads_what_package_managers_say() {
        for said in [
            "dpkg: dependency problems prevent removal of libfoo:\n app depends on libfoo.",
            "error: Failed dependencies:\n\tfoo is needed by (installed) app-1.0",
            "error: failed to prepare transaction\n:: removing foo breaks dependency 'foo' required by app",
            "Error: Refusing to uninstall /opt/homebrew/Cellar/foo/1\nbecause it is required by app, which is currently installed.",
        ] {
            assert!(is_still_needed(said), "{said}");
        }
        assert!(!is_still_needed(
            "dpkg: error: requested operation requires superuser privilege"
        ));
        let list = "ii \tcurl\nrc \told-tool\nun \tnever\nii \tlibc6:amd64\niU \thalf\n\n";
        assert_eq!(
            installed_debian_packages(list),
            ["curl", "libc6:amd64", "half"]
        );
    }

    #[test]
    fn only_windows_asks_for_an_administrator_this_way() {
        let error = std::io::Error::from_raw_os_error;
        assert_eq!(needs_elevation(&error(740)), cfg!(windows));
        assert!(!needs_elevation(&error(2)));
    }

    #[test]
    fn parts_of_the_system_stay() {
        let item = |kind, id: &str, value: &str| SystemItem {
            kind,
            id: id.into(),
            value: value.into(),
        };
        let service = |path| item(ItemKind::Service, "x", path);
        for bad in [
            service(""),
            service(UNKNOWN),
            service(r"%SystemRoot%\System32\svchost.exe -k x"),
            service(r"\SystemRoot\System32\drivers\x.sys"),
            service(r"System32\drivers\x.sys"),
            service(r#""C:\Windows\System32\x.exe" -s"#),
            service(r"\??\C:\Windows\x.sys"),
            item(ItemKind::Service, "systemd-resolved.service", ""),
            item(ItemKind::Service, "sshd.service", ""),
            item(ItemKind::Service, "getty@tty1.service", ""),
            item(ItemKind::Service, "dbus-org.freedesktop.nm.service", ""),
            item(ItemKind::ScheduledTask, r"\Microsoft\Windows\Defrag\x", ""),
            item(
                ItemKind::Startup,
                "/Library/LaunchDaemons/com.apple.x.plist",
                "",
            ),
            item(ItemKind::Package, "apt:libc6:amd64", ""),
            item(ItemKind::Package, "apt:linux-image-6.8.0-1", ""),
            item(ItemKind::Package, "rpm:kernel-core", ""),
            item(ItemKind::Package, "pacman:base", ""),
        ] {
            assert!(!may_remove_item(&bad), "{bad:?}");
        }
        for ok in [
            service(r"C:\Program Files\Demo\demo.exe"),
            service(r"C:\WindowsTools\x.exe"),
            item(ItemKind::Service, "docker.service", ""),
            item(ItemKind::Service, "user:demo.service", ""),
            item(ItemKind::ScheduledTask, r"\DemoUpdate", ""),
            item(ItemKind::ScheduledTask, r"\MicrosoftEdgeUpdate", ""),
            item(ItemKind::Package, "brew:bash", ""),
            item(ItemKind::Package, "apt:ripgrep", ""),
            item(ItemKind::Package, "apt:bash-completion", ""),
        ] {
            assert!(may_remove_item(&ok), "{ok:?}");
        }
    }

    #[test]
    fn reads_name_and_uninstaller_of_a_program() {
        assert_eq!(program("demo").program_name(), "Demo App");
        assert_eq!(
            program("demo").uninstall_command().as_deref(),
            Some(r"C:\Demo\uninstall.exe /now")
        );
        let none = SystemItem {
            value: "Demo App\n".into(),
            ..program("x")
        };
        assert_eq!(none.uninstall_command(), None);
    }

    #[test]
    fn splits_uninstall_commands() {
        for (command, program, rest) in [
            (
                r#""C:\Program Files\A\un.exe" /S"#,
                r"C:\Program Files\A\un.exe",
                "/S",
            ),
            (
                r"C:\Program Files\A\un.exe /S /x",
                r"C:\Program Files\A\un.exe",
                "/S /x",
            ),
            (r"C:\A\UN.EXE", r"C:\A\UN.EXE", ""),
            ("MsiExec.exe /I{12-34}", "MsiExec.exe", "/X{12-34}"),
            ("MsiExec.exe /X{12-34}", "MsiExec.exe", "/X{12-34}"),
        ] {
            assert_eq!(
                split_command(command),
                (program.to_string(), rest.to_string()),
                "{command}"
            );
        }
    }

    #[test]
    fn finds_every_command_in_the_list_of_tasks() {
        let list = "<?xml version=\"1.0\"?>\n<Tasks>\n<!-- \\A &amp; B -->\n<Task><Actions>\
                    <Exec id=\"x\"><Command>C:\\a b\\x.exe</Command><Arguments>--one &lt;2></Arguments></Exec>\
                    <Exec><Command>y.exe</Command></Exec></Actions></Task>\n\n<!-- \\Folder\\Part -->\n\
                    <Task><Actions><ComHandler><ClassId>{1}</ClassId></ComHandler><ComHandler>\
                    <ClassId>{2}</ClassId></ComHandler></Actions></Task>\n<!-- \\Empty -->\n<Task></Task></Tasks>";
        let part = |number: &str| match number {
            "{1}" => vec!["\"part.dll\"".to_string()],
            _ => Vec::new(),
        };
        let found = commands_in(list, part);
        let of = |name: &str| found[name].iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(found.len(), 3);
        let expected = [r#""C:\a b\x.exe" --one <2>"#, r#""y.exe""#];
        assert_eq!(of(r"\A & B"), expected);
        assert_eq!(of(r"\Folder\Part"), [r#""part.dll""#, "{2}"]);
        assert_eq!(of(r"\Empty"), [""; 0]);

        // It could pretend that the rest belongs to a task that isn't there.
        let list = r"<!-- \Job --><Task><Data><![CDATA[<!-- \No --><Task>]]></Data><!-- \No -->
                     <Actions><Exec><Command>z.exe</Command></Exec></Actions></Task>";
        let found = commands_in(list, part);
        assert_eq!(found.len(), 1);
        assert!(found[r"\Job"].contains("\"z.exe\""), "{found:?}");
    }

    #[test]
    fn finds_the_program_of_a_scheduled_task() {
        let xml = |program: &str| {
            format!("<Actions><Exec><Command>{program}</Command><Arguments>/c</Arguments></Exec>")
        };
        for (written, program) in [
            (r"C:\A b\x.exe", r#""C:\A b\x.exe""#),
            (r#""C:\A b\x.exe""#, r#""C:\A b\x.exe""#),
            (r"&quot;C:\A &amp; b\x.exe&quot;", r#""C:\A & b\x.exe""#),
        ] {
            assert_eq!(program_in_task(&xml(written)).as_deref(), Some(program));
        }
        assert_eq!(program_in_task("<Actions><ComHandler/></Actions>"), None);
    }

    #[test]
    fn finds_the_program_of_a_service() {
        for (command, programs) in [
            (r#""C:\A b\x.exe" -k "C:\y""#, &[r"C:\A b\x.exe"][..]),
            (r#""\??\C:\A b\x.sys""#, &[r"C:\A b\x.sys"]),
            (r"\??\C:\A\x.sys", &[r"C:\A\x.sys"]),
            (
                r"C:\A b\x.exe -k",
                &[r"C:\A", r"C:\A b\x.exe", r"C:\A b\x.exe -k"],
            ),
        ] {
            let programs: Vec<PathBuf> = programs.iter().map(PathBuf::from).collect();
            assert_eq!(service_programs(command), programs, "{command}");
        }
        #[cfg(windows)]
        assert_eq!(
            service_programs(r#""%SystemRoot%\x.exe" -k"#),
            [Path::new(&std::env::var("SystemRoot").unwrap()).join("x.exe")]
        );
    }

    #[test]
    fn windows_own_entries_stay() {
        for bad in [
            r"C:\Windows",
            r"c:\windows\System32\",
            "%SystemRoot%",
            r"%windir%\x",
            " ",
            "C:/Windows/System32",
        ] {
            assert!(!may_remove_path_entry(bad), "{bad}");
        }
        for ok in [r"C:\WindowsTools", r"%USERPROFILE%\bin", r"C:\Tool"] {
            assert!(may_remove_path_entry(ok), "{ok}");
        }
        let var = |id: &str| SystemItem {
            kind: ItemKind::EnvVar(Scope::User),
            ..program(id)
        };
        assert!(may_remove_item(&var("JAVA_HOME")) && !may_remove_item(&var("PATHEXT")));
    }

    /// Any program can set these for the user, with or without admin rights.
    #[cfg(windows)]
    #[test]
    fn changed_variables_do_not_move_the_windows_folder() {
        let changed = ["SystemRoot", "windir", "SystemDrive"].map(|name| (name, r"C:\Changed"));
        if std::env::var("windir").as_deref() != Ok(r"C:\Changed") {
            let test = "system::tests::changed_variables_do_not_move_the_windows_folder";
            assert!(crate::test_support::passes_with(test, &changed));
            return;
        }
        let real = windows::system_folder();
        let real = real.to_str().unwrap();
        for entry in [
            real,
            r"%SystemRoot%\System32",
            r"%WINDIR%",
            r"%SystemDrive%\Windows",
        ] {
            assert!(!may_remove_path_entry(entry), "{entry}");
        }
        assert!(may_remove_path_entry(r"C:\Changed\System32"));
        let service = SystemItem {
            kind: ItemKind::Service,
            id: "x".into(),
            value: format!(r"{real}\x.exe"),
        };
        assert!(!may_remove_item(&service));
        let program = service_programs(r"%SystemRoot%\x.exe");
        assert_eq!(program, [Path::new(real).with_file_name("x.exe")]);
    }

    #[test]
    fn only_program_keys_may_be_removed() {
        for ok in [
            r"HKCU\Software\Demo",
            r"HKLM\Software\Demo\App",
            r"HKLM\Software\WOW6432Node\Demo",
            r"HKCU\Software\Classes\demo-link",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Demo",
        ] {
            assert!(may_remove_key(ok), "{ok}");
        }
        for bad in [
            r"HKCU",
            r"HKCU\Software",
            r"HKCU\Software\",
            r"HKCU\Software\Microsoft",
            r"HKCU\software\MICROSOFT\Windows",
            r"HKLM\Software\Classes",
            r"HKLM\Software\Classes\demo\shell",
            r"HKCU\Software\Classes\Applications",
            r"HKLM\Software\WOW6432Node\Classes\CLSID",
            r"HKCU\Software\Classes\*",
            r"HKLM\Software\WOW6432Node",
            r"HKLM\Software\Policies\Demo",
            r"HKLM\Software\RegisteredApplications",
            r"HKLM\Software\WOW6432Node\Khronos\OpenCL",
            r"HKCU\Software\QtProject",
            r"HKCU\Software\Classes\DesktopBackground",
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKLM\SYSTEM\CurrentControlSet",
            r"HKLM\Software\Demo\App\Deep",
            r"HKU\Software\Demo",
        ] {
            assert!(!may_remove_key(bad), "{bad}");
        }
    }

    #[test]
    fn a_key_is_only_in_a_whole_name() {
        let demo = r"HKCU\Software\Demo";
        for (id, yes) in [
            (r"hkcu\software\demo\App", true),
            (r"HKCU\Software\Demo\App\Deep", true),
            (demo, false),
            (r"HKCU\Software\Demo\", false),
            (r"HKCU\Software\Demo-2", false),
            (r"HKLM\Software\Demo\App", false),
        ] {
            assert_eq!(is_in_key(id, demo), yes, "{id}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn windows_lists_all_keys_in_a_key() {
        let versions = r"HKLM\SOFTWARE\Microsoft\Windows NT";
        let inside = RealSystem.keys_inside(&format!(r"{versions}\CurrentVersion\ProfileList"));
        assert!(!inside.unwrap().is_empty());
        let none = RealSystem
            .keys_inside(r"HKCU\Software\no-such-key")
            .unwrap();
        assert!(none.is_empty());
    }

    #[test]
    #[cfg(windows)]
    fn windows_reads_real_path_and_programs() {
        let state = RealSystem.read().unwrap();
        assert!(!state.path.is_empty());
        for kind in [
            ItemKind::InstalledProgram,
            ItemKind::Service,
            ItemKind::ScheduledTask,
            ItemKind::RegistryKey,
            ItemKind::EnvVar(Scope::Machine),
        ] {
            assert!(state.items.iter().any(|i| i.kind == kind), "no {kind:?}");
        }
        // Some tasks run a part of Windows that isn't a program, so not every one has an answer.
        let mut tasks = state.items.iter().filter(|i| {
            let is_task = i.kind == ItemKind::ScheduledTask;
            is_task && i.id.starts_with(r"\Microsoft\Windows\Defrag")
        });
        assert!(tasks.any(|task| {
            let program = RealSystem.task_program(task).unwrap_or_default();
            program.to_lowercase().ends_with("\\defrag.exe\"")
        }));
        // Everything listed as a key must be something we would also agree to remove.
        for item in state
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::RegistryKey)
        {
            assert!(may_remove_key(&item.id), "{}", item.id);
        }
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "changes the real registry, so it only runs on GitHub"]
    fn windows_removes_its_own_test_key() {
        crate::test_support::only_on_github();
        let id = r"HKCU\Software\engine-test";
        let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .create_subkey(r"Software\engine-test")
            .unwrap();
        key.set_value("hello", &"world").unwrap();
        key.create_subkey(r"a\b\c").unwrap();
        let item = SystemItem {
            kind: ItemKind::RegistryKey,
            id: id.into(),
            value: String::new(),
        };
        assert!(RealSystem.read().unwrap().items.contains(&item));
        let mut inside = RealSystem.keys_inside(id).unwrap();
        inside.sort();
        assert_eq!(
            inside,
            ["a", r"a\b", r"a\b\c"].map(|key| format!(r"{id}\{key}"))
        );
        let with = |keys: &[String]| SystemItem {
            value: keys.join("\n"),
            ..item.clone()
        };
        let backup = tempfile::tempdir().unwrap();
        // One of the keys in it isn't on the list.
        let refused = RealSystem.remove_item(&with(&inside[..2]), backup.path());
        assert!(refused.is_err());
        assert_eq!(RealSystem.keys_inside(id).unwrap().len(), 3);
        let backup = tempfile::tempdir().unwrap();
        RealSystem
            .remove_item(&with(&inside), backup.path())
            .unwrap();
        assert!(!RealSystem.read().unwrap().items.contains(&item));
        let saved = std::fs::read_dir(backup.path()).unwrap().count();
        assert_eq!(saved, 1);
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "adds a real scheduled task and service, so it only runs on GitHub"]
    fn windows_can_put_a_task_and_a_service_back() {
        crate::test_support::only_on_github();
        let program = r"C:\Program Files\engine-test\x.exe";
        // Not every alphabet of Windows has all of these, and `cmd` must not read any of them.
        let name = "engine-test %OS% & 測試 é!";
        let task = [
            "/create", "/tn", name, "/tr", "cmd", "/sc", "once", "/st", "00:00",
        ];
        run("schtasks", &[&task[..], &["/f"]].concat()).unwrap();
        run("sc.exe", &["create", "engine-test", "binPath=", program]).unwrap();
        let task = SystemItem {
            kind: ItemKind::ScheduledTask,
            id: format!(r"\{name}"),
            value: String::new(),
        };
        let runs = RealSystem.task_program(&task);
        assert_eq!(runs.as_deref(), Some("\"cmd\""));
        let all = RealSystem.commands_of_tasks().unwrap();
        assert!(all[&task.id].contains("\"cmd\""), "{all:?}");
        let service = SystemItem {
            kind: ItemKind::Service,
            id: "engine-test".into(),
            value: program.into(),
        };
        let is_there = |item| RealSystem.read().unwrap().items.contains(item);
        let backup = tempfile::tempdir().unwrap();
        for item in [&task, &service] {
            assert!(is_there(item) && may_remove_item(item), "{item:?}");
            RealSystem.remove_item(item, backup.path()).unwrap();
            assert!(!is_there(item), "{item:?}");
        }
        let saved = |name: &str| backup.path().join(name).to_string_lossy().into_owned();
        let xml = saved("task-1.xml");
        run("schtasks", &["/create", "/tn", name, "/xml", &xml]).unwrap();
        run("reg", &["import", &saved("registry-1.reg")]).unwrap();
        assert!(is_there(&task) && is_there(&service));
        RealSystem.remove_item(&task, backup.path()).unwrap();
        let _ = run("sc.exe", &["delete", "engine-test"]);
    }
}

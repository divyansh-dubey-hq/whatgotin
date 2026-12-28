//! Tells the install's work apart from everything else that happened at the same time.
//!
//! When in doubt the answer is no: a leftover file is annoying, but removing someone's own file
//! is far worse.
use crate::changes::{AddedTree, Own};
use crate::places::{Places, is_inside, same_path};
use crate::run::COMMON;
use crate::snapshot::{Entry, Kind};
use crate::system::{ItemKind, SystemItem, expand, service_programs};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

// The lists below hold paths inside a watched place, in small letters. `*` is any one folder.

/// Folders in the home folder where each program makes a folder of its own.
const HOME_SHELVES: &[&str] = &[
    "",
    "appdata/local",
    "appdata/local/programs",
    "appdata/locallow",
    "appdata/roaming",
    "appdata/roaming/npm/node_modules",
    "appdata/roaming/uv/tools",
    ".agents/skills",
    ".claude/skills",
    ".codex/skills",
    ".config",
    ".local",
    ".local/lib",
    ".local/share",
    ".local/share/pipx/venvs",
    ".local/share/uv/tools",
    ".local/state",
    ".npm-global/lib/node_modules",
    ".nvm/versions/node/*/lib/node_modules",
    ".pyenv/versions",
    "library",
    "library/application support",
    "pipx/venvs",
    "scoop/apps",
];
/// Folders in the home folder where a single new file is a new command, menu entry or startup item.
const HOME_LAUNCHERS: &[&str] = &[
    "appdata/local/microsoft/winget/links",
    "appdata/local/microsoft/winget/packages",
    "appdata/local/programs/python/*/lib/site-packages",
    "appdata/local/programs/python/*/scripts",
    "appdata/roaming/microsoft/windows/start menu/programs",
    "appdata/roaming/microsoft/windows/start menu/programs/startup",
    "appdata/roaming/npm",
    "appdata/roaming/python/*/scripts",
    "appdata/roaming/python/*/site-packages",
    ".bun/bin",
    ".cargo/bin",
    ".claude/agents",
    ".claude/commands",
    ".config/autostart",
    ".config/fish/completions",
    ".config/fish/conf.d",
    ".config/systemd/user",
    ".deno/bin",
    ".dotnet/tools",
    ".local/bin",
    ".local/lib/*/site-packages",
    ".local/share/applications",
    ".local/share/bash-completion/completions",
    ".local/share/man/man1",
    ".npm-global/bin",
    ".nvm/versions/node/*/bin",
    ".pyenv/shims",
    ".rbenv/shims",
    ".yarn/bin",
    "go/bin",
    "library/launchagents",
    "scoop/shims",
];
/// Folders so busy that only something named after the tool counts.
const HOME_BUSY: &[&str] = &[
    ".cache",
    "library/caches",
    "library/containers",
    "library/group containers",
    "library/http storages",
    "library/logs",
    "library/preferences",
    "library/saved application state",
];
/// The same two lists for Program Files, `/usr/local`, `/etc` and the like.
const SHELVES: &[&str] = &[
    "",
    "application support",
    "caskroom",
    "cellar",
    "chocolatey/lib",
    "common files",
    "etc",
    "lib/node_modules",
    "libexec",
    "opt",
    "package cache",
    "share",
    "share/doc",
    "src",
    "utilities",
    "var",
];
const LAUNCHERS: &[&str] = &[
    "apt/keyrings",
    "apt/sources.list.d",
    "apt/trusted.gpg.d",
    "bash_completion.d",
    "bin",
    "chocolatey/bin",
    "cron.d",
    "default",
    "include",
    "init.d",
    "launchagents",
    "launchdaemons",
    "ld.so.conf.d",
    "lib",
    "lib/*/dist-packages",
    "lib/*/site-packages",
    "lib/pkgconfig",
    "logrotate.d",
    "microsoft/windows/start menu/programs",
    "microsoft/windows/start menu/programs/startup",
    "profile.d",
    "sbin",
    "share/applications",
    "share/bash-completion/completions",
    "share/fish/vendor_completions.d",
    "share/man/*",
    "share/zsh/site-functions",
    "sudoers.d",
    "systemd/system",
    "yum.repos.d",
];
/// The folders of the lists above that are inside the own folder of one tool.
const OF_ONE_TOOL: &[&str] = &[
    ".bun",
    ".cargo",
    ".claude",
    ".codex",
    ".deno",
    ".dotnet",
    ".local/share/pipx",
    ".local/share/uv",
    ".npm-global",
    ".nvm",
    ".pyenv",
    ".rbenv",
    ".yarn",
    "appdata/local/programs/python",
    "appdata/roaming/npm",
    "appdata/roaming/uv",
    "chocolatey",
    "go",
    "pipx",
    "scoop",
];
/// Folders that many programs write to all the time, wherever they are.
const NOISY: &[&str] = &[
    "cache",
    "caches",
    ".cache",
    "code cache",
    "gpucache",
    "logs",
    "temp",
    "tmp",
    "crashpad",
];
const NOISY_PLACES: &[&str] = &[
    "google/chrome",
    "microsoft/edge",
    "mozilla/firefox",
    "library/safari",
    "appdata/local/microsoft",
    "appdata/local/packages",
];

/// Where a path is inside its watched place.
struct Spot {
    home: bool,
    names: Vec<String>,
    /// The same names in small letters.
    parts: Vec<String>,
}

impl Spot {
    fn of(path: &Path, places: &Places) -> Option<Spot> {
        let root = places.roots.iter().find(|root| is_inside(path, root))?;
        let home = places.roots.first().is_some_and(|h| same_path(h, root));
        let below = path.components().skip(root.components().count());
        let mut names: Vec<String> = below
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        // Homebrew's own folder is laid out like `/usr/local`.
        if !home && names.len() > 1 && names[0].eq_ignore_ascii_case("homebrew") {
            names.remove(0);
        }
        let parts = names.iter().map(|n| n.to_lowercase()).collect();
        Some(Spot { home, names, parts })
    }

    fn is_in(&self, lists: &[&[&str]], length: usize) -> bool {
        let parts = &self.parts[..length];
        lists
            .iter()
            .copied()
            .flatten()
            .any(|pattern| fits(pattern, parts))
    }

    fn lists(&self) -> (&'static [&'static str], &'static [&'static str]) {
        if self.home {
            (HOME_SHELVES, HOME_LAUNCHERS)
        } else {
            (SHELVES, LAUNCHERS)
        }
    }

    /// Whether this is a place for programs. The rest of the home folder is the user's.
    fn is_for_programs(&self) -> bool {
        let first = self.parts.first().map_or("", |p| p.as_str());
        !self.home || first.starts_with('.') || ["appdata", "library"].contains(&first)
    }
}

fn fits(pattern: &str, parts: &[String]) -> bool {
    let wanted = pattern.split('/').filter(|p| !p.is_empty());
    wanted.clone().count() == parts.len() && wanted.zip(parts).all(|(w, p)| w == "*" || w == p)
}

fn of_one_tool(path: &str) -> bool {
    let mut own = OF_ONE_TOOL.iter();
    own.any(|own| Path::new(path).starts_with(own))
}

/// Whether this is in the own folder of one tool, such as `.pyenv/versions`.
#[cfg(test)]
pub fn is_in_a_tools_folder(path: &Path, places: &Places) -> bool {
    Spot::of(path, places).is_some_and(|spot| spot.home && of_one_tool(&spot.parts.join("/")))
}

/// A folder such as `.config`, which holds the folders of many programs. That an install created
/// it says nothing about what else is in there.
pub fn is_shared(path: &Path, places: &Places) -> bool {
    Spot::of(path, places).is_some_and(|spot| {
        let (shelves, launchers) = spot.lists();
        let busy = if spot.home { HOME_BUSY } else { &[] };
        spot.is_in(&[shelves, launchers, busy], spot.parts.len())
    })
}

/// The same, or a folder above one of those, such as `.config/fish`. An install that puts something
/// into `.config/fish/conf.d` may be the first to make it, but it is never that tool's own.
pub fn is_or_holds_shared(path: &Path, places: &Places) -> bool {
    if is_shared(path, places) {
        return true;
    }
    let Some(spot) = Spot::of(path, places) else {
        return false;
    };
    let (shelves, launchers) = spot.lists();
    let shared = shelves.iter().chain(launchers);
    shared
        .filter(|pattern| !of_one_tool(pattern))
        .any(|pattern| {
            let folders: Vec<&str> = pattern.split('/').collect();
            let above = folders.get(..spot.parts.len()).unwrap_or_default();
            // `lib/*` could be any folder.
            above.last().is_some_and(|last| *last != "*") && fits(&above.join("/"), &spot.parts)
        })
}

/// Whether a new or changed path is the install's work.
pub fn belongs(path: &Path, is_folder: bool, own: &Own, places: &Places) -> bool {
    if own.folders.iter().any(|folder| is_inside(path, folder)) {
        return true;
    }
    let Some(spot) = Spot::of(path, places) else {
        return false;
    };
    let Some(last) = spot.parts.len().checked_sub(1) else {
        return false;
    };
    let is_tool = |at: usize| own.names.iter().any(|name| is_named(&spot.names[at], name));
    let (shelves, launchers) = spot.lists();
    let busy = if spot.home { HOME_BUSY } else { &[] };

    // In a folder of the tool's own, such as `.nvm`. Your `docker-notes` folder is not one.
    let in_its_folder = (0..=last).any(|at| {
        let yours = at == 0 && spot.home && !spot.names[0].starts_with('.');
        !yours && spot.is_in(&[shelves, launchers, busy], at) && is_tool(at)
    });
    if in_its_folder || spot.is_in(&[launchers], last) {
        return true;
    }
    let parents = &spot.parts[..last];
    let folder = parents.join("/");
    if parents.iter().any(|p| NOISY.contains(&p.as_str()))
        || NOISY_PLACES.iter().any(|noisy| folder.contains(noisy))
    {
        return false;
    }
    if is_folder && spot.is_in(&[shelves], last) {
        return true;
    }
    // A command named after the tool, in the `bin` folder of another program.
    let in_bin = parents
        .last()
        .is_some_and(|p| ["bin", "sbin", "scripts", "shims"].contains(&p.as_str()));
    in_bin && is_tool(last) && (spot.is_for_programs() || folder == "bin")
}

/// New folders such as `Mozilla` with only Firefox in them. A browser makes those by itself.
pub fn browser_folders(entries: &[(PathBuf, Entry)], own: &Own, places: &Places) -> Vec<PathBuf> {
    let is_only_its = |folder: &Path, browser: &str| {
        let files = entries.iter().filter(|(_, entry)| entry.kind != Kind::Dir);
        let mut below = files.filter_map(|(path, _)| Some((path, path.strip_prefix(folder).ok()?)));
        let is_its = |(path, below): (&PathBuf, &Path)| {
            let first = below.components().next();
            first.is_some_and(|first| first.as_os_str().eq_ignore_ascii_case(browser))
                && !belongs(path, false, own, places)
        };
        below.clone().next().is_some() && below.all(is_its)
    };
    let folders = entries.iter().filter(|(path, entry)| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name.trim_start_matches('.');
        let mut browsers = NOISY_PLACES
            .iter()
            .filter_map(|place| place.split_once('/'));
        entry.kind == Kind::Dir
            && browsers.any(|(maker, browser)| {
                name.eq_ignore_ascii_case(maker) && is_only_its(path, browser)
            })
    });
    folders.map(|(path, _)| path.clone()).collect()
}

/// What ties a service or another system item to the install.
pub struct Clues<'a> {
    names: Vec<String>,
    /// Folders that belong to the tool alone.
    folders: Vec<PathBuf>,
    added: Vec<&'a AddedTree>,
    places: &'a Places,
}

impl<'a> Clues<'a> {
    /// `added` are the new files, and `items` the new system items.
    pub fn new(
        own: &Own,
        added: impl IntoIterator<Item = &'a AddedTree>,
        items: &[SystemItem],
        places: &'a Places,
    ) -> Clues<'a> {
        let added: Vec<&AddedTree> = added.into_iter().collect();
        let mut folders = own.folders.clone();
        folders.extend(own_folders(added.iter().copied(), places));
        let mut clues = Clues {
            names: names_of(own, &added, places),
            folders,
            added,
            places,
        };
        // A program can't vouch for itself. Its name only counts if something else ties it to the
        // install.
        let programs = items.iter().filter(|item| {
            let is_program = item.kind == ItemKind::InstalledProgram;
            is_program && clues.is_ours(item)
        });
        let names = programs.flat_map(|program| [program.program_name(), last_part(&program.id)]);
        let names: Vec<String> = names.flat_map(ways_to_say).collect();
        clues.names.extend(names);
        clues
    }

    /// Whether a system item is the install's work. Windows and other programs add and remove
    /// such things at any time, so there has to be a clue.
    pub fn is_ours(&self, item: &SystemItem) -> bool {
        match item.kind {
            ItemKind::RegistryKey => {
                let is_app = class_name(item).is_some_and(is_store_app);
                !is_app
                    && below_software(&item.id)
                        .iter()
                        .any(|key| self.is_named(key))
            }
            ItemKind::Service => {
                let name = item.id.strip_prefix("user:").unwrap_or(&item.id);
                let name = name.strip_suffix(".service").unwrap_or(name);
                self.is_named(name) || self.has_program(&item.value) || self.has_unit_file(item)
            }
            ItemKind::ScheduledTask => self.is_named(&item.id) || self.has_program(&item.value),
            // On macOS, a startup item is a file.
            ItemKind::Startup => {
                self.is_named(last_part(&item.id))
                    || self.has_program(&item.value)
                    || self.has_file(Path::new(&item.id))
            }
            ItemKind::EnvVar(_) => {
                self.is_named(without_ending(&item.id)) || self.leads_into_a_folder(&item.value)
            }
            ItemKind::InstalledProgram => self.is_our_program(item),
            // Package managers wait for each other, and what comes with a package has other names.
            ItemKind::Package => true,
        }
    }

    fn is_our_program(&self, program: &SystemItem) -> bool {
        let name = program.program_name();
        let command = program.uninstall_command();
        self.is_named(name)
            || self.is_named(last_part(&program.id))
            || command.is_some_and(|command| self.has_program(&command))
            || program
                .program_folder()
                .is_some_and(|folder| self.leads_into_a_folder(folder))
            || self.has_folder_called(name)
    }

    fn is_named(&self, part: &str) -> bool {
        self.names.iter().any(|name| holds(part, name))
    }

    /// Whether this command runs a program that the install added.
    fn has_program(&self, command: &str) -> bool {
        let is_below =
            |path: &Path, folder: &Path| is_inside(path, folder) && !is_inside(folder, path);
        service_programs(command).iter().any(|program| {
            let mut folders = self.folders.iter();
            folders.any(|folder| is_below(program, folder)) || self.has_file(program)
        })
    }

    /// Whether one of these paths is in a folder that the install added.
    fn leads_into_a_folder(&self, paths: &str) -> bool {
        let mut folders = self.folders.iter();
        folders.any(|folder| is_in_list(paths, folder))
    }

    /// Whether the install added a folder with exactly this name. Then the name may even be made of
    /// common words, as in `PowerShell 7-x64`.
    fn has_folder_called(&self, name: &str) -> bool {
        let names = [plain(name), plain(&short(name))];
        self.folders.iter().any(|folder| {
            let is_on_shelf = folder.parent().is_some_and(|p| is_shared(p, self.places));
            let folder = plain(&folder.file_name().unwrap_or_default().to_string_lossy());
            is_on_shelf && !folder.is_empty() && names.contains(&folder)
        })
    }

    /// Whether the install added the file that Linux reads this service from.
    fn has_unit_file(&self, service: &SystemItem) -> bool {
        let file = match service.id.strip_prefix("user:") {
            Some(name) => Path::new(".config/systemd/user").join(name),
            None => Path::new("systemd/system").join(&service.id),
        };
        let mut roots = self.places.roots.iter();
        roots.any(|root| self.has_file(&root.join(&file)))
    }

    fn has_file(&self, path: &Path) -> bool {
        let trees = self.added.iter().filter(|t| is_inside(path, &t.root));
        let mut entries = trees.flat_map(|tree| &tree.entries);
        entries.any(|(file, entry)| entry.kind != Kind::Dir && same_path(file, path))
    }
}

/// Whether one of these paths is in this folder.
pub fn is_in_list(paths: &str, folder: &Path) -> bool {
    paths.split(';').any(|path| {
        let path = expand(path);
        is_inside(Path::new(path.trim().trim_matches('"')), folder)
    })
}

/// Whether what the system knows about a program leads to something in this folder.
pub fn leads_into(item: &SystemItem, folder: &Path) -> bool {
    let runs_from_it = |command: &str| {
        let programs = service_programs(command);
        programs.iter().any(|program| is_inside(program, folder))
    };
    match item.kind {
        ItemKind::EnvVar(_) => is_in_list(&item.value, folder),
        ItemKind::Service | ItemKind::ScheduledTask | ItemKind::Startup => {
            runs_from_it(&item.value)
        }
        ItemKind::InstalledProgram => {
            let is_its_place = |place: &str| is_in_list(place, folder);
            item.program_folder().is_some_and(is_its_place)
                || item.uninstall_command().is_some_and(|c| runs_from_it(&c))
        }
        ItemKind::RegistryKey | ItemKind::Package => false,
    }
}

/// Whether a folder has exactly the name of the tool. `demo-notes` could be your own.
pub fn is_called(folder: &str, tool: &str) -> bool {
    let tool = plain(tool);
    !tool.is_empty() && plain(folder) == tool
}

pub fn is_noisy(name: &str) -> bool {
    NOISY.contains(&name.to_lowercase().as_str())
}

/// New folders that belong to the tool alone.
pub fn own_folders<'a>(
    added: impl IntoIterator<Item = &'a AddedTree>,
    places: &Places,
) -> Vec<PathBuf> {
    let mut own: Vec<PathBuf> = Vec::new();
    for (path, entry) in added.into_iter().flat_map(|t| &t.entries) {
        let known = own.last().is_some_and(|folder| path.starts_with(folder));
        if entry.kind == Kind::Dir && !known && !is_shared(path, places) {
            own.push(path.clone());
        }
    }
    own
}

/// What the install is called: in the command, and by the folders and files it added.
fn names_of(own: &Own, trees: &[&AddedTree], places: &Places) -> Vec<String> {
    let mut names = own.names.clone();
    let mut top: Option<&Path> = None;
    let mut add = |path: &'_ Path, is_folder: bool, inside: &[(PathBuf, Entry)]| {
        // Deeper down, in a folder that was there before, things have names such as `settings`.
        if !path
            .parent()
            .is_some_and(|folder| is_shared(folder, places))
        {
            return;
        }
        let name = if is_folder {
            path.file_name()
        } else {
            path.file_stem()
        };
        let product = is_folder.then(|| only_folder(path, inside)).flatten();
        let all = name.into_iter().chain(product);
        names.extend(all.map(|name| name.to_string_lossy().into_owned()));
    };
    for folder in &own.folders {
        add(folder, true, &[]);
    }
    for tree in trees {
        for (at, (path, entry)) in tree.entries.iter().enumerate() {
            if top.is_some_and(|top| path.starts_with(top)) || is_shared(path, places) {
                continue;
            }
            top = Some(path);
            add(path, entry.kind == Kind::Dir, &tree.entries[at + 1..]);
        }
    }
    names.iter().flat_map(|name| ways_to_say(name)).collect()
}

/// A maker's folder often holds just that of the product, as in `VideoLAN\VLC`.
fn only_folder<'a>(folder: &Path, inside: &'a [(PathBuf, Entry)]) -> Option<&'a OsStr> {
    let mut inside = inside
        .iter()
        .take_while(|(path, _)| path.starts_with(folder))
        .filter(|(path, _)| path.parent() == Some(folder));
    let (only, entry) = inside.next()?;
    let is_only = entry.kind == Kind::Dir && inside.next().is_none();
    is_only.then(|| only.file_name()).flatten()
}

/// The name, and what is left of it without the maker, the version and the like. Leaves out what
/// doesn't tell one tool from another.
fn ways_to_say(name: &str) -> Vec<String> {
    let mut names = vec![name.to_string(), short(name)];
    names.dedup();
    if !says_which(name) {
        names.clear();
    }
    names.retain(|name| says_which(name));
    names
}

/// `Microsoft VS Code` is `VS Code`, and both `Python312` and `Python 3.12.1 (64-bit)` are `Python`.
fn short(name: &str) -> String {
    const MAKERS: &[&str] = &["apple", "google", "microsoft", "mozilla"];
    const ENDINGS: &[&str] = &[
        "amd64",
        "arm64",
        "bit",
        "edition",
        "install",
        "installer",
        "setup",
        "user",
        "version",
        "win",
        "win32",
        "win64",
        "windows",
        "x64",
        "x86",
    ];
    let is_in = |list: &[&str], word: &str| list.contains(&word.to_lowercase().as_str());
    let mut words = words(name);
    while words.len() > 1 && is_in(MAKERS, words[0]) {
        words.remove(0);
    }
    while words.len() > 1
        && words
            .last()
            .is_some_and(|w| is_number(w) || is_in(ENDINGS, w))
    {
        words.pop();
    }
    if let Some(last) = words.last_mut() {
        let end = last.to_lowercase();
        let end = end.trim_end_matches("setup").trim_end_matches("installer");
        *last = last.get(..end.len()).unwrap_or(last);
        *last = last.trim_end_matches(|c: char| c.is_ascii_digit());
    }
    words.join(" ")
}

/// Such as `12` or `v3`.
fn is_number(word: &str) -> bool {
    let number = word.trim_start_matches(['v', 'V']);
    number.chars().all(|c| c.is_ascii_digit())
}

/// Words in the names of many programs, and of what they add to the system.
const DULL: &[&str] = &[
    "agent",
    "app",
    "application",
    "applications",
    "apps",
    "auto",
    "background",
    "browser",
    "client",
    "core",
    "current",
    "daemon",
    "desktop",
    "document",
    "driver",
    "file",
    "helper",
    "host",
    "init",
    "internal",
    "launch",
    "launcher",
    "link",
    "machine",
    "manager",
    "monitor",
    "open",
    "resources",
    "runtime",
    "server",
    "service",
    "services",
    "shell",
    "software",
    "standalone",
    "support",
    "task",
    "tasks",
    "tool",
    "tools",
    "update",
    "updater",
    "version",
    "versions",
    "web",
];

/// Whether a name tells one tool from another. `Microsoft Edge 120` doesn't, because every word in
/// it is a common one.
fn says_which(name: &str) -> bool {
    let is_common = |word: &str| {
        let word = word.to_lowercase();
        is_number(&word) || COMMON.contains(&word.as_str()) || DULL.contains(&word.as_str())
    };
    // A number in front isn't a version. `7-Zip` is a name.
    let words = words(name);
    if let [first, second, ..] = words[..]
        && is_number(first)
        && !is_number(second)
    {
        return true;
    }
    let mut words = name.split(|c: char| !c.is_alphanumeric());
    !is_common(name) && words.any(|w| !is_common(w) && !humps(w).into_iter().all(is_common))
}

/// The end of a path or a key.
fn last_part(id: &str) -> &str {
    id.rsplit(['/', '\\']).next().unwrap_or_default()
}

/// `GOPATH` belongs to Go.
fn without_ending(variable: &str) -> &str {
    let endings = ["PATH", "HOME", "ROOT", "DIR", "BIN"].iter();
    let mut names = endings.filter_map(|end| variable.strip_suffix(end));
    names.next().unwrap_or(variable)
}

/// The names in a registry key, without the folders that every program uses.
fn below_software(id: &str) -> Vec<&str> {
    let is_everyones = |key: &&str| {
        let key = key.to_lowercase();
        ["hkcu", "hklm", "software", "wow6432node", "classes"].contains(&key.as_str())
    };
    id.split('\\').skip_while(is_everyones).collect()
}

/// The name of a key that is directly in `Software\Classes`.
pub fn class_name(item: &SystemItem) -> Option<&str> {
    let (folder, name) = item.id.rsplit_once('\\')?;
    let folder = folder.to_lowercase().replace(r"\wow6432node\", r"\");
    let is_class = [r"hkcu\software\classes", r"hklm\software\classes"].contains(&folder.as_str());
    (item.kind == ItemKind::RegistryKey && is_class).then_some(name)
}

/// Windows calls the keys of Store apps `AppX` and a long run of random letters and digits.
fn is_store_app(key: &str) -> bool {
    let is_app = |start: &str| start.eq_ignore_ascii_case("appx");
    let run = key.chars().skip(4);
    key.get(..4).is_some_and(is_app) && run.take_while(|c| c.is_alphanumeric()).count() >= 20
}

/// Only letters and digits, all of them small.
fn plain(text: &str) -> String {
    let letters = text.chars().filter(|c| c.is_alphanumeric());
    letters.collect::<String>().to_lowercase()
}

/// Splits `VSCode.File-2` into `VSCode`, `File` and `2`.
fn words(text: &str) -> Vec<&str> {
    let words = text.split(|c: char| !c.is_alphanumeric());
    words.filter(|w| !w.is_empty()).flat_map(humps).collect()
}

/// Whether all of `name` is in `part`, with nothing in between: `7-Zip` is in `7-Zip.7z`, and
/// `VS Code` in `VSCodeSourceFile`.
fn holds(part: &str, name: &str) -> bool {
    let name = plain(name);
    let words = words(part);
    let starts_at = |start: usize| {
        let mut run = String::new();
        words[start..].iter().any(|word| {
            run += &plain(word);
            run == name || run.trim_end_matches(|c: char| c.is_ascii_digit()) == name
        })
    };
    name.chars().count() > 1 && (0..words.len()).any(starts_at)
}

/// `uv` matches `.uv` and `uv-cache` but not `louvre`. `docker` matches `DockerDesktop`, and
/// `python` matches `Python312`. But `node` doesn't match `nodemon`.
fn is_named(part: &str, name: &str) -> bool {
    let name = plain(name);
    if name.chars().count() < 2 {
        return false;
    }
    let same = |word: &str| {
        let word = plain(word);
        word == name || word.trim_end_matches(|c: char| c.is_ascii_digit()) == name
    };
    let mut words = part.split(|c: char| !c.is_alphanumeric());
    same(part) || words.any(|word| same(word) || humps(word).into_iter().any(same))
}

/// Splits `DockerDesktop` into `Docker` and `Desktop`.
fn humps(word: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut small = false;
    for (at, c) in word.char_indices() {
        if small && c.is_uppercase() {
            parts.push(&word[start..at]);
            start = at;
        }
        small = !c.is_uppercase();
    }
    parts.push(&word[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_whole_words_only() {
        for (part, name) in [
            (".uv", "uv"),
            ("uv-cache", "uv"),
            ("DockerDesktop", "docker"),
            ("Docker Desktop", "docker-desktop"),
            ("com.docker.docker.plist", "docker"),
            ("Python312", "python"),
            ("yarn.cmd", "yarn"),
        ] {
            assert!(is_named(part, name), "{part} {name}");
        }
        for (part, name) in [
            ("louvre", "uv"),
            ("nodemon", "node"),
            ("a", "a"),
            ("x", ""),
            ("docker", "docker-desktop"),
        ] {
            assert!(!is_named(part, name), "{part} {name}");
        }
    }

    /// `+` marks what must count as installed, `-` what must not. A `/` at the end is a folder.
    fn check(names: &[&str], paths: &str) {
        let dir = std::env::temp_dir().join("belongs");
        let places = Places::for_test(&dir);
        let own = Own {
            names: names.iter().map(|n| n.to_string()).collect(),
            folders: Vec::new(),
        };
        for line in paths.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (wanted, name) = line.split_once(' ').unwrap();
            let path = name
                .trim_end_matches('/')
                .split('/')
                .fold(dir.clone(), |p, part| p.join(part));
            let answer = belongs(&path, name.ends_with('/'), &own, &places);
            assert_eq!(answer, wanted == "+", "{names:?} {name}");
        }
    }

    #[test]
    fn package_managers_put_things_in_known_places() {
        check(
            &["typescript"],
            "+ home/AppData/Roaming/npm/tsc.cmd
             + home/AppData/Roaming/npm/node_modules/typescript/
             + home/AppData/Roaming/npm/node_modules/typescript/lib/new.js
             - home/AppData/Roaming/npm/node_modules/eslint/lib/new.js
             + home/.nvm/versions/node/v20/bin/tsc
             + home/.nvm/versions/node/v20/lib/node_modules/typescript/
             - home/.nvm/versions/node/v20/share/x",
        );
        check(
            &["ruff"],
            "+ home/AppData/Local/Programs/Python/Python312/Scripts/ruff.exe
             + home/.local/lib/python3.12/site-packages/ruff/
             + home/.local/share/uv/tools/ruff/
             + home/scoop/apps/ruff/
             + home/go/bin/ruff
             + home/bin/ruff
             - home/bin/my-script
             - home/scripts/ruff.sh",
        );
        check(
            &["wget"],
            "+ programs/homebrew/bin/wget
             + programs/homebrew/Cellar/wget/
             + programs/homebrew/share/man/man1/wget.1
             + programs/bin/anything
             + programs/apt/sources.list.d/x.list
             - programs/Other App/data/new",
        );
    }

    #[test]
    fn your_own_folders_are_never_the_tools() {
        check(
            &["docker", "node", "git"],
            "- home/docker-notes/plan.txt
             - home/notes-docker.txt
             - home/projects/docker/
             - home/projects/app/bin/docker
             - home/projects/app/node_modules/x/
             - home/projects/app/.git/objects/
             - home/.config/nvim/lua/docker.lua
             - home/.vscode/extensions/ms-docker/
             + home/.docker/config.json
             + home/Library/Preferences/com.docker.docker.plist
             - home/Library/Preferences/com.apple.finder.plist
             + home/brand-new-folder/",
        );
    }
}

use super::unix::{self, names_in, plain_name};
use super::{ItemKind, Scope, System, SystemItem, SystemState};
use super::{accounts, cron, run, sudo, system_program};
use crate::drives::{Drives, MACOS};
use crate::held;
use anyhow::bail;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct RealSystem;

/// All others are in `/Volumes`, together with sticks and network drives.
pub fn drives() -> Drives {
    Drives::new(vec!["/".into()], Vec::new(), &MACOS)
}

const HOMEBREW: [&str; 2] = ["/opt/homebrew", "/usr/local"];

/// The Homebrew folder that a package is in. Some computers have two.
fn brew_of(item: &SystemItem) -> Option<PathBuf> {
    let (prefix, name) = item.id.split_once(':')?;
    let shelf = if prefix == "cask" {
        "Caskroom"
    } else {
        "Cellar"
    };
    let mut folders = HOMEBREW.iter().map(PathBuf::from);
    folders.find(|folder| folder.join(shelf).join(name).exists())
}

/// What macOS knows about accounts or groups.
fn ask(what: &str, which: &[&str]) -> Option<String> {
    let done = Command::new(system_program("dscacheutil"))
        .args(["-q", what])
        .args(which)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&done.stdout).into_owned();
    (done.status.success() && !text.is_empty()).then_some(text)
}

fn startup_folders() -> Vec<PathBuf> {
    let mut folders = vec![
        "/Library/LaunchAgents".into(),
        "/Library/LaunchDaemons".into(),
    ];
    folders.extend(dirs::home_dir().map(|h| h.join("Library/LaunchAgents")));
    folders
}

impl System for RealSystem {
    fn read(&self) -> anyhow::Result<SystemState> {
        let mut state = SystemState::default();
        let (items, unread) = (&mut state.items, &mut state.unread);
        let mut add = |kind, id: String| {
            let value = String::new();
            items.insert(SystemItem { kind, id, value });
        };
        for folder in startup_folders() {
            let Ok(files) = names_in(&folder) else {
                unread.insert(ItemKind::Startup);
                continue;
            };
            // The Finder leaves one of those in many folders.
            let files = files
                .into_iter()
                .filter(|file| !file.ends_with(".DS_Store"));
            for file in files {
                add(ItemKind::Startup, file.to_string_lossy().into_owned());
            }
        }
        for brew in HOMEBREW {
            for (folder, prefix) in [("Cellar", "brew"), ("Caskroom", "cask")] {
                let Ok(packages) = names_in(&Path::new(brew).join(folder)) else {
                    unread.insert(ItemKind::Package);
                    continue;
                };
                for package in packages {
                    if let Some(name) = package.file_name().and_then(|n| n.to_str()) {
                        add(ItemKind::Package, format!("{prefix}:{name}"));
                    }
                }
            }
        }
        match (ask("user", &[]), ask("group", &["-a", "name", "admin"])) {
            (Some(list), Some(group)) => {
                let value = |start: &str| group.lines().find_map(|line| line.strip_prefix(start));
                let admins = accounts::Admins {
                    names: value("users: ")
                        .unwrap_or_default()
                        .split_whitespace()
                        .collect(),
                    groups: value("gid: ").map(str::trim).into_iter().collect(),
                };
                state.items.extend(accounts::in_list(&list, &admins, 500));
            }
            _ => {
                state.unread.insert(ItemKind::Account);
            }
        }
        cron::read(&mut state);
        Ok(state)
    }

    fn is_admin(&self) -> bool {
        unix::is_admin()
    }

    fn you(&self) -> Vec<String> {
        unix::you()
    }

    fn remove_path_entry(&mut self, _scope: Scope, entry: &str) -> anyhow::Result<()> {
        bail!("{entry}: PATH is set by settings files on macOS")
    }

    fn add_path_entry(&mut self, entry: &str) -> anyhow::Result<()> {
        bail!("{entry}: PATH is set by settings files on macOS")
    }

    fn remove_item(&mut self, item: &SystemItem, backup_dir: &Path) -> anyhow::Result<()> {
        match item.kind {
            // Stops it now. Its file is removed along with the other files.
            ItemKind::Startup => {
                let file = Path::new(&item.id);
                if !startup_folders().iter().any(|f| file.parent() == Some(f)) {
                    bail!("{} is not a startup item", item.id);
                }
                let stop = ["launchctl", "unload", &item.id];
                let is_for_all = file.starts_with("/Library");
                let user = match is_for_all {
                    true => None,
                    false => {
                        let owner = held::owner().0;
                        sudo::other_user(unix::is_admin(), owner, sudo::this_user())?
                    }
                };
                let Some(user) = user else {
                    let _ = run(stop[0], &stop[1..]);
                    return Ok(());
                };
                let id = user.id.to_string();
                let start = ["launchctl", "asuser", &id, "sudo", "-u", &user.name];
                sudo::stop_as(&user, &[&start[..], &stop].concat())
            }
            ItemKind::Package => {
                let kind = match item.id.split_once(':') {
                    Some(("brew", _)) => "--formula",
                    Some(("cask", _)) => "--cask",
                    _ => bail!("{} is not a known package", item.id),
                };
                let (Some(folder), Some((_, name))) = (brew_of(item), item.id.split_once(':'))
                else {
                    bail!("can't find the Homebrew that installed it");
                };
                let brew = folder.join("bin/brew");
                let brew = brew.to_string_lossy();
                let args = [&*brew, "uninstall", kind, plain_name(name)?];
                if !unix::is_admin() {
                    return run(args[0], &args[1..]);
                }
                // Any program of the user can change Homebrew, so it never runs with admin rights.
                // It would refuse that anyway.
                let Some(user) = sudo::this_user() else {
                    bail!(
                        "Homebrew can't be used by an administrator. Run this again as the user who \
                         has it"
                    );
                };
                run("sudo", &[&["-H", "-u", &user.name], &args[..]].concat())
            }
            ItemKind::ScheduledTask => cron::remove(item, backup_dir),
            _ => bail!("{} can't be removed on macOS", item.id),
        }
    }

    fn run_uninstaller(&mut self, command: &str) -> anyhow::Result<i32> {
        unix::run_uninstaller(command)
    }

    /// Links to a package are all over Homebrew's folder, so nothing in there may go.
    fn package_files(&self, item: &SystemItem) -> Vec<PathBuf> {
        if item.kind == ItemKind::Startup {
            return vec![item.id.clone().into()];
        }
        brew_of(item).into_iter().collect()
    }
}

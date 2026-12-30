use super::unix::{self, names_in, plain_name};
use super::{ItemKind, Scope, System, SystemItem, SystemState, accounts, cron, sudo};
use super::{installed_debian_packages, run, system_program};
use crate::drives::{Drives, from_mounts};
use crate::held;
use anyhow::bail;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct RealSystem;

pub fn drives() -> Drives {
    let mounts = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
    from_mounts(&String::from_utf8_lossy(&mounts))
}

/// These remove commands refuse when another package still needs this one. The friendlier ones,
/// such as `apt remove -y`, would take that other package away too.
/// Each package manager: its prefix, how to list packages, and how to remove one.
const MANAGERS: [(&str, &[&str], &[&str]); 3] = [
    (
        "apt",
        &[
            "dpkg-query",
            "-W",
            "-f",
            "${db:Status-Abbrev}\t${binary:Package}\n",
        ],
        &["dpkg", "--remove"],
    ),
    ("rpm", &["rpm", "-qa", "--qf", "%{NAME}\n"], &["rpm", "-e"]),
    (
        "pacman",
        &["pacman", "-Qq"],
        &["pacman", "-R", "--noconfirm"],
    ),
];

/// Where services are, and what goes in front of the names of those in there.
fn service_folders() -> Vec<(&'static str, PathBuf)> {
    let mut folders = vec![("", "/etc/systemd/system".into())];
    folders.extend(dirs::config_dir().map(|c| ("user:", c.join("systemd/user"))));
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
        for (prefix, folder) in service_folders() {
            let Ok(files) = names_in(&folder) else {
                unread.insert(ItemKind::Service);
                continue;
            };
            for file in files {
                if let Some(name) = file.file_name().and_then(|n| n.to_str())
                    && name.ends_with(".service")
                {
                    add(ItemKind::Service, format!("{prefix}{name}"));
                }
            }
        }
        for (prefix, list, _) in MANAGERS {
            let done = match Command::new(system_program(list[0]))
                .args(&list[1..])
                .output()
            {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Ok(done) if done.status.success() => done,
                _ => {
                    unread.insert(ItemKind::Package);
                    continue;
                }
            };
            let text = String::from_utf8_lossy(&done.stdout);
            let names = if prefix == "apt" {
                installed_debian_packages(&text)
            } else {
                text.lines().collect()
            };
            for name in names {
                add(ItemKind::Package, format!("{prefix}:{name}"));
            }
        }
        match std::fs::read("/etc/passwd") {
            Ok(list) => {
                let groups = std::fs::read("/etc/group").unwrap_or_default();
                let groups = String::from_utf8_lossy(&groups);
                let admins = accounts::members(&groups, &["admin", "sudo", "wheel"]);
                let list = String::from_utf8_lossy(&list);
                state.items.extend(accounts::in_list(&list, &admins, 1000));
            }
            Err(_) => {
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
        bail!("{entry}: PATH is set by settings files on Linux")
    }

    fn add_path_entry(&mut self, entry: &str) -> anyhow::Result<()> {
        bail!("{entry}: PATH is set by settings files on Linux")
    }

    fn remove_item(&mut self, item: &SystemItem, backup_dir: &Path) -> anyhow::Result<()> {
        match item.kind {
            // Stops it and turns it off. Its file is removed along with the other files.
            ItemKind::Service => {
                let Some(name) = item.id.strip_prefix("user:") else {
                    let _ = run("systemctl", &["disable", "--now", plain_name(&item.id)?]);
                    return Ok(());
                };
                let stop = ["systemctl", "--user", "disable", "--now", plain_name(name)?];
                let owner = held::owner().0;
                let user = sudo::other_user(unix::is_admin(), owner, sudo::this_user())?;
                let Some(user) = user else {
                    let _ = run(stop[0], &stop[1..]);
                    return Ok(());
                };
                let folder = format!("XDG_RUNTIME_DIR=/run/user/{}", user.id);
                let start = ["sudo", "-u", &user.name, "env", &folder];
                sudo::stop_as(&user, &[&start[..], &stop].concat())
            }
            ItemKind::Package => {
                let (prefix, name) = item.id.split_once(':').unwrap_or_default();
                let Some((_, _, remove)) = MANAGERS.iter().find(|m| m.0 == prefix) else {
                    bail!("{} is not a known package", item.id);
                };
                run(remove[0], &[&remove[1..], &[plain_name(name)?]].concat())
            }
            ItemKind::ScheduledTask => cron::remove(item, backup_dir),
            _ => bail!("{} can't be removed on Linux", item.id),
        }
    }

    fn run_uninstaller(&mut self, command: &str) -> anyhow::Result<i32> {
        unix::run_uninstaller(command)
    }

    fn package_files(&self, item: &SystemItem) -> Vec<PathBuf> {
        if item.kind == ItemKind::Service {
            let (prefix, name) = match item.id.strip_prefix("user:") {
                Some(name) => ("user:", name),
                None => ("", item.id.as_str()),
            };
            let folders = service_folders().into_iter();
            let folders = folders.filter(|folder| folder.0 == prefix);
            return folders.map(|(_, folder)| folder.join(name)).collect();
        }
        let args: &[&str] = match item.id.split_once(':') {
            Some(("apt", _)) => &["dpkg-query", "-L"],
            Some(("rpm", _)) => &["rpm", "-ql"],
            Some(("pacman", _)) => &["pacman", "-Qlq"],
            _ => return Vec::new(),
        };
        let mut files = listed(item, args);
        // Folders are listed too, even `/etc`. Those are shared with other programs.
        files.retain(|f| std::fs::symlink_metadata(f).is_ok_and(|m| !m.is_dir()));
        files
    }

    /// Without these files, installing the package again would leave its settings out.
    fn package_settings(&self, item: &SystemItem) -> Vec<PathBuf> {
        if !item.id.starts_with("apt:") {
            return Vec::new();
        }
        listed(item, &["dpkg-query", "-W", "-f", "${Conffiles}\n"])
    }
}

/// Runs a command that lists the files of a package. Each line starts with one, after some spaces.
fn listed(item: &SystemItem, command: &[&str]) -> Vec<PathBuf> {
    let name = item.id.split_once(':').map_or("", |(_, name)| name);
    let Ok(name) = plain_name(name) else {
        return Vec::new();
    };
    let done = Command::new(system_program(command[0]))
        .args(&command[1..])
        .arg(name)
        .output();
    let Ok(done) = done else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&done.stdout);
    let with_hash = command.contains(&"-W");
    let path = |line: &str| {
        let line = line.trim();
        // dpkg puts a check sum after the name of a settings file.
        let path = match line.split_once(' ') {
            Some((path, _)) if with_hash => path,
            _ => line,
        };
        path.starts_with('/').then(|| PathBuf::from(path))
    };
    text.lines().filter_map(path).collect()
}

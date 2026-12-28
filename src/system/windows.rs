use super::{AS_ADMIN, expand, may_remove_key, needs_elevation, run, split_command};
use super::{ItemKind, Scope, System, SystemItem, SystemState, UNKNOWN};
use super::{only_known_keys, store_apps, system_program, with_entry, without_entry};
use crate::drives::{Drives, WINDOWS};
use crate::group::Group;
use crate::held::Folder;
use crate::places::{is_inside, same_path};
use crate::run::random_number;
use anyhow::{Context, bail};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, QueryDosDeviceW,
};
use windows::core::HSTRING;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_EXPAND_SZ};
use winreg::types::FromRegValue;
use winreg::{RegKey, RegValue};

const USER_ENV: &str = r"HKCU\Environment";
const MACHINE_ENV: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
const SERVICES: &str = r"HKLM\SYSTEM\CurrentControlSet\Services";
const SOFTWARE: [&str; 3] = [
    r"HKCU\Software",
    r"HKLM\Software",
    r"HKLM\Software\WOW6432Node",
];

pub struct RealSystem;

impl System for RealSystem {
    fn read(&self) -> anyhow::Result<SystemState> {
        let mut state = SystemState::default();
        for scope in [Scope::User, Scope::Machine] {
            let Ok(found) = values(env_key(scope)) else {
                state.unread.insert(ItemKind::EnvVar(scope));
                continue;
            };
            for (name, value) in found {
                if name.eq_ignore_ascii_case("Path") {
                    let entries = value.split(';').filter(|e| !e.trim().is_empty());
                    state.path.extend(entries.map(|e| (scope, e.to_string())));
                } else {
                    state
                        .items
                        .insert(item(ItemKind::EnvVar(scope), name, value));
                }
            }
        }
        let items = &mut state.items;
        let mut note = |kind, done: io::Result<()>| {
            if done.is_err() {
                state.unread.insert(kind);
            }
        };
        note(ItemKind::Service, read_services(items));
        for base in SOFTWARE {
            note(ItemKind::InstalledProgram, read_programs(base, items));
            note(ItemKind::Startup, read_startup(base, items));
            note(ItemKind::RegistryKey, read_keys(base, items));
        }
        note(ItemKind::InstalledProgram, read_store_apps(items));
        note(ItemKind::ScheduledTask, read_tasks(items));
        Ok(state)
    }

    fn is_admin(&self) -> bool {
        RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags("SOFTWARE", KEY_WRITE)
            .is_ok()
    }

    fn remove_path_entry(&mut self, scope: Scope, entry: &str) -> anyhow::Result<()> {
        let key = open(env_key(scope), KEY_READ | KEY_WRITE)?;
        let mut raw = key.get_raw_value("Path")?;
        let now = String::from_reg_value(&raw)?;
        let new = without_entry(&now, entry, ';')
            .with_context(|| format!("{entry} is no longer on the PATH"))?;
        // Keep the registry type: %VARIABLES% only work in one of the two.
        raw.bytes = registry_text(&new);
        key.set_raw_value("Path", &raw)?;
        announce_change();
        Ok(())
    }

    fn add_path_entry(&mut self, entry: &str) -> anyhow::Result<()> {
        let key = open(env_key(Scope::User), KEY_READ | KEY_WRITE)?;
        let mut raw = match key.get_raw_value("Path") {
            Err(e) if e.kind() == ErrorKind::NotFound => RegValue {
                bytes: registry_text(""),
                vtype: REG_EXPAND_SZ,
            },
            found => found?,
        };
        let now = String::from_reg_value(&raw)?;
        raw.bytes = registry_text(&with_entry(&now, entry, ';'));
        key.set_raw_value("Path", &raw)?;
        announce_change();
        Ok(())
    }

    fn remove_item(&mut self, item: &SystemItem, backup_dir: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(backup_dir)?;
        match item.kind {
            ItemKind::RegistryKey | ItemKind::InstalledProgram => {
                if !may_remove_key(&item.id) {
                    bail!("{} is not a program's own registry key", item.id);
                }
                save_key(&item.id, backup_dir)?;
                if item.kind == ItemKind::InstalledProgram {
                    let (hive, key) = hive_and_key(&item.id)?;
                    return Ok(hive.delete_subkey_all(key)?);
                }
                let mut keys = self.keys_inside(&item.id)?;
                only_known_keys(item, &keys)?;
                keys.push(item.id.clone());
                // Windows refuses to delete a key this way if there is still one in it. So what
                // appears right now isn't lost.
                keys.sort_by_key(|id| Reverse(id.matches('\\').count()));
                for id in &keys {
                    let (hive, key) = hive_and_key(id)?;
                    hive.delete_subkey(key)?;
                }
                Ok(())
            }
            ItemKind::EnvVar(scope) => {
                save_note(item, backup_dir)?;
                open(env_key(scope), KEY_WRITE)?.delete_value(&item.id)?;
                announce_change();
                Ok(())
            }
            ItemKind::Startup => {
                save_note(item, backup_dir)?;
                let (key, name) = item.id.rsplit_once('\\').context("bad startup entry")?;
                let allowed = SOFTWARE.iter().flat_map(|base| run_keys(base));
                if !allowed.into_iter().any(|k| k.eq_ignore_ascii_case(key)) {
                    bail!("{} is not a startup entry", item.id);
                }
                Ok(open(key, KEY_WRITE)?.delete_value(name)?)
            }
            ItemKind::Service => {
                save_key(&format!("{SERVICES}\\{}", item.id), backup_dir)?;
                // It may not be running, so a failure to stop it is fine.
                let _ = run("sc.exe", &["stop", &item.id]);
                run("sc.exe", &["delete", &item.id])
            }
            ItemKind::ScheduledTask => {
                save_task(&item.id, backup_dir)?;
                run("schtasks", &["/delete", "/tn", &item.id, "/f"])
            }
            ItemKind::Package => bail!("packages aren't tracked on Windows"),
        }
    }

    fn find_uninstaller(&self, program: &str) -> Option<PathBuf> {
        find_program(program, &std::env::var_os("PATH").unwrap_or_default())
    }

    fn is_from_an_admin(&self, program: &Path) -> bool {
        // Not in every folder of Windows: any program can write to some of them.
        let system = system_folder();
        let is_from_windows = system.ancestors().take(2).any(|folder| {
            let its_own = program.parent();
            its_own.is_some_and(|its_own| same_path(its_own, folder))
        });
        let mut parts = program.components();
        !parts.any(|part| part == Component::ParentDir)
            && (is_from_windows || folders_of_admins().iter().any(|f| is_inside(program, f)))
    }

    fn keys_inside(&self, key: &str) -> anyhow::Result<Vec<String>> {
        /// Only a key that leads back to itself has more.
        const MOST: usize = 100_000;
        let mut all: Vec<String> = Vec::new();
        let mut next = vec![key.to_string()];
        while let Some(id) = next.pop() {
            let inside = subkeys(&id)?;
            let inside = inside.into_iter().map(|name| format!("{id}\\{name}"));
            next.extend(inside.clone());
            all.extend(inside);
            if all.len() > MOST {
                bail!("there is too much in {key}");
            }
        }
        Ok(all)
    }

    fn task_program(&self, task: &SystemItem) -> Option<String> {
        super::program_in_task(&task_xml(&task.id).ok()?)
    }

    fn run_uninstaller(&mut self, command: &str) -> anyhow::Result<i32> {
        let (program, rest) = split_command(command);
        if !Path::new(&program).is_absolute() {
            bail!("can't find {program}");
        }
        let group = Group::new();
        match Command::new(&program).raw_arg(rest).status() {
            Err(e) if needs_elevation(&e) => {
                bail!("this uninstaller needs admin rights: {program}\n{AS_ADMIN}")
            }
            done => {
                let status = done.with_context(|| format!("couldn't start {program}"))?;
                if group.is_some_and(|group| !group.wait_for_the_rest("uninstall", || false)) {
                    bail!(
                        "the uninstaller is still working, so nothing else was removed. Run this \
                         again when it's done"
                    );
                }
                Ok(status.code().unwrap_or(-1))
            }
        }
    }
}

/// Usually `C:\Windows\System32`. Asks Windows, because any program can change the variables.
pub fn system_folder() -> PathBuf {
    let mut name = [0; 260];
    // SAFETY: `name` is a valid place to write, and its real length goes along.
    let length = unsafe { GetSystemDirectoryW(name.as_mut_ptr(), name.len() as u32) } as usize;
    match name.get(..length) {
        Some(name) if length > 0 => OsString::from_wide(name).into(),
        _ => r"C:\Windows\System32".into(),
    }
}

/// Where programs for everyone go, `ProgramData` first. Not from the variables with these names,
/// for the same reason, and not from `SHGetKnownFolderPath`, which looks at `SystemDrive`.
pub fn program_folders() -> [PathBuf; 3] {
    const VERSION: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion";
    const PROFILES: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";
    [
        (PROFILES, "ProgramData", r"%SystemDrive%\ProgramData"),
        (VERSION, "ProgramFilesDir", r"%SystemDrive%\Program Files"),
        (
            VERSION,
            "ProgramFilesDir (x86)",
            r"%SystemDrive%\Program Files (x86)",
        ),
    ]
    .map(|(key, name, usual)| {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(key);
        let folder: io::Result<String> = key.and_then(|key| key.get_value(name));
        expand(folder.as_deref().unwrap_or(usual)).into()
    })
}

/// The disks that are always there. This only asks for their letters, so it doesn't wake up any.
pub fn drives() -> Drives {
    const FIXED: u32 = 3;
    // SAFETY: takes nothing and can't fail.
    let letters = unsafe { GetLogicalDrives() };
    let there = (0..26u8).filter(|n| letters & (1 << n) != 0);
    let names = there.map(|n| format!("{}:", char::from(b'A' + n)));
    let is_built_in = |name: &String| {
        let mut target = [0; 1024];
        // SAFETY: both names outlive the calls, and the real length of `target` goes along.
        let (kind, length) = unsafe {
            let kind = GetDriveTypeW(&HSTRING::from(format!("{name}\\")));
            (
                kind,
                QueryDosDeviceW(&HSTRING::from(name), Some(&mut target)),
            )
        };
        let target = String::from_utf16_lossy(&target[..length as usize]);
        // `subst` gives a folder a letter. What is in there would count twice.
        kind == FIXED && !target.starts_with(r"\??\")
    };
    let tops = names
        .filter(is_built_in)
        .map(|name| format!("{name}\\").into());
    Drives::new(tops.collect(), Vec::new(), &WINDOWS)
}

/// The number that a disk got when it was formatted. Google Drive and others pretend to be a
/// built-in disk, but don't say that they have one of the systems that Windows can run from.
pub fn number_of_disk(top: &Path) -> Option<u64> {
    let (mut number, mut kind) = (0, [0; 32]);
    // SAFETY: the name outlives the call, and so do the places to write to.
    let known = unsafe {
        let top = HSTRING::from(top.as_os_str());
        GetVolumeInformationW(&top, None, Some(&mut number), None, None, Some(&mut kind))
    };
    known.ok()?;
    let kind = String::from_utf16_lossy(&kind);
    let kind = kind.trim_end_matches('\0');
    ["NTFS", "ReFS"].contains(&kind).then_some(number.into())
}

/// Many uninstall commands only say `MsiExec.exe`. Any program can add to the PATH, so that comes
/// after the folder of Windows.
fn find_program(program: &str, path: &OsStr) -> Option<PathBuf> {
    let program = expand(program);
    let mut found = if program.contains(['\\', '/']) {
        PathBuf::from(program)
    } else {
        let ours = system_program(&program);
        let mut on_path = which::which_in_all(&program, Some(path), system_folder())
            .into_iter()
            .flatten();
        match ours.is_file() {
            true => ours,
            false => on_path.find(|file| file.is_absolute())?,
        }
    };
    // Windows adds this by itself.
    if found.extension().is_none() {
        found.set_extension("exe");
    }
    (found.is_absolute() && found.is_file()).then_some(found)
}

/// Where only administrators can put programs, so not `ProgramData`. Asks the part of the registry
/// that is theirs too.
fn folders_of_admins() -> Vec<PathBuf> {
    let Ok(key) = open(r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion", KEY_READ) else {
        return Vec::new();
    };
    ["ProgramFilesDir", "ProgramFilesDir (x86)"]
        .iter()
        .filter_map(|name| key.get_value::<String, _>(name).ok())
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .collect()
}

fn item(kind: ItemKind, id: String, value: String) -> SystemItem {
    SystemItem { kind, id, value }
}

fn env_key(scope: Scope) -> &'static str {
    match scope {
        Scope::User => USER_ENV,
        Scope::Machine => MACHINE_ENV,
    }
}

fn hive_and_key(id: &str) -> anyhow::Result<(RegKey, &str)> {
    match id.split_once('\\') {
        Some(("HKCU", key)) => Ok((RegKey::predef(HKEY_CURRENT_USER), key)),
        Some(("HKLM", key)) => Ok((RegKey::predef(HKEY_LOCAL_MACHINE), key)),
        _ => bail!("{id} is not a registry key this tool handles"),
    }
}

fn open(id: &str, access: u32) -> anyhow::Result<RegKey> {
    let (hive, key) = hive_and_key(id)?;
    Ok(hive.open_subkey_with_flags(key, access)?)
}

/// Opens a key to look at it. A missing one is `None`.
fn look(id: &str) -> io::Result<Option<RegKey>> {
    let (hive, key) = hive_and_key(id).map_err(io::Error::other)?;
    match hive.open_subkey_with_flags(key, KEY_READ) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        found => found.map(Some),
    }
}

fn subkeys(id: &str) -> io::Result<Vec<String>> {
    look(id)?.map_or_else(|| Ok(Vec::new()), |key| key.enum_keys().collect())
}

fn values(id: &str) -> io::Result<Vec<(String, String)>> {
    let Some(key) = look(id)? else {
        return Ok(Vec::new());
    };
    let text = |v| String::from_reg_value(&v).unwrap_or_default();
    let all = key.enum_values().map(|found| {
        let (name, value) = found?;
        Ok((name, text(value)))
    });
    all.collect()
}

fn read_services(items: &mut BTreeSet<SystemItem>) -> io::Result<()> {
    /// Copies Windows makes at every sign-in, with a random ending.
    const PER_SIGN_IN: u32 = 0x80;
    for name in subkeys(SERVICES)? {
        let key = match look(&format!("{SERVICES}\\{name}")) {
            Ok(Some(key)) => key,
            Ok(None) => continue,
            Err(_) => {
                items.insert(item(ItemKind::Service, name, UNKNOWN.into()));
                continue;
            }
        };
        let kind: u32 = key.get_value("Type").unwrap_or(PER_SIGN_IN);
        if kind & PER_SIGN_IN == 0 {
            let path = key.get_value("ImagePath").unwrap_or_default();
            items.insert(item(ItemKind::Service, name, path));
        }
    }
    Ok(())
}

fn read_programs(base: &str, items: &mut BTreeSet<SystemItem>) -> io::Result<()> {
    let folder = format!(r"{base}\Microsoft\Windows\CurrentVersion\Uninstall");
    for name in subkeys(&folder)? {
        let id = format!("{folder}\\{name}");
        let key = match look(&id) {
            Ok(Some(key)) => key,
            Ok(None) => continue,
            Err(_) => {
                items.insert(item(ItemKind::InstalledProgram, id, UNKNOWN.into()));
                continue;
            }
        };
        let title: String = key.get_value("DisplayName").unwrap_or(name);
        let command: String = key.get_value("UninstallString").unwrap_or_default();
        let folder: String = key.get_value("InstallLocation").unwrap_or_default();
        let value = [title, command, folder].map(|text| text.trim().replace('\n', " "));
        let value = value.join("\n").trim_end_matches('\n').to_string();
        items.insert(item(ItemKind::InstalledProgram, id, value));
    }
    Ok(())
}

fn read_store_apps(items: &mut BTreeSet<SystemItem>) -> io::Result<()> {
    const PACKAGES: &str = r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
    let shell = system_folder().join(r"WindowsPowerShell\v1.0\powershell.exe");
    items.extend(store_apps(&subkeys(PACKAGES)?, &shell));
    Ok(())
}

fn run_keys(base: &str) -> [String; 2] {
    ["Run", "RunOnce"].map(|k| format!(r"{base}\Microsoft\Windows\CurrentVersion\{k}"))
}

fn read_startup(base: &str, items: &mut BTreeSet<SystemItem>) -> io::Result<()> {
    for key in run_keys(base) {
        for (name, value) in values(&key)? {
            items.insert(item(ItemKind::Startup, format!("{key}\\{name}"), value));
        }
    }
    Ok(())
}

fn read_keys(base: &str, items: &mut BTreeSet<SystemItem>) -> io::Result<()> {
    let mut add = |id: String, value: &str| {
        if may_remove_key(&id) {
            items.insert(item(ItemKind::RegistryKey, id, value.into()));
        }
    };
    for vendor in subkeys(base)? {
        let id = format!("{base}\\{vendor}");
        let is_classes = vendor.eq_ignore_ascii_case("Classes");
        let mut value = "";
        if is_classes || may_remove_key(&id) {
            match subkeys(&id) {
                Ok(products) => {
                    for product in products {
                        add(format!("{id}\\{product}"), "");
                    }
                }
                Err(error) if is_classes => return Err(error),
                // The key is known, but not what is in it.
                Err(_) => value = UNKNOWN,
            }
        }
        add(id, value);
    }
    Ok(())
}

fn read_tasks(items: &mut BTreeSet<SystemItem>) -> io::Result<()> {
    // The registry copy of this list is only readable with admin rights.
    let done = Command::new(system_program("schtasks"))
        .args(["/query", "/fo", "csv", "/nh"])
        .output()?;
    if !done.status.success() {
        return Err(io::Error::other("schtasks failed"));
    }
    for line in String::from_utf8_lossy(&done.stdout).lines() {
        if let Some((name, _)) = line.strip_prefix('"').and_then(|l| l.split_once('"'))
            && name.starts_with('\\')
        {
            items.insert(item(ItemKind::ScheduledTask, name.into(), String::new()));
        }
    }
    Ok(())
}

fn free_file(backup_dir: &Path, name: &str, ending: &str) -> PathBuf {
    (1..)
        .map(|n| backup_dir.join(format!("{name}-{n}.{ending}")))
        .find(|file| std::fs::symlink_metadata(file).is_err())
        .unwrap()
}

/// Saves a registry key with everything in it. A double click on the file puts it back.
fn save_key(id: &str, backup_dir: &Path) -> anyhow::Result<()> {
    // `reg` follows links. So it gets a name that nobody can guess, and put a link there.
    let new = backup_dir.join(format!("{:016x}.reg", random_number()));
    run("reg", &["export", id, &new.to_string_lossy(), "/y"])?;
    Ok(std::fs::rename(
        new,
        free_file(backup_dir, "registry", "reg"),
    )?)
}

/// Saves a scheduled task. `schtasks /create /xml` or the Task Scheduler puts it back.
fn save_task(name: &str, backup_dir: &Path) -> anyhow::Result<()> {
    let own_file = system_folder()
        .join("Tasks")
        .join(name.trim_start_matches('\\'));
    let xml = match std::fs::read(own_file) {
        Ok(xml) => xml,
        // Not everyone may read that file, so ask Windows for the same text.
        Err(_) => {
            let text = task_xml(name).context("couldn't save a copy of this task first")?;
            // It calls itself UTF-16, and is only accepted back if it is.
            let wide = "\u{feff}".encode_utf16().chain(text.trim().encode_utf16());
            wide.flat_map(u16::to_le_bytes).collect()
        }
    };
    let mut file = File::create_new(free_file(backup_dir, "task", "xml"))?;
    Ok(file.write_all(&xml)?)
}

fn task_xml(name: &str) -> anyhow::Result<String> {
    let done = Command::new(system_program("schtasks"))
        .args(["/query", "/tn", name, "/xml"])
        .output()?;
    if !done.status.success() || done.stdout.is_empty() {
        bail!("Windows doesn't describe the task {name}");
    }
    Ok(String::from_utf8_lossy(&done.stdout).into_owned())
}

/// Writes down a small setting before it is removed, so it can be put back by hand.
fn save_note(item: &SystemItem, backup_dir: &Path) -> anyhow::Result<()> {
    let mut file = Folder::unheld(backup_dir)?.open_or_create("settings.jsonl")?;
    file.seek(SeekFrom::End(0))?;
    Ok(writeln!(file, "{}", serde_json::to_string(item)?)?)
}

/// Text the way the registry keeps it.
fn registry_text(text: &str) -> Cow<'static, [u8]> {
    let letters = text.encode_utf16().chain([0]);
    letters.flat_map(u16::to_le_bytes).collect()
}

/// Tells open programs that PATH or another variable changed, so new terminals see it.
fn announce_change() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendMessageTimeoutW(
            window: isize,
            message: u32,
            wparam: usize,
            lparam: *const u16,
            flags: u32,
            timeout_ms: u32,
            result: *mut usize,
        ) -> isize;
    }
    const EVERY_WINDOW: isize = 0xffff;
    const SETTING_CHANGED: u32 = 0x1a;
    const SKIP_IF_STUCK: u32 = 0x2;
    let what: Vec<u16> = "Environment\0".encode_utf16().collect();
    let mut result = 0;
    // SAFETY: `what` ends in a zero and outlives the call, and `result` is a valid place to write.
    unsafe {
        SendMessageTimeoutW(
            EVERY_WINDOW,
            SETTING_CHANGED,
            0,
            what.as_ptr(),
            SKIP_IF_STUCK,
            1000,
            &mut result,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::link_dir;
    use std::fs;

    /// Any program can put a folder on the PATH, with one of its own in it.
    #[test]
    fn uninstallers_without_a_folder_are_the_ones_from_windows() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["msiexec.exe", "own.exe"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let find = |name: &str| find_program(name, dir.path().as_os_str());
        for name in ["MsiExec.exe", "msiexec", "rundll32"] {
            let found = find(name).unwrap();
            assert_eq!(found.parent(), Some(&*system_folder()), "{found:?}");
        }
        let own = dir.path().join("own.exe");
        assert_eq!(find("own.exe").as_ref(), Some(&own));
        assert_eq!(find(own.to_str().unwrap()).as_ref(), Some(&own));
        let short = own.with_extension("");
        assert_eq!(find(short.to_str().unwrap()).as_ref(), Some(&own));
        for name in [
            "no-such.exe",
            r"C:\no-such-folder\x.exe",
            "C:own.exe",
            r"x\own.exe",
            "",
        ] {
            assert_eq!(find(name), None, "{name}");
        }
        // Wherever we are, a folder that only counts from there isn't used.
        assert_eq!(find_program("own.exe", ".;x".as_ref()), None);
    }

    #[test]
    fn knows_where_only_administrators_can_put_programs() {
        let is_fine = |path: &str| RealSystem.is_from_an_admin(path.as_ref());
        for path in [r"C:\Windows\System32\msiexec.exe", r"C:\Windows\x.exe"] {
            assert!(is_fine(path), "{path}");
        }
        let programs = folders_of_admins();
        assert!(!programs.is_empty());
        for folder in programs {
            assert!(RealSystem.is_from_an_admin(&folder.join(r"Demo\x.exe")));
        }
        for path in [
            r"C:\Windows\Temp\x.exe",
            r"C:\Windows\System32\spool\drivers\color\x.exe",
            r"C:\Windows\System32\..\..\Demo\x.exe",
            r"C:\Program Files\..\Demo\x.exe",
            r"C:\Program Files Demo\x.exe",
            r"C:\Users\Public\x.exe",
            "x.exe",
        ] {
            assert!(!is_fine(path), "{path}");
        }
    }

    /// Any program can put a link in the folder with the backups.
    #[test]
    fn a_copy_is_never_saved_where_a_link_leads() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        for folder in ["backup", "elsewhere"] {
            fs::create_dir(path(folder)).unwrap();
        }
        link_dir(&path("elsewhere"), &path("backup").join("task-1.xml"));
        fs::remove_dir(path("elsewhere")).unwrap();
        let free = free_file(&path("backup"), "task", "xml");
        assert_eq!(free, path("backup").join("task-2.xml"));

        let note = |id: &str| {
            let startup = item(ItemKind::Startup, id.into(), String::new());
            save_note(&startup, &path("backup"))
        };
        note("one").unwrap();
        note("two").unwrap();
        let notes = path("backup").join("settings.jsonl");
        let text = fs::read_to_string(&notes).unwrap();
        assert!(text.lines().count() == 2 && text.contains("one"), "{text}");
        fs::remove_file(&notes).unwrap();
        // Windows only allows this kind to administrators, such as on GitHub, and to developers.
        if std::os::windows::fs::symlink_file(path("system"), &notes).is_ok() {
            assert!(note("three").is_err());
            assert!(!path("system").exists());
        }
    }
}

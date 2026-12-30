use super::accounts::account;
use super::{AS_ADMIN, expand, may_remove_key, needs_elevation, run, split_command};
use super::{Commands, commands_in, defender, signature, with_commands};
use super::{ItemKind, Protection, Scope, Signature, System, SystemItem, SystemState, UNKNOWN};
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
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink};
use windows::core::{HSTRING, Interface};
use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    FILTER_NORMAL_ACCOUNT, NetApiBufferFree, NetUserEnum, UF_ACCOUNTDISABLE, USER_INFO_1,
    USER_PRIV_ADMIN,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;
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

/// Events from a log of Windows as XML, the oldest one first. `None` if it can't be read, which isn't the
/// same as no events.
fn events(log: &str, query: &str) -> Option<String> {
    let done = Command::new(system_program("wevtutil"))
        .args(["qe", log, &format!("/q:{query}"), "/f:xml", "/uni:true"])
        .output()
        .ok()
        .filter(|done| done.status.success())?;
    let (letters, _) = done.stdout.as_chunks();
    let letters = letters.iter().map(|two| u16::from_le_bytes(*two));
    Some(String::from_utf16_lossy(&letters.collect::<Vec<_>>()))
}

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
        note(ItemKind::Account, read_accounts(items));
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
            ItemKind::Account => bail!("accounts are never removed"),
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

    fn commands_of_tasks(&self) -> Option<Commands> {
        Some(commands_in(
            &ask_for_tasks("/xml", "").ok()?,
            parts_of_a_program,
        ))
    }

    fn commands_of_services(&self, state: &SystemState) -> Commands {
        let items = state.items.iter();
        let services = items.filter(|item| item.kind == ItemKind::Service);
        let commands = services.filter_map(|service| {
            let command = behind_a_service(service)?;
            Some((service.id.clone(), BTreeSet::from([command])))
        });
        commands.collect()
    }

    fn you(&self) -> Vec<String> {
        let mut name = [0; 257];
        let mut length = name.len() as u32;
        // SAFETY: the place to write to is ours, with its real length.
        let done = unsafe { GetUserNameW(name.as_mut_ptr(), &mut length) };
        let letters = name.iter().take_while(|letter| **letter != 0);
        let name = String::from_utf16_lossy(&letters.copied().collect::<Vec<_>>());
        (done != 0).then_some(name).into_iter().collect()
    }

    fn starts(&self, state: &SystemState, tasks: &Commands) -> Vec<SystemItem> {
        let mut all = with_commands(state, tasks);
        all.extend(
            startup_folders()
                .iter()
                .flat_map(|folder| files_that_start(folder)),
        );
        all
    }

    fn signature(&self, program: &Path) -> Signature {
        signature::of(program)
    }

    fn protection(&self, within_ms: i64) -> Option<Vec<Protection>> {
        let numbers = [1116, 1117, 5000, 5001, 5007].map(|number| format!("EventID={number}"));
        let query = format!(
            "*[System[({}) and TimeCreated[timediff(@SystemTime) <= {within_ms}]]]",
            numbers.join(" or ")
        );
        let log = "Microsoft-Windows-Windows Defender/Operational";
        Some(defender::in_log(&events(log, &query)?))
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
    let text = |v| until_zero(String::from_reg_value(&v).unwrap_or_default());
    let all = key.enum_values().map(|found| {
        let (name, value) = found?;
        Ok((name, text(value)))
    });
    all.collect()
}

/// Windows reads no further. Something else after it would only be there for us.
fn until_zero(mut text: String) -> String {
    text.truncate(text.find('\0').unwrap_or(text.len()));
    text
}

fn text_in(key: &RegKey, name: &str) -> Option<String> {
    key.get_value(name).ok().map(until_zero)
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
            let path = text_in(&key, "ImagePath").unwrap_or_default();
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
    for line in ask_for_tasks("/fo csv /nh", "")?.lines() {
        if let Some((name, _)) = line.strip_prefix('"').and_then(|l| l.split_once('"'))
            && name.starts_with('\\')
        {
            items.insert(item(ItemKind::ScheduledTask, name.into(), String::new()));
        }
    }
    Ok(())
}

/// This program writes in the alphabet of its window, and most of those lack many letters. So it gets a
/// window of its own, which nobody sees, with an alphabet that has them all. `!TASK!` in `how` stands for
/// `name`. Anyone can choose that one, and `cmd` only fills it in after it has read the whole line.
fn ask_for_tasks(how: &str, name: &str) -> io::Result<String> {
    const NO_WINDOW: u32 = 0x0800_0000;
    const ALL_LETTERS: u32 = 65001;
    let folder = system_folder();
    let folder = folder.display();
    let command = format!(
        "/d /v:on /c \"\"{folder}\\chcp.com\" {ALL_LETTERS} >nul && \"{folder}\\schtasks.exe\" /query {how}\""
    );
    let done = Command::new(system_program("cmd"))
        .raw_arg(command)
        .env("TASK", name)
        .creation_flags(NO_WINDOW)
        .output()?;
    match done.status.success() {
        true => Ok(console_text(&done.stdout)),
        false => Err(io::Error::other("schtasks failed")),
    }
}

/// Programs for the console write in its own old alphabet, except for some that write UTF-8.
fn console_text(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.into();
    }
    let Ok(length) = i32::try_from(bytes.len()) else {
        return String::from_utf8_lossy(bytes).into();
    };
    // One byte never becomes more than one of these.
    let mut letters = vec![0; bytes.len()];
    // SAFETY: both places are ours, with their real lengths.
    let count = unsafe {
        MultiByteToWideChar(
            CP_OEMCP,
            0,
            bytes.as_ptr(),
            length,
            letters.as_mut_ptr(),
            length,
        )
    };
    String::from_utf16_lossy(&letters[..usize::try_from(count).unwrap_or_default()])
}

/// The programs behind a number such as `{0F87369F-...}`. Yours come before those for everyone, but not for
/// a task with admin rights. So all of them count.
fn parts_of_a_program(number: &str) -> Vec<String> {
    let bases = [r"HKCU\Software\Classes", r"HKLM\Software\Classes"];
    let keys = bases.iter().flat_map(|base| {
        ["InprocServer32", "LocalServer32"].map(|kind| format!(r"{base}\CLSID\{number}\{kind}"))
    });
    let command = |id: String| {
        let key = look(&id).ok()??;
        let command = text_in(&key, "")?;
        let command = command.trim();
        if command.is_empty() {
            return None;
        }
        if !id.ends_with("InprocServer32") {
            return Some(command.into());
        }
        // A library is only its path, without quotes. These two are of Windows, and load another one.
        let path = command.trim_matches('"');
        let name = Path::new(path).file_stem().unwrap_or_default();
        let path = match name.to_ascii_lowercase().to_str() {
            Some("mscoree") => text_in(&key, "CodeBase")?.replace('/', "\\"),
            Some("scrobj") => return None,
            _ => path.into(),
        };
        let path = path.strip_prefix(r"file:\\\").unwrap_or(&path);
        Some(format!("\"{path}\""))
    };
    let keys = keys.filter(|id| look(id).is_ok_and(|key| key.is_some()));
    keys.map(|id| command(id).unwrap_or(UNKNOWN.into()))
        .collect()
}

/// Many services are a library that one program of Windows runs, and a driver may have no path at all.
/// Nothing if what the service says about itself is the whole answer.
fn behind_a_service(service: &SystemItem) -> Option<String> {
    let name = &service.id;
    if service.value.is_empty() {
        let kind: u32 = look(&format!("{SERVICES}\\{name}"))
            .ok()??
            .get_value("Type")
            .ok()?;
        const DRIVERS: u32 = 0x1 | 0x2 | 0x8;
        return (kind & DRIVERS != 0).then(|| format!(r"System32\drivers\{name}.sys"));
    }
    let (program, _) = split_command(&service.value);
    let is_shared = Path::new(&program)
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("svchost"));
    if !is_shared {
        return None;
    }
    let keys = [
        format!(r"{SERVICES}\{name}\Parameters"),
        format!(r"{SERVICES}\{name}"),
    ];
    let library = keys.iter().find_map(|key| {
        let library = text_in(&look(key).ok()??, "ServiceDll")?;
        Some(format!("\"{}\"", library.trim().trim_matches('"')))
    });
    // Its signature is that of Windows, whatever it runs.
    Some(library.unwrap_or(UNKNOWN.into()))
}

/// Windows opens everything in these when you sign in. They can be moved to another place.
fn startup_folders() -> Vec<PathBuf> {
    const PLACES: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";
    const BELOW: &str = r"Microsoft\Windows\Start Menu\Programs\Startup";
    let [for_all, ..] = program_folders();
    let folder = |hive: &str, name: &str, usual: Option<PathBuf>| {
        let key = look(&format!(r"{hive}\{PLACES}")).ok().flatten();
        let moved = key.and_then(|key| text_in(&key, name));
        let moved = moved.map(|folder| PathBuf::from(expand(&folder)));
        let moved = moved.filter(|folder| folder.is_absolute());
        moved.or(usual.map(|folder| folder.join(BELOW)))
    };
    let yours = folder("HKCU", "Startup", dirs::config_dir());
    let for_all = folder("HKLM", "Common Startup", Some(for_all));
    yours.into_iter().chain(for_all).collect()
}

fn files_that_start(folder: &Path) -> Vec<SystemItem> {
    let start = |path: &Path, command: String| {
        let id = path.to_string_lossy().into_owned();
        item(ItemKind::Startup, id, command)
    };
    let files = std::fs::read_dir(folder).and_then(|files| files.collect::<io::Result<Vec<_>>>());
    let files = match files {
        Err(error) if error.kind() == ErrorKind::NotFound => return Vec::new(),
        // We can't tell what is in there.
        Err(_) => return vec![start(folder, UNKNOWN.into())],
        Ok(files) => files.into_iter().map(|file| file.path()),
    };
    let files = files.filter(|path| {
        let name = path.file_name().unwrap_or_default();
        !name.eq_ignore_ascii_case("desktop.ini")
    });
    let all = files.flat_map(|path| {
        let is_link = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        let commands = match is_link {
            true => where_it_leads(&path).unwrap_or(vec![UNKNOWN.into()]),
            false => vec![format!("\"{}\"", path.display())],
        };
        let commands = commands.into_iter();
        commands
            .map(|command| start(&path, command))
            .collect::<Vec<_>>()
    });
    all.collect()
}

/// The command behind a link such as `Demo.lnk`. A link can say in two ways where it leads. If they aren't
/// the same, there is no telling which one Windows takes.
fn where_it_leads(link: &Path) -> windows::core::Result<Vec<String>> {
    let name = HSTRING::from(link.as_os_str());
    // No command can be longer.
    let (mut programs, mut words) = ([[0; 1024]; 2], vec![0; 1 << 15]);
    // SAFETY: `name` outlives the calls, and the places to write to are ours, with their real lengths.
    unsafe {
        // This fails if the thread already works in another mode. That one is fine too.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let found: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        found.cast::<IPersistFile>()?.Load(&name, STGM_READ)?;
        for (program, how) in programs.iter_mut().zip([SLGP_RAWPATH.0 as u32, 0]) {
            found.GetPath(program, std::ptr::null_mut(), how)?;
        }
        found.GetArguments(&mut words)?;
    }
    let text = |text: &[u16]| {
        let end = text.iter().position(|letter| *letter == 0);
        String::from_utf16_lossy(&text[..end.unwrap_or(text.len())])
    };
    let [first, second] = [text(&programs[0]), text(&programs[1])];
    let words = text(&words);
    let is_one = second.is_empty() || expand(&first).eq_ignore_ascii_case(&second);
    let programs = [Some(first), (!is_one).then_some(second)];
    let programs = programs.into_iter().flatten();
    Ok(programs
        .map(|program| format!("\"{program}\" {words}").trim_end().into())
        .collect())
}

fn read_accounts(items: &mut BTreeSet<SystemItem>) -> io::Result<()> {
    const ALL_IN_ONE_GO: u32 = u32::MAX;
    let (mut list, mut count, mut total) = (std::ptr::null_mut(), 0, 0);
    // SAFETY: Windows makes the list and says how long it is. We free it after copying the names, which
    // are in there too.
    unsafe {
        let result = NetUserEnum(
            std::ptr::null(),
            1,
            FILTER_NORMAL_ACCOUNT,
            &mut list,
            ALL_IN_ONE_GO,
            &mut count,
            &mut total,
            std::ptr::null_mut(),
        );
        if result != 0 || list.is_null() {
            if !list.is_null() {
                NetApiBufferFree(list.cast());
            }
            return Err(io::Error::other("Windows doesn't list the accounts"));
        }
        let accounts = std::slice::from_raw_parts(list.cast::<USER_INFO_1>(), count as usize);
        for one in accounts {
            let length = (0..).take_while(|at| *one.usri1_name.add(*at) != 0).count();
            let name = std::slice::from_raw_parts(one.usri1_name, length);
            let name = String::from_utf16_lossy(name);
            if one.usri1_flags & UF_ACCOUNTDISABLE == 0 {
                items.insert(account(&name, one.usri1_priv == USER_PRIV_ADMIN));
            }
        }
        NetApiBufferFree(list.cast());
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
    // Windows allows no such name, and it would end the quotes.
    let known = (!name.contains('"')).then(|| ask_for_tasks("/tn \"!TASK!\" /xml", name).ok());
    match known.flatten().filter(|xml| !xml.is_empty()) {
        Some(xml) => Ok(xml),
        None => bail!("Windows doesn't describe the task {name}"),
    }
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

    /// Only reads. Everyone may read this log, and every Windows has it.
    #[test]
    fn a_log_that_cannot_be_read_is_not_an_empty_one() {
        let none = events("System", "*[System[EventID=1 and EventID=2]]");
        assert!(!none.unwrap().contains("<Event "));
        assert_eq!(events("There is no such log", "*"), None);
    }

    #[test]
    fn a_console_can_write_in_an_old_alphabet() {
        assert_eq!(console_text("Größe".as_bytes()), "Größe");
        let old = console_text(b"T\x81r");
        assert!(old.starts_with('T') && old.ends_with('r'), "{old}");
        assert!(!old.contains(UNKNOWN), "{old}");
        assert_eq!(console_text(b""), "");
    }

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

//! Well-known Windows programs as they really install themselves. All that is theirs has to count
//! as theirs, and nothing of what other programs do by themselves at the same time.
use crate::changes::{Changes, Own, compare};
use crate::run::names_in;
use crate::system::{ItemKind, Scope, SystemItem, SystemState};
use crate::test_pc::Pc;

/// A command, the files, and the system items. `~` is the home folder and `$` is Program Files.
type Install = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const INSTALLS: &[Install] = &[
    (
        "Git-2.47.1-64-bit.exe",
        &[
            "$/Git/cmd/git.exe",
            "$/Git/unins000.exe",
            "$/Microsoft/Windows/Start Menu/Programs/Git/Git Bash.lnk",
        ],
        &[
            r#"program HKLM Git_is1 | Git | "$/Git/unins000.exe""#,
            r"key HKLM\Software\GitForWindows",
        ],
    ),
    (
        "node-v22.1.0-x64.msi",
        &["$/nodejs/node.exe", "$/nodejs/node_modules/npm/index.js"],
        &[
            "program HKLM {B3B9C0E7-2D9C-4C2B} | Node.js | MsiExec.exe /I{B3B9C0E7-2D9C-4C2B}",
            r"key HKLM\Software\Node.js",
            r"key HKCU\Software\Node.js",
        ],
    ),
    (
        "python-3.12.1-amd64.exe",
        &[
            "~/AppData/Local/Programs/Python/Python312/python.exe",
            "~/AppData/Local/Programs/Python/Launcher/py.exe",
            "~/AppData/Local/Package Cache/{21c6b2e0}/python-3.12.1-amd64.exe",
        ],
        &[
            r#"program HKCU {21c6b2e0} | Python 3.12.1 (64-bit) | "~/AppData/Local/Package Cache/{21c6b2e0}/python-3.12.1-amd64.exe"  /uninstall"#,
            "program HKCU {4A6F1E09} | Python 3.12.1 Core Interpreter (64-bit) | MsiExec.exe /X{4A6F1E09}",
            "program HKCU {9E72CB1F} | Python Launcher | MsiExec.exe /X{9E72CB1F}",
            r"key HKCU\Software\Python",
            r"key HKCU\Software\Classes\Python.File",
        ],
    ),
    (
        "Docker Desktop Installer.exe",
        &[
            "$/Docker/Docker/Docker Desktop.exe",
            "~/AppData/Roaming/Docker Desktop/x",
        ],
        &[
            r#"program HKLM Docker Desktop | Docker Desktop | "$/Docker/Docker/Docker Desktop Installer.exe" "uninstall""#,
            r#"service com.docker.service | "$/Docker/Docker/com.docker.service""#,
            "startup Docker Desktop | $/Docker/Docker/Docker Desktop.exe",
            r"key HKLM\Software\Docker Inc.",
            r"key HKCU\Software\Classes\docker-desktop",
        ],
    ),
    (
        "VSCodeUserSetup-x64-1.95.3.exe",
        &[
            "~/AppData/Local/Programs/Microsoft VS Code/Code.exe",
            "~/AppData/Local/Programs/Microsoft VS Code/unins000.exe",
        ],
        &[
            r#"program HKCU {771FD6B0-FA20-440A}_is1 | Microsoft Visual Studio Code (User) | "~/AppData/Local/Programs/Microsoft VS Code/unins000.exe""#,
            r"key HKCU\Software\Classes\VSCode.ts",
            r"key HKCU\Software\Classes\VSCodeSourceFile",
            r"key HKCU\Software\Classes\vscode",
        ],
    ),
    (
        "7z2409-x64.exe",
        &["$/7-Zip/7zFM.exe", "$/7-Zip/Uninstall.exe"],
        &[
            r#"program HKLM 7-Zip | 7-Zip 24.09 (x64) | "$/7-Zip/Uninstall.exe""#,
            r"key HKLM\Software\7-Zip",
            r"key HKCU\Software\7-Zip",
            r"key HKLM\Software\Classes\7-Zip.7z",
        ],
    ),
    (
        "7z2409-x64.msi",
        &["$/7-Zip/7zFM.exe"],
        &[
            "program HKLM {23170F69-40C1-2702} | 7-Zip 24.09 (x64 edition) | MsiExec.exe /I{23170F69-40C1-2702}",
            r"key HKLM\Software\7-Zip",
        ],
    ),
    (
        "OllamaSetup.exe",
        &[
            "~/AppData/Local/Programs/Ollama/ollama app.exe",
            "~/AppData/Local/Programs/Ollama/unins000.exe",
            "~/.ollama/id_ed25519",
        ],
        &[
            r#"program HKCU {44E83376-CE68-45EB}_is1 | Ollama version 0.5.1 | "~/AppData/Local/Programs/Ollama/unins000.exe""#,
            r#"startup Ollama | "~/AppData/Local/Programs/Ollama/ollama app.exe""#,
            r"key HKCU\Software\Classes\ollama",
        ],
    ),
    (
        "rustup-init.exe",
        &["~/.cargo/bin/rustup.exe", "~/.rustup/settings.toml"],
        &[
            r#"program HKCU Rustup | Rustup: the Rust toolchain installer | "~/.cargo/bin/rustup.exe" self uninstall"#,
        ],
    ),
    (
        "irm https://astral.sh/uv/install.ps1 | iex",
        &[
            "~/.local/bin/uv.exe",
            "~/.local/bin/uvx.exe",
            "~/AppData/Local/uv/uv-receipt.json",
        ],
        &["var UV_PYTHON_INSTALL_DIR | ~/AppData/Local/uv/python"],
    ),
    (
        "vlc-3.0.21-win64.exe",
        &[
            "$/VideoLAN/VLC/vlc.exe",
            "$/VideoLAN/VLC/uninstall.exe",
            "$/Microsoft/Windows/Start Menu/Programs/VideoLAN/VLC media player.lnk",
        ],
        &[
            r#"program HKLM VLC media player | VLC media player | "$/VideoLAN/VLC/uninstall.exe""#,
            r"key HKLM\Software\VideoLAN",
            r"key HKLM\Software\Classes\VLC.mkv",
        ],
    ),
    (
        "jetbrains-toolbox-2.5.2.35332.exe",
        &[
            "~/AppData/Local/JetBrains/Toolbox/bin/jetbrains-toolbox.exe",
            "~/AppData/Local/JetBrains/Toolbox/bin/uninstall.exe",
        ],
        &[
            "program HKCU toolbox | JetBrains Toolbox | ~/AppData/Local/JetBrains/Toolbox/bin/uninstall.exe /S",
            r#"startup JetBrains Toolbox | "~/AppData/Local/JetBrains/Toolbox/bin/jetbrains-toolbox.exe" --minimize"#,
            r"key HKCU\Software\JetBrains",
            r"key HKCU\Software\Classes\jetbrains",
        ],
    ),
    (
        "go1.23.4.windows-amd64.msi",
        &["$/Go/bin/go.exe"],
        &[
            "program HKLM {8E2A5F3D-0B1C} | Go Programming Language amd64 go1.23.4 | MsiExec.exe /I{8E2A5F3D-0B1C}",
            r"key HKCU\Software\GoProgrammingLanguage",
            r"var GOPATH | %USERPROFILE%\go",
        ],
    ),
    (
        "PowerShell-7.4.6-win-x64.msi",
        &["$/PowerShell/7/pwsh.exe"],
        &["program HKLM {E1C2F3A4} | PowerShell 7-x64 | MsiExec.exe /X{E1C2F3A4}"],
    ),
    (
        "npp.8.7.1.Installer.x64.exe",
        &["$/Notepad++/notepad++.exe", "$/Notepad++/uninstall.exe"],
        &[
            r#"program HKLM Notepad++ | Notepad++ (64-bit x64) | "$/Notepad++/uninstall.exe""#,
            r"key HKLM\Software\Notepad++",
            r"key HKLM\Software\Classes\Notepad++_file",
        ],
    ),
    (
        "DiscordSetup.exe",
        &["~/AppData/Local/Discord/Update.exe"],
        &[
            "program HKCU Discord | Discord | ~/AppData/Local/Discord/Update.exe --uninstall",
            "startup Discord | ~/AppData/Local/Discord/Update.exe --processStart Discord.exe",
            r"key HKCU\Software\Discord",
            r"key HKCU\Software\Classes\discord-478921",
        ],
    ),
];

/// Commands that say nothing, or something else.
const OTHER_COMMANDS: &[&str] = &["setup.exe", "node-v22.1.0-x64.msi", "update-helper.exe"];

const MEANWHILE: &[&str] = &[
    r"task \MicrosoftEdgeUpdateTaskMachineCore",
    r"task \MicrosoftEdgeUpdateTaskMachineUA{5A1B2C3D-0000-4F5E}",
    r"task \GoogleUpdaterTaskSystem132.0.6833.0{5A1B2C3D-0000-4F5E}",
    r"task \OneDrive Standalone Update Task-S-1-5-21-1111-2222-3333-1001",
    r"task \Microsoft\Windows\UpdateOrchestrator\Schedule Scan",
    r"task \Microsoft\Office\Office Automatic Updates 2.0",
    r#"startup MicrosoftEdgeAutoLaunch_5EFC0ECB77A7585F | "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --no-startup-window"#,
    r#"startup OneDrive | "C:\Program Files\Microsoft OneDrive\OneDrive.exe" /background"#,
    r"startup Spotify | C:\Users\me\AppData\Roaming\Spotify\Spotify.exe --autostart --minimized",
    r#"startup com.squirrel.Teams.Teams | C:\Users\me\AppData\Local\Microsoft\Teams\Update.exe --processStart "Teams.exe""#,
    r#"program HKLM Microsoft Edge | Microsoft Edge | "C:\Program Files (x86)\Microsoft\Edge\Application\131.0\Installer\setup.exe" --uninstall"#,
    r#"program HKLM Microsoft EdgeWebView | Microsoft Edge WebView2 Runtime | "C:\Program Files (x86)\Microsoft\EdgeWebView\Application\131.0\Installer\setup.exe" --uninstall"#,
    r"program HKCU OneDriveSetup.exe | Microsoft OneDrive | C:\Program Files\Microsoft OneDrive\24.1\OneDriveSetup.exe /uninstall",
    r"program HKCU Spotify | Spotify | C:\Users\me\AppData\Roaming\Spotify\Spotify.exe /uninstall",
    "program HKLM {731F6BAA-A986-45A4} | Teams Machine-Wide Installer | MsiExec.exe /I{731F6BAA-A986-45A4}",
    r#"service edgeupdate | "C:\Program Files (x86)\Microsoft\EdgeUpdate\MicrosoftEdgeUpdate.exe" /svc"#,
    r#"service GoogleUpdaterInternalService132.0.6833.0 | "C:\Program Files (x86)\Google\GoogleUpdater\132.0\updater.exe" --system"#,
    r"var OneDrive | C:\Users\me\OneDrive",
    r"key HKCU\Software\Google\Chrome",
    r"key HKCU\Software\Spotify",
    r"key HKCU\Software\Classes\msteams",
    r"key HKCU\Software\Classes\feedback-hub",
];

fn item(pc: &Pc, line: &str) -> SystemItem {
    let line = in_folders(pc, line);
    let (kind, rest) = line.split_once(' ').unwrap();
    let (id, value) = rest.split_once(" | ").unwrap_or((rest, ""));
    let run = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let (kind, id, value) = match kind {
        "program" => {
            let (hive, key) = id.split_once(' ').unwrap();
            let folder = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
            let id = format!(r"{hive}\{folder}\{key}");
            (ItemKind::InstalledProgram, id, value.replace(" | ", "\n"))
        }
        "startup" => (ItemKind::Startup, format!(r"{run}\{id}"), value.into()),
        "service" => (ItemKind::Service, id.into(), value.into()),
        "task" => (ItemKind::ScheduledTask, id.into(), value.into()),
        "var" => (ItemKind::EnvVar(Scope::User), id.into(), value.into()),
        "key" => (ItemKind::RegistryKey, id.into(), value.into()),
        _ => panic!("{line}"),
    };
    SystemItem { kind, id, value }
}

fn in_folders(pc: &Pc, text: &str) -> String {
    let folder = |name: &str| format!("{}/", pc.path(name).display());
    let text = text.replace("~/", &folder("home"));
    text.replace("$/", &folder("programs"))
}

/// Does all of this while `command` runs.
fn record(command: &str, files: &[&str], items: &[&[&str]]) -> (Pc, Changes) {
    let pc = Pc::new();
    // Places that are always there.
    for folder in ["home/AppData/Local/Programs", "programs/Microsoft/Windows"] {
        std::fs::create_dir_all(pc.path(folder)).unwrap();
    }
    let before = pc.take();
    for file in files {
        let name = file.replace("~/", "home/").replace("$/", "programs/");
        pc.write(&name, "x");
    }
    let state = SystemState {
        items: items.concat().iter().map(|line| item(&pc, line)).collect(),
        ..SystemState::default()
    };
    pc.system.write(&state).unwrap();
    let own = Own {
        names: names_in(command),
        folders: Vec::new(),
    };
    let changes = compare(&before, &pc.take(), &own, &pc.places);
    (pc, changes)
}

fn sorted(pc: &Pc, lines: &[&str]) -> Vec<SystemItem> {
    let mut items: Vec<_> = lines.iter().map(|line| item(pc, line)).collect();
    items.sort();
    items
}

#[test]
fn all_that_is_the_installs_counts_and_nothing_of_other_programs() {
    for (installer, files, items) in INSTALLS {
        for command in [&[*installer], OTHER_COMMANDS].concat() {
            let (pc, changes) = record(command, files, &[items, MEANWHILE]);
            assert_eq!(changes.items_added, sorted(&pc, items), "{installer}");
            let mut unsure = changes.items_unsure;
            unsure.sort();
            assert_eq!(unsure, sorted(&pc, MEANWHILE), "{installer} as {command}");
        }
    }
}

/// A receipt of an older version blames everything on the install.
#[test]
fn an_old_receipt_gets_the_same_answer_as_a_new_one() {
    for (installer, files, items) in INSTALLS {
        for command in [*installer, "setup.exe"] {
            let (pc, new) = record(command, files, &[items, MEANWHILE]);
            let all = [&new.items_added[..], &new.items_unsure].concat();
            let mut old = Changes {
                items_added: all,
                items_unsure: Vec::new(),
                items_checked: Default::default(),
                ..new.clone()
            };
            let mut names = names_in(command);
            names.push("install".into());
            old.check_items(names.clone(), &pc.places);
            assert_eq!(old, new, "{installer} as {command}");
            // Asking again changes nothing, even if there is nothing left to go by.
            old.added.clear();
            let before = old.clone();
            old.check_items(Vec::new(), &pc.places);
            assert_eq!(old, before);
        }
    }
}

/// Firefox makes its first profile by itself, a while after someone installed it. And if this is the
/// install of Firefox, your bookmarks are in there.
#[test]
fn a_new_browser_folder_is_not_the_installs() {
    for command in ["demo", "firefox"] {
        let pc = Pc::new();
        pc.write("home/AppData/Roaming/other/x", "x");
        let receipt = pc.install(command, || {
            pc.write(&format!("home/.{command}/app"), "x");
            pc.write("home/AppData/Roaming/Mozilla/Firefox/profiles.ini", "x");
            pc.write(
                "home/AppData/Roaming/Mozilla/Firefox/Crash Reports/log",
                "x",
            );
        });
        let changes = receipt.changes;
        assert_eq!(changes.unsure, [pc.path("home/AppData/Roaming/Mozilla")]);
        assert_eq!(changes.added.len(), 1, "{changes:?}");
    }
    // Something else in it could be from the install, so that is judged as before.
    let pc = Pc::new();
    pc.write("home/AppData/Roaming/other/x", "x");
    let receipt = pc.install("demo", || {
        pc.write("home/AppData/Roaming/Mozilla/Firefox/profiles.ini", "x");
        pc.write("home/AppData/Roaming/Mozilla/Demo/app", "x");
    });
    assert!(receipt.changes.unsure.is_empty(), "{:?}", receipt.changes);
}

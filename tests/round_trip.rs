//! Installs and removes a real tool on a real computer. Only for GitHub's throwaway machines.
mod common;
use engine::changes::{Own, Snapshot, compare, take};
use engine::places::{Places, is_inside};
use engine::snapshot::list_files;
use engine::system::{ItemKind, Scope, SystemItem, this_computer};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const INSTALL: &str = if cfg!(windows) {
    "irm https://astral.sh/uv/install.ps1 | iex"
} else {
    "curl -LsSf https://astral.sh/uv/install.sh | sh"
};

fn tool(args: &[&str]) -> String {
    let program = assert_cmd::cargo::cargo_bin(env!("CARGO_PKG_NAME"));
    let start = Instant::now();
    let out = Command::new(program).args(args).output().unwrap();
    let seconds = start.elapsed().as_secs();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("$ {args:?}  ({seconds} s)\n{text}");
    assert!(out.status.success(), "{args:?} failed");
    text
}

fn look(places: &Places) -> Snapshot {
    take(places, &*this_computer()).unwrap()
}

/// Words that show that something belongs to the tool.
const NAMES: [&str; 5] = ["uv", "uvx", "uvw", "astral", "pycowsay"];

/// Windows updates its own apps whenever it likes, and those add registry keys while this runs.
fn is_the_tools(item: &SystemItem) -> bool {
    let text = format!("{} {}", item.id, item.value).to_lowercase();
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| NAMES.contains(&word))
}

/// What is left of the tool, judged without the receipt.
fn leftovers(before: &Snapshot, places: &Places) -> Vec<String> {
    let after = look(places);
    let own = Own {
        names: NAMES.map(String::from).to_vec(),
        folders: Vec::new(),
    };
    let changes = compare(before, &after, &own, places);
    println!(
        "other programs changed {} things meanwhile",
        changes.unsure.len() + changes.items_unsure.len()
    );
    let mut left: Vec<String> = changes
        .added
        .iter()
        // A new `.local/share` has to stay, because our own receipts and the trash are in it.
        .filter(|t| {
            !t.entries
                .iter()
                .all(|(p, _)| is_inside(&places.data_dir, p))
        })
        .map(|t| format!("added {}", t.root.display()))
        .collect();
    left.extend(
        changes
            .deleted
            .iter()
            .map(|p| format!("deleted {}", p.display())),
    );
    left.extend(
        changes
            .settings
            .iter()
            .map(|e| format!("edited {}", e.path.display())),
    );
    left.extend(
        changes
            .path_added
            .iter()
            .map(|(_, entry)| format!("PATH {entry}")),
    );
    let items = changes.items_added.iter().chain(&changes.items_unsure);
    let (ours, others): (Vec<_>, Vec<_>) = items.partition(|i| is_the_tools(i));
    left.extend(ours.iter().map(|item| format!("{item:?}")));
    for item in others {
        println!("added by another program: {item:?}");
    }
    left.retain(|line| !EXCEPTIONS.iter().any(|(text, _)| line.contains(text)));
    left
}

/// Things that may stay behind, and why.
const EXCEPTIONS: &[(&str, &str)] = &[(env!("CARGO_PKG_NAME"), "our own receipts and backups")];

fn uv(home: &Path) -> PathBuf {
    home.join(".local/bin")
        .join(if cfg!(windows) { "uv.exe" } else { "uv" })
}

#[test]
fn an_app_that_windows_updates_meanwhile_is_not_a_leftover() {
    let item = |kind, id: &str, value: &str| SystemItem {
        kind,
        id: id.into(),
        value: value.into(),
    };
    // What an update of the Feedback Hub added while this test ran on GitHub.
    for id in [
        "feedback-hub",
        ".fh",
        "AppXm4fjth7rfv9b2vppk3w1gcpsf4gy9r3n",
    ] {
        let id = format!(r"HKCU\Software\Classes\{id}");
        let key = item(ItemKind::RegistryKey, &id, "");
        assert!(!is_the_tools(&key), "{key:?}");
    }
    for ours in [
        item(ItemKind::RegistryKey, r"HKCU\Software\Python\Astral", ""),
        item(ItemKind::EnvVar(Scope::User), "UV_CACHE_DIR", "x"),
        item(ItemKind::Startup, "demo", r"C:\x\.local\bin\uv.exe"),
    ] {
        assert!(is_the_tools(&ours), "{ours:?}");
    }
}

#[test]
#[ignore = "installs a real tool, so it only runs on GitHub"]
fn real_tool_round_trip() {
    common::only_on_github();
    let places = Places::for_this_computer().unwrap();
    let home = places.roots[0].clone();
    let uv = uv(&home);
    assert!(
        !uv.exists(),
        "uv is already installed here, so this would prove nothing"
    );
    let start = Instant::now();
    let files = list_files(&places).entries.len();
    println!("listing {files} files took {:?}", start.elapsed());
    let start = Instant::now();
    let items = this_computer().read().unwrap().items.len();
    println!("listing {items} system items took {:?}", start.elapsed());
    let before = look(&places);

    for keep_a_file in [false, true] {
        tool(&["run", "--name", "uv", INSTALL]);
        assert!(uv.exists());
        // Using it creates a cache, a tools folder and a second program.
        tool(&[
            "run",
            "--add-to",
            "uv",
            uv.to_str().unwrap(),
            "tool",
            "install",
            "pycowsay",
        ]);
        tool(&["show", "uv"]);
        assert!(tool(&["owns", uv.to_str().unwrap()]).contains("uv"));

        let mine = home
            .join(if cfg!(windows) {
                "AppData/Roaming/uv"
            } else {
                ".local/share/uv"
            })
            .join("my-notes.txt");
        if keep_a_file {
            std::fs::write(&mine, "mine").unwrap();
        }
        let said = tool(&["remove", "uv", "--yes"]);
        assert!(!uv.exists());
        if keep_a_file {
            assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
            assert!(said.contains("my-notes.txt"));
            std::fs::remove_file(&mine).unwrap();
            std::fs::remove_dir(mine.parent().unwrap()).unwrap();
        }
        let left = leftovers(&before, &places);
        assert!(left.is_empty(), "left behind:\n{}", left.join("\n"));
    }
}

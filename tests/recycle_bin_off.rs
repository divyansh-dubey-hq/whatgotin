//! In a file of its own, because it changes a setting that Windows reads once per program.
#![cfg(windows)]
mod common;

use std::fs;
use std::process::Command;
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// "Don't move files to the Recycle Bin. Remove files immediately when deleted."
#[test]
#[ignore = "changes the real registry and uses the real Recycle Bin, so it only runs on GitHub"]
fn nothing_is_lost_when_the_recycle_bin_is_off() {
    common::only_on_github();
    let dir = common::short_folder(&dirs::home_dir().unwrap());
    let file = dir.path().join("file");
    fs::write(&file, "1").unwrap();

    let disk = dir.path().ancestors().last().unwrap();
    let volume = Command::new("mountvol").arg(disk).arg("/l").output();
    let volume = String::from_utf8(volume.unwrap().stdout).unwrap();
    let id = &volume[volume.find('{').unwrap()..=volume.find('}').unwrap()];
    let bins = r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume";
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(format!(r"{bins}\{id}"))
        .unwrap();
    key.set_value("NukeOnDelete", &1u32).unwrap();
    let checked = std::panic::catch_unwind(|| {
        common::check_not_lost(
            "a file while the Recycle Bin is off",
            dir.path(),
            &file,
            &file,
        )
    });
    key.set_value("NukeOnDelete", &0u32).unwrap();
    checked.unwrap();
}

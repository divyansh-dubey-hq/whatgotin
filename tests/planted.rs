//! Fake programs next to ours, as someone could leave in a Downloads folder.
#![cfg(windows)]
mod common;
use common::{Pc, said};
use std::fs;
use std::process::{Command, Stdio};

/// By name alone, Windows starts a program from our own folder first.
#[test]
fn a_fake_program_next_to_ours_does_not_run() {
    let pc = Pc::new();
    let downloads = pc.path("downloads");
    fs::create_dir(&downloads).unwrap();
    let ours = downloads.join("whatgotin.exe");
    fs::copy(assert_cmd::cargo::cargo_bin(env!("CARGO_PKG_NAME")), &ours).unwrap();
    for name in ["powershell.exe", "cmd.exe"] {
        fs::copy(r"C:\Windows\System32\hostname.exe", downloads.join(name)).unwrap();
    }
    for shell in [&[][..], &["--shell", "cmd"], &["--shell", "PowerShell.exe"]] {
        let ran = Command::new(&ours)
            .env("ENGINE_TEST_ROOT", pc.dir.path())
            .args(["run", "--name", "demo"])
            .args(shell)
            .arg("echo it-is-real")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let ran = said(ran);
        assert_eq!(ran.code, 0, "{shell:?} {}", ran.err);
        assert!(ran.out.contains("it-is-real"), "{shell:?} {}", ran.out);
    }
}

/// Libraries too. A broken one stands in for a fake one: loading it would stop us from starting.
#[test]
fn a_fake_library_next_to_ours_is_not_loaded() {
    unsafe extern "system" {
        fn SetErrorMode(mode: u32) -> u32;
    }
    const NO_WINDOWS: u32 = 1;
    // SAFETY: only decides that a program that can't start says so without a window.
    unsafe { SetErrorMode(NO_WINDOWS) };
    let pc = Pc::new();
    let ours = pc.path("whatgotin.exe");
    fs::copy(assert_cmd::cargo::cargo_bin(env!("CARGO_PKG_NAME")), &ours).unwrap();
    for name in ["VCRUNTIME140.dll", "USERENV.dll", "bcryptprimitives.dll"] {
        pc.write(name, "not a library");
    }
    let ran = said(Command::new(&ours).arg("--version").output().unwrap());
    assert_eq!(ran.code, 0, "{:#x} {}", ran.code, ran.err);
}

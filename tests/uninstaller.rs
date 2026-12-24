//! Alone in its file, because it waits for everything that this test process has started.
#![cfg(windows)]
use engine::system::this_computer;

/// Many real ones only start a copy of themselves, which does the work. Some of those even take
/// their entry out of the list of programs first, so that says nothing about the files.
#[test]
fn waits_for_what_an_uninstaller_starts() {
    let folder = tempfile::tempdir().unwrap();
    let done = folder.path().join("done");
    let system = std::env::var("SystemRoot").unwrap() + r"\System32";
    let work = format!("Start-Sleep 2; Set-Content '{}' x", done.display());
    let command = format!(
        r#"{system}\cmd.exe /c start "" /b {system}\WindowsPowerShell\v1.0\powershell.exe -NoProfile -Command "{work}""#
    );
    assert_eq!(this_computer().run_uninstaller(&command).unwrap(), 0);
    assert!(done.exists(), "it is still working");
}

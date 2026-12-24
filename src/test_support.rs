//! Helpers shared by unit tests and the tests in `tests/`.
use std::path::Path;

/// Links a folder without needing admin rights: a junction on Windows, a symlink elsewhere.
pub fn link_dir(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let done = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(done.status.success(), "mklink failed: {done:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// Takes away or gives back permission to look inside a folder.
pub fn set_readable(folder: &Path, readable: bool) {
    #[cfg(windows)]
    {
        // S-1-1-0 is "Everyone" in every Windows language.
        let args: &[&str] = if readable {
            &["/remove:d", "*S-1-1-0"]
        } else {
            &["/deny", "*S-1-1-0:(RD)"]
        };
        let done = std::process::Command::new("icacls")
            .arg(folder)
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "icacls failed: {done:?}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if readable { 0o755 } else { 0o000 };
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

/// Moves away `folder`, or a folder above it, and puts a link to `other` in its place. If that isn't
/// possible, tries to turn the folder itself into a link. Returns whether one of them worked.
pub fn swap(folder: &Path, other: &Path) -> bool {
    let away = folder.with_extension("away");
    if std::fs::rename(folder, &away).is_ok() {
        link_dir(other, folder);
        return true;
    }
    #[cfg(windows)]
    return turn_into_link(folder, other);
    #[cfg(unix)]
    false
}

/// Empties a folder and makes it a link without moving it. This works on a folder that a program has
/// open, and needs no admin rights.
#[cfg(windows)]
fn turn_into_link(folder: &Path, other: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            file: *mut std::ffi::c_void,
            code: u32,
            input: *const u8,
            input_size: u32,
            output: *mut u8,
            output_size: u32,
            returned: *mut u32,
            overlapped: *mut u8,
        ) -> i32;
    }
    const WRITE_ATTRIBUTES: u32 = 0x100;
    const FOLDER_AND_NOT_WHERE_IT_LEADS: u32 = 0x0200_0000 | 0x0020_0000;
    const SET_LINK: u32 = 0x0009_00a4;
    let out = folder.with_extension("out");
    std::fs::create_dir_all(&out).unwrap();
    for item in std::fs::read_dir(folder).unwrap().flatten() {
        let _ = std::fs::rename(item.path(), out.join(item.file_name()));
    }
    let text: Vec<u8> = format!(r"\??\{}", other.display())
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let size = text.len() as u16;
    let mut link = 0xa000_0003_u32.to_le_bytes().to_vec();
    for number in [size + 12, 0, 0, size, size + 2, 0] {
        link.extend(number.to_le_bytes());
    }
    link.extend(text);
    link.extend([0; 4]);
    let open = std::fs::File::options()
        .access_mode(WRITE_ATTRIBUTES)
        .custom_flags(FOLDER_AND_NOT_WHERE_IT_LEADS)
        .open(folder);
    let mut returned = 0;
    // SAFETY: `link` and `returned` are ours, and the sizes are the real ones.
    open.is_ok_and(|open| unsafe {
        DeviceIoControl(
            open.as_raw_handle().cast(),
            SET_LINK,
            link.as_ptr(),
            link.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        ) != 0
    })
}

/// Runs a test of this program once more, with other variables. They count for a whole program,
/// so changing them in here would disturb the tests that run at the same time.
#[cfg(windows)]
pub fn passes_with(test: &str, variables: &[(&str, &str)]) -> bool {
    let done = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact"])
        .envs(variables.iter().copied())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    println!("{said}");
    done.status.success() && said.contains("1 passed")
}

/// What GitHub sets on its own throwaway machines. People set `CI` alone on theirs too.
pub const GITHUB: [(&str, &str); 3] = [
    ("CI", "true"),
    ("GITHUB_ACTIONS", "true"),
    ("RUNNER_ENVIRONMENT", "github-hosted"),
];

pub fn only_on_github() {
    for (name, value) in GITHUB {
        let found = std::env::var(name);
        assert_eq!(found.as_deref(), Ok(value), "only for GitHub");
    }
}

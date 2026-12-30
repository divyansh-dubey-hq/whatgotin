//! Runs the real program in a throwaway folder, with pretend installers.
#![allow(dead_code)]
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

pub struct Pc {
    pub dir: tempfile::TempDir,
}

pub struct Said {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Pc {
    pub fn new() -> Pc {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["home", "programs"] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        fs::write(dir.path().join("home/.bashrc"), "mine\n").unwrap();
        Pc { dir }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        name.split('/')
            .fold(self.dir.path().to_path_buf(), |p, part| p.join(part))
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    pub fn write(&self, name: &str, text: &str) {
        fs::create_dir_all(self.path(name).parent().unwrap()).unwrap();
        fs::write(self.path(name), text).unwrap();
    }

    /// Writes an installer that creates files, adds lines to `.bashrc` and exits with `code`.
    /// With `seconds`, it then keeps running that long and creates `<name>.done` at the end.
    pub fn installer(
        &self,
        name: &str,
        files: &[&str],
        lines: &[&str],
        seconds: u32,
        code: i32,
    ) -> String {
        let root = self.dir.path().display();
        let mut script = String::new();
        let windows = cfg!(windows);
        script += if windows {
            "@echo off\r\n"
        } else {
            "#!/bin/sh\n"
        };
        for file in files {
            let folder = file.rsplit_once('/').unwrap().0;
            script += &if windows {
                let (file, folder) = (file.replace('/', "\\"), folder.replace('/', "\\"));
                format!(
                    "if not exist \"{root}\\{folder}\" mkdir \"{root}\\{folder}\"\r\necho hi> \"{root}\\{file}\"\r\n"
                )
            } else {
                format!("mkdir -p '{root}/{folder}'\necho hi > '{root}/{file}'\n")
            };
        }
        for line in lines {
            script += &if windows {
                format!(">> \"{root}\\home\\.bashrc\" echo {line}\r\n")
            } else {
                format!("echo '{line}' >> '{root}/home/.bashrc'\n")
            };
        }
        if seconds > 0 {
            script += &if windows {
                format!(
                    "ping -n {} 127.0.0.1 > nul\r\necho x> \"{root}\\{name}.done\"\r\n",
                    seconds + 1
                )
            } else {
                format!("sleep {seconds}\necho x > '{root}/{name}.done'\n")
            };
        }
        script += &if windows {
            format!("exit /b {code}\r\n")
        } else {
            format!("exit {code}\n")
        };
        let file = self.path(&format!("{name}{}", if windows { ".cmd" } else { ".sh" }));
        fs::write(&file, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        file.to_str().unwrap().to_string()
    }

    /// Writes an installer that replaces files with prepared ones: `(prepared, target)`.
    pub fn copier(&self, name: &str, copies: &[(&str, &str)]) -> String {
        let install = self.installer(name, &[], &[], 0, 0);
        let mut script = String::from(if cfg!(windows) {
            "@echo off\r\n"
        } else {
            "#!/bin/sh\nset -e\n"
        });
        for (from, to) in copies {
            let (from, to) = (self.path(from), self.path(to));
            script += &if cfg!(windows) {
                format!(
                    "copy /y /b \"{}\" \"{}\" > nul\r\n",
                    from.display(),
                    to.display()
                )
            } else {
                format!("cp '{}' '{}'\n", from.display(), to.display())
            };
        }
        fs::write(&install, script).unwrap();
        install
    }

    /// Runs with these lines typed in.
    pub fn answer(&self, args: &[&str], typed: &str) -> Said {
        let mut running = self.command(args).stdin(Stdio::piped()).spawn().unwrap();
        // It may finish without reading everything.
        let _ = running.stdin.take().unwrap().write_all(typed.as_bytes());
        said(running.wait_with_output().unwrap())
    }

    /// Does `meanwhile` while the program waits for its first answer, and then types these lines.
    pub fn answer_after(&self, args: &[&str], meanwhile: impl FnOnce(), typed: &str) -> Said {
        let mut running = self.command(args).stdin(Stdio::piped()).spawn().unwrap();
        let mut errors = running.stderr.take().unwrap();
        let (mut asked, mut byte) = (Vec::new(), [0]);
        while !asked.ends_with(b"Go ahead?") {
            let read = errors.read(&mut byte).unwrap();
            let so_far = String::from_utf8_lossy(&asked);
            assert_eq!(read, 1, "it never asked: {so_far}");
            asked.push(byte[0]);
        }
        meanwhile();
        let _ = running.stdin.take().unwrap().write_all(typed.as_bytes());
        errors.read_to_end(&mut asked).unwrap();
        let mut output = running.wait_with_output().unwrap();
        output.stderr = asked;
        said(output)
    }

    pub fn command(&self, args: &[&str]) -> Command {
        only_on_a_pretend_computer();
        let mut command = Command::new(assert_cmd::cargo::cargo_bin(env!("CARGO_PKG_NAME")));
        command
            .env("ENGINE_TEST_ROOT", self.dir.path())
            // A test has no terminal to type in.
            .env("ENGINE_TEST_ANSWERS", "1")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    pub fn tool(&self, args: &[&str]) -> Said {
        said(self.command(args).output().unwrap())
    }
}

pub fn said(output: Output) -> Said {
    let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
    Said {
        code: output.status.code().unwrap_or(-1),
        out: text(&output.stdout),
        err: text(&output.stderr),
    }
}

pub fn wait_for(file: &Path) {
    let start = Instant::now();
    while !file.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "never saw {file:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A release build doesn't know the throwaway folder, so it would change your real computer.
pub fn only_on_a_pretend_computer() {
    if !cfg!(debug_assertions) {
        panic!("run this without --release");
    }
}

/// What GitHub sets on its own throwaway machines. People set `CI` alone on theirs too.
const GITHUB: [(&str, &str); 3] = [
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

/// Its name has eight letters, so that Windows has no shorter one for it.
pub fn short_folder(parent: &Path) -> tempfile::TempDir {
    let mut name = tempfile::Builder::new();
    name.prefix("wg").rand_bytes(6).tempdir_in(parent).unwrap()
}

/// Presses "Restore" in the Recycle Bin on everything that was in `folder`. Returns what it found.
#[cfg(windows)]
pub fn restore(folder: &Path) -> String {
    let script = "
        $bin = (New-Object -ComObject Shell.Application).NameSpace(10)
        foreach ($item in @($bin.Items())) {
            $from = [string]$item.ExtendedProperty('System.Recycle.DeletedFrom')
            if ($from.Contains($env:WAS_IN)) {
                \"$($item.Name) from $from\"
                $item.InvokeVerb('undelete')
            }
        }
        Start-Sleep 3";
    let mut running = Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .env("WAS_IN", folder.file_name().unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It would wait for ever if Windows asked something, because nobody is there to answer.
    let start = Instant::now();
    while running.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = running.kill();
    let said = said(running.wait_with_output().unwrap());
    format!("{}{}", said.out, said.err)
}

/// Puts `path`, which is somewhere in `folder`, in the real Recycle Bin. `file` must still be there
/// after that, or come back.
#[cfg(windows)]
pub fn check_not_lost(what: &str, folder: &Path, path: &Path, file: &Path) {
    use engine::removal::trash::{SystemTrash, Trash};
    let before = fs::read_to_string(file).unwrap();
    let result = match SystemTrash.put(path) {
        Ok(()) => {
            assert!(
                fs::symlink_metadata(path).is_err(),
                "{path:?} is still there"
            );
            format!("goes to the Recycle Bin: {}", restore(folder))
        }
        Err(error) => format!("stays: {error:#}"),
    };
    // Not with `eprintln`, which only shows up when a test fails.
    let _ = writeln!(std::io::stderr(), "{what} {}", result.trim());
    let after = fs::read_to_string(file).unwrap_or_else(|e| format!("{e}"));
    assert_eq!(after, before, "{what} {result}");
}

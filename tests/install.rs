//! Runs `install.sh` and `install.ps1` the way people do, against a web server in the test.
mod common;

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{Pc, Said, only_on_a_pretend_computer, said};
use sha2::{Digest, Sha256};

/// Where the scripts download from. They have no switch for another address, because someone
/// could use that to attack people. So the test serves a copy with the address replaced.
const ADDRESS: &str = "https://github.com/divyansh-dubey-hq/whatgotin/releases/latest/download";

#[cfg(windows)]
const SCRIPT: (&str, &str) = ("install.ps1", include_str!("../install.ps1"));
#[cfg(unix)]
const SCRIPT: (&str, &str) = ("install.sh", include_str!("../install.sh"));

#[cfg(windows)]
const PLACE: &str = "home/AppData/Local/Programs/whatgotin/whatgotin.exe";
#[cfg(unix)]
const PLACE: &str = "home/.local/bin/whatgotin";

fn program() -> std::path::PathBuf {
    assert_cmd::cargo::cargo_bin(env!("CARGO_PKG_NAME"))
}

#[cfg(windows)]
fn file_name() -> String {
    "whatgotin.exe".into()
}

#[cfg(unix)]
fn target() -> String {
    let os = if cfg!(target_os = "macos") {
        "apple-darwin"
    } else {
        "unknown-linux-musl"
    };
    format!("{}-{os}", std::env::consts::ARCH)
}

#[cfg(unix)]
fn file_name() -> String {
    format!("whatgotin-{}.tar.gz", target())
}

/// The download with the test build of the program in it.
#[cfg(windows)]
fn real_download(_pc: &Pc) -> Vec<u8> {
    fs::read(program()).unwrap()
}

#[cfg(unix)]
fn real_download(pc: &Pc) -> Vec<u8> {
    let folder = format!("pack/whatgotin-{}", target());
    fs::create_dir_all(pc.path(&folder)).unwrap();
    fs::copy(program(), pc.path(&format!("{folder}/whatgotin"))).unwrap();
    pack(pc)
}

/// A download whose program only notes that it was started.
#[cfg(unix)]
fn pretend_download(pc: &Pc) -> Vec<u8> {
    use std::os::unix::fs::PermissionsExt;
    let name = format!("pack/whatgotin-{}/whatgotin", target());
    pc.write(&name, "#!/bin/sh\necho x > \"$ENGINE_TEST_ROOT/started\"\n");
    fs::set_permissions(pc.path(&name), fs::Permissions::from_mode(0o755)).unwrap();
    pack(pc)
}

/// Windows has no scripts that pass for an `.exe`, so this is the real one.
#[cfg(windows)]
fn pretend_download(pc: &Pc) -> Vec<u8> {
    real_download(pc)
}

#[cfg(unix)]
fn pack(pc: &Pc) -> Vec<u8> {
    let status = Command::new("tar")
        .arg("-C")
        .arg(pc.path("pack"))
        .arg("-czf")
        .arg(pc.path(&file_name()))
        .arg(format!("whatgotin-{}", target()))
        .status()
        .unwrap();
    assert!(status.success());
    fs::read(pc.path(&file_name())).unwrap()
}

/// A line of `SHA256SUMS`.
fn sum(bytes: &[u8], name: &str) -> String {
    let hash: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{hash}  {name}\n")
}

/// Serves these files, and the script of this system, until the test ends. Returns where.
fn serve(files: Vec<(String, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (name, script) = SCRIPT;
    assert!(script.contains(ADDRESS), "{name} doesn't use {ADDRESS}");
    let mut files: HashMap<String, Vec<u8>> = files.into_iter().collect();
    files.insert(name.into(), script.replace(ADDRESS, &address).into_bytes());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let Some(Ok(request)) = lines.next() else {
                continue;
            };
            // Read the rest, or closing can lose the answer.
            for line in lines {
                if line.map_or(true, |l| l.is_empty()) {
                    break;
                }
            }
            let wanted = request
                .split(' ')
                .nth(1)
                .unwrap_or("")
                .trim_start_matches('/');
            let (status, body) = match files.get(wanted) {
                Some(body) => ("200 OK", body.as_slice()),
                None => ("404 Not Found", &b"Not Found"[..]),
            };
            // GitHub calls the files of a release this too.
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            // A client that stops early is its own problem.
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    address
}

/// Runs the line people run, on the throwaway computer, where nobody can answer.
fn install(pc: &Pc, address: &str) -> Said {
    only_on_a_pretend_computer();
    fs::create_dir_all(pc.path("tmp")).unwrap();
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("powershell");
        let line = format!("irm {address}/install.ps1 | iex");
        command.args(["-NoProfile", "-Command", &line]);
        // Started from PowerShell 7, this would make 5.1 load the wrong modules.
        command.env_remove("PSModulePath");
        command
    };
    #[cfg(unix)]
    let mut command = {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("sh");
        let line = format!("curl -fsSL {address}/install.sh | sh");
        command.args(["-c", &line]);
        // Without this, a test started in a terminal would ask its question there.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        command
    };
    command
        .env("ENGINE_TEST_ROOT", pc.dir.path())
        .env("HOME", pc.path("home"))
        .env("USERPROFILE", pc.path("home"))
        .env("LOCALAPPDATA", pc.path("home/AppData/Local"))
        .env("TEMP", pc.path("tmp"))
        .env("TMP", pc.path("tmp"))
        .env("TMPDIR", pc.path("tmp"))
        .env("SHELL", "/bin/bash")
        .env("NO_PROXY", "127.0.0.1")
        .stdin(Stdio::null())
        // Files and not pipes, so that nothing it leaves running can keep the test waiting.
        .stdout(File::create(pc.path("out")).unwrap())
        .stderr(File::create(pc.path("err")).unwrap());
    let mut running = command.spawn().unwrap();
    let start = Instant::now();
    while running.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(90) {
            let _ = running.kill();
            panic!("it never finished: {}", pc.read("err"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut output = running.wait_with_output().unwrap();
    output.stdout = fs::read(pc.path("out")).unwrap();
    output.stderr = fs::read(pc.path("err")).unwrap();
    said(output)
}

fn left_in_temp(pc: &Pc) -> Vec<std::ffi::OsString> {
    let entries = fs::read_dir(pc.path("tmp")).unwrap();
    entries.map(|e| e.unwrap().file_name()).collect()
}

/// It said why, never started the program, and left nothing behind.
fn assert_stopped(pc: &Pc, said: &Said, why: &str) {
    let Said { code, out, err } = said;
    assert_ne!(*code, 0, "{out}{err}");
    // PowerShell breaks long error messages into lines.
    let unbroken = err.replace(['\r', '\n'], "");
    assert!(unbroken.contains(why), "expected {why:?} in: {out}{err}");
    // What the program says when it is asked for a command it doesn't have.
    assert!(!err.contains("unrecognized subcommand"), "{err}");
    assert!(!pc.path("started").exists(), "it started the program");
    assert!(!pc.path(PLACE).exists(), "it set the program up");
    assert_eq!(pc.read("home/.bashrc"), "mine\n");
    assert!(left_in_temp(pc).is_empty(), "{:?}", left_in_temp(pc));
}

#[test]
fn sets_the_program_up() {
    let pc = Pc::new();
    let download = real_download(&pc);
    let sums = sum(&download, &file_name()).into_bytes();
    let address = serve(vec![(file_name(), download), ("SHA256SUMS".into(), sums)]);

    let said = install(&pc, &address);

    assert_eq!(said.code, 0, "{}{}", said.out, said.err);
    assert!(pc.path(PLACE).is_file(), "{}{}", said.out, said.err);
    assert!(left_in_temp(&pc).is_empty(), "{:?}", left_in_temp(&pc));
}

#[test]
fn stops_at_a_wrong_checksum() {
    let pc = Pc::new();
    let sums = sum(b"something else", &file_name()).into_bytes();
    let address = serve(vec![
        (file_name(), pretend_download(&pc)),
        ("SHA256SUMS".into(), sums),
    ]);

    let said = install(&pc, &address);

    assert_stopped(&pc, &said, "is wrong, so it was not started");
}

#[test]
fn stops_if_the_checksum_is_not_listed() {
    let pc = Pc::new();
    let download = pretend_download(&pc);
    let sums = sum(&download, "another-file").into_bytes();
    let address = serve(vec![(file_name(), download), ("SHA256SUMS".into(), sums)]);

    let said = install(&pc, &address);

    assert_stopped(&pc, &said, "is not listed in SHA256SUMS");
}

#[test]
fn stops_if_the_download_is_not_there() {
    let pc = Pc::new();
    let sums = sum(b"anything", &file_name()).into_bytes();
    let address = serve(vec![("SHA256SUMS".into(), sums)]);

    let said = install(&pc, &address);

    assert_stopped(&pc, &said, "could not download");
}

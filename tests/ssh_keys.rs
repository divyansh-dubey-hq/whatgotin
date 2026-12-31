//! Changes to the files that decide who can sign in with SSH: told, never undone, and private keys
//! are never read.
mod common;
#[path = "../src/test_support.rs"]
#[allow(dead_code)]
mod test_support;
use common::{Pc, Said, wait_for};
use engine::changes::hash;
use engine::receipt::{Receipt, Store};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};
use test_support::set_readable;

const KEYS: &str = "home/.ssh/authorized_keys";
const ADMIN_KEYS: &str = "programs/ssh/administrators_authorized_keys";
const MINE: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMineMineMineMineMineMineMineMineMineMineMi me@home\n";
const THEIRS: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIThemThemThemThemThemThemThemThemThemThemTh them@else\n";
const PRIVATE: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nvery-private\n";
const SIGN_IN: &str = "lets its owner sign in to this computer";
const NOT_UNDONE: &str = "A removal doesn't undo it";

/// Runs an install that puts these texts in these files, whose folders must be there.
fn install(pc: &Pc, options: &[&str], files: &[(&str, &str)]) -> Said {
    let mut copies = Vec::new();
    for (i, (file, text)) in files.iter().enumerate() {
        let prepared = format!("prepared-{i}");
        pc.write(&prepared, text);
        copies.push((prepared, *file));
    }
    let copies: Vec<_> = copies.iter().map(|(from, to)| (&**from, *to)).collect();
    let install = pc.copier("install", &copies);
    assert_ok(pc.tool(&[&["run"], options, &[&install]].concat()))
}

/// The same for an install that also adds a file of its own, which can be removed.
fn install_demo(pc: &Pc, files: &[(&str, &str)]) -> Said {
    fs::create_dir_all(pc.path("home/.demo")).unwrap();
    let files = [files, &[("home/.demo/app", "x")]].concat();
    install(pc, &["--name", "demo"], &files)
}

/// An installer that deletes a file.
fn deleter(pc: &Pc, file: &str) -> String {
    let install = pc.installer("deleter", &["home/.demo/app"], &[], 0, 0);
    let path = pc.path(file);
    let delete = if cfg!(windows) {
        format!("del \"{}\"\r\n", path.display())
    } else {
        format!("rm '{}'\n", path.display())
    };
    let script = fs::read_to_string(&install).unwrap();
    let (first, rest) = script.split_once('\n').unwrap();
    fs::write(&install, format!("{first}\n{delete}{rest}")).unwrap();
    install
}

fn assert_ok(said: Said) -> Said {
    assert_eq!(said.code, 0, "{}\n{}", said.out, said.err);
    said
}

fn remove(pc: &Pc) -> Said {
    let said = assert_ok(pc.answer(&["remove", "demo"], "y\n"));
    // Such a file never keeps the receipt on the list.
    assert!(pc.tool(&["list"]).out.contains("No receipts yet"));
    said
}

fn receipt(pc: &Pc) -> Receipt {
    let dir = pc.path("data");
    Store { dir }.load("demo").unwrap()
}

/// Changes the saved receipt.
fn change_receipt(pc: &Pc, change: impl FnOnce(&mut Value)) {
    let file = pc.path("data/receipts/demo/receipt.json");
    let mut json = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    change(&mut json);
    fs::write(&file, json.to_string()).unwrap();
}

/// Everything that `show` can print about it.
fn shown(pc: &Pc) -> Vec<String> {
    let show = |option: &[&str]| assert_ok(pc.tool(&[&["show", "demo"], option].concat())).out;
    vec![show(&[]), show(&["--full"]), show(&["--json"])]
}

/// The text of every file in our own folder.
fn saved(folder: &Path) -> String {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let text = |path: &Path| match fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => saved(path),
    };
    entries.map(|entry| text(&entry.path())).collect()
}

fn assert_silent(text: &str) {
    for word in [".ssh", "SSH", "sign in", "undo it"] {
        assert!(!text.contains(word), "{word}: {text}");
    }
}

#[test]
fn a_key_that_lets_someone_sign_in_is_pointed_out() {
    let pc = Pc::new();
    pc.write(KEYS, MINE);
    let both = format!("{MINE}{THEIRS}");
    let run = install_demo(&pc, &[(KEYS, &both)]);
    let [summary, full, json] = &shown(&pc)[..] else {
        panic!()
    };
    for text in [&run.err, summary, full] {
        let place = |part: &str| {
            text.find(part)
                .unwrap_or_else(|| panic!("{part} is not in: {text}"))
        };
        let file = place("~/.ssh/authorized_keys   changed, +1 line");
        assert!(file < place("them@else") && place("them@else") < place(SIGN_IN));
        assert!(place(SIGN_IN) < place(NOT_UNDONE));
        assert!(place(NOT_UNDONE) < place("Added"));
        assert!(!text.contains("me@home"), "{text}");
        assert!(!text.contains("all of this"), "{text}");
    }
    assert!(run.err.contains("To reverse the rest"), "{}", run.err);
    let json: Value = serde_json::from_str(json).unwrap();
    let file = &json["changes"]["ssh"]["files"][0];
    assert_eq!(file["new_lines"][0], THEIRS.trim());

    let remove = remove(&pc);
    let (preview, outcome) = remove.out.split_once("Removed \"demo\"").unwrap();
    for text in [preview, outcome] {
        for part in ["~/.ssh/authorized_keys", "them@else", SIGN_IN, NOT_UNDONE] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }
    assert!(!remove.out.contains("Completely"), "{}", remove.out);
    // In a removal, a plus is for lines that it writes.
    assert!(!remove.out.contains("+ ssh"), "{}", remove.out);
    assert!(!pc.path("home/.demo/app").exists());
    assert_eq!(pc.read(KEYS), both);
}

#[test]
fn a_new_private_key_is_noticed_and_stays_private() {
    let pc = Pc::new();
    pc.write("home/.ssh/id_old", PRIVATE);
    let longer = format!("{PRIVATE}more\n");
    let files = [("home/.ssh/id_new", PRIVATE), ("home/.ssh/id_old", &longer)];
    let run = install_demo(&pc, &files);
    assert!(run.err.contains("~/.ssh/id_new   new file"), "{}", run.err);
    assert!(run.err.contains("~/.ssh/id_old   changed"), "{}", run.err);
    assert!(run.err.contains(NOT_UNDONE), "{}", run.err);
    // These two let nobody in.
    assert!(!run.err.contains(SIGN_IN), "{}", run.err);
    let mut texts = [shown(&pc), vec![run.err, run.out]].concat();
    let removed = remove(&pc);
    assert!(removed.out.contains("~/.ssh/id_new"), "{}", removed.out);
    assert!(!removed.out.contains("Completely"), "{}", removed.out);
    assert!(!removed.out.contains(SIGN_IN), "{}", removed.out);
    texts.extend([removed.out, removed.err, saved(&pc.path("data"))]);
    for text in texts {
        assert!(!text.contains("PRIVATE") && !text.contains("very-"));
    }
    assert_eq!(pc.read("home/.ssh/id_new"), PRIVATE);
}

#[test]
fn the_text_of_a_changed_config_is_not_kept() {
    let pc = Pc::new();
    pc.write("home/.ssh/config", "Host old-secret\n");
    let run = install_demo(&pc, &[("home/.ssh/config", "Host new-secret\n")]);
    assert!(run.err.contains("~/.ssh/config   changed"), "{}", run.err);
    let removed = remove(&pc);
    assert!(removed.out.contains("~/.ssh/config"), "{}", removed.out);
    for text in [run.err, removed.out, saved(&pc.path("data"))] {
        assert!(!text.contains("-secret"), "{text}");
    }
}

/// The first look is on the disk while the installer runs.
#[test]
fn an_unfinished_record_holds_no_private_text_and_can_be_finished() {
    let pc = Pc::new();
    let mine = format!("# very-secret\n{MINE}");
    for (file, text) in [
        ("home/.ssh/id_old", PRIVATE),
        ("home/.ssh/config", "Host very-secret\n"),
        (KEYS, &mine),
    ] {
        pc.write(file, text);
    }
    let install = pc.installer("install", &["home/.demo/app"], &[], 1, 0);
    let mut running = pc.command(&["run", &install]).spawn().unwrap();
    wait_for(&pc.path("home/.demo/app"));
    let pending = saved(&pc.path("data/pending"));
    assert!(pending.contains("id_old"), "it should list the file");
    // Only new lines are kept, and there are none yet.
    for text in ["very-", "me@home"] {
        assert!(!pending.contains(text), "{pending}");
    }

    running.kill().unwrap();
    running.wait().unwrap();
    wait_for(&pc.path("install.done"));
    pc.write(KEYS, &format!("{mine}{THEIRS}"));
    let finish = assert_ok(pc.tool(&["finish"]));
    let line = "~/.ssh/authorized_keys   changed, +1 line";
    assert!(finish.out.contains(line), "{}", finish.out);
    assert!(finish.out.contains("them@else") && !finish.out.contains("very-"));
    assert!(!saved(&pc.path("data")).contains("very-"));
}

#[test]
fn a_deleted_file_is_told() {
    let pc = Pc::new();
    pc.write(KEYS, MINE);
    let run = assert_ok(pc.tool(&["run", "--name", "demo", &deleter(&pc, KEYS)]));
    let line = "~/.ssh/authorized_keys   deleted";
    assert!(run.err.contains(line), "{}", run.err);
    let removed = remove(&pc);
    assert!(removed.out.contains("authorized_keys"), "{}", removed.out);
    assert!(!removed.out.contains("Completely"), "{}", removed.out);
}

#[test]
fn a_new_date_alone_is_no_change() {
    let pc = Pc::new();
    pc.write(KEYS, MINE);
    let hour = std::time::Duration::from_secs(3600);
    let file = fs::File::options().write(true).open(pc.path(KEYS)).unwrap();
    file.set_modified(std::time::SystemTime::now() - hour)
        .unwrap();
    drop(file);
    let run = install_demo(&pc, &[(KEYS, MINE)]);
    assert_silent(&run.err);
    assert!(run.err.contains("To reverse all of this"), "{}", run.err);
    let removed = remove(&pc);
    assert_silent(&removed.out);
    assert!(removed.out.contains("Completely"), "{}", removed.out);
}

#[test]
fn computers_that_ssh_has_met_are_no_news() {
    let pc = Pc::new();
    pc.write("home/.ssh/known_hosts", "one\n");
    let files = [
        ("home/.ssh/known_hosts", "one\ntwo\n"),
        ("home/.ssh/known_hosts.old", "one\n"),
    ];
    assert_silent(&install_demo(&pc, &files).err);
    assert!(remove(&pc).out.contains("Completely"));
}

#[test]
fn a_file_that_is_back_as_it_was_is_not_mentioned() {
    let pc = Pc::new();
    pc.write(KEYS, MINE);
    let both = format!("{MINE}{THEIRS}");
    let files = [(KEYS, &*both), ("home/.ssh/id_new", PRIVATE)];
    assert!(install_demo(&pc, &files).err.contains(SIGN_IN));
    pc.write(KEYS, MINE);
    fs::remove_file(pc.path("home/.ssh/id_new")).unwrap();
    let removed = remove(&pc);
    assert_silent(&removed.out);
    assert!(removed.out.contains("Completely"), "{}", removed.out);
}

/// There is nothing to remove, but there is something to say.
#[test]
fn an_install_that_only_adds_a_key_is_told_too() {
    for (args, typed) in [
        (vec!["remove", "demo", "--yes"], ""),
        (vec!["remove", "demo"], "y\n"),
    ] {
        let pc = Pc::new();
        fs::create_dir(pc.path("home/.ssh")).unwrap();
        let run = install(&pc, &["--name", "demo"], &[(KEYS, THEIRS)]);
        let line = "~/.ssh/authorized_keys   new file, +1 line";
        assert!(run.err.contains(line), "{}", run.err);
        for lie in ["No changes found", "To reverse"] {
            assert!(!run.err.contains(lie), "{}", run.err);
        }
        let removed = assert_ok(pc.answer(&args, typed));
        for part in ["~/.ssh/authorized_keys", "them@else", SIGN_IN, NOT_UNDONE] {
            assert!(removed.out.contains(part), "{part}: {}", removed.out);
        }
        assert!(removed.out.contains("off the list"), "{}", removed.out);
        assert!(!removed.out.contains("Completely"), "{}", removed.out);
        assert_eq!(pc.read(KEYS), THEIRS);
    }
}

#[test]
fn a_second_run_adds_to_the_first() {
    let pc = Pc::new();
    pc.write(KEYS, MINE);
    let first = format!("{MINE}{THEIRS}");
    install_demo(&pc, &[(KEYS, &first)]);
    let second = format!("{first}{}", THEIRS.replace("them", "more"));
    let run = install(&pc, &["--add-to", "demo"], &[(KEYS, &second)]);
    let line = "~/.ssh/authorized_keys   changed, +2 lines";
    assert!(run.err.contains(line), "{}", run.err);
    let files = receipt(&pc).changes.ssh.files;
    assert_eq!(files.len(), 1);
    let size = |state: &Option<engine::ssh::State>| state.as_ref().map(|s| s.size as usize);
    assert_eq!(size(&files[0].before), Some(MINE.len()));
    assert_eq!(size(&files[0].after), Some(second.len()));

    // A third one that takes both out again leaves nothing to say.
    let run = install(&pc, &["--add-to", "demo"], &[(KEYS, MINE)]);
    assert_silent(&run.err);
    assert!(remove(&pc).out.contains("Completely"));
}

#[test]
fn a_receipt_from_before_this_still_works() {
    let pc = Pc::new();
    install_demo(&pc, &[]);
    let file = pc.path("data/receipts/demo/receipt.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let changes = old["changes"].as_object_mut().unwrap();
    assert!(changes.remove("ssh").is_some());
    fs::write(&file, old.to_string()).unwrap();
    for text in shown(&pc) {
        assert!(!text.contains("sign in"), "{text}");
    }
    assert!(remove(&pc).out.contains("Completely"));
}

/// Windows has one more file, whose keys let someone sign in as an administrator.
#[test]
fn a_key_for_administrators_is_pointed_out() {
    let pc = Pc::new();
    pc.write(ADMIN_KEYS, MINE);
    let both = format!("{MINE}{THEIRS}");
    let run = install_demo(&pc, &[(ADMIN_KEYS, &both)]);
    let line = "administrators_authorized_keys   changed, +1 line";
    assert!(run.err.contains(line), "{}", run.err);
    assert!(run.err.contains(SIGN_IN), "{}", run.err);
    assert!(!run.err.contains("Unsure"), "{}", run.err);
    let removed = remove(&pc);
    assert!(removed.out.contains("them@else"), "{}", removed.out);
    assert!(!removed.out.contains("Completely"), "{}", removed.out);
    assert_eq!(pc.read(ADMIN_KEYS), both);
}

/// The folder can't go with that file in it, but this must not keep the receipt for ever.
#[test]
fn a_new_folder_with_keys_for_administrators_stays() {
    let pc = Pc::new();
    let files = [ADMIN_KEYS, "programs/ssh/sshd_config", "home/.demo/app"];
    let install = pc.installer("install", &files, &[], 0, 0);
    let run = assert_ok(pc.tool(&["run", "--name", "demo", &install]));
    let line = "administrators_authorized_keys   new file, +1 line";
    assert!(run.err.contains(line), "{}", run.err);
    // Nothing but the time ties that folder to the install, so it is asked about.
    let removed = pc.answer(&["remove", "demo"], "y\ny\n");
    assert_eq!(removed.code, 0, "{}{}", removed.out, removed.err);
    assert!(removed.out.contains("Removed \"demo\""), "{}", removed.out);
    assert!(pc.path(ADMIN_KEYS).exists());
    assert!(!pc.path("programs/ssh/sshd_config").exists());
}

#[test]
fn scripts_get_it_too_and_people_still_see_the_warning() {
    let pc = Pc::new();
    fs::create_dir(pc.path("home/.ssh")).unwrap();
    let line = format!("environment=\"API_TOKEN=abc\" {THEIRS}");
    let run = install(&pc, &["--name", "demo", "--json"], &[(KEYS, &line)]);
    let json: Value = serde_json::from_str(&run.out).unwrap();
    let file = &json["changes"]["ssh"]["files"][0];
    assert!(file["before"].is_null() && file["after"]["size"].is_u64());
    let shown = file["new_lines"][0].as_str().unwrap();
    assert!(shown.contains("them@else") && !shown.contains("abc"));
    assert!(run.err.contains(SIGN_IN) && run.err.contains(NOT_UNDONE));
    assert!(!run.err.contains("abc"), "{}", run.err);
}

#[test]
fn owns_knows_these_files_too() {
    let pc = Pc::new();
    pc.write(KEYS, MINE);
    install_demo(&pc, &[(KEYS, THEIRS), ("home/.ssh/id_new", PRIVATE)]);
    for (file, how) in [("authorized_keys", "edited"), ("id_new", "added")] {
        let owns = assert_ok(pc.tool(&["owns", &format!("~/.ssh/{file}")]));
        assert!(owns.out.contains(how), "{}", owns.out);
    }
}

/// Such a line can be made for any key, so that it has the same size and simple hash as mine.
const SAME_AS_MINE: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIThemThemThemThemThemThemThemThemThemThemTh \
    xxxxxxxxxxxtmdafe\x02\x01\x0f\x01\x02\x05\x06\x07\x0e\x06\x0e\x03\x03\x02\x05\x07\x03\x07\x05\n";
/// The same without looking at the size.
const LINE_LIKE_MINE: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIThemThemThemThemThemThemThemThemThemThemTh \
    lmqeoo\x07=\x01\x03\x01\x05\x06\x0e\x02\x03\x0e\x02{|\x06\x07\x03~:";

#[test]
fn a_key_that_is_made_to_look_like_mine_is_noticed() {
    let long = MINE.replace("me@home", "me@home-with-a-long-name-for-the-key");
    assert_eq!(long.len(), SAME_AS_MINE.len());
    assert_eq!(hash(long.as_bytes()), hash(SAME_AS_MINE.as_bytes()));
    assert_eq!(
        hash(MINE.trim().as_bytes()),
        hash(LINE_LIKE_MINE.as_bytes())
    );
    let added = format!("{MINE}{LINE_LIKE_MINE}\n");
    for (before, after) in [(&*long, SAME_AS_MINE), (MINE, &added)] {
        let pc = Pc::new();
        pc.write(KEYS, before);
        let run = install_demo(&pc, &[(KEYS, after)]);
        let line = "~/.ssh/authorized_keys   changed, +1 line";
        assert!(run.err.contains(line), "{}", run.err);
        assert!(run.err.contains("AAAAIThem"), "{}", run.err);
        let removed = remove(&pc);
        assert!(removed.out.contains("AAAAIThem"), "{}", removed.out);
        assert!(!removed.out.contains("Completely"), "{}", removed.out);
    }
}

/// A short password can be worked out from the size and the hash of its file.
#[test]
fn no_hash_is_ever_shown() {
    let pc = Pc::new();
    let file = "home/.ssh/environment";
    pc.write(file, "PASSWORD=old\n");
    pc.write(KEYS, MINE);
    let text = "PASSWORD=Tr0ub4d0\n";
    let files = [(file, text), (KEYS, &format!("{MINE}# theirs\n{THEIRS}"))];
    let run = install(&pc, &["--name", "demo", "--json"], &files);
    for json in [&run.out, &shown(&pc)[2]] {
        let json: Value = serde_json::from_str(json).unwrap();
        let files = json["changes"]["ssh"]["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        for file in files {
            let names = |value: &Value| -> Vec<String> {
                let mut names: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
                names.sort();
                names
            };
            let all = ["after", "before", "new_lines", "other_lines", "path"];
            assert_eq!(names(file), all);
            for state in ["before", "after"] {
                let names = names(&file[state]);
                assert_eq!(names, ["modified_ms", "size", "unread"]);
            }
        }
    }
    let receipt = pc.read("data/receipts/demo/receipt.json");
    for text in [text, "PASSWORD=old\n"] {
        let simple = hash(text.as_bytes()).to_string();
        assert!(!receipt.contains(&simple), "{receipt}");
    }
}

/// An installer that writes this text, and then takes away the right to read it. The size and the
/// date stay as they are.
fn closer(pc: &Pc, file: &str, text: &str) -> String {
    pc.write("prepared", text);
    let hour_ago = SystemTime::now() - Duration::from_secs(3600);
    for name in ["prepared", file] {
        if let Ok(file) = fs::File::options().write(true).open(pc.path(name)) {
            file.set_modified(hour_ago).unwrap();
        }
    }
    fs::create_dir_all(pc.path("home/.demo")).unwrap();
    pc.write("app", "x");
    let install = pc.copier("install", &[("prepared", file), ("app", "home/.demo/app")]);
    let (from, to) = (pc.path("prepared"), pc.path(file));
    let close = if cfg!(windows) {
        format!("icacls \"{}\" /deny *S-1-1-0:(RD) > nul\r\n", to.display())
    } else {
        let (from, to) = (from.display(), to.display());
        format!("touch -r '{from}' '{to}'\nchmod 0 '{to}'\n")
    };
    let script = fs::read_to_string(&install).unwrap();
    fs::write(&install, script + &close).unwrap();
    install
}

#[test]
fn a_file_that_cannot_be_read_any_more_never_counts_as_unchanged() {
    let swapped = THEIRS
        .replace("them@else", "me@home")
        .replace("Them", "Thex");
    assert_eq!(swapped.len(), MINE.len());
    let both = format!("{MINE}{THEIRS}");
    for (file, before, after) in [
        (KEYS, Some(MINE), &swapped),
        (KEYS, Some(MINE), &both),
        // Without admin rights, this is how it always is.
        (ADMIN_KEYS, None, &both),
    ] {
        let pc = Pc::new();
        fs::create_dir_all(pc.path(file).parent().unwrap()).unwrap();
        if let Some(before) = before {
            pc.write(file, before);
        }
        let install = closer(&pc, file, after);
        let run = assert_ok(pc.tool(&["run", "--name", "demo", &install]));
        let removed = remove(&pc);
        set_readable(&pc.path(file), true);
        let what = if before.is_some() {
            "changed"
        } else {
            "new file"
        };
        let line = format!("   {what}, but couldn't be read, so new keys in it aren't listed");
        assert!(run.err.contains(&line), "{}", run.err);
        assert!(run.err.contains(SIGN_IN) && run.err.contains(NOT_UNDONE));
        assert!(!run.err.contains("all of this"), "{}", run.err);
        let line = "and couldn't be read, so new keys in it aren't listed";
        assert!(removed.out.contains(line), "{}", removed.out);
        assert!(!removed.out.contains("Completely"), "{}", removed.out);
        assert_eq!(pc.read(file), *after);
    }
}

/// From before we had better hashes. Those can't prove that a file is as it was.
#[test]
fn a_receipt_with_the_older_hashes_never_calls_a_file_unchanged() {
    for is_readable in [true, false] {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        install_demo(&pc, &[(KEYS, &format!("{MINE}# theirs\n{THEIRS}"))]);
        // I took it out myself, and so it has the size, date and hash from before.
        pc.write(KEYS, MINE);
        let date = fs::metadata(pc.path(KEYS)).unwrap().modified().unwrap();
        let date = date.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        let state = |text: &str| {
            json!({
                "size": text.len(),
                "modified_ms": date.as_millis() as u64,
                "hash": hash(text.as_bytes()),
            })
        };
        change_receipt(&pc, |receipt| {
            let file = &mut receipt["changes"]["ssh"]["files"][0];
            let path = file["path"].clone();
            *file = json!({
                "path": path,
                "before": state(MINE),
                "after": state(THEIRS),
                "new_lines": [THEIRS.trim(), "[hidden]"],
            });
        });
        let [summary, full, json] = &shown(&pc)[..] else {
            panic!()
        };
        for text in [summary, full, json] {
            assert!(text.contains("them@else"), "{text}");
            assert!(!text.contains("hash"), "{text}");
        }
        set_readable(&pc.path(KEYS), is_readable);
        let removed = remove(&pc);
        set_readable(&pc.path(KEYS), true);
        let line = "~/.ssh/authorized_keys  isn't as it was";
        assert!(removed.out.contains(line), "{}", removed.out);
        assert!(!removed.out.contains("Completely"), "{}", removed.out);
        assert!(!removed.out.contains("them@else"), "{}", removed.out);
    }
}

/// `Include config.d/*` in `config` makes each of those files count.
#[test]
fn files_in_folders_are_noticed_too() {
    let pc = Pc::new();
    pc.write("home/.ssh/config", "Include config.d/*\n");
    for (name, text) in [("config.d/mine", "Host a\n"), ("config.d/old", "Host b\n")] {
        pc.write(&format!("home/.ssh/{name}"), text);
    }
    let new = [
        "config.d/new",
        "config.d/old",
        "keys/2026/work/id_x",
        "backup/authorized_keys",
        "known_hosts_too",
    ];
    let files = new.map(|name| format!("home/.ssh/{name}"));
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let install = pc.installer("install", &files, &[], 0, 0);
    let run = assert_ok(pc.tool(&["run", "--name", "demo", &install]));
    for name in new {
        let what = if name == "config.d/old" {
            "changed"
        } else {
            "new file"
        };
        let line = format!("~/.ssh/{name}   {what}\n");
        assert!(run.err.contains(&line), "{line}: {}", run.err);
    }
    assert!(!run.err.contains("config.d/mine"), "{}", run.err);
    // A copy of the keys lets nobody in.
    assert!(!run.err.contains(SIGN_IN), "{}", run.err);
    assert!(run.err.contains(NOT_UNDONE), "{}", run.err);
    let removed = remove(&pc);
    for name in new {
        assert!(removed.out.contains(name), "{name}: {}", removed.out);
    }
    assert!(!removed.out.contains("Completely"), "{}", removed.out);
}

#[test]
fn lines_without_a_key_do_not_hide_the_key() {
    let comments =
        "\n# --- added by the Acme agent ---\n# Do not edit.\n# Questions: help@acme\n# Today\n";
    // The same key under a newer name, and one after an option with a quote that never ends.
    let key = THEIRS.trim().split_once(' ').unwrap().1;
    for theirs in [
        THEIRS.trim().to_string(),
        format!("rsa-sha2-256 {key}"),
        format!("environment=\"TOKEN='\" ssh-ed25519 {key}' x"),
        // A key that is switched off isn't one.
        format!("{0}\n#{0}\n# {0}", THEIRS.trim()),
    ] {
        let pc = Pc::new();
        pc.write(KEYS, MINE);
        let run = install_demo(&pc, &[(KEYS, &format!("{MINE}{comments}{theirs}\n"))]);
        let others = 3 + theirs.lines().count();
        let [summary, full, json] = &shown(&pc)[..] else {
            panic!()
        };
        for text in [&run.err, summary, full] {
            let line = format!("authorized_keys   changed, +{} lines\n", others + 1);
            assert!(text.contains(&line), "{text}");
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            let at = lines.iter().position(|l| l.contains("them@else")).unwrap();
            assert!(lines[at].starts_with("+ ") && lines[at - 1].contains("changed"));
            let rest = format!("and {others} lines without a key");
            assert_eq!(lines[at + 1], rest, "{text}");
            assert!(!text.contains("[hidden]"), "{text}");
        }
        let json: Value = serde_json::from_str(json).unwrap();
        let file = &json["changes"]["ssh"]["files"][0];
        assert_eq!(file["other_lines"], others);
        assert_eq!(file["new_lines"].as_array().unwrap().len(), 1);
        // The other lines are in no file of ours either.
        assert!(!saved(&pc.path("data")).contains("Acme"));
        let removed = remove(&pc);
        assert!(removed.out.contains("them@else"), "{}", removed.out);
        assert!(!removed.out.contains("[hidden]"), "{}", removed.out);
    }
}

/// Nothing is known to have changed. But nobody may think that all is as it was.
#[test]
fn what_could_not_be_checked_is_named_in_a_removal_too() {
    let pc = Pc::new();
    pc.write(KEYS, MINE);
    let long = format!("{MINE}{THEIRS}# {}\n", "x".repeat(1024 * 1024));
    let run = install_demo(&pc, &[(KEYS, &long)]);
    let line = "~/.ssh/authorized_keys   couldn't be checked, so changes there aren't listed";
    let [summary, full, _] = &shown(&pc)[..] else {
        panic!()
    };
    for text in [&run.err, summary, full] {
        assert!(text.contains(line), "{text}");
        assert!(!text.contains("all of this"), "{text}");
    }
    let removed = remove(&pc);
    let line = "~/.ssh/authorized_keys  couldn't be checked, so please look at it yourself";
    assert_eq!(removed.out.matches(line).count(), 2, "{}", removed.out);
    assert!(!removed.out.contains("Completely"), "{}", removed.out);
    for text in [&run.err, &removed.out] {
        assert!(
            !text.contains(NOT_UNDONE) && !text.contains(SIGN_IN),
            "{text}"
        );
    }
}

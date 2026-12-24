//! Uses the real trash. Only for GitHub's throwaway machines.
mod common;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../src/test_support.rs"]
mod test_support;

use engine::held::Folder;
use engine::removal::trash::{SystemTrash, Trash};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// A new folder on the same disk as the home folder.
fn folder() -> TempDir {
    common::only_on_github();
    common::short_folder(&dirs::home_dir().unwrap())
}

fn is_gone(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err()
}

#[cfg(unix)]
#[test]
#[ignore = "uses the real trash, so it only runs on GitHub"]
fn files_folders_and_links_can_be_taken_back() {
    let dir = folder();
    let trash = if cfg!(target_os = "macos") {
        dirs::home_dir().unwrap().join(".Trash")
    } else {
        dirs::data_dir().unwrap().join("Trash/files")
    };
    let name = |what: &str| format!("{}-{what}", dir.path().file_name().unwrap().display());
    let (file, tree, link) = (name("ü file"), name("tree"), name("link"));
    fs::write(dir.path().join("target"), "target").unwrap();
    fs::write(dir.path().join(&file), "1").unwrap();
    fs::create_dir(dir.path().join(&tree)).unwrap();
    fs::write(dir.path().join(&tree).join("inside"), "2").unwrap();
    std::os::unix::fs::symlink("target", dir.path().join(&link)).unwrap();
    for name in [&file, &tree, &link] {
        let path = dir.path().join(name);
        SystemTrash.put(&path).unwrap();
        assert!(is_gone(&path), "{path:?}");
        fs::rename(trash.join(name), &path).unwrap();
    }
    let read = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(read(&file), "1");
    assert_eq!(read(&format!("{tree}/inside")), "2");
    let target = fs::read_link(dir.path().join(&link)).unwrap();
    assert_eq!(target, Path::new("target"));
    assert_eq!(read("target"), "target");
    #[cfg(target_os = "linux")]
    for name in [&file, &tree, &link] {
        let info = trash.join(format!("../info/{name}.trashinfo"));
        let text = fs::read_to_string(&info).unwrap();
        assert!(text.contains("\nPath=/"), "{text}");
        fs::remove_file(info).unwrap();
    }
}

/// With admin rights the folder is held, so that nobody can swap it. The trash has to work then too.
#[test]
#[ignore = "uses the real trash, so it only runs on GitHub"]
fn the_trash_works_while_the_folder_is_held() {
    let dir = folder();
    let inner = dir.path().join("folder");
    fs::create_dir_all(inner.join("tree")).unwrap();
    for name in ["file", "tree/inside"] {
        fs::write(inner.join(name), "1").unwrap();
    }
    let held = Folder::open(&inner, |_| true).unwrap();
    for name in ["file", "tree"] {
        SystemTrash.put_from(&held, name.as_ref()).unwrap();
        assert!(is_gone(&inner.join(name)), "{name}");
    }
    drop(held);
    // And nothing of ours is left in there.
    assert_eq!(fs::read_dir(&inner).unwrap().count(), 0);
    #[cfg(windows)]
    {
        let said = common::restore(dir.path());
        for name in ["file", "tree/inside"] {
            let text = fs::read_to_string(inner.join(name));
            assert_eq!(text.unwrap_or_else(|e| format!("{e}: {said}")), "1");
        }
    }
}

#[test]
#[ignore = "uses the real trash, so it only runs on GitHub"]
fn a_missing_file_is_an_error() {
    let dir = folder();
    assert!(SystemTrash.put(&dir.path().join("missing")).is_err());
}

#[cfg(windows)]
#[test]
#[ignore = "uses the real Recycle Bin, so it only runs on GitHub"]
fn restore_brings_files_and_folders_back() {
    let dir = folder();
    let (file, tree) = (dir.path().join("ü file.txt"), dir.path().join("tree"));
    fs::write(&file, "1").unwrap();
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("inside"), "2").unwrap();
    for path in [&file, &tree] {
        SystemTrash.put(path).unwrap();
        assert!(is_gone(path), "{path:?}");
    }
    let said = common::restore(dir.path());
    let read = |path: &Path| fs::read_to_string(path).unwrap_or_else(|e| format!("{e}: {said}"));
    assert_eq!(read(&file), "1");
    assert_eq!(read(&tree.join("inside")), "2");
}

#[cfg(windows)]
#[test]
#[ignore = "uses the real Recycle Bin, so it only runs on GitHub"]
fn a_link_goes_without_what_it_points_to() {
    let dir = folder();
    let (target, link) = (dir.path().join("target"), dir.path().join("link"));
    fs::create_dir(&target).unwrap();
    fs::write(target.join("mine"), "1").unwrap();
    test_support::link_dir(&target, &link);
    SystemTrash.put(&link).unwrap();
    assert!(is_gone(&link));
    assert_eq!(fs::read_to_string(target.join("mine")).unwrap(), "1");
}

/// Windows may refuse paths over 260 characters, but it must not lose them.
#[cfg(windows)]
#[test]
#[ignore = "uses the real Recycle Bin, so it only runs on GitHub"]
fn long_paths_are_never_lost() {
    let dir = folder();
    let mut deep = dir.path().join("tree");
    while deep.as_os_str().len() < 300 {
        deep.push("a folder with a long name");
    }
    let file = deep.join("a file with a long name.txt");
    fs::create_dir_all(&deep).unwrap();
    fs::write(&file, "1").unwrap();
    common::check_not_lost("a long path", dir.path(), &file, &file);
    let tree = dir.path().join("tree");
    common::check_not_lost("a folder with long paths", dir.path(), &tree, &file);
}

/// Windows offers to delete these for good. We must not.
#[cfg(windows)]
#[test]
#[ignore = "uses the real Recycle Bin, so it only runs on GitHub"]
fn a_file_too_big_for_the_recycle_bin_stays() {
    const SIZE: u64 = 1 << 40;
    let dir = folder();
    let tree = dir.path().join("tree");
    fs::create_dir(&tree).unwrap();
    let (big, small) = (tree.join("big"), tree.join("small"));
    fs::write(&small, "1").unwrap();
    let file = fs::File::create(&big).unwrap();
    // It only looks big, and takes no space on the disk.
    let sparse = std::process::Command::new("fsutil")
        .args(["sparse", "setflag"])
        .arg(&big)
        .output()
        .unwrap();
    assert!(sparse.status.success(), "{sparse:?}");
    file.set_len(SIZE).unwrap();
    drop(file);
    let error = SystemTrash.put(&big).unwrap_err().to_string();
    assert_eq!(error, "it is too big for the Recycle Bin");
    assert_eq!(fs::metadata(&big).unwrap().len(), SIZE);
    common::check_not_lost(
        "a folder with a file that is too big",
        dir.path(),
        &tree,
        &small,
    );
    assert_eq!(fs::metadata(&big).unwrap().len(), SIZE);
}

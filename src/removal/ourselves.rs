//! What is special when a removal takes away the program that carries it out.
use super::apply::folder_of;
use super::plan::Step;
use crate::held::Folder;
use crate::places::{APP, Places, is_inside, plain};
use crate::receipt::Store;
use anyhow::{Context, anyhow};
use std::env::consts::EXE_SUFFIX;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Whether these steps take away the program that `setup` put in its place, or the one that runs.
pub fn is_in(steps: &[Step], places: &Places) -> bool {
    running_in(steps).is_some() || holds(steps, &places.program())
}

/// The program that is running, if these steps take it away.
pub fn running_in(steps: &[Step]) -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    holds(steps, &program).then_some(program)
}

fn holds(steps: &[Step], program: &Path) -> bool {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let is_there = fs::symlink_metadata(program).is_ok();
    let program = real(program);
    let is_it =
        |step: &Step| matches!(step, Step::Trash { path, .. } if is_inside(&program, &real(path)));
    is_there && steps.iter().any(is_it)
}

/// Windows doesn't put a program in the Recycle Bin while it runs, but it can be moved. So this moves
/// it into our own folder, and leaves a copy that can go. Returns where it is now.
pub fn step_aside(
    program: &Path,
    places: &Places,
    store: &Store,
    is_admin: bool,
) -> anyhow::Result<PathBuf> {
    let (folder, name) = folder_of(program, places, false, is_admin)?;
    let data = store.hold()?;
    let aside = free_name(&data).context("every name is used already")?;
    folder.rename(name, &data, &aside)?;
    if let Err(error) = leave_copy(&folder, name, &data, &aside) {
        // Only half of it may be there.
        let _ = folder.remove_file(name);
        let back = data.rename(&aside, &folder, name);
        return Err(match back {
            Ok(()) => error,
            Err(_) => anyhow!(
                "{error:#}. {APP} is now here: {}",
                place(&data, &aside)?.display()
            ),
        });
    }
    place(&data, &aside)
}

fn place(folder: &Folder, name: &str) -> anyhow::Result<PathBuf> {
    Ok(plain(&folder.real()?).join(name))
}

/// With the same date, or the removal would take it for a file that someone changed.
fn leave_copy(folder: &Folder, name: &OsStr, data: &Folder, aside: &str) -> anyhow::Result<()> {
    let mut old = data.open_to_read(aside)?;
    let mut bytes = Vec::new();
    old.read_to_end(&mut bytes)?;
    let mut copy = folder.create(name)?;
    copy.write_all(&bytes)?;
    Ok(copy.set_modified(old.metadata()?.modified()?)?)
}

const ASIDE: &str = "last-program";

/// Takes away the ones that aren't running any more.
pub fn clean_up(data: &Folder) {
    for name in data.names().unwrap_or_default() {
        let text = name.to_string_lossy();
        if text.starts_with(ASIDE) && text.ends_with(EXE_SUFFIX) {
            let _ = data.remove_file(&name);
        }
    }
}

fn free_name(data: &Folder) -> Option<String> {
    clean_up(data);
    let numbered = (2..100).map(|n| format!("{ASIDE}-{n}{EXE_SUFFIX}"));
    let mut names = std::iter::once(format!("{ASIDE}{EXE_SUFFIX}")).chain(numbered);
    names.find(|name| !data.has(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::modified_ms;
    use crate::test_pc::Pc;

    fn store(pc: &Pc) -> Store {
        Store {
            dir: pc.places.data_dir.clone(),
        }
    }

    #[test]
    fn leaves_a_copy_that_looks_the_same() {
        let pc = Pc::new();
        pc.write("home/tools/demo", "program");
        let program = pc.path("home/tools/demo");
        let date = || modified_ms(&fs::metadata(&program).unwrap());
        let before = date();
        std::thread::sleep(std::time::Duration::from_millis(30));
        for is_admin in [false, true] {
            let aside = step_aside(&program, &pc.places, &store(&pc), is_admin).unwrap();
            // The temporary folder is behind a link on macOS.
            let data = fs::canonicalize(&pc.places.data_dir).unwrap();
            assert!(is_inside(&aside, &plain(&data)), "{aside:?}");
            assert_eq!(fs::read_to_string(&aside).unwrap(), "program");
            assert_eq!(pc.read("home/tools/demo"), "program");
            assert_eq!(date(), before);
        }
        // The first one wasn't in use any more, so it made room for the second.
        let data = store(&pc).hold().unwrap();
        let (first, second) = ["", "-2"].map(|n| format!("{ASIDE}{n}{EXE_SUFFIX}")).into();
        assert!(data.has(&first) && !data.has(second));
        data.create("receipt").unwrap();
        clean_up(&data);
        assert!(!data.has(first) && data.has("receipt"));
    }

    #[test]
    fn nothing_is_lost_if_it_cannot_step_aside() {
        let pc = Pc::new();
        pc.write("home/tools/demo", "program");
        // Our folder can't be made, because there is a file.
        pc.write("data", "in the way");
        let program = pc.path("home/tools/demo");
        assert!(step_aside(&program, &pc.places, &store(&pc), false).is_err());
        assert_eq!(pc.read("home/tools/demo"), "program");
        assert!(step_aside(&pc.path("home/none"), &pc.places, &store(&pc), false).is_err());
    }

    #[test]
    fn knows_when_a_removal_takes_the_program_away() {
        let pc = Pc::new();
        let trash = |path: &str| Step::Trash {
            path: pc.path(path),
            files: 1,
            bytes: 1,
        };
        assert!(!is_in(&[trash("home")], &pc.places), "it isn't there");
        let program = pc.places.program();
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "program").unwrap();
        pc.write("home/other/app", "1");
        assert!(is_in(&[trash("home/other"), trash("home")], &pc.places));
        assert!(!is_in(&[trash("home/other")], &pc.places));
        assert_eq!(running_in(&[trash("home")]), None);
        let us = std::env::current_exe().unwrap();
        let step = Step::Trash {
            path: us.parent().unwrap().into(),
            files: 1,
            bytes: 1,
        };
        assert_eq!(running_in(&[step]), Some(us));
    }
}

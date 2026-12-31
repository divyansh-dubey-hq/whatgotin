//! Tells what surely came with an install from what could be yours. While something installs, you can
//! make a skill for your agent or a script in `~/.local/bin`, and those look new too.
use crate::belongs::{folders_with_a_clue, holds, is_surely_its, last_part, leads_into};
use crate::belongs::{things, unit_files};
use crate::changes::Own;
use crate::elsewhere::{Clues, names_path};
use crate::extensions;
use crate::held;
use crate::owns::whole_path;
use crate::places::{Places, is_inside, path_key, same_path};
use crate::receipt::Receipt;
use crate::run::{known_names, whole_names};
use crate::system::{ItemKind, SystemItem};
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Programs that only start another one are small. Longer files aren't read.
const LONGEST_STARTER: u64 = 256 * 1024;

/// New files and folders of this receipt that nothing but their place and the time ties to the install.
/// With admin rights, no file is read for this, because it could be anyone's. Only whether it is a
/// compiled program is looked up, which takes the first four bytes.
pub fn maybe_yours(receipt: &Receipt, is_admin: bool, places: &Places) -> Vec<PathBuf> {
    let changes = &receipt.changes;
    let home = &places.roots[0];
    let names = whole_names(receipt);
    let has_its_name = |item: &SystemItem| {
        // The whole command of a job says more than its end.
        let id = match item.kind {
            ItemKind::ScheduledTask => &item.id,
            _ => last_part(&item.id),
        };
        names.iter().any(|name| holds(id, name))
    };
    let clues = Clues::in_receipt(changes, has_its_name, home);
    let own = Own {
        names: known_names(receipt),
        folders: Vec::new(),
    };
    let is_clear = |path: &PathBuf| {
        let leads = |folder: &Path| clues.lead_into(folder);
        !folders_with_a_clue([path], leads, &clues.programs(), &own, places).is_empty()
    };
    let things = things(&changes.added, places);
    let with_packages = things.iter().filter(|thing| thing.has_packages);
    let with_packages: HashSet<PathBuf> = with_packages.map(|thing| thing.path.into()).collect();
    let things = things.iter().map(|thing| thing.path.to_path_buf());
    let (its, mut others): (Vec<PathBuf>, Vec<PathBuf>) = things.partition(|path| {
        is_surely_its(path, &names, places)
            || with_packages.contains(path)
            || clues.lead_into(path)
            || extensions::is_one(path, places)
            || is_clear(path)
    });
    others.retain(|path| {
        let is_in_its = its.iter().any(|folder| is_inside(path, folder));
        let is_its = starts_one_of(path, &its, is_admin, home) || is_next_to(path, &its);
        !is_in_its && !is_its
    });
    others
}

/// Whether this is a link to one of these, or a small file with the path of one in it, as many commands
/// and menu entries are.
fn starts_one_of(path: &Path, its: &[PathBuf], is_admin: bool, home: &Path) -> bool {
    let Ok(about) = fs::symlink_metadata(path) else {
        return false;
    };
    if about.is_symlink() {
        let folder = path.parent().unwrap_or(path);
        let to = fs::read_link(path).map(|to| whole_path(&folder.join(to), home));
        return to.is_ok_and(|to| its.iter().any(|one| is_inside(&to, one)));
    }
    if is_admin || !about.is_file() || about.len() > LONGEST_STARTER {
        return false;
    }
    let text = fs::read(path).unwrap_or_default();
    let text = path_key(String::from_utf8_lossy(&text).as_ref().as_ref());
    its.iter().any(|one| names_path(&text, &path_key(one)))
}

/// Whether this program is in the folder of one of these and begins with its name, as `uvx` does next to
/// `uv`. Only for compiled ones, because a script with such a name can be your own.
fn is_next_to(path: &Path, its: &[PathBuf]) -> bool {
    let name = |file: &Path| {
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        stem.to_lowercase()
    };
    let begins = |one: &PathBuf| {
        let first = name(one);
        one.parent() == path.parent() && first.len() > 1 && name(path).starts_with(&first)
    };
    its.iter().any(begins) && is_compiled(path)
}

fn is_compiled(path: &Path) -> bool {
    const LINUX: &[u8] = b"\x7fELF";
    const MAC: &[&[u8]] = &[b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe"];
    let is_link = fs::symlink_metadata(path).is_ok_and(|about| about.is_symlink());
    let mut start = Vec::new();
    let read = held::open_plain(path).and_then(|file| file.take(4).read_to_end(&mut start));
    !is_link
        && read.is_ok()
        && (start.starts_with(b"MZ") || start == LINUX || MAC.contains(&&start[..]))
}

/// Whether a system item starts this file, or is read from it.
pub fn is_about(item: &SystemItem, path: &Path, places: &Places) -> bool {
    let is_from_it = match item.kind {
        ItemKind::Service => unit_files(item, places).any(|file| same_path(&file, path)),
        ItemKind::Startup => same_path(item.id.as_ref(), path),
        ItemKind::ScheduledTask => false,
        _ => return false,
    };
    is_from_it || leads_into(item, path)
}

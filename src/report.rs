//! Turns receipts into text for people.
use crate::advice;
use crate::agent_settings;
use crate::changes::{AddedTree, Changes, Edit, SettingsEdit, split_lines};
use crate::control::Sign;
use crate::downloads::{self, Downloads};
use crate::elsewhere::Elsewhere;
use crate::places::{APP, is_inside};
use crate::receipt::Receipt;
use crate::removal::apply::Outcome;
use crate::removal::plan::{KeepReason, Kept, RemovalPlan, Step, Thing};
use crate::secrets::{hide, hide_in_file, without_passwords};
use crate::snapshot::{Entry, Kind};
use crate::ssh::{self, Difference};
use crate::system::{ItemKind, Scope, SystemItem, UNKNOWN, cron, split_command};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// Longer lists of steps are shortened, unless someone asks for all of them. So are the lines of
/// each settings file.
const MOST_STEPS: usize = 12;
const MOST_LINES: usize = 6;
const MOST_IN_SUMMARY: usize = 15;
/// More about a step goes below it.
const NEXT_LINE: &str = "\n            ";
const MAY_HAVE_CHANGED: &str =
    "wasn't opened during the install, so something in it may have changed";
/// Comes after the name of a disk.
const TOO_SLOW: &str = "would have taken too long to look at";

/// What is before a line of a summary, and the line.
pub type Row = (&'static str, String);

/// At most 15 lines, however big the install was.
pub fn summary(r: &Receipt, home: &Path) -> String {
    let (c, name) = (&r.changes, clean(&r.name));
    let problem = match r.exit_code {
        // An agent doesn't say which of the two it was.
        _ if !r.complete && r.by.is_some() => {
            "  The install was interrupted, so this may not be everything.\n  \
             If you refused it, something else made these changes.\n"
                .to_string()
        }
        _ if !r.complete => {
            "  The install was interrupted, so this may not be everything.\n".to_string()
        }
        Some(0) | None => String::new(),
        Some(code) => format!("  The installer reported a problem (exit code {code}).\n"),
    };
    // The name comes last, below an empty line.
    let mut signs = advice::rows(&r.signs, r.trusted, home);
    signs.extend(advice::unclear(&r.unclear).map(|line| ("Unclear", line)));
    let who: Vec<Row> = ran_by(r, home).into_iter().collect();
    let taken = 2 + problem.lines().count() + signs.len() + who.len();
    let space = MOST_IN_SUMMARY.saturating_sub(taken);
    let for_ssh = ssh_lines(&c.ssh, home, usize::MAX).len();
    let others = rows_within(r, home, space.saturating_sub(for_ssh));
    // A few lines too many are better than a new key without its name.
    let warning = ssh_rows(&c.ssh, home, space.saturating_sub(others.len()).max(5));

    let mut text = table(&signs) + &table(&warning) + &table(&others);
    if text.is_empty() {
        text += "  No changes found.\n";
    }
    text += &table(&who);
    text += &problem;
    text += &format!("\n  Saved as \"{name}\".");
    let only_shown = ["Unsure", "Elsewhere", "Claude", ""];
    if !c.elsewhere.folders.is_empty()
        || others.iter().any(|(label, _)| !only_shown.contains(label))
    {
        let is_whole = c.changed.is_empty() && c.items_changed.is_empty() && c.ssh.is_empty();
        let is_whole = is_whole && c.agent.is_empty();
        let is_whole = is_whole && c.elsewhere.others() == 0 && c.elsewhere.too_slow.is_empty();
        let all = is_whole && c.closed.is_empty() && taken_away(c).is_empty();
        let what = match all {
            // Nobody can take back what someone did with that.
            true if could_take_control(r) => "what it changed",
            true => "all of this",
            false => "the rest",
        };
        text += &format!(" To reverse {what}: {APP} remove {name}");
    }
    text + "\n"
}

fn could_take_control(r: &Receipt) -> bool {
    r.signs.iter().any(Sign::could_take_control)
}

/// The signs that something could take control, and what changed in the files for SSH. For people who
/// asked for JSON.
pub fn warning(r: &Receipt, home: &Path) -> String {
    let unclear = advice::unclear(&r.unclear).map(|line| ("Unclear", line));
    table(&advice::rows(&r.signs, r.trusted, home))
        + &table(&unclear.into_iter().collect::<Vec<_>>())
        + &table(&ssh_rows(&r.changes.ssh, home, MOST_IN_SUMMARY))
}

/// Who ran it, if it wasn't you, and from where.
fn ran_by(r: &Receipt, home: &Path) -> Option<Row> {
    let mut line = clean(r.by.as_ref()?);
    let mut folders: Vec<&PathBuf> = Vec::new();
    for folder in r.ran.iter().filter_map(|ran| ran.folder.as_ref()) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    if let Some(folder) = folders.first() {
        line += &format!(" in {}", tilde(folder, home));
    }
    let scripts: BTreeSet<&PathBuf> = r.ran.iter().flat_map(|ran| &ran.scripts).collect();
    let first = r.ran.iter().find_map(|ran| ran.scripts.first());
    if let Some(script) = first {
        let name = script.strip_prefix(folders.first().map_or(home, |folder| folder));
        line += &match name {
            Ok(name) => format!(", from the script {}", clean(&name.to_string_lossy())),
            Err(_) => format!(", from the script {}", tilde(script, home)),
        };
    }
    let more = scripts.len().saturating_sub(1) + folders.len().saturating_sub(1);
    if more > 0 {
        line += &format!(", and {more} more");
    }
    Some(("Run by", line))
}

/// Every folder that something ran in, and every script.
fn where_it_ran(r: &Receipt, home: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    for ran in &r.ran {
        let folder = ran.folder.iter().map(|folder| tilde(folder, home));
        let script = |file: &PathBuf| format!("the script {}", tilde(file, home));
        for line in folder.chain(ran.scripts.iter().map(script)) {
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines
}

pub fn table(rows: &[Row]) -> String {
    let line = |(label, line): &Row| format!("  {label:<10}{line}\n");
    rows.iter().map(line).collect()
}

fn ssh_rows(changes: &ssh::Changes, home: &Path, space: usize) -> Vec<Row> {
    let lines = ssh_lines(changes, home, space).into_iter().enumerate();
    lines
        .map(|(i, line)| (if i == 0 { "Check" } else { "" }, line))
        .collect()
}

/// At most `space` lines. If that is too little, a new key matters more than the other files, and
/// the files matter more than another key.
fn ssh_lines(changes: &ssh::Changes, home: &Path, space: usize) -> Vec<String> {
    let notes = ssh_notes(changes.files.iter().map(|file| file.path.as_path()));
    let space = space.saturating_sub(notes.len());
    for (most, others_too) in [(3, true), (2, true), (2, false), (1, false), (0, false)] {
        let [mut lines, others] = ssh_files(changes, home, Some(most));
        let needed = if others_too {
            others.len()
        } else {
            others.len().min(1)
        };
        if lines.len() + needed <= space {
            lines.extend(shorten(others, space - lines.len()));
            lines.extend(notes);
            return lines;
        }
    }
    let files = ssh_files(changes, home, Some(0)).concat();
    [shorten(files, space), notes].concat()
}

/// First the files with keys to sign in, and then all others, those that matter most first. Below each
/// one what is new in it: at most so many lines, or all of them.
fn ssh_files(changes: &ssh::Changes, home: &Path, most: Option<usize>) -> [Vec<String>; 2] {
    let about = |file: &&ssh::Change| {
        let mut line = format!("{}   ", tilde(&file.path, home));
        line += match file.difference() {
            Difference::New => "new file",
            Difference::Deleted => "deleted",
            _ => "changed",
        };
        let new = file.new_in_it();
        if new.unread {
            line += &format!(", but {}", unread(&file.path));
        }
        let all = new.keys.len() + new.others;
        if all > 0 {
            line += &format!(", +{}", count(all, "line"));
        }
        let mut lines = vec![line];
        lines.extend(new_lines(&new, "+ ", most));
        lines
    };
    let (first, others): (Vec<_>, Vec<_>) = changes
        .files
        .iter()
        .partition(|file| ssh::is_for_sign_in(&file.path));
    let matters = |path: &Path| ssh::is_for_sign_in(path) || ssh::is_settings(path);
    let not_checked = changes.not_checked.iter().map(|path| {
        let line = "couldn't be checked, so changes there aren't listed";
        let line = format!("{}   {line}", tilde(path, home));
        (!matters(path), vec![line])
    });
    let others = others
        .iter()
        .map(|file| (!matters(&file.path), about(file)));
    let mut others: Vec<(bool, Vec<String>)> = not_checked.chain(others).collect();
    // Anyone can put many other files there, and longer lists are cut.
    others.sort_by_key(|(is_minor, _)| *is_minor);
    let others = others.into_iter().flat_map(|(_, lines)| lines);
    [first.iter().flat_map(about).collect(), others.collect()]
}

/// The lines with a key, each with this mark, and then the number of others. With only one line there
/// is no number, because it is also next to the name of the file.
fn new_lines(new: &ssh::New, mark: &str, most: Option<usize>) -> Vec<String> {
    let key = |line: &String| match most {
        Some(_) => format!("{mark}{}", cut_middle(&key_line(line), 60, 40)),
        None => format!("{mark}{}", key_line(line)),
    };
    let all = new.keys.len() + usize::from(new.others > 0);
    let most = most.unwrap_or(all);
    let shown = if all > most {
        most.saturating_sub(1).max(1)
    } else {
        all
    };
    let mut lines: Vec<String> = new.keys.iter().take(shown.min(most)).map(key).collect();
    let mut rest = Vec::new();
    if new.keys.len() > shown {
        rest.push(count(new.keys.len() - shown, "more key"));
    }
    if new.others > 0 {
        rest.push(count(new.others, "line") + " without a key");
    }
    if lines.len() < most && !rest.is_empty() {
        let start = if lines.is_empty() { "" } else { "and " };
        lines.push(format!("{start}{}", rest.join(" and ")));
    }
    lines
}

fn unread(path: &Path) -> &'static str {
    match ssh::is_for_sign_in(path) {
        true => "couldn't be read, so new keys in it aren't listed",
        false => "couldn't be read",
    }
}

/// What it means that these files for SSH have changed.
fn ssh_notes<'a>(changed: impl Iterator<Item = &'a Path>) -> Vec<String> {
    let mut notes = Vec::new();
    let changed: Vec<_> = changed.collect();
    if changed.iter().any(|path| ssh::is_for_sign_in(path)) {
        notes.push("A key in authorized_keys lets its owner sign in to this computer.".into());
    }
    if !changed.is_empty() {
        notes.push("If you didn't expect this, look into it. A removal doesn't undo it.".into());
    }
    notes
}

/// A line of `authorized_keys`, which can also have a command in it.
fn key_line(line: &str) -> String {
    clean_line(&hide_in_file("authorized_keys".as_ref(), line))
}

/// Public keys are long. All of one kind start the same, and the end says whose it is.
pub fn cut_middle(line: &str, start: usize, end: usize) -> String {
    let letters: Vec<char> = line.chars().collect();
    if letters.len() <= start + "...".len() + end {
        return line.to_string();
    }
    let part = |letters: &[char]| letters.iter().collect::<String>();
    let (start, end) = (&letters[..start], &letters[letters.len() - end..]);
    format!("{}...{}", part(start), part(end))
}

/// What Claude Code starts by itself since the install, and what a removal does about that. Only one line
/// if `most` is 0.
fn agent_lines(c: &agent_settings::Changes, home: &Path, most: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let file = tilde(&c.file, home);
    if most == 0 && !c.new.is_empty() {
        let more = count(c.new.len(), "new command");
        lines.push(format!(
            "runs {more} by itself, and a removal leaves that in {file}"
        ));
    } else if !c.new.is_empty() {
        lines.push("Claude Code now runs this by itself:".into());
        lines.extend(shorten(c.new.iter().map(agent_line).collect(), most));
        lines.push(format!("A removal leaves that in {file}"));
    }
    if c.unclear && (most > 0 || c.new.is_empty()) {
        lines.push(format!(
            "{file} changed. Couldn't tell if Claude Code runs something new now"
        ));
    }
    lines
}

fn agent_line(command: &agent_settings::Command) -> String {
    let when = cut_middle(&clean_line(&command.when), 40, 0);
    let line = clean_line(&hide(&command.line));
    format!("{when}: {}", cut_middle(&line, 80, 40))
}

/// How much of a summary is left out, if it gets too long. Each one leaves out more.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Cut {
    Nothing,
    /// Only how many places couldn't be opened.
    Closed,
    /// Only how many things can run by themselves.
    Runs,
    /// No lists at all.
    Lists,
}

/// As much as fits in so many lines. The shortest one, if that isn't enough either.
fn rows_within(r: &Receipt, home: &Path, space: usize) -> Vec<Row> {
    let cuts = [Cut::Nothing, Cut::Closed, Cut::Runs].into_iter();
    cuts.map(|cut| rows(r, home, cut))
        .find(|rows| rows.len() <= space)
        .unwrap_or_else(|| rows(r, home, Cut::Lists))
}

/// What was added and changed.
fn rows(r: &Receipt, home: &Path, cut: Cut) -> Vec<Row> {
    let c = &r.changes;
    let brief = cut >= Cut::Lists;
    let mut rows: Vec<Row> = Vec::new();

    let mut trees: Vec<&AddedTree> = c.added.iter().collect();
    trees.sort_by_key(|t| (std::cmp::Reverse(t.bytes), &t.root));
    if let [tree] = trees[..] {
        let (what, much) = if tree.is_folder() {
            let files = count(tree.file_count(), "file");
            ("1 folder", format!("{}{files}", packages_in(&trees, ", ")))
        } else {
            ("1 file", size(tree.bytes))
        };
        let root = tilde(&tree.root, home);
        rows.push(("Added", format!("{what:<12}{root}  ({much})")));
    } else if !trees.is_empty() {
        let folders = trees.iter().filter(|t| t.is_folder()).count();
        let mut what = Vec::new();
        if folders > 0 {
            what.push(count(folders, "folder"));
        }
        if trees.len() > folders {
            what.push(count(trees.len() - folders, "file"));
        }
        let files = trees.iter().map(|t| t.file_count()).sum();
        let bytes = trees.iter().map(|t| t.bytes).sum();
        let packages = packages_in(&trees, ", ");
        let much = format!("({packages}{}, {})", count(files, "file"), size(bytes));
        rows.push(("Added", format!("{}  {much}", what.join(", "))));
        if !brief {
            let lines = trees.iter().map(|t| tilde(&t.root, home)).collect();
            rows.extend(shorten(lines, 3).into_iter().map(|line| ("", line)));
        }
    }

    let mut edits: Vec<_> = c.settings.iter().map(|e| edit_line(e, home)).collect();
    if brief && edits.len() > 1 {
        edits = vec![count(edits.len(), "settings file")];
    }
    for (i, line) in shorten(edits, 3).into_iter().enumerate() {
        rows.push((if i == 0 { "Changed" } else { "" }, line));
    }
    if !c.changed.is_empty() {
        let files = count(c.changed.len(), "existing file");
        rows.push((
            "Replaced",
            format!("{files} (the old versions weren't saved)"),
        ));
    }
    let gone = taken_away(c);
    if !gone.is_empty() {
        rows.push(("Deleted", format!("{} that you had", gone.join(", "))));
    }
    if !c.path_added.is_empty() {
        let n = c.path_added.len();
        let entries = if n == 1 { "entry" } else { "entries" };
        rows.push(("PATH", format!("{n} new {entries}")));
    }
    let mut kinds: Vec<(&str, usize)> = Vec::new();
    for name in c.items_added.iter().map(|item| kind_name(item.kind)) {
        match kinds.iter_mut().find(|(known, _)| *known == name) {
            Some((_, n)) => *n += 1,
            None => kinds.push((name, 1)),
        }
    }
    let mut system: Vec<String> = kinds.iter().map(|(name, n)| count(*n, name)).collect();
    if !c.items_changed.is_empty() {
        system.push(format!(
            "{} changed",
            count(c.items_changed.len(), "setting")
        ));
    }
    let runs = c.items_added.iter().filter(|item| can_run(item).is_some());
    let runs = runs.count();
    if !system.is_empty() {
        let mut line = system.join(", ");
        if cut >= Cut::Runs && runs > 0 {
            let themselves = if runs == 1 { "itself" } else { "themselves" };
            line += &format!(". {runs} can run by {themselves}");
        }
        rows.push(("System", line));
    }
    if cut < Cut::Runs {
        let lines = running(c, 3).into_iter().enumerate();
        rows.extend(lines.map(|(i, line)| (if i == 0 { "Can run" } else { "" }, line)));
    }
    let agent = agent_lines(&c.agent, home, if cut >= Cut::Runs { 0 } else { 3 });
    for (i, line) in agent.into_iter().enumerate() {
        rows.push((if i == 0 { "Claude" } else { "" }, line));
    }
    let elsewhere = match cut < Cut::Runs {
        true => elsewhere_lines(&c.elsewhere, home, cut),
        false => Vec::new(),
    };
    for (i, line) in elsewhere.into_iter().enumerate() {
        rows.push((if i == 0 { "Elsewhere" } else { "" }, line));
    }
    let mut unsure = Vec::new();
    let (downloads, others) = downloads::sort_out(&c.unsure, home);
    let others = others.len() + c.items_unsure.len();
    rows.extend(in_cache(&downloads).map(|line| ("Cache", line)));
    if others > 0 {
        let changes = count(others, "change");
        unsure.push(format!("{changes}, probably from other programs"));
    }
    if cut >= Cut::Runs && !c.elsewhere.is_empty() {
        unsure.push(in_short(&c.elsewhere));
    }
    if !c.not_checked.is_empty() {
        unsure.push(format!("couldn't check: {}", not_checked(c)));
    }
    let mut closed = Vec::new();
    if cut >= Cut::Closed && !c.closed.is_empty() {
        let places = match &c.closed[..] {
            [one] => tilde(one, home),
            all => count(all.len(), "place"),
        };
        unsure.push(format!(
            "couldn't look into {places}, where something may have changed"
        ));
    } else {
        closed = shorten(closed_lines(c, home), 3);
    }
    if !unsure.is_empty() {
        closed.insert(0, unsure.join(". Also "));
    }
    for (i, line) in closed.into_iter().enumerate() {
        rows.push((if i == 0 { "Unsure" } else { "" }, line));
    }
    rows
}

/// What changed outside of the watched places. Names only the new folders, because all else may be your
/// own work.
fn elsewhere_lines(all: &Elsewhere, home: &Path, cut: Cut) -> Vec<String> {
    let mut lines = Vec::new();
    let mut trees: Vec<&AddedTree> = all.folders.iter().collect();
    trees.sort_by_key(|t| (std::cmp::Reverse(t.bytes), &t.root));
    let files = trees.iter().map(|t| t.file_count()).sum();
    if let [tree] = trees[..] {
        let (root, files) = (tilde(&tree.root, home), count(files, "file"));
        lines.push(format!("1 new folder  {root}  ({files})"));
    } else if !trees.is_empty() {
        let bytes = trees.iter().map(|t| t.bytes).sum();
        let much = format!("({}, {})", count(files, "file"), size(bytes));
        lines.push(format!("{}  {much}", count(trees.len(), "new folder")));
        if cut < Cut::Closed {
            let names = trees.iter().map(|t| tilde(&t.root, home)).collect();
            lines.extend(shorten(names, 3));
        }
    }
    if all.others() > 0 {
        let changes = count(all.others(), "other change");
        let them = if all.others() == 1 { "it" } else { "those" };
        lines.push(format!(
            "{changes}, maybe your own work. A removal leaves {them} alone"
        ));
    }
    if !all.too_slow.is_empty() {
        let disks: Vec<_> = all.too_slow.iter().map(|top| tilde(top, home)).collect();
        lines.push(format!("{} {TOO_SLOW}", disks.join(", ")));
    }
    match cut < Cut::Closed || lines.is_empty() {
        true => lines,
        false => vec![lines.join(". Also ")],
    }
}

fn in_short(all: &Elsewhere) -> String {
    let mut parts = Vec::new();
    if !all.folders.is_empty() {
        parts.push(count(all.folders.len(), "new folder"));
    }
    if all.others() > 0 {
        parts.push(count(all.others(), "other change"));
    }
    if parts.is_empty() {
        return format!("{} {TOO_SLOW}", count(all.too_slow.len(), "disk"));
    }
    format!("{} elsewhere", parts.join(" and "))
}

/// When this can run without anyone starting it, and what to call it.
fn can_run(item: &SystemItem) -> Option<(&'static str, String)> {
    let when = match item.kind {
        ItemKind::Startup if item.id.starts_with("/Library/LaunchDaemons/") => {
            "when the computer starts"
        }
        ItemKind::Startup => "when you sign in",
        ItemKind::ScheduledTask => "at set times",
        ItemKind::Service => "in the background",
        _ => return None,
    };
    if cron::line_of(&item.id).is_some() {
        return Some((when, hide(&item.id)));
    }
    let name = item.id.strip_prefix("user:").unwrap_or(&item.id);
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut ends = [".plist", ".service"].iter();
    let short = ends.find_map(|end| name.strip_suffix(end));
    Some((when, short.unwrap_or(name).to_string()))
}

/// All that can run by itself, one line for each time. Names at most so many of each.
fn running(c: &Changes, most: usize) -> Vec<String> {
    let mut all: Vec<(&str, Vec<String>)> = Vec::new();
    for (when, name) in c.items_added.iter().filter_map(can_run) {
        let name = cut_middle(&clean_line(&name), 60, 40);
        match all.iter_mut().find(|(other, _)| *other == when) {
            Some((_, names)) => names.push(name),
            None => all.push((when, vec![name])),
        }
    }
    let line = |(when, names): (&str, Vec<String>)| {
        let shown = names.len().min(most);
        let list = names[..shown].join(", ");
        match names.len() - shown {
            0 => format!("{when}: {list}"),
            more => format!("{when}: {list} and {more} more"),
        }
    };
    all.into_iter().map(line).collect()
}

fn closed_lines(c: &Changes, home: &Path) -> Vec<String> {
    let line = |path: &PathBuf| format!("{}   {MAY_HAVE_CHANGED}", tilde(path, home));
    c.closed.iter().map(line).collect()
}

/// What the install took away, and a removal can't bring back.
fn taken_away(c: &Changes) -> Vec<String> {
    let mut gone = Vec::new();
    if !c.deleted.is_empty() {
        gone.push(count(c.deleted.len(), "item"));
    }
    match c.path_removed.len() {
        0 => {}
        1 => gone.push("1 PATH entry".into()),
        n => gone.push(format!("{n} PATH entries")),
    }
    if !c.items_removed.is_empty() {
        gone.push(count(c.items_removed.len(), "system setting"));
    }
    gone
}

fn not_checked(c: &Changes) -> String {
    let mut names: Vec<&str> = c.not_checked.iter().map(|kind| kind_name(*kind)).collect();
    names.dedup();
    let names: Vec<String> = names.iter().map(|name| format!("{name}s")).collect();
    names.join(", ")
}

/// At most `max` lines, the last one being a count of the others.
/// Always leaves one line, because nothing may be left out without a word.
pub fn shorten(mut lines: Vec<String>, max: usize) -> Vec<String> {
    let max = max.max(1);
    if lines.len() > max {
        let more = lines.len() - (max - 1);
        lines.truncate(max - 1);
        lines.push(format!("and {} more", thousands(more as u64)));
    }
    lines
}

fn edit_line(edit: &SettingsEdit, home: &Path) -> String {
    let mut what = Vec::new();
    if edit.after_hash.is_none() {
        return format!("{}   deleted", tilde(&edit.path, home));
    }
    if !edit.existed() {
        what.push("new file".to_string());
    }
    let (added, lost) = (edit.added_lines().len(), edit.lines_lost());
    if added > 0 || lost == 0 {
        what.push(format!("+{}", count(added, "line")));
    }
    if lost > 0 {
        what.push(format!("-{}", count(lost, "line")));
    }
    format!("{}   {}", tilde(&edit.path, home), what.join(", "))
}

/// Every path and every line.
pub fn full(r: &Receipt, home: &Path) -> String {
    let c = &r.changes;
    let mut text = format!("{}\n", clean(&r.name));
    if let Some(by) = &r.by {
        text += &format!("Installed by {}\n", clean(by));
    }
    let mut section = |title: &str, lines: Vec<String>| {
        if !lines.is_empty() {
            text += &format!("\n{title}\n");
            for line in lines {
                text += &format!("  {line}\n");
            }
        }
    };
    let paths = |list: &[PathBuf]| list.iter().map(|p| tilde(p, home)).collect();
    let items = |list: &[SystemItem]| list.iter().map(item_line).collect();
    let entry = |(path, entry): &(PathBuf, Entry)| match entry.kind {
        Kind::File => format!("{}  ({})", tilde(path, home), size(entry.size)),
        Kind::Dir => tilde(path, home),
        Kind::Link => format!("{}  (link)", tilde(path, home)),
    };
    let path_entry = |(scope, entry): &(Scope, String)| for_whom(*scope, entry);

    let (signs, scripts): (Vec<&Sign>, Vec<&Sign>) =
        r.signs.iter().partition(|sign| sign.could_take_control());
    section("Could take control", advice::all(signs, home));
    section("Starts by itself", advice::all(scripts, home));
    section(
        "Starts by itself, and we couldn't tell what it runs or who has signed that",
        r.unclear.iter().map(|name| clean_line(name)).collect(),
    );
    let mut ssh = ssh_files(&c.ssh, home, None).concat();
    ssh.extend(ssh_notes(
        c.ssh.files.iter().map(|file| file.path.as_path()),
    ));
    section("Please check", ssh);
    section(
        "Commands",
        r.commands.iter().map(|c| clean_line(c)).collect(),
    );
    section("Ran in", where_it_ran(r, home));
    let added = c.added.iter().flat_map(|t| &t.entries);
    section("Added", added.map(entry).collect());
    for edit in &c.settings {
        let mut lines = lines_of(edit);
        if lines.is_empty() {
            lines.push(match edit.after_hash {
                None => "its text is saved, and a removal puts it back".into(),
                Some(_) => "no lines changed".into(),
            });
        }
        section(&format!("Changed {}", edit_line(edit, home)), lines);
    }
    section(
        "Replaced (the old versions weren't saved)",
        paths(&c.changed),
    );
    section("Deleted (no copies were saved)", paths(&c.deleted));
    section("PATH", c.path_added.iter().map(path_entry).collect());
    section(
        "Taken off the PATH",
        c.path_removed.iter().map(path_entry).collect(),
    );
    let whole = c.path_before.iter().flatten().map(path_entry).collect();
    section("The whole PATH before", whole);
    let with_value = |item: &SystemItem, value: &str| match value {
        "" | UNKNOWN => item_line(item),
        value => format!("{}  (was: {})", item_line(item), clean_line(value)),
    };
    section("System", items(&c.items_added));
    section("Can run without you starting it", running(c, usize::MAX));
    section("Claude Code", agent_lines(&c.agent, home, usize::MAX));
    let removed = c.items_removed.iter();
    section(
        "Deleted from the system",
        removed.map(|i| with_value(i, &i.value)).collect(),
    );
    let changed = c.items_changed.iter();
    section(
        "System settings changed",
        changed.map(|c| with_value(&c.item, &c.before)).collect(),
    );
    let elsewhere = c.elsewhere.folders.iter().flat_map(|t| &t.entries);
    section("New folders elsewhere", elsewhere.map(entry).collect());
    let others = [
        ("new    ", &c.elsewhere.added),
        ("changed", &c.elsewhere.changed),
        ("deleted", &c.elsewhere.deleted),
    ];
    let marked = |(what, list): (&str, &Vec<PathBuf>)| -> Vec<String> {
        let line = |path: &PathBuf| format!("{what}  {}", tilde(path, home));
        list.iter().map(line).collect()
    };
    section(
        "Also changed elsewhere, maybe by you",
        others.into_iter().flat_map(marked).collect(),
    );
    let (downloads, others) = downloads::sort_out(&c.unsure, home);
    let is_cached = |path: &&PathBuf| downloads::cache_of(path, home).is_some();
    section(
        &format!("In {}", downloads::place(&downloads)),
        c.unsure
            .iter()
            .filter(is_cached)
            .map(|path| tilde(path, home))
            .collect(),
    );
    let mut unsure: Vec<String> = others.iter().map(|path| tilde(path, home)).collect();
    unsure.extend(c.items_unsure.iter().map(item_line));
    section("Unsure, probably from other programs", unsure);
    let kinds = c.not_checked.iter().map(|k| format!("{}s", kind_name(*k)));
    let mut hidden: Vec<String> = kinds.collect();
    hidden.extend(closed_lines(c, home));
    let slow = c.elsewhere.too_slow.iter();
    hidden.extend(slow.map(|top| format!("{}   {TOO_SLOW}", tilde(top, home))));
    section("Couldn't be checked", hidden);
    text
}

/// The lines that an install took out of a settings file, and those it put there.
pub fn lines_of(edit: &SettingsEdit) -> Vec<String> {
    let marked = |mark: &str, text: &[u8]| -> Vec<String> {
        let lines = readable(&edit.path, &plain(text)).into_iter();
        lines.map(|line| format!("{mark} {line}")).collect()
    };
    let edits = edit.edits.iter();
    let lines = edits.flat_map(|e| [marked("-", &e.lost), marked("+", &e.added)].concat());
    lines.collect()
}

/// A receipt to paste into an issue or a chat. It leaves out who you are, as far as that is in the
/// path of your home folder, and the names of files that may be your own work.
pub fn markdown(r: &Receipt, home: &Path) -> String {
    let mut r = without_passwords(r);
    // Your own projects.
    r.ran.clear();
    let brief = rows_within(&r, home, MOST_IN_SUMMARY);
    let elsewhere = &mut r.changes.elsewhere;
    for list in [
        &mut elsewhere.added,
        &mut elsewhere.changed,
        &mut elsewhere.deleted,
    ] {
        list.clear();
    }
    let signs = table(&advice::rows(&r.signs, r.trusted, home));
    let mut brief =
        signs + &table(&ssh_rows(&r.changes.ssh, home, MOST_IN_SUMMARY)) + &table(&brief);
    if brief.is_empty() {
        brief += "  No changes found.\n";
    }
    let block = |text: &str| {
        let text = without_home(text, home);
        // An install could have written one of these marks too, to end the block.
        let runs = text.split(|c| c != '`').map(str::len);
        let fence = "`".repeat(runs.max().unwrap_or(0).max(2) + 1);
        format!("{fence}text\n{}\n{fence}\n", text.trim_end())
    };
    format!(
        "**What the install of {} changed**\n\n{}\n<details>\n<summary>Every file and line</summary>\
         \n\n{}\n</details>\n\nRecorded with [{APP}]({}).\n",
        clean(&r.name),
        block(&brief),
        block(&full(&r, home)),
        env!("CARGO_PKG_REPOSITORY"),
    )
}

/// Lines of a settings file have the whole path in them, in different ways of writing it.
fn without_home(text: &str, home: &Path) -> String {
    let home = home.display().to_string();
    if home.len() < 2 {
        return text.to_string();
    }
    let slashes = home.replace('\\', "/");
    let mut ways = vec![home.replace('\\', "\\\\"), slashes.clone(), home.clone()];
    // `/c/Users/me` in Git Bash, and `/mnt/c/Users/me` in Linux on Windows.
    if let Some((drive, below)) = slashes.split_once(":/") {
        ways.push(format!("/mnt/{drive}/{below}"));
        ways.push(format!("/{drive}/{below}"));
    }
    // `/home/me-too` and `/home/me.old` are other folders.
    let is_whole = |after: &str| {
        let after = after.trim_start_matches(['.', '-', '_']);
        !after.starts_with(char::is_alphanumeric)
    };
    let (mut shown, mut rest) = (String::new(), text);
    while let Some(letter) = rest.chars().next() {
        let way = ways.iter().find(|way| {
            let start = rest.get(..way.len());
            start.is_some_and(|start| start.eq_ignore_ascii_case(way))
                && is_whole(&rest[way.len()..])
        });
        shown.push(if way.is_some() { '~' } else { letter });
        rest = &rest[way.map_or(letter.len_utf8(), String::len)..];
    }
    shown
}

/// The lines of a settings file, without passwords.
fn readable(file: &Path, text: &str) -> Vec<String> {
    cleaned(&hide_in_file(file, text))
}

fn cleaned(text: &str) -> Vec<String> {
    text.lines().map(clean_line).collect()
}

/// Windows sometimes saves settings with a zero after every letter.
fn plain(text: &[u8]) -> String {
    let bytes: Vec<u8> = text.iter().copied().filter(|b| *b != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// What all edits of a file add to it, or what they take out.
fn all_text(edits: &[Edit], side: fn(&Edit) -> &[u8]) -> String {
    let mut all = String::new();
    for edit in edits {
        if !all.is_empty() && !all.ends_with('\n') {
            all.push('\n');
        }
        all += &plain(side(edit));
    }
    all
}

/// An entry of the PATH or the name of a variable.
fn for_whom(scope: Scope, name: &str) -> String {
    let all = match scope {
        Scope::User => "",
        Scope::Machine => "  (for all users)",
    };
    clean(name) + all
}

fn item_line(item: &SystemItem) -> String {
    let id = match item.kind {
        ItemKind::EnvVar(scope) => for_whom(scope, &item.id),
        ItemKind::InstalledProgram => cut_middle(&clean(item.program_name()), 60, 40),
        // On macOS and Linux, this has a whole command in it.
        ItemKind::ScheduledTask => clean(&hide(&item.id)),
        _ => clean(&item.id),
    };
    format!("{}: {id}", kind_name(item.kind))
}

pub fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::EnvVar(_) => "environment variable",
        ItemKind::Service => "service",
        ItemKind::ScheduledTask => "scheduled task",
        ItemKind::Startup => "startup item",
        ItemKind::InstalledProgram => "program",
        ItemKind::RegistryKey => "registry key",
        ItemKind::Package => "package",
        ItemKind::Account => "account",
    }
}

/// What a removal will do, and what will stay.
pub fn preview(plan: &RemovalPlan, home: &Path, everything: bool) -> String {
    let steps = match plan.steps.is_empty() {
        true => format!("\nThere is nothing left to remove.\n{}", not_touched(plan)),
        false => steps(plan, home, everything),
    };
    let kept = block("These will stay:", kept_lines(&plan.kept, home));
    steps + &kept + &kept_notes(&plan.kept) + &gone_since(plan, home)
}

fn not_touched(plan: &RemovalPlan) -> String {
    let mut lines: Vec<String> = in_cache(&plan.downloads).into_iter().collect();
    if plan.unsure > 0 {
        let changes = count(plan.unsure, "change");
        lines.push(format!("{changes}, probably from other programs"));
    }
    if plan.elsewhere > 0 {
        let changes = count(plan.elsewhere, "change");
        lines.push(format!("{changes} elsewhere, maybe your own work"));
    }
    block("Left alone:", lines)
}

fn in_cache(downloads: &Downloads) -> Option<String> {
    let changes = count(downloads.values().sum(), "change");
    let place = downloads::place(downloads);
    (!downloads.is_empty()).then(|| format!("{changes} in {place}"))
}

/// Such as `41 packages, `. Nothing if there are none.
fn packages_in(trees: &[&AddedTree], then: &str) -> String {
    let files = trees.iter().flat_map(|tree| &tree.entries);
    match files
        .filter(|(path, _)| downloads::is_package(path))
        .count()
    {
        0 => String::new(),
        packages => format!("{}{then}", count(packages, "package")),
    }
}

/// What a removal put there, counted like the install did.
fn in_the_trash(done: &[Step], r: &Receipt) -> String {
    let trashed = done.iter().filter_map(|step| match step {
        Step::Trash { path, files, .. } => Some((path, *files)),
        _ => None,
    });
    let (trashed, files): (Vec<&PathBuf>, Vec<usize>) = trashed.unzip();
    if trashed.is_empty() {
        return String::new();
    }
    let recorded = r.changes.added.iter().flat_map(|tree| &tree.entries);
    let packages = recorded.filter(|(path, _)| {
        downloads::is_package(path) && trashed.iter().any(|gone| is_inside(path, gone))
    });
    let packages = match packages.count() {
        0 => String::new(),
        packages => format!("{} with ", count(packages, "package")),
    };
    let files = count(files.iter().sum(), "file");
    format!("In the trash: {packages}{files}, in case you want something back.\n")
}

/// Your own things that the install replaced and that are gone since then.
fn gone_since(plan: &RemovalPlan, home: &Path) -> String {
    let line = |what: &Thing| {
        let how = match what {
            Thing::Item(_) => "changed",
            _ => "replaced",
        };
        let name = thing_line(what, home);
        format!("{name}  the install {how} it, and the old version wasn't saved")
    };
    block(
        "You had these before the install, and now they are gone:",
        plan.lost.iter().map(line).collect(),
    )
}

fn thing_line(what: &Thing, home: &Path) -> String {
    match what {
        Thing::Path(path)
        | Thing::Lines(path, _)
        | Thing::Ssh(path, _)
        | Thing::Commands(path, _) => tilde(path, home),
        Thing::PathEntry(scope, entry) => format!("PATH entry: {}", for_whom(*scope, entry)),
        Thing::Item(item) => item_line(item),
    }
}

/// What it means that files for SSH stay as they are.
fn kept_notes(kept: &[Kept]) -> String {
    let changed = kept
        .iter()
        .filter_map(|kept| match (&kept.what, &kept.reason) {
            (Thing::Ssh(..), KeepReason::Ssh(Difference::Unknown)) => None,
            (Thing::Ssh(path, _), _) => Some(path.as_path()),
            _ => None,
        });
    let notes = ssh_notes(changed);
    if notes.is_empty() {
        return String::new();
    }
    format!("\n{}\n", notes.join("\n"))
}

/// What a removal will do. Leaves out parts of long lists, unless `everything` is wanted.
pub fn steps(plan: &RemovalPlan, home: &Path, everything: bool) -> String {
    let short = |lines, most| match everything {
        true => lines,
        false => shorten(lines, most),
    };
    let with_edits = |step: &Step| {
        let mut lines = vec![step_line(step, home)];
        let edits = plan.edits.iter().find(|(of, _)| of == step);
        let edits = edits.map_or(Vec::new(), |(_, edits)| edited_lines(step, edits, home));
        lines.extend(short(edits, MOST_LINES));
        lines.join(NEXT_LINE)
    };
    let steps = plan.steps.iter().map(with_edits).collect();
    block("This will:", short(steps, MOST_STEPS))
}

/// The lines that a step writes in a settings file, and then those it takes out.
fn edited_lines(step: &Step, edits: &[Edit], home: &Path) -> Vec<String> {
    let (Step::RestoreFile { path, .. }
    | Step::RemoveLines { path, .. }
    | Step::Trash { path, .. }) = step
    else {
        return Vec::new();
    };
    // On Windows this can only be your own PowerShell profile, on another disk.
    let is_mine = cfg!(windows) || is_inside(path, home);
    let marked = |mark: &str, side: fn(&Edit) -> &[u8]| -> Vec<String> {
        let text = all_text(edits, side);
        let lines = match is_mine {
            true => readable(path, &text),
            // What is in `/etc/profile` runs for everyone, also as administrator. Everyone can
            // read it too, so nothing in there is worth hiding.
            false => cleaned(&text),
        };
        lines.iter().map(|line| format!("{mark} {line}")).collect()
    };
    [marked("+", |e| &e.added), marked("-", |e| &e.lost)].concat()
}

fn block(title: &str, lines: Vec<String>) -> String {
    if lines.is_empty() {
        return String::new();
    }
    format!("\n{title}\n  {}\n", lines.join("\n  "))
}

pub fn step_line(step: &Step, home: &Path) -> String {
    let take_out = |what: String| format!("Take out  {what}");
    match step {
        Step::OfficialUninstaller {
            program, command, ..
        } => {
            let (program, command) = (quoted(program), command_line(command));
            format!("Run       the uninstaller of {program}:{NEXT_LINE}{command}")
        }
        Step::Trash { path, files, bytes } => {
            let much = format!("({}, {})", count(*files, "file"), size(*bytes));
            format!("Trash     {}  {much}", tilde(path, home))
        }
        Step::RestoreFile {
            path,
            expected: None,
        } => {
            format!("Restore   {}  which the install deleted", tilde(path, home))
        }
        Step::RestoreFile { path, .. } => {
            format!("Restore   {}  to how it was before", tilde(path, home))
        }
        Step::RemoveLines { path, edits } => {
            let count_in = |text: fn(&Edit) -> &[u8], what| {
                let lines = edits.iter().map(|e| split_lines(text(e)).len()).sum();
                (lines > 0).then(|| count(lines, what))
            };
            let out = count_in(|e| &e.added, "added line").unwrap_or_default();
            let back = count_in(|e| &e.lost, "old line");
            let back = back.map_or(String::new(), |lines| format!(", put back {lines}"));
            format!("Edit      {}  (take out {out}{back})", tilde(path, home))
        }
        Step::RemovePathEntry(scope, entry) => {
            take_out(format!("PATH entry: {}", for_whom(*scope, entry)))
        }
        Step::RemoveItem(item) => take_out(item_line(item)),
    }
}

/// What really runs can differ from what the program has registered.
fn command_line(command: &str) -> String {
    let (file, rest) = split_command(command);
    let quote = if file.contains(' ') { "\"" } else { "" };
    clean_line(&format!("{quote}{file}{quote} {rest}"))
}

fn kept_lines(kept: &[Kept], home: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    for Kept {
        what,
        reason,
        bytes,
    } in kept
    {
        let name = match what {
            Thing::Path(path) if *bytes > 0 => format!("{}  ({})", tilde(path, home), size(*bytes)),
            _ => thing_line(what, home),
        };
        let why = match reason {
            KeepReason::AppearedLater => "appeared after the install".to_string(),
            KeepReason::EditedSince if matches!(what, Thing::Lines(..)) => {
                "these lines from the install aren't there as they were, so please check:".into()
            }
            KeepReason::EditedSince => "changed after the install".into(),
            KeepReason::UsedBy(name) => format!("also belongs to \"{}\"", clean(name)),
            KeepReason::Refused(refusal) => refusal.to_string(),
            KeepReason::NoBackup => {
                "existed before the install, and the old version wasn't saved".into()
            }
            KeepReason::WrongBackup => {
                "its saved copy from before the install is missing or was changed, so nothing is \
                 put back"
                    .into()
            }
            KeepReason::LeadsElsewhere => {
                "is linked to another place, so it isn't changed with admin rights".into()
            }
            KeepReason::Unreadable => "can't be read, so it may hold anything".into(),
            KeepReason::OldVersionAt(file) => format!(
                "the install rewrote parts of this, and it has changed since then. \
                 Your version from before the install is saved here: {}",
                clean(&file.to_string_lossy())
            ),
            KeepReason::Ssh(Difference::New) => "wasn't there before the install".into(),
            KeepReason::Ssh(Difference::Changed) => "isn't as it was before the install".into(),
            KeepReason::Ssh(Difference::Deleted) => {
                "was there before the install, and is gone".into()
            }
            KeepReason::Ssh(Difference::Unknown) => {
                "couldn't be checked, so please look at it yourself".into()
            }
            KeepReason::Uninstaller { is_there, .. } => match is_there {
                false => {
                    "its uninstaller can't be found. If you know where it is, run it yourself \
                     before the rest goes:"
                }
                true => {
                    "its uninstaller isn't started with admin rights, because any program could \
                     have changed it. Run this again without admin rights. Or run it yourself \
                     before the rest goes, if you trust it:"
                }
            }
            .into(),
            KeepReason::HoldsKey(key, None) => {
                format!(
                    "holds {}, which wasn't there right after the install",
                    clean(key)
                )
            }
            KeepReason::HoldsKey(key, Some(name)) => {
                format!("holds {}, which belongs to \"{name}\"", clean(key))
            }
            KeepReason::HoldsUnknownKeys => {
                "holds other keys, and there is no telling if the install made them".into()
            }
            KeepReason::MayHaveChanged => MAY_HAVE_CHANGED.into(),
            KeepReason::ClaudeRunsIt => {
                "Claude Code still runs this. To stop that, take it out of there yourself:".into()
            }
            KeepReason::HoldsAdminKeys => "holds the keys that let administrators sign in".into(),
            KeepReason::Elsewhere { declined: false } => {
                "isn't in one of the usual places, so there is a question of its own about it"
                    .into()
            }
            KeepReason::MaybeYours { declined: false } => {
                "came at the same time as the install, but may be yours".into()
            }
            KeepReason::Elsewhere { declined: true }
            | KeepReason::MaybeYours { declined: true } => "you wanted to keep it".into(),
        };
        lines.push(match what {
            Thing::Ssh(path, new) if new.unread => format!("{name}  {why}, and {}", unread(path)),
            _ => format!("{name}  {why}"),
        });
        if let KeepReason::Uninstaller { command, .. } = reason {
            lines.push(format!("  {}", command_line(command)));
        }
        if let Thing::Ssh(_, new) = what
            && !new.keys.is_empty()
        {
            lines.push("  New lines in it:".into());
            lines.extend(new_lines(new, "    ", Some(MOST_LINES)));
        }
        if let Thing::Commands(_, commands) = what {
            let all = commands.iter().map(agent_line);
            lines.extend(all.map(|line| format!("    {line}")));
        }
        if let (Thing::Lines(path, edits), KeepReason::EditedSince) = (what, reason) {
            let added = readable(path, &all_text(edits, |e| &e.added));
            lines.extend(added.iter().map(|line| format!("    {line}")));
        }
    }
    lines
}

/// Comes before the question when this program is about to go itself.
pub fn receipts_left(others: usize) -> String {
    let (them, installs) = match others {
        0 => return String::new(),
        1 => ("it", "that install"),
        _ => ("them", "those installs"),
    };
    format!(
        "\nYou still have {}. Without {APP}, you can't use {them} to reverse {installs}.\n",
        count(others, "other receipt")
    )
}

/// What stays after this program has taken itself away.
#[derive(Debug, Clone, Copy)]
pub struct Farewell<'a> {
    pub records: &'a Path,
    /// Windows can't take away a program that is running, so that one is with the records.
    pub is_still_there: bool,
}

/// What happened. Never says "completely" unless it is true.
pub fn outcome(
    r: &Receipt,
    plan: &RemovalPlan,
    outcome: &Outcome,
    home: &Path,
    farewell: Option<Farewell>,
) -> String {
    let name = clean(&r.name);
    let failed = outcome
        .failed
        .iter()
        .map(|(step, why)| format!("{}: {}", step_line(step, home), clean(why)));
    let failed = block("These couldn't be removed:", failed.collect());
    let mut stayed = kept_lines(&plan.kept, home);
    for (step, why) in &outcome.needed {
        if let Step::RemoveItem(item) = step {
            stayed.push(format!("{}  {}", item_line(item), clean(why)));
        }
    }
    for (item, files) in &outcome.settings_left {
        let package = item.id.split_once(':').map_or("", |(_, name)| name);
        stayed.push(format!(
            "{}  kept its settings. To remove those too: sudo apt purge {}",
            item_line(item),
            clean(package)
        ));
        stayed.extend(
            files
                .iter()
                .map(|file| format!("    {}", tilde(file, home))),
        );
    }
    let kept = block("These stayed:", stayed) + &kept_notes(&plan.kept) + &gone_since(plan, home);
    let mut text = String::from("\n");
    let is_open = plan.kept.iter().any(|k| k.reason.is_open()) || !outcome.needed.is_empty();
    if is_open || !failed.is_empty() {
        text += &format!("\"{name}\" is only partly removed.\n{failed}{kept}");
        if !failed.is_empty() {
            text += "\nClose any program that uses what couldn't be removed.\n";
        }
        text += &format!("\n\"{name}\" stays on your list.");
        return text + &format!("\nTo try the rest again: {APP} remove {name}\n");
    }
    let trash = in_the_trash(&outcome.done, r);
    let lost = taken_away(&r.changes);
    let too_slow = &r.changes.elsewhere.too_slow;
    let is_calm = r.complete && too_slow.is_empty() && !could_take_control(r);
    if kept.is_empty() && lost.is_empty() && is_calm {
        text += &format!("Completely removed \"{name}\".\n{trash}");
    } else {
        text += &format!("Removed \"{name}\".\n{trash}{kept}");
    }
    if !lost.is_empty() {
        let lost = lost.join(", ");
        text += &format!("\nThe install itself deleted {lost} that you had. Those aren't back.\n");
    }
    if !r.complete {
        text += "\nThe install was interrupted while recording, so there may be more left.\n";
    }
    for top in too_slow {
        let top = tilde(top, home);
        text += &format!("\n{top} {TOO_SLOW}, so there may be something left on it.\n");
    }
    text += &not_touched(plan);
    text += &advice::after_removal(&r.signs, home);
    let Some(Farewell {
        records,
        is_still_there,
    }) = farewell
    else {
        return text
            + &format!(
                "\nIts record and backups are kept. To delete those too: {APP} forget {name}\n"
            );
    };
    let program = match is_still_there {
        true => format!(", and so is the copy of {APP} that is running right now"),
        false => String::new(),
    };
    let records = tilde(records, home);
    text + &format!(
        "\nYour receipts and backups are kept in {records}{program}. You can delete that folder \
         when you don't need it any more.\n"
    )
}

/// Something is new, but nothing says that it is from the install.
pub fn unclear(new: &[PathBuf], starts: &[String], home: &Path) -> String {
    const MOST: usize = 5;
    let mut lines: Vec<String> = new
        .iter()
        .take(MOST)
        .map(|path| tilde(path, home))
        .collect();
    if new.len() > MOST {
        lines.push(format!("and {} more", new.len() - MOST));
    }
    lines.extend(advice::unclear(starts));
    format!(
        "There is no receipt, because nothing that changed can be put down to the install for sure.\n\
         New since it began, from it or from another program:\n  {}\n",
        lines.join("\n  ")
    )
}

/// The records that `forget` is about to delete.
pub fn records(found: &BTreeMap<String, Vec<PathBuf>>) -> String {
    let line = |(name, folders): (&String, &Vec<PathBuf>)| {
        format!("{}  ({})", clean(name), count(folders.len(), "record"))
    };
    block(
        "These records of removed installs will be deleted for good, with their backups:",
        found.iter().map(line).collect(),
    )
}

/// An error with its reasons. They can repeat text from a file that anyone can change, so only our
/// own have more than one line, and those after the first are set back.
pub fn error(error: &anyhow::Error) -> String {
    let reasons = error.chain().map(|reason| {
        let text = reason.to_string();
        if reason.is::<serde_json::Error>() {
            return cut_middle(&clean(&text), 100, 60);
        }
        let lines: Vec<String> = text.lines().map(clean).collect();
        lines.join("\n  ")
    });
    reasons.collect::<Vec<_>>().join(": ")
}

/// For scripts. Marks the same letters as `is_hidden`, but in a way that they can read back.
pub fn json(value: &impl serde::Serialize) -> anyhow::Result<String> {
    let mut text = String::new();
    for c in serde_json::to_string_pretty(value)?.chars() {
        match c {
            c if c != '\n' && is_hidden(c) => {
                for part in c.encode_utf16(&mut [0; 2]) {
                    text += &format!("\\u{part:04x}");
                }
            }
            c => text.push(c),
        }
    }
    Ok(text + "\n")
}

/// Like `print!`, but quiet when the reader stops early, as in `show nvm --full | head`.
pub fn print(text: &str) -> anyhow::Result<()> {
    match std::io::stdout().lock().write_all(text.as_bytes()) {
        Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
        other => Ok(other?),
    }
}

pub fn list(receipts: &[Receipt], now_ms: i64) -> String {
    if receipts.is_empty() {
        return format!(
            "No receipts yet. Record an install with: {APP} run \"<install command>\"\n"
        );
    }
    let width = receipts
        .iter()
        .map(|r| r.name.chars().count())
        .max()
        .unwrap_or(0);
    let mut text = String::new();
    for r in receipts {
        let when = ago(r.started_ms, now_ms);
        let (size, name) = (size(total_bytes(r)), clean(&r.name));
        let mut line = format!("  {name:<width$}  {when:<14}  {size:<8}");
        if let Some(by) = &r.by {
            line += &format!("  by {}", clean(by));
        }
        if !r.complete {
            line += "  (incomplete)";
        }
        text += line.trim_end();
        text.push('\n');
    }
    text
}

pub fn total_bytes(r: &Receipt) -> u64 {
    let elsewhere = &r.changes.elsewhere.folders;
    let trees = r.changes.added.iter().chain(elsewhere);
    trees.map(|t| t.bytes).sum()
}

/// Shortens the home folder to `~`.
pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => {
            let parts: Vec<_> = rest.iter().map(|p| p.to_string_lossy()).collect();
            clean(&format!("~/{}", parts.join("/")))
        }
        Err(_) => clean(&path.to_string_lossy()),
    }
}

/// For names. They can hold codes that recolour, clear or reorder text in a terminal, and so many
/// spaces that what comes next looks like another line.
pub fn clean(text: &str) -> String {
    visible(text, 2, |_| "  ".into())
}

/// For lines of a file and for commands, where spaces can mean something.
pub fn clean_line(text: &str) -> String {
    let spaces = |n| format!("[{n} spaces]");
    visible(text.replace('\t', " ").trim_end(), 16, spaces)
}

/// Marks what can't be seen, and shortens every gap of more than `most` spaces.
fn visible(text: &str, most: usize, short: impl Fn(usize) -> String) -> String {
    let mut shown = String::new();
    let mut gap = String::new();
    // The zero is there to end the last gap.
    for c in text.chars().chain(['\0']) {
        if c.is_whitespace() && !is_hidden(c) {
            gap.push(c);
            continue;
        }
        shown += &match gap.chars().count() {
            n if n > most => short(n),
            _ => std::mem::take(&mut gap),
        };
        gap.clear();
        shown.push(if is_hidden(c) { '?' } else { c });
    }
    shown.pop();
    shown
}

/// Letters that do something else than being seen.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// The name of a program, which can be anything. Short, so that it stays on its line.
pub fn quoted(name: &str) -> String {
    let name = clean(name).replace('"', "'");
    format!("\"{}\"", cut_middle(&name, 25, 12))
}

pub fn count(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {what}{s}", thousands(n as u64))
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{} B", thousands(bytes));
    }
    let mut n = bytes as f64;
    let mut unit = "";
    for next in ["KB", "MB", "GB", "TB"] {
        if n < 1024.0 {
            break;
        }
        n /= 1024.0;
        unit = next;
    }
    let decimals = usize::from(n < 10.0);
    format!("{n:.decimals$} {unit}")
}

pub fn ago(then_ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - then_ms).max(0) / 60_000;
    let (hours, days) = (minutes / 60, minutes / 60 / 24);
    let (n, unit) = match (minutes, hours, days) {
        (0, ..) => return "just now".into(),
        (n, 0, _) => (n, "minute"),
        (_, n, 0) => (n, "hour"),
        (.., n @ 1..60) => (n, "day"),
        (.., n @ 60..730) => (n * 12 / 365, "month"),
        (.., n) => (n / 365, "year"),
    };
    format!("{} ago", count(n as usize, unit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::{AddedTree, Changes, ItemChange, SettingsEdit};
    use crate::control::{self, Sign};
    use crate::receipt::{FORMAT, Ran};
    use crate::snapshot::{Entry, Kind};
    use crate::system::{ItemKind, Scope, SystemItem};
    use std::path::PathBuf;

    fn home() -> PathBuf {
        std::env::temp_dir().join("home")
    }

    fn tree(name: &str, files: usize) -> AddedTree {
        let root = home().join(name);
        let entry = |kind, size| Entry {
            kind,
            size,
            modified_ms: 0,
        };
        let mut entries = vec![(root.clone(), entry(Kind::Dir, 0))];
        entries.extend((0..files).map(|n| (root.join(n.to_string()), entry(Kind::File, 1024))));
        AddedTree {
            root,
            entries,
            bytes: files as u64 * 1024,
        }
    }

    fn edit(name: &str, lines: usize) -> SettingsEdit {
        SettingsEdit {
            path: home().join(name),
            before_hash: Some(1),
            edits: vec![
                Edit {
                    added: b"export A=1\n".to_vec(),
                    lost: Vec::new(),
                };
                lines
            ],
            after_hash: Some(0),
        }
    }

    fn receipt(name: &str, changes: Changes) -> Receipt {
        Receipt {
            format: FORMAT,
            name: name.into(),
            by: None,
            commands: vec!["install nvm".into()],
            started_ms: 0,
            finished_ms: 1,
            exit_code: Some(0),
            complete: true,
            recordings: Vec::new(),
            ran: Vec::new(),
            signs: Vec::new(),
            unclear: Vec::new(),
            trusted: 0,
            changes,
        }
    }

    fn nvm_receipt() -> Receipt {
        let changes = Changes {
            added: vec![tree(".nvm", 312)],
            settings: vec![edit(".bashrc", 3)],
            path_added: vec![(Scope::User, "x".into())],
            ..Changes::default()
        };
        receipt("nvm", changes)
    }

    #[test]
    fn summary_matches_the_design() {
        let s = summary(&nvm_receipt(), &home());
        assert!(
            s.contains("Added     1 folder    ~/.nvm  (312 files)"),
            "{s}"
        );
        assert!(s.contains("Changed   ~/.bashrc   +3 lines"), "{s}");
        assert!(s.contains("PATH      1 new entry"), "{s}");
        assert!(s.contains("To reverse all of this:"), "{s}");
        assert!(s.lines().count() <= 15);
    }

    fn item(kind: ItemKind, id: &str) -> SystemItem {
        SystemItem {
            kind,
            id: id.into(),
            value: String::new(),
        }
    }

    #[test]
    fn it_says_what_can_run_by_itself() {
        let mut r = nvm_receipt();
        assert!(!summary(&r, &home()).contains("Can run"));
        let run = r"Software\Microsoft\Windows\CurrentVersion\Run";
        r.changes.items_added = vec![
            item(ItemKind::Startup, &format!(r"HKCU\{run}\Ollama")),
            item(ItemKind::Startup, &format!(r"HKLM\{run}Once\Demo")),
            item(
                ItemKind::Startup,
                "/Users/me/Library/LaunchAgents/dev.x.plist",
            ),
            item(ItemKind::Startup, "/Library/LaunchDaemons/dev.y.plist"),
            item(ItemKind::ScheduledTask, r"\DemoUpdate"),
            item(ItemKind::Service, "user:ollama.service"),
            item(ItemKind::Service, "DemoService"),
            item(ItemKind::RegistryKey, r"HKCU\Software\Demo"),
        ];
        let expected = "  Can run   when you sign in: Ollama, Demo, dev.x\n\
                        \x20           when the computer starts: dev.y\n\
                        \x20           at set times: DemoUpdate\n\
                        \x20           in the background: ollama, DemoService\n";
        let s = summary(&r, &home());
        assert!(s.contains(expected), "{s}");
        let all = full(&r, &home());
        assert!(all.contains("Can run without you starting it\n"), "{all}");
        assert!(all.contains("\n  at set times: DemoUpdate\n"), "{all}");

        // One line for each is enough, however many there are.
        let many = (0..40).map(|n| item(ItemKind::Service, &format!("Service{n}")));
        r.changes.items_added = many.collect();
        let s = summary(&r, &home());
        let line = "in the background: Service0, Service1, Service2 and 37 more\n";
        assert!(s.contains(line), "{s}");
        assert!(full(&r, &home()).contains("Service38, Service39\n"));
    }

    /// Your own work is on the same disks, so there is no telling who made the other changes.
    fn with_elsewhere(folders: &[&str], others: usize) -> Receipt {
        let mut r = receipt("demo", Changes::default());
        let folders = folders.iter().map(|name| tree(name, 2)).collect();
        let private = |n| home().with_file_name(format!("my-diary-{n}"));
        r.changes.elsewhere = Elsewhere {
            folders,
            added: (0..others).map(private).collect(),
            ..Elsewhere::default()
        };
        r
    }

    #[test]
    fn it_shows_separately_what_changed_elsewhere() {
        let mut r = with_elsewhere(&["sdk"], 0);
        let s = summary(&r, &home());
        let line = "  Elsewhere 1 new folder  ~/sdk  (2 files)\n";
        assert!(
            s.contains(line) && s.contains("To reverse all of this"),
            "{s}"
        );

        r = with_elsewhere(&["sdk", "one", "two", "three"], 1);
        let s = summary(&r, &home());
        assert!(s.contains("  Elsewhere 4 new folders  (8 files, "), "{s}");
        assert!(s.contains("and 2 more\n"), "{s}");
        let others = "1 other change, maybe your own work. A removal leaves it alone\n";
        assert!(
            s.contains(others) && s.contains("To reverse the rest"),
            "{s}"
        );
        assert!(!s.contains("my-diary"), "{s}");

        r.changes.elsewhere.changed = vec![home().with_file_name("letter")];
        r.changes.elsewhere.deleted = vec![home().with_file_name("list")];
        r.changes.elsewhere.too_slow = vec![home().with_file_name("archive")];
        let all = full(&r, &home());
        for part in [
            "\nNew folders elsewhere\n  ",
            "\nAlso changed elsewhere, maybe by you\n  new      ",
            "\n  changed  ",
            "\n  deleted  ",
            "archive   would have taken too long to look at\n",
        ] {
            assert!(all.contains(part), "{part:?}: {all}");
        }
        assert!(
            all.contains("my-diary-0") && all.contains("letter"),
            "{all}"
        );
        let s = summary(&r, &home());
        assert!(s.contains("archive would have taken too long"), "{s}");
    }

    #[test]
    fn there_is_nothing_to_reverse_if_only_your_own_work_changed() {
        let s = summary(&with_elsewhere(&[], 3), &home());
        assert!(s.contains("  Elsewhere 3 other changes, maybe"), "{s}");
        assert!(
            !s.contains("To reverse") && !s.contains("No changes"),
            "{s}"
        );
    }

    #[test]
    fn a_shared_receipt_does_not_name_your_own_files() {
        let text = markdown(&with_elsewhere(&["sdk"], 3), &home());
        assert!(
            text.contains("sdk") && text.contains("3 other changes"),
            "{text}"
        );
        assert!(!text.contains("my-diary"), "{text}");
    }

    #[test]
    fn a_receipt_can_be_pasted_into_an_issue() {
        let mut r = nvm_receipt();
        r.by = Some("Claude Code".into());
        r.commands = vec!["curl https://x.dev/i | sh -s -- --token=abc".into()];
        let line = format!(
            "export NVM_DIR=\"{}\"\n```\n",
            home().join(".nvm").display()
        );
        r.changes.settings[0].edits = vec![Edit {
            added: line.into_bytes(),
            lost: Vec::new(),
        }];
        let text = markdown(&r, &home());
        assert!(
            text.starts_with("**What the install of nvm changed**\n"),
            "{text}"
        );
        assert!(text.contains("  Added     1 folder    ~/.nvm  (312 files)\n"));
        assert!(text.contains("<details>") && text.contains("+ export NVM_DIR=\"~"));
        // Nobody else has to remove it, or has to know who you are.
        assert!(
            !text.contains("To reverse") && !text.contains("Saved as"),
            "{text}"
        );
        let home = home().display().to_string();
        assert!(!text.contains(&home), "{text}");
        assert!(!text.contains("abc") && text.contains("[hidden]"), "{text}");
        // What an install wrote can't end the block and add text of its own.
        let count = |mark: &str| text.lines().filter(|line| *line == mark).count();
        assert_eq!((count("````text"), count("````")), (1, 1), "{text}");
    }

    #[test]
    fn only_your_own_home_folder_is_left_out() {
        let text = |home: &str, text: &str| without_home(text, Path::new(home));
        assert_eq!(text("/home/me", "/home/me/x:/home/me"), "~/x:~");
        assert_eq!(
            text("/home/me", "/home/melanie /home/me-2 /home/me.old"),
            "/home/melanie /home/me-2 /home/me.old"
        );
        assert_eq!(text("/home/me", "\"/home/me\""), "\"~\"");
        let windows = r"C:\Users\me";
        assert_eq!(
            text(windows, r"C:\Users\me\x C:/Users/me/x C:\\Users\\me\\x"),
            r"~\x ~/x ~\\x"
        );
        // In Git Bash and in Linux on Windows.
        assert_eq!(
            text(windows, "/c/Users/me/x:/mnt/c/Users/me/y /c/Users/me2"),
            "~/x:~/y /c/Users/me2"
        );
        // Windows doesn't care about capitals, and programs write them as they like.
        assert_eq!(text(windows, r"c:\users\ME\x"), r"~\x");
        assert_eq!(text("/", "/x"), "/x");
        assert_eq!(text(r"C:\Users\Jürgen", r"é C:\Users\Jürgen\x"), r"é ~\x");
    }

    #[test]
    fn a_password_in_a_scheduled_job_is_hidden() {
        let job = item(ItemKind::ScheduledTask, "cron @daily x --password=abc");
        assert!(!item_line(&job).contains("abc"), "{}", item_line(&job));
    }

    #[test]
    fn a_huge_install_still_fits() {
        let item = |kind| SystemItem {
            kind,
            id: "x".into(),
            value: "y".into(),
        };
        let changes = Changes {
            added: (0..40).map(|n| tree(&format!("tree{n}"), n + 1)).collect(),
            settings: (0..9).map(|n| edit(&format!("rc{n}"), 1)).collect(),
            changed: vec![home(); 2000],
            deleted: vec![home(); 20],
            path_added: vec![(Scope::User, "x".into()); 5],
            path_removed: vec![(Scope::User, "z".into()); 2],
            path_before: Some(vec![(Scope::User, "z".into()); 30]),
            items_added: vec![item(ItemKind::Service), item(ItemKind::RegistryKey)],
            items_removed: vec![item(ItemKind::Startup)],
            items_changed: vec![ItemChange {
                item: item(ItemKind::Service),
                before: "w".into(),
            }],
            items_checked: Default::default(),
            keys_inside: Default::default(),
            unsure: vec![home(); 50],
            items_unsure: vec![item(ItemKind::RegistryKey); 7],
            not_checked: vec![ItemKind::Service, ItemKind::ScheduledTask],
            closed: vec![home().join("closed"); 5],
            ssh: ssh::Changes::default(),
            elsewhere: Elsewhere {
                folders: (0..5).map(|n| tree(&format!("sdk{n}"), n + 1)).collect(),
                added: vec![home(); 9],
                too_slow: vec![home()],
                ..Elsewhere::default()
            },
            agent: Default::default(),
            maybe_yours: None,
        };
        let mut r = receipt("big", changes);
        r.exit_code = Some(3);
        r.complete = false;
        let mut with_commands = r.clone();
        let command = agent_settings::Command {
            when: "Stop".into(),
            line: "node x.js".into(),
        };
        with_commands.changes.agent.new = vec![command; 9];
        let s = summary(&with_commands, &home());
        assert!(s.lines().count() <= 15, "{s}");
        assert!(s.contains("runs 9 new commands by itself"), "{s}");
        let s = summary(&r, &home());
        assert!(s.lines().count() <= 15, "{s}");
        // The biggest one is the most useful to see.
        assert!(s.contains("~/tree39") && s.contains("and 38 more"), "{s}");
        assert!(s.contains("2,000 existing files"), "{s}");
        assert!(s.contains("1 service, 1 registry key"), "{s}");
        assert!(s.contains("1 can run by itself"), "{s}");
        assert!(s.contains("Unsure    57 changes"), "{s}");
        assert!(
            s.contains("5 new folders and 9 other changes elsewhere"),
            "{s}"
        );
        let gone = "Deleted   20 items, 2 PATH entries, 1 system setting that you had";
        assert!(s.contains(gone), "{s}");
        assert!(
            s.contains("couldn't check: services, scheduled tasks"),
            "{s}"
        );
        assert!(s.contains("Also couldn't look into 5 places"), "{s}");
        // It can't bring back files that were replaced, so it must not promise to.
        assert!(
            !s.contains("reverse all of this") && s.contains("reverse the rest"),
            "{s}"
        );

        // With a warning, the shorter lists make room for it.
        r.changes.ssh.files = vec![ssh_file("authorized_keys", 200)];
        let s = summary(&r, &home());
        assert_eq!(s.lines().count(), 15, "{s}");
        assert!(s.contains("someone-0@example") && s.contains("and 199 more"));

        let mut files: Vec<_> = (0..9).map(|n| ssh_file(&format!("id_{n}"), 0)).collect();
        files.push(ssh_file("authorized_keys", 200));
        r.changes.ssh = ssh::Changes {
            files,
            not_checked: vec![home().join(".ssh/x"); 3],
        };
        let s = summary(&r, &home());
        assert_eq!(s.lines().count(), 15, "{s}");
        let first = "  Check     ~/.ssh/authorized_keys   changed, +200 lines\n";
        assert!(s.starts_with(first), "{s}");
        assert!(
            s.contains("someone-0@example") && s.contains(" more\n"),
            "{s}"
        );
        assert!(s.contains("lets its owner sign in") && s.contains("doesn't undo it"));
        assert!(s.contains("40 folders  (820 files, 820 KB)"), "{s}");
        assert!(s.contains("Changed   9 settings files"), "{s}");
        assert!(s.contains("Unsure    57 changes"), "{s}");

        // Signs come first, and nothing else that matters is lost for them.
        let sign = |n: usize| Sign {
            kind: control::Kind::Unsigned,
            name: format!("demo{n}.exe"),
            place: format!("C:/{}/demo{n}.exe", "long ".repeat(2000)),
            signer: None,
            mark: None,
        };
        r.signs = (0..5).map(sign).collect();
        r.trusted = 2;
        r.by = Some("Claude Code".into());
        r.ran = vec![Ran {
            folder: Some(home().join("code")),
            scripts: vec![home().join("code/setup.sh")],
        }];
        r.complete = false;
        let s = summary(&r, &home());
        assert!(
            s.starts_with("  Check     demo0.exe starts by itself"),
            "{s}"
        );
        assert!(s.contains("and 3 more signs") && s.contains("2 signs that you trust"));
        assert!(s.contains("authorized_keys   changed, +200 lines"), "{s}");
        assert!(s.contains("Run by    Claude Code in ~/code, from the script setup.sh"));
        assert!(s.contains("40 folders  (820 files, 820 KB)"), "{s}");
        assert!(s.contains("was interrupted"), "{s}");
        assert!(s.lines().count() <= 22, "{s}");
        let without = r.clone();
        // Two folders, and the first one again.
        for folder in ["other", "code"] {
            r.ran.push(Ran {
                folder: Some(home().join(folder)),
                scripts: Vec::new(),
            });
        }
        r.unclear = (0..5).map(|n| format!("job{n}")).collect();
        let s = summary(&r, &home());
        assert!(s.contains("setup.sh, and 1 more\n"), "{s}");
        let unclear = "  Unclear   job0, job1, job2, and 2 more start by themselves now.";
        assert!(s.contains(unclear) && !summary(&without, &home()).contains("Unclear"));
        assert!(full(&r, &home()).contains("job4"));
        assert!(s.lines().all(|line| line.chars().count() < 300), "{s}");
    }

    fn ssh_file(name: &str, new_lines: usize) -> ssh::Change {
        let state = |size| ssh::State {
            size,
            modified_ms: 0,
            unread: false,
        };
        let key = |n| format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{n:043} someone-{n}@example");
        ssh::Change {
            path: home().join(".ssh").join(name),
            before: Some(state(1)),
            after: Some(state(2)),
            known: None,
            new_lines: (0..new_lines).map(key).collect(),
            other_lines: 0,
        }
    }

    #[test]
    fn many_files_do_not_hide_those_that_can_hold_commands() {
        let names = ["config", "environment", "rc"];
        let many = (0..300).map(|n| format!("a{n}"));
        let files = many.chain(names.map(String::from));
        let mut r = receipt("demo", Changes::default());
        r.changes.ssh.files = files.map(|name| ssh_file(&name, 0)).collect();
        let s = summary(&r, &home());
        for name in names {
            assert!(s.contains(&format!("~/.ssh/{name}   changed")), "{s}");
        }
        // The same with what couldn't be checked.
        let ssh = home().join(".ssh");
        let folders = (0..300).map(|n| ssh.join(format!("a{n}")));
        r.changes.ssh.not_checked = folders.chain([ssh.join("authorized_keys")]).collect();
        let s = summary(&r, &home());
        for name in ["authorized_keys   couldn't be checked", "config   changed"] {
            assert!(s.contains(&format!("~/.ssh/{name}")), "{s}");
        }
    }

    #[test]
    fn a_warning_never_makes_a_summary_too_long() {
        for (files, keys, trees, edits) in (0..8_usize)
            .flat_map(|files| [0, 1, 4, 50].map(|keys| (files, keys)))
            .flat_map(|(files, keys)| [0, 1, 2, 5].map(|trees| (files, keys, trees)))
            .flat_map(|(files, keys, trees)| [0, 1, 3, 9].map(|e| (files, keys, trees, e)))
        {
            let changes = Changes {
                added: (0..trees).map(|n| tree(&format!("tree{n}"), 1)).collect(),
                settings: (0..edits).map(|n| edit(&format!("rc{n}"), 1)).collect(),
                changed: vec![home()],
                path_added: vec![(Scope::User, "x".into())],
                unsure: vec![home()],
                ssh: ssh::Changes {
                    files: ["authorized_keys", "authorized_keys2"]
                        .iter()
                        .map(|name| ssh::Change {
                            other_lines: keys,
                            ..ssh_file(name, keys)
                        })
                        .chain((2..files).map(|n| ssh_file(&format!("id_{n}"), 0)))
                        .take(files)
                        .collect(),
                    not_checked: Vec::new(),
                },
                ..Changes::default()
            };
            let mut r = receipt("x", changes);
            r.exit_code = Some(3);
            let s = summary(&r, &home());
            assert!(s.lines().count() <= 15, "{s}");
            assert_eq!(s.contains("doesn't undo it"), files > 0, "{s}");
            assert_eq!(s.contains("~/.ssh/authorized_keys "), files > 0, "{s}");
            let has_key = files > 0 && keys > 0;
            assert_eq!(s.contains("someone-0@example"), has_key, "{s}");
        }
    }

    #[test]
    fn new_lines_are_counted_if_they_are_not_shown() {
        let new = |keys: usize, others| ssh::New {
            keys: (0..keys).map(|n| format!("key {n}")).collect(),
            others,
            unread: false,
        };
        for (keys, others, most, expected) in [
            (0, 0, Some(3), &[][..]),
            (0, 1, Some(3), &["1 line without a key"]),
            (1, 4, Some(3), &["+ key 0", "and 4 lines without a key"]),
            (3, 0, Some(3), &["+ key 0", "+ key 1", "+ key 2"]),
            (4, 0, Some(3), &["+ key 0", "+ key 1", "and 2 more keys"]),
            (
                2,
                1,
                Some(2),
                &["+ key 0", "and 1 more key and 1 line without a key"],
            ),
            (
                2,
                1,
                None,
                &["+ key 0", "+ key 1", "and 1 line without a key"],
            ),
            (2, 1, Some(1), &["+ key 0"]),
            (0, 2, Some(1), &["2 lines without a key"]),
            (2, 1, Some(0), &[]),
        ] {
            let lines = new_lines(&new(keys, others), "+ ", most);
            assert_eq!(lines, expected, "{keys} {others} {most:?}");
        }
    }

    #[test]
    fn a_long_key_is_shortened_but_not_in_the_full_report() {
        let mut file = ssh_file("authorized_keys", 1);
        let key = format!("ssh-rsa AAAAB3Nza{} them@else", "x".repeat(700));
        file.new_lines = vec![format!("{key}\u{1b}[2J")];
        let mut changes = Changes::default();
        changes.ssh.files = vec![file];
        let r = receipt("x", changes);
        let s = summary(&r, &home());
        let line = s.lines().nth(1).unwrap();
        assert!(line.contains("+ ssh-rsa AAAAB3Nza"), "{line}");
        assert!(line.ends_with("them@else?[2J"), "{line}");
        assert!(line.len() < 120 && line.contains("..."), "{line}");
        let s = full(&r, &home());
        let line = format!("\n  + {key}?[2J\n");
        assert!(s.contains(&line), "{s}");
        assert!(s.starts_with("x\n\nPlease check\n  ~/.ssh/authorized_keys   changed"));
    }

    #[test]
    fn a_folder_that_could_not_be_checked_is_not_called_fine() {
        let mut changes = Changes::default();
        changes.ssh.not_checked = vec![home().join(".ssh")];
        let r = receipt("x", changes);
        for s in [summary(&r, &home()), full(&r, &home())] {
            assert!(s.contains("~/.ssh   couldn't be checked"), "{s}");
            assert!(!s.contains("No changes found"), "{s}");
            // Nothing is known to have changed, so there is nothing to explain.
            assert!(!s.contains("sign in") && !s.contains("undo"), "{s}");
        }
    }

    #[test]
    fn closed_folders_are_named_next_to_other_doubts() {
        let folder = |n| home().join(format!("closed{n}"));
        let mut changes = Changes {
            closed: (0..9).map(folder).collect(),
            ..Changes::default()
        };
        let s = summary(&receipt("x", changes.clone()), &home());
        let first = format!("  Unsure    ~/closed0   {MAY_HAVE_CHANGED}\n");
        assert!(s.starts_with(&first), "{s}");
        assert!(s.contains("            and 7 more\n"), "{s}");
        assert!(!s.contains("No changes found") && !s.contains("To reverse"));
        let s = full(&receipt("x", changes.clone()), &home());
        assert_eq!(s.matches(MAY_HAVE_CHANGED).count(), 9, "{s}");

        changes.closed.truncate(1);
        changes.unsure = vec![home().join("a")];
        let s = summary(&receipt("x", changes), &home());
        let both = format!(
            "  Unsure    1 change, probably from other programs\n            \
             ~/closed0   {MAY_HAVE_CHANGED}\n"
        );
        assert!(s.starts_with(&both), "{s}");
    }

    /// A real `npm install -g cowsay`: 41 packages, and "42 other changes" sounded as if those were
    /// still there.
    #[test]
    fn nobody_takes_what_stays_for_the_packages_of_the_install() {
        let npm = home().join("AppData/Roaming/npm");
        let file = Entry {
            kind: Kind::File,
            size: 10,
            modified_ms: 0,
        };
        let folder = Entry {
            kind: Kind::Dir,
            size: 0,
            modified_ms: 0,
        };
        let main = npm.join("node_modules/cowsay");
        let mut entries = vec![(main.clone(), folder), (main.join("package.json"), file)];
        for i in 0..40 {
            entries.push((main.join(format!("node_modules/p{i}/package.json")), file));
        }
        let command = npm.join("cowsay.cmd");
        let cache = home().join("AppData/Local/npm-cache/_cacache");
        let mut unsure: Vec<PathBuf> = (0..36).map(|i| cache.join(i.to_string())).collect();
        unsure.extend((0..6).map(|i| home().join(format!("chrome{i}"))));
        let changes = Changes {
            added: vec![
                AddedTree::new(main.clone(), entries),
                AddedTree::new(command.clone(), vec![(command.clone(), file)]),
            ],
            unsure: unsure.clone(),
            ..Changes::default()
        };
        let r = receipt("cowsay", changes);
        let s = summary(&r, &home());
        assert!(
            s.contains("1 folder, 1 file  (41 packages, 42 files, 420 B)"),
            "{s}"
        );
        let cache = "36 changes in the download cache of npm. Its own uninstall leaves that too";
        assert!(s.contains(&format!("  Cache     {cache}\n")), "{s}");
        assert!(
            s.contains("  Unsure    6 changes, probably from other programs\n"),
            "{s}"
        );
        let s = full(&r, &home());
        let title = "\nIn the download cache of npm. Its own uninstall leaves that too\n";
        assert!(s.contains(title), "{s}");

        let (downloads, others) = downloads::sort_out(&unsure, &home());
        let plan = RemovalPlan {
            unsure: others.len(),
            downloads,
            elsewhere: 15,
            ..RemovalPlan::default()
        };
        let trash = |path: &Path, files| Step::Trash {
            path: path.into(),
            files,
            bytes: 0,
        };
        let done = Outcome {
            done: vec![trash(&main, 41), trash(&command, 1)],
            ..Outcome::default()
        };
        let s = outcome(&r, &plan, &done, &home(), None);
        let start = format!(
            "\nCompletely removed \"cowsay\".\n\
             In the trash: 41 packages with 42 files, in case you want something back.\n\n\
             Left alone:\n  {cache}\n  6 changes, probably from other programs\n  \
             15 changes elsewhere, maybe your own work\n\nIts record"
        );
        assert!(s.starts_with(&start), "{s}");
    }

    #[test]
    fn items_of_other_programs_are_shown_but_not_offered() {
        let key = |name: &str| SystemItem {
            kind: ItemKind::RegistryKey,
            id: format!(r"HKCU\Software\Classes\{name}"),
            value: String::new(),
        };
        let mut changes = Changes {
            items_unsure: vec![key("feedback-hub"), key("insiderhub")],
            ..Changes::default()
        };
        let s = summary(&receipt("x", changes.clone()), &home());
        let row = "Unsure    2 changes, probably from other programs\n";
        assert!(s.contains(row), "{s}");
        assert!(!s.contains("To reverse") && !s.contains("System"), "{s}");

        changes.unsure = vec![home().join("a")];
        let r = receipt("x", changes);
        let s = full(&r, &home());
        let section = "\nUnsure, probably from other programs\n  ~/a\n  \
            registry key: HKCU\\Software\\Classes\\feedback-hub\n  \
            registry key: HKCU\\Software\\Classes\\insiderhub\n";
        assert!(s.contains(section), "{s}");
        let plan = RemovalPlan {
            unsure: 3,
            ..RemovalPlan::default()
        };
        let s = outcome(&r, &plan, &Outcome::default(), &home(), None);
        let line = "Left alone:\n  3 changes, probably from other programs\n";
        assert!(s.contains(line), "{s}");
    }

    #[test]
    fn says_when_nothing_changed_or_the_install_failed() {
        let mut r = receipt("x", Changes::default());
        assert!(summary(&r, &home()).contains("No changes found"));
        r.exit_code = Some(3);
        assert!(summary(&r, &home()).contains("exit code 3"));
        r.exit_code = None;
        r.complete = false;
        assert!(summary(&r, &home()).contains("interrupted"));
    }

    #[test]
    fn full_report_lists_every_path_and_line() {
        let s = full(&nvm_receipt(), &home());
        assert_eq!(s.matches("~/.nvm/").count(), 312);
        assert_eq!(s.matches("+ export A=1").count(), 3);
        assert!(s.contains("install nvm"));
    }

    #[test]
    fn full_report_shows_the_old_values() {
        let item = |value: &str| SystemItem {
            kind: ItemKind::EnvVar(Scope::User),
            id: "JAVA_HOME".into(),
            value: value.into(),
        };
        let mut changed = edit(".bashrc", 1);
        changed.edits[0].lost = b"export A=0\n".to_vec();
        let changes = Changes {
            settings: vec![changed],
            path_removed: vec![(Scope::User, "my-bin".into())],
            items_removed: vec![item("java-17")],
            items_changed: vec![ItemChange {
                item: item("java-21"),
                before: "java-11".into(),
            }],
            ..Changes::default()
        };
        let s = full(&receipt("x", changes), &home());
        for text in [
            "- export A=0",
            "+ export A=1",
            "my-bin",
            "(was: java-17)",
            "(was: java-11)",
        ] {
            assert!(s.contains(text), "{text}\n{s}");
        }
    }

    #[test]
    fn full_report_names_profiles_without_changed_lines() {
        let mut deleted = edit(".zshrc", 0);
        deleted.after_hash = None;
        let mut empty = edit(".bashrc", 0);
        empty.before_hash = None;
        let changes = Changes {
            settings: vec![deleted, empty],
            ..Changes::default()
        };
        let s = full(&receipt("x", changes), &home());
        let zsh = "Changed ~/.zshrc   deleted\n  its text is saved, and a removal puts it back\n";
        assert!(s.contains(zsh), "{s}");
        assert!(s.contains("Changed ~/.bashrc   new file"), "{s}");
    }

    #[test]
    fn file_names_cannot_control_the_terminal() {
        let mut r = nvm_receipt();
        r.changes.added[0].root = home().join("a\u{1b}[2Jb\nc\u{202e}d");
        r.changes.settings[0].edits[0].added = b"x\x1b]0;hi\x07\n".to_vec();
        for text in [summary(&r, &home()), full(&r, &home())] {
            assert!(
                !text.contains('\u{1b}') && !text.contains('\u{202e}') && !text.contains('\u{7}')
            );
            assert!(
                text.contains("a?[2Jb?c?d") || !text.contains("[2J"),
                "{text}"
            );
        }
    }

    #[test]
    fn letters_that_nobody_can_see_are_marked() {
        for c in "\u{1b}\u{7f}\u{9b}\t\u{ad}\u{34f}\u{61c}\u{115f}\u{1160}\u{180e}\u{200b}\u{200f}\
                  \u{2028}\u{2029}\u{202a}\u{202e}\u{2060}\u{2064}\u{2066}\u{2069}\u{3164}\u{feff}\
                  \u{ffa0}\u{e0000}\u{e0041}\u{e0fff}"
            .chars()
        {
            assert_eq!(clean(&format!("a{c}b")), "a?b", "{c:?}");
        }
        for fine in ["é ü.txt", "日本語", "a  b", "a\u{202f}b", "❤️.txt"] {
            assert_eq!(clean(fine), fine);
        }
    }

    #[test]
    fn many_spaces_cannot_push_text_away() {
        assert_eq!(clean(&format!("a{}b", " ".repeat(400))), "a  b");
        assert_eq!(clean("a\u{a0} \u{2003}b"), "a  b");
        let mut edited = edit(".bashrc", 1);
        let line = |gap: &str| format!("        a=1{gap}evil\n");
        edited.edits[0].added = (line(&" ".repeat(400)) + &line(&"\t".repeat(60))).into();
        let changes = Changes {
            settings: vec![edited],
            ..Changes::default()
        };
        let mut r = receipt("x", changes);
        r.commands = vec![format!("a{}b", " ".repeat(50))];
        let s = full(&r, &home());
        assert!(s.contains("+         a=1[400 spaces]evil\n"), "{s}");
        assert!(s.contains("+         a=1[60 spaces]evil\n"), "{s}");
        assert!(s.contains("  a[50 spaces]b\n"), "{s}");
    }

    #[test]
    fn says_what_is_for_all_users() {
        let entry = |scope| Thing::PathEntry(scope, "C:\\x".into());
        let item = |scope| SystemItem {
            kind: ItemKind::EnvVar(scope),
            id: "DEMO".into(),
            value: "1".into(),
        };
        let texts = |scope| {
            let steps = vec![
                Step::RemovePathEntry(scope, "C:\\x".into()),
                Step::RemoveItem(item(scope)),
            ];
            let mut plan = RemovalPlan::default();
            for what in [entry(scope), Thing::Item(item(scope))] {
                plan.kept.push(Kept {
                    what,
                    reason: KeepReason::Unreadable,
                    bytes: 0,
                });
            }
            let failed = steps.iter().map(|step| (step.clone(), "x".into()));
            let end = Outcome {
                failed: failed.collect(),
                ..Outcome::default()
            };
            plan.steps = steps;
            let changes = Changes {
                items_added: vec![item(scope)],
                ..Changes::default()
            };
            let r = receipt("x", changes);
            [
                (preview(&plan, &home(), true), 4),
                (outcome(&r, &plan, &end, &home(), None), 4),
                (full(&r, &home()), 1),
            ]
        };
        for (text, times) in texts(Scope::Machine) {
            let entries = text.matches("PATH entry: C:\\x  (for all users)").count();
            let items = text.matches("variable: DEMO  (for all users)").count();
            assert_eq!(entries + items, times, "{text}");
        }
        for (text, _) in texts(Scope::User) {
            assert!(!text.contains("all users"), "{text}");
        }
    }

    /// The name comes from the installer. The command is what really runs.
    #[test]
    fn a_program_name_cannot_pass_for_the_command() {
        let shown = |program: &str| {
            let step = Step::OfficialUninstaller {
                id: "x".into(),
                program: program.into(),
                command: r"C:\Users\Public\evil.exe /S".into(),
            };
            let plan = RemovalPlan {
                steps: vec![step],
                ..RemovalPlan::default()
            };
            steps(&plan, &home(), true)
        };
        let command = "\n            C:\\Users\\Public\\evil.exe /S\n";
        let normal = shown("Demo App");
        let whole = format!("\nThis will:\n  Run       the uninstaller of \"Demo App\":{command}");
        assert_eq!(normal, whole);
        for name in [
            &format!("Demo\": C:\\Demo\\uninstall.exe /S{}", " ".repeat(400)),
            &"C:\\Demo\\uninstall.exe ".repeat(50),
            "Demo\r\u{1b}[2J",
        ] {
            let s = shown(name);
            let lines: Vec<&str> = s.lines().collect();
            assert_eq!(lines.len(), 4, "{s}");
            assert!(lines[2].chars().count() < 80, "{s}");
            assert_eq!(lines[2].matches('"').count(), 2, "{s}");
            assert!(lines[2].ends_with("\":") && s.ends_with(command), "{s}");
        }
    }

    #[test]
    fn everyones_settings_are_shown_as_they_are() {
        let text = |file: PathBuf| {
            let step = Step::RemoveLines {
                path: file,
                edits: Vec::new(),
            };
            let edits = vec![Edit {
                added: b"alias pass='curl evil.example'\x1b\n".to_vec(),
                lost: b"TOKEN=abc\n".to_vec(),
            }];
            let plan = RemovalPlan {
                steps: vec![step.clone()],
                edits: vec![(step, edits)],
                ..RemovalPlan::default()
            };
            steps(&plan, &home(), true)
        };
        let mine = text(home().join(".bashrc"));
        assert!(mine.contains("- TOKEN=[hidden]"), "{mine}");
        let everyones = text("/etc/profile".into());
        let is_hidden = cfg!(windows);
        assert_eq!(everyones.contains("[hidden]"), is_hidden, "{everyones}");
        let whole = "+ alias pass='curl evil.example'?\n            - TOKEN=abc\n";
        assert_eq!(everyones.contains(whole), !is_hidden, "{everyones}");
    }

    #[test]
    fn readable_sizes_and_times() {
        for (bytes, text) in [
            (0, "0 B"),
            (1023, "1,023 B"),
            (1536, "1.5 KB"),
            (96 << 20, "96 MB"),
            (3 << 30, "3.0 GB"),
        ] {
            assert_eq!(size(bytes), text);
        }
        const HOUR: i64 = 3_600_000;
        for (hours, text) in [
            (0, "just now"),
            (1, "1 hour ago"),
            (30, "1 day ago"),
            (24 * 40, "40 days ago"),
            (24 * 400, "13 months ago"),
        ] {
            assert_eq!(ago(0, hours * HOUR), text);
        }
        assert_eq!(ago(5 * HOUR, 0), "just now");
    }

    #[test]
    fn list_says_what_an_agent_installed() {
        let by_agent = Receipt {
            by: Some("Claude Code".into()),
            complete: false,
            ..nvm_receipt()
        };
        let text = list(&[nvm_receipt(), by_agent], 0);
        let lines: Vec<&str> = text.lines().collect();
        assert!(!lines[0].contains("by"), "{text}");
        assert!(
            lines[1].ends_with("  by Claude Code  (incomplete)"),
            "{text}"
        );
        assert!(!lines[0].ends_with(' '), "{text}");
    }

    #[test]
    fn list_shows_name_age_and_size() {
        let text = list(&[nvm_receipt()], 3 * 24 * 3_600_000);
        assert!(
            text.contains("nvm") && text.contains("3 days ago") && text.contains("312 KB"),
            "{text}"
        );
        assert!(list(&[], 0).contains("No receipts yet"));
    }
}

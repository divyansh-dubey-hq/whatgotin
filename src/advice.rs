//! What we say about signs that something could take control. Only what is so, and what you can do.
//! Never that a program is bad, and never that all is well: we can't know either.
use crate::commands::Runs;
use crate::control::{Kind, Look, Sign, Start, short_name};
use crate::places::APP;
use crate::report::{Row, clean, clean_line, count, cut_middle, kind_name, tilde};
use crate::secrets::hide_in_file;
use crate::system::{ItemKind, Signature, time_in_words};
use std::path::Path;

/// This many signs in a summary, and then how many more there are.
const MOST_ROWS: usize = 3;
const DEFENDER: &str = "what Microsoft Defender has found";
const NOT_A_SCANNER: &str = "This is no virus scanner. It only knows some of the signs, and something \
                             that has control can\nhide from it. It doesn't look into Downloads, \
                             Desktop, Documents and other folders with your own\nthings, or at what \
                             the settings of Claude Code and other agents start.";

/// What is so, and where. The second part can be empty.
fn parts(sign: &Sign, home: &Path) -> (String, String) {
    let name = cut_middle(&clean_line(&sign.name), 40, 20);
    let when = sign.mark.as_deref().and_then(time_in_words);
    let place = || match sign.kind {
        Kind::Hidden => cut_middle(&clean_line(&sign.place), 70, 20),
        Kind::Harmful | Kind::Stopped => {
            let place = cut_middle(&tilde(Path::new(&sign.place), home), 100, 100);
            let when = when.as_ref().map(|when| format!(", on {when}"));
            place + &when.unwrap_or_default()
        }
        _ => cut_middle(&tilde(Path::new(&sign.place), home), 100, 100),
    };
    match sign.kind {
        Kind::Harmful => (format!("Microsoft Defender found {name}"), place()),
        Kind::Stopped => (
            format!("Microsoft Defender found {name}, and says it has stopped it"),
            place(),
        ),
        Kind::DefenderOff => {
            let when = when.as_ref().map(|when| format!("on {when}"));
            (
                "Microsoft Defender was turned off".into(),
                when.unwrap_or_default(),
            )
        }
        Kind::LeftOut => (
            "Microsoft Defender was told not to look here".into(),
            place(),
        ),
        Kind::TrustChanged => (
            "The list of what you trust was changed during this install".into(),
            String::new(),
        ),
        Kind::RemoteControl => (
            format!("{name} can control a computer from somewhere else"),
            place(),
        ),
        Kind::Hidden => (
            format!("{name} starts by itself, with an address or scrambled text in its command"),
            place(),
        ),
        Kind::Disguised => (
            format!("{name} is named like a part of Windows, but isn't one"),
            place(),
        ),
        Kind::Doubtful => (
            format!("{name} starts by itself, and its signature isn't valid here"),
            place(),
        ),
        Kind::Unsigned => (
            format!("{name} starts by itself, and nobody has signed it"),
            place(),
        ),
        Kind::Script => (format!("{name} is a script that starts by itself"), place()),
        Kind::Account => {
            let rights = if sign.is_admin() {
                ", as an administrator"
            } else {
                ""
            };
            (
                format!("The account {name} can sign in{rights}"),
                String::new(),
            )
        }
        Kind::Key => {
            let key = clean_line(&hide_in_file("authorized_keys".as_ref(), &sign.name));
            let key = cut_middle(&key, 25, 40);
            (
                format!("A key can sign in from somewhere else: {key}"),
                place(),
            )
        }
    }
}

/// For the top of a summary. The last one says what to do. `trusted` is how many more there are that you
/// trust.
pub fn rows(signs: &[Sign], trusted: usize, home: &Path) -> Vec<Row> {
    let known = format!("{} that you trust: {APP} trust", count(trusted, "sign"));
    if signs.is_empty() {
        let row = (trusted > 0).then_some(("Not shown", known));
        return row.into_iter().collect();
    }
    let line = |sign: &Sign| {
        let (what, place) = parts(sign, home);
        format!("{what}   {place}").trim_end().to_string()
    };
    let mut lines: Vec<String> = signs.iter().map(line).collect();
    let is_calm = !signs.iter().any(Sign::could_take_control);
    if lines.len() > MOST_ROWS {
        // Scripts come last.
        let more = lines.len() - (MOST_ROWS - 1);
        let what = match signs[MOST_ROWS - 1].could_take_control() {
            true => "signs that something could take control",
            false => "that start by themselves",
        };
        lines.truncate(MOST_ROWS - 1);
        lines.push(format!("and {more} more {what}"));
    }
    if trusted > 0 {
        lines.push(format!("Not shown: {known}"));
    }
    lines.push(match is_calm {
        true => "If you don't know it, look at what is in it".into(),
        false => format!(
            "If you didn't expect this, disconnect from the internet. What to do then: {APP} check"
        ),
    });
    let labels = ["Check"].into_iter().chain(std::iter::repeat(""));
    labels.zip(lines).collect()
}

/// What starts by itself since an install, and could be anything.
pub fn unclear(names: &[String]) -> Option<String> {
    const MOST: usize = 3;
    let name = |name: &String| cut_middle(&clean_line(name), 40, 20);
    let mut all: Vec<String> = names.iter().take(MOST).map(name).collect();
    if let Some(more) = names.len().checked_sub(MOST).filter(|more| *more > 0) {
        all.push(format!("and {more} more"));
    }
    let (start, run) = match names.len() {
        0 => return None,
        1 => ("starts by itself", "it runs"),
        _ => ("start by themselves", "they run"),
    };
    Some(format!(
        "{} {start} now. Couldn't tell what {run}, or who has signed that",
        all.join(", ")
    ))
}

/// All of them, each with what is known about it.
pub fn all<'a>(signs: impl IntoIterator<Item = &'a Sign>, home: &Path) -> Vec<String> {
    let lines = |sign: &Sign| {
        let (what, place) = parts(sign, home);
        let signer = sign.signer.as_ref().map(|name| {
            let name = cut_middle(&clean(name), 40, 20);
            format!("signed by {name}")
        });
        let about: Vec<String> = [Some(place), signer].into_iter().flatten().collect();
        let about: Vec<String> = about.into_iter().filter(|part| !part.is_empty()).collect();
        let about = (!about.is_empty()).then(|| format!("    {}", about.join(", ")));
        [Some(what), about].into_iter().flatten()
    };
    signs.into_iter().flat_map(lines).collect()
}

/// For the end of a removal. What it can't undo is the more important part.
pub fn after_removal(signs: &[Sign], home: &Path) -> String {
    if !signs.iter().any(Sign::could_take_control) {
        return String::new();
    }
    let stays = |sign: &&Sign| {
        let stays = [
            Kind::Account,
            Kind::LeftOut,
            Kind::DefenderOff,
            Kind::TrustChanged,
        ];
        stays.contains(&sign.kind)
    };
    let stays: Vec<Sign> = signs.iter().filter(stays).cloned().collect();
    let mut text = String::from(
        "\nThis install could have taken control of your computer. A removal doesn't undo what someone \
         did with\nthat, such as reading your passwords.",
    );
    if !stays.is_empty() {
        text += " And it doesn't change this:\n  ";
        text += &all(&stays, home).join("\n  ");
    }
    text + &format!("\nWhat to do if you didn't expect it: {APP} check\n")
}

/// What a look at the computer couldn't see.
pub fn not_seen(look: &Look, home: &Path) -> Vec<String> {
    let kinds = look.unread.iter();
    let mut all: Vec<String> = kinds.map(|kind| format!("{}s", kind_name(*kind))).collect();
    all.dedup();
    all.extend(look.closed.iter().map(|file| tilde(file, home)));
    all.extend(look.too_slow.iter().map(|disk| tilde(disk, home)));
    if look.unreadable > 0 {
        let what = count(look.unreadable, "file or folder");
        let what = what.replace("file or folders", "files or folders");
        all.push(format!("{what} that can't be opened"));
    }
    if !look.knows_tasks {
        all.push("what the scheduled tasks run".into());
    }
    if !look.knows_defender {
        all.push(DEFENDER.into());
    }
    if !look.is_admin {
        all.push("what is only shown to an administrator".into());
    }
    all
}

/// A look at the whole computer. `known` is how many signs you trust.
pub fn check(look: &Look, known: usize, home: &Path, full: bool) -> String {
    let mut text = String::new();
    let (signs, scripts): (Vec<&Sign>, Vec<&Sign>) = look
        .signs
        .iter()
        .partition(|sign| sign.could_take_control());
    if signs.is_empty() {
        text += "No signs found that something could take control of this computer";
        text += match look.is_whole() {
            true => ".\n",
            false => ", but we couldn't look at everything.\n",
        };
    } else {
        let what = if signs.len() == 1 { "sign" } else { "signs" };
        text += &format!(
            "{} {what} that something could take control of this computer:\n\n",
            signs.len()
        );
        for line in all(signs.iter().copied(), home) {
            text += &format!("  {line}\n");
        }
        text += &format!(
            "\nEach of these can be fine. If you know one, it isn't shown again after: {APP} trust <name>\n\
             \nIf you don't know one:\n  \
             1. Disconnect this computer from the internet.\n  \
             2. On another device, change the passwords of your email and other accounts, and sign out\n     \
             everywhere.\n  \
             3. Clean up after that. If someone had control, only a new installation of the system is sure\n     \
             to end it.\n"
        );
    }
    if !scripts.is_empty() {
        text += "\nThis is often fine, and only good to know:\n\n";
        for line in all(scripts, home) {
            text += &format!("  {line}\n");
        }
        text += &format!(
            "\nIf you don't know one, look at what is in it. If you do, it isn't shown again after:\n\
             {APP} trust <name>\n"
        );
    }
    if known > 0 {
        let them = if known == 1 { "it" } else { "them" };
        text += &format!(
            "\nNot shown: {} that you trust. To see {them}: {APP} trust\n",
            count(known, "sign")
        );
    }
    if full {
        text += "\nStarts by itself\n";
        let mut all: Vec<&Start> = look.starts.iter().collect();
        all.sort_by_key(|start| !start.is_unclear());
        for line in all.into_iter().map(|start| starts(start, home)) {
            text += &format!("  {line}\n");
        }
    }
    let accounts = match look.unread.contains(&ItemKind::Account) {
        true => "",
        false => " accounts,",
    };
    let mut read = format!(
        "{} that can start by {},{accounts} SSH keys, programs",
        count(look.starts.len(), "thing"),
        if look.starts.len() == 1 {
            "itself"
        } else {
            "themselves"
        }
    );
    if look.knows_defender && cfg!(windows) {
        read += &format!(",\nand {DEFENDER} in the last 30 days");
    }
    text += &format!("\nLooked at {read}.\n");
    let unread = not_seen(look, home);
    if !unread.is_empty() {
        text += &format!("Couldn't look at: {}\n", unread.join(", "));
    }
    let unclear = look.unclear();
    if unclear > 0 {
        text += &format!("Couldn't tell what {unclear} of them run, or who has signed that");
        text += &match full {
            true => ".\n".to_string(),
            false => format!(": {APP} check --full\n"),
        };
    }
    text + NOT_A_SCANNER + "\n"
}

fn starts(start: &Start, home: &Path) -> String {
    let name = cut_middle(&clean_line(short_name(&start.item)), 40, 20);
    let signer = match &start.signature {
        Signature::By(name) => format!(", signed by {}", clean(name)),
        Signature::Nobody => ", not signed".into(),
        Signature::Doubtful => ", with a signature that isn't valid here".into(),
        Signature::Unknown if cfg!(windows) => ", couldn't tell who has signed it".into(),
        Signature::Unknown => String::new(),
    };
    let what = match &start.runs {
        Runs::File(file) => tilde(file, home) + &signer,
        Runs::Missing(file) => format!("{}, which isn't there any more", tilde(file, home)),
        Runs::Hidden(command) => cut_middle(&clean_line(&crate::secrets::hide(command)), 60, 30),
        Runs::Unknown => "couldn't tell what it runs".into(),
    };
    format!("{name}   {what}")
}

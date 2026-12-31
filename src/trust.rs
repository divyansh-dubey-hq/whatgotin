//! What you know and don't want to hear about again. Each entry is about exactly one thing: with another
//! signer, in another place or with another content it is shown again.
use crate::advice;
use crate::control::{self, Kind, Sign};
use crate::places::{APP, Places};
use crate::receipt::{Receipt, Store};
use crate::removal::ask;
use crate::report::{clean, print};
use crate::system::System;
use anyhow::{Context, bail};
use std::fs;
use std::io::{ErrorKind, IsTerminal, stdin};
use std::path::Path;

const FILE: &str = "trusted.json";

#[derive(Debug, Default)]
pub struct Trusted(pub Vec<Sign>);

impl Trusted {
    pub fn load(store: &Store) -> anyhow::Result<Trusted> {
        store.refuse_links()?;
        let file = store.dir.join(FILE);
        let text = match fs::read(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Trusted::default()),
            found => found.with_context(|| format!("can't read {}", file.display()))?,
        };
        let all = serde_json::from_slice(&text);
        Ok(Trusted(all.with_context(|| {
            format!(
                "the list of what you trust is damaged. Delete it to begin a new one: {}",
                file.display()
            )
        })?))
    }

    pub fn save(&self, store: &Store) -> anyhow::Result<()> {
        store
            .hold()?
            .write_whole(FILE, &serde_json::to_vec(&self.0)?)
    }

    pub fn covers(&self, sign: &Sign) -> bool {
        self.0.iter().any(|known| known.is_same(sign))
    }

    pub fn add(&mut self, signs: &[Sign]) {
        for sign in signs {
            if !self.covers(sign) {
                self.0.push(sign.clone());
            }
        }
    }

    /// Without what you trust.
    pub fn quiet(&self, signs: &[Sign]) -> Vec<Sign> {
        let others = signs.iter().filter(|sign| !self.covers(sign));
        others.cloned().collect()
    }
}

/// The same receipt without the signs that you know, and how many those are. If the list can't be read,
/// or if it was changed during the install, nothing is left out.
pub fn quiet(receipt: &Receipt, store: &Store) -> Receipt {
    let mut shown = receipt.clone();
    let has_changed = |sign: &Sign| sign.kind == Kind::TrustChanged;
    if !shown.signs.is_empty() && !shown.signs.iter().any(has_changed) {
        let trusted = Trusted::load(store).unwrap_or_else(|error| {
            eprintln!("{APP}: {}", crate::report::error(&error));
            Trusted::default()
        });
        shown.signs = trusted.quiet(&shown.signs);
        shown.trusted = receipt.signs.len() - shown.signs.len();
    }
    shown
}

/// Tells whether the list is still the same later. Any program of yours could write to it, also an
/// installer.
pub fn mark(store: &Store) -> String {
    let text = fs::read(store.dir.join(FILE));
    text.map_or(String::new(), |text| control::mark_of(&text))
}

/// Whether an answer can come from a person. An agent has no terminal, and could send a "y" by itself.
pub fn is_someone_here() -> bool {
    #[cfg(debug_assertions)]
    if std::env::var_os("ENGINE_TEST_ANSWERS").is_some() {
        return true;
    }
    stdin().is_terminal()
}

/// Always asks first. Returns whether it is trusted now.
pub fn trust(
    name: &str,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<bool> {
    let home = &places.roots[0];
    let mut trusted = Trusted::load(store)?;
    eprintln!("{APP}: looking at your computer...");
    let (look, known) = control::check(places, system, &|sign| trusted.covers(sign))?;
    // Some programs have several files, and a check only shows the first.
    let mut found = called(name, &look.all);
    // Something that only an install has shown can be fine too.
    if store.names()?.iter().any(|receipt| receipt == name) {
        found.extend(trusted.quiet(&store.load(name)?.signs));
    }
    found.retain(|sign| sign.kind != Kind::TrustChanged);
    found.sort();
    found.dedup();
    if found.is_empty() {
        if !called(name, &known).is_empty() {
            print(&format!("You trust \"{}\" already.\n", clean(name)))?;
            return Ok(true);
        }
        bail!(
            "there is no sign called \"{}\". To see all of them: {APP} check",
            clean(name)
        );
    }
    let lines = advice::all(&found, home).join("\n  ");
    print(&format!(
        "  {lines}\n\nThis isn't shown again until it has another place or signer or, if nobody has signed it, until the\n\
         file changes. If Microsoft Defender finds it again, you see that too.\n\n\
         Only do this if you know why it is there. If anyone asked you to install it, on the phone or in a\n\
         chat, don't.\n\n"
    ))?;
    if !is_someone_here() {
        bail!(
            "nothing was changed, because only a person can answer that. Run the same command yourself in \
             a terminal"
        );
    }
    if !ask("Do you trust it?")? {
        eprintln!("Nothing was changed.");
        return Ok(false);
    }
    trusted.add(&found);
    trusted.save(store)?;
    print(&format!(
        "It isn't shown again. To change that: {APP} trust {} --undo\n",
        clean(name)
    ))?;
    Ok(true)
}

pub fn undo(name: &str, home: &Path, store: &Store) -> anyhow::Result<()> {
    let mut trusted = Trusted::load(store)?;
    let mut found = called(name, &trusted.0);
    if store.names()?.iter().any(|receipt| receipt == name) {
        let signs = store.load(name)?.signs;
        let covers = |known: &&Sign| signs.iter().any(|sign| known.is_same(sign));
        let others = trusted.0.iter().filter(covers).cloned();
        found.extend(others.collect::<Vec<_>>());
        found.sort();
        found.dedup();
    }
    if found.is_empty() {
        bail!(
            "you don't trust anything called \"{}\". To see what you trust: {APP} trust",
            clean(name)
        );
    }
    trusted.0.retain(|known| !found.contains(known));
    trusted.save(store)?;
    let lines = advice::all(&found, home).join("\n  ");
    print(&format!("From now on this is shown again:\n\n  {lines}\n"))
}

pub fn list(trusted: &Trusted, home: &Path) -> String {
    if trusted.0.is_empty() {
        return format!("You trust nothing yet. To see what there is: {APP} check\n");
    }
    let lines = advice::all(&trusted.0, home).join("\n  ");
    format!(
        "You trust this, so it isn't shown:\n\n  {lines}\n\nTo show one again: {APP} trust <name> --undo\n"
    )
}

/// By its name, or by the name of its file.
fn called(name: &str, signs: &[Sign]) -> Vec<Sign> {
    let plain = |text: &str| {
        let text = text.to_lowercase();
        text.strip_suffix(".exe").unwrap_or(&text).replace(' ', "")
    };
    let is_it = |sign: &&Sign| {
        let file = Path::new(&sign.place).file_name().unwrap_or_default();
        let mut names = vec![plain(&sign.name)];
        // For an account, that says what it may do.
        if sign.kind != Kind::Account {
            names.extend([plain(&file.to_string_lossy()), plain(&sign.place)]);
        }
        // These have no name of their own.
        if [Kind::DefenderOff, Kind::LeftOut].contains(&sign.kind) {
            names.extend(["defender", "microsoftdefender"].map(String::from));
        }
        let name = plain(name);
        !name.trim().is_empty() && names.contains(&name)
    };
    signs.iter().filter(is_it).cloned().collect()
}

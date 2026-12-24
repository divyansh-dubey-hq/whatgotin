//! Turns the receipt of a real install into a file for the library. Only the job that makes those
//! files uses this.
use super::{Place, Tool, fits, fits_title};
use crate::belongs::is_or_holds_shared;
use crate::changes::{AddedTree, Changes};
use crate::places::{Places, is_inside};
use crate::report::{item_line, tilde};
use crate::system::ItemKind;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// What someone writes in `tool.toml` about a tool.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Recipes {
    pub also_called: Vec<String>,
    pub windows: Option<Recipe>,
    pub linux: Option<Recipe>,
    pub macos: Option<Recipe>,
}

impl Recipes {
    pub fn on(&self, system: &str) -> Option<&Recipe> {
        match system {
            "windows" => self.windows.as_ref(),
            "linux" => self.linux.as_ref(),
            "macos" => self.macos.as_ref(),
            _ => None,
        }
    }
}

/// How to install a tool on one system, and what is known about its places. The names of the lists
/// mean the same as in `Tool`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Recipe {
    /// Takes away a copy that the test machine already has.
    pub before: String,
    pub install: String,
    /// Commands that use the tool, because some of its folders only come with that.
    #[serde(rename = "use")]
    pub uses: Vec<String>,
    /// Whether it can only be installed with admin rights.
    pub admin: bool,
    pub program: Vec<String>,
    /// What is found and in no other list is maybe yours anyway. So this is for a place with a `*`,
    /// for one inside a place in `program`, and for one that only comes later.
    pub maybe_yours: Vec<String>,
    /// What other programs did meanwhile.
    pub not_its_own: Vec<String>,
    pub installed_programs: Vec<String>,
    pub packages: Vec<String>,
}

/// What an install did, as a tool of the library. Also returns notes for the person who checks it.
pub fn describe(
    name: &str,
    also_called: &[String],
    recipe: &Recipe,
    changes: &Changes,
    places: &Places,
) -> (Tool, Vec<String>) {
    let mut tool = Tool {
        name: name.into(),
        also_called: also_called.to_vec(),
        ..Tool::default()
    };
    let mut notes = Vec::new();
    let home = &places.roots[0];

    let known = |texts: &[String]| -> Vec<(String, Place)> {
        let place = |text: &String| Some((text.clone(), Place::new(text, false, places)?));
        texts.iter().filter_map(place).collect()
    };
    let program = known(&recipe.program);
    let maybe_yours = known(&recipe.maybe_yours);
    let not_its_own = known(&recipe.not_its_own);
    for path in changes
        .added
        .iter()
        .flat_map(|tree| own_roots(tree, places))
    {
        let is_known = |list: &[(String, Place)]| list.iter().any(|(_, place)| place.holds(path));
        if is_known(&program) || is_known(&maybe_yours) || is_known(&not_its_own) {
            continue;
        }
        let text = text_of(path, places);
        if text.rsplit('/').next().is_some_and(has_version) {
            notes.push(format!("{text}: is that a version? Then it needs a *"));
        }
        notes.push(format!(
            "{text}: not in tool.toml, so it counts as maybe yours. Is it really from this tool?"
        ));
        tool.maybe_yours.push(text);
    }
    let added = changes.added.iter().flat_map(|tree| &tree.entries);
    let new: Vec<&PathBuf> = added.map(|(path, _)| path).chain(&changes.unsure).collect();
    for (text, place) in program {
        match new.iter().any(|path| place.is(path)) {
            true => tool.program.push(text),
            false => notes.push(format!("{text}: is in tool.toml, but nothing was there")),
        }
    }
    tool.maybe_yours
        .extend(maybe_yours.into_iter().map(|(text, _)| text));

    let home_text = home.to_string_lossy();
    for edit in changes.settings.iter().flat_map(|file| &file.edits) {
        let block = String::from_utf8_lossy(&edit.added).replace("\r\n", "\n");
        let block = block.trim_matches('\n').replace(&*home_text, "{home}");
        if !block.trim().is_empty() && !tool.lines.contains(&block) {
            tool.lines.push(block);
        }
        if !edit.lost.is_empty() {
            notes.push("it also takes lines out of a settings file".into());
        }
    }

    for item in &changes.items_added {
        let (known, list, name) = match item.kind {
            ItemKind::InstalledProgram => (
                &recipe.installed_programs,
                &mut tool.installed_programs,
                item.program_name(),
            ),
            ItemKind::Package => (&recipe.packages, &mut tool.packages, item.id.as_str()),
            _ => {
                notes.push(format!("not in the library: {}", item_line(item)));
                continue;
            }
        };
        let is_it = |text: &&String| match item.kind {
            ItemKind::InstalledProgram => fits_title(text, name),
            _ => fits(text, name),
        };
        match known.iter().find(is_it) {
            Some(text) if list.contains(text) => {}
            Some(text) => list.push(text.clone()),
            None => notes.push(format!("not in tool.toml: {}", item_line(item))),
        }
    }
    let changed = changes.changed.iter().map(|path| tilde(path, home));
    notes.extend(changed.map(|path| format!("replaced something that was there: {path}")));
    for list in [&mut tool.program, &mut tool.maybe_yours] {
        list.sort();
        list.dedup();
    }
    (tool, notes)
}

/// The new things that aren't in a folder for everyone, such as `.local/bin`.
fn own_roots<'a>(tree: &'a AddedTree, places: &Places) -> Vec<&'a Path> {
    let mut own: Vec<&Path> = Vec::new();
    for (path, _) in &tree.entries {
        let is_known = own.last().is_some_and(|root| path.starts_with(root));
        if !is_known && !is_or_holds_shared(path, places) {
            own.push(path);
        }
    }
    own
}

fn text_of(path: &Path, places: &Places) -> String {
    let names: &[&str] = match cfg!(windows) {
        true => &[
            "{home}",
            "{program_data}",
            "{program_files}",
            "{program_files_x86}",
        ],
        false => &["{home}"],
    };
    let roots = names.iter().zip(&places.roots);
    let inside = roots.filter(|(_, root)| is_inside(path, root));
    let Some((name, root)) = inside.max_by_key(|(_, root)| root.components().count()) else {
        return path.to_string_lossy().into_owned();
    };
    let below = path.components().skip(root.components().count());
    let below = below.map(|part| part.as_os_str().to_string_lossy().into_owned());
    let mut parts = vec![name.to_string()];
    parts.extend(below);
    parts.join("/")
}

fn has_version(name: &str) -> bool {
    name.contains(|c: char| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pc::Pc;

    fn recipe(text: &str) -> Recipe {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn describes_an_install() {
        let pc = Pc::new();
        pc.write("home/.bashrc", "mine\n");
        let receipt = pc.install("demo", || {
            pc.write("home/.demo/app", "x");
            pc.write("home/.demo/data/x", "x");
            pc.write("home/.local/bin/demo", "x");
            pc.write("home/.config/demo/settings", "x");
            pc.write("home/.config/other/x", "x");
            pc.write("home/.config/fish/conf.d/demo.fish", "x");
            pc.write("home/.config/systemd/user/demo.service", "x");
            pc.write("home/.local/share/man/man1/demo.1", "x");
            pc.write("programs/share/zsh/site-functions/_demo", "x");
            pc.write("programs/Demo3.1/app", "x");
            let line = format!("mine\n\n. \"{}/.demo/env\"\n", pc.path("home").display());
            pc.write("home/.bashrc", &line);
            pc.write("home/.zshrc", &line[5..]);
        });
        let recipe = recipe(
            r#"install = "x"
            program = ["{home}/.demo", "{home}/.gone"]
            maybe_yours = ["{home}/.demo/data", "{home}/.demo/mine", "{program_data}/Demo*"]
            not_its_own = ["{home}/.config/other"]"#,
        );
        let (tool, notes) = describe("demo", &[], &recipe, &receipt.changes, &pc.places);
        assert_eq!(tool.program, ["{home}/.demo"]);
        // Fish and systemd are new on this computer too, but those folders are for everyone. And a
        // place that someone wrote down as maybe yours counts, even if it isn't always there.
        let share = text_of(
            &pc.path("programs/share/zsh/site-functions/_demo"),
            &pc.places,
        );
        let mut maybe = [
            "{home}/.config/demo",
            "{home}/.config/fish/conf.d/demo.fish",
            "{home}/.config/systemd/user/demo.service",
            "{home}/.demo/data",
            "{home}/.demo/mine",
            "{home}/.local/bin/demo",
            "{home}/.local/share/man/man1/demo.1",
            "{program_data}/Demo*",
            &share,
        ];
        // `/` and `{` sort differently on each system.
        maybe.sort();
        // Someone has to look at each place that only the job found.
        for text in maybe
            .iter()
            .filter(|text| !recipe.maybe_yours.contains(&text.to_string()))
        {
            let is_it = |note: &&String| note.starts_with(&format!("{text}: not in tool.toml"));
            assert_eq!(notes.iter().filter(is_it).count(), 1, "{text} {notes:?}");
        }
        // The eighth asks whether the `1` of the manual page is a version.
        assert_eq!(notes.len(), 8, "{notes:?}");
        assert!(notes.contains(&"{home}/.gone: is in tool.toml, but nothing was there".into()));
        assert_eq!(tool.maybe_yours, maybe);
        assert_eq!(tool.lines, [". \"{home}/.demo/env\""]);

        // What it says is found again.
        let now = pc.take();
        let again = tool.receipt(&now, &pc.places);
        let roots = again.changes.added.iter().map(|tree| tree.root.clone());
        let expected = [
            "home/.config/demo",
            "home/.config/fish/conf.d/demo.fish",
            "home/.config/systemd/user/demo.service",
            "home/.demo",
            "home/.local/bin/demo",
            "home/.local/share/man/man1/demo.1",
            "programs/Demo3.1",
            "programs/share/zsh/site-functions/_demo",
        ];
        assert_eq!(
            roots.collect::<Vec<_>>(),
            expected.map(|name| pc.path(name))
        );
        assert_eq!(again.changes.settings.len(), 2);
    }

    /// Such as `/etc/apt/preferences.d/nodejs`, where nothing says that Node.js made it.
    #[test]
    fn a_place_that_someone_wrote_down_counts_even_if_we_are_not_sure() {
        let pc = Pc::new();
        let mut receipt = pc.install("demo", || pc.write("home/.demo/app", "x"));
        receipt.changes.unsure = vec![pc.path("home/.odd"), pc.path("home/.other")];
        let recipe = recipe("program = ['{home}/.demo', '{home}/.odd']");
        let (tool, notes) = describe("demo", &[], &recipe, &receipt.changes, &pc.places);
        assert_eq!(tool.program, ["{home}/.demo", "{home}/.odd"]);
        assert_eq!((tool.maybe_yours, notes), (Vec::new(), Vec::new()));
    }

    #[test]
    fn a_version_without_a_star_is_noted() {
        let pc = Pc::new();
        let receipt = pc.install("demo", || pc.write("home/.demo-3.1/app", "x"));
        let recipe = recipe("install = 'x'");
        let (tool, notes) = describe("demo", &[], &recipe, &receipt.changes, &pc.places);
        assert_eq!(tool.maybe_yours, ["{home}/.demo-3.1"]);
        assert!(
            notes.iter().any(|note| note.contains("version")),
            "{notes:?}"
        );
    }
}

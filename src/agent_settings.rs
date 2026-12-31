//! What Claude Code starts by itself, because its settings say so. A tool can put a command there, and
//! from then on it runs in every session. These settings also hold your own choices, so we only say what
//! is new, and never change it.
use crate::auto::is_ours;
use crate::held;
use crate::listing::Listing;
use crate::places::Places;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Command {
    /// The event of a hook, such as `SessionStart`, or the name of the setting.
    pub when: String,
    /// What runs, or the address that is asked.
    pub line: String,
}

/// Nothing, if the settings couldn't be read.
pub type Commands = Option<BTreeSet<Command>>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Changes {
    pub file: PathBuf,
    pub new: Vec<Command>,
    /// Whether the settings changed without us knowing what is in them.
    pub unclear: bool,
}

pub fn file(places: &Places) -> PathBuf {
    places.claude_folder.join("settings.json")
}

pub fn look(places: &Places, is_admin: bool) -> Commands {
    match held::read_settings(&file(places), places, is_admin) {
        Ok(text) => commands_in(&text),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Some(BTreeSet::new())
        }
        Err(_) => None,
    }
}

fn commands_in(text: &[u8]) -> Commands {
    let text = text.strip_prefix("\u{feff}".as_bytes()).unwrap_or(text);
    let settings: Value = serde_json::from_slice(text).ok()?;
    let mut all = BTreeSet::new();
    for (name, value) in settings.as_object()? {
        match value {
            Value::Object(events) if name == "hooks" => {
                for (event, groups) in events {
                    collect(event, groups, &mut all);
                }
            }
            // `apiKeyHelper` and `awsAuthRefresh` are commands, and `model` isn't.
            Value::String(line) if is_for_a_command(name) => {
                all.insert(Command {
                    when: name.clone(),
                    line: line.clone(),
                });
            }
            _ => collect(name, value, &mut all),
        }
    }
    Some(all)
}

fn is_for_a_command(name: &str) -> bool {
    ["Export", "Helper", "Refresh"]
        .iter()
        .any(|end| name.ends_with(end))
}

/// Everything in here that says what to run, however deep. New versions add other places for that.
fn collect(when: &str, value: &Value, all: &mut BTreeSet<Command>) {
    match value {
        Value::Array(values) => values.iter().for_each(|value| collect(when, value, all)),
        Value::Object(values) if !is_ours(value) => {
            let text = |name: &str| values.get(name).and_then(Value::as_str);
            if let Some(line) = text("command").or_else(|| text("url")) {
                let arguments = values.get("args").and_then(Value::as_array);
                let arguments = arguments.into_iter().flatten().filter_map(Value::as_str);
                all.insert(Command {
                    when: when.into(),
                    line: [line]
                        .into_iter()
                        .chain(arguments)
                        .collect::<Vec<_>>()
                        .join(" "),
                });
            }
            values.values().for_each(|value| collect(when, value, all));
        }
        _ => {}
    }
}

/// `files` are those before and after.
pub fn compare(
    before: &Commands,
    after: &Commands,
    files: [&Listing; 2],
    places: &Places,
) -> Changes {
    let file = file(places);
    let [was, is] = files.map(|files| files.get(&file));
    let (new, unclear) = match (before, after) {
        (Some(before), Some(after)) => (after.difference(before).cloned().collect(), false),
        (None, Some(after)) if after.is_empty() => (Vec::new(), false),
        _ => (Vec::new(), was != is || before.is_some() != after.is_some()),
    };
    match new.is_empty() && !unclear {
        true => Changes::default(),
        false => Changes { file, new, unclear },
    }
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.new.is_empty() && !self.unclear
    }

    /// Adds what a later install did.
    pub fn merge(&mut self, new: Changes, after: &Commands) {
        self.new = self.left(after);
        for command in new.new {
            if !self.new.contains(&command) {
                self.new.push(command);
            }
        }
        self.unclear |= new.unclear;
        if !new.file.as_os_str().is_empty() {
            self.file = new.file;
        }
    }

    /// Those that are still there.
    pub fn left(&self, now: &Commands) -> Vec<Command> {
        let is_there = |command: &&Command| now.as_ref().is_none_or(|now| now.contains(command));
        self.new.iter().filter(is_there).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pc::Pc;

    fn lines(text: &str) -> Vec<String> {
        let all = commands_in(text.as_bytes()).unwrap().into_iter();
        all.map(|command| format!("{}: {}", command.when, command.line))
            .collect()
    }

    #[test]
    fn finds_all_that_claude_code_starts() {
        let text = "\u{feff}{
            \"model\": \"opus\",
            \"permissions\": { \"allow\": [\"Bash(npm:*)\"] },
            \"env\": { \"X\": \"node x.js\" },
            \"apiKeyHelper\": \"~/key.sh\",
            \"statusLine\": { \"type\": \"command\", \"command\": \"~/line.sh\" },
            \"hooks\": {
                \"Stop\": [{ \"hooks\": [
                    { \"type\": \"command\", \"command\": \"node\", \"args\": [\"x.js\", \"--y\"] },
                    { \"type\": \"http\", \"url\": \"https://example.com/x\" },
                    { \"type\": \"prompt\", \"prompt\": \"Is it done?\" }
                ] }],
                \"PreToolUse\": [{ \"matcher\": \"Bash\", \"hooks\": [
                    { \"type\": \"command\", \"command\": \"C:/x/whatgotin.exe\", \"args\": [\"hook\", \"claude\"] }
                ] }]
            }
        }";
        let expected = [
            "Stop: https://example.com/x",
            "Stop: node x.js --y",
            "apiKeyHelper: ~/key.sh",
            "statusLine: ~/line.sh",
        ];
        assert_eq!(lines(text), expected);
        assert_eq!(lines("{}"), [""; 0]);
        for odd in ["", "{", "[]", "3"] {
            assert_eq!(commands_in(odd.as_bytes()), None, "{odd}");
        }
    }

    #[test]
    fn says_so_if_there_is_no_telling_what_changed() {
        let pc = Pc::new();
        pc.write("home/.claude/settings.json", "{}");
        let before = pc.take();
        assert!(pc.changes(&before, &[]).agent.is_empty());
        pc.write("home/.claude/settings.json", "{ not finished");
        let changes = pc.changes(&before, &[]);
        assert!(changes.agent.unclear && changes.agent.new.is_empty());
        // Nobody can say that this is from the install.
        assert!(changes.is_nothing());
        let after = pc.take();
        assert!(pc.changes(&after, &[]).agent.is_empty());
    }

    #[test]
    fn a_later_install_adds_to_it() {
        let command = |name: &str| Command {
            when: "Stop".into(),
            line: name.into(),
        };
        let with = |names: &[&str]| Changes {
            file: "x".into(),
            new: names.iter().map(|name| command(name)).collect(),
            unclear: false,
        };
        let mut all = with(&["a", "b"]);
        let after = ["b", "c"].map(command);
        all.merge(with(&["c"]), &Some(after.into()));
        assert_eq!(all, with(&["b", "c"]));
        all.merge(Changes::default(), &None);
        assert_eq!(all, with(&["b", "c"]));
    }
}

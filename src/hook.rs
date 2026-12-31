//! What Claude Code tells us before and after its commands. Nothing in here may stand in its way by
//! accident: we never change a command, and when something fails we only say so. We only stop one if you
//! have turned that on, and never say yes to one for you.
use crate::block;
use crate::control::Sign;
use crate::installs::{Language, Reach, look_at};
use crate::open::{self, Install, News, Told};
use crate::places::{APP, Places};
use crate::receipt::Store;
use crate::report;
use crate::run::Kept;
use crate::scripts::Around;
use crate::secrets::without_passwords;
use crate::ssh;
use crate::system::System;
use crate::trust;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const AGENT: &str = "Claude Code";

/// Only what we need of it. The rest changes from version to version.
#[derive(Deserialize)]
struct Event {
    hook_event_name: String,
    session_id: String,
    prompt_id: Option<String>,
    /// Only there if one of its helpers does this.
    agent_id: Option<String>,
    cwd: Option<PathBuf>,
    tool_name: Option<String>,
    tool_use_id: Option<String>,
    #[serde(default)]
    tool_input: Value,
    #[serde(default)]
    tool_response: Value,
    error: Option<String>,
    #[serde(default)]
    tool_calls: Vec<Value>,
    /// Left out if Claude Code can't tell.
    background_tasks: Option<Vec<Value>>,
}

/// Returns what to say, if anything. `system` is only asked for if it is needed, because this is
/// called for every command.
pub fn claude(
    text: &str,
    places: &Places,
    system: impl Fn() -> Box<dyn System>,
    store: &Store,
) -> Option<Value> {
    // An event that we don't understand is none of our business.
    let event: Event = serde_json::from_str(text).ok()?;
    if event.hook_event_name == "PreToolUse" {
        return before(&event, places, system, store);
    }
    // Most of the time nothing is being recorded, and then this is all we do.
    if !store.dir.join("pending").exists() {
        return None;
    }
    let told = open::tell(&news(&event)?, places, &*system(), store);
    match told {
        Ok(Told::Nothing) => None,
        Ok(Told::Over(kept)) => about(&kept, &event.hook_event_name, places, store),
        Ok(Told::Waits) => Some(json!({ "systemMessage": format!(
            "{APP}: this install shares a receipt with one in another session, and that one isn't \
             done yet. If that session is gone, save the receipt with: {APP} finish"
        ) })),
        Err(error) => Some(json!({ "systemMessage": format!(
            "{APP}: the receipt couldn't be saved: {}\nTry it again with: {APP} finish",
            report::error(&error)
        ) })),
    }
}

fn before(
    event: &Event,
    places: &Places,
    system: impl Fn() -> Box<dyn System>,
    store: &Store,
) -> Option<Value> {
    let language = match event.tool_name.as_deref()? {
        "Bash" => Language::Shell,
        "PowerShell" => Language::PowerShell,
        _ => return None,
    };
    let line = event.tool_input["command"].as_str()?;
    let around = event.cwd.as_ref().map(|folder| Around {
        folder: folder.clone(),
        home: places.roots[0].clone(),
        script: None,
    });
    let found = look_at(line, language, around.as_ref());
    if !found.stops.is_empty() && block::is_on(store) {
        return Some(block::answer(&found.stops, &places.roots[0]));
    }
    if found.reach == Reach::Nothing {
        return None;
    }
    let install = Install {
        by: AGENT.into(),
        line: line.into(),
        found,
        id: event.tool_use_id.clone()?,
        session: event.session_id.clone(),
        prompt: event.prompt_id.clone(),
        by_helper: event.agent_id.is_some(),
        skip: skip(event.cwd.as_deref(), places),
        folder: event.cwd.clone(),
    };
    match open::begin(install, places, &*system(), store) {
        // An earlier one that nobody has ended yet.
        Ok(kept) => about(&kept, "", places, store),
        Err(error) => Some(json!({ "systemMessage": format!(
            "{APP}: this install isn't being recorded: {}",
            report::error(&error)
        ) })),
    }
}

fn news(event: &Event) -> Option<News> {
    let session = event.session_id.clone();
    let is = |value: &Value| value.as_bool() == Some(true);
    Some(match event.hook_event_name.as_str() {
        "PostToolUse" => News::Done {
            id: event.tool_use_id.clone()?,
            exit_code: Some(0),
            in_background: is(&event.tool_input["run_in_background"])
                || event.tool_response["backgroundTaskId"].is_string(),
            is_cut_off: is(&event.tool_response["interrupted"]),
        },
        "PostToolUseFailure" => {
            let error = event.error.as_deref().unwrap_or_default();
            let code = error.lines().next()?.strip_prefix("Exit code ");
            News::Done {
                id: event.tool_use_id.clone()?,
                exit_code: code.and_then(|code| code.trim().parse().ok()),
                in_background: false,
                // Then the command didn't end by itself.
                is_cut_off: code.is_none(),
            }
        }
        "PostToolBatch" => {
            // One that nobody ended was refused, and never ran.
            let calls = event.tool_calls.iter().filter_map(|call| {
                let was_interrupted = call["tool_response"].to_string().contains("interrupted");
                Some((call["tool_use_id"].as_str()?.to_string(), was_interrupted))
            });
            News::Over {
                calls: calls.collect(),
            }
        }
        "Stop" => {
            let tasks = event.background_tasks.as_ref();
            let lines = |tasks: &Vec<Value>| {
                let lines = tasks.iter().filter_map(|task| task["command"].as_str());
                lines.map(open::beginning).collect()
            };
            let has_helper =
                |tasks: &Vec<Value>| tasks.iter().any(|task| task["type"] == "subagent");
            News::Pause {
                session,
                running: tasks.map(lines),
                helpers_run: tasks.is_none_or(has_helper),
            }
        }
        "UserPromptSubmit" => News::Prompt {
            session,
            prompt: event.prompt_id.clone(),
        },
        "SessionEnd" => News::End { session },
        _ => return None,
    })
}

/// What you see, and what Claude gets to know. An installer chooses the names of its files, and could
/// write something for Claude into them. So Claude only gets our own words and the receipt's name,
/// which has no spaces.
fn about(kept: &Kept, event: &str, places: &Places, store: &Store) -> Option<Value> {
    let receipt = match kept {
        Kept::Receipt(receipt) => receipt,
        Kept::Nothing => return None,
        Kept::Unclear(new, starts) => {
            let text = report::unclear(new, starts, &places.roots[0]);
            return Some(json!({ "systemMessage": format!("{APP}: {}", text.trim_end()) }));
        }
    };
    let receipt = &trust::quiet(receipt, store);
    let shown = report::summary(&without_passwords(receipt), &places.roots[0]);
    let mut answer =
        json!({ "systemMessage": format!("{APP} has recorded this install:\n{shown}") });
    // Elsewhere it isn't expected, or would make Claude go on working.
    if event.starts_with("PostToolUse") {
        let name = &receipt.name;
        // The summary has a part of its own for these.
        let mut keys = receipt.changes.ssh.files.iter();
        let has_key = keys.any(|file| {
            let new = file.new_in_it();
            ssh::is_for_sign_in(&file.path) && (new.unread || new.others + new.keys.len() > 0)
        });
        let has_sign = receipt.signs.iter().any(Sign::could_take_control);
        let warning = match has_sign || has_key {
            false => "",
            true => {
                " The receipt has signs in it that something could take control of this computer. Tell \
                 the user about that right away, and install or start nothing else until they have \
                 looked at it."
            }
        };
        answer["hookSpecificOutput"] = json!({
            "hookEventName": event,
            "additionalContext": format!(
                "The user has turned on automatic receipts of installs ({APP}). What this command \
                 changed on the computer is recorded in the receipt \"{name}\". `{APP} show {name}` \
                 lists it. `{APP} remove {name}` reverses it. The user has to run that in a terminal \
                 of their own, because it shows what will go and asks them.{warning}"
            ),
        });
    }
    Some(answer)
}

fn skip(cwd: Option<&Path>, places: &Places) -> Vec<PathBuf> {
    let mut skip = noise(places);
    skip.extend(cwd.and_then(|cwd| project(cwd, places)));
    skip
}

/// What Claude Code itself writes all the time, below its own folder. An install may add to the rest
/// of it, such as new skills.
pub fn noise(places: &Places) -> Vec<PathBuf> {
    const FROM_INSTALLS: &[&str] = &[
        "agents",
        "commands",
        "hooks",
        "output-styles",
        "plugins",
        "rules",
        "skills",
        "CLAUDE.md",
        "settings.json",
        "settings.local.json",
    ];
    // These may appear for the first time during an install.
    const FROM_CLAUDE: &[&str] = &[
        "backups",
        "cache",
        "debug",
        "file-history",
        "history.jsonl",
        "ide",
        "paste-cache",
        "plans",
        "projects",
        "session-env",
        "sessions",
        "shell-snapshots",
        "statsig",
        "stats-cache.json",
        "tasks",
        "telemetry",
        "todos",
    ];
    let folder = &places.claude_folder;
    let there = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let others = there.map(|entry| entry.path()).filter(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        !FROM_INSTALLS.contains(&&*name)
    });
    let home = &places.roots[0];
    let mut skip: Vec<PathBuf> = others.collect();
    skip.extend(FROM_CLAUDE.iter().map(|name| folder.join(name)));
    skip.extend([".claude.json", ".claude.json.backup"].map(|name| home.join(name)));
    skip.sort();
    skip.dedup();
    skip
}

/// The project that is worked on. Never a folder where programs are installed.
fn project(cwd: &Path, places: &Places) -> Option<PathBuf> {
    let home = &places.roots[0];
    let whole = |top: &Path| {
        let mut above = cwd.ancestors().take_while(|folder| *folder != top);
        let whole = above.find(|folder| folder.join(".git").exists());
        Some(whole.unwrap_or(cwd).to_path_buf())
    };
    if places.is_elsewhere(cwd) {
        let top = places.drives.top_of(cwd).filter(|top| *top != cwd)?;
        return whole(top);
    }
    let below = cwd.strip_prefix(home).ok()?;
    let first = below
        .components()
        .next()?
        .as_os_str()
        .to_string_lossy()
        .into_owned();
    if first.starts_with('.') || ["AppData", "Library"].contains(&first.as_str()) {
        return None;
    }
    whole(home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pc::Pc;

    #[test]
    fn only_a_project_is_left_out() {
        let pc = Pc::new();
        pc.write("home/code/app/.git", "a worktree");
        pc.write("home/code/app/src/deep/x", "x");
        pc.write("drive/code/app/.git", "a worktree");
        for (cwd, expected) in [
            ("home/code/app/src/deep", Some("home/code/app")),
            ("home/code/app", Some("home/code/app")),
            ("home/code/other/x", Some("home/code/other/x")),
            // Tools are installed in these.
            ("home", None),
            ("home/.local/share/app", None),
            ("home/AppData/Local/app", None),
            ("programs/app", None),
            ("drive/code/app/src", Some("drive/code/app")),
            ("drive/other", Some("drive/other")),
            // That would leave out all of it.
            ("drive", None),
        ] {
            let expected = expected.map(|folder| pc.path(folder));
            assert_eq!(project(&pc.path(cwd), &pc.places), expected, "{cwd}");
        }
    }
}

//! Turns receipts for what an agent installs on and off. For that, Claude Code has to start us before
//! and after every command, and that is written in its settings.
use crate::block;
use crate::held::{elsewhere, open_settings, read_settings, write_over};
use crate::json_text::{self, Step};
use crate::places::{APP, Places};
use crate::receipt::Store;
use crate::removal::ask;
use crate::report::{print, tilde};
use crate::system::sudo;
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

/// What it starts of us.
const HOOK: [&str; 2] = ["hook", "claude"];

/// When it starts us, and for at most how many seconds. All of these have been there for a long time:
/// an older version of Claude Code would complain about a new one.
const EVENTS: [(&str, u32); 7] = [
    ("PreToolUse", 180),
    ("PostToolUse", 300),
    ("PostToolUseFailure", 300),
    ("PostToolBatch", 300),
    ("Stop", 300),
    ("UserPromptSubmit", 180),
    ("SessionEnd", 60),
];

fn file(places: &Places) -> PathBuf {
    places.claude_folder.join("settings.json")
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Off,
    On,
    /// Ours is there, but it starts another program than this, or not at every time.
    Outdated,
}

/// How it is set up now. `program` is what should be started.
fn state(settings: &Value, program: &Path) -> State {
    let mut ours = 0;
    let mut is_fine = true;
    for (event, handler) in handlers(settings).filter(|(_, handler)| is_ours(handler)) {
        ours += 1;
        is_fine &= handler["command"]
            .as_str()
            .is_some_and(|there| Path::new(there) == program);
        is_fine &= EVENTS.iter().any(|(name, _)| *name == event);
    }
    match ours {
        0 => State::Off,
        n if is_fine && n == EVENTS.len() => State::On,
        _ => State::Outdated,
    }
}

fn handlers(settings: &Value) -> impl Iterator<Item = (&str, &Value)> {
    let events = settings["hooks"].as_object().into_iter().flatten();
    events.flat_map(|(event, groups)| {
        let groups = groups.as_array().into_iter().flatten();
        let handlers = groups.flat_map(|group| group["hooks"].as_array().into_iter().flatten());
        handlers.map(move |handler| (event.as_str(), handler))
    })
}

pub fn is_ours(handler: &Value) -> bool {
    let name = handler["command"]
        .as_str()
        .and_then(|line| line.rsplit(['/', '\\']).next());
    let name = name.map(|name| name.strip_suffix(".exe").unwrap_or(name));
    name == Some(APP) && handler["args"] == json!(HOOK)
}

/// What is said about it, without changing anything.
pub fn status(places: &Places, is_admin: bool, store: &Store) -> anyhow::Result<String> {
    let turn_on = format!("Turn it on with: {APP} auto on\n");
    let Some(text) = read(places, is_admin)? else {
        return Ok(format!("Automatic receipts are off. {turn_on}"));
    };
    let settings = parse(&text, places)?;
    let program = program(places).ok();
    let state = state(&settings, program.as_deref().unwrap_or("".as_ref()));
    Ok(match state {
        State::Off => format!("Automatic receipts are off. {turn_on}"),
        _ if settings["disableAllHooks"] == true => format!(
            "Automatic receipts are on, but all hooks are turned off in {}, with \
             \"disableAllHooks\". So nothing is recorded or stopped.\n",
            tilde(&file(places), &places.roots[0])
        ),
        State::On => {
            let stops = match block::is_on(store) {
                true => format!(
                    "Commands that would hand over your computer are stopped before they run, if it can tell. \
                     Turn that\noff with: {APP} auto block off\n"
                ),
                false => format!(
                    "No command is stopped. To stop those that would hand over your computer: {APP} auto \
                     block on\n"
                ),
            };
            format!(
                "Automatic receipts are on. What Claude Code installs is recorded.\n{stops}\
                 Turn all of it off with: {APP} auto off\n"
            )
        }
        State::Outdated => format!(
            "Automatic receipts are on, but not quite as they should be. Set that right with: \
             {APP} auto on\n"
        ),
    })
}

/// Returns whether it is on now.
pub fn turn_on(yes: bool, places: &Places, is_admin: bool) -> anyhow::Result<bool> {
    if sudo::this_user().is_some() {
        bail!("this is only for you, not for the administrator. So run it again without sudo");
    }
    let (home, folder) = (&places.roots[0], &places.claude_folder);
    if !folder.is_dir() {
        bail!(
            "there is no Claude Code here, because {} doesn't exist. Other agents can use: \
             {APP} run",
            tilde(folder, home)
        );
    }
    let name = tilde(&file(places), home);
    let program = program(places)?;
    let old = read(places, is_admin)?;
    let text = old.clone().unwrap_or_else(|| "{}\n".into());
    let settings = parse(&text, places)?;
    let state = state(&settings, &program);
    if state == State::On {
        print("Automatic receipts are already on.\n")?;
        return Ok(true);
    }
    let new = with_ours(&without_ours(&text)?, &program)
        .and_then(|new| check(&text, new, Some(&program)))
        .and_then(|new| {
            // What can't be taken out again must not go in.
            check(&new, without_ours(&new)?, None)?;
            Ok(new)
        })
        .with_context(|| format!("can't edit {name}"))?;
    print(&format!(
        "Claude Code will start {APP} before and after every command. Most of them go by without \
         notice.\nIf one installs something, {APP} looks at your computer before and after it, and \
         saves a\nreceipt. That takes a few seconds each time. It never changes a command, and \
         only stops one\nif you turn that on later. Nothing leaves your computer.\n\n\
         This will add {} hooks to {name}\n\n",
        EVENTS.len()
    ))?;
    if !yes && !ask("Turn it on?")? {
        eprintln!("Nothing was changed.");
        return Ok(false);
    }
    write(old.as_deref(), &new, places, is_admin)?;
    print(&format!(
        "Done. It works in every session that you start from now on.\n\
         Turn it off with: {APP} auto off\n"
    ))?;
    if settings["disableAllHooks"] == true {
        print(
            "But all hooks are turned off there, with \"disableAllHooks\". Take that out first.\n",
        )?;
    }
    Ok(true)
}

/// Also stops some commands from now on. That needs the hooks.
pub fn turn_on_block(places: &Places, is_admin: bool, store: &Store) -> anyhow::Result<()> {
    let program = program(places)?;
    let text = read(places, is_admin)?.unwrap_or_else(|| "{}".into());
    let settings = parse(&text, places)?;
    if state(&settings, &program) != State::On {
        bail!("this needs the automatic receipts. First run: {APP} auto on");
    }
    if settings["disableAllHooks"] == true {
        bail!(
            "all hooks are turned off in {}, with \"disableAllHooks\", so this can't work. Take that out \
             first",
            tilde(&file(places), &places.roots[0])
        );
    }
    block::turn_on(store)?;
    print(&format!(
        "{}\nThis works at once, in every session that has the automatic receipts.\n\
         Turn it off with: {APP} auto block off\n",
        block::explained()
    ))
}

/// Whether there is anything of ours in the settings.
pub fn is_on(places: &Places, is_admin: bool) -> bool {
    let Ok(Some(text)) = read(places, is_admin) else {
        return false;
    };
    let settings = parse(&text, places).unwrap_or_default();
    handlers(&settings).any(|(_, handler)| is_ours(handler))
}

/// Takes exactly ours out. Returns whether there was anything.
pub fn turn_off(places: &Places, is_admin: bool, store: &Store) -> anyhow::Result<bool> {
    let had_hooks = take_out(places, is_admin)?;
    // The next time, it starts without this again.
    block::turn_off(store)?;
    Ok(had_hooks)
}

fn take_out(places: &Places, is_admin: bool) -> anyhow::Result<bool> {
    let Some(text) = read(places, is_admin)? else {
        return Ok(false);
    };
    parse(&text, places)?;
    let name = tilde(&file(places), &places.roots[0]);
    let new = without_ours(&text)
        .and_then(|new| check(&text, new, None))
        .with_context(|| format!("can't edit {name}"))?;
    if new == text {
        return Ok(false);
    }
    write(Some(&text), &new, places, is_admin)?;
    Ok(true)
}

/// What the settings should start. It has to stay where it is, and to know what a hook is: a program
/// that ends with an error for wrong use would stop every command.
fn program(places: &Places) -> anyhow::Result<PathBuf> {
    let me = std::env::current_exe()?;
    let is_me = |other: &Path| {
        let same =
            |a: &Path, b: &Path| Some(fs::canonicalize(a).ok()? == fs::canonicalize(b).ok()?);
        same(other, &me) == Some(true)
            || fs::read(other)
                .ok()
                .zip(fs::read(&me).ok())
                .is_some_and(|(a, b)| a == b)
    };
    let place = places.program();
    if place.is_file() {
        if !is_me(&place) {
            bail!(
                "another version of {APP} is set up here. Put this one in its place with: {APP} setup"
            );
        }
        return Ok(place);
    }
    // A package manager has its own place, and a new version there often gets another folder.
    match which::which(APP) {
        Ok(found) if is_me(&found) => Ok(found),
        _ => bail!("this program has to be in a place where it can stay. First run: {APP} setup"),
    }
}

/// Some editors on Windows put this at the start of a file.
const MARK: char = '\u{feff}';

fn parse(text: &str, places: &Places) -> anyhow::Result<Value> {
    let name = tilde(&file(places), &places.roots[0]);
    let settings: Value = serde_json::from_str(text.trim_start_matches(MARK))
        .with_context(|| format!("there is a mistake in {name}"))?;
    let is_fine = settings.is_object()
        && settings.get("hooks").is_none_or(|hooks| {
            let is_list = |groups: &Value| {
                let groups = groups.as_array();
                groups.is_some_and(|groups| groups.iter().all(Value::is_object))
            };
            let events = hooks.as_object();
            events.is_some_and(|events| events.values().all(is_list))
        });
    if !is_fine {
        bail!("{name} isn't written the way that Claude Code expects");
    }
    Ok(settings)
}

fn with_ours(text: &str, program: &Path) -> anyhow::Result<String> {
    let program = program
        .to_str()
        .context("its folder has a name that can't be written")?;
    let mut text = text.to_string();
    for (event, timeout) in EVENTS {
        let mut group = json!({ "hooks": [{
            "type": "command",
            "command": program,
            "args": HOOK,
            "timeout": timeout,
        }] });
        if event.contains("ToolUse") {
            group["matcher"] = json!("Bash|PowerShell");
            let doing = match event {
                "PreToolUse" => "looking at your computer first",
                _ => "looking at what changed",
            };
            group["hooks"][0]["statusMessage"] = json!(format!("{APP}: {doing}"));
        }
        let settings: Value = serde_json::from_str(text.trim_start_matches(MARK))?;
        let (to, name, value) = match (settings.get("hooks"), settings["hooks"].get(event)) {
            (None, _) => (vec![], Some("hooks"), json!({ event: [group] })),
            (_, None) => (vec![Step::Key("hooks")], Some(event), json!([group])),
            _ => (vec![Step::Key("hooks"), Step::Key(event)], None, group),
        };
        text = edit(&text, |text| json_text::add(text, &to, name, &value))?;
    }
    Ok(text)
}

fn without_ours(text: &str) -> anyhow::Result<String> {
    let mut text = text.to_string();
    loop {
        let settings: Value = serde_json::from_str(text.trim_start_matches(MARK))?;
        let Some(path) = path_to_ours(&settings) else {
            return Ok(text);
        };
        text = edit(&text, |text| json_text::remove(text, &path))?;
    }
}

/// To the first one, or to what holds nothing else.
fn path_to_ours(settings: &Value) -> Option<Vec<Step<'_>>> {
    let events = settings["hooks"].as_object()?;
    for (event, groups) in events {
        let groups = groups.as_array()?;
        for (at, group) in groups.iter().enumerate() {
            let handlers = group["hooks"].as_array().map_or(&[][..], |all| all);
            let Some(ours) = handlers.iter().position(is_ours) else {
                continue;
            };
            let mut path = vec![Step::Key("hooks")];
            if events.len() > 1 || groups.len() > 1 || handlers.len() > 1 {
                path.push(Step::Key(event));
            }
            if groups.len() > 1 || handlers.len() > 1 {
                path.push(Step::At(at));
            }
            if handlers.len() > 1 {
                path.extend([Step::Key("hooks"), Step::At(ours)]);
            }
            return Some(path);
        }
    }
    None
}

fn edit(text: &str, edit: impl Fn(&str) -> anyhow::Result<String>) -> anyhow::Result<String> {
    match text.strip_prefix(MARK) {
        Some(rest) => Ok(format!("{MARK}{}", edit(rest)?)),
        None => edit(text),
    }
}

/// Makes sure that nothing else is different, and that ours is there or not. A mistake in here would
/// cost someone all their settings.
fn check(old: &str, new: String, program: Option<&Path>) -> anyhow::Result<String> {
    let parse = |text: &str| serde_json::from_str::<Value>(text.trim_start_matches(MARK));
    let (before, after) = (parse(old)?, parse(&new)?);
    let expected = match program {
        Some(_) => State::On,
        None => State::Off,
    };
    let is_as_expected = state(&after, program.unwrap_or("".as_ref())) == expected;
    if !is_as_expected || rest(before) != rest(after) {
        bail!("its form isn't what this program knows, so nothing was changed");
    }
    Ok(new)
}

/// The settings without ours, and without what is empty then.
fn rest(mut settings: Value) -> Value {
    if let Some(events) = settings["hooks"].as_object_mut() {
        for groups in events.values_mut().filter_map(Value::as_array_mut) {
            groups.retain_mut(|group| {
                let Some(handlers) = group["hooks"].as_array_mut() else {
                    return true;
                };
                let count = handlers.len();
                handlers.retain(|handler| !is_ours(handler));
                handlers.len() == count || !handlers.is_empty()
            });
        }
        events.retain(|_, groups| groups.as_array().is_none_or(|groups| !groups.is_empty()));
    }
    let is_empty = settings["hooks"]
        .as_object()
        .is_none_or(|events| events.is_empty());
    if let (true, Some(all)) = (is_empty, settings.as_object_mut()) {
        all.remove("hooks");
    }
    settings
}

/// Nothing, if there are no settings yet.
fn read(places: &Places, is_admin: bool) -> anyhow::Result<Option<String>> {
    let file = file(places);
    let name = || format!("can't read {}", tilde(&file, &places.roots[0]));
    match read_settings(&file, places, is_admin) {
        Err(e) if e.kind() == ErrorKind::NotFound && fs::symlink_metadata(&file).is_err() => {
            Ok(None)
        }
        found => Ok(Some(
            String::from_utf8(found.with_context(name)?).with_context(name)?,
        )),
    }
}

fn write(old: Option<&str>, new: &str, places: &Places, is_admin: bool) -> anyhow::Result<()> {
    let file = file(places);
    let write = || -> anyhow::Result<()> {
        if old.is_none() {
            if is_admin && places.leads_elsewhere(&file) {
                return Err(elsewhere().into());
            }
            // Fails if there is one by now.
            return Ok(fs::File::create_new(&file)?.write_all(new.as_bytes())?);
        }
        let mut open = open_settings(&file, places, is_admin, true)?;
        let mut now = Vec::new();
        open.read_to_end(&mut now)?;
        if Some(&now[..]) != old.map(str::as_bytes) {
            bail!("it changed a moment ago. Run this again");
        }
        Ok(write_over(&mut open, new.as_bytes())?)
    };
    write().with_context(|| format!("can't write {}", tilde(&file, &places.roots[0])))
}

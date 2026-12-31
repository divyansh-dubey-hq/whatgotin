//! Recordings that someone else begins and ends: an agent whenever it installs something, or you
//! with `start` and `stop`. None of us is running between the two looks.
use crate::changes::{Snapshot, now_ms, take_within};
use crate::hook::noise;
use crate::installs::{Found, Reach};
use crate::pending::{Installing, Open, Pending, Running, Started, is_ours};
use crate::places::{APP, Places};
use crate::receipt::{Ran, Store};
use crate::run::{CommandLine, Kept, Options, look_again, random_number, save_receipt};
use crate::secrets::hide;
use crate::snapshot::list_files;
use crate::system::System;
use crate::trust;
use anyhow::{Context, bail};
use std::path::PathBuf;
use std::time::Duration;

/// A look at a large computer with a slow disk can take a while.
const PATIENCE: Duration = Duration::from_secs(90);
/// An agent that crashed never says that its commands are done. No command takes this long, also if it
/// has to wait for your permission first.
const LONG_AGO_MS: i64 = 2 * 60 * 60 * 1000;
/// Each try is a look at the whole computer, and this is asked after every command of an agent. The
/// second one is for when we were stopped during the first.
const MOST_TRIES: u8 = 2;
/// What `start` leaves, until `stop`.
const YOURS: &str = "start";

/// Something that is about to be installed.
pub struct Install {
    pub by: String,
    /// The whole command.
    pub line: String,
    pub found: Found,
    pub id: String,
    pub session: String,
    pub prompt: Option<String>,
    pub by_helper: bool,
    pub skip: Vec<PathBuf>,
    pub folder: Option<PathBuf>,
}

/// What an agent tells us later.
pub enum News {
    /// The command with this number is done, or goes on in the background.
    Done {
        id: String,
        exit_code: Option<i32>,
        in_background: bool,
        is_cut_off: bool,
    },
    /// The agent goes on, so none of these runs any more, and whether each was interrupted.
    Over {
        calls: Vec<(String, bool)>,
    },
    /// You have sent the next message.
    Prompt {
        session: String,
        prompt: Option<String>,
    },
    /// The agent has nothing more to do, except for what still runs in the background, if it knows.
    Pause {
        session: String,
        running: Option<Vec<String>>,
        helpers_run: bool,
    },
    End {
        session: String,
    },
}

/// What there is to say about it.
pub enum Told {
    Nothing,
    /// The last install of this session is done, but one of another session isn't.
    Waits,
    /// The recording is over.
    Over(Kept),
}

/// How a command begins, without passwords. Long ones are cut by the agent too.
pub fn beginning(line: &str) -> String {
    hide(&line.chars().take(500).collect::<String>())
}

/// Looks at the computer, or adds this to a recording that has begun already. Returns what became
/// of an earlier one, if that had to be closed first.
pub fn begin(
    install: Install,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<Kept> {
    let pending = Pending::lock_within(PATIENCE, store)?;
    pending.discard_if_saved(store)?;
    let mut earlier = Kept::Nothing;
    let reach = install.found.reach;
    let command = Installing {
        id: install.id.clone(),
        line: hide(&install.line),
        about: hide(&install.found.about),
        ran: Ran {
            folder: install.folder,
            scripts: install.found.scripts,
        },
    };
    let running = Running {
        id: install.id,
        session: install.session,
        prompt: install.prompt,
        since_ms: now_ms(),
        in_background: false,
        by_helper: install.by_helper,
        start: beginning(&install.line),
    };
    if pending.exists() {
        let mut started = pending.started()?;
        let open = started.open.as_mut();
        let open = open.with_context(|| {
            format!(
                "an earlier install wasn't finished being recorded, so this one isn't recorded. \
                 Finish the earlier one with: {APP} finish"
            )
        })?;
        let is_over = |old: &Running| match old.session == running.session {
            true => !old.goes_on() && old.prompt != running.prompt,
            false => is_forgotten(old),
        };
        open.cut_off(is_over);
        if open.running.is_empty() {
            let (_, before) = pending.load()?;
            earlier =
                close(&pending, started, before, places, system, store).with_context(|| {
                    format!(
                        "the receipt of an earlier one couldn't be saved. Try it again with: {APP} \
                     finish, or throw that record away with: {APP} finish --discard"
                    )
                })?;
        } else {
            open.commands.push(command);
            open.running.push(running);
            if reach > open.reach {
                // Until now nobody needed the files. This command hasn't started yet.
                open.reach = reach;
                let places = without(&open.skip, places);
                let (_, mut before) = pending.load()?;
                before.files = list_files(&places);
                pending.save_before(&before)?;
            }
            pending.save_started(&started)?;
            return Ok(Kept::Nothing);
        }
    }
    let open = Open {
        by: Some(install.by),
        skip: install.skip,
        reach,
        commands: vec![command],
        running: vec![running],
        exit_code: None,
        is_cut_off: false,
        tries: 0,
    };
    look(open, Options::default(), &pending, places, system, store)?;
    Ok(earlier)
}

/// The same for you: everything until `stop` goes into one receipt.
pub fn start(
    options: Options,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<()> {
    if let Some(name) = &options.name {
        crate::receipt::check_name(name)?;
    }
    let pending = Pending::lock(store)?;
    pending.discard_if_saved(store)?;
    if let Some(what) = pending.recorded_for() {
        bail!("{what} is being recorded already. To save its receipt: {APP} stop");
    }
    if pending.exists() {
        bail!(
            "an earlier install wasn't finished being recorded. Finish it with: {APP} finish\n\
             Or throw that record away with: {APP} finish --discard"
        );
    }
    let open = Open {
        by: None,
        skip: noise(places),
        reach: Reach::Everything,
        commands: Vec::new(),
        running: vec![Running {
            id: YOURS.into(),
            session: YOURS.into(),
            prompt: None,
            since_ms: now_ms(),
            in_background: true,
            by_helper: false,
            start: String::new(),
        }],
        exit_code: None,
        is_cut_off: false,
        tries: 0,
    };
    look(open, options, &pending, places, system, store)
}

/// Saves what changed since `start`. Nothing, if nothing did.
pub fn stop(places: &Places, system: &dyn System, store: &Store) -> anyhow::Result<Kept> {
    let pending = Pending::lock_within(PATIENCE, store)?;
    if let Some(receipt) = pending.discard_if_saved(store)? {
        return Ok(Kept::Receipt(Box::new(receipt)));
    }
    if !pending.exists() {
        bail!("nothing is being recorded. Begin with: {APP} start");
    }
    let (started, before) = pending.load()?;
    if started.open.is_none() {
        bail!("an earlier install wasn't finished being recorded. Finish it with: {APP} finish");
    }
    close(&pending, started, before, places, system, store)
}

fn look(
    open: Open,
    options: Options,
    pending: &Pending,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<()> {
    let before = take_within(open.reach, &without(&open.skip, places), system)?;
    let started = Started {
        recording: random_number(),
        // Only an older version of us reads this one.
        command: CommandLine::Shell(String::new()),
        options,
        started_ms: before.taken_ms,
        open: Some(open),
        ran: Ran::default(),
        trusted: Some(trust::mark(store)),
    };
    pending.save(&started, &before)
}

/// Takes note of it. If nothing runs any more, this looks again and saves the receipt.
pub fn tell(
    news: &News,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<Told> {
    // An agent has nothing to do with this one.
    if is_ours(store) {
        return Ok(Told::Nothing);
    }
    let pending = Pending::lock_within(PATIENCE, store)?;
    if !pending.exists() {
        return Ok(Told::Nothing);
    }
    let mut started = pending.started()?;
    let Some(open) = started.open.as_mut() else {
        return Ok(Told::Nothing);
    };
    let count = open.running.len();
    let waits = open.hear(news) && open.by.is_some();
    if !open.running.is_empty() {
        if open.running.len() < count || matches!(news, News::Done { .. }) {
            pending.save_started(&started)?;
        }
        return Ok(if waits { Told::Waits } else { Told::Nothing });
    }
    if open.commands.is_empty() && open.by.is_some() {
        pending.discard()?;
        return Ok(Told::Nothing);
    }
    if open.tries >= MOST_TRIES {
        return Ok(Told::Nothing);
    }
    open.tries += 1;
    pending.save_started(&started)?;
    let save = || {
        // We could have been stopped the last time, after it was saved.
        if pending.discard_if_saved(store)?.is_some() {
            return Ok(Kept::Nothing);
        }
        let (started, before) = pending.load()?;
        close(&pending, started, before, places, system, store)
    };
    let saved = save();
    if saved.is_err() {
        // You hear about it once. The next install tries it again, or you do.
        let _ = pending.give_up();
    }
    Ok(Told::Over(saved?))
}

impl Open {
    /// Returns whether a session is done with its installs, and only those of others are left.
    fn hear(&mut self, news: &News) -> bool {
        let mut done = None;
        match news {
            News::Done {
                id,
                exit_code,
                in_background,
                is_cut_off,
            } => {
                let Some(at) = self.running.iter().position(|running| running.id == *id) else {
                    return false;
                };
                if *in_background {
                    self.running[at].in_background = true;
                } else {
                    done = Some(self.running.remove(at).session);
                    self.exit_code = *exit_code;
                    self.is_cut_off |= is_cut_off;
                }
            }
            News::Over { calls } => {
                for (id, was_interrupted) in calls {
                    let is_it = |running: &Running| running.id == *id && !running.in_background;
                    let Some(at) = self.running.iter().position(is_it) else {
                        continue;
                    };
                    self.running.remove(at);
                    match was_interrupted {
                        true => self.is_cut_off = true,
                        // It was refused, so it never ran.
                        false => self.commands.retain(|command| command.id != *id),
                    }
                }
            }
            News::Prompt { session, prompt } => self.cut_off(|running| {
                running.session == *session && !running.goes_on() && running.prompt != *prompt
            }),
            News::Pause {
                session,
                running,
                helpers_run,
            } => {
                let is_its = |command: &Running| command.session == *session;
                if let Some(running) = running {
                    self.running.retain(|command| {
                        let is_there = running.contains(&command.start);
                        !(is_its(command) && command.in_background) || is_there
                    });
                }
                self.cut_off(|command| {
                    let has_helper = command.by_helper && *helpers_run;
                    is_its(command) && !command.in_background && !has_helper
                });
            }
            News::End { session } => self.cut_off(|running| running.session == *session),
        }
        self.cut_off(is_forgotten);
        done.is_some_and(|done| self.running.iter().all(|running| running.session != done))
    }

    /// Forgets the commands that will never say that they are done.
    fn cut_off(&mut self, is_over: impl Fn(&Running) -> bool) {
        let count = self.running.len();
        self.running.retain(|running| !is_over(running));
        self.is_cut_off |= self.running.len() < count;
    }
}

impl Running {
    /// Whether it doesn't matter to this one that you or the agent do something else.
    fn goes_on(&self) -> bool {
        self.in_background || self.by_helper
    }
}

/// Looks again and saves the receipt. Without any change there is none.
pub fn close(
    pending: &Pending,
    started: Started,
    before: Snapshot,
    places: &Places,
    system: &dyn System,
    store: &Store,
) -> anyhow::Result<Kept> {
    let open = started
        .open
        .as_ref()
        .context("this is not such a recording")?;
    let places = without(&open.skip, places);
    let (exit_code, is_whole) = (open.exit_code, !open.is_cut_off);
    // Not what was planned, but what was really looked at. Otherwise all your files would be new.
    let reach = match before.files.entries.is_empty() {
        true => Reach::Settings,
        false => Reach::Everything,
    };
    let after = look_again(&before, &places, system, reach)?;
    save_receipt(
        pending, started, before, after, exit_code, is_whole, &places, system, store,
    )
}

fn is_forgotten(running: &Running) -> bool {
    let patience = if running.in_background { 12 } else { 1 } * LONG_AGO_MS;
    running.id != YOURS && now_ms() - running.since_ms > patience
}

fn without(skip: &[PathBuf], places: &Places) -> Places {
    let mut places = places.clone();
    places.never.extend_from_slice(skip);
    places
}

//! What is kept on disk while an install is being recorded, so that a crash doesn't lose it.
use crate::changes::Snapshot;
use crate::installs::Reach;
use crate::places::APP;
use crate::receipt::{Ran, Receipt, Store};
use crate::run::{CommandLine, Options, random_number};
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, TryLockError};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// What has to survive a crash, next to the first snapshot.
#[derive(Serialize, Deserialize)]
pub struct Started {
    /// Tells this recording from any other, also later in its receipt. An unfinished record from
    /// before this existed gets a new number each time, so it is never taken for a saved one.
    #[serde(default = "random_number")]
    pub recording: u64,
    pub command: CommandLine,
    pub options: Options,
    pub started_ms: i64,
    /// Only for a recording that others begin and end.
    #[serde(default)]
    pub open: Option<Open>,
    #[serde(default)]
    pub ran: Ran,
    /// Tells whether the list of what you trust was changed since then.
    #[serde(default)]
    pub trusted: Option<String>,
}

impl Started {
    /// The commands as they go into the receipt.
    pub fn commands(&self) -> Vec<String> {
        match &self.open {
            Some(open) => open.commands.iter().map(|part| part.line.clone()).collect(),
            None => vec![self.command.text()],
        }
    }

    /// Where they ran.
    pub fn ran(&self) -> Vec<Ran> {
        match &self.open {
            Some(open) => open.commands.iter().map(|part| part.ran.clone()).collect(),
            None => vec![self.ran.clone()],
        }
    }

    /// What tells the name of the tool.
    pub fn about(&self) -> Vec<String> {
        match &self.open {
            Some(open) => open
                .commands
                .iter()
                .map(|part| part.about.clone())
                .collect(),
            None => vec![self.command.text()],
        }
    }
}

/// A recording that isn't about one command that we run ourselves. Someone else says when it begins
/// and ends, and between the two none of us is running.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Open {
    /// Who installs, such as "Claude Code". Missing if that is you.
    pub by: Option<String>,
    /// Folders that aren't looked at: the project that is worked on, and what the agent itself writes
    /// all the time.
    pub skip: Vec<PathBuf>,
    /// How much the first look covers.
    pub reach: Reach,
    /// All commands so far.
    pub commands: Vec<Installing>,
    /// Those that haven't said yet that they are done.
    pub running: Vec<Running>,
    /// Of the last one that is done, if it said so.
    pub exit_code: Option<i32>,
    /// Whether one of them never said that it is done.
    pub is_cut_off: bool,
    /// How often we have tried to save the receipt.
    #[serde(default)]
    pub tries: u8,
}

/// One command, without passwords.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Installing {
    pub id: String,
    pub line: String,
    /// Only the parts of it that install something.
    pub about: String,
    #[serde(default)]
    pub ran: Ran,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Running {
    /// The number that the agent gave it.
    pub id: String,
    pub session: String,
    /// Which of your messages it belongs to.
    pub prompt: Option<String>,
    pub since_ms: i64,
    /// Whether the agent went on without waiting for it.
    pub in_background: bool,
    /// Whether it belongs to a helper of the agent, which has turns of its own.
    pub by_helper: bool,
    /// How its text begins, without passwords.
    pub start: String,
}

/// The first snapshot, kept on disk until the receipt is saved. One recording at a time.
pub struct Pending<'a> {
    store: &'a Store,
    dir: PathBuf,
    _lock: File,
}

impl Pending<'_> {
    pub fn lock(store: &Store) -> anyhow::Result<Pending<'_>> {
        Pending::lock_within(Duration::ZERO, store)
    }

    /// Waits this long for another one of us that is busy with it.
    pub fn lock_within(patience: Duration, store: &Store) -> anyhow::Result<Pending<'_>> {
        let lock = store.hold()?.open_or_create("recording.lock")?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                // One that we run ourselves can take as long as it likes.
                Err(TryLockError::WouldBlock) if start.elapsed() < patience && !is_ours(store) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => bail!("another install is still being recorded"),
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        Ok(Pending {
            store,
            dir: store.dir.join("pending"),
            _lock: lock,
        })
    }

    pub fn exists(&self) -> bool {
        self.dir.join("before").exists()
    }

    /// Whose installs are being recorded at the moment, if someone else says when that ends.
    pub fn recorded_for(&self) -> Option<String> {
        let open = self.exists().then(|| self.started().ok()?.open)??;
        Some(open.by.map_or("what you began with `start`".into(), |by| {
            format!("an install by {by}")
        }))
    }

    pub fn save(&self, started: &Started, before: &Snapshot) -> anyhow::Result<()> {
        let folder = self.store.hold()?.folder("pending")?;
        folder.write_whole("started.json", &serde_json::to_vec(started)?)?;
        folder.write_whole("before", &before.to_bytes()?)
    }

    /// Only the first look, after more was added to it.
    pub fn save_before(&self, before: &Snapshot) -> anyhow::Result<()> {
        let folder = self.store.hold()?.folder("pending")?;
        folder.write_whole("before", &before.to_bytes()?)
    }

    /// Only what is known about the commands. The first look stays.
    pub fn save_started(&self, started: &Started) -> anyhow::Result<()> {
        let folder = self.store.hold()?.folder("pending")?;
        folder.write_whole("started.json", &serde_json::to_vec(started)?)
    }

    pub fn load(&self) -> anyhow::Result<(Started, Snapshot)> {
        if !self.exists() {
            bail!("there is no unfinished install");
        }
        let read = || -> anyhow::Result<_> {
            let started = self.started()?;
            let before = Snapshot::from_bytes(&fs::read(self.dir.join("before"))?)?;
            Ok((started, before))
        };
        read().with_context(|| {
            format!("the unfinished record is damaged. Throw it away with: {APP} finish --discard")
        })
    }

    pub fn started(&self) -> anyhow::Result<Started> {
        let text = fs::read(self.dir.join("started.json"))?;
        Ok(serde_json::from_slice(&text)?)
    }

    /// An agent's next commands leave it alone.
    pub fn give_up(&self) -> anyhow::Result<()> {
        let mut started = self.started()?;
        if let Some(open) = &mut started.open {
            open.tries = u8::MAX;
        }
        self.save_started(&started)
    }

    /// If we were stopped after saving the receipt, all that is left to do is to throw this away.
    /// Saving it again would count the same changes twice, and a removal would then also take out
    /// your own line or PATH entry that looks the same. Returns that receipt.
    pub fn discard_if_saved(&self, store: &Store) -> anyhow::Result<Option<Receipt>> {
        if !self.exists() {
            return Ok(None);
        }
        // What can't be read proves nothing, so then this still has to be finished.
        let Ok(started) = self.started() else {
            return Ok(None);
        };
        let names = store.names()?;
        let mut receipts = names.iter().filter_map(|name| store.load(name).ok());
        let saved = receipts.find(|r| r.recordings.contains(&started.recording));
        if saved.is_some() {
            self.discard()?;
        }
        Ok(saved)
    }

    pub fn discard(&self) -> anyhow::Result<()> {
        let data = self.store.hold()?;
        let folder = data.folder("pending")?;
        for name in ["before", "started.json"] {
            if folder.has(name) {
                folder.remove_file(name)?;
            }
        }
        drop(folder);
        // Fails if something else is in there, which is fine.
        let _ = data.remove_folder("pending");
        Ok(())
    }
}

/// Whether the recording on disk is about a command that one of us runs.
pub fn is_ours(store: &Store) -> bool {
    let text = fs::read(store.dir.join("pending").join("started.json"));
    let started = text
        .ok()
        .and_then(|text| serde_json::from_slice::<Started>(&text).ok());
    started.is_some_and(|started| started.open.is_none())
}

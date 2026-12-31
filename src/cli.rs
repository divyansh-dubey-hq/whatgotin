//! The command line.
use crate::advice;
use crate::auto;
use crate::block;
use crate::changes::now_ms;
use crate::control::{self, Sign};
use crate::hook;
use crate::open;
use crate::owns;
use crate::places::{APP, Places, same_path};
use crate::receipt::{Receipt, Store};
use crate::removal;
use crate::report::{self, print};
use crate::run::{self, Kept, Options};
use crate::secrets::{hide, without_passwords};
use crate::setup::{Around, set_up};
use crate::system::this_computer;
use crate::trust::{self, Trusted};
use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use std::io::{IsTerminal, Read, stdin, stdout};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = APP, version, about = "See what an install did to your computer, and reverse it.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run an install and save a receipt of what it changed
    #[command(
        after_help = "Put quotes around commands that contain | or &&:\n  run \"curl -fsSL https://example.com/install.sh | sh\""
    )]
    Run {
        /// Name for the receipt
        #[arg(long)]
        name: Option<String>,
        /// Add the changes to a receipt you already have
        #[arg(long, value_name = "NAME", conflicts_with = "name")]
        add_to: Option<String>,
        /// Wait for you to press Enter before looking at what changed
        #[arg(long)]
        wait: bool,
        /// Shell for quoted commands [default: PowerShell on Windows, $SHELL elsewhere]
        #[arg(long)]
        shell: Option<String>,
        /// Print the receipt as JSON, for scripts
        #[arg(long)]
        json: bool,
        /// The install command
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// Record everything until `stop`, if more than one command belongs together
    Start {
        /// Name for the receipt
        #[arg(long)]
        name: Option<String>,
    },
    /// Save a receipt of everything that changed since `start`
    Stop,
    /// Record what an AI agent installs, without being asked. Works with Claude Code
    Auto {
        #[command(subcommand)]
        what: Option<Auto>,
    },
    /// Save the receipt of an install that was cut off, for example by a restart
    Finish {
        /// Throw the unfinished record away instead. Nothing that was installed is removed
        #[arg(long)]
        discard: bool,
    },
    /// Reverse an install. Shows what will happen and asks first
    Remove {
        name: String,
        /// Don't ask. Anything that may be yours is still kept. With admin rights, this only works
        /// for things that are only yours
        #[arg(long, short)]
        yes: bool,
    },
    /// Delete the records and backups of installs you have removed. They can hold old passwords
    Forget {
        /// Only the records of this install. Without a name, all of them
        name: Option<String>,
        /// Don't ask
        #[arg(long, short)]
        yes: bool,
    },
    /// Say which install a file or folder came from
    Owns {
        path: PathBuf,
        /// Print as JSON, for scripts
        #[arg(long)]
        json: bool,
    },
    /// List your receipts
    List {
        /// Print as JSON, for scripts
        #[arg(long)]
        json: bool,
    },
    /// Show what an install added and changed
    Show {
        name: String,
        /// List every file
        #[arg(long)]
        full: bool,
        /// Print it for an issue or a chat, without your user name
        #[arg(long, conflicts_with_all = ["full", "json"])]
        markdown: bool,
        /// Print as JSON, for scripts
        #[arg(long, conflicts_with = "full")]
        json: bool,
    },
    /// Look for signs that something could take control of this computer. Changes nothing. Returns 1 if
    /// there are signs, and 2 if there are none but it couldn't look at everything
    Check {
        /// Also list what starts by itself, as far as we know it, and who has signed it
        #[arg(long)]
        full: bool,
        /// Print as JSON, for scripts
        #[arg(long, conflicts_with = "full")]
        json: bool,
    },
    /// Don't show a sign again that you know. Asks first, in a terminal. Without a name, list what you
    /// trust
    Trust {
        /// Such as `anydesk`, or the name of a receipt
        name: Option<String>,
        /// Show it again from now on
        #[arg(long, requires = "name")]
        undo: bool,
    },
    /// Put this program in its place, so that every terminal finds it. Shows what will happen and asks
    /// first. To take it away again: `remove whatgotin`
    Setup {
        /// Don't ask
        #[arg(long, short)]
        yes: bool,
    },
    /// What agents start before and after their commands
    #[command(hide = true)]
    Hook {
        #[command(subcommand)]
        agent: Agent,
    },
    /// Time each step of a recording on this computer. Changes nothing, and prints counts only
    #[command(hide = true)]
    DebugList,
}

#[derive(Subcommand)]
enum Auto {
    /// Add hooks to the settings of Claude Code. Shows what will happen and asks first
    On {
        /// Don't ask
        #[arg(long, short)]
        yes: bool,
    },
    /// Take the hooks out again
    Off,
    /// Stop a command before it runs, if it would hand over your computer. Off unless you turn it on
    Block {
        #[command(subcommand)]
        what: Switch,
    },
}

#[derive(Subcommand)]
enum Switch {
    /// Stop commands on a few clear signs, such as one that turns off the firewall
    On,
    /// Stop no commands. Asks first, in a terminal
    Off,
}

#[derive(Subcommand)]
enum Agent {
    Claude,
}

pub fn main() -> ExitCode {
    let someone_is_here = stdin().is_terminal() && stdout().is_terminal();
    let arguments = std::env::args_os().len() - 1;
    let is_clicked = is_double_click(arguments, someone_is_here, programs_in_this_window());
    let cli = match is_clicked {
        true => Cli {
            command: Command::Setup { yes: false },
        },
        false => match Cli::try_parse() {
            Ok(cli) => cli,
            Err(error) => {
                let _ = error.print();
                // Not 2, as is usual. For an agent that starts us as a hook, that means: don't let
                // this command run. For `check`, 1 would mean that it has found something.
                let is_check = std::env::args_os()
                    .nth(1)
                    .is_some_and(|word| word == "check");
                let code = if is_check { 2 } else { 1 };
                return ExitCode::from(if error.use_stderr() { code } else { 0 });
            }
        },
    };
    let code = run(cli).unwrap_or_else(|error| {
        eprintln!("{APP}: {}", report::error(&error));
        ExitCode::FAILURE
    });
    if is_clicked {
        eprint!("\nPress Enter to close this window. ");
        let _ = stdin().read_line(&mut String::new());
    }
    code
}

/// Windows makes a new window for a double-click, and closes it as soon as we are done. In a terminal,
/// at least the shell is in the window too.
fn is_double_click(arguments: usize, someone_is_here: bool, programs_in_window: u32) -> bool {
    arguments == 0 && someone_is_here && programs_in_window == 1
}

/// Zero, if there is no window or no telling.
fn programs_in_this_window() -> u32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::GetConsoleProcessList;
        let mut ids = [0; 2];
        // SAFETY: the list has as much space as we say. If it is too little, only the number comes.
        unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) }
    }
    #[cfg(not(windows))]
    0
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let places = Places::for_this_computer()?;
    let store = Store {
        dir: places.data_dir.clone(),
    };
    let home = &places.roots[0];
    let says_it_itself = matches!(
        cli.command,
        Command::Run { .. }
            | Command::Start { .. }
            | Command::Stop
            | Command::Finish { .. }
            | Command::Setup { .. }
            | Command::Hook { .. }
    );
    if !says_it_itself && let Some(what) = run::unfinished(&store) {
        eprintln!("{APP}: {what}");
    }
    match cli.command {
        Command::Run {
            name,
            add_to,
            wait,
            shell,
            json,
            command,
        } => {
            let options = Options {
                name,
                add_to,
                wait,
                shell,
                json,
            };
            let system = this_computer();
            let receipt = run::record(run::parse(&command), options, &places, &*system, &store)?;
            let shown = trust::quiet(&receipt, &store);
            if json {
                print(&report::json(&without_passwords(&receipt))?)?;
                eprint!("{}", report::warning(&shown, home));
            } else {
                // Not stdout, which may be piped into another program along with the installer's.
                eprint!("\n{}", report::summary(&shown, home));
            }
            // The full number, as Windows installers use codes above 255.
            std::process::exit(receipt.exit_code.unwrap_or(1));
        }
        Command::Start { name } => {
            eprintln!("{APP}: looking at your computer...");
            let options = Options {
                name,
                ..Options::default()
            };
            open::start(options, &places, &*this_computer(), &store)?;
            print(&format!(
                "Everything that changes from now on is recorded. When you are done: {APP} stop\n"
            ))?;
        }
        Command::Stop => {
            eprintln!("{APP}: looking at what changed...");
            match open::stop(&places, &*this_computer(), &store)? {
                Kept::Receipt(receipt) => {
                    eprintln!();
                    print(&report::summary(&trust::quiet(&receipt, &store), home))?;
                }
                Kept::Nothing => print("Nothing changed, so there is no receipt.\n")?,
                Kept::Unclear(new, starts) => print(&report::unclear(&new, &starts, home))?,
            }
        }
        Command::Auto { what } => {
            let is_admin = this_computer().is_admin();
            match what {
                None => print(&auto::status(&places, is_admin, &store)?)?,
                Some(Auto::On { yes }) => {
                    if !auto::turn_on(yes, &places, is_admin)? {
                        return Ok(ExitCode::FAILURE);
                    }
                }
                Some(Auto::Off) => {
                    if !block::may_turn_off(&store)? {
                        return Ok(ExitCode::FAILURE);
                    }
                    print(match auto::turn_off(&places, is_admin, &store)? {
                        true => "Automatic receipts are off now. The ones you have stay.\n",
                        false => "Automatic receipts are already off.\n",
                    })?;
                }
                Some(Auto::Block { what: Switch::On }) => {
                    auto::turn_on_block(&places, is_admin, &store)?;
                }
                Some(Auto::Block { what: Switch::Off }) => {
                    if !block::may_turn_off(&store)? {
                        return Ok(ExitCode::FAILURE);
                    }
                    print(match block::turn_off(&store)? {
                        true => "No command is stopped any more. Installs are still recorded.\n",
                        false => "No command is stopped. That was off already.\n",
                    })?;
                }
            }
        }
        Command::Hook {
            agent: Agent::Claude,
        } => {
            if stdin().is_terminal() {
                bail!("only Claude Code starts this. To turn it on: {APP} auto on");
            }
            let mut text = Vec::new();
            stdin().read_to_end(&mut text)?;
            let text = String::from_utf8_lossy(&text);
            if let Some(answer) = hook::claude(&text, &places, this_computer, &store) {
                print(&format!("{answer}\n"))?;
            }
        }
        Command::Finish { discard: true } => {
            run::discard(&store)?;
            print("Thrown away. Nothing that was installed has been removed.\n")?;
        }
        Command::Finish { discard: false } => {
            let receipt = run::finish(&places, &*this_computer(), &store)?;
            eprintln!();
            print(&report::summary(&trust::quiet(&receipt, &store), home))?;
        }
        Command::Remove { name, yes } => {
            let (mut system, trash) = (this_computer(), removal::this_trash());
            if !removal::remove(&name, yes, &places, &mut *system, &*trash, &store)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Forget { name, yes } => return forget(name.as_deref(), yes, &store),
        Command::Owns { path, json } => return owns(&path, json, &store, &places),
        Command::List { json } => list(&store, json)?,
        Command::Show {
            name,
            full,
            markdown,
            json,
        } => {
            let receipt = without_passwords(&store.load(&name)?);
            if json {
                print(&report::json(&receipt)?)?;
                return Ok(ExitCode::SUCCESS);
            }
            let receipt = trust::quiet(&receipt, &store);
            print(&if markdown {
                report::markdown(&receipt, home)
            } else if full {
                report::full(&receipt, home)
            } else {
                report::summary(&receipt, home)
            })?;
        }
        Command::Check { full, json } => return Ok(check(full, json, &places, &store)),
        Command::Trust { name: None, .. } => {
            print(&trust::list(&Trusted::load(&store)?, home))?;
        }
        Command::Trust {
            name: Some(name),
            undo: true,
        } => trust::undo(&name, home, &store)?,
        Command::Trust {
            name: Some(name),
            undo: false,
        } => {
            if !trust::trust(&name, &places, &*this_computer(), &store)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Setup { yes } => {
            let program = std::env::current_exe().and_then(std::fs::read);
            let program = program.context("can't read this program")?;
            let mut system = this_computer();
            let around = Around::here();
            if !set_up(&program, yes, &around, &places, &mut *system, &store)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::DebugList => {
            print(&crate::run::time_each_step(&places, &*this_computer())?)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Returns 1 if there is something to look at, and 2 if we found nothing but couldn't look at everything.
fn check(full: bool, json: bool, places: &Places, store: &Store) -> ExitCode {
    let home = &places.roots[0];
    let trusted = Trusted::load(store).unwrap_or_else(|error| {
        eprintln!("{APP}: {}", report::error(&error));
        Trusted::default()
    });
    eprintln!("{APP}: looking at your computer...");
    let found = control::check(places, &*this_computer(), &|sign| trusted.covers(sign));
    let shown = found.and_then(|(look, known)| {
        let (signs, scripts): (Vec<&Sign>, Vec<&Sign>) = look
            .signs
            .iter()
            .partition(|sign| sign.could_take_control());
        print(&match json {
            true => report::json(&serde_json::json!({
                "signs": signs,
                "scripts": scripts,
                "trusted": known.len(),
                "looked_at": look.starts.len(),
                "unclear": look.unclear(),
                "not_looked_at": advice::not_seen(&look, home),
            }))?,
            false => advice::check(&look, known.len(), home, full),
        })?;
        // No news is only good news if we could look.
        Ok(match signs.is_empty() {
            true if look.is_whole() => 0,
            true => 2,
            false => 1,
        })
    });
    match shown {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{APP}: {}", report::error(&error));
            ExitCode::from(2)
        }
    }
}

/// Every receipt, oldest first. Says so if one can't be read.
fn receipts(store: &Store) -> anyhow::Result<Vec<Receipt>> {
    let mut receipts: Vec<Receipt> = Vec::new();
    for name in store.names()? {
        match store.load(&name) {
            Ok(receipt) => receipts.push(receipt),
            Err(error) => eprintln!("{APP}: {}", report::error(&error)),
        }
    }
    receipts.sort_by_key(|r| r.started_ms);
    Ok(receipts)
}

fn forget(name: Option<&str>, yes: bool, store: &Store) -> anyhow::Result<ExitCode> {
    store.check_may_delete()?;
    let found = store.removed(name)?;
    if let Some(name) = name
        && found.is_empty()
    {
        store.load(name)?;
        bail!(
            "\"{name}\" hasn't been removed yet, so its record is still needed. Remove it with: {APP} remove {name}"
        );
    }
    if found.is_empty() {
        print("There are no records of removed installs, so there is nothing to delete.\n")?;
        return Ok(ExitCode::SUCCESS);
    }
    print(&report::records(&found))?;
    if !yes && !removal::ask("Delete them? This can't be undone.")? {
        eprintln!("Nothing was deleted.");
        return Ok(ExitCode::FAILURE);
    }
    for record in found.values().flatten() {
        store.delete(record)?;
    }
    print("Deleted.\n")?;
    Ok(ExitCode::SUCCESS)
}

fn owns(path: &Path, json: bool, store: &Store, places: &Places) -> anyhow::Result<ExitCode> {
    let path = owns::whole_path(path, &places.roots[0]);
    let receipts = receipts(store)?;
    let owners = owns::owners(&path, &receipts);
    let how = |r: &Receipt| owns::how(&path, r).map_or("", |how| how.text());
    if json {
        let row = |r: &&Receipt| serde_json::json!({ "name": r.name, "how": how(r) });
        let rows: Vec<_> = owners.iter().map(row).collect();
        let all = serde_json::json!({ "path": path, "receipts": rows });
        print(&report::json(&all)?)?;
    } else if owners.is_empty() {
        print("No receipt mentions this.\n")?;
    } else {
        for r in &owners {
            let when = report::ago(r.started_ms, now_ms());
            let name = report::clean(&r.name);
            print(&format!("  {name}  {}, {when}\n", how(r)))?;
            let edits = r.changes.settings.iter();
            for edit in edits.filter(|edit| same_path(&edit.path, &path)) {
                for line in report::lines_of(edit) {
                    print(&format!("    {line}\n"))?;
                }
            }
        }
    }
    Ok(if owners.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn list(store: &Store, json: bool) -> anyhow::Result<()> {
    let receipts = receipts(store)?;
    if !json {
        return print(&report::list(&receipts, now_ms()));
    }
    let row = |r: &Receipt| {
        serde_json::json!({
            "name": r.name,
            "by": r.by,
            "commands": r.commands.iter().map(|c| hide(c)).collect::<Vec<_>>(),
            "started_ms": r.started_ms,
            "finished_ms": r.finished_ms,
            "exit_code": r.exit_code,
            "complete": r.complete,
            "bytes": report::total_bytes(r),
        })
    };
    let rows: Vec<_> = receipts.iter().map(row).collect();
    print(&report::json(&rows)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_double_click_starts_the_setup() {
        assert!(is_double_click(0, true, 1));
        // With a command, in a script, in a terminal, or if there is no telling.
        assert!(!is_double_click(1, true, 1));
        assert!(!is_double_click(0, false, 1));
        assert!(!is_double_click(0, true, 2));
        assert!(!is_double_click(0, true, 0));
    }
}

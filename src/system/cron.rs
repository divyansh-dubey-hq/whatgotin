//! Jobs that cron runs at set times, on macOS and Linux. Each user has a table with one line for each
//! job, and only the `crontab` command may open it.
use super::{ItemKind, SystemItem};

/// What comes before the line of a job in its name.
const YOURS: &str = "cron ";
const OF_ROOT: &str = "root's cron ";

/// The jobs in a table. Notes and settings in it aren't jobs.
pub fn jobs(table: &str, is_of_root: bool) -> Vec<SystemItem> {
    let start = if is_of_root { OF_ROOT } else { YOURS };
    let job = |line: &str| {
        Some(SystemItem {
            kind: ItemKind::ScheduledTask,
            id: format!("{start}{line}"),
            value: command(line)?.to_string(),
        })
    };
    table.lines().filter_map(job).collect()
}

/// What a line runs: all that comes after `@daily`, or after five numbers or stars.
fn command(line: &str) -> Option<&str> {
    let mut rest = line.trim();
    let count = match rest.chars().next()? {
        '@' => 1,
        c if c.is_ascii_digit() || c == '*' => 5,
        _ => return None,
    };
    for _ in 0..count {
        rest = rest.split_once(char::is_whitespace)?.1.trim_start();
    }
    (!rest.is_empty()).then_some(rest)
}

/// The line of a job, and whether it is in the table of the administrator.
pub fn line_of(id: &str) -> Option<(&str, bool)> {
    let of_root = id.strip_prefix(OF_ROOT).map(|line| (line, true));
    of_root.or_else(|| Some((id.strip_prefix(YOURS)?, false)))
}

/// The table without this job, and otherwise exactly as it was. Takes the last one, because installs
/// add to what was there.
pub fn without(table: &str, line: &str) -> Option<String> {
    let mut lines: Vec<&str> = table.split_inclusive('\n').collect();
    let is_it = |other: &&str| other.trim_end_matches(['\n', '\r']) == line;
    lines.remove(lines.iter().rposition(is_it)?);
    Some(lines.concat())
}

#[cfg(unix)]
pub use real::{read, remove};

#[cfg(unix)]
mod real {
    use super::super::{ItemKind, SystemItem, SystemState, run, sudo, system_program, unix};
    use super::{jobs, line_of, without};
    use anyhow::{Context, bail};
    use std::fs::File;
    use std::io::{ErrorKind, Seek, Write};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// Whose table it is: nobody else can be named without admin rights.
    fn crontab(user: Option<&str>) -> Command {
        let mut command = Command::new(system_program("crontab"));
        command.env("LC_ALL", "C").stdin(Stdio::null());
        if let Some(user) = user {
            command.args(["-u", user]);
        }
        command
    }

    /// With `sudo`, that is the user who typed it. The administrator has a table too.
    fn user_of(is_of_root: bool) -> Option<String> {
        let user = sudo::this_user().filter(|_| unix::is_admin() && !is_of_root);
        user.map(|user| user.name)
    }

    /// A new file that only you can read. Never one that is there already, or behind a link.
    fn own_file(path: &Path) -> std::io::Result<File> {
        let mut options = File::options();
        options.read(true).write(true).create_new(true).mode(0o600);
        options.open(path)
    }

    /// Nothing if there is no table, or no cron.
    fn table(user: Option<&str>) -> anyhow::Result<String> {
        let done = match crontab(user).arg("-l").output() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(String::new()),
            done => done?,
        };
        if done.status.success() {
            return Ok(String::from_utf8(done.stdout)?);
        }
        let said = String::from_utf8_lossy(&done.stderr);
        match said.contains("no crontab for") || said.contains("No such file") {
            true => Ok(String::new()),
            false => bail!("crontab said: {}", said.trim()),
        }
    }

    pub fn read(state: &mut SystemState) {
        let is_admin = unix::is_admin();
        let mut tables = Vec::new();
        if !is_admin || sudo::this_user().is_some() {
            tables.push(false);
        }
        if is_admin {
            tables.push(true);
        }
        for is_of_root in tables {
            match table(user_of(is_of_root).as_deref()) {
                Ok(text) => state.items.extend(jobs(&text, is_of_root)),
                Err(_) => drop(state.unread.insert(ItemKind::ScheduledTask)),
            }
        }
    }

    pub fn remove(job: &SystemItem, backup_dir: &Path) -> anyhow::Result<()> {
        let (line, is_of_root) = line_of(&job.id).context("this isn't a job of cron")?;
        let user = user_of(is_of_root);
        let old = table(user.as_deref())?;
        let new = without(&old, line).context("it isn't there anymore")?;
        std::fs::create_dir_all(backup_dir)?;
        let name = if is_of_root {
            "crontab-root"
        } else {
            "crontab"
        };
        // The first one is how it was before the removal.
        match own_file(&backup_dir.join(name)) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            file => file?.write_all(old.as_bytes())?,
        }
        if new.trim().is_empty() {
            return match &user {
                Some(user) => run("crontab", &["-u", user, "-r"]),
                None => run("crontab", &["-r"]),
            };
        }
        // All of it has to be there before `crontab` starts. If we were stopped while it reads from
        // us, it would take what it has for the whole table.
        let path = backup_dir.join("crontab.new");
        let _ = std::fs::remove_file(&path);
        let mut file = own_file(&path)?;
        std::fs::remove_file(&path)?;
        file.write_all(new.as_bytes())?;
        file.rewind()?;
        let done = crontab(user.as_deref()).arg("-").stdin(file).output()?;
        if !done.status.success() {
            let said = String::from_utf8_lossy(&done.stderr);
            bail!("crontab said: {}", said.trim());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "# my jobs\nMAILTO=me\n\n0 3 * * *  /home/me/.acme.sh/acme.sh --cron\n\
                         @reboot /opt/demo/run\n*/5 * * * * mine\n5 4 * *\n@daily\n";

    #[test]
    fn each_job_is_an_item_with_its_command() {
        let found = jobs(TABLE, false);
        let found: Vec<_> = found
            .iter()
            .map(|job| (&job.id[..], &job.value[..]))
            .collect();
        let expected = [
            (
                "cron 0 3 * * *  /home/me/.acme.sh/acme.sh --cron",
                "/home/me/.acme.sh/acme.sh --cron",
            ),
            ("cron @reboot /opt/demo/run", "/opt/demo/run"),
            ("cron */5 * * * * mine", "mine"),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn a_job_of_the_administrator_is_another_one() {
        let (yours, of_root) = (&jobs(TABLE, false)[1], &jobs(TABLE, true)[1]);
        let line = "@reboot /opt/demo/run";
        assert_eq!(line_of(&yours.id), Some((line, false)));
        assert_eq!(line_of(&of_root.id), Some((line, true)));
        assert!(!yours.needs_admin() && of_root.needs_admin());
        assert_eq!(line_of(r"\DemoUpdate"), None);
    }

    #[test]
    fn only_that_line_goes() {
        let new = without(TABLE, "@reboot /opt/demo/run").unwrap();
        assert_eq!(new, TABLE.replace("@reboot /opt/demo/run\n", ""));
        assert_eq!(without(TABLE, "@reboot /opt/demo"), None);
        assert_eq!(without("a\nb\na", "a").unwrap(), "a\nb\n");
    }

    #[test]
    #[cfg(unix)]
    #[ignore = "changes the real table of cron, so it only runs on GitHub"]
    fn a_real_job_goes_and_the_others_stay() {
        crate::test_support::only_on_github();
        use super::super::{SystemState, run};
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("table");
        let mine = "# mine\n0 0 1 1 * true\n";
        std::fs::write(&file, format!("{mine}0 0 2 1 * /opt/engine-test/x\n")).unwrap();
        run("crontab", &[file.to_str().unwrap()]).unwrap();
        let found = || {
            let mut state = SystemState::default();
            read(&mut state);
            assert!(state.unread.is_empty());
            state.items
        };
        let all = found();
        assert_eq!(all.len(), 2, "{all:?}");
        for job in &all {
            remove(job, folder.path()).unwrap();
            assert!(!found().contains(job));
        }
        // The last one took the table with it, and that is not a problem.
        assert!(found().is_empty());
        let saved = std::fs::read_to_string(folder.path().join("crontab")).unwrap();
        assert!(saved.contains(mine) && saved.contains("engine-test"));
    }
}

//! Whose things are changed when someone uses `sudo`.
use anyhow::{Context, bail};
use std::path::Path;

/// Someone who typed `sudo`.
#[derive(Debug, PartialEq)]
pub struct User {
    pub name: String,
    pub id: u32,
}

/// `sudo` says who that was in two variables. Nobody, if it was the administrator, or if we got the
/// admin rights in another way.
fn user(name: Option<String>, id: Option<String>) -> Option<User> {
    let name = name.filter(|name| {
        let is_odd = |c: char| c.is_whitespace() || c.is_control();
        // With a `#` in front, `sudo` takes it for a number.
        !name.is_empty()
            && name != "root"
            && !name.starts_with(['-', '#'])
            && !name.contains(is_odd)
    })?;
    let id = id?.parse().ok().filter(|id| *id != 0)?;
    Some(User { name, id })
}

pub fn this_user() -> Option<User> {
    user(
        std::env::var("SUDO_USER").ok(),
        std::env::var("SUDO_UID").ok(),
    )
}

/// The user whose service has to be stopped, given who has the home folder. Nobody if it is our own.
pub fn other_user(is_admin: bool, owner: u32, user: Option<User>) -> anyhow::Result<Option<User>> {
    if !is_admin || owner == 0 {
        return Ok(None);
    }
    match user.filter(|user| user.id == owner) {
        Some(user) => Ok(Some(user)),
        None => bail!("there is no telling which user it belongs to. {WITHOUT}"),
    }
}

const WITHOUT: &str = "So it stays for now. Run this removal once more without sudo";

/// Stops a service of another user with this command. An administrator can't do it directly, because
/// every user has services of their own.
pub fn stop_as(user: &User, command: &[&str]) -> anyhow::Result<()> {
    super::run(command[0], &command[1..])
        .with_context(|| format!("can't stop it as {}. {WITHOUT}", user.name))
}

/// The command for a removal that needs admin rights. `sudo` forgets where the user keeps things.
pub fn command(program: &Path, name: &str, data_home: Option<&Path>) -> String {
    let quoted = |path: &Path| format!("'{}'", path.display().to_string().replace('\'', r"'\''"));
    let data_home = data_home.map_or(String::new(), |folder| {
        format!("XDG_DATA_HOME={} ", quoted(folder))
    });
    let program = quoted(program);
    format!("sudo env \"HOME=$HOME\" {data_home}{program} remove {name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> Option<User> {
        user(Some("me".into()), Some("501".into()))
    }

    #[test]
    fn only_a_normal_user_counts_as_the_one_who_typed_sudo() {
        let found = me().unwrap();
        assert_eq!((found.name.as_str(), found.id), ("me", 501));
        for (name, id) in [
            ("", "501"),
            ("root", "0"),
            ("root", "501"),
            ("admin", "0"),
            ("me", ""),
            ("me", "-1"),
            ("#0", "501"),
            ("-u", "501"),
            ("me -u root", "501"),
        ] {
            let found = user(Some(name.into()), Some(id.into()));
            assert_eq!(found, None, "{name} {id}");
        }
        assert_eq!(user(None, None), None);
        assert_eq!(user(None, Some("501".into())), None);
        assert_eq!(user(Some("me".into()), None), None);
    }

    #[test]
    fn a_service_is_stopped_as_the_user_whose_home_folder_it_is_in() {
        assert_eq!(other_user(false, 501, None).unwrap(), None);
        // The administrator's own.
        assert_eq!(other_user(true, 0, me()).unwrap(), None);
        assert_eq!(other_user(true, 501, me()).unwrap(), me());
        for user in [me(), None] {
            let error = other_user(true, 502, user).unwrap_err().to_string();
            assert!(error.contains("once more without sudo"), "{error}");
        }
    }

    #[test]
    fn the_command_with_sudo_can_be_copied_as_it_is() {
        let command = |program: &str, data: Option<&str>| {
            super::command(program.as_ref(), "demo", data.map(Path::new))
        };
        assert_eq!(
            command("/opt/my tools/whatgotin", None),
            "sudo env \"HOME=$HOME\" '/opt/my tools/whatgotin' remove demo"
        );
        assert_eq!(
            command("/bin/whatgotin", Some("/home/me/it's $(mine)")),
            "sudo env \"HOME=$HOME\" XDG_DATA_HOME='/home/me/it'\\''s $(mine)' '/bin/whatgotin' \
             remove demo"
        );
    }
}

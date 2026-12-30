//! Who can sign in on this computer.
use super::{ItemKind, SystemItem};

pub const ADMINISTRATOR: &str = "administrator";

/// The accounts in `/etc/passwd`, and in what `dscacheutil -q user` says on macOS. Most belong to
/// services, and nobody can sign in with those. People get numbers from `first` on. One with a lower
/// number only counts if it has the rights of an administrator.
#[allow(dead_code)]
pub fn in_list(text: &str, admins: &[&str], first: u32) -> Vec<SystemItem> {
    let mut all = Vec::new();
    let mut add = |name: &str, number: &str, shell: &str| {
        let number = number.trim().parse::<u32>().unwrap_or(1);
        let is_admin = number == 0 || admins.contains(&name.trim());
        let is_person = number >= first && number != 65534;
        let shell = shell.trim().rsplit('/').next().unwrap_or_default();
        if (is_person || is_admin) && !["false", "nologin", "sync"].contains(&shell) {
            all.push(account(name.trim(), is_admin));
        }
    };
    for block in text.split("\n\n") {
        let value = |start: &str| block.lines().find_map(|line| line.strip_prefix(start));
        if let (Some(name), Some(number)) = (value("name: "), value("uid: ")) {
            add(name, number, value("shell: ").unwrap_or_default());
        }
    }
    for line in text.lines() {
        if let [name, _, number, _, _, _, shell] = line.split(':').collect::<Vec<_>>()[..] {
            add(name, number, shell);
        }
    }
    all
}

/// The members of these groups in `/etc/group`.
#[allow(dead_code)]
pub fn members<'a>(text: &'a str, groups: &[&str]) -> Vec<&'a str> {
    let lines = text.lines().filter_map(|line| {
        let (group, rest) = line.split_once(':')?;
        let (_, members) = rest.rsplit_once(':')?;
        groups.contains(&group).then_some(members)
    });
    lines.flat_map(|members| members.split(',')).collect()
}

pub fn account(name: &str, is_admin: bool) -> SystemItem {
    SystemItem {
        kind: ItemKind::Account,
        id: name.into(),
        value: if is_admin { ADMINISTRATOR } else { "" }.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_people_can_sign_in() {
        let linux = "root:x:0:0:root:/root:/bin/bash\n\
                     daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n\
                     postgres:x:114:120:PostgreSQL,,,:/var/lib/postgresql:/bin/bash\n\
                     nobody:x:65534:65534:nobody:/nonexistent:/bin/sh\n\
                     me:x:1000:1000:Me,,,:/home/me:/usr/bin/zsh\n\
                     robot:x:1001:1001::/home/robot:/bin/false\n\
                     guest:x:1002:1002::/home/guest:/bin/sh\n\
                     broken\n";
        let groups = "sudo:x:27:me,other\nusers:x:100:guest\nwheel:x:10:\n";
        let admins = members(groups, &["sudo", "wheel"]);
        let expected = [
            account("root", true),
            account("me", true),
            account("guest", false),
        ];
        assert_eq!(in_list(linux, &admins, 1000), expected);
        // It hides among the services, but may do everything.
        let hidden = "helper:x:120:130::/var/helper:/bin/bash\n";
        assert_eq!(in_list(hidden, &[], 1000), []);
        assert_eq!(
            in_list(hidden, &["helper"], 1000),
            [account("helper", true)]
        );

        let mac = "name: root\npassword: *\nuid: 0\ngid: 0\ndir: /var/root\nshell: /bin/sh\n\
                   gecos: System Administrator\n\n\
                   name: _spotlight\npassword: *\nuid: 89\ngid: 89\ndir: /var/empty\n\
                   shell: /usr/bin/false\ngecos: Spotlight\n\n\
                   name: me\npassword: ********\nuid: 501\ngid: 20\ndir: /Users/me\n\
                   shell: /bin/zsh\ngecos: Me\n\n";
        let expected = [account("root", true), account("me", true)];
        assert_eq!(in_list(mac, &["root", "me"], 500), expected);
    }
}

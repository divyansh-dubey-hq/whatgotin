//! Who can sign in on this computer.
use super::{ItemKind, SystemItem};

pub const ADMINISTRATOR: &str = "administrator";

/// Who has the rights of an administrator: by name, or because the number of such a group is the main one of
/// the account.
#[derive(Debug, Default)]
pub struct Admins<'a> {
    pub names: Vec<&'a str>,
    pub groups: Vec<&'a str>,
}

/// The accounts in `/etc/passwd`, and in what `dscacheutil -q user` says on macOS. Most belong to
/// services, and nobody can sign in with those. People get numbers from `first` on. One with a lower
/// number only counts if it has the rights of an administrator.
#[allow(dead_code)]
pub fn in_list(text: &str, admins: &Admins, first: u32) -> Vec<SystemItem> {
    let mut all = Vec::new();
    let mut add = |name: &str, number: &str, group: &str, shell: &str| {
        let number = number.trim().parse::<u32>().unwrap_or(1);
        let is_admin = number == 0
            || admins.names.contains(&name.trim())
            || admins.groups.contains(&group.trim());
        let is_person = number >= first && number != 65534;
        if (is_person || is_admin) && !lets_nobody_in(shell.trim()) {
            all.push(account(name.trim(), is_admin));
        }
    };
    for block in text.split("\n\n") {
        let value = |start: &str| block.lines().find_map(|line| line.strip_prefix(start));
        if let (Some(name), Some(number)) = (value("name: "), value("uid: ")) {
            let [group, shell] = ["gid: ", "shell: "].map(|start| value(start).unwrap_or_default());
            add(name, number, group, shell);
        }
    }
    for line in text.lines() {
        if let [name, _, number, group, _, _, shell] = line.split(':').collect::<Vec<_>>()[..] {
            add(name, number, group, shell);
        }
    }
    all
}

/// These end at once. Another program with such a name could do anything.
fn lets_nobody_in(shell: &str) -> bool {
    const FOLDERS: [&str; 5] = [
        "/bin",
        "/sbin",
        "/usr/bin",
        "/usr/sbin",
        "/run/current-system/sw/bin",
    ];
    let (folder, name) = shell.rsplit_once('/').unwrap_or_default();
    FOLDERS.contains(&folder) && ["false", "nologin", "sync"].contains(&name)
}

/// The members and the numbers of these groups in `/etc/group`.
#[allow(dead_code)]
pub fn admins<'a>(text: &'a str, groups: &[&str]) -> Admins<'a> {
    let mut all = Admins::default();
    for line in text.lines() {
        if let [group, _, number, members] = line.split(':').collect::<Vec<_>>()[..]
            && groups.contains(&group)
        {
            all.names.extend(members.split(',').map(str::trim));
            all.groups.push(number);
        }
    }
    all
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
        let admins = admins(groups, &["sudo", "wheel"]);
        let expected = [
            account("root", true),
            account("me", true),
            account("guest", false),
        ];
        assert_eq!(in_list(linux, &admins, 1000), expected);
        // It hides among the services, but may do everything.
        let hidden = |group: u32, shell: &str| {
            let line = format!("helper:x:120:{group}::/var/helper:{shell}\n");
            in_list(&line, &admins, 1000)
        };
        assert_eq!(hidden(130, "/bin/bash"), []);
        let helper = [account("helper", true)];
        assert_eq!(hidden(27, "/bin/bash"), helper);
        assert_eq!(hidden(27, "/usr/sbin/nologin"), []);
        // It only has the name of a program that ends at once.
        assert_eq!(hidden(27, "/opt/x/nologin"), helper);
        let member = Admins {
            names: vec!["helper"],
            groups: Vec::new(),
        };
        let line = "helper:x:120:130::/var/helper:\n";
        assert_eq!(in_list(line, &member, 1000), helper);

        let mac = "name: root\npassword: *\nuid: 0\ngid: 0\ndir: /var/root\nshell: /bin/sh\n\
                   gecos: System Administrator\n\n\
                   name: _spotlight\npassword: *\nuid: 89\ngid: 89\ndir: /var/empty\n\
                   shell: /usr/bin/false\ngecos: Spotlight\n\n\
                   name: me\npassword: ********\nuid: 501\ngid: 20\ndir: /Users/me\n\
                   shell: /bin/zsh\ngecos: Me\n\n";
        let expected = [account("root", true), account("me", true)];
        let admins = Admins {
            names: vec!["root", "me"],
            groups: vec!["80"],
        };
        assert_eq!(in_list(mac, &admins, 500), expected);
        let hidden = "name: helper\nuid: 300\ngid: 80\nshell: /bin/zsh\n";
        assert_eq!(in_list(hidden, &admins, 500), [account("helper", true)]);
    }
}

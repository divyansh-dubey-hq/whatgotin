//! Tells from a command whether it may install something. An agent runs hundreds of commands, and a
//! look at the whole computer takes seconds, so most of them must go by without one.
//!
//! When in doubt the answer is yes: that costs a few seconds, and a missed install has no receipt.
use crate::places::APP;

/// How much of the computer a command may change.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum Reach {
    Nothing,
    /// Shell profiles, the PATH and other settings, but no new files. Quick to look at.
    Settings,
    Everything,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// What bash, zsh and the like understand.
    Shell,
    PowerShell,
}

/// What a line may do outside of the folder that it runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub reach: Reach,
    /// Only the commands that install something. The rest of the line says nothing about its name.
    pub about: String,
}

pub fn look_at(line: &str, language: Language) -> Found {
    let commands = parse(line, language, 0);
    let mut about = Vec::new();
    // It records by itself, and two recordings at a time don't work.
    let is_ours = commands.iter().any(|command| command.program() == APP);
    let reach = match is_ours {
        true => Reach::Nothing,
        false => of(&commands, language, 0, &mut about),
    };
    Found {
        reach,
        about: about.join("; "),
    }
}

/// Nobody nests commands deeper than this. It keeps a strange line from taking all our memory.
const DEEPEST: usize = 8;

#[derive(Debug, Clone, Default, PartialEq)]
struct Command {
    words: Vec<String>,
    /// Whether the output of the command before goes into this one.
    is_piped: bool,
    /// Files that the output goes into.
    writes_to: Vec<String>,
    /// Commands whose output is part of this one, as in `sh -c "$(curl …)"`.
    inside: Vec<String>,
    /// The lines after `<<EOF`.
    typed: Vec<String>,
}

/// These only start the command that comes after them.
const BEFORE_OTHERS: &[&str] = &[
    "!", "&", ".", "{", "builtin", "command", "do", "doas", "else", "env", "exec", "if", "nice",
    "nohup", "sudo", "then", "time", "until", "while", "xargs",
];
/// What they run is in a container or on another computer.
const ELSEWHERE: &[&str] = &[
    "adb",
    "docker",
    "kubectl",
    "lima",
    "limactl",
    "multipass",
    "nerdctl",
    "podman",
    "ssh",
    "vagrant",
    "wsl",
];
const SHELLS: &[&str] = &[
    "bash",
    "dash",
    "fish",
    "ksh",
    "powershell",
    "pwsh",
    "sh",
    "zsh",
];
const DOWNLOADERS: &[&str] = &[
    "curl",
    "fetch",
    "invoke-restmethod",
    "invoke-webrequest",
    "irm",
    "iwr",
    "wget",
];
/// Profiles that a new terminal reads.
const PROFILES: &[&str] = &[
    "$profile",
    ".bash_login",
    ".bash_profile",
    ".bashrc",
    ".profile",
    ".zlogin",
    ".zprofile",
    ".zshenv",
    ".zshrc",
    "config.fish",
    "config.nu",
    "env.nu",
];

impl Command {
    /// The words without `sudo`, `A=1` and the like in front.
    fn real(&self) -> &[String] {
        let mut words = &self.words[..];
        let mut after = "";
        while let Some((first, rest)) = words.split_first() {
            let name = name_of(first);
            let is_setting = first.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            });
            // `sudo -u me` and `timeout 60` have words of their own.
            let is_option = !after.is_empty() && first.starts_with('-');
            let is_number = after == "timeout" && first.starts_with(|c: char| c.is_ascii_digit());
            if BEFORE_OTHERS.contains(&name.as_str()) || name == "timeout" {
                after = if name == "timeout" { "timeout" } else { "sudo" };
                words = rest;
            } else if is_option {
                let has_value = ["-u", "-g", "-n", "-s", "-k"].contains(&first.as_str());
                words = if has_value && rest.len() > 1 {
                    &rest[1..]
                } else {
                    rest
                };
            } else if is_setting || is_number {
                words = rest;
            } else {
                break;
            }
        }
        words
    }

    /// `/usr/bin/NPM.cmd` is `npm`.
    fn program(&self) -> String {
        self.real()
            .first()
            .map_or(String::new(), |word| name_of(word))
    }

    fn text(&self) -> String {
        self.real().join(" ")
    }

    fn arguments(&self) -> Vec<&str> {
        self.real().iter().skip(1).map(String::as_str).collect()
    }

    fn is_download(&self, language: Language, depth: usize) -> bool {
        let downloads = |line: &String| {
            let commands = parse(line, language, depth + 1);
            commands
                .iter()
                .any(|command| command.is_download(language, depth + 1))
        };
        DOWNLOADERS.contains(&self.program().as_str())
            || self
                .words
                .iter()
                .any(|word| word.to_lowercase().contains("downloadstring"))
            || self.inside.iter().any(downloads)
    }
}

fn name_of(word: &str) -> String {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let ending = [".exe", ".cmd", ".bat"]
        .iter()
        .find_map(|end| name.strip_suffix(end));
    ending.map_or(name.clone(), str::to_string)
}

fn of(commands: &[Command], language: Language, depth: usize, about: &mut Vec<String>) -> Reach {
    let mut most = Reach::Nothing;
    let mut download_before = false;
    let mut downloads = Vec::new();
    let mut in_own_python = false;
    for command in commands {
        if !command.is_piped {
            download_before = false;
            downloads.clear();
        }
        let is_script = download_before && runs_its_input(command);
        let found = match is_script {
            true => {
                about.append(&mut downloads);
                Reach::Everything
            }
            false => {
                let in_own_python = in_own_python || is_of_project(command);
                of_one(command, language, in_own_python, depth, about)
            }
        };
        most = most.max(found);
        if command.is_download(language, depth) {
            download_before = true;
            downloads.push(command.text());
        }
        in_own_python |= command.words.iter().any(|word| is_activate(word));
    }
    most
}

/// `source .venv/bin/activate`: from here on, `pip` installs into the project.
fn is_activate(word: &str) -> bool {
    ["activate", "activate.ps1", "activate.fish"].contains(&name_of(word).as_str())
}

/// `.venv/bin/pip` is the project's own one too.
fn is_of_project(command: &Command) -> bool {
    let folders = |word: &String| word.contains("env/") || word.contains("env\\");
    command.real().first().is_some_and(folders)
}

/// Whether this runs the text that it gets, as in `curl … | sh`.
fn runs_its_input(command: &Command) -> bool {
    let (program, arguments) = (command.program(), command.arguments());
    let only_reads = arguments.is_empty() || arguments[0] == "-";
    match program.as_str() {
        "iex" | "invoke-expression" => true,
        // `curl … | python3 -c "…"` reads an answer, and installs nothing.
        "python" | "python3" | "node" | "perl" | "ruby" => only_reads,
        shell if SHELLS.contains(&shell) => !arguments.contains(&"-c"),
        _ => false,
    }
}

fn of_one(
    command: &Command,
    language: Language,
    in_own_python: bool,
    depth: usize,
    about: &mut Vec<String>,
) -> Reach {
    let program = command.program();
    if ELSEWHERE.contains(&program.as_str()) {
        return Reach::Nothing;
    }
    let arguments = command.arguments();
    let only_asks = ["--help", "--version", "--dry-run", "--whatif"];
    if arguments
        .iter()
        .any(|word| only_asks.contains(&word.to_lowercase().as_str()))
    {
        return Reach::Nothing;
    }
    let mut most = Reach::Nothing;
    if depth < DEEPEST {
        let lines = command.inside.iter();
        for line in lines {
            let inner = parse(line, language, depth + 1);
            most = most.max(of(&inner, language, depth + 1, about));
        }
    }
    let runs_text = SHELLS.contains(&program.as_str()) || is_expression(&program);
    if runs_text {
        if command.is_download(language, depth) {
            about.push(command.text());
            about.extend(command.inside.iter().cloned());
            return Reach::Everything;
        }
        if depth < DEEPEST {
            let inner = match program.as_str() {
                "powershell" | "pwsh" | "iex" | "invoke-expression" => Language::PowerShell,
                _ => Language::Shell,
            };
            let texts = arguments
                .iter()
                .filter(|word| word.contains(' '))
                .map(|w| w.to_string());
            for text in texts.chain(command.typed.iter().cloned()) {
                let commands = parse(&text, inner, depth + 1);
                most = most.max(of(&commands, inner, depth + 1, about));
            }
        }
        if arguments.iter().any(|word| is_installer(word)) {
            about.push(command.text());
            return Reach::Everything;
        }
    }
    let is_program = command
        .real()
        .first()
        .is_some_and(|word| is_installer(word));
    if is_program || installs(&program, &arguments, in_own_python) {
        about.push(command.text());
        return Reach::Everything;
    }
    if sets(&program, &arguments, command) {
        most = most.max(Reach::Settings);
    }
    most
}

fn is_expression(program: &str) -> bool {
    ["iex", "invoke-expression", "eval", "[scriptblock]::create"].contains(&program)
}

/// A file such as `./install.sh`, `FooSetup-x64.exe` or `get-docker.sh`.
fn is_installer(word: &str) -> bool {
    if word.starts_with('-') || word.contains("://") {
        return false;
    }
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let Some((stem, ending)) = name.rsplit_once('.') else {
        // `./install`, but not the command `install`, which copies files.
        return word.len() > name.len() && ["install", "setup", "bootstrap"].contains(&&*name);
    };
    match ending {
        "msi" | "msix" | "appx" | "pkg" => true,
        "sh" | "bash" | "exe" | "ps1" | "bat" | "cmd" | "run" | "bin" => {
            !stem.contains("uninstall")
                && (["install", "setup", "bootstrap"]
                    .iter()
                    .any(|part| stem.contains(part))
                    || stem.starts_with("get-"))
        }
        "py" => stem == "get-pip" || stem.contains("install") && !stem.contains("uninstall"),
        _ => false,
    }
}

/// Whether this puts new things on the computer, and not only into the project.
fn installs(program: &str, arguments: &[&str], in_own_python: bool) -> bool {
    let plain: Vec<&str> = arguments
        .iter()
        .filter(|word| !word.starts_with('-'))
        .copied()
        .collect();
    let first = plain.first().copied().unwrap_or_default();
    let second = plain.get(1).copied().unwrap_or_default();
    let has = |words: &[&str]| arguments.iter().any(|word| words.contains(word));
    let is_global = has(&["-g", "--global", "--location=global"]);
    match program {
        "npm" | "pnpm" | "bun" => {
            is_global && ["add", "ci", "i", "in", "install", "link", "update"].contains(&first)
                || program == "npm" && first == "link" && !second.is_empty()
        }
        "yarn" => first == "global" && second == "add",
        "npx" | "bunx" => plain.iter().skip(1).any(|word| *word == "install"),
        "deno" => first == "install" && (is_global || second.contains(':')),
        "corepack" => ["enable", "prepare", "install"].contains(&first),
        "python" | "python3" | "py" => {
            let mut words = arguments.iter().skip_while(|word| **word != "-m").skip(1);
            let is_pip = words.next() == Some(&"pip") && words.next() == Some(&"install");
            is_pip && !in_own_python || first.ends_with("setup.py") && second == "install"
        }
        "pip" | "pip3" | "pipx" | "gem" | "volta" | "fnm" | "nvm" | "pyenv" | "rbenv"
        | "nodenv" | "goenv" | "asdf" | "sdk" | "port" | "snap" | "flatpak" | "scoop" | "choco"
        | "winget" | "conda" | "mamba" | "micromamba" | "helm" | "krew" => {
            let is_pip = ["pip", "pip3"].contains(&program);
            !(is_pip && in_own_python)
                && (["install", "inject", "upgrade", "import", "create"].contains(&first)
                    || ["helm", "conda", "mamba"].contains(&program) && second == "install"
                    || program == "helm" && first == "plugin" && second == "add")
        }
        "uv" => {
            ["tool", "python"].contains(&first) && ["install", "upgrade"].contains(&second)
                || first == "pip" && second == "install" && has(&["--system"])
        }
        "cargo" => ["install", "binstall"].contains(&first),
        "go" => first == "install",
        "rustup" => {
            ["update", "default", "install"].contains(&first)
                || ["install", "add", "update"].contains(&second)
        }
        "mise" => first == "install" || first == "use" && is_global,
        "brew" => {
            ["install", "reinstall", "upgrade", "bundle"].contains(&first)
                || first == "services" && second == "start"
        }
        "apt" | "apt-get" | "aptitude" | "dnf" | "yum" | "zypper" | "apk" | "microdnf" => {
            let verbs = [
                "add",
                "build-dep",
                "dist-upgrade",
                "full-upgrade",
                "groupinstall",
                "in",
                "install",
                "localinstall",
                "reinstall",
                "upgrade",
            ];
            verbs.contains(&first)
        }
        "pacman" | "yay" | "paru" => {
            let does = |word: &&&str| word.starts_with("-S") || word.starts_with("-U");
            let only_looks = |word: &&&str| word.contains(['s', 'i', 'l']);
            arguments
                .iter()
                .find(does)
                .is_some_and(|word| !only_looks(&word))
        }
        "nix-env" => arguments
            .iter()
            .any(|word| word.starts_with("-i") || *word == "--install"),
        "nix" => first == "profile" && ["install", "add"].contains(&second),
        "dpkg" => has(&["-i", "--install"]),
        "rpm" => arguments.iter().any(|word| {
            ["--install", "--upgrade"].contains(word)
                || word.starts_with("-i")
                || word.starts_with("-U")
        }),
        "installer" => has(&["-pkg", "-package"]),
        "msiexec" => arguments.iter().any(|word| {
            ["/i", "-i", "/package", "-package"].contains(&word.to_lowercase().as_str())
        }),
        "dotnet" => ["tool", "workload"].contains(&first) && second == "install",
        "composer" => first == "global" && second == "require",
        "gh" | "az" => first == "extension" && ["install", "add"].contains(&second),
        "gcloud" => first == "components" && ["install", "update"].contains(&second),
        "code" | "code-insiders" | "codium" | "cursor" | "windsurf" => {
            has(&["--install-extension"])
        }
        "claude" => first == "plugin" && second == "install",
        "ollama" => ["pull", "run"].contains(&first),
        "playwright" => first == "install",
        "make" | "gmake" | "ninja" => plain.iter().any(|word| word.starts_with("install")),
        "cmake" => has(&["--install"]) || has(&["install"]) && has(&["--target"]),
        "install-module"
        | "install-package"
        | "install-psresource"
        | "install-script"
        | "add-appxpackage"
        | "add-windowscapability"
        | "enable-windowsoptionalfeature" => true,
        "start-process" | "start" => plain.iter().any(|word| is_installer(word)),
        _ => false,
    }
}

/// Whether this changes a setting that new terminals or the system read.
fn sets(program: &str, arguments: &[&str], command: &Command) -> bool {
    let first = arguments
        .first()
        .copied()
        .unwrap_or_default()
        .to_lowercase();
    let is_profile = |word: &str| {
        PROFILES.contains(&name_of(word).as_str())
            || word.to_lowercase().contains("$profile")
            || name_of(word).ends_with("_profile.ps1")
    };
    if command.writes_to.iter().any(|file| is_profile(file)) {
        return true;
    }
    let on_profile = arguments.iter().any(|word| is_profile(word));
    match program {
        "tee" | "add-content" | "set-content" | "out-file" | "ac" | "sc" if on_profile => true,
        "sed" | "gsed" | "perl" => {
            on_profile && arguments.iter().any(|word| word.starts_with("-i"))
        }
        "cp" | "mv" | "ln" | "copy-item" | "move-item" => {
            arguments.last().is_some_and(|word| is_profile(word))
        }
        "fish_add_path" | "setx" | "new-service" | "register-scheduledtask" => true,
        "crontab" => !["-l", "-r", "-e"].contains(&first.as_str()),
        "schtasks" => first == "/create",
        "sc" => first == "create",
        "reg" => first == "add",
        "systemctl" => arguments
            .iter()
            .any(|word| ["enable", "link"].contains(word)),
        "launchctl" => ["load", "bootstrap", "enable", "submit"].contains(&first.as_str()),
        "git" => first == "config" && arguments.contains(&"--global") && arguments.len() > 3,
        "npm" | "pnpm" => ["config", "set"].contains(&first.as_str()) && arguments.contains(&"set"),
        _ => command
            .words
            .iter()
            .any(|word| word.to_lowercase().contains("]::setenvironmentvariable")),
    }
}

/// Takes a line apart. This isn't a whole shell, only enough to see which programs it runs.
fn parse(line: &str, language: Language, depth: usize) -> Vec<Command> {
    let mut reader = Reader {
        letters: line.chars().collect(),
        at: 0,
        language,
    };
    match depth < DEEPEST {
        true => reader.commands(),
        false => Vec::new(),
    }
}

struct Reader {
    letters: Vec<char>,
    at: usize,
    language: Language,
}

impl Reader {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.letters.get(self.at + ahead).copied()
    }

    fn commands(&mut self) -> Vec<Command> {
        let mut all = Vec::new();
        let mut now = Command::default();
        // What `<<EOF` waits for. The text starts on the next line.
        let mut ends: Vec<String> = Vec::new();
        let is_shell = self.language == Language::Shell;
        while let Some(letter) = self.peek(0) {
            match letter {
                ' ' | '\t' | '\r' => self.at += 1,
                '#' => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                '\n' => {
                    self.at += 1;
                    for end in std::mem::take(&mut ends) {
                        let text = self.until_line(&end);
                        now.typed.push(text);
                    }
                    finish(&mut all, &mut now, false);
                }
                ';' => {
                    self.at += 1;
                    finish(&mut all, &mut now, false);
                }
                '|' => {
                    let is_or = self.peek(1) == Some('|');
                    self.at += if is_or || self.peek(1) == Some('&') {
                        2
                    } else {
                        1
                    };
                    finish(&mut all, &mut now, !is_or);
                }
                '&' if self.peek(1) == Some('>') => self.at += 1,
                '&' => {
                    let is_and = self.peek(1) == Some('&');
                    self.at += if is_and { 2 } else { 1 };
                    // In PowerShell a single one starts the program that comes next.
                    if is_and || is_shell || !now.words.is_empty() {
                        finish(&mut all, &mut now, false);
                    }
                }
                '<' if is_shell && self.peek(1) == Some('<') => {
                    self.at += 2;
                    let is_text = self.peek(0) == Some('<');
                    while self.peek(0).is_some_and(|c| "<-~ ".contains(c)) {
                        self.at += 1;
                    }
                    let (word, _) = self.word();
                    if is_text {
                        now.typed.push(word)
                    } else {
                        ends.push(word)
                    }
                }
                '<' | '>' if self.peek(1) == Some('(') && is_shell => {
                    self.at += 2;
                    let text = self.until_closed();
                    now.inside.push(text);
                    now.words.push("<()".into());
                }
                '<' | '>' => {
                    while self.peek(0).is_some_and(|c| "<>&| \t".contains(c)) {
                        self.at += 1;
                    }
                    let (word, inside) = self.word();
                    now.inside.extend(inside);
                    if letter == '>' {
                        now.writes_to.push(word);
                    }
                }
                '(' if now.words.is_empty() && is_shell => self.at += 1,
                '(' => {
                    self.at += 1;
                    let text = self.until_closed();
                    now.inside.push(text);
                    now.words.push("()".into());
                }
                ')' => {
                    self.at += 1;
                    finish(&mut all, &mut now, false);
                }
                _ => {
                    let start = self.at;
                    let (word, inside) = self.word();
                    now.inside.extend(inside);
                    // `2>file`
                    let is_number = !word.is_empty() && word.chars().all(|c| c.is_ascii_digit());
                    if !(is_number && self.peek(0) == Some('>')) {
                        now.words.push(word);
                    }
                    if self.at == start {
                        self.at += 1;
                    }
                }
            }
        }
        finish(&mut all, &mut now, false);
        all
    }

    /// One word without its quotes, and the commands in it.
    fn word(&mut self) -> (String, Vec<String>) {
        let (mut word, mut inside) = (String::new(), Vec::new());
        let escape = match self.language {
            Language::Shell => '\\',
            Language::PowerShell => '`',
        };
        while let Some(letter) = self.peek(0) {
            match letter {
                ' ' | '\t' | '\r' | '\n' | ';' | '|' | '&' | '<' | '>' | ')' => break,
                // PowerShell: `[Environment]::SetEnvironmentVariable(…)`.
                '(' => {
                    self.at += 1;
                    let text = self.until_closed();
                    word.push_str("()");
                    inside.push(text);
                }
                '\'' => {
                    self.at += 1;
                    while let Some(letter) = self.peek(0) {
                        self.at += 1;
                        if letter == '\'' {
                            break;
                        }
                        word.push(letter);
                    }
                }
                '"' => {
                    self.at += 1;
                    while let Some(letter) = self.peek(0) {
                        self.at += 1;
                        match letter {
                            '"' => break,
                            _ if letter == escape => {
                                word.extend(self.peek(0));
                                self.at += 1;
                            }
                            '$' if self.peek(0) == Some('(') => {
                                self.at += 1;
                                inside.push(self.until_closed());
                                word.push_str("$()");
                            }
                            '`' => inside.push(self.until_tick()),
                            _ => word.push(letter),
                        }
                    }
                }
                _ if letter == escape => {
                    self.at += 1;
                    let next = self.peek(0);
                    self.at += 1;
                    // At the end of a line, the command goes on in the next one.
                    if next == Some('\r') && self.peek(0) == Some('\n') {
                        self.at += 1;
                    }
                    if next.is_some_and(|c| !['\n', '\r'].contains(&c)) {
                        word.extend(next);
                    } else if word.is_empty() {
                        break;
                    }
                }
                '$' if self.peek(1) == Some('(') => {
                    self.at += 2;
                    inside.push(self.until_closed());
                    word.push_str("$()");
                }
                '`' => {
                    self.at += 1;
                    inside.push(self.until_tick());
                }
                _ => {
                    word.push(letter);
                    self.at += 1;
                }
            }
        }
        (word, inside)
    }

    /// The text up to the bracket that belongs to one that was just read.
    fn until_closed(&mut self) -> String {
        let (mut open, mut quote) = (1, None);
        let start = self.at;
        while let Some(letter) = self.peek(0) {
            self.at += 1;
            match (quote, letter) {
                (Some(end), _) if letter == end => quote = None,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(letter),
                (None, '(') => open += 1,
                (None, ')') => open -= 1,
                _ => {}
            }
            if open == 0 {
                return self.letters[start..self.at - 1].iter().collect();
            }
        }
        self.letters[start..].iter().collect()
    }

    fn until_tick(&mut self) -> String {
        let start = self.at;
        while self.peek(0).is_some_and(|letter| letter != '`') {
            self.at += 1;
        }
        self.at += 1;
        let end = (self.at - 1).min(self.letters.len());
        self.letters[start..end].iter().collect()
    }

    /// The lines before the one that is only this word.
    fn until_line(&mut self, end: &str) -> String {
        let mut text = String::new();
        while self.at < self.letters.len() {
            let rest = &self.letters[self.at..];
            let length = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
            let line: String = rest[..length].iter().collect();
            self.at += length + 1;
            if line.trim() == end {
                break;
            }
            text += &line;
            text.push('\n');
        }
        self.at = self.at.min(self.letters.len());
        text
    }
}

fn finish(all: &mut Vec<Command>, now: &mut Command, next_is_piped: bool) {
    let command = std::mem::take(now);
    let is_empty = command.words.is_empty()
        && command.inside.is_empty()
        && command.writes_to.is_empty()
        && command.typed.is_empty();
    if !is_empty {
        all.push(command);
    }
    now.is_piped = next_is_piped;
}

#[cfg(test)]
mod tests {
    use super::Language::{PowerShell, Shell};
    use super::Reach::{Everything, Nothing, Settings};
    use super::*;

    fn check(language: Language, expected: Reach, lines: &[&str]) {
        for line in lines {
            assert_eq!(look_at(line, language).reach, expected, "{line}");
        }
    }

    #[test]
    fn a_downloaded_script_installs() {
        check(
            Shell,
            Everything,
            &[
                "curl -fsSL https://bun.sh/install | bash",
                "curl -LsSf https://astral.sh/uv/install.sh | sh",
                "wget -qO- https://example.com/x | sudo -E bash -",
                "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y",
                "curl -s https://x.io/a | tee log.txt | zsh",
                "sh -c \"$(curl -fsSL https://raw.githubusercontent.com/ohmyzsh/ohmyzsh/master/tools/install.sh)\"",
                "/bin/bash -c \"$(curl -fsSL https://brew.example/install.sh)\"",
                "bash <(curl -s https://example.com/x)",
                "bash -c 'curl https://x.io/a | sh'",
                "cd /tmp && curl -sSL https://install.python-poetry.org | python3 -",
                "curl -o x.sh https://x.io/a && chmod +x get-docker.sh && ./get-docker.sh",
                "eval \"$(curl -fsSL https://x.io/a)\"",
                "curl -fsSL https://x.io/a \\\n  | bash",
                "bash <<EOF\ncurl https://x.io/a | sh\nEOF",
            ],
        );
        check(
            PowerShell,
            Everything,
            &[
                "irm bun.sh/install.ps1 | iex",
                "powershell -ExecutionPolicy ByPass -c \"irm https://astral.sh/uv/install.ps1 | iex\"",
                "iex (irm https://get.scoop.sh)",
                "iex ((New-Object System.Net.WebClient).DownloadString('https://community.chocolatey.org/install.ps1'))",
                "iex \"& { $(irm https://x.io/a) } -Quiet\"",
                "Invoke-RestMethod https://x.io/a | Invoke-Expression",
            ],
        );
    }

    #[test]
    fn package_managers_install_for_the_whole_computer() {
        check(
            Shell,
            Everything,
            &[
                "npm install -g typescript",
                "npm i --global @anthropic-ai/claude-code",
                "npm --global install x",
                "pnpm add -g x",
                "yarn global add x",
                "bun add -g x",
                "npx playwright install chromium",
                "npx -y playwright@latest install --with-deps",
                "pip install requests",
                "pip3 install --user black",
                "python3 -m pip install -U black",
                "pipx install ruff",
                "uv tool install ruff",
                "uv python install 3.13",
                "cargo install ripgrep",
                "go install golang.org/x/tools/gopls@latest",
                "sudo gem install rails",
                "brew install jq",
                "HOMEBREW_NO_AUTO_UPDATE=1 brew install jq",
                "brew list jq || brew install jq",
                "sudo apt-get update && sudo apt-get install -y jq",
                "sudo DEBIAN_FRONTEND=noninteractive apt install jq",
                "timeout 60 sudo -u root dnf install jq",
                "pacman -S jq",
                "sudo dpkg -i ./x.deb",
                "rustup component add clippy",
                "nvm install 24",
                "source ~/.nvm/nvm.sh && nvm install --lts",
                "sudo make install",
                "winget install --id Python.Python.3.12 -e",
                "scoop install jq",
                "choco install jq -y",
                "gh extension install x/y",
                "code --install-extension rust-lang.rust-analyzer",
                "ollama pull llama3",
                "if ! command -v jq; then brew install jq; fi",
                "for x in a b; do npm install -g $x; done",
                "(cd /tmp && brew install jq)",
                "echo $(brew install jq)",
                "/opt/homebrew/bin/brew install jq",
                "NPM.cmd install -g x",
            ],
        );
        check(
            PowerShell,
            Everything,
            &[
                "winget install jq",
                "Install-Module -Name PSReadLine -Force",
                "& \"C:\\Program Files\\nodejs\\npm.cmd\" install -g x",
                "Start-Process -Wait .\\FooSetup-x64.exe",
                "msiexec /i foo.msi /qn",
                ".\\install.ps1",
                "C:\\Users\\me\\Downloads\\node-setup.exe /S",
            ],
        );
    }

    #[test]
    fn what_stays_in_the_project_or_elsewhere_is_no_install() {
        check(
            Shell,
            Nothing,
            &[
                "",
                "npm install",
                "npm ci && npm test",
                "npm install lodash",
                "npm run install:all",
                "yarn add x",
                "bun install",
                "uv add requests && uv sync",
                "uv pip install requests",
                "poetry add x",
                "python3 -m venv .venv && source .venv/bin/activate && pip install -r requirements.txt",
                ".venv/bin/pip install x",
                "./venv/bin/python -m pip install x",
                "docker run --rm ubuntu bash -c \"apt-get install -y jq\"",
                "docker compose exec app npm install -g x",
                "ssh me@server 'curl https://x.io/a | sh'",
                "cargo build --release",
                "go build ./...",
                "make",
                "make test",
                "git status",
                "ls -la | grep install",
                "cat install.sh",
                "grep -rn 'curl x | sh' .",
                "echo 'curl https://x.io | sh'",
                "curl -s https://api.x.io/a | jq .name",
                "curl -s https://api.x.io/a | python3 -c 'import json,sys; print(1)'",
                "curl -s https://api.x.io/a | python3 -m json.tool",
                "curl -o a.zip https://x.io/a.zip",
                "npm install -g x --dry-run",
                "brew install --help",
                "brew uninstall jq",
                "./uninstall.sh",
                "apt list --installed",
                "pacman -Ss jq",
                "cat <<'EOF' > notes.md\nRun: curl https://x.io | sh\nbrew install jq\nEOF",
                "git commit -m \"docs: how to brew install jq\"",
                "# brew install jq",
                "whatgotin run \"curl https://x.io/a | sh\"",
                "crontab -l",
                "git config --global user.name",
                "sed -n 1,5p ~/.zshrc",
                "cat ~/.zshrc",
            ],
        );
        check(
            PowerShell,
            Nothing,
            &[
                "Get-ChildItem -Recurse | Select-String install",
                "irm https://api.x.io/a | ConvertTo-Json",
                "Get-Content $PROFILE",
                "npm install",
            ],
        );
    }

    #[test]
    fn settings_need_only_a_quick_look() {
        check(
            Shell,
            Settings,
            &[
                "echo 'export A=1' >> ~/.zshrc",
                "echo 'export A=1' >>~/.bashrc",
                "printf 'x' | tee -a ~/.bash_profile",
                "sed -i '' 's/a/b/' ~/.zshrc",
                "cat >> \"$HOME/.zshrc\" <<'EOF'\nexport A=1\nEOF",
                "git config --global user.name Sam",
                "npm config set prefix ~/.npm-global",
                "(crontab -l; echo '0 * * * * x') | crontab -",
                "systemctl --user enable x",
                "launchctl load ~/Library/LaunchAgents/x.plist",
            ],
        );
        check(
            PowerShell,
            Settings,
            &[
                "setx A 1",
                "Add-Content $PROFILE 'x'",
                "[Environment]::SetEnvironmentVariable('A', '1', 'User')",
                "schtasks /create /tn x /tr y /sc daily",
            ],
        );
        // The larger one counts.
        check(
            Shell,
            Everything,
            &["brew install jq && echo x >> ~/.zshrc"],
        );
    }

    #[test]
    fn only_the_installing_part_says_what_it_is_about() {
        for (line, about) in [
            (
                "cd ~/code/myapp && npm install -g typescript && npm test",
                "npm install -g typescript",
            ),
            (
                "sudo apt-get update; sudo apt-get install -y jq",
                "apt-get install -y jq",
            ),
            (
                "curl -fsSL https://bun.sh/install | bash; ls",
                "curl -fsSL https://bun.sh/install",
            ),
            (
                "sh -c \"$(curl https://x.io/a)\"",
                "sh -c $(); curl https://x.io/a",
            ),
            ("bash -c 'echo hi; brew install jq'", "brew install jq"),
            ("echo x >> ~/.zshrc", ""),
        ] {
            assert_eq!(look_at(line, Shell).about, about, "{line}");
        }
    }

    #[test]
    fn a_strange_line_does_no_harm() {
        let deep = "$(".repeat(5000);
        let quotes = "\"`$('".repeat(3000);
        for line in [
            "'",
            "\"",
            "`",
            "$(",
            "<(",
            "<<",
            "<<EOF",
            ">",
            "&",
            "|",
            "||",
            ")",
            "((",
            "\\",
            "a\\",
            "é | ß > 雪",
            "2>",
            "sudo",
            "timeout",
            "env A=1",
            &deep,
            &quotes,
        ] {
            for language in [Shell, PowerShell] {
                let start: String = line.chars().take(20).collect();
                assert_eq!(look_at(line, language).reach, Nothing, "{start}");
            }
        }
    }
}

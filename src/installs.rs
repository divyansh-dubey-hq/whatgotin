//! Tells from a command whether it may install something. An agent runs hundreds of commands, and a
//! look at the whole computer takes seconds, so most of them must go by without one.
//!
//! When in doubt the answer is yes: that costs a few seconds, and a missed install has no receipt.
use crate::block::{self, Stop, Why};
use crate::places::APP;
use crate::scripts::{self, Around, Commands, Script};
use std::path::{Path, PathBuf};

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

impl Language {
    /// Takes the meaning from the next letter.
    fn escape(self) -> char {
        match self {
            Language::Shell => '\\',
            Language::PowerShell => '`',
        }
    }
}

/// What a line may do outside of the folder that it runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub reach: Reach,
    /// Only the commands that install something. The rest of the line says nothing about its name.
    pub about: String,
    /// The scripts that these commands are in, the outer ones first.
    pub scripts: Vec<PathBuf>,
    /// The commands that would be stopped, if you have turned that on.
    pub stops: Vec<Stop>,
}

/// `around` helps to open the scripts that the line runs.
pub fn look_at(line: &str, language: Language, around: Option<&Around>) -> Found {
    let commands = parse(line, language, 0);
    let mut search = Search {
        about: Vec::new(),
        scripts: Vec::new(),
        around: around.cloned(),
        files_left: MOST_FILES,
        in_own_python: false,
        stops: Vec::new(),
        inside: Vec::new(),
        is_sure: true,
        records_itself: false,
    };
    let reach = of(&commands, language, 0, &mut search);
    if search.records_itself {
        return Found {
            reach: Reach::Nothing,
            about: String::new(),
            scripts: Vec::new(),
            stops: search.stops,
        };
    }
    Found {
        reach,
        about: search.about.join("; "),
        scripts: search.scripts,
        stops: search.stops,
    }
}

/// Nobody nests commands deeper than this. It keeps a strange line from taking all our memory.
const DEEPEST: usize = 8;
/// How many scripts are opened for one line.
const MOST_FILES: usize = 20;

struct Search {
    about: Vec<String>,
    scripts: Vec<PathBuf>,
    around: Option<Around>,
    files_left: usize,
    /// From here on, `pip` installs into the project.
    in_own_python: bool,
    stops: Vec<Stop>,
    /// The scripts that we are in now.
    inside: Vec<PathBuf>,
    /// Whether what we read now is really run, and not only words in a program.
    is_sure: bool,
    /// Whether there is a recording of ours in it. Two at a time don't work.
    records_itself: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Command {
    pub(crate) words: Vec<String>,
    /// Whether the output of the command before goes into this one.
    is_piped: bool,
    /// Files that the output goes into.
    pub(crate) writes_to: Vec<String>,
    /// Commands whose output is part of this one, as in `sh -c "$(curl …)"`.
    pub(crate) inside: Vec<String>,
    /// The lines after `<<EOF`.
    typed: Vec<String>,
    /// Not a command, but the start of a block, with the name of its function if it has one.
    opens: Option<String>,
    /// Not a command, but the end of a block.
    closes: bool,
}

/// These only start the command that comes after them.
const BEFORE_OTHERS: &[&str] = &[
    "!", "&", ".", "{", "builtin", "command", "do", "doas", "elif", "else", "env", "exec", "gsudo",
    "if", "nice", "nohup", "pkexec", "setsid", "sudo", "then", "time", "timeout", "until", "while",
    "xargs",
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
    "cmd",
    "dash",
    "fish",
    "ksh",
    "powershell",
    "pwsh",
    "sh",
    "zsh",
];
pub(crate) const DOWNLOADERS: &[&str] = &[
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

/// Options of those that start other commands, if a word of their own follows.
fn takes_a_word(program: &str, option: &str) -> bool {
    let options: &[&str] = match program {
        "sudo" => &["-C", "-D", "-R", "-T", "-U", "-g", "-p", "-r", "-t", "-u"],
        "doas" | "env" => &["-C", "-u"],
        "nice" => &["-n"],
        "timeout" => &["-k", "-s"],
        "time" => &["-f", "-o"],
        "xargs" => &["-E", "-I", "-L", "-P", "-a", "-d", "-n", "-s"],
        "exec" => &["-a"],
        _ => &[],
    };
    options.contains(&option)
}

/// The same for package managers, as in `apt-get -o A=1 install`.
const OPTIONS_WITH_A_WORD: &[&str] = &[
    "--config",
    "--cwd",
    "--dir",
    "--option",
    "--prefix",
    "--root",
    "--target",
    "--target-release",
    "-C",
    "-c",
    "-o",
    "-t",
];

impl Command {
    /// The words without `sudo`, `A=1` and the like in front.
    pub(crate) fn real(&self) -> &[String] {
        let mut words = &self.words[..];
        let mut after = String::new();
        while let Some((first, rest)) = words.split_first() {
            let name = name_of(first);
            let is_setting = first.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            });
            // `sudo -u me` and `timeout 60` have words of their own.
            let is_option = !after.is_empty() && first.starts_with('-');
            let is_number = after == "timeout" && first.starts_with(|c: char| c.is_ascii_digit());
            if first.starts_with('$') && rest.first().is_some_and(|word| word == "=") {
                // `$out = npm install …`
                words = &rest[1..];
            } else if BEFORE_OTHERS.contains(&name.as_str()) {
                after = name;
                words = rest;
            } else if is_option {
                let has_word = takes_a_word(&after, first) && rest.len() > 1;
                words = if has_word { &rest[1..] } else { rest };
            } else if is_setting || is_number {
                words = rest;
            } else {
                break;
            }
        }
        words
    }

    /// `/usr/bin/NPM.cmd` is `npm`, and `pip3.12` is `pip`.
    pub(crate) fn program(&self) -> String {
        let name = self.real().first().map(|word| name_of(word));
        let name = name.unwrap_or_default();
        match name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') {
            bare @ ("pip" | "python") => bare.to_string(),
            _ => name,
        }
    }

    fn text(&self) -> String {
        self.real().join(" ")
    }

    pub(crate) fn arguments(&self) -> Vec<&str> {
        self.real().iter().skip(1).map(String::as_str).collect()
    }

    /// The files that a download goes into.
    pub(crate) fn saves_to(&self) -> Vec<&str> {
        let program = self.program();
        if !DOWNLOADERS.contains(&program.as_str()) {
            return Vec::new();
        }
        let arguments = self.arguments();
        let is_file = |option: &str| {
            let is_short = option.starts_with('-') && !option.starts_with("--");
            let letter = if program == "wget" { 'O' } else { 'o' };
            ["curl", "wget"].contains(&program.as_str()) && is_short && option.ends_with(letter)
                || ["--output", "--output-document"].contains(&option)
                || option.eq_ignore_ascii_case("-outfile")
        };
        let next = arguments.windows(2).filter(|pair| is_file(pair[0]));
        let mut files: Vec<&str> = next.map(|pair| pair[1]).collect();
        let joined = arguments.iter().filter_map(|word| word.split_once('='));
        files.extend(
            joined
                .filter(|(name, _)| is_file(name))
                .map(|(_, file)| file),
        );
        files.extend(self.writes_to.iter().map(String::as_str));
        if files.is_empty() {
            // Then the address says what the file is called, if there is one at all.
            let addresses = arguments.iter().filter(|word| word.contains("://"));
            files.extend(addresses.filter_map(|word| word.split('?').next()));
        }
        files
    }

    /// The files that this writes a text into, by name.
    fn writes(&self) -> Vec<String> {
        let mut files: Vec<&str> = self.writes_to.iter().map(String::as_str).collect();
        let program = self.program();
        let writers = [
            "ac",
            "add-content",
            "new-item",
            "ni",
            "out-file",
            "sc",
            "set-content",
            "tee",
            "tee-object",
        ];
        if writers.contains(&program.as_str()) {
            let words = self.arguments().into_iter();
            files.extend(words.filter(|word| !word.starts_with('-') && !word.contains(' ')));
        }
        files.into_iter().map(name_of).collect()
    }

    /// The text in this command, which can be a script of its own.
    fn own_text(&self) -> String {
        let mut lines = self.typed.clone();
        let texts = self.words.iter().filter(|word| word.contains([' ', '\n']));
        lines.extend(texts.cloned());
        if ["echo", "printf", "write-output"].contains(&self.program().as_str()) {
            lines.push(self.arguments().join(" ").replace("\\n", "\n"));
        }
        lines.join("\n")
    }

    /// The names of the files that this may run.
    fn may_run(&self) -> Vec<String> {
        let program = self.program();
        let runs_files = [
            "node",
            "perl",
            "py",
            "python",
            "python3",
            "ruby",
            "saps",
            "source",
            "start",
            "start-process",
        ];
        let runs_them = SHELLS.contains(&&*program) || runs_files.contains(&&*program);
        let words = self.real().iter();
        let words = words.take(if runs_them { usize::MAX } else { 1 });
        words.map(|word| name_of(word)).collect()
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

    /// Whether this turns scrambled text back into one that can be read.
    fn unscrambles(&self, language: Language, depth: usize) -> bool {
        let arguments = self.arguments();
        let has_letter = |letter: char| {
            let mut options = arguments.iter().filter(|word| !word.starts_with("--"));
            options.any(|word| word.starts_with('-') && word.to_lowercase().contains(letter))
        };
        let first = arguments.first().copied().unwrap_or_default();
        let does = match self.program().as_str() {
            "base32" | "base64" | "gbase64" => has_letter('d') || arguments.contains(&"--decode"),
            "openssl" => ["base64", "enc"].contains(&first) && arguments.contains(&"-d"),
            "xxd" => has_letter('r'),
            _ => {
                // One with spaces is a text for another program.
                let mut words = self.words.iter().filter(|word| !word.contains(' '));
                words.any(|word| word.to_lowercase().contains("frombase64string"))
            }
        };
        let is_in = |line: &String| {
            let commands = parse(line, language, depth + 1);
            let mut commands = commands.iter();
            commands.any(|command| command.unscrambles(language, depth + 1))
        };
        does || self.inside.iter().any(is_in)
    }

    /// `eval "$(… | base64 -d)"`. If it is only a part of what is run, it is a value, such as a password.
    fn runs_what_it_unscrambles(&self, language: Language, depth: usize) -> bool {
        let program = self.program();
        let has = |word: &str| self.words.iter().any(|other| other == word);
        let is_run = match is_expression(&program) {
            true => has("$()") || has("()") || program.ends_with("()"),
            false => {
                let mut words = self.words.iter();
                let has_text = words.any(|word| word.starts_with('-') && word.ends_with('c'));
                SHELLS.contains(&&*program) && (has("<()") || has_text && has("$()"))
            }
        };
        let mut inside = self.inside.iter();
        is_run
            && inside.any(|line| {
                let commands = parse(line, language, depth + 1);
                let mut commands = commands.iter();
                commands.any(|command| command.unscrambles(language, depth + 1))
            })
    }
}

pub(crate) fn name_of(word: &str) -> String {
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

fn of(commands: &[Command], language: Language, depth: usize, search: &mut Search) -> Reach {
    let mut most = Reach::Nothing;
    let mut download_before = false;
    let mut downloads = Vec::new();
    // Files from the web, and the command that got them.
    let mut saved: Vec<(Vec<String>, String)> = Vec::new();
    // Files that this line writes itself, and the text in them. They aren't there to be opened yet.
    let mut written: Vec<(Vec<String>, String)> = Vec::new();
    let mut text_before = String::new();
    let mut scrambled_before = false;
    let mut command_before = String::new();
    let was_sure = search.is_sure;
    let mut blocks = Blocks::default();
    for command in commands {
        if blocks.enter(command, commands, language) {
            continue;
        }
        search.is_sure = was_sure && !blocks.may_not_run();
        search.records_itself |= records(command);
        if !command.is_piped {
            download_before = false;
            downloads.clear();
            scrambled_before = false;
        }
        if scrambled_before && runs_only_its_input(command) {
            let shown = format!("{command_before} | {}", command.text());
            search.stop(command, Some(shown));
        } else {
            let runs_it = command.runs_what_it_unscrambles(language, depth);
            search.stop(command, runs_it.then(|| command.text()));
        }
        scrambled_before |= command.unscrambles(language, depth);
        command_before = command.text();
        let runs = command.may_run();
        let is_run = |names: &[String]| names.iter().any(|name| runs.contains(name));
        let from_web = saved.iter().find(|(names, _)| is_run(names));
        let found = if download_before && runs_its_input(command) {
            search.about.append(&mut downloads);
            Reach::Everything
        } else if let Some((_, download)) = from_web {
            search.about.extend([download.clone(), command.text()]);
            Reach::Everything
        } else {
            of_one(command, language, depth, search)
        };
        let found = found.max(of_written(&runs, &written, depth, search));
        let mut text = command.own_text();
        if command.is_piped {
            text = format!("{text_before}\n{text}");
        }
        let files = command.writes();
        if !files.is_empty() {
            written.push((files, text.clone()));
        }
        text_before = text;
        most = most.max(found);
        let files = command.saves_to();
        if !files.is_empty() {
            saved.push((files.into_iter().map(name_of).collect(), command.text()));
        }
        if command.is_download(language, depth) {
            download_before = true;
            downloads.push(command.text());
        }
        search.in_own_python |= command.words.iter().any(|word| is_activate(word));
        if [
            "cd",
            "chdir",
            "push-location",
            "pushd",
            "set-location",
            "sl",
        ]
        .contains(&command.program().as_str())
        {
            let word = command
                .arguments()
                .into_iter()
                .find(|word| !word.starts_with('-'));
            let around = search.around.take();
            search.around = around.and_then(|around| scripts::folder_of(word, &around));
        }
    }
    search.is_sure = was_sure;
    most
}

/// Whether this is one of our own recordings.
fn records(command: &Command) -> bool {
    let first = command.arguments().first().copied();
    let is_one = |word| ["finish", "run", "start", "stop"].contains(&word);
    command.program() == APP && first.is_some_and(is_one)
}

/// The blocks of a script that we are in, and whether each of them may never run.
#[derive(Default)]
struct Blocks(Vec<(Block, bool)>);

#[derive(Clone, Copy, PartialEq)]
enum Block {
    Braces,
    If,
    Case,
}

impl Blocks {
    fn may_not_run(&self) -> bool {
        self.0.iter().any(|(_, may_not)| *may_not)
    }

    /// Returns whether this was only the start or the end of a block, and no command.
    fn enter(&mut self, command: &Command, all: &[Command], language: Language) -> bool {
        if let Some(name) = &command.opens {
            let may_not = !name.is_empty() && !is_used(name, all);
            self.0.push((Block::Braces, may_not));
            return true;
        }
        if command.closes {
            self.leave(Block::Braces);
            return true;
        }
        if language != Language::Shell {
            return false;
        }
        let mut words = command.words.iter().map(String::as_str);
        match words.find(|word| !["do", "else", "then"].contains(word)) {
            // It depends on what someone asks the script for.
            Some("if") => self.0.push((Block::If, has_argument(command))),
            Some("elif") => {
                let mut blocks = self.0.iter_mut().rev();
                if let Some(last) = blocks.find(|(block, _)| *block == Block::If) {
                    last.1 |= has_argument(command);
                }
            }
            // Only one of its parts runs.
            Some("case") => self.0.push((Block::Case, true)),
            Some("fi") => self.leave(Block::If),
            Some("esac") => self.leave(Block::Case),
            _ => {}
        }
        false
    }

    fn leave(&mut self, block: Block) {
        if let Some(at) = self.0.iter().rposition(|(open, _)| *open == block) {
            self.0.truncate(at);
        }
    }
}

/// Whether anything here could call this function.
fn is_used(name: &str, all: &[Command]) -> bool {
    let is_it = |word: &String| word.eq_ignore_ascii_case(name);
    all.iter().any(|command| {
        let is_definition = command.words.first().is_some_and(|word| word == "function");
        !is_definition && command.words.iter().any(is_it)
            || command.inside.iter().any(|line| line.contains(name))
    })
}

/// Whether this looks at `$1`, `$@` and the like.
fn has_argument(command: &Command) -> bool {
    let is_one = |rest: &str| {
        let rest = rest.strip_prefix('{').unwrap_or(rest);
        rest.starts_with(|c: char| "123456789@*#".contains(c))
    };
    let mut texts = command.words.iter().chain(&command.inside);
    texts.any(|text| text.split('$').skip(1).any(is_one))
}

/// What is in the files that this command runs and that the same line wrote before.
fn of_written(
    runs: &[String],
    written: &[(Vec<String>, String)],
    depth: usize,
    search: &mut Search,
) -> Reach {
    let mut most = Reach::Nothing;
    if depth >= DEEPEST {
        return most;
    }
    for (names, text) in written
        .iter()
        .filter(|(names, _)| names.iter().any(|name| runs.contains(name)))
    {
        if search.files_left == 0 {
            break;
        }
        search.files_left -= 1;
        for name in names {
            let Some(script) = scripts::commands_in(Path::new(name), text.clone(), true) else {
                continue;
            };
            let found = of_text(&script, depth, search);
            most = most.max(found);
            if found == Reach::Everything {
                break;
            }
        }
    }
    most
}

/// What the text of a script does.
fn of_text(script: &Commands, depth: usize, search: &mut Search) -> Reach {
    let Commands {
        text,
        language,
        sure,
    } = script;
    let was_sure = search.is_sure;
    search.is_sure &= sure.is_none();
    let commands = parse(text, *language, depth + 1);
    let found = of(&commands, *language, depth + 1, search);
    search.is_sure = was_sure;
    if let Some(sure) = sure {
        let commands = parse(sure, *language, depth + 1);
        search.only_for_stops(|search| {
            of(&commands, *language, depth + 1, search);
        });
    }
    found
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

/// The same without `… | bash x.sh`, where the text is only something that the script reads.
fn runs_only_its_input(command: &Command) -> bool {
    let arguments = command.arguments();
    let has_file = SHELLS.contains(&command.program().as_str())
        && !arguments.contains(&"-s")
        && arguments.iter().any(|word| !word.starts_with('-'));
    runs_its_input(command) && !has_file
}

/// Whether this only says what it would do, or something about itself.
fn only_asks(command: &Command) -> bool {
    let arguments = command.arguments();
    let mut pairs = command.words.windows(2);
    if pairs.any(|pair| pair[0] == "command" && ["-V", "-v"].contains(&&*pair[1])) {
        return true;
    }
    let runs_a_text = ["bash", "dash", "ksh", "sh", "zsh"].contains(&command.program().as_str())
        && arguments
            .iter()
            .any(|word| word.starts_with('-') && !word.starts_with("--") && word.ends_with('c'));
    // Before another word, it is the version that is wanted: `cargo install x --version 1.2`.
    let asks_version = arguments.last() == Some(&"--version");
    // What comes after `sh -c "…"` is for that text, and not for the shell.
    !runs_a_text && (asks_version || arguments.iter().any(|word| is_question(word)))
}

fn is_question(word: &str) -> bool {
    let words = ["--help", "--dry-run", "--whatif", "-whatif"];
    words.iter().any(|one| word.eq_ignore_ascii_case(one))
}

impl Search {
    /// Reads something that says nothing about what is installed.
    fn only_for_stops(&mut self, read: impl FnOnce(&mut Search)) {
        let (about, scripts) = (self.about.len(), self.scripts.len());
        read(self);
        self.about.truncate(about);
        self.scripts.truncate(scripts);
    }

    /// Reads what runs in a shell of its own. Where that goes with `cd` changes nothing for us.
    fn apart(&mut self, read: impl FnOnce(&mut Search) -> Reach) -> Reach {
        let (around, in_own_python) = (self.around.clone(), self.in_own_python);
        let found = read(self);
        (self.around, self.in_own_python) = (around, in_own_python);
        found
    }

    /// `scrambled` is what to show if the command runs a text that nobody can read.
    fn stop(&mut self, command: &Command, scrambled: Option<String>) {
        if !self.is_sure || only_asks(command) {
            return;
        }
        let found = match scrambled {
            Some(shown) => Some((Why::Scrambled, shown)),
            None => {
                let why = block::why(command, self.around.as_ref());
                why.map(|why| (why, block::text(command)))
            }
        };
        let stop = found.map(|(why, command)| Stop {
            why,
            command,
            script: self.inside.last().cloned(),
        });
        self.stops.extend(stop);
    }
}

fn of_one(command: &Command, language: Language, depth: usize, search: &mut Search) -> Reach {
    let program = command.program();
    if ELSEWHERE.contains(&program.as_str()) {
        return Reach::Nothing;
    }
    if only_asks(command) {
        // An installer only says something then. But a script can take such a word for anything, so what
        // is in it still counts for a stop.
        search.only_for_stops(|search| {
            if SHELLS.contains(&program.as_str()) {
                of_itself(command, language, depth, search);
            }
            of_scripts(&program, before_it_asks(command), depth, search);
        });
        return Reach::Nothing;
    }
    let itself = of_itself(command, language, depth, search);
    itself.max(of_scripts(&program, command.real(), depth, search))
}

/// The words before the one that only asks. If that is for a script, the script is one of them.
fn before_it_asks(command: &Command) -> &[String] {
    // `npm run x -- --help` gives it to the script, and `npm install --dry-run` runs none.
    const FOR_THEMSELVES: &[&str] = &["bun", "gmake", "just", "make", "npm", "pnpm", "yarn"];
    let words = command.real();
    let is_for_itself = FOR_THEMSELVES.contains(&command.program().as_str());
    let end = words.iter().position(|word| match is_for_itself {
        true => word == "--",
        false => is_question(word) || word == "--version",
    });
    match end {
        Some(end) => &words[..end],
        None => &[],
    }
}

/// What is in the files that a command runs. `words` begin with the program itself.
fn of_scripts(program: &str, words: &[String], depth: usize, search: &mut Search) -> Reach {
    let mut most = Reach::Nothing;
    let Some(around) = search.around.clone() else {
        return most;
    };
    if depth >= DEEPEST || search.files_left == 0 {
        return most;
    }
    let texts = scripts::run_by(program, words, &around);
    if !texts.is_empty() {
        search.files_left -= 1;
    }
    let in_own_python = search.in_own_python;
    for Script {
        file,
        commands,
        is_of_agent,
    } in texts
    {
        search.inside.push(file.clone());
        search.around = Some(Around {
            script: file.parent().map(Path::to_path_buf),
            ..around.clone()
        });
        if is_of_agent {
            search.only_for_stops(|search| {
                of_text(&commands, depth, search);
            });
        } else {
            let place = search.scripts.len();
            let found = of_text(&commands, depth, search);
            if found > Reach::Nothing && !search.scripts.contains(&file) {
                search.scripts.insert(place, file);
            }
            most = most.max(found);
        }
        search.inside.pop();
        // It ran in a shell of its own.
        search.around = Some(around.clone());
        search.in_own_python = in_own_python;
    }
    most
}

fn of_itself(command: &Command, language: Language, depth: usize, search: &mut Search) -> Reach {
    let program = command.program();
    let arguments = command.arguments();
    let mut most = Reach::Nothing;
    if depth < DEEPEST {
        // `apps=(…)` and `@(…)` are most often lists of words, and not commands.
        let is_list = |word: &String| word.ends_with("=()") || word.ends_with("@()");
        let was_sure = search.is_sure;
        search.is_sure &= !command.words.iter().any(is_list);
        for line in &command.inside {
            most = most.max(search.apart(|search| of_line(line, language, depth, search)));
        }
        search.is_sure = was_sure;
        if let Some((line, language)) = hands_on(command) {
            most = most.max(search.apart(|search| of_line(&line, language, depth, search)));
        }
        if program == APP && arguments.first() == Some(&"run") {
            let (line, language) = in_our_run(&arguments[1..]);
            // It has a receipt of its own.
            search.only_for_stops(|search| {
                search.apart(|search| of_line(&line, language, depth, search));
            });
        }
        // `su -c "…"` and `sudo -s <<EOF`
        if ["runuser", "su"].contains(&&*program) || command.real().is_empty() {
            let mut pairs = arguments.windows(2);
            let text = pairs.find(|pair| ["--command", "-c"].contains(&pair[0]));
            let texts = text.map(|pair| pair[1]).into_iter();
            for text in texts.chain(command.typed.iter().map(String::as_str)) {
                let read = |search: &mut Search| of_line(text, Language::Shell, depth, search);
                most = most.max(search.apart(read));
            }
        }
    }
    let runs_text = SHELLS.contains(&program.as_str()) || is_expression(&program);
    if runs_text {
        let is_download = command.is_download(language, depth);
        if is_download {
            search.about.push(command.text());
            search.about.extend(command.inside.iter().cloned());
        }
        let known = (search.about.len(), search.scripts.len());
        if depth < DEEPEST {
            let inner = match program.as_str() {
                // In `cmd`, a `\\` is only part of a path too.
                "powershell" | "pwsh" | "iex" | "invoke-expression" | "cmd" => Language::PowerShell,
                _ => Language::Shell,
            };
            // These take all that follows, with or without quotes.
            let starts = ["/c", "/k", "//c", "//k", "-c", "-command"];
            let start = arguments
                .iter()
                .position(|word| starts.contains(&word.to_lowercase().as_str()));
            let is_windows = ["cmd", "powershell", "pwsh"].contains(&program.as_str());
            let texts: Vec<String> = match start.filter(|_| is_windows) {
                Some(at) => vec![arguments[at + 1..].join(" ")],
                None if program == "powershell" => {
                    without_command(&arguments).into_iter().collect()
                }
                None => {
                    let is_command = |at: usize| {
                        let before = at.checked_sub(1).map_or("", |before| arguments[before]);
                        before.starts_with('-')
                            && !before.starts_with("--")
                            && before.ends_with('c')
                    };
                    let texts = arguments.iter().enumerate();
                    let texts = texts.filter(|(at, word)| word.contains(' ') || is_command(*at));
                    texts.map(|(_, word)| word.to_string()).collect()
                }
            };
            for text in texts.iter().chain(&command.typed) {
                let read = |search: &mut Search| of_line(text, inner, depth, search);
                most = most.max(match is_expression(&program) {
                    true => read(search),
                    false => search.apart(read),
                });
            }
        }
        if is_download {
            // The rest was only read for what would be stopped.
            search.about.truncate(known.0);
            search.scripts.truncate(known.1);
            return Reach::Everything;
        }
        if arguments.iter().any(|word| is_installer(word)) {
            search.about.push(command.text());
            return Reach::Everything;
        }
    }
    let in_own_python = search.in_own_python || is_of_project(command);
    let is_program = command
        .real()
        .first()
        .is_some_and(|word| is_installer(word));
    if is_program
        || installs(&program, &arguments, in_own_python)
        || puts_in_place(&program, &arguments, command)
    {
        search.about.push(command.text());
        return Reach::Everything;
    }
    if sets(&program, &arguments, command) {
        most = most.max(Reach::Settings);
    }
    most
}

/// Reads a line that is inside of another one.
fn of_line(line: &str, language: Language, depth: usize, search: &mut Search) -> Reach {
    let commands = parse(line, language, depth + 1);
    of(&commands, language, depth + 1, search)
}

/// What `powershell` runs if nothing says that it is a command. After `-File`, it is none.
fn without_command(arguments: &[&str]) -> Option<String> {
    let with_a_word = [
        "-ep",
        "-ex",
        "-executionpolicy",
        "-version",
        "-w",
        "-windowstyle",
    ];
    let mut words = arguments.iter().enumerate();
    while let Some((at, word)) = words.next() {
        let word = word.to_lowercase();
        if with_a_word.contains(&&*word) {
            words.next();
        } else if word == "-" || word.starts_with("-e") || word.starts_with("-f") {
            return None;
        } else if !word.starts_with('-') {
            return (!word.ends_with(".ps1")).then(|| arguments[at..].join(" "));
        }
    }
    None
}

/// The install in `whatgotin run --name x …`.
fn in_our_run(arguments: &[&str]) -> (String, Language) {
    let mut line = Vec::new();
    let mut words = arguments.iter();
    while let Some(word) = words.next() {
        match *word {
            "--add-to" | "--name" | "--shell" if line.is_empty() => _ = words.next(),
            _ if word.starts_with("--") && line.is_empty() => {}
            _ => line.push(*word),
        }
    }
    let language = match cfg!(windows) {
        true => Language::PowerShell,
        false => Language::Shell,
    };
    (line.join(" "), language)
}

/// The command line in the arguments of one that starts others, such as
/// `Start-Process powershell -ArgumentList "…"`.
fn hands_on(command: &Command) -> Option<(String, Language)> {
    let (program, arguments) = (command.program(), command.arguments());
    if !["saps", "start", "start-process"].contains(&&*program) {
        return None;
    }
    let mut line = Vec::new();
    let with_a_word = [
        "-credential",
        "-redirectstandarderror",
        "-redirectstandardinput",
        "-redirectstandardoutput",
        "-verb",
        "-windowstyle",
        "-workingdirectory",
    ];
    let (mut file, mut words) = (None, arguments.iter());
    while let Some(word) = words.next() {
        match word.to_lowercase().as_str() {
            option if with_a_word.contains(&option) => _ = words.next(),
            "" | "-argumentlist" | "-args" | "-filepath" | "-nonewwindow" | "-passthru"
            | "-wait" => {}
            _ if file.is_none() => file = Some(word),
            // A list, as in `-ArgumentList "-Command", "…"`.
            _ => line.push(word.replace(',', " ")),
        }
    }
    let file = file?.replace('"', "");
    Some((
        format!("& \"{file}\" {}", line.join(" ")),
        Language::PowerShell,
    ))
}

fn is_expression(program: &str) -> bool {
    [
        "iex",
        "invoke-expression",
        "eval",
        "[scriptblock]::create()",
    ]
    .contains(&program)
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
pub(crate) fn installs(program: &str, arguments: &[&str], in_own_python: bool) -> bool {
    let mut plain: Vec<&str> = Vec::new();
    let mut before = "";
    for word in arguments {
        // `cargo +nightly install`
        if !word.starts_with(['-', '+']) && !OPTIONS_WITH_A_WORD.contains(&before) {
            plain.push(word);
        }
        before = word;
    }
    let first = plain.first().copied().unwrap_or_default();
    let second = plain.get(1).copied().unwrap_or_default();
    let has = |words: &[&str]| arguments.iter().any(|word| words.contains(word));
    let is_global = has(&["-g", "--global", "--location=global"]);
    let runs_a_package = match program {
        "npm" => ["exec", "x"].contains(&first),
        "pnpm" | "yarn" => ["dlx", "exec"].contains(&first),
        "bun" => first == "x",
        _ => false,
    };
    if runs_a_package {
        let at = arguments.iter().position(|word| *word == first);
        return installs(
            "npx",
            &arguments[at.map_or(0, |at| at + 1)..],
            in_own_python,
        );
    }
    match program {
        "npm" | "pnpm" | "bun" => {
            is_global && ["add", "ci", "i", "in", "install", "link", "update"].contains(&first)
                || program == "npm" && first == "link" && !second.is_empty()
        }
        "yarn" => first == "global" && second == "add",
        "npx" | "bunx" => {
            plain.iter().skip(1).any(|word| *word == "install")
                || first.split('@').next() == Some("skills") && second == "add"
        }
        "deno" => first == "install" && (is_global || second.contains(':')),
        "corepack" => ["enable", "prepare", "install"].contains(&first),
        "python" | "python3" | "py" => {
            let mut words = arguments.iter().skip_while(|word| **word != "-m").skip(1);
            let (module, verb) = (words.next().copied(), words.next().copied());
            verb == Some("install")
                && match module {
                    Some("pip") => !in_own_python,
                    Some("pipx" | "playwright") => true,
                    _ => false,
                }
                || first.ends_with("setup.py") && second == "install"
        }
        "winget" if first == "add" => true,
        "pip" | "pip3" | "pipx" | "gem" | "volta" | "fnm" | "nvm" | "pyenv" | "rbenv"
        | "nodenv" | "goenv" | "asdf" | "sdk" | "port" | "snap" | "flatpak" | "scoop" | "choco"
        | "winget" | "conda" | "mamba" | "micromamba" | "helm" | "krew" => {
            let is_pip = ["pip", "pip3"].contains(&program);
            !(is_pip && in_own_python)
                && (["install", "inject", "upgrade", "import", "create"].contains(&first)
                    || ["helm", "conda", "mamba"].contains(&program) && second == "install"
                    || ["asdf", "helm"].contains(&program) && first == "plugin" && second == "add")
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
        "claude" => {
            first == "plugin"
                && (["i", "install"].contains(&second) || second == "marketplace" && has(&["add"]))
        }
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

/// The part of a path that is below a home folder.
fn in_home(path: &str) -> Option<&str> {
    let short = ["~/", "$HOME/", "${HOME}/", "$env:USERPROFILE/", "/root/"];
    let below = short.iter().find_map(|home| path.strip_prefix(home));
    below.or_else(|| {
        let all = ["/home/", "/Users/"];
        let (_, rest) = all.iter().find_map(|homes| path.split_once(homes))?;
        Some(rest.split_once('/')?.1)
    })
}

/// Whether programs are kept here, for the whole computer or for one user.
fn is_program_place(path: &str) -> bool {
    let path = path.replace('\\', "/") + "/";
    if let Some(below) = in_home(&path) {
        return below.starts_with(".local/") || below.split('/').any(|part| part == "bin");
    }
    let places = [
        "/Applications/",
        "/opt/",
        "/usr/bin/",
        "/usr/lib/",
        "/usr/local/",
    ];
    places.iter().any(|place| path.starts_with(place))
}

/// Whether this puts a program where it belongs, without an installer.
fn puts_in_place(program: &str, arguments: &[&str], command: &Command) -> bool {
    let last = arguments.last().copied().unwrap_or_default();
    let unpacks_to = |pair: &[&str]| {
        (pair[0].ends_with('C') || ["-d", "--directory"].contains(&pair[0]))
            && is_program_place(pair[1])
    };
    let is_hidden_in_home = |path: &str| {
        let path = path.replace('\\', "/");
        in_home(&path).is_some_and(|below| below.starts_with('.'))
    };
    let puts = match program {
        "copy-item" | "cp" | "install" | "ln" | "move-item" | "mv" | "rsync" => {
            is_program_place(last)
        }
        "tar" | "bsdtar" | "unzip" => arguments.windows(2).any(unpacks_to),
        "tee" => arguments.iter().any(|word| is_program_place(word)),
        "git" => {
            arguments.contains(&"clone") && (is_program_place(last) || is_hidden_in_home(last))
        }
        // What an address ends with is not a place.
        _ => {
            let files = command.saves_to();
            let mut files = files.iter().filter(|file| !file.contains("://"));
            files.any(|file| is_program_place(file))
        }
    };
    puts || command.writes_to.iter().any(|file| is_program_place(file))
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
    let mut reader = Reader::new(line, language);
    match depth < DEEPEST {
        true => reader.commands(),
        false => Vec::new(),
    }
}

struct Reader {
    letters: Vec<char>,
    at: usize,
    language: Language,
    /// How many `$(` we are in.
    open: usize,
    /// One `<<EOF` had no end, so that isn't what it means here.
    has_open_text: bool,
}

/// The name in `setup()`, `setup ()` and `function setup`.
fn function_name(words: &[String]) -> Option<String> {
    let name = match words {
        [keyword, name, ..] if ["filter", "function"].contains(&&**keyword) => name,
        [name] if name.ends_with("()") => name,
        [name, brackets] if brackets == "()" => name,
        _ => return None,
    };
    Some(name.trim_end_matches("()").to_string())
}

impl Reader {
    fn new(text: &str, language: Language) -> Reader {
        Reader {
            letters: text.chars().collect(),
            at: 0,
            language,
            open: 0,
            has_open_text: false,
        }
    }

    /// PowerShell: the text from `@'` to `'@`, which can have any quotes in it, and its own quote.
    fn here_text(&mut self) -> Option<(String, char)> {
        let quote = self.peek(1).filter(|c| ['\'', '"'].contains(c))?;
        let is_start = self.language == Language::PowerShell && self.peek(0) == Some('@');
        if !is_start || !self.peek(2).is_some_and(|c| ['\n', '\r'].contains(&c)) {
            return None;
        }
        let start = self.at + 2;
        let rest = &self.letters[start..];
        let end = rest
            .windows(3)
            .position(|three| three == ['\n', quote, '@']);
        let end = end.map_or(self.letters.len(), |at| start + at);
        self.at = (end + 3).min(self.letters.len());
        Some((self.letters[start..end].iter().collect(), quote))
    }

    /// The start of a block, after what was read of its line.
    fn opened(all: &[Command], now: &Command) -> Command {
        let name = function_name(&now.words).or_else(|| {
            // The bracket is on a line of its own.
            let before = all.last().filter(|_| now.words.is_empty())?;
            function_name(&before.words)
        });
        Command {
            opens: Some(name.unwrap_or_default()),
            ..Command::default()
        }
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        self.letters.get(self.at + ahead).copied()
    }

    fn commands(&mut self) -> Vec<Command> {
        let mut all = Vec::new();
        let mut now = Command::default();
        // What `<<EOF` waits for. The text starts on the next line.
        let mut ends: Vec<String> = Vec::new();
        let is_shell = self.language == Language::Shell;
        let escape = self.language.escape();
        while let Some(letter) = self.peek(0) {
            match letter {
                ' ' | '\t' | '\r' => self.at += 1,
                // The command goes on in the next line.
                _ if letter == escape && self.peek(1) == Some('\n') => self.at += 2,
                _ if letter == escape && self.peek(1) == Some('\r') => {
                    self.at += if self.peek(2) == Some('\n') { 3 } else { 2 };
                }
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
                '<' if !is_shell && self.peek(1) == Some('#') => {
                    while self.at < self.letters.len()
                        && !(self.peek(0) == Some('#') && self.peek(1) == Some('>'))
                    {
                        self.at += 1;
                    }
                    self.at = (self.at + 2).min(self.letters.len());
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
                // `if (…) { … } else { … }`: what is in each block is a command of its own.
                '{' | '}' if !is_shell => {
                    self.at += 1;
                    let is_piped = now.is_piped && letter == '{';
                    let block = match letter {
                        '{' => Reader::opened(&all, &now),
                        _ => Command {
                            closes: true,
                            ..Command::default()
                        },
                    };
                    finish(&mut all, &mut now, is_piped);
                    all.push(block);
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
                    if is_shell && word == "}" && now.words.is_empty() {
                        all.push(Command {
                            closes: true,
                            ..Command::default()
                        });
                    }
                    if is_shell && word == "{" {
                        // `setup() { … }`: only what is in it matters.
                        all.push(Reader::opened(&all, &now));
                        now.words.clear();
                    } else if !(is_number && self.peek(0) == Some('>')) {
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
        let escape = self.language.escape();
        while let Some(letter) = self.peek(0) {
            match letter {
                ' ' | '\t' | '\r' | '\n' | ';' | '|' | '&' | '<' | '>' | ')' => break,
                '@' if let Some((text, quote)) = self.here_text() => {
                    let mut reader = Reader::new(&text, self.language);
                    while quote == '"' && reader.at < reader.letters.len() {
                        let is_start = reader.peek(0) == Some('$') && reader.peek(1) == Some('(');
                        reader.at += if is_start { 2 } else { 1 };
                        if is_start {
                            inside.push(reader.until_closed());
                        }
                    }
                    word.push_str(&text);
                }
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
                                let next = self.peek(0);
                                // Before any other letter it is only itself, as in "C:\code".
                                let is_itself =
                                    letter == '\\' && next.is_some_and(|c| !"$`\"\\\n".contains(c));
                                word.extend(is_itself.then_some(letter));
                                word.extend(next);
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
        const DEEPEST: usize = 30;
        let (mut open, mut quote) = (1, None);
        let start = self.at;
        // In `$((1 << 2))` it isn't the start of a text.
        let has_texts = self.language == Language::Shell && self.peek(0) != Some('(');
        let mut ends = Vec::new();
        self.open += 1;
        while let Some(letter) = self.peek(0) {
            if quote.is_none() && letter == '@' && self.here_text().is_some() {
                continue;
            }
            self.at += 1;
            match (quote, letter) {
                (Some(end), _) if letter == end => quote = None,
                (Some('\''), _) => {}
                (_, _) if letter == self.language.escape() => self.at += 1,
                (Some(_), '$') if self.peek(0) == Some('(') && self.open < DEEPEST => {
                    self.at += 1;
                    self.until_closed();
                }
                (Some(_), _) => {}
                (None, '<') if has_texts && self.peek(0) == Some('<') => {
                    self.at += 1;
                    let is_text = self.peek(0) == Some('<');
                    while self.peek(0).is_some_and(|c| "<-~ ".contains(c)) {
                        self.at += 1;
                    }
                    if !is_text && self.open < DEEPEST {
                        ends.push(self.word().0);
                    }
                }
                (None, '\n') => {
                    for end in std::mem::take(&mut ends) {
                        let at = self.at;
                        if !self.has_open_text && !self.skip_text(&end) {
                            self.has_open_text = true;
                            self.at = at;
                        }
                    }
                }
                (None, '\'' | '"') => quote = Some(letter),
                (None, '(') => open += 1,
                (None, ')') => open -= 1,
                _ => {}
            }
            if open == 0 {
                self.open -= 1;
                return self.letters[start..self.at - 1].iter().collect();
            }
        }
        self.open -= 1;
        self.at = self.letters.len();
        self.letters[start.min(self.at)..].iter().collect()
    }

    /// Goes on after the line that is only this word. Returns whether there is one.
    fn skip_text(&mut self, end: &str) -> bool {
        while self.at < self.letters.len() {
            let rest = &self.letters[self.at..];
            let length = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
            let line = &rest[..length];
            let is_end = line.len() < 200 && line.iter().collect::<String>().trim() == end;
            self.at = (self.at + length + 1).min(self.letters.len());
            if is_end {
                return true;
            }
        }
        false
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
        let reach = |line: &str| look_at(line, language, None).reach;
        let wrong: Vec<_> = lines
            .iter()
            .filter(|line| reach(line) != expected)
            .collect();
        assert!(wrong.is_empty(), "not {expected:?}: {wrong:#?}");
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
                "& ([scriptblock]::Create((irm https://x.io/a))) -y",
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
                "python -m playwright install chromium",
                "npx skills add vercel-labs/agent-skills",
                "npx -y skills@latest add x/y -g",
                "bunx skills add x/y",
                "pnpm dlx playwright install",
                "yarn dlx skills add x/y",
                "npm exec playwright install",
                "claude plugin marketplace add x/y",
                "claude plugin i x@y",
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
                "asdf plugin add nodejs",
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
                "npx shadcn add button",
                "npx tsc --init",
                "claude plugin marketplace list",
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
    fn options_do_not_hide_an_install() {
        check(
            Shell,
            Everything,
            &[
                "sudo -n apt-get install jq",
                "sudo -u me -H brew install x",
                "nice -n 10 brew install x",
                "echo x | xargs -n 1 brew install",
                "echo x | xargs -I {} brew install {}",
                "apt-get -o DPkg::Lock::Timeout=60 install -y jq",
                "npm --prefix ~/.x install -g y",
                "cargo +nightly install ripgrep",
                "pip3.12 install x",
                "python3.12 -m pip install x",
                "brew \\\n install x",
                "brew \\\r\n  install x",
            ],
        );
        check(
            PowerShell,
            Everything,
            &["winget `\n install jq", "winget `\r\n  install jq"],
        );
    }

    #[test]
    fn a_shell_in_between_does_not_hide_an_install() {
        let lines = [
            "cmd /c \"npm install -g x\"",
            "cmd /c npm install -g x",
            "cmd.exe //c npm install -g x",
            "powershell -NoProfile -Command winget install jq",
        ];
        check(Shell, Everything, &lines);
        check(PowerShell, Everything, &lines);
        check(Shell, Nothing, &["cmd /c dir", "cmd /c npm test"]);
    }

    #[test]
    fn a_script_can_be_downloaded_first_and_run_later() {
        check(
            Shell,
            Everything,
            &[
                "curl -fsSL https://x.io/i.sh -o /tmp/i.sh && bash /tmp/i.sh",
                "curl -fsSLo i.sh https://x.io/a; sudo sh ./i.sh -y",
                "curl -fsSLO https://x.io/get/i.sh && chmod +x i.sh && ./i.sh",
                "curl --output=i.sh https://x.io/a && . ./i.sh",
                "curl https://x.io/a > i.sh && sh i.sh",
                "wget https://x.io/get/i.sh && sh i.sh",
                "wget -qO i.sh https://x.io/a && source i.sh",
                "curl -o demo.run https://x.io/a && chmod +x demo.run && sudo ./demo.run",
            ],
        );
        check(
            PowerShell,
            Everything,
            &[
                "iwr https://x.io/a -OutFile a.ps1; .\\a.ps1",
                "iwr https://x.io/a -OutFile C:\\tmp\\a.exe; Start-Process C:\\tmp\\a.exe -Wait",
                "irm https://x.io/a -OutFile a.ps1; powershell -File a.ps1",
            ],
        );
        check(
            Shell,
            Nothing,
            &[
                "curl -o i.sh https://x.io/a && cat i.sh",
                "curl -o a.json https://x.io/a && ./other.sh",
                "sh i.sh && curl -o i.sh https://x.io/a",
            ],
        );
        let line = "curl -o /tmp/i.sh https://demo.io/a && ls && bash /tmp/i.sh";
        let about = "curl -o /tmp/i.sh https://demo.io/a; bash /tmp/i.sh";
        assert_eq!(look_at(line, Shell, None).about, about);
    }

    /// Agents write whole little programs in one line.
    #[test]
    fn a_condition_or_a_loop_does_not_hide_an_install() {
        check(
            PowerShell,
            Everything,
            &[
                "if (Get-Command cowsay) { 'yes' } else { npm install -g cowsay }",
                "if (-not (Get-Command cowsay -ErrorAction SilentlyContinue)) { npm install -g cowsay }",
                "if ($a) { 'x' } elseif ($b) { npm install -g cowsay }",
                "try { npm install -g cowsay } catch { 'failed' }",
                "try { cowsay } catch { npm install -g cowsay } finally { 'done' }",
                "foreach ($tool in 'cowsay', 'jq') { npm install -g $tool }",
                "'cowsay', 'jq' | ForEach-Object { npm install -g $_ }",
                "$out = npm install -g cowsay",
                "$out = & npm install -g cowsay 2>&1",
                "if ($?) {\n  npm install -g cowsay\n}",
                "irm https://x.com/i.ps1 | ForEach-Object { iex $_ }",
                "powershell -Command { npm install -g cowsay }",
            ],
        );
        check(
            Shell,
            Everything,
            &[
                "if command -v jq; then echo yes; else brew install jq; fi",
                "if false; then x; elif brew install jq; then y; fi",
                "for tool in jq yq; do brew install $tool; done",
                "command -v jq || { brew install jq; }",
                "command -v jq || (brew install jq)",
                "setup() { brew install jq; }; setup",
                "setup () {\n  brew install jq\n}\nsetup",
                "function setup { brew install jq; }; setup",
                "out=$(brew install jq 2>&1)",
            ],
        );
        check(
            PowerShell,
            Nothing,
            &[
                "if (Get-Command cowsay) { 'yes' } else { npm install }",
                "try { cargo test } catch { 'npm install -g cowsay' }",
                "foreach ($file in Get-ChildItem) { $file.Name }",
            ],
        );
    }

    /// An agent often writes a script and runs it in one go, so there is no file to open yet.
    #[test]
    fn a_script_can_be_written_and_run_by_the_same_line() {
        let real = "if (Test-Path D:\\x\\go.ps1) { \"go.ps1 already exists:\"; Get-Content D:\\x\\go.ps1 } \
            else { Set-Content -Path D:\\x\\go.ps1 -Value 'npm install -g cowsay' -Encoding ascii; \
            & D:\\x\\go.ps1; \"exit: $LASTEXITCODE\"; npm ls -g cowsay }";
        check(
            PowerShell,
            Everything,
            &[
                real,
                "Set-Content go.ps1 'npm install -g cowsay'; .\\go.ps1",
                "'npm install -g cowsay' | Out-File go.ps1; powershell -File go.ps1",
                "@'\nnpm install -g cowsay\n'@ | Set-Content -Path go.ps1\n& ./go.ps1",
                "echo 'npm install -g cowsay' > go.ps1; ./go.ps1",
            ],
        );
        check(
            Shell,
            Everything,
            &[
                "cat > go.sh <<'EOF'\nnpm install -g cowsay\nEOF\nchmod +x go.sh && ./go.sh",
                "echo 'npm install -g cowsay' > go.sh; bash go.sh",
                "echo brew install jq > go.sh; sh ./go.sh",
                "printf '#!/bin/sh\\nbrew install jq\\n' > /tmp/go.sh && sh /tmp/go.sh",
                "tee go.sh <<EOF\nbrew install jq\nEOF\nbash go.sh",
                "cat > go.py <<EOF\nimport subprocess\nsubprocess.run(['brew', 'install', 'jq'])\nEOF\npython3 go.py",
            ],
        );
        check(
            Shell,
            Nothing,
            &[
                "echo 'npm install -g cowsay' > notes.md",
                "echo 'npm install -g cowsay' > notes.md; cat notes.md; bash other.sh",
                "cat > go.sh <<EOF\ncargo test\nEOF\nbash go.sh",
            ],
        );
        assert_eq!(
            look_at(real, PowerShell, None).about,
            "npm install -g cowsay"
        );
    }

    #[test]
    fn a_program_can_be_put_in_its_place_by_hand() {
        check(
            Shell,
            Everything,
            &[
                "curl -Lo /usr/local/bin/jq https://x.io/jq && chmod +x /usr/local/bin/jq",
                "curl -L https://x.io/a.tar.gz | sudo tar xz -C /usr/local",
                "sudo mv jq /usr/local/bin/",
                "cp target/release/x ~/.local/bin/x",
                "sudo install -m 755 kubectl /usr/local/bin/kubectl",
                "ln -s \"$PWD/x\" \"$HOME/.local/bin/x\"",
                "unzip a.zip -d /opt/x",
                "git clone https://github.com/pyenv/pyenv.git ~/.pyenv",
                "git clone --depth 1 https://x.io/a \"${HOME}/.oh-my-zsh\"",
            ],
        );
        check(
            Shell,
            Nothing,
            &[
                "ls /usr/local/bin",
                "cp /usr/local/share/x .",
                "tar tf /opt/a.tar",
                "tar xzf a.tar.gz -C vendor",
                "mv a b",
                "git clone https://x.io/a",
                "git clone https://x.io/a ~/code/a",
                "cat ~/.local/bin/x",
            ],
        );
    }

    #[test]
    fn only_our_own_recordings_come_first() {
        let lines = ["whatgotin list && brew install jq"];
        check(Shell, Everything, &lines);
        let lines = [
            "whatgotin run brew install jq",
            "whatgotin start && brew install jq",
            "brew install jq; whatgotin stop",
            "whatgotin finish && brew install jq",
        ];
        check(Shell, Nothing, &lines);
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
            assert_eq!(look_at(line, Shell, None).about, about, "{line}");
        }
    }

    #[test]
    fn a_command_that_is_handed_on_does_not_hide_an_install() {
        let about = |line: &str| {
            let found = look_at(line, PowerShell, None);
            (found.reach, found.about)
        };
        for line in [
            "Start-Process winget -ArgumentList 'install x.demo' -Wait",
            "Start-Process -Verb RunAs -FilePath winget -ArgumentList 'install', 'x.demo'",
            "Start-Process powershell -Verb RunAs -ArgumentList '-NoProfile -Command winget install x.demo'",
        ] {
            let expected = (Everything, "winget install x.demo".to_string());
            assert_eq!(about(line), expected, "{line}");
        }
        check(
            PowerShell,
            Nothing,
            &[
                "Start-Process notepad",
                "Start-Process",
                "Start-Process \"C:\\my files\\x.txt\" -Verb Open",
                "Start-Process npm -ArgumentList 'run dev' -NoNewWindow",
                "start \"\" https://example.com",
            ],
        );
    }

    /// They have a receipt of their own, and two recordings at a time don't work.
    #[test]
    fn our_own_recordings_come_first() {
        let dir = tempfile::tempdir().unwrap();
        let line = "whatgotin run --name x \"winget install x.demo\"\n";
        std::fs::write(dir.path().join("own.sh"), line).unwrap();
        std::fs::write(dir.path().join("Makefile"), format!("deps:\n\t{line}")).unwrap();
        let around = Around {
            folder: dir.path().to_path_buf(),
            home: dir.path().join("home"),
            script: None,
        };
        for (language, line) in [
            (PowerShell, line),
            (
                PowerShell,
                "powershell -Command \"whatgotin run winget install x.demo\"",
            ),
            (
                PowerShell,
                "Start-Process whatgotin -ArgumentList 'run winget install x.demo'",
            ),
            (Shell, "bash -c 'whatgotin run npm install -g x'"),
            (Shell, "bash own.sh"),
            (Shell, "make deps"),
            (Shell, "bash own.sh && npm install -g y"),
        ] {
            let ours = look_at(line, language, Some(&around));
            assert_eq!(ours.reach, Nothing, "{line}");
            assert_eq!((ours.about.as_str(), ours.scripts.len()), ("", 0), "{line}");
        }
    }

    #[test]
    fn a_version_that_is_wanted_is_still_an_install() {
        check(
            Shell,
            Everything,
            &[
                "cargo install ripgrep --version 13.0.0",
                "winget install x.demo --version 1.2.3 -e",
                "dotnet tool install -g x --version 1.2.3",
            ],
        );
        check(
            Shell,
            Nothing,
            &["brew --version", "npm install -g --version"],
        );
    }

    #[test]
    fn what_comes_after_a_text_for_a_shell_does_not_hide_it() {
        check(
            Shell,
            Everything,
            &[
                "sh -c 'npm install -g x' --help",
                "bash -lc 'brew install jq' --version",
            ],
        );
        check(
            Shell,
            Nothing,
            &[
                "bash install.sh --help",
                "npm install -g x --dry-run",
                "sh -c 'npm install -g x --help'",
            ],
        );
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
            "@'",
            "@\"\n$(",
            "<#",
            "$(cat <<EOF\n",
            "}",
            "esac; fi; }",
            "function",
            "case",
            &deep,
            &quotes,
        ] {
            for language in [Shell, PowerShell] {
                let start: String = line.chars().take(20).collect();
                assert_eq!(look_at(line, language, None).reach, Nothing, "{start}");
            }
        }

        // Any mix of these must come to an end.
        let parts = [
            "@'",
            "'@",
            "@\"",
            "\"@",
            "\"",
            "'",
            "`",
            "\\",
            "$(",
            "<(",
            "(",
            ")",
            "{",
            "}",
            "<<EOF",
            "EOF",
            "<#",
            "#>",
            "#",
            "|",
            "&",
            ";",
            ">",
            "\n",
            "\n",
            " ",
            " ",
            "if",
            "fi",
            "case",
            "esac",
            "function",
            "x()",
            "sh -c",
            "eval",
            "powershell -c",
            "start",
            "sudo",
            "su -c",
            "$1",
            "é",
            "whatgotin run",
            "ufw",
        ];
        let mut number = 7_u64;
        for _ in 0..1500 {
            let mut line = String::new();
            for _ in 0..30 {
                number = number
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                line += parts[(number >> 33) as usize % parts.len()];
            }
            look_at(&line, Shell, None);
            look_at(&line, PowerShell, None);
        }
    }
}

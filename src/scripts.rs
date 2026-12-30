//! Finds the commands inside a script of a project, such as `./dev.sh`, `make deps` or `npm run setup`,
//! so that an install in there isn't missed. This only reads files, and runs nothing.
use crate::installs::Language::{self, PowerShell, Shell};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Where a command runs.
#[derive(Debug, Clone)]
pub struct Around {
    pub folder: PathBuf,
    pub home: PathBuf,
    /// The folder of the script that we are in.
    pub script: Option<PathBuf>,
}

/// A file that a command runs, and the commands in it.
pub struct Script {
    pub file: PathBuf,
    pub commands: Commands,
    /// It came with a skill or a plugin of Claude Code. An agent runs those all the time, and they
    /// hardly ever install something.
    pub is_of_agent: bool,
}

/// The commands in the text of a script.
pub struct Commands {
    pub text: String,
    pub language: Language,
    /// A program in Python or JavaScript has many words that could be commands. These are only the ones
    /// that it surely starts. Missing for other scripts, where that is all of them.
    pub sure: Option<String>,
}

/// This is called before each command of an agent, so it has to be quick.
const MOST_BYTES: u64 = 200_000;

/// What this command runs from a file. `words` begin with the program itself.
pub fn run_by(program: &str, words: &[String], around: &Around) -> Vec<Script> {
    let Some((first, arguments)) = words.split_first() else {
        return Vec::new();
    };
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let in_shell = |found: Option<(PathBuf, Vec<String>)>| {
        let (file, texts) = found.unwrap_or_default();
        let script = |text| Script {
            file: file.clone(),
            commands: Commands::new(text, Shell),
            is_of_agent: false,
        };
        texts.into_iter().map(script).collect()
    };
    let script = match program {
        "make" | "gmake" | "just" => {
            return in_shell(targets(program == "just", &arguments, around));
        }
        "npm" | "pnpm" | "yarn" | "bun" => return in_shell(package(program, &arguments, around)),
        "bash" | "dash" | "ksh" | "sh" | "source" | "zsh" => {
            shell_file(&arguments).map(|file| (file, true))
        }
        "powershell" | "pwsh" => with_ending(&arguments, &[".ps1"]).map(|file| (file, true)),
        "python" | "python3" | "py" => {
            let is_other = |word: &&str| ["-c", "-m"].contains(word);
            let end = arguments.iter().position(is_other);
            with_ending(&arguments[..end.unwrap_or(arguments.len())], &[".py"])
                .map(|file| (file, false))
        }
        "node"
            if arguments
                .iter()
                .any(|word| ["--check", "-c"].contains(word)) =>
        {
            None
        }
        "node" => with_ending(&arguments, &[".js", ".mjs", ".cjs"]).map(|file| (file, false)),
        _ => is_script(first).then_some((first.as_str(), false)),
    };
    script
        .and_then(|(file, by_shell)| open(file, by_shell, around))
        .into_iter()
        .collect()
}

/// Where `cd` leads to.
pub fn folder_of(word: Option<&str>, around: &Around) -> Option<Around> {
    let folder = match word {
        // `cd "$(dirname "$0")"`
        Some(word) if word.starts_with('$') => {
            resolve(word, around).or_else(|| around.script.clone())?
        }
        Some(word) => resolve(word, around)?,
        None => around.home.clone(),
    };
    Some(Around {
        folder,
        ..around.clone()
    })
}

/// `bash -x dev.sh --fast` runs `dev.sh`.
fn shell_file<'a>(arguments: &[&'a str]) -> Option<&'a str> {
    let mut before = "";
    for word in arguments {
        let is_short = |word: &str| word.starts_with('-') && !word.starts_with("--");
        // With `-n`, it only looks for mistakes.
        if is_short(word) && (word.ends_with('c') || word.contains('n')) {
            return None;
        }
        // `-euo pipefail`
        let has_word = is_short(before) && before.ends_with(['O', 'o']);
        if !word.starts_with(['-', '+']) && !has_word {
            return Some(word);
        }
        before = word;
    }
    None
}

fn with_ending<'a>(words: &[&'a str], endings: &[&str]) -> Option<&'a str> {
    let has_one = |word: &&&str| {
        let word = word.to_lowercase();
        !word.starts_with('-') && endings.iter().any(|end| word.ends_with(end))
    };
    words.iter().find(has_one).copied()
}

/// Whether this first word is a file and not a command. Only `cmd` starts those without a folder.
fn is_script(word: &str) -> bool {
    word.contains(['/', '\\']) || with_ending(&[word], &[".bat", ".cmd", ".ps1"]).is_some()
}

fn resolve(word: &str, around: &Around) -> Option<PathBuf> {
    let word = word.replace('\\', "/");
    // On a network, only looking could take long.
    if word.starts_with("//") {
        return None;
    }
    let homes = ["~", "$HOME", "${HOME}", "$env:USERPROFILE"];
    for home in homes {
        if let Some(rest) = word.strip_prefix(home)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return Some(around.home.join(rest.trim_start_matches('/')));
        }
    }
    // `"$DIR/more.sh"` is most often next to the script. We only read it if it is there.
    if word.starts_with('$')
        && let Some((_, rest)) = word.split_once('/')
        && let Some(folder) = &around.script
        && !rest.contains('$')
    {
        return Some(folder.join(rest));
    }
    if word.contains('$') {
        return None;
    }
    // Git Bash writes `/c/code` for `C:/code`.
    let mut letters = word.chars();
    if cfg!(windows)
        && let (Some('/'), Some(drive), Some('/')) =
            (letters.next(), letters.next(), letters.next())
        && drive.is_ascii_alphabetic()
    {
        return Some(PathBuf::from(format!("{drive}:/{}", letters.as_str())));
    }
    Some(around.folder.join(word))
}

/// Whether this belongs to a program that is installed already, such as `~/.nvm/nvm.sh`. Those have
/// many commands in them that they don't run now.
fn is_of_a_program(file: &Path, home: &Path) -> bool {
    const PLACES: &[&str] = &[
        "/Applications",
        "/bin",
        "/etc",
        "/nix",
        "/opt",
        "/snap",
        "/usr",
    ];
    let has = |names: &[&str]| {
        let mut parts = file.iter().map(|part| part.to_string_lossy());
        parts.any(|part| names.contains(&&*part))
    };
    let first = file
        .strip_prefix(home)
        .ok()
        .and_then(|below| below.iter().next());
    let first = first.map(|part| part.to_string_lossy());
    PLACES.iter().any(|place| file.starts_with(place))
        || has(&[
            "node_modules",
            ".venv",
            "venv",
            "Program Files",
            "Program Files (x86)",
        ])
        || first
            .is_some_and(|name| name.starts_with('.') || ["AppData", "Library"].contains(&&*name))
            && !is_of_agent(file, home)
            && !is_temporary(file, home)
}

/// An agent writes many of its scripts there.
fn is_temporary(file: &Path, home: &Path) -> bool {
    file.starts_with(home.join("AppData/Local/Temp"))
}

/// Whether this is in the folder of Claude Code, where it keeps skills and plugins.
fn is_of_agent(file: &Path, home: &Path) -> bool {
    file.starts_with(home.join(".claude"))
}

fn read(file: &Path, home: &Path) -> Option<String> {
    // Never a pipe or a device, which could keep us waiting.
    if is_of_a_program(file, home) || !fs::metadata(file).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let file = fs::File::open(file).ok()?;
    file.take(MOST_BYTES).read_to_end(&mut bytes).ok()?;
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        // Windows PowerShell saves text like this with `>`.
        let units = rest.as_chunks::<2>().0.iter();
        let units: Vec<u16> = units.map(|unit| u16::from_le_bytes(*unit)).collect();
        return Some(String::from_utf16_lossy(&units));
    }
    let is_text = !bytes.contains(&0);
    let bytes = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(&bytes);
    is_text.then(|| String::from_utf8_lossy(bytes).into_owned())
}

/// `by_shell` says that a shell opens this file, whatever it is called.
fn open(word: &str, by_shell: bool, around: &Around) -> Option<Script> {
    let file = resolve(word, around)?;
    let text = read(&file, &around.home)?;
    let mut commands = commands_in(&file, text, by_shell)?;
    // These are often tests that an agent has just written, with all kinds of words in them.
    if is_temporary(&file, &around.home)
        && let Some(sure) = commands.sure.take()
    {
        commands.text = sure;
    }
    Some(Script {
        commands,
        is_of_agent: is_of_agent(&file, &around.home),
        file,
    })
}

impl Commands {
    fn new(text: String, language: Language) -> Commands {
        Commands {
            text,
            language,
            sure: None,
        }
    }

    fn of_program(text: &str, is_python: bool) -> Commands {
        Commands {
            text: calls(text, is_python, false),
            language: Shell,
            sure: Some(calls(text, is_python, true)),
        }
    }
}

/// The commands in the text of this file. Nothing if it isn't a script that we know.
pub fn commands_in(file: &Path, text: String, by_shell: bool) -> Option<Commands> {
    let ending = file.extension().unwrap_or_default().to_string_lossy();
    let start = text.lines().next().unwrap_or_default();
    let is_by = |program: &str| start.starts_with("#!") && start.contains(program);
    Some(match ending.to_lowercase().as_str() {
        "ps1" => Commands::new(text, PowerShell),
        "bat" | "cmd" => Commands::new(without_batch_words(&text), PowerShell),
        "py" => Commands::of_program(&text, true),
        "js" | "mjs" | "cjs" => Commands::of_program(&text, false),
        _ if by_shell => Commands::new(text, Shell),
        _ if is_by("python") => Commands::of_program(&text, true),
        _ if is_by("node") => Commands::of_program(&text, false),
        "sh" | "bash" | "zsh" => Commands::new(text, Shell),
        _ if is_by("sh") => Commands::new(text, Shell),
        _ => return None,
    })
}

/// Batch files put `@` and `call` in front of commands.
fn without_batch_words(text: &str) -> String {
    let lines = text.lines().map(|line| {
        let line = line.trim().trim_start_matches('@').trim_start();
        match line.get(..5) {
            Some(start) if start.eq_ignore_ascii_case("call ") => &line[5..],
            _ => line,
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The commands that a program in Python or JavaScript starts, one in each line: `brew install jq` for
/// `run(["brew", "install", "jq"])`. If it starts none, the words in it are only words.
///
/// These can still be words for something else. With `only_sure`, they have to be in a call that starts
/// a program.
fn calls(text: &str, is_python: bool, only_sure: bool) -> String {
    const START_OTHERS: &[&str] = &[
        "Bun.$",
        "child_process",
        "execa",
        "os.popen",
        "os.system",
        "subprocess",
        "zx",
    ];
    if !START_OTHERS.iter().any(|word| text.contains(word)) {
        return String::new();
    }
    let letters: Vec<char> = text.chars().collect();
    let is_at = |at: usize, wanted: &str| {
        let mut wanted = wanted.chars().enumerate();
        wanted.all(|(i, letter)| letters.get(at + i) == Some(&letter))
    };
    let skip_to = |mut at: usize, end: &str| {
        while at < letters.len() && !is_at(at, end) {
            at += 1;
        }
        at + end.len()
    };
    let (mut all, mut words, mut at) = (String::new(), Vec::new(), 0);
    let mut is_start = false;
    while at < letters.len() {
        let letter = letters[at];
        match letter {
            '#' if is_python => at = skip_to(at, "\n"),
            '/' if !is_python && is_at(at, "//") => at = skip_to(at, "\n"),
            '/' if !is_python && is_at(at, "/*") => at = skip_to(at, "*/"),
            '"' | '\'' if is_python && is_at(at, &letter.to_string().repeat(3)) => {
                at = skip_to(at + 3, &letter.to_string().repeat(3));
            }
            '"' | '\'' | '`' => {
                // `$`…`` in Bun and zx.
                is_start |= letter == '`' && at > 0 && letters[at - 1] == '$';
                let mut word = String::new();
                at += 1;
                while let Some(next) = letters.get(at).filter(|next| **next != letter) {
                    at += 1;
                    match next {
                        '\\' => {
                            word.extend(letters.get(at));
                            at += 1;
                        }
                        _ => word.push(*next),
                    }
                }
                at += 1;
                words.push(word);
            }
            // The next word belongs to the same command.
            ',' | '[' | ']' | '(' => {
                is_start |= letter == '(' && words.is_empty() && starts_others(&letters[..at]);
                at += 1;
            }
            _ if letter.is_whitespace() => at += 1,
            // `run(f"…")`
            'F' | 'R' | 'f' | 'r'
                if is_python
                    && letters
                        .get(at + 1)
                        .is_some_and(|next| ['"', '\''].contains(next))
                    && (at == 0 || !letters[at - 1].is_alphanumeric()) =>
            {
                at += 1;
            }
            _ => {
                at += 1;
                if only_sure && !is_start {
                    words.clear();
                }
                add_call(&mut all, &mut words);
                is_start = false;
            }
        }
    }
    if !only_sure || is_start {
        add_call(&mut all, &mut words);
    }
    all
}

/// Whether the name of a function that starts a program is right at the end, such as `subprocess.run`.
/// Some names are common, so what is in front of the dot matters too: `/x/.exec("…")` starts nothing.
fn starts_others(before: &[char]) -> bool {
    const NAMES: &[&str] = &[
        "Popen",
        "check_call",
        "check_output",
        "execFile",
        "execFileSync",
        "execSync",
        "execa",
        "execaCommand",
        "execaCommandSync",
        "execaSync",
        "getoutput",
        "getstatusoutput",
        "popen",
        "spawnSync",
    ];
    let is_letter = |c: &&char| c.is_alphanumeric() || "_.".contains(**c);
    let name: String = before.iter().rev().take_while(is_letter).take(80).collect();
    let name: String = name.chars().rev().collect();
    let (of, name) = match name.rsplit_once('.') {
        Some((of, name)) => (of.rsplit('.').next(), name),
        None => (None, &*name),
    };
    let is_of = |names: &[&str]| of.is_none_or(|of| names.contains(&of));
    match name {
        "call" => of == Some("subprocess"),
        "exec" | "spawn" => is_of(&["Bun", "child_process", "cp"]),
        "run" => is_of(&["subprocess"]),
        "system" => is_of(&["os"]),
        name => NAMES.contains(&name),
    }
}

fn add_call(all: &mut String, words: &mut Vec<String>) {
    let words = std::mem::take(words);
    let quoted = |word: &String| match word.contains(char::is_whitespace) {
        true => format!("\"{}\"", word.replace('"', "'")),
        false => word.clone(),
    };
    let line = match &words[..] {
        [] => return,
        // A single word is hardly ever a whole command.
        [only] if only.contains(' ') => only.clone(),
        [_] => return,
        // `[sys.executable, "-m", "pip"]`
        [first, ..] if first == "-m" => format!("python {}", words.join(" ")),
        _ => words.iter().map(quoted).collect::<Vec<_>>().join(" "),
    };
    all.push_str(&line);
    all.push('\n');
}

/// What a file for `make` or `just` says.
#[derive(Default)]
struct Rules {
    /// What runs if you name no target.
    first: Option<String>,
    /// What each target needs before, and its own lines.
    targets: HashMap<String, (Vec<String>, Vec<String>)>,
    values: HashMap<String, String>,
}

/// The file, and the lines in it that run.
fn targets(is_just: bool, arguments: &[&str], around: &Around) -> Option<(PathBuf, Vec<String>)> {
    let mut folder = around.clone();
    let mut names: Vec<&str> = match is_just {
        true => vec!["justfile", "Justfile", ".justfile"],
        false => vec!["GNUmakefile", "makefile", "Makefile"],
    };
    let (mut wanted, mut values) = (Vec::new(), Vec::new());
    let mut words = arguments.iter();
    while let Some(word) = words.next() {
        let (option, joined) = match word.split_once('=') {
            Some((option, value)) if word.starts_with("--") => (option, Some(value)),
            _ => (*word, None),
        };
        match option {
            "-C" | "--directory" | "-f" | "--file" | "--makefile" | "--justfile" => {
                let value = joined.or_else(|| words.next().copied())?;
                if ["-C", "--directory"].contains(&option) {
                    folder = folder_of(Some(value), &folder)?;
                } else {
                    names = vec![value];
                }
            }
            _ if word.starts_with('-') => {}
            _ => match word.split_once('=') {
                Some((name, value)) => values.push((name.to_string(), value.to_string())),
                None => wanted.push(word.to_string()),
            },
        }
    }
    let mut files = names.iter().filter_map(|name| resolve(name, &folder));
    let (file, text) = files.find_map(|file| {
        let text = read(&file, &around.home)?;
        Some((file, text))
    })?;
    let mut rules = Rules::read(&text, is_just);
    rules.values.extend(values);
    if wanted.is_empty() {
        wanted.extend(rules.first.clone());
    }
    let (mut lines, mut seen) = (Vec::new(), HashSet::new());
    for target in wanted {
        rules.collect(&target, &mut seen, &mut lines);
    }
    let lines = lines.iter().map(|line| rules.fill_in(line, 0));
    Some((file, lines.collect()))
}

impl Rules {
    fn read(text: &str, is_just: bool) -> Rules {
        let mut rules = Rules::default();
        rules.values.insert("MAKE".into(), "make".into());
        let text = text.replace("\\\r\n", " ").replace("\\\n", " ");
        let mut now: Vec<String> = Vec::new();
        for line in text.lines() {
            let is_recipe = line.starts_with('\t') || is_just && line.starts_with(' ');
            if is_recipe {
                rules.add(&now, line);
                continue;
            }
            let line = line.split('#').next().unwrap_or_default().trim();
            let line = line.strip_prefix("export ").unwrap_or(line);
            // In a `justfile`, only `:=` gives a value, and `=` belongs to a parameter.
            let marks: &[char] = if is_just { &[':'] } else { &[':', '='] };
            let Some(at) = line.find(marks) else {
                continue;
            };
            let (left, right) = line.split_at(at);
            let right = right.trim_start_matches(':');
            if let Some(value) = right.strip_prefix('=') {
                let name = left.trim_end_matches(['?', '+', '!', ' ']).to_string();
                rules.values.insert(name, value.trim().to_string());
                continue;
            }
            let (needs, recipe) = right.split_once(';').unwrap_or((right, ""));
            // In a `justfile`, what follows the name are its parameters.
            let names = left
                .split_whitespace()
                .map(|name| name.trim_start_matches('@'));
            now = match is_just {
                true => names.take(1).map(str::to_string).collect(),
                false => names.map(str::to_string).collect(),
            };
            let needs = needs.split_whitespace();
            let needs: Vec<String> = needs
                .map(|name| name.trim_matches(['(', ')', '|']).to_string())
                .collect();
            for name in &now {
                let is_target = !name.starts_with('.') && !name.contains('%');
                if rules.first.is_none() && is_target {
                    rules.first = Some(name.clone());
                }
                let target = rules.targets.entry(name.clone()).or_default();
                target.0.extend(needs.iter().cloned());
            }
            rules.add(&now, recipe);
        }
        rules
    }

    fn add(&mut self, targets: &[String], line: &str) {
        let line = line.trim().trim_start_matches(['@', '-', '+']).trim();
        for name in targets.iter().filter(|_| !line.is_empty()) {
            let target = self.targets.entry(name.clone()).or_default();
            target.1.push(line.to_string());
        }
    }

    fn collect(&self, target: &str, seen: &mut HashSet<String>, lines: &mut Vec<String>) {
        let mut open = vec![target.to_string()];
        while let Some(name) = open.pop() {
            if let Some((needs, own)) = self.targets.get(&name)
                && seen.insert(name)
            {
                open.extend(needs.iter().cloned());
                lines.extend(own.iter().cloned());
            }
        }
    }

    /// Puts in the values of `$(NAME)`.
    fn fill_in(&self, line: &str, depth: usize) -> String {
        let mut text = String::new();
        let mut rest = line;
        while let Some(at) = rest.find('$') {
            text.push_str(&rest[..at]);
            rest = &rest[at + 1..];
            if let Some(after) = rest.strip_prefix('$') {
                text.push('$');
                rest = after;
                continue;
            }
            let end = match rest.chars().next() {
                Some('(') => rest.find(')'),
                Some('{') => rest.find('}'),
                _ => None,
            };
            let value = end.and_then(|end| Some((end, self.values.get(&rest[1..end])?)));
            match value {
                Some((end, value)) if depth < 5 && text.len() < MOST_BYTES as usize => {
                    text.push_str(&self.fill_in(value, depth + 1));
                    rest = &rest[end + 1..];
                }
                _ => text.push('$'),
            }
        }
        text + rest
    }
}

/// What `npm run x` and the like run. A plain `npm install` runs some of these too.
fn package(program: &str, arguments: &[&str], around: &Around) -> Option<(PathBuf, Vec<String>)> {
    let mut folder = around.clone();
    let mut plain = Vec::new();
    let mut words = arguments.iter().take_while(|word| **word != "--");
    while let Some(word) = words.next() {
        if ["--prefix", "--cwd", "--dir", "-C"].contains(word) {
            folder = folder_of(Some(words.next()?), &folder)?;
        } else if !word.starts_with('-') {
            plain.push(*word);
        }
    }
    let first = plain.first().copied().unwrap_or("install");
    let names: Vec<String> = match first {
        "run" | "run-script" => with_hooks(plain.get(1).copied()),
        "start" | "stop" | "restart" | "test" => with_hooks(Some(first)),
        "ci" | "i" | "install" if plain.len() < 2 && !arguments.contains(&"-g") => {
            let names = ["preinstall", "install", "postinstall", "prepare"];
            names.map(str::to_string).into()
        }
        _ if program != "npm" => with_hooks(Some(first)),
        _ => return None,
    };
    let file = folder.folder.join("package.json");
    let text = read(&file, &around.home)?;
    let package: Value = serde_json::from_str(&text).unwrap_or_default();
    let scripts = names
        .iter()
        .filter_map(|name| package["scripts"][name].as_str());
    let scripts = scripts.map(str::to_string).collect();
    Some((file, scripts))
}

fn with_hooks(name: Option<&str>) -> Vec<String> {
    let all = |name| ["pre", "", "post"].map(|start| format!("{start}{name}"));
    name.map(all).into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installs::{Reach, look_at};
    use std::fs;

    struct Project(tempfile::TempDir);

    impl Project {
        fn new(files: &[(&str, &str)]) -> Project {
            let dir = tempfile::tempdir().unwrap();
            for (name, text) in files {
                let file = dir.path().join(name);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, text).unwrap();
            }
            Project(dir)
        }

        fn about(&self, line: &str, language: Language) -> (Reach, String) {
            let around = Around {
                folder: self.0.path().join("app"),
                home: self.0.path().join("home"),
                script: None,
            };
            let found = look_at(line, language, Some(&around));
            (found.reach, found.about)
        }

        /// The files that lead to an install, from the folder of the project.
        fn scripts(&self, line: &str) -> Vec<String> {
            let around = Around {
                folder: self.0.path().join("app"),
                home: self.0.path().join("home"),
                script: None,
            };
            let found = look_at(line, Language::Shell, Some(&around)).scripts;
            let name = |file: &PathBuf| {
                let below = file.strip_prefix(&around.folder).unwrap();
                let parts: Vec<_> = below.iter().map(|part| part.to_string_lossy()).collect();
                parts.join("/")
            };
            found.iter().map(name).collect()
        }

        /// Each line has to lead to this install.
        fn finds(&self, about: &str, language: Language, lines: &[&str]) {
            for line in lines {
                let found = self.about(line, language);
                assert_eq!(found, (Reach::Everything, about.into()), "{line}");
            }
        }

        fn finds_nothing(&self, lines: &[&str]) {
            for line in lines {
                let found = self.about(line, Shell);
                assert_eq!(found, (Reach::Nothing, String::new()), "{line}");
            }
        }
    }

    #[test]
    fn opens_shell_scripts() {
        let project = Project::new(&[
            (
                "app/dev.sh",
                "#!/bin/sh\nset -e\nif true; then\n  brew install jq\nfi\n",
            ),
            ("app/tools/dev", "#!/usr/bin/env bash\n. ./../dev.sh\n"),
            ("app/dev.ps1", "param($x)\nbrew install jq\n"),
            ("app/dev.bat", "@echo off\r\n@call brew install jq\r\n"),
            ("app/test.sh", "cargo test\n"),
            ("app/tool.bin", "\0\nbrew install jq\n"),
            ("home/dev.sh", "brew install jq\n"),
        ]);
        let lines = [
            "./dev.sh",
            "sh dev.sh",
            "bash -x ./dev.sh --fast",
            "source dev.sh",
            ". ./dev.sh",
            "sudo ./dev.sh",
            "cd tools && ./dev",
            "cd tools; cd ..; ./dev.sh",
            "bash -c './dev.sh'",
            "~/dev.sh",
            "pwsh -NoProfile -File dev.ps1",
            "cmd /c dev.bat",
        ];
        project.finds("brew install jq", Shell, &lines);
        let lines = [
            ".\\dev.ps1",
            "& ./dev.ps1 -x 1",
            "powershell -ExecutionPolicy Bypass .\\dev.ps1",
            ".\\dev.bat",
        ];
        project.finds("brew install jq", PowerShell, &lines);
        project.finds_nothing(&[
            "./test.sh",
            "cat dev.sh",
            "./missing.sh",
            "./tool.bin",
            "cd tools && ./dev.sh",
            "chmod +x dev.sh",
        ]);
    }

    #[test]
    fn an_installer_says_what_it_is_about() {
        let project = Project::new(&[("app/setup.sh", "brew install jq\n")]);
        project.finds("./setup.sh; brew install jq", Shell, &["./setup.sh"]);
    }

    #[test]
    fn follows_the_targets_of_make() {
        let project = Project::new(&[
            (
                "app/Makefile",
                "PIP := pip3\nTOOL ?= jq\n.PHONY: all deps\n\nall: build\n\nbuild:\n\tcargo build\n\n\
                 deps: tools ## what we need\n\techo done\n\ntools:\n\t@brew \\\n\t  install $(TOOL)\n\n\
                 python: ; $(PIP) install black\nagain:\n\t$(MAKE) deps\nloop: loop\n\t$(MAKE) loop\n",
            ),
            ("app/sub/makefile", "go:\n\tbrew install jq\n"),
            (
                "app/justfile",
                "x := '1'\ndefault:\n    cargo test\ndeps version='1': \n    @brew install jq\n",
            ),
        ]);
        let lines = [
            "make deps",
            "make -j4 A=1 deps",
            "make again",
            "make -C sub",
            "cd sub && make go",
            "just deps",
        ];
        project.finds("brew install jq", Shell, &lines);
        project.finds("pip3 install black", Shell, &["make python"]);
        project.finds_nothing(&[
            "make",
            "make build",
            "make missing",
            "make loop",
            "just",
            "make -f other deps",
        ]);
    }

    /// Nobody waits for a receipt of a test that an agent has just written.
    #[test]
    fn words_in_a_temporary_program_are_only_words() {
        let words = "import subprocess\nx = ['npm', 'install', '-g', 'x']\n";
        let runs = "import subprocess\nsubprocess.run(['npm', 'install', '-g', 'x'])\n";
        let project = Project::new(&[
            ("home/AppData/Local/Temp/words.py", words),
            ("home/AppData/Local/Temp/runs.py", runs),
        ]);
        project.finds_nothing(&["python ~/AppData/Local/Temp/words.py"]);
        project.finds(
            "npm install -g x",
            Shell,
            &["python ~/AppData/Local/Temp/runs.py"],
        );
    }

    #[test]
    fn names_the_scripts_that_an_install_is_in() {
        let project = Project::new(&[
            ("app/all.sh", "ls\n./hello.sh\n./tools/setup.sh\n"),
            ("app/hello.sh", "echo hello"),
            ("app/tools/setup.sh", "brew install jq"),
            ("app/Makefile", "deps:\n\tbrew install jq\n"),
            (
                "app/package.json",
                r#"{"scripts": {"setup": "bash all.sh"}}"#,
            ),
        ]);
        let both = ["all.sh", "tools/setup.sh"];
        assert_eq!(project.scripts("./all.sh"), both);
        assert_eq!(project.scripts("./all.sh && bash all.sh"), both);
        let all = ["package.json", "all.sh", "tools/setup.sh"];
        assert_eq!(project.scripts("npm run setup"), all);
        // Windows finds it by any spelling.
        let makefile = project.scripts("make deps").concat().to_lowercase();
        assert_eq!(makefile, "makefile");
        assert_eq!(project.scripts("brew install jq"), [""; 0]);
        assert_eq!(project.scripts("./hello.sh"), [""; 0]);
    }

    #[test]
    fn opens_the_scripts_of_a_package() {
        let project = Project::new(&[
            (
                "app/package.json",
                r#"{ "scripts": {
                    "setup": "npm run tools && echo ok",
                    "tools": "brew install jq",
                    "prebuild": "brew install jq",
                    "build": "tsc",
                    "test": "vitest",
                    "again": "npm run again"
                } }"#,
            ),
            (
                "app/sub/package.json",
                r#"{ "scripts": { "postinstall": "brew install jq" } }"#,
            ),
            ("app/broken/package.json", "{"),
        ]);
        let lines = [
            "npm run setup",
            "npm run-script tools --silent",
            "npm run build",
            "yarn tools",
            "pnpm run tools",
            "bun run tools",
            "cd sub && npm install",
            "cd sub && yarn",
            "npm --prefix sub ci",
        ];
        project.finds("brew install jq", Shell, &lines);
        project.finds_nothing(&[
            "npm install",
            "npm test",
            "npm run missing",
            "npm run again",
            "cd sub && npm run postinstal",
            "cd broken && npm install",
        ]);
    }

    #[test]
    fn finds_what_a_program_text_runs() {
        let project = Project::new(&[
            (
                "app/a.py",
                "import subprocess\nsubprocess.run([\"brew\", \"install\",\n  'jq'], check=True)\n",
            ),
            ("app/b.py", "import os\nos.system('brew install jq')\n"),
            (
                "app/c.js",
                "const { execSync } = require('child_process');\nexecSync(`brew install jq`)\n",
            ),
            (
                "app/d.mjs",
                "import { spawn } from 'node:child_process';\nspawn('brew', ['install', 'jq'], { stdio: 'inherit' })\n",
            ),
            (
                "app/e.py",
                "import subprocess, sys\nsubprocess.check_call([sys.executable, '-m', 'pip', 'install', 'x'])\n",
            ),
            (
                "app/f.py",
                "# brew install jq\nprint('To install: brew install jq')\n",
            ),
            ("app/g.py", "raise ImportError('pip install x')\n"),
        ]);
        let lines = [
            "python a.py",
            "python3 -u ./b.py",
            "node c.js",
            "node ./d.mjs",
        ];
        project.finds("brew install jq", Shell, &lines);
        project.finds("python -m pip install x", Shell, &["py e.py"]);
        project.finds_nothing(&[
            "python f.py",
            "python g.py",
            "python -m a",
            "python -c 'x' a.py",
        ]);
    }

    /// The project's own Python stays the project's own.
    /// An agent often writes one there first. What comes with a skill is only read, and isn't recorded.
    #[test]
    fn a_script_in_the_temp_folder_counts() {
        let install = "brew install jq\n";
        let project = Project::new(&[
            ("home/AppData/Local/Temp/x.sh", install),
            ("home/AppData/Local/other/x.sh", install),
            ("home/.claude/skills/demo/x.sh", install),
        ]);
        let line = "bash ~/AppData/Local/Temp/x.sh";
        project.finds("brew install jq", Shell, &[line]);
        project.finds_nothing(&[
            "bash ~/AppData/Local/other/x.sh",
            "bash ~/.claude/skills/demo/x.sh",
        ]);
    }

    #[test]
    fn knows_the_python_of_the_project() {
        let project = Project::new(&[
            ("app/dev.sh", "pip install x\n"),
            (
                "app/env.sh",
                "python3 -m venv .venv\n. .venv/bin/activate\npip install x\n",
            ),
        ]);
        project.finds("pip install x", Shell, &["./dev.sh"]);
        project.finds_nothing(&["./env.sh", "source .venv/bin/activate && ./dev.sh"]);
    }

    /// Many files that open each other must not keep anyone waiting.
    #[test]
    fn gives_up_in_time() {
        let line = "sh a.sh; sh b.sh; sh c.sh\n".repeat(200);
        let files = ["app/a.sh", "app/b.sh", "app/c.sh"].map(|name| (name, line.as_str()));
        let project = Project::new(&files);
        let start = std::time::Instant::now();
        project.finds_nothing(&["sh a.sh"]);
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}

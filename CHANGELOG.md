# Changelog

<!-- The release only starts with a date here, as in: ## 0.1.0 (2026-12-31) -->

## 0.3.0 (2027-01-01)

- **Could it take control?** A receipt starts with signs that something in the install could take control of your
  computer: a program for remote control, something unsigned or scrambled that starts by itself, a new account or SSH
  key, and what Microsoft Defender has found or was told to leave out.
  It looks at every part of a command, and says so if it can't tell what something new runs.
- **Stop it before it runs.** After `whatgotin auto block on`, it reads each command of Claude Code first, and the
  scripts that it starts. It stops those that would turn off a protection, set up remote control, let in a new SSH key,
  give an account admin rights or run scrambled text. It is off unless you turn it on, and it asks in a terminal
  before it goes off again.
- `check` looks for the same signs without an install. It says what to do, and what it couldn't look at.
- `trust` doesn't show a sign again that you know. It asks first, and only in a terminal.
- A receipt says who ran the install, in which folder, and from which script.
- After a removal, it says what that can't undo if there were such signs.
- A receipt names the commands that an install adds to your settings of Claude Code, because Claude Code runs them by
  itself from then on. `remove` leaves them there, and tells you to take them out yourself.
- **Fixed:** `remove --yes` could take new files of your own that appeared during an install, such as a script in
  `~/.local/bin`. Now it keeps what nothing ties to the install. Without `--yes`, it asks about those on their own.
- **Fixed:** with admin rights, `remove` could start an uninstaller that any program could have changed. Now it only
  starts those of an administrator, and tells you to run it again without admin rights for the others.
- An install that is handed on, as in `Start-Process powershell -ArgumentList "..."`, gets a receipt too. So does one in
  a script in the `Temp` folder of Windows, and one with a version, such as `cargo install ripgrep --version 13.0.0`.

## 0.2.0 (2026-12-29)

- **Automatic receipts in Claude Code.** After `whatgotin auto on`, an install that it runs gets a receipt by
  itself. It never changes or stops a command. `whatgotin auto off` ends it.
- `start` and `stop` record everything in between, for installs with more than one command.
- It looks at every built-in drive now, so it also finds `D:\Android` or `/srv/app`. What changed there is listed
  as "Elsewhere". Only completely new folders can be removed, and `remove` asks about each one.
- Much faster. On a laptop with 730,000 files and folders, each look at the computer took 4.3 seconds and now
  takes 2.5. Comparing two of them took 6.4 seconds and now takes less than 0.1. The rest of the drives, with
  170,000 more, adds less than a second.
- A receipt says what can run without you starting it: when you sign in, at set times or in the background.
- `show --markdown` prints a receipt for an issue or a chat, without your user name.
- `owns ~/.zshrc` shows the lines that each install wrote there.
- On macOS and Linux, jobs of cron are recorded and removed too.
- Skills, commands and helpers for agents, such as in `~/.claude/skills`, are named one by one.
- **An install inside a script is noticed too**: in shell, PowerShell and batch files, a `Makefile` or `justfile`,
  `package.json`, and Python or JavaScript files that start other commands. Also if the agent writes the script and
  runs it with the same command, or if the install is inside an `if`, a `try` or a loop.
- Packages for a Node, Python or Ruby from fnm, mise, asdf, Volta, nvm-windows, pyenv, rbenv or conda, and those of
  pnpm, Yarn and Bun, count as part of the install. So do extensions of VS Code and similar editors, and PowerShell
  modules.
- On Windows, apps from the Microsoft Store are recorded, and removed with Windows' own command.
- If a browser is what you install, its folder is a part of the install.
- A new folder right in your home folder needs a clue now, such as its name or a new PATH entry. It could be your own
  work.
- If something is new and nothing ties it to the install, an automatic recording says so. It used to say nothing.
- Receipts and removals count the packages of an `npm install`, like npm does. What stays in npm's download cache has
  a line of its own, and no longer looks like a part of the install that was left behind.
- If you ask for a tool and its receipt has another name, you are told which one it is.
- If you stop an install with Ctrl+C, you get a receipt of what it did until then. Before, that sometimes stopped
  `whatgotin` as well, and the receipt was missing.
- `remove` says so if there is nobody to answer its question, such as when an agent runs it.
- **Removed: the library of well-known tools**, and with it `list --library`. `remove` only reverses installs that
  `whatgotin` has recorded.
- A command that is typed wrong now ends with the exit code 1 instead of 2. For Claude Code, 2 would mean that a
  command may not run.

## 0.1.0 (2026-12-24)

The first version, for Windows, macOS and Linux.

- `run` records what an install changes: files, shell profiles, the PATH, services, startup entries,
  packages, and the registry on Windows. It warns about new SSH keys.
- `show`, `list` and `owns` tell you what came from where.
- `remove` reverses an install. It shows everything first, moves files to the trash, and keeps what may
  be yours.
- A library of well-known tools, so that `remove` also works for those that you installed before.
- `setup` puts `whatgotin` on your PATH. It shows what it will change first, and saves a receipt of that, so
  that `remove whatgotin` takes it away again. On Windows, a double-click on the program starts it.
- One command to install it, for Windows and for macOS and Linux.

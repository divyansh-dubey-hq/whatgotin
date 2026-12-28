# whatgotin

**Your AI assistant says: "Just run this command." So you do. But what did it change on your computer?**

![An install runs behind whatgotin. A receipt comes out: three files in ~/.bun and seven new lines in ~/.zshrc. Then "whatgotin remove bun" crosses all of it out and stamps it REMOVED.](site/demo.gif)

Put `whatgotin` in front of the command. It records the install, shows you the files, shell profiles,
PATH entries and services that came with it, and can reverse it:

```sh
whatgotin run --name bun "curl -fsSL https://bun.com/install | bash"
whatgotin remove bun
```

With Claude Code, it can do that [by itself](#automatic-receipts-in-claude-code): whatever the agent installs
on your computer gets a receipt, and you don't have to think of it.

It works on Windows, macOS and Linux, and just as well for commands from a tutorial or a colleague. It can
also remove [well-known tools](#tools-you-already-had) that were there before it.

It doesn't decide for you whether a command is safe. It runs it, and then shows you what it did. See
[Limits](#limits).

## Get it

On Windows, open PowerShell and run:

```powershell
irm https://github.com/divyansh-dubey-hq/whatgotin/releases/latest/download/install.ps1 | iex
```

That's the easiest way there. If you download `whatgotin.exe` with a browser and double-click it, Windows
[warns you about it](#by-hand), because it isn't signed.

On macOS and Linux:

```sh
curl -fsSL https://github.com/divyansh-dubey-hq/whatgotin/releases/latest/download/install.sh | sh
```

Yes, that is exactly the kind of command this page is about. So here is what it does: it downloads the
newest release for your system, compares its checksum, and starts `whatgotin setup`. That shows you what it
will change, and asks first. The scripts are short, so read them if you like: [`install.ps1`](install.ps1)
and [`install.sh`](install.sh).

```text
whatgotin isn't set up on this computer yet.

This will:
  Create    ~/AppData/Local/Programs/whatgotin/whatgotin.exe  (3.1 MB)
  Add       ~/AppData/Local/Programs/whatgotin to your PATH

Set it up? [y/N] y

Done. Open a new terminal and type: whatgotin
To take it away again: whatgotin remove whatgotin
```

On macOS and Linux it goes to `~/.local/bin`. If that isn't on your PATH yet, your shell profile gets one
new line. It never needs admin rights.

The setup is the first install that `whatgotin` records. So `whatgotin show whatgotin` shows what it changed,
and `whatgotin remove whatgotin` takes it all away again. Only the folder with your receipts stays, and it
tells you where that is.

### By hand

You can also take the file for your system from the
[newest release](https://github.com/divyansh-dubey-hq/whatgotin/releases):

| System | File |
| --- | --- |
| Windows | `whatgotin.exe` |
| macOS, Apple chip | `whatgotin-aarch64-apple-darwin.tar.gz` |
| macOS, Intel chip | `whatgotin-x86_64-apple-darwin.tar.gz` |
| Linux, Intel or AMD | `whatgotin-x86_64-unknown-linux-musl.tar.gz` |
| Linux, ARM | `whatgotin-aarch64-unknown-linux-musl.tar.gz` |

On Windows, double-click it, and it offers to set itself up. On macOS and Linux, unpack it and run
`./whatgotin setup` in its folder. You don't have to set it up: it also works from any folder as it is.

The programs aren't signed, so your system warns you the first time if you downloaded one with a browser:

- **Windows** says "Windows protected your PC" when you double-click `whatgotin.exe`. Use the terminal
  instead, and it doesn't come up: either with the PowerShell command [at the top](#get-it), or by running
  `.\whatgotin.exe setup` in the folder with your download. Or click "More info", then "Run anyway".
- **macOS** says that it can't check the program. Take the mark off that it puts on downloads:
  `xattr -d com.apple.quarantine whatgotin`

To make sure that your download is complete and unchanged, compare its checksum with the one in
`SHA256SUMS`: with `Get-FileHash <file>` on Windows, `shasum -a 256 <file>` on macOS, or
`sha256sum <file>` on Linux. The two commands above do that for you. You can also
[build it yourself](#build-it-from-source).

## Example

Here is a small `install.sh`. It adds a program, and a line in your shell profile:

```sh
mkdir -p ~/.greet/bin
echo 'echo "Hello!"' > ~/.greet/bin/greet
echo 'export PATH="$HOME/.greet/bin:$PATH"' >> ~/.bashrc
```

Put `whatgotin run` in front of the install command to record it. (To try this on Windows, use Git Bash.)

```console
$ whatgotin run --name greet sh install.sh
whatgotin: looking at your computer before the install...
whatgotin: looking at what changed...

  Added     1 folder    ~/.greet  (1 file)
  Changed   ~/.bashrc   +1 line

  Saved as "greet". To reverse all of this: whatgotin remove greet
```

Look at every file and every line:

```console
$ whatgotin show greet --full
greet

Commands
  sh install.sh

Added
  ~/.greet
  ~/.greet/bin
  ~/.greet/bin/greet  (14 B)

Changed ~/.bashrc   +1 line
  + export PATH="$HOME/.greet/bin:$PATH"
```

And reverse it:

```console
$ whatgotin remove greet
whatgotin: looking at your computer...

This will:
  Trash     ~/.greet  (1 file, 14 B)
  Restore   ~/.bashrc  to how it was before
            - export PATH="$HOME/.greet/bin:$PATH"

Go ahead? [y/N] y


Completely removed "greet".

The files are in the trash, in case you want something back.

Its record and backups are kept. To delete those too: whatgotin forget greet
```

Your own work stays. Say you had put notes in that folder, and added a line of your own to
`.bashrc`. Then `remove` would have shown this instead:

```console
This will:
  Trash     ~/.greet/bin  (1 file, 14 B)
  Edit      ~/.bashrc  (take out 1 added line)
            - export PATH="$HOME/.greet/bin:$PATH"

These will stay:
  ~/.greet/my-notes.txt  (5 B)  appeared after the install
```

## Automatic receipts in Claude Code

An agent runs many commands, and you don't put anything in front of them. So let it happen by itself:

```sh
whatgotin auto on
```

From then on, Claude Code starts `whatgotin` before and after each command. Nearly all of them go by without
notice. If one installs something on your computer, such as `npm install -g`, `brew install`, `winget install`
or `curl ... | sh`, or puts a program into a folder like `~/.local/bin`, you get a receipt:

```text
whatgotin has recorded this install:
  Added     1 folder    ~/.bun  (3 files)
  Changed   ~/.zshrc   +7 lines

  Saved as "bun". To reverse all of this: whatgotin remove bun
```

- **It never changes a command, never stops one, and never answers a question about permissions for you.**
- `whatgotin auto on` shows what it will add to `~/.claude/settings.json`, and asks first. `whatgotin auto off`
  takes exactly that out again, and `whatgotin auto` tells you whether it's on.
- Claude only hears the name of the receipt, which comes from its own command. It doesn't get names of files
  or anything else that an installer could choose, because there could be instructions for it in there.
- Installs into your project, such as `npm install` without `-g`, aren't recorded. Git is better at that.
- An install that you interrupt is saved as "incomplete". One that you refuse leaves no receipt, unless
  something else changed on your computer before your next message. Claude Code doesn't say which it was.
- If two installs run at the same time, they share a receipt. If the other one is in another session, you are
  told that the receipt has to wait for it.
- For an install, it looks at your computer twice. On a laptop with 900,000 files and folders that takes 3 to
  5 seconds each time, and longer for the first one after a restart. For any other command, all of it together
  takes about 0.04 seconds.

It goes by what the command says. So it misses an install that is hidden in something else, such as a script of
your project or `make setup`. Use `run` for those, or put `start` and `stop` around them.

**Other agents** can use `whatgotin run` too. Put a line like this into the file with their instructions, such as
`AGENTS.md`:

```text
To install something on this computer, always use: whatgotin run --name <tool> "<install command>"
```

## Commands

The saved record of an install is called a receipt.

- **`whatgotin setup`** puts the program in a folder of its own and on your PATH. It shows what it will
  change and asks first. With `--yes` or `-y` it doesn't ask. A newer version replaces the old one.
- **`whatgotin run <command>`** runs an install and saves a receipt of what it changed.
  Put quotes around a command that contains `|` or `&&`:
  `whatgotin run "curl -fsSL https://example.com/install.sh | sh"`
- **`whatgotin start`** and **`whatgotin stop`** record everything in between, if more than one command
  belongs together. `start` can have a `--name`.
- **`whatgotin auto on`** records what [Claude Code installs](#automatic-receipts-in-claude-code), and
  `whatgotin auto off` ends that.
- **`whatgotin finish`** saves the receipt of an install that was cut off, for example by a restart.
  With `--discard` it throws the unfinished record away instead, and removes nothing.
- **`whatgotin list`** lists your receipts. With `--library` it lists the tools that it can remove without
  one.
- **`whatgotin show <name>`** shows what an install added and changed.
  With `--full` it lists every file. With `--markdown` you can paste it into an issue or a chat: it says `~`
  instead of your home folder, so your user name isn't in there. It also leaves out the names of files
  elsewhere that may be your own work.
- **`whatgotin owns <path>`** says which install a file or folder came from. For a shell profile, such as
  `whatgotin owns ~/.zshrc`, it also shows the lines that each install wrote.
- **`whatgotin remove <name>`** reverses an install. It shows what will happen and asks first.
  With `--yes` or `-y` it doesn't ask, and still keeps anything that may be yours, also new folders
  [elsewhere](#the-rest-of-your-drives).
- **`whatgotin forget <name>`** deletes the record and backups of an install that you have removed.
  Without a name, it deletes all of those. This is for good, so it asks first. On macOS and Linux it
  doesn't work with `sudo`.

`run` has these options. Put them before the install command.

| Option | What it does |
| --- | --- |
| `--name <NAME>` | Names the receipt. Without it, `run` suggests a name and asks. |
| `--add-to <NAME>` | Adds the changes to a receipt you already have. Useful for updates and plugins. |
| `--wait` | Waits for you to press Enter before looking at what changed. |
| `--shell <SHELL>` | Sets the shell for quoted commands. The default is PowerShell on Windows and `$SHELL` elsewhere. |
| `--json` | Prints the receipt as JSON, for scripts. |

`list`, `show` and `owns` also have `--json`.

## Tools you already had

`whatgotin` has a library of well-known tools, so that `remove` also works for one that you never
recorded, such as `whatgotin remove node`. If you do have a receipt for it, that comes first, also if you
type another name of the same tool.

`whatgotin list --library` shows which tools it knows on your system. On macOS that is only Bun and Deno so
far. The others follow.

The library can't know everything about your computer, so it is more careful than a receipt:

- It says that the install wasn't recorded, and shows the list first, as always.
- It asks about each place that may hold your own data, one at a time. With `--yes`, all of those stay.
- A link to something else, such as Homebrew's own copy of the tool, counts as maybe yours too.
- If the tool has an uninstaller, that needs a yes of its own, because it deletes things for good and may
  take more than the list shows. So `--yes` doesn't work then.
- Lines in a shell profile only go if they are exactly what the tool writes, and you say yes for that
  file. You may have written them yourself.
- At the end it says "Removed what the library knows about ...", never "Completely removed".

It is a part of the program, so nothing has to be downloaded and no other program can change it. The
files are in [`library`](library), made by installing each tool on a throwaway machine.
[Adding a tool](CONTRIBUTING.md#add-a-tool-to-the-library) takes a few lines.

## What it watches

`whatgotin` looks at these places before and after the install, and compares:

| | Folders | System |
| --- | --- | --- |
| Windows | your home folder, `ProgramData`, `Program Files`, `Program Files (x86)` | PATH and other environment variables, services, scheduled tasks, startup entries, installed programs, registry keys of programs |
| macOS | your home folder, `/Library`, `/Applications`, `/usr/local`, `/opt`, `/etc` | startup items (launch agents and daemons), jobs of cron, Homebrew packages |
| Linux | your home folder, `/usr/local`, `/opt`, `/etc` | systemd services, jobs of cron, packages from apt, rpm and pacman |

If something can run without you starting it, the receipt says so, and when:

```text
  Can run   when you sign in: Ollama
            in the background: DemoService
```

### The rest of your drives

An install can also put things somewhere else, such as Android Studio in `D:\Android`. So `whatgotin` looks at
the rest of every built-in drive too. Nothing has to be set up for that. Your own work is on the same drives,
so what changed there has lines of its own:

```text
  Elsewhere 1 new folder  D:\Android  (81,040 files)
            2 other changes, maybe your own work. A removal leaves those alone
```

- **A completely new folder** can go with the install. `remove` asks about each one, with its whole path, and
  only a yes removes it. `--yes` doesn't count for these. It has to be at the top of a drive, be named after
  the tool, or be where something else of the install leads to, such as a new entry in the PATH. If a file in
  it was yours before, for example because you renamed the folder, it's only listed.
- **Anything else** is only listed. `whatgotin` never removes a new file in a folder that you already had.

It leaves out the folders of the system, such as `C:\Windows` or `/usr`, personal folders such as Documents,
the home folders of other people, USB sticks and network drives. On macOS it also leaves out all other disks,
and on Linux those with a file system of Windows.

If all of that takes longer than 30 seconds, for example on an old and very full disk, it goes on without the
drives that weren't done. The receipt then names them.

### Files and settings

It notes the name, size and date of each file, not what is in it. Shell profiles and a few other
small settings files, such as `.gitconfig` and `.npmrc`, are an exception. If an install changes one
of those, `whatgotin` keeps a copy of the old version, so that it can put it back. The other exception
is a few files for SSH, see below.

Receipts and copies stay on your computer. `whatgotin` itself never goes online. Only the two install
scripts download something: the program and its checksums.

### SSH keys

A key in `~/.ssh/authorized_keys` lets its owner sign in to your computer. So `whatgotin` also checks
whether an install added, changed or deleted a file in `.ssh` or up to three folders down, and warns you
if it did. It shows you new keys that let someone sign in. Only `known_hosts` and `known_hosts.old` are
left out, because `ssh` itself writes to them. On Windows, the file with the keys of administrators is
checked too.

It only reads the files named `authorized_keys`, `authorized_keys2`, `config`, `rc` and `environment`, and
the one for administrators. Of all others, such as your private keys, it only notes the size and date. So
don't give a private key one of those names. If it can't read or check something, for example because a
file is bigger than 1 MB, it says so.

It never changes any of these files, not even with `remove`. If you don't know a new key, take it out
yourself.

### Passwords

Commands and settings files can have passwords in them. `whatgotin` shows `[hidden]` instead of those
it recognises, so that you can paste its output into a bug report. It can't know every password, so
have a look before you share something. In settings files, what looks like it could be a command is shown
as it is, even with a password in it, because you should see what it does before you agree to it.

The saved receipt and the copies of your settings files are complete, because `remove` needs them. So
the value of a new environment variable is in there too, even if it is a password. They stay on your
computer until you delete them with `forget`.

## What it never touches

It never removes anything from these folders, and apart from the check for SSH keys it doesn't look in
them:

- `.ssh` and `.gnupg`
- Documents, Desktop, Downloads, Pictures, Music, and Videos or Movies
- OneDrive, Dropbox, Google Drive and iCloud folders in your home folder

The same goes for folders with these names at the top of a drive, such as `D:\Documents`.

So if an installer puts something there, the receipt doesn't show it. There are two exceptions: the
check for SSH keys, and your PowerShell profile, which Windows keeps in Documents. `remove` can take the
install's lines out of that profile again.

It also never removes:

- files outside the watched places, apart from new folders [elsewhere](#the-rest-of-your-drives) that you
  agree to one by one
- files behind a link to another place. With admin rights, it doesn't read or change settings files behind
  such a link either
- changes that probably came from other programs, such as an update of Windows at the same time. The
  receipt lists them as "Unsure"
- things your computer needs, such as Windows' own PATH entries or the `systemd` package

## How it removes

- **Files go to the system trash**, such as the Recycle Bin. `whatgotin` doesn't delete them for good. If
  the Recycle Bin is turned off, or a file is too big for it, that file stays and `remove` tells you.
- **Programs with their own uninstaller** are removed with that. You see its command with the full path
  first, and it runs after you say yes. If it can't be found, `remove` leaves it to you. With admin
  rights, check that you trust that path before you say yes, because other programs may be able to
  write there. Packages are removed with their package manager. Uninstallers and package managers may
  delete files for good.
- **Files that appeared or changed after the install** stay, unless you say yes to a second question.
- **Shell profiles** go back to how they were. If you edited one since, only the install's own
  changes are undone. You see the lines first: `+` is written, `-` is taken out. If the saved copy was
  changed in the meantime, it isn't used.
- **Things that two receipts share** stay until you remove the second one.
- **A registry key** also stays while there is something of another program in it.
- **If it needs admin rights**, it stops and tells you how to run it again. It never asks for them by
  itself.
- **With admin rights**, you have to read the list if the removal changes more than your own things.
  `--yes` doesn't work then, because any program on your computer could have changed the receipt.
- **With `sudo`**, a service of your own that can't be stopped stays. Run the removal once more without
  `sudo` to finish it.

## Limits

- It is not a virus scanner, and it can't clean up after harmful software. An installer that wants to
  hide something from it can. For example, it doesn't notice a changed file that has kept its size and
  date.
- It only knows installs that you recorded with it, and the tools in its library. The library knows the
  usual places. If you chose another folder during an install, it can only find the tool's uninstaller.
- What an install overwrote or deleted can't be brought back. Only shell profiles and the other small
  settings files can.
- It doesn't see changes in the folders of the system, such as `C:\Windows`, or on USB sticks and network
  drives.
- If you make a new folder at the top of a drive while something installs, it looks like a part of the install.
  `remove` asks before it goes.
- If something else adds files at the same time, those can end up in the receipt too. Read what `remove`
  shows you before you say yes.
- A service, scheduled task, registry key or other system setting can stay behind if nothing about it
  points to the tool, such as its name or the program it runs. The receipt lists it as "Unsure".
- It can't look into folders that only an administrator may open. It can tell that something was added to
  such a folder or taken out of it, but not what, and not if something changed further down.
- What a program creates later, outside its own folders, isn't in the receipt.
- Lines that an install adds to the settings of Claude Code or of another agent are only shown as a changed
  file. `remove` can't take those out.

Smaller known problems:

- On Windows and macOS, `readme` and `README` in the same folder count as one file, even where the
  system keeps them apart.
- `finish` always marks a receipt as complete, even if you had stopped the install with Ctrl+C.
- On macOS and Linux, Ctrl+C can stop `whatgotin` together with the installer. Run `finish` to save the
  receipt.
- If an installer replaces a linked `.zshrc` with a normal file, `remove` brings back the text but not
  the link.
- A power cut during an install can leave an empty record, which `finish` can't use.
- With a quoted command in PowerShell, `run` can return 1 instead of the installer's real exit code.
- If Claude Code is stopped in the middle of an install, that recording stays open for up to two hours, and
  what is installed next goes into the same receipt. `finish` ends it.
- If you delete the program by hand while automatic receipts are on, Claude Code complains that it can't start
  it. Use `auto off` first, or `remove whatgotin`, which does that for you.
- With `sudo` on macOS, files may land in the administrator's trash instead of yours. This hasn't been
  tested.

## Build it from source

You need [Rust](https://www.rust-lang.org/tools/install) 1.89 or newer.

```sh
git clone https://github.com/divyansh-dubey-hq/whatgotin
cd whatgotin
cargo install --path . --locked
```

This puts `whatgotin` in Cargo's `bin` folder. To run the tests, use `cargo test`. They work in
throwaway folders.

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), whichever you prefer.

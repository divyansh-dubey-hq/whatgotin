# Contributing

Bug reports and pull requests are welcome. Security problems go [somewhere else](SECURITY.md).

## The code

You need [Rust](https://www.rust-lang.org/tools/install) 1.89 or newer. Before you open a pull request:

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests work in throwaway folders with a pretend system. Those marked `ignored` install and remove real
things, so they only run on GitHub's own machines, which are thrown away afterwards. Please don't work
around that on your own computer.

Two rules come before everything else:

- **In doubt, it stays.** A leftover file is annoying. Removing someone's own file is far worse.
- **Nothing is deleted for good**, and nothing happens that wasn't shown first.

## Add a tool to the library

The [library](library) is what lets `whatgotin remove node` work for a Node.js that was there before
`whatgotin`. You write a short recipe, and a job on GitHub installs the tool on a throwaway machine and
writes down what it really leaves behind.

1. Make `library/<tool>/tool.toml`, with the name that people would type:

   ```toml
   also_called = ["golang"]

   [linux]
   # Take the command from the tool's own page. It has to work without questions.
   install = 'curl -fsSL https://example.com/install.sh | sh'
   # Use the tool once, so that its caches and settings appear.
   use = ['~/.example/bin/example --version']
   # Only folders and files with nothing in them but the tool itself.
   program = ["{home}/.example"]
   ```

   There can be a part for each of `windows`, `macos` and `linux`. These are the other settings:

   | Setting | What it is for |
   | --- | --- |
   | `admin = true` | It can only be installed with admin rights. |
   | `before` | Takes away a copy that GitHub's machines already have. |
   | `maybe_yours` | Places that may hold someone's own things: one inside a place in `program`, one with a `*`, or one that only comes later. |
   | `not_its_own` | What another program did at the same time. |
   | `installed_programs` | Its name in the list of installed programs of Windows. |
   | `packages` | Its package, such as `apt:nodejs` or `brew:node`. |

2. Open a pull request. The job `library` installs the tool, removes it in two ways, and checks that
   nothing of it is left and that your own files stay. Its result has a file for each system, such as
   `linux.json`. Its log has lines that start with `NOTE`: read those.
3. Look through the files, and add them to your pull request. The job then runs again, and fails if a file
   isn't what it recorded. So don't change them by hand: change the recipe.

How places are written:

- They start with `{home}`, or on Windows with `{program_files}`, `{program_files_x86}` or `{program_data}`.
  On macOS and Linux, other places are whole paths such as `/usr/local/go`.
- A `*` in the last name stands for a version, as in `{home}/AppData/Local/Programs/Python/Python*`. That
  is digits, with `.`, `_`, `-` or `+` between them. So `Python313` fits, and `Python3-my-work` doesn't.
  Only in `installed_programs`, more can follow, such as `(64-bit)`.
- Everything that the job finds and that isn't in `program` counts as "may hold your own data", so
  `whatgotin` asks about it. If you aren't sure about a place, leave it that way.

A tool never lists folders that others use too, such as `~/.local/bin`, only its own files in there. It
also has no services, scheduled tasks or registry keys. Those are for the tool's own uninstaller.

## Measure what an uninstaller leaves behind

[`leftovers/tools.toml`](leftovers/tools.toml) has the way in which the makers of a tool say to uninstall it. The job
`leftovers` does that on a throwaway machine, and writes down what is still there. It only starts by hand.

1. Compare `command` with the page of the tool, and put today's date into `checked`. Without one, the tool is
   left out.
2. Start the job, and put the files from its result into the folder `leftovers`.
3. Run `python .github/leftovers.py`. It makes the table in `leftovers/README.md`. Never write a number in there
   by hand.

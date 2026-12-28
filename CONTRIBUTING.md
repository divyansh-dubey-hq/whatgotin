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

## Measure what an uninstaller leaves behind

[`leftovers/tools.toml`](leftovers/tools.toml) says how to install a tool, and how its makers say to uninstall it.
The job `leftovers` does both on a throwaway machine, and writes down what is still there. Then it does the same with
a receipt and `whatgotin remove`. It only starts by hand.

1. Compare `command` with the page of the tool, and put today's date into `checked`. Without one, the tool is
   left out.
2. Start the job, and put the files from its result into the folder `leftovers`.
3. Run `python .github/leftovers.py`. It makes the table in `leftovers/README.md`. Never write a number in there
   by hand.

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

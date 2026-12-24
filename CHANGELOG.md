# Changelog

<!-- The release only starts with a date here, as in: ## 0.1.0 (2026-12-31) -->

## 0.1.0 (not released yet)

The first version, for Windows, macOS and Linux.

- `run` records what an install changes: files, shell profiles, the PATH, services, startup entries,
  packages, and the registry on Windows. It warns about new SSH keys.
- `show`, `list` and `owns` tell you what came from where.
- `remove` reverses an install. It shows everything first, moves files to the trash, and keeps what may
  be yours.
- A library of well-known tools, so that `remove` also works for those that you installed before.

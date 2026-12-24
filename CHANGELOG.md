# Changelog

<!-- The release only starts with a date here, as in: ## 0.1.0 (2026-12-31) -->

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

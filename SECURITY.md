# Security

## Report a problem

Please don't open a public issue. Use **Report a vulnerability** on the
[Security page](https://github.com/divyansh-dubey-hq/whatgotin/security) of this repository, which only the
maintainer can read. Say which version and system you have, and what someone would have to do.

Only the newest version gets fixes.

## What counts

`whatgotin` moves files, edits shell profiles and starts uninstallers, sometimes with admin rights. So
these are security problems:

- Another program or user makes `whatgotin` read, change or remove something that they couldn't reach
  themselves, for example with a changed receipt, a link or a swapped folder.
- A removal does something that wasn't in the list you agreed to, or the list hides a part of it.
- With `--yes`, something goes that may be yours.
- A file in the [library](library) names something that doesn't belong to its tool.
- `whatgotin` shows a password that it says it hides, or goes online.

These are known, and described under [Limits](README.md#limits):

- An installer that wants to hide something from `whatgotin` can.
- Without admin rights, a program of yours can put another file of yours into a receipt. You see it in
  the list, and it goes to the trash.
- With admin rights, an uninstaller in a folder that others can write to still runs, once you have said
  yes to its path.

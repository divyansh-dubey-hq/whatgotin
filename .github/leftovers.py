"""Makes leftovers/README.md out of the results of the job `leftovers`, which are next to it.

Run it from the main folder of the repository: python .github/leftovers.py
"""
import datetime
import json
import pathlib

FOLDER = pathlib.Path("leftovers")
SYSTEMS = {"windows": "Windows", "macos": "macOS", "linux": "Linux"}
START = """# What an uninstall leaves behind

<!-- Made by .github/leftovers.py. Change that, and not this file. -->

Each tool was installed on a fresh machine of GitHub and used once. Then it was uninstalled the way its
own makers say, and `whatgotin` looked at what was still there. The same again with `whatgotin remove`,
with a yes to every question.

"""
END = """
## How to read this

- Leaving something behind isn't always a mistake. Settings and your own work are often left on purpose, so
  that they are back after the next install. Those are counted as "maybe yours".
- Some pages tell you to do a part by hand, such as taking lines out of your shell profile. A machine doesn't do
  that, so it is still there in these results. It says so below the table.
- Empty folders aren't counted.
- `whatgotin` also did the counting. The commands, and a link to each run with its whole log, are below.
  GitHub deletes those logs after a while.
- To measure it again, start the job [`leftovers`](../.github/workflows/leftovers.yml). The commands are in
  [`tools.toml`](tools.toml).
"""


def count(number, one, more=None):
    return f"{number:,} {one if number == 1 else more or one + 's'}"


def size(number):
    for unit in ("B", "KB", "MB"):
        if number < 1024:
            return f"{number:.0f} {unit}"
        number /= 1024
    return f"{number:.1f} GB"


def amount(found):
    return f"{count(found['files'], 'file')} ({size(found['bytes'])})"


def left(found):
    parts = []
    if found["program"]["files"]:
        parts.append(amount(found["program"]))
    if found["lines"]:
        parts.append(count(len(found["lines"]), "line") + " in settings files")
    if found["path"]:
        parts.append(count(len(found["path"]), "PATH entry", "PATH entries"))
    if found["system"]:
        parts.append(count(len(found["system"]), "system setting"))
    if found["maybe_yours"]["files"]:
        parts.append("maybe yours: " + amount(found["maybe_yours"]))
    return "<br>".join(parts) or "nothing"


def block(text):
    fence = "```"
    while fence in text:
        fence += "`"
    return f"{fence}text\n{text}\n{fence}\n"


def details(tool, system, result):
    found = result["official"]
    text = f"\n### {tool} on {SYSTEMS[system]}\n\n"
    text += f"Uninstalled as [its page]({result['page']}) said on {result['checked']}"
    if result["uninstall"]:
        text += ":\n\n" + block(result["uninstall"])
    else:
        text += ", with its entry in the list of installed programs.\n"
    if result["by_hand"]:
        text += f"\nThe page also tells you to {result['by_hand']}.\n"
    names = list(found["program"]["places"])
    names += [f"{place}  (maybe yours)" for place in found["maybe_yours"]["places"] if place not in names]
    names += found["lines"] + [f"PATH: {entry}" for entry in found["path"]] + found["system"]
    if names:
        text += "\nStill there:\n\n" + block("\n".join(names))
    if result["run"]:
        day = datetime.datetime.fromtimestamp(result["measured_ms"] / 1000, datetime.timezone.utc)
        text += f"\n[Measured on {day:%Y-%m-%d}]({result['run']})\n"
    return text


def main():
    found = []
    for file in sorted(FOLDER.glob("*/*.json")):
        if file.stem in SYSTEMS:
            found.append((file.parent.name, file.stem, json.loads(file.read_text("utf-8"))))
    if not found:
        raise SystemExit("There are no results yet, so there is nothing to show.")
    text = START
    text += "| Tool | Installed | Left by its own uninstall | Left by `whatgotin remove` |\n"
    text += "| --- | --- | --- | --- |\n"
    for tool, system, result in found:
        cells = [f"{tool} on {SYSTEMS[system]}", amount(result["installed"])]
        cells += [left(result["official"]), left(result["whatgotin"])]
        text += f"| {' | '.join(cells)} |\n"
    text += END + "\n## Each tool\n"
    text += "".join(details(*one) for one in found)
    (FOLDER / "README.md").write_text(text, "utf-8", newline="\n")


main()

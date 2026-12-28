#!/bin/bash
# Installs and removes real tools, to make the files of the library. Only for GitHub's throwaway
# machines: library.yml runs it. Records the tools in $TOOLS, or those that a pull request changes, or
# else all without a file for this system.
# With $MEASURE, it measures what their own uninstallers leave behind instead: leftovers.yml does that.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "only for GitHub"; exit 1; }

case "$(uname -s)" in
    Linux) system=linux python=python3 ;;
    Darwin) system=macos python=python3 ;;
    *) system=windows python=python ;;
esac
program="$RUNNER_TEMP/program" logs="$RUNNER_TEMP/logs" results="$RUNNER_TEMP/results"
mkdir -p "$program" "$logs" "$results"

if [ "${GITHUB_EVENT_NAME:-}" = pull_request ]; then
    # GitHub makes a merge for this, and its first parent is the version without the pull request.
    TOOLS=""
    for tool in $(git diff --name-only HEAD^1 HEAD -- library | cut -d/ -f2 | sort -u); do
        [ -e "library/$tool/tool.toml" ] && TOOLS="$TOOLS $tool"
    done
fi
export TOOLS="${TOOLS:-}"

# One line for each tool: its name, and "admin" if it needs that.
"$python" - "$system" > "$RUNNER_TEMP/tools" <<'PYTHON'
import os, pathlib, sys, tomllib
system, wanted = sys.argv[1], os.environ.get("TOOLS", "").split()
found, folders = [], {folder.name: folder for folder in pathlib.Path("library").iterdir()}
measured = None
if os.environ.get("MEASURE"):
    ways = tomllib.loads(pathlib.Path("leftovers/tools.toml").read_text("utf-8"))
    # Without a date, nobody has compared the command with the page of the tool.
    measured = {name for name, on in ways.items() if on.get(system, {}).get("checked")}
unknown = [name for name in wanted if name not in folders]
if unknown:
    sys.exit(f"not in the library: {', '.join(unknown)}")
for folder in folders.values():
    recipe = tomllib.loads((folder / "tool.toml").read_text("utf-8")).get(system)
    is_new = not (folder / f"{system}.json").exists()
    if measured is not None:
        if folder.name not in measured:
            continue
        is_new = True
    if recipe and (folder.name in wanted if wanted else is_new):
        found.append((bool(recipe.get("admin")), folder.name))
# On one machine, those with admin rights come last. They may leave folders that only root can use.
for is_admin, name in sorted(found):
    print(name, "admin" if is_admin else "user")
PYTHON
tr -d '\r' < "$RUNNER_TEMP/tools" > "$RUNNER_TEMP/list"
cat "$RUNNER_TEMP/list"
[ -s "$RUNNER_TEMP/list" ] || { echo "Nothing to record on $system"; exit 0; }

# Copies, because one of the tools takes Cargo away.
cargo build --locked --release
cargo test --locked --release --no-run --test recording --message-format=json > "$RUNNER_TEMP/build"
"$python" - "$RUNNER_TEMP/build" "$program" <<'PYTHON'
import json, shutil, sys
for line in open(sys.argv[1], encoding="utf-8"):
    built = json.loads(line)
    if built.get("executable") and built["target"]["name"] in ("recording", "whatgotin"):
        name = built["target"]["name"]
        ending = ".exe" if built["executable"].endswith(".exe") else ""
        shutil.copy(built["executable"], f"{sys.argv[2]}/{name}{ending}")
PYTHON
[ -e "$program/whatgotin" ] || [ -e "$program/whatgotin.exe" ] ||
    cp target/release/whatgotin* "$program/"

options="--exact --ignored --nocapture"
record="job_records_tools $options"
[ -z "${MEASURE:-}" ] || record="job_measures_tools $options"
export RAYON_NUM_THREADS=32
failed=0
show() {
    echo "::group::$1"
    cat "$logs/$1.log"
    echo "::endgroup::"
}

if [ "$system" = linux ]; then
    chmod -R a+rwX library "$results"
    # The same version as this machine, because our programs were built for it.
    release="$(. /etc/os-release && echo "$VERSION_ID")"
    cat > "$program/start.sh" <<'BASH'
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -qq -y curl ca-certificates git unzip xz-utils libstdc++6 > /dev/null
# Most people's Linux has these. Without them they would look like a part of the first tool that needs
# them, and they leave settings files behind.
apt-get install -qq -y apt-transport-https gnupg libatomic1 python3 tzdata > /dev/null
export SHELL=/bin/bash CARGO_BIN_EXE_whatgotin=/program/whatgotin
if [ "$1" = admin ]; then exec /program/recording $RECORD; fi
useradd -m -s /bin/bash me
exec su me -c "/program/recording $RECORD"
BASH
    while read -r tool who; do
        docker run --rm -e CI -e GITHUB_ACTIONS -e RUNNER_ENVIRONMENT -e RAYON_NUM_THREADS \
            -e GITHUB_SERVER_URL -e GITHUB_REPOSITORY -e GITHUB_RUN_ID \
            -e RECORD="$record" -e LIBRARY_TOOLS="$tool" -e LIBRARY_FOLDER=/library \
            -e LIBRARY_RESULTS=/results -v "$program:/program:ro" -v "$PWD/library:/library:ro" \
            -v "$results:/results" \
            "ubuntu:$release" bash /program/start.sh "$who" > "$logs/$tool.log" 2>&1 &
        running[$!]=$tool
    done < "$RUNNER_TEMP/list"
    for process in "${!running[@]}"; do
        wait "$process" || { failed=1; echo "FAILED: ${running[$process]}"; }
        show "${running[$process]}"
    done
else
    if [ "$system" = macos ]; then
        export SHELL=/bin/zsh
        # Some installers only write to it if it is there, as on most people's Macs.
        touch "$HOME/.zshrc"
    fi
    export LIBRARY_FOLDER="$PWD/library" CARGO_BIN_EXE_whatgotin="$program/whatgotin"
    export LIBRARY_RESULTS="$results"
    if [ "$system" = windows ]; then
        LIBRARY_FOLDER="$(cygpath -w "$LIBRARY_FOLDER")"
        LIBRARY_RESULTS="$(cygpath -w "$LIBRARY_RESULTS")"
        CARGO_BIN_EXE_whatgotin="$(cygpath -w "$program/whatgotin.exe")"
        # Without admin rights it still has to write its results and logs.
        MSYS_NO_PATHCONV=1 icacls "$(cygpath -w "$RUNNER_TEMP")" \
            /grant '*S-1-1-0:(OI)(CI)F' > "$RUNNER_TEMP/icacls"
        # What the programs on this machine do by themselves would look like a part of a tool.
        powershell -NoProfile -Command "Get-ScheduledTask |
            Where-Object TaskPath -NotLike '\\Microsoft\\*' | Disable-ScheduledTask" || true
        cat > "$program/start.ps1" <<'POWERSHELL'
param($who, $log, $record, $prepare)
# As in a window that someone opens. Git's shell puts its own programs first, such as another `tar`.
$paths = 'Machine', 'User' | ForEach-Object { [Environment]::GetEnvironmentVariable('Path', $_) }
$env:Path = $paths -join ';'
'HOME', 'SHELL', 'MSYSTEM', 'TERM' | ForEach-Object { Remove-Item "Env:$_" -ErrorAction SilentlyContinue }
$recording = "$PSScriptRoot\recording.exe"
$code = "$log.code"
$lines = '@echo off', "`"$recording`" $record >> `"$log`" 2>&1", "> `"$code`" echo %errorlevel%"
Set-Content "$log.cmd" $lines -Encoding ASCII
if ($who -eq 'admin') {
    cmd /c "$log.cmd"
} else {
    # GitHub's machines always have admin rights, most people don't.
    cmd /c "`"$recording`" $prepare > `"$log`" 2>&1"
    if ($LASTEXITCODE) { exit 1 }
    $env:LIBRARY_IS_PREPARED = 'yes'
    runas /trustlevel:0x20000 /machine:amd64 "$log.cmd"
    if ($LASTEXITCODE) { exit 1 }
}
for ($second = 0; $second -lt 1500; $second++) {
    $done = Get-Content $code -ErrorAction SilentlyContinue
    if ($done -match '^-?\d+$') { exit [int]"$done" }
    Start-Sleep 1
}
"no answer from $recording"
exit 1
POWERSHELL
    fi
    run() {
        if [ "$system" = windows ]; then
            powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$program/start.ps1")" \
                "$2" "$(cygpath -w "$logs/$1.log")" "$record" "job_prepares $options"
        elif [ "$2" = admin ]; then
            # shellcheck disable=SC2086
            sudo -E "HOME=$HOME" "$program/recording" $record > "$logs/$1.log" 2>&1
        else
            # shellcheck disable=SC2086
            "$program/recording" $record > "$logs/$1.log" 2>&1
        fi
    }
    while read -r tool who <&3; do
        export LIBRARY_TOOLS="$tool"
        run "$tool" "$who" || {
            failed=1
            echo "FAILED: $tool"
            # The machine isn't clean any more, so the files of the next ones don't count.
            LIBRARY_RESULTS="$RUNNER_TEMP/results-after-a-failure"
            if [ "$system" = windows ]; then
                LIBRARY_RESULTS="$(cygpath -w "$LIBRARY_RESULTS")"
            fi
        }
        show "$tool"
    done 3< "$RUNNER_TEMP/list"
fi
grep -h "^NOTE\|^DONE" "$logs"/*.log || true
exit $failed

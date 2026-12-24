#!/bin/sh
# Installs whatgotin on macOS and Linux.
#
# It downloads the program for this system, checks it against SHA256SUMS and
# starts `whatgotin setup`, which shows everything it will change and asks first.
# The script itself only uses a temporary folder, and removes it at the end.
# To undo the setup: whatgotin remove whatgotin

# Everything that does something is in a function, and `main` is called in the
# last line, so that half a download does nothing.

address=https://github.com/divyansh-dubey-hq/whatgotin/releases/latest/download

say() {
    echo "whatgotin: $*" >&2
}

fail() {
    say "$@"
    exit 1
}

have() {
    command -v "$1" >/dev/null 2>&1
}

no_download() {
    fail "there is no download for $1. Build it yourself:" \
        "https://github.com/divyansh-dubey-hq/whatgotin#build-it-from-source"
}

find_target() {
    system=$(uname -s)
    cpu=$(uname -m)
    case $system in
        Darwin) os=apple-darwin ;;
        Linux) os=unknown-linux-musl ;;
        MINGW* | MSYS* | CYGWIN*)
            fail "this script is for macOS and Linux. On Windows, run this in PowerShell:" \
                "irm $address/install.ps1 | iex"
            ;;
        *) no_download "$system" ;;
    esac
    case $cpu in
        x86_64 | amd64) arch=x86_64 ;;
        arm64 | aarch64) arch=aarch64 ;;
        *) no_download "$system on $cpu" ;;
    esac
    # Under Rosetta a Mac with an Apple chip says that it is x86_64.
    if [ "$os" = apple-darwin ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then
        arch=aarch64
    fi
    target=$arch-$os
}

download() {
    if have curl; then
        curl -fsSL -o "$folder/$1" "$address/$1"
    else
        wget -q -O "$folder/$1" "$address/$1"
    fi || fail "could not download $address/$1"
}

# Reads from stdin, so that the file's name is not part of the answer.
sha256() {
    if have sha256sum; then
        sha256sum
    else
        shasum -a 256
    fi
}

check() {
    expected=
    while read -r hash name; do
        # `sha256sum` puts a `*` before the name of a file it read as binary.
        if [ "${name#\*}" = "$1" ]; then
            expected=$hash
        fi
    done <"$folder/SHA256SUMS"
    [ -n "$expected" ] || fail "$1 is not listed in SHA256SUMS, so it was not started."
    actual=$(sha256 <"$folder/$1")
    [ "${actual%% *}" = "$expected" ] ||
        fail "the checksum of $1 is wrong, so it was not started."
}

# Piped into `sh`, stdin is this script, so the answer has to come from the terminal.
run_setup() {
    if [ -t 0 ]; then
        "$1" setup
    elif (exec </dev/tty) 2>/dev/null; then
        "$1" setup </dev/tty
    else
        # Nobody can answer, for example in CI or a Docker build.
        "$1" setup --yes
    fi
}

main() {
    set -eu
    find_target
    have curl || have wget || fail "curl or wget is needed to download it."
    have sha256sum || have shasum ||
        fail "sha256sum or shasum is needed to check the download."

    folder=$(mktemp -d "${TMPDIR:-/tmp}/whatgotin.XXXXXX")
    trap 'rm -rf "$folder"' EXIT
    # Not every shell runs the EXIT trap when a signal stops it.
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM

    file=whatgotin-$target.tar.gz
    say "downloading $file"
    download "$file"
    download SHA256SUMS
    check "$file"
    tar -xzf "$folder/$file" -C "$folder"
    run_setup "$folder/whatgotin-$target/whatgotin"
}

main

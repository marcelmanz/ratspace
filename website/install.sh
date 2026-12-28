#!/bin/sh
set -eu

if [ "$(uname -s)-$(uname -m)" != Linux-x86_64 ]; then
    echo "The Ratspace binary requires x86-64 Linux." >&2
    exit 1
fi

bin="$HOME/.local/bin"
mkdir -p "$bin"
tmp=$(mktemp -d "$bin/.ratspace.XXXXXXXX")
trap 'rm -r -- "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

archive=ratspace-linux-x86_64.tar.gz
url=https://github.com/orhun/ratspace/releases/latest/download
(
    cd "$tmp"
    for file in "$archive" "$archive.sha256"; do
        if ! curl -fsSL "$url/$file" -o "$file"; then
            echo "Could not download $file. Install with Cargo instead." >&2
            echo "cargo install ratspace" >&2
            exit 1
        fi
    done
    sha256sum -c "$archive.sha256"
    tar -xOzf "$archive" ratspace > ratspace
    chmod 755 ratspace
    if ! ./ratspace --version; then
        echo "Installation stopped. Any existing Ratspace binary is unchanged." >&2
        echo "The release binary needs libseat and libinput even in headless mode." >&2
        echo "To build without TTY support, run the following command." >&2
        echo "cargo install ratspace --no-default-features --features p2p" >&2
        exit 1
    fi
)
mv -fT "$tmp/ratspace" "$bin/ratspace"
echo "Installed Ratspace in $bin/ratspace"

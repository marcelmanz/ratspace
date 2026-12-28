# Receives the running Linux binary over SSH stdin after explicit confirmation.
set -eu
bin="$HOME/.local/bin"
target="$bin/ratspace"
if command -v ratspace >/dev/null || [ -e "$target" ] || [ -L "$target" ] || [ -x "$HOME/.cargo/bin/ratspace" ]; then
    echo "Ratspace already exists. Refresh the host or check its installation." >&2
    exit 1
fi
umask 077
mkdir -p "$bin"
tmp=$(mktemp "$bin/.ratspace.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
cat > "$tmp"
if [ "$(wc -c < "$tmp")" -ne "$1" ]; then
    echo "Incomplete transfer. Retry installation." >&2
    exit 1
fi
chmod 700 "$tmp"
"$tmp" --version
ln -T "$tmp" "$target"

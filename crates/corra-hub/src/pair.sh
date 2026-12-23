set -eu

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

case "$(uname -s)/$(uname -m)" in
  Linux/x86_64 | Linux/amd64) ;;
  *) fail "Corra can only add Linux computers with an x86-64 processor. This one is $(uname -s) on $(uname -m)." ;;
esac

bin="$HOME/.local/bin"
mkdir -p "$bin"
echo "Downloading corra-runner to $bin"
curl -fsSL --retry 3 "@HUB@/pair/@CODE@/runner" -o "$bin/corra-runner.new" || fail "Couldn't download corra-runner from @HUB@."
chmod 755 "$bin/corra-runner.new"
mv -f "$bin/corra-runner.new" "$bin/corra-runner"
"$bin/corra-runner" pair --hub "@HUB@" --code "@CODE@" --service
if systemctl --user --quiet is-active corra-runner 2>/dev/null; then
  loginctl enable-linger 2>/dev/null || echo "To keep it running after you log out: sudo loginctl enable-linger $(id -un)"
fi
command -v git >/dev/null 2>&1 || echo "Install git too: agents and projects need it."

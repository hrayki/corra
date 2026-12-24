set -eu

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

[ "$(id -u)" = 0 ] || fail "Run this line as root, or with sudo."
case "$(uname -s)/$(uname -m)" in
  Linux/x86_64 | Linux/amd64) ;;
  *) fail "Corra can only use Linux servers with an x86-64 processor. This one is $(uname -s) on $(uname -m)." ;;
esac

bin=/usr/local/libexec/corra
mkdir -p "$bin"
echo "Downloading Corra from @HUB@"
curl -fsSL --retry 5 "@HUB@/server/@CODE@/runner" -o "$bin/corra-runner.new" || fail "Couldn't download Corra from @HUB@."
chmod 755 "$bin/corra-runner.new"
mv -f "$bin/corra-runner.new" "$bin/corra-runner"
! command -v restorecon >/dev/null || restorecon -R "$bin"
HOME=/root "$bin/corra-runner" server join --hub "@HUB@" --code "@CODE@"

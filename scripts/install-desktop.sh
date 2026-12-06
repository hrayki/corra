#!/usr/bin/env bash
set -euo pipefail

RELEASES_URL="${CORRA_RELEASES_URL:-https://github.com/hrayki/corra/releases}"
OS_RAW="$(uname -s)"
ARCH_RAW="$(uname -m)"

case "$OS_RAW" in
  Linux) OS=linux ;;
  Darwin) OS=darwin ;;
  *)
    echo "Unsupported OS: $OS_RAW" >&2
    exit 1
    ;;
esac

case "$ARCH_RAW" in
  x86_64|amd64) ARCH=x64 ;;
  aarch64|arm64) ARCH=arm64 ;;
  *)
    echo "Unsupported architecture: $ARCH_RAW" >&2
    exit 1
    ;;
esac

ASSET="corra-desktop-${OS}-${ARCH}.tar.gz"
if [[ "$OS" == "darwin" ]]; then
  INSTALL_DIR="${CORRA_DESKTOP_DIR:-$HOME/Applications/Corra.app}"
else
  DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
  INSTALL_DIR="${CORRA_DESKTOP_DIR:-$DATA_HOME/corra/desktop}"
fi
BIN_DIR="${CORRA_BIN_DIR:-$HOME/.local/bin}"

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

verify_sum() {
  local sums_file="$1" name="$2" file="$3"
  local expected actual
  expected=$(awk -v f="$name" '$2 == f || $2 == ("*" f) || $2 == ("./" f) {print $1; exit}' "$sums_file")
  if [[ -z "$expected" ]]; then
    echo "Missing checksum for $name in SHA256SUMS" >&2
    exit 1
  fi
  actual=$(sha256_file "$file")
  if [[ "$actual" != "$expected" ]]; then
    echo "Checksum mismatch for $name" >&2
    exit 1
  fi
}

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

VERSION="$(curl -fsSL "$RELEASES_URL/latest/download/VERSION" | tr -d '[:space:]')"
if [[ -z "$VERSION" ]]; then
  echo "Failed to read latest Corra release version" >&2
  exit 1
fi

BASE="$RELEASES_URL/download/$VERSION"
echo "Installing Corra Desktop ($VERSION)..."
curl -fsSL "$BASE/SHA256SUMS" -o "$TMP_DIR/SHA256SUMS"
curl -fsSL "$BASE/$ASSET" -o "$TMP_DIR/$ASSET"
verify_sum "$TMP_DIR/SHA256SUMS" "$ASSET" "$TMP_DIR/$ASSET"

mkdir -p "$(dirname "$INSTALL_DIR")" "$BIN_DIR"
NEXT_DIR="${INSTALL_DIR}.next"
PREV_DIR="${INSTALL_DIR}.prev"
rm -rf "$NEXT_DIR"
mkdir -p "$NEXT_DIR"
tar -xzf "$TMP_DIR/$ASSET" -C "$NEXT_DIR"
printf '%s\n' "$VERSION" > "$NEXT_DIR/VERSION"

rm -rf "$PREV_DIR"
if [[ -e "$INSTALL_DIR" ]]; then
  mv "$INSTALL_DIR" "$PREV_DIR"
fi
mv "$NEXT_DIR" "$INSTALL_DIR"

cat > "$BIN_DIR/corra-desktop" <<EOF
#!/usr/bin/env bash
exec "$INSTALL_DIR/corra-desktop" "\$@"
EOF
chmod +x "$BIN_DIR/corra-desktop"

if [[ "$OS" == "linux" && "$ARCH" == "x64" ]]; then
  if curl -fsSL "$BASE/corra-runner" -o "$TMP_DIR/corra-runner"; then
    verify_sum "$TMP_DIR/SHA256SUMS" "corra-runner" "$TMP_DIR/corra-runner"
    install -m 0755 "$TMP_DIR/corra-runner" "$BIN_DIR/corra-runner"
  fi
fi

if [[ "$OS" == "linux" ]]; then
  APPS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  mkdir -p "$APPS_DIR"
  cat > "$APPS_DIR/corra.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Corra
Comment=AI coding agents across cloud machines and your computer
Exec=$BIN_DIR/corra-desktop %u
Terminal=false
Categories=Development;Utility;
MimeType=x-scheme-handler/corra;
StartupWMClass=corra-desktop
EOF
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
  fi
fi

echo "Installed Corra Desktop $VERSION to $INSTALL_DIR"
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) echo "Add $BIN_DIR to your PATH, then run: corra-desktop" ;;
esac

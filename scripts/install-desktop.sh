#!/usr/bin/env bash
set -euo pipefail

if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
  BOLD=$'\033[1m'
  DIM=$'\033[2m'
  GREEN=$'\033[32m'
  RED=$'\033[31m'
  RESET=$'\033[0m'
else
  BOLD=""
  DIM=""
  GREEN=""
  RED=""
  RESET=""
fi

die() {
  printf '%sError:%s %s\n' "$RED" "$RESET" "$1" >&2
  exit 1
}

step() {
  STEP=$((STEP + 1))
  printf '%s%d/%d%s  %s\n' "$DIM" "$STEP" "$TOTAL_STEPS" "$RESET" "$1"
}

note() {
  printf '     %s%s%s\n' "$DIM" "$1" "$RESET"
}

require_cmd() {
  command -v "$1" >/dev/null 2>&1 || die "$1 is required to install Corra Desktop"
}

require_cmd curl
require_cmd tar

RELEASES_URL="${CORRA_RELEASES_URL:-https://github.com/hrayki/corra/releases}"
OS_RAW="$(uname -s)"
ARCH_RAW="$(uname -m)"

case "$OS_RAW" in
  Linux) OS=linux ;;
  Darwin) OS=darwin ;;
  *) die "Unsupported OS: $OS_RAW" ;;
esac

case "$ARCH_RAW" in
  x86_64|amd64) ARCH=x64 ;;
  aarch64|arm64) ARCH=arm64 ;;
  *) die "Unsupported architecture: $ARCH_RAW" ;;
esac

ASSET="corra-desktop-${OS}-${ARCH}.tar.gz"
if [[ "$OS" == "darwin" ]]; then
  INSTALL_DIR="${CORRA_DESKTOP_DIR:-$HOME/Applications/Corra.app}"
else
  DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
  INSTALL_DIR="${CORRA_DESKTOP_DIR:-$DATA_HOME/corra/desktop}"
fi
BIN_DIR="${CORRA_BIN_DIR:-$HOME/.local/bin}"

INSTALL_RUNNER=0
TOTAL_STEPS=4
if [[ "$OS" == "linux" && "$ARCH" == "x64" ]]; then
  INSTALL_RUNNER=1
  TOTAL_STEPS=5
fi
STEP=0

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    die "sha256sum or shasum is required to verify downloads"
  fi
}

format_size() {
  local bytes
  bytes="$(wc -c < "$1" | tr -d '[:space:]')"
  awk -v b="$bytes" 'BEGIN {
    if (b >= 1048576) printf "%.1f MB", b / 1048576;
    else if (b >= 1024) printf "%.1f KB", b / 1024;
    else printf "%d B", b;
  }'
}

download_file() {
  local url="$1" dest="$2"
  if [[ -t 2 ]]; then
    curl -fL --retry 3 --retry-delay 1 --progress-bar "$url" -o "$dest"
  else
    curl -fsSL --retry 3 --retry-delay 1 "$url" -o "$dest"
  fi
}

verify_sum() {
  local sums_file="$1" name="$2" file="$3"
  local expected actual
  expected=$(awk -v f="$name" '$2 == f || $2 == ("*" f) || $2 == ("./" f) {print $1; exit}' "$sums_file")
  if [[ -z "$expected" ]]; then
    die "Missing checksum for $name in SHA256SUMS"
  fi
  actual=$(sha256_file "$file")
  if [[ "$actual" != "$expected" ]]; then
    die "Checksum mismatch for $name"
  fi
}

TMP_DIR="$(mktemp -d)"
NEXT_DIR=""
cleanup() {
  rm -rf "$TMP_DIR"
  if [[ -n "$NEXT_DIR" ]]; then
    rm -rf "$NEXT_DIR"
  fi
}
trap cleanup EXIT

printf '%sCorra Desktop%s\n\n' "$BOLD" "$RESET"

step "Checking latest release..."
VERSION="$(curl -fsSL --retry 3 --retry-delay 1 "$RELEASES_URL/latest/download/VERSION" | tr -d '[:space:]')"
if [[ -z "$VERSION" ]]; then
  die "Failed to read latest Corra release version"
fi
if [[ ! "$VERSION" =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$ ]]; then
  die "Unexpected release version: $VERSION"
fi

PREV_VERSION=""
if [[ -f "$INSTALL_DIR/VERSION" ]]; then
  PREV_VERSION="$(tr -d '[:space:]' < "$INSTALL_DIR/VERSION")"
fi
if [[ -n "$PREV_VERSION" && "$PREV_VERSION" != "$VERSION" ]]; then
  note "Upgrading $PREV_VERSION -> $VERSION ($OS/$ARCH)"
elif [[ -n "$PREV_VERSION" ]]; then
  note "Reinstalling $VERSION ($OS/$ARCH)"
else
  note "Version $VERSION ($OS/$ARCH)"
fi

BASE="$RELEASES_URL/download/$VERSION"
curl -fsSL --retry 3 --retry-delay 1 "$BASE/SHA256SUMS" -o "$TMP_DIR/SHA256SUMS"
printf '%s\n' "$VERSION" > "$TMP_DIR/VERSION"
verify_sum "$TMP_DIR/SHA256SUMS" "VERSION" "$TMP_DIR/VERSION"

step "Downloading $ASSET..."
download_file "$BASE/$ASSET" "$TMP_DIR/$ASSET"
verify_sum "$TMP_DIR/SHA256SUMS" "$ASSET" "$TMP_DIR/$ASSET"
note "Checksum verified ($(format_size "$TMP_DIR/$ASSET"))"

step "Extracting to $INSTALL_DIR..."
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
NEXT_DIR=""

RUNNER_INSTALLED=0
if [[ "$INSTALL_RUNNER" -eq 1 ]]; then
  step "Downloading corra-runner..."
  if download_file "$BASE/corra-runner" "$TMP_DIR/corra-runner"; then
    verify_sum "$TMP_DIR/SHA256SUMS" "corra-runner" "$TMP_DIR/corra-runner"
    install -m 0755 "$TMP_DIR/corra-runner" "$BIN_DIR/corra-runner"
    note "Checksum verified ($(format_size "$TMP_DIR/corra-runner"))"
    RUNNER_INSTALLED=1
  else
    note "Skipped corra-runner (not present in this release)"
  fi
fi

if [[ "$OS" == "linux" ]]; then
  step "Writing launcher and desktop entry..."
else
  step "Writing launcher..."
fi

cat > "$BIN_DIR/corra-desktop" <<EOF
#!/usr/bin/env bash
exec "$INSTALL_DIR/corra-desktop" "\$@"
EOF
chmod +x "$BIN_DIR/corra-desktop"

if [[ "$OS" == "linux" ]]; then
  ICON_BASE="$DATA_HOME/icons/hicolor"
  if [[ -f "$INSTALL_DIR/web/icon-512.png" ]]; then
    mkdir -p "$ICON_BASE/512x512/apps"
    install -m 0644 "$INSTALL_DIR/web/icon-512.png" "$ICON_BASE/512x512/apps/corra-desktop.png"
  fi
  if [[ -f "$INSTALL_DIR/web/icon.png" ]]; then
    mkdir -p "$ICON_BASE/256x256/apps"
    install -m 0644 "$INSTALL_DIR/web/icon.png" "$ICON_BASE/256x256/apps/corra-desktop.png"
  fi
  if [[ -f "$INSTALL_DIR/web/favicon.svg" ]]; then
    mkdir -p "$ICON_BASE/scalable/apps"
    install -m 0644 "$INSTALL_DIR/web/favicon.svg" "$ICON_BASE/scalable/apps/corra-desktop.svg"
  fi
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$ICON_BASE" >/dev/null 2>&1 || true
  fi

  APPS_DIR="$DATA_HOME/applications"
  mkdir -p "$APPS_DIR"
  rm -f "$APPS_DIR/corra.desktop"
  cat > "$APPS_DIR/corra-desktop.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Corra
Comment=AI coding agents across cloud machines and your computer
Exec=$BIN_DIR/corra-desktop %u
Icon=corra-desktop
Terminal=false
Categories=Development;Utility;
MimeType=x-scheme-handler/corra;
StartupWMClass=corra-desktop
EOF
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
  fi
fi

printf '\n%sInstalled Corra Desktop %s%s\n' "$GREEN$BOLD" "$VERSION" "$RESET"
printf '  %sApp%s      %s\n' "$DIM" "$RESET" "$INSTALL_DIR"
printf '  %sCommand%s  %s\n' "$DIM" "$RESET" "$BIN_DIR/corra-desktop"
if [[ "$RUNNER_INSTALLED" -eq 1 ]]; then
  printf '  %sRunner%s   %s\n' "$DIM" "$RESET" "$BIN_DIR/corra-runner"
fi
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) printf '\nAdd %s to your PATH, then run: %scorra-desktop%s\n' "$BIN_DIR" "$BOLD" "$RESET" ;;
esac

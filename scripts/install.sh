#!/usr/bin/env sh
# Install or update freemux (single-binary Rust TUI/CLI/MCP orchestrator) on macOS / Linux.
# Usage: curl -fsSL https://raw.githubusercontent.com/adam0307a/freemux/main/scripts/install.sh | sh
set -eu

REPO="adam0307a/freemux"
INSTALL_DIR="${FREEMUX_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin) OS_TAG="macos" ;;
  Linux)  OS_TAG="linux" ;;
  *)
    echo "Unsupported OS: $OS (download manually from https://github.com/$REPO/releases)" >&2
    exit 1
    ;;
esac

case "$ARCH" in
  x86_64|amd64)  ARCH_TAG="x86_64" ;;
  arm64|aarch64) ARCH_TAG="aarch64" ;;
  *)
    echo "Unsupported architecture: $ARCH" >&2
    exit 1
    ;;
esac

TARGET="${OS_TAG}-${ARCH_TAG}"
if [ "$TARGET" = "linux-x86_64" ]; then
  if (command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl) || ls /lib/ld-musl-x86_64.so.* >/dev/null 2>&1; then
    TARGET="linux-x86_64-musl"
  fi
fi

echo "Fetching latest freemux release from GitHub..."
TAG="$(curl -fsSL -H "User-Agent: freemux-installer" "https://api.github.com/repos/$REPO/releases/latest" \
  | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"

if [ -z "$TAG" ]; then
  echo "Failed to determine latest release tag." >&2
  exit 1
fi

ARCHIVE="freemux-${TAG}-${TARGET}.tar.gz"
URL="https://github.com/$REPO/releases/download/$TAG/$ARCHIVE"
SUMS_URL="https://github.com/$REPO/releases/download/$TAG/SHA256SUMS.txt"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

echo "Downloading $ARCHIVE ($TAG)..."
curl -fsSL "$URL" -o "$TMP_DIR/$ARCHIVE"

if ! curl -fsSL "$SUMS_URL" -o "$TMP_DIR/SHA256SUMS.txt"; then
  echo "Failed to download SHA256SUMS.txt from $SUMS_URL" >&2
  exit 1
fi

EXPECTED="$(awk -v file="$ARCHIVE" '{ name=$2; sub(/^\*/, "", name); if (name == file) { print tolower($1); exit } }' "$TMP_DIR/SHA256SUMS.txt")"
case "$EXPECTED" in
  ""|*[!0-9a-f]*)
    echo "No valid SHA256 entry found for $ARCHIVE in SHA256SUMS.txt" >&2
    exit 1
    ;;
esac
if [ "${#EXPECTED}" -ne 64 ]; then
  echo "No valid SHA256 entry found for $ARCHIVE in SHA256SUMS.txt" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "$TMP_DIR/$ARCHIVE" | awk '{print tolower($1)}')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL="$(shasum -a 256 "$TMP_DIR/$ARCHIVE" | awk '{print tolower($1)}')"
elif command -v openssl >/dev/null 2>&1; then
  ACTUAL="$(openssl dgst -sha256 "$TMP_DIR/$ARCHIVE" | awk '{print tolower($NF)}')"
else
  echo "Cannot verify SHA256: install sha256sum, shasum, or openssl." >&2
  exit 1
fi

if [ "$ACTUAL" != "$EXPECTED" ]; then
  echo "SHA256 mismatch for $ARCHIVE (expected $EXPECTED, got $ACTUAL)" >&2
  exit 1
fi
echo "SHA256 verified."

tar -xzf "$TMP_DIR/$ARCHIVE" -C "$TMP_DIR"
BIN_SRC="$(find "$TMP_DIR" -type f -name freemux | head -n 1)"
if [ -z "$BIN_SRC" ]; then
  echo "freemux binary not found inside $ARCHIVE" >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR"
install -m 755 "$BIN_SRC" "$INSTALL_DIR/freemux"

# `fmx` (shortcut for `freemux tui`): older release archives do not include it.
FMX_SRC="$(find "$TMP_DIR" -type f -name fmx | head -n 1)"
if [ -n "$FMX_SRC" ]; then
  install -m 755 "$FMX_SRC" "$INSTALL_DIR/fmx"
fi

echo ""
echo "Installed freemux $TAG -> $INSTALL_DIR/freemux"
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    echo "Add $INSTALL_DIR to your PATH:"
    echo "  export PATH=\"$INSTALL_DIR:\$PATH\""
    ;;
esac
echo "Run 'fmx' (or 'freemux tui') to launch the terminal UI, or 'freemux doctor' to check your CLIs."

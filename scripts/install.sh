#!/usr/bin/env sh
# AjelixCode CLI installer for Linux & macOS
# Usage: curl -fsSL https://raw.githubusercontent.com/AjelixAI/Ajelix-Code/main/scripts/install.sh | sh
set -eu

REPO="${AJELIX_REPO:-AjelixAI/Ajelix-Code}"
INSTALL_DIR="${AJELIX_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64) ARCH="x86_64" ;;
  arm64|aarch64) ARCH="aarch64" ;;
  *) echo "Unsupported architecture: $ARCH" >&2; exit 1 ;;
esac

case "$OS" in
  linux) ASSET="ajelix-linux-${ARCH}" ;;
  darwin) ASSET="ajelix-macos-${ARCH}" ;;
  *) echo "Unsupported OS: $OS" >&2; exit 1 ;;
esac

URL="https://github.com/${REPO}/releases/latest/download/${ASSET}"
mkdir -p "$INSTALL_DIR"
TMP="${INSTALL_DIR}/ajelix.tmp"

echo "Downloading AjelixCode CLI (${ASSET})..."
curl -fsSL "$URL" -o "$TMP"
chmod +x "$TMP"
mv "$TMP" "${INSTALL_DIR}/ajelix"

echo "Installed AjelixCode CLI to ${INSTALL_DIR}/ajelix"
case ":$PATH:" in
  *":${INSTALL_DIR}:"*) ;;
  *) echo "Add ${INSTALL_DIR} to your PATH (e.g. export PATH=\"\$HOME/.local/bin:\$PATH\")." ;;
esac
echo "Run 'ajelix' in any project folder to start."

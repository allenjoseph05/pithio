#!/bin/sh
# Install the latest pithio release (or PITHIO_VERSION, e.g. v0.1.0) on macOS or Linux: curl -fsSL https://raw.githubusercontent.com/allenjoseph05/pithio/main/install.sh | sh
set -eu

repo="allenjoseph05/pithio"
dest="${PITHIO_INSTALL_DIR:-$HOME/.local/bin}"

case "$(uname -s)" in
  Darwin) os="apple-darwin" ;;
  Linux) os="unknown-linux-gnu" ;;
  *) echo "pithio: unsupported system $(uname -s); on Windows use install.ps1" >&2; exit 1 ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  arm64 | aarch64) arch="aarch64" ;;
  *) echo "pithio: unsupported processor $(uname -m)" >&2; exit 1 ;;
esac

name="pithio-$arch-$os"
if [ -n "${PITHIO_VERSION:-}" ]; then
  url="https://github.com/$repo/releases/download/$PITHIO_VERSION/$name.tar.gz"
else
  url="https://github.com/$repo/releases/latest/download/$name.tar.gz"
fi
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $url"
curl -fsSL "$url" -o "$tmp/pithio.tar.gz"
tar -xzf "$tmp/pithio.tar.gz" -C "$tmp"
mkdir -p "$dest"
install -m 755 "$tmp/$name/pithio" "$dest/pithio"
echo "Installed $("$dest/pithio" --version) to $dest/pithio"

case ":$PATH:" in
  *":$dest:"*) ;;
  *) echo "Add $dest to your PATH, for example: echo 'export PATH=\"$dest:\$PATH\"' >> ~/.profile" ;;
esac

first="$(command -v pithio 2>/dev/null || true)"
if [ -n "$first" ] && [ "$first" != "$dest/pithio" ]; then
  case "$first" in
    *"/.cargo/"*) fix="cargo uninstall pithio" ;;
    *node_modules* | *"/npm"*) fix="npm uninstall -g pithio" ;;
    *python* | *pipx* | *site-packages*) fix="pip uninstall pithio" ;;
    *) fix="delete or rename $first, or put $dest first on your PATH" ;;
  esac
  echo ""
  echo "Warning: another pithio comes first, so typing 'pithio' runs it: $first ($("$first" --version 2>/dev/null || echo unknown version))."
  echo "Remove it with: $fix   then open a new terminal."
  echo ""
fi
echo "Next: pithio setup   (connects every coding agent on this computer; or one: pithio setup codex)"

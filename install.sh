#!/bin/sh
# Install the latest pithio release on macOS or Linux: curl -fsSL https://raw.githubusercontent.com/allenjoseph05/pithio/main/install.sh | sh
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
url="https://github.com/$repo/releases/latest/download/$name.tar.gz"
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
echo "Next: pithio init --agent claude-code --write   (or codex, cursor, copilot, gemini)"

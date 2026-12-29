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
  base="https://github.com/$repo/releases/download/$PITHIO_VERSION"
else
  base="https://github.com/$repo/releases/latest/download"
fi
archive="$name.tar.gz"
url="$base/$archive"
issues="https://github.com/$repo/issues"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $url"
curl -fsSL "$url" -o "$tmp/pithio.tar.gz"

if ! curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS"; then
  echo "pithio: could not download $base/SHA256SUMS, so the download cannot be checked." >&2
  echo "Nothing was installed. Releases older than SHA256SUMS cannot be installed with this script; please report it at $issues" >&2
  exit 1
fi
expected="$(awk -v f="$archive" '$2 == f || $2 == "*" f { print $1; exit }' "$tmp/SHA256SUMS" | tr 'A-F' 'a-f')"
if [ -z "$expected" ]; then
  echo "pithio: SHA256SUMS has no checksum for $archive." >&2
  echo "Nothing was installed. Please report it at $issues" >&2
  exit 1
fi
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$tmp/pithio.tar.gz" | cut -d' ' -f1)"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "$tmp/pithio.tar.gz" | cut -d' ' -f1)"
else
  echo "pithio: neither sha256sum nor shasum was found, so the download cannot be checked." >&2
  echo "Nothing was installed." >&2
  exit 1
fi
if [ "$actual" != "$expected" ]; then
  echo "pithio: checksum mismatch for $archive" >&2
  echo "  expected $expected" >&2
  echo "  got      $actual" >&2
  echo "Nothing was installed. Please try again, or report it at $issues" >&2
  exit 1
fi
echo "Checksum verified."

tar -xzf "$tmp/pithio.tar.gz" -C "$tmp"
mkdir -p "$dest"
install -m 755 "$tmp/$name/pithio" "$dest/pithio"
echo "Installed $("$dest/pithio" --version) to $dest/pithio"

case ":$PATH:" in
  *":$dest:"*) ;;
  *)
    shell="${SHELL:-}"
    case "${shell##*/}" in
      zsh) path_hint="echo 'export PATH=\"$dest:\$PATH\"' >> ~/.zshrc"; path_next="open a new terminal, or run: source ~/.zshrc" ;;
      bash) path_hint="echo 'export PATH=\"$dest:\$PATH\"' >> ~/.bashrc"; path_next="open a new terminal, or run: source ~/.bashrc" ;;
      fish) path_hint="fish_add_path $dest"; path_next="open a new terminal" ;;
      *) path_hint="echo 'export PATH=\"$dest:\$PATH\"' >> ~/.profile"; path_next="open a new terminal, or run: . ~/.profile" ;;
    esac
    echo "Add $dest to your PATH: $path_hint"
    echo "Then $path_next"
    ;;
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

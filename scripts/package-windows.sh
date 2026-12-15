#!/usr/bin/env bash
# Assemble the Windows AGP pack for the Rust module into dist/ffpr-windows-x64/:
#   install.ps1
#   final-fantasy-pixel-remaster-agent/{pack.toml,BUILD.txt,bin/ffpr-module.exe,agents/}
# Usage: scripts/package-windows.sh [path/to/ffpr-module.exe]
# The default path is where scripts/build-windows.sh leaves the cross-compiled binary; CI passes
# target/release/ffpr-module.exe from its native Windows build.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

EXE_PATH="${1:-target/x86_64-pc-windows-msvc/release/ffpr-module.exe}"
PACKAGE_DIR="dist/ffpr-windows-x64"
PACK_DIR="$PACKAGE_DIR/final-fantasy-pixel-remaster-agent"

if [[ ! -f "$EXE_PATH" ]]; then
  echo "Error: module binary not found: $EXE_PATH" >&2
  exit 1
fi

rm -rf "$PACKAGE_DIR"
mkdir -p "$PACK_DIR/bin"
cp "$EXE_PATH" "$PACK_DIR/bin/ffpr-module.exe"
cp pack/pack-rust.toml "$PACK_DIR/pack.toml"
cp -R pack/agents "$PACK_DIR/agents"
cp scripts/install-pack.ps1 "$PACKAGE_DIR/install.ps1"

describe() {
  git -C "$1" describe --always --dirty --abbrev=12 2>/dev/null || echo unknown
}
{
  echo "ffpr-module $(describe .)"
  echo "agp $(describe ../agp)"
  echo "built $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} >"$PACK_DIR/BUILD.txt"

echo "Packaged: $PACKAGE_DIR"
cat "$PACK_DIR/BUILD.txt"
find "$PACKAGE_DIR" -type f | sort

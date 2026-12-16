#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

export PATH="$HOME/.cargo/bin:$PATH"

if [[ -z "${RUSTUP_TOOLCHAIN:-}" ]] && command -v rustup >/dev/null 2>&1; then
  if ! rustup target list --installed | grep -qx 'x86_64-pc-windows-msvc' \
    && rustup target list --toolchain stable --installed 2>/dev/null | grep -qx 'x86_64-pc-windows-msvc'; then
    export RUSTUP_TOOLCHAIN=stable
  fi
fi

cargo xwin build --target x86_64-pc-windows-msvc --release -p ffpr-module -p ffpr-agent

for bin in ffpr-module.exe ffpr-agent.exe; do
  EXE_PATH="target/x86_64-pc-windows-msvc/release/$bin"
  echo "Generated: $EXE_PATH"
  file "$EXE_PATH"
done

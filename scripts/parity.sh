#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -lt 1 ]; then
  echo "用法：scripts/parity.sh <层> [参数…]" >&2
  exit 2
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

export PATH="$HOME/.cargo/bin:$PATH"

LAYER="$1"
OUT_DIR=".deps/parity/${LAYER}"
mkdir -p "$OUT_DIR"

TS_OUT="${OUT_DIR}/ts.json"
RUST_OUT="${OUT_DIR}/rust.json"

node src/host/cli/parity-dump.ts "$@" > "$TS_OUT"
cargo run -q -p ffpr-module -- parity-dump "$@" > "$RUST_OUT"

if cmp -s "$TS_OUT" "$RUST_OUT"; then
  echo "一致"
  exit 0
fi

node -e '
const fs = require("node:fs");

const [tsPath, rustPath] = process.argv.slice(1);
const tsRaw = fs.readFileSync(tsPath, "utf8");
const rustRaw = fs.readFileSync(rustPath, "utf8");

function compareCodePoints(left, right) {
  let i = 0;
  let j = 0;
  while (i < left.length && j < right.length) {
    const a = left.codePointAt(i);
    const b = right.codePointAt(j);
    if (a !== b) return a < b ? -1 : 1;
    i += a > 0xffff ? 2 : 1;
    j += b > 0xffff ? 2 : 1;
  }
  if (i < left.length) return 1;
  if (j < right.length) return -1;
  return 0;
}

function isPlainObject(v) {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function childPath(base, key) {
  return /^[A-Za-z_$][A-Za-z0-9_$]*$/u.test(key)
    ? `${base}.${key}`
    : `${base}[${JSON.stringify(key)}]`;
}

function formatVal(v) {
  return v === undefined ? "<缺失>" : JSON.stringify(v);
}

function findFirstDiff(tsVal, rustVal, path) {
  if (Object.is(tsVal, rustVal)) return null;
  if (Array.isArray(tsVal) && Array.isArray(rustVal)) {
    const common = Math.min(tsVal.length, rustVal.length);
    for (let idx = 0; idx < common; idx += 1) {
      const diff = findFirstDiff(tsVal[idx], rustVal[idx], `${path}[${idx}]`);
      if (diff !== null) return diff;
    }
    if (tsVal.length !== rustVal.length) {
      return {
        path: `${path}[${common}]`,
        ts: tsVal[common],
        rust: rustVal[common],
      };
    }
    return null;
  }
  if (isPlainObject(tsVal) && isPlainObject(rustVal)) {
    const keys = [...new Set([...Object.keys(tsVal), ...Object.keys(rustVal)])];
    keys.sort(compareCodePoints);
    for (const key of keys) {
      const hasTs = Object.prototype.hasOwnProperty.call(tsVal, key);
      const hasRust = Object.prototype.hasOwnProperty.call(rustVal, key);
      const nextPath = childPath(path, key);
      if (!hasTs || !hasRust) {
        return {
          path: nextPath,
          ts: hasTs ? tsVal[key] : undefined,
          rust: hasRust ? rustVal[key] : undefined,
        };
      }
      const diff = findFirstDiff(tsVal[key], rustVal[key], nextPath);
      if (diff !== null) return diff;
    }
    return null;
  }
  return { path, ts: tsVal, rust: rustVal };
}

try {
  const tsJson = JSON.parse(tsRaw);
  const rustJson = JSON.parse(rustRaw);
  const diff = findFirstDiff(tsJson, rustJson, "$");
  if (diff !== null) {
    console.log(`不一致：${diff.path}`);
    console.log(`TS:   ${formatVal(diff.ts)}`);
    console.log(`Rust: ${formatVal(diff.rust)}`);
    process.exit(1);
  }
} catch (error) {
  console.log(`不一致：JSON 解析失败（${error instanceof Error ? error.message : String(error)}）`);
}

const tsLines = tsRaw.split("\n");
const rustLines = rustRaw.split("\n");
const maxLines = Math.max(tsLines.length, rustLines.length);
for (let i = 0; i < maxLines; i += 1) {
  if (tsLines[i] !== rustLines[i]) {
    console.log(`不一致：JSON 语义相同但字节格式不同（第 ${i + 1} 行）`);
    console.log(`TS:   ${JSON.stringify(tsLines[i] ?? null)}`);
    console.log(`Rust: ${JSON.stringify(rustLines[i] ?? null)}`);
    process.exit(1);
  }
}

console.log("不一致：两份输出字节不同");
process.exit(1);
' "$TS_OUT" "$RUST_OUT"

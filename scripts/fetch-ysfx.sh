#!/usr/bin/env bash
# Fetches the ysfx sources (JSFX compiler and runtime) with their submodules into OUT_DIR.
# Usage: scripts/fetch-ysfx.sh [OUT_DIR]   (default: third_party/ysfx, built by otozane-plugins/build.rs)
# Needs git. Pinned to one ysfx commit.
set -euo pipefail

YSFX_REPO=https://github.com/jpcima/ysfx
YSFX_COMMIT=8077347ccf4115567aed81400281dca57acbb0cc

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/third_party/ysfx}"
if [[ "$(git -C "$out" rev-parse HEAD 2>/dev/null)" != "$YSFX_COMMIT" ]]; then
  rm -rf "$out"
  mkdir -p "$out"
  git -C "$out" init -q
  git -C "$out" fetch -q --depth 1 "$YSFX_REPO" "$YSFX_COMMIT"
  git -C "$out" checkout -q FETCH_HEAD
fi
git -C "$out" submodule update -q --init --depth 1
for patch_name in ysfx-source-budget.patch ysfx-unused-parser-counter.patch; do
  patch="$root/crates/otozane-plugins/patches/$patch_name"
  if ! git -C "$out" apply --reverse --check "$patch" 2>/dev/null; then
    git -C "$out" apply "$patch" || {
      echo "error: cannot apply $patch to $out; check the pinned files for conflicting edits" >&2
      exit 1
    }
  fi
done
echo "Wrote $out"

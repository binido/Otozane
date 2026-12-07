#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
INSTALL_SH="$REPO_ROOT/scripts/install.sh"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

make_tarball_dir() {
  local dir="$1" version="$2" extra_lib="$3"
  mkdir -p \
    "$dir/usr/bin" \
    "$dir/usr/lib/otozane" \
    "$dir/usr/share/applications" \
    "$dir/usr/share/icons/hicolor/scalable/apps" \
    "$dir/usr/share/licenses/otozane" \
    "$dir/usr/share/doc/otozane"
  cp "$INSTALL_SH" "$dir/install.sh"
  chmod +x "$dir/install.sh"
  printf '#!/bin/sh\necho "otozane-%s"\n' "$version" > "$dir/usr/bin/otozane"
  printf '#!/bin/sh\necho "otozaned-%s"\n' "$version" > "$dir/usr/bin/otozaned"
  chmod 755 "$dir/usr/bin/otozane" "$dir/usr/bin/otozaned"
  printf '%s\n' "$version" > "$dir/usr/lib/otozane/$extra_lib"
  printf '[Desktop Entry]\nName=Otozane\nExec=otozane\n' > "$dir/usr/share/applications/otozane.desktop"
  printf '<svg>%s</svg>\n' "$version" > "$dir/usr/share/icons/hicolor/scalable/apps/otozane.svg"
  printf 'MIT %s\n' "$version" > "$dir/usr/share/licenses/otozane/LICENSE"
  printf 'Docs %s\n' "$version" > "$dir/usr/share/doc/otozane/README.md"
}

assert_eq() {
  local actual="$1" expected="$2" msg="$3"
  if [[ "$actual" != "$expected" ]]; then
    echo "FAIL: $msg (expected '$expected', got '$actual')" >&2
    exit 1
  fi
}

prefix="$tmp/prefix"
v1="$tmp/v1"
v2="$tmp/v2"
v3="$tmp/v3"

make_tarball_dir "$v1" "1.0.0" "v1.marker"
make_tarball_dir "$v2" "1.1.0" "v2.marker"
make_tarball_dir "$v3" "1.2.0" "v3.marker"

# 1. Clean install succeeds.
"$v1/install.sh" --prefix "$prefix" >/dev/null
assert_eq "$("$prefix/bin/otozane")" "otozane-1.0.0" "v1 otozane installed"
assert_eq "$("$prefix/bin/otozaned")" "otozaned-1.0.0" "v1 otozaned installed"
assert_eq "$(cat "$prefix/lib/otozane/v1.marker")" "1.0.0" "v1 lib marker"
grep -q "^Exec=$prefix/bin/otozane$" "$prefix/share/applications/otozane.desktop"

# 2. Clean upgrade succeeds and replaces old lib files.
"$v2/install.sh" --prefix "$prefix" >/dev/null
assert_eq "$("$prefix/bin/otozane")" "otozane-1.1.0" "v2 otozane upgraded"
assert_eq "$("$prefix/bin/otozaned")" "otozaned-1.1.0" "v2 otozaned upgraded"
assert_eq "$(cat "$prefix/lib/otozane/v2.marker")" "1.1.0" "v2 lib marker"
[[ ! -e "$prefix/lib/otozane/v1.marker" ]] || { echo "FAIL: stale v1 marker remained" >&2; exit 1; }

# 3. Simulated failure mid-swap restores the previous version intact.
# Replace share/doc with a regular file so mkdir -p "$prefix/share/doc" fails
# after bin/otozane, bin/otozaned, and lib/otozane have already been swapped.
rm -rf "$prefix/share/doc"
printf 'blocking file\n' > "$prefix/share/doc"

if "$v3/install.sh" --prefix "$prefix" >/dev/null 2>&1; then
  echo "FAIL: expected v3 install to fail mid-swap" >&2
  exit 1
fi

assert_eq "$("$prefix/bin/otozane")" "otozane-1.1.0" "rollback restored v2 otozane"
assert_eq "$("$prefix/bin/otozaned")" "otozaned-1.1.0" "rollback restored v2 otozaned"
assert_eq "$(cat "$prefix/lib/otozane/v2.marker")" "1.1.0" "rollback restored v2 lib marker"
[[ ! -e "$prefix/lib/otozane/v3.marker" ]] || { echo "FAIL: v3 lib marker remained after rollback" >&2; exit 1; }
assert_eq "$(cat "$prefix/share/licenses/otozane/LICENSE")" "MIT 1.1.0" "rollback restored v2 license"
assert_eq "$(cat "$prefix/share/icons/hicolor/scalable/apps/otozane.svg")" "<svg>1.1.0</svg>" "rollback restored v2 icon"
if find "$prefix" -maxdepth 1 -name '.otozane-install.*' | grep -q .; then
  echo "FAIL: temporary install directory remained after rollback" >&2
  exit 1
fi

echo "PASS: scripts/install.sh clean install, upgrade, and mid-install rollback verified"

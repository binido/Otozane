#!/bin/bash
# Records Otozane Microphone from a temporary PipeWire source.
# Usage: scripts/e2e.sh [--headless | --verify | [input.wav] [chain-json]]
# Environment: BIN, OUT, SHOW_LINKS.
set -euo pipefail
DIR=$(cd "$(dirname "$0")" && pwd)
if [[ "${1:-}" == --headless ]]; then
  export OUT="${OUT:-$(mktemp -d)}"
  mkdir -p "$OUT"
  runtime=$(mktemp -d)
  trap 'rm -rf "$runtime"' EXIT
  export XDG_RUNTIME_DIR="$runtime" PIPEWIRE_RUNTIME_DIR="$runtime" PIPEWIRE_REMOTE=pipewire-0
  # Keep GVFS from mounting inside the disposable runtime directory.
  GIO_USE_VFS=local dbus-run-session -- bash -euc '
    pipewire >"$OUT/pipewire.log" 2>&1 &
    pipewire_pid=$!
    cleanup_session() {
      if [[ -n "${wireplumber_pid:-}" ]]; then kill "$wireplumber_pid" 2>/dev/null || true; fi
      kill "$pipewire_pid" 2>/dev/null || true
      wait
    }
    trap cleanup_session EXIT
    for ((attempt=0; attempt<50; attempt++)); do
      if [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]]; then break; fi
      sleep 0.1
    done
    if [[ ! -S "$XDG_RUNTIME_DIR/pipewire-0" ]]; then cat "$OUT/pipewire.log" >&2; exit 1; fi
    if wireplumber --help | grep -F -- --profile >/dev/null; then
      wireplumber -p policy >"$OUT/wireplumber.log" 2>&1 &
    else
      wireplumber -c policy.conf >"$OUT/wireplumber.log" 2>&1 &
    fi
    wireplumber_pid=$!
    "$1" --verify
  ' _ "$DIR/e2e.sh"
  exit
fi

BIN=$(realpath "${BIN:-${CARGO_TARGET_DIR:-$DIR/../target}/debug/otozaned}")
OUT=${OUT:-$(mktemp -d "${XDG_RUNTIME_DIR:-/tmp}/otozane-e2e.XXXXXX")}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
echo "Audio test output: $OUT"

verify=false
if [[ "${1:-}" == --verify ]]; then
  verify=true
  tone="$OUT/tone.wav"
  python3 "$DIR/tone.py" "$tone" 8 0.25
  chain='[{"id":1,"kind":"gain","params":{"gain":6}}]'
else
  tone=${1:-$OUT/tone.wav}
  [[ -f "$tone" ]] || python3 "$DIR/tone.py" "$tone" 4 0.25
  tone=$(realpath "$tone")
  chain=${2:-}
fi

cd "$OUT"
run_dir=$(mktemp -d /tmp/otozane-e2e-run.XXXXXX)
export OTOZANE_SOCKET="$run_dir/otozane.sock"
export OTOZANE_NODE_PREFIX="oz_test_$$_"
sink="${OTOZANE_NODE_PREFIX}sink"
source="${OTOZANE_NODE_PREFIX}src"
mic="${OTOZANE_NODE_PREFIX}otozane_microphone"
cleanup() {
  result=$?
  for pid in "${player:-}" "${recorder:-}" "${service:-}" "${loopback:-}"; do
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; fi
  done
  wait 2>/dev/null || true
  rm -rf "$run_dir"
  if (( result != 0 )); then
    for log in svc.log loop.log pipewire.log wireplumber.log; do
      if [[ -f "$log" ]]; then tail -20 "$log" >&2; fi
    done
  fi
}
trap cleanup EXIT

wait_node() {
  for ((attempt=0; attempt<50; attempt++)); do
    if pw-cli ls Node | grep -F "\"$1\"" >/dev/null; then return; fi
    sleep 0.1
  done
  echo "PipeWire node did not appear: $1" >&2
  cat loop.log svc.log 2>/dev/null || true
  return 1
}

ipc() { python3 "$DIR/ipc.py" --expect-ok "$@"; }

pw-loopback --capture-props="media.class=Audio/Sink node.name=$sink audio.position=[MONO] node.dont-move=true" \
  --playback-props="media.class=Audio/Source node.name=$source audio.position=[MONO] node.dont-move=true" >loop.log 2>&1 &
loopback=$!
wait_node "$source"
XDG_CONFIG_HOME="$run_dir/config" "$BIN" >svc.log 2>&1 &
service=$!
wait_node "$mic"
for ((attempt=0; attempt<50; attempt++)); do
  if [[ -S "$OTOZANE_SOCKET" ]]; then break; fi
  if ! kill -0 "$service" 2>/dev/null; then
    echo "otozaned exited before creating $OTOZANE_SOCKET" >&2
    exit 1
  fi
  sleep 0.1
done
if [[ ! -S "$OTOZANE_SOCKET" ]]; then
  echo "otozaned did not create $OTOZANE_SOCKET" >&2
  exit 1
fi
ipc "{\"cmd\":\"set_input\",\"device\":\"$source\"}"
if [[ -n "$chain" ]]; then ipc "{\"cmd\":\"set_chain\",\"chain\":$chain}"; fi

pw-record -P '{ node.dont-move = true }' --target "$mic" --rate 48000 --channels 2 --format s16 rec.wav &
recorder=$!
sleep 0.5
if [[ -n "${SHOW_LINKS:-}" ]]; then pw-link -l; fi

playback=(pw-play -P '{ node.dont-move = true }' --target "$sink" "$tone")
if "$verify"; then playback=(timeout 20 "${playback[@]}"); fi
"${playback[@]}" &
player=$!
if "$verify"; then
  sleep 2.5
  ipc '{"cmd":"set_muted","muted":true}'
  sleep 1.5
  ipc '{"cmd":"set_muted","muted":false}'
fi
wait "$player"
unset player
sleep 0.5
kill -INT "$recorder"
wait "$recorder" || true
unset recorder
if "$verify"; then
  python3 "$DIR/verify-recording.py" rec.wav gain
  python3 "$DIR/verify-profile-roundtrip.py"
else
  python3 "$DIR/analyze.py" rec.wav
fi

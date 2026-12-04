#!/bin/bash
# End-to-end check on macOS: microphone -> otozaned -> Otozane Microphone -> ffmpeg.
# Records Otozane Microphone continuously through mute and recovery.
# Expects room noise with effects off and digital silence while muted.
# Usage: scripts/e2e-macos.sh   (env: BIN, OUT, INPUT = device UID, default automatic)
# Recordings and logs go under $OUT. Service socket and config stay private per run.
set -euo pipefail
DIR=$(cd "$(dirname "$0")" && pwd)
BIN=$(realpath "${BIN:-${CARGO_TARGET_DIR:-$DIR/../target}/debug/otozaned}")
OUT=${OUT:-$(mktemp -d "${TMPDIR:-/tmp}/otozane-e2e.XXXXXX")}
mkdir -p "$OUT"
cd "$OUT"
OUT="$PWD"
# Keep the socket path short (macOS sun_path limit is 104 bytes) and private per run.
runtime=$(mktemp -d /tmp/otozane-e2e-run.XXXXXX)
export OTOZANE_SOCKET="$runtime/otozane.sock"
XDG_CONFIG_HOME="$runtime/config" "$BIN" >svc.log 2>&1 &
service=$!
cleanup() {
    result=$?
    if [[ -n "${recorder:-}" ]]; then kill "$recorder" 2>/dev/null || true; fi
    kill "$service" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$runtime"
    if (( result != 0 )); then tail -20 svc.log >&2; fi
}
trap cleanup EXIT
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
ipc() { python3 "$DIR/ipc.py" --expect-ok "$@"; }
input=$(python3 -c 'import json, sys; print(json.dumps(sys.argv[1] or None))' "${INPUT:-}")
ipc "{\"cmd\":\"set_input\",\"device\":$input}" '{"cmd":"set_processing","enabled":false}'
sleep 1.5
ffmpeg -nostdin -hide_banner -loglevel error -y -f avfoundation -i ":Otozane Microphone" \
    -t 8 -ar 48000 -ac 2 -c:a pcm_s16le rec.wav &
recorder=$!
sleep 3
ipc '{"cmd":"set_muted","muted":true}'
sleep 2
ipc '{"cmd":"set_muted","muted":false}'
wait "$recorder"
unset recorder
python3 "$DIR/verify-recording.py" rec.wav microphone

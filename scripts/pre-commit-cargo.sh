#!/usr/bin/env bash
set -euo pipefail

# Use rustup's proxies even when Git is launched by a desktop app.
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
exec cargo "$@"

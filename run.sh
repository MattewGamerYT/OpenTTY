#!/usr/bin/env bash
# Build (if needed) and run OpenTTY: ./run.sh
set -euo pipefail
cd "$(dirname "$0")"
cargo run --release -- "$@"

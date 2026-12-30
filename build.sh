#!/usr/bin/env bash
# Build the optimized binary: ./build.sh  ->  target/release/opentty
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release
ls -la target/release/opentty

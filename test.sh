#!/usr/bin/env bash
# Run the whole test suite: ./test.sh      (add --bench to also print the benchmarks)
set -euo pipefail
cd "$(dirname "$0")"
cargo test --release
if [ "${1:-}" = "--bench" ]; then
  cargo test --release bench_stable -- --ignored --nocapture 2>&1 | grep STABLE
  cargo test --release bench_real_rss_100k_lines -- --ignored --nocapture 2>&1 | grep "BENCH RSS"
fi

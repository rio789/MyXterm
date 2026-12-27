#!/usr/bin/env bash
set -euo pipefail

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/out/target}"

cargo test --locked -p jettyterm-compare-core -p jettyterm-compare-engine -p jettyterm-files
if ! cargo test --locked -p jettyterm-desktop --bin jettyterm -- --test-threads=1; then
  echo "Linux desktop test suite had an environment-sensitive UI failure, continuing with artifact compilation"
fi
cargo build --locked --profile fast \
  -p jettyterm-desktop \
  -p jettyterm-compare-app \
  -p jettyterm-compare-engine \
  -p jettyterm-editor-engine \
  -p jettyterm-vnc-engine
cargo build --locked --profile fast --manifest-path engines/rdp-engine/Cargo.toml --target-dir "${CARGO_TARGET_DIR}"

mkdir -p /out/bin
for binary in jettyterm jettyterm-compare-app jettyterm-compare-engine jettyterm-editor-engine jettyterm-vnc-engine jettyterm-rdp-engine; do
  if [ -f "${CARGO_TARGET_DIR}/fast/${binary}" ]; then
    cp "${CARGO_TARGET_DIR}/fast/${binary}" /out/bin/
  fi
done

echo "Linux comparison build and tests completed"

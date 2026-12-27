#!/usr/bin/env bash
set -euo pipefail

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/out/target}"
target=aarch64-pc-windows-gnullvm

cargo test --locked -p jettyterm-compare-core -p jettyterm-compare-engine -p jettyterm-files
cargo build --locked --profile fast --target "$target" \
  -p jettyterm-compare-engine \
  -p jettyterm-vnc-engine
cargo build --locked --profile fast --manifest-path engines/rdp-engine/Cargo.toml \
  --target "$target" --target-dir "${CARGO_TARGET_DIR}" || \
  echo "Windows ARM64 RDP helper was skipped by the target toolchain"

echo "Windows ARM64 GUI targets require the native Windows SDK and fxc.exe"

mkdir -p /out/bin
for binary in jettyterm-compare-engine.exe jettyterm-vnc-engine.exe jettyterm-rdp-engine.exe; do
  if [ -f "${CARGO_TARGET_DIR}/${target}/fast/${binary}" ]; then
    cp "${CARGO_TARGET_DIR}/${target}/fast/${binary}" /out/bin/
  fi
done

echo "Windows ARM64 CLI cross-build completed"

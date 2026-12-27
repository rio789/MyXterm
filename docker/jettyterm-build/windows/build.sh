#!/usr/bin/env bash
set -euo pipefail

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/out/target}"

cargo test --locked -p jettyterm-compare-core -p jettyterm-compare-engine -p jettyterm-files
cargo build --locked --profile fast --target x86_64-pc-windows-gnu \
  -p jettyterm-compare-engine \
  -p jettyterm-vnc-engine
cargo build --locked --profile fast --manifest-path engines/rdp-engine/Cargo.toml \
  --target x86_64-pc-windows-gnu --target-dir "${CARGO_TARGET_DIR}" || \
  echo "Windows RDP helper requires the native Windows graphics toolchain and was skipped"

echo "Windows GUI targets (jettyterm, jettyterm-compare-app, jettyterm-editor-engine) require Microsoft's native fxc.exe and are skipped in the Linux MinGW container"

mkdir -p /out/bin
for binary in jettyterm-compare-engine.exe jettyterm-vnc-engine.exe jettyterm-rdp-engine.exe; do
  if [ -f "${CARGO_TARGET_DIR}/x86_64-pc-windows-gnu/fast/${binary}" ]; then
    cp "${CARGO_TARGET_DIR}/x86_64-pc-windows-gnu/fast/${binary}" /out/bin/
  fi
done

echo "Windows comparison CLI cross-build completed"

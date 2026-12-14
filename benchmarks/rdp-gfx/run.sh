#!/usr/bin/env bash
# RDP graphics pipeline vs legacy bitmaps (review RDP_TLS_GFX_R1 B-3): xrdp 0.10.1 + xorgxrdp in a Debian trixie
# container on this Linux host, the release-built helper driven by engines/rdp-engine/tests/gfx_bench.rs.
# Linux with Docker only (CI workflow rdp-bench.yml). Not for the developer Mac.
#
#   benchmarks/rdp-gfx/run.sh [out-dir]
#
# Users and the password are throwaway, created in the container for this run (the password is random, never
# printed). The container shares the host network; xrdp listens on 127.0.0.1:3389 only.
set -euo pipefail
ROOT="$(git rev-parse --show-toplevel)"
OUT="${1:-$ROOT/target/rdp-gfx-bench}"
IMAGE="${RDP_BENCH_IMAGE:-debian:trixie@sha256:3cda3ca472ce45507a5109c6a3907093e24d9ae67d55954c9a07a45665dafba2}"
NAME=jettyterm-rdp-bench
export MYXTERM_RDP_BENCH_ROUNDS="${MYXTERM_RDP_BENCH_ROUNDS:-3}"
export MYXTERM_RDP_BENCH_SIZES="${MYXTERM_RDP_BENCH_SIZES:-1920x1080,3840x2160}"
sizes=$(echo "$MYXTERM_RDP_BENCH_SIZES" | tr ',' '\n' | wc -l)
# One user per benchmark connection, and two more for the resize check (it takes the last two).
n=$((MYXTERM_RDP_BENCH_ROUNDS * sizes * 2 + 2))
users=$(seq -f 'bench%g' 1 "$n" | paste -sd, -)

mkdir -p "$OUT"
CTL="$(mktemp -d)"
chmod 755 "$CTL"
pw="$(openssl rand -base64 24 | tr -d '/+=' | cut -c1-24)"
if [ -n "${GITHUB_ACTIONS:-}" ]; then echo "::add-mask::$pw"; fi
cleanup() {
  docker logs "$NAME" > "$OUT/container.log" 2>&1 || true
  docker exec "$NAME" cat /var/log/xrdp.log > "$OUT/xrdp.log" 2>/dev/null || true
  docker exec "$NAME" cat /var/log/xrdp-sesman.log > "$OUT/xrdp-sesman.log" 2>/dev/null || true
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  rm -rf "$CTL"
}
trap cleanup EXIT

BENCH_USERS="$users" BENCH_PW="$pw" docker run -d --name "$NAME" --network host \
  -e BENCH_USERS -e BENCH_PW \
  -v "$CTL:/ctl:ro" -v "$ROOT/benchmarks/rdp-gfx:/bench:ro" \
  "$IMAGE" /bin/sh /bench/server.sh >/dev/null
for _ in $(seq 1 300); do
  if ss -ltn | grep -q '127.0.0.1:3389 '; then break; fi
  if [ "$(docker inspect -f '{{.State.Running}}' "$NAME")" != true ]; then
    docker logs "$NAME"; echo "the xrdp container stopped"; exit 1
  fi
  sleep 1
done
ss -ltn | grep '127.0.0.1:3389 '
docker logs "$NAME" 2>&1 | grep -E '^(xrdp|xorgxrdp|ffmpeg)\s' || true

# One test at a time (each is a separate run): the benchmark, then the resize check (RC1 S11.04), which must not
# share the server's CPU with a measurement. The resize check runs even if a benchmark gate failed.
status=0
for t in gfx_vs_legacy a_resized_desktop_keeps_drawing; do
  MYXTERM_RDP_BENCH=1 MYXTERM_RDP_BENCH_USERS="$users" MYXTERM_RDP_TEST_PASSWORD="$pw" \
  MYXTERM_RDP_BENCH_CTL="$CTL" MYXTERM_RDP_BENCH_OUT="$OUT" \
  MYXTERM_RDP_BENCH_SERVER_LOG="docker exec $NAME cat /var/log/xrdp.log" \
  MYXTERM_RDP_BENCH_GFX_MARK="egfx created" \
    cargo test --release --manifest-path "$ROOT/engines/rdp-engine/Cargo.toml" --locked \
    ${CARGO_TARGET_DIR:+--target-dir "$CARGO_TARGET_DIR"} --test gfx_bench -- --ignored --nocapture --exact "$t" \
    || status=1
done

# Which graphics path xrdp used, from its own log (codec choice, GFX capability confirm).
docker exec "$NAME" cat /var/log/xrdp.log 2>/dev/null \
  | grep -iE 'gfx|egfx|codec|caps_confirm|rfx|progressive|bitmap' | sort | uniq -c | sort -rn | head -40 \
  > "$OUT/xrdp-graphics.txt" || true
cat "$OUT/xrdp-graphics.txt"
exit "$status"

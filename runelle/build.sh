#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUNELLE_HOME="${RUNELLE_HOME:-$HOME/.local/runelle}"
BIN_DIR="$RUNELLE_HOME/bin"
STDLIB="$RUNELLE_HOME/stdlib/stage4"
RT="$RUNELLE_HOME/runtime"
CC="${CC:-cc}"
OUT_DIR="$ROOT/target"
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sylphira-runelle-build.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

MODE="build"
if [[ "${1:-}" == "--test" ]]; then
  MODE="test"
elif [[ "${1:-}" == "--cross-check" ]]; then
  MODE="cross"
elif [[ "${1:-}" == "--check" ]]; then
  MODE="check"
fi

mkdir -p "$OUT_DIR"

STDLIB_MODS=(
  "$STDLIB/mem.runelle"
  "$STDLIB/buf.runelle"
  "$STDLIB/vec.runelle"
  "$STDLIB/str.runelle"
  "$STDLIB/hashmap.runelle"
  "$STDLIB/path.runelle"
  "$STDLIB/io.runelle"
  "$STDLIB/audio_dsp.runelle"
  "$STDLIB/shm_ring.runelle"
)

APP_LIBS=(
  "$ROOT/src/util.runelle"
  "$ROOT/src/json_raw.runelle"
  "$ROOT/src/lipsync.runelle"
  "$ROOT/src/avatar.runelle"
  "$ROOT/src/springbone.runelle"
  "$ROOT/src/mtoon.runelle"
  "$ROOT/src/vrm.runelle"
  "$ROOT/src/live2d.runelle"
  "$ROOT/src/tracking.runelle"
  "$ROOT/src/embed.runelle"
)

if [[ "$MODE" == "check" ]]; then
  for f in "${APP_LIBS[@]}" "$ROOT/src/main.runelle" "$ROOT/tests/unit_test.runelle"; do
    "$BIN_DIR/runelle" check "$f"
  done
  "$BIN_DIR/runelle-pkg" resolve "$ROOT"
  exit 0
fi

combine_sources() {
  local entry="$1"
  local out="$2"
  : > "$out"
  for f in "${STDLIB_MODS[@]}" "${APP_LIBS[@]}"; do
    cat "$f" >> "$out"
    printf '\n' >> "$out"
  done
  cat "$entry" >> "$out"
  printf '\n' >> "$out"
}

if [[ "$MODE" == "cross" ]]; then
  COMB="$TMP_DIR/sylphira_combined.runelle"
  combine_sources "$ROOT/src/main.runelle" "$COMB"
  echo "[cross] combined size: $(wc -c < "$COMB") bytes ($(wc -l < "$COMB") lines)"
  echo "[cross] compiling linux-x64 object via rc4opt_3..."
  "$BIN_DIR/rc4opt_3" < "$COMB" > "$TMP_DIR/sylphira-x64.o"
  test -s "$TMP_DIR/sylphira-x64.o"
  echo "[cross] compiling win64 COFF object via rc4-win64..."
  "$BIN_DIR/rc4-win64" < "$COMB" > "$TMP_DIR/sylphira-win64.obj"
  test -s "$TMP_DIR/sylphira-win64.obj"
  echo "[cross] compiling linux-arm64 ELF object via rc4-arm64..."
  "$BIN_DIR/rc4-arm64" < "$COMB" > "$TMP_DIR/sylphira-arm64.o"
  test -s "$TMP_DIR/sylphira-arm64.o"
  echo "[cross] compiling darwin-arm64 Mach-O object via rc4-arm64 --format macho..."
  "$BIN_DIR/rc4-arm64" --format macho < "$COMB" > "$TMP_DIR/sylphira-darwin-arm64.o"
  test -s "$TMP_DIR/sylphira-darwin-arm64.o"
  ls -lh "$TMP_DIR"/sylphira-*.o "$TMP_DIR"/sylphira-*.obj
  echo "[cross] all 4 target codegen checks PASSED."
  exit 0
fi

compile_rt() {
  "$CC" -std=c11 -O2 -Wall -Wextra -Werror -c "$1" -o "$2"
}

build_binary() {
  local entry="$1"
  local out_bin="$2"
  local comb="$TMP_DIR/combined.runelle"
  combine_sources "$entry" "$comb"
  echo "[build] compiling Runelle sources ($(wc -l < "$comb") lines, $(wc -c < "$comb") bytes) with rc4opt_3..."
  "$BIN_DIR/rc4opt_3" < "$comb" > "$TMP_DIR/app.o"
  echo "[build] compiling portable C11 runtimes + sylphira_host_bridge.c..."
  compile_rt "$RT/runtime-stage4-portable.c" "$TMP_DIR/rt_base.o"
  compile_rt "$RT/runtime-stage4-synergy.c" "$TMP_DIR/rt_synergy.o"
  compile_rt "$ROOT/runtime/sylphira_host_bridge.c" "$TMP_DIR/rt_bridge.o"
  echo "[build] linking $out_bin..."
  "$CC" -O2 \
    "$TMP_DIR/rt_base.o" \
    "$TMP_DIR/rt_synergy.o" \
    "$TMP_DIR/rt_bridge.o" \
    "$TMP_DIR/app.o" \
    -Wl,-z,noexecstack \
    -lm \
    -o "$out_bin"
  chmod +x "$out_bin"
  echo "[build] OK: $out_bin ($(wc -c < "$out_bin") bytes)"
}

if [[ "$MODE" == "test" ]]; then
  build_binary "$ROOT/tests/unit_test.runelle" "$OUT_DIR/sylphira_unit_test"
  "$OUT_DIR/sylphira_unit_test"
  exit 0
fi

build_binary "$ROOT/src/main.runelle" "$OUT_DIR/sylphira"

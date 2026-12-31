#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUNELLE_HOME="${RUNELLE_HOME:-$HOME/.local/runelle}"
BIN_DIR="$RUNELLE_HOME/bin"
STDLIB="$RUNELLE_HOME/stdlib/stage4"
RT="$RUNELLE_HOME/runtime"
CC="${CC:-cc}"
AR="${AR:-ar}"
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
elif [[ "${1:-}" == "--ffi-test" ]]; then
  MODE="ffi"
elif [[ "${1:-}" == "--gpu-check" ]]; then
  MODE="gpu"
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
  "$STDLIB/gui.runelle"
  "$STDLIB/gpu.runelle"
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
  "$ROOT/src/host.runelle"
)

if [[ "$MODE" == "check" ]]; then
  for f in "${APP_LIBS[@]}" "$ROOT/src/main.runelle" "$ROOT/tests/unit_test.runelle"; do
    "$BIN_DIR/runelle" check "$f"
  done
  "$BIN_DIR/runelle-pkg" resolve "$ROOT"
  exit 0
fi

if [[ "$MODE" == "gpu" ]]; then
  echo "[gpu] compiling src/gpu_mtoon.runelle to PTX (sm_80)..."
  "$BIN_DIR/runellec-ptx" --arch sm_80 < "$ROOT/src/gpu_mtoon.runelle" > "$TMP_DIR/mtoon_sm80.ptx"
  test -s "$TMP_DIR/mtoon_sm80.ptx"
  echo "[gpu] compiling src/gpu_mtoon.runelle to PTX (sm_120)..."
  "$BIN_DIR/runellec-ptx" --arch sm_120 < "$ROOT/src/gpu_mtoon.runelle" > "$TMP_DIR/mtoon_sm120.ptx"
  test -s "$TMP_DIR/mtoon_sm120.ptx"
  echo "[gpu] compiling src/gpu_mtoon.runelle to SPIR-V..."
  "$BIN_DIR/runellec-spirv" -o "$TMP_DIR/mtoon.spv" "$ROOT/src/gpu_mtoon.runelle"
  test -s "$TMP_DIR/mtoon.spv"
  echo "[gpu] validating SPIR-V via spirv-val..."
  spirv-val "$TMP_DIR/mtoon.spv"
  ls -lh "$TMP_DIR/mtoon_sm80.ptx" "$TMP_DIR/mtoon_sm120.ptx" "$TMP_DIR/mtoon.spv"
  echo "[gpu] PTX (sm_80, sm_120) + SPIR-V validation PASSED."
  exit 0
fi

compile_rt() {
  "$CC" -std=c11 -O2 -Wall -Wextra -Werror -c "$1" -o "$2"
}

if [[ "$MODE" == "ffi" ]]; then
  echo "[ffi] building target/libsylphira.a (-DSYLPHIRA_FFI_STANDALONE)..."
  "$CC" -std=c11 -O2 -Wall -Wextra -Werror -DSYLPHIRA_FFI_STANDALONE -c \
    "$ROOT/runtime/sylphira_host_bridge.c" -o "$TMP_DIR/sylphira_ffi.o"
  rm -f "$OUT_DIR/libsylphira.a"
  "$AR" rcs "$OUT_DIR/libsylphira.a" "$TMP_DIR/sylphira_ffi.o"
  echo "[ffi] verifying zero main and zero r4_* symbols..."
  if nm "$OUT_DIR/libsylphira.a" | grep -E ' (T main|U r4_)'; then
    echo "[ffi] ERROR: forbidden main or r4_* symbol detected in libsylphira.a!" >&2
    exit 1
  fi
  echo "[ffi] compiling and running tests/ffi_smoke.c..."
  "$CC" -std=c11 -O2 -Wall -Wextra -Werror \
    "$ROOT/tests/ffi_smoke.c" "$OUT_DIR/libsylphira.a" -o "$TMP_DIR/ffi_smoke"
  "$TMP_DIR/ffi_smoke"
  echo "[ffi] OK: $OUT_DIR/libsylphira.a ($(wc -c < "$OUT_DIR/libsylphira.a") bytes)"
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

build_binary() {
  local entry="$1"
  local out_bin="$2"
  local comb="$TMP_DIR/combined.runelle"
  combine_sources "$entry" "$comb"
  echo "[build] compiling Runelle sources ($(wc -l < "$comb") lines, $(wc -c < "$comb") bytes) with rc4opt_3..."
  "$BIN_DIR/rc4opt_3" < "$comb" > "$TMP_DIR/app.o"
  echo "[build] compiling portable C11 runtimes + gui + cuda + sylphira_host_bridge.c..."
  compile_rt "$RT/runtime-stage4-portable.c" "$TMP_DIR/rt_base.o"
  compile_rt "$RT/runtime-stage4-synergy.c" "$TMP_DIR/rt_synergy.o"
  compile_rt "$RT/runtime-stage4-gui.c" "$TMP_DIR/rt_gui.o"
  compile_rt "$RT/runtime-stage4-cuda.c" "$TMP_DIR/rt_cuda.o"
  compile_rt "$ROOT/runtime/sylphira_host_bridge.c" "$TMP_DIR/rt_bridge.o"
  echo "[build] linking $out_bin..."
  "$CC" -O2 \
    "$TMP_DIR/rt_base.o" \
    "$TMP_DIR/rt_synergy.o" \
    "$TMP_DIR/rt_gui.o" \
    "$TMP_DIR/rt_cuda.o" \
    "$TMP_DIR/rt_bridge.o" \
    "$TMP_DIR/app.o" \
    -Wl,-z,noexecstack \
    -lm -ldl \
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

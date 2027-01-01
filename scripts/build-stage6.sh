#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
S6_DIR="$ROOT/runelle/stage6"
OUT_DIR="${OUT_DIR:-$ROOT/runelle/target/stage6}"
CC="${CC:-cc}"

RUN_TESTS=1
RC6="${RC6:-/tmp/rc6_shared/rc6_3}"
RT6_OBJ="${RT6_OBJ:-}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --build-only)
      RUN_TESTS=0
      shift
      ;;
    --rc6)
      RC6="$2"
      shift 2
      ;;
    --rt6-obj)
      RT6_OBJ="$2"
      shift 2
      ;;
    *)
      if [[ -x "$1" ]]; then
        RC6="$1"
        shift
      else
        echo "[stage6] unknown argument: $1" >&2
        exit 2
      fi
      ;;
  esac
done

if [[ ! -x "$RC6" ]]; then
  echo "[stage6] ERROR: rc6_3 compiler not found or not executable at: $RC6" >&2
  exit 1
fi

if [[ -z "$RT6_OBJ" ]]; then
  RC6_DIR="$(dirname "$RC6")"
  if [[ -f "$RC6_DIR/runtime-stage6-vheap.o" ]]; then
    RT6_OBJ="$RC6_DIR/runtime-stage6-vheap.o"
  elif [[ -f "/tmp/rc6_shared/runtime-stage6-vheap.o" ]]; then
    RT6_OBJ="/tmp/rc6_shared/runtime-stage6-vheap.o"
  else
    echo "[stage6] ERROR: runtime-stage6-vheap.o not found (set RT6_OBJ)." >&2
    exit 1
  fi
fi

mkdir -p "$OUT_DIR"

echo "[stage6] 1/4 compiling springbone_s6.runelle (--lib --emit-rmi)..."
"$RC6" "$S6_DIR/springbone_s6.runelle" \
  --lib \
  --emit-rmi "$OUT_DIR/springbone_s6.rmi" \
  -o "$OUT_DIR/springbone_s6.o"

echo "[stage6] 2/4 compiling mtoon_s6.runelle (--import-rmi springbone_s6.rmi --lib --emit-rmi)..."
"$RC6" "$S6_DIR/mtoon_s6.runelle" \
  --import-rmi "$OUT_DIR/springbone_s6.rmi" \
  --lib \
  --emit-rmi "$OUT_DIR/mtoon_s6.rmi" \
  -o "$OUT_DIR/mtoon_s6.o"

echo "[stage6] 3/4 compiling lipsync_s6.runelle (--import-rmi springbone_s6.rmi --lib --emit-rmi)..."
"$RC6" "$S6_DIR/lipsync_s6.runelle" \
  --import-rmi "$OUT_DIR/springbone_s6.rmi" \
  --lib \
  --emit-rmi "$OUT_DIR/lipsync_s6.rmi" \
  -o "$OUT_DIR/lipsync_s6.o"

grep -q '^RMI1$' "$OUT_DIR/springbone_s6.rmi"
grep -q '^STRUCT Vec4 ' "$OUT_DIR/springbone_s6.rmi"
grep -q '^RMI1$' "$OUT_DIR/mtoon_s6.rmi"
grep -q '^RMI1$' "$OUT_DIR/lipsync_s6.rmi"
grep -q '^ENUM Viseme 6 ' "$OUT_DIR/lipsync_s6.rmi"

echo "[stage6] 4/4 compiling sylphira_s6_test.runelle with 3 imported .rmi interfaces..."
"$RC6" "$S6_DIR/sylphira_s6_test.runelle" \
  --import-rmi "$OUT_DIR/springbone_s6.rmi" \
  --import-rmi "$OUT_DIR/mtoon_s6.rmi" \
  --import-rmi "$OUT_DIR/lipsync_s6.rmi" \
  -o "$OUT_DIR/sylphira_s6_test.o"

echo "[stage6] linking $OUT_DIR/sylphira_s6_test (libc-only, zero r4_*)..."
"$CC" -no-pie \
  "$OUT_DIR/sylphira_s6_test.o" \
  "$OUT_DIR/springbone_s6.o" \
  "$OUT_DIR/mtoon_s6.o" \
  "$OUT_DIR/lipsync_s6.o" \
  "$RT6_OBJ" \
  -Wl,-z,noexecstack \
  -o "$OUT_DIR/sylphira_s6_test"

chmod +x "$OUT_DIR/sylphira_s6_test"

if command -v nm >/dev/null 2>&1; then
  if nm "$OUT_DIR/sylphira_s6_test" | grep -q ' r4_'; then
    echo "[stage6] ERROR: Stage-4 r4_* symbol detected in Stage-6 binary!" >&2
    exit 1
  fi
fi

echo "[stage6] built $OUT_DIR/sylphira_s6_test ($(wc -c < "$OUT_DIR/sylphira_s6_test") bytes)"

if [[ "$RUN_TESTS" -eq 1 ]]; then
  echo "[stage6] running sylphira_s6_test..."
  "$OUT_DIR/sylphira_s6_test"
  echo "[stage6] ALL STAGE-6C TESTS PASSED."
fi

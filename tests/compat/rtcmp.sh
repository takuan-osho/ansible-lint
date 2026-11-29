#!/bin/sh
# usage: rtcmp.sh FILELIST [1.1|1.2]
# Compares the round-trip loader (node tree and comments) with ruamel.yaml via examples/rtdump.
. "$(dirname "$0")/common.sh" || exit $?
HERE=$(cd "$(dirname "$0")" && pwd)
V=${2:-1.1}
cd "$ORIG_REPO" || exit 9
python "$HERE/rt_oracle.py" "$1" "$V" > "$OUT_DIR/rt_old.txt" 2> "$OUT_DIR/rt_old.err"
"$RS_ROOT/target/release/examples/rtdump" "$1" "$V" > "$OUT_DIR/rt_new.txt" 2> "$OUT_DIR/rt_new.err"
if cmp -s "$OUT_DIR/rt_old.txt" "$OUT_DIR/rt_new.txt"; then echo "identical"; else
  diff "$OUT_DIR/rt_old.txt" "$OUT_DIR/rt_new.txt" | head -"${N:-30}"; fi

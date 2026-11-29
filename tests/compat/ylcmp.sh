#!/bin/sh
# usage: ylcmp.sh FILELIST [YAMLLINT_FILE]
# Compares yamllint (with the ansible-lint configuration) with the port's examples/yamllintdump.
. "$(dirname "$0")/common.sh" || exit $?
HERE=$(cd "$(dirname "$0")" && pwd)
L=$1; shift
cd "$ORIG_REPO" || exit 9
python "$HERE/yamllint_oracle.py" "$@" < "$L" > "$OUT_DIR/yl_old.txt" 2>/dev/null
"$RS_ROOT/target/release/examples/yamllintdump" "$@" < "$L" > "$OUT_DIR/yl_new.txt" 2>/dev/null
wc -l < "$OUT_DIR/yl_old.txt"; wc -l < "$OUT_DIR/yl_new.txt"
diff "$OUT_DIR/yl_old.txt" "$OUT_DIR/yl_new.txt" > "$OUT_DIR/yl.diff"
grep -c '^[<>]' "$OUT_DIR/yl.diff"
head -"${YLN:-40}" "$OUT_DIR/yl.diff" | cut -c1-230

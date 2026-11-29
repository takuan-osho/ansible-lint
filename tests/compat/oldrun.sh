#!/bin/sh
# usage: oldrun.sh NAME ARGS...  - run the original in ORIG_REPO; output in $OUT_DIR/NAME_old.{out,err}
. "$(dirname "$0")/common.sh" || exit $?
N=$1; shift
cd "$ORIG_REPO" || exit 9
NO_COLOR=1 ansible-lint "$@" > "$OUT_DIR/${N}_old.out" 2> "$OUT_DIR/${N}_old.err"
echo "rc=$?" >> "$OUT_DIR/${N}_old.err"
tail -2 "$OUT_DIR/${N}_old.err"

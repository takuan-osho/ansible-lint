#!/bin/sh
# usage: newrun.sh NAME ARGS...  - run the port in ORIG_REPO; output in $OUT_DIR/NAME_new.{out,err}
. "$(dirname "$0")/common.sh" || exit $?
N=$1; shift
cd "$ORIG_REPO" || exit 9
NO_COLOR=1 "$NEW" "$@" > "$OUT_DIR/${N}_new.out" 2> "$OUT_DIR/${N}_new.err"
echo "rc=$?" >> "$OUT_DIR/${N}_new.err"
tail -2 "$OUT_DIR/${N}_new.err"

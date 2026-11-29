#!/bin/bash
# Run the original ansible-lint and the Rust port with the same arguments on a
# directory and compare stdout, filtered stderr, exit code and the resulting
# file tree (which differs only when --fix is used).
#
# usage: compare.sh [-s SRC_DIR] [-o OUT_DIR] [-n NAME] -- ARGS...
#   SRC_DIR  directory to lint (default: current directory); it is copied for
#            every run and never modified
#   OUT_DIR  where outputs are kept (default: /tmp/compare)
#   NAME     prefix for the output files (default: case)
# Environment: ORIG (default ansible-lint), PORT (default ansible-lint-rs).
# Exit status: 0 when identical, 1 when different.
set -u
SRC=$PWD; OUT=/tmp/compare; NAME=case
ORIG=${ORIG:-ansible-lint}; PORT=${PORT:-ansible-lint-rs}
while getopts "s:o:n:" o; do
  case $o in s) SRC=$OPTARG ;; o) OUT=$OPTARG ;; n) NAME=$OPTARG ;; *) exit 2 ;; esac
done
shift $((OPTIND - 1))
[ "${1:-}" = "--" ] && shift
mkdir -p "$OUT"
# The work directory has the same path for both runs, so absolute paths in the
# output are identical.
W=/tmp/compare-work
filter_err() {
  grep -v 'DEPRECATION WARNING\|DeprecationWarning\|display.py\|Deprecation warnings can be disabled\|^Origin: \|_constructor.py\|display.warning\|tracemalloc\|^oneline\|^tree\|PATH altered' "$1" | grep -v '^[[:space:]]*$'
}
run() { # tool tag args...
  local tool=$1 tag=$2; shift 2
  rm -rf "$W"; mkdir -p "$W"; rsync -a "$SRC"/ "$W"/
  (cd "$W" && "$tool" "$@" > "$OUT/$NAME.$tag.out" 2> "$OUT/$NAME.$tag.err"; echo $? > "$OUT/$NAME.$tag.rc")
  filter_err "$OUT/$NAME.$tag.err" > "$OUT/$NAME.$tag.log"
  rm -rf "$OUT/$NAME.$tag.tree"; cp -a "$W" "$OUT/$NAME.$tag.tree"
}
run "$ORIG" orig "$@"
run "$PORT" port "$@"
st=""
cmp -s "$OUT/$NAME.orig.out" "$OUT/$NAME.port.out" || st="$st STDOUT"
cmp -s "$OUT/$NAME.orig.log" "$OUT/$NAME.port.log" || st="$st STDERR"
cmp -s "$OUT/$NAME.orig.rc" "$OUT/$NAME.port.rc" || st="$st RC($(cat "$OUT/$NAME.orig.rc")/$(cat "$OUT/$NAME.port.rc"))"
diff -rq "$OUT/$NAME.orig.tree" "$OUT/$NAME.port.tree" > "$OUT/$NAME.tree.diff" 2>&1 || st="$st TREE"
if [ -n "$st" ]; then echo "DIFF$st: $NAME $*"; exit 1; fi
echo "SAME: $NAME $*"

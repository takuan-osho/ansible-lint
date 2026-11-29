#!/bin/bash
# usage: compare-cases.sh CASEFILE SRC_DIR OUT_DIR
# CASEFILE has one line of arguments per case (shell quoting allowed).
# Runs compare.sh for every line and prints a summary.
set -u
CASES=$1; SRC=$2; OUT=$3
n=0; bad=0
while IFS= read -r line; do
  [ -z "$line" ] && continue
  n=$((n+1))
  eval "set -- $line"
  if ! "$(dirname "$0")/compare.sh" -s "$SRC" -o "$OUT" -n "$n" -- "$@" > "$OUT/$n.result" 2>&1; then
    bad=$((bad+1)); cat "$OUT/$n.result"
  fi
done < "$CASES"
echo "cases $n, different $bad"
[ "$bad" = 0 ]

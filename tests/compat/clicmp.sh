#!/bin/sh
# usage: clicmp.sh CASEFILE [DIR]
# One argument line per case. Runs the original and the port in DIR (default
# ORIG_REPO) and compares stdout, filtered stderr and the exit code.
# Case lines are passed to `eval`, so they may use $OUT_DIR.
. "$(dirname "$0")/common.sh" || exit $?
D=${2:-$ORIG_REPO}
cd "$D" || exit 9
mkdir -p "$OUT_DIR/cli"
n=0; bad=0
while IFS= read -r line; do
  [ -z "$line" ] && continue
  n=$((n+1))
  eval "ansible-lint $line" > "$OUT_DIR/cli/$n.old.out" 2> "$OUT_DIR/cli/$n.old.err"; orc=$?
  eval "$NEW $line" > "$OUT_DIR/cli/$n.new.out" 2> "$OUT_DIR/cli/$n.new.err"; nrc=$?
  st=""
  cmp -s "$OUT_DIR/cli/$n.old.out" "$OUT_DIR/cli/$n.new.out" || st="$st STDOUT"
  [ "$orc" = "$nrc" ] || st="$st RC($orc/$nrc)"
  # Python prints deprecation warnings of its own libraries; they are not compared.
  grep -v "DEPRECATION WARNING\|^[[:space:]]*$\|^$\|DeprecationWarning\|display.py\|Deprecation warnings can be disabled\|^Origin: \|^$\|_constructor.py\|display.warning\|tracemalloc\|^oneline\|^tree\|PATH altered" "$OUT_DIR/cli/$n.old.err" | grep -v "^[[:space:]]*$" > "$OUT_DIR/cli/$n.old.log"
  grep -v "^$\|PATH altered" "$OUT_DIR/cli/$n.new.err" | grep -v "^[[:space:]]*$" > "$OUT_DIR/cli/$n.new.log"
  cmp -s "$OUT_DIR/cli/$n.old.log" "$OUT_DIR/cli/$n.new.log" || st="$st STDERR"
  if [ -n "$st" ]; then bad=$((bad+1)); echo "DIFF$st: [$n] $line"; fi
done < "$1"
echo "cases $n, different $bad"

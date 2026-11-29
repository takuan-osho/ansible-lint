#!/bin/sh
# usage: clicmp.sh CASEFILE DIR
# One argument line per case. Runs the original and the port in DIR (a
# private copy of the original repository) and compares stdout, stderr
# (both filtered the same way) and the exit code.
# Needs: TOOLS (with venv/), RS_ROOT, OUT_DIR.
D=${2:?directory}
NEW=${RS_ROOT:?}/target/release/ansible-lint
O=${OUT_DIR:?}/cli
cd "$D" || exit 9
export PATH=${TOOLS:?}/venv/bin:$PATH NO_COLOR=1
mkdir -p "$O"
filt() { grep -v "DeprecationWarning\|display.py\|_constructor.py\|display.warning\|tracemalloc\|PATH altered" "$1" | grep -v '^[[:space:]]*$'; }
n=0; bad=0
while IFS= read -r line; do
  [ -z "$line" ] && continue
  n=$((n+1))
  eval "ansible-lint $line" > "$O/$n.old.out" 2> "$O/$n.old.err"; orc=$?
  eval "$NEW $line" > "$O/$n.new.out" 2> "$O/$n.new.err"; nrc=$?
  st=""
  cmp -s "$O/$n.old.out" "$O/$n.new.out" || st="$st STDOUT"
  [ "$orc" = "$nrc" ] || st="$st RC($orc/$nrc)"
  filt "$O/$n.old.err" > "$O/$n.old.log"
  filt "$O/$n.new.err" > "$O/$n.new.log"
  cmp -s "$O/$n.old.log" "$O/$n.new.log" || st="$st STDERR"
  if [ -n "$st" ]; then bad=$((bad+1)); echo "DIFF$st: [$n] $line"; fi
done < "$1"
echo "cases $n, different $bad"

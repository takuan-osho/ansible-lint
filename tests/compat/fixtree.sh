#!/bin/sh
# usage: fixtree.sh CASEFILE
# Each line holds the arguments of one run. The original and the port run in
# a fresh copy of the repository (TOOLS/repo); output, exit code, log lines
# and the resulting file trees are compared.
# Needs: TOOLS (with venv/ and repo/), RS_ROOT, OUT_DIR, WORK_DIR.
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/lib.sh"
T=${TOOLS:?}
NEW=${NEW:-${RS_ROOT:?}/target/release/ansible-lint}
W=${WORK_DIR:?}/ft
O=${OUT_DIR:?}/ft
export PATH=$T/venv/bin:$PATH NO_COLOR=1
mkdir -p "$O" "$W"
n=0; bad=0
while IFS= read -r line; do
  [ -z "$line" ] && continue
  n=$((n+1))
  rsync -a --delete "$T/repo/" "$W/"
  (cd "$W" && eval "ansible-lint $line" > "$O/$n.old.out" 2> "$O/$n.old.err"); orc=$?
  rm -rf "${W}_old"; cp -R "$W" "${W}_old"
  rsync -a --delete "$T/repo/" "$W/"
  (cd "$W" && eval "$NEW $line" > "$O/$n.new.out" 2> "$O/$n.new.err"); nrc=$?
  st=""
  diff -rq "${W}_old" "$W" > "$O/$n.tree" 2>&1 || st="$st TREE"
  norm "$O/$n.old.out" > "$O/$n.old.nout"; norm "$O/$n.new.out" > "$O/$n.new.nout"
  cmp -s "$O/$n.old.nout" "$O/$n.new.nout" || st="$st STDOUT"
  [ "$orc" = "$nrc" ] || st="$st RC($orc/$nrc)"
  filt "$O/$n.old.err" > "$O/$n.old.log"
  filt "$O/$n.new.err" > "$O/$n.new.log"
  cmp -s "$O/$n.old.log" "$O/$n.new.log" || st="$st LOG"
  if [ -n "$st" ]; then bad=$((bad+1)); echo "DIFF$st: [$n] $line"; fi
done < "$1"
echo "cases $n, different $bad"

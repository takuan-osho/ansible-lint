#!/bin/sh
# usage: fixtree.sh CASEFILE
# Each line holds the arguments of one run. The original and the port each
# run in a fresh copy of the repository (REPO_COPY -> WORK_DIR); stdout, exit
# code, log lines and the whole file tree after the run are compared.
. "$(dirname "$0")/common.sh" || exit $?
for v in REPO_COPY WORK_DIR; do
  eval "val=\${$v:-}"
  [ -n "$val" ] || { echo "$v is not set" >&2; exit 64; }
done
mkdir -p "$OUT_DIR/ft" "$WORK_DIR"
n=0; bad=0
while IFS= read -r line; do
  [ -z "$line" ] && continue
  n=$((n+1))
  rsync -a --delete "$REPO_COPY/" "$WORK_DIR/"
  (cd "$WORK_DIR" && eval "ansible-lint $line" > "$OUT_DIR/ft/$n.old.out" 2> "$OUT_DIR/ft/$n.old.err"); orc=$?
  rm -rf "${WORK_DIR}_old"; cp -R "$WORK_DIR" "${WORK_DIR}_old"
  rsync -a --delete "$REPO_COPY/" "$WORK_DIR/"
  (cd "$WORK_DIR" && eval "$NEW $line" > "$OUT_DIR/ft/$n.new.out" 2> "$OUT_DIR/ft/$n.new.err"); nrc=$?
  st=""
  diff -rq "${WORK_DIR}_old" "$WORK_DIR" > "$OUT_DIR/ft/$n.tree" 2>&1 || st="$st TREE"
  cmp -s "$OUT_DIR/ft/$n.old.out" "$OUT_DIR/ft/$n.new.out" || st="$st STDOUT"
  [ "$orc" = "$nrc" ] || st="$st RC($orc/$nrc)"
  grep "^ERROR\|^WARNING" "$OUT_DIR/ft/$n.old.err" | grep -v "display.py\|Deprecation" | sort > "$OUT_DIR/ft/$n.old.log"
  grep "^ERROR\|^WARNING" "$OUT_DIR/ft/$n.new.err" | sort > "$OUT_DIR/ft/$n.new.log"
  cmp -s "$OUT_DIR/ft/$n.old.log" "$OUT_DIR/ft/$n.new.log" || st="$st LOG"
  if [ -n "$st" ]; then bad=$((bad+1)); echo "DIFF$st: [$n] $line"; fi
done < "$1"
echo "cases $n, different $bad"

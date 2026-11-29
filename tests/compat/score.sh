#!/bin/sh
# Compatibility score of the Rust port against the original ansible-lint.
#
# usage: tests/compat/score.sh [1|2|3|4|all]
#
# Variables (all have no default that depends on a private path except where
# the harness lives; override them for your machine):
#   RS_ROOT   worktree of the port (default: the repository of this script)
#   ORIG      checkout of the original ansible-lint (the oracle)
#   TOOLS     directory with repo/ (copy of ORIG) and venv/ (original
#             ansible-lint + ansible-core)
#   CASES     directory with the case files (ftcases1.txt, cases1.txt)
#   PLAYBOOKS directory with a sanitised copy of real playbooks (no
#             ansible.cfg, no inventory, no secrets)
#   OUT_DIR / WORK_DIR  scratch directories of this run
#
# Parts: 1 lint of "examples test/fixtures", 2 lint of PLAYBOOKS (whole tree
# and each top-level playbook), 3 --fix trees (ftcases + PLAYBOOKS), 4 CLI.
# Score of a part = identical units / all units. A unit is one output line
# (parts 1, 2; plus one for the exit code) or one case (parts 3, 4).
HERE=$(cd "$(dirname "$0")" && pwd)
RS_ROOT=${RS_ROOT:-$(cd "$HERE/../.." && pwd)}
: "${TOOLS:?set TOOLS}" "${ORIG:?set ORIG}" "${OUT_DIR:?set OUT_DIR}" "${WORK_DIR:?set WORK_DIR}"
CASES=${CASES:-$TOOLS/w}
PLAYBOOKS=${PLAYBOOKS:-}
NEW=${NEW:-$RS_ROOT/target/release/ansible-lint}
export PATH=$TOOLS/venv/bin:$PATH NO_COLOR=1 RS_ROOT OUT_DIR WORK_DIR NEW
mkdir -p "$OUT_DIR" "$WORK_DIR"
# A private home: with --offline both tools keep the mock files and caches
# below ~/.ansible. In a shared home, runs of other workers delete them.
HOME=$WORK_DIR/home${1:-all}; export HOME
mkdir -p "$HOME"
# Private copy of the original repository: other runs in the shared checkout
# create and delete mock files and make the results flaky.
ORIGCOPY=$WORK_DIR/orig_${1:-all}
prep_orig() {
  rsync -a --delete --exclude=.cache "$TOOLS/repo/" "$ORIGCOPY/"
}
. "$HERE/lib.sh"
PART=${1:-all}
RESULT=$OUT_DIR/score_$PART.txt
[ "$PART" = total ] || : > "$RESULT"

filter_err() { filt "$1"; }

# unit_run NAME DIR ARGS...: runs old and new in DIR, appends the unit counts
unit_run() {
  name=$1; dir=$2; shift 2
  o=$OUT_DIR/units; mkdir -p "$o"
  # no .pyc: a cached module would hide its SyntaxWarning from the second tool
  export PYTHONDONTWRITEBYTECODE=1
  (cd "$dir" && ansible-lint "$@" > "$o/$name.old.out" 2> "$o/$name.old.err"; echo "rc=$?" >> "$o/$name.old.out")
  (cd "$dir" && "$NEW" "$@" > "$o/$name.new.out" 2> "$o/$name.new.err"; echo "rc=$?" >> "$o/$name.new.out")
  filter_err "$o/$name.old.err" > "$o/$name.old.log"
  filter_err "$o/$name.new.err" > "$o/$name.new.log"
  # accepted difference: the order of a Python set in one message is random
  # in the original
  cat "$o/$name.old.out" "$o/$name.old.log" | sed "s/{'argv', 'cmd'}/{'cmd', 'argv'}/" > "$o/$name.old.all"
  cat "$o/$name.new.out" "$o/$name.new.log" | sed "s/{'argv', 'cmd'}/{'cmd', 'argv'}/" > "$o/$name.new.all"
  python3 "$HERE/lines.py" "$o/$name.old.all" "$o/$name.new.all" v 2> "$o/$name.diff"
}

sum_units() { # reads "same total" lines on stdin
  awk '{s+=$1; t+=$2} END {printf "%d %d\n", s, t}'
}

report() { # name same total
  pct=$(awk -v s="$2" -v t="$3" 'BEGIN {if (t==0) print "100.000"; else printf "%.3f", 100*s/t}')
  echo "part $1: $2 / $3 = $pct %" | tee -a "$RESULT"
}

part1() {
  prep_orig
  r=$(unit_run base "$ORIGCOPY" --offline -f pep8 examples test/fixtures)
  set -- $r; report 1 "$1" "$2"
}

prep_real() { # fresh copy of the playbooks in $WORK_DIR/real_$PART
  rm -rf "$WORK_DIR/real_$PART"; mkdir -p "$WORK_DIR/real_$PART"
  rsync -a --exclude=ansible.cfg --exclude='*hosts*' --exclude='inventory*' \
    $PLAYBOOK_EXCLUDES \
    "$PLAYBOOKS/" "$WORK_DIR/real_$PART/"
  printf '[all]\nlocalhost ansible_connection=local\n' > "$WORK_DIR/inventory_$PART.ini"
  export ANSIBLE_INVENTORY=$WORK_DIR/inventory_$PART.ini
}

part2() {
  [ -n "$PLAYBOOKS" ] || { echo "part 2: skipped (PLAYBOOKS not set)"; return; }
  prep_real
  : > "$OUT_DIR/p2.units"
  unit_run real_all "$WORK_DIR/real_$PART" --offline -f pep8 . >> "$OUT_DIR/p2.units"
  for f in $(cd "$WORK_DIR/real_$PART" && ls | grep -E '\.ya?ml$'); do
    prep_real
    unit_run "real_$f" "$WORK_DIR/real_$PART" --offline -f pep8 "$f" >> "$OUT_DIR/p2.units"
  done
  r=$(sum_units < "$OUT_DIR/p2.units"); set -- $r; report 2 "$1" "$2"
}

# one --fix case on the playbooks, in a fresh copy for old and new
fix_case() { # n args...
  n=$1; shift
  o=$OUT_DIR/pfix; mkdir -p "$o"
  d=$WORK_DIR/real_$PART
  prep_real
  (cd "$d" && ansible-lint "$@" > "$o/$n.old.out" 2> "$o/$n.old.err"; echo "rc=$?" >> "$o/$n.old.out")
  rm -rf "${d}_old"; cp -R "$d" "${d}_old"
  prep_real
  (cd "$d" && "$NEW" "$@" > "$o/$n.new.out" 2> "$o/$n.new.err"; echo "rc=$?" >> "$o/$n.new.out")
  st=""
  diff -rq -x .cache "${d}_old" "$d" > "$o/$n.tree" 2>&1 || st="$st TREE"
  norm "$o/$n.old.out" > "$o/$n.old.nout"; norm "$o/$n.new.out" > "$o/$n.new.nout"
  cmp -s "$o/$n.old.nout" "$o/$n.new.nout" || st="$st STDOUT"
  filt "$o/$n.old.err" > "$o/$n.old.log"
  filt "$o/$n.new.err" > "$o/$n.new.log"
  cmp -s "$o/$n.old.log" "$o/$n.new.log" || st="$st LOG"
  [ -z "$st" ] || echo "DIFF$st: [pfix $n] $*"
  [ -z "$st" ] || { mkdir -p "$o/$n.trees"; rm -rf "$o/$n.trees/old" "$o/$n.trees/new"; cp -R "${d}_old" "$o/$n.trees/old"; cp -R "$d" "$o/$n.trees/new"; }
  [ -z "$st" ]
}

part3() {
  # PFIX_ONLY=1: only the --fix cases on the playbook copy
  tn=0; td=0
  if [ -z "$PFIX_ONLY" ]; then
    out=$(sh "$HERE/fixtree.sh" "$CASES/ftcases1.txt" 2>&1)
    echo "$out" | tee "$OUT_DIR/p3.fixtree.txt" | grep '^DIFF'
    last=$(echo "$out" | tail -1)
    tn=$(echo "$last" | sed 's/cases \([0-9]*\), different \([0-9]*\)/\1/')
    td=$(echo "$last" | sed 's/cases \([0-9]*\), different \([0-9]*\)/\2/')
  fi
  if [ -n "$PLAYBOOKS" ]; then
    : > "$OUT_DIR/p3.pfix.txt"
    prep_real
    for f in $(cd "$WORK_DIR/real_$PART" && ls | grep -E '\.ya?ml$'); do
      tn=$((tn+1))
      fix_case "$f" --offline -f pep8 --fix "$f" >> "$OUT_DIR/p3.pfix.txt" || td=$((td+1))
    done
    tn=$((tn+1))
    fix_case all_fix --offline -f pep8 --fix . >> "$OUT_DIR/p3.pfix.txt" || td=$((td+1))
    cat "$OUT_DIR/p3.pfix.txt"
  fi
  report 3 $((tn-td)) "$tn"
}

part4() {
  prep_orig
  c=0; tot=0
  : > "$OUT_DIR/p4.txt"
  # the sarif case of cases1.txt writes a file: keep it in OUT_DIR
  sed "s|[^ ]*/out/cli/x.sarif|$OUT_DIR/x.sarif|" "$CASES/cases1.txt" > "$OUT_DIR/cases1.txt"
  for cf in "$OUT_DIR/cases1.txt" "$HERE/cli_cases.txt"; do
    [ -f "$cf" ] || continue
    sh "$HERE/clicmp.sh" "$cf" "$ORIGCOPY" 2>&1 | tee -a "$OUT_DIR/p4.txt" | grep '^DIFF'
  done
  c=$(grep '^cases' "$OUT_DIR/p4.txt" | sed 's/cases \([0-9]*\), different \([0-9]*\)/\1/' | paste -sd+ - | bc)
  d=$(grep '^cases' "$OUT_DIR/p4.txt" | sed 's/cases \([0-9]*\), different \([0-9]*\)/\2/' | paste -sd+ - | bc)
  report 4 $((c-d)) "$c"
}

total() { # sums the part lines of every score file of OUT_DIR (score_1..4 or score_all)
  cat "$OUT_DIR"/score_*.txt 2>/dev/null |
    awk '/^part/ {s+=$3; t+=$5} END {if (t == 0) print "TOTAL: no results"; else printf "TOTAL: %d / %d = %.3f %%\n", s, t, 100*s/t}'
}

case $PART in
  1) part1;; 2) part2;; 3) part3;; 4) part4;;
  total) total;;
  all) part1; part2; part3; part4; total;;
esac

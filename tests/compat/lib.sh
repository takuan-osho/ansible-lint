# Shared by clicmp.sh, fixtree.sh and score.sh.
#
# filt FILE: the stderr of a run without what depends on the machine or on
# Python internals:
#  - Python warnings that name the site-packages path of the original
#    (AnsibleWarning records: "WARNING /…/display.py:722 AnsibleWarning …"),
#  - blank lines and the timing of the syntax check ("(0.36s)"),
#  - the frames of a Python traceback (the header and the last line, the
#    exception, are kept).
# The log records are then sorted: the original keeps its files in a Python
# set whose order changes from run to run (string hashes are randomized), so
# the order of the log lines of different files is random in the original.
# norm FILE: stdout without the random names of the temporary playbooks that
# the syntax check of a role writes (play<random>.yml).
# The order of a Python set is random in the original; the port prints a
# fixed order. Two messages print a set: the mutually exclusive arguments of
# args[module] and the lists in the invalid --fix value error.
norm() {
  sed -E 's#/play[A-Za-z0-9_]+\.yml#/PLAY.yml#g' "$1" |
    sed "s/{'argv', 'cmd'}/{'cmd', 'argv'}/g"
}

sort_sets() {
  perl -pe 's/(Found invalid value\(s\) \()(.*?)(\) for --fix)/$1.join(", ", sort split(m{, }, $2)).$3/e;
            s/(must be one of: )(.*?)(\. Valid values)/$1.join(", ", sort split(m{, }, $2)).$3/e;
            s/\{\x27argv\x27, \x27cmd\x27\}/{\x27cmd\x27, \x27argv\x27}/g'
}

filt() {
  grep -v "DeprecationWarning\|AnsibleWarning\|display.warning\|tracemalloc\|PATH altered" "$1" |
    grep -v '^[[:space:]]*$' |
    sed -E 's#/play[A-Za-z0-9_]+\.yml#/PLAY.yml#g' |
    sed 's/ ([0-9.]*s)$//' |
    sort_sets |
    awk 'intb && /^[ \t]/ {next} {intb=0} /^Traceback/ {intb=1} {print}' |
    awk 'BEGIN {rec=""}
      /^(CRITICAL|ERROR|WARNING|INFO|DEBUG) |^\[DEPRECATION WARNING\]|^\[WARNING\]/ {if (rec != "") print rec; rec=$0; next}
      {rec = rec "\001" $0}
      END {if (rec != "") print rec}' |
    sort |
    tr '\001' '\n'
}

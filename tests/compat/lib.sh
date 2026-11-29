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
norm() {
  sed -E 's#/play[A-Za-z0-9_]+\.yml#/PLAY.yml#g' "$1"
}

filt() {
  grep -v "DeprecationWarning\|AnsibleWarning\|display.warning\|tracemalloc\|PATH altered" "$1" |
    grep -v '^[[:space:]]*$' |
    sed -E 's#/play[A-Za-z0-9_]+\.yml#/PLAY.yml#g' |
    sed 's/ ([0-9.]*s)$//' |
    awk 'intb && /^[ \t]/ {next} {intb=0} /^Traceback/ {intb=1} {print}' |
    awk 'BEGIN {rec=""}
      /^(CRITICAL|ERROR|WARNING|INFO|DEBUG) |^\[DEPRECATION WARNING\]|^\[WARNING\]/ {if (rec != "") print rec; rec=$0; next}
      {rec = rec "\001" $0}
      END {if (rec != "") print rec}' |
    sort |
    tr '\001' '\n'
}

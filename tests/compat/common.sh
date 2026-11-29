#!/bin/sh
# Common settings of the comparison scripts. Sourced by them; do not run it.
#
# Required variables (no default, so that no path of one machine is baked in):
#   ORIG_REPO   checkout of ansible-lint v26.11.1 (the oracle; never modified)
#   VENV_BIN    bin directory of a virtualenv with ansible-lint 26.11.1,
#               ansible-core, yamllint and black installed
#   RS_ROOT     checkout of this repository, built with
#               `cargo build --release --examples`
#   OUT_DIR     directory for results (created if missing; do not share it
#               between two runs that happen at the same time)
# Needed only by fixtree.sh:
#   REPO_COPY   pristine copy of ORIG_REPO
#               (`rsync -a --exclude .git "$ORIG_REPO/" "$REPO_COPY/"`)
#   WORK_DIR    scratch directory (emptied and refilled for every case)
for v in ORIG_REPO VENV_BIN RS_ROOT OUT_DIR; do
  eval "val=\${$v:-}"
  if [ -z "$val" ]; then
    echo "$v is not set (see tests/compat/README.md)" >&2
    exit 64
  fi
done
NEW="$RS_ROOT/target/release/ansible-lint"
mkdir -p "$OUT_DIR"
export PATH="$VENV_BIN:$PATH"

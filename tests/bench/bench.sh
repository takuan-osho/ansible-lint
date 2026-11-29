#!/bin/sh
# Usage: tests/bench/bench.sh [-n RUNS] [-w WORKLOADS] [--tools old,new]
# Env (required): ORIG_REPO, VENV, REPO_COPY, WORK_DIR
# Env (optional): RS_ROOT, NEW_BIN, REAL_COPY and REAL_INV (own playbooks + inventory)
exec python3 "$(dirname "$0")/bench.py" "$@"

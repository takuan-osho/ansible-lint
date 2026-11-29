# Comparison scripts

These scripts run the original ansible-lint (the oracle) and the Rust port on
the same input and show the differences. They are not part of `cargo test`:
they need Ansible, Python and a checkout of the original.

No paths are built in. Set these variables first:

| Variable | Meaning |
| --- | --- |
| `ORIG_REPO` | checkout of ansible-lint **v26.11.1** (read only; the scripts run the original inside it) |
| `VENV_BIN` | `bin` directory of a virtualenv with ansible-lint 26.11.1 (and so ansible-core, yamllint, ruamel.yaml, black) |
| `RS_ROOT` | this repository, built with `cargo build --release --examples` |
| `OUT_DIR` | directory for results (created if needed; use a different one for each parallel run) |
| `REPO_COPY` | `fixtree.sh` only: a pristine copy of `ORIG_REPO` (`rsync -a --exclude .git "$ORIG_REPO/" "$REPO_COPY/"`) |
| `WORK_DIR` | `fixtree.sh` only: scratch directory (`${WORK_DIR}_old` is used too) |

`VENV_BIN` is put first in `PATH`; the port needs `ansible-playbook` there as
well.

```sh
export ORIG_REPO=... VENV_BIN=... RS_ROOT=$PWD OUT_DIR=/tmp/compat-out
cargo build --release --examples
```

## Scripts

| Script | Use |
| --- | --- |
| `clicmp.sh CASEFILE [DIR]` | One line of CLI arguments per case; compares stdout, filtered stderr and exit code. `cases/cli.txt` has 50 cases. |
| `fixtree.sh CASEFILE` | Runs each case (`--fix`) in a fresh copy of the repository and compares the whole file tree, stdout, exit code and log lines. `cases/fix.txt` has 243 cases. |
| `oldrun.sh NAME ARGS...`, `newrun.sh NAME ARGS...` | Run the original / the port in `ORIG_REPO`; output goes to `$OUT_DIR/NAME_{old,new}.{out,err}`. |
| `excmp.py OLD NEW [rule ...]` | Per-rule comparison of two `-f pep8` outputs. |
| `fmtcmp.sh FILELIST 1.1\|1.2 [width indent_sequences explicit_start fix_comments]` | YAML formatter against `FormattedYAML` (`fmt_oracle.py`). |
| `rtcmp.sh FILELIST [1.1\|1.2]` | Round-trip loader against ruamel.yaml (`rt_oracle.py`). |
| `ylcmp.sh FILELIST [YAMLLINT_FILE]` | yamllint port against yamllint (`yamllint_oracle.py`). |

`FILELIST` is a text file with one file path per line (absolute, or relative
to `ORIG_REPO`).

## Examples

```sh
# CLI behaviour
tests/compat/clicmp.sh tests/compat/cases/cli.txt

# lint the whole repository with both, then compare per rule
tests/compat/oldrun.sh all --offline -f pep8 examples test/fixtures
tests/compat/newrun.sh all --offline -f pep8 examples test/fixtures
python tests/compat/excmp.py "$OUT_DIR/all_old.out" "$OUT_DIR/all_new.out"

# --fix
export REPO_COPY=... WORK_DIR=...
tests/compat/fixtree.sh tests/compat/cases/fix.txt

# YAML
(cd "$ORIG_REPO" && find examples test/fixtures -name '*.yml' | sort) > "$OUT_DIR/files.txt"
tests/compat/ylcmp.sh "$OUT_DIR/files.txt"
tests/compat/rtcmp.sh "$OUT_DIR/files.txt" 1.1
tests/compat/fmtcmp.sh "$OUT_DIR/files.txt" 1.1
```

A line starting with `DIFF` marks a case that differs; the files for case `N`
are in `$OUT_DIR/cli/N.*` or `$OUT_DIR/ft/N.*`.

Known expected differences: `--version` (the port shows only ansible-core)
and the items in `docs/porting-notes.md` ("Known differences").

## Data privacy

Do not point these scripts at private playbooks and keep results of such runs
out of the repository. Never use inventories that reach real hosts; lint runs
should use `--offline`.

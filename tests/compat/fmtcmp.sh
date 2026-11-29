#!/bin/sh
# usage: fmtcmp.sh FILELIST 1.1|1.2 [width indent_sequences explicit_start fix_comments]
# FILELIST: one path per line (paths relative to ORIG_REPO or absolute).
# Compares FormattedYAML of the original with the port's examples/rtfmt.
. "$(dirname "$0")/common.sh" || exit $?
HERE=$(cd "$(dirname "$0")" && pwd)
cd "$ORIG_REPO" || exit 9
python "$HERE/fmt_oracle.py" "$@" > "$OUT_DIR/fmt_old.txt" 2> "$OUT_DIR/fmt_old.err"
"$RS_ROOT/target/release/examples/rtfmt" "$@" > "$OUT_DIR/fmt_new.txt" 2> "$OUT_DIR/fmt_new.err"
OUT_DIR="$OUT_DIR" SHOW="${SHOW:-6}" python - <<'PY'
import os
out = os.environ["OUT_DIR"]
def split(p):
    d = {}; cur = None
    for l in open(p, encoding="utf-8", errors="replace").read().split("\n"):
        if l.startswith("== "): cur = l[3:]; d[cur] = []
        elif cur is not None: d[cur].append(l)
    return d
a = split(out + "/fmt_old.txt"); b = split(out + "/fmt_new.txt")
bad = shown = 0
for k in a:
    if a[k] != b.get(k):
        bad += 1
        if shown < int(os.environ["SHOW"]):
            shown += 1
            print("DIFF", k)
            x = a[k]; y = b.get(k, [])
            for i in range(max(len(x), len(y))):
                l1 = x[i] if i < len(x) else "<none>"; l2 = y[i] if i < len(y) else "<none>"
                if l1 != l2:
                    print("  line", i + 1); print("  old:", repr(l1[:200])); print("  new:", repr(l2[:200])); break
print("files", len(a), "different", bad)
PY

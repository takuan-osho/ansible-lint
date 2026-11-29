import sys
from yamllint.linter import run
from ansiblelint.yaml_utils import load_yamllint_config
conf = load_yamllint_config(sys.argv[1] if len(sys.argv) > 1 else None)
for path in sys.stdin.read().split("\n"):
    if not path: continue
    try:
        text = open(path, encoding="utf-8", newline="").read()
    except Exception:
        continue
    try:
        for p in run(text, conf, path):
            print(f"{path}:{p.line}:{p.column}: [{p.level}] {p.desc} ({p.rule or 'syntax'})")
    except Exception as e:
        print(f"{path}: EXC {type(e).__name__} {e}")

#!/usr/bin/env python3
"""Compare two text files as multisets of lines.

usage: lines.py OLD NEW   -> prints "same total" (total = size of the union
multiset); a missing file counts as empty.
"""
import sys
from collections import Counter


def load(p):
    try:
        with open(p, errors="replace") as f:
            return Counter(l.rstrip("\n") for l in f if l.strip())
    except OSError:
        return Counter()


a, b = load(sys.argv[1]), load(sys.argv[2])
same = sum((a & b).values())
total = sum((a | b).values())
print(same, total)
if len(sys.argv) > 3:
    for l, c in (a - b).items():
        print("-", c, l, file=sys.stderr)
    for l, c in (b - a).items():
        print("+", c, l, file=sys.stderr)

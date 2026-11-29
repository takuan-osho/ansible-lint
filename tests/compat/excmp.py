#!/usr/bin/env python3
"""Compare pep8 output of old and new by rule. usage: excmp.py old new [rule ...]"""
import sys, re, collections
def load(p):
    d = collections.defaultdict(list)
    for line in open(p, encoding='utf-8', errors='replace'):
        m = re.match(r'^(.*?):(\d+)(?::(\d+))?: ([\w-]+)(\[[^\]]*\])?', line)
        if not m: continue
        d[m.group(4)].append(line.rstrip('\n'))
    return d
old, new = load(sys.argv[1]), load(sys.argv[2])
only = sys.argv[3:]
rules = sorted(set(old) | set(new))
for r in rules:
    if only and r not in only: continue
    a, b = collections.Counter(old.get(r, [])), collections.Counter(new.get(r, []))
    missing = list((a - b).elements()); extra = list((b - a).elements())
    status = "OK  " if not missing and not extra else "DIFF"
    print(f"{status} {r}: old={sum(a.values())} new={sum(b.values())} missing={len(missing)} extra={len(extra)}")
    if only:
        for l in missing[:15]: print("   - " + l[:260])
        for l in extra[:15]: print("   + " + l[:260])

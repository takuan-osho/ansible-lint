#!/usr/bin/env python3
"""Wall-time benchmark: original ansible-lint vs the Rust port.

Paths come from environment variables (see need() below; no defaults). Usage:
  bench.py [-n RUNS] [-w NAME,NAME] [--tools old,new]
Output is a table with the median wall time (seconds) per workload.
"""
import argparse, os, shutil, statistics, subprocess, sys, tempfile, time

def need(name):
    v = os.environ.get(name)
    if not v:
        sys.exit("%s is not set (required: ORIG_REPO, VENV, REPO_COPY, WORK_DIR; "
                 "optional: RS_ROOT, NEW_BIN, REAL_COPY + REAL_INV for the real-playbooks workload)" % name)
    return v

ORIG = need("ORIG_REPO")
RS_ROOT = os.environ.get("RS_ROOT", os.getcwd())
NEW_BIN = os.environ.get("NEW_BIN", RS_ROOT + "/target/release/ansible-lint")
VENV = need("VENV")
REPO_COPY = need("REPO_COPY")
REAL = os.environ.get("REAL_COPY")      # a copy of your own playbooks (optional)
REAL_INV = os.environ.get("REAL_INV")   # an inventory that lists only local/test hosts
WORK = need("WORK_DIR") + "/bench"

env = dict(os.environ, PATH=VENV + "/bin:" + os.environ["PATH"], NO_COLOR="1")
OLD = [VENV + "/bin/ansible-lint"]
NEW = [NEW_BIN]

def real_env():
    return dict(env, ANSIBLE_INVENTORY=REAL_INV)

# name: (cwd, args, env, fresh_copy)
W = {
 "examples+fixtures": (ORIG, ["--offline", "-f", "pep8", "examples", "test/fixtures"], env, False),
 "one-playbook":      (ORIG, ["--offline", "-f", "pep8", "examples/playbooks/example.yml"], env, False),
 "roles-dir":         (ORIG, ["--offline", "-f", "pep8", "examples/roles"], env, False),
 "fix":               ("FRESH", ["--offline", "-f", "pep8", "--fix", "examples/playbooks"], env, True),
 "-L":                (ORIG, ["-L"], env, False),
 "--version":         (ORIG, ["--version"], env, False),
}
if REAL and REAL_INV:
    W["real-playbooks"] = (REAL, ["--offline", "-f", "pep8", "-i", REAL_INV, "."], real_env(), False)

def run(cmd, cwd, e):
    t = time.perf_counter()
    subprocess.run(cmd, cwd=cwd, env=e, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return time.perf_counter() - t

def one(tool, name, runs):
    cwd, args, e, fresh = W[name]
    times = []
    for _ in range(runs):
        if fresh:
            shutil.rmtree(WORK, ignore_errors=True)
            subprocess.run(["rsync", "-a", REPO_COPY + "/", WORK + "/"], check=True)
            times.append(run(tool + args, WORK, e))
        else:
            times.append(run(tool + args, cwd, e))
    return statistics.median(times)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-n", type=int, default=5)
    ap.add_argument("-w", default=",".join(W))
    ap.add_argument("--tools", default="old,new")
    a = ap.parse_args()
    print("cores:", os.cpu_count(), " runs:", a.n, " new:", NEW_BIN)
    print("%-20s %10s %10s %9s" % ("workload", "old(s)", "new(s)", "speed-up"))
    for name in a.w.split(","):
        # one warm-up run of each (same cache state), then alternate old/new
        res = {}
        for t, tool in (("old", OLD), ("new", NEW)):
            if t in a.tools: one(tool, name, 1)
        for t, tool in (("old", OLD), ("new", NEW)):
            if t in a.tools: res[t] = one(tool, name, a.n)
        o, n = res.get("old"), res.get("new")
        sp = "%.2fx" % (o / n) if o and n else "-"
        print("%-20s %10s %10s %9s" % (name, "%.3f" % o if o else "-", "%.3f" % n if n else "-", sp), flush=True)

main()

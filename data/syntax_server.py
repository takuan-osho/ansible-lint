# Fork server for `ansible-playbook --syntax-check` (Rust port of ansible-lint).
#
# It imports ansible-core once and then forks one child per request, so the
# import time is paid once instead of once per playbook. A request is one
# JSON line on stdin: {"id", "prog", "argv", "cwd", "out", "err"}. The child
# runs the entry point of `ansible-playbook` with the given arguments, its
# stdout/stderr go to the files "out"/"err", and the server writes one line
# "<id> <exit code>" to the protocol stream when the child is done.
import json
import os
import signal
import sys

PROTO = os.fdopen(os.dup(1), "w", encoding="utf-8")
os.dup2(2, 1)

from ansible.cli.playbook import main as playbook_main  # noqa: E402

signal.signal(signal.SIGCHLD, signal.SIG_IGN)  # no zombies
PROTO.write("ready\n")
PROTO.flush()


def child(req):
    code = 1
    try:
        fd = os.open(req["out"], os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.dup2(fd, 1)
        os.close(fd)
        fd = os.open(req["err"], os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.dup2(fd, 2)
        os.close(fd)
        fd = os.open(os.devnull, os.O_RDONLY)
        os.dup2(fd, 0)
        os.close(fd)
        signal.signal(signal.SIGCHLD, signal.SIG_DFL)
        os.chdir(req["cwd"])
        sys.argv = [req["prog"]] + req["argv"]
        try:
            rc = playbook_main()
        except SystemExit as exc:
            rc = exc.code
        if rc is None:
            code = 0
        elif isinstance(rc, int):
            code = rc
        else:
            sys.stderr.write(str(rc) + "\n")
            code = 1
    except BaseException:  # noqa: BLE001
        import traceback

        with open(req["err"], "a", encoding="utf-8") as f:
            traceback.print_exc(file=f)
        code = 1
    finally:
        for stream in (sys.stdout, sys.stderr):
            try:
                stream.flush()
            except BaseException:  # noqa: BLE001
                pass
        PROTO.write("%s %d\n" % (req["id"], code))
        PROTO.flush()
        os._exit(code)


for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    if os.fork() == 0:
        child(req)

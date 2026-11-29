#!/bin/bash
# Apply playbooks to fresh target containers three times each:
#   1. the original playbook,
#   2. the playbook after `ansible-lint --fix` (original tool),
#   3. the playbook after `ansible-lint-rs --fix` (port).
# Then compare the files written by the two --fix runs, the PLAY RECAP lines
# and the file system state of the target (a diff against the pristine target).
#
# usage: apply-playbooks.sh PLAYBOOK_DIR OUT_DIR playbook1.yml [playbook2.yml ...]
#
# PLAYBOOK_DIR is copied, never modified. Everything runs in Docker on a
# network created with --internal (no route to the outside). No credentials
# are mounted: only a throw-away SSH key made by this script.
# Environment: TARGET_SETUP = shell commands run in every fresh target first,
#              PLAYBOOK_ARGS = extra ansible-playbook arguments (e.g. -e var=value).
# Requires the images ansible-lint-compare (Dockerfile), ansible-lint-apply
# (apply.Dockerfile) and ansible-lint-target (target.Dockerfile); they are
# built here if missing.
set -u
SRC=$(cd "$1" && pwd); OUT=$2; shift 2
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/../.." && pwd)
mkdir -p "$OUT"; OUT=$(cd "$OUT" && pwd)
NET=alr-internal-$$
CTRL=ansible-lint-apply
TARGET_IMG=ansible-lint-target
docker image inspect ansible-lint-compare >/dev/null 2>&1 || docker build -q -f "$HERE/Dockerfile" -t ansible-lint-compare "$ROOT"
docker image inspect $CTRL >/dev/null 2>&1 || docker build -q -f "$HERE/apply.Dockerfile" -t $CTRL "$HERE"
docker image inspect $TARGET_IMG >/dev/null 2>&1 || docker build -q -f "$HERE/target.Dockerfile" -t $TARGET_IMG "$HERE"

cleanup() {
  docker rm -f "alr-target-$$" >/dev/null 2>&1
  docker network rm "$NET" >/dev/null 2>&1
}
trap cleanup EXIT
docker network create --internal "$NET" >/dev/null || exit 1
[ "$(docker network inspect -f '{{.Internal}}' "$NET")" = true ] || { echo "network is not internal"; exit 1; }

# throw-away key pair
KEYDIR=$OUT/key; mkdir -p "$KEYDIR"
[ -f "$KEYDIR/id" ] || ssh-keygen -q -t ed25519 -N '' -C alr-test -f "$KEYDIR/id"
cat > "$OUT/inventory.ini" <<INV
[all]
target ansible_host=alr-target-$$ ansible_user=root ansible_ssh_private_key_file=/state/key/id ansible_python_interpreter=/usr/bin/python3 ansible_ssh_common_args='-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null'
INV

# run in the controller, on the internal network, only /src (ro) and /state (rw) mounted
ctl() {
  docker run --rm --network "$NET" -v "$SRC":/src:ro -v "$OUT":/state \
    -e ANSIBLE_INVENTORY=/state/inventory.ini -e ANSIBLE_HOST_KEY_CHECKING=False \
    -e ANSIBLE_UNSAFE_WRITES=1 -e ANSIBLE_LOCALHOST_WARNING=False -e NO_COLOR=1 \
    "$CTRL" bash -c "$1"
}

snapshot() { # container outfile
  docker exec "$1" bash -c '
    find / -xdev \( -path /proc -o -path /sys -o -path /dev -o -path /run -o -path /var/cache -o -path "/var/log/dnf*" -o -path /var/log/hawkey.log -o -path /var/log/lastlog -o -path /var/log/wtmp -o -path /var/log/btmp -o -path /root/.ansible -o -path /root/.cache -o -path "/tmp/*" -o -path /var/lib/rpm -o -path /var/lib/dnf -o -path /etc/ssh \) -prune -o \
      -printf "%p %y %m %U %G %s %l\n" | sort
    find / -xdev \( -path /proc -o -path /sys -o -path /dev -o -path /run -o -path /var/cache -o -path "/var/log/dnf*" -o -path /var/log/hawkey.log -o -path /var/log/lastlog -o -path /var/log/wtmp -o -path /var/log/btmp -o -path /root/.ansible -o -path /root/.cache -o -path "/tmp/*" -o -path /var/lib/rpm -o -path /var/lib/dnf -o -path /etc/ssh -o -path /usr/lib -o -path /usr/share -o -path /usr/bin -o -path /usr/libexec -o -path /usr/lib64 \) -prune -o -type f -exec sha256sum {} + 2>/dev/null | sort -k2
  ' > "$2"
}

start_target() {
  docker rm -f "alr-target-$$" >/dev/null 2>&1
  docker run -d --name "alr-target-$$" --hostname target --network "$NET" "$TARGET_IMG" >/dev/null || return 1
  docker exec -i "alr-target-$$" bash -c "cat > /root/.ssh/authorized_keys; chmod 600 /root/.ssh/authorized_keys" < "$KEYDIR/id.pub"
  # optional shell commands run in every fresh target before the playbook
  [ -n "${TARGET_SETUP:-}" ] && docker exec "alr-target-$$" bash -c "$TARGET_SETUP"
  sleep 1
}

summary="$OUT/summary.txt"; : > "$summary"
for pb in "$@"; do
  d=$OUT/$pb; rm -rf "$d"; mkdir -p "$d"
  echo "=== $pb"
  # step 0: --fix with both tools, each on its own copy
  ctl "set -u
    rsync -a /src/ /state/$pb/tree-orig/ && rsync -a /src/ /state/$pb/tree-port/ && rsync -a /src/ /state/$pb/tree-unfixed/
    (cd /state/$pb/tree-orig && ansible-lint --offline --fix $pb > /state/$pb/fix-orig.out 2> /state/$pb/fix-orig.err; echo \$? > /state/$pb/fix-orig.rc)
    (cd /state/$pb/tree-port && ansible-lint-rs --offline --fix $pb > /state/$pb/fix-port.out 2> /state/$pb/fix-port.err; echo \$? > /state/$pb/fix-port.rc)
    diff -r /state/$pb/tree-orig /state/$pb/tree-port > /state/$pb/fix.diff && echo FIXSAME || echo FIXDIFF" | tee "$d/fix.result"
  # three applications on fresh targets
  for v in unfixed orig port; do
    start_target || { echo "cannot start target"; continue; }
    snapshot "alr-target-$$" "$d/base.snap"
    ctl "cd /state/$pb/tree-$v && ansible-playbook -i /state/inventory.ini ${PLAYBOOK_ARGS:-} $pb" > "$d/apply-$v.out" 2> "$d/apply-$v.err"
    echo $? > "$d/apply-$v.rc"
    snapshot "alr-target-$$" "$d/after-$v.snap"
    diff "$d/base.snap" "$d/after-$v.snap" > "$d/delta-$v.diff"
    grep -A3 'PLAY RECAP' "$d/apply-$v.out" | tail -n +2 | sed 's/^[^ ]* *//' > "$d/recap-$v.txt"
  done
  st=""
  for v in orig port; do cmp -s "$d/delta-unfixed.diff" "$d/delta-$v.diff" || st="$st state($v)!=unfixed"; done
  cmp -s "$d/delta-orig.diff" "$d/delta-port.diff" || st="$st state(orig)!=state(port)"
  for v in orig port; do cmp -s "$d/recap-unfixed.txt" "$d/recap-$v.txt" || st="$st recap($v)!=unfixed"; done
  printf '%s | fix: %s | recaps: %s / %s / %s | rc: %s / %s / %s |%s\n' "$pb" "$(cat "$d/fix.result")" \
    "$(cat "$d/recap-unfixed.txt")" "$(cat "$d/recap-orig.txt")" "$(cat "$d/recap-port.txt")" \
    "$(cat "$d/apply-unfixed.rc")" "$(cat "$d/apply-orig.rc")" "$(cat "$d/apply-port.rc")" "${st:- all identical}" | tee -a "$summary"
done

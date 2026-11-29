# Docker test environment

Runs the original `ansible-lint` (Python) and the Rust port side by side on
Linux and compares them. The runs need no network; only building the images
does (crates, pip, dnf).

## Files

- `Dockerfile` – multi-stage image. Stage 1 builds the port with Rust on
  Linux. Stage 2 is Debian + Python with a venv that has the pinned versions
  of the original setup (`ansible-lint==26.11.1`, `ansible-core==2.22.0`,
  `ansible-compat==26.11.0`, `ruamel.yaml==0.19.1`, `yamllint==1.38.0`,
  `black==26.10.1`, `jsonschema==4.26.0`, `jinja2==3.1.6`, `pyyaml==6.0.4`,
  `wcmatch==12.0.4`, `filelock==4.2.12`). The port is
  `/usr/local/bin/ansible-lint-rs`, the original is `ansible-lint`.
- `compare.sh` – runs both tools with the same arguments on a copy of a
  directory and compares stdout, filtered stderr, exit code and the resulting
  file tree (this matters with `--fix`).
- `compare-cases.sh` – runs `compare.sh` for every line of a case file.
- `target.Dockerfile` – AlmaLinux 9 target host (Python, sshd, git).
- `apply.Dockerfile` – the controller for `apply-playbooks.sh`: the compare
  image plus `community.general` and `ansible.posix`.
- `apply-playbooks.sh` – applies playbooks to fresh targets three times
  (original, after `ansible-lint --fix`, after `ansible-lint-rs --fix`) on a
  Docker network created with `--internal`, and compares the files written
  by both `--fix` runs, the PLAY RECAP and the target file system state.

## Build

```sh
docker build -f tests/docker/Dockerfile -t ansible-lint-compare .
# only for apply-playbooks.sh (the script builds them if missing)
docker build -f tests/docker/apply.Dockerfile -t ansible-lint-apply tests/docker
docker build -f tests/docker/target.Dockerfile -t ansible-lint-target tests/docker
```

## Compare lint output

```sh
# one argument line per case, e.g.  --offline -f pep8 examples
docker run --rm --network none \
  -v /path/to/project:/w/project -v /path/to/out:/w/out -v $PWD/tests/docker:/t:ro \
  -v /path/to/cases.txt:/w/cases.txt \
  ansible-lint-compare /t/compare-cases.sh /w/cases.txt /w/project /w/out
```

Results are written per case (`N.orig.out`, `N.port.out`, `.log` for the
filtered stderr, `.rc`, `.tree`, `N.tree.diff`). Use `--network none`; set
`ANSIBLE_INVENTORY` to an inventory you made yourself if the project needs
one.

## Apply playbooks

```sh
tests/docker/apply-playbooks.sh /path/to/playbook-dir /path/to/out play1.yml play2.yml
```

The playbook directory is copied, never modified. Targets and the controller
run only on the internal network. No host credentials are mounted; the script
makes a throw-away SSH key. The inventory lists only the target container.
Containers and the network are removed at the end. `TARGET_SETUP` (shell
commands run in each fresh target) and `PLAYBOOK_ARGS` (extra
`ansible-playbook` arguments) can be set in the environment. `ANSIBLE_UNSAFE_WRITES=1`
is set because `/etc/hosts` is a bind mount inside Docker.

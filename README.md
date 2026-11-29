# ansible-lint-in-rust

An unofficial Rust port of [ansible-lint](https://github.com/ansible/ansible-lint)
**v26.11.1**. It is a drop-in replacement for the `ansible-lint` command: same
command line, same output, same exit codes, and the same `--fix` results.

The port is not affiliated with the ansible-lint project or Red Hat.

## Status

The port is almost complete.

- All 50 built-in rules are ported. On the 530 example and fixture files of the
  original repository they report the same matches as the original.
- Output formats (default, quiet, pep8, codeclimate, json, SARIF, annotations,
  md, ...), profiles, config files, `noqa`/skip comments and `--fix` are
  ported. YAML is loaded, linted (yamllint) and formatted (ruamel.yaml style)
  natively.
- Compatibility with the original: 99.906 % of 7,468 compared units (output
  lines, exit codes, `--fix` file trees, CLI cases) are identical; see
  [Verification](docs/porting-notes.md#verification).
- Speed: 2.1 to 8.7 times faster than the original, depending on the
  workload; see [Performance](docs/porting-notes.md#performance).
- Parts that still call Python and Ansible are behind one trait
  (`AnsibleBackend`) so that they can be replaced by Rust later.

Known differences from the original (for example `--version` shows only
ansible-core, custom Python rules are not loaded, schemas are bundled and not
refreshed) are listed in [`docs/porting-notes.md`](docs/porting-notes.md).

## Requirements

- A stable **Rust** toolchain (edition 2021) to build.
- **ansible-core** must be installed and `ansible`, `ansible-playbook`,
  `ansible-doc` and `ansible-galaxy` must be in `PATH`. Version 2.16.19 or
  later, except 2.17.x (the same limits as ansible-lint). The port is compared
  with ansible-core 2.22.
- **Python 3** with ansible-core: the port starts a small helper script with
  the Python interpreter of the `ansible` command found in `PATH` (the one in
  its first line). The helper resolves plugins, validates module arguments and
  evaluates templates. Nothing else from the original ansible-lint package is
  needed.

## Install

The port is not published on crates.io. You build it from this repository.
The steps below work on Linux and macOS.

### 1. Install Rust

Install a stable Rust toolchain with [rustup](https://rustup.rs/):

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustc --version   # check that it works
```

### 2. Install ansible-core

The port runs the Ansible command-line tools, so ansible-core must be
installed. A virtual environment keeps it separate from the system Python:

```sh
python3 -m venv ~/venvs/ansible
~/venvs/ansible/bin/pip install 'ansible-core>=2.16.19,!=2.17.*'
export PATH="$HOME/venvs/ansible/bin:$PATH"   # add this line to your shell profile
ansible --version
```

`pipx install ansible-core` works too. Only ansible-core is needed; the
original `ansible-lint` Python package is not.

### 3. Build and install the port

Either install it directly from GitHub:

```sh
cargo install --locked --git https://github.com/takuan-osho/ansible-lint --branch rust-port
```

or from a local clone:

```sh
git clone --branch rust-port https://github.com/takuan-osho/ansible-lint ansible-lint-rs
cd ansible-lint-rs
cargo install --locked --path .
```

Both commands put the program at `~/.cargo/bin/ansible-lint`. rustup adds
`~/.cargo/bin` to `PATH`. If you only want to build without installing, run
`cargo build --release --locked`; the program is then
`target/release/ansible-lint`.

### 4. Check the installation

```sh
ansible-lint --version
```

The output names ansible-lint 26.11.1 and the version of ansible-core it
found, for example `ansible-lint 26.11.1 using ansible-core:2.22.0`.

If the original Python `ansible-lint` is also installed, the one that comes
first in `PATH` runs. Check with `command -v ansible-lint`.

### Update and uninstall

Run the install command again with `--force` to update, and
`cargo uninstall ansible-lint` to remove the program.

### Docker

`tests/docker/Dockerfile` builds an image with the port
(`/usr/local/bin/ansible-lint-rs`) and the original ansible-lint side by side.
It is meant for comparing the two; see
[`tests/docker/README.md`](tests/docker/README.md).

### Environment variables

| Variable | Effect |
| --- | --- |
| `ANSIBLE_LINT_NO_FORK_SERVER` (any value) | Run every syntax check in its own `ansible-playbook` process, without the fork server that shares one ansible-core import. Use it if you suspect the fork server. |

The usual Ansible variables (`ANSIBLE_CONFIG`, `ANSIBLE_ROLES_PATH`,
`ANSIBLE_COLLECTIONS_PATH`, `ANSIBLE_VAULT_PASSWORD_FILE`, ...) work as with
the original.

## Usage

The command line is the one of ansible-lint. Examples:

```sh
# lint the current project
ansible-lint

# lint given files, without network access
ansible-lint --offline playbooks/site.yml roles/

# other output format and profile
ansible-lint -f pep8 --profile production playbooks/

# list rules, tags and profiles
ansible-lint -L
ansible-lint -T
ansible-lint -P

# rewrite files that can be fixed
ansible-lint --fix playbooks/
```

Run `ansible-lint --help` for the full list of options. Configuration files
(`.ansible-lint`, `.ansible-lint.yml`, ...), `.ansible-lint-ignore`,
`# noqa` comments and exit codes work as in the original; see the
[ansible-lint documentation](https://ansible.readthedocs.io/projects/lint/).

Not supported: custom rules written in Python (`-r` / `rulesdir`). A warning
is printed and the built-in rules run.

## Tests

```sh
cargo test
```

This runs the unit tests and the integration tests in `tests/`. They need no
Ansible installation:

| Test | What it checks |
| --- | --- |
| `tests/yaml_formatter.rs` | the YAML formatter turns each `formatting-before` fixture of ansible-lint into its `formatting-after` file; YAML 1.1/1.2 handling |
| `tests/yamllint_port.rs` | the yamllint port gives the output stored from yamllint 1.38 for files with known problems |
| `tests/vault.rs` | native decryption of an Ansible Vault file |

### Comparison with the original

`tests/compat/` has shell scripts that run the original ansible-lint and the
port on the same input and compare stdout, stderr (filtered), exit codes,
and the files written by `--fix`. They need a checkout of ansible-lint
v26.11.1 and a virtualenv with the original installed. See
[`tests/compat/README.md`](tests/compat/README.md).

## Documentation

- [`docs/porting-notes.md`](docs/porting-notes.md): architecture, design
  decisions and known differences, for maintainers.
- [`NOTICE.md`](NOTICE.md): code and data derived from other projects, with
  their licenses.

## License

GPL-3.0-or-later; see [`COPYING`](COPYING). This is a derived work of
ansible-lint, yamllint and ansible-core (all GPL-3.0-or-later) and contains
parts derived from MIT-licensed projects (PyYAML, ruamel.yaml, black,
jsonschema, ansible-compat) and Apache-2.0 licensed schema files. The
copyright notices and licenses are in [`NOTICE.md`](NOTICE.md).

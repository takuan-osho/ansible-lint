# Notice: third-party code and data

`ansible-lint-in-rust` is an unofficial Rust port of
[ansible-lint](https://github.com/ansible/ansible-lint) v26.11.1. It contains
code and data that are **derived from other projects**. This file lists each
of them with its license and copyright line, as found in the source
distributions (`COPYING`/`LICENSE` files and package metadata of the
versions named below).

The port as a whole is licensed under **GPL-3.0-or-later** (see `COPYING`
and `Cargo.toml`). See [License compatibility](#license-compatibility) at the
end.

This is not legal advice. The lists below were made by reading the license
files and package metadata, and by reading the code of the port.

## Projects the code was derived from

### ansible-lint 26.11.1

- Used for: the whole program logic: command line, configuration, file
  discovery, the rule engine, all 50 built-in rules, output formats, `--fix`
  transforms, messages and help text.
- License: GPL-3.0-or-later (`COPYING` of the project; `license =
  "GPL-3.0-or-later"` in its `pyproject.toml`). Some source files carry the
  MIT license header "Copyright (c) 2013-2014 Will Thames
  <will@thames.id.au>"; the other files are covered by the GPL.
- Copyright: Copyright (c) 2013-2014 Will Thames, and the ansible-lint
  contributors ("Ansible by Red Hat" is the maintainer).
- Source: <https://github.com/ansible/ansible-lint>, tag `v26.11.1`.
- Data files copied from it:
  - `data/help.txt` (the text printed by `--help`),
  - `data/profiles.yml` (profile definitions),
  - `data/.yamllint` (the yamllint configuration that ansible-lint applies
    on top of the yamllint defaults),
  - `data/helper.py` (adapted from `ansiblelint/utils.py`,
    `ansiblelint/rules/args.py`, `jinja.py` and the plugin loading helpers),
  - the JSON schemas in `data/schemas/` (see below),
  - test fixtures (see below).

### PyYAML 6.0.4

- Used for: the YAML 1.1 scanner and parser (`src/yaml/scanner.rs`,
  `src/yaml/parser.rs`) are a port of `yaml/scanner.py` and `yaml/parser.py`.
  Error messages follow libyaml, which ansible-core uses.
- License: MIT.
- Copyright: Copyright (c) 2017-2021 Ingy döt Net; Copyright (c) 2006-2016
  Kirill Simonov.
- Source: <https://github.com/yaml/pyyaml>.

### ruamel.yaml 0.19.1

- Used for: the round-trip loader and emitter (`src/yaml/rt_parse.rs`,
  `rt_data.rs`, `rt_emit.rs`, `comments.rs`): scanner with comment tokens,
  parser, composer, constructor, representer, serializer and emitter.
- License: MIT.
- Copyright: Copyright (c) 2014-2026 Anthon van der Neut, Ruamel bvba.
- Source: <https://sourceforge.net/projects/ruamel-yaml/>
  (<https://pypi.org/project/ruamel.yaml/>).

### yamllint 1.38.0

- Used for: `src/yamllint.rs` is a port of the linter (22 of the 23 rules;
  `quoted-strings` is not ported). `data/yamllint-default.yaml` is its
  `conf/default.yaml`.
- License: GPL-3.0-or-later.
- Copyright: Copyright (C) 2016 Adrien Vergé.
- Source: <https://github.com/adrienverge/yamllint>.

### ansible-core 2.22.0

- Used for:
  - `src/utils.rs`: ports of `split_args`, `parse_kv` and
    `ModuleArgsParser` (task argument parsing),
  - `src/vault.rs`: the Ansible Vault file format 1.1/1.2 (AES256, PBKDF2,
    HMAC-SHA256),
  - `src/ansible.rs`, `src/pyhelper.rs`, `data/helper.py`: the configuration
    lookup logic and the calls into ansible-core. At run time the port
    **calls** an installed ansible-core (it does not contain it).
- License: GPL-3.0-or-later (`COPYING`). ansible-core also bundles code under
  MIT, BSD-3-Clause and Apache-2.0 (see its `licenses/` directory); none of
  that bundled code is included in this port.
- Copyright: Copyright (c) Ansible Project.
- Source: <https://github.com/ansible/ansible>.

### black 26.10.1

- Used for: `src/pyfmt.rs` re-implements, for one-line Python expressions,
  the behaviour of black that ansible-lint's `jinja[spacing]` rule uses to
  format Jinja expressions. It was written by studying black's output and
  code; the formatting rules follow black.
- License: MIT.
- Copyright: Copyright (c) 2018 Łukasz Langa.
- Source: <https://github.com/psf/black>.

### jsonschema 4.26.0 (Python)

- Used for: `src/jsonschema.rs` is a small JSON Schema validator that
  reproduces the error messages, the error tree and the `best_match` /
  relevance logic of the Python library, because the `schema[...]` messages of
  ansible-lint are built from them.
- License: MIT.
- Copyright: Copyright (c) 2013 Julian Berman.
- Source: <https://github.com/python-jsonschema/jsonschema>.

### ansible-compat 26.11.0

- Used for: the preparation of the Ansible environment (search paths,
  `ANSIBLE_*` variables, installing requirements with `ansible-galaxy`,
  mocked roles and modules, `PATH` handling and the matching log lines) in
  `src/ansible.rs`, `src/app.rs` and `src/mockings.rs`.
- License: MIT.
- Copyright: Copyright (c) 2021 Community managed Ansible repositories.
- Source: <https://github.com/ansible/ansible-compat>.

## Bundled data

### JSON schemas (`data/schemas/`)

The schemas are copies of the files shipped in
`src/ansiblelint/schemas/` of ansible-lint 26.11.1. `__store__.json` records
where each one comes from:

| Schema files | Origin | License |
| --- | --- | --- |
| `ansible.json`, `ansible-lint-config.json`, `changelog.json`, `execution-environment.json`, `galaxy.json`, `inventory.json`, `meta-runtime.json`, `meta.json`, `molecule.json`, `play-argspec.json`, `playbook.json`, `requirements.json`, `role-arg-spec.json`, `tasks.json`, `vars.json` | generated by [ansible-community/schemas](https://github.com/ansible-community/schemas) and stored in `ansible/ansible-lint` | MIT (ansible-community/schemas, as stated in the README that ansible-lint ships with the schemas); stored in the GPL-3.0 ansible-lint repository |
| `ansible-navigator.json`, `ansible-navigator-config.json` | `ansible/ansible-navigator`, `src/ansible_navigator/data/ansible-navigator.json` | Apache-2.0 |
| `rulebook.json` | `ansible/ansible-rulebook`, `ansible_rulebook/schema/ruleset_schema.json` | Apache-2.0 |

The licenses of the upstream repositories were read from the GitHub license
metadata of those repositories. The schema files carry no license header of
their own.

The schemas are used without change at run time. The port never downloads a
newer version (see `docs/porting-notes.md`).

### Test fixtures (`tests/fixtures/`)

- `tests/fixtures/formatting-before/*.yml` and
  `tests/fixtures/formatting-after/*.yml` are copies of the files with the
  same names in `test/fixtures/` of ansible-lint (GPL-3.0-or-later).
- `tests/fixtures/vault/vault_encrypted.yml` is a copy of
  `examples/playbooks/vars/vault_encrypted.yml` of ansible-lint. It is
  encrypted with the public test password of that repository. It holds no
  real secret.
- `tests/fixtures/yamllint/*.yml`, `strict.yamllint` and `expected_*.txt` were
  written for this project. The expected output was produced with
  yamllint 1.38.0 (GPL-3.0-or-later).
- `tests/compat/excmp.py`, `fmt_oracle.py`, `rt_oracle.py` and
  `yamllint_oracle.py` call ansible-lint, yamllint and ruamel.yaml as
  libraries; the `cases/*.txt` files use paths of the ansible-lint
  repository.

## License compatibility

- The port is distributed under **GPL-3.0-or-later** (`license =
  "GPL-3.0-or-later"` in `Cargo.toml`; the text of the GPL version 3 is in
  `COPYING`).
- It is a derived work of ansible-lint, yamllint and ansible-core, which are
  all **GPL-3.0-or-later**. Distributing the port under the same license is
  what their license requires.
- PyYAML, ruamel.yaml, black, jsonschema, ansible-compat and
  ansible-community/schemas are **MIT** licensed. The MIT license is
  compatible with the GPL-3.0: the MIT parts may be included in a GPL-3.0
  work, provided that their copyright and permission notices are kept. This
  file keeps them; the full MIT text applies to those parts: "Permission is
  hereby granted, free of charge, to any person obtaining a copy of this
  software and associated documentation files (the "Software"), to deal in the
  Software without restriction, ... The above copyright notice and this
  permission notice shall be included in all copies or substantial portions
  of the Software."
- The schemas of ansible-navigator and ansible-rulebook are **Apache-2.0**.
  Apache-2.0 is compatible with GPL-3.0 (it is not compatible with GPL-2.0
  only, which does not apply here). The files are unchanged copies and keep
  their license; <https://www.apache.org/licenses/LICENSE-2.0>.
- Rust crates that are linked in (`fancy-regex`, `ignore`, `indexmap`,
  `once_cell`, `regex`, `serde_json`, `sha2`, `libc`, `rayon` and their
  dependencies, see `Cargo.lock`) are not copied into this repository. They
  are available under MIT and/or Apache-2.0 (the `ignore` crate also under
  Unlicense), which are GPL-3.0 compatible. Their licenses were not
  re-checked crate by crate for this file.
- The port runs the installed `ansible-core` and a small Python helper
  (`data/helper.py`) in a separate process. It does not embed ansible-core.

If you find a missing attribution, please report it so it can be added.

# Porting notes

Notes for maintainers of `ansible-lint-in-rust`, the Rust port of ansible-lint
v26.11.1. They describe how the port is built, why, and where it differs from
the original.

The rule is: **keep the observable behaviour of the original** (output text and
order, exit codes, log lines, files written by `--fix`). If the original does
something odd, the port copies it. Differences are listed in
[Known differences](#known-differences).

The detailed description of the original behaviour is in the porting
specification (Japanese): `ansible-lint-porting-spec/` (files `01` to `07`).
Its file `07-open-questions.md` lists the quirks of the original (`D-01` to
`D-20`) and the open decisions (`Q-xx`).

## Architecture

### Overview

```
main.rs ── cli.rs / config.rs ──► Options
   │
   ├─ app.rs        startup, environment preparation, summary, exit codes
   ├─ runner.rs     collect lintables → syntax check → follow includes → run rules
   │      ├─ file_utils.rs   Lintable, kind detection, discovery (gitignore style)
   │      ├─ rules/          rule engine; rules/builtin/*  the 50 built-in rules
   │      ├─ utils.rs        task enumeration, split_args, parse_kv, ModuleArgsParser
   │      ├─ skip_utils.rs   noqa / skip comments (token stream based)
   │      └─ errors.rs       MatchError, ordering and de-duplication
   ├─ formatters.rs / output.rs   output formats and console markup
   ├─ transformer.rs  --fix: rule transforms, then reformatting and re-check
   ├─ jsonschema.rs   JSON Schema validator (Python jsonschema messages)
   ├─ yaml/           YAML 1.1 loader (scanner.rs, parser.rs, value.rs) and
   │                  round-trip loader/emitter (rt_*.rs, comments.rs)
   ├─ yamllint.rs     yamllint port (22 of 23 rules)
   ├─ pyfmt.rs        formatter for one-line Python (black behaviour)
   ├─ vault.rs        Ansible Vault decryption
   ├─ mockings.rs     mocked roles and modules
   └─ ansible.rs + pyhelper.rs + data/helper.py   everything that needs Ansible
```

`src/lib.rs` exports the modules, so the tests in `tests/` and the debug
programs in `examples/` use them as a library.

### Modules in more detail

| Module | Original | Notes |
| --- | --- | --- |
| `cli.rs`, `config.rs` | `cli.py`, `config.py` | A hand-written parser that follows argparse (abbreviations, error text, `--fix` values). Config discovery and merge rules as in the original; the config file is checked with the bundled schema. |
| `file_utils.rs` | `file_utils.py`, `loaders.py` | `Lintable`, kind detection, discovery with gitignore semantics (`ignore` crate), role detection. |
| `runner.rs` | `runner.py` | See [Parallelism](#parallelism). Include tracking, syntax-check matches, rule execution, result ordering. |
| `rules/` | `rules/*.py` | One `Rule` trait. `builtin/` has all 50 rules, grouped by kind of check. |
| `errors.rs` | `errors.py` | `MatchError` with the sort key and the de-duplication of the original. |
| `skip_utils.rs` | `skip_utils.py` | `# noqa` and `skip_ansible_lint` handling. Works on the token stream of the scanner, not on the loaded data. |
| `utils.rs` | `utils.py`, ansible-core | Task walking and normalization; native ports of `split_args`, `parse_kv` and `ModuleArgsParser`. |
| `yaml/scanner.rs`, `parser.rs`, `value.rs` | PyYAML | Plain loader (YAML 1.1). Values carry an origin position, like ansible-core 2.19+. Error wording follows libyaml, because ansible-core uses it. |
| `yaml/rt_*.rs`, `comments.rs` | ruamel.yaml, `yaml_utils.py` | Round-trip pipeline: scanner with comment tokens, parser, composer, constructor, representer, serializer, emitter, and the `FormattedYAML` customisations of ansible-lint. |
| `yamllint.rs` | yamllint 1.38 | Works on the token stream of `yaml/scanner.rs`. 22 of 23 rules. |
| `jsonschema.rs` | jsonschema 4.26 | Draft 2020-12 keywords that the bundled schemas use. Produces the same error tree and `best_match` choice, because the `schema[...]` messages are built from them. |
| `pyfmt.rs` | black | Formats a single Python expression, used by `jinja[spacing]`. |
| `vault.rs` | ansible-core `vault.py` | AES256 (PBKDF2-HMAC-SHA256, HMAC, AES-CTR). Own implementation, no crypto crate. |
| `transformer.rs` | `transformer.py`, `transform` methods | `--fix`: 11 rules can fix their matches; afterwards the files are reformatted and re-checked. |
| `mockings.rs` | `mockings.py` | Stand-ins for roles and modules that are not installed. |

### Ansible access: `AnsibleBackend` and the Python helper

Everything that needs Ansible goes through the `AnsibleBackend` trait in
`src/ansible.rs`. There is one method per capability:

| Method | Needs | Used by |
| --- | --- | --- |
| `version` | `ansible --version` | startup check, `--version` |
| `syntax_check` | `ansible-playbook --syntax-check -vv` | the `syntax-check` rule |
| `has_playbook` | `ansible-playbook --syntax-check` | kind detection of playbooks |
| `become_plugins` | `ansible-doc --json -l -t become` | `partial-become` |
| `load_plugin` | helper | `fqcn`, `args`, `name`, ... (plugin resolution) |
| `validate_module_args` | helper | `args` rule |
| `add_plugin_dirs` | helper | adjacent `plugins/` directories of examined files |
| `helper_request` | helper | `jinja` rule (template evaluation, Jinja2 lexing) |
| `environ`, `config` | native | environment for commands; `ansible.cfg` values |

`CliBackend` is the only implementation. It calls the Ansible command-line
tools through the environment prepared like `ansible-compat` does (search
paths, `ANSIBLE_*` variables, requirements installed with `ansible-galaxy`
unless `--offline`).

The **helper** is `data/helper.py`, embedded into the binary
(`include_str!`). `src/pyhelper.rs` starts one process on first use. The
interpreter is the one named in the first line of the `ansible` script found in
`PATH`, so the helper sees the same ansible-core as the commands. The protocol
is one JSON request per line on stdin and one JSON reply per line on stdout
(file descriptor 1 is moved to stderr first, so text printed by Ansible cannot
corrupt the protocol). Operations: `init`, `load_plugin`, `validate_args`,
`jinja`, `jinja_parse`. Requests are serialized by a mutex.

Already native (no process): `ansible.cfg` and environment lookup, search path
preparation, task argument parsing, Vault decryption, YAML loading.

**Replacing parts with Rust later.** Because callers only see the trait:

1. `load_plugin` and `validate_module_args` can be replaced together by a
   native reader of module documentation (`DOCUMENTATION` and
   `argument_spec` in module files, collection redirects from
   `meta/runtime.yml`). `plugin_docs.rs` is a first step.
2. `helper_request` for `jinja` needs a Jinja2 lexer and an expression
   evaluator that matches ansible-core's templar. This is the largest piece.
3. `syntax_check` is the hardest to replace; it is ansible-playbook's own
   parser. Keep it last.
4. `version`, `become_plugins` are small and can be read from files.

Each replacement should be added as another implementation of the trait or by
moving one method to a native body; comparison scripts in `tests/compat/` show
whether the output stayed the same.

### Parallelism

`rayon` is used in `src/runner.rs`, one unit of work per file:

- creating the `Lintable` objects of the discovered files
  (`files.par_iter().map(Lintable::new)`),
- loading every file once (`self.lintables.par_iter().for_each(...)`),
- the syntax check of playbooks, roles and patterns (`par_iter().map(...)`),
- running the rules over the files (`par_iter().map(...)`).

The result list is sorted and de-duplicated at the end with the comparison of
the original, so the output does not depend on thread timing. The Python
helper is a single process behind a mutex; work that needs it is serialized
there.

## Design decisions

- **Compatibility over cleanliness.** Where the original has quirks (for
  example list `D-xx` in the spec), the port reproduces them.
- **No Python rules.** The rule set is the built-in one, compiled in. See
  [Known differences](#known-differences).
- **Own YAML stack.** The original uses three libraries (PyYAML via ansible,
  ruamel.yaml, yamllint on PyYAML). The port has a scanner and parser derived
  from PyYAML, and a ruamel.yaml-style round-trip pipeline. Both are checked
  against the originals on the 656 YAML files of the ansible-lint repository.
  The round-trip formatter also reproduces comments, blank lines and quoting.
- **Own JSON Schema validator** instead of a crate: the messages and the
  `best_match` choice must be those of Python `jsonschema`.
- **Formatter for Jinja expressions without Python.** `pyfmt.rs` formats
  one-line Python (black behaviour). On 475 test expressions it gives the same
  result as black for every input it accepts. It is not a general black.
- **Native Vault.** The original loads some files with vault secrets, or the
  dummy password `x` when none are configured. Doing this natively avoids a
  helper round trip per file.
- **Helper behind a trait.** The Python part is as small as possible and has a
  narrow, JSON-based interface so that it can be replaced piece by piece.
- **Sorted output.** All output goes through the same ordering as the
  original; do not add output from parallel code without going through it.
- **Environment.** `PATH` must contain `ansible`; the port does not search for
  ansible-core elsewhere.

## Known differences

Differences that are known and kept on purpose, or that cannot be removed
without a large piece of work:

1. **`--version` lists only ansible-core.** The original prints the versions of
   ansible-core, ansible-compat and ruamel-yaml too (for example
   `ansible-lint 26.11.1 using ansible-core:2.22.0 ansible-compat:26.11.0
   ruamel-yaml:0.19.1`). The port prints
   `ansible-lint 26.11.1 using ansible-core:2.22.0`. Scripts that compare
   `--version` output will see a difference.
2. **Custom Python rules (`-r` / `--rules-dir`) are not loaded.** A warning is
   printed ("Custom rules in DIR are not loaded: this implementation cannot
   run rules written in Python."). Built-in rules run as usual. A config with
   `rulesdir:` behaves the same way.
3. **Schemas are bundled; no network refresh and no new-version notice.** The
   JSON schemas are those of ansible-lint 26.11.1 in `data/schemas/`. The
   original may refresh them from the network, and may print a notice when a
   newer ansible-lint exists. The port does neither. Output with `--offline`
   is the comparison target.
4. **yamllint `quoted-strings` is not ported.** All other 22 rules are. The
   bundled yamllint configuration of ansible-lint has this rule commented out
   (`# quoted-strings:`), so default runs are not affected. A user
   `.yamllint` that enables `quoted-strings` is accepted (its `quote-type` is
   read for the formatter), but the rule reports nothing.
5. **`name[unique]` never fires.** It needs the `__line__` key of tasks, which
   ansible-core 2.19 and later no longer provide. The original behaves the same
   with these versions, so the port matches it. With older ansible-core the
   original would report it; the port does not support them anyway
   (supported: `ansible-core>=2.16.19,!=2.17.*`, but compared against 2.22).
6. **Python `set` messages have a fixed order.** Two messages print a Python
   `set`, whose order is random in the original (it depends on string
   hashing, which changes with every process). The port always prints a fixed
   order. One of them is the `args[module]` message for mutually exclusive
   arguments, `Module arguments {'cmd', 'argv'} are mutually exclusive`
   (`src/rules/builtin/fqcn.rs`, always `cmd` first); the original may also
   print `{'argv', 'cmd'}`. The second one is the error for invalid `--fix`
   values, which lists the invalid and the accepted values (the port sorts
   both lists). `tests/compat/lib.sh` normalizes both before comparing.
7. **Output of the original that changes from run to run.** The original
   keeps its files in a Python set, so the order in which it processes them
   changes with every run. This decides which `schema` error it reports
   first when a file has several errors, the order of log lines between
   files, and, in `--fix` mode, which files are already written when it
   crashes on a missing included file. The port uses one fixed order. In the
   crash case it also stops with exit code 1 and a traceback-like line, as
   the original does.
8. **Messages printed by ansible-core.** The deprecation blocks of
   ansible-core and the Python warnings that the original prints (for example
   while it imports a custom module from `library/`) are printed by the port
   with the same text, collected from the Python helper. Remaining noise
   that depends on the machine (warnings that name the site-packages path of
   the original) is filtered by `tests/compat/lib.sh`.

### Other behaviours worth knowing

- Quirks of the original that are reproduced on purpose (see spec file `07`):
  `-t <rule id>` does not run rules that are missing from the tag table,
  `--fix=none` depends on the config file, `[/]` stays in some pep8 tags,
  `jinja` does not check `when` in tasks files, `fqcn` rewrites
  `ansible.builtin.include` to the non-existing `include_task`, and so on.
- The first run of a rule that needs the helper starts a Python process; start
  up time of Python is part of the run time of such files.

## Verification

- `cargo test` runs the tests that need no Ansible: formatter fixtures,
  yamllint outputs and Vault decryption, plus unit tests of the library.
- `tests/compat/` has the scripts that compare the port with the original on
  the same input: CLI cases, `--fix` file trees, formatter, round trip and
  yamllint. They need the original ansible-lint and Ansible; see its README.
- `tests/compat/score.sh all` gives one compatibility score. Last result
  (ansible-lint 26.11.1, ansible-core 2.22.0, macOS):

  | Part | Identical / all | Share |
  | --- | --- | --- |
  | 1. lint of `examples` and `test/fixtures` (output lines and exit code) | 2,802 / 2,802 | 100.000 % |
  | 2. lint of a copy of a private playbook repository (whole tree and each playbook) | 4,202 / 4,204 | 99.952 % |
  | 3. `--fix` file trees (243 fixture cases and 110 private playbook cases) | 352 / 353 | 99.717 % |
  | 4. CLI cases | 105 / 109 | 96.330 % |
  | Total | 7,461 / 7,468 | 99.906 % |

  The 7 remaining units are known differences or output of the original
  that changes from run to run: the order of a Python set in the choice of
  the first `schema` error (2 lines), the files that the original writes
  before it crashes in `--fix` of a whole tree (2 cases), `--version`, and
  custom Python rules (2 cases).
- Results reported when the code was added: all 50 rules give the same matches
  as the original on 530 example and fixture files of the ansible-lint
  repository; `--fix` gives the same files, output, exit code and log lines
  on the 32 files that have an expected `*.transformed.yml`; round trip and
  formatting are identical on 656 YAML files; yamllint output is identical on
  those files with three configurations.

## Performance

`tests/bench/bench.sh` measures the wall time of the original and the port
(median of 5 runs, the same cache state for both). Last result on a 10-core
macOS machine, ansible-core 2.22.0:

| Workload | Original | Port | Speed-up |
| --- | --- | --- | --- |
| `examples` + `test/fixtures` (about 500 files) | 21.7 s | 6.5 s | 3.36× |
| one playbook | 1.60 s | 0.75 s | 2.13× |
| a roles directory | 4.63 s | 1.62 s | 2.87× |
| `--fix` on a copy of `examples/playbooks` | 18.3 s | 5.5 s | 3.32× |
| `-L` | 0.93 s | 0.22 s | 4.23× |
| `--version` | 0.27 s | 0.03 s | 8.65× |
| a private playbook repository (whole tree) | 112.2 s | 41.7 s | 2.69× |

Where the time goes now: most of the remaining time is ansible-core
(`ansible-playbook --syntax-check`, reached through the fork server, and the
helper). The Rust part (loading, yamllint, rules) is small. Things that
mattered:

- the fork server for syntax checks (one ansible-core import per run),
- reading `--version` without starting `ansible`,
- caching compiled glob patterns and the current directory: the kind table
  is matched against every path, which was single-threaded hot work on trees
  with many files.

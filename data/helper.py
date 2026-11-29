# Helper process of the Rust port of ansible-lint.
#
# It gives access to the parts of ansible-core that have no native
# implementation yet: plugin resolution, validation of module arguments and
# template evaluation. It reads one JSON request per line on stdin and writes
# one JSON reply per line. Parts of the logic are adapted from ansible-lint
# (GPL-3.0-or-later, see NOTICE.md).
import contextlib
import importlib.util
import io
import json
import os
import re
import shutil
import sys
import tempfile
import warnings
from unittest import mock

PROTO = os.fdopen(os.dup(1), "w", encoding="utf-8")
os.dup2(2, 1)  # anything printed by Ansible goes to stderr

STATE = {"initialized": False, "async_dir": None, "hooked": False, "capture": False}

# What the original prints while it imports the source of a module (deprecation
# blocks of ansible-core and Python warnings). It is sent with every reply:
# ("deprecation", text) and ("warning", text).
NOTES = []


def _hook_deprecations():
    """Keep the deprecation blocks that ansible-core would print."""
    if STATE["hooked"]:
        return
    STATE["hooked"] = True
    from ansible.utils import display as display_mod

    def _deprecated(self, warning):
        if not STATE["capture"] or not display_mod._deprecation_warnings_enabled():
            return
        msg = display_mod._display_utils.format_message(
            warning,
            display_mod._traceback.is_traceback_enabled(
                display_mod._traceback.TracebackEvent.DEPRECATED
            ),
        )
        text = f"[DEPRECATION WARNING]: {msg}"
        if not text.endswith("\n"):
            text += "\n"  # `Display.display` ends the line
        NOTES.append(("deprecation", text))

    display_mod.Display._deprecated = _deprecated


def init(req):
    from ansible.plugins.loader import add_all_plugin_dirs, init_plugin_loader

    if not STATE["initialized"]:
        try:
            from ansible.module_utils._internal._collection_loader._collection_finder import (
                _AnsibleCollectionFinder,
            )
        except ModuleNotFoundError:
            from ansible.utils.collection_loader._collection_finder import (
                _AnsibleCollectionFinder,
            )
        with contextlib.suppress(Exception):
            _AnsibleCollectionFinder()._remove()
        init_plugin_loader(req.get("collections_paths") or [])
        STATE["initialized"] = True
    from ansible.utils.collection_loader import AnsibleCollectionConfig

    for d in req.get("plugin_dirs") or []:
        with contextlib.suppress(Exception):
            add_all_plugin_dirs(d)
    basedir = req.get("collections_basedir")
    if basedir:
        with contextlib.suppress(Exception):
            AnsibleCollectionConfig.playbook_paths = basedir
    return {"ok": True}


def load_plugin(req):
    from ansible.plugins.loader import action_loader, module_loader

    name = req["name"]
    loaded = action_loader.find_plugin_with_context(
        name, ignore_deprecated=True, check_aliases=True
    )
    if not loaded.resolved:
        loaded = module_loader.find_plugin_with_context(
            name, ignore_deprecated=True, check_aliases=True
        )
    if not loaded.resolved and name.startswith("ansible.builtin."):
        loaded = module_loader.find_plugin_with_context(
            name.replace("ansible.builtin.", "ansible.legacy."),
            ignore_deprecated=True,
            check_aliases=True,
        )
    fqcn = loaded.resolved_fqcn
    path = loaded.plugin_resolved_path
    return {
        "resolved": bool(loaded.resolved),
        "resolved_fqcn": fqcn if isinstance(fqcn, str) else None,
        "resolved_fqcn_repr": str(fqcn),
        "plugin_resolved_path": path if isinstance(path, str) else None,
        "plugin_resolved_name": loaded.plugin_resolved_name or None,
    }


class ValidationPassedError(Exception):
    pass


def _keep_warnings(caught):
    for w in caught:
        if w.category is DeprecationWarning:
            continue
        if w.category.__name__ == "AnsibleWarning":
            continue  # names the Python installation, not copied
        NOTES.append(
            ("warning", f"{w.filename}:{w.lineno or 1} {w.category.__name__} {w.message}")
        )


def _validate_args(req):
    import ansible.module_utils.basic as mock_ansible_module
    from ansible.module_utils import basic

    class CustomAnsibleModule(basic.AnsibleModule):
        def __init__(self, *args, **kwargs):
            kwargs["no_log"] = True
            super().__init__(*args, **kwargs)
            raise ValidationPassedError

    module_args = req["args"]
    if req.get("inject_async_dir"):
        if STATE["async_dir"] is None:
            STATE["async_dir"] = tempfile.mkdtemp(prefix="ansible-lint-async-")
        module_args["_async_dir"] = STATE["async_dir"]
    with mock.patch.object(mock_ansible_module, "AnsibleModule", CustomAnsibleModule):
        spec = importlib.util.spec_from_file_location(
            name=req["name"], location=req["path"]
        )
        if not spec:
            return {"result": "no_spec"}
        module = importlib.util.module_from_spec(spec)
        previous = sys.modules.get(spec.name)
        sys.modules[spec.name] = module
        try:
            spec.loader.exec_module(module)
        finally:
            if previous is None:
                sys.modules.pop(spec.name, None)
            else:
                sys.modules[spec.name] = previous
        try:
            if not hasattr(module, "main"):
                return {"result": "no_main"}
            buffer = io.BytesIO(json.dumps({"ANSIBLE_MODULE_ARGS": module_args}).encode())
            with (
                mock.patch.object(sys, "stdin", io.TextIOWrapper(buffer, encoding="utf-8")),
                mock.patch.object(sys, "argv", [""]),
            ):
                fio = io.StringIO()
                failed_msg = ""
                with contextlib.redirect_stdout(fio):
                    basic._ANSIBLE_ARGS = None
                    try:
                        module.main()
                    except SystemExit:
                        failed_msg = fio.getvalue()
            return {"result": "done", "failed_msg": failed_msg}
        except ValidationPassedError:
            return {"result": "passed"}


def validate_args(req):
    # The original runs `Runner.run` inside `catch_warnings(record=True)` with
    # the filter "always" and logs the records at the end of the run.
    _hook_deprecations()
    STATE["capture"] = True
    try:
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            try:
                return _validate_args(req)
            finally:
                _keep_warnings(caught)
    finally:
        STATE["capture"] = False


JINJA = {"env": None, "mocked": [], "core_2_19": None}

IGNORED_RE = re.compile(
    "|".join(
        [
            r"^Object of type method is not JSON serializable",
            r"^Unexpected templating type error occurred on",
            r"^obj must be a list of dicts or a nested dict$",
            r"^the template file (.*) could not be found for the lookup$",
            r"could not locate file in lookup",
            r"unable to locate collection",
            r"^Error in (.*)is undefined$",
            r"^Mandatory variable (.*) not defined.$",
            r"is undefined",
            r"Unrecognized type <<class 'ansible.template.AnsibleUndefined'>> for (.*) filter <value>$",
            r"^The '(.*)' test expects a dictionary$",
            r"An unhandled exception occurred while templating (.*). Error was a <class 'ansible.errors.AnsibleFilterError'>, original message: The (.*) test expects a dictionary$",
            r"can only concatenate list \(not \"_AnsibleTaggedStr\"\) to list",
            r"can only concatenate str \(not \"_AnsibleTaggedStr\"\) to str",
            r"can only concatenate list \(not \"UndefinedMarker\"\) to list",
            r"can only concatenate str \(not \"UndefinedMarker\"\) to str",
            r"can only concatenate list \(not \"AnsibleUndefined\"\) to list",
            r"can only concatenate str \(not \"AnsibleUndefined\"\) to str",
            r"can only concatenate list \(not \"StrictUndefined\"\) to list",
            r"can only concatenate str \(not \"StrictUndefined\"\) to str",
            r"can only concatenate list \(not \"ChainableUndefined\"\) to list",
            r"can only concatenate str \(not \"ChainableUndefined\"\) to str",
        ],
    ),
    flags=re.MULTILINE | re.DOTALL,
)
ANSIBLE_ERROR_RE = re.compile(
    (
        r"^(?P<error>.*): (?P<detail>.*)\. String: (?P<string>.*)$"
        r"|An unhandled exception occurred while templating '.*'\. Error was a .*, original message: (?P<nested_error>.*)"
    ),
    flags=re.MULTILINE,
)


def _jinja_env():
    import jinja2

    if JINJA["env"] is None:
        JINJA["env"] = jinja2.Environment(trim_blocks=False)
    env = JINJA["env"]
    env.keep_trailing_newline = True
    env.lstrip_blocks = False
    env.trim_blocks = False
    env.autoescape = True
    env.newline_sequence = "\n"
    return env


def _trusted():
    try:
        from ansible._internal._datatag._tags import TrustedAsTemplate

        return TrustedAsTemplate
    except Exception:  # noqa: BLE001
        return None


def _trust(value):
    trusted = _trusted()
    if trusted is None:
        return value
    if isinstance(value, str):
        return trusted().tag(value)
    if isinstance(value, dict):
        if len(value) == 1 and "__ansible_unsafe" in value:
            # a value tagged with !unsafe in the YAML is not trusted as a
            # template
            return value["__ansible_unsafe"]
        return {k: _trust(v) for k, v in value.items()}
    if isinstance(value, list):
        return [_trust(v) for v in value]
    return value


def _is_core_2_19():
    if JINJA["core_2_19"] is None:
        from ansible.release import __version__

        parts = [int(x) for x in re.findall(r"\d+", __version__)[:2]]
        JINJA["core_2_19"] = tuple(parts) >= (2, 19)
    return JINJA["core_2_19"]


def _has_lookup_function_calls(varname):
    from jinja2 import Environment, nodes
    from jinja2.exceptions import TemplateError

    lookup_names = {"lookup", "query", "q"}
    try:
        env = Environment(autoescape=True)
        ast_tree = env.parse(varname)
        for node in ast_tree.find_all(nodes.Call):
            if isinstance(node.node, nodes.Name) and node.node.name in lookup_names:
                return True
    except (TemplateError, AttributeError):
        return bool(re.search(r"\(?(lookup|query|q)\)?\s*\(", varname))
    else:
        return False


def _mock_filter(left, *args, **kwargs):
    return left


def _ansible_template(basedir, varname, templatevars):
    from ansible.errors import AnsibleError
    from ansible.parsing.dataloader import DataLoader
    from ansible.template import Templar

    filter_error = "template error while templating string:"
    lookup_error = "was found, however lookups were disabled from templating"
    re_filter_fqcn = re.compile(r"\w+\.\w+\.\w+")
    re_filter_in_err = re.compile(r"Could not load \"(\w+)\"")
    re_valid_filter = re.compile(r"^\w+(\.\w+\.\w+)?$")
    if os.path.basename(basedir) == "tasks":
        basedir = os.path.dirname(basedir)
    dataloader = DataLoader()
    dataloader.set_basedir(basedir)
    templar = Templar(dataloader, variables=templatevars)
    kwargs = {"fail_on_undefined": False}
    if _has_lookup_function_calls(str(varname)):
        if _is_core_2_19():
            return varname
        kwargs["disable_lookups"] = True
    trusted = _trusted()
    for _i in range(10):
        try:
            if trusted and not isinstance(varname, trusted):
                varname = trusted().tag(varname)
            templated = templar.template(varname, **kwargs)
        except AnsibleError as exc:
            if lookup_error in exc.message:
                return varname
            if exc.message.startswith(filter_error):
                match = re_filter_in_err.search(exc.message)
                if match:
                    missing_filter = match.group(1)
                else:
                    match = re_filter_fqcn.search(exc.message)
                    if match:
                        missing_filter = match.group(0)
                    else:
                        missing_filter = exc.message.split("'")[1]
                if not re_valid_filter.match(missing_filter):
                    raise
                v = templar.environment.filters
                if not hasattr(v, "_delegatee"):
                    raise
                v._delegatee[missing_filter] = _mock_filter
                if missing_filter not in JINJA["mocked"]:
                    JINJA["mocked"].append(missing_filter)
                continue
            raise
        return templated
    return None


def _template_check(basedir, value, variables, nodeps):
    """Return (message, skip): the message of an invalid template, if any."""
    from ansible.errors import AnsibleError, AnsibleFilterError, AnsibleParserError
    from jinja2.exceptions import TemplateSyntaxError

    try:
        from ansible.errors import AnsibleTemplateSyntaxError
    except ImportError:

        class AnsibleTemplateSyntaxError:  # type: ignore[no-redef]
            pass

    try:
        _ansible_template(basedir, value, variables)
    except AnsibleFilterError:
        return None, False
    except (AnsibleError, ImportError) as exc:
        bypass = False
        orig_exc = exc
        if isinstance(exc, AnsibleError) and hasattr(exc, "orig_exc") and exc.orig_exc:
            orig_exc = exc.orig_exc
        orig_exc_message = getattr(orig_exc, "message", str(orig_exc))
        match = ANSIBLE_ERROR_RE.match(orig_exc_message)
        if IGNORED_RE.search(orig_exc_message) or isinstance(
            orig_exc, (AnsibleParserError, TypeError)
        ):
            bypass = True
        elif isinstance(orig_exc, (AnsibleError, TemplateSyntaxError)) and match:
            error = match.group("error")
            detail = match.group("detail")
            nested_error = match.group("nested_error")
            if error and error.startswith("template error while templating string"):
                bypass = False
            elif detail and detail.startswith("unable to locate collection"):
                bypass = True
            elif nested_error and nested_error.startswith(
                "Unexpected templating type error occurred on"
            ):
                bypass = True
            else:
                bypass = False
        elif isinstance(exc, ImportError):
            if nodeps:
                return None, True
            bypass = False
        elif re.match(r"^lookup plugin (.*) not found$", exc.message):
            bypass = True
        elif exc.message == "A template was resolved to an Omit scalar." or (
            isinstance(orig_exc, AnsibleTemplateSyntaxError)
            and re.match(r"^Syntax error in template: No filter named '.*'.", exc.message)
        ):
            bypass = True
        if not bypass:
            return str(exc), False
    except (ValueError, Exception):  # noqa: BLE001
        # `template()` of the original only lets AnsibleError and ImportError out
        raise
    return None, False


def jinja(req):
    from jinja2.exceptions import TemplateSyntaxError

    env = _jinja_env()
    variables = _trust(req.get("variables") or {})
    results = []
    for item in req["items"]:
        r = {"invalid": None, "skip": False, "tokens": None, "lex_error": None, "error": None}
        if item.get("check", True):
            try:
                r["invalid"], r["skip"] = _template_check(
                    req["basedir"], item["value"], variables, req.get("nodeps", False)
                )
            except BaseException as exc:  # noqa: BLE001
                r["error"] = str(exc)
        if r["invalid"] is None and not r["skip"] and r["error"] is None and item.get("lex") is not None:
            try:
                r["tokens"] = [[t[0], t[1], t[2]] for t in env.lex(item["lex"])]
            except TemplateSyntaxError as exc:
                r["lex_error"] = str(exc.message)
        results.append(r)
    return {"results": results, "mocked_filters": JINJA["mocked"]}


def jinja_parse(req):
    from jinja2.exceptions import TemplateSyntaxError

    env = _jinja_env()
    out = []
    for text in req["texts"]:
        try:
            env.parse(text)
            out.append(True)
        except TemplateSyntaxError:
            out.append(False)
    return {"ok": out}


HANDLERS = {
    "init": init,
    "load_plugin": load_plugin,
    "validate_args": validate_args,
    "jinja": jinja,
    "jinja_parse": jinja_parse,
}


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
            res = HANDLERS[req["op"]](req)
        except BaseException as exc:  # noqa: BLE001
            if isinstance(exc, KeyboardInterrupt):
                raise
            res = {
                "error": str(getattr(exc, "message", None) or exc),
                "str": str(exc),
                "type": type(exc).__name__,
            }
        if NOTES:
            res["notes"] = [list(n) for n in NOTES]
            del NOTES[:]
        PROTO.write(json.dumps(res) + "\n")
        PROTO.flush()
    if STATE["async_dir"]:
        shutil.rmtree(STATE["async_dir"], ignore_errors=True)


if __name__ == "__main__":
    main()

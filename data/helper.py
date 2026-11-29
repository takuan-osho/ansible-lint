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
from unittest import mock

PROTO = os.fdopen(os.dup(1), "w", encoding="utf-8")
os.dup2(2, 1)  # anything printed by Ansible goes to stderr

STATE = {"initialized": False, "async_dir": None}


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


def validate_args(req):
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


HANDLERS = {
    "init": init,
    "load_plugin": load_plugin,
    "validate_args": validate_args,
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
        PROTO.write(json.dumps(res) + "\n")
        PROTO.flush()
    if STATE["async_dir"]:
        shutil.rmtree(STATE["async_dir"], ignore_errors=True)


if __name__ == "__main__":
    main()

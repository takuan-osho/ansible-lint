import sys, json, re, warnings
warnings.simplefilter("ignore")
from ansiblelint.yaml_utils import FormattedYAML
from ruamel.yaml.nodes import ScalarNode, SequenceNode, MappingNode
from ruamel.yaml.tokens import CommentToken

def ctok(c):
    if isinstance(c, str):
        return f"C({json.dumps(c, ensure_ascii=False)},0)"
    return f"C({json.dumps(c.value, ensure_ascii=False)},{c.start_mark.column})"

def comment(c):
    if c is None:
        return "None"
    parts = []
    for s in c:
        if s is None:
            parts.append("-")
        elif isinstance(s, list):
            parts.append("L[" + ",".join(ctok(x) for x in s) + "]")
        else:
            parts.append(ctok(s))
    return "[" + ",".join(parts) + "]"

def dump(n, depth, out, seen):
    ind = "  " * depth
    if id(n) in seen:
        out.append(f"{ind}ALIAS {n.anchor}")
        return
    if n.anchor is not None:
        seen.add(id(n))
    pos = f"{n.start_mark.line}:{n.start_mark.column}"
    if isinstance(n, ScalarNode):
        out.append(f"{ind}SCALAR tag={n.tag} anchor={n.anchor} style={n.style} value={json.dumps(n.value, ensure_ascii=False)} pos={pos} comment={comment(n.comment)}")
    elif isinstance(n, SequenceNode):
        out.append(f"{ind}SEQ tag={n.tag} anchor={n.anchor} flow={'true' if n.flow_style else 'false'} pos={pos} comment={comment(n.comment)}")
        for i in n.value:
            dump(i, depth + 1, out, seen)
    else:
        out.append(f"{ind}MAP tag={n.tag} anchor={n.anchor} flow={'true' if n.flow_style else 'false'} pos={pos} comment={comment(n.comment)}")
        for k, v in n.value:
            dump(k, depth + 1, out, seen)
            dump(v, depth + 1, out, seen)

version = (1, 1) if (len(sys.argv) < 3 or sys.argv[2] == "1.1") else None
for path in open(sys.argv[1]).read().splitlines():
    print("==", path)
    try:
        text = open(path, encoding="utf-8").read()
    except Exception:
        print("UNREADABLE")
        continue
    y = FormattedYAML(version=version)
    text, _ = y._pre_process_yaml(text)
    out = []
    try:
        n = y.compose(text)
        if n is None:
            out.append("NONE")
        else:
            dump(n, 0, out, set())
    except Exception as e:
        out = ["ERROR"]
    print("\n".join(out))

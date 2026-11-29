import sys, warnings, logging
warnings.simplefilter("ignore")
logging.disable(logging.CRITICAL)
from ansiblelint.yaml_utils import FormattedYAML
from ruamel.yaml.comments import CommentedMap, CommentedSeq

version = (1, 1) if sys.argv[2] == "1.1" else None
config = dict(FormattedYAML.default_config)
if len(sys.argv) > 3:
    config["width"] = int(sys.argv[3])
if len(sys.argv) > 4:
    config["indent_sequences"] = sys.argv[4] == "true"
if len(sys.argv) > 5:
    config["explicit_start"] = sys.argv[5] == "true"
fix = sys.argv[6] == "true" if len(sys.argv) > 6 else True
out = sys.stdout
for path in open(sys.argv[1]).read().splitlines():
    out.write(f"== {path}\n")
    try:
        text = open(path, encoding="utf-8").read()
    except Exception:
        out.write("UNREADABLE\n")
        continue
    try:
        y = FormattedYAML(version=version, config=dict(config), fix_comment_spaces=fix)
        data = y.load(text)
        if not isinstance(data, (CommentedMap, CommentedSeq)):
            out.write("NONE\n")
            continue
        out.write(y.dumps(data))
    except Exception as e:
        out.write("ERROR\n")

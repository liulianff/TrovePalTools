"""Compile exactly one edited FD source against a fresh export of the opened SWF."""
import json
from pathlib import Path
import re
import sys
import zipfile

import verify_project
from verify_compc import public_unit

# Deliberately match the layout emitted by render_abc_sources. Class layout,
# imports, signatures, visibility and default parameters are immutable here.
METHOD = re.compile(
    r"^      (?P<mods>(?:(?:final|override|static|public|private|protected|internal) )+)"
    r"function (?:(?P<access>get|set) )?(?P<name>[\w$]+)\([^\n]*\)[^\n]*\n"
    r"      \{\n(?P<body>.*?)^      \}$", re.M | re.S)


def bodies(text, cls):
    result = {}

    def record(m):
        mods = m["mods"].split()
        visibility, = [x for x in mods if x in ("public", "private", "internal", "protected")]
        side = "static" if "static" in mods else "instance"
        kind = {None: 1, "get": 2, "set": 3}[m["access"]]
        key = f"{side} {visibility} {kind} {m['name']}"
        if m["name"] == cls and not m["access"] and side == "instance":
            key = "constructor"
        if key in result:
            raise ValueError(f"ambiguous method {key}")
        result[key] = m["body"]
        return text[m.start():m.start("body")] + text[m.end("body"):m.end()]

    return METHOD.sub(record, text), result


def main():
    edited = Path(sys.argv.pop(1)).resolve(strict=True)
    source, output = map(Path, sys.argv[1:3])
    project = next((p for p in edited.parents if (p / "doabc.json").is_file()), None)
    if project is None:
        raise ValueError("Select an exported doabc/<tag>/src/...as file")
    relative = edited.relative_to(project).as_posix()
    manifest = json.loads((source / "doabc.json").read_bytes())
    if json.loads((project / "doabc.json").read_bytes()) != manifest:
        raise ValueError("This export does not match the opened movie")
    tag, = [root["tagIndex"] for root in manifest["roots"]
            if relative in {root["sourceRoot"] + "/" + path for path in root["files"]}]
    unit = source / relative
    before = unit.read_text(encoding="utf-8-sig")
    after = edited.read_text(encoding="utf-8-sig")
    package, cls = public_unit(before) or (None, None)
    if not cls:
        raise ValueError("Expected one exported public class")
    header, old = bodies(before, cls)
    updated, new = bodies(after, cls)
    if header != updated or old.keys() != new.keys():
        raise ValueError("Only edit existing method bodies; keep FD headers and delimiters")
    changes = [key for key in old if old[key] != new[key]]
    if "constructor" in changes and old["constructor"].strip() == "super();":
        changes[changes.index("constructor")] = "append-constructor"
    if not changes:
        raise ValueError("No changed method bodies in the selected class")
    unit.write_text(after, encoding="utf-8")
    verify_project.main()
    reports = json.loads((output / "build.json").read_bytes())
    selected = [r for r in reports if relative in r["sources"]]
    if len(selected) != 1:
        raise ValueError("Ambiguous shared class across multiple DoABC builds")
    with zipfile.ZipFile(output / selected[0]["output"]) as swc:
        (output / "donor.swf").write_bytes(swc.read("library.swf"))
    (output / "patch.json").write_text(json.dumps(dict(
        tag=tag, package=package, className=cls, methods=changes,
        source=relative, buildMode=selected[0]["buildMode"])), encoding="utf-8")


if __name__ == "__main__":
    main()

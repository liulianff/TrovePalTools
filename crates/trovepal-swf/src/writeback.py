"""Compile edited FD sources against a fresh export of the opened SWF."""
import json
from pathlib import Path
import re
import sys
import zipfile

import verify_project
from verify_compc import public_unit

# Deliberately match the layout emitted by render_abc_sources. Class header,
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
        result[key] = (m[0][:m.start("body")-m.start()], m["body"])
        return ""

    def field(m):
        side = "static" if "static" in m["mods"].split() else "instance"
        visibility, = [x for x in m["mods"].split() if x != "static"]
        key = f"{side} {visibility} {6 if m['kind']=='const' else 0} {m['name']}"
        if key in result:
            raise ValueError(f"ambiguous field {key}")
        result[key] = (m[0], None)
        return ""

    fields = r"^      (?P<mods>(?:(?:static|public|private|protected|internal) )+)(?P<kind>var|const) (?P<name>[\w$]+):[^;\n]+;$"
    rest = re.sub(fields, field, METHOD.sub(record, text), flags=re.M)
    return [line for line in rest.splitlines() if line.strip()], result


def plan(unit, edited, tag, relative):
    before = unit.read_text(encoding="utf-8-sig")
    after = edited.read_text(encoding="utf-8-sig")
    if before == after:
        return
    package, cls = public_unit(before) or (None, None)
    if not cls:
        raise ValueError("Expected one exported public class")
    header, old = bodies(before, cls)
    updated, new = bodies(after, cls)
    if header != updated:
        raise ValueError("Keep class headers, metadata and FD delimiters")
    changes = []
    initializers = set()
    for key in sorted(old.keys() | new.keys()):
        if key not in old or key not in new:
            declaration, body = (new if key in new else old)[key]
            if key == "constructor":
                raise ValueError("Cannot add/remove constructors")
            if body is None and "=" in declaration:
                initializers.add("class-init" if key.startswith("static ") else "constructor")
            changes.append(("+" if key in new else "-") + key)
        elif old[key][0] != new[key][0]:
            raise ValueError(f"Changed declaration: {key}")
        elif old[key][1] != new[key][1]:
            changes.append("append-constructor" if key == "constructor" and
                           old[key][1].strip() == "super();" else key)
    if initializers:
        # The compiler owns initialization order (including pre-super assignments).
        changes = [k for k in changes if k not in initializers and
                   not (k == "append-constructor" and "constructor" in initializers)]
        changes.extend(sorted(initializers))
    # Delete from the end of the original declaration order before assigning
    # any automatic slot IDs to new members.
    if changes:
        removals = {"-" + key for key in old if key not in new}
        changes = (["-" + key for key in reversed(old) if "-" + key in removals] +
                   [key for key in changes if key not in removals])
        unit.write_text(after, encoding="utf-8")
        return dict(tag=tag, package=package, className=cls, methods=changes, source=relative)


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
    plans = []
    for root in manifest["roots"]:
        for path in root["files"]:
            name = root["sourceRoot"] + "/" + path
            if relative not in ("doabc.json", name):
                continue
            item = plan(source / name, project / name, root["tagIndex"], name)
            if item:
                plans.append(item)
    if not plans:
        raise ValueError("No changed members in selection")
    verify_project.main()
    reports = json.loads((output / "build.json").read_bytes())
    written = set()
    for item in plans:
        selected = [i for i, r in enumerate(reports) if item["source"] in r["sources"]]
        if len(selected) != 1:
            raise ValueError("Ambiguous shared class across DoABC builds")
        index, = selected
        item["donor"] = index
        if index not in written:
            with zipfile.ZipFile(output / reports[index]["output"]) as swc:
                (output / f"donor{index}.swf").write_bytes(swc.read("library.swf"))
            written.add(index)
    (output / "patch.json").write_text(json.dumps(plans), encoding="utf-8")


if __name__ == "__main__":
    main()

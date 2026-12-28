"""Resolve a failed strict DoABC build from explicitly supplied SDKs and SWCs."""

import argparse
from collections import defaultdict
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET
import zipfile

from verify_compc import public_unit
from verify_doabc import build


def definitions(path):
    if path.is_dir():
        symbols = set()
        for unit in path.rglob("*.as"):
            declaration = public_unit(unit.read_text(encoding="utf-8-sig"))
            if not declaration:
                continue
            pkg, name = declaration
            expected = Path(*pkg.split(".")) / (name + ".as")
            if unit.relative_to(path).parts == expected.parts:
                symbols.add(f"{pkg}:{name}" if pkg else name)
        return symbols
    with zipfile.ZipFile(path) as lib:
        catalog = ET.fromstring(lib.read("catalog.xml"))
    return {node.attrib["id"] for node in catalog.iter()
            if node.tag.split("}")[-1] == "def"}


def candidates(text, name):
    """Resolve names in the failing file only, respecting explicit imports."""
    imports = re.findall(r"(?m)^[ \t]*import\s+([\w$.]+)\s*;", text)
    exact = {item.rpartition(".")[0] + ":" + name for item in imports
             if item.endswith("." + name)}
    if exact:
        return exact
    packages = re.findall(r"(?m)^[ \t]*import\s+([\w$.]+)\.\*\s*;", text)
    packages += re.findall(r"(?m)^package[ \t]+([\w$.]+)\s*\{", text)
    return {name} | {p + ":" + name for p in packages}


def resolve(tree, diagnostics, *, libraries=(), airglobal=None, air_player=None,
            flex_sdk=None, locale=None, link_avm2=None, original_swf=None,
            allow_late_binding=False):
    options = {}
    catalog = defaultdict(set)
    for lib in libraries:
        for symbol in definitions(lib):
            catalog[symbol].add(lib)
    platform = definitions(airglobal) if airglobal else set()
    selected = set()
    required = set()
    late = set()
    # Only read staged files, never paths obtained from compiler output.
    units = {str(path): path for path in tree.rglob("*.as")}
    errors = [line for line in diagnostics.splitlines() if "Error: " in line]
    link = any("Error: A super statement can be used only inside class instance constructors." in line
               or "Error: Return value must be undefined." in line for line in errors)
    if link and link_avm2 and original_swf:
        options.update(link_avm2=link_avm2, original_swf=original_swf)
    if flex_sdk and any("Error: could not find source for resource bundle " in line
                        or "Error: IconFile " in line for line in errors):
        options.update(flex_sdk=flex_sdk, locale=locale)
    for line in errors:
        match = re.fullmatch(
            r"(.+\.as)\(\d+\): col: \d+ Error: (?:"
            r"Type was not found or was not a compile-time constant: ([\w$]+)"
            r"|The definition of base class ([\w$]+) was not found)\.", line)
        if not match or match[1] not in units:
            continue
        name = match[2] or match[3]
        text = units[match[1]].read_text(encoding="utf-8-sig")
        names = candidates(text, name)
        choices = {(symbol, lib) for symbol in names for lib in catalog.get(symbol, ())}
        choices.update((symbol, airglobal) for symbol in names & platform)
        if len(choices) > 1:
            raise ValueError(f"ambiguous providers for {name}: {choices}")
        if choices:
            symbol, provider = choices.pop()
            if provider == airglobal:
                options.update(airglobal=airglobal, player=air_player)
            else:
                selected.add(provider)
            required.add(symbol)
        elif "link_avm2" in options and allow_late_binding and len(names) == 1:
            symbol = next(iter(names))
            if ":" in symbol and f"Error: Definition {symbol} could not be found." in diagnostics:
                late.add(symbol.replace(":", "."))
    if selected:
        sources = [p for p in selected if p.is_dir()]
        if len(sources) > 1:
            raise ValueError("multiple source providers require explicit binding")
        if sources:
            options["dependency"] = sources[0]
        options["external"] = sorted(selected.difference(sources))
    if required:
        options["require_dep"] = sorted(required)
    if late:
        options.update(late_binding=True, late_types=sorted(late))
    return options


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--animate", required=True, type=Path)
    parser.add_argument("--provider", dest="libraries", action="append", default=[], type=Path,
                        help="candidate SWC or flat source root, repeatable")
    parser.add_argument("--airglobal", type=Path)
    parser.add_argument("--air-player", default="30.0")
    parser.add_argument("--flex-sdk", type=Path)
    parser.add_argument("--locale")
    parser.add_argument("--link-avm2")
    parser.add_argument("--original-swf", type=Path)
    parser.add_argument("--allow-late-binding", action="store_true")
    args = parser.parse_args()
    if bool(args.link_avm2) != bool(args.original_swf):
        parser.error("supply both --link-avm2 and --original-swf")
    if args.allow_late_binding and not args.link_avm2:
        parser.error("--allow-late-binding requires verified AVM2 linking")
    if args.locale and not args.flex_sdk:
        parser.error("--locale requires --flex-sdk")
    source, output, animate = args.source.resolve(), args.output.resolve(), args.animate
    config = vars(args).copy()
    for key in ("source", "output", "animate"):
        del config[key]
    try:
        build(source, output, animate, resolver=lambda tree, log: resolve(tree, log, **config))
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError,
            zipfile.BadZipFile, ET.ParseError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()

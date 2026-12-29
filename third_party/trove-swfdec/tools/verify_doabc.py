"""Build full, distinct Compc libraries from a version 1 DoABC source export."""

import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path, PureWindowsPath
import shutil
import subprocess
import sys
import tempfile

from verify_compc import indexed_sources, layout_definitions, reserved


def relative(name):
    """A manifest path must stay portable even when validated on another OS."""
    if (not isinstance(name, str) or not name or "\\" in name or ":" in name
            or PureWindowsPath(name).anchor or any(
                not part or part in (".", "..") or part.endswith((" ", "."))
                or reserved(part) for part in name.split("/"))):
        raise ValueError(f"unsafe manifest path {name!r}")
    return Path(name)


def plans(source):
    manifest = json.loads((source / "doabc.json").read_text(encoding="utf-8-sig"))
    if manifest["version"] != 1:
        raise ValueError("unsupported doabc.json version")
    files = defaultdict(dict)
    tags = set()
    packages = set()
    for root in manifest["roots"]:
        tag = root["tagIndex"]
        if type(tag) is not int or tag < 0 or tag in tags:
            raise ValueError(f"invalid or duplicate tag {tag}")
        tags.add(tag)
        expected = f"doabc/{tag:06}/src"
        if root["sourceRoot"] != expected:
            raise ValueError(f"unexpected source root for tag {tag}")
        directory = source / expected
        if not directory.is_dir() or not directory.resolve().is_relative_to(source.resolve()):
            raise ValueError(f"invalid source root {directory}")
        for package in root["packageDirs"]:
            folder = directory / relative(package)
            if not folder.is_dir() or not folder.resolve().is_relative_to(directory.resolve()):
                raise ValueError(f"invalid package directory {package}")
            packages.add(package)
        paths = root["files"]
        aliases = root["originalPaths"]
        if (len(set(paths)) != len(paths) or not set(aliases) <= set(paths)
                or set(paths) != {p.relative_to(directory).as_posix() for p in directory.rglob("*.as")}):
            raise ValueError(f"source list mismatch for tag {tag}")
        for disk in paths:
            path = directory / relative(disk)
            original = aliases.get(disk, disk)
            if (not path.resolve().is_relative_to(directory.resolve()) or not path.is_file()
                    or relative(original).suffix != ".as" or tag in files[original]):
                raise ValueError(f"invalid source {disk} for tag {tag}")
            files[original][tag] = path
    duplicates = {name: sorted(owners) for name, owners in files.items() if len(owners) > 1}
    if not files or duplicates != manifest["duplicatePaths"]:
        raise ValueError("empty export or inconsistent duplicatePaths")
    # Never mix implementations belonging to different sets of owners.
    groups = {tuple(owners) for owners in duplicates.values()}
    if len(groups) > 1:
        raise ValueError("independent collision groups need an explicit binding order")
    for tag in next(iter(groups), (None,)):
        yield tag, sorted(packages), {name: next(iter(owners.values())) if len(owners) == 1 else owners[tag]
                    for name, owners in files.items()}


def compile_variant(tree, swc, animate, dependency=None, external=(), *,
                    flex_sdk=None, locale=None, airglobal=None, player="10.3", require_dep=(),
                    link_avm2=None, original_swf=None, late_binding=False, late_types=(),
                    preserve=(), resolver=None):
    cmd = [sys.executable, "-B", Path(__file__).with_name("verify_compc.py"),
           tree, swc, "--animate", animate, "--check-all"]
    if flex_sdk:
        cmd.extend(["--flex-sdk", flex_sdk])
    if locale:
        cmd.extend(["--locale", locale])
    if airglobal:
        cmd.extend(["--airglobal", airglobal])
    cmd.extend(["--player", player])
    if link_avm2:
        cmd.extend(["--link-avm2", link_avm2])
    if original_swf:
        cmd.extend(["--original-swf", original_swf])
    if late_binding:
        cmd.append("--late-binding")
    for site in preserve:
        cmd.extend(["--preserve-method", site])
    for typ in late_types:
        cmd.extend(["--late-type", typ])
    for symbol in require_dep:
        cmd.extend(["--require-dep", symbol])
    # flex_inputs builds its own source path after staging SDK icons.
    if dependency or not flex_sdk:
        cmd.extend(["--source-path", dependency or tree])
    for library in external:
        cmd.extend(["--external-swc", library])

    if resolver is None:
        subprocess.run(cmd, check=True)
    else:
        attempt = subprocess.run(cmd, capture_output=True)
        log = (attempt.stdout + attempt.stderr).decode("utf-8", errors="replace")
        if attempt.returncode:
            options = resolver(tree, log) if not swc.exists() else {}
            if not options:
                sys.stderr.write(log)
                attempt.check_returncode()
            details = compile_variant(tree, swc, animate, **options)
            details["initialErrors"] = sorted({line.split("Error: ", 1)[1]
                                               for line in log.splitlines() if "Error: " in line})
            return details
        print(log, end="")
    return dict(dependency=str(dependency) if dependency else None,
                external=list(map(str, external)), requiredDependencies=list(require_dep),
                avm2Linked=bool(link_avm2), lateBinding=late_binding,
                lateTypes=list(late_types), preservedMethods=list(preserve),
                originalSwf=str(original_swf) if original_swf else None,
                player=player, airglobal=str(airglobal) if airglobal else None,
                flexSDK=str(flex_sdk) if flex_sdk else None,
                locale=(locale or "en_US") if flex_sdk else None)


def build(source, output, animate, dependency=None, external=(), *,
          flex_sdk=None, locale=None, airglobal=None, player="10.3", require_dep=(),
          link_avm2=None, original_swf=None, late_binding=False, late_types=(), preserve=(),
          resolver=None):
    if preserve and not original_swf:
        raise ValueError("method fidelity requires the original SWF")
    if (original_swf or late_types) and not link_avm2:
        raise ValueError("original SWF and late types require AVM2 linking")
    if output.exists() or output.is_relative_to(source):
        raise ValueError("choose a new output directory outside the export")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent, prefix=".compc-") as tmp:
        result = Path(tmp) / "result"
        result.mkdir()
        report = []
        for tag, packages, files in plans(source):
            name = "movie" if tag is None else f"tag-{tag:06}"
            tree = Path(tmp) / name
            for package in packages:
                (tree / relative(package)).mkdir(parents=True, exist_ok=True)
            hashes = {}
            inputs = {}
            for label, original in files.items():
                dest = tree / relative(label)
                dest.parent.mkdir(parents=True, exist_ok=True)
                if dest.exists():
                    # A case-folding file system cannot store both spellings.
                    # Compc accepts individual units without source-path indexing.
                    dest = tree / f"__unit_{len(hashes)}.as"
                    if dest.exists():
                        raise ValueError(f"ambiguous staging path {dest}")
                data = original.read_bytes()
                dest.write_bytes(data)
                origin = original.relative_to(source).as_posix()
                hashes[origin] = hashlib.sha256(data).hexdigest()
                inputs[origin] = dest.relative_to(tree)
            case, _, declared = layout_definitions(tree)
            swc = result / (name + ".swc")
            details = compile_variant(
                tree, swc, animate, dependency, external, flex_sdk=flex_sdk, locale=locale,
                airglobal=airglobal, player=player, require_dep=require_dep, link_avm2=link_avm2,
                original_swf=original_swf, late_binding=late_binding, late_types=late_types,
                preserve=preserve, resolver=resolver)
            # Publish the exact editable source sets for collision cases.
            # Each manifest input maps to one path in this variant, including
            # shared sources and files renamed by the exporter on Windows.
            compiler_roots = []
            bindings = {}
            if case or tag is not None:
                project = result / "sources" / name
                if case:
                    roots, paths = indexed_sources(tree, project)
                else:
                    project.mkdir(parents=True)
                    roots = [project / "0"]
                    tree.rename(roots[0])
                    paths = {disk: Path("0") / disk for disk in inputs.values()}
                compiler_roots = [p.relative_to(result).as_posix() for p in roots]
                for origin, disk in inputs.items():
                    unit = project / paths[disk]
                    if hashlib.sha256(unit.read_bytes()).hexdigest() != hashes[origin]:
                        raise ValueError(f"source changed during staging: {origin}")
                    bindings[origin] = unit.relative_to(result).as_posix()
            if details["preservedMethods"]:
                mode = "method-fidelity"
            elif details["avm2Linked"]:
                mode = "avm2-link"
            elif any((dependency, details["external"], details["airglobal"], details["flexSDK"],
                      details["lateBinding"], details["player"] != "10.3", details["dependency"])):
                mode = "supplemental"
            elif tag is not None:
                mode = "separate-implementation"
            elif case:
                mode = "indexed-roots"
            else:
                mode = "standard"
            report.append(dict(buildMode=mode, tagIndex=tag, output=swc.name, sources=hashes, packageDirs=packages,
                               compilerRoots=compiler_roots, sourceBindings=bindings,
                               publicDefinitions=sorted(declared), caseFolded=bool(case),
                               **details))
        (result / "build.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
        result.rename(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--animate", type=Path, required=True)
    parser.add_argument("--source-path", type=Path)
    parser.add_argument("--external-swc", type=Path, action="append", default=[])
    parser.add_argument("--flex-sdk", type=Path)
    parser.add_argument("--locale")
    parser.add_argument("--airglobal", type=Path)
    parser.add_argument("--player", default="10.3")
    parser.add_argument("--require-dep", action="append", default=[], metavar="PACKAGE:CLASS")
    parser.add_argument("--link-avm2", metavar="FFDEC_CLASSPATH")
    parser.add_argument("--original-swf", type=Path)
    parser.add_argument("--late-binding", action="store_true")
    parser.add_argument("--late-type", action="append", default=[])
    parser.add_argument("--preserve-method", action="append", default=[], metavar="PACKAGE:CLASS.METHOD")
    options = parser.parse_args()
    try:
        build(options.source.resolve(), options.output.resolve(), options.animate,
              options.source_path, options.external_swc, flex_sdk=options.flex_sdk,
              locale=options.locale, airglobal=options.airglobal, player=options.player,
              require_dep=options.require_dep, link_avm2=options.link_avm2,
              original_swf=options.original_swf, late_binding=options.late_binding,
              late_types=options.late_type, preserve=options.preserve_method)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))

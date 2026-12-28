"""Compile all exported AS3 with Animate Compc and verify the resulting SWC."""

import argparse
import ntpath
from pathlib import Path, PureWindowsPath
import re
import shutil
import subprocess
import tempfile
import sys
import xml.etree.ElementTree as ET
import zipfile


def unique_asset(projects, folder, relative):
    matches = [p / folder / relative for p in projects.iterdir()
               if (p / folder / relative).is_file()]
    if len(matches) != 1:
        raise ValueError(f"expected one SDK asset for {relative}, found {len(matches)}")
    return matches[0]


def check_assets(package, assets):
    """Reject a successful link that omitted or changed an SDK asset."""
    for entry, path in assets.items():
        if package.namelist().count(entry) != 1 or package.read(entry) != path.read_bytes():
            raise ValueError(f"missing or changed SWC resource {entry}")


def flex_inputs(source, sdk, locale, work, assets):
    """Resolve Flex metadata against an Apache Flex SDK source checkout."""
    projects = sdk / "frameworks/projects"
    if not projects.is_dir() or not re.fullmatch(r"[a-zA-Z0-9_]+", locale):
        raise ValueError("expected a Flex SDK checkout and a locale such as en_US")
    bundles = set()
    icons = {}
    for path in source.rglob("*.as"):
        text = path.read_text(encoding="utf-8-sig")
        bundles.update(re.findall(r'(?m)^\s*\[ResourceBundle\("([\w.-]+)"\)\]', text))
        for name in re.findall(r'(?m)^\s*\[IconFile\("([\w.-]+\.png)"\)\]', text):
            relative = path.parent.relative_to(source) / name
            if (source / relative).is_file():
                assets[relative.as_posix()] = source / relative
            else:
                icons[relative] = unique_asset(projects, "src", relative)
                assets[relative.as_posix()] = icons[relative]
    if icons:
        source = Path(shutil.copytree(source, work / "src"))
        for relative, icon in icons.items():
            shutil.copyfile(icon, source / relative)
    # Compc generates locale$bundle_properties. Existing definitions
    # supply the resource and must not be duplicated.
    embedded = {name for name in bundles
                if (source / (locale + "$" + name + "_properties.as")).is_file()}
    if embedded and embedded != bundles:
        raise ValueError(f"partial {locale} resource classes, choose another --locale")
    options = [f"-source-path={source}", f"-locale={locale if not embedded else ''}"]
    if bundles and not embedded:
        resources = work / "resources"
        resources.mkdir()
        for name in sorted(bundles):
            relative = Path(locale) / (name + ".properties")
            original = unique_asset(projects, "bundles", relative)
            assets[f"locale/{locale}/{relative.name}"] = original
            shutil.copyfile(original, resources / relative.name)
        options.append(f"-source-path+={resources}")
    print(f"Flex {locale}: {len(icons)} SDK icons, {len(embedded)} embedded bundles, "
          f"{len(bundles - embedded)} SDK bundles")
    return source, options


# Match the public unit, not a file-private helper after the package.
_PACKAGE = re.compile(r"^package(?:[ \t]+([\w$.]+))?\s*\{", re.M)
_DECLARATION = re.compile(
    r"^[ \t]*public\s+(?:(?:dynamic|final)\s+)*(?:class|interface)\s+([\w$]+)(?=[\s{])",
    re.M)


def public_unit(text):
    pkg = _PACKAGE.search(text)
    cls = pkg and _DECLARATION.search(text, pkg.end())
    if cls:
        return pkg[1] or "", cls[1]


def reserved(part):
    if hasattr(ntpath, "isreserved"):
        return ntpath.isreserved(part)
    return PureWindowsPath(part).is_reserved()


def indexed_sources(source, destination):
    """Recreate exact package paths without requiring a case-sensitive volume."""
    spellings = []
    roots = []
    files = {}
    definitions = {}

    def place(path):
        # Check every directory prefix, even for files with different basenames.
        prefixes = [path.parts[:i] for i in range(1, len(path.parts) + 1)]
        keys = [tuple(s.casefold() for s in p) for p in prefixes]
        for index, names in enumerate(spellings):
            if all(names.get(k, p) == p for k, p in zip(keys, prefixes)):
                break
        else:
            index = len(roots)
            names = {}
            spellings.append(names)
            roots.append(destination / str(index))
        names.update(zip(keys, prefixes))
        return roots[index] / path

    for src in sorted(source.rglob("*"), key=lambda p: p.relative_to(source).as_posix()):
        if src.is_symlink() or not src.resolve().is_relative_to(source.resolve()):
            raise ValueError(f"unsafe source entry: {src}")
        disk = src.relative_to(source)
        if src.is_dir():
            if not any(src.iterdir()):
                place(disk).mkdir(parents=True, exist_ok=True)
            continue
        path = disk
        if src.suffix == ".as":
            unit = public_unit(src.read_text(encoding="utf-8-sig"))
            if unit:
                package, name = unit
                if unit in definitions:
                    raise ValueError(f"duplicate public definition {unit}: {definitions[unit]}, {disk}; "
                                     "use separate DoABC variants")
                definitions[unit] = disk
                parts = package.split(".") if package else []
                if any(not p or reserved(p) for p in [*parts, name]):
                    raise ValueError(f"invalid compiler path for {unit}")
                path = Path(*parts, name + ".as")
        target = place(path)
        target.parent.mkdir(parents=True, exist_ok=True)
        if target.exists():
            raise ValueError(f"duplicate compiler path: {path}")
        shutil.copyfile(src, target)
        if src.suffix == ".as":
            files[disk] = target.relative_to(destination)
    return roots, files


def layout_definitions(source):
    """Verify case-sensitive symbols even when the host merged their paths."""
    symbols = {}
    required = set()
    embedded = set()
    for path in source.rglob("*.as"):
        text = path.read_text(encoding="utf-8-sig")
        unit = public_unit(text)
        if not unit:
            continue
        namespace, name = unit
        symbol = f"{namespace}:{name}" if namespace else name
        disk = path.relative_to(source)
        directory = ".".join(disk.parts[:-1])
        if ((directory != namespace and directory.casefold() == namespace.casefold())
                or (disk.stem != name and re.fullmatch(re.escape(name) + r"(?:_\d+)?", disk.stem, re.I))):
            required.add(symbol)
        key = symbol.casefold()
        previous = symbols.setdefault(key, symbol)
        if previous != symbol:
            required.update((previous, symbol))
        if text.startswith("// Original AVM2 QName: "):
            embedded.add(symbol)
    return required, embedded, set(symbols.values()) | required


def avm2_inputs(source, work, late_types, *, strict=True, preserve=()):
    """Lower only standalone FD statements. Link and verify every site later."""
    sites = set()
    sources = {}
    if len(set(preserve)) != len(preserve) or any(
            not re.fullmatch(r"(?:[\w$]+(?:\.[\w$]+)*)?:[\w$]+\.[\w$]+", key) for key in preserve):
        raise ValueError("expected distinct package:Class.method names")
    remaining = set(late_types)
    for path in source.rglob("*.as"):
        text = path.read_text(encoding="utf-8-sig")
        if "__avm2_" in text:
            raise ValueError(f"reserved AVM2 link symbol in {path}")
        pkg = re.search(r"^package(?:[ \t]+([\w$.]+))?\s*\{", text, re.M)
        cls = re.search(r"^   public\s+(?:(?:final|dynamic)\s+)*class\s+([\w$]+)", text, re.M)
        if not pkg or not cls:
            continue
        methods = re.compile(
            r"^      (?:public|internal|protected|private) function ([\w$]+)\([^\n]*\) : ([\w$.*]+)\n"
            r"      \{\n(.*?)^      \}$", re.M | re.S)

        def lower(match):
            site = f"{pkg[1] or ''}:{cls[1]}.{match[1]}"
            statement = match[0]
            calls = list(re.finditer(r"^         super\(\);$", match[3], re.M))
            if calls and match[1] != cls[1]:
                if len(calls) != 1:
                    raise ValueError(f"ambiguous constructsuper in {site}")
                sites.add(site + " super")
                # Strict ASC rejects an undeclared property on a sealed class.
                # The linker checks the complete cast sequence before replacing it.
                receiver = "this" if not strict or "dynamic" in cls[0].split()[:-1] else "(this as Object)"
                offset = match.start(3) - match.start()
                start, end = calls[0].span()
                statement = (statement[:offset + start] + "         " + receiver
                             + ".__avm2_constructsuper0();" + statement[offset + end:])
            if match[2] == "void" and re.search(r"^         return [^\n]+;$", match[3], re.M):
                sites.add(site + " void")
                statement = statement.replace(") : void\n", ") : *\n", 1)
            for qname in late_types:
                if f"   import {qname};" not in text:
                    continue
                local = re.escape(qname.split(".")[-1])
                # Only a local initializer. Require one exact coercion per body.
                pattern = rf"^(\s*var [\w$]+):{local} = ([^\n;]+);$"
                statement, count = re.subn(pattern, r"\1:* = __avm2_coerce(\2);", statement, flags=re.M)
                iterator = re.compile(
                    rf"^( +)var ([\w$]+):{local};\n\1for each\(\2 in ([^\n]+)\)\n\1\{{$", re.M)
                statement, loops = iterator.subn(
                    r"\1var \2:*;\n\1for each(\2 in \3)\n\1{\n\1   \2 = __avm2_coerce(\2);", statement)
                if count + loops > 1:
                    raise ValueError(f"ambiguous local coercion in {site}")
                if count + loops:
                    sites.add(site + " " + qname)
                    remaining.discard(qname)
            return statement

        view = methods.sub(lower, text)
        if view != text:
            sources[path.relative_to(source)] = view
    if (not sites and not preserve) or remaining:
        raise ValueError(f"no matching AVM2 link sites or unmatched types: {remaining}")
    root = Path(shutil.copytree(source, work / "link-input"))
    for rel, text in sources.items():
        (root / rel).write_text(text, encoding="utf-8")
    return root, sites


def link_avm2(compiled, output, work, sites, classpath, original_swf=None, preserve=()):
    import hashlib
    with zipfile.ZipFile(compiled) as archive:
        library = archive.read("library.swf")
        catalog = archive.read("catalog.xml")
        digest = hashlib.sha256(library).hexdigest().encode()
        if catalog.count(digest) != 1 or b'signed="true"' in catalog:
            raise ValueError("expected a fresh unsigned Compc archive with one library digest")
        (work / "input.swf").write_bytes(library)
        (work / "sites.txt").write_text("\n".join(sorted(sites)), encoding="utf-8")
        subprocess.run(["java", "-cp", classpath, Path(__file__).with_name("LinkAvm2.java"),
                        work / "input.swf", work / "linked.swf", work / "sites.txt",
                        *([original_swf] if original_swf else []), *preserve], check=True)
        linked = (work / "linked.swf").read_bytes()
        updated = catalog.replace(digest, hashlib.sha256(linked).hexdigest().encode())
        with zipfile.ZipFile(output, "x") as result:
            for entry in archive.infolist():
                data = {"library.swf": linked, "catalog.xml": updated}.get(entry.filename)
                result.writestr(entry, archive.read(entry) if data is None else data)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="root containing all exported .as files")
    parser.add_argument("output", type=Path, help="new SWC file")
    parser.add_argument("--animate", type=Path, required=True, help="Animate installation")
    parser.add_argument("--check-all", action="store_true", help="require every local public class and interface in the catalog")
    parser.add_argument("--player", default="10.3", help="installed playerglobal version")
    parser.add_argument("--source-path", type=Path, help="optional dependency source tree")
    parser.add_argument("--external-swc", action="append", default=[], type=Path)
    parser.add_argument("--require-dep", action="append", default=[], metavar="PACKAGE:CLASS",
                        help="require a linked dependency with this exact catalog name")
    parser.add_argument("--require-def", action="append", default=[], metavar="PACKAGE:CLASS",
                        help="check a case-sensitive catalog definition, repeatable")
    parser.add_argument("--flex-sdk", type=Path, help="Apache Flex SDK source checkout for bundles and icons")
    parser.add_argument("--locale", help="Flex resource locale (default en_US)")
    parser.add_argument("--airglobal", type=Path, help="use an AIR SDK airglobal.swc instead of playerglobal")
    parser.add_argument("--late-binding", action="store_true",
                        help="allow dynamic lookups (-compiler.strict=false)")
    parser.add_argument("--link-avm2", metavar="FFDEC_CLASSPATH",
                        help="link non-AS3 method instructions using JDK 17+ and FFDec 26.5.0")
    parser.add_argument("--late-type", action="append", default=[], metavar="PACKAGE.CLASS",
                        help="restore an unresolved local coerce operand with --link-avm2")
    parser.add_argument("--original-swf", type=Path,
                        help="verify link sites against the original AVM2 before linking")
    parser.add_argument("--preserve-method", action="append", default=[], metavar="PACKAGE:CLASS.METHOD",
                        help="reassemble the original public no-argument void method via FFDec")
    opts = parser.parse_args()
    if opts.preserve_method and not opts.original_swf:
        parser.error("--preserve-method requires --original-swf")
    if opts.late_type and (not opts.link_avm2 or any(
            not re.fullmatch(r"[\w$]+(?:\.[\w$]+)+", name) for name in opts.late_type)):
        parser.error("--late-type requires qualified names and --link-avm2")
    if opts.original_swf and not opts.link_avm2:
        parser.error("--original-swf requires --link-avm2")
    if opts.late_type and not opts.late_binding:
        parser.error("--late-type requires --late-binding for the temporary compiler view")
    if opts.locale and not opts.flex_sdk:
        parser.error("--locale requires --flex-sdk")
    source = opts.source.resolve()
    output = opts.output.resolve()
    if output.exists() or output.suffix.lower() != ".swc":
        parser.error("choose a new .swc output path")
    if not source.is_dir() or not any(source.rglob("*.as")):
        parser.error("no exported AS3 sources")
    if opts.source_path and not opts.source_path.is_dir():
        parser.error("source path does not exist")
    install = opts.animate.resolve()
    config = install / "Common/Configuration"
    sdk = config / "ActionScript 3.0"
    java = install / "jre/bin/java.exe"
    jar = sdk / "bin/mxmlc.jar"
    player = sdk / ("FP" + opts.player) / "playerglobal.swc"
    if opts.airglobal:
        player = opts.airglobal.resolve()
    tlf = config / "TLFConversion/textLayout.swc"
    for path in [java, jar, player, tlf, *opts.external_swc]:
        if not path.is_file():
            parser.error(f"missing dependency {path}")
    case_sensitive, embedded, declared = layout_definitions(source)
    args = [
        java, "-Xmx900m", "-XX:ActiveProcessorCount=2", "-Duser.language=en",
        "-Duser.country=US", "-Dfile.encoding=UTF-8", "-cp", jar, "flex2.tools.Compc",
        "-load-config=", f"-target-player={opts.player}",
        f"-external-library-path={player}", f"-library-path={tlf}",
        "-theme=", "-compiler.fonts.local-fonts-snapshot=",
    ]
    if opts.late_binding:
        args.append("-compiler.strict=false")
    args.extend(f"-external-library-path+={p.resolve()}" for p in opts.external_swc)
    assets = {}
    with tempfile.TemporaryDirectory(prefix="compc-") as work:
        flags = []
        dependency = opts.source_path.resolve() if opts.source_path else None
        index_local = bool(case_sensitive or opts.flex_sdk or dependency == source
                           or (dependency and opts.check_all))
        if opts.flex_sdk:
            try:
                source, flags = flex_inputs(source, opts.flex_sdk.resolve(),
                                           opts.locale or "en_US", Path(work), assets)
            except (ValueError, OSError) as exc:
                parser.error(str(exc))
            # Keep SDK resource paths. Select the local roots after all
            # temporary source transformations have been applied.
            flags.remove(f"-source-path={source}")
        compiled = output
        if opts.link_avm2:
            source, sites = avm2_inputs(source, Path(work), opts.late_type, strict=not opts.late_binding,
                                        preserve=opts.preserve_method)
            compiled = Path(work) / "compiled.swc"
        include = str(source)
        if case_sensitive:
            try:
                roots, _ = indexed_sources(source, Path(work) / "indexed")
            except ValueError as exc:
                parser.error(str(exc))
            include = ",".join(map(str, roots))
            print(f"Indexed {len(roots)} case-preserving source roots")
        if index_local:
            args.append("-source-path=" + include)
        args.extend(flags)
        if dependency and dependency != opts.source.resolve():
            op = "+=" if index_local else "="
            args.append(f"-source-path{op}{dependency}")
        args.extend([f"-include-sources={include}", f"-output={compiled}"])
        output.parent.mkdir(parents=True, exist_ok=True)
        status = subprocess.run(args).returncode
        if not status and opts.link_avm2:
            link_avm2(compiled, output, Path(work), sites, opts.link_avm2, opts.original_swf,
                      opts.preserve_method)
    if status:
        return status
    with zipfile.ZipFile(output) as package:
        corrupt = package.testzip()
        if corrupt is not None:
            sys.exit(f"SWC CRC failed for {corrupt}")
        package.getinfo("library.swf")
        try:
            check_assets(package, assets)
        except ValueError as exc:
            sys.exit(str(exc))
        root = ET.fromstring(package.read("catalog.xml"))
        definitions = {node.attrib["id"] for node in root.iter()
                       if node.tag.split("}")[-1] == "def"}
        dependencies = {node.attrib["id"] for node in root.iter()
                        if node.tag.split("}")[-1] == "dep"}
    missing_deps = set(opts.require_dep) - dependencies
    if missing_deps:
        sys.exit(f"missing SWC dependencies {sorted(missing_deps)}")
    if not definitions:
        sys.exit("empty SWC catalog")
    # An external SWC can silently suppress a local class with the same
    # QName. Require each local public class to remain in the output.
    expected = declared if (opts.check_all or case_sensitive or opts.link_avm2
                            or opts.external_swc or opts.late_binding or opts.airglobal) else set()
    missing = (expected | embedded | set(opts.require_def)) - definitions
    if missing:
        sys.exit(f"missing SWC definitions {sorted(missing)}")
    print(f"{len(definitions)} catalog definitions, {len(assets)} resources verified, CRC OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())

"""Compile all exported AS3 with Animate Compc and verify the resulting SWC."""

import argparse
from pathlib import Path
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


def flex_inputs(source, sdk, locale, work):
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
            if not (source / relative).is_file():
                icons[relative] = unique_asset(projects, "src", relative)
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
            shutil.copyfile(unique_asset(projects, "bundles", relative), resources / relative.name)
        options.append(f"-source-path+={resources}")
    print(f"Flex {locale}: {len(icons)} SDK icons, {len(embedded)} embedded bundles, "
          f"{len(bundles - embedded)} SDK bundles")
    return source, options


def layout_definitions(source):
    """Verify case-sensitive symbols even when the host merged their paths."""
    symbols = {}
    required = set()
    embedded = set()
    package = re.compile(r"^package(?:[ \t]+([\w$.]+))?\s*\{", re.M)
    declaration = re.compile(
        r"^[ \t]*public\s+(?:(?:dynamic|final)\s+)*(?:class|interface)\s+([\w$]+)(?=[\s{])",
        re.M)
    for path in source.rglob("*.as"):
        text = path.read_text(encoding="utf-8-sig")
        pkg = package.search(text)
        if not pkg:
            continue
        cls = declaration.search(text, pkg.end())
        if not cls:
            continue
        name = cls[1]
        namespace = pkg[1] or ""
        symbol = f"{namespace}:{name}" if namespace else name
        disk = path.relative_to(source)
        directory = ".".join(disk.parts[:-1])
        if directory != namespace and directory.casefold() == namespace.casefold():
            required.add(symbol)
        key = symbol.casefold()
        previous = symbols.setdefault(key, symbol)
        if previous != symbol:
            required.update((previous, symbol))
        if text.startswith("// Original AVM2 QName: "):
            embedded.add(symbol)
    return required, embedded, set(symbols.values()) | required


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="root containing all exported .as files")
    parser.add_argument("output", type=Path, help="new SWC file")
    parser.add_argument("--animate", type=Path, required=True, help="Animate installation")
    parser.add_argument("--player", default="10.3", help="installed playerglobal version")
    parser.add_argument("--source-path", type=Path, help="optional dependency source tree")
    parser.add_argument("--external-swc", action="append", default=[], type=Path)
    parser.add_argument("--require-def", action="append", default=[], metavar="PACKAGE:CLASS",
                        help="check a case-sensitive catalog definition, repeatable")
    parser.add_argument("--flex-sdk", type=Path, help="Apache Flex SDK source checkout for bundles and icons")
    parser.add_argument("--locale", help="Flex resource locale (default en_US)")
    opts = parser.parse_args()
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
    args.extend(f"-external-library-path+={p.resolve()}" for p in opts.external_swc)
    with tempfile.TemporaryDirectory(prefix="compc-") as work:
        if opts.flex_sdk:
            try:
                source, flags = flex_inputs(source, opts.flex_sdk.resolve(),
                                           opts.locale or "en_US", Path(work))
            except (ValueError, OSError) as exc:
                parser.error(str(exc))
            # Compc checks package and filename against -source-path even
            # for explicitly included sources. Keep the dependency and
            # resource roots, but avoid indexing a case-folded tree twice.
            if case_sensitive:
                flags.remove(f"-source-path={source}")
            args.extend(flags)
        if opts.source_path:
            op = "+=" if opts.flex_sdk and any(s.startswith("-source-path") for s in flags) else "="
            args.append(f"-source-path{op}{opts.source_path.resolve()}")
        args.extend([f"-include-sources={source}", f"-output={output}"])
        output.parent.mkdir(parents=True, exist_ok=True)
        status = subprocess.run(args).returncode
    if status:
        return status
    with zipfile.ZipFile(output) as package:
        corrupt = package.testzip()
        if corrupt is not None:
            sys.exit(f"SWC CRC failed for {corrupt}")
        package.getinfo("library.swf")
        root = ET.fromstring(package.read("catalog.xml"))
        definitions = {node.attrib["id"] for node in root.iter()
                       if node.tag.split("}")[-1] == "def"}
    if not definitions:
        sys.exit("empty SWC catalog")
    # An external SWC can silently suppress a local class with the same
    # QName. Require each local public class to remain in the output.
    expected = declared if opts.external_swc else case_sensitive
    missing = (expected | embedded | set(opts.require_def)) - definitions
    if missing:
        sys.exit(f"missing SWC definitions {sorted(missing)}")
    print(f"{len(definitions)} catalog definitions, CRC OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())

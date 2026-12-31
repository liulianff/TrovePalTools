"""Compare the headless GPUI adapter with the matching SWFdec CLI checkout."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile
from zipfile import ZipFile

APP = Path(__file__).resolve().parents[1]
MOVIES = ("chat", "reticle", "modloader", "messagedialog", "credits", "atlas")


def project(path):
    with ZipFile(path) as archive:
        bad = archive.testzip()
        if bad:
            raise ValueError(f"{path}: bad CRC in {bad}")
        document = archive.read("DOMDocument.xml")
        epoch = re.search(rb'lastModified="(\d+)"', document)[1]
        hex_time = format(int(epoch), "08x").encode()
        files = {}
        for name in archive.namelist():
            value = archive.read(name)
            key = name.replace(" " + epoch.decode() + ".dat", " TIME.dat")
            if key in files:
                raise ValueError(f"{path}: duplicate {key}")
            if name.endswith(".xml"):
                value = value.replace(hex_time + b"-", b"EPOCH-")
                value = value.replace(b" " + epoch + b".dat", b" TIME.dat")
                for attr in (b"lastModified", b"sourceLastImported"):
                    field = attr + b'="' + epoch + b'"'
                    value = value.replace(field, attr + b'="TIME"')
            files[key] = value
        return files


def sources(folder):
    return {p.relative_to(folder): p.read_bytes() for p in folder.rglob("*.as")}


def compare(root, movie):
    actual = root / movie
    expected = root / "ref" / movie
    fla = movie + ".fla"
    contents = project(actual / fla)
    scripts = sources(actual)
    for left, right in [(contents, project(expected / fla)), (scripts, sources(expected))]:
        delta = sorted(k for k in left.keys() | right.keys() if left.get(k) != right.get(k))
        if delta:
            raise ValueError(f"{movie}: {delta}")
    print(f"{movie}: {len(contents)} FLA entries, {len(scripts)} scripts")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixtures", type=Path)
    parser.add_argument("cli", type=Path)
    args = parser.parse_args()
    ui = args.fixtures.resolve()
    cli = args.cli.resolve()
    (APP / "target").mkdir(exist_ok=True)
    output = Path(tempfile.mkdtemp(prefix="swf-test-", dir=APP / "target"))
    print(output, flush=True)
    subprocess.run(
        # AIR writeback fixtures share an application ID; avoid concurrent ADL instances.
        ["cargo", "test", "--locked", "-p", "trovepal-swf", "--",
         "--include-ignored", "--test-threads=1"],
        cwd=APP, env=dict(os.environ, SWF_OUT=str(output), SWF_FIXTURES=str(ui)), check=True,
    )
    for movie in MOVIES:
        args = [cli, "xfl", ui / (movie + ".swf"), output / "ref" / movie]
        if movie not in ("credits", "atlas"):
            args.extend(["--scripts", "--engine", "fd"])
        subprocess.run(args, check=True)
        compare(output, movie)


if __name__ == "__main__":
    main()

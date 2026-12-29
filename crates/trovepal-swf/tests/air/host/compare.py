"""Run matched, host-adapted copies only. Never run untrusted mod files here."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


def prepare(root, source, air):
    animate = Path(os.environ["SWF_ANIMATE"])
    jar = animate / "Common/Configuration/ActionScript 3.0/bin/mxmlc.jar"
    shutil.copyfile(Path(os.environ["SWF_FIXTURES"]) / "uixbshared.swf",
                    root / "SharedLibraryController")
    (root / "app.xml").write_text(
        '<application xmlns="http://ns.adobe.com/air/application/3.2">'
        '<id>local.trovepal.ui</id><filename>Host</filename>'
        '<versionNumber>1.0</versionNumber><initialWindow>'
        '<content>Host.swf</content><visible>false</visible></initialWindow></application>')
    subprocess.run([
        animate / "jre/bin/java.exe", "-cp", jar, "flex2.tools.Mxmlc",
        "-load-config=", "-target-player=11.2", "-theme=", "-compiler.fonts.local-fonts-snapshot=",
        "-external-library-path=" + str(air / "frameworks/libs/air/airglobal.swc"),
        "-include-libraries=" + os.environ["SWF_SHARED_SWC"],
        "-source-path=" + str(source), "-output=" + str(root / "Host.swf"),
        source / "Host.as"], check=True, timeout=90)


def execute(root, movie, air):
    shutil.copyfile(movie, root / "movie.swf")
    result = root / "result.txt"
    result.write_bytes(b"")
    proc = subprocess.run([air / "bin/adl.exe", "-nodebug", "app.xml"],
                          cwd=root, capture_output=True, timeout=30, check=True)
    movie.with_suffix(".log").write_bytes(proc.stdout + proc.stderr)
    return json.loads(result.read_bytes())


def compare(root):
    air = Path(os.environ["SWF_AIR_SDK"])
    source = Path(__file__).resolve().parent
    cases = json.loads((source / "fixtures.json").read_bytes())
    prepare(root, source, air)
    failures = []
    for name, case in cases.items():
        (root / "class.txt").write_text(case["class"])
        (root / "bindings.json").write_text(json.dumps(case["bindings"]))
        before, after = [execute(root, root / name / movie, air)
                         for movie in ("before.swf", "after.swf")]
        (root / name / "pair.json").write_text(
            json.dumps([before, after], indent=2, sort_keys=True))
        if not (before.get("rootType") and before.get("children", 0) > 0
                and before.get("clipType", "").replace("::", ".") == case["class"]
                and before.get("added") == 1 and before.get("alpha") == 1
                and before["errors"] == [] and after == dict(before, alpha=0.5)):
            failures.append(name)
        print(name, before.get("rootType"), before.get("errors"), flush=True)
    if failures:
        raise AssertionError(failures)


if __name__ == "__main__":
    compare(Path(sys.argv[1]).resolve())

"""Load the complete, trusted FFDec test movies with AIR, without modifying their ABCs."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def compare(original, rebuilt, before, after):
    animate = Path(os.environ["SWF_ANIMATE"])
    air = Path(os.environ["SWF_AIR_SDK"])
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        source = root / "src"
        source.mkdir()
        shutil.copyfile(Path(__file__).with_name("Runner.as"), source / "Runner.as")
        (root / "app.xml").write_text(
            '<application xmlns="http://ns.adobe.com/air/application/3.2">'
            '<id>local.trovepal.rebuild</id><filename>Runner</filename>'
            '<versionNumber>1.0</versionNumber><initialWindow>'
            '<content>Runner.swf</content><visible>false</visible></initialWindow></application>')
        jar = animate / "Common/Configuration/ActionScript 3.0/bin/mxmlc.jar"
        subprocess.run([animate / "jre/bin/java.exe", "-cp", jar, "flex2.tools.Mxmlc",
                        "-load-config=", "-target-player=11.2", "-theme=",
                        "-compiler.fonts.local-fonts-snapshot=",
                        "-external-library-path=" + str(air / "frameworks/libs/air/airglobal.swc"),
                        "-source-path=" + str(source), "-output=" + str(root / "Runner.swf"),
                        source / "Runner.as"], check=True, timeout=90)
        for path, expected in [(original, before), (rebuilt, after)]:
            shutil.copyfile(path, root / "movie.swf")
            result = root / "result.txt"
            result.write_bytes(b"")
            proc = subprocess.run([air / "bin/adl.exe", "-nodebug", "app.xml"],
                                  cwd=root, check=True, capture_output=True, timeout=20)
            value = result.read_text(encoding="utf-8")
            if value != expected:
                raise AssertionError((path, value, expected))
            if Path(original).name == "scenes.swf" and b"scene 1 - frame 1" not in proc.stderr + proc.stdout:
                raise AssertionError("missing original first-frame registration")


if __name__ == "__main__":
    compare(*sys.argv[1:])

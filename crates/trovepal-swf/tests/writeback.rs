//! End-to-end write-back against unmodified FFDec 26.5 fixtures.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
use swfdec_abc::{parse::record_offsets, Abc};
use swfdec_core::swf::Swf;
use trovepal_swf::{Document, Engine, Output};

fn fixture(relative: &str) -> PathBuf {
    PathBuf::from(env::var_os("SWFDEC_TESTDATA").unwrap()).join(relative)
}

fn check(original: &[u8], rebuilt: &[u8], tag: usize) {
    let a = Swf::parse(original).unwrap();
    let b = Swf::parse(rebuilt).unwrap();
    assert_eq!(a.timeline.tags.len(), b.timeline.tags.len());
    assert_eq!(a.header.compression, b.header.compression);
    let x = &a.timeline.tags[tag];
    let y = &b.timeline.tags[tag];
    let start = a.movie_header_raw.len() + x.offset;
    let end_a = start + x.header_len() + x.body.len();
    let end_b = start + y.header_len() + y.body.len();
    assert_eq!(&a.original_body[..start], &b.original_body[..start]);
    assert_eq!(&a.original_body[end_a..], &b.original_body[end_b..]);
    let off = if x.code == 72 {
        0
    } else {
        5 + x.body[4..].iter().position(|v| *v == 0).unwrap()
    };
    assert_eq!(&x.body[..off], &y.body[..off]);
    let src = &x.body[off..];
    let dest = &y.body[off..];
    let p = Abc::parse(src).unwrap();
    let q = Abc::parse(dest).unwrap();
    assert_eq!(p.instances, q.instances);
    assert_eq!(p.methods, q.methods);
    assert_eq!(p.scripts, q.scripts);
    assert_eq!(p.classes, q.classes);
    assert!(q.pool.strings.starts_with(&p.pool.strings));
    let (_, m) = record_offsets(src).unwrap();
    let (_, n) = record_offsets(dest).unwrap();
    assert_eq!(m.len(), n.len());
    assert_eq!(
        (0..m.len() - 1)
            .filter(|&i| src[m[i]..m[i + 1]] != dest[n[i]..n[i + 1]])
            .count(),
        1
    );
}

#[test]
#[ignore = "requires SWFDEC_TESTDATA, SWF_ANIMATE and Python"]
fn edits_only_the_selected_duplicate() {
    let input = fs::read(fixture("components/all-ui/bin/haes2x0luj.swf")).unwrap();
    let doc = Document::open("Both.swf".into(), input.clone(), Engine::Fd).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = doc.export(tmp.path(), Output::ByDoAbc, None).unwrap();
    let prior = root.join("rebuilt.swf");
    fs::write(&prior, b"existing").unwrap();
    for tag in [52, 65] {
        let file = root.join(format!(
            "doabc/{tag:06}/src/fl/livepreview/LivePreviewParent.as"
        ));
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            text.replace(
                "var width:Number = param1;",
                "var width:Number = param1 + 2;",
            ),
        )
        .unwrap();
        let path = doc.write_back(&file, None).unwrap();
        check(&input, &fs::read(path).unwrap(), tag);
        assert_eq!(fs::read(&prior).unwrap(), b"existing");
    }
    let both = doc.write_back(&root.join("doabc.json"), None).unwrap();
    let before = Swf::parse(&input).unwrap();
    let after = Swf::parse(&fs::read(both).unwrap()).unwrap();
    let changed: Vec<_> = before
        .timeline
        .tags
        .iter()
        .zip(&after.timeline.tags)
        .enumerate()
        .filter_map(|(i, (a, b))| (a.body != b.body).then_some(i))
        .collect();
    assert_eq!(changed, [52, 65]);
}

#[test]
#[ignore = "runs trusted FFDec fixtures in AIR; requires SWF_AIR_SDK, SWFDEC_TESTDATA and SWF_ANIMATE"]
fn timeline_and_event_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    for (path, tag, class, old, new, before, after) in [
        (
            "debug_game/as3_scoring.swf",
            44,
            "as3_scoring_fla/MainTimeline",
            "score += 5;",
            "score += 9;",
            "1|9|1|8|16|0",
            "1|9|1|12|24|0",
        ),
        (
            "scenes/scenes.swf",
            8,
            "Main",
            "super();",
            "super(); this.alpha = 0.5;",
            "1|1|40",
            "0.5|1|40",
        ),
        (
            "morphshape/morphshape.swf",
            7,
            "MainClass",
            "super();",
            "super(); this.alpha = 0.5;",
            "1|1|10",
            "0.5|1|10",
        ),
        (
            "flexedit/Main.swf",
            4,
            "pkg/MyClass",
            "return this.val;",
            "return this.val + 17;",
            "1|1|1|Hello myclass: 5 char:A",
            "1|1|1|Hello myclass: 22 char:A",
        ),
    ] {
        let input = fixture(path);
        let raw = fs::read(&input).unwrap();
        let doc = Document::open("test.swf".into(), raw.clone(), Engine::Fd).unwrap();
        let root = doc.export(tmp.path(), Output::ByDoAbc, None).unwrap();
        let file = root.join(format!("doabc/{tag:06}/src/{class}.as"));
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            text.replace("public class", "public final class")
                .replace("public dynamic class", "public class"),
        )
        .unwrap();
        assert!(doc.write_back(&file, None).is_err());
        assert!(!root.join("rebuilt.swf").exists());
        fs::write(&file, text.replace(old, new)).unwrap();
        let result = doc.write_back(&file, None).unwrap();
        check(&raw, &fs::read(&result).unwrap(), tag);
        let status = Command::new(env::var_os("SWF_PYTHON").unwrap_or_else(|| "python".into()))
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/air/verify.py"))
            .arg(input)
            .arg(result)
            .arg(before)
            .arg(after)
            .status()
            .unwrap();
        assert!(status.success(), "{path}");
    }
}

#[test]
#[ignore = "requires SWFDEC_TESTDATA, SWF_ANIMATE, SWF_AIR_SDK and Python"]
fn nested_capture_and_cross_class_edits() {
    let input = fixture("flexedit/Main.swf");
    let raw = fs::read(&input).unwrap();
    let doc = Document::open("test.swf".into(), raw, Engine::Fd).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = doc.export(tmp.path(), Output::ByDoAbc, None).unwrap();
    let dir = root.join("doabc/000004/src/pkg");
    let edit = |name: &str, from: &str, to: &str| {
        let file = dir.join(name);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(from));
        fs::write(file, text.replace(from, to)).unwrap();
    };
    edit(
        "MyClass.as",
        "return this.val;",
        r#"var a:int = this.val;
         var fun:Function = function(n:int = 3):Function {
            var z:int = n * 2;
            return function():int { return a + z; };
         };
         return bump(fun()());"#,
    );
    edit(
        "ParentClass.as",
        "      public function ParentClass()",
        r#"      public var extra:int;
      public function bump(n:int) : int
      {
         extra = n + 8;
         return extra;
      }
      public function ParentClass()"#,
    );
    let file = dir.join("ParentParentClass.as");
    let mut text = fs::read_to_string(&file).unwrap();
    text.replace_range(
        text.find("      public function setOther").unwrap()
            ..text.find("      public function getAChar").unwrap(),
        "",
    );
    fs::write(file, text).unwrap();
    let result = doc.write_back(&root.join("doabc.json"), None).unwrap();
    let reopened =
        Document::open("new.swf".into(), fs::read(&result).unwrap(), Engine::Fd).unwrap();
    let check = reopened
        .export(tmp.path(), Output::ByDoAbc, None)
        .unwrap()
        .join("doabc/000004/src/pkg");
    assert!(!fs::read_to_string(check.join("ParentParentClass.as"))
        .unwrap()
        .contains("function setOther"));
    assert!(fs::read_to_string(check.join("ParentClass.as"))
        .unwrap()
        .contains("function bump"));
    assert!(
        Command::new(env::var_os("SWF_PYTHON").unwrap_or_else(|| "python".into()))
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/air/verify.py"))
            .arg(input)
            .arg(result)
            .args([
                "1|1|1|Hello myclass: 5 char:A",
                "1|1|1|Hello myclass: 19 char:A"
            ])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
#[ignore = "requires trusted FFDec fixtures, Animate and AIR"]
fn initialized_fields_and_inherited_override_round_trip() {
    let input = fixture("flexedit/Main.swf");
    let tmp = tempfile::tempdir().unwrap();
    let open = |path: &Path| {
        Document::open("test.swf".into(), fs::read(path).unwrap(), Engine::Fd).unwrap()
    };
    let doc = open(&input);
    let root = doc.export(tmp.path(), Output::ByDoAbc, None).unwrap();
    let relative = "doabc/000004/src/pkg/ParentClass.as";
    let original = fs::read_to_string(root.join(relative)).unwrap();
    let edited = original
        .replace(
            "      public function ParentClass()",
            r#"      public static var factor:int = int("3");
      public var extra:int = factor * 2;
      override public function getAChar() : String
      {
         return super.getAChar() + extra;
      }
      public function ParentClass()"#,
        )
        .replace("super();", "super(); this.extra += 4;");
    fs::write(root.join(relative), edited).unwrap();
    let added = doc.write_back(&root.join("doabc.json"), None).unwrap();
    let saved = open(&added);
    let next = saved.export(tmp.path(), Output::ByDoAbc, None).unwrap();
    let text = fs::read_to_string(next.join(relative)).unwrap();
    assert!(text.contains("override public function getAChar"));
    assert!(text.contains("var factor:int"));
    fs::write(next.join(relative), original).unwrap();
    let removed = saved.write_back(&next.join(relative), None).unwrap();
    let check = open(&removed)
        .export(tmp.path(), Output::ByDoAbc, None)
        .unwrap();
    let after = fs::read_to_string(check.join(relative)).unwrap();
    assert!(!after.contains("factor") && !after.contains("extra") && !after.contains("getAChar"));
    for (path, expected) in [(added, "A10"), (removed, "A")] {
        assert!(
            Command::new(env::var_os("SWF_PYTHON").unwrap_or_else(|| "python".into()))
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/air/verify.py"))
                .arg(&input)
                .arg(path)
                .arg("1|1|1|Hello myclass: 5 char:A")
                .arg(format!("1|1|1|Hello myclass: 5 char:{expected}"))
                .status()
                .unwrap()
                .success()
        );
    }
}

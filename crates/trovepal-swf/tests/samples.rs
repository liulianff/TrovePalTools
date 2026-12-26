use std::{env, fs, path::PathBuf};
use trovepal_swf::{Document, Engine, Output};
#[test]
#[ignore = "needs Trove SWF fixtures and fresh output folder"]
fn samples() {
    let ui = PathBuf::from(env::var_os("SWF_FIXTURES").unwrap());
    let out = PathBuf::from(env::var_os("SWF_OUT").unwrap());
    for name in [
        "reticle",
        "chat",
        "modloader",
        "messagedialog",
        "credits",
        "atlas",
    ] {
        let filename = format!("{name}.swf");
        let mut doc = Document::open(
            filename.clone(),
            fs::read(ui.join(&filename)).unwrap(),
            Engine::Fd,
        )
        .unwrap();
        if name == "chat" {
            assert_eq!(doc.files.len(), 133)
        }
        let include = !matches!(name, "credits" | "atlas");
        let dir = doc.export(&out, Output::Fla(include), None).unwrap();
        assert!(dir.join(format!("{name}.fla")).is_file());
        if include {
            let first = &doc.files[0];
            let preview = doc.preview(first).unwrap();
            let one = doc.export(&out, Output::Source, Some(first)).unwrap();
            for d in [one, dir] {
                assert_eq!(
                    preview.text,
                    fs::read_to_string(d.join(&first.path)).unwrap()
                )
            }
        }
        if name == "reticle" {
            doc.index(Engine::Legacy);
            let x = doc.export(&out, Output::Xfl(true), None).unwrap();
            assert!(x.join("reticle.xfl").is_file());
            assert!(x.join("DOMDocument.xml").is_file());
            let all = doc.export(&out, Output::All, None).unwrap();
            for file in &doc.files {
                assert_eq!(
                    fs::read(x.join(&file.path)).unwrap(),
                    fs::read(all.join(&file.path)).unwrap()
                )
            }
        }
    }
}

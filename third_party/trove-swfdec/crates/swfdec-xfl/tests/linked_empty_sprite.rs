use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use swfdec_core::tags::code;
use swfdec_core::Swf;
use swfdec_xfl::{export, ExportOptions};

fn tag(dst: &mut Vec<u8>, code: u16, body: &[u8]) {
    assert!(body.len() < 63);
    dst.extend(((code << 6) | body.len() as u16).to_le_bytes());
    dst.extend(body);
}

fn linked_empty_sprites() -> Swf {
    // Minimal FWS with three empty, unplaced sprites, one per linkage case.
    let mut swf = b"FWS\x0a\0\0\0\0\x08\0\0\x18\x01\0".to_vec();
    for id in 1..=3 {
        tag(&mut swf, code::DEFINE_SPRITE, &[id, 0, 1, 0, 64, 0, 0, 0]);
    }
    tag(
        &mut swf,
        code::SYMBOL_CLASS,
        b"\x01\0\x01\0example.Linked\0",
    );
    tag(&mut swf, code::EXPORT_ASSETS, b"\x01\0\x02\0legacyAsset\0");
    tag(&mut swf, code::SHOW_FRAME, &[]);
    tag(&mut swf, code::END, &[]);
    let size = (swf.len() as u32).to_le_bytes();
    swf[4..8].copy_from_slice(&size);
    Swf::parse(&swf).unwrap()
}

#[test]
fn empty_linked_sprites_keep_their_library_entry_and_linkage() {
    let swf = linked_empty_sprites();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("swfdec-xfl-linkage-{}-{nonce}", std::process::id()));
    let out = root.join("fixture");
    export(
        &swf,
        &out,
        &ExportOptions {
            xfl_dir: true,
            swf_name: "fixture".into(),
            scripts: false,
            as3_engine: None,
        },
    )
    .unwrap();

    let doc = fs::read_to_string(out.join("DOMDocument.xml")).unwrap();
    for (id, linkage) in [
        (1, "linkageClassName=\"example.Linked\""),
        (2, "linkageIdentifier=\"legacyAsset\""),
    ] {
        let name = format!("Symbol {id}.xml");
        assert!(
            doc.contains(&format!("href=\"{name}\"")),
            "missing Include for {name}"
        );
        let item = fs::read_to_string(out.join("LIBRARY").join(name)).unwrap();
        assert!(item.contains(linkage));
        assert!(item.contains("linkageExportForAS=\"true\""));
        assert!(item.contains("<DOMFrame "));
    }
    assert!(!doc.contains("href=\"Symbol 3.xml\""));
    assert!(!out.join("LIBRARY").join("Symbol 3.xml").exists());
    fs::remove_dir_all(root).unwrap();
}

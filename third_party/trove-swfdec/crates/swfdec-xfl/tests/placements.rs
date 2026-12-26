use std::fs;
use swfdec_core::{images, tags::code, Swf};
use swfdec_xfl::{export, ExportOptions};

fn tag(dst: &mut Vec<u8>, code: u16, body: &[u8]) {
    assert!(body.len() < 63);
    dst.extend(((code << 6) | body.len() as u16).to_le_bytes());
    dst.extend(body);
}

fn movie(placement: &[u8]) -> Swf {
    let mut bytes = b"FWS\x0a\0\0\0\0\x08\0\0\x18\x01\0".to_vec();
    let image = image::RgbaImage::from_pixel(1, 1, image::Rgba([100, 0, 0, 255]));
    let bitmap = images::encode_lossless_body(7, &image, true).unwrap();
    tag(&mut bytes, code::DEFINE_BITS_LOSSLESS2, &bitmap);
    let mut sprite = vec![1, 0, 1, 0];
    tag(&mut sprite, code::PLACE_OBJECT3, placement);
    tag(&mut sprite, code::SHOW_FRAME, &[]);
    tag(&mut sprite, code::END, &[]);
    tag(&mut bytes, code::DEFINE_SPRITE, &sprite);
    tag(
        &mut bytes,
        code::SYMBOL_CLASS,
        b"\x01\0\x01\0example.Parent\0",
    );
    tag(
        &mut bytes,
        code::PLACE_OBJECT3,
        b"\0\x08\x01\0example.Parent\0",
    );
    tag(&mut bytes, code::SHOW_FRAME, &[]);
    tag(&mut bytes, code::END, &[]);
    let size = bytes.len() as u32;
    bytes[4..8].copy_from_slice(&size.to_le_bytes());
    Swf::parse(&bytes).unwrap()
}

#[test]
fn links_named_sprite_and_nested_bitmap_using_the_same_dictionary() {
    let swf = movie(b"\x22\x10\x01\0\x07\0tile\0");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("fixture");
    let opts = ExportOptions {
        xfl_dir: true,
        ..Default::default()
    };
    let summary = export(&swf, &root, &opts).unwrap();
    assert_eq!(summary.bitmaps, 1);
    let doc = fs::read_to_string(root.join("DOMDocument.xml")).unwrap();
    assert!(doc.contains("libraryItemName=\"Symbol 1\""));
    let sprite = fs::read_to_string(root.join("LIBRARY/Symbol 1.xml")).unwrap();
    let include = doc.split("href=\"Symbol 1.xml\"").nth(1).unwrap();
    let item_id = include.split("itemID=\"").nth(1).unwrap().split('"').next().unwrap();
    assert!(sprite.contains(&format!("itemID=\"{item_id}\"")));
    assert!(sprite.contains("<DOMBitmapInstance "));
    assert!(sprite.contains("libraryItemName=\"Bitmap 7.png\""));
    assert!(sprite.contains("name=\"tile\""));
    assert!(root.join("LIBRARY/Bitmap 7.png").is_file());
}

#[test]
fn malformed_placement_is_reported_before_writing_the_project() {
    let swf = movie(&[0x02, 0x10, 1, 0, 7]);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("broken");
    let error = export(&swf, &root, &ExportOptions::default()).unwrap_err();
    assert!(error.to_string().contains("PlaceObject3"));
    assert!(!root.exists());
}

#[test]
fn move_with_character_inherits_name_and_can_restore_visibility() {
    let mut swf = movie(b"\x02\x10\x01\0\x07\0");
    let mut tags = Vec::new();
    tag(&mut tags, code::PLACE_OBJECT3, b"\x22\x20\x01\0\x01\0tile\0\0");
    tag(&mut tags, code::SHOW_FRAME, &[]);
    tag(&mut tags, code::PLACE_OBJECT3, &[3, 0x20, 1, 0, 7, 0, 1]);
    tag(&mut tags, code::SHOW_FRAME, &[]);
    tag(&mut tags, code::END, &[]);
    swf.timeline.tags.truncate(3);
    swf.timeline.tags.extend(swfdec_core::tags::Timeline::parse(&tags).tags);
    swf.frame_count = 2;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("fixture");
    let opts = ExportOptions { xfl_dir: true, ..Default::default() };
    export(&swf, &root, &opts).unwrap();
    let doc = fs::read_to_string(root.join("DOMDocument.xml")).unwrap();
    assert_eq!(doc.matches("name=\"tile\"").count(), 2);
    assert_eq!(doc.matches("isVisible=\"false\"").count(), 1);
    assert!(doc.contains("libraryItemName=\"Bitmap 7.png\""));
}

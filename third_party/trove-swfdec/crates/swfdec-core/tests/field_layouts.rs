use swfdec_core::fonts::decode_font_tag;
use swfdec_core::placeobject::{decode_place_tag, decode_place_tag_with_dictionary};
use swfdec_core::shapes::decode_shape_tag;
use swfdec_core::tags::{code, find_by_path, find_by_path_mut};
use swfdec_core::Swf;

fn movie(tags: &[u8]) -> Swf {
    let mut bytes = b"FWS\x0a\0\0\0\0\x08\0\0\x18\x01\0".to_vec();
    bytes.extend(tags);
    let size = bytes.len() as u32;
    bytes[4..8].copy_from_slice(&size.to_le_bytes());
    Swf::parse(&bytes).unwrap()
}

fn short_tag(code: u16, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() < 63);
    let mut tag = ((code << 6) | payload.len() as u16).to_le_bytes().to_vec();
    tag.extend(payload);
    tag
}

#[test]
fn edited_tag_recomputes_lengths_and_header_widths_at_every_level() {
    let mut tags = short_tag(code::FRAME_LABEL, b"A\0");
    for id in [2, 1] {
        tags.extend([0, 0]);
        let mut payload = vec![id, 0, 1, 0];
        payload.extend(tags);
        tags = short_tag(code::DEFINE_SPRITE, &payload);
    }
    tags.extend([0, 0]);
    for size in [7, 62, 63, 70] {
        let mut swf = movie(&tags);
        let mut label = vec![b'L'; size];
        *label.last_mut().unwrap() = 0;
        find_by_path_mut(&mut swf.timeline, "0/0/0")
            .unwrap()
            .edited_body = Some(label.clone());
        let bytes = swf.save(swf.header.compression).unwrap();
        let saved = Swf::parse(&bytes).unwrap();
        assert!(saved.warnings.is_empty());
        assert_eq!(find_by_path(&saved.timeline, "0/0/0").unwrap().body, label);
        let mut len = size;
        for path in ["0/0/0", "0/0", "0"] {
            let tag = find_by_path(&saved.timeline, path).unwrap();
            assert_eq!(tag.long_header, len >= 63);
            assert_eq!(tag.body.len(), len);
            len += tag.header_len() + 4 + 2;
        }
    }
}

#[test]
fn truncated_sprite_keeps_its_declared_length_unless_replaced() {
    let mut tags = short_tag(code::DEFINE_SPRITE, &[1, 0, 1, 0, 0, 0]);
    tags.pop();
    let mut swf = movie(&tags);
    assert_eq!(swf.timeline.tags[0].declared_len, Some(6));
    assert_eq!(swf.serialize_body(), swf.original_body);
    swf.timeline.tags[0].edited_body = Some(vec![1, 0, 1, 0, 64, 0, 0, 0]);
    let bytes = swf.save(swf.header.compression).unwrap();
    let saved = Swf::parse(&bytes).unwrap();
    assert_eq!(saved.timeline.tags[0].declared_len, None);
    assert_eq!(saved.timeline.tags[0].body.len(), 8);
}

#[test]
fn clip_actions_have_an_aggregate_mask_and_independent_record_sizes() {
    let mut tag = vec![0x80, 4, 0, 0, 0]; // PlaceObject2 depth + reserved
    tag.extend([0x80, 0, 2, 0]); // aggregate KeyUp and KeyPress
    tag.extend([0x80, 0, 0, 0, 1, 0, 0, 0, 0]);
    tag.extend([0, 0, 2, 0, 3, 0, 0, 0, 65, 4, 0]);
    tag.extend([0; 4]);
    let po = decode_place_tag(code::PLACE_OBJECT2, &tag, 6).unwrap();
    assert_eq!(po.clip_actions.len(), 2);
    assert_eq!(po.clip_actions[0].event_flags, 1);
    assert_eq!(po.clip_actions[1].key_code, Some(65));
    assert_eq!(po.clip_actions[1].actions, [4, 0]);
    tag[22] = 0;
    assert!(decode_place_tag(code::PLACE_OBJECT2, &tag, 6).is_err());
    tag[22] = 10;
    assert!(decode_place_tag(code::PLACE_OBJECT2, &tag, 6).is_err());

    let short = [0x80, 1, 0, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0];
    let po = decode_place_tag(code::PLACE_OBJECT2, &short, 5).unwrap();
    assert_eq!(po.clip_actions[0].actions, [0]);
}

#[test]
fn image_layout_uses_dictionary_when_both_variants_decode() {
    // A C string followed by ID 16 and an identity matrix.
    let body = [0x06, 0x10, 1, 0, 65, 0, 0x10, 0, 0];
    let implicit =
        decode_place_tag_with_dictionary(code::PLACE_OBJECT3, &body, 10, |id| id == 16).unwrap();
    assert_eq!(implicit.class_name.as_deref(), Some("A"));
    assert_eq!(implicit.character_id, Some(16));
    let no_class = [0x06, 0x10, 1, 0, 65, 0, 0];
    let po = decode_place_tag_with_dictionary(code::PLACE_OBJECT3, &no_class, 10, |id| id == 65)
        .unwrap();
    assert_eq!(po.character_id, Some(65));
    assert!(po.class_name.is_none());
    assert!(po.matrix.is_some());
    assert!(
        decode_place_tag_with_dictionary(code::PLACE_OBJECT3, &no_class, 10, |_| false).is_err()
    );

    // A name with embedded binary data from the alternate layout can also
    // parse as an implicit class and ID. Only one ID exists in this movie.
    let named = [0x22, 0x10, 1, 0, 65, 0, b'a', b'b', b'c', 0];
    let po =
        decode_place_tag_with_dictionary(code::PLACE_OBJECT3, &named, 10, |id| id == 65).unwrap();
    assert_eq!(po.character_id, Some(65));
    assert_eq!(po.name.as_deref(), Some("abc"));
}

#[test]
fn font3_kerning_obeys_wide_codes_independently_of_scale() {
    for wide in [false, true] {
        let mut body = vec![1, 0, if wide { 0x84 } else { 0x80 }, 0, 0, 0, 0];
        body.extend([0; 6]); // ascent, descent, leading
        body.extend([1, 0]); // one kerning pair
        if wide {
            body.extend([65, 0, 66, 0]);
        } else {
            body.extend([65, 66]);
        }
        body.extend((-17i16).to_le_bytes());
        let font = decode_font_tag(code::DEFINE_FONT3, &body, 10).unwrap();
        assert!(font.scale_20);
        assert_eq!(font.kerning, [(65, 66, -17)]);
    }
}

#[test]
fn shape4_stroke_fill_does_not_consume_an_extra_rgba() {
    let body = [
        1, 0, 0, 0, 0, // ID, two empty bounds and flags
        0, 1, 20, 0, 8, 0, // no fills, one LINESTYLE2 with HasFill
        0, 10, 20, 30, 255, // solid RGBA
        1, 0, // 0 fill bits, 1 line bit, EndShapeRecord
    ];
    let shape = decode_shape_tag(code::DEFINE_SHAPE4, &body).unwrap().shape;
    let stroke = shape.line_styles[0].line_style2.as_ref().unwrap();
    assert_eq!(stroke.fill.as_ref().unwrap().color.g, 20);
}

//! Builds the FFDec-style categorized tag tree:
//! 文件头信息 / 图形 / 精灵 / 文本 / 图像 / 字体 / 帧 / 声音 / 视频 / 其他 / 脚本.
//!
//! Tree item ids are prefixed so the workspace observer can interpret a
//! selection without a lookup table:
//! - `t:{tag path}`       — a real tag (detail pane resolves it)
//! - `m:{tag path}:{body}` — an ABC method body (p-code tab jumps there)
//! - `hdr`                — the synthetic file-header entry

use std::collections::HashMap;

use gpui_kit::{SharedString, component::tree::TreeItem};
use swfdec_core::tags::code;
use swfdec_core::{Swf, Tag, Timeline};

use crate::scripts::ScriptClass;

pub const SCRIPT_CATEGORY: &str = "cat:脚本";
pub const AS3_BRANCH: &str = "as3-sources";

const MAX_LEAVES: usize = 12000;

/// A flat leaf waiting to be placed in its category folder.
struct Leaf {
    id: String,
    label: String,
}

fn tag_label(tag: &Tag, version: u8) -> String {
    let name = swfdec_core::tags::tag_name(tag.code).unwrap_or("Unknown");
    match tag.code {
        code::DEFINE_SPRITE => {
            let frames = tag
                .sprite
                .as_ref()
                .map(|t| t.tags.iter().filter(|t| t.code == code::SHOW_FRAME).count())
                .unwrap_or(0);
            match tag.char_id() {
                Some(id) => format!("{name} ({id}) · {frames} 帧"),
                None => format!("{name} · {frames} 帧"),
            }
        }
        code::PLACE_OBJECT | code::PLACE_OBJECT2 | code::PLACE_OBJECT3 | code::PLACE_OBJECT4 => {
            match swfdec_core::placeobject::decode_place_tag(tag.code, &tag.body, version) {
                Ok(po) => {
                    let mut label = format!("{name} @{}", po.depth);
                    if let Some(id) = po.character_id {
                        label.push_str(&format!(" → char {id}"));
                    }
                    if let Some(n) = &po.name {
                        label.push_str(&format!(" “{n}”"));
                    }
                    label
                }
                Err(_) => name.to_string(),
            }
        }
        code::FRAME_LABEL => {
            let label = frame_label_text(&tag.body);
            format!("FrameLabel “{label}”")
        }
        code::SYMBOL_CLASS => format!("{name} ×{}", symbol_class_count(&tag.body)),
        _ => match tag.char_id() {
            Some(id) => format!("{name} ({id})"),
            None => name.to_string(),
        },
    }
}

fn frame_label_text(body: &[u8]) -> String {
    let end = body.iter().position(|b| *b == 0).unwrap_or(body.len());
    String::from_utf8_lossy(&body[..end]).into_owned()
}

fn symbol_class_count(body: &[u8]) -> usize {
    if body.len() >= 2 {
        u16::from_le_bytes([body[0], body[1]]) as usize
    } else {
        0
    }
}

fn categorize(code: u16) -> Option<&'static str> {
    Some(match code {
        code::DEFINE_SHAPE | code::DEFINE_SHAPE2 | code::DEFINE_SHAPE3 | code::DEFINE_SHAPE4
        | code::DEFINE_MORPH_SHAPE | code::DEFINE_MORPH_SHAPE2 => "图形",
        code::DEFINE_SPRITE => "精灵",
        code::DEFINE_TEXT | code::DEFINE_TEXT2 | code::DEFINE_EDIT_TEXT | code::CSM_SETTINGS => "文本",
        code::DEFINE_BITS | code::DEFINE_BITS_JPEG2 | code::DEFINE_BITS_JPEG3
        | code::DEFINE_BITS_JPEG4 | code::DEFINE_BITS_LOSSLESS | code::DEFINE_BITS_LOSSLESS2 => {
            "图像"
        }
        code::DEFINE_FONT | code::DEFINE_FONT2 | code::DEFINE_FONT3 | code::DEFINE_FONT4
        | code::DEFINE_FONT_INFO | code::DEFINE_FONT_INFO2 | code::DEFINE_FONT_NAME
        | code::DEFINE_FONT_ALIGN_ZONES => "字体",
        code::FRAME_LABEL | code::SHOW_FRAME => "帧",
        code::DEFINE_SOUND | code::START_SOUND | code::START_SOUND2 | code::DEFINE_BUTTON_SOUND
        | code::SOUND_STREAM_HEAD | code::SOUND_STREAM_HEAD2 | code::SOUND_STREAM_BLOCK => "声音",
        code::DEFINE_VIDEO | code::DEFINE_VIDEO_STREAM | code::VIDEO_FRAME => "视频",
        code::DO_ACTION | code::DO_INIT_ACTION | code::DO_ABC | code::DO_ABC2 => "脚本",
        _ => "其他",
    })
}

fn walk_leaves(
    timeline: &Timeline,
    prefix: &str,
    version: u8,
    buckets: &mut HashMap<&'static str, Vec<Leaf>>,
    scripts: &mut Vec<Leaf>,
    budget: &mut usize,
) -> bool {
    let mut frame = 0;
    for (i, tag) in timeline.tags.iter().enumerate() {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let path = if prefix.is_empty() {
            i.to_string()
        } else {
            format!("{prefix}/{i}")
        };
        if tag.code == code::SHOW_FRAME {
            frame += 1;
            let label = if prefix.is_empty() { format!("主时间轴 · 第 {frame} 帧") }
                else { format!("精灵 {} · 第 {frame} 帧", prefix) };
            buckets.entry("帧").or_default().push(Leaf { id: format!("t:{path}"), label });
            continue;
        }
        match categorize(tag.code) {
            Some("脚本") => {
                let label = match tag.code {
                    code::DO_ABC | code::DO_ABC2 => format!(
                        "{} ({path})",
                        swfdec_core::tags::tag_name(tag.code).unwrap_or("DoABC")
                    ),
                    code::DO_INIT_ACTION => {
                        let sprite = if tag.body.len() >= 2 {
                            u16::from_le_bytes([tag.body[0], tag.body[1]])
                        } else {
                            0
                        };
                        format!("DoInitAction sprite={sprite} ({path})")
                    }
                    _ => format!("DoAction ({path})"),
                };
                scripts.push(Leaf {
                    id: format!("t:{path}"),
                    label,
                });
            }
            Some(cat) => buckets.entry(cat).or_default().push(Leaf {
                id: format!("t:{path}"),
                label: tag_label(tag, version),
            }),
            None => {}
        }
        if let Some(sprite) = &tag.sprite {
            if !walk_leaves(sprite, &path, version, buckets, scripts, budget) {
                return false;
            }
        }
    }
    true
}

fn folder(id: String, label: String, children: Vec<TreeItem>) -> TreeItem {
    TreeItem::new(SharedString::from(id), SharedString::from(label))
        .expanded(false)
        .children(children)
}

fn leaf_item(leaf: &Leaf) -> TreeItem {
    TreeItem::new(
        SharedString::from(leaf.id.clone()),
        SharedString::from(leaf.label.clone()),
    )
    .expanded(false)
}

/// Builds the categorized tree for a loaded SWF.
pub fn build_tree(swf: &Swf, scripts: &HashMap<String, Vec<ScriptClass>>) -> Vec<TreeItem> {
    let mut buckets: HashMap<&'static str, Vec<Leaf>> = HashMap::new();
    let mut script_leaves: Vec<Leaf> = Vec::new();
    let mut budget = MAX_LEAVES;
    let complete = walk_leaves(
        &swf.timeline,
        "",
        swf.header.version,
        &mut buckets,
        &mut script_leaves,
        &mut budget,
    );

    let mut roots: Vec<TreeItem> = Vec::new();
    roots.push(TreeItem::new("hdr", "文件头信息"));

    for cat in ["图形", "精灵", "文本", "图像", "字体", "帧", "声音", "视频", "其他"] {
        if let Some(leaves) = buckets.get(cat) {
            if leaves.is_empty() {
                continue;
            }
            let children: Vec<TreeItem> = leaves.iter().map(leaf_item).collect();
            roots.push(folder(
                format!("cat:{cat}"),
                format!("{cat} ({})", leaves.len()),
                children,
            ));
        }
    }

    // The source navigator is a sibling to the existing raw script tags.
    let mut script_children: Vec<TreeItem> = Vec::new();
    if script_leaves.iter().any(|leaf| leaf.label.starts_with("DoABC")) {
        script_children.push(
            TreeItem::new(AS3_BRANCH, "AS3 源码")
                .child(TreeItem::new("as3-state", "Expand to load AS3 files").disabled(true)),
        );
    }
    for leaf in &script_leaves {
        if leaf.label.starts_with("DoABC") {
            let path = leaf
                .id
                .strip_prefix("t:")
                .expect("script leaf id")
                .to_string();
            let classes = scripts.get(&path).cloned().unwrap_or_default();
            let mut class_items: Vec<TreeItem> = Vec::new();
            for c in &classes {
                let class_ix = c.index;
                let full_name = if c.package.is_empty() {
                    c.name.clone()
                } else {
                    format!("{}.{}", c.package, c.name)
                };
                let mut method_items: Vec<TreeItem> = Vec::new();
                if let Some(ix) = c.ctor_body {
                    method_items.push(TreeItem::new(
                        SharedString::from(format!("m:{path}:{ix}:{class_ix}")),
                        SharedString::from("constructor"),
                    ));
                }
                for m in &c.methods {
                    method_items.push(TreeItem::new(
                        SharedString::from(format!("m:{path}:{}:{class_ix}", m.body_ix)),
                        SharedString::from(m.name.clone()),
                    ));
                }
                class_items.push(
                    TreeItem::new(
                        SharedString::from(format!(
                            "c:{path}:{class_ix}:{}:{}",
                            c.ctor_body.unwrap_or(usize::MAX),
                            full_name
                        )),
                        SharedString::from(full_name),
                    )
                    .expanded(false)
                    .children(method_items),
                );
            }
            let abc_label = format!("{} · {} 类", leaf.label, classes.len());
            script_children.push(folder(leaf.id.clone(), abc_label, class_items));
        } else {
            script_children.push(leaf_item(leaf));
        }
    }
    if !script_children.is_empty() {
        roots.push(folder(
            SCRIPT_CATEGORY.to_string(),
            format!("脚本 ({})", script_leaves.len()),
            script_children,
        ));
    }

    if !complete {
        roots.push(TreeItem::new("cat:truncated", "… tag 流过长,已截断"));
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use swfdec_core::bitio::BitWriter;

    fn sample() -> Swf {
        let mut body = Vec::new();
        let mut w = BitWriter::new();
        w.ub(5, 1);
        w.sb(1, 0);
        w.sb(1, 0);
        w.sb(1, 0);
        w.sb(1, 0);
        w.u16(24 * 256);
        w.u16(1);
        body.extend(w.into_vec());

        body.extend_from_slice(&(((code::FILE_ATTRIBUTES << 6) as u16) | 4).to_le_bytes());
        body.extend_from_slice(&[0, 0, 0, 0]);
        let mut fl = b"main".to_vec();
        fl.push(0);
        body.extend_from_slice(&(((code::FRAME_LABEL << 6) as u16) | fl.len() as u16).to_le_bytes());
        body.extend_from_slice(&fl);
        let mut sprite = Vec::new();
        sprite.extend_from_slice(&7u16.to_le_bytes());
        sprite.extend_from_slice(&1u16.to_le_bytes());
        sprite.extend_from_slice(&((code::SHOW_FRAME << 6) as u16).to_le_bytes());
        sprite.extend_from_slice(&((code::END << 6) as u16).to_le_bytes());
        body.extend_from_slice(
            &(((code::DEFINE_SPRITE << 6) as u16) | sprite.len() as u16).to_le_bytes(),
        );
        body.extend_from_slice(&sprite);
        body.extend_from_slice(&(((code::SET_BACKGROUND_COLOR << 6) as u16) | 3).to_le_bytes());
        body.extend_from_slice(&[1, 2, 3]);
        body.extend_from_slice(&((code::END << 6) as u16).to_le_bytes());

        let mut f = vec![b'F', b'W', b'S', 32];
        f.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        f.extend_from_slice(&body);
        Swf::parse(&f).expect("parse")
    }

    #[test]
    fn categorized_folders_with_labels() {
        let swf = sample();
        let items = build_tree(&swf, &HashMap::new());
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_ref()).collect();
        assert_eq!(ids, vec!["hdr", "cat:精灵", "cat:帧", "cat:其他"]);

        let sprites = &items[1];
        assert_eq!(sprites.children.len(), 1);
        assert_eq!(sprites.children[0].label, "DefineSprite (7) · 1 帧");

        let frames = &items[2];
        assert_eq!(frames.children[0].label, "FrameLabel “main”");

        let other = &items[3];
        let labels: Vec<&str> = other.children.iter().map(|c| c.label.as_ref()).collect();
        // sprite End tags surface in 其他 alongside the root-level ones
        assert_eq!(
            labels,
            vec!["FileAttributes", "End", "SetBackgroundColor", "End"]
        );
    }

    #[test]
    fn sprite_children_are_nested_not_flat() {
        let swf = sample();
        let items = build_tree(&swf, &HashMap::new());
        let other = &items[3];
        assert!(!other.children.iter().any(|c| c.label.contains("ShowFrame")));
    }
}

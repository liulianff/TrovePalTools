//! Asset export: walks the timeline and writes images/shapes/texts/binary
//! next to the kinds the user picked. Mirrors the CLI's `export` command.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::anyhow;
use swfdec_core::Swf;
use swfdec_core::tags::code;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportKinds {
    pub images: bool,
    pub shapes: bool,
    pub texts: bool,
    pub binary: bool,
}

impl Default for ExportKinds {
    fn default() -> Self {
        Self {
            images: true,
            shapes: true,
            texts: true,
            binary: true,
        }
    }
}

pub struct ExportSummary {
    pub counts: Vec<(String, usize)>,
    pub outdir: PathBuf,
}

impl ExportSummary {
    pub fn total(&self) -> usize {
        self.counts.iter().map(|(_, n)| *n).sum()
    }
}

/// Runs the export synchronously; call from a background task.
pub fn run_export(swf: &Swf, outdir: &Path, kinds: ExportKinds) -> anyhow::Result<ExportSummary> {
    let want = |enabled: bool, _k: &str| enabled;
    fs::create_dir_all(outdir).map_err(|e| anyhow!("creating {}: {e}", outdir.display()))?;

    let mut counts: Vec<(String, usize)> = Vec::new();
    let mut counter = Counts::default();
    let mut jtt: Option<&[u8]> = None;
    walk_timeline(&swf.timeline, outdir, &mut jtt, &mut counter, kinds, &want);

    for (name, n) in [
        ("images", counter.images),
        ("shapes", counter.shapes),
        ("texts", counter.texts),
        ("binary", counter.binary),
    ] {
        if n > 0 {
            counts.push((name.to_string(), n));
        }
    }
    Ok(ExportSummary {
        counts,
        outdir: outdir.to_path_buf(),
    })
}

#[derive(Default)]
struct Counts {
    images: usize,
    shapes: usize,
    texts: usize,
    binary: usize,
}

fn walk_timeline<'a>(
    timeline: &'a swfdec_core::Timeline,
    outdir: &Path,
    jtt: &mut Option<&'a [u8]>,
    counts: &mut Counts,
    kinds: ExportKinds,
    want: &impl Fn(bool, &str) -> bool,
) {
    for tag in &timeline.tags {
        match tag.code {
            code::JPEG_TABLES => {
                *jtt = Some(&tag.body);
            }
            c if swfdec_core::images::IMAGE_TAG_CODES.contains(&c) && want(kinds.images, "images") => {
                if let Ok(img) = swfdec_core::images::decode_image_tag(c, &tag.body, *jtt) {
                    let dir = outdir.join("images");
                    let _ = fs::create_dir_all(&dir);
                    counts.images += 1;
                    let (bytes, ext) = match img.kind {
                        swfdec_core::images::ImageKind::Jpeg if !img.has_alpha => {
                            (img.raw, "jpg")
                        }
                        swfdec_core::images::ImageKind::Png => (img.raw, "png"),
                        swfdec_core::images::ImageKind::Gif => (img.raw, "gif"),
                        _ => match swfdec_core::images::encode_png(&img.rgba) {
                            Ok(b) => (b, "png"),
                            Err(_) => continue,
                        },
                    };
                    let _ = fs::write(
                        dir.join(format!("img_{}_{}.{}", img.char_id, counts.images, ext)),
                        bytes,
                    );
                }
            }
            c if swfdec_core::shapes::SHAPE_TAG_CODES.contains(&c) && want(kinds.shapes, "shapes") => {
                if let Ok(shape) = swfdec_core::shapes::decode_shape_tag(c, &tag.body) {
                    let dir = outdir.join("shapes");
                    let _ = fs::create_dir_all(&dir);
                    counts.shapes += 1;
                    let _ = fs::write(
                        dir.join(format!("shape_{}_{}.svg", shape.char_id, counts.shapes)),
                        swfdec_core::shapes::shape_to_svg(&shape),
                    );
                }
            }
            c if swfdec_core::texts::STATIC_TEXT_TAG_CODES.contains(&c) && want(kinds.texts, "texts") => {
                if let Ok(text) = swfdec_core::texts::decode_text_tag(c, &tag.body) {
                    let dir = outdir.join("texts");
                    let _ = fs::create_dir_all(&dir);
                    counts.texts += 1;
                    let mut out = String::new();
                    for rec in &text.records {
                        out.push_str(&format!("glyphs:{}\n", rec.glyphs.len()));
                    }
                    let _ = fs::write(
                        dir.join(format!("text_{}_{}.txt", text.char_id, counts.texts)),
                        out,
                    );
                }
            }
            c if c == code::DEFINE_BINARY_DATA && want(kinds.binary, "binary") => {
                if tag.body.len() >= 6 {
                    let id = u16::from_le_bytes([tag.body[0], tag.body[1]]);
                    let dir = outdir.join("binary");
                    let _ = fs::create_dir_all(&dir);
                    counts.binary += 1;
                    let _ = fs::write(
                        dir.join(format!("bin_{}_{}.bin", id, counts.binary)),
                        &tag.body[6..],
                    );
                }
            }
            _ => {}
        }
        if let Some(sprite) = &tag.sprite {
            walk_timeline(sprite, outdir, jtt, counts, kinds, want);
        }
    }
}

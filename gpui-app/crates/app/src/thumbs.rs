//! tmod 内嵌预览图 → 96px 正方形纹理。
//!
//! 直接 `Image::from_bytes` 会让 GPU 纹理保持原尺寸（模组预览常见 1644×864，
//! 一张就 5.6MB RGBA）。这里先中心裁正方形再降采样，与 mygo 的做法一致：
//! 96×96 的 PNG 约 5–10KB，101 个模组总共不到 1MB。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::gpui::RenderImage;

/// 缩略图边长。96px 在 28px 行高下仍然清晰，也留出 2× 缩放余量。
pub const THUMB_PX: u32 = 96;

fn to_render_image(img: image::DynamicImage) -> Arc<RenderImage> {
    let mut data = img.into_rgba8();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(data)]))
}

/// 大图预览：按最大框等比缩放（不裁切），返回图片与它的显示尺寸。
pub fn decode_preview(src: &[u8], max_w: f32, max_h: f32) -> Option<(Arc<RenderImage>, f32, f32)> {
    let img = image::load_from_memory(src).ok()?;
    let (w, h) = (img.width() as f32, img.height() as f32);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let scale = (max_w / w).min(max_h / h).min(1.0);
    let (tw, th) = ((w * scale).max(1.0), (h * scale).max(1.0));
    let resized = img.resize_exact(tw as u32, th as u32, image::imageops::FilterType::Triangle);
    Some((to_render_image(resized), tw, th))
}

/// 将已解码的 RGBA 像素等比缩放为 BGRA `RenderImage`，避免二次编解码。
pub fn downsample_rgba(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    max_w: f32,
    max_h: f32,
) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 {
        return None;
    }
    let mut img = image::RgbaImage::from_raw(width, height, rgba)?;
    let (w, h) = (width as f32, height as f32);
    let scale = (max_w / w).min(max_h / h).min(1.0);
    let (tw, th) = (((w * scale).max(1.0)) as u32, ((h * scale).max(1.0)) as u32);
    if tw != width || th != height {
        img = image::imageops::resize(&img, tw, th, image::imageops::FilterType::Triangle);
    }
    for pixel in img.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(img)])))
}

/// 解码 + 中心裁正方形 + 降采样为直接可上传纹理的 BGRA 帧。
/// 返回 `None` 表示这张预览图无法解码（模组可能没有预览或被截断）。
pub fn decode_thumb(src: &[u8]) -> Option<Arc<RenderImage>> {
    square_thumb(image::load_from_memory(src).ok()?)
}

pub(crate) fn decode_avatar(src: &[u8]) -> Option<Arc<RenderImage>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(src))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    square_thumb(reader.decode().ok()?)
}

fn square_thumb(img: image::DynamicImage) -> Option<Arc<RenderImage>> {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    let side = w.min(h);
    let square = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let small = square.resize_exact(THUMB_PX, THUMB_PX, image::imageops::FilterType::CatmullRom);
    Some(to_render_image(small))
}

// 列表行号只在一次扫描中有效。跨扫描按文件版本复用，避免滚回时重复解包和缩放。
type Decoded = (Arc<RenderImage>, f32, f32);
type Slot = Arc<OnceLock<Option<Decoded>>>;

struct CachedImage {
    path: PathBuf,
    large: bool,
    version: (u64, SystemTime, Option<SystemTime>),
    started: Instant,
    slot: Slot,
}

#[derive(Default)]
pub(crate) struct PreviewCache(Mutex<VecDeque<CachedImage>>);

impl PreviewCache {
    pub(crate) fn load(&self, path: &Path, large: bool) -> Option<Decoded> {
        self.get(path, large, || {
            let bytes = trovepal_core::tmod::preview_bytes(path).ok()?;
            if large {
                decode_preview(&bytes, 880., 500.)
            } else {
                decode_thumb(&bytes).map(|img| (img, THUMB_PX as f32, THUMB_PX as f32))
            }
        })
    }

    fn get(
        &self,
        path: &Path,
        large: bool,
        decode: impl FnOnce() -> Option<Decoded>,
    ) -> Option<Decoded> {
        let Ok(md) = path.symlink_metadata() else {
            return decode();
        };
        let Ok(modified) = md.modified() else {
            return decode();
        };
        if !md.is_file() {
            return decode();
        }
        let version = (md.len(), modified, md.created().ok());
        let slot = {
            let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let previous = entries
                .iter()
                .position(|e| e.path == path && e.large == large)
                .and_then(|i| entries.remove(i))
                .filter(|e| e.version == version && e.started.elapsed() < Duration::from_secs(120));
            let item = previous.unwrap_or_else(|| CachedImage {
                path: path.to_owned(),
                large,
                version,
                started: Instant::now(),
                slot: Arc::default(),
            });
            let slot = item.slot.clone();
            entries.push_back(item);
            if entries.len() > 384 {
                entries.pop_front();
            }
            slot
        };
        // 每个文件版本单独等待，解码时不占用队列锁。
        let value = slot.get_or_init(decode).clone();
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if value.is_none() {
            entries.retain(|e| !Arc::ptr_eq(&e.slot, &slot));
        }
        let mut bytes = 0;
        for e in entries.iter().rev() {
            if let Some(Some((img, _, _))) = e.slot.get() {
                bytes += img.as_bytes(0).map_or(0, |b| b.len());
            }
        }
        while bytes > 24 * 1024 * 1024 {
            let Some(e) = entries.pop_front() else { break };
            if let Some(Some((img, _, _))) = e.slot.get() {
                bytes = bytes.saturating_sub(img.as_bytes(0).map_or(0, |b| b.len()));
            }
        }
        value
    }

    pub(crate) fn clear(&self) {
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *entries = VecDeque::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_cache_separates_sizes_replacements_and_failures() {
        let file = std::env::temp_dir().join(format!("trove-preview-{}.tmp", std::process::id()));
        std::fs::write(&file, b"a").unwrap();
        let cache = PreviewCache::default();
        let load = || {
            Some((
                Arc::new(RenderImage::new(vec![image::Frame::new(
                    image::RgbaImage::new(1, 1),
                )])),
                1.,
                1.,
            ))
        };
        let first = cache.get(&file, false, load).unwrap();
        let second = cache.get(&file, false, || panic!()).unwrap();
        assert!(Arc::ptr_eq(&first.0, &second.0));
        assert!(cache.get(&file, true, || None).is_none());
        assert!(cache.get(&file, true, load).is_some());
        std::fs::write(&file, b"changed").unwrap();
        let replaced = cache.get(&file, false, load).unwrap();
        assert!(!Arc::ptr_eq(&first.0, &replaced.0));
        cache.clear();
        let reloaded = cache.get(&file, false, load).unwrap();
        assert!(!Arc::ptr_eq(&replaced.0, &reloaded.0));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn avatar_decoding_handles_upload_formats_and_rejects_invalid_images() {
        use image::ImageFormat::{Gif, Jpeg, Png, WebP};
        for format in [Gif, Jpeg, Png, WebP] {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(24, 12)
                .write_to(&mut out, format)
                .unwrap();
            let avatar = decode_avatar(out.get_ref()).unwrap();
            assert_eq!(i32::from(avatar.size(0).width), THUMB_PX as i32);
            assert_eq!(i32::from(avatar.size(0).height), THUMB_PX as i32);
        }
        assert!(decode_avatar(b"invalid").is_none());
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4097, 1)
            .write_to(&mut out, Png)
            .unwrap();
        assert!(decode_avatar(out.get_ref()).is_none());
    }

    #[test]
    fn decode_thumb_produces_bgra_render_image() {
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([255, 0, 0, 255]),
        ));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let rendered = decode_thumb(&png).unwrap();
        let size = rendered.size(0);
        assert_eq!(i32::from(size.width), THUMB_PX as i32);
        assert_eq!(i32::from(size.height), THUMB_PX as i32);
        assert_eq!(&rendered.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
    }
}

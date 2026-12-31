//! Read only blueprints declared in items.json. The worker never receives an archive path.
use super::{hash, number, ZlibDecoder};
use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    io::{self, Read},
    path::Path,
};

pub(crate) fn stage(root: &Path, out: &Path) -> io::Result<()> {
    let catalog = crate::items::catalog();
    let dir = root.join("blueprints");
    let index = fs::read(dir.join("index.tfi"))?;
    let mut wanted: BTreeMap<&str, usize> = BTreeMap::new();
    for item in &catalog.items {
        wanted.insert(item.blueprint.as_str(), item.code);
    }
    let mut by_part: BTreeMap<usize, Vec<(usize, usize, usize)>> = BTreeMap::new();
    let mut r = index.as_slice();
    while !r.is_empty() {
        let len = number(&mut r)?;
        let (key, rest) = r.split_at_checked(len).ok_or(io::ErrorKind::InvalidData)?;
        r = rest;
        let (part, offset, block_len, _) = (
            number(&mut r)?,
            number(&mut r)?,
            number(&mut r)?,
            number(&mut r)?,
        );
        let Ok(name) = std::str::from_utf8(key) else {
            continue;
        };
        let Some(&code) = wanted.get(name) else {
            continue;
        };
        if offset > 64 << 20 || !(10..=65536).contains(&block_len) {
            continue;
        }
        wanted.remove(name);
        by_part
            .entry(part)
            .or_default()
            .push((code, offset, block_len));
    }
    for (part, mut entries) in by_part {
        entries.sort_by_key(|&(_, offset, _)| offset);
        let mut stream = ZlibDecoder::new(fs::File::open(dir.join(format!("archive{part}.tfa")))?);
        let mut cursor = 0u64;
        for (code, offset, block_len) in entries {
            let start = offset as u64;
            if start > cursor {
                io::copy(&mut stream.by_ref().take(start - cursor), &mut io::sink())?;
                cursor = start;
            }
            if start < cursor {
                continue;
            }
            let mut block = vec![0; block_len];
            stream.read_exact(&mut block)?;
            cursor += block_len as u64;
            if let Some(item) = catalog.by_code(code) {
                fs::write(out.join(&item.blueprint), block)?;
            }
        }
    }
    Ok(())
}

// Project v5 delta-coded voxels onto a 24x24 isometric grid. The last
// visible voxel wins. Horizontal runs keep the AS3 draw list compact.
fn render(b: &[u8]) -> Option<String> {
    if !b.starts_with(b"kiwib\x05\0\0\0") {
        return None;
    }
    // Trove finishes these streams with Z_SYNC_FLUSH, without a zlib trailer.
    let mut decoder = ZlibDecoder::new(&b[9..]);
    let mut data = vec![0; 28];
    decoder.read_exact(&mut data).ok()?;
    let count = u32::from_le_bytes(data[24..28].try_into().ok()?) as usize;
    if !(1..=8192).contains(&count) {
        return None;
    }
    data.resize(28 + count * 10, 0);
    decoder.read_exact(&mut data[28..]).ok()?;
    let word = |p: usize| Some(u32::from_le_bytes(data.get(p..p + 4)?.try_into().ok()?) as usize);
    let (w, h, d, n) = (word(12)?, word(16)?, word(20)?, word(24)?);
    if !(1..=8192).contains(&n)
        || ![w, h, d].iter().all(|v| (1..=128).contains(v))
        || data.len() < 28 + 10 * n
    {
        return None;
    }
    let mut pix = [[None; 24]; 24];
    let mut idx = 0usize;
    let scale = 21. / ((w + d) as f32).max(h as f32 * 1.45 + (w + d) as f32 * 0.5);
    for i in 0..n {
        idx = idx.checked_add(word(28 + i * 4)?)?;
        if idx >= w * h * d {
            return None;
        }
        let x = (idx % w) as f32 - (w - 1) as f32 / 2.;
        let y = (idx / (w * d)) as f32 - (h - 1) as f32 / 2.;
        let z = (idx / w % d) as f32 - (d - 1) as f32 / 2.;
        let color = word(28 + 6 * n + 4 * i)? & 0xffffff;
        let cx = 11.5 + scale * (x - z);
        let cy = 11.5 + scale * ((x + z) * 0.5 - y * 1.45);
        let radius = scale.max(0.55);
        for py in (cy - radius).ceil().max(0.) as usize..=(cy + radius).min(23.) as usize {
            for px in (cx - radius).ceil().max(0.) as usize..=(cx + radius).min(23.) as usize {
                let depth = x + y + z;
                let cell = &mut pix[py][px];
                if cell.is_none_or(|(old, _)| depth >= old) {
                    *cell = Some((depth, color));
                }
            }
        }
    }
    let mut result = String::new();
    for (y, row) in pix.iter().enumerate() {
        let mut x = 0;
        while x < 24 {
            let Some((_, color)) = row[x] else {
                x += 1;
                continue;
            };
            let start = x;
            x += 1;
            while x < 24 && row[x].map(|(_, c)| c) == Some(color) {
                x += 1;
            }
            write!(
                &mut result,
                "{start:02x}{y:02x}{:02x}{color:06x}",
                x - start
            )
            .ok()?;
        }
    }
    (!result.is_empty()).then_some(result)
}

pub(crate) fn load() -> (String, Vec<String>) {
    let mut sources = vec![];
    let mut icons = vec![];
    for item in &crate::items::catalog().items {
        let key = item.blueprint.as_str();
        let raw = fs::read(key);
        let state = raw.as_ref().map(|v| v.len()).map_err(|e| e.to_string());
        let rendered = raw.ok().and_then(|b| Some((render(&b)?, hash(&b))));
        if let Some((runs, sha)) = rendered {
            icons.push(runs);
            sources.push(format!("{key} {sha}"))
        } else {
            icons.push(String::new());
            sources.push(format!("{key} missing {state:?}"))
        }
    }
    (icons.join("|"), sources)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_truncation() {
        for input in [&b""[..], b"kiwib\x05\0\0\0", b"kiwib\x05\0\0\0not zlib"] {
            assert!(super::render(input).is_none());
        }
    }
}

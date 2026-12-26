//! The parsed SWF: header, movie header and the root timeline.
//!
//! Fidelity model: the original file bytes are the source of truth.
//! `movie_header_raw` and every tag body are kept verbatim, so serializing
//! an unmodified movie reproduces the input byte for byte.

use crate::bitio::BitReader;
use crate::container::{self, Compression, Decoded, Header};
use crate::error::{Error, Result};
use crate::tags::Timeline;
use crate::types::{Rect, Rgb};

pub struct Swf {
    pub header: Header,
    pub frame_rect: Rect,
    pub frame_rate: f32,
    pub frame_count: u16,
    /// Raw movie-header bytes (RECT + rate + count) within the body,
    /// re-emitted as-is while the values are unmodified.
    pub movie_header_raw: Vec<u8>,
    pub timeline: Timeline,
    pub warnings: Vec<String>,
    /// Original uncompressed body, as decoded from the file.
    pub original_body: Vec<u8>,
    /// Original full file bytes; returned verbatim by `save` when the
    /// movie is unmodified (byte-exact even for compressed files).
    pub original_file: Vec<u8>,
}

impl Swf {
    pub fn parse(data: &[u8]) -> Result<Swf> {
        let mut swf = Self::parse_data(data)?;
        swf.original_file = data.to_vec();
        Ok(swf)
    }

    /// Parses a buffer returned by file I/O without copying the original file.
    pub fn parse_owned(data: Vec<u8>) -> Result<Swf> {
        let mut swf = Self::parse_data(&data)?;
        swf.original_file = data;
        Ok(swf)
    }

    fn parse_data(data: &[u8]) -> Result<Swf> {
        let Decoded {
            header,
            body,
            warnings,
        } = container::decode(data)?;
        let mut warnings = warnings;

        let mut r = BitReader::new(&body);
        let frame_rect = Rect::read(&mut r)?;
        let frame_rate = r.u16()? as f32 / 256.0;
        let frame_count = r.u16()?;
        let header_end = r.pos();
        let movie_header_raw = body[..header_end].to_vec();

        let timeline = Timeline::parse(&body[header_end..]);
        if !timeline.has_end() {
            warnings.push("tag stream has no End tag".into());
        }
        let error_count = count_errors(&timeline);
        if error_count > 0 {
            warnings.push(format!("{error_count} tag(s) with parse errors (kept raw)"));
        }

        Ok(Swf {
            header,
            frame_rect,
            frame_rate,
            frame_count,
            movie_header_raw,
            timeline,
            warnings,
            original_body: body,
            original_file: Vec::new(),
        })
    }

    /// Returns the document class from the first root-timeline SymbolClass
    /// tag, matching FFDec's `SWF.getDocumentClass()` lookup for character 0.
    pub fn document_class(&self) -> Option<String> {
        for tag in &self.timeline.tags {
            if tag.code != crate::tags::code::SYMBOL_CLASS || tag.body.len() < 2 {
                continue;
            }
            let count = u16::from_le_bytes([tag.body[0], tag.body[1]]) as usize;
            let mut cursor = 2usize;
            for _ in 0..count {
                let id_bytes = tag.body.get(cursor..cursor + 2)?;
                let character_id = u16::from_le_bytes([id_bytes[0], id_bytes[1]]);
                cursor += 2;
                let tail = tag.body.get(cursor..)?;
                let name_len = tail.iter().position(|byte| *byte == 0)?;
                let name = std::str::from_utf8(&tail[..name_len]).ok()?.to_string();
                if character_id == 0 {
                    return Some(name);
                }
                cursor += name_len + 1;
            }
        }
        None
    }

    /// Returns the first root-timeline SetBackgroundColor value.
    pub fn background_color(&self) -> Option<Rgb> {
        self.timeline
            .tags
            .iter()
            .find(|tag| tag.code == crate::tags::code::SET_BACKGROUND_COLOR)
            .and_then(|tag| crate::placeobject::decode_set_background_color(&tag.body).ok())
    }

    /// Serializes the uncompressed body: movie header + timeline + trailer.
    /// Byte-exact against the original body for an unmodified movie.
    pub fn serialize_body(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.original_body.len());
        out.extend_from_slice(&self.movie_header_raw);
        self.timeline.write_to(&mut out);
        out
    }

    /// Rebuilds the file with the given compression. An unmodified movie
    /// with unchanged compression returns the original bytes verbatim.
    pub fn save(&self, compression: Compression) -> Result<Vec<u8>> {
        let body = self.serialize_body();
        if body == self.original_body && compression == self.header.compression {
            return Ok(self.original_file.clone());
        }

        let file_size = u32::try_from(8 + body.len())
            .map_err(|_| Error::BadData("file larger than 4 GiB".into()))?;
        let mut out = Vec::new();
        out.extend_from_slice(&container::signature_for(compression, self.header.gfx));
        out.push(self.header.version);
        out.extend_from_slice(&file_size.to_le_bytes());
        out.extend_from_slice(&container::compress(
            &body,
            compression,
            self.header.lzma_props,
        )?);
        Ok(out)
    }
}

fn count_errors(timeline: &Timeline) -> usize {
    let mut n = timeline.tags.iter().filter(|t| t.error.is_some()).count();
    for tag in &timeline.tags {
        if let Some(sprite) = &tag.sprite {
            n += count_errors(sprite);
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a small uncompressed SWF with a sprite containing two tags.
    fn sample_swf() -> Vec<u8> {
        let mut body = Vec::new();
        // movie header: RECT nbits=1 all zero, rate 24.0, count 1
        let mut w = crate::bitio::BitWriter::new();
        w.ub(5, 1);
        w.sb(1, 0);
        w.sb(1, 0);
        w.sb(1, 0);
        w.sb(1, 0);
        w.u16(24 * 256);
        w.u16(1);
        body.extend(w.into_vec());
        // FileAttributes
        body.extend_from_slice(&((69u16 << 6) | 4).to_le_bytes());
        body.extend_from_slice(&[0, 0, 0, 0]);
        // DefineSprite with ShowFrame + End
        let mut sprite = Vec::new();
        sprite.extend_from_slice(&7u16.to_le_bytes()); // char id
        sprite.extend_from_slice(&1u16.to_le_bytes()); // frame count
        sprite.extend_from_slice(&((1u16 << 6) | 0).to_le_bytes()); // ShowFrame
        sprite.extend_from_slice(&((0u16 << 6) | 0).to_le_bytes()); // End
        body.extend_from_slice(&((39u16 << 6) | (sprite.len() as u16)).to_le_bytes());
        body.extend_from_slice(&sprite);
        // FrameLabel + End
        body.extend_from_slice(&((43u16 << 6) | 5).to_le_bytes());
        body.extend_from_slice(b"label");
        body.extend_from_slice(&((0u16 << 6) | 0).to_le_bytes());

        let mut f = vec![b'F', b'W', b'S', 32];
        f.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        f.extend_from_slice(&body);
        f
    }

    #[test]
    fn parse_and_roundtrip() {
        let file = sample_swf();
        let swf = Swf::parse(&file).unwrap();
        assert_eq!(swf.frame_count, 1);
        assert!((swf.frame_rate - 24.0).abs() < 1e-6);
        assert_eq!(swf.timeline.tags.len(), 4); // FileAttributes, DefineSprite, FrameLabel, End
        let sprite = swf.timeline.tags[1].sprite.as_ref().unwrap();
        assert_eq!(sprite.tags.len(), 2); // ShowFrame, End
        assert!(sprite.has_end());
        assert!(swf.warnings.is_empty());

        // byte-exact at body level
        assert_eq!(swf.serialize_body(), swf.original_body);
        // byte-exact at file level (uncompressed)
        assert_eq!(swf.save(Compression::None).unwrap(), file);
    }

    #[test]
    fn trailer_bytes_after_end_are_kept() {
        let mut file = sample_swf();
        file.extend_from_slice(b"junk");
        let swf = Swf::parse(&file).unwrap();
        assert_eq!(swf.timeline.trailer, b"junk");
        assert_eq!(swf.save(Compression::None).unwrap(), file);
    }

    #[test]
    fn truncated_tag_is_kept_and_reproduced() {
        let mut file = sample_swf();
        // chop the last 2 bytes of the End tag: its short header claims 0
        // body bytes, so chopping leaves a 0-length stream with partial End
        file.truncate(file.len() - 2);
        let swf = Swf::parse(&file).unwrap();
        assert!(!swf.timeline.has_end());
        assert!(swf.warnings.iter().any(|w| w.contains("no End tag")));
        assert_eq!(swf.serialize_body(), swf.original_body);
    }

    #[test]
    fn recompress_changes_signature_not_content() {
        let file = sample_swf();
        let swf = Swf::parse(&file).unwrap();
        let saved = swf.save(Compression::Zlib).unwrap();
        assert_eq!(&saved[0..3], b"CWS");
        let re = Swf::parse(&saved).unwrap();
        assert_eq!(re.original_body, swf.original_body);
        // and back to uncompressed
        let plain = re.save(Compression::None).unwrap();
        assert_eq!(plain, file);
    }
}

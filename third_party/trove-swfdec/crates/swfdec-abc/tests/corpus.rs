//! Corpus tests: every ABC block inside the FFDec testdata SWFs must
//! parse, a sample must disassemble and serialize byte-stably, and string
//! replacement must survive a serialize/re-parse cycle.
//!
//! The corpus lives beside this project
//! (`../../../jpexs-decompiler-version26.5.0/libsrc/ffdec_lib/testdata`);
//! override the location with `SWFDEC_TESTDATA`. Missing corpus => tests
//! skip (CI without the sibling checkout).
//!
//! To stay dependency-free (the crate's only dependency is `thiserror`)
//! the test file carries its own zlib/DEFLATE decompressor for CWS SWFs
//! and skips the rare LZMA (ZWS) ones.

use std::fs;
use std::path::{Path, PathBuf};

use swfdec_abc::{disassemble, replace_string, Abc};

// ---------------------------------------------------------------- corpus

fn testdata_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("SWFDEC_TESTDATA") {
        let p = PathBuf::from(d);
        return p.is_dir().then_some(p);
    }
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../jpexs-decompiler-version26.5.0/libsrc/ffdec_lib/testdata");
    p.is_dir().then_some(p)
}

fn collect_swfs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_swfs(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("swf") {
            out.push(path);
        }
    }
}

/// One ABC block extracted from a SWF, with provenance for diagnostics.
struct AbcBlock {
    file: PathBuf,
    /// Index of the DoABC tag within its SWF (diagnostics only).
    tag_index: usize,
    data: Vec<u8>,
}

/// Decompressed SWF body: uncompressed header payload (FWS) or zlib
/// inflate result (CWS). LZMA (ZWS) bodies are not supported here.
fn swf_body(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 8 {
        return None;
    }
    match &data[..3] {
        b"FWS" => Some(data[8..].to_vec()),
        b"CWS" => inflate_zlib(&data[8..]),
        _ => None, // ZWS (LZMA) and unknown signatures are skipped
    }
}

/// Walks the SWF tag stream (stopping at the End tag), recursing into
/// DefineSprite timelines, and collects every DoABC2 (82) / DoABC (72)
/// body whose trailing payload plausibly starts with an ABC container.
///
/// A handful of deliberately corrupt fixtures contain tag streams that
/// decode as DoABC tags carrying garbage (FFDec itself fails to open
/// those ABCs with an "invalid ABC" error); those are filtered by the
/// same plausible-version check.
fn extract_abc_blocks(dir: &Path) -> Vec<AbcBlock> {
    let mut files = Vec::new();
    collect_swfs(dir, &mut files);
    files.sort();

    let mut blocks = Vec::new();
    for file in &files {
        let Ok(data) = fs::read(file) else { continue };
        let Some(body) = swf_body(&data) else { continue };
        let mut found = Vec::new();
        walk_tags(&body, &mut found);
        for (i, abc) in found {
            if plausible_abc_version(&abc) {
                blocks.push(AbcBlock {
                    file: file.clone(),
                    tag_index: i,
                    data: abc,
                });
            }
        }
    }
    blocks
}

/// ABC versions in the wild are 46.14..47.16 (and 46.17 for decimal).
/// Anything far outside that range is a mis-decoded tag body, not an ABC.
fn plausible_abc_version(abc: &[u8]) -> bool {
    if abc.len() < 4 {
        return false;
    }
    let minor = u16::from_le_bytes([abc[0], abc[1]]);
    let major = u16::from_le_bytes([abc[2], abc[3]]);
    (10..=64).contains(&major) && minor <= 64
}

/// Minimal recursive tag walker. Header is 2 bytes (code << 6 | short
/// length) or 6 bytes with a u32 extended length when the short length
/// is 0x3F. Tag 0 (End) terminates the list; tag 39 (DefineSprite)
/// contains a nested tag list after its u16 id + u16 frame count.
fn walk_tags(body: &[u8], out: &mut Vec<(usize, Vec<u8>)>) {
    if body.len() < 8 {
        return;
    }
    let nbits = (body[0] >> 3) as usize;
    let mut pos = (5 + nbits * 4).div_ceil(8) + 4;
    let mut tag_index = 0usize;
    while pos + 2 <= body.len() {
        let th = u16::from_le_bytes([body[pos], body[pos + 1]]);
        let code = th >> 6;
        let short_len = (th & 0x3f) as usize;
        let (hdr, len) = if short_len == 0x3f {
            if pos + 6 > body.len() {
                return;
            }
            let b: [u8; 4] = body[pos + 2..pos + 6].try_into().unwrap();
            (6usize, u32::from_le_bytes(b) as usize)
        } else {
            (2usize, short_len)
        };
        if pos + hdr + len > body.len() {
            return;
        }
        let tag_body = &body[pos + hdr..pos + hdr + len];
        if code == 0 {
            return; // End tag
        }
        if code == 82 {
            // DoABC2: u32 flags + null-terminated name + ABC data
            let mut i = 4;
            while i < tag_body.len() && tag_body[i] != 0 {
                i += 1;
            }
            if i < tag_body.len() {
                out.push((tag_index, tag_body[i + 1..].to_vec()));
            }
        } else if code == 72 {
            // DoABC: the body is the ABC container itself
            out.push((tag_index, tag_body.to_vec()));
        } else if code == 39 && len > 4 {
            walk_tags(&tag_body[4..], out); // DefineSprite
        }
        pos += hdr + len;
        tag_index += 1;
    }
}

// ------------------------------------------------------------- zlib/deflate

/// Inflates a zlib stream (2-byte header, deflate data, adler32).
/// Puff-style decoder: correctness matters, speed does not.
fn inflate_zlib(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 6 || (data[0] & 0x0f) != 8 {
        return None;
    }
    inflate_raw(&data[2..data.len() - 4])
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,  // byte position
    bitbuf: u32, // bit accumulator (LSB-first)
    bitcnt: u32,
}

impl<'a> BitReader<'a> {
    fn bits(&mut self, need: u32) -> Option<u32> {
        while self.bitcnt < need {
            if self.pos >= self.data.len() {
                return None;
            }
            self.bitbuf |= (self.data[self.pos] as u32) << self.bitcnt;
            self.pos += 1;
            self.bitcnt += 8;
        }
        let val = self.bitbuf & ((1u32 << need) - 1);
        self.bitbuf >>= need;
        self.bitcnt -= need;
        Some(val)
    }

    fn align(&mut self) {
        self.bitbuf = 0;
        self.bitcnt = 0;
    }
}

/// Canonical Huffman decoding table (code lengths -> symbols).
struct Huffman {
    count: [u16; 16],
    symbol: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut count = [0u16; 16];
        for &l in lengths {
            count[l as usize] += 1;
        }
        count[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + count[i - 1];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[offs[l as usize] as usize] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Huffman { count, symbol }
    }

    fn decode(&self, r: &mut BitReader<'_>) -> Option<u16> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16 {
            code |= r.bits(1)? as i32;
            let count = self.count[len] as i32;
            if code - first < count {
                return self.symbol.get((index + (code - first)) as usize).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn inflate_raw(data: &[u8]) -> Option<Vec<u8>> {
    let mut r = BitReader {
        data,
        pos: 0,
        bitbuf: 0,
        bitcnt: 0,
    };
    let mut out: Vec<u8> = Vec::with_capacity(data.len() * 4);
    loop {
        let bfinal = r.bits(1)?;
        let btype = r.bits(2)?;
        match btype {
            0 => {
                r.align();
                if r.pos + 4 > r.data.len() {
                    return None;
                }
                let len = u16::from_le_bytes([r.data[r.pos], r.data[r.pos + 1]]) as usize;
                r.pos += 4;
                if r.pos + len > r.data.len() {
                    return None;
                }
                out.extend_from_slice(&r.data[r.pos..r.pos + len]);
                r.pos += len;
            }
            1 => {
                let mut lengths = [0u8; 288];
                for (i, l) in lengths.iter_mut().enumerate() {
                    *l = match i {
                        0..=143 => 8,
                        144..=255 => 9,
                        256..=279 => 7,
                        _ => 8,
                    };
                }
                let lit = Huffman::new(&lengths);
                let dist = Huffman::new(&[5u8; 30]);
                inflate_block(&mut r, &lit, &dist, &mut out)?;
            }
            2 => {
                const ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let hlit = r.bits(5)? as usize + 257;
                let hdist = r.bits(5)? as usize + 1;
                let hclen = r.bits(4)? as usize + 4;
                let mut clens = [0u8; 19];
                for &o in ORDER.iter().take(hclen) {
                    clens[o] = r.bits(3)? as u8;
                }
                let clh = Huffman::new(&clens);
                let mut lengths = vec![0u8; hlit + hdist];
                let mut i = 0;
                while i < hlit + hdist {
                    let sym = clh.decode(&mut r)?;
                    match sym {
                        0..=15 => lengths[i] = sym as u8,
                        16 => {
                            if i == 0 {
                                return None;
                            }
                            let prev = lengths[i - 1];
                            let rep = 3 + r.bits(2)? as usize;
                            for _ in 0..rep {
                                lengths[i] = prev;
                                i += 1;
                            }
                            continue;
                        }
                        17 => {
                            let rep = 3 + r.bits(3)? as usize;
                            i += rep;
                            continue;
                        }
                        18 => {
                            let rep = 11 + r.bits(7)? as usize;
                            i += rep;
                            continue;
                        }
                        _ => return None,
                    }
                    i += 1;
                }
                if i > hlit + hdist {
                    return None;
                }
                let lit = Huffman::new(&lengths[..hlit]);
                let dist = Huffman::new(&lengths[hlit..]);
                inflate_block(&mut r, &lit, &dist, &mut out)?;
            }
            _ => return None,
        }
        if bfinal == 1 {
            return Some(out);
        }
    }
}

fn inflate_block(
    r: &mut BitReader<'_>,
    lit: &Huffman,
    dist: &Huffman,
    out: &mut Vec<u8>,
) -> Option<()> {
    loop {
        let sym = lit.decode(r)?;
        match sym {
            0..=255 => out.push(sym as u8),
            256 => return Some(()),
            257..=285 => {
                let i = sym as usize - 257;
                let len = LEN_BASE[i] as usize + r.bits(LEN_EXTRA[i] as u32)? as usize;
                let dsym = dist.decode(r)? as usize;
                if dsym >= 30 {
                    return None;
                }
                let d = DIST_BASE[dsym] as usize + r.bits(DIST_EXTRA[dsym] as u32)? as usize;
                if d > out.len() {
                    return None;
                }
                let start = out.len() - d;
                for k in 0..len {
                    let b = out[start + k];
                    out.push(b);
                }
            }
            _ => return None,
        }
    }
}

// ---------------------------------------------------------------- tests

#[test]
fn parse_every_abc_in_corpus() {
    let Some(dir) = testdata_dir() else {
        eprintln!("testdata corpus not found; skipping corpus test");
        return;
    };

    let blocks = extract_abc_blocks(&dir);
    assert!(
        blocks.len() > 100,
        "expected a real corpus with hundreds of ABC blocks, found {}",
        blocks.len()
    );

    let mut failed: Vec<(String, String)> = Vec::new();
    for block in &blocks {
        if let Err(e) = Abc::parse(&block.data) {
            failed.push((block.file.display().to_string(), e.to_string()));
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {} ABC blocks failed to parse; first failures:\n{}",
        failed.len(),
        blocks.len(),
        failed
            .iter()
            .take(10)
            .map(|(f, e)| format!("  {f}: {e}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn disassemble_and_roundtrip_samples() {
    let Some(dir) = testdata_dir() else {
        eprintln!("testdata corpus not found; skipping corpus test");
        return;
    };

    let blocks = extract_abc_blocks(&dir);
    let mut checked = 0usize;
    let mut skipped_empty_code = 0usize;

    for block in &blocks {
        if checked >= 20 {
            break;
        }
        let Ok(abc) = Abc::parse(&block.data) else {
            continue; // already covered by the parse-everything test
        };

        // Disassemble the first method body: must succeed with lines.
        let Some(first_body) = abc.bodies.first() else {
            continue;
        };
        if first_body.code.is_empty() {
            skipped_empty_code += 1;
            continue;
        }
        let lines = disassemble(&abc, &first_body.code)
            .unwrap_or_else(|e| {
                panic!(
                    "disassembly failed for {} (tag {}): {e}",
                    block.file.display(),
                    block.tag_index
                )
            });
        assert!(
            !lines.is_empty(),
            "no lines produced for {}",
            block.file.display()
        );

        // serialize -> parse -> serialize must be byte-stable.
        let s1 = abc.serialize();
        let abc2 = Abc::parse(&s1).unwrap_or_else(|e| {
            panic!(
                "re-parse failed for {} (tag {}): {e}",
                block.file.display(),
                block.tag_index
            )
        });
        let s2 = abc2.serialize();
        assert_eq!(
            s1, s2,
            "serialize/parse/serialize not byte-stable for {} (tag {})",
            block.file.display(),
            block.tag_index
        );

        checked += 1;
    }
    assert_eq!(
        checked, 20,
        "expected 20 disassembled samples (skipped {skipped_empty_code} with empty first body)"
    );
}

#[test]
fn roundtrip_every_abc_in_corpus() {
    let Some(dir) = testdata_dir() else {
        eprintln!("testdata corpus not found; skipping corpus test");
        return;
    };

    let blocks = extract_abc_blocks(&dir);
    let mut failed: Vec<(String, String)> = Vec::new();
    for block in &blocks {
        let Ok(abc) = Abc::parse(&block.data) else { continue };
        let s1 = abc.serialize();
        match Abc::parse(&s1) {
            Ok(abc2) => {
                let s2 = abc2.serialize();
                if s1 != s2 {
                    failed.push((block.file.display().to_string(), "s2 != s1".to_string()));
                }
            }
            Err(e) => failed.push((block.file.display().to_string(), format!("re-parse: {e}"))),
        }
    }
    assert!(
        failed.is_empty(),
        "{} ABC blocks failed roundtrip; first failures:\n{}",
        failed.len(),
        failed
            .iter()
            .take(10)
            .map(|(f, e)| format!("  {f}: {e}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn string_replace_roundtrip() {
    let Some(dir) = testdata_dir() else {
        eprintln!("testdata corpus not found; skipping corpus test");
        return;
    };

    let blocks = extract_abc_blocks(&dir);
    let mut abc = blocks
        .iter()
        .filter_map(|b| Abc::parse(&b.data).ok())
        .find(|abc| abc.pool.strings.iter().any(|s| !s.is_empty()))
        .expect("at least one ABC with a non-empty string in the corpus");
    let original = abc
        .pool
        .strings
        .iter()
        .find(|s| !s.is_empty())
        .cloned()
        .expect("non-empty string");
    // the replacement target must be unique enough to observe: replace the
    // first non-empty string wherever it occurs
    assert!(
        abc.pool.strings.iter().any(|s| s == &original),
        "sample string must be present"
    );

    let count = replace_string(&mut abc, &original, "ZZZ_REPLACED");
    assert!(count >= 1, "replacement must happen at least once");

    let s1 = abc.serialize();
    let abc2 = Abc::parse(&s1).expect("re-parse after replacement");
    assert!(
        abc2.pool.strings.contains(&"ZZZ_REPLACED".to_string()),
        "replaced string must be present after roundtrip"
    );
    assert!(
        !abc2.pool.strings.contains(&original),
        "old string must be gone after roundtrip"
    );
}

#[test]
fn disasm_asm_roundtrip_corpus() {
    let Some(dir) = testdata_dir() else {
        eprintln!("corpus missing; skipping asm roundtrip");
        return;
    };
    let blocks = extract_abc_blocks(&dir);
    let mut checked = 0usize;
    for block in blocks.iter().take(60) {
        let Ok(abc) = Abc::parse(&block.data) else { continue };
        for body in abc.bodies.iter().take(3) {
            let lines = match swfdec_abc::disassemble(&abc, &body.code) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let text = lines
                .iter()
                .map(|l| l.text.clone())
                .collect::<Vec<_>>()
                .join("
");
            let re = match swfdec_abc::assemble(&abc, &text) {
                Ok(v) => v,
                Err(e) => panic!("assemble failed for {}: {e}", block.file.display()),
            };
            assert_eq!(re, body.code, "assemble(disasm(code)) != code");
            checked += 1;
        }
    }
    assert!(checked > 10, "only {checked} bodies round-tripped");
}

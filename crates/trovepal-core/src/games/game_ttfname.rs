//! TTF 内嵌字体名解析:读 sfnt `name` 表(nameID 1=家族 / 16=排印家族)。
//!
//! 供「游戏字体」行显示当前 ttf 的原本字体名。兼容只写中文名记录的字体
//! (旧汉化包 `A-zh-CN.ttf`,GDI 按英文名查询会得到空串)。

use std::path::Path;

fn be16(b: &[u8]) -> usize {
    u16::from_be_bytes([b[0], b[1]]) as usize
}

fn be32(b: &[u8]) -> usize {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize
}

/// 解析字体家族名;文件不可读 / 无 `name` 表 / 解析失败返回空串。
pub fn ttf_family_name(path: &Path) -> String {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(_) => return String::new(),
    };
    family_name_from_bytes(&data)
}

/// 从字体字节解析家族名(便于测试与内存场景)。
pub fn family_name_from_bytes(data: &[u8]) -> String {
    if data.len() < 12 {
        return String::new();
    }
    let mut base = 0usize;
    match be32(&data[0..4]) {
        // 1.0 / 'true' / 'OTTO'
        0x0001_0000 | 0x7472_7565 | 0x4F54_544F => {}
        // 'ttcf' 字体集合:取第一个字体偏移
        0x7474_6366 => {
            if data.len() < 20 {
                return String::new();
            }
            let off = be32(&data[12..16]);
            if off > 0 && off + 12 <= data.len() {
                base = off;
            } else {
                return String::new();
            }
        }
        _ => return String::new(),
    }
    if base + 6 > data.len() {
        return String::new();
    }
    let num_tables = be16(&data[base + 4..base + 6]);
    for i in 0..num_tables {
        let rec = base + 12 + 16 * i;
        if rec + 16 > data.len() {
            return String::new();
        }
        if &data[rec..rec + 4] == b"name" {
            let off = be32(&data[rec + 8..rec + 12]);
            let length = be32(&data[rec + 12..rec + 16]);
            if off + length > data.len() || length < 6 {
                return String::new();
            }
            return name_table_family(&data[off..off + length]);
        }
    }
    String::new()
}

struct NameRec {
    platform: usize,
    encoding: usize,
    language: usize,
    name_id: usize,
    offset: usize,
    length: usize,
}

/// 在 name 表内选记录:优先 nameID 1(家族,带字重更易读),回退 16;
/// 语言优先 zh-CN(0x0804)→ en-US(0x0409)→ 其他 Windows 记录 → Mac Roman。
fn name_table_family(tbl: &[u8]) -> String {
    if tbl.len() < 6 {
        return String::new();
    }
    let count = be16(&tbl[2..4]);
    let string_offset = be16(&tbl[4..6]);

    let mut candidates: Vec<NameRec> = Vec::new();
    for i in 0..count {
        let r = 6 + 12 * i;
        if r + 12 > tbl.len() {
            break;
        }
        candidates.push(NameRec {
            platform: be16(&tbl[r..r + 2]),
            encoding: be16(&tbl[r + 2..r + 4]),
            language: be16(&tbl[r + 4..r + 6]),
            name_id: be16(&tbl[r + 6..r + 8]),
            // 注意:name 记录是 length 在前、offset 在后
            length: be16(&tbl[r + 8..r + 10]),
            offset: be16(&tbl[r + 10..r + 12]),
        });
    }

    let pick = |name_id: usize| -> String {
        let rank = |c: &NameRec| -> usize {
            // Windows UTF-16BE
            if c.platform == 3 && (c.encoding == 1 || c.encoding == 10) {
                return match c.language {
                    0x0804 => 0,
                    0x0409 => 1,
                    _ => 2,
                };
            }
            // Macintosh Roman(按 Latin-1 解)
            if c.platform == 1 {
                return 3;
            }
            99
        };
        let mut best = String::new();
        let mut best_rank = 99usize;
        for c in &candidates {
            if c.name_id != name_id {
                continue;
            }
            let r = rank(c);
            if r >= best_rank {
                continue;
            }
            let start = string_offset + c.offset;
            if start + c.length > tbl.len() {
                continue;
            }
            let raw = &tbl[start..start + c.length];
            let s = if c.platform == 3 {
                decode_utf16be(raw)
            } else {
                latin1(raw)
            };
            if !s.trim().is_empty() {
                best = s;
                best_rank = r;
            }
        }
        best
    };

    let s = pick(1);
    if !s.is_empty() {
        return s.trim().to_string();
    }
    pick(16).trim().to_string()
}

fn decode_utf16be(b: &[u8]) -> String {
    let units: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

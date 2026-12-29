//! Trove `.tmod` 模组文件解析与打包(与 TroveTools `TModExtract` / `TModBuilders` 同源)。
//!
//! 文件格式:
//!
//! ```text
//! u64 HeaderSize(LE) → u16 Version → u16 PropertyCount
//! → N×(7bit 长度前缀 + UTF8)键值对
//! → 文件索引循环直到累计读取位置达到 HeaderSize:1 字节路径长度 + UTF8 路径 + 4×7bit int
//! → 数据段:首 4 字节 78 01 00 00 = 自定义框架(未压缩 32KB 分块),否则标准 zlib
//! ```

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

/// 标准属性键(与 TModExtract 常量同名同义)
pub const AUTHOR_KEY: &str = "author";
pub const GAME_VERSION_KEY: &str = "gameVersion";
pub const TITLE_KEY: &str = "title";
pub const TAGS_KEY: &str = "tags";
pub const NOTES_KEY: &str = "notes";
pub const PREVIEW_PATH_KEY: &str = "previewPath";

/// 解压上限 256MB,防炸内存
const MAX_DECOMPRESSED: usize = 256 << 20;

/// tmod 内单文件索引(路径一律小写;`offset` / `length` 相对解压后数据区)
#[derive(Debug, Clone)]
pub struct FileInfo {
    pub path: String,
    pub offset: u32,
    pub length: u32,
    pub hash: u32,
}

/// tmod 文件头
#[derive(Debug, Clone)]
pub struct Header {
    pub header_size: u64,
    pub version: u16,
    pub properties: HashMap<String, String>,
    pub files: Vec<FileInfo>,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        if self.pos >= self.data.len() {
            return Err("读取越界".to_string());
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.data.len() {
            return Err("读取越界".to_string());
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn read_u16(&mut self) -> Result<u16, String> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u64(&mut self) -> Result<u64, String> {
        let b = self.read_bytes(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    /// Go `binary.ReadUvarint` 同语义(无符号 LEB128)
    fn read_uvarint(&mut self) -> Result<u32, String> {
        let mut result: u64 = 0;
        let mut shift = 0u32;
        loop {
            if self.pos >= self.data.len() {
                return Err("varint 越界".to_string());
            }
            let b = self.data[self.pos];
            self.pos += 1;
            if b < 0x80 {
                if shift >= 64 || (shift == 63 && b > 1) {
                    return Err("varint 溢出".to_string());
                }
                result |= (b as u64) << shift;
                break;
            }
            result |= ((b & 0x7F) as u64) << shift;
            shift += 7;
            if shift >= 64 {
                return Err("varint 溢出".to_string());
            }
        }
        // 哈希是 uint32(>21 亿),不能按 int32 上限拦
        if result > 0xFFFF_FFFF {
            return Err(format!("7bit 整数超界: {result}"));
        }
        Ok(result as u32)
    }

    fn read_string(&mut self) -> Result<String, String> {
        let n = self.read_uvarint()? as usize;
        if n > 1 << 20 {
            return Err(format!("字符串过长: {n}"));
        }
        let b = self.read_bytes(n)?;
        Ok(String::from_utf8_lossy(b).to_string())
    }
}

/// 读取 tmod 文件头。
///
/// 只读「HeaderSize(8B)+头部区」：过去 `fs::read` 全量读盘，大模组（几十~几百 MB）
/// 的数据段白白进内存——模组列表扫描/启禁/配置读取都走这里。`header_size` 含自身
/// 8 字节（`parse_header` 的 consumed 从文件起点计数），校验语义与原来一致
/// （原来 header_size<8 会在末尾 consumed 校验报「头部越界」，这里提前拦）。
pub fn read_header(path: &Path) -> Result<Header, String> {
    parse_header(&read_header_bytes(path)?)
}

/// 解析与目录哈希共用同一次读取，避免打开两次文件。
pub(crate) fn read_header_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    read_header_bytes_from_file(&mut f)
}

fn read_header_bytes_from_file(f: &mut std::fs::File) -> Result<Vec<u8>, String> {
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut head = [0u8; 8];
    f.read_exact(&mut head).map_err(|e| e.to_string())?;
    let header_size = u64::from_le_bytes(head);
    if header_size < 8 || header_size > len {
        return Err(format!("HeaderSize {header_size} 非法(文件长度 {len})"));
    }
    let mut buf = head.to_vec();
    buf.resize(header_size as usize, 0);
    f.read_exact(&mut buf[8..]).map_err(|e| e.to_string())?;
    Ok(buf)
}

/// 解析 tmod 头部(数据段不解析)
pub fn parse_header(data: &[u8]) -> Result<Header, String> {
    let mut r = Reader::new(data);
    let header_size = r.read_u64().map_err(|e| format!("读 HeaderSize: {e}"))?;
    let version = r.read_u16().map_err(|e| format!("读 Version: {e}"))?;
    let prop_count = r.read_u16().map_err(|e| format!("读 PropertyCount: {e}"))?;
    if header_size > data.len() as u64 {
        return Err(format!(
            "HeaderSize {header_size} 超出文件长度 {}",
            data.len()
        ));
    }

    let mut properties = HashMap::with_capacity(prop_count as usize);
    for i in 0..prop_count {
        let k = r.read_string().map_err(|e| format!("读属性键 #{i}: {e}"))?;
        let v = r
            .read_string()
            .map_err(|e| format!("读属性值 #{i}({k}): {e}"))?;
        properties.insert(k, v);
    }

    let mut files: Vec<FileInfo> = Vec::new();
    while ((data.len() - r.remaining()) as u64) < header_size {
        let path_len = r.read_u8().map_err(|e| format!("读路径长度: {e}"))? as usize;
        let path_bytes = r.read_bytes(path_len).map_err(|e| format!("读路径: {e}"))?;
        let path = String::from_utf8_lossy(path_bytes).to_string();
        let _unknown = r
            .read_uvarint()
            .map_err(|e| format!("读 unknown({path}): {e}"))?;
        let offset = r
            .read_uvarint()
            .map_err(|e| format!("读 offset({path}): {e}"))?;
        let length = r
            .read_uvarint()
            .map_err(|e| format!("读 length({path}): {e}"))?;
        let hash = r
            .read_uvarint()
            .map_err(|e| format!("读 hash({path}): {e}"))?;
        files.push(FileInfo {
            path,
            offset,
            length,
            hash,
        });
    }
    // 头部解析恰好落在边界;越过即格式损坏(会吃进数据段)
    let consumed = (data.len() - r.remaining()) as u64;
    if consumed != header_size {
        return Err(format!(
            "头部越界: 读到 {consumed},HeaderSize={header_size}"
        ));
    }
    Ok(Header {
        header_size,
        version,
        properties,
        files,
    })
}

/// 解压 tmod 数据段(全量)。
///
/// 实测真机格式全谱:数据段是「zlib 包装(`78 xx`)+ 纯存储块(stored)deflate 流」,
/// 即 `78 01` + `00 <LEN LE> <NLEN>`(每块 ≤32768)+ 数据 + 非终结空存储块
/// `00 00 00 ff ff`;部分写包器会把流截断或省略终结块。故用宽容存储块遍历器解码
/// (不要求终结块、容忍块长越界),真压缩(huffman 块)时回退标准 zlib。
/// 返回的部分输出必须由调用方用索引哈希校验(`extract_preview` 已内置)。
pub fn decompress_data(data: &[u8]) -> Result<Vec<u8>, String> {
    decompress_data_until(data, usize::MAX)
}

/// 解压 tmod 数据段,解到 `needed` 字节就提前收工。
///
/// 取单张预览图不必解全量:大模组动辄几十 MB,全段解压是缩略图「加载慢」的主因。
/// 返回的部分输出必须由调用方用索引哈希校验(`extract_preview` 已内置)。
pub fn decompress_data_until(data: &[u8], needed: usize) -> Result<Vec<u8>, String> {
    if data.is_empty() {
        return Ok(Vec::new()); // 空 mod(无文件)数据段为空
    }
    if data.len() >= 2 && data[0] == 0x78 && ((data[0] as u16) << 8 | data[1] as u16) % 31 == 0 {
        if let Some(out) = walk_stored_blocks_until(&data[2..], needed) {
            if !out.is_empty() {
                return Ok(out);
            }
        }
    }
    // 回退:真压缩数据段走标准 zlib
    let mut decoder = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match decoder.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > MAX_DECOMPRESSED {
                    return Err("解压数据超过 256MB 上限".to_string());
                }
                if out.len() >= needed {
                    break;
                }
            }
            Err(e) => return Err(format!("deflate: {e}")),
        }
    }
    Ok(out)
}

/// 逐块遍历 deflate 存储块,解到 `needed` 字节即停。宽容策略:遇到非存储块/坏块头/
/// 空终结标记时,只要已收集到数据就视为成功返回(真机存在块链后带杂项尾巴的写包器);
/// 空手而归才算失败。正确性由调用方哈希校验保证。
fn walk_stored_blocks_until(d: &[u8], needed: usize) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(d.len().min(needed.saturating_add(64 * 1024)));
    let mut pos = 0usize;
    let mut block = 0usize;
    while pos < d.len() && block < (1 << 20) {
        block += 1;
        let b = d[pos];
        let btype = (b >> 1) & 3;
        if btype != 0 {
            break; // 块链之外的杂项(或真压缩数据)——保留已收集部分
        }
        if pos + 5 > d.len() {
            break; // 块头不完整(截断)
        }
        let length = u32::from(d[pos + 1]) | u32::from(d[pos + 2]) << 8;
        let nlen = u32::from(d[pos + 3]) | u32::from(d[pos + 4]) << 8;
        pos += 5;
        if length > 0 && nlen != (!length) & 0xFFFF {
            break; // NLEN 不符:杂项或损坏,保留已收集部分
        }
        let avail = d.len() - pos;
        let take = std::cmp::min(length as usize, avail); // 写包器截断:收集现存部分
        out.extend_from_slice(&d[pos..pos + take]);
        pos += take;
        if out.len() >= needed {
            return Some(out); // 目标文件已完整覆盖,后面整段跳过
        }
        if out.len() > MAX_DECOMPRESSED {
            return None;
        }
        if b & 1 == 1 {
            break; // BFINAL
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Trove 自定义文件哈希(FNV-1a 变体:按 4 字节 LE 字块,尾部 1-3 字节符号扩展后合并;
/// 与 `TroveHelpersTools.TroveFileHashValue` 同源)。
pub fn trove_file_hash_value(data: &[u8]) -> u32 {
    const FNV_PRIME: u32 = 0x0100_0193;
    const FNV_BASIS: u32 = 0x811C_9DC5;
    let mut hash = FNV_BASIS;
    let n = data.len();
    let aligned = n & !3;
    let mut i = 0usize;
    while i + 4 <= aligned {
        let word = u32::from(data[i])
            | u32::from(data[i + 1]) << 8
            | u32::from(data[i + 2]) << 16
            | u32::from(data[i + 3]) << 24;
        hash = FNV_PRIME.wrapping_mul(hash ^ word);
        i += 4;
    }
    let sign_ext = |b: u8| -> u32 {
        if b >= 0x80 {
            0xFFFF_FF00 | u32::from(b)
        } else {
            u32::from(b)
        }
    };
    match n & 3 {
        1 => FNV_PRIME.wrapping_mul(hash ^ sign_ext(data[aligned])),
        2 => FNV_PRIME
            .wrapping_mul(hash ^ (sign_ext(data[aligned]) << 8 | sign_ext(data[aligned + 1]))),
        3 => FNV_PRIME.wrapping_mul(
            hash ^ (sign_ext(data[aligned]) << 16
                | sign_ext(data[aligned + 1]) << 8
                | sign_ext(data[aligned + 2])),
        ),
        _ => hash,
    }
}

/// 定位预览图文件项(`previewPath` 大小写不敏感、分隔符归一),
/// 返回 (文件项, 解压后数据的结束偏移)。
fn locate_preview(h: &Header) -> Result<(&FileInfo, usize), String> {
    let preview = h
        .properties
        .get(PREVIEW_PATH_KEY)
        .map(|s| s.trim().to_lowercase().replace('\\', "/"))
        .unwrap_or_default();
    if preview.is_empty() {
        return Err("mod 未设置 previewPath".to_string());
    }
    let fi = h
        .files
        .iter()
        .find(|f| f.path.to_lowercase().replace('\\', "/") == preview)
        .ok_or_else(|| format!("预览文件 {preview} 不在 mod 内"))?;
    let end = fi.offset as usize + fi.length as usize;
    Ok((fi, end))
}

/// 提取 tmod 内 `previewPath` 指向的图片字节(PNG/JPG 原样)。
///
/// 过去 `fs::read` 全量读盘:大模组(几十~几百 MB)整文件进内存只为取一张
/// 几十 KB 的预览图,模组页缩略图并发加载时叠成内存/磁盘尖峰。这里先流式
/// 读头部([`read_header`]),再分块读数据段——预览图通常在数据段前部,存储块
/// 结构下压缩字节≈原始字节,首块(2MB)基本够用;不足则块长 ×4 递增重试,
/// 解压覆盖到预览图偏移即停。缓冲最多增长到「预览图结束偏移」附近,
/// 永不超出全文件,常态远小于全文件。
pub fn preview_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let h = parse_header(&read_header_bytes_from_file(&mut f)?)?;

    let mut data: Vec<u8> = Vec::new();
    let mut chunk = 2usize << 20; // 首块 2MB
    loop {
        let start = data.len();
        data.resize(start + chunk, 0);
        let mut filled = 0usize;
        while start + filled < data.len() {
            match f.read(&mut data[start + filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => return Err(e.to_string()),
            }
        }
        data.truncate(start + filled);
        let eof = filled < chunk;
        match try_extract_preview(&h, &data, !eof) {
            Ok(Some(out)) => return Ok(out),
            Ok(None) => {} // 文件未读完且数据不足:继续喂字节
            Err(e) => return Err(e),
        }
        if eof {
            // 理论不可达:EOF 时 truncated=false,失败走 Err、成功走 Ok(Some)
            return Err("预览文件越界".to_string());
        }
        chunk = (chunk.saturating_mul(4)).min(64 << 20);
    }
}

/// Read only the selected SWF from the same file whose header is checked.
pub fn swf_bytes(path: &Path, selected: &FileInfo) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let header = parse_header(&read_header_bytes_from_file(&mut file)?)?;
    let entry = header.files.iter().find(|item| {
        item.path.eq_ignore_ascii_case(&selected.path)
            && item.path.to_ascii_lowercase().ends_with(".swf")
            && item.offset == selected.offset && item.length == selected.length
            && item.hash == selected.hash
    }).ok_or("SWF entry changed")?;
    let end = (entry.offset as usize).checked_add(entry.length as usize)
        .filter(|&n| n <= MAX_DECOMPRESSED).ok_or("SWF exceeds TMOD limit")?;
    let mut data = Vec::new();
    file.take((MAX_DECOMPRESSED + (1 << 20)) as u64)
        .read_to_end(&mut data).map_err(|e| e.to_string())?;
    let decoded = decompress_data_until(&data, end)?;
    let bytes = decoded.get(entry.offset as usize..end).ok_or("Invalid SWF offset")?;
    if trove_file_hash_value(bytes) != entry.hash {
        return Err("SWF hash mismatch".into());
    }
    Ok(bytes.to_vec())
}

fn put_uvarint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}
fn append_payload(out: &mut Vec<u8>, payload: &[u8]) {
    // 数据段:自定义框架(与 TModBuilders.CompressData 同源,未压缩分块)。
    // 注意分块对象是全部补零数据拼接后的总流(与文件边界无关)
    out.extend_from_slice(&[0x78, 0x01, 0x00, 0x00, 0x80, 0xFF, 0x7F]);
    let mut pos = 0usize;
    while pos < payload.len() {
        let end = std::cmp::min(pos + 32768, payload.len());
        out.extend_from_slice(&payload[pos..end]);
        pos = end;
        if pos % 32768 == 0 && pos < payload.len() {
            out.extend_from_slice(&[0x00, 0x00, 0x80, 0xFF, 0x7F]); // 满块后的块尾标记
        }
    }
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0xFF, 0xFF]);
}

/// Replace a single entry in memory. Keep the property stream and the raw
/// path/unknown fields, including non-UTF8 names, without extracting files.
pub fn replace_swf(
    path: &Path,
    selected: &FileInfo,
    expected: &[u8],
    movie: &[u8],
) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let header = read_header_bytes_from_file(&mut file)?;
    let h = parse_header(&header)?;
    let mut compressed = Vec::new();
    let limit = MAX_DECOMPRESSED + (1 << 20);
    file.take(limit as u64 + 1)
        .read_to_end(&mut compressed)
        .map_err(|e| e.to_string())?;
    if compressed.len() > limit
        || movie.is_empty()
        || movie.len() > MAX_DECOMPRESSED
        || !selected.path.to_ascii_lowercase().ends_with(".swf")
    {
        return Err("Invalid TMOD replacement".into());
    }
    let raw = decompress_data(&compressed)?;
    let start = selected.offset as usize;
    let end = start + selected.length as usize;
    if expected.is_empty() || raw.get(start..end) != Some(expected) {
        return Err("SWF changed since opening".into());
    }
    // Maintain the original alignment of every following file, even for
    // archives whose offsets are not four-byte aligned.
    let pad = (expected.len() % 4 + 4 - movie.len() % 4) % 4;
    let delta = movie.len() as i64 + pad as i64 - expected.len() as i64;
    if raw.len() as i64 + delta > MAX_DECOMPRESSED as i64 {
        return Err("TMOD too large".into());
    }
    let mut payload = raw[..start].to_vec();
    payload.extend(movie);
    payload.resize(payload.len() + pad, 0);
    payload.extend(&raw[end..]);
    let mut r = Reader::new(&header);
    r.read_bytes(10)?;
    for _ in 0..r.read_u16()? {
        r.read_string()?;
        r.read_string()?;
    }
    let mut cursor = 0;
    let mut out = Vec::new();
    let mut found = None;
    for (i, entry) in h.files.iter().enumerate() {
        let n = r.read_u8()?;
        r.read_bytes(n as usize)?;
        r.read_uvarint()?;
        let offset_at = header.len() - r.remaining();
        r.read_uvarint()?;
        let length_at = header.len() - r.remaining();
        r.read_uvarint()?;
        r.read_uvarint()?;
        let a = entry.offset as usize;
        let b = a + entry.length as usize;
        let bytes = raw.get(a..b).ok_or("Invalid TMOD file range")?;
        if trove_file_hash_value(bytes) != entry.hash {
            return Err(format!("Bad TMOD hash: {}", entry.path));
        }
        if entry.path.eq_ignore_ascii_case(&selected.path) {
            if found.replace(i).is_some() || a != start || b != end || entry.hash != selected.hash {
                return Err("Ambiguous or changed SWF entry".into());
            }
            out.extend(&header[cursor..length_at]);
            put_uvarint(&mut out, movie.len() as u64);
            put_uvarint(&mut out, trove_file_hash_value(movie) as u64);
            cursor = header.len() - r.remaining();
        } else if a >= end && delta != 0 {
            out.extend(&header[cursor..offset_at]);
            put_uvarint(&mut out, (a as i64 + delta) as u64);
            cursor = length_at;
        } else if a < end && b > start {
            return Err("Overlapping SWF entry".into());
        }
    }
    let index = found.ok_or("Missing SWF entry")?;
    out.extend(&header[cursor..]);
    let size = out.len();
    out[..8].copy_from_slice(&(size as u64).to_le_bytes());
    append_payload(&mut out, &payload);
    let check = parse_header(&out)?;
    let decoded = decompress_data(&out[size..])?;
    if check.files.len() != h.files.len()
        || check.properties != h.properties
        || check.version != h.version
    {
        return Err("TMOD header changed".into());
    }
    for (i, (old, new)) in h.files.iter().zip(&check.files).enumerate() {
        let want = if i == index {
            movie
        } else {
            &raw[old.offset as usize..][..old.length as usize]
        };
        let pos = new.offset as usize;
        if old.path != new.path
            || decoded.get(pos..pos + new.length as usize) != Some(want)
            || trove_file_hash_value(want) != new.hash
        {
            return Err(format!("TMOD verification failed: {}", old.path));
        }
    }
    Ok(out)
}

/// 从 tmod 完整字节中取预览图(blob 入口,与 [`preview_bytes`] 同语义)
pub fn preview_from_blob(blob: &[u8]) -> Result<Vec<u8>, String> {
    let h = parse_header(blob)?;
    let start = h.header_size as usize;
    if start > blob.len() {
        return Err("头部越过文件长度".to_string());
    }
    extract_preview(&h, &blob[start..])
}

/// 从已解析头部 + 数据段中取预览图(`previewPath` 大小写不敏感、分隔符归一)
pub fn extract_preview(h: &Header, data_section: &[u8]) -> Result<Vec<u8>, String> {
    let (fi, end) = locate_preview(h)?;
    // 只解到预览图所在偏移为止(缩略图性能关键路径)
    let decompressed = decompress_data_until(data_section, end)?;
    if end > decompressed.len() {
        return Err(format!(
            "预览文件越界: offset={} len={} 解压后={}",
            fi.offset,
            fi.length,
            decompressed.len()
        ));
    }
    let out = decompressed[fi.offset as usize..end].to_vec();
    // 截断流容错解压的产物必须用索引哈希验证
    if trove_file_hash_value(&out) != fi.hash {
        return Err("预览文件哈希不符(数据损坏)".to_string());
    }
    Ok(out)
}

/// 从(可能截断的)数据段提取预览图。
///
/// `truncated=true` 表示文件尚未读完:任何失败(解压中断/覆盖不足/哈希不符)
/// 都按「数据不足」返回 `Ok(None)`,调用方继续喂字节;EOF 后以 truncated=false
/// 重试即可拿到确定性错误。
fn try_extract_preview(
    h: &Header,
    data_section: &[u8],
    truncated: bool,
) -> Result<Option<Vec<u8>>, String> {
    let (fi, end) = locate_preview(h)?;
    let decompressed = match decompress_data_until(data_section, end) {
        Ok(d) => d,
        // 截断的真压缩流会报 deflate 错误,与「数据损坏」无法区分:未读完一律续读
        Err(e) => {
            if truncated {
                return Ok(None);
            }
            return Err(e);
        }
    };
    if end > decompressed.len() {
        if truncated {
            return Ok(None);
        }
        return Err(format!(
            "预览文件越界: offset={} len={} 解压后={}",
            fi.offset,
            fi.length,
            decompressed.len()
        ));
    }
    let out = decompressed[fi.offset as usize..end].to_vec();
    if trove_file_hash_value(&out) != fi.hash {
        // 可能是截断解压的半截产物:未读完先续读
        if truncated {
            return Ok(None);
        }
        return Err("预览文件哈希不符(数据损坏)".to_string());
    }
    Ok(Some(out))
}

/// 打包输入的单文件(`trove_path` 为 mod 内路径,一律转小写存储)
#[derive(Debug, Clone)]
pub struct BuildFile {
    pub trove_path: String,
    pub data: Vec<u8>,
}

/// 打包参数(属性与 `TModBuilders.AddRequiredProperties` 同源)
#[derive(Debug, Clone, Default)]
pub struct BuildInput {
    pub name: String,
    pub author: String,
    pub game_version: String,
    pub tags: String,
    pub notes: String,
    pub preview_path: String,
    pub files: Vec<BuildFile>,
}

/// 打包 `.tmod`:补零对齐 + 顺序属性 + 自定义框架数据段 + 头部回填。
pub fn build(input: &BuildInput) -> Result<Vec<u8>, String> {
    if input.files.is_empty() {
        return Err("没有可打包的文件".to_string());
    }
    let props: [(&str, &str); 7] = [
        (TITLE_KEY, &input.name),
        (AUTHOR_KEY, &input.author),
        (GAME_VERSION_KEY, &input.game_version),
        (TAGS_KEY, &input.tags),
        (NOTES_KEY, &input.notes),
        (PREVIEW_PATH_KEY, &input.preview_path),
        ("ModBuilder", "LMB"),
    ];

    struct Entry {
        path: String,
        data: Vec<u8>,  // 补零到 4 字节倍数(仅用于数据段拼接)
        raw_len: usize, // 索引中的原始长度(参考实现写 Data.Length 而非 PaddedData)
        hash: u32,
        offset: u32,
    }

    let mut entries: Vec<Entry> = Vec::with_capacity(input.files.len());
    let mut offset: u32 = 0;
    for f in &input.files {
        let p = f.trove_path.trim().replace('\\', "/").to_lowercase();
        let p = p.trim_start_matches('/').to_string();
        if p.is_empty() || p.contains("..") {
            return Err(format!("非法文件路径: {:?}", f.trove_path));
        }
        if p.len() > 255 {
            return Err(format!("文件路径超过 255 字节: {p}"));
        }
        let mut data = f.data.clone();
        let pad = data.len() % 4;
        if pad != 0 {
            data.extend(std::iter::repeat(0u8).take(4 - pad));
        }
        entries.push(Entry {
            path: p,
            data,
            raw_len: f.data.len(),
            hash: trove_file_hash_value(&f.data),
            offset,
        });
        offset += entries.last().map(|e| e.data.len() as u32).unwrap_or(0);
    }

    let mut out: Vec<u8> = Vec::with_capacity(4096);
    out.extend_from_slice(&0u64.to_le_bytes()); // HeaderSize 占位
    out.extend_from_slice(&1u16.to_le_bytes()); // Version = 1
    out.extend_from_slice(&(props.len() as u16).to_le_bytes());

    fn put_str(out: &mut Vec<u8>, s: &str) {
        put_uvarint(out, s.len() as u64);
        out.extend_from_slice(s.as_bytes());
    }

    for (k, v) in props {
        put_str(&mut out, k);
        put_str(&mut out, v);
    }
    for e in &entries {
        out.push(e.path.len() as u8);
        out.extend_from_slice(e.path.as_bytes());
        put_uvarint(&mut out, 0); // unknown
        put_uvarint(&mut out, u64::from(e.offset));
        put_uvarint(&mut out, e.raw_len as u64);
        put_uvarint(&mut out, u64::from(e.hash));
    }
    // 回填 HeaderSize
    let header_size = out.len() as u64;
    out[0..8].copy_from_slice(&header_size.to_le_bytes());

    // 拼接全部补零数据(打包数据段的切块对象)
    let mut payload: Vec<u8> = Vec::with_capacity(offset as usize);
    for e in &entries {
        payload.extend_from_slice(&e.data);
    }

    append_payload(&mut out,&payload);
    Ok(out)
}

/// `.tmod` 解包汇总结果。
#[derive(Debug, Clone, Default)]
pub struct TmodExtractSummary {
    pub files: usize,
    pub total_bytes: u64,
    pub hash_mismatches: usize,
    pub output_dir: String,
    pub yaml_path: Option<String>,
    pub warnings: Vec<String>,
}

/// `.tmod` 目录打包汇总结果。
#[derive(Debug, Clone, Default)]
pub struct TmodPackDirSummary {
    pub files: usize,
    pub output_path: String,
    pub output_bytes: u64,
}

fn sanitize_file_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control())
        .collect()
}

fn yaml_escape(s: &str) -> String {
    if s.is_empty()
        || s.contains([':', '#', '\n', '\r', '"', '\'', '{', '}', '[', ']', ',', '&', '*', '?', '|', '-', '<', '>', '=', '!', '%', '@', '`'])
        || s.starts_with(' ')
        || s.ends_with(' ')
    {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', ""))
    } else {
        s.to_string()
    }
}

fn safe_mod_join(base: &Path, rel: &str) -> Result<std::path::PathBuf, String> {
    let cleaned = rel.replace('\\', "/");
    let cleaned = cleaned.trim_start_matches('/');
    if cleaned.is_empty() {
        return Err("mod 内路径为空".to_string());
    }
    let mut out = base.to_path_buf();
    for comp in Path::new(cleaned).components() {
        use std::path::Component;
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("非法 mod 内路径: {rel}"));
            }
        }
    }
    Ok(out)
}

/// 解包 `.tmod` 到 `output_dir/<mod_stem>/`（语义对齐 `TModExtract.Extract`）。
pub fn extract_to_dir(
    tmod_path: &Path,
    output_dir: &Path,
    create_override_folders: bool,
    create_yaml_file: bool,
) -> Result<TmodExtractSummary, String> {
    let stem = tmod_path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let target_root = output_dir.join(if stem.is_empty() { "mod" } else { &stem });
    std::fs::create_dir_all(&target_root).map_err(|e| format!("创建输出目录失败: {e}"))?;

    let blob = std::fs::read(tmod_path).map_err(|e| format!("读取 .tmod 失败: {e}"))?;
    let header = parse_header(&blob)?;
    let start = header.header_size as usize;
    if start > blob.len() {
        return Err("头部越过文件长度".to_string());
    }
    let decompressed = decompress_data(&blob[start..])?;
    let mut summary = TmodExtractSummary {
        output_dir: target_root.to_string_lossy().to_string(),
        ..Default::default()
    };

    for fi in &header.files {
        let end = (fi.offset as usize)
            .checked_add(fi.length as usize)
            .ok_or_else(|| format!("文件偏移溢出: {}", fi.path))?;
        if end > decompressed.len() {
            return Err(format!(
                "文件越界: {} (offset={} len={} total={})",
                fi.path,
                fi.offset,
                fi.length,
                decompressed.len()
            ));
        }
        let slice = &decompressed[fi.offset as usize..end];
        let actual_hash = trove_file_hash_value(slice);
        if actual_hash != fi.hash {
            summary.hash_mismatches += 1;
            if summary.warnings.len() < 20 {
                summary.warnings.push(format!(
                    "哈希不匹配: {} (预期=0x{:08X}, 实际=0x{:08X})",
                    fi.path, fi.hash, actual_hash
                ));
            }
        }
        let mut out_path = safe_mod_join(&target_root, &fi.path)?;
        if create_override_folders {
            let file_name = out_path
                .file_name()
                .ok_or_else(|| format!("非法文件名: {}", fi.path))?
                .to_os_string();
            if let Some(parent) = out_path.parent() {
                out_path = parent.join("override").join(file_name);
            }
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
        std::fs::write(&out_path, slice).map_err(|e| format!("写入 {} 失败: {e}", out_path.display()))?;
        summary.files += 1;
        summary.total_bytes += fi.length as u64;
    }

    if create_yaml_file {
        let title = header
            .properties
            .get(TITLE_KEY)
            .cloned()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| stem.clone());
        let mut safe_title = sanitize_file_name(&title);
        if safe_title.trim().is_empty() {
            safe_title = "mod".to_string();
        }
        let yaml_path = target_root.join(format!("{safe_title}.yaml"));
        let mut yaml = String::from("---\n");
        if let Some(author) = header.properties.get(AUTHOR_KEY).filter(|s| !s.is_empty()) {
            yaml.push_str(&format!("author: {}\n", yaml_escape(author)));
        }
        if let Some(gv) = header.properties.get(GAME_VERSION_KEY).filter(|s| !s.is_empty()) {
            yaml.push_str(&format!("gameVersion: {}\n", yaml_escape(gv)));
        }
        yaml.push_str(&format!("title: {}\n", yaml_escape(&title)));
        if let Some(notes) = header.properties.get(NOTES_KEY).filter(|s| !s.is_empty()) {
            yaml.push_str(&format!("notes: {}\n", yaml_escape(notes)));
        }
        if let Some(pp) = header.properties.get(PREVIEW_PATH_KEY).filter(|s| !s.is_empty()) {
            yaml.push_str(&format!("previewPath: {}\n", yaml_escape(pp)));
        }
        yaml.push_str("files:\n");
        for fi in &header.files {
            yaml.push_str(&format!("- {}\n", yaml_escape(&fi.path)));
        }
        let tags: Vec<&str> = header
            .properties
            .get(TAGS_KEY)
            .map(|s| s.split(',').map(|t| t.trim()).filter(|t| !t.is_empty()).collect())
            .unwrap_or_default();
        if !tags.is_empty() {
            yaml.push_str("tags:\n");
            for t in tags {
                yaml.push_str(&format!("- {}\n", yaml_escape(t)));
            }
        }
        yaml.push_str("...\n");
        std::fs::write(&yaml_path, yaml).map_err(|e| format!("写入 YAML 失败: {e}"))?;
        summary.yaml_path = Some(yaml_path.to_string_lossy().to_string());
    }

    Ok(summary)
}

fn collect_mod_files(root: &Path, dir: &Path, out: &mut Vec<BuildFile>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("读取目录 {} 失败: {e}", dir.display()))?;
    for ent in rd {
        let ent = ent.map_err(|e| e.to_string())?;
        let p = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let ft = ent.file_type().map_err(|e| e.to_string())?;
        if ft.is_dir() {
            collect_mod_files(root, &p, out)?;
        } else if ft.is_file() {
            let lower = name.to_ascii_lowercase();
            // 跳过解包生成的元数据 yaml 文件
            if lower.ends_with(".yaml") || lower.ends_with(".yml") {
                continue;
            }
            let rel = p
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            // 若路径包含 /override/，按 Trove 约定去掉 override 层还原为 mod 内逻辑路径
            let trove_path = rel
                .split('/')
                .filter(|seg| !seg.eq_ignore_ascii_case("override"))
                .collect::<Vec<_>>()
                .join("/")
                .to_lowercase();
            let data = std::fs::read(&p).map_err(|e| format!("读取 {rel} 失败: {e}"))?;
            out.push(BuildFile { trove_path, data });
        }
    }
    Ok(())
}

/// 将源目录打包为 `.tmod` 文件并输出到 `output_dir/<name>.tmod`。
#[allow(clippy::too_many_arguments)]
pub fn pack_dir_to_tmod(
    source_dir: &Path,
    output_dir: &Path,
    name: &str,
    author: &str,
    game_version: &str,
    tags: &str,
    notes: &str,
    preview_path: &str,
) -> Result<TmodPackDirSummary, String> {
    if !source_dir.is_dir() {
        return Err(format!("源目录不存在: {}", source_dir.display()));
    }
    let mut files = Vec::new();
    collect_mod_files(source_dir, source_dir, &mut files)?;
    files.sort_by(|a, b| a.trove_path.cmp(&b.trove_path));
    if files.is_empty() {
        return Err("源目录中没有可打包的文件（已自动忽略隐藏文件与 .yaml）".to_string());
    }
    let fallback_name = source_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let final_name = if name.trim().is_empty() {
        if fallback_name.is_empty() {
            "mod".to_string()
        } else {
            fallback_name
        }
    } else {
        name.trim().to_string()
    };
    let blob = build(&BuildInput {
        name: final_name.clone(),
        author: author.trim().to_string(),
        game_version: game_version.trim().to_string(),
        tags: tags.trim().to_string(),
        notes: notes.trim().to_string(),
        preview_path: preview_path.trim().replace('\\', "/").to_lowercase(),
        files: files.clone(),
    })?;
    std::fs::create_dir_all(output_dir).map_err(|e| format!("创建输出目录失败: {e}"))?;
    let mut safe_stem = sanitize_file_name(&final_name);
    if safe_stem.trim().is_empty() {
        safe_stem = "mod".to_string();
    }
    let out_path = output_dir.join(format!("{safe_stem}.tmod"));
    std::fs::write(&out_path, &blob).map_err(|e| format!("写入 {} 失败: {e}", out_path.display()))?;
    Ok(TmodPackDirSummary {
        files: files.len(),
        output_path: out_path.to_string_lossy().to_string(),
        output_bytes: blob.len() as u64,
    })
}

/// 按 `(trove_path, 磁盘路径)` 列表直接打包为 `.tmod` 文件（无需源目录）。
#[allow(clippy::too_many_arguments)]
pub fn pack_entries_to_tmod(
    entries: &[(String, std::path::PathBuf)],
    output_dir: &Path,
    name: &str,
    author: &str,
    game_version: &str,
    tags: &str,
    notes: &str,
    preview_path: &str,
) -> Result<TmodPackDirSummary, String> {
    if entries.is_empty() {
        return Err("请先添加要打包的文件".to_string());
    }
    let mut files = Vec::with_capacity(entries.len());
    for (trove_path, disk_path) in entries {
        let data = std::fs::read(disk_path)
            .map_err(|e| format!("读取 {} 失败: {e}", disk_path.display()))?;
        files.push(BuildFile {
            trove_path: trove_path.trim().replace('\\', "/").to_lowercase(),
            data,
        });
    }
    files.sort_by(|a, b| a.trove_path.cmp(&b.trove_path));
    let final_name = if name.trim().is_empty() {
        "mod".to_string()
    } else {
        name.trim().to_string()
    };
    let blob = build(&BuildInput {
        name: final_name.clone(),
        author: author.trim().to_string(),
        game_version: game_version.trim().to_string(),
        tags: tags.trim().to_string(),
        notes: notes.trim().to_string(),
        preview_path: preview_path.trim().replace('\\', "/").to_lowercase(),
        files: files.clone(),
    })?;
    std::fs::create_dir_all(output_dir).map_err(|e| format!("创建输出目录失败: {e}"))?;
    let mut safe_stem = sanitize_file_name(&final_name);
    if safe_stem.trim().is_empty() {
        safe_stem = "mod".to_string();
    }
    let out_path = output_dir.join(format!("{safe_stem}.tmod"));
    std::fs::write(&out_path, &blob).map_err(|e| format!("写入 {} 失败: {e}", out_path.display()))?;
    Ok(TmodPackDirSummary {
        files: files.len(),
        output_path: out_path.to_string_lossy().to_string(),
        output_bytes: blob.len() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// preview_bytes 流式读盘:预览图放在 3MB 填充之后(> 首块 2MB),
    /// 强制走「块长递增续读」分支;取出的字节必须与打包内容逐字节一致。
    #[test]
    fn preview_bytes_streams_chunked_data_section() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-tmod-preview-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("demo.tmod");

        let preview_png: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
        let filler = vec![0xABu8; 3 * 1024 * 1024]; // 3MB:预览偏移越过首块
        let blob = build(&BuildInput {
            name: "demo".into(),
            author: "tester".into(),
            game_version: "1.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: "preview.png".into(),
            files: vec![
                BuildFile {
                    trove_path: "big/filler.bin".into(),
                    data: filler,
                },
                BuildFile {
                    trove_path: "preview.png".into(),
                    data: preview_png.clone(),
                },
            ],
        })
        .expect("build");
        std::fs::write(&p, &blob).unwrap();

        let got = preview_bytes(&p).expect("preview");
        assert_eq!(got, preview_png);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 流式 read_header 只读头部区:文件尾再垫一大段垃圾数据,头部解析应不受
    /// 影响(过去全量读盘,这段垃圾会整个进内存);并顺带覆盖 header_size 越界。
    #[test]
    fn read_header_streams_only_header_region() {
        let dir = std::env::temp_dir().join(format!("trovepal-tmod-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("demo.tmod");

        // header: HeaderSize = 8(u64)+2(version)+2(prop_count)+(1+4)键+(1+2)值 = 20
        let mut buf = Vec::new();
        buf.extend_from_slice(&20u64.to_le_bytes());
        buf.extend_from_slice(&3u16.to_le_bytes()); // version
        buf.extend_from_slice(&1u16.to_le_bytes()); // property count
        buf.push(4);
        buf.extend_from_slice(b"auth"); // 键
        buf.push(2);
        buf.extend_from_slice(b"me"); // 值
        assert_eq!(buf.len(), 20);
        buf.extend_from_slice(&[0x78, 0x01, 0x00, 0x00]); // 数据段开头(不应被读)
        buf.extend_from_slice(&vec![0xEE; 64 * 1024]); // 垫大段垃圾
        std::fs::write(&p, &buf).unwrap();

        let h = read_header(&p).expect("合法头应解析成功");
        assert_eq!(h.header_size, 20);
        assert_eq!(h.version, 3);
        assert_eq!(h.properties.get("auth").map(String::as_str), Some("me"));
        assert!(h.files.is_empty());

        // header_size 越界(超出文件长度)应报错,不 panic
        let bad = dir.join("bad.tmod");
        let mut bb = Vec::new();
        bb.extend_from_slice(&9999u64.to_le_bytes());
        bb.extend_from_slice(&[0u8; 32]);
        std::fs::write(&bad, &bb).unwrap();
        assert!(read_header(&bad).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_bytes_reads_embedded_preview_matching_blob() {
        let dir = std::env::temp_dir().join(format!("trovepal-tmod-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.tmod");
        let preview = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
        let blob = build(&BuildInput {
            name: "sample".into(),
            author: "tester".into(),
            game_version: "1.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: "ui/preview.png".into(),
            files: vec![
                BuildFile {
                    trove_path: "ui/preview.png".into(),
                    data: preview.clone(),
                },
                BuildFile {
                    trove_path: "ui/main.swf".into(),
                    data: vec![9; 1024],
                },
            ],
        })
        .unwrap();
        std::fs::write(&path, &blob).unwrap();

        assert_eq!(preview_bytes(&path).unwrap(), preview_from_blob(&blob).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_and_pack_dir_roundtrip() {
        let root = std::env::temp_dir().join(format!("trovepal-tmod-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let out_tmod_dir = root.join("packed");
        let out_extract_dir = root.join("extracted");
        std::fs::create_dir_all(src.join("ui/override")).unwrap();
        std::fs::write(src.join("ui/override/panel.swf"), b"FWS-sample-data").unwrap();
        std::fs::write(src.join("preview.png"), b"\x89PNG\r\n\x1a\n1234").unwrap();

        let packed = pack_dir_to_tmod(
            &src,
            &out_tmod_dir,
            "DemoMod",
            "Author",
            "1.0",
            "ui,test",
            "sample notes",
            "preview.png",
        )
        .expect("pack_dir_to_tmod");
        assert_eq!(packed.files, 2);

        let extracted = extract_to_dir(
            Path::new(&packed.output_path),
            &out_extract_dir,
            true,
            true,
        )
        .expect("extract_to_dir");
        assert_eq!(extracted.files, 2);
        assert_eq!(extracted.hash_mismatches, 0);
        assert!(extracted.yaml_path.is_some());
        let base = Path::new(&extracted.output_dir);
        assert_eq!(
            std::fs::read(base.join("ui/override/panel.swf")).unwrap(),
            b"FWS-sample-data"
        );
        assert_eq!(
            std::fs::read(base.join("override/preview.png")).unwrap(),
            b"\x89PNG\r\n\x1a\n1234"
        );
        assert!(Path::new(extracted.yaml_path.as_ref().unwrap()).exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}

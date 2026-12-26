//! binfab(Trove 的二进制键值容器)最小解析器。
//!
//! 布局(与 web 后端 BinFabParser 一致):
//! `3E AE | varint 条目数 | 00 | 每条: varint 序号 | 08 | varint 键长 | 键 |
//! 18 | varint 值长 | 值 | BE 03 08 00 08 1E`(部分文件尾部还有额外记录)

use crate::config::eq_fold;

pub struct BinFabEntry {
    pub key: String,
    pub value: String,
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn byte(&mut self) -> Option<u8> {
        if self.pos >= self.data.len() {
            return None;
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Some(b)
    }

    fn varint(&mut self) -> Option<i64> {
        let mut result: i64 = 0;
        let mut shift = 0u32;
        loop {
            let b = self.byte()?;
            result |= ((b & 0x7F) as i64) << shift;
            if b & 0x80 == 0 {
                return Some(result);
            }
            shift += 7;
            if shift > 28 {
                return None;
            }
        }
    }

    fn str_of(&mut self, n: usize) -> Option<String> {
        if self.pos + n > self.data.len() {
            return None;
        }
        let s = String::from_utf8_lossy(&self.data[self.pos..self.pos + n]).to_string();
        self.pos += n;
        Some(s)
    }

    fn expect(&mut self, expected: &[u8]) -> bool {
        if self.pos + expected.len() > self.data.len() {
            return false;
        }
        if &self.data[self.pos..self.pos + expected.len()] != expected {
            return false;
        }
        self.pos += expected.len();
        true
    }
}

/// 解析 binfab 键值表
pub fn parse_binfab(data: &[u8]) -> Result<Vec<BinFabEntry>, String> {
    let mut c = Cursor { data, pos: 0 };
    if c.byte() != Some(0x3E) || c.byte() != Some(0xAE) {
        return Err("binfab 文件头无效".to_string());
    }
    let total = c.varint().ok_or("binfab 条目数无效")?;
    if !(0..=1_000_000).contains(&total) {
        return Err("binfab 条目数无效".to_string());
    }
    if c.byte().is_none() {
        return Err("binfab 截断".to_string());
    }
    let end_marker = [0xBE, 0x03, 0x08, 0x00, 0x08, 0x1E];
    let mut out = Vec::with_capacity(total as usize);
    for _ in 0..total {
        c.varint().ok_or("binfab 序号无效")?;
        if c.byte() != Some(0x08) {
            return Err("binfab 键标记无效".to_string());
        }
        let key_len = c.varint().ok_or("binfab 键长无效")?;
        if key_len < 0 {
            return Err("binfab 键长无效".to_string());
        }
        let key = c.str_of(key_len as usize).ok_or("binfab 字符串越界")?;
        if c.byte() != Some(0x18) {
            return Err("binfab 值标记无效".to_string());
        }
        let val_len = c.varint().ok_or("binfab 值长无效")?;
        if val_len < 0 {
            return Err("binfab 值长无效".to_string());
        }
        let value = c.str_of(val_len as usize).ok_or("binfab 字符串越界")?;
        if !c.expect(&end_marker) {
            return Err("binfab 条目尾部无效".to_string());
        }
        out.push(BinFabEntry { key, value });
    }
    Ok(out)
}

/// 从 `langid.binfab` 中取 `$LanguageName`(保留原始值,包括补丁版本后缀)
pub fn language_name_from_lang_id(data: &[u8]) -> String {
    let entries = match parse_binfab(data) {
        Ok(e) => e,
        Err(_) => return String::new(),
    };
    for e in entries {
        if eq_fold(&e.key, "$LanguageName") || eq_fold(&e.key, "LanguageName") {
            return e.value.trim().to_string();
        }
    }
    String::new()
}

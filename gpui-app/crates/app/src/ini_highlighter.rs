//! cfg(INI) 轻量语法高亮:实现 gpui-base 的 [`InputHighlighter`]。
//!
//! gpui-component 内置高亮语言无 INI(只有 go/html/js/json/kotlin/lua/md/php/
//! rust/ts/zig),而 cfg 文件 ≤64KB 且格式简单,按行全量解析足够:
//! `[节]` 金色加粗 / `键=` 主色 / 注释灰斜体 / 值默认。
//!
//! 颜色在工厂创建时按当前皮肤定格;编辑中切主题需重开编辑器刷新(可接受)。

use std::ops::Range;

use gpui_kit::base::input::{FoldRange, InputEdit, InputHighlighter};
use gpui_kit::gpui::{FontStyle, HighlightStyle, Hsla};
use gpui_kit::{SharedString, Window};
use ropey::Rope;

use crate::theme::Palette;

/// 高亮用色(皮肤快照)。
#[derive(Clone, Copy)]
pub(crate) struct IniColors {
    pub section: Hsla,
    pub key: Hsla,
    pub comment: Hsla,
    pub ty: Hsla,
}

impl IniColors {
    pub(crate) fn from_palette(p: &Palette) -> Self {
        Self {
            section: p.accent_text,
            key: p.ink,
            comment: p.ink3,
            ty: p.sky_text,
        }
    }
}

pub(crate) struct IniHighlighter {
    colors: IniColors,
    as3: bool,
    /// 解析出的着色区间(按偏移升序、互不重叠)
    spans: Vec<(Range<usize>, HighlightStyle)>,
}

impl IniHighlighter {
    pub(crate) fn new(colors: IniColors) -> Self {
        Self {
            colors,
            as3: false,
            spans: Vec::new(),
        }
    }

    #[cfg(feature = "swf")]
    pub(crate) fn as3(colors: IniColors) -> Self {
        Self { as3: true, ..Self::new(colors) }
    }

    fn reparse(&mut self, text: &Rope) {
        let s = text.to_string();
        let (section_style, key_style, comment_style) = {
            let mut section = HighlightStyle::default();
            section.color = Some(self.colors.section);
            section.font_weight = Some(crate::widgets::W600);
            let mut key = HighlightStyle::default();
            key.color = Some(self.colors.key);
            key.font_weight = Some(crate::widgets::W550);
            let mut comment = HighlightStyle::default();
            comment.color = Some(self.colors.comment);
            comment.font_style = Some(FontStyle::Italic);
            (section, key, comment)
        };

        let mut spans = Vec::new();
        if self.as3 {
            let ty_style = HighlightStyle {
                color: Some(self.colors.ty),
                ..Default::default()
            };
            static TOKENS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            let tokens = TOKENS.get_or_init(|| regex::Regex::new(concat!(
                r#"//[^\n]*|(?s:/\*.*?\*/)|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|"#,
                r"\b(?:package|import|class|interface|extends|implements|public|private|internal|protected|static|override|final|dynamic|function|var|const|return|if|else|switch|case|default|break|continue|for|each|while|do|new|this|super|try|catch|finally|throw|in|as|is|typeof|void|true|false|null|undefined|get|set|int|uint|[A-Z][a-zA-Z0-9_]*|0x[\da-fA-F]+|\d+(?:\.\d+)?)\b"
            )).unwrap());
            self.spans = tokens.find_iter(&s).map(|m| {
                let tok = m.as_str();
                let b0 = tok.as_bytes()[0];
                let style = match b0 {
                    b'/' => comment_style,
                    b'"' | b'\'' | b'0'..=b'9' => key_style,
                    b'A'..=b'Z' => {
                        // ALL_CAPS constants (e.g. SETTINGS) stay default; PascalCase types get sky_text.
                        if tok.len() > 1
                            && tok.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                        {
                            HighlightStyle::default()
                        } else {
                            ty_style
                        }
                    }
                    _ => match tok {
                        "int" | "uint" | "void" => ty_style,
                        _ => section_style,
                    },
                };
                (m.range(), style)
            }).collect();
            return;
        }
        let mut off = 0usize;
        for line in s.split('\n') {
            let len = line.len();
            let trimmed = line.trim_start();
            let lead = line.len() - trimmed.len();
            if trimmed.starts_with(';') || trimmed.starts_with('#') {
                spans.push((off..off + len, comment_style));
            } else if trimmed.starts_with('[') && trimmed.trim_end().ends_with(']') {
                spans.push((off..off + len, section_style));
            } else if let Some(eq) = trimmed.find('=') {
                // 只给「键=」上色,值保持默认
                spans.push((off + lead..off + lead + eq + 1, key_style));
            }
            off += len + 1; // 行尾 \n(cfg 均为 \n 换行)
        }
        self.spans = spans;
    }
}

impl InputHighlighter for IniHighlighter {
    fn language(&self) -> SharedString {
        SharedString::from(if self.as3 { "as3" } else { "ini" })
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut gpui_kit::Context<gpui_kit::base::input::EditorState>,
    ) {
        self.reparse(text);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        _resolver: &dyn gpui_kit::base::input::HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        // 全覆盖:无语义样式的区间填 default(编辑器约定)
        let mut out = Vec::new();
        let mut cursor = range.start;
        let first = self.spans.partition_point(|(span, _)| span.end <= range.start);
        for (r, style) in &self.spans[first..] {
            if r.end <= range.start {
                continue;
            }
            if r.start >= range.end {
                break;
            }
            let s = r.start.max(range.start);
            let e = r.end.min(range.end);
            if s > cursor {
                out.push((cursor..s, HighlightStyle::default()));
            }
            out.push((s..e, *style));
            cursor = e;
        }
        if cursor < range.end {
            out.push((cursor..range.end, HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        let mut ranges = Vec::new();
        let src = text.to_string();
        if self.as3 {
            // Match `{` .. `}` across lines, skipping comments and quoted strings.
            let mut stack: Vec<usize> = Vec::new();
            let mut line = 0usize;
            let bytes = src.as_bytes();
            let mut i = 0usize;
            let mut quote: u8 = 0;
            let mut in_line_comment = false;
            let mut in_block_comment = false;
            while i < bytes.len() {
                let b = bytes[i];
                if b == b'\n' {
                    line += 1;
                    in_line_comment = false;
                    i += 1;
                    continue;
                }
                if in_line_comment {
                    i += 1;
                    continue;
                }
                if in_block_comment {
                    if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                        in_block_comment = false;
                        i += 2;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if quote != 0 {
                    if b == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b == quote {
                        quote = 0;
                    }
                    i += 1;
                    continue;
                }
                if b == b'/' && i + 1 < bytes.len() {
                    if bytes[i + 1] == b'/' {
                        in_line_comment = true;
                        i += 2;
                        continue;
                    }
                    if bytes[i + 1] == b'*' {
                        in_block_comment = true;
                        i += 2;
                        continue;
                    }
                }
                match b {
                    b'"' | b'\'' => quote = b,
                    b'{' => stack.push(line),
                    b'}' => {
                        if let Some(start) = stack.pop() {
                            if line > start {
                                ranges.push(FoldRange::new(start, line));
                            }
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            ranges.sort_by_key(|r| (r.start_line, r.end_line));
        } else {
            // INI/cfg: fold `[section]` blocks to the last non-empty line before the next section.
            let mut current_start: Option<usize> = None;
            let mut last_non_empty = 0usize;
            for (line_idx, raw) in src.split('\n').enumerate() {
                let trimmed = raw.trim();
                if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() > 2 {
                    if let Some(start) = current_start {
                        if last_non_empty > start {
                            ranges.push(FoldRange::new(start, last_non_empty));
                        }
                    }
                    current_start = Some(line_idx);
                    last_non_empty = line_idx;
                } else if !trimmed.is_empty() {
                    last_non_empty = line_idx;
                }
            }
            if let Some(start) = current_start {
                if last_non_empty > start {
                    ranges.push(FoldRange::new(start, last_non_empty));
                }
            }
        }
        ranges
    }
}

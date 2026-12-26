//! `flash.helpers.GraphTextWriter` / `HighlightedTextWriter` as used for
//! plain-text export (`hilight=false`): the only state that reaches the text
//! is the string buffer, the "at line start" flag, the indent level and the
//! current line length.
//!
//! `CodeFormatting` defaults: `newLineChars = "\r\n"`, `indentString = "   "`,
//! `beginBlockOnNewLine = true`, no space before parentheses,
//! `maxScriptLineLength = 1000`.

/// Serialized FD ActionScript follows FFDec's UTF-8/CRLF export, even on
/// systems whose default newlines differ. Rendered class fragments can
/// already contain CRLF, so only add CR before a *bare* LF.
pub fn export_crlf(source: &str) -> std::borrow::Cow<'_, str> {
    let bytes = source.as_bytes();
    let bare_lf = |index: usize| index == 0 || bytes[index - 1] != b'\r';
    if !source.match_indices('\n').any(|(index, _)| bare_lf(index)) {
        return std::borrow::Cow::Borrowed(source);
    }

    let mut written = String::with_capacity(source.len());
    let mut start = 0;
    for (index, _) in source.match_indices('\n') {
        if bare_lf(index) {
            written.push_str(&source[start..index]);
            written.push('\r');
            start = index;
        }
    }
    written.push_str(&source[start..]);
    std::borrow::Cow::Owned(written)
}

#[cfg(test)]
mod export_tests {
    #[test]
    fn crlf_serialization_preserves_existing_crlf_and_utf8() {
        let input = "\n// café\r\nfirst\n\nlast\r\n";
        let expected = "\r\n// café\r\nfirst\r\n\r\nlast\r\n";
        assert_eq!(super::export_crlf(input), expected);
        assert!(matches!(super::export_crlf(expected), std::borrow::Cow::Borrowed(_)));
    }
}

/// `CodeFormatting` (configuration defaults).
#[derive(Clone, Copy)]
pub struct Formatting {
    pub new_line_chars: &'static str,
    pub indent_string: &'static str,
    pub begin_block_on_new_line: bool,
    pub space_before_call_parentheses: bool,
    pub space_before_call_empty_parentheses: bool,
    pub space_before_if_parentheses: bool,
    pub space_before_while_parentheses: bool,
    pub space_before_catch_parentheses: bool,
    pub space_before_switch_parentheses: bool,
    pub space_before_for_parentheses: bool,
    pub space_before_for_each_parentheses: bool,
    /// `Configuration.maxScriptLineLength`.
    pub max_script_line_length: usize,
}

impl Default for Formatting {
    fn default() -> Formatting {
        Formatting {
            new_line_chars: "\r\n",
            indent_string: "   ",
            begin_block_on_new_line: true,
            space_before_call_parentheses: false,
            space_before_call_empty_parentheses: false,
            space_before_if_parentheses: false,
            space_before_while_parentheses: false,
            space_before_catch_parentheses: false,
            space_before_switch_parentheses: false,
            space_before_for_parentheses: false,
            space_before_for_each_parentheses: false,
            max_script_line_length: 1000,
        }
    }
}

/// Trait-initializer constants of `GraphTextWriter`.
pub mod trait_init {
    pub const INSTANCE: i32 = -1;
    pub const CLASS: i32 = -2;
    pub const SCRIPT: i32 = -3;
    pub const UNKNOWN: i32 = -4;
}

/// `HighlightedTextWriter(formatting, hilight=false, indent)`.
pub struct Writer {
    sb: String,
    new_line: bool,
    indent: i32,
    line_length: usize,
    pub fmt: Formatting,
    /// `startOffset` / `endOffset` depth (no text effect).
    offsets: usize,
}

impl Writer {
    pub fn new(fmt: Formatting, indent: i32) -> Writer {
        Writer { sb: String::new(), new_line: true, indent, line_length: 0, fmt, offsets: 0 }
    }

    fn append_to_sb(&mut self, s: &str) {
        if self.new_line {
            self.new_line = false;
            self.append_indent();
        }
        self.sb.push_str(s);
    }

    fn append_indent(&mut self) {
        for _ in 0..self.indent {
            self.sb.push_str(self.fmt.indent_string);
        }
    }

    /// `append(String)`.
    pub fn append(&mut self, s: &str) -> &mut Writer {
        self.line_length += s.encode_utf16().count();
        self.append_to_sb(s);
        self
    }

    /// `append(char)`.
    pub fn append_char(&mut self, c: char) -> &mut Writer {
        let mut buf = [0u8; 4];
        self.append(c.encode_utf8(&mut buf))
    }

    /// `appendNoHilight(String)`.
    pub fn append_no_hilight(&mut self, s: &str) -> &mut Writer {
        self.line_length += s.encode_utf16().count();
        self.append_to_sb(s);
        self
    }

    /// `hilightSpecial(text, ...)`: appends the text verbatim without
    /// highlighting.
    pub fn special(&mut self, text: &str) -> &mut Writer {
        self.append_no_hilight(text)
    }

    pub fn indent(&mut self) -> &mut Writer {
        self.indent += 1;
        self
    }

    pub fn unindent(&mut self) -> &mut Writer {
        self.indent -= 1;
        self
    }

    pub fn new_line(&mut self) -> &mut Writer {
        let nl = self.fmt.new_line_chars;
        self.append_to_sb(nl);
        self.new_line = true;
        self.line_length = 0;
        self
    }

    /// `getLength()`: UTF-16 length of the buffer.
    pub fn len(&self) -> usize {
        self.sb.encode_utf16().count()
    }

    pub fn is_empty(&self) -> bool {
        self.sb.is_empty()
    }

    pub fn get_indent(&self) -> i32 {
        self.indent
    }

    pub fn start_offset(&mut self) -> &mut Writer {
        self.offsets += 1;
        self
    }

    pub fn end_offset(&mut self) -> &mut Writer {
        self.offsets = self.offsets.saturating_sub(1);
        self
    }

    /// `startBlock("{")`.
    pub fn start_block(&mut self) -> &mut Writer {
        if self.fmt.begin_block_on_new_line {
            self.new_line();
        } else {
            self.append(" ");
        }
        self.append("{").new_line();
        self.indent();
        self
    }

    /// `startBlockNoNewLine()`.
    pub fn start_block_no_new_line(&mut self) -> &mut Writer {
        if self.fmt.begin_block_on_new_line {
            self.new_line();
        } else {
            self.append(" ");
        }
        self.append("{")
    }

    /// `endBlock("}")`.
    pub fn end_block(&mut self) -> &mut Writer {
        self.unindent();
        self.append("}")
    }

    pub fn space(&mut self) -> &mut Writer {
        self.append(" ")
    }

    /// `allowWrapHere()`.
    pub fn allow_wrap_here(&mut self) -> &mut Writer {
        if self.fmt.max_script_line_length > 0 && self.line_length > self.fmt.max_script_line_length {
            self.new_line();
        }
        self
    }

    /// `spaceBeforeCallParenthesis(argCount)`.
    pub fn space_before_call_parenthesis(&mut self, arg_count: usize) -> &mut Writer {
        if arg_count > 0 {
            if self.fmt.space_before_call_parentheses {
                self.space();
            }
        } else if self.fmt.space_before_call_empty_parentheses {
            self.space();
        }
        self
    }

    /// `toString()`.
    pub fn to_string(&self) -> String {
        self.sb.clone()
    }

    pub fn as_str(&self) -> &str {
        &self.sb
    }
}

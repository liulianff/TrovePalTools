//! Minimal streaming XML writer matching the XFL dialect: no XML
//! declaration, 2-space indent, text runs kept inline, attribute
//! escaping identical to FFDec's `XFLXmlWriter`
//! (`& < > " ' \r \n` escaped, everything else verbatim).

#[derive(Debug)]
pub struct Xml {
    buf: String,
    stack: Vec<Elem>,
}

#[derive(Debug)]
struct Elem {
    name: String,
    /// Start tag has been closed with `>` (content may follow).
    opened: bool,
    /// At least one child element was written under this element; the
    /// closing tag goes on its own line in that case.
    has_element_children: bool,
}

impl Default for Xml {
    fn default() -> Self {
        Self::new()
    }
}

impl Xml {
    pub fn new() -> Self {
        Xml {
            buf: String::new(),
            stack: Vec::new(),
        }
    }

    fn indent(&mut self, depth: usize) {
        for _ in 0..depth {
            self.buf.push_str("  ");
        }
    }

    pub fn start(&mut self, name: &str) {
        if let Some(top) = self.stack.last_mut() {
            if !top.opened {
                self.buf.push('>');
                top.opened = true;
            }
            top.has_element_children = true;
            self.buf.push('\n');
            self.indent(self.stack.len());
        }
        self.buf.push('<');
        self.buf.push_str(name);
        self.stack.push(Elem {
            name: name.to_string(),
            opened: false,
            has_element_children: false,
        });
    }

    /// `<name .../>` written in one call; attributes still attach to it.
    pub fn empty(&mut self, name: &str) {
        self.start(name);
        self.end();
    }

    pub fn attr(&mut self, name: &str, value: &str) {
        debug_assert!(!self.stack.is_empty());
        self.buf.push(' ');
        self.buf.push_str(name);
        self.buf.push_str("=\"");
        push_escaped(&mut self.buf, value);
        self.buf.push('"');
    }

    pub fn attr_s(&mut self, name: &str, value: impl AsRef<str>) {
        self.attr(name, value.as_ref());
    }

    pub fn attr_int(&mut self, name: &str, value: i64) {
        self.attr(name, &value.to_string());
    }

    pub fn attr_bool(&mut self, name: &str, value: bool) {
        self.attr(name, if value { "true" } else { "false" });
    }

    /// Shortest round-trip float rendering (`0.1220703125`, `1`, `-3.5`).
    pub fn attr_f64(&mut self, name: &str, value: f64) {
        self.attr(name, &fmt_f64(value));
    }

    pub fn end(&mut self) {
        let top = self.stack.pop().expect("end() without start()");
        if top.opened {
            if top.has_element_children {
                self.buf.push('\n');
                self.indent(self.stack.len());
            }
            self.buf.push_str("</");
            self.buf.push_str(&top.name);
            self.buf.push('>');
        } else {
            self.buf.push_str("/>");
        }
    }

    pub fn text(&mut self, s: &str) {
        if let Some(top) = self.stack.last_mut() {
            if !top.opened {
                self.buf.push('>');
                top.opened = true;
            }
        }
        push_escaped(&mut self.buf, s);
    }

    /// Verbatim content (pre-rendered fragments such as shape XML),
    /// preceded by a newline + indent matching the current depth.
    pub fn raw_indented(&mut self, s: &str) {
        let depth = self.stack.len();
        if let Some(top) = self.stack.last_mut() {
            if !top.opened {
                self.buf.push('>');
                top.opened = true;
            }
            top.has_element_children = true;
        }
        self.buf.push('\n');
        self.indent(depth);
        self.buf.push_str(s);
    }

    pub fn finish(mut self) -> String {
        while !self.stack.is_empty() {
            self.end();
        }
        self.buf.push('\n');
        self.buf
    }
}

/// Java `Float.toString` style: integral values keep a `.0` suffix
/// (`1` → `1.0`, `0.25` → `0.25`), matching FFDec's writer output.
pub fn fmt_f64(v: f64) -> String {
    // Java Double.toString switches to scientific notation below 1e-3
    // (3.0517578125E-5).
    if v != 0.0 && v.abs() < 1e-3 {
        return format!("{v:E}");
    }
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}.0", v as i64)
    } else {
        format!("{v}")
    }
}

/// Java `Float.toString` over the value rounded to 32-bit float — the
/// short 7-digit form FFDec prints for alpha/ratio/weight
/// (`0.09019608`, `1.0`, `0.29803923`).
pub fn fmt_f32(v: f64) -> String {
    let s = format!("{:}", v as f32);
    if s.contains('.') {
        s
    } else {
        format!("{s}.0")
    }
}

fn push_escaped(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            '\r' => out.push_str("&#xD;"),
            '\n' => out.push_str("&#xA;"),
            _ => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_document() {
        let mut x = Xml::new();
        x.start("root");
        x.attr_s("a", "1");
        x.start("child");
        x.attr_f64("v", 0.5);
        x.text("hi&<there>");
        x.end();
        x.empty("leaf");
        x.end();
        let s = x.finish();
        assert_eq!(
            s,
            "<root a=\"1\">\n  <child v=\"0.5\">hi&amp;&lt;there&gt;</child>\n  <leaf/>\n</root>\n"
        );
    }

    #[test]
    fn empty_elements_inline() {
        let mut x = Xml::new();
        x.start("a");
        x.attr_s("k", "v");
        x.start("b");
        x.empty("c");
        x.end();
        x.end();
        let s = x.finish();
        assert_eq!(s, "<a k=\"v\">\n  <b>\n    <c/>\n  </b>\n</a>\n");
    }

    #[test]
    fn float_formatting() {
        // Java Float.toString style: integral values keep a decimal point.
        assert_eq!(fmt_f64(1.0), "1.0");
        assert_eq!(fmt_f64(0.1220703125), "0.1220703125");
        assert_eq!(fmt_f64(-3.5), "-3.5");
        assert_eq!(fmt_f64(2.0 / 20.0), "0.1");
    }
}

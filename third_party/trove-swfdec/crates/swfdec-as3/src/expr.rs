//! Expression AST + AS3 rendering with precedence-aware parentheses.

use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Int(i32),
    UInt(u32),
    Double(String), // pre-rendered shortest form
    Str(String),
    True,
    False,
    Null,
    Undefined,
    This,
    Global,
    Local(usize),
    /// Unqualified name (findpropstrict/getlex resolved through the pool).
    Name(String),
    /// obj.name
    Prop(Box<Expr>, String),
    /// obj[key]
    Index(Box<Expr>, Box<Expr>),
    /// base(args)
    Call(Box<Expr>, Vec<Expr>),
    /// super.name(args)
    CallSuper(String, Vec<Expr>),
    /// new Name(args)
    Construct(String, Vec<Expr>),
    /// new Cls(args) where Cls is an arbitrary expression (rare)
    NewExpr(Box<Expr>, Vec<Expr>),
    NewObject(Vec<(String, Expr)>),
    NewArray(Vec<Expr>),
    BinOp(&'static str, Box<Expr>, Box<Expr>),
    UnOp(&'static str, Box<Expr>),
    PostOp(&'static str, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    /// x as T
    As(Box<Expr>, String),
    /// x is T
    Is(Box<Expr>, String),
    /// x in o
    In(Box<Expr>, Box<Expr>),
    InstanceOf(Box<Expr>, Box<Expr>),
    TypeOf(Box<Expr>),
    /// delete obj.name
    Delete(String, Box<Expr>),
    /// Fallback: raw source text produced elsewhere.
    Raw(String),
}

/// Binary operator precedence (higher binds tighter).
fn prec(op: &str) -> u8 {
    match op {
        "*" | "/" | "%" => 10,
        "+" | "-" => 9,
        "<<" | ">>" | ">>>" => 8,
        "<" | ">" | "<=" | ">=" | "is" | "as" | "in" | "instanceof" => 7,
        "==" | "!=" | "===" | "!==" => 6,
        "&" => 5,
        "^" => 4,
        "|" => 3,
        "&&" => 2,
        "||" => 1,
        _ => 0,
    }
}

impl Expr {
    /// Renders as an AS3 expression; `parent_prec` is the minimum precedence
    /// that does not need parentheses around this expression.
    pub fn render(&self, out: &mut String, parent_prec: u8) {
        match self {
            Expr::Int(v) => {
                let _ = write!(out, "{v}");
            }
            Expr::UInt(v) => {
                let _ = write!(out, "{v}");
            }
            Expr::Double(s) => out.push_str(s),
            Expr::Str(s) => render_string_literal(out, s),
            Expr::True => out.push_str("true"),
            Expr::False => out.push_str("false"),
            Expr::Null => out.push_str("null"),
            Expr::Undefined => out.push_str("undefined"),
            Expr::This => out.push_str("this"),
            Expr::Global => out.push_str("global"),
            Expr::Local(n) => {
                if *n == 0 {
                    out.push_str("this");
                } else {
                    let _ = write!(out, "_loc{n}_");
                }
            }
            Expr::Name(s) => out.push_str(s),
            Expr::Prop(base, name) => {
                base.render(out, 11);
                let _ = write!(out, ".{name}");
            }
            Expr::Index(base, key) => {
                base.render(out, 11);
                out.push('[');
                key.render(out, 0);
                out.push(']');
            }
            Expr::Call(base, args) => {
                base.render(out, 11);
                out.push('(');
                render_args(out, args);
                out.push(')');
            }
            Expr::CallSuper(name, args) => {
                if name.is_empty() {
                    out.push_str("super(");
                } else {
                    let _ = write!(out, "super.{name}(");
                }
                render_args(out, args);
                out.push(')');
            }
            Expr::Construct(name, args) => {
                let _ = write!(out, "new {name}(");
                render_args(out, args);
                out.push(')');
            }
            Expr::NewExpr(base, args) => {
                out.push_str("new ");
                base.render(out, 11);
                out.push('(');
                render_args(out, args);
                out.push(')');
            }
            Expr::NewObject(props) => {
                out.push('{');
                for (i, (k, v)) in props.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "\"{k}\":");
                    v.render(out, 0);
                }
                out.push('}');
            }
            Expr::NewArray(items) => {
                out.push('[');
                render_args(out, items);
                out.push(']');
            }
            Expr::BinOp(op, a, b) => {
                let p = prec(op);
                if p < parent_prec {
                    out.push('(');
                }
                // left-associative: same-prec LEFT operand needs no parens,
                // same-prec RIGHT operand does
                a.render(out, p);
                let _ = write!(out, " {op} ");
                b.render(out, p + 1);
                if p < parent_prec {
                    out.push(')');
                }
            }
            Expr::UnOp(op, a) => {
                // prefix ops bind tighter than arithmetic
                if parent_prec > 11 {
                    out.push('(');
                }
                let _ = write!(out, "{op}");
                a.render(out, 11);
                if parent_prec > 11 {
                    out.push(')');
                }
            }
            Expr::PostOp(op, a) => {
                if parent_prec > 11 {
                    out.push('(');
                }
                a.render(out, 11);
                let _ = write!(out, "{op}");
                if parent_prec > 11 {
                    out.push(')');
                }
            }
            Expr::Ternary(c, a, b) => {
                // lowest-precedence: parentheses only inside a larger
                // expression (assignment right-hand side needs none)
                if parent_prec > 1 {
                    out.push('(');
                }
                c.render(out, 1);
                out.push_str(" ? ");
                a.render(out, 0);
                out.push_str(" : ");
                b.render(out, 0);
                if parent_prec > 1 {
                    out.push(')');
                }
            }
            Expr::As(a, t) => {
                if parent_prec > 7 {
                    out.push('(');
                }
                a.render(out, 8);
                let _ = write!(out, " as {t}");
                if parent_prec > 7 {
                    out.push(')');
                }
            }
            Expr::Is(a, t) => {
                if parent_prec > 7 {
                    out.push('(');
                }
                a.render(out, 8);
                let _ = write!(out, " is {t}");
                if parent_prec > 7 {
                    out.push(')');
                }
            }
            Expr::In(a, o) => {
                if parent_prec > 7 {
                    out.push('(');
                }
                a.render(out, 8);
                let _ = write!(out, " in ");
                o.render(out, 8);
                if parent_prec > 7 {
                    out.push(')');
                }
            }
            Expr::InstanceOf(a, o) => {
                if parent_prec > 7 {
                    out.push('(');
                }
                a.render(out, 8);
                let _ = write!(out, " instanceof ");
                o.render(out, 8);
                if parent_prec > 7 {
                    out.push(')');
                }
            }
            Expr::TypeOf(a) => {
                let _ = write!(out, "typeof ");
                a.render(out, 12);
            }
            Expr::Delete(name, base) => {
                let _ = write!(out, "delete ");
                if !name.is_empty() {
                    let _ = write!(out, "{name}.");
                }
                base.render(out, 11);
            }
            Expr::Raw(s) => out.push_str(s),
        }
    }

    pub fn to_source(&self) -> String {
        let mut s = String::new();
        self.render(&mut s, 0);
        s
    }
}

fn render_args(out: &mut String, args: &[Expr]) {
    // FFDec dialect: call arguments have no space after the comma
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        a.render(out, 0);
    }
}

fn render_string_literal(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Statements produced by the structure phase.
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    /// Expression statement (includes assignments via BinOp "=").
    Expr(Expr),
    Return(Option<Expr>),
    Throw(Expr),
    VarDecl(usize), // local register declaration
    /// FFDec-style declaration at first assignment: `var _locN_:T = init;`
    LocalDecl {
        r: usize,
        ty: String,
        init: Option<Expr>,
    },
    /// Named declaration (activation-scope slots): `var name:Type = init;`
    VarDeclNamed {
        name: String,
        ty: String,
        init: Option<Expr>,
    },
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Vec<Stmt>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    /// `for each (var in iter)` — reconstructed from the hasnext2 loop idiom.
    ForEach {
        var: Expr,
        iter: Expr,
        body: Vec<Stmt>,
    },
    /// `switch (subject) { case V: … break; … default: … }` — values carry
    /// the case constants; arms hold the statements *after* the implicit
    /// break removal (fallthrough arms share the next arm's body).
    Switch {
        subject: Expr,
        cases: Vec<(i64, Vec<Stmt>)>,
        default: Option<Vec<Stmt>>,
    },
    Break,
    Continue,
    /// try { … } catch (v:T) { … } …
    Try {
        try_body: Vec<Stmt>,
        catches: Vec<(String, String, Vec<Stmt>)>,
    },
    /// Fallback: decompiled fragment with labels.
    Raw(String),
    Comment(String),
}

/// FFDec-dialect statement rendering: 3-space indent steps, Allman braces,
/// `if(cond)` without space, `else`/`else if` on their own lines.
pub fn render_stmts(out: &mut String, stmts: &[Stmt], indent: usize) {
    for s in stmts {
        render_stmt(out, s, indent);
    }
}

/// Negates a condition the way FFDec prints it: `!!x → x`, comparison
/// inverses (`!(a==b) → a!=b`, `!(a<b) → a>=b`, …), otherwise `!(…)`.
pub fn negate(cond: Expr) -> Expr {
    match cond {
        Expr::UnOp("!", inner) => *inner,
        Expr::BinOp("==", a, b) => Expr::BinOp("!=", a, b),
        Expr::BinOp("!=", a, b) => Expr::BinOp("==", a, b),
        Expr::BinOp("<", a, b) => Expr::BinOp(">=", a, b),
        Expr::BinOp(">=", a, b) => Expr::BinOp("<", a, b),
        Expr::BinOp(">", a, b) => Expr::BinOp("<=", a, b),
        Expr::BinOp("<=", a, b) => Expr::BinOp(">", a, b),
        Expr::BinOp("===", a, b) => Expr::BinOp("!==", a, b),
        Expr::BinOp("!==", a, b) => Expr::BinOp("===", a, b),
        Expr::True => Expr::False,
        Expr::False => Expr::True,
        other => Expr::UnOp("!", Box::new(other)),
    }
}

fn render_stmt(out: &mut String, s: &Stmt, indent: usize) {
    let pad = "   ".repeat(indent);
    match s {
        Stmt::VarDeclNamed { name, ty, init } => {
            match init {
                Some(v) => {
                    let src = v.to_source();
                    if src.contains('\n') {
                        // multiline initializer (nested function literal):
                        // first line continues the `var` statement, body
                        // lines carry their own indent
                        let _ = write!(out, "{pad}var {name}:{ty} = ");
                        let lines: Vec<&str> = src.split('\n').collect();
                        for (k, line) in lines.iter().enumerate() {
                            if k > 0 {
                                let _ = write!(out, "{pad}");
                            }
                            let _ = write!(out, "{line}");
                            if k + 1 < lines.len() {
                                out.push('\n');
                            }
                        }
                        out.push_str(";\n");
                    } else {
                        let _ = writeln!(out, "{pad}var {name}:{ty} = {src};");
                    }
                }
                None => {
                    let _ = writeln!(out, "{pad}var {name}:{ty};");
                }
            }
        }
        Stmt::Expr(e) => {
            // 跳过 catch scope 对象的搬运语句(newcatch/newactivation 内部细节)
            if let Expr::Raw(r) = e {
                if r.starts_with("__catch") || r == "__activation__" {
                    return;
                }
            }
            // skip activation-object bookkeeping ()
            if let Expr::BinOp("=", _, value) = e {
                if matches!(&**value, Expr::Raw(r) if r == "__activation__") {
                    return;
                }
            }
            // compound assignment (FFDec dialect): x = x + v → x += v
            if let Expr::BinOp("=", target, value) = e {
                if let Expr::BinOp(op, left, right) = &**value {
                    if matches!(
                        *op,
                        "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>"
                    ) && **left == **target
                    {
                        // FFDec: x = x + 1 → x++; x = x - 1 → x--
                        if matches!(**right, Expr::Int(1)) && (*op == "+" || *op == "-") {
                            let inc = if *op == "+" { "++" } else { "--" };
                            let _ = writeln!(out, "{pad}{}{inc};", target.to_source());
                            return;
                        }
                        let _ = writeln!(out, "{pad}{} {op}= {};", target.to_source(), right.to_source());
                        return;
                    }
                }
            }
            let src = e.to_source();
            if src.contains('\n') {
                // multiline raw (nested function literal): re-indent each
                // line by the statement pad; the trailing `;` stays glued
                // to the final line (`};`)
                let lines: Vec<&str> = src.split('\n').collect();
                for (k, line) in lines.iter().enumerate() {
                    let _ = write!(out, "{pad}{line}");
                    if k + 1 < lines.len() {
                        out.push('\n');
                    }
                }
                out.push_str(";\n");
                return;
            }
            let _ = writeln!(out, "{pad}{};", e.to_source());
        }
        Stmt::Return(e) => match e {
            Some(e) => {
                let _ = writeln!(out, "{pad}return {};", e.to_source());
            }
            None => {
                let _ = writeln!(out, "{pad}return;");
            }
        },
        Stmt::Throw(e) => {
            let _ = writeln!(out, "{pad}throw {};", e.to_source());
        }
        Stmt::VarDecl(n) => {
            if *n != 0 {
                let _ = writeln!(out, "{pad}var _loc{n}_:*;");
            }
        }
        Stmt::LocalDecl { r, ty, init } => {
            if *r != 0 {
                match init {
                    Some(v) => {
                        let _ = writeln!(out, "{pad}var _loc{r}_:{ty} = {};", v.to_source());
                    }
                    None => {
                        let _ = writeln!(out, "{pad}var _loc{r}_:{ty};");
                    }
                }
            }
        }
        Stmt::If {
            cond,
            then_body,
            else_body,
        } => {
            // empty then + filled else → negated if (FFDec canonical form);
            // both empty → the branch carried no code, drop it
            if then_body.is_empty() && else_body.is_empty() {
                return;
            }
            let (cond, then_body, else_body) = if then_body.is_empty() {
                (negate(cond.clone()), else_body.clone(), Vec::new())
            } else {
                (cond.clone(), then_body.clone(), else_body.clone())
            };
            // FFDec: a `then` arm that never falls through (return/throw/
            // break/continue) lets the else content flow inline — no `else`
            // block is rendered
            let terminates = matches!(
                then_body.last(),
                Some(Stmt::Return(_)) | Some(Stmt::Throw(_)) | Some(Stmt::Break) | Some(Stmt::Continue)
            );
            if terminates && !else_body.is_empty() {
                let _ = writeln!(out, "{pad}if({})", cond.to_source());
                let _ = writeln!(out, "{pad}{{");
                render_stmts(out, &then_body, indent + 1);
                let _ = writeln!(out, "{pad}}}");
                render_stmts(out, &else_body, indent);
                return;
            }
            let _ = writeln!(out, "{pad}if({})", cond.to_source());
            let _ = writeln!(out, "{pad}{{");
            render_stmts(out, &then_body, indent + 1);
            if else_body.is_empty() {
                let _ = writeln!(out, "{pad}}}");
            } else {
                // `else if` chains on one line; plain `else` is Allman
                if else_body.len() == 1 && matches!(else_body[0], Stmt::If { .. }) {
                    let _ = writeln!(out, "{pad}}}");
                    if let Stmt::If { .. } = else_body[0] {
                        render_else_if(out, &else_body[0], indent);
                    }
                } else {
                    let _ = writeln!(out, "{pad}}}");
                    let _ = writeln!(out, "{pad}else");
                    let _ = writeln!(out, "{pad}{{");
                    render_stmts(out, &else_body, indent + 1);
                    let _ = writeln!(out, "{pad}}}");
                }
            }
        }
        Stmt::While { cond, body } => {
            let _ = writeln!(out, "{pad}while({})", cond.to_source());
            let _ = writeln!(out, "{pad}{{");
            render_stmts(out, body, indent + 1);
            let _ = writeln!(out, "{pad}}}");
        }
        Stmt::ForEach { var, iter, body } => {
            let _ = writeln!(out, "{pad}for each({} in {})", var.to_source(), iter.to_source());
            let _ = writeln!(out, "{pad}{{");
            render_stmts(out, body, indent + 1);
            let _ = writeln!(out, "{pad}}}");
        }
        Stmt::Switch {
            subject,
            cases,
            default,
        } => {
            let _ = writeln!(out, "{pad}switch({})", subject.to_source());
            let _ = writeln!(out, "{pad}{{");
            // FFDec groups fallthrough cases: consecutive empty-bodied arms
            // become stacked `case V:` labels before the real arm's body.
            let mut pending: Vec<i64> = Vec::new();
            for (v, body) in cases {
                if body.is_empty() {
                    pending.push(*v);
                    continue;
                }
                pending.push(*v);
                for label in &pending {
                    let _ = writeln!(out, "{pad}   case {label}:");
                }
                pending.clear();
                let mut stmts = body.clone();
                let ends_break = matches!(stmts.last(), Some(Stmt::Break));
                if ends_break {
                    stmts.pop();
                }
                render_stmts(out, &stmts, indent + 2);
                let _ = writeln!(out, "{pad}      break;");
            }
            // labels falling into default (or out) — FFDec puts them right
            // before the default body
            if let Some(d) = default {
                for label in &pending {
                    let _ = writeln!(out, "{pad}   case {label}:");
                }
                let _ = writeln!(out, "{pad}   default:");
                pending.clear();
                let mut stmts = d.clone();
                if matches!(stmts.last(), Some(Stmt::Break)) {
                    stmts.pop();
                }
                render_stmts(out, &stmts, indent + 2);
            } else {
                for label in &pending {
                    let _ = writeln!(out, "{pad}   case {label}:");
                    let _ = writeln!(out, "{pad}      break;");
                }
            }
            let _ = writeln!(out, "{pad}}}");
        }
        Stmt::Try { try_body, catches } => {
            let _ = writeln!(out, "{pad}try");
            let _ = writeln!(out, "{pad}{{");
            render_stmts(out, try_body, indent + 1);
            let _ = writeln!(out, "{pad}}}");
            for (var, ty, body) in catches {
                let _ = writeln!(out, "{pad}catch({var}:{ty})");
                let _ = writeln!(out, "{pad}{{");
                render_stmts(out, body, indent + 1);
                let _ = writeln!(out, "{pad}}}");
            }
        }
        Stmt::Break => {
            let _ = writeln!(out, "{pad}break;");
        }
        Stmt::Continue => {
            let _ = writeln!(out, "{pad}continue;");
        }
        Stmt::Raw(text) => {
            for line in text.lines() {
                let _ = writeln!(out, "{pad}{line}");
            }
        }
        Stmt::Comment(text) => {
            let _ = writeln!(out, "{pad}// {text}");
        }
    }
}

/// Renders a single `else if(...)` continuation (FFDec chained form).
fn render_else_if(out: &mut String, s: &Stmt, indent: usize) {
    let Stmt::If {
        cond,
        then_body,
        else_body,
    } = s
    else {
        return;
    };
    let pad = "   ".repeat(indent);
    let _ = writeln!(out, "{pad}else if({})", cond.to_source());
    let _ = writeln!(out, "{pad}{{");
    render_stmts(out, then_body, indent + 1);
    if else_body.is_empty() {
        let _ = writeln!(out, "{pad}}}");
    } else if else_body.len() == 1 && matches!(else_body[0], Stmt::If { .. }) {
        let _ = writeln!(out, "{pad}}}");
        render_else_if(out, &else_body[0], indent);
    } else {
        let _ = writeln!(out, "{pad}}}");
        let _ = writeln!(out, "{pad}else");
        let _ = writeln!(out, "{pad}{{");
        render_stmts(out, else_body, indent + 1);
        let _ = writeln!(out, "{pad}}}");
    }
}

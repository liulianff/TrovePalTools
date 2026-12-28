//! Recover the XMLList filter idiom recognized by FFDec AVM2Graph.check.
//! The enumeration is an expression. Collapsing it before graph splitting
//! preserves live operands below the collection (receiver, activation, etc.).
use crate::insn::Insn;
use std::{borrow::Cow, collections::HashSet};
use swfdec_abc::model::{Abc, ExceptionInfo};

fn reg(i: &Insn, prefix: &str) -> Option<i64> {
    match i.name.strip_prefix(prefix)? {
        "" => i.values.first().copied(),
        n => n.parse().ok(),
    }
}

fn operand(i: &Insn, name: &str) -> Option<i64> {
    (i.name == name)
        .then(|| i.values.first().copied())
        .flatten()
}

struct Pattern {
    start: usize,
    predicate: usize,
    branch: usize,
    end: usize,
    discard: bool,
    comparison: &'static str,
    omit: Vec<usize>,
}

fn recognize(abc: &Abc, code: &[Insn], start: usize) -> Option<Pattern> {
    let c = code.get(start..)?;
    let asc = c.get(1)?.name == "coerce_a";
    let source = reg(c.get(if asc { 2 } else { 1 })?, "setlocal")?;
    let init = if asc {
        // ASC initializes the enumeration index before evaluating the XML.
        // Only cross a straight line of read-only receiver operations.
        let mut p = start;
        while p > 0
            && matches!(
                code[p - 1].name,
                "getlocal0"
                    | "getlocal1"
                    | "getlocal2"
                    | "getlocal3"
                    | "getlocal"
                    | "getscopeobject"
                    | "getlex"
                    | "getslot"
                    | "getproperty"
                    | "getdescendants"
                    | "debugline"
            )
        {
            p -= 1;
        }
        p.checked_sub(2)?
    } else {
        start + 2
    };
    if operand(code.get(init)?, "pushbyte")? != 0 {
        return None;
    }
    let index = reg(code.get(init + 1)?, "setlocal")?;
    if asc
        && code[init + 2..start]
            .iter()
            .any(|i| reg(i, "getlocal") == Some(index))
    {
        return None;
    }
    let mut t = if asc { 3 } else { 4 };
    let xml_name = if let Some(mn) = operand(c.get(t)?, "findpropstrict") {
        t += 1;
        if operand(c.get(t)?, "getproperty")? != mn {
            return None;
        }
        mn
    } else {
        operand(c.get(t)?, "getlex")?
    };
    let xml = abc.pool.multiname(xml_name as u32)?;
    if abc.pool.string(xml.name)? != "XMLList"
        || abc
            .pool
            .string(operand(c.get(t + 1)?, "pushstring")? as u32)?
            != ""
        || operand(c.get(t + 2)?, "construct")? != 1
    {
        return None;
    }
    let result = reg(c.get(t + 3)?, "setlocal")?;
    let jump = c.get(t + 4)?;
    let head = t + 5;
    if jump.name != "jump"
        || c.get(head)?.name != "label"
        || reg(c.get(head + 1)?, "getlocal")? != source
        || reg(c.get(head + 2)?, "getlocal")? != index
        || c.get(head + 3)?.name != "nextvalue"
    {
        return None;
    }
    let mut p = head + 4;
    let (value, scope) = if asc {
        let val = if c.get(p)?.name == "dup" {
            reg(c.get(p + 1)?, "setlocal")?
        } else {
            let val = reg(c.get(p)?, "setlocal")?;
            if reg(c.get(p + 1)?, "getlocal")? != val {
                return None;
            }
            val
        };
        if c.get(p + 2)?.name != "dup" {
            return None;
        }
        let scope = reg(c.get(p + 3)?, "setlocal")?;
        p += 4;
        (val, Some(scope))
    } else {
        if c.get(p)?.name != "dup" {
            return None;
        }
        let val = reg(c.get(p + 1)?, "setlocal")?;
        p += 2;
        (val, None)
    };
    let mut temps = HashSet::from([source, index, result, value]);
    if temps.len() != 4
        || scope.is_some_and(|r| !temps.insert(r))
        || temps.contains(&0)
        || c.get(p)?.name != "pushwith"
    {
        return None;
    }
    let predicate = p + 1;
    // Verify predicate arity without consuming live operands below the XML.
    let mut omit = Vec::new();
    p = predicate;
    let mut depth = 0usize;
    let mut and_target = None;
    let comparison = loop {
        let i = c.get(p)?;
        let (pop, push) = match i.name {
            "getlex" | "findpropstrict" | "findproperty" | "pushstring" | "pushbyte"
            | "pushint" => (0, 1),
            "getproperty" | "callproperty" => {
                let mn = abc.pool.multiname(*i.values.first()? as u32)?;
                let names = super::Names::new(abc);
                let extra = usize::from(names.needs_ns(mn)) + usize::from(names.needs_name(mn));
                let argc = if i.name == "callproperty" {
                    usize::try_from(*i.values.get(1)?).ok()?
                } else {
                    0
                };
                (1 + extra + argc, 1)
            }
            "equals" | "strictequals" | "greaterthan" | "add" => (2, 1),
            "not" | "convert_b" => (1, 1),
            "dup"
                if depth == 1
                    && c.get(p + 1)?.name == "iffalse"
                    && c.get(p + 2)?.name == "pop"
                    && and_target.is_none() =>
            {
                and_target = Some(c[p + 1].target()?);
                omit.extend(p..p + 3);
                depth = 0;
                p += 3;
                continue;
            }
            "iffalse" if depth == 1 => {
                if let Some(target) = and_target {
                    if target != i.offset {
                        return None;
                    }
                    break "xml_filter_and";
                }
                break "xml_filter_result";
            }
            "ifeq" if depth == 2 && and_target.is_none() => break "xml_filter_ne",
            "ifne" if depth == 2 && and_target.is_none() => break "xml_filter_eq",
            // A filter predicate may itself be an attribute assignment.
            "dup" if depth == 2 && p == predicate + 2 && c[predicate].name == "findproperty" => {
                let r = reg(c.get(p + 1)?, "setlocal")?;
                if r == 0
                    || temps.contains(&r)
                    || operand(c.get(p + 2)?, "setproperty")? != *c[predicate].values.first()?
                    || reg(c.get(p + 3)?, "getlocal")? != r
                    || operand(c.get(p + 4)?, "kill")? != r
                    || c.get(p + 5)?.name != "iffalse"
                {
                    return None;
                }
                omit.extend(p..p + 5);
                p += 5;
                break "xml_filter_assign";
            }
            // AIR folds an always-false filter branch to a jump, but
            // still increments the property once per enumerated element.
            "dup" if depth == 1 && p == predicate + 1
                && reg(&c[predicate], "getlocal").is_some()
                && c.get(p + 2)?.name == "convert_d"
                && c.get(p + 3)?.name == "increment"
                && operand(c.get(p + 4)?, "setproperty")? == operand(c.get(p + 1)?, "getproperty")? =>
            {
                omit.extend([p, p + 2, p + 3, p + 4]);
                p += 5;
                while c.get(p)?.name == "debugline" { p += 1; }
                if c.get(p)?.name != "jump" { return None; }
                break "xml_filter_inc_false";
            }
            // Retain the prefix increment even if the following test is constant.
            "dup" if depth == 1 && p == predicate + 2 => {
                let r = reg(c.get(p + 1)?, "setlocal")?;
                let val = reg(c.get(p + 4)?, "setlocal")?;
                if r == 0
                    || val == 0
                    || val == r
                    || temps.contains(&r)
                    || temps.contains(&val)
                    || c.get(p + 3)?.name != "increment"
                    || reg(c.get(p + 5)?, "getlocal")? != r
                    || reg(c.get(p + 6)?, "getlocal")? != val
                    || operand(c.get(p + 7)?, "setproperty")?
                        != operand(c.get(p + 2)?, "getproperty")?
                    || operand(c.get(p + 8)?, "kill")? != val
                    || operand(c.get(p + 9)?, "kill")? != r
                    || c.get(p + 10)?.name != "pushbyte"
                    || c.get(p + 11)?.name != "convert_b"
                    || c.get(p + 12)?.name != "iffalse"
                {
                    return None;
                }
                omit.extend([p, p + 1]);
                omit.extend(p + 3..p + 10);
                p += 12;
                break "xml_filter_inc";
            }
            _ if reg(i, "getlocal").is_some_and(|r| !temps.contains(&r)) => (0, 1),
            _ => return None,
        };
        depth = depth.checked_sub(pop)? + push;
        p += 1;
    };
    let branch = p;
    if reg(c.get(p + 1)?, "getlocal")? != result
        || reg(c.get(p + 2)?, "getlocal")? != index
        || reg(c.get(p + 3)?, "getlocal")? != value
        || abc
            .pool
            .multiname(operand(c.get(p + 4)?, "setproperty")? as u32)?
            .kind
            != swfdec_abc::model::mn_kind::MULTINAMEL
        || c.get(p + 5)?.name != "popscope"
        || c[p].target()? != c[p + 5].offset
    {
        return None;
    }
    p += 6;
    if let Some(scope) = scope {
        if operand(c.get(p)?, "kill")? != scope || operand(c.get(p + 1)?, "kill")? != value {
            return None;
        }
        p += 2;
    }
    if c.get(p)?.name != "hasnext2"
        || c[p].values != [source, index]
        || jump.target()? != c[p].offset
        || c.get(p + 1)?.name != "iftrue"
        || c[p + 1].target()? != c[head].offset
    {
        return None;
    }
    let back = p + 1;
    p += 2;
    if asc {
        if operand(c.get(p)?, "kill")? != source || operand(c.get(p + 1)?, "kill")? != index {
            return None;
        }
        p += 2;
    }
    let discard = asc && operand(c.get(p)?, "kill") == Some(result);
    if !discard && reg(c.get(p)?, "getlocal")? != result {
        return None;
    }
    if asc {
        if !discard {
            p += 1;
        }
        if operand(c.get(p)?, "kill")? != result {
            return None;
        }
    } else {
        // Without explicit kills, reject any temp read before a fresh write.
        for i in &c[p + 1..] {
            if let Some(r) = reg(i, "setlocal").or_else(|| operand(i, "kill")) {
                temps.remove(&r);
            }
            if reg(i, "getlocal").is_some_and(|r| temps.contains(&r))
                || (matches!(
                    i.name,
                    "hasnext2" | "inclocal" | "declocal" | "inclocal_i" | "declocal_i"
                ) && i.values.iter().any(|r| temps.contains(r)))
            {
                return None;
            }
        }
    }
    let first = start.min(init);
    for (ip, i) in code.iter().enumerate() {
        if [t + 4, branch, back]
            .iter()
            .chain(&omit)
            .any(|k| start + k == ip)
        {
            continue;
        }
        if i.targets
            .iter()
            .any(|&dest| dest > code[first].offset && dest <= c[p].offset)
        {
            return None;
        }
    }
    Some(Pattern {
        start: first,
        predicate: start + predicate,
        branch: start + branch,
        end: start + p,
        discard,
        comparison,
        omit: omit.into_iter().map(|ip| start + ip).collect(),
    })
}

pub(super) fn normalize(abc: &Abc, code: &mut Cow<'_, [Insn]>, exceptions: &[ExceptionInfo]) {
    let mut pos = 0;
    while pos < code.len() {
        let start = pos;
        pos += 1;
        if code[start].name != "checkfilter" {
            continue;
        }
        let Some(m) = recognize(abc, code, start) else {
            continue;
        };
        if exceptions
            .iter()
            .flat_map(|e| [e.start, e.end, e.target])
            .any(|x| code[m.start].offset < x as usize && x as usize <= code[m.end].offset)
        {
            continue;
        }
        let code = code.to_mut();
        for ip in m.start..=m.end {
            if (m.start + 2..start).contains(&ip)
                || ((m.predicate..m.branch).contains(&ip) && !m.omit.contains(&ip))
            {
                continue;
            }
            let i = &mut code[ip];
            i.op = 0x02;
            i.name = if ip == m.branch { m.comparison } else { "nop" };
            i.targets.clear();
            i.values.clear();
        }
        // ASC kills an unused result directly. Emit the expression as a
        // statement so that predicate side effects still run for each item.
        if m.discard {
            code[m.end].name = "pop";
            code[m.end].op = 0x29;
        }
        pos = m.end + 1;
    }
}

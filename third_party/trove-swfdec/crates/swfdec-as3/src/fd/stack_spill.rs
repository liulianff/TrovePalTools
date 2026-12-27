//! Lower operand-stack values that cross edges to method-local registers.
//! Only used if ordinary graph recovery leaves an unresolved pop. Reject
//! unmodelled instructions, conflicting join depths and exception edges.
use super::Names;
use crate::insn::Insn;
use std::collections::{HashMap, HashSet};
use swfdec_abc::model::{Abc, MethodBody};

fn local_op(name: &'static str, reg: usize) -> Insn {
    Insn {
        offset: 0,
        next: 0,
        op: if name == "getlocal" { 0x62 } else { 0x63 },
        name,
        values: vec![reg as i64],
        targets: vec![],
    }
}

fn effect(abc: &Abc, i: &Insn) -> Option<(usize, usize)> {
    let extra = || {
        let mn = abc.pool.multiname(*i.values.first()? as u32)?;
        let names = Names::new(abc);
        Some(usize::from(names.needs_name(mn)) + usize::from(names.needs_ns(mn)))
    };
    Some(match i.name {
        "debug" | "debugfile" | "debugline" | "label" | "nop" | "jump" | "kill" | "returnvoid" => {
            (0, 0)
        }
        "pushscope" | "pop" | "throw" | "returnvalue" | "iftrue" | "iffalse" | "setlocal"
        | "setlocal0" | "setlocal1" | "setlocal2" | "setlocal3" => (1, 0),
        "getlocal0" | "getlocal1" | "getlocal2" | "getlocal3" | "getlocal" | "pushint"
        | "pushbyte" | "pushshort" | "pushstring" | "pushtrue" | "pushfalse" | "pushnull"
        | "getlex" => (0, 1),
        "dup" => (1, 2),
        "swap" => (2, 2),
        "coerce_a" | "coerce" | "convert_i" | "decrement_i" | "increment_i" | "istype" => (1, 1),
        "add" | "subtract" | "bitxor" | "istypelate" => (2, 1),
        "ifeq" | "ifne" | "ifle" | "ifgt" | "ifge" | "iflt" | "ifnge" | "ifnle" | "ifnlt"
        | "ifngt" => (2, 0),
        "findpropstrict" => (extra()?, 1),
        "getproperty" => (1 + extra()?, 1),
        "setproperty" => (2 + extra()?, 0),
        "callproperty" | "callpropvoid" | "constructprop" => (
            1 + extra()? + usize::try_from(*i.values.get(1)?).ok()?,
            usize::from(i.name != "callpropvoid"),
        ),
        _ => return None,
    })
}

// Preserve evaluation order by writing each live value exactly once at
// its original production point. Reserve a separate scratch for swap.
pub(super) fn lower(abc: &Abc, body: &MethodBody, code: &[Insn]) -> Option<(Vec<Insn>, usize)> {
    if !body.exceptions.is_empty() || code.is_empty() || code.len() > 2048 {
        return None;
    }
    let offset: HashMap<_, _> = code
        .iter()
        .enumerate()
        .map(|(n, i)| (i.offset, n))
        .collect();
    let entries: HashSet<_> = code
        .iter()
        .flat_map(|i| i.targets.iter().copied())
        .collect();
    let mut depths = vec![None; code.len()];
    let mut peak = 0;
    let mut work = vec![(0, 0usize)];
    while let Some((ip, d)) = work.pop() {
        let i = code.get(ip)?;
        if let Some(prev) = depths[ip] {
            if prev != d {
                return None;
            }
            continue;
        }
        depths[ip] = Some(d);
        let (pop, push) = effect(abc, i)?;
        let after = d.checked_sub(pop)? + push;
        peak = peak.max(after);
        if after > 256 {
            return None;
        }
        for target in &i.targets {
            work.push((*offset.get(target)?, after));
        }
        if !i.is_terminator() {
            work.push((ip + 1, after));
        }
    }
    let base = body.local_count as usize;
    if base > 65535 {
        return None;
    }
    let scratch = base + peak;
    let mut out = Vec::new();
    let mut remap = HashMap::new();
    let mut ip = 0;
    while ip < code.len() {
        let i = &code[ip];
        let d = depths[ip]?;
        remap.insert(i.offset, out.len());
        // A literal late-bound package constructor can be resolved without
        // splitting findpropstrict from constructprop (the receiver is scope).
        if let Some([lit, dup, find, swap, ctor]) = code.get(ip..ip + 5) {
            if lit.name == "pushstring"
                && dup.name == "dup"
                && find.name == "findpropstrict"
                && swap.name == "swap"
                && ctor.name == "constructprop"
                && ctor.values == [find.values[0], 0]
                && code[ip + 1..ip + 5]
                    .iter()
                    .all(|i| !entries.contains(&i.offset))
            {
                let mn = abc.pool.multiname(find.values[0] as u32)?;
                if mn.kind != swfdec_abc::model::mn_kind::MULTINAMEL {
                    return None;
                }
                let ns = abc.pool.ns_set(mn.ns_set)?;
                if ns.ns.len() != 1
                    || abc.pool.namespace(ns.ns[0])?.kind != swfdec_abc::model::ns_kind::PACKAGE
                {
                    return None;
                }
                let name = abc.pool.string(*lit.values.first()? as u32)?;
                if name.is_empty()
                    || !name.chars().enumerate().all(|(i, c)| {
                        c.is_ascii_alphabetic()
                            || matches!(c, '_' | '$')
                            || (i > 0 && c.is_ascii_digit())
                    })
                {
                    return None;
                }
                let mut op = ctor.clone();
                op.name = "literal_package_constructor";
                op.values[1] = lit.values[0];
                out.push(op);
                out.push(local_op("setlocal", base + d));
                ip += 5;
                continue;
            }
        }
        let (pop, push) = effect(abc, i)?;
        let slot = base + d - pop;
        match i.name {
            "dup" => {
                out.push(local_op("getlocal", slot));
                out.push(local_op("setlocal", slot + 1));
            }
            "swap" => {
                for (a, b) in [(slot, scratch), (slot + 1, slot), (scratch, slot + 1)] {
                    out.push(local_op("getlocal", a));
                    out.push(local_op("setlocal", b));
                }
            }
            "pop" => {
                // Its producer was already evaluated at the original site.
                let mut nop = i.clone();
                nop.name = "nop";
                nop.op = 2;
                out.push(nop);
            }
            "findpropstrict" if pop == 0 => {
                // Keep a lexical call on the stack until the matching call.
                let call = code.get(ip + 2)?;
                if effect(abc, &code[ip + 1])? != (0, 1)
                    || call.name != "callpropvoid"
                    || call.values != [i.values[0], 1]
                    || entries.contains(&code[ip + 1].offset)
                    || entries.contains(&call.offset)
                {
                    return None;
                }
                out.extend_from_slice(&code[ip..=ip + 2]);
                ip += 3;
                continue;
            }
            "getlocal0"
                if code
                    .get(ip + 1)
                    .is_some_and(|op| op.name == "pushscope" && !entries.contains(&op.offset)) =>
            {
                out.extend_from_slice(&code[ip..=ip + 1]);
                ip += 2;
                continue;
            }
            _ => {
                for r in slot..slot + pop {
                    out.push(local_op("getlocal", r));
                }
                out.push(i.clone());
                if push == 1 {
                    out.push(local_op("setlocal", slot));
                }
            }
        }
        ip += 1;
    }
    for (ip, i) in out.iter_mut().enumerate() {
        i.offset = ip;
        i.next = ip + 1;
        for target in &mut i.targets {
            *target = *remap.get(target)?;
        }
    }
    Some((out, peak))
}

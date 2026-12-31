//! Conservative AVM2 constant propagation within a basic block.
use super::*;
use std::collections::{HashMap, HashSet};
use swfdec_abc::read::AbcReader;

type Path<'a> = Vec<(u8, &'a str, u32)>;
#[derive(Clone, Default)]
enum Value<'a> {
    #[default]
    Unknown,
    Activation,
    Text(String),
    Integer(i64),
    Path(Path<'a>),
}
impl Value<'_> {
    fn text(self) -> Option<String> {
        match self {
            Self::Text(s) => Some(s),
            Self::Integer(i) => Some(i.to_string()),
            _ => None,
        }
    }
}
fn pop<'a>(stack: &mut Vec<Value<'a>>) -> Value<'a> {
    stack.pop().unwrap_or_default()
}

// Every branch target (including backwards edges and handlers) starts with
// unknown state. Never use the last linear assignment as a phi value.
fn boundaries(
    code: &[u8],
    handlers: &[swfdec_abc::model::ExceptionInfo],
) -> Option<HashSet<usize>> {
    let mut targets: HashSet<_> = handlers.iter().map(|e| e.target as usize).collect();
    let mut pos = 0;
    while pos < code.len() {
        let start = pos;
        let op = code[pos];
        pos += 1;
        if op == 0x1b {
            let mut r = AbcReader::new(&code[pos..]);
            targets.insert((start as i64 + r.s24().ok()? as i64) as usize);
            for _ in 0..=r.u30().ok()? {
                targets.insert((start as i64 + r.s24().ok()? as i64) as usize);
            }
            pos += r.pos();
        } else {
            let (args, len) = decode_operand_values(code, pos, opcode_def(op)?.operands).ok()?;
            pos += len;
            if matches!(op, 0x0c..=0x1a) {
                targets.insert((pos as i64 + args[0]) as usize);
            }
        }
    }
    Some(targets)
}

fn is_external(pool: &ConstantPool, path: &[(u8, &str, u32)]) -> bool {
    let q = match path {
        [(0x60, "ExternalInterface", q)] => *q,
        [(0x5d, "ExternalInterface", a), (0x66, "ExternalInterface", b)]
            if same_name(pool, *a, *b) =>
        {
            *b
        }
        _ => return false,
    };
    pool.multiname(q)
        .filter(|m| m.kind == 7)
        .and_then(|m| pool.namespace(m.ns))
        .is_some_and(|ns| ns.kind == 0x16 && pool.string(ns.name) == Some("flash.external"))
}

pub(super) fn registrations<'a>(
    pool: &'a ConstantPool,
    code: &[u8],
    handlers: &[swfdec_abc::model::ExceptionInfo],
) -> Vec<(usize, String, Path<'a>)> {
    let Some(targets) = boundaries(code, handlers) else {
        return vec![];
    };
    let name = |i| {
        pool.multiname(i)
            .and_then(|m| pool.string(m.name))
            .unwrap_or("")
    };
    let mut out = vec![];
    let mut stack: Vec<Value> = vec![];
    let mut locals: HashMap<u32, Value> = HashMap::new();
    let mut slots = HashMap::new();
    let mut scope = Vec::new();
    let mut pos = 0;
    while pos < code.len() {
        let start = pos;
        let op = code[pos];
        pos += 1;
        if targets.contains(&start)
            || stack.len() > 256
            || locals.len() > 512
            || slots.len() > 512
            || scope.len() > 256
        {
            stack.clear();
            locals.clear();
            slots.clear();
            scope.clear();
        }
        if op == 0x1b {
            // Already validated in boundaries.
            let mut r = AbcReader::new(&code[pos..]);
            r.s24().unwrap();
            let count = r.u30().unwrap();
            pos += r.pos() + 3 * (count as usize + 1);
            stack.clear();
            locals.clear();
            slots.clear();
            scope.clear();
            continue;
        }
        let (args, len) =
            decode_operand_values(code, pos, opcode_def(op).unwrap().operands).unwrap();
        pos += len;
        let i = args.first().copied().unwrap_or(0) as u32;
        let value = match op {
            0x02 | 0x09 | 0xef..=0xf2 | 0x82 | 0x80 => continue,
            0x03 | 0x0c..=0x1a | 0x47 | 0x48 => {
                stack.clear();
                locals.clear();
                slots.clear();
                scope.clear();
                continue;
            }
            0x08 | 0x92 | 0x94 | 0xc2 | 0xc3 => {
                locals.remove(&i);
                continue;
            }
            // A captured local is stored on the method activation, not in
            // a register. Never alias slots of arbitrary instance objects.
            0x57 => {
                slots.clear();
                Value::Activation
            }
            0x30 | 0x1c => {
                scope.push(pop(&mut stack));
                continue;
            }
            0x1d => {
                scope.pop();
                continue;
            }
            0x65 => scope.get(i as usize).cloned().unwrap_or_default(),
            0x6c => {
                if matches!(pop(&mut stack), Value::Activation) {
                    slots.get(&i).cloned().unwrap_or_default()
                } else {
                    Value::Unknown
                }
            }
            0x6d => {
                let val = pop(&mut stack);
                if matches!(pop(&mut stack), Value::Activation) {
                    slots.insert(i, val);
                } else {
                    slots.remove(&i);
                }
                continue;
            }
            0x73 | 0x74 => match pop(&mut stack) {
                Value::Integer(n) if op == 0x73 => Value::Integer(n as i32 as i64),
                Value::Integer(n) => Value::Integer(n as u32 as i64),
                _ => Value::Unknown,
            },
            0x29 => {
                stack.pop();
                continue;
            }
            0x2a => stack.last().cloned().unwrap_or_default(),
            0x2b => {
                let a = pop(&mut stack);
                let b = pop(&mut stack);
                stack.push(a);
                b
            }
            0x62 | 0xd0..=0xd3 => {
                let reg = if op == 0x62 { i } else { (op - 0xd0) as u32 };
                locals.get(&reg).cloned().unwrap_or_else(|| {
                    if reg == 0 {
                        Value::Path(vec![(0xd0, "", 0)])
                    } else {
                        Value::Unknown
                    }
                })
            }
            0x63 | 0xd4..=0xd7 => {
                let reg = if op == 0x63 { i } else { (op - 0xd4) as u32 };
                locals.insert(reg, pop(&mut stack));
                continue;
            }
            0x2c => pool
                .string(i)
                .filter(|s| s.len() <= 256)
                .map(|s| Value::Text(s.into()))
                .unwrap_or_default(),
            0x24 => Value::Integer(i as i8 as i64),
            0x25 => Value::Integer(i as i16 as i64),
            0x2d => pool
                .int(i)
                .map(|n| Value::Integer(n as i64))
                .unwrap_or_default(),
            0x2e => pool
                .uint(i)
                .map(|n| Value::Integer(n as i64))
                .unwrap_or_default(),
            0x70 | 0x85 => pop(&mut stack).text().map(Value::Text).unwrap_or_default(),
            0xa0 => {
                let b = pop(&mut stack);
                let a = pop(&mut stack);
                if matches!(a, Value::Text(_)) || matches!(b, Value::Text(_)) {
                    match (a.text(), b.text()) {
                        (Some(a), Some(b)) if a.len() + b.len() <= 256 => Value::Text(a + &b),
                        _ => Value::Unknown,
                    }
                } else {
                    Value::Unknown
                }
            }
            0x40 | 0x60 | 0x5d => Value::Path(vec![(op, if op == 0x40 { "" } else { name(i) }, i)]),
            0x66 => {
                if !pool.multiname(i).is_some_and(|m| matches!(m.kind, 7 | 9)) {
                    stack.clear();
                    Value::Unknown
                } else if let Value::Path(mut path) = pop(&mut stack) {
                    if path.len() < 16 {
                        path.push((op, name(i), i));
                        Value::Path(path)
                    } else {
                        Value::Unknown
                    }
                } else {
                    Value::Unknown
                }
            }
            0x46 | 0x4f => {
                let count = args[1] as usize;
                if count >= stack.len() {
                    stack.clear();
                } else {
                    let base = stack.len() - count - 1;
                    // Fold String.concat only on a known string receiver.
                    if op == 0x46 && name(i) == "concat" && matches!(stack[base], Value::Text(_)) {
                        let result = stack.drain(base..).try_fold(String::new(), |mut acc, v| {
                            acc.push_str(&v.text()?);
                            (acc.len() <= 256).then_some(acc)
                        });
                        stack.push(result.map(Value::Text).unwrap_or_default());
                        continue;
                    }
                    if name(i) == "addCallback" && count == 2 {
                        let target = pop(&mut stack);
                        let public = pop(&mut stack);
                        let receiver = pop(&mut stack);
                        if let (Value::Path(p), Value::Text(s)) = (receiver, public) {
                            if is_external(pool, &p) && !s.is_empty() && !s.contains('\0') {
                                out.push((
                                    start,
                                    s,
                                    match target {
                                        Value::Path(path) => path,
                                        _ => vec![],
                                    },
                                ));
                            }
                        }
                    }
                    stack.truncate(base);
                }
                if op == 0x4f {
                    continue;
                }
                Value::Unknown
            }
            0x20 | 0x21 | 0x26..=0x28 | 0x2f => Value::Unknown,
            _ => {
                stack.clear();
                continue;
            }
        };
        stack.push(value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use swfdec_abc::model::{Multiname, Namespace};

    fn pool() -> ConstantPool {
        let mut p = ConstantPool::default();
        p.strings = [
            "flash.external",
            "ExternalInterface",
            "addCallback",
            "set",
            "concat",
        ]
        .map(String::from)
        .to_vec();
        p.namespaces.push(Namespace {
            kind: 0x16,
            name: 1,
        });
        p.multinames = (2..=5)
            .map(|name| Multiname {
                kind: 7,
                name,
                ns: 1,
                ns_set: 0,
                qname: 0,
                params: vec![],
            })
            .collect();
        p
    }
    #[test]
    fn local_alias_and_concat_survive_unrelated_instructions() {
        let mut p = pool();
        let mut code = vec![0x2c, 4, 0x24, 7, 0x46, 4, 1, 0x63, 5, 0x40, 8, 0xd6];
        code.extend([0x02; 20]);
        code.extend([0x60, 1, 0x62, 5, 0xd2, 0x4f, 2, 2]);
        let found = registrations(&p, &code, &[]);
        assert_eq!(found[0].1, "set7");
        assert_eq!(found[0].2, [(0x40, "", 8)]);
        p.strings[0] = "other.library".into();
        assert!(registrations(&p, &code, &[]).is_empty());
    }
    #[test]
    fn discarded_or_path_dependent_names_are_not_inferred() {
        let p = pool();
        for mut code in [
            vec![0x2c, 4, 0xd5, 0x08, 1],             // kill
            vec![0x2c, 4, 0xd5, 0xd2, 0xd5],          // overwrite with unknown
            vec![0x26, 0x11, 3, 0, 0, 0x2c, 4, 0xd5], // jump past assignment
        ] {
            code.extend([0x60, 1, 0xd1, 0x40, 3, 0x4f, 2, 2]);
            assert!(registrations(&p, &code, &[]).is_empty());
        }
        assert!(registrations(&p, &[0x1b, 0], &[]).is_empty());
    }
}

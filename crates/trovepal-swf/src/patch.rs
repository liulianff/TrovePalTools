//! Relocate only the selected Compc bodies into the original ABC. Existing
//! indices, trait tables, method signatures and non-selected bodies stay put.
use super::{err, Result};
use std::collections::{BTreeMap, BTreeSet};
use swfdec_abc::{
    disasm::{opcode_def, Operand},
    model::{ns_kind, Namespace, NsSet, TraitData},
    multiname_to_string,
    parse::record_offsets,
    read::{write_u32_buf as put, AbcReader},
    Abc, ConstantPool, MethodBody,
};

fn one<T>(mut items: impl Iterator<Item = T>, what: &str) -> Result<T> {
    let item = items.next().ok_or_else(|| format!("Missing {what}"))?;
    if items.next().is_some() {
        return Err(format!("Ambiguous {what}"));
    }
    Ok(item)
}

pub(super) fn owners<'a>(
    abc: &'a Abc,
    package: &'a str,
    class: &'a str,
) -> impl Iterator<Item = usize> + 'a {
    let p = &abc.pool;
    abc.instances.iter().enumerate().filter_map(move |(i, c)| {
        let name = p.multiname(c.name)?;
        let ns = p.namespace(name.ns)?;
        (ns.kind == ns_kind::PACKAGE
            && p.string(ns.name)? == package
            && p.string(name.name)? == class)
            .then_some(i)
    })
}

fn method(abc: &Abc, owner: usize, key: &str) -> Result<u32> {
    let c = &abc.instances[owner];
    if matches!(key, "constructor" | "append-constructor") {
        return Ok(c.iinit);
    }
    let p = &abc.pool;
    let traits = c
        .traits
        .iter()
        .map(|t| ("instance", t))
        .chain(abc.classes[owner].traits.iter().map(|t| ("static", t)));
    one(
        traits.filter_map(|(side, t)| {
            let TraitData::Method { method_info, .. } = t.data else {
                return None;
            };
            let m = p.multiname(t.name)?;
            let ns = p.namespace(m.ns)?;
            let access = match ns.kind {
                ns_kind::PACKAGE if p.string(ns.name)? == "" => "public",
                ns_kind::PACKAGE_INTERNAL => "internal",
                ns_kind::PRIVATE => "private",
                ns_kind::PROTECTED | ns_kind::STATIC_PROTECTED => "protected",
                _ => return None,
            };
            let name = p.string(m.name)?;
            (format!("{side} {access} {} {name}", t.kind & 15) == key).then_some(method_info)
        }),
        key,
    )
}

fn intern<T: PartialEq>(pool: &mut Vec<T>, x: T) -> u32 {
    if let Some(i) = pool.iter().position(|v| v == &x) {
        return i as u32 + 1;
    }
    pool.push(x);
    pool.len() as u32
}

// Some compilers emit anonymous private namespaces even for named classes.
// Bind them by the owning class and its actual private trait names.
fn private_names(a: &Abc, owner: usize) -> BTreeMap<(bool, String), u32> {
    let p = &a.pool;
    let mut map = BTreeMap::new();
    for (side, traits) in [
        (false, &a.instances[owner].traits),
        (true, &a.classes[owner].traits),
    ] {
        for t in traits {
            let Some(m) = p.multiname(t.name) else {
                continue;
            };
            if p.namespace(m.ns)
                .is_some_and(|n| n.kind == ns_kind::PRIVATE)
            {
                let k = (side, p.string(m.name).unwrap_or("").to_owned());
                let slot = map.entry(k).or_insert(m.ns);
                if *slot != m.ns {
                    *slot = 0;
                }
            }
        }
    }
    map
}

struct Relocate<'a> {
    private: &'a BTreeMap<u32, u32>,
    src: &'a ConstantPool,
    dst: &'a mut ConstantPool,
    names: BTreeMap<u32, u32>,
}
impl Relocate<'_> {
    fn string(&mut self, i: u32) -> Result<u32> {
        if i == 0 {
            return Ok(0);
        }
        Ok(intern(
            &mut self.dst.strings,
            self.src.string(i).ok_or("Invalid string")?.to_owned(),
        ))
    }
    fn namespace(&mut self, i: u32) -> Result<u32> {
        if let Some(&id) = self.private.get(&i) {
            return Ok(id);
        }
        if i == 0 {
            return Ok(0);
        }
        let ns = self.src.namespace(i).ok_or("Invalid namespace")?;
        let name = self.src.string(ns.name).ok_or("Invalid namespace name")?;
        let mut matches = self
            .dst
            .namespaces
            .iter()
            .enumerate()
            .filter(|(_, n)| n.kind == ns.kind && self.dst.string(n.name) == Some(name));
        if let Some((index, _)) = matches.next() {
            if ns.kind == ns_kind::PRIVATE && matches.next().is_some() {
                return Err(format!("Ambiguous private namespace {name}"));
            }
            return Ok(index as u32 + 1);
        }
        if ns.kind == ns_kind::PRIVATE {
            return Err(format!("Unmapped private namespace {name}"));
        }
        let n = Namespace {
            kind: ns.kind,
            name: self.string(ns.name)?,
        };
        Ok(intern(&mut self.dst.namespaces, n))
    }
    fn multiname(&mut self, i: u32, depth: u8) -> Result<u32> {
        if i == 0 {
            return Ok(0);
        }
        if let Some(&mapped) = self.names.get(&i) {
            return Ok(mapped);
        }
        if depth > 32 {
            return Err("Excessive type nesting".into());
        }
        let mut m = self.src.multiname(i).ok_or("Invalid multiname")?.clone();
        m.name = self.string(m.name)?;
        m.ns = self.namespace(m.ns)?;
        if m.ns_set != 0 {
            let set = self
                .src
                .ns_set(m.ns_set)
                .ok_or("Invalid namespace set")?
                .ns
                .clone();
            let ns = set
                .into_iter()
                .map(|n| self.namespace(n))
                .collect::<Result<_>>()?;
            m.ns_set = intern(&mut self.dst.ns_sets, NsSet { ns });
        }
        m.qname = self.multiname(m.qname, depth + 1)?;
        for v in &mut m.params {
            *v = self.multiname(*v, depth + 1)?;
        }
        let new = intern(&mut self.dst.multinames, m);
        self.names.insert(i, new);
        Ok(new)
    }

    fn operand(&mut self, kind: Operand, i: u32) -> Result<u32> {
        if i == 0 {
            return Ok(0);
        }
        Ok(match kind {
            Operand::Int => intern(&mut self.dst.ints, self.src.int(i).ok_or("Invalid int")?),
            Operand::UInt => intern(&mut self.dst.uints, self.src.uint(i).ok_or("Invalid uint")?),
            Operand::Double => {
                let value = self.src.double(i).ok_or("Invalid double")?;
                let values = &mut self.dst.doubles;
                match values.iter().position(|x| x.to_bits() == value.to_bits()) {
                    Some(pos) => pos as u32 + 1,
                    None => {
                        values.push(value);
                        values.len() as u32
                    }
                }
            }
            Operand::String => self.string(i)?,
            Operand::Namespace => self.namespace(i)?,
            Operand::Multiname => self.multiname(i, 0)?,
            Operand::Decimal | Operand::Float | Operand::Float4 => {
                return Err("Unsupported numeric pool".into())
            }
            _ => i,
        })
    }

    fn body(&mut self, b: &mut MethodBody) -> Result<()> {
        // Activation slots are local to this replacement body. Relocate the
        // slot declarations together with their code, never the class layout.
        let mut slots = BTreeSet::new();
        for t in &mut b.traits {
            let TraitData::Slot {
                slot_id,
                type_index,
                value_index: 0,
                ..
            } = &mut t.data
            else {
                return Err("Unsupported activation trait".into());
            };
            if !t.metadata.is_empty() || *slot_id == 0 || !slots.insert(*slot_id) {
                return Err("Ambiguous activation slot".into());
            }
            t.name = self.multiname(t.name, 0)?;
            *type_index = self.multiname(*type_index, 0)?;
        }
        let mut r = AbcReader::new(&b.code);
        let mut out = Vec::new();
        let mut offsets = BTreeMap::new();
        let mut jumps = Vec::new();
        while !r.is_empty() {
            let start = r.pos();
            let new = out.len();
            offsets.insert(start as i64, new as i64);
            let op = r.u8().map_err(err)?;
            let def = opcode_def(op).ok_or_else(|| format!("Unknown opcode {op:#x}"))?;
            // These operands refer to an ABC-local method, class, dispatch
            // table, outer scope or slot, not to a portable pool entry.
            if matches!(
                op,
                0x40 | 0x43 | 0x44 | 0x4b | 0x4d | 0x58 | 0x67 | 0x6e..=0x6f | 0xee
            ) {
                return Err(format!("Cannot safely relocate {}", def.name));
            }
            if matches!(op, 0x6c | 0x6d) {
                let slot = AbcReader::new(&b.code[r.pos()..]).u30().map_err(err)?;
                if !slots.contains(&slot) && !(slot == 1 && !b.exceptions.is_empty()) {
                    return Err(format!("Unsupported non-local slot {slot}"));
                }
            }
            out.push(op);
            if op == 0x1b {
                let default = r.s24().map_err(err)?;
                jumps.push((out.len(), new, start as i64 + default as i64));
                out.extend([0; 3]);
                let n = r.u30().map_err(err)?;
                put(&mut out, n);
                for _ in 0..=n {
                    let delta = r.s24().map_err(err)?;
                    jumps.push((out.len(), new, start as i64 + delta as i64));
                    out.extend([0; 3]);
                }
                continue;
            }
            for &kind in def.operands {
                match kind {
                    Operand::Offset => {
                        let delta = r.s24().map_err(err)?;
                        jumps.push((out.len(), out.len() + 3, r.pos() as i64 + delta as i64));
                        out.extend([0; 3]);
                    }
                    Operand::U8 | Operand::S8 => out.push(r.u8().map_err(err)?),
                    Operand::S24 => return Err("Unsupported absolute offset".into()),
                    _ if op == 0x65 => out.push(r.u8().map_err(err)?),
                    _ => put(&mut out, self.operand(kind, r.u30().map_err(err)?)?),
                }
            }
        }
        offsets.insert(b.code.len() as i64, out.len() as i64);
        let offset = |old: i64| {
            offsets
                .get(&old)
                .copied()
                .ok_or("Invalid instruction boundary")
        };
        for (at, base, to) in jumps {
            let delta = offset(to)? - base as i64;
            if !(-8388608..8388608).contains(&delta) {
                return Err("Branch overflow".into());
            }
            out[at..at + 3].copy_from_slice(&delta.to_le_bytes()[..3]);
        }
        for e in &mut b.exceptions {
            e.start = offset(e.start as i64)? as u32;
            e.end = offset(e.end as i64)? as u32;
            e.target = offset(e.target as i64)? as u32;
            e.type_index = self.multiname(e.type_index, 0)?;
            e.name_index = self.multiname(e.name_index, 0)?;
        }
        b.code = out;
        Ok(())
    }
}

// Preserve the raw records, including padded varints, unused strings,
// noncanonical empty pools and any original trailing bytes.
fn splice(raw: &[u8], before: &[u8], after: &[u8], changed: &BTreeSet<usize>) -> Result<Vec<u8>> {
    let (p, b) = record_offsets(raw).map_err(err)?;
    let (old, _) = record_offsets(before).map_err(err)?;
    let (new, n) = record_offsets(after).map_err(err)?;
    let mut out = raw[..4].to_vec();
    for j in 0..p.len() - 1 {
        let mut a = AbcReader::new(&before[old[j]..old[j + 1]]);
        let mut z = AbcReader::new(&after[new[j]..new[j + 1]]);
        let old_count = a.u30().map_err(err)?;
        let new_count = z.u30().map_err(err)?;
        if old_count == new_count {
            out.extend(&raw[p[j]..p[j + 1]]);
        } else {
            let suffix = z.pos() + a.remaining();
            let expanded = &after[new[j]..new[j + 1]];
            if !expanded[z.pos()..].starts_with(&before[old[j] + a.pos()..old[j + 1]]) {
                return Err("Pool is not append-only".into());
            }
            let mut orig = AbcReader::new(&raw[p[j]..p[j + 1]]);
            orig.u30().map_err(err)?;
            put(&mut out, new_count);
            out.extend(&raw[p[j] + orig.pos()..p[j + 1]]);
            out.extend(&expanded[suffix..]);
        }
    }
    let mut start = *p.last().unwrap();
    for &j in changed {
        out.extend(&raw[start..b[j]]);
        out.extend(&after[n[j]..n[j + 1]]);
        start = b[j + 1];
    }
    out.extend(&raw[start..]);
    if Abc::parse(&out).map_err(err)?.serialize() != after {
        return Err("ABC verification failed".into());
    }
    Ok(out)
}

pub(super) fn transplant(
    raw: &[u8],
    compiled: &Abc,
    package: &str,
    class: &str,
    methods: &[String],
) -> Result<Vec<u8>> {
    let mut dst = Abc::parse(raw).map_err(err)?;
    let owner = one(owners(&dst, package, class), class)?;
    let donor = one(owners(compiled, package, class), class)?;
    let old_private = private_names(&dst, owner);
    let mut private = BTreeMap::new();
    for (key, ns) in private_names(compiled, donor) {
        if let Some(&id) = old_private.get(&key) {
            if id == 0 || ns == 0 || private.insert(ns, id).is_some_and(|v| v != id) {
                return Err("Ambiguous class-private binding".into());
            }
        }
    }
    let before = dst.serialize();
    // Compc adds per-file private scopes (e.g. File.as$42) to lookup
    // sets. If no QName declares or references this scope, it must stay
    // empty: allocate a fresh identity instead of binding it by spelling.
    let used: BTreeSet<_> = compiled.pool.multinames.iter().map(|m| m.ns).collect();
    for (j, ns) in compiled.pool.namespaces.iter().enumerate() {
        let id = j as u32 + 1;
        if ns.kind == ns_kind::PRIVATE && !used.contains(&id) {
            let name = compiled
                .pool
                .string(ns.name)
                .ok_or("Invalid file namespace")?;
            let name = intern(&mut dst.pool.strings, name.to_owned());
            dst.pool.namespaces.push(Namespace {
                kind: ns.kind,
                name,
            });
            private.insert(id, dst.pool.namespaces.len() as u32);
        }
    }
    let mut names = BTreeMap::new();
    let mut changed = BTreeSet::new();
    for key in methods {
        let id = method(&dst, owner, key)?;
        let from = method(compiled, donor, key)?;
        let signature = |a: &Abc, k: u32| -> Result<_> {
            let info = a.methods.get(k as usize).ok_or("Missing signature")?;
            let types = info
                .params
                .iter()
                .chain([&info.return_type])
                .map(|&t| multiname_to_string(&a.pool, t))
                .collect::<Vec<_>>();
            Ok((types, info.flags & 7))
        };
        if signature(&dst, id)? != signature(compiled, from)? {
            return Err(format!("Incompatible signature: {key}"));
        }
        let idx = one(
            dst.bodies
                .iter()
                .enumerate()
                .filter_map(|(j, b)| (b.method == id).then_some(j)),
            key,
        )?;
        if !changed.insert(idx) {
            return Err(format!("Shared method body: {key}"));
        }
        let mut replacement =
            one(compiled.bodies.iter().filter(|b| b.method == from), key)?.clone();
        let original = &dst.bodies[idx];
        // Class scope chains differ across compilers. Outer-scope index
        // instructions are rejected above. Preserve the original entry depth.
        let extra = replacement
            .max_scope_depth
            .checked_sub(replacement.init_scope_depth)
            .ok_or("Invalid scope depth")?;
        replacement.init_scope_depth = original.init_scope_depth;
        replacement.max_scope_depth = original
            .init_scope_depth
            .checked_add(extra)
            .ok_or("Scope overflow")?;
        if key == "append-constructor" {
            append_constructor(&dst, original, compiled, &mut replacement)?;
        } else if key == "constructor"
            && swfdec_abc::disassemble(&dst, &original.code)
                .map_err(err)?
                .iter()
                .any(|l| l.text.contains("addFrameScript"))
        {
            return Err("Cannot replace timeline registration in a nontrivial constructor".into());
        }
        replacement.method = id;
        let mut map = Relocate {
            private: &private,
            src: &compiled.pool,
            dst: &mut dst.pool,
            names,
        };
        map.body(&mut replacement)
            .map_err(|e| format!("{key}: {e}"))?;
        if key == "append-constructor" {
            let mut prefix = original.code[..original.code.len() - 1].to_vec();
            prefix.extend(replacement.code);
            replacement.code = prefix;
            replacement.max_stack = replacement.max_stack.max(original.max_stack);
            replacement.max_scope_depth = replacement.max_scope_depth.max(original.max_scope_depth);
            replacement.local_count = replacement.local_count.max(original.local_count);
        }
        names = map.names;
        dst.bodies[idx] = replacement;
    }
    splice(raw, &before, &dst.serialize(), &changed)
}

// FD may hide timeline registration from an otherwise empty constructor.
// Retain all original setup and append only the user's post-super code.
fn append_constructor(
    dst: &Abc,
    original: &MethodBody,
    donor: &Abc,
    new: &mut MethodBody,
) -> Result<()> {
    let old = swfdec_abc::disassemble(dst, &original.code).map_err(err)?;
    let instructions = swfdec_abc::disassemble(donor, &new.code).map_err(err)?;
    let meaningful = |s: &str| !s.starts_with("debug");
    let setup: Vec<_> = instructions
        .iter()
        .filter(|v| meaningful(&v.text))
        .take(5)
        .collect();
    if !original.exceptions.is_empty()
        || !new.exceptions.is_empty()
        || !original.traits.is_empty()
        || !new.traits.is_empty()
        || old.last().map(|v| v.text.as_str()) != Some("returnvoid")
        || old.iter().filter(|v| v.text == "returnvoid").count() != 1
        || old.iter().filter(|v| v.text == "pushscope").count() != 1
        || old
            .iter()
            .any(|v| matches!(v.text.as_str(), "popscope" | "pushwith"))
        || setup.len() != 5
        || setup[..4].iter().map(|v| v.text.as_str()).ne([
            "getlocal0",
            "pushscope",
            "getlocal0",
            "constructsuper 0",
        ])
    {
        return Err("Cannot safely separate constructor initialization".into());
    }
    new.code = new.code[setup[4].offset..].to_vec();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use swfdec_abc::model::ExceptionInfo;

    #[test]
    fn growing_indices_relocate_branches_switch_and_handlers() {
        let mut src = ConstantPool::default();
        src.strings.push("added".into());
        let mut dst = ConstantPool::default();
        dst.strings.resize(127, "old".into());
        let mut body = MethodBody {
            method: 1,
            max_stack: 1,
            local_count: 1,
            init_scope_depth: 0,
            max_scope_depth: 0,
            // jump to returnvoid, pushstring 1, switch to returnvoid or pushstring.
            code: vec![
                0x10, 10, 0, 0, 0x2c, 1, 0x1b, 8, 0, 0, 0, 0xfe, 0xff, 0xff, 0x47,
            ],
            exceptions: vec![ExceptionInfo {
                start: 4,
                end: 6,
                target: 14,
                type_index: 0,
                name_index: 0,
            }],
            traits: vec![],
        };
        let mut map = Relocate {
            src: &src,
            dst: &mut dst,
            private: &BTreeMap::new(),
            names: BTreeMap::new(),
        };
        map.body(&mut body).unwrap();
        assert_eq!(
            body.code,
            [0x10, 11, 0, 0, 0x2c, 128, 1, 0x1b, 8, 0, 0, 0, 0xfd, 0xff, 0xff, 0x47]
        );
        let e = body.exceptions[0];
        assert_eq!((e.start, e.end, e.target), (4, 7, 15));
        body.code = vec![0x40, 1];
        assert!(map.body(&mut body).is_err());
    }

    #[test]
    fn splice_keeps_nonminimal_original_pool_encoding() {
        let mut abc = Abc {
            major: 46,
            minor: 16,
            ..Default::default()
        };
        abc.pool.ints.push(1);
        let before = abc.serialize();
        let mut raw = before.clone();
        raw.splice(5..6, [0x81, 0]);
        abc.pool.ints.push(2);
        let after = abc.serialize();
        let bytes = splice(&raw, &before, &after, &BTreeSet::new()).unwrap();
        assert_eq!(&bytes[4..8], &[3, 0x81, 0, 2]);
        assert_eq!(&bytes[8..], &raw[7..]);
    }
}

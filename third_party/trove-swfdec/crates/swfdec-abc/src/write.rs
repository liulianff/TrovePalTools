//! ABC re-serialization, mirroring FFDec `ABC.saveToStream()` structure.
//!
//! Variable-length integers are re-encoded minimally; signed integer pool
//! entries use FFDec's `writeS32` encoding (negative values keep the
//! continuation bit through the fifth group); doubles are written as raw
//! IEEE-754 little-endian bit patterns; strings are UTF-8 with a U30 byte
//! length. Counts include the implicit first cpool entry, so
//! `int_count = ints.len() + 1` and so on.

use crate::model::*;
use crate::read::{write_s32_buf, write_u32_buf};

impl Abc {
    /// Serializes the whole ABC container back into bytes.
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1024);
        out.extend_from_slice(&self.minor.to_le_bytes());
        out.extend_from_slice(&self.major.to_le_bytes());

        let p = &self.pool;

        // constant pool (counts include the implicit entry at index 0)
        write_u32_buf(&mut out, p.ints.len() as u32 + 1);
        for v in &p.ints {
            // signed pool entries are variable-length, like FFDec's writeS32
            write_s32_buf(&mut out, *v);
        }

        write_u32_buf(&mut out, p.uints.len() as u32 + 1);
        for v in &p.uints {
            write_u32_buf(&mut out, *v);
        }

        write_u32_buf(&mut out, p.doubles.len() as u32 + 1);
        for v in &p.doubles {
            out.extend_from_slice(&v.to_le_bytes());
        }

        if p.decimals_supported(self.minor) {
            write_u32_buf(&mut out, p.decimals.len() as u32 + 1);
            for d in &p.decimals {
                out.extend_from_slice(d);
            }
        }

        if p.floats_supported(self.minor, self.major) {
            write_u32_buf(&mut out, p.floats.len() as u32 + 1);
            for v in &p.floats {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }

        write_u32_buf(&mut out, p.strings.len() as u32 + 1);
        for s in &p.strings {
            let bytes = s.as_bytes();
            write_u32_buf(&mut out, bytes.len() as u32);
            out.extend_from_slice(bytes);
        }

        write_u32_buf(&mut out, p.namespaces.len() as u32 + 1);
        for ns in &p.namespaces {
            out.push(ns.kind);
            // Unknown kinds carry no name index in the file either (FFDec
            // reads nothing for them); never emit one for them.
            if ns_kind::is_known(ns.kind) {
                write_u32_buf(&mut out, ns.name);
            }
        }

        write_u32_buf(&mut out, p.ns_sets.len() as u32 + 1);
        for set in &p.ns_sets {
            write_u32_buf(&mut out, set.ns.len() as u32);
            for ns in &set.ns {
                write_u32_buf(&mut out, *ns);
            }
        }

        write_u32_buf(&mut out, p.multinames.len() as u32 + 1);
        for mn in &p.multinames {
            out.push(mn.kind);
            match mn.kind {
                mn_kind::QNAME | mn_kind::QNAMEA => {
                    write_u32_buf(&mut out, mn.ns);
                    write_u32_buf(&mut out, mn.name);
                }
                mn_kind::RTQNAME | mn_kind::RTQNAMEA => {
                    write_u32_buf(&mut out, mn.name);
                }
                mn_kind::RTQNAMEL | mn_kind::RTQNAMELA => {}
                mn_kind::MULTINAME | mn_kind::MULTINAMEA => {
                    write_u32_buf(&mut out, mn.name);
                    write_u32_buf(&mut out, mn.ns_set);
                }
                mn_kind::MULTINAMEL | mn_kind::MULTINAMELA => {
                    write_u32_buf(&mut out, mn.ns_set);
                }
                mn_kind::TYPENAME => {
                    write_u32_buf(&mut out, mn.qname);
                    write_u32_buf(&mut out, mn.params.len() as u32);
                    for param in &mn.params {
                        write_u32_buf(&mut out, *param);
                    }
                }
                // Unknown kinds cannot be re-emitted losslessly; emit as
                // RTQNameL (no payload) so the writer stays total. Parsing
                // rejects them, so this only round-trips through data that
                // was never parsed from bytes.
                _ => {}
            }
        }

        // method infos
        write_u32_buf(&mut out, self.methods.len() as u32);
        for m in &self.methods {
            write_u32_buf(&mut out, m.params.len() as u32);
            write_u32_buf(&mut out, m.return_type);
            for p in &m.params {
                write_u32_buf(&mut out, *p);
            }
            write_u32_buf(&mut out, m.name);
            out.push(m.flags);
            if m.flags & 8 != 0 {
                write_u32_buf(&mut out, m.options.len() as u32);
                for o in &m.options {
                    write_u32_buf(&mut out, o.value);
                    out.push(o.kind);
                }
            }
            if m.flags & 128 != 0 {
                for pn in &m.param_names {
                    write_u32_buf(&mut out, *pn);
                }
            }
        }

        // metadata
        write_u32_buf(&mut out, self.metadatas.len() as u32);
        for md in &self.metadatas {
            write_u32_buf(&mut out, md.name);
            write_u32_buf(&mut out, md.values.len() as u32);
            for k in &md.keys {
                write_u32_buf(&mut out, *k);
            }
            for v in &md.values {
                write_u32_buf(&mut out, *v);
            }
        }

        // instances and classes share ONE count (the format's class_count),
        // exactly like FFDec's saveToStream
        write_u32_buf(&mut out, self.classes.len() as u32);
        for inst in &self.instances {
            write_u32_buf(&mut out, inst.name);
            write_u32_buf(&mut out, inst.super_index);
            out.push(inst.flags);
            if inst.flags & 8 != 0 {
                write_u32_buf(&mut out, inst.protected_ns);
            }
            write_u32_buf(&mut out, inst.interfaces.len() as u32);
            for i in &inst.interfaces {
                write_u32_buf(&mut out, *i);
            }
            write_u32_buf(&mut out, inst.iinit);
            write_traits(&mut out, &inst.traits);
        }

        for c in &self.classes {
            write_u32_buf(&mut out, c.cinit);
            write_traits(&mut out, &c.traits);
        }

        // scripts
        write_u32_buf(&mut out, self.scripts.len() as u32);
        for s in &self.scripts {
            write_u32_buf(&mut out, s.init);
            write_traits(&mut out, &s.traits);
        }

        // method bodies
        write_u32_buf(&mut out, self.bodies.len() as u32);
        for b in &self.bodies {
            write_u32_buf(&mut out, b.method);
            write_u32_buf(&mut out, b.max_stack);
            write_u32_buf(&mut out, b.local_count);
            write_u32_buf(&mut out, b.init_scope_depth);
            write_u32_buf(&mut out, b.max_scope_depth);
            write_u32_buf(&mut out, b.code.len() as u32);
            out.extend_from_slice(&b.code);
            write_u32_buf(&mut out, b.exceptions.len() as u32);
            for e in &b.exceptions {
                write_u32_buf(&mut out, e.start);
                write_u32_buf(&mut out, e.end);
                write_u32_buf(&mut out, e.target);
                write_u32_buf(&mut out, e.type_index);
                if exception_name_supported(self.minor, self.major) {
                    write_u32_buf(&mut out, e.name_index);
                }
            }
            write_traits(&mut out, &b.traits);
        }

        out
    }
}

impl ConstantPool {
    /// Whether the decimal pool belongs to the serialized form.
    fn decimals_supported(&self, minor: u16) -> bool {
        minor >= 17
    }

    /// Whether the float pool belongs to the serialized form.
    fn floats_supported(&self, minor: u16, major: u16) -> bool {
        major > 47 || (major == 47 && minor >= 16)
    }
}

/// Exceptions carry a name index for versions > 46.15.
fn exception_name_supported(minor: u16, major: u16) -> bool {
    major > 46 || (major == 46 && minor > 15)
}

fn write_traits(out: &mut Vec<u8>, traits: &[Trait]) {
    write_u32_buf(out, traits.len() as u32);
    for t in traits {
        write_trait(out, t);
    }
}

fn write_trait(out: &mut Vec<u8>, t: &Trait) {
    write_u32_buf(out, t.name);
    out.push(t.kind);
    match &t.data {
        TraitData::Slot {
            slot_id,
            type_index,
            value_index,
            value_kind,
        } => {
            write_u32_buf(out, *slot_id);
            write_u32_buf(out, *type_index);
            write_u32_buf(out, *value_index);
            if *value_index != 0 {
                out.push(*value_kind);
            }
        }
        TraitData::Method {
            disp_id,
            method_info,
        } => {
            write_u32_buf(out, *disp_id);
            write_u32_buf(out, *method_info);
        }
        TraitData::Class {
            slot_id,
            class_info,
        } => {
            write_u32_buf(out, *slot_id);
            write_u32_buf(out, *class_info);
        }
        TraitData::Function {
            slot_id,
            method_info,
        } => {
            write_u32_buf(out, *slot_id);
            write_u32_buf(out, *method_info);
        }
    }
    if (t.kind >> 4) & 4 != 0 {
        write_u32_buf(out, t.metadata.len() as u32);
        for m in &t.metadata {
            write_u32_buf(out, *m);
        }
    }
}

//! Typed AVM2 instruction list: the raw decode layer between the bytecode
//! and the decompiler. Operand *values* come from swfdec-abc's shared
//! decoder; jump offsets are resolved to absolute instruction offsets here.

use swfdec_abc::disasm::{decode_operand_values, opcode_def, Operand};

use crate::error::{As3Error, Result};

/// One decoded instruction.
#[derive(Debug, Clone)]
pub struct Insn {
    /// Byte offset within the method body code.
    pub offset: usize,
    /// Opcode byte.
    pub op: u8,
    /// FFDec mnemonic (stable across the opcode table).
    pub name: &'static str,
    /// Raw operand values in operand order.
    pub values: Vec<i64>,
    /// Absolute offsets of jump targets, in operand order (Offset operands).
    pub targets: Vec<usize>,
    /// Offset of the next instruction.
    pub next: usize,
}

impl Insn {
    pub fn target(&self) -> Option<usize> {
        self.targets.first().copied()
    }

    pub fn is_jump(&self) -> bool {
        self.name == "jump"
    }

    pub fn is_conditional(&self) -> bool {
        self.name.starts_with("if") || self.name == "lookupswitch"
    }

    /// Terminates a basic block without falling through.
    pub fn is_terminator(&self) -> bool {
        matches!(self.name, "returnvoid" | "returnvalue" | "throw") || self.is_jump()
    }

    pub fn is_return(&self) -> bool {
        matches!(self.name, "returnvoid" | "returnvalue")
    }
}

/// Decodes the whole method body into a linear instruction list.
pub fn decode_insns(code: &[u8]) -> Result<Vec<Insn>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < code.len() {
        let offset = pos;
        let op = code[pos];
        pos += 1;
        let def = opcode_def(op).ok_or_else(|| {
            As3Error::BadCode(format!("unknown opcode 0x{op:02X} at offset {offset}"))
        })?;

        // lookupswitch (0x1B) is variadic: [default s24][count u30][(count+1) s24]
        let (values, consumed, targets_from_values) = if op == 0x1B {
            let mut r = swfdec_abc::read::AbcReader::new(&code[pos..]);
            let default_off = r.s24().map_err(|e| As3Error::BadCode(e.to_string()))? as i64;
            let count = r.u30().map_err(|e| As3Error::BadCode(e.to_string()))?;
            let mut vals = vec![default_off];
            for _ in 0..=count {
                let v = r.s24().map_err(|e| As3Error::BadCode(e.to_string()))? as i64;
                vals.push(v);
            }
            // offsets are relative to the switch instruction itself
            let targets: Vec<usize> = vals
                .iter()
                .map(|v| (offset as i64 + *v) as usize)
                .collect();
            (vals, r.pos(), targets)
        } else {
            let (values, consumed) =
                decode_operand_values(code, pos, def.operands)
                    .map_err(|e| As3Error::BadCode(e.to_string()))?;
            // jump offsets are relative to the whole instruction (opcode +
            // operands), per the FFDec renderer
            let targets: Vec<usize> = def
                .operands
                .iter()
                .enumerate()
                .filter(|(_, kind)| matches!(kind, Operand::Offset))
                .map(|(i, _)| {
                    (offset as i64 + values[i] + (consumed + 1) as i64) as usize
                })
                .collect();
            (values, consumed, targets)
        };
        let next = pos + consumed;

        out.push(Insn {
            offset,
            op,
            name: def.name,
            values,
            // already resolved to absolute offsets above; for the variadic
            // lookupswitch this is the only correct source (its operands are
            // not described by the static opcode table)
            targets: targets_from_values,
            next,
        });
        pos = next;
    }
    Ok(out)
}

/// Offset → instruction index lookup.
pub fn offset_index(insns: &[Insn]) -> HashMap<usize, usize> {
    insns
        .iter()
        .enumerate()
        .map(|(i, ins)| (ins.offset, i))
        .collect()
}

use std::collections::HashMap;

#[cfg(test)]
mod tests {
    use super::*;

    /// getlocal0, pushscope, jump +4, label: pushtrue, returnvalue
    /// jump is 0x10 with an s24 operand; +4 lands on pushtrue (0x26 = 38)
    #[test]
    fn decodes_jump_targets() {
        // jump 0x10 s24; target = next_insn_offset + s24
        // layout: [d0][30][10 03 00 00][26][47]
        let code = [0xd0, 0x30, 0x10, 0x00, 0x00, 0x00, 0x26, 0x47];
        let insns = decode_insns(&code).expect("decode");
        assert_eq!(insns.len(), 5);
        assert_eq!(insns[2].name, "jump");
        let idx = offset_index(&insns);
        let target = insns[2].targets[0];
        assert_eq!(idx.get(&target), Some(&3), "jump lands on pushtrue");
    }

    #[test]
    fn unknown_opcode_is_error() {
        let code = [0xd0, 0x00]; // 0x00 is not a valid AVM2 opcode here
        assert!(decode_insns(&code).is_err());
    }
}

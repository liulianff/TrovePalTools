//! Exception-dispatch analysis for AVM2Graph.beforeGetLoops / isCatchAll.
//!
//! ASC leaves a selector on the stack when entering a shared finally. Its
//! lookupswitch dispatches to the pending return, break, rethrow or normal
//! continuation. Redirect those edges in a private instruction view before
//! graph construction. Indices and byte offsets stay stable, and the original
//! method (including the serialized exception table) remains untouched.

use super::{local_read, local_write};
use crate::insn::Insn;
use std::borrow::Cow;
use swfdec_abc::model::ExceptionInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Handler {
    Catch,
    // A cleanup inlined at the normal exits and repeated in a catch-all.
    Inline,
    // ASC's inner catch that immediately rethrows into an enclosing finally.
    Rethrow,
    // No user instructions before the dispatch. Only the selector and
    // pending-exit trampolines need processing for an empty finally.
    EmptyFinally,
    Finally { entry: usize, after: usize },
}

fn position(insns: &[Insn], offset: usize) -> Option<usize> {
    insns.binary_search_by_key(&offset, |i| i.offset).ok()
}

fn selector(ins: &Insn) -> Option<i32> {
    let value = *ins.values.first()?;
    match ins.name {
        "pushbyte" => Some(value as i8 as i32),
        "pushshort" => Some(value as i16 as i32),
        _ => None,
    }
}

fn nop(ins: &mut Insn) {
    ins.op = 2;
    ins.name = "nop";
    ins.values.clear();
    ins.targets.clear();
}

fn jump(ins: &mut Insn, target: usize) {
    ins.op = 0x10;
    ins.name = "jump";
    ins.targets = vec![target];
    ins.values = vec![target as i64 - ins.next as i64];
}

fn rethrows(insns: &[Insn], mut pos: usize, saved: i32, duplicated: bool) -> bool {
    if duplicated {
        if insns.get(pos).is_some_and(|i| i.name == "label") {
            pos += 1;
        }
        if !insns.get(pos).is_some_and(|i| i.name == "pop") {
            return false;
        }
        pos += 1;
    }
    if insns.get(pos).is_some_and(|i| i.name == "label") {
        pos += 1;
    }
    if insns.get(pos).and_then(local_read) != Some(saved) {
        return false;
    }
    pos += 1;
    if insns
        .get(pos)
        .is_some_and(|i| i.name == "kill" && i.values.first() == Some(&(saved as i64)))
    {
        pos += 1;
    }
    insns.get(pos).is_some_and(|i| i.name == "throw")
}

fn remove_selector_pop(insns: &mut [Insn], mut pos: usize) -> Result<(), String> {
    if insns.get(pos).is_some_and(|i| i.name == "label") {
        pos += 1;
    }
    let Some(pop) = insns.get_mut(pos).filter(|i| i.name == "pop") else {
        return Err(format!(
            "finally switch target {pos} lacks the matching selector pop"
        ));
    };
    nop(pop);
    Ok(())
}

pub(super) fn prepare<'a>(
    original: &'a [Insn],
    exceptions: &[ExceptionInfo],
) -> Result<(Cow<'a, [Insn]>, Vec<Handler>), String> {
    let mut view = Cow::Borrowed(original);
    let mut kinds = vec![Handler::Catch; exceptions.len()];
    for (id, ex) in exceptions.iter().enumerate() {
        if ex.name_index != 0 || ex.type_index != 0 {
            continue;
        }
        let start = position(original, ex.target as usize)
            .ok_or_else(|| format!("exception {id} has invalid handler address {}", ex.target))?;
        let Some(end) = (start..original.len())
            .find(|&p| original[p].is_conditional() || original[p].is_terminator())
        else {
            return Err(format!("exception {id} has no handler terminator"));
        };
        let block = &original[start..end];
        if original[end].name == "throw" {
            // A compiler catch with no user code, only a newcatch scope and
            // rethrow, is redundant iff it is covered by a real finally.
            let rethrow = block.iter().any(|i| i.name == "newcatch")
                && block.iter().all(|i| {
                    local_read(i).is_some()
                        || local_write(i).is_some()
                        || matches!(
                            i.name,
                            "newcatch" | "dup" | "pushscope" | "nop" | "debugline"
                        )
                });
            kinds[id] = if rethrow {
                Handler::Rethrow
            } else {
                Handler::Inline
            };
            continue;
        }
        // A zero-name, zero-type Haxe handler saves the exception in a
        // local and starts ordinary code. Require a complete compiler
        // prologue and a matching rethrow arm before treating it as finally.
        if !original[end].is_jump() || block.len() < 3 {
            continue;
        }
        let register = local_write(&original[end - 1]);
        let selector_ip = end - 1 - usize::from(register.is_some());
        let Some(throw_case) = selector(&original[selector_ip]) else {
            continue;
        };
        let Some(saved) = local_write(&original[selector_ip - 1]) else {
            continue;
        };
        if !original[start..selector_ip - 1].iter().all(|i| {
            local_read(i).is_some()
                || local_write(i).is_some()
                || matches!(
                    i.name,
                    "nop"
                        | "label"
                        | "debugline"
                        | "debugfile"
                        | "debug"
                        | "pushscope"
                        | "popscope"
                        | "newcatch"
                        | "dup"
                        | "kill"
                        | "coerce_a"
                )
        }) {
            continue;
        }
        let Some(entry_offset) = original[end].target() else {
            continue;
        };
        let Some(entry) = position(original, entry_offset) else {
            return Err(format!(
                "exception {id} jumps to invalid address {entry_offset}"
            ));
        };
        let Some(dispatch) = (entry..original.len()).find(|&p| {
            let switch = &original[p];
            if switch.name != "lookupswitch" || p == 0 {
                return false;
            }
            let duplicated = original[p - 1].name == "dup";
            if register.is_some() && local_read(&original[p - 1]) != register {
                return false;
            }
            switch
                .targets
                .get(usize::try_from(throw_case).map_or(0, |v| v + 1))
                .or_else(|| switch.targets.first())
                .and_then(|&a| position(original, a))
                .is_some_and(|p| rethrows(original, p, saved, duplicated))
        }) else {
            if block.iter().any(|i| i.name == "newcatch") {
                return Err(format!(
                    "exception {id}: unrecognized finally selector or rethrow"
                ));
            }
            continue;
        };
        let switch = &original[dispatch];
        let after_offset = switch.targets[0];
        let after = position(original, after_offset).ok_or_else(|| {
            format!("exception {id} has invalid finally continuation {after_offset}")
        })?;
        let insns = view.to_mut();
        // ASC jumps to the shared body. SWFTools' normal path falls through
        // after pushing the default selector immediately before the body.
        for i in 1..entry {
            if !original[i].is_jump() || original[i].target() != Some(entry_offset) {
                continue;
            }
            let push = i
                .checked_sub(1 + usize::from(register.is_some()))
                .ok_or_else(|| format!("exception {id} lacks a selector at {i}"))?;
            if register.is_some() && local_write(&original[i - 1]) != register {
                return Err(format!(
                    "exception {id} has inconsistent selector register at {i}"
                ));
            }
            let case = selector(&original[push])
                .ok_or_else(|| format!("exception {id} has no selector before jump at {i}"))?;
            nop(&mut insns[push]);
            if register.is_some() {
                nop(&mut insns[i - 1]);
            }
            if i != end && case >= 0 {
                if let Some(&destination) = switch.targets.get(case as usize + 1) {
                    jump(&mut insns[i], destination);
                }
            }
        }
        if entry > 0 && selector(&original[entry - 1]) == Some(-1) {
            nop(&mut insns[entry - 1]);
        }
        if original[dispatch - 1].name == "dup" {
            nop(&mut insns[dispatch - 1]);
            for (i, &target) in switch.targets.iter().enumerate() {
                if switch.targets[..i].contains(&target) {
                    continue;
                }
                let p = position(original, target)
                    .ok_or_else(|| format!("exception {id} has invalid switch target {target}"))?;
                remove_selector_pop(insns, p)?;
            }
        }
        if register.is_some() {
            nop(&mut insns[dispatch - 1]);
        }
        // A return *inside* finally jumps to a label/pop pair instead of
        // entering finally again. The switch names the label after the pop.
        for (case, &offset) in switch.targets.iter().skip(1).enumerate() {
            let Some(p) = position(original, offset) else {
                continue;
            };
            if p >= entry + 4
                && p < dispatch
                && original[p - 1].name == "pop"
                && original[p - 2].name == "label"
                && original[p - 3].is_jump()
                && original[p - 3].target() == Some(original[p - 2].offset)
                && selector(&original[p - 4]) == Some(case as i32)
            {
                nop(&mut insns[p - 4]);
                nop(&mut insns[p - 1]);
            }
        }
        jump(&mut insns[dispatch], after_offset);
        kinds[id] = if insns[entry..dispatch].iter().all(|i| {
            matches!(
                i.name,
                "nop" | "label" | "debugline" | "debugfile" | "debug"
            )
        }) {
            Handler::EmptyFinally
        } else {
            Handler::Finally { entry, after }
        };
    }
    for (id, ex) in exceptions.iter().enumerate() {
        if kinds[id] == Handler::Rethrow
            && !exceptions.iter().enumerate().any(|(outer, f)| {
                matches!(
                    kinds[outer],
                    Handler::Finally { .. } | Handler::EmptyFinally
                ) && f.start <= ex.start
                    && ex.target < f.end
            })
        {
            kinds[id] = Handler::Inline;
        }
    }
    Ok((view, kinds))
}

/// ASC saves a pending return value in a short-lived local before pushing
/// the selector. Once the finally edges have been resolved, a store followed
/// immediately by a killed read is equivalent to returning the stored value.
pub(super) fn fold_return_spills(items: &mut Vec<super::It>, insns: &[Insn]) {
    use super::{local_store, process_nested_lists, K};
    for item in items.iter() {
        process_nested_lists(item, &mut |nested| fold_return_spills(nested, insns));
    }
    let Some((tail, previous)) = items.split_last() else {
        return;
    };
    let Some((store, reg, _)) = previous.last().and_then(local_store) else {
        return;
    };
    let ret = tail.borrow();
    let Some(ip) = ret
        .src
        .filter(|ip| *ip >= 2 && matches!(ret.k, K::ReturnValue))
    else {
        return;
    };
    if !ret
        .value
        .as_ref()
        .is_some_and(|v| matches!(v.borrow().k, K::LocalReg { reg: r, .. } if r == reg))
        || insns.get(ip - 2).and_then(local_read) != Some(reg)
        || !insns
            .get(ip - 1)
            .is_some_and(|i| i.name == "kill" && i.values.first().copied() == Some(reg as i64))
    {
        return;
    }
    drop(ret);
    let Some(value) = store.borrow().value.clone() else {
        return;
    };
    tail.borrow_mut().value = Some(value);
    items.remove(items.len() - 2);
}

//! Port of the AVM2Graph throw-state stage: `AVM2Code.getStats` /
//! `walkCode` (AVM2Code.java orig 3692–3860), `AVM2Graph.getThrowStates`
//! (orig 3449–3538) and `walkCatchParts` / `walkCatchPartsReg`
//! (orig 3540–3647).
//!
//! Deviation notes: FFDec returns a null `CodeStats` when `walkCode` hits an
//! unresolvable jump and would then NPE later; here `get_stats` returns
//! `None` and `get_throw_states` yields no states for that body. Java's
//! `HashSet<GraphPart>` iteration order is preserved with the
//! `java.util.HashMap` bucket emulation (`PartJSet`) because the order leaks
//! into walker edge lists. `refs.remove(part)` removes the first value-equal
//! entry (Java `List.remove` semantics).

use std::collections::VecDeque;

use swfdec_abc::Abc;

use super::deltas::{scope_delta, stack_push_pop};
use super::loops::ThrowState;
use super::part::{part_key, Part, PartGraph, PKey};

/// Java `GraphPart.hashCode` = 3 + 83 * start (int wraparound).
fn java_part_hash(key: PKey) -> i32 {
    3i32.wrapping_add(83i32.wrapping_mul(key.0 as i32))
}

fn bucket(h: i32, table_len: usize) -> usize {
    ((h as u32) & (table_len as u32 - 1)) as usize
}

/// `HashSet<GraphPart>` with `java.util.HashMap` bucket iteration order.
pub struct PartJSet {
    entries: Vec<(i32, PKey)>,
    buckets: Vec<Vec<usize>>,
    table_len: usize,
    len: usize,
}

impl PartJSet {
    fn new() -> PartJSet {
        PartJSet {
            entries: Vec::new(),
            buckets: vec![Vec::new(); 16],
            table_len: 16,
            len: 0,
        }
    }

    fn insert(&mut self, key: PKey) {
        let h = java_part_hash(key);
        let b = bucket(h, self.table_len);
        if self.buckets[b]
            .iter()
            .any(|&ei| self.entries[ei].0 == h && self.entries[ei].1 == key)
        {
            return;
        }
        let ei = self.entries.len();
        self.entries.push((h, key));
        self.buckets[b].push(ei);
        self.len += 1;
        if self.len > self.table_len * 3 / 4 {
            let table_len = self.table_len * 2;
            self.table_len = table_len;
            let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); table_len];
            for (ei, (h, _)) in self.entries.iter().enumerate() {
                buckets[bucket(*h, table_len)].push(ei);
            }
            self.buckets = buckets;
        }
    }

    fn contains(&self, key: &PKey) -> bool {
        let h = java_part_hash(*key);
        let b = bucket(h, self.table_len);
        self.buckets[b]
            .iter()
            .any(|&ei| self.entries[ei].0 == h && self.entries[ei].1 == *key)
    }

    /// Rewrite one key in place (Java mutates part objects inside sets).
    fn remap(&mut self, old_key: &PKey, new_key: PKey) {
        for (h, k) in self.entries.iter_mut() {
            if *k == *old_key {
                *k = new_key;
                *h = java_part_hash(new_key);
            }
        }
    }

    /// Iteration order of the emulated Java HashSet.
    fn to_bucket_order(&self) -> Vec<PKey> {
        self.buckets
            .iter()
            .flat_map(|b| b.iter().copied())
            .map(|ei| self.entries[ei].1)
            .collect()
    }
}

/// `InstructionStats` fields the port consumes.
#[derive(Debug, Clone, Default)]
pub struct InsStats {
    pub seen: bool,
    pub stackpos: i32,
    pub scopepos: i32,
    pub stackpos_after: i32,
    pub scopepos_after: i32,
}

/// `CodeStats` subset the port consumes.
#[derive(Debug, Clone, Default)]
pub struct CodeStats {
    pub instruction_stats: Vec<InsStats>,
    pub maxstack: i32,
    pub maxscope: i32,
}

type Index = std::collections::HashMap<usize, usize>;

/// `AVM2Code.walkCode` (orig 3692): BFS windows of (pos, stack, scope),
/// recording per-instruction stack/scope positions. `jump` chases its
/// target inside the window, `if` queues the target as a new window and
/// falls through, `lookupswitch` queues every target and falls through,
/// returns/throws end the window. Returns false on an unresolvable jump.
pub fn walk_code(
    insns: &[crate::insn::Insn],
    abc: &Abc,
    stats: &mut CodeStats,
    start: usize,
    init_stack: i32,
    init_scope: i32,
    index: &Index,
) -> bool {
    let mut q: VecDeque<(usize, i32, i32)> = VecDeque::new();
    q.push_back((start, init_stack, init_scope));
    while let Some((start_pos, win_stack, win_scope)) = q.pop_front() {
        let mut pos = start_pos;
        let mut stack = win_stack;
        let mut scope = win_scope;
        'window: while pos < insns.len() {
            if stats.instruction_stats[pos].seen {
                // Java: continue loopq — abandon this window, pop the next
                break 'window;
            }
            stats.instruction_stats[pos].seen = true;
            stats.instruction_stats[pos].stackpos = stack;
            stats.instruction_stats[pos].scopepos = scope;
            let ins = &insns[pos];
            let (pop, push) = stack_push_pop(abc, ins.name, &ins.values);
            let sd = scope_delta(ins.name);
            stack += push - pop;
            scope += sd;
            stats.instruction_stats[pos].stackpos_after = stack;
            stats.instruction_stats[pos].scopepos_after = scope;
            if stack > stats.maxstack {
                stats.maxstack = stack;
            }
            if scope > stats.maxscope {
                stats.maxscope = scope;
            }
            if ins.name == "returnvalue" || ins.name == "returnvoid" || ins.name == "throw" {
                break 'window;
            }
            if ins.name == "jump" {
                match index.get(&ins.targets[0]) {
                    Some(&t) => {
                        pos = t;
                        continue;
                    }
                    None => return false,
                }
            } else if ins.name.starts_with("if") {
                match index.get(&ins.targets[0]) {
                    Some(&t) => q.push_back((t, stack, scope)),
                    None => return false,
                }
            }
            if ins.name == "lookupswitch" {
                // FFDec queues every operand target (skipping the count
                // slot); our decode keeps targets = [default, cases...].
                for t in &ins.targets {
                    match index.get(t) {
                        Some(&ti) => q.push_back((ti, stack, scope)),
                        None => return false,
                    }
                }
            }
            pos += 1;
        }
    }
    true
}

/// `AVM2Code.getStats` (orig 3823): initial walk from entry, then per
/// exception a walk from the handler with (stack 1, scope at try end).
pub fn get_stats(
    insns: &[crate::insn::Insn],
    abc: &Abc,
    body: &swfdec_abc::model::MethodBody,
    init_scope: i32,
    index: &Index,
) -> Option<CodeStats> {
    let mut stats = CodeStats {
        instruction_stats: vec![InsStats::default(); insns.len()],
        maxstack: 0,
        maxscope: 0,
    };
    if !walk_code(insns, abc, &mut stats, 0, 0, init_scope, index) {
        return None;
    }
    let mut scope_pos: i32 = -1;
    for ex in &body.exceptions {
        // strict adr2pos; unresolvable addresses skip this exception the way
        // Java's `catch (ConvertException) { // ignore }` does
        let Some(end_pos) = index.get(&(ex.end as usize)).copied() else {
            continue;
        };
        if scope_pos == -1 {
            scope_pos = stats
                .instruction_stats
                .get(end_pos.wrapping_sub(1))
                .map(|s| s.scopepos_after)
                .unwrap_or(-1);
        }
        let Some(target_pos) = index.get(&(ex.target as usize)).copied() else {
            continue;
        };
        let visited: Vec<bool> = stats.instruction_stats.iter().map(|s| s.seen).collect();
        if !walk_code(insns, abc, &mut stats, target_pos, 1, scope_pos, index) {
            return None;
        }
        let mut max_ip = 0usize;
        for (i, s) in stats.instruction_stats.iter().enumerate() {
            if s.seen && !visited[i] {
                max_ip = i;
            }
        }
        scope_pos = stats.instruction_stats[max_ip].scopepos_after;
        // (Java computes an unused nextIp jump tweak here)
    }
    Some(stats)
}

/// `adr2pos(address, true)` (orig 1711): exact match, else the FIRST
/// instruction after the address (ceil, orig 1736 `-ret-1` = insertion
/// point); `code.size()` when the address equals the code end offset;
/// `None` beyond it (Java throws).
fn adr2pos_nearest(index: &Index, offsets: &[usize], end_addr: usize, addr: usize) -> Option<usize> {
    if let Some(&p) = index.get(&addr) {
        return Some(p);
    }
    if addr == end_addr {
        return Some(offsets.len());
    }
    if addr > end_addr {
        return None;
    }
    offsets.iter().position(|&o| o > addr)
}

/// `AVM2Graph.getThrowStates` (orig 3449). `all_parts` is the populated
/// (reachable) part list; may be extended by part splits.
#[allow(clippy::too_many_arguments)]
pub fn get_throw_states(
    g: &mut PartGraph,
    insns: &[crate::insn::Insn],
    abc: &Abc,
    body: &swfdec_abc::model::MethodBody,
    init_scope: i32,
    all_parts: &mut Vec<PKey>,
    index: &Index,
    offsets: &[usize],
) -> Vec<ThrowState> {
    let Some(stats) = get_stats(insns, abc, body, init_scope, index) else {
        return Vec::new();
    };
    let mut ret: Vec<ThrowState> = Vec::new();
    for (e, ex) in body.exceptions.iter().enumerate() {
        let Some(target_pos) = index.get(&(ex.target as usize)).copied() else {
            continue;
        };
        let Some(mut target_part) = g.search_part_in(target_pos as i64, all_parts) else {
            continue;
        };
        let end_addr = offsets.last().copied().map(|o| o + 1).unwrap_or(0);
        let Some(start_ip) = adr2pos_nearest(index, offsets, end_addr, ex.start as usize) else {
            continue;
        };
        let Some(end_ip) = adr2pos_nearest(index, offsets, end_addr, ex.end as usize) else {
            continue;
        };
        let mut start_part = g.search_part_in(start_ip as i64, all_parts);
        let mut throwing = PartJSet::new();
        for &p in all_parts.iter() {
            let pi = g.index_of(p);
            let ps = g.parts[pi].start;
            let pe = g.parts[pi].end;
            if ps >= start_ip as i64 && ps < end_ip as i64 {
                throwing.insert(p);
            }
        }
        // Catch prologue: newcatch..pushscope yields the scope level after
        // the pushscope.
        let mut part = target_part;
        let mut ip = g.parts[g.index_of(part)].start as usize;
        let mut was_new_catch = false;
        let mut scope_pos: i32 = -1;
        loop {
            let p_pi = g.index_of(part);
            let p_end = g.parts[p_pi].end as i64;
            if ip as i64 > p_end {
                break;
            }
            let name = insns[ip].name;
            if name == "newcatch" {
                was_new_catch = true;
            }
            if name == "pushscope" && was_new_catch {
                scope_pos = stats.instruction_stats[ip].scopepos_after;
                break;
            }
            let single_next = g.parts[p_pi].nexts.len() == 1
                && g.parts[g.parts[p_pi].nexts[0]].refs.len() == 1;
            if ip as i64 == p_end && single_next {
                part = part_key(&g.parts[g.parts[p_pi].nexts[0]]);
                ip = g.parts[g.index_of(part)].start as usize;
                continue;
            }
            ip += 1;
        }
        let mut catch_parts = PartJSet::new();
        let mut splits: Vec<(PKey, PKey)> = Vec::new();
        if scope_pos > -1 {
            walk_catch_parts(
                g,
                insns,
                &stats,
                part,
                ip,
                &mut catch_parts,
                scope_pos,
                all_parts,
                ex.name_index == 0 && ex.type_index == 0,
                &mut splits,
            );
            // Java mutates part objects in place; our value keys go stale —
            // remap (old key) -> (new key of the truncated original).
            for (old_key, new_key) in &splits {
                for slot in all_parts.iter_mut() {
                    if *slot == *old_key {
                        *slot = *new_key;
                    }
                }
                throwing.remap(old_key, *new_key);
                catch_parts.remap(old_key, *new_key);
                if target_part == *old_key {
                    target_part = *new_key;
                }
                if start_part == Some(*old_key) {
                    start_part = Some(*new_key);
                }
                // earlier exceptions' states hold object references in Java;
                // remap their snapshot keys too
                for prev in ret.iter_mut() {
                    for k in prev.throwing_parts.iter_mut() {
                        if *k == *old_key {
                            *k = *new_key;
                        }
                    }
                    for k in prev.catch_parts.iter_mut() {
                        if *k == *old_key {
                            *k = *new_key;
                        }
                    }
                    if prev.target_part == *old_key {
                        prev.target_part = *new_key;
                    }
                    if prev.start_part == Some(*old_key) {
                        prev.start_part = Some(*new_key);
                    }
                }
            }
        } else {
            // "No newcatch..pushscope found in catch, probably swftools":
            // fall back to finding the exception's local register.
            let mut part = target_part;
            let mut ip = g.parts[g.index_of(part)].start as usize;
            let mut local_reg_id: i32 = -1;
            loop {
                let p_pi = g.index_of(part);
                let p_end = g.parts[p_pi].end as i64;
                if ip as i64 > p_end {
                    break;
                }
                let name = insns[ip].name;
                if name == "nop" || name == "debugline" || name == "jump" {
                    // ignore
                } else if let Some(reg) = super::graph::local_write(&insns[ip]) {
                    local_reg_id = reg;
                    break;
                } else {
                    break;
                }
                let single_next = g.parts[p_pi].nexts.len() == 1
                    && g.parts[g.parts[p_pi].nexts[0]].refs.len() == 1;
                if ip as i64 == p_end && single_next {
                    part = part_key(&g.parts[g.parts[p_pi].nexts[0]]);
                    ip = g.parts[g.index_of(part)].start as usize;
                    continue;
                }
                ip += 1;
            }
            if local_reg_id != -1 {
                walk_catch_parts_reg(
                    g,
                    insns,
                    local_reg_id,
                    part,
                    ip + 1,
                    &mut catch_parts,
                    Vec::new(),
                    Vec::new(),
                );
            }
        }
        ret.push(ThrowState {
            exception_id: e as i32,
            state: 0,
            throwing_parts: throwing.to_bucket_order(),
            target_part,
            start_part,
            catch_parts: catch_parts.to_bucket_order(),
        });
    }
    ret
}

/// `walkCatchParts` (orig 3584): collect catch parts at the same or greater
/// scope level; splits a part at a scope drop when code follows.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn walk_catch_parts(
    g: &mut PartGraph,
    insns: &[crate::insn::Insn],
    stats: &CodeStats,
    part: PKey,
    start_ip: usize,
    catch_parts: &mut PartJSet,
    scope_pos: i32,
    all_parts: &mut Vec<PKey>,
    is_finally: bool,
    splits: &mut Vec<(PKey, PKey)>,
) {
    if catch_parts.contains(&part) {
        return;
    }
    let pi = g.index_of(part);
    let part_end = g.parts[pi].end;
    let mut hit: Option<i64> = None;
    let mut ip = start_ip as i64;
    while ip <= part_end {
        if stats.instruction_stats[ip as usize].scopepos_after < scope_pos {
            hit = Some(ip);
            break;
        }
        ip += 1;
    }
    let Some(hit_ip) = hit else {
        catch_parts.insert(part);
        let nexts: Vec<PKey> = g.parts[pi]
            .nexts
            .iter()
            .map(|&n| part_key(&g.parts[n]))
            .collect();
        for n in nexts {
            let n_start = g.parts[g.index_of(n)].start as usize;
            walk_catch_parts(
                g, insns, stats, n, n_start, catch_parts, scope_pos, all_parts, is_finally,
                splits,
            );
        }
        return;
    };
    // popscope can be followed by jump (break/continue): treat the rest of
    // the part as a single block when only kill/jump/debugline follow.
    let only_kill_jump =
        (hit_ip + 1..=part_end).all(|j| matches!(insns[j as usize].name, "kill" | "jump" | "debugline"));
    if only_kill_jump {
        catch_parts.insert(part);
        return;
    }
    if hit_ip < part_end && !is_finally {
        let (second, original_new_key) = split_part(g, part, hit_ip);
        splits.push((part, original_new_key));
        if !all_parts.contains(&second) {
            all_parts.push(second);
        }
    }
    catch_parts.insert(part);
}

/// Java split block: part.end = ip; the new part (ip+1, old end) inherits
/// nexts/refs rewiring, closedTime, level, path.
fn split_part(g: &mut PartGraph, part: PKey, split_ip: i64) -> (PKey, PKey) {
    let pi = g.index_of(part);
    let old_end = g.parts[pi].end;
    let path = g.parts[pi].path.clone();
    let closed_time = g.parts[pi].closed_time;
    let level = g.parts[pi].level;
    let nexts: Vec<usize> = g.parts[pi].nexts.clone();
    g.parts[pi].end = split_ip;
    let sidx = g.parts.len();
    g.parts.push(Part {
        start: split_ip + 1,
        end: old_end,
        nexts: nexts.clone(),
        refs: Vec::new(),
        path,
        level,
        closed_time,
    });
    let second = (split_ip + 1, old_end);
    for &n in &nexts {
        let refs = &mut g.parts[n].refs;
        if let Some(pos) = refs.iter().position(|&r| r == pi) {
            refs.remove(pos);
        }
        refs.push(sidx);
    }
    g.parts[pi].nexts.clear();
    g.parts[pi].nexts.push(sidx);
    g.parts[sidx].refs.push(pi);
    let original_new_key = (g.parts[pi].start, split_ip);
    (second, original_new_key)
}

/// `walkCatchPartsReg` (orig 3540): catch-part detection for handlers
/// without newcatch/pushscope — walk until the exception register is set,
/// collect every part from which it is read.
#[allow(clippy::too_many_arguments)]
fn walk_catch_parts_reg(
    g: &PartGraph,
    insns: &[crate::insn::Insn],
    register_id: i32,
    part: PKey,
    start_ip: usize,
    catch_parts: &mut PartJSet,
    path: Vec<PKey>,
    visited: Vec<PKey>,
) {
    if visited.contains(&part) {
        return;
    }
    let mut visited = visited;
    visited.push(part);
    let mut new_path = path;
    new_path.push(part);
    let pi = g.index_of(part);
    let part_end = g.parts[pi].end as usize;
    let mut ip = start_ip;
    while ip <= part_end {
        let ins = &insns[ip];
        // AVM2Graph.walkCatchPartsReg uses getRegisterId, including the
        // operand-free getlocal0..3 / setlocal0..3 encodings.
        if super::graph::local_write(ins) == Some(register_id) {
            return;
        }
        if ins.name == "kill" && ins.values.first().copied() == Some(register_id as i64) {
            return;
        }
        if super::graph::local_read(ins) == Some(register_id) {
            for p in &new_path {
                catch_parts.insert(*p);
            }
        }
        ip += 1;
    }
    let nexts: Vec<PKey> = g.parts[pi]
        .nexts
        .iter()
        .map(|&n| part_key(&g.parts[n]))
        .collect();
    for n in nexts {
        let n_start = g.parts[g.index_of(n)].start as usize;
        walk_catch_parts_reg(
            g, insns, register_id, n, n_start, catch_parts, new_path.clone(), visited.clone(),
        );
    }
}

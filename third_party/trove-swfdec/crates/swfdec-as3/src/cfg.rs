//! Control-flow graph over the instruction list: basic blocks, dominators
//! (Cooper-Harvey-Kennedy), natural loops and post-dominators.

use crate::error::{As3Error, Result};
use crate::insn::{decode_insns, offset_index, Insn};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct Block {
    /// Inclusive start instruction index.
    pub start: usize,
    /// Exclusive end instruction index.
    pub end: usize,
    pub succs: Vec<usize>,
    pub preds: Vec<usize>,
}

impl Block {
    /// (true_edge, false_edge) instruction indices when the block ends in a
    /// conditional branch.
    pub fn branch_pair(
        &self,
        insns: &[Insn],
        index: &HashMap<usize, usize>,
    ) -> Option<(usize, usize)> {
        let last = &insns[self.end - 1];
        if !last.is_conditional() || last.is_jump() {
            return None;
        }
        let t = last.target().and_then(|t| index.get(&t)).copied()?;
        let f = self.end; // fallthrough
        if f >= insns.len() {
            return None;
        }
        Some((t, f))
    }
}

/// The method's control-flow graph.
pub struct Cfg {
    pub insns: Vec<Insn>,
    pub index: HashMap<usize, usize>,
    pub blocks: Vec<Block>,
    /// Exception ranges as instruction indices: (start, end, handler).
    pub exceptions: Vec<(usize, usize, usize)>,
}

impl Cfg {
    pub fn build(code: &[u8], exceptions: &[(u32, u32, u32)], extra_leaders: &[usize]) -> Result<Cfg> {
        let insns = decode_insns(code)?;
        if insns.is_empty() {
            return Err(As3Error::BadCode("empty method body".into()));
        }
        let index = offset_index(&insns);

        // leaders: first insn, jump targets, and insns after control transfers
        let mut leaders: HashSet<usize> = HashSet::new();
        leaders.insert(0);
        for ins in &insns {
            if ins.is_conditional() || ins.is_terminator() {
                if let Some(t) = ins.target() {
                    if let Some(&ti) = index.get(&t) {
                        leaders.insert(ti);
                    }
                }
                // ins.next is a BYTE offset; index.get validates it
                if let Some(&ni) = index.get(&ins.next) {
                    leaders.insert(ni);
                }
            }
        }
        for (s, e, t) in exceptions {
            if let Some(&si) = index.get(&(*s as usize)) {
                leaders.insert(si);
            }
            // the try-range END splits the flow too: statements after it are
            // linear, not part of the try (FFDec segments by exception range)
            if let Some(&ei) = index.get(&(*e as usize)) {
                leaders.insert(ei);
            }
            if let Some(&ti) = index.get(&(*t as usize)) {
                leaders.insert(ti);
            }
        }
        // caller-supplied splits (catch-handler prologue ends, FFDec
        // getThrowStates: the newcatch..pushscope..setslot prologue never
        // prints as catch body)
        for l in extra_leaders {
            if let Some(&li) = index.get(l) {
                leaders.insert(li);
            }
        }

        let mut starts: Vec<usize> = leaders.into_iter().collect();
        starts.sort_unstable();

        let mut blocks = Vec::with_capacity(starts.len());
        for (bi, &start) in starts.iter().enumerate() {
            let end = starts.get(bi + 1).copied().unwrap_or(insns.len());
            blocks.push(Block {
                start,
                end,
                succs: Vec::new(),
                preds: Vec::new(),
            });
        }

        // resolve instruction indices to block indices when pushing edges
        fn block_starting_at(blocks: &[Block], insn: usize) -> Option<usize> {
            blocks.iter().position(|b| b.start == insn)
        }

        for bi in 0..blocks.len() {
            let last = &insns[blocks[bi].end - 1];
            if last.is_terminator() {
                if last.is_jump() {
                    if let Some(t) = last.target() {
                        if let Some(&ti) = index.get(&t) {
                            if let Some(tb) = block_starting_at(&blocks, ti) {
                                push_edge(&mut blocks, bi, tb);
                            }
                        }
                    }
                }
            } else if let Some((t, f)) = blocks[bi].branch_pair(&insns, &index) {
                // branch edges go to the BLOCK whose *start* is the target /
                // fallthrough instruction
                if let Some(tb) = block_starting_at(&blocks, t) {
                    push_edge(&mut blocks, bi, tb);
                }
                if let Some(fb) = block_starting_at(&blocks, f) {
                    push_edge(&mut blocks, bi, fb);
                }
            } else if let Some(&fall) = index.get(&last.next) {
                if let Some(fb) = block_starting_at(&blocks, fall) {
                    push_edge(&mut blocks, bi, fb);
                }
            }
        }

        let exc = exceptions
            .iter()
            .map(|(s, e, t)| {
                (
                    index.get(&(*s as usize)).copied().unwrap_or(0),
                    index.get(&(*e as usize)).copied().unwrap_or(insns.len()),
                    index.get(&(*t as usize)).copied().unwrap_or(0),
                )
            })
            .collect();

        Ok(Cfg {
            insns,
            index,
            blocks,
            exceptions: exc,
        })
    }

    /// Block index containing instruction index `insn`.
    pub fn block_of_insn(&self, insn: usize) -> usize {
        self.blocks
            .iter()
            .position(|b| insn >= b.start && insn < b.end)
            .unwrap_or(0)
    }

    /// Reverse post-order of blocks reachable from the entry (block 0).
    fn rpo(&self) -> Vec<usize> {
        let mut visited = HashSet::new();
        let mut post = Vec::new();
        // iterative DFS
        let mut stack = vec![(0usize, 0usize)]; // (block, succ ix)
        visited.insert(0);
        while let Some(&mut (b, ref mut si)) = stack.last_mut() {
            if *si < self.blocks[b].succs.len() {
                let s = self.blocks[b].succs[*si];
                *si += 1;
                if visited.insert(s) {
                    stack.push((s, 0));
                }
            } else {
                post.push(b);
                stack.pop();
            }
        }
        post.reverse();
        post
    }

    /// Immediate dominators (Cooper-Harvey-Kennedy with real RPO numbers).
    /// `idom[b]`; the entry's idom is itself.
    pub fn idoms(&self) -> Vec<Option<usize>> {
        let n = self.blocks.len();
        let rpo = self.rpo();
        let mut rpo_num = vec![usize::MAX; n];
        for (i, &b) in rpo.iter().enumerate() {
            rpo_num[b] = i;
        }

        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, b) in self.blocks.iter().enumerate() {
            for &s in &b.succs {
                preds[s].push(i);
            }
        }

        let mut idom: Vec<Option<usize>> = vec![None; n];
        idom[0] = Some(0);

        let mut changed = true;
        while changed {
            changed = false;
            for &b in &rpo {
                if b == 0 {
                    continue;
                }
                let mut new_idom: Option<usize> = None;
                for &p in &preds[b] {
                    if idom[p].is_none() && p != 0 {
                        continue;
                    }
                    new_idom = match new_idom {
                        None => Some(p),
                        Some(existing) => {
                            Some(intersect_idom(&idom, &rpo_num, existing, p))
                        }
                    };
                }
                if let Some(ni) = new_idom {
                    if idom[b] != Some(ni) {
                        idom[b] = Some(ni);
                        changed = true;
                    }
                }
            }
        }
        idom
    }

    /// Immediate post-dominators: the dominator tree of the REVERSED graph,
    /// via the same CHK algorithm. `post_idom[b]` — exit blocks are their
    /// own roots. Returns (pidom, reversed-RPO numbers).
    pub fn post_idoms(&self) -> (Vec<Option<usize>>, Vec<usize>) {
        let n = self.blocks.len();
        // virtual exit node: all no-successor blocks return to it, giving the
        // reversed graph a single root (multiple returns otherwise form a
        // forest whose intersects are meaningless)
        let exit = n;
        let m = n + 1;
        let mut rpreds: Vec<Vec<usize>> = vec![Vec::new(); m];
        for (i, b) in self.blocks.iter().enumerate() {
            for &s in &b.succs {
                rpreds[s].push(i);
            }
            if b.succs.is_empty() {
                rpreds[exit].push(i);
            }
        }
        // rpo of the reversed graph: DFS over reversed edges from the exit
        let mut visited = HashSet::new();
        let mut post = Vec::new();
        let mut stack = vec![(exit, 0usize)];
        visited.insert(exit);
        while let Some(&mut (b, ref mut si)) = stack.last_mut() {
            if *si < rpreds[b].len() {
                let p = rpreds[b][*si];
                *si += 1;
                if visited.insert(p) {
                    stack.push((p, 0));
                }
            } else {
                post.push(b);
                stack.pop();
            }
        }
        let post_rpo: Vec<usize> = post.into_iter().rev().collect();
        let mut post_rpo_num = vec![usize::MAX; m];
        for (i, &b) in post_rpo.iter().enumerate() {
            post_rpo_num[b] = i;
        }

        let mut pidom: Vec<Option<usize>> = vec![None; m];
        pidom[exit] = Some(exit);

        let mut changed = true;
        while changed {
            changed = false;
            for &b in &post_rpo {
                if b == exit || pidom[b].is_some() {
                    continue;
                }
                let mut new_pidom: Option<usize> = None;
                let mut succs: Vec<usize> = self.blocks[b].succs.clone();
                if succs.is_empty() {
                    succs.push(exit);
                }
                for &s in &succs {
                    if pidom[s].is_none() {
                        continue;
                    }
                    new_pidom = match new_pidom {
                        None => Some(s),
                        Some(existing) => {
                            Some(intersect_by(&pidom, &post_rpo_num, existing, s))
                        }
                    };
                }
                if let Some(pi) = new_pidom {
                    pidom[b] = Some(pi);
                    changed = true;
                }
            }
        }
        // map back: drop the virtual exit entry; joins that resolve to the
        // virtual exit stay as `n` (callers treat out-of-range as no-stop)
        pidom.truncate(n);
        (pidom, post_rpo_num)
    }

    /// Natural loops from back-edges: sorted (header, members). A back edge
    /// is dominance-based, or (jump-to-condition loops, where an entry jump
    /// bypasses the header) a compare-branch targeting a block at a lower
    /// address.
    pub fn natural_loops(&self, idom: &[Option<usize>]) -> Vec<(usize, Vec<usize>)> {
        let mut back_edges: Vec<(usize, usize)> = Vec::new(); // (entry, header)
        for (bi, b) in self.blocks.iter().enumerate() {
            for &s in &b.succs {
                let dominance_back = self.dominates(&idom, s, bi);
                // address-based: `label body; …; iflt body` loops where an
                // entry `jump cond` breaks header dominance. Only plain
                // compare-branches count — lookupswitch dispatch stays out.
                let last = &self.insns[b.end - 1];
                let address_back = self.blocks[s].start < self.blocks[bi].start
                    && last.name.starts_with("if")
                    && last.name != "lookupswitch";
                if dominance_back || address_back {
                    // header s dominates block bi (or targets earlier code)
                    // → bi→s is a back edge
                    back_edges.push((bi, s));
                }
            }
        }
        let mut loops: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut by_header: HashMap<usize, Vec<usize>> = HashMap::new();
        for (entry, header) in back_edges {
            let members = by_header.entry(header).or_default();
            if !members.contains(&entry) {
                members.push(entry);
            }
            let mut i = 0usize;
            let mut all = vec![header, entry];
            while i < all.len() {
                let m = all[i];
                i += 1;
                if m == header {
                    continue;
                }
                for &p in &self.blocks[m].preds {
                    if !all.contains(&p) {
                        all.push(p);
                        if !members.contains(&p) {
                            members.push(p);
                        }
                    }
                }
            }
        }
        for (header, mut members) in by_header {
            members.sort_unstable();
            loops.push((header, members));
        }
        loops.sort_by_key(|(h, _)| self.blocks[*h].start);
        loops
    }

    /// Does block `a` dominate block `b`?
    pub fn dominates(&self, idom: &[Option<usize>], a: usize, b: usize) -> bool {
        let mut cur = Some(b);
        while let Some(c) = cur {
            if c == a {
                return true;
            }
            if c == 0 {
                break;
            }
            cur = idom[c];
        }
        a == b
    }

    /// The nearest common post-dominator of two blocks.
    /// The nearest common post-dominator of two blocks (LCA in the
    /// post-dominator tree), ordered by the reversed graph's RPO.
    pub fn common_pdom(
        &self,
        pidom: &[Option<usize>],
        post_rpo_num: &[usize],
        a: usize,
        b: usize,
    ) -> usize {
        intersect_by(pidom, post_rpo_num, a, b)
    }
}



/// CHK intersect: pick the common dominator by walking the deeper chain
/// upward, ordered by reverse-post-order numbers.
fn intersect_idom(
    idom: &[Option<usize>],
    rpo_num: &[usize],
    mut a: usize,
    mut b: usize,
) -> usize {
    while a != b {
        while rpo_num[a] > rpo_num[b] {
            a = idom[a].unwrap_or(0);
        }
        while rpo_num[b] > rpo_num[a] {
            b = idom[b].unwrap_or(0);
        }
    }
    a
}



/// CHK intersect: pick the common dominator by walking the deeper chain
/// upward, ordered by reverse-post-order numbers.
fn intersect_by(
    idom: &[Option<usize>],
    rpo_num: &[usize],
    mut a: usize,
    mut b: usize,
) -> usize {
    // Chains can hit unprocessed/unreachable nodes (rpo_num == usize::MAX,
    // e.g. the method entry when no path leads to an exit). Bounded walk with
    // a deterministic fallback keeps the caller terminating.
    let limit = idom.len() * 2 + 8;
    let mut steps = 0usize;
    while a != b {
        steps += 1;
        if steps > limit {
            return b;
        }
        if rpo_num[a] == usize::MAX {
            return b;
        }
        if rpo_num[b] == usize::MAX {
            return a;
        }
        while rpo_num[a] > rpo_num[b] {
            match idom[a] {
                Some(n) if n != a => a = n,
                _ => return b,
            }
            if rpo_num[a] == usize::MAX {
                return b;
            }
        }
        while rpo_num[b] > rpo_num[a] {
            match idom[b] {
                Some(n) if n != b => b = n,
                _ => return a,
            }
            if rpo_num[b] == usize::MAX {
                return a;
            }
        }
    }
    a
}

fn push_edge(blocks: &mut [Block], from: usize, to: usize) {
    if !blocks[from].succs.contains(&to) {
        blocks[from].succs.push(to);
    }
    if !blocks[to].preds.contains(&from) {
        blocks[to].preds.push(from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_blocks_from_conditional() {
        // d0 30 26 13 +3 ... fallthrough block ... target block
        let code = [
            0xd0, 0x30, 0x26, // getlocal0, pushscope, pushtrue
            0x13, 0x02, 0x00, 0x00, // ifeq +2 insns (getlex, returnvalue)
            0x26, 0x47, // pushtrue, returnvalue (branch taken)
            0x60, 0x00, 0x47, // getlex "", returnvalue (fallthrough)
        ];
        let cfg = Cfg::build(&code, &[], &[]).expect("cfg");
        assert!(cfg.blocks.len() >= 3);
        let branch = cfg
            .blocks
            .iter()
            .find(|b| cfg.insns[b.end - 1].name == "ifeq")
            .expect("branch block");
        assert_eq!(branch.succs.len(), 2);
    }

    #[test]
    fn natural_loop_detection() {
        // d0 30 24 00 10 -4 → jump back to pushbyte
        let code = [
            0xd0, 0x30, // getlocal0, pushscope
            0x24, 0x00, // pushbyte 0
            0x10, 0xfc, 0xff, 0xff, // jump -4 → offset 2
        ];
        let cfg = Cfg::build(&code, &[], &[]).expect("cfg");
        let idom = cfg.idoms();
        let loops = cfg.natural_loops(&idom);
        assert!(!loops.is_empty(), "backwards jump forms a loop");
    }

    #[test]
    fn idom_entry_is_self() {
        let code = [0xd0, 0x47]; // getlocal0, returnvalue
        let cfg = Cfg::build(&code, &[], &[]).expect("cfg");
        let idom = cfg.idoms();
        assert_eq!(idom[0], Some(0));
    }
}

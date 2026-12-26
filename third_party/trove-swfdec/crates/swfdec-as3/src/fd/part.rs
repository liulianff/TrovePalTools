//! Port of FFDec's graph-part stage: `Graph.makeGraph` (Graph.java orig
//! 5429–5610), its `AVM2Code.visitCode` reference map (orig 3898–3978),
//! `GraphPart` and `GraphPath` (GraphPath.java).
//!
//! Faithfulness notes, all verified against the 26.5.0 sources:
//! * part identity is (start, end) inclusive; `end == -1` marks an open part
//! * split points: exits (`returnvalue`/`returnvoid`/`throw`, included in the
//!   part), `jump` (included, continue at its target), branches (`if*` and
//!   `lookupswitch`, included; `AVM2Instruction.getBranches` returns
//!   [target0, fallthrough] for both), and merge points (`visited[ip]` or a
//!   second predecessor recorded in the visitCode refs map)
//! * ignored instructions are only Label/DebugLine and only when
//!   deobfuscate is on (`removeLabelsAndDebugLine`, AVM2Code orig 4162, runs
//!   solely inside the deobfuscate branch of `convertMethodBody`); `nop` is
//!   NOT ignored
//! * alternate entries = exception start + target per exception (the Java
//!   `alternateEntries.add(ex.end)` line is commented out), each seeded
//!   through a synthetic (-1,-1) parent part
//! * switch statements are not structured here: FFDec builds `SwitchItem`
//!   only for try/finally handling, and the oracle export of chat.swf
//!   contains no `switch` statements at all
//! * `checkIp` is the identity function (Graph.java orig 5349)

use std::collections::HashMap;
use std::collections::VecDeque;

use crate::insn::Insn;

/// `GraphPath`: branch decisions taken to reach a part. `branch_ips` holds
/// the branch instruction positions, `branch_indices` the taken-branch
/// indices (see `sub`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GraphPath {
    pub root_name: Option<String>,
    pub branch_ips: Vec<i64>,
    pub branch_indices: Vec<i64>,
}

impl GraphPath {
    pub fn new() -> Self {
        Self {
            root_name: None,
            branch_ips: Vec::new(),
            branch_indices: Vec::new(),
        }
    }

    /// `new GraphPath(String rootName)`.
    pub fn with_root(root_name: &str) -> Self {
        Self {
            root_name: Some(root_name.to_string()),
            ..Self::new()
        }
    }

    /// `sub`: append a branch decision (branch index, branch instruction).
    pub fn sub(&self, branch_index: i64, code_pos: i64) -> Self {
        let mut next = self.clone();
        next.branch_ips.push(code_pos);
        next.branch_indices.push(branch_index);
        next
    }

    /// `parent`: first `len` decisions.
    pub fn parent(&self, len: usize) -> Self {
        Self {
            root_name: self.root_name.clone(),
            branch_ips: self.branch_ips[..len].to_vec(),
            branch_indices: self.branch_indices[..len].to_vec(),
        }
    }

    pub fn starts_with(&self, other: &Self) -> bool {
        if self.branch_ips.len() < other.branch_ips.len() {
            return false;
        }
        for i in 0..other.branch_ips.len() {
            if self.branch_ips[i] != other.branch_ips[i]
                || self.branch_indices[i] != other.branch_indices[i]
            {
                return false;
            }
        }
        true
    }

    pub fn length(&self) -> usize {
        self.branch_indices.len()
    }

    /// `get(index)` — the branch index taken at decision `index`.
    pub fn get(&self, index: usize) -> i64 {
        self.branch_indices[index]
    }

    /// `getKey(index)` — the branch instruction position of decision `index`.
    pub fn get_key(&self, index: usize) -> i64 {
        self.branch_ips[index]
    }
}

impl Default for GraphPath {
    fn default() -> Self {
        Self::new()
    }
}

/// `GraphPart`: instruction range [start, end] inclusive. `end == -1` while
/// the part is still open; the synthetic exception-entry markers use
/// (start, end) == (-1, -1) and contain nothing.
#[derive(Debug, Clone)]
pub struct Part {
    pub start: i64,
    pub end: i64,
    /// Successor parts (`nextParts`), as indices into [`PartGraph::parts`].
    pub nexts: Vec<usize>,
    /// Predecessor parts (`refs`), as indices into [`PartGraph::parts`].
    pub refs: Vec<usize>,
    pub path: GraphPath,
    /// `GraphPart.level`.
    pub level: i32,
    /// `GraphPart.closedTime` (set by the closed-time calculation).
    pub closed_time: i32,
}

/// Java `GraphPart` value identity: equality/hashCode use (start, end) only
/// (GraphPart.java equals/hashCode). Sets of parts are keyed by this pair.
pub type PKey = (i64, i64);

/// `GraphPartEdge`: value object keyed by the (from, to) part pair.
pub type Edge = (Option<PKey>, PKey);

pub fn part_key(part: &Part) -> PKey {
    (part.start, part.end)
}

impl Part {
    /// `containsIP`.
    pub fn contains_ip(&self, ip: i64) -> bool {
        ip >= self.start && ip <= self.end
    }
}

/// Exception range as (start, end, target) byte offsets, mirroring
/// `ABCException`. `make_graph` converts these to instruction positions the
/// way `AVM2Graph.getExceptions` does (`adr2pos`).
pub type ExRange = (usize, usize, usize);

/// The `Graph` state produced by `make_graph`.
pub struct PartGraph {
    /// Every allocated part, including the synthetic (-1,-1) exception
    /// markers that never enter `all_blocks` (Java keeps them out too).
    pub parts: Vec<Part>,
    /// Closed parts in add order (`Graph.allBlocks`).
    pub all_blocks: Vec<usize>,
    /// `gret`: [entry part of ip 0] + one per alternate entry. `None`
    /// mirrors a Java null when a window never closed at that position.
    pub heads: Vec<Option<usize>>,
    // First occurrence of each value key. Split catch blocks can change
    // their end after construction, so validate hits in index_of.
    index: HashMap<PKey, usize>,
}

impl PartGraph {
    fn push_part(&mut self, start: i64, end: i64, path: GraphPath) -> usize {
        self.parts.push(Part {
            start,
            end,
            nexts: Vec::new(),
            refs: Vec::new(),
            path,
            level: 0,
            closed_time: 0,
        });
        self.parts.len() - 1
    }

    /// `searchPart`: containment search over `all_blocks`, in add order.
    fn search_part(&self, ip: i64) -> Option<usize> {
        if ip < 0 {
            return None;
        }
        for &pi in &self.all_blocks {
            if self.parts[pi].contains_ip(ip) {
                return Some(pi);
            }
        }
        None
    }

    /// Public `searchPart(ip, parts)` over an explicit part list.
    pub fn search_part_in(&self, ip: i64, part_keys: &[PKey]) -> Option<PKey> {
        if ip < 0 {
            return None;
        }
        for &key in part_keys {
            let p = &self.parts[self.index_of(key)];
            if ip >= p.start && ip <= p.end {
                return Some(key);
            }
        }
        None
    }

    /// Identity index of the FIRST part with this value key (Java parts are
    /// value-equal, so any instance behaves identically in sets).
    pub fn index_of(&self, key: PKey) -> usize {
        if let Some(&i) = self.index.get(&key) {
            if part_key(&self.parts[i]) == key {
                return i;
            }
        }
        self.parts
            .iter()
            .position(|p| (p.start, p.end) == key)
            .expect("part key exists")
    }

    /// `populateParts` (Graph.java orig 495): collect every part reachable
    /// from the heads, in BFS discovery order.
    pub fn populate_parts(&self, heads: &[Option<usize>]) -> Vec<PKey> {
        let mut all: Vec<PKey> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut q: VecDeque<usize> = VecDeque::new();
        for head in heads.iter().flatten() {
            let key = part_key(&self.parts[*head]);
            if seen.insert(key) {
                all.push(key);
                q.push_back(*head);
            }
        }
        while let Some(pi) = q.pop_front() {
            for &ni in &self.parts[pi].nexts {
                let key = part_key(&self.parts[ni]);
                if seen.insert(key) {
                    all.push(key);
                    q.push_back(ni);
                }
            }
        }
        all
    }
}

/// `AVM2Code.visitCode` (public, orig 3967): predecessor map over instruction
/// positions. Every position is pre-seeded with an empty list; the entry is
/// walked from position 0 with lastIp 0. For each exception, FFDec visits the
/// start twice (with `start - 1` and `-1`), the handler target with the end
/// position as predecessor, and the end with a negative exception ordinal.
fn visit_code(
    insns: &[Insn],
    index: &HashMap<usize, usize>,
    exceptions: &[ExRange],
) -> Vec<Vec<i64>> {
    let n = insns.len();
    let mut refs: Vec<Vec<i64>> = vec![Vec::with_capacity(2); n];
    visit_from(insns, index, &mut refs, 0, 0);
    for (exception_index, (start, end, target)) in exceptions.iter().enumerate() {
        let start_pos = offset_to_pos(insns, index, *start);
        let end_pos = offset_to_pos(insns, index, *end);
        if let Some(start_pos) = start_pos {
            visit_from(insns, index, &mut refs, start_pos, start_pos as i64 - 1);
            visit_from(insns, index, &mut refs, start_pos, -1);
        }
        if let Some(target_pos) = index.get(target).copied() {
            visit_from(
                insns,
                index,
                &mut refs,
                target_pos,
                end_pos.unwrap_or(insns.len()) as i64,
            );
        }
        if let Some(end_pos) = end_pos {
            visit_from(
                insns,
                index,
                &mut refs,
                end_pos,
                -((exception_index + 1) as i64),
            );
        }
    }
    refs
}

fn offset_to_pos(insns: &[Insn], index: &HashMap<usize, usize>, address: usize) -> Option<usize> {
    if let Some(&pos) = index.get(&address) {
        return Some(pos);
    }
    if address == insns.last().map_or(0, |ins| ins.next) {
        return Some(insns.len());
    }
    insns.iter().position(|ins| ins.offset > address)
}

/// Private `visitCode` walk (orig 3898): linear walk recording each
/// position's predecessor, stopping where a second predecessor arrives.
/// `jump` chases its target; `lookupswitch` continues at its default target
/// (operands[0]) and queues the case targets (operands[2..]); if-type
/// instructions queue only the jump target.
fn visit_from(
    insns: &[Insn],
    index: &HashMap<usize, usize>,
    refs: &mut [Vec<i64>],
    start_ip: usize,
    start_last: i64,
) {
    let mut q: VecDeque<(usize, i64)> = VecDeque::new();
    q.push_back((start_ip, start_last));
    while let Some((mut ip, mut last)) = q.pop_front() {
        while ip < insns.len() {
            refs[ip].push(last);
            last = ip as i64;
            if refs[ip].len() > 1 {
                break;
            }
            let name = insns[ip].name;
            if matches!(name, "throw" | "returnvalue" | "returnvoid") {
                break;
            }
            if name == "lookupswitch" {
                // FFDec operands[2..] = case offsets; our decode keeps them
                // in targets[1..] with targets[0] = default.
                for t in insns[ip].targets.iter().skip(1) {
                    if let Some(&ti) = index.get(t) {
                        q.push_back((ti, ip as i64));
                    }
                }
                match index.get(&insns[ip].targets[0]) {
                    Some(&ti) => {
                        ip = ti;
                        continue;
                    }
                    None => break,
                }
            }
            if name == "jump" {
                match index.get(&insns[ip].targets[0]) {
                    Some(&ti) => {
                        ip = ti;
                        continue;
                    }
                    // Java logs the bad jump at FINE and falls through to ip++
                    None => {}
                }
            } else if name.starts_with("if") {
                if let Some(&ti) = index.get(&insns[ip].targets[0]) {
                    q.push_back((ti, ip as i64));
                }
            }
            ip += 1;
        }
    }
}

fn is_ignored(name: &str, deobfuscate: bool) -> bool {
    deobfuscate && matches!(name, "label" | "debugline")
}

fn is_exit(name: &str) -> bool {
    matches!(name, "returnvalue" | "returnvoid" | "throw")
}

/// `AVM2Instruction.getBranches` (orig 737): for `if*` (IfTypeIns, which
/// also covers JumpIns — the separate makeGraph jump handler never calls
/// this) it is [jump target, fallthrough]; for `lookupswitch` it is
/// [default, case targets...] with NO fallthrough. Unresolvable positions
/// (malformed code) are skipped where Java's `adr2pos` would throw.
fn get_branches(ins: &Insn, index: &HashMap<usize, usize>) -> Vec<usize> {
    let mut ret = Vec::with_capacity(2);
    if ins.name.starts_with("if") {
        if let Some(t) = ins.targets.first() {
            if let Some(&ti) = index.get(t) {
                ret.push(ti);
            }
        }
        if let Some(&fi) = index.get(&ins.next) {
            ret.push(fi);
        }
    }
    if ins.name == "lookupswitch" {
        for t in &ins.targets {
            if let Some(&ti) = index.get(t) {
                ret.push(ti);
            }
        }
    }
    ret
}

/// `Graph.makeGraph` (orig 5429): BFS over instruction windows, building the
/// part list and entry heads. `exceptions` are (start, end, target) byte
/// offsets from the method body; `deobfuscate` toggles the Label/DebugLine
/// ignore flag that `removeLabelsAndDebugLine` would set.
pub fn make_graph(insns: &[Insn], exceptions: &[ExRange], deobfuscate: bool) -> PartGraph {
    build_graph(insns, exceptions, deobfuscate, true)
}

// Only the graph inspection API needs materialized branch paths. The FD
// pipeline operates on edges and keys. Copying the full path to both arms
// of every conditional costs quadratic space on long sequences of ifs.
pub(super) fn make_body_graph(insns: &[Insn], exceptions: &[ExRange]) -> PartGraph {
    build_graph(insns, exceptions, false, false)
}

fn build_graph(insns: &[Insn], exceptions: &[ExRange], deobfuscate: bool, paths: bool) -> PartGraph {
    let n = insns.len();
    let index: HashMap<usize, usize> = insns
        .iter()
        .enumerate()
        .map(|(i, ins)| (ins.offset, i))
        .collect();

    let mut alternate_entries: Vec<usize> = Vec::new();
    for (s, _e, t) in exceptions {
        if let Some(&si) = index.get(s) {
            alternate_entries.push(si);
        }
        if let Some(&ti) = index.get(t) {
            alternate_entries.push(ti);
        }
    }
    let refs = visit_code(insns, &index, exceptions);

    let mut g = PartGraph {
        parts: Vec::new(),
        all_blocks: Vec::new(),
        heads: Vec::new(),
        index: HashMap::new(),
    };
    let mut visited = vec![false; n];

    // MakeGraphWindow(parent, path, startIp, lastIp)
    let mut q: VecDeque<(Option<usize>, GraphPath, usize, i64)> = VecDeque::new();
    q.push_back((None, GraphPath::new(), 0, 0));
    for &pos in &alternate_entries {
        let e1 = g.push_part(-1, -1, GraphPath::with_root("e"));
        q.push_back((Some(e1), GraphPath::with_root("e"), pos, pos as i64));
    }

    let trace = std::env::var("TSD_GRAPH_TRACE").is_ok();
    'windows: while let Some((parent, path, start_ip, win_last)) = q.pop_front() {
        let mut ip = start_ip;
        let mut last_ip = win_last;
        if trace {
            eprintln!(
                "window start_ip={} last_ip={} parent={:?}",
                start_ip, win_last, parent
            );
        }

        if let Some(found) = visited.get(ip).copied().unwrap_or(true).then(|| g.search_part(ip as i64)).flatten() {
            if let Some(p) = parent {
                g.parts[found].refs.push(p);
                g.parts[p].nexts.push(found);
            }
            continue;
        }

        // ret = new GraphPart(ip, -1); only `cur` (possibly a continuation)
        // is ever added to all_blocks, at its closure point.
        let ret = g.push_part(ip as i64, -1, path.clone());
        let mut cur = ret;
        if let Some(p) = parent {
            g.parts[ret].refs.push(p);
            g.parts[p].nexts.push(ret);
        }

        while ip < n {
            let aip = ip; // Graph.checkIp is the identity
            if visited[ip] || (ip != start_ip && refs[ip].len() > 1) {
                g.parts[cur].end = last_ip;
                g.all_blocks.push(cur);
                match g.search_part(aip as i64) {
                    Some(found) => {
                        g.parts[cur].nexts.push(found);
                        g.parts[found].refs.push(cur);
                        break;
                    }
                    None => {
                        let next_part = g.push_part(aip as i64, -1, path.clone());
                        g.parts[cur].nexts.push(next_part);
                        g.parts[next_part].refs.push(cur);
                        cur = next_part;
                    }
                }
            }
            visited[ip] = true;
            ip = aip;
            last_ip = ip as i64;
            let name = insns[ip].name;
            if is_ignored(name, deobfuscate) {
                ip += 1;
                continue;
            }
            if is_exit(name) {
                g.parts[cur].end = ip as i64;
                g.all_blocks.push(cur);
                break;
            } else if name == "jump" {
                g.parts[cur].end = ip as i64;
                g.all_blocks.push(cur);
                let target = insns[ip].targets[0];
                // adr2pos(target); a bad target lands out of range and the
                // window degenerates exactly as the Java walk would
                let tip = index.get(&target).copied().unwrap_or(n);
                if trace {
                    eprintln!("  jump close cur={cur} ip={ip} -> queue {tip}");
                }
                q.push_back((Some(cur), path.clone(), tip, last_ip));
                // Java then sets lastIp = -1, a dead store there too (the
                // window was already queued with the jump position)
                break;
            } else if name.starts_with("if") || name == "lookupswitch" {
                g.parts[cur].end = ip as i64;
                g.all_blocks.push(cur);
                let branches = get_branches(&insns[ip], &index);
                if trace {
                    eprintln!("  branch close cur={cur} ip={ip} -> queue {branches:?}");
                }
                for (i, b) in branches.into_iter().enumerate() {
                    q.push_back((Some(cur), if paths { path.sub(i as i64, ip as i64) } else { GraphPath::new() }, b, ip as i64));
                }
                break;
            }
            ip += 1;
        }

        if g.parts[cur].end == -1 && ip >= n {
            if g.parts[cur].start == n as i64 {
                g.parts[cur].end = n as i64;
                g.all_blocks.push(cur);
            } else {
                g.parts[cur].end = (ip - 1) as i64;
                let mut linked = false;
                for pi in g.all_blocks.clone() {
                    if g.parts[pi].start == ip as i64 {
                        g.parts[pi].refs.push(cur);
                        g.parts[cur].nexts.push(pi);
                        g.all_blocks.push(cur);
                        linked = true;
                        break;
                    }
                }
                if linked {
                    continue 'windows;
                }
                let gp = g.push_part(ip as i64, ip as i64, path.clone());
                g.all_blocks.push(gp);
                g.parts[gp].refs.push(cur);
                g.parts[cur].nexts.push(gp);
                g.all_blocks.push(cur);
            }
        }
    }

    for (i, part) in g.parts.iter().enumerate() {
        g.index.entry(part_key(part)).or_insert(i);
    }
    g.heads.push(g.search_part(0));
    for &pos in &alternate_entries {
        g.heads.push(g.search_part(pos as i64));
    }
    g
}

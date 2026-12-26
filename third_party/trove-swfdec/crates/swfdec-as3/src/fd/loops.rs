//! Port of FFDec's loop analysis: `LoopDetector` (LoopDetector.java,
//! orig 26–1310), `GraphPrecontinueDetector` (graph/precontinues/, orig
//! 26–480) and the `Loop`/`ThrowState`/`GraphPartEdge` value types.
//!
//! Identity notes: Java `GraphPart` is value-equal by (start, end), so every
//! set of parts is keyed by [`PKey`] here, and `Loop` is identified by its
//! `id` which we model as the index into the loops vector. Java `HashSet`
//! iteration order never leaks into loop-analysis results (verified per
//! call site), so ordered sets are plain `Vec`s with linear `contains`.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;

use super::part::{part_key, Edge, PartGraph, PKey};

/// `ThrowState` (ThrowState.java): identity is `exception_id`.
#[derive(Debug, Clone)]
pub struct ThrowState {
    pub exception_id: i32,
    pub state: i32,
    /// Java: `HashSet<GraphPart>` — membership only in loop analysis.
    pub throwing_parts: Vec<PKey>,
    pub target_part: PKey,
    pub start_part: Option<PKey>,
    /// Java: `HashSet<GraphPart>` — membership only in loop analysis.
    pub catch_parts: Vec<PKey>,
}

/// `Loop` (Loop.java). Field names keep the Java names (loopContinue, ...).
#[derive(Debug, Clone)]
pub struct LoopData {
    pub id: u64,
    pub continue_part: Option<PKey>,
    pub break_part: Option<PKey>,
    pub pre_continue: Option<PKey>,
    /// `backEdges` — despite the name this is a set of tail parts.
    pub back_edges: Vec<PKey>,
    pub break_candidates: Vec<PKey>,
    pub break_candidates_levels: Vec<i32>,
    pub leads_to_mark: i32,
    pub reachable_mark: i32,
    pub phase: i32,
    pub break_candidates_locked: i32,
    pub stop_parts: Vec<PKey>,
    /// `loopBody` — LinkedHashSet: insertion order matters.
    pub loop_body: Vec<PKey>,
    /// `edgesOutside` — LinkedHashSet.
    pub edges_outside: Vec<Edge>,
    pub order_part: Option<PKey>,
    /// Parent loop as index into the loops vector.
    pub parent_loop: Option<usize>,
}

impl LoopData {
    pub(super) fn new(id: u64, continue_part: Option<PKey>, break_part: Option<PKey>) -> Self {
        Self {
            id,
            continue_part,
            break_part,
            pre_continue: None,
            back_edges: Vec::new(),
            break_candidates: Vec::new(),
            break_candidates_levels: Vec::new(),
            leads_to_mark: 0,
            reachable_mark: 0,
            phase: 0,
            break_candidates_locked: 0,
            stop_parts: Vec::new(),
            loop_body: Vec::new(),
            edges_outside: Vec::new(),
            order_part: None,
            parent_loop: None,
        }
    }
}

/// `ThrowPrevNextWalker` (ThrowPrevNextWalker.java): nextParts + throw-state
/// edges; `getPrev` also drops synthetic (start < 0) parts.
pub struct ThrowPrevNextWalker {
    throw_map: HashMap<PKey, Vec<PKey>>,
    reverse_throw_map: HashMap<PKey, Vec<PKey>>,
}

impl ThrowPrevNextWalker {
    pub fn new(throw_states: &[ThrowState]) -> Self {
        let mut throw_map: HashMap<PKey, Vec<PKey>> = HashMap::new();
        let mut reverse_throw_map: HashMap<PKey, Vec<PKey>> = HashMap::new();
        for ts in throw_states {
            for &t in &ts.throwing_parts {
                throw_map.entry(t).or_default().push(ts.target_part);
            }
            reverse_throw_map
                .entry(ts.target_part)
                .or_default()
                .extend_from_slice(&ts.throwing_parts);
        }
        Self {
            throw_map,
            reverse_throw_map,
        }
    }

    /// `getPrev`: refs + reverse-throw predecessors, without synthetics.
    pub fn get_prev(&self, g: &PartGraph, key: PKey) -> Vec<PKey> {
        let pi = g.index_of(key);
        let mut ret: Vec<PKey> = g.parts[pi].refs.iter().map(|&r| part_key(&g.parts[r])).collect();
        if let Some(rev) = self.reverse_throw_map.get(&key) {
            ret.extend_from_slice(rev);
        }
        ret.retain(|&k| k.0 >= 0);
        ret
    }

    /// `getNext`: nextParts + throw successors.
    pub fn get_next(&self, g: &PartGraph, key: PKey) -> Vec<PKey> {
        let pi = g.index_of(key);
        let mut ret: Vec<PKey> = g.parts[pi]
            .nexts
            .iter()
            .map(|&n| part_key(&g.parts[n]))
            .collect();
        if let Some(th) = self.throw_map.get(&key) {
            ret.extend_from_slice(th);
        }
        ret
    }
}

/// `BasicPrevNextWalker`: plain refs/nextParts access.
pub struct BasicPrevNextWalker;

impl BasicPrevNextWalker {
    pub fn get_prev(&self, g: &PartGraph, key: PKey) -> Vec<PKey> {
        g.parts[g.index_of(key)]
            .refs
            .iter()
            .map(|&r| part_key(&g.parts[r]))
            .collect()
    }
    pub fn get_next(&self, g: &PartGraph, key: PKey) -> Vec<PKey> {
        g.parts[g.index_of(key)]
            .nexts
            .iter()
            .map(|&n| part_key(&g.parts[n]))
            .collect()
    }
}

/// `LoopDetector.getBackEdges` (orig 1246): DFS from the entry collecting
/// edges whose target is on the current path.
pub fn get_back_edges(
    g: &PartGraph,
    first_part: PKey,
    throw_states: &[ThrowState],
) -> Vec<Edge> {
    // Explicit leave frames keep one active DFS path. Cloning the entire
    // path for every pending successor makes deep, acyclic graphs quadratic.
    let mut stack = vec![((None, first_part), false)];
    let mut active = HashSet::new();
    let mut visited = HashSet::new();
    let mut back_edges = Vec::new();
    while let Some((edge, leaving)) = stack.pop() {
        let part = edge.1;
        if leaving {
            active.remove(&part);
            continue;
        }
        if !visited.insert(part) {
            if active.contains(&part) && !back_edges.contains(&edge) {
                back_edges.push(edge);
            }
            continue;
        }
        active.insert(part);
        stack.push((edge, true));
        for &ni in &g.parts[g.index_of(part)].nexts {
            stack.push(((Some(part), part_key(&g.parts[ni])), false));
        }
        for ts in throw_states {
            if ts.throwing_parts.contains(&part) {
                stack.push(((Some(part), ts.target_part), false));
            }
        }
    }
    back_edges
}

/// `buildNaturalLoop` (orig 1024).
fn build_natural_loop(
    g: &PartGraph,
    tail: PKey,
    header: PKey,
    pnw: &ThrowPrevNextWalker,
) -> Vec<PKey> {
    let mut loop_parts: Vec<PKey> = Vec::new();
    if tail == header {
        loop_parts.push(header);
        return loop_parts;
    }
    loop_parts.push(header);
    loop_parts.push(tail);
    let mut stack = vec![tail];
    while let Some(x) = stack.pop() {
        for p in pnw.get_prev(g, x) {
            if !loop_parts.contains(&p) {
                loop_parts.push(p);
                stack.push(p);
            }
        }
    }
    loop_parts
}

/// `computeParentLoops` (orig 136): smallest strict superset body.
pub fn compute_parent_loops(loops: &mut [LoopData]) {
    let n = loops.len();
    for i in 0..n {
        let child = loops[i].loop_body.clone();
        let mut best_parent: Option<usize> = None;
        let mut best_size = i64::MAX;
        for j in 0..n {
            if i == j {
                continue;
            }
            let candidate = &loops[j].loop_body;
            if candidate.len() > child.len()
                && child.iter().all(|c| candidate.contains(c))
                && (candidate.len() as i64) < best_size
            {
                best_size = candidate.len() as i64;
                best_parent = Some(j);
            }
        }
        loops[i].parent_loop = best_parent;
    }
}

/// `calculateClosedTime` (orig 181): close nodes once every input edge is
/// visited; assigns `Part.closed_time` in close order.
pub fn calculate_closed_time(g: &mut PartGraph, heads: &[PKey], loops: &[LoopData]) {
    let mut opened: VecDeque<PKey> = VecDeque::new();
    let mut closed: HashSet<PKey> = HashSet::new();
    let mut visited_edges: HashSet<(PKey, PKey)> = HashSet::new();
    for &h in heads {
        let hi = g.index_of(h);
        for &r in &g.parts[hi].refs {
            visited_edges.insert((part_key(&g.parts[r]), h));
        }
    }
    for el in loops {
        let cont = el.continue_part.unwrap_or((-1, -1));
        for &be in &el.back_edges {
            visited_edges.insert((be, cont));
        }
    }
    let mut closed_time = 1i32;
    for &h in heads {
        opened.push_back(h);
        while let Some(part) = opened.pop_front() {
            if closed.contains(&part) {
                continue;
            }
            let pi = g.index_of(part);
            let mut ready = true;
            for &r in &g.parts[pi].refs {
                let e = (part_key(&g.parts[r]), part);
                if !visited_edges.contains(&e) {
                    ready = false;
                    break;
                }
            }
            if !ready {
                continue;
            }
            let nexts: Vec<PKey> = g.parts[pi]
                .nexts
                .iter()
                .map(|&n| part_key(&g.parts[n]))
                .collect();
            for n in nexts {
                opened.push_back(n);
                visited_edges.insert((part, n));
            }
            closed.insert(part);
            g.parts[pi].closed_time = closed_time;
            closed_time += 1;
        }
    }
}

/// `LoopComparator` (orig 1283).
fn loop_compare(g: &PartGraph, a: &LoopData, b: &LoopData) -> std::cmp::Ordering {
    let order_of = |l: &LoopData| -> PKey {
        l.order_part.or(l.continue_part).unwrap_or((-1, -1))
    };
    let ct = |k: PKey| -> i32 { g.parts[g.index_of(k)].closed_time };
    let o1 = order_of(a);
    let o2 = order_of(b);
    let ret = ct(o1) - ct(o2);
    if ret != 0 {
        return ret.cmp(&0);
    }
    let ret = (if a.break_part.is_none() { 1 } else { 0 })
        - (if b.break_part.is_none() { 1 } else { 0 });
    if ret != 0 {
        return ret.cmp(&0);
    }
    match (a.break_part, b.break_part) {
        (Some(x), Some(y)) => ct(y).cmp(&ct(x)),
        _ => std::cmp::Ordering::Equal,
    }
}

/// Java's parentLoop is an object reference. Preserve that identity when
/// reordering the index-based Rust representation, including equal-size
/// candidate parents selected in discovery order.
fn sort_loops(g: &PartGraph, loops: &mut [LoopData]) {
    loops.sort_by(|a, b| loop_compare(g, a, b));
    let mut new_index = vec![0; loops.len()];
    for (i, l) in loops.iter().enumerate() {
        new_index[l.id as usize] = i;
    }
    for (i, l) in loops.iter_mut().enumerate() {
        l.parent_loop = l.parent_loop.map(|p| new_index[p]);
        l.id = i as u64;
    }
}

#[test]
fn parent_identity_survives_both_sort_orders() {
    let insns = crate::insn::decode_insns(&[0x26, 0x11, 1, 0, 0, 0x47, 0x47]).unwrap();
    let mut g = super::part::make_graph(&insns, &[], false);
    let outer = (0, 1);
    let inner = (2, 2);
    let mut loops = [LoopData::new(0, Some(inner), None), LoopData::new(1, Some(outer), None)];
    loops[0].loop_body = vec![inner];
    loops[1].loop_body = vec![outer, inner];
    compute_parent_loops(&mut loops);
    let ix = g.index_of(inner);
    g.parts[ix].closed_time = 2;
    sort_loops(&g, &mut loops);
    assert_eq!(loops[1].parent_loop, Some(0));
    assert_eq!(loops[0].parent_loop, None);
    g.parts[ix].closed_time = -1;
    sort_loops(&g, &mut loops);
    assert_eq!(loops[0].parent_loop, Some(1));
    assert_eq!(loops[1].parent_loop, None);
}

/// `detectLoops` (orig 38).
#[allow(clippy::too_many_arguments)]
pub fn detect_loops(
    g: &mut PartGraph,
    heads: &[PKey],
    loops: &mut Vec<LoopData>,
    throw_states: &[ThrowState],
    all_parts: &[PKey],
    switch_parts: &[Vec<PKey>],
    switch_breaks: &[PKey],
    detect_breaks: bool,
) {
    let pnw = ThrowPrevNextWalker::new(throw_states);
    let mut loop_headers: Vec<PKey> = Vec::new();
    let mut loop_tails: Vec<PKey> = Vec::new();
    let mut loop_bodys: Vec<Vec<PKey>> = Vec::new();
    let back_edges = get_back_edges(g, heads[0], throw_states);
    for edge in &back_edges {
        let tail = edge.0.expect("back edge has a from part");
        let header = edge.1;
        loop_bodys.push(build_natural_loop(g, tail, header, &pnw));
        loop_headers.push(header);
        loop_tails.push(tail);
    }
    // Join loops with the same header
    let mut loop_by_header: Vec<(PKey, usize)> = Vec::new(); // header -> loop id, insertion order
    for i in 0..loop_headers.len() {
        let header = loop_headers[i];
        let tail = loop_tails[i];
        let body = &loop_bodys[i];
        if let Some(&(_, lid)) = loop_by_header.iter().find(|(h, _)| *h == header) {
            let loop_ = &mut loops[lid];
            if !loop_.back_edges.contains(&tail) {
                loop_.back_edges.push(tail);
            }
            for b in body {
                if !loop_.loop_body.contains(b) {
                    loop_.loop_body.push(*b);
                }
            }
        } else {
            let loop_ = LoopData::new(loops.len() as u64, Some(header), None);
            let mut loop_ = loop_;
            loop_.order_part = Some(header);
            loop_.loop_body = body.clone();
            loop_.back_edges.push(tail);
            loop_by_header.push((header, loops.len()));
            loops.push(loop_);
        }
    }
    compute_parent_loops(loops);
    calculate_closed_time(g, heads, loops);
    sort_loops(g, loops);
    if !detect_breaks {
        return;
    }
    let mut ignored_edges: Vec<Edge> = Vec::new();
    let mut multiple_same_case: Vec<PKey> = Vec::new();
    for switch_cases in switch_parts {
        for i in 1..switch_cases.len() {
            let case1 = switch_cases[i - 1];
            let case2 = switch_cases[i];
            if case1 == case2 {
                if !multiple_same_case.contains(&case1) {
                    multiple_same_case.push(case1);
                }
                continue;
            }
            if let Some(leads_to_prev) = part_leads_to_get_prev(g, case1, case2, &back_edges, &pnw)
            {
                let edge = (Some(leads_to_prev), case2);
                if !ignored_edges.contains(&edge) {
                    ignored_edges.push(edge);
                }
            }
        }
    }
    for &part in &multiple_same_case {
        let prev = pnw.get_prev(g, part);
        if prev.len() > 1 {
            for r in 0..prev.len() - 1 {
                let edge = (Some(prev[r]), part);
                if !ignored_edges.contains(&edge) {
                    ignored_edges.push(edge);
                }
            }
        }
    }
    detect_precontinues(g, heads, all_parts, loops, throw_states);
    find_breaks(g, loops, &back_edges, throw_states, &ignored_edges, switch_breaks);
    sort_loops(g, loops);
    detect_precontinues(g, heads, all_parts, loops, throw_states);
}

/// `partLeadsToGetPrev` (orig 1186): the part whose outgoing edge reaches
/// `part2` on a non-back-edge path from `part1`.
fn part_leads_to_get_prev(
    g: &PartGraph,
    part1: PKey,
    part2: PKey,
    back_edges: &[Edge],
    pnw: &ThrowPrevNextWalker,
) -> Option<PKey> {
    if part1 == part2 {
        return None;
    }
    let mut stack = vec![part1];
    let mut visited: HashSet<PKey> = HashSet::new();
    while let Some(part) = stack.pop() {
        if !visited.insert(part) {
            continue;
        }
        for next in pnw.get_next(g, part) {
            let edge = (Some(part), next);
            if back_edges.contains(&edge) {
                continue;
            }
            if next == part2 {
                return Some(part);
            }
            stack.push(next);
        }
    }
    None
}

/// `getReachable` (orig 1155): forward reach set stopping at back edges.
fn get_reachable(
    g: &PartGraph,
    start_part: PKey,
    back_edges: &[Edge],
    ignored_parts: &[PKey],
    pnw: &ThrowPrevNextWalker,
    ignored_edges: &[Edge],
) -> Vec<PKey> {
    let mut visited: Vec<PKey> = Vec::new();
    let mut q: VecDeque<PKey> = VecDeque::new();
    q.push_back(start_part);
    while let Some(part) = q.pop_front() {
        if visited.contains(&part) {
            continue;
        }
        visited.push(part);
        for next in pnw.get_next(g, part) {
            let edge = (Some(part), next);
            if ignored_edges.contains(&edge) {
                continue;
            }
            if ignored_parts.contains(&part) {
                continue;
            }
            if back_edges.contains(&edge) {
                if !visited.contains(&next) {
                    visited.push(next);
                }
                continue;
            }
            q.push_back(next);
        }
    }
    visited
}

/// `isParentPreContinueOnly` (orig 719).
fn is_parent_pre_continue_only(loops: &[LoopData], loop_: &LoopData, part: PKey) -> bool {
    let mut is_pre_continue = false;
    let mut pl = loop_.parent_loop;
    while let Some(p) = pl {
        if loops[p].continue_part == Some(part) {
            return false;
        }
        if loops[p].pre_continue == Some(part) {
            is_pre_continue = true;
        }
        pl = loops[p].parent_loop;
    }
    is_pre_continue
}

/// `findBreaks` (orig 419).
fn find_breaks(
    g: &PartGraph,
    loops: &mut [LoopData],
    back_edges: &[Edge],
    throw_states: &[ThrowState],
    ignored_edges: &[Edge],
    switch_breaks: &[PKey],
) {
    let cont_of = |l: &LoopData| l.continue_part.unwrap_or((-1, -1));
    // per-loop sub-throw-states and walkers
    let mut loop_walkers: Vec<ThrowPrevNextWalker> = Vec::with_capacity(loops.len());
    let mut loop_throw_states: Vec<Vec<usize>> = Vec::with_capacity(loops.len());
    for loop_ in loops.iter_mut() {
        let mut sub: Vec<usize> = Vec::new();
        for (ti, ts) in throw_states.iter().enumerate() {
            let mut contains = false;
            if let Some(cont) = loop_.continue_part {
                if ts.throwing_parts.contains(&cont) {
                    contains = true;
                }
            }
            // the catchParts check is commented out in Java
            if !contains {
                sub.push(ti);
            }
        }
        let sub_states: Vec<ThrowState> = sub.iter().map(|&ti| throw_states[ti].clone()).collect();
        let walker = ThrowPrevNextWalker::new(&sub_states);
        for part in loop_.loop_body.clone() {
            for next in walker.get_next(g, part) {
                let edge = (Some(part), next);
                if !loop_.loop_body.contains(&next) && !loop_.edges_outside.contains(&edge) {
                    loop_.edges_outside.push(edge);
                }
            }
        }
        loop_throw_states.push(sub);
        loop_walkers.push(walker);
    }

    for li in 0..loops.len() {
        if loops[li].break_part.is_some() {
            continue;
        }
        let mut parent_continues: Vec<PKey> = Vec::new();
        let mut parent_breaks: Vec<PKey> = Vec::new();
        let mut pl = loops[li].parent_loop;
        while let Some(p) = pl {
            if let Some(b) = loops[p].break_part {
                if !parent_breaks.contains(&b) {
                    parent_breaks.push(b);
                }
            }
            if let Some(c) = loops[p].continue_part {
                if !parent_continues.contains(&c) {
                    parent_continues.push(c);
                }
            }
            if let Some(pc) = loops[p].pre_continue {
                if !parent_continues.contains(&pc) {
                    parent_continues.push(pc);
                }
            }
            pl = loops[p].parent_loop;
        }
        // The natural exit leading to a parent's precontinue (or the direct
        // parent's continue when this loop ends its body) is the code after
        // this loop, not a parent continue.
        for edge in loops[li].edges_outside.clone() {
            let (Some(from), to) = edge else { continue };
            if from == cont_of(&loops[li])
                && !ignored_edges.contains(&edge)
                && parent_continues.contains(&to)
                && (is_parent_pre_continue_only(loops, &loops[li], to)
                    || loops[li]
                        .parent_loop
                        .map(|p| loops[p].continue_part == Some(to))
                        .unwrap_or(false))
            {
                parent_continues.retain(|&c| c != to);
            }
        }
        for &sb in switch_breaks {
            if !parent_breaks.contains(&sb) {
                parent_breaks.push(sb);
            }
        }
        let sub_states: Vec<ThrowState> = loop_throw_states[li]
            .iter()
            .map(|&ti| throw_states[ti].clone())
            .collect();
        let walker = &loop_walkers[li];
        let mut exception_targets: Vec<PKey> = Vec::new();
        for ts in &sub_states {
            let mut catch_parts: Vec<PKey> = if ts.catch_parts.is_empty() {
                vec![ts.target_part]
            } else {
                ts.catch_parts.clone()
            };
            if catch_parts.contains(&cont_of(&loops[li])) {
                continue;
            }
            catch_parts.retain(|c| !parent_continues.contains(c));
            catch_parts.retain(|c| !parent_breaks.contains(c));
            for c in catch_parts {
                if !exception_targets.contains(&c) {
                    exception_targets.push(c);
                }
            }
        }
        let mut abrupt_targets: Vec<PKey> = Vec::new();
        abrupt_targets.extend(parent_breaks.iter().copied());
        abrupt_targets.extend(parent_continues.iter().copied());
        let mut all_out_reachable: Vec<PKey> = Vec::new();
        let mut all_reachable: Vec<Vec<PKey>> = Vec::new();
        let mut out_parts: Vec<PKey> = Vec::new();
        let mut natural_out_parts: Vec<PKey> = Vec::new();
        let mut considered_outside_edges: Vec<Edge> = Vec::new();
        for edge in &loops[li].edges_outside {
            if ignored_edges.contains(edge) {
                continue;
            }
            considered_outside_edges.push(*edge);
            let to = edge.1;
            if !out_parts.contains(&to) {
                out_parts.push(to);
            }
            if edge.0 == loops[li].continue_part && !natural_out_parts.contains(&to) {
                natural_out_parts.push(to);
            }
        }
        let mut classified_abrupt_targets = abrupt_targets.clone();
        if !natural_out_parts.is_empty() && !abrupt_targets.is_empty() {
            let mut boundary_targets = abrupt_targets.clone();
            for x in natural_out_parts.iter().chain(exception_targets.iter()) {
                if !boundary_targets.contains(x) {
                    boundary_targets.push(*x);
                }
            }
            for &out_part in &out_parts {
                if natural_out_parts.contains(&out_part)
                    || exception_targets.contains(&out_part)
                    || abrupt_targets.contains(&out_part)
                {
                    continue;
                }
                if leads_only_to_abrupt_targets(
                    g,
                    out_part,
                    &boundary_targets,
                    &abrupt_targets,
                    back_edges,
                    walker,
                    ignored_edges,
                ) && !classified_abrupt_targets.contains(&out_part)
                {
                    classified_abrupt_targets.push(out_part);
                }
            }
        }
        let mut excluded_targets = classified_abrupt_targets.clone();
        for x in &exception_targets {
            if !excluded_targets.contains(x) {
                excluded_targets.push(*x);
            }
        }
        let mut local_out_parts: Vec<PKey> = out_parts
            .iter()
            .copied()
            .filter(|p| !excluded_targets.contains(p))
            .collect();
        // An exit that only ends the method without shared code can be
        // printed in place — unless the loop has other exits too.
        let mut dead_end_out_parts: Vec<PKey> = Vec::new();
        for &out_part in &local_out_parts {
            if is_dead_end(g, &loops[li], out_part, back_edges, walker, ignored_edges) {
                dead_end_out_parts.push(out_part);
            }
        }
        if !dead_end_out_parts.is_empty() && dead_end_out_parts.len() < local_out_parts.len() {
            local_out_parts.retain(|p| !dead_end_out_parts.contains(p));
            for x in &dead_end_out_parts {
                if !excluded_targets.contains(x) {
                    excluded_targets.push(*x);
                }
            }
        } else {
            dead_end_out_parts.clear();
        }
        for edge in &considered_outside_edges {
            let out_part = edge.1;
            if dead_end_out_parts.contains(&out_part) {
                continue;
            }
            let mut reachable =
                get_reachable(g, out_part, back_edges, &parent_breaks, walker, ignored_edges);
            if parent_continues.contains(&out_part) {
                reachable.clear();
                reachable.push(out_part);
            }
            all_reachable.push(reachable.clone());
            for r in reachable {
                if !all_out_reachable.contains(&r) {
                    all_out_reachable.push(r);
                }
            }
        }
        all_out_reachable.retain(|r| !exception_targets.contains(r));
        if all_out_reachable.is_empty() {
            continue;
        }
        let common_local_exit = find_nearest_common_post_dominator(
            g,
            &local_out_parts,
            back_edges,
            &classified_abrupt_targets,
            walker,
            ignored_edges,
            &excluded_targets,
            &out_parts,
        );
        if let Some(exit) = common_local_exit {
            loops[li].break_part = Some(exit);
            continue;
        }
        let mut candidate_list: Vec<(PKey, i32, bool, bool)> = Vec::new();
        for &part in &all_out_reachable {
            let num_branches =
                all_reachable.iter().filter(|r| r.contains(&part)).count() as i32;
            candidate_list.push((
                part,
                num_branches,
                out_parts.contains(&part),
                parent_breaks.contains(&part),
            ));
        }
        let ct = |k: PKey| g.parts[g.index_of(k)].closed_time;
        candidate_list.sort_by(|a, b| {
            let a1 = a.3;
            let a2 = b.3;
            if a1 != a2 {
                return if a1 {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                };
            }
            let mb1 = a.1 > 1;
            let mb2 = b.1 > 1;
            if mb1 != mb2 {
                return if mb1 {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            if a.2 != b.2 {
                return if a.2 {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            ct(a.0).cmp(&ct(b.0))
        });
        loops[li].break_part = Some(candidate_list[0].0);
    }
}

// ---------------------------------------------------------------------------
// GraphPrecontinueDetector (graph/precontinues/GraphPrecontinueDetector.java)

type NodeId = usize;

#[derive(Debug, Clone)]
enum NodeKind {
    Plain,
    Joined(Vec<NodeId>),
    If {
        on_true: Option<NodeId>,
        on_false: Option<NodeId>,
    },
    While {
        body: Option<NodeId>,
    },
    DoWhile {
        body: Option<NodeId>,
    },
}

#[derive(Debug, Clone)]
struct NodeData {
    next: Vec<NodeId>,
    prev: Vec<NodeId>,
    graph_part: Option<PKey>,
    parent_node: Option<NodeId>,
    kind: NodeKind,
}

fn replace_prevs(nodes: &mut [NodeData], of: NodeId, new_node: NodeId) {
    let prevs = nodes[of].prev.clone();
    for p in prevs {
        for x in nodes[p].next.iter_mut() {
            if *x == of {
                *x = new_node;
            }
        }
    }
}

fn replace_nexts(nodes: &mut [NodeData], of: NodeId, new_node: NodeId) {
    let nexts = nodes[of].next.clone();
    for n in nexts {
        for x in nodes[n].prev.iter_mut() {
            if *x == of {
                *x = new_node;
            }
        }
    }
}

fn remove_from_graph(nodes: &mut [NodeData], of: NodeId) {
    let prevs = nodes[of].prev.clone();
    for p in prevs {
        nodes[p].next.retain(|&x| x != of);
    }
    let nexts = nodes[of].next.clone();
    for n in nexts {
        nodes[n].prev.retain(|&x| x != of);
    }
    nodes[of].next.clear();
    nodes[of].prev.clear();
}

/// `GraphPrecontinueDetector.detectPrecontinues` (orig 26–148).
pub fn detect_precontinues(
    g: &PartGraph,
    heads: &[PKey],
    all_parts: &[PKey],
    loops: &mut [LoopData],
    throw_states: &[ThrowState],
) {
    let mut is_something_todo = false;
    for el in loops.iter() {
        if el.back_edges.len() == 1 {
            is_something_todo = true;
        }
    }
    if !is_something_todo {
        return;
    }
    let mut nodes: Vec<NodeData> = Vec::new();
    let mut part_to_node: HashMap<PKey, NodeId> = HashMap::new();
    for &part in all_parts {
        nodes.push(NodeData {
            next: Vec::new(),
            prev: Vec::new(),
            graph_part: Some(part),
            parent_node: None,
            kind: NodeKind::Plain,
        });
        part_to_node.insert(part, nodes.len() - 1);
    }
    for &part in all_parts {
        let nid = part_to_node[&part];
        let pi = g.index_of(part);
        for &r in &g.parts[pi].refs {
            let rkey = part_key(&g.parts[r]);
            if rkey.0 < 0 {
                continue;
            }
            nodes[nid].prev.push(part_to_node[&rkey]);
        }
        for &n in &g.parts[pi].nexts {
            let nkey = part_key(&g.parts[n]);
            nodes[nid].next.push(part_to_node[&nkey]);
        }
    }
    let mut head_nodes: Vec<NodeId> = heads.iter().map(|h| part_to_node[h]).collect();
    let mut changed = true;
    while changed {
        changed = false;
        if join_nodes_top(&mut nodes, &mut head_nodes) {
            changed = true;
        }
        if check_ifs_top(&mut nodes, &mut head_nodes) {
            changed = true;
        }
        if handle_while_top(&mut nodes, &mut head_nodes) {
            changed = true;
        }
    }
    let target_parts: Vec<PKey> = throw_states.iter().map(|ts| ts.target_part).collect();
    for el in loops.iter_mut() {
        if el.back_edges.len() != 1 {
            continue;
        }
        let back_edge_part = el.back_edges[0];
        let mut node = part_to_node[&back_edge_part];
        let loop_continue = el.continue_part;
        let loop_break = el.break_part;
        let mut whole_loop = false;
        let mut in_try_target = false;
        let mut has_more_nexts = false;
        let mut use_pre_node = false;
        if nodes[node].parent_node.is_none() && nodes[node].prev.len() == 1 {
            let prev = nodes[node].prev[0];
            if nodes[prev].next.len() == 2 {
                let other = if nodes[prev].next[0] == node {
                    nodes[prev].next[1]
                } else {
                    nodes[prev].next[0]
                };
                if loop_break.is_some() && nodes[other].graph_part == loop_break {
                    node = prev;
                    use_pre_node = true;
                }
            }
        }
        if !use_pre_node && nodes[node].next.len() > 1 {
            if nodes[node].next.len() == 2 {
                let other = if nodes[nodes[node].next[0]].graph_part == loop_continue {
                    nodes[node].next[1]
                } else {
                    nodes[node].next[0]
                };
                if loop_break.is_some() && nodes[other].graph_part != loop_break {
                    has_more_nexts = true;
                }
            } else {
                has_more_nexts = true;
            }
        }
        if target_parts.contains(&nodes[node].graph_part.unwrap_or((-1, -1))) {
            in_try_target = true;
        }
        if !in_try_target && !has_more_nexts {
            while let Some(p) = nodes[node].parent_node {
                node = p;
                if nodes[node].graph_part == loop_continue {
                    whole_loop = true;
                    break;
                }
                if target_parts.contains(&nodes[node].graph_part.unwrap_or((-1, -1))) {
                    in_try_target = true;
                    break;
                }
            }
        }
        if !whole_loop && !in_try_target && !has_more_nexts {
            el.pre_continue = nodes[node].graph_part;
        }
    }
}

fn join_nodes_top(nodes: &mut Vec<NodeData>, head_nodes: &mut [NodeId]) -> bool {
    let mut visited: HashSet<NodeId> = HashSet::new();
    let mut num_changed = 0usize;
    for h in 0..head_nodes.len() {
        let new_head = join_nodes_rec(nodes, head_nodes[h], &mut visited, &mut num_changed);
        head_nodes[h] = new_head;
    }
    num_changed > 0
}

fn join_nodes_rec(
    nodes: &mut Vec<NodeData>,
    node: NodeId,
    visited: &mut HashSet<NodeId>,
    num_joined: &mut usize,
) -> NodeId {
    if visited.contains(&node) {
        return node;
    }
    visited.insert(node);
    let mut current = node;
    let mut node_list: Vec<NodeId> = vec![node];
    while nodes[current].next.len() == 1
        && nodes[nodes[current].next[0]].prev.len() == 1
        && !visited.contains(&nodes[current].next[0])
    {
        current = nodes[current].next[0];
        visited.insert(current);
        node_list.push(current);
    }
    let mut result = node;
    if node_list.len() > 1 {
        nodes.push(NodeData {
            next: Vec::new(),
            prev: Vec::new(),
            graph_part: nodes[node].graph_part,
            parent_node: None,
            kind: NodeKind::Joined(Vec::new()),
        });
        let joined = nodes.len() - 1;
        let mut jnext: Vec<NodeId> = nodes[current].next.clone();
        for x in jnext.iter_mut() {
            if *x == node {
                *x = joined;
            }
        }
        let mut jprev: Vec<NodeId> = nodes[node].prev.clone();
        for x in jprev.iter_mut() {
            if *x == current {
                *x = joined;
            }
        }
        nodes[joined].next = jnext;
        nodes[joined].prev = jprev;
        replace_prevs(nodes, node, joined);
        replace_nexts(nodes, current, joined);
        let list = node_list.clone();
        for n in list {
            nodes[n].parent_node = Some(joined);
            remove_from_graph(nodes, n);
        }
        if let NodeKind::Joined(l) = &mut nodes[joined].kind {
            *l = node_list;
        }
        result = joined;
        *num_joined += 1;
    }
    let nexts = nodes[result].next.clone();
    for n in nexts {
        join_nodes_rec(nodes, n, visited, num_joined);
    }
    result
}

fn check_ifs_top(nodes: &mut Vec<NodeData>, head_nodes: &mut [NodeId]) -> bool {
    let mut visited: HashSet<NodeId> = HashSet::new();
    let mut num_changed = 0usize;
    for h in 0..head_nodes.len() {
        let new_head = check_ifs_rec(nodes, head_nodes[h], &mut visited, &mut num_changed);
        head_nodes[h] = new_head;
    }
    num_changed > 0
}

fn check_ifs_rec(
    nodes: &mut Vec<NodeData>,
    node: NodeId,
    visited: &mut HashSet<NodeId>,
    num_ifs: &mut usize,
) -> NodeId {
    if visited.contains(&node) {
        return node;
    }
    visited.insert(node);
    if nodes[node].next.len() == 2 {
        let n0 = nodes[node].next[0];
        let n1 = nodes[node].next[1];
        // if (a) { onTrue }
        if nodes[n0].next.len() == 1 && nodes[n0].next[0] == n1 && nodes[n0].prev.len() == 1 {
            let after = n1;
            nodes.push(NodeData {
                next: Vec::new(),
                prev: Vec::new(),
                graph_part: nodes[node].graph_part,
                parent_node: None,
                kind: NodeKind::If {
                    on_true: Some(n0),
                    on_false: None,
                },
            });
            let ifn = nodes.len() - 1;
            nodes[n0].parent_node = Some(ifn);
            remove_from_graph(nodes, n0);
            nodes[ifn].prev = nodes[node].prev.clone();
            replace_prevs(nodes, node, ifn);
            remove_from_graph(nodes, node);
            nodes[ifn].next.push(after);
            nodes[after].prev.push(ifn);
            *num_ifs += 1;
            check_ifs_rec(nodes, after, visited, num_ifs);
            return ifn;
        }
        // if (a) { } else { onFalse }
        if nodes[n1].next.len() == 1 && nodes[n1].next[0] == n0 && nodes[n1].prev.len() == 1 {
            let after = n0;
            nodes.push(NodeData {
                next: Vec::new(),
                prev: Vec::new(),
                graph_part: nodes[node].graph_part,
                parent_node: None,
                kind: NodeKind::If {
                    on_true: None,
                    on_false: Some(n1),
                },
            });
            let ifn = nodes.len() - 1;
            nodes[n1].parent_node = Some(ifn);
            remove_from_graph(nodes, n1);
            nodes[ifn].prev = nodes[node].prev.clone();
            replace_prevs(nodes, node, ifn);
            remove_from_graph(nodes, node);
            nodes[ifn].next.push(after);
            nodes[after].prev.push(ifn);
            *num_ifs += 1;
            check_ifs_rec(nodes, after, visited, num_ifs);
            return ifn;
        }
        // if (a) { onTrue } else { onFalse }
        if nodes[n0].next.len() == 1
            && nodes[n1].next.len() == 1
            && nodes[n0].next[0] == nodes[n1].next[0]
            && nodes[n0].prev.len() == 1
            && nodes[n1].prev.len() == 1
        {
            let after = nodes[n0].next[0];
            nodes.push(NodeData {
                next: Vec::new(),
                prev: Vec::new(),
                graph_part: nodes[node].graph_part,
                parent_node: None,
                kind: NodeKind::If {
                    on_true: Some(n0),
                    on_false: Some(n1),
                },
            });
            let ifn = nodes.len() - 1;
            nodes[n0].parent_node = Some(ifn);
            nodes[n1].parent_node = Some(ifn);
            remove_from_graph(nodes, n0);
            remove_from_graph(nodes, n1);
            nodes[ifn].prev = nodes[node].prev.clone();
            replace_prevs(nodes, node, ifn);
            remove_from_graph(nodes, node);
            nodes[ifn].next.push(after);
            nodes[after].prev.push(ifn);
            *num_ifs += 1;
            check_ifs_rec(nodes, after, visited, num_ifs);
            return ifn;
        }
    }
    let nexts = nodes[node].next.clone();
    for n in nexts {
        check_ifs_rec(nodes, n, visited, num_ifs);
    }
    node
}

fn handle_while_top(nodes: &mut Vec<NodeData>, head_nodes: &mut [NodeId]) -> bool {
    let mut visited: HashSet<NodeId> = HashSet::new();
    let mut num_changed = 0usize;
    for h in 0..head_nodes.len() {
        let new_head = handle_while_rec(nodes, head_nodes[h], &mut visited, &mut num_changed);
        head_nodes[h] = new_head;
    }
    num_changed > 0
}

fn handle_while_rec(
    nodes: &mut Vec<NodeData>,
    node: NodeId,
    visited: &mut HashSet<NodeId>,
    num_while: &mut usize,
) -> NodeId {
    if visited.contains(&node) {
        return node;
    }
    visited.insert(node);
    let mut result = node;
    // do..while
    if nodes[node].prev.contains(&node)
        && nodes[node].next.contains(&node)
        && nodes[node].next.len() == 2
    {
        nodes.push(NodeData {
            next: Vec::new(),
            prev: Vec::new(),
            graph_part: nodes[node].graph_part,
            parent_node: None,
            kind: NodeKind::DoWhile { body: Some(node) },
        });
        let dw = nodes.len() - 1;
        let mut dprev: Vec<NodeId> = nodes[node].prev.clone();
        dprev.retain(|&x| x != node);
        let mut dnext: Vec<NodeId> = nodes[node].next.clone();
        dnext.retain(|&x| x != node);
        nodes[dw].prev = dprev;
        nodes[dw].next = dnext;
        replace_prevs(nodes, node, dw);
        replace_nexts(nodes, node, dw);
        remove_from_graph(nodes, node);
        nodes[node].parent_node = Some(dw);
        result = dw;
        *num_while += 1;
    } else {
        // while
        let mut body_node: Option<NodeId> = None;
        let mut break_node: Option<NodeId> = None;
        if nodes[node].next.len() == 2 {
            let n0 = nodes[node].next[0];
            let n1 = nodes[node].next[1];
            if nodes[n0].next.len() == 1
                && nodes[n0].next[0] == node
                && nodes[n0].prev.len() == 1
            {
                break_node = Some(n1);
                body_node = Some(n0);
            } else if nodes[n1].next.len() == 1
                && nodes[n1].next[0] == node
                && nodes[n1].prev.len() == 1
            {
                break_node = Some(n0);
                body_node = Some(n1);
            }
        }
        if let (Some(body), Some(brk)) = (body_node, break_node) {
            nodes.push(NodeData {
                next: Vec::new(),
                prev: Vec::new(),
                graph_part: nodes[node].graph_part,
                parent_node: None,
                kind: NodeKind::While { body: Some(body) },
            });
            let wn = nodes.len() - 1;
            nodes[body].parent_node = Some(wn);
            remove_from_graph(nodes, body);
            nodes[wn].prev = nodes[node].prev.clone();
            replace_prevs(nodes, node, wn);
            replace_nexts(nodes, node, wn);
            nodes[wn].next.push(brk);
            result = wn;
            *num_while += 1;
        }
    }
    let nexts = nodes[result].next.clone();
    for n in nexts {
        handle_while_rec(nodes, n, visited, num_while);
    }
    result
}

/// `isDeadEnd` (orig 743): the exit only ends the method and its code is not
/// shared with other paths.
fn is_dead_end(
    g: &PartGraph,
    loop_: &LoopData,
    out_part: PKey,
    back_edges: &[Edge],
    walker: &ThrowPrevNextWalker,
    ignored_edges: &[Edge],
) -> bool {
    let reachable = get_reachable(g, out_part, back_edges, &[], walker, ignored_edges);
    for part in &reachable {
        for prev in walker.get_prev(g, *part) {
            if prev.0 < 0 {
                continue;
            }
            if !loop_.loop_body.contains(&prev) && !reachable.contains(&prev) {
                return false;
            }
        }
    }
    true
}

/// `leadsOnlyToAbruptTargets` (orig 758): every path from `start_part` ends
/// in an abrupt target and the subgraph is a DAG rooted at `start_part`.
fn leads_only_to_abrupt_targets(
    g: &PartGraph,
    start_part: PKey,
    boundary_targets: &[PKey],
    abrupt_targets: &[PKey],
    back_edges: &[Edge],
    pnw: &ThrowPrevNextWalker,
    ignored_edges: &[Edge],
) -> bool {
    let mut successors: Vec<(PKey, Vec<PKey>)> = Vec::new();
    let mut queue: VecDeque<PKey> = VecDeque::new();
    queue.push_back(start_part);
    let mut abrupt_target_found = false;
    while let Some(part) = queue.pop_front() {
        if successors.iter().any(|(k, _)| *k == part) {
            continue;
        }
        let mut next_parts: Vec<PKey> = Vec::new();
        successors.push((part, next_parts.clone()));
        let mut has_successor = false;
        for next in pnw.get_next(g, part) {
            let edge = (Some(part), next);
            if ignored_edges.contains(&edge) || back_edges.contains(&edge) {
                continue;
            }
            has_successor = true;
            if boundary_targets.contains(&next) {
                if !abrupt_targets.contains(&next) {
                    return false;
                }
                abrupt_target_found = true;
                continue;
            }
            next_parts.push(next);
            queue.push_back(next);
        }
        successors.last_mut().expect("just pushed").1 = next_parts;
        if !has_successor {
            return false;
        }
    }
    if !abrupt_target_found {
        return false;
    }
    // topological count over the collected subgraph
    let mut incoming: Vec<(PKey, i32)> = successors
        .iter()
        .map(|(k, _)| (*k, 0))
        .collect();
    for (_, next_parts) in &successors {
        for &next in next_parts {
            let slot = incoming
                .iter_mut()
                .find(|(k, _)| *k == next)
                .expect("successor recorded");
            slot.1 += 1;
        }
    }
    let mut zero_incoming: VecDeque<PKey> = VecDeque::new();
    for &(k, v) in &incoming {
        if v == 0 {
            zero_incoming.push_back(k);
        }
    }
    let mut processed = 0usize;
    while let Some(part) = zero_incoming.pop_front() {
        processed += 1;
        let nexts = successors
            .iter()
            .find(|(k, _)| *k == part)
            .map(|(_, n)| n.clone())
            .unwrap_or_default();
        for next in nexts {
            let slot = incoming
                .iter_mut()
                .find(|(k, _)| *k == next)
                .expect("successor recorded");
            slot.1 -= 1;
            if slot.1 == 0 {
                zero_incoming.push_back(next);
            }
        }
    }
    processed == successors.len()
}

/// `findNearestCommonPostDominator` (orig 839): iterative post-dominator
/// fixpoint over the successor subgraph, with shared tie-break order.
#[allow(clippy::too_many_arguments)]
fn find_nearest_common_post_dominator(
    g: &PartGraph,
    start_parts: &[PKey],
    back_edges: &[Edge],
    stop_parts: &[PKey],
    pnw: &ThrowPrevNextWalker,
    ignored_edges: &[Edge],
    excluded_candidates: &[PKey],
    direct_out_parts: &[PKey],
) -> Option<PKey> {
    if start_parts.is_empty() {
        return None;
    }
    let mut successors: Vec<(PKey, Vec<PKey>)> = Vec::new(); // LinkedHashMap order
    let mut queue: VecDeque<PKey> = VecDeque::new();
    for &sp in start_parts {
        queue.push_back(sp);
    }
    while let Some(part) = queue.pop_front() {
        if successors.iter().any(|(k, _)| *k == part) {
            continue;
        }
        let mut next_parts: Vec<PKey> = Vec::new();
        successors.push((part, Vec::new()));
        if stop_parts.contains(&part) {
            continue;
        }
        for next in pnw.get_next(g, part) {
            let edge = (Some(part), next);
            if ignored_edges.contains(&edge) || back_edges.contains(&edge) {
                continue;
            }
            next_parts.push(next);
            queue.push_back(next);
        }
        successors.last_mut().expect("just pushed").1 = next_parts;
    }
    let parts: Vec<PKey> = successors.iter().map(|(k, _)| *k).collect();
    let n = parts.len();
    let idx_of = |k: PKey| -> usize { parts.iter().position(|&p| p == k).expect("in successors") };
    // bit sets as Vec<bool>
    let mut next_indices: Vec<Vec<usize>> = Vec::with_capacity(n);
    let mut post_dominators: Vec<Vec<bool>> = Vec::with_capacity(n);
    let mut post_dom_order: Vec<Vec<usize>> = Vec::with_capacity(n);
    let all_indices: Vec<usize> = (0..n).collect();
    for i in 0..n {
        let next_parts = &successors[i].1;
        next_indices.push(next_parts.iter().map(|&k| idx_of(k)).collect());
        let mut initial = vec![false; n];
        if next_parts.is_empty() {
            initial[i] = true;
            post_dom_order.push(vec![i]);
        } else {
            for v in initial.iter_mut() {
                *v = true;
            }
            post_dom_order.push(all_indices.clone());
        }
        post_dominators.push(initial);
    }
    loop {
        let mut changed = false;
        for i in 0..n {
            let next = next_indices[i].clone();
            let mut updated = vec![false; n];
            if !next.is_empty() {
                updated.copy_from_slice(&post_dominators[next[0]]);
                for &j in next.iter().skip(1) {
                    for b in 0..n {
                        updated[b] &= post_dominators[j][b];
                    }
                }
            }
            updated[i] = true;
            if updated != post_dominators[i] {
                let mut order = Vec::with_capacity(updated.iter().filter(|&&b| b).count());
                order.push(i);
                if !next.is_empty() {
                    for &candidate in &post_dom_order[next[0]] {
                        if candidate != i && updated[candidate] {
                            order.push(candidate);
                        }
                    }
                }
                post_dom_order[i] = order;
                post_dominators[i] = updated;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut common: Option<Vec<bool>> = None;
    let mut common_order: &[usize] = &[];
    for &sp in start_parts {
        let Some(index) = parts.iter().position(|&p| p == sp) else {
            return None;
        };
        match &mut common {
            None => {
                common = Some(post_dominators[index].clone());
                common_order = &post_dom_order[index];
            }
            Some(c) => {
                for b in 0..n {
                    c[b] &= post_dominators[index][b];
                }
            }
        }
    }
    let common = common?;
    let mut common_post_dominators: Vec<PKey> = Vec::new();
    for &candidate in common_order {
        if common[candidate] && !common_post_dominators.contains(&parts[candidate]) {
            common_post_dominators.push(parts[candidate]);
        }
    }
    common_post_dominators.retain(|c| !excluded_candidates.contains(c));
    if common_post_dominators.is_empty() {
        return None;
    }
    let mut distance_sums: Vec<(PKey, i64)> = common_post_dominators
        .iter()
        .map(|&c| (c, 0i64))
        .collect();
    for &sp in start_parts {
        let mut distances: Vec<(PKey, i64)> = vec![(sp, 0)];
        let mut dq: VecDeque<PKey> = VecDeque::new();
        dq.push_back(sp);
        while let Some(part) = dq.pop_front() {
            let d = distances.iter().find(|(k, _)| *k == part).expect("recorded").1;
            let nexts = successors
                .iter()
                .find(|(k, _)| *k == part)
                .map(|(_, n)| n.clone())
                .unwrap_or_default();
            for next in nexts {
                if !distances.iter().any(|(k, _)| *k == next) {
                    distances.push((next, d + 1));
                    dq.push_back(next);
                }
            }
        }
        for slot in distance_sums.iter_mut() {
            let Some(distance) = distances.iter().find(|(k, _)| *k == slot.0).map(|(_, d)| *d)
            else {
                return None;
            };
            slot.1 += distance;
        }
    }
    let mut result: Option<PKey> = None;
    for &candidate in &common_post_dominators {
        let Some(res) = result else {
            result = Some(candidate);
            continue;
        };
        let d_cand = distance_sums.iter().find(|(k, _)| *k == candidate).unwrap().1;
        let d_res = distance_sums.iter().find(|(k, _)| *k == res).unwrap().1;
        let ct = |k: PKey| g.parts[g.index_of(k)].closed_time;
        let dist_cmp = d_cand.cmp(&d_res);
        if dist_cmp == std::cmp::Ordering::Less
            || (dist_cmp == std::cmp::Ordering::Equal
                && direct_out_parts.contains(&candidate)
                && !direct_out_parts.contains(&res))
            || (dist_cmp == std::cmp::Ordering::Equal
                && direct_out_parts.contains(&candidate) == direct_out_parts.contains(&res)
                && ct(candidate) < ct(res))
        {
            result = Some(candidate);
        }
    }
    result
}

// ---------------------------------------------------------------------------
// GraphPart reachability (GraphPart.java hasPathTo/leadsTo)

/// `GraphPart.hasPathTo` (GraphPart.java): DFS with the phase-1 loop
/// continue/precontinue short-circuit and throw-state edges
/// (`ts.state != 1`). `AVM2Graph.checkPart` is the identity for bodies
/// without try/finally bookkeeping, so it is not modeled here; caching is
/// a pure performance layer upstream and is omitted.
pub fn has_path_to(
    g: &PartGraph,
    from: PKey,
    to: PKey,
    loops: &[LoopData],
    throw_states: &[ThrowState],
    first_can_be_loop_continue: bool,
) -> bool {
    let mut todo = vec![from];
    let mut visited: HashSet<PKey> = HashSet::new();
    let mut first = first_can_be_loop_continue;
    while let Some(this_part) = todo.pop() {
        let mut skip = false;
        for l in loops {
            if l.phase == 1 {
                if l.continue_part == Some(this_part) && !first {
                    skip = true;
                    break;
                }
                if l.pre_continue == Some(this_part) && !first {
                    skip = true;
                    break;
                }
            }
        }
        if skip {
            continue;
        }
        first = false;
        if !visited.insert(this_part) {
            continue;
        }
        let pi = g.index_of(this_part);
        for &ni in &g.parts[pi].nexts {
            let p = part_key(&g.parts[ni]);
            if p == to {
                return true;
            }
            if visited.contains(&p) {
                continue;
            }
            todo.push(p);
        }
        for ts in throw_states {
            if ts.state != 1 && ts.throwing_parts.contains(&this_part) {
                let p = ts.target_part;
                if p == to {
                    return true;
                }
                if visited.contains(&p) {
                    continue;
                }
                todo.push(p);
            }
        }
    }
    false
}

/// `GraphPart.leadsTo` (GraphPart.java): reachability query.
pub fn leads_to(
    g: &PartGraph,
    from: PKey,
    to: PKey,
    loops: &[LoopData],
    throw_states: &[ThrowState],
    first_can_be_loop_continue: bool,
) -> bool {
    has_path_to(g, from, to, loops, throw_states, first_can_be_loop_continue)
}
